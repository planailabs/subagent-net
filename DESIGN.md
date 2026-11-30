# subagent-net design

A distributed network of LLM agents. Every agent is a resumable state machine: it can be paused, resumed, forked and messaged, and it can spawn other agents. Senses turn the outside world (sensors, microphones, webhooks, timers, files) into events, and a switchboard routes those events to agents, mailboxes and MCP tools. Users, other agents (via MCP) and a web UI drive the network.

> **This document is kept in sync with the code.** Every change to behaviour, protocol, file formats or architecture updates it in the same commit. The [Status](#status) section says what is implemented.

## Components

```
   users / MCP clients / web UI / TUI / CLI
                 │  REST+RPC API, MCP, WS/SSE events   (one ops registry)
                 ▼
 ┌──────────────────────────────────────────────┐   ┌──────────────┐
 │ hub (leader)                                 │◄──┤ hub (standby)│  leader lock in Postgres
 │  sequencer of agent logs · placement         │   └──────────────┘
 │  cluster spec (applied HCL) · principals     │
 │  switchboard: routes, mailboxes, MCP routing │
 │  blob store · stream relay                   │
 └──────┬───────────────────────────────┬───────┘
        │ WS control + WS streams       │ Postgres
        ▼                               ▼
 ┌──────────────┐ ┌──────────────┐ ┌──────────────┐
 │ node gpu-1   │ │ node laptop  │ │ node pi-hall │   each node: any mix of
 │ agents: coder│ │ agents: coder│ │ senses: door,│   agent types, MCP servers,
 │ mcp: memory  │ │ mcp: web     │ │   hall-mic   │   senses and stages
 │ senses: stt  │ │              │ │              │
 └──────────────┘ └──────────────┘ └──────────────┘
```

- **Hub**: the control plane. All state lives in its database: Postgres or SQLite, chosen by the URL (`postgres://…`, `sqlite://<file>`; see [Storage](#storage)); schema changes go through `sqlx migrate`. Several hubs can run against one database: one leader serves, the rest stand by (see [High availability](#high-availability)).
- **Node**: a worker process started with a hub URL, a node name and a token. It connects out to the hub (NAT-friendly), receives its part of the cluster spec, and runs the agent types, MCP servers and senses assigned to it. Credentials are resolved on the node and never leave it.
- **One binary**, `subnet`: `hub`, `node`, `dev` (hub and node in one process), `tui`, `watch <id>` (one agent's transcript, live and readable), and every API operation as a CLI command.
- **Environment files:** before parsing its flags (several read env defaults: `DATABASE_URL`, `SUBNET_HUB`, `SUBNET_TOKEN`, …), `subnet` loads `--env-file PATH` (repeatable) and then `./.env`. A variable that is already set is never overwritten: the real environment wins, then earlier files. Nodes resolve credentials (`$VAR`) from the result, so API keys can live in a node's `.env`.

## Cluster files (orchestration)

A cluster is described by HCL files. `subnet apply cluster.hcl` sends the files to the hub, which validates them, stores a new version and pushes each node its part. Nodes are pull-based: they only need `--hub`, `--name` and a token.

```hcl
# --- principals -------------------------------------------------------------
user "maciej"  { role = "admin" }
client "claude" { role = "operator" }
node "gpu-1"   { labels = { gpu = "a100" } }
node "laptop"  { capacity = 4 }
node "pi-hall" {}

# --- agent types ------------------------------------------------------------
agent "deepseek-flash" {
  description = "Fast, cheap generalist."
  credential {
    env      = "DEEPSEEK_KEY"                 # resolved on the node
    base_url = "https://api.deepseek.com/v1"
  }
  model         = "deepseek-chat"
  params        = { temperature = 0.3 }
  prefill       = false
  system_prompt = <<-EOT
    You are fast and terse.
  EOT
  executor { internal = true }               # or: command = ["python3", "my_agent.py"]
  nodes    = ["gpu-1", "laptop"]
  spawns   = ["deepseek-flash"]
  budget   = { max_tokens = 200000, max_depth = 2, max_children = 4 }
  approve  = ["memory.delete"]
  group_events = true                         # optional: events from routes in one message per call (below)
  search_history = true                       # optional: the built-in search_history (below)
  grep_results = { over = 8000, except = ["*.read_book"] }   # optional: longer tool results reach the model cut, except these tools'; grep_result searches or reads them (below; a plain number works too)
  hooks = ["careful"]                         # optional: hooks deciding at points of its loop (below)
  call_reasons = true                         # optional: every tool takes an optional `_reason` (below, Hooks)
  compact  = { at_tokens = 64000, keep = 8 }  # on by default (96000, 8); enabled = false turns it off;
                                              # instructions = "…" adds what its summaries must keep;
                                              # prompt = "…" replaces the built-in instructions
  vision   = { max_px = 1024 }                # its model sees images from tools (formats, max_px, keep)
}

# --- MCP servers ------------------------------------------------------------
mcp "memory" {
  command    = ["mcp-memory", "--db", "/var/lib/memory"]   # stdio
  env        = { LOG = "warn", TOKEN = "$MEMORY_TOKEN" }  # $VAR or ${VAR} = node env
  nodes      = ["gpu-1"]
  idempotent = ["search"]
  lazy       = false                                      # schemas always offered
}
mcp "web" {
  url = "https://mcp.example.com/mcp"                     # streamable HTTP
  credential = { header = "Authorization", env = "WEB_MCP_TOKEN", prefix = "Bearer " }
  nodes = ["laptop"]
}

# --- mixtures: what can be spawned ------------------------------------------
mixture "researcher" {
  agent     = "deepseek-flash"
  mcp       = ["memory", "web"]
  mailboxes = ["door-events"]                # readable via mailbox_take
  router { top_k = 3 }                       # pre-load matching lazy tools
}

# --- residents: long-lived named agents --------------------------------------
resident "concierge" {
  mixture = "researcher"
  prompt  = "You watch the house. Wait for events."
}

# --- senses ------------------------------------------------------------------
sense "door" {
  node = "pi-hall"
  source { exec = ["python3", "door_i2c.py"] }             # JSON lines on stdout
  stage "debounce-bounces" { filter = "prev == null || event.state != prev.state" }
}
sense "hall-mic" {
  node = "pi-hall"
  source {
    exec   = ["arecord", "-f", "S16_LE", "-r", "16000", "-t", "raw"]
    stream = "pcm_s16le/16000"                             # binary stream, not events
  }
}
sense "hall-speech" {
  node = "gpu-1"
  source { stream = "hall-mic" }                           # hub-relayed across nodes
  stage "stt"   { exec = ["python3", "stt.py"] }           # bytes in, JSON lines out
  stage "words" { filter = "size(event.text) > 3" }
}
sense "hourly" {
  node   = "gpu-1"
  source { timer = { cron = "0 * * * *" } }
}
sense "github" {
  node   = "laptop"
  source { webhook = { path = "/github" } }                # served by the node
}

# --- switchboard ---------------------------------------------------------------
route "door-open" {
  from     = "door"
  when     = "event.state == 'open'"
  map      = "{'at': at, 'who': event.card}"
  throttle = "1/10s"
  deliver { mailbox = "door-events" }
  deliver { send = "concierge" }
}
route "speech" {
  from     = "hall-speech"
  debounce = "2s"
  deliver {
    spawn  = "researcher"
    prompt = "'Someone in the hall said: ' + event.text"
  }
  max_active = 2
}
route "log-everything" {
  from  = "door"
  batch = { window = "1m", max = 500 }
  deliver {
    mcp = { server = "memory", tool = "store", args = "{'events': batch}" }
  }
}
route "night-desk" {                          # through a hold: kept while it's frozen
  from = "door"
  hold = "night"
  deliver { send = "concierge" }
}
route "lights-out" {
  from = "door"
  when = "event.state == 'locked'"
  deliver { freeze = "night" }
}
route "morning" {
  from = "door"
  when = "event.state == 'unlocked'"
  deliver { release = "night" }
}

# --- hooks ---------------------------------------------------------------------
hook "careful" {
  on      = "pre_tool"
  tools   = ["memory.*"]
  run     { url = "https://policy.example.org/hook" }
  timeout = "10s"
  on_lost = "deny"
}
```

- Identity of an agent type or MCP type is `name@hash`. The hash covers everything except resolved secrets and `nodes`. An agent is only ever resumed on a node offering the same hash: changing an agent type (or an MCP server of its mixture, or which servers its mixture has: one added or removed) in the cluster leaves existing agents of the old version pending. They're listed `outdated`; `upgrade` moves one onto the current version (see Forking and upgrading). Residents move by themselves, once they're used.
- A `resident` is created when its type is available, answers to whoever applied the cluster, and is cancelled when removed from the file. When the cluster changes its type (or its MCP servers), it's upgraded once it's used and a node offers the new version: same history, new agent, same resident name. Used is given work: a message or a resume moves it first (its node may still run the old version), and one that has work when the new version comes (mid-turn, say) moves then. One that waits for nothing stays as it is, listed `outdated`: an upgrade copies its whole log, and most residents of a cluster that changed are never spoken to again. The resident's name points at the copy before the old agent stops, and a message sent to a superseded agent goes on to its copy, so nothing sent during the move is lost. Cancelling a resident's agent starts the resident afresh (a new agent with the resident's prompt). Changing which MCP servers its mixture lists doesn't replace the running agent.
- `$VAR` in values and `env = "..."` in credentials are resolved on the node. A missing variable makes that type unavailable on that node, reported back to the hub and shown by `subnet list-nodes`.
- Durations are `250ms`, `10s`, `5m`, `2h`, `1d`. Rates are `N/duration`.
- HCL allows one attribute per line inside a block, so multi-field values on one line use object syntax: `budget = { max_tokens = 1000, max_depth = 2 }`.
- Several files can be applied together; each `kind "name"` may be declared once across them. Unknown blocks or fields are errors.
- **`file("path")`** is the text of another file, anywhere a value goes (`system_prompt = file("prompts/coder.md")`, `script = file("ci-watch.ts")`; inside arrays, objects and other calls too, but not inside a condition, an operation or a `for`). `path` is relative to the file that names it. `subnet apply` sends the files it names along with the HCL, and the version stores them like any cluster file, so a rollback brings their text back. A file that an HCL file names is that text; every other file is HCL. In the web UI's cluster view a named file is one more file, with the name `file()` gives it (`prompts/coder.md` next to `cluster.hcl`). Its text is part of whatever uses it: changing it makes a new version of that type.
- The example above is parsed and validated by the `cluster` crate's tests, so it stays correct.
- Validation happens at apply time. Unknown references (a route to a missing mixture, a sense on an undeclared node) reject the whole version.
- `subnet apply --dry-run` prints the diff against the current version. `subnet cluster-history` and `subnet rollback-cluster <version>` manage versions.

## Agents

### Agent = fold over an event log

The hub is the **sequencer**. Executors *propose* events, and the hub commits them in order and echoes them back. Replicas fold only committed events. Every executor write carries the owner's **lease epoch**, and the hub rejects writes from an old epoch.

```rust
// core (crates/core/src/agent.rs): no I/O, deterministic
impl Agent {
    fn apply(&mut self, ev: &Event) -> Vec<Effect>;
    fn replay(id, spec, events) -> Agent;          // apply without effects
}

enum Event {
    Inbox { from: Addr, content, reply },
    LlmDelta { delta }, LlmDone, LlmAborted, LlmFailed { error, network },
    ToolResult { call_id, content, is_error }, ToolAborted { call_id },
    Approval { call_id, approved, reason },
    ApprovalRequested { call_id, name, input, reason, hook },   // logged by the hub: a call waits for a person
    ClientToolCall { call_id, name, input },                    // logged by the hub: a client tool's call waits for `answer`
    ChildSpawned { id, reserved }, ChildReport { id, status, content },
    PauseRequested { mode }, Resumed, Cancelled, Superseded { by },
    Recovered,                                     // logged by the hub on every placement
    ToolsLoaded { names },                         // the tool router
    Compacted { upto, summary, usage }, CompactFailed { error },
}

enum Effect { CallLlm, Compact { upto }, CallTool { call, retry }, RequestApproval { call, reason, hook }, AskClient { call },
              AbortInflight, Report { to, status, content } }

enum Phase { Idle, Thinking { running }, Tools { calls }, Failed { error }, Cancelled }
// each pending tool call has its own state:
enum CallState { Queued, Running, Approval, Approved, Children { ids }, Client, Done }
```

- The spec (mixture, agent type, MCP types, parent, budget, approval list, tool list) is stored with the agent, not in the log.
- **Approval requests are events:** when a call starts waiting for approval (`approve = [...]`, or a `pre_tool` hook answering `ask`), the hub logs `ApprovalRequested { call_id, name, input, reason?, hook? }` from its replica's `RequestApproval`: `name` and `input` are the call as it will run (`call_tool` resolved, `_reason` stripped), `hook` and `reason` say which hook asked and why. Event streams (`/v1/events`) see it as `approval_requested` without polling; the agent summary still has `awaiting_approval`. It's logged once per call: the state keeps which calls' waits are in the log (`announced`), and a recovery or resume asks again only for one whose request never made it into the log.
- **Approval reasons:** `approve` takes an optional `reason`. A denied call's result is `[denied by user: reason]`; an approved one's reason reaches the model as a note before its next call (`[the user approved call c1: reason]`).
- **Parallel tools:** all tool calls of one assistant message start together (each may first need approval). The next LLM call happens once all have results. A `quick` pause lets the running calls finish but starts no queued or approved ones.
- `wait_for` is handled by the state machine itself (it waits for `ChildReport` events), and client tools by whoever drives the agent (see [Client tools](#client-tools)). Every other tool is executed by the node.
- **Recovery:** whenever the hub places an agent, it first commits `Recovered`: whatever was in flight is gone, and applying `Recovered` returns the effects that restart it. Because recovery is logged, every replica folds identical state.
- **Reports are routed by the hub** from its own replica, exactly once.
- **Compaction** (on by default; see below) keeps long conversations within the model's context.
- **Snapshots:** each time an agent's log crosses a multiple of 200 events the hub stores its folded state (`agent_snapshots`, newest only). Loading an agent reads the snapshot and the events after it (its spec from `agents` only when it has no snapshot yet); `Assign` carries the snapshot and only the events after it (never a snapshot taken at the final `Recovered`, so the node always has an event to start from).
- **Forking:** `fork(id, at, tree)` copies the log prefix into a new agent. Copied history is folded without re-running its effects, so old answers aren't delivered again.
- **Upgrading:** `upgrade(id, tree)` moves a root agent onto the current version of its type: its whole log is copied into a new agent whose spec is built from the cluster as it is now (type, tools, MCP servers, compaction; its budget and tenant are kept), the old agent and its descendants get `Superseded { by }` (they stop like a cancel but report nothing: the work goes on in the copy), and a resident pointing at it points at the copy. With `tree` its children move too; without, they stop. Children aren't upgraded on their own (their parent knows them by id). `upgrade(id, tree, to)` moves it onto another mixture or agent type instead (another model, another prompt): the same history goes on there (escalating to a stronger model, falling back to another provider); its children keep their own types.
  - Without `tree`, the copy has no children: `ChildSpawned`/`ChildReport` events are left out, so a `wait_for` pending at the fork point returns "not a child".
  - With `tree`, every child spawned within the prefix is forked as well (recursively, with its full log), with ids remapped in all copied events and specs.

### Flight recorder

A run is readable from its log alone. `crates/core/src/replay.rs` turns a log into **steps** — a streamed answer is one step however many deltas it came in; a tool result, an input, a pause are one each — and compares two logs. Pure, like `apply`.

- A step has a `kind`, a **key** and a **digest**. The key is where in the run it is, content aside (`input:<from>`, `llm`, `tool:<name>`, `pause:<mode>`, …); the digest is what happened, content included. Tool results are keyed by the *tool name* from the stream that proposed the call, never by the call id, which differs between runs: two runs of the same task line up even though their ids and token counts do not.
- **Scrub:** `transcript` with `at` folds the log again up to that seq and returns the state as it was then, writing nothing. Seqs are 1-based (the first committed event is 1); `at` is how many events had happened.
- **Compare:** `diff` aligns two logs by key — identical head and tail cut first, then a longest-common-subsequence alignment, with windowed matching for logs too long for its table — and marks each row `same`, `changed` (one key, different digest) or one-sided, then reports the first divergence, its cause (`input`, `model`, `tool`, `context`, `control`, `extra`, or `spec` when the two were built differently) and how much of the runs is identical.
- **Branch:** `fork` with `at` already copies a log prefix. The recorder shows the state at the seq to branch from, and the web UI's replay tab does both in one click.

It compares recorded runs; it does not re-run a model. Determinism is per fold (`Agent::apply`), which is why a scrub is exact and a diff explains rather than reproduces.

### Compaction

Each LLM call reports its context size (prompt + completion tokens). Before the next call, if that reached the agent type's `compact.at_tokens` (default 96 000), the state machine asks for a compaction (`Effect::Compact { upto }`) instead of the call:

- **What goes:** everything but the first message (the task) and the last `keep` messages (default 8). The kept part never starts with a tool result, so a call stays with its result. It only happens between steps, when no tool call is pending.
- **The summary:** the node asks the agent's own model, without tools, to summarise the conversation up to `upto` (`Agent::compaction_request`: fixed instructions (`COMPACT_PROMPT`), then the type's own `compact.instructions` if it has any, the agent's system prompt, the transcript as text). A type's instructions say what else its summaries must keep, or may drop (a character: feelings and relationships; a researcher: every source). Or a type gives its own `compact.prompt` in place of the built-in instructions (an agent that isn't working on a task: a character's memory of her days); `COMPACT_CONTRACT` (the agent continues from the summary plus its kept messages; answer with the summary only) always follows it. A type has one or the other, not both. Either is part of the type: changing it is a new version, as with any setting; unset, they leave a type's id as it was. It proposes `Compacted { upto, summary, usage }`.
- **Applying it:** messages `1..upto` become one user message with the summary. Schemas the agent loaded (`load_tools`) come back as a note after it, since `call_tool` still needs them. The summary call's usage counts towards the budget. The LLM call then goes ahead.
- **Deterministic:** the summary is in the log, so replicas fold the same transcript. After a crash mid-summary, recovery asks for it again.
- **Failures are not fatal:** `CompactFailed` (the model errored or returned nothing) lets the call go ahead uncompacted; the next step tries again.
- The provider's prompt cache restarts after a compaction (the prefix changed); that's the price.
- **Nothing is deleted:** compaction changes what the model is sent, not the log. Every event stays in `events` (append-only), so the whole conversation can be read back: `transcript` and `watch_agent` with `full = true` replay the log (`Agent::full_history`) into the messages as they happened, compacted ones included (each compaction's own notes left out), and `compacted: [{from, to, summary}]` says which were replaced by which summary. A full transcript only grows, so a full watcher's cursor never goes back. The web UI's agent panel shows it, each compaction folded (its summary, then the messages it replaced). Blobs an agent's log mentions (`blob:<sha256>`) aren't collected, so its pictures stay too.
- Watchers (not `full`) whose cursor is past the end of a compacted transcript start again from the top. Agent summaries show `compactions`.
- `compact { enabled = false }` turns it off for a type; external executors never compact (their brain owns its context).
- **Compacting by hand:** `compact(id)` (API `POST /v1/agents/{id}/compact`, the CLI, MCP; the web UI's agent panel; `c` in the TUI) logs `CompactRequested`: a compaction regardless of the context's size (with compaction off too, keeping the last `DEFAULT_KEEP` = 8 messages). An idle agent compacts at once and is idle again after (no model call follows unless messages came meanwhile; after a crash only the compaction is asked for again); a busy one compacts before its next model call. With too little to summarise, nothing happens.

### Executors

- **Internal:** the node's built-in runner. It streams completions from an OpenAI-compatible endpoint, batches deltas every 250 ms, and runs tools. A tool call's name is joined from its chunks, except that a chunk equal to the whole name so far is a repeat. Some bridges, such as LiteLLM's Codex one, send the full name in every chunk. A chunk with another call's id starts a new call even at the same index: the same bridge sends parallel calls all at index 0.
- **External (`executor { command = [...] }`):** a process that replaces only the *thinking*. The node keeps running the agent's state machine, tools, approvals, pausing and failover; for every LLM call it asks the process instead. Any program can be an agent brain (another framework, a rule engine, a human-in-the-loop UI) and still gets pause, resume, fork and failover.

  The node starts one process per agent type (lazily, again after it exits) and speaks JSON lines over stdio:
  - node → process: `{"t":"hello","type","id","config"}` once, then `{"t":"think","id","agent","system","messages","tools"}` per LLM call and `{"t":"abort","id"}` on hard pause.
  - process → node: `{"t":"delta","id","delta":{"content"?, "tool_calls"?, "usage"?}}`, then `{"t":"done","id"}` or `{"t":"error","id","message"}`.

  Requests carry ids, so one process serves many agents at once. If the process exits, its open requests fail (`LlmFailed`); resuming the agent retries. `crates/subnet/examples/echo_executor.rs` is a small reference implementation.

### Pausing

A request has a mode and a scope (`tree` = the agent and all descendants). It is a logged event.

| mode    | keeps running | stops at |
|---------|---------------|----------|
| `safe`  | the whole turn | turn boundary (`Idle`) |
| `quick` | the in-flight LLM stream or tool calls; nothing new starts | next step boundary |
| `hard`  | nothing. The stream is dropped; MCP calls get `notifications/cancelled` | immediately |

**Failing and resuming.** An agent fails when a model call fails for good (after the client's retries, or at once for an error that won't pass, like a provider's "insufficient balance"), or when its budget is used up. The client retries a call that doesn't start (connecting, sending or timing out, 429, 5xx) three times with backoff; a stream that's cut off mid-answer (`LlmFailed { network: true }`) is retried by the agent, after a second's pause, up to three times in a row (`llm_retries`, reset by an answer that arrives), each continuing the partial as a resume would. Agent summaries say why (`error`; the web UI and TUI show it). `resume` goes on from where it failed, the partial answer and the queued messages included: once the cause is gone (the provider has credit again), nothing is lost. A resident whose agent failed stays failed until someone resumes it; upgrading it carries the failed state over (resume the new agent).

**Half-responses are kept.** Streamed deltas are logged in batches, so after a hard pause or crash the partial message is whatever was committed. On resume the partial is continued: natively with `prefill = true` (vLLM `continue_final_message`), otherwise it is marked `[interrupted]` and the model is asked to go on. Half-streamed tool calls are never executed. An aborted tool call becomes `ToolAborted`; after a crash it is re-run only if it is idempotent.

### Messaging

- **Addresses:** `user:<name>`, `client:<name>`, `agent:<id>`, `resident:<name>` (resolves to the resident's agent), `mailbox:<name>`, `route:<name>` (a switchboard route as sender; answers to it are kept there).
- A message is an `Inbox` event in the target's log: durable and ordered.
  - `Idle`: the agent wakes up.
  - `Paused`: the message is queued.
  - Otherwise: the message is injected at the next LLM call.
- **Answers:** a turn's final message goes to its askers, and to the parent as a `ChildReport`.
  - Answers to other agents are marked `reply`: they wake the receiver, but no answer is owed back, so agents can't ping-pong.
  - A turn woken only by replies or reports answers the previous askers.
  - A failed turn keeps its askers.
- **Built-in tools:**

  | tool | behaviour |
  |---|---|
  | `spawn_agent(type, prompt)` | `type` is a mixture (or bare agent type) the parent's `spawns` allows; non-blocking |
  | `send_message(to, content)` | any address |
  | `wait_for(ids)` | blocks until each child has reported |
  | `load_tools(names)`, `call_tool(name, arguments)` | load lazy tools' schemas and call them (see [Lazy tools](#lazy-tools)); offered when a mixture has lazy tools |
  | `mailbox_take(name, max)` / `mailbox_peek(name, max)` | mailboxes the mixture lists |
  | `blob_get(ref)` | fetch a blob as text/base64 |
  | `search_history(pattern, page?)` | only for a type with `search_history = true`: its own whole conversation, the parts compaction summarised away too (the full history, as `transcript` with `full` has it), searched with a case-insensitive regex; the matching messages oldest first, 20 a page, each `{n, role, summarised, text}` (`text`: the part around the match; `summarised`: in a compaction's range), its own searches left out; the paging comes last, after the hits (`matches, page, pages, next_page`) |
  | `grep_result(call, pattern?, context?, page?, from?, to?, full?)` | only for a type with `grep_results` (`<characters>`, 500 or more, or `{ over, except }`): one of its tool results (by the call's id), all of it, searched or read. With `pattern`: searched line by line with a case-insensitive regex; the matching lines with their numbers and `context` lines around (default 2, at most 20; long lines cut to 500 characters around the match), 30 matches a page, with the result's line and character counts (the paging last, after the hits: `matches, page, pages, next_page`). Or read by lines: `from`/`to` (1-based, inclusive; `from` alone: 50 lines), at most 200 lines, each cut at 2000 characters and 30 000 in all, `{text: [{line, text}], from, to, lines, next}` (`next`: where to read on; last, so it's at the end after a long read); `full: true` gives the range uncut, or without a range the whole result (a book, say). A pattern and a range together, or neither, is refused. With the option, a tool result longer than that many characters reaches the model cut (its first characters, back to a line's end if one is in the last fifth) with a note: "[cut: this result is N characters (L lines); you see the first M (to line K). grep_result(call: "<id>", pattern: …) searches all of it; grep_result(call: "<id>", from: K+1) reads on]" (a line cut in the middle is read again). Results of tools matching `except` (`<mcp>.<tool>` patterns, `*` for any run) are never cut. The whole is kept in the message's `full` (the result as the agent got it, after `post_tool` hooks: a withheld result stays withheld), in transcripts and replays, and never sent to a model (the LLM client and external models drop it). Results of `grep_result` and `search_history` aren't cut (they're paged). |
  | `list_agents`, `list_types` | |
  | `pause_agent`, `resume_agent`, `cancel_agent` | descendants only |

- **Bugs in the state machine stay contained:** a panic in `Agent::apply` is caught. That agent fails with an internal error (its askers get the failure, in-flight work is aborted), and the hub, the node and every other agent carry on. Replicas and replays run the same code, so they fail the same way; the agent can be resumed. `subnet_core::agent::in_guarded_apply()` lets a process-wide panic hook tell these apart from uncaught panics.
- **Token usage** counts prompt and completion tokens, and the prompt tokens the provider served from its cache (`cached_prompt_tokens`, read from `prompt_tokens_details.cached_tokens` or DeepSeek's `prompt_cache_hit_tokens`). An agent type's `budget { cached_percent = 10 }` counts cached tokens at that percentage towards `max_tokens` (unset: 100), so budgets can track cost; cached input costs about a tenth.
- **Usage from the event stream** (budgets outside the hub, say per tenant): a model call's usage arrives as `delta.usage` (`{prompt_tokens, completion_tokens, cached_prompt_tokens?}`) on an `llm_delta`, usually the last one of its stream (the client asks for `stream_options.include_usage`; external executors send it in a `delta`). What the agent counts, and what a consumer should sum: at each `llm_done`, the **last** `delta.usage` seen since the previous `llm_done` (a later one replaces an earlier one, they're not added: a stream continued after a pause or crash reports again); and each `compacted` event's `usage` (the summary's call). Streams that end in `llm_aborted` or `llm_failed` count only if their continuation reports nothing. Children are agents of their own: subscribe with `tree=<root>` (or read `ancestors`) to see their usage too; a `spawn` hook's deciding agent is a root of its own, without the judged agent's tenant. The agent summary's `usage` is the same running total, for reconciling.
- **Budgets:** a child's token budget is carved out of the parent's (`ChildSpawned.reserved`). A child gets at most half of what the parent has left (a type without a limit gets exactly that), so a parent never spends its whole budget on children and can still read their answers. A spawn whose child would get less than a tenth of its type's limit is refused, as a tool error the model sees. Depth shrinks per level; `max_children` is per agent.
- **Cold agents:** the hub keeps in memory only what a dormant agent's summary needs (idle, failed or cancelled with nothing queued or waiting: most agents, most of the time). Its conversation and its tools' schemas are dropped, at the commit that leaves it dormant and when the hub loads; its state is read back from its snapshot and log at the next event for it (or a transcript, a diff, a fork), and while it was cold its servers' tool changes wait for then (`ToolsChanged` before that event). A leader's start reads one agent at a time, so its memory is what live agents need plus a summary for every other.
- **Placement:** an agent needs an executor only while it has work. Dormant agents keep their slot until it's needed, and are placed again when an event gives them work. Placement picks the least-loaded live node offering the exact type hash.

### Hooks

A **hook** is a decision made outside an agent at a point of its own loop. Hooks are declared once (`hook "name" { ... }`) and an agent type lists the ones it uses (`hooks = [...]`, in order); the hooks' definitions are part of the type's identity, so changing one is a new version.

```hcl
hook "no-force-push" {
  on         = "pre_tool"            # pre_tool, post_tool, on_message, pre_model, on_turn_end, on_report, pre_compact
  tools      = ["shell.*"]           # pre/post_tool: the tools it's for (`*` patterns; none: all)
  # from     = ["user:*"]            # on_message: the senders it's for
  when       = "input.args.cmd.contains('--force')"   # optional CEL over point, input, agent
  run        { mcp = { server = "policy", tool = "check" } }   # or url = "https://…", or spawn = "<mixture>"
  # credential = { header = "Authorization", env = "HOOK_TOKEN", prefix = "Bearer " }   # url hooks: sent with each request
  timeout    = "10s"                 # default 30s
  on_lost    = "deny"                # allow | deny (default) | ask (pre_tool) | fail
  idempotent = true                  # run again after a restart instead of on_lost
  # max_continue = 3                 # on_turn_end: how often it may continue one turn
}
```

| point | asked about (`input`) | it can answer |
|---|---|---|
| `pre_tool` | `{tool, args, call_id, reason}`, before a call starts (`spawn_agent` too: that's how spawns are judged) | `allow`; `deny` (the model reads `[denied by hook x: reason]`); `ask` (a user approves, as with `approve`: logged as `approval_requested` with the hook's name and its `reason`); `rewrite` with new `args` |
| `post_tool` | `{tool, args, call_id, result, reason}` | `allow` (a `note` is added to the result); `deny` (the result is withheld); `rewrite` (`text` replaces it) |
| `on_message` | `{from, content, reply}`, before a message reaches the model; messages behind a held one wait, so order is kept | `allow` (with a `note`); `deny` (dropped); `rewrite` (`text`) |
| `pre_model` | `{messages, last: {role, content}}`, before every model call (after tool results too; once a call: a retried call after a recovery doesn't ask again; a quick or hard pause that comes while they run holds the call until a resume, which makes it without asking again: a hook can pause an agent before a call, over a budget, say) | `allow`, with `inject`: context for this call (the time, what a memory recalls, state from outside) |
| `on_turn_end` | `{content}`, when the model ends its turn | `allow`; `continue` with `text`: the model goes on with `[from hook x]` and the text, at most `max_continue` times per turn |
| `on_report` | `{content}`, the answer about to go out (after `on_turn_end`) | `allow`; `rewrite` (`text`) |
| `pre_compact` | `{upto, messages}`, before a compaction | `allow`, with `text`: instructions added to that summary's request |

**Call reasons.** An agent type with `call_reasons = true` offers every tool (built-ins, MCP tools, `load_tools`, `call_tool`) with an optional `_reason` parameter ("why you make this call"). It's taken from the call as the model made it (`call_tool`'s own, or inside its `arguments`), given to `pre_tool` and `post_tool` hooks as `reason` (none: `null`), kept in the transcript (the call as the model made it), and stripped from the arguments before the call runs and before hooks see `args`, so no tool sees it. It's added where tools are offered, not to the spec's tool list: switching it doesn't make agents' tools change.

Several hooks at a point run one after the other, each seeing what the one before decided (rewritten arguments, results, messages). An outcome is `{decision, reason?, args?, text?, note?, inject?}`.

**Injecting messages:** any hook's answer (at any point, any decision but an error) may carry `inject: ["…", …]`: each becomes a message the model reads before its next call (`[from hook <name>]` and the text), after what it's already been given (a tool's result, the turn's messages). `pre_model` is the point for it: its hooks run before every call, so what they inject is there for that call. Injected messages are part of the conversation (replayed, compacted and searched like any other); one from a hook at a turn's end waits for the next turn.

**Replayable and resumable.** A hook run is an effect (`RunHook { id, hook, input }`, ids `h<n>.<k>`, deterministic) and its answer an event (`HookDone { id, outcome }`); `Agent::apply` stays pure. While it waits the agent is in an explicit state: a tool call `pre_hook` or `post_hook` (then `cleared` to start), a held message in `screening`, or the phase `hooking` (turn end, compaction, a model call). Replays fold the answers and never run a hook again; forks and upgrades copy them, and a copy made while a hook runs recovers it at once (that run answers the original): run again if idempotent, else settled by `on_lost`. `Recovered` runs a hook that was running again if it's `idempotent`, else settles it by `on_lost` (deterministically, in `apply`); after a restart the hub recovers agents waiting for hooks that no node will place. An answer that's late, broken or a decision its point doesn't take counts as an error: `on_lost` decides (`deny` is the careful side: a call denied, a result withheld, a message dropped, a turn just ends; `fail`: the agent fails, a tool call first getting the hook's error as its result).

**Where hooks run:** the hub runs `RunHook` from its own replica (like reports): `when` first (false: allowed, the hook isn't asked; checked when the cluster is applied), then the hook: an MCP tool on any node running its server (waited for after a restart, within the timeout), an HTTP POST, or an agent spawned with the question and the decisions its point takes, whose answer (a JSON object, words around it allowed) is the outcome; it's cancelled after. Each gets `{hook, point, agent: {id, type, tenant}, input}` (`tenant`: whose work it is, `null` without one; `when` sees the same `agent`); the timeout bounds it all.

**URL hooks' credential:** a URL hook may have `credential = { header, env, prefix }` (the shape HTTP MCP servers have; a block works too): each POST carries the header `header` with `prefix` and the value of the environment variable `env`, so its receiver can tell the hub is asking. URL hooks run at the hub, so `env` is read from the **hub's** environment (only the variable's name is in the cluster and the spec); without it the hook can't ask, and its `on_lost` decides. It's part of the hook's definition (and so of the types that use it); a hook without one is as it was.

**By hand:** an agent's summary lists the hook runs it waits for (`hooks: [{run, name}]`); `settle_hook {id, run, decision, reason?, text?, args?}` (operator) answers one as if the hook had. The web UI shows them with allow/deny buttons; the TUI marks the agent ⌛.

### Client tools

An agent type can declare tools that **whoever drives the agent** answers, not a node: a chat backend asking its user a question, a UI showing a form. They're declared in the `agent` block:

```hcl
agent "assistant" {
  # …
  client_tool "ask_question" {
    description  = "Ask the user one question and wait for the answer."
    input_schema = {
      type       = "object"
      properties = {
        question = { type = "string" }
        options  = { type = "array", items = { type = "string" } }
      }
      required = ["question"]
    }
  }
}
```

- `input_schema` is the JSON schema of its arguments: an HCL object, a JSON text (a heredoc), or `jsonencode({…})`; without one, any object. `description` defaults to empty. Names are 1–64 of `a-z A-Z 0-9 _ -` and can't be a built-in's. The tools are part of the type (a new version when they change; none: the type's id is as it was).
- The model is offered them like any other tool: eager (never behind `load_tools`), in the spec's tools (`Spec.client_tools` names them), with `_reason` under `call_reasons`.
- **A call:** nothing runs it. It's judged like any call first (`pre_tool` hooks, `approve`), then the call waits in its own state (`CallState::Client`); the agent needs no node meanwhile. The hub logs `ClientToolCall { call_id, name, input }` (from its replica's `AskClient`; `input` is the call as made, `call_tool` resolved and `_reason` stripped), which event streams see as `client_tool_call`, and the agent's summary lists `awaiting_client: [{call_id, name, input}]`.
- **The answer:** `answer {id, call_id, content, is_error?}` (operator; `POST /v1/agents/{id}/answer`, MCP, `subnet answer <id> --call-id … --content …`) commits it as the call's `ToolResult` (with `is_error`, the model reads `error: <content>`); `post_tool` hooks see it as any result. Only a call that waits can be answered: another call, a second answer or an answer after a cancel is refused.
- **Parallel calls:** the other calls of the same message run as usual; the next model call waits until every call has its result, the client's included. Several client calls of one message wait together, each answered by its own `call_id`.
- **Messages while one waits:** a message sent (`send`) while a client call waits is queued like any message during a step: the call keeps waiting, and the message reaches the model after the answer, at the next model call. A chat backend whose user writes instead of answering answers the call itself (say `answer {content: "[the user wrote instead: …]"}`) and sends the message, or just sends it and answers later.
- **Survives everything, like approvals:** the wait is state folded from the log, and `ClientToolCall` is logged once per call (`announced`); a recovery (or resume) asks again only for one whose event never made it into the log. A pause doesn't touch it (nothing is in flight; an answer during a pause waits for the resume), a cancel ends it, compaction waits until the step is over (as for any pending call), and a fork or upgrade copies the waiting call: the copy waits for an answer of its own. The flight recorder shows the wait as a `client_tool:<name>` step and the answer as the tool's result.

## MCP servers and the MCP switchboard

- An `mcp` block declares an MCP type and the nodes that run it. On connect, a node starts its MCP servers (stdio or HTTP) at once and reports each type's tool list to the hub. One that hasn't started and listed its tools within its `start_timeout` (default 45s) is reported unavailable with that error, so a hanging server doesn't keep the node from ready.
- A **mixture** binds an agent type to MCP types. A spawned agent's tool list is the built-ins plus the tools of its mixture's MCP types, named `<mcp>.<tool>` (e.g. `memory.store`). The list is fixed in the spec when the agent is created, so replays are stable. When a server of the same version offers other tools later (it grew one, or dropped one), the hub notices it as a node reports what it runs and logs `ToolsChanged { tools, idempotent, lazy, added }` for each live agent using it: the model is offered the new list from then on and told of the added ones ("[new tools you have now: …]" before its next message). Another version of a server is an upgrade, not this; an upgrade leaves the old version's `ToolsChanged` out of the copied history (the new spec has the tools as they are now). The built-ins a type adds (`search_history`, `grep_result`) are compared as the agent's type defines them, so an agent missing one gets it back. On the wire to the model, names are `<mcp>__<tool>` (OpenAI-compatible APIs only accept `[a-zA-Z0-9_-]`); the LLM client translates both ways, and the state machine accepts either form in tool calls and `load_tools`.
- **Routing a tool call:**
  - If the agent's node runs that MCP type, the call is local.
  - Otherwise the node sends `McpCall { call_id, agent, epoch, mcp, tool, args }` to the hub. The hub checks that the agent's mixture includes that MCP type and forwards the call to the least-loaded node running it. The result comes back the same way.
  - Hard pause turns into `McpCancel`, which reaches the server as `notifications/cancelled`.
- Routes can call MCP tools directly with event data (`deliver { mcp { … } }`). The hub performs these calls like any other, with retries for idempotent tools.

### Tenants

An agent can do work *for* someone: its **tenant**. An agent type with `isolated = true` keeps its agents within their tenant: `send_message` reaches only agents of the same tenant (no other address), `list_agents` shows only them, and mailboxes are off (pause, resume and cancel are limited to descendants anyway). For a hub serving many users' agents, so one user's agent can't reach another's.

An agent can do work *for* someone: its **tenant**. A tenant is set when an agent is spawned from outside the cluster (`spawn` with `tenant`), and every descendant inherits it; agents can't choose one for their children. Agent summaries show it.

Every tool call an agent makes says who calls, in the request's `_meta`: `subnet/agent` (its id), `subnet/parent` and `subnet/tenant` when it has them, also when the call is routed through the hub to another node. One server can so serve many agents and keep each one's state apart (a working directory, a session); switchboard deliveries (`deliver { mcp = … }`) carry none.

An MCP server with `per_tenant = true` (stdio only) runs once per tenant: `${TENANT}` in its `env` is the tenant of the calling agent, so each tenant's calls go to a process started with that tenant's settings (credentials, a data directory, an identity). It needs a `default_tenant`: that instance starts with the node, lists the tools and serves agents without a tenant. A node starts a tenant's instance on its first call and stops it after 10 idle minutes; calls routed through the hub carry the caller's tenant to the node that runs the server.

```hcl
mcp "notes" {
  command        = ["notes-mcp"]
  env            = { NOTES_DIR = "/srv/notes/${TENANT}" }
  per_tenant     = true
  default_tenant = "shared"
  nodes          = ["gpu-1"]
}
```

`env` values are literals, `$VAR` (the node's variable), or strings with `${VAR}` inside (`${TENANT}` included).

### Lazy tools

MCP tools are **lazy** by default: the model sees only their names until it loads them, which keeps big servers (dozens of tools) out of every prompt. `lazy = false` on an `mcp` block offers its full schemas from the start.

The tools offered to the model **never change** during an agent's life. Providers cache the prompt prefix (DeepSeek and OpenAI put the tool list before the conversation), so changing the tools would make every later call re-read the whole conversation uncached. Measured on DeepSeek: 8,064 of 8,293 prompt tokens cached on a repeat; 128 after adding one tool. So:

- Each LLM call offers the built-ins, the eager tools and, if there are lazy tools, `load_tools` and `call_tool`. `load_tools`' description is a fixed catalogue of every lazy tool (`- web.search: <first sentence>`).
- `load_tools { names }` takes tool names or a server name (all its tools). The state machine resolves it itself, like `wait_for`: no node round trip. The result (`loaded …`, one JSON schema per line, `unknown: …`) goes into the conversation, where the model reads the schemas.
- `call_tool { name, arguments }` calls a loaded tool. The state machine turns it into the call of the tool it names (same call id) when the call is dispatched. Approvals, idempotent retries and crash recovery all see the real tool. Calling a loaded lazy tool by its own name works too.
- A lazy tool called before it's loaded doesn't run: it gets loaded, and the result is its schema and a request to call again.
- The spec lists the lazy tool names (`Spec.lazy`); the agent's state keeps what's loaded (`Agent.loaded`), so replay, resume and forks keep it.

### The tool router (optional)

A mixture with a `router { top_k = 3, min_score = 0.78 }` block gets matching lazy tools pre-loaded for every message the hub delivers to its agents (`send`, route deliveries, a spawn's prompt; not reports). The hub embeds the message and each unloaded tool's name and description and appends `ToolsLoaded { names }` right before the `Inbox` event. The loaded schemas become a note in the conversation just before the message, so the model has them on its first call and the tool list stays the same.

- Similarity is cosine over multilingual e5-small embeddings (fastembed, downloaded into `$SUBNET_MODELS`, default `subnet-models/`, on first use; the `router` cargo feature). Tool embeddings are cached. e5 puts scores in a narrow band, so `min_score` is a coarse filter: a wrong pre-load costs a few schema tokens, and a missed one is still a `load_tools` away.
- Without a model (download failed, feature off) the router logs a warning and pre-loads nothing.

### Images and vision

- **From tools:** an MCP result's image (and audio) blocks are stored in the blob store by the agent's node, and the tool result carries a marker instead of the bytes: `[image blob:<sha256> image/jpeg 800x600]` (`[blob:<sha256> audio/wav]` for other media). Event logs and transcripts stay small; `blob_get` fetches the bytes.
- **Seeing:** an agent type with `vision = { formats = [...], max_px = 1568, keep = 3 }` (`vision = {}` for these defaults: png, jpeg, webp, gif) has a model that takes images. Its node converts each tool image to a format the model accepts (JPEG if allowed, else PNG, else the first one listed) and scales it to at most `max_px` on its longer side before storing it. For every call it attaches the conversation's last `keep` images: a user message carries its own, and a tool result's go in a user message after the run of tool results (chat APIs take images only from users), as OpenAI-style `image_url` data URLs. Images it can't fetch stay markers. Without `vision` the model sees only the markers.
- **To tools:** an argument whose JSON schema says `"format": "blob"` (a string, or an array's items) takes `blob:<sha256>` references; the node replaces them by `data:<mime>;base64,…` URLs before the call, so an agent can hand a tool what it saw (say, to keep with a memory).
- **From events:** an image sent inline in a sense event (`{"$blob": {"base64", "mime": "image/…"}}`, e.g. a picture attached to a chat message) becomes a marker the same way, so a model that sees gets it; it is fitted (converted, scaled) when attached, as it came as it was sent.
- Nodes keep the last images they stored, and fetch others from the hub (`BlobRaw`, an op only nodes use).

## Scripts: the `scripting` MCP

An agent can write TypeScript that calls its tools — loops, filters, fan-out — so that intermediate results don't pass through the model ("code mode"). A script run is **durable**: every call it makes is an event in the agent's log, judged like a call the model makes, and the interpreter's state is saved at each call. A run survives pauses, crashes, moves to another node, forks and waits of any length (an approval, a client's answer, a child's report, a `sleep`).

### Opting in

`scripting` is a built-in MCP type: it has no `mcp` block, and the node's script host serves it. A mixture opts in by listing it:

```hcl
mixture "coder" {
  agent = "deepseek-flash"
  mcp   = ["gitlab", "web", "scripting"]
  scripting { memory_mb = 32, cpu_ms = 5000, max_calls = 200 }   # optional; these are the defaults
}
```

Its tools are eager (never behind `load_tools`). Listing `scripting` or not, and its limits, are part of what an agent was made with: changing them makes the mixture's agents outdated (`upgrade` moves them onto the new limits).

| tool | answered by | does |
|---|---|---|
| `scripting.run { code }` | the node's script host | runs `code` (below); the result is `{value, console}`: what it returned (JSON) and what it logged; a failed run's is `{error, console}` (`is_error`): the error as node prints it, and what it logged before |
| `scripting.get_skill { name }` | the state machine, like `load_tools` | a built-in guide to the scripting system. Its description lists them: `overview`, `tools`, `durability`, `language`. `tools` is generated from the agent's tool list: TypeScript declarations of every tool (built-ins included; return types from an MCP tool's `outputSchema`, else `unknown`). It follows `ToolsChanged`. |
| `scripting.search { query }` | the hub | searches the agent's tool registry (lazy tools included) and returns the declarations of the best 10 matches. Without the `router` feature it ranks by a case-insensitive keyword match over name, description and parameter names. With it, it ranks by e5 similarity. Either way the answer is the call's logged result, so a replay never searches again. |

### The engine

Scripts run on [zapcode](https://github.com/TheUncharted/zapcode): a TypeScript subset interpreter in Rust (oxc parses it and strips the types; a bytecode VM runs it). It is vendored in `vendor/zapcode-core`, generated from upstream at one revision plus the patches in `patches/zapcode/` (`scripts/zapcode`): James Tippett's hardening branch, then our fixes for what agents' scripts hit (method receivers across their arguments, thrown values, class chains, `JSON.stringify`, nested functions, arrays and objects as references, closures capturing variables (shared cells, per-iteration loop bindings) with a script's own `console`/`JSON`/`Error`… shadowing the built-ins, an allocation cap that counts allocations, destructuring in `for … of` and parameters, block-scoped `let`/`const`/classes, `Set` and `Map` (references, kept by snapshots), spread in a call's arguments, nested object patterns and object rest, `Object.fromEntries`, arrows taking `this` from where they were written, methods on prototypes so instances own only their fields, the prototype and the VM's own links kept out of the keys (so a parsed `"__proto__"` is data), `super.method()`, receivers for computed calls (`o[k]()`), functions compared by identity, getters and setters, `__proto__` as JavaScript's accessor with `Object.create`/`getPrototypeOf`/`setPrototypeOf`, getters and setters that may make tool calls (run as calls of the loop, also while properties are listed), classes as functions and `super.x = v`, the temporal dead zone, live iterators for `Set`, `Map` and arrays, the VM's own errors caught as built-in `Error`s (which `extends Error` subclasses), `Object.prototype` and `Array.prototype`, `Symbol.iterator` iterables whose `next()` may make tool calls, and tool calls in plain array callbacks, generators' bodies, `.then` callbacks and a script's own `toString`/`valueOf` (which conversions call), `constructor` and `bind`, `finally` and iterators' `return()` on leaving a `for … of` early, and errors' `stack`, labelled `break`/`continue`, promise rejection (a throwing callback or `async` function rejects; one unhandled at the end fails the run), `Function` and `Symbol()`, `return()` on early destructuring and through `yield*`, destructuring assignment, and `.then` callbacks and `await` continuations as microtasks, so pending promises can be awaited (a run waiting for one nothing can settle fails as a deadlock), assignments to a `const` as `TypeError`s, `async` generators that await pending promises (with `for await`, also of `Symbol.asyncIterator` iterables), and JavaScript's order for promise adoption's turns and destructuring (assignments, declarations and parameters), with computed keys left out of object rest, `Array.fromAsync`, node's wording for `TypeError`s, symbol keys in spread and rest, `toString` tags, class fields (static and private ones too, run as calls of the loop) and `static` blocks, TypeScript's parameter properties and enums, members evaluated in source order and not enumerable, symbol-keyed getters, methods that are no constructors, numbers written and formatted as JavaScript does (`toFixed` and the like), `==` as loose equality, strings compared as strings, `for … in`, `delete`, a strict `JSON.parse` with V8's errors, `JSON.stringify`'s indentation and `toJSON`, optional chains that end as a whole, and more of V8's wording; then BigInt, `Intl` on ICU4X's locale data (CLDR 48, as node 22's ICU; the default locale always `en-US`, the default time zone always `UTC`, so no machine's settings show), regular expressions (ECMAScript's, by `regress`), tagged templates, strings as UTF-16 units, array holes, `structuredClone`, property attributes and `freeze`/`seal`, `Object.groupBy`, `Promise.any`, a stable merge sort, `JSON.stringify`'s replacer and `JSON.parse`'s reviver, any expression after `extends`, functions named by where they stand and written as their source by `String(f)`, private names per class evaluation, `-0`, typed arrays, `TextEncoder`/`TextDecoder`, `URL`, `Proxy`/`Reflect`, `WeakMap`/`WeakSet`/`WeakRef`, and `console.log` writing values as node's `util.inspect` shows them; then timers on the logged clock, `globalThis`, subclasses of the built-ins (`extends Array`, `Map`, `Set`, `Promise`, … with `Symbol.species`), arguments objects, every proxy trap with its invariants, `%o`'s hidden properties, regular expressions the time limit interrupts (`regress` is vendored in the crate for that), and errors' `stack` with `script:line:column`; then text from outside kept exactly (U+10F800–U+10FFFF too), errors' `stack` with the `async` callers waiting at `await` (as V8's async stack traces) and the built-ins a callback runs in, iterator helpers (`Iterator`, `map`/`filter`/`take`/…/`toArray`, lazy, their callbacks calls of the loop), wrapper objects (`new String`, `extends Number`), `copyWithin`, typed arrays' species, a promise subclass's own `then` called by `await`, every proxy trap's invariants, `for … in` and iteration of proxies (of arrays) through their traps, `Timeout` objects as node prints them, `performance` and `crypto` on the logged clock and randomness, `Intl.Collator`'s search collations (ICU's data, generated for the crate), the Chinese and Korean calendars as ICU4C computes them, and `v`-flag regexps with `i` folding each set operand; then `\q{…}`'s one-character strings as V8 folds them, the array methods on proxies of arrays (and array-likes) as the specification has them, through every trap in node's order, listings of proxies checked against their `get` trap, string wrappers owning their characters, `new String(o)` by `o`'s own conversions, `Timeout` fields as own properties node keeps them, iterator helpers closing what they read when a callback throws, typed array subclasses' own constructors run for species, functions' own `length`/`name`/`prototype` and their names at computed keys and as getters, `new.target`, and errors' `stack` showing the script's own frames only, its top level unnamed as a module's, as node's shows its own code; then objects' own inspections (`[nodejs.util.inspect.custom]`, called as node's `util.inspect` calls them, as calls of the loop: an inspection that needs one is made again with what the calls gave, in the order the walk meets them), node's internal symbols on its host objects (the timers' own, the prelude's), errors' `stack` as V8's accessor (its first line made when first read) with `Error.captureStackTrace`, each collection kind's own methods with V8's receiver errors, `performance`, `crypto` and `navigator` as the global object's accessors, the global object's attributes kept by snapshots, arrays converted to strings by their items' own `toString`, V8's account of a cycle in `JSON.stringify`, and the async callers through `.then` and adoption; then node's ticks (`process.nextTick`'s queue, in node's turns) and an end the prelude's `process.exit` makes, failures reported as node prints them with the console so far, the VM's own errors keeping their object through `await`, the built-ins reflected as node's (their own members in node's order, frozen ones saying so), a host's stand-ins for built-ins written as native code, V8's guessed function names and call positions in stacks, node's own frames below the callbacks it calls (timers, immediates, ticks, `structuredClone`'s and an abort's `DOMException`), the timers' promisified versions, and errors' `name` getters called for their `stack`; then modules: a program declaring `__import` (the prelude) has `import` (as `__import(specifier, names)`), `import(s)` and `export` (a bare engine still refuses them, and `require` is then a name like any other), node's `SyntaxError`s for them elsewhere than at the top level and for `using`; the built-ins' members node lists all there (Annex B's string HTML methods, the regexps' `[Symbol.split]` & co. with the string methods calling a pattern's own, `[Symbol.hasInstance]` honoured by `instanceof`, `%TypedArray%`, `BYTES_PER_ELEMENT`, the newer kinds' prototypes' methods, node 22's `Symbol.dispose`); a host's fatal hook (`__fatal(error, origin, promise)`: what nothing caught in a callback of the loop, and a rejection nothing handled, with the run going on; a callback's throw no longer reaching the top level's `try` while it waits); node's frames above the host errors (`atob`, `TextDecoder`, `URL`, `getRandomValues`, …) and below `queueMicrotask`'s callbacks, a `.then` callback's async callers, an arrow called as a method named by its receiver, `__digest` (md5, sha1, sha2), `__bytesOf`/`__textOf` (node's encodings) and `__sourceLine` for the prelude's `crypto`, `Buffer` and `assert`, and a run's snapshots sharing its compiled program; then (0033) a host's modules compiled when first loaded (on a thread of their own, with room for node's deepest expressions), functions with a prototype of their own (another function: node's streams' statics), async generators with properties, `Reflect.construct`'s `newTarget` and `Reflect.get` of a built-in getter for a receiver, a host's lazy globals (`__lazyGlobal`: the global object's accessor until first used, then a data property where it was), node's poll phase (`__poll`: after the timers that are due, before the immediates) and a host's handles keeping a run going (`__handles`), promise states for the web streams (`__promiseState`), resizable `ArrayBuffer`s with length-tracking views, `Atomics.wait` blocking the run durably and `Atomics.waitAsync`/`notify`, V8's sort order (TimSort's comparisons for arrays, the top-down merge sort's for typed arrays), method frames named at symbol keys, and `__crypto`: node's crypto's primitives on RustCrypto's pure-Rust crates (AES, GHASH, ChaCha20-Poly1305, RSA, P-256/P-384, Ed25519, X25519, PKCS#1/#8, SPKI, SEC1, X.509, PBKDF2, HKDF, scrypt), stateless, their randomness a ChaCha20 stream seeded from the run's logged randomness); then (0034) more of node's crypto in `__crypto`: DSA and finite-field Diffie-Hellman on num-bigint (`vm/ffc.rs`: FIPS 186's signatures, RFC 2409/3526's MODP groups, safe primes and `DH_check` as OpenSSL has them), Ed448/X448 (RustCrypto's `ed448-goldilocks`/`x448`), rsa-pss keys with RFC 4055's parameters (PSS's encoding the engine's own), RSA keys from 512 bits, AES key wrap, SPKAC; node's `length` and `name` of every built-in function (a table made in node 22, `js/lengths.txt`; methods qualified by their owner), node's aliases as one function, the global object's keys in node's order with `process` and `Buffer` its accessors, `crypto` an ordinary object whose prototype the host makes node's `Crypto.prototype` (kept by snapshots), and a default sort converting each pair at each comparison as V8's `SortCompareDefault` when an item converts by code of its own; (0035) `Function.prototype` callable (giving `undefined`) and of type `"function"`, the global object's prototype node's (an object of its own whose `constructor` is `Object`), `URL.createObjectURL`/`revokeObjectURL` and `Error.prepareStackTrace` with node's `prototype`s, a host's stand-in for a native function listing its own `arguments`/`caller` where V8 does, a generator method's `prototype`, a class extending a function inheriting it (its statics too), a function's own `Symbol.toPrimitive`/`Symbol.hasInstance` used, a Set or Map given a prototype of a script's (node's `SafeMap`) and a Set subclass's own keys, `size` getter and freezing as V8's, a data property made an accessor keeping its place, and a source ending in a named function whose body has a `:` (a ternary) parsed as written rather than wrapped as an object literal; (0036) the host's names none of the program's own code's (the `__…` names the prelude declares at its top level or the VM has, its own code being what is between its `//# script` and `//# end` lines: there they are the global object's as a script sees it, node's `ReferenceError` and `typeof` `"undefined"`, absent from `globalThis`, `in`, its keys and descriptors; what the code binds or puts there of such a name its own; the names the parser writes for the host, `import()`'s `__import`, marked as the host's), `util.inspect`'s `showHidden` listing the built-ins' members as reflected, with node's prototype properties (`protoProps`), an error class's prototype as an error, a weak collection's entries, a typed array's own figures, a URL's context and a negative depth as node's, the built-in kinds' instances of their kinds' prototypes (`Object.getPrototypeOf(new Map()) === Map.prototype`, node's timers' `Timeout`/`Immediate`), a typed array's elements its own properties, a subclass's own iterator iterated (and shown), a promise's state no key of its own, `Intl.Segmenter`'s `Segments` (`containing`), the iterator helpers' methods their prototypes', a streaming `TextDecoder`, a proxy's `isFrozen`/`isSealed` through its `isExtensible` trap, and no `Proxy.prototype`.

- **Sandbox:** it has no ambient I/O: no filesystem, network, environment, clock or `eval`, and `import` reaches only the prelude's node modules (no files, no packages). `globalThis` is the script's own globals (the built-ins, the prelude's API, top-level `var`s and functions), nothing of the host's: the prelude's own names (`__…`, and the engine's) are not the script's to see (a `ReferenceError`, as node's for a name it doesn't define), while the prelude, node's modules and the program's glue around the code still use them. The only way out is an external function, and calling one **suspends** the VM. A suspended VM is a snapshot (its program, stack, frames and globals, its timers, serialised to bytes) that resumes with the call's result, in any process; a run's snapshots share its compiled program in memory (encoded only when one is dumped to bytes).
- **Timers:** `setTimeout`/`setInterval`/`setImmediate` live in the VM, as node runs them: their callbacks run once the microtask queue is empty, due ones in deadline order (each followed by its microtasks), then the immediates; a run doesn't end while one (`ref()`ed) is pending (the program's result is made after `__idle()`, which waits for that). The clock is the logged one: the VM reads it through the prelude's `__now()` (an `__now` call, once per turn, as node reads its loop's time once per iteration) and a deadline is that plus the delay. With nothing runnable but timers it waits for the earliest deadline with **one** call, the prelude's `__wait(until)`: an `__sleep` call `{until}` (no `d`: its end is already the logged clock's, so a replay compares it whole), durable like `sleep()`'s, whose result is the time it woke. Timers in parallel so overlap, and a timer survives a restart (its wait is a call of the journal, its callback in the snapshot or rebuilt by replay). A deadline within the millisecond (node's least delay) needs no wait. Time moves only by waiting, so the order is node's usual one: due timers before the immediates of a later check, an immediate set at the top level before a `setTimeout(…, 0)` set with it (node's varies with the time its first turn takes). An interval never cleared keeps the run going, as it keeps node's process, until a limit (`cpu_ms`, `max_calls`: each wait is a call) ends it; the error says an interval was pending. `performance.now()` is the same clock less its first reading (`performance.timeOrigin`; inspecting `performance` reads it, one logged `__now`, through its own inspection, so a run that doesn't makes no call); `crypto.randomUUID()`/`getRandomValues()` read the prelude's `__random()` (a logged `__random` call) once each and draw their bytes from SHA-256 of what it gave, so a replay gives the same bytes.
- **Limits:** `memory_mb` and `cpu_ms` map onto zapcode's per-segment limits (a segment is the run between two calls); calls nest up to 10 000 deep (as deep as node's). `max_calls` is counted by the state machine: a call past it throws inside the script.
- **The subset:** `let`/`const`, functions, closures, classes (also of the built-ins), generators, `async`/`await`, destructuring, spread, optional chaining, `try`/`catch`, template literals, regular expressions, BigInt, `Intl`, and the String, Array, Math, JSON, Object, Reflect and Promise methods, typed arrays, `URL`, timers, `globalThis`, iterator helpers, `performance`, `crypto` (`randomUUID`, `getRandomValues`; `subtle` node's SubtleCrypto, below) and, from the prelude, `AbortController`/`AbortSignal`, `EventTarget`/`Event`/`CustomEvent`, `DOMException`, `navigator` (reflecting and inspecting as node's), `performance`'s marks and measures and `console.table`/`console.time`. `process` is the prelude's (`scripting_process.js`), a fixed and safe one with every member node 22's has, in its order (node's names, lengths and prototypes of its functions): node 22's figures (`linux`, `x64`, `pid` 1, `argv` `['node', 'script']`, an empty `env` of the run's own, `cwd()` `/`, ids 1000 and groups `[1000]`, no memory figures), `hrtime`/`uptime` on the logged clock, `nextTick` (the engine's tick queue), `emitWarning`, node's EventEmitter with `beforeExit` and `exit` emitted at the end, and `exit(code)`, which ends the run at once (the engine's `__exit`); nothing of the machine's is behind it: `binding`, `_linkedBinding`, `dlopen`, `loadEnvFile`, the id setters and `execve` fail with node's errors (no bindings, addons, files, ids or programs), `report.writeReport` fails as node does on a file system it can't write; `config`, `moduleLoadList` and `allowedNodeEnvironmentFlags` are node's own figures of itself (`scripting_lib/process_fixed.js`, loaded when first looked at: the first two are data, so they are stand-ins filled when first touched or inspected, `config` frozen as node's), `report` a fixed report (`scripting_lib/process_report.js`), `finalization` node's own code, `getBuiltinModule` the supported modules (an unsupported one of node's fails as its import does). `process.on('uncaughtException')`/`('unhandledRejection')` listeners get what nothing caught (the engine's `__fatal` hook; a `setUncaughtExceptionCaptureCallback` callback first; without listeners `exit` is emitted with 1 and the run fails); `process.stdout`, `stderr` and `stdin` are node's own streams (a `Writable` writing to the run's console, a `Readable` of a pipe with nothing in it, ending in the poll phase), made when first asked for, so a run that doesn't touch them loads no stream. `Buffer` is node's (`scripting_buffer.js`; small ones share node's 8 KiB pool, at the offsets a fresh `node script.mjs` gives them: the driver tells the prelude the code's size, `__scriptBytes`). node's modules are the prelude's (`scripting_modules.js`) and the engine's host modules: node 22's own JavaScript of them in `scripting_node/` (on node's own lines, so their frames are node's `node:path:1354:7`) and the prelude's own larger ones in `scripting_lib/` (`os`, `perf_hooks`, `buffer`, messaging, crypto's binding, …, frames not shown), registered by the driver once per process (`register_host_module`) and compiled only when a run first imports one (`__loadModule`), run on a `primordials` of the prelude's, its `internal/*` stand-ins and an `internalBinding(name)` of its own (`scripting_lib/crypto_binding.js` is node's crypto binding's classes and jobs on the engine's `__crypto` and `__digest`, a job run async ending in the poll phase): `import … from "node:util"` (or `"util"`, or `await import(…)`) of `assert` (`/strict`), `buffer`, `console`, `crypto` (node's own code: ciphers (AES key wrap too), signatures, key pairs and `KeyObject`s of every kind node 22 has (rsa from 512 bits, rsa-pss, dsa, dh, ec, ed25519/ed448, x25519/x448) with PEM/DER/JWK, ECDH and finite-field Diffie-Hellman, X.509, SPKAC, the key derivations, `webcrypto`; what needs randomness draws a seed from the logged randomness; `getCiphers`/`getHashes`/`getCurves` list only what works), `events`, `os` (fixed figures), `path` (`/posix`), `perf_hooks`, `process`, `querystring`, `stream` (node's own code, with `/promises`, `/web`, `/consumers` and the `_stream_*` names), `string_decoder`, `timers` (`/promises`), `url`, `util` (`/types`). The globals node makes from such code are made when first used (the engine's `__lazyGlobal`; a run that doesn't use one pays nothing for it): the web streams (node's `internal/webstreams`), `MessageChannel`/`MessagePort`/`MessageEvent`/`BroadcastChannel` (`scripting_lib/messaging.js`: one thread, messages cloned as `structuredClone` clones them and delivered in the poll phase, a started port keeping the run going as it keeps node's process), `Headers`/`FormData` (undici's, from node's bundle, the rest of it left out) and `Crypto`/`CryptoKey`/`SubtleCrypto` (`crypto.subtle` is the prelude's `__subtle()`, node's `webcrypto`, whose module makes `Crypto.prototype` the global `crypto`'s prototype; node's crypto binding draws its randomness from the engine's `crypto.getRandomValues`, kept as `__cryptoRandom`); a module that needs a machine (`fs`, `child_process`, `net`, `http`, …) fails to import with `ERR_UNKNOWN_BUILTIN_MODULE` saying so, a package or file with `ERR_MODULE_NOT_FOUND`; `require` is not defined (an ES module's). A module's `import`s are hoisted (they run before its body), its own names are its scope's (not the prelude's), `import.meta` is `/script.mjs`'s (the prelude's `__importMeta`), and an error made in its first turn has node's module-loader frames below its top level. `scripting.run`'s code is a function's body, so a static `import` there is V8's `SyntaxError` (`await import(…)` works); a script agent's file is a module (static imports, `export`). Not in it: `eval`, decorators, `fetch` (the network is the mixture's governed tools; nor `Request`, `Response`, `WebSocket`), `WebAssembly` (scripts orchestrate tools; a wasm memory would swell every snapshot), zlib (no `CompressionStream`). Scripts have strict mode's semantics. The `language` guide spells this out, with the differences from node that are meant (frozen built-ins, reflected as frozen; the fixed `process`; node's JavaScript built-ins written as native code; a failure's text without node's source excerpt; strict mode, no `fetch` or `WebAssembly`, the logged clock's whole milliseconds, `asyncId`s of the run's own, one order for a top-level `setImmediate` and a 1 ms timer, crypto's algorithms only those above).
- **The prelude** is generated per agent from its spec and comes before the code. The code itself is wrapped in `async function __main() { … }`, so `return` and `await` work at its top level. The code's lines are marked (`//# script` before, `//# end` after); every name the prelude declares at its top level is one of node's globals, the API below, or the host's own (`__…`), which the code between the marks doesn't see (a test checks the prelude so); the program's glue (`__out`, a script agent's `__ctx`) is declared before the code, with the prelude, so a script agent's file may declare names of its own alike.

  | in scope | is |
  |---|---|
  | `tools.<mcp>.<tool>(args)` | a call of that tool. Returns its text (`JSON.parse` it when it's JSON). |
  | `tools.parallel([{tool, args}, …])` | several calls at once: zapcode suspends at one call at a time, and `Promise.all` doesn't run calls in parallel. Each call is judged on its own. Returns their results in order, and throws the first error. |
  | `agent.spawn(type, prompt)`, `agent.send(to, content)`, `agent.wait(ids)` | the built-ins `spawn_agent`, `send_message` and `wait_for` |
  | `mailbox.take(name, max)`, `mailbox.peek(name, max)`, `blob.get(ref)` | the mailbox built-ins (for mailboxes the mixture lists) and `blob_get` |
  | `client.<tool>(args)` | a client tool. The run waits for `answer`. |
  | `now()`, `random()`, `sleep("10m")` | the time (unix ms) and a random number, both logged, and a durable timer. `Math.random` is `random()`; `Date` is on `now()`, in UTC (node's parsing, formatting, getters and setters; `toLocale*String` through `Intl`), and so are `Intl.DateTimeFormat`'s `format()` of no date, `performance.now()`, `Event`'s `timeStamp` and the timers (`setTimeout` & co.: above); `crypto`'s randomness is `random()`'s (`__random()`). `sleep()` pauses the whole run; timers fire after it. |
  | `AbortController`, `AbortSignal`, `EventTarget`, `Event`, `CustomEvent`, `DOMException`, `navigator` | as node has them, in the prelude's JS (`scripting_events.js`): `AbortSignal.timeout(ms)` is an `unref()`ed `setTimeout`, so on the logged clock; node's internal symbols (`Symbol(kEvents)`, `Symbol(kAborted)`, …) are their own properties and their prototypes carry node's own inspections (`[nodejs.util.inspect.custom]`), which the interpreter calls; a `DOMException`'s name and message (also of the `DataCloneError`s & co. the interpreter makes, which become the prelude's `DOMException`s when thrown) are kept where no listing sees them (`__hostView`). `navigator` is fixed (`Node.js/22`, `en-US`, `Linux x86_64`, one core). |
  | `re.test(pattern, text, flags?)`, `re.match`, `re.replace` | regular expressions, run by the node. They're pure, so they aren't logged and a replay runs them again. (Kept for old scripts: regex literals and `RegExp` run in the interpreter.) |
  | `console.log(…)` (`info`, `warn`, `error`, `debug`, `dir`, `table`, `assert`, `group`, `count`) | added to the result's `console`, each value as node's `util.inspect` shows it (`__format`, the interpreter's) |

- **Errors:** zapcode can't throw into a suspended script, so the host answers every call with `{ok, value}` or `{ok: false, error, kind}`, and the prelude throws `ToolError` (a tool's error, an aborted call) or `Denied` (a hook or a person said no; `e.by` names who). An uncaught exception (or a rejection nothing handled, a limit, `process.exit(n)` with `n` not 0) ends the run, unless the script's `process.on('uncaughtException')` (`'unhandledRejection'`) listeners take it, as node's: `scripting.run`'s result is `{error, console}` (`is_error`), the error as node prints it (an uncaught error's inspection: its `stack`, own properties and `cause`; a rejection of what is no error in node's `UnhandledPromiseRejection` words), without the source line and caret node prints above it and its version line below, and the console up to then (the engine reports both: `ZapcodeRun::with_report`, the prelude's `__logs`); `run_script` gives them as `error` and `console`. `process.exit()` (or `exit(0)`) ends the run as one that returned nothing. An error's `stack` gives each frame's place as `script:line:column`, the lines the code's own (the driver tells the engine where the code starts and ends in the program); the prelude's frames are left out, and the wrapper the code is the body of shows unnamed, as a module's top level does in node.

```ts
const hits = await tools.web.search({ q: "rquickjs interrupt handler", limit: 10 });
const pages = await tools.parallel(
  hits.results.slice(0, 5).map(h => ({ tool: "web.fetch", args: { url: h.url } })));
try {
  await tools.gitlab.save_note({ body: `${pages.length} pages read` });
} catch (e) {
  if (!(e instanceof Denied)) throw e;
}
return pages.filter(p => p.text.includes("set_interrupt_handler")).map(p => p.url);
```

### The journal

- `ScriptStarted { call_id, code, engine }` starts a run. `code` is a `blob:<sha256>` and `engine` is the zapcode revision: a run always goes on with the code it started with (an upgrade meanwhile doesn't change it).
- `ScriptCall { call_id, n, calls: [{name, input}] }`: the script's `n`th suspension, one call or several at once (`tools.parallel`). Each is a call of the step of its own, `<call_id>/<n>` (several: `<call_id>/<n>.<k>`), answered by the usual `ToolResult`. A `ToolResult` may carry `usage`: a `ctx.think`'s model call (below), counted towards the budget.
- `ScriptReplayed { call_id, from_engine, to_engine }` (below).
- **The outer call** waits in `CallState::Script { code, engine, vm, journal }`: `vm` says its interpreter runs on the node now (between two calls; it counts as in flight), `journal` holds each suspension's calls and their answers. Each inner call is a pending call of the step like the model's, marked with its run, so it's judged and run the same way: `pre_tool` and `post_tool` hooks, `approve`, client tools, `wait_for`, routing through the hub, and idempotent retries after a crash. Its answer goes back to the run instead of into the transcript; once a suspension's calls are all answered, the state machine asks the node to go on (`Effect::ResumeScript`). A lazy tool needs no loading in a script.
- **Internal calls:** `now()`, `random()`, `sleep(…)` and `ctx.think(…)` are inner calls too (`__now`, `__random`, `__sleep`, `__think`), logged like any, but no hook or `approve` judges them. The node answers `__now`, `__random` and `__think`. `__sleep` waits in `CallState::Sleeping { until }`: `sleep(d)`'s input is `{d}` and the node adds `until` (its clock, logged); a timers' wait comes as `{until}` already. The hub commits its result when the time comes (`Effect::Sleep`, from its replica; a recovery asks again, so a new leader re-arms it): the time it woke (unix ms), which the timers go on from. `re.*` isn't logged at all: it's pure, and a replay runs it again.
- **Refused at once** (an error result, no call): `scripting.*`, `load_tools` and `call_tool` from a script, a tool the agent doesn't have, and every call past `max_calls` (which counts every call a run made, refused ones too).
- **Pausing:** a `safe` or `quick` pause lets running inner calls finish and starts no new ones: the run stops at its next call. A `hard` pause aborts them and the interpreter (`ToolAborted`, which the script sees as a `ToolError` if the call isn't re-run); a resume goes on. Compaction waits until the run is over, as it does for any pending call.
- The flight recorder shows each suspension as a step (`script_call:<names>`) and each inner answer as a tool result (`tool:<name>`). `diff` aligns them by tool name, as it does other tool calls.

### Interpreters and replay

The journal is the source of truth; the interpreter's state is a cache in the node's memory.

- **Resuming:** while an agent stays on one node, the node keeps each run's newest snapshot (zapcode suspends at every call as a snapshot, a few KB) and resumes it with the answers: no code runs again. After a crash, a move to another node, a fork at an earlier seq, a hard pause, or a zapcode change, it **replays** from the journal in the agent's state:
  - it starts the code on its engine and answers each call from the journal in order (the `re.*` helpers it runs again);
  - at every call it checks that the call's `(name, input)` is what the journal has;
  - at the end of the journal it goes on live; on another engine than the run's, it logs `ScriptReplayed` first.
- **Divergence fails loudly.** A call that doesn't match means the engine (or the code) behaves differently. `scripting.run`'s result is then the error "the run changed at call n (was X, now Y)", and the model can run the script again. A script agent fails with that error, and can be resumed once it's fixed. Nothing is papered over.
- **Upgrading zapcode:** recorded runs (`crates/script/tests/journals/`: each one's whole program, journal and end) must replay to the same end on the new engine (`crates/script/tests/corpus.rs`). Changing the patches or the base revision is gated on it.

### Script agent types

An agent type whose turns are a script instead of a model:

```hcl
agent "ci-watch" {
  model  = "deepseek-chat"                 # only for ctx.think
  script = file("ci-watch.ts")             # or a heredoc: script = <<-TS … TS
}
```

`ci-watch.ts`:

```ts
async function main(msg, ctx) {
  let delay = 30;
  for (let i = 0; i < 10; i++) {
    const p = await tools.gitlab.get_pipeline({ id: Number(msg.content) });
    if (p.status !== "running") return p.status;
    await sleep(`${delay}s`);
    delay = Math.min(delay * 2, 600);
  }
  return await ctx.think("Summarise why CI is still running.");
}
```

- **The code:** `file("x.ts")`, its text as it is: the way to write scripts. The file is a module: `import … from "node:…"` at its top level (node's modules, above) and `export` work. A heredoc works for short ones, but HCL parses each `${…}` in it: a plain one (`${msg.content}`) stays as written, anything HCL can't parse (`${xs.join(",")}`) is an error.
- **No model needed:** `credential` and `model` are only for `ctx.think`; any other type must have them.
- **Turns:** each turn is one run of `main(msg, ctx)` (`msg`: `{from, content}`), and its return value is the turn's answer (`null`: none). Messages that arrive during a run are queued for the next turn.
- **`ctx.think(prompt)`:** a model call with the type's model, without tools (an inner call, `__think`). Its answer and usage are logged, never asked for again. It's refused if the type has no `model`.
- **Tools:** the mixture's tools, as for `scripting.run`. A script type implies `scripting`.
- **Lifecycle:** pause, resume, fork, upgrade, tenants and budgets work as for any agent. An upgrade during a run goes on with the old code (`ScriptStarted.code`); the next turn runs the new one.
- **The spec has the code** (`Spec.script`): a spec with a script is a script agent. A script type sets it from the type; `run_script` (below) spawns one with the caller's code, so a run doesn't make a type version of its own.

### Hooks and routes

Script hooks and routes are script types, spawned as hooks and routes already spawn agents; there's no syntax of their own:

```hcl
agent "recipient-check" {
  nodes  = ["gpu-1"]
  script = file("hooks/recipient-check.ts")
}
mixture "recipient-check" {
  agent = "recipient-check"
  mcp   = ["contacts"]                 # the servers its code calls
}
hook "known-recipients" {
  on    = "pre_tool"
  tools = ["mail.send"]
  run   { spawn = "recipient-check" }
}
```

```ts
async function main(msg, ctx) {
  const { input, agent } = JSON.parse(msg.content);    // the hook's question
  const c = JSON.parse(await tools.contacts.lookup({ email: input.args.to, tenant: agent.tenant }));
  return c ? { decision: "allow" } : { decision: "ask", reason: input.args.to + " is unknown" };
}
```

- **Hooks:** a `spawn` hook whose mixture (or type) is a script type gets the question itself as its message, JSON (`{hook, point, agent, input}`), instead of a model's instructions. Its returned object is the outcome. Timeouts, `on_lost` and recovery are as for any hook.
- **Routes:** `deliver { spawn = "<script mixture>", prompt = … }`: `msg.content` is what `prompt` gives (say the event as JSON). It delivers by its own calls (`agent.send`, tools); what it returns goes to the route, as an agent's answer does.

### From outside

External MCP clients and apps reach the same engine through ops in the registry (so REST, `/mcp` and the CLI all get them):

- `run_script { mixture, code, tenant?, wait_ms? }` (operator): a short-lived script agent of `mixture` (one with `scripting`) runs `code` with that mixture's tools, hooks and approvals. It waits up to `wait_ms` (default 30 s, at most 120 s) and returns `{agent, done, result?}`. A run still waiting by then (an approval, a `sleep`, a client tool) is followed with `watch_agent` and `answer`.
- `script_skill { mixture, name }` and `search_tools { mixture, query }` (viewer) answer as `scripting.get_skill` and `scripting.search` do for that mixture's agents.

### Where the code goes

- `core` (`scripting.rs`, `agent.rs`): the events and call states, answering `get_skill`, the guides, the TypeScript declarations of an agent's tools, and the prelude. Pure, like the rest of the state machine.
- `crates/script` (no I/O; the node supplies every result): the driver around zapcode (start, suspend, resume, replay with its checks), the host answers, `re.*`, limits.
- The node: the script host (`scripting.run`, `ResumeScript`, `__now`, `__random`, `__think`), the interpreters it keeps in memory.
- The hub: `scripting.search`, `sleep`'s timers, the ops, the `scripting` MCP type in the cluster and the spec, the question as JSON for script hooks.

## Senses, streams and the switchboard

### Events and blobs (durable)

A sense emits **events**: `{ id, sense, at, data }`. `data` is JSON. Large payloads go into the **blob store** (Postgres `blobs` table, 64 MiB limit per blob): a sense writes `{"$blob": {"base64": …, "mime": …}}` anywhere in its output, and the node uploads the bytes and replaces that object with `"blob:<sha256>"` before sending the event. Blobs are content-addressed and read via `blob_get` (API: base64; `GET /v1/blobs/<hash>/raw`: bytes; agents: the `blob_get` tool, text as-is or base64, cut at 256 KiB). `blob_put` stores one from a client. A blob is deleted 7 days after it was last stored or read, unless an agent's log mentions it (`blob:<sha256>` in any event: a picture it saw, a reference it was sent); those stay with the history.

### Streams (ephemeral)

A sense whose source declares `stream = "<format>"` publishes a **binary stream** named after the sense instead of events.

- A sense with `source { stream = "<name>" }` subscribes to it.
- On the same node, streams are in-process pipes. Across nodes, the hub relays them over a dedicated WebSocket per node (`/streams?node=…&token=…&subscribe=a,b`), so audio frames never delay control traffic. Frames are multiplexed as `[name length: u8][name][bytes]`. The cluster view tells each node which streams to send (`relay_out`: published here, subscribed elsewhere) and which to receive (`relay_in`). In-process nodes (`subnet dev`) use the hub's relay directly.
- Streams are bounded (1 MiB buffer per subscriber, drop-oldest) and never logged. Agents never see streams, only events derived from them.

### Sources and stages

- **Sources:**
  - `exec`: a command, restarted with backoff when it exits; JSON lines on stdout become events (other lines become `{"line": …}`), or raw bytes become the stream if `stream` is set.
  - `timer`: events `{"tick": n, "at": ms}`. `file`: events `{"path", "kind": create|modify|remove}` for paths matching `glob`.
  - `stream`: subscribe to another sense's stream.
  - `webhook { path }`: `POST /hooks/<path>` on the node's webhook listener (`subnet node --webhooks <addr>`, or `subnet dev --webhooks <addr>` for all in-process nodes); a JSON body is the event, anything else becomes `{"body": text}`.
  - `timer { every | cron }`
  - `file { path, glob }`: file created/changed events.
- **Stages** run in order on the sense's node (a stream subscriber's first stage must be `exec`, since it gets raw bytes):
  - `exec`: a long-running process; input on stdin (events as JSON lines, or stream bytes), output events as JSON lines. This is where STT, VAD, image models and other pre-processing live.
  - `filter` (CEL → bool) and `map` (CEL → value). CEL sees `event`, and `prev` (the previous event the stage let through; `null` at first).

### Switchboard

The switchboard runs in the hub. For every event it evaluates each `route` whose `from` matches:

CEL expressions in routes see `event` (the event data), `sense`, `at` (unix ms) and `id`; `prompt` and mcp `args` see `event` and `batch` (a list; one element unless batched). JSON integers are CEL `int` and other numbers `double`, so `event.n * 2` works. An expression that fails at runtime drops that event and counts an error; invalid expressions are rejected at apply time.

1. `when` (CEL): drop the event if false.
2. `map` (CEL): reshape the event data.
3. **Flow control**, in this order:
   - `dedupe { key, within }`: drop an event whose key was seen within the window.
   - `debounce`: deliver only the last event of a burst, after the stream has been quiet for the duration.
   - `batch { window, max }`: collect events and deliver them as one (`batch` in CEL).
   - `throttle`: at most N deliveries per interval; excess is dropped and counted.
   - `max_active`: for spawn deliveries, at most N live agents from this route. Excess waits in the route's queue (bounded at 1000, drop-oldest).
4. **Deliver** (a route may have several). Deliveries are sent as `route:<name>`:
   - `spawn = "<mixture>"`, `prompt = CEL`: a new agent per delivery (per batch). Without `prompt` the agent gets the event JSON. The agents' answers are kept at the address `route:<name>` (read them with `peek_mail`).
   - `send = "<resident>"`: an `Inbox` message with the event JSON; the resident's answer also goes to `route:<name>`.
   - `mailbox = "<name>"`: durable queue; agents read it with `mailbox_take`.
   - `mcp { server, tool, args = CEL }`: a direct tool call on any node running the server; idempotent tools are retried (3 attempts). Without `args` the tool gets `{"event", "batch"}`.
   - `max_active` counts a route's spawned agents until their first answer; slots are reserved atomically, excess spawns wait in the route's queue.
   - `freeze = "<hold>"` / `release = "<hold>"`: freeze or release a hold (below).

**Holds (freeze and release).** A route with `hold = "<name>"` delivers through that hold. While the hold is **frozen**, the route's deliveries (after its flow control) are kept in it instead, in the order they came, across all its routes (at most 1000; the oldest go and are counted as dropped); when it's **released**, what it kept is delivered, in that order, and its routes deliver again. Every route through a hold delivers through one lane, in the order dispatched, so a release's backlog always arrives before anything after it. Holds are frozen and released by deliveries (`freeze`, `release`: a route that does so can't itself go through a hold, and its hold must be one some route goes through) or by hand (`freeze_hold`, `release_hold`; `list_holds` shows each hold: frozen, since, how many wait, dropped, its routes). An event's freezes and releases happen before its other deliveries: an event that releases a hold arrives after what the hold kept, and one that freezes it is itself kept. Holds and what they keep are in Postgres (`holds`, `held`), written in order; a new leader picks them up. A use: two residents chatting can be frozen once they've said enough, everything for them (their lines, world events, timers) waiting, and released when a person speaks.

**Grouped events:** an agent type with `group_events = true` gets the events routes `send` it together: everything queued for its next model call from routes becomes one message, grouped by route in the order they first came, each event on its own line (JSON compacted; other text with its line breaks escaped), the groups separated by a blank line:

```
[events from route:chat-to-vesper]
{"from":"alice","text":"hi"}
{"from":"bob","text":"hello"}

[events from route:world-to-vesper]
{"event":"joined","who":"bob","text":"bob came into the room."}
```

Messages from people, agents and replies stay messages of their own. Without it (the default) each event is a message, `[message from route:x]`. It's part of the type (a new version); unset, a type's id is unchanged.

Every delivery is recorded (`deliveries` table: route, payload, one outcome per action) and streamed as a `delivery` notice. Counters per route (seen, filtered, deduped, debounced, throttled, delivered, errors) come from `list_routes`. Route state (throttle windows, dedupe keys, debounce timers, open batches) lives in memory on the leader; after a failover, open batches and debounce windows restart empty.

`inject_event` feeds an event into the switchboard as if a sense had produced it (testing routes, the web UI).

## APIs: one registry, four front-ends

Every operation is defined once in the `ops` crate's typed registry: name, summary, argument and result types (serde + schemars), required role, and optionally a REST route. From the registry the hub serves:

- **REST + RPC API:** `POST /v1/ops/<name>` for every op, plus REST routes where declared, e.g.
  - `GET /v1/agents`, `GET /v1/agents/{id}`
  - `POST /v1/agents` (spawn), `POST /v1/agents/{id}/pause`, `POST /v1/agents/{id}/answer` (a client tool's answer)
  - `GET /v1/cluster`, `PUT /v1/cluster` (apply)
  - `GET /v1/agents/{id}/events` (the log as steps; `raw` adds the entries)
  - `GET /v1/diff?a=&b=` (two runs aligned, with the first divergence and its cause)

  `GET /v1/openapi.json` is the generated OpenAPI 3.1 document; `/v1/docs` renders it.
- **MCP** (`/mcp`): every op a principal's role allows is a tool.
- **CLI:** every op is a `subnet` subcommand (`list_agents` → `subnet list-agents`). Path parameters are positional; an op without path parameters takes its required scalar fields positionally (`subnet spawn <type> <prompt>`). Other fields are flags, and `--json` passes a whole argument object. The CLI calls the REST/RPC API.
- **Events:** `GET /v1/events` (SSE) and `/v1/events/ws` (WebSocket), filtered by `agent`, `tree` (an agent and its descendants), `sense`, `route`, or `agents=true|false`. Each notice has a `kind`: `agent` (`agent`, `ancestors`, `seq`, `event`), `sense` (`sense`, `node`, `id`, `at`, `data`) or `delivery` (`route`, `payload`, `outcomes`). A slow subscriber gets `{"kind":"lagged","missed":n}` instead of blocking the hub.

- **Watching an agent** (`watch_agent`, `GET /v1/agents/{id}/watch`, the MCP tool of the same name): a cursor long-poll for callers that can't hold a stream open. It takes `after`, the cursor from the last call. It returns the transcript entries from there (role, content, tool calls with arguments, the call a result answers), the streamed partial, the agent's state and queued-message count, and `next`. With nothing new it waits (`timeout_ms`, default 25 s, max 120 s) until any event of the agent (a streamed delta included) and then 150 ms more to batch a burst. Without a cursor it answers at once with the last `tail` (default 20) entries. Texts and arguments longer than `max_chars` (default 2000, 0 = no cap) are cut and marked `truncated`. It subscribes to notices before reading, so nothing between the read and the wait is missed. `subnet watch <id>` is built on it: user messages, the answer as it streams, tool calls (→) and results (←), and state changes (·, including what it waits for: an approval, a client's answer, a script run's calls), coloured on a terminal.

The web UI and the TUI use the same API.

## Auth

- Principals are declared in the cluster file: `user`, `client`, `node`. Each has a role:
  - `admin`: apply cluster files, issue tokens, everything else
  - `operator`: spawn, send, pause, resume, cancel, compact, approve, answer, fork, upgrade
  - `viewer`: read only
  - nodes: the node protocol only
- `subnet issue-token <kind> <name>` (admin) creates a random token. The hub stores only its SHA-256.
- The hub's `SUBNET_ADMIN_TOKEN` env var is a built-in `user:root` admin for bootstrap. Without it the hub runs in **open mode** (development): every caller without a known token is `user:root`.
- A principal removed from the cluster file loses access immediately; its tokens stop resolving.
- API and MCP use `Authorization: Bearer <token>`. The web UI exchanges a token for an HTTP-only session cookie (`POST /v1/login`).
- A caller's address is its principal: `user:maciej`, `client:claude`.

## Storage

- Two backends behind one `Db` (`hub/db.rs`): Postgres (`PgPool`, 16 connections) and SQLite (`SqlitePool`). Each query is written once where the SQL is the same (`$N` parameters work in both) and per backend where it isn't (Postgres' `for update skip locked`, `extract(epoch …)`, `regexp_matches`, `now()`).
- Migrations: `migrations/postgres` and `migrations/sqlite`, each run by `sqlx migrate` at connect, kept equivalent: the same tables and columns (a test compares them). SQLite's types: JSON as text, uuids as 16-byte blobs, times as unix seconds (milliseconds for `deliveries.at` and `holds.since`), `integer primary key autoincrement` for serials.
- SQLite runs in WAL mode with foreign keys on, through **one connection**: every query is serialised, so writers never meet `SQLITE_BUSY` (a reader pool beside one writer if it's ever too slow). Blob GC there scans the events with `instr` instead of a regexp.
- High availability works on both (below); with SQLite the hubs must share the file, i.e. run on one machine.

## High availability

- Hubs share one database. With Postgres each hub competes for `pg_try_advisory_lock` on a dedicated connection (retrying every 200 ms); with SQLite for an exclusive lock on `<file>.hub-lock` (`File::try_lock`; a database in memory belongs to its process alone). The holder is the **leader**.
- On winning, the leader bumps `hub_leader.term`, records its advertised URL (`subnet hub --advertise <url>`, default `http://<listen>`), loads all state from the database, and serves. Nodes and clients reconnect to it; agents get new epochs on placement as usual.
- **Fencing:** every event append checks, in the same transaction, that `hub_leader.term` is still this hub's term. A deposed leader (lost its lock connection, partitioned) can't write agent logs even if other connections still work; its first refused write makes it step down.
- A leader that loses its lock connection (Postgres), or is fenced, steps down: it drops all in-memory state, closes node connections, and becomes a standby again.
- **Standbys** answer every request with `503` and `x-subnet-leader: <url>` when they know the leader. The API client and nodes take a comma-separated list of hub URLs, follow the hint, and otherwise rotate through the list.
- `Hub::open` (single hub, tests) waits to lead; `subnet hub` starts as a standby and leads once elected. `shutdown` releases leadership.
- Route state (throttle windows, open batches, debounce timers) is in memory and restarts empty on the new leader.
- **Sharding later:** all hub state access goes through `Hub` methods and the commit/placement work queue, so a future shard router can own a subset of agents per hub.

## Web UI

Vue 3 + Parcel, in `webui/`, embedded into the binary (`rust-embed`, cargo feature `webui`, on by default) and served at `/` (unknown paths get the app). The build embeds `webui/dist` if you've built it (`npm run build`). Otherwise, as in a git dependency's checkout, the build script builds the UI into cargo's `OUT_DIR` when npm is on PATH (`SUBNET_WEBUI_BUILD=0` skips that). Without npm it embeds a page saying the UI isn't built; the Rust build never needs node. Sign-in: `POST /v1/login {token}` sets an HttpOnly, SameSite=Strict session cookie that the API, MCP and event stream accept (`EventSource` can't send headers); `POST /v1/logout` clears it. Pure logic (park layout, notice folding) lives in `webui/src/lib` and is tested with `node --test`.

- **Design:** monochrome and dark. Black background, white/grey text, no colour. State is shown by glyph and pattern: `●` thinking, `▣` tools, `○` idle, `‖` paused, `✕` failed, `·` cancelled. Monospace type throughout.
- **Views:**
  - **Park:** agents laid out as *plots*. Each root agent and its descendants form a bordered block (a tree in spawn order), and plots flow in a responsive grid with live plots first. Tiles show glyph, type, a token bar and the last line of output (streaming, else the last answer), updating live from the event stream. A text filter matches type, id, phase, node and "paused". `#park/<id>` opens an agent.
  - **Agent panel:** live transcript with the streaming partial, tool calls and results, pending approval (approve/deny), client tools' calls waiting for an answer (each with its input, a text box to answer, and an error button), script runs (calls made, running or what each waits for), a failed agent's reason (`error`) with resume, pause (safe/quick/hard), resume, compact, fork, cancel, an upgrade button when the agent is outdated (the park marks it ⇡), and a message box.
  - **Senses:** live event feed per sense, and stream status (rate, subscribers).
  - **Switchboard:** routes with counters (matched, dropped, throttled, delivered), the holds (frozen or open, how many wait, a freeze/release button), and the latest deliveries.
  - **Cluster:** nodes and what they run, current spec version, diff and apply (admin), history.
  - **Inbox:** mail for the logged-in principal.
  - **Replay:** the flight recorder. One agent's log as a timeline (time, kind, label, preview) to scrub with a slider or by clicking a step, the state at that point (phase, messages, task, last answer) and **fork from here**. Pick a second agent and the two runs are shown side by side, aligned row by row — ` ` same, `~` changed, `-` only the first, `+` only the second — with the first divergence, its cause, the similarity, and a click that scrubs the first run to that row.

## TUI

`subnet tui` (ratatui), built on the same API and event stream:

- a park view: plots as headed groups, agents as tree rows with glyph, type, token bar and last line (`?`: waiting for an approval or a client's answer)
- an agent pane: transcript, streaming partial, pending approval and client calls (with the `subnet answer` command to give one), script runs and what they wait for, scrolled to the end
- keys: `j`/`k` select, `s`/`q`/`h` pause safe/quick/hard, `r` resume, `x` cancel, `c` compact, `a`/`d` approve/deny, `m` message, `f` fork, `esc` quit

State and key handling (`tui::App`) are pure and tested; rendering is tested against ratatui's `TestBackend`.

## Crates

| crate | purpose |
|---|---|
| `core` | chat types, events, phases, `Agent::apply`, wire protocol, built-in tool defs. No I/O. |
| `llm` | OpenAI-compatible streaming client: retries, usage, partial continuation. |
| `ops` | typed operation registry → MCP server, REST/RPC router + OpenAPI, clap CLI. |
| `cluster` | HCL cluster files: parsing, validation, hashing, diff. No I/O. |
| `switchboard` | CEL evaluation, flow control and route state. No I/O. |
| `script` | durable TypeScript scripts on the vendored zapcode: the driver (start, resume, replay with its checks), `re.*`, the engine gate. No I/O. |
| `subnet` | hub, node (executors, MCP hosting, senses, streams), API/ops wiring, CLI, TUI, embedded web UI. |

[personality-example/](personality-example/) is a worked example built on these crates: Vesper, a virtual personality in a 3D room, with its own [DESIGN.md](personality-example/DESIGN.md). Its crates share this workspace.

## Not in scope yet

- **Sharded active-active hubs** (the structure is prepared, see HA).
- **Direct node-to-node streams.** Streams are relayed through the hub.
- **Per-user visibility of agents.** Every principal sees every agent; roles only gate actions.

## Status

Everything in this document is implemented, except what "Not in scope yet" lists:

- **Agents:** core state machine (pause modes, recovery, approval, children, budgets, parallel tools, compaction), approval requests and client tools' calls as logged events, client tools (`client_tool`, `answer`), vision (images from tools, converted and attached for models that see; blob arguments), tenants and per-tenant MCP servers, snapshots, forks (with tree), upgrades onto a type's new version (residents automatically, when used), internal and external executors.
- **Hub:** sequencer, placement with dormancy and eviction, cold dormant agents (out of memory until used), epoch fencing, reports, mailboxes, residents, MCP routing with mixture ACLs, blob store, active-standby HA with term fencing; Postgres and SQLite stores.
- **Cluster files:** parsing, validation, `file()`, identities, node views, diff, versions and rollback.
- **Nodes:** pull-based configuration, credential resolution, MCP hosting, senses (all sources and stages), stream relay.
- **Switchboard:** CEL, flow control, all delivery kinds, holds (freeze and release, kept in the database), deliveries log.
- **Hooks:** every point (pre_tool, post_tool, on_message, on_turn_end, on_report, pre_compact), run by MCP, URL (with an optional credential) or agent, `when`, timeouts and `on_lost`, recovery after restarts, `settle_hook` (op, web UI, TUI), call reasons (`_reason` for hooks, never for the tool).
- **Surfaces:** ops registry (REST/RPC + OpenAPI + docs, MCP, CLI, client), principals/roles/tokens, event stream (SSE/WS), web UI, TUI.
- **Scripts:** the `scripting` MCP (`run`, `get_skill`, `search`), runs journaled in the state machine and governed call by call, the vendored zapcode with its patches and the engine gate, the driver with replay, the node's script host, `sleep`, timers on the durable sleep and `ctx.think`, script agent types, script hooks and routes, `run_script`/`script_skill`/`search_tools`, and runs in the web UI, TUI and `subnet watch`.
- **Flight recorder:** steps (`events`), scrub (`transcript` with `at`), two runs aligned (`diff`) with the first divergence and its cause; the web UI's replay tab, including fork-from-here.

When something in this document changes, the change and its status land in the same commit.
