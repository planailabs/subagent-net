//! Cluster files: HCL documents describing principals, agent types, MCP
//! servers, mixtures, residents, senses and switchboard routes. Parsing,
//! validation, type identity (hashes), per-node views and diffs. No I/O.

mod time;

use std::collections::{BTreeMap, BTreeSet};

use indexmap::IndexMap;
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use subnet_core::agent::Budget;

pub use time::{Dur, Rate};

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum Error {
    #[error("{file}: {msg}")]
    Parse { file: String, msg: String },
    #[error("{0}")]
    Invalid(String),
}

fn invalid<T>(m: impl Into<String>) -> Result<T, Error> {
    Err(Error::Invalid(m.into()))
}

/// The name of the file that `file(path)` in the cluster file `base` reads:
/// `path` relative to `base`'s directory (unless absolute), `/`-separated,
/// with `.` and `..` resolved. `\` counts as a separator too, so names from
/// any OS match. The CLI names the files it sends this way.
pub fn resolve_file(base: &str, path: &str) -> String {
    let absolute = path.starts_with(['/', '\\']) || path.as_bytes().get(1) == Some(&b':');
    let dir = base.rfind(['/', '\\']).map_or("", |i| &base[..=i]);
    normalize_path(&if absolute { path.to_string() } else { format!("{dir}{path}") })
}

fn normalize_path(p: &str) -> String {
    let p = p.replace('\\', "/");
    let mut out: Vec<&str> = Vec::new();
    for (i, seg) in p.split('/').enumerate() {
        match seg {
            "" if i > 0 => {}
            "." => {}
            ".." if out.last().is_some_and(|s| !s.is_empty() && *s != "..") => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    out.join("/")
}

/// The files that `file("…")` calls in the cluster file `name` read, as
/// [`resolve_file`] names them.
pub fn file_refs(name: &str, text: &str) -> Result<Vec<String>, Error> {
    let perr = |msg: String| Error::Parse { file: name.to_string(), msg };
    let mut body: hcl::Body = text.parse().map_err(|e: hcl::Error| perr(e.to_string()))?;
    let mut refs = Vec::new();
    inline_files(&mut body, name, &mut |p| {
        refs.push(p.to_string());
        Ok(None)
    })
    .map_err(perr)?;
    refs.sort();
    refs.dedup();
    Ok(refs)
}

/// Hands every `file("…")` in `body` (resolved against `base`) to `f`, and
/// replaces the call by the string `f` returns. A call is a whole value, or
/// one inside an array, object, parentheses or another call; anywhere else
/// (a condition, an operation, a `for`) it couldn't be replaced, so it's an
/// error. ponytail: calls inside `"${…}"` templates aren't seen.
fn inline_files(body: &mut hcl::Body, base: &str, f: &mut dyn FnMut(&str) -> Result<Option<String>, String>) -> Result<(), String> {
    fn expr(e: &mut hcl::Expression, ok: bool, base: &str, f: &mut dyn FnMut(&str) -> Result<Option<String>, String>) -> Result<(), String> {
        use hcl::Expression as E;
        match e {
            E::FuncCall(c) if c.name.namespace.is_empty() && c.name.name.as_str() == "file" => {
                let [E::String(path)] = c.args.as_slice() else {
                    return Err("file() takes one string, the file's path".into());
                };
                if !ok {
                    return Err(format!("file({path:?}) must be a whole value, not part of a condition, an operation or a for"));
                }
                if let Some(text) = f(&resolve_file(base, path))? {
                    *e = E::String(text);
                }
            }
            E::FuncCall(c) => c.args.iter_mut().try_for_each(|a| expr(a, ok, base, f))?,
            E::Array(items) => items.iter_mut().try_for_each(|a| expr(a, ok, base, f))?,
            E::Object(o) => o.values_mut().try_for_each(|a| expr(a, ok, base, f))?,
            E::Parenthesis(a) => expr(a, ok, base, f)?,
            E::Conditional(c) => {
                [&mut c.cond_expr, &mut c.true_expr, &mut c.false_expr].into_iter().try_for_each(|a| expr(a, false, base, f))?
            }
            E::Operation(op) => match op.as_mut() {
                hcl::expr::Operation::Unary(u) => expr(&mut u.expr, false, base, f)?,
                hcl::expr::Operation::Binary(b) => {
                    expr(&mut b.lhs_expr, false, base, f)?;
                    expr(&mut b.rhs_expr, false, base, f)?;
                }
            },
            E::ForExpr(fe) => {
                expr(&mut fe.collection_expr, false, base, f)?;
                expr(&mut fe.value_expr, false, base, f)?;
                for a in fe.key_expr.iter_mut().chain(fe.cond_expr.iter_mut()) {
                    expr(a, false, base, f)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    for s in body.iter_mut() {
        match s {
            hcl::Structure::Attribute(a) => expr(&mut a.expr, true, base, f)?,
            hcl::Structure::Block(b) => inline_files(&mut b.body, base, f)?,
        }
    }
    Ok(())
}

/// A single `x { … }` block or several of them.
fn one_or_many<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany<T> {
        Many(Vec<T>),
        One(T),
    }
    Ok(match OneOrMany::deserialize(d)? {
        OneOrMany::Many(v) => v,
        OneOrMany::One(t) => vec![t],
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Operator,
    Admin,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrincipalDef {
    pub role: Role,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NodeDef {
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// Agents this node runs at once.
    #[serde(default = "default_capacity")]
    pub capacity: u32,
}

fn default_capacity() -> u32 {
    16
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    /// Env var on the node holding the API key.
    #[serde(default)]
    pub env: Option<String>,
    pub base_url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Executor {
    #[serde(default)]
    pub internal: bool,
    /// External executor speaking the runner protocol on stdio.
    #[serde(default)]
    pub command: Option<Vec<String>>,
}

impl Executor {
    pub fn is_external(&self) -> bool {
        self.command.is_some()
    }
}

/// `grep_results`: a limit, or a limit and the tools never cut.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum GrepResults {
    Over(usize),
    Block {
        over: usize,
        /// `<mcp>.<tool>` patterns (`*` for any run of characters).
        #[serde(default)]
        except: Vec<String>,
    },
}

impl GrepResults {
    pub fn over(&self) -> usize {
        match self {
            GrepResults::Over(n) | GrepResults::Block { over: n, .. } => *n,
        }
    }

    pub fn except(&self) -> &[String] {
        match self {
            GrepResults::Over(_) => &[],
            GrepResults::Block { except, .. } => except,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentDef {
    #[serde(default)]
    pub description: String,
    /// Its model's endpoint (a script type without `ctx.think` needs none).
    #[serde(default)]
    pub credential: Credential,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub params: Map<String, Value>,
    /// Endpoint can continue a trailing assistant message.
    #[serde(default)]
    pub prefill: bool,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default)]
    pub executor: Executor,
    /// Nodes that run this type.
    pub nodes: Vec<String>,
    /// Mixtures (or agent types) agents of this type may spawn.
    #[serde(default)]
    pub spawns: Vec<String>,
    #[serde(default)]
    pub budget: Budget,
    /// Tools needing approval: built-ins or `<mcp>.<tool>`.
    #[serde(default)]
    pub approve: Vec<String>,
    /// Conversation compaction (on unless `enabled = false`).
    #[serde(default, skip_serializing_if = "CompactDef::is_default")]
    pub compact: CompactDef,
    /// The model sees images (`vision = {}` for the defaults).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<subnet_core::agent::Vision>,
    /// Events from routes reach the model in one message per call, grouped
    /// by route, one JSON line each.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub group_events: bool,
    /// Its agents get `search_history`: their whole conversation, the parts
    /// summarised away too, searchable.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub search_history: bool,
    /// Its agents' tool results longer than this many characters reach the
    /// model cut, with a note, and `grep_result` searches them whole
    /// (`grep_results = 12000`, or `{ over = 12000, except = ["*.read_book"] }`:
    /// those tools' results are never cut).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grep_results: Option<GrepResults>,
    /// Hooks (`hook` blocks) deciding at points of its agents' loop, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<String>,
    /// Every tool its agents are offered takes an optional `_reason` (why
    /// the call is made): hooks get it as `reason`, the transcript keeps it,
    /// and the tool never sees it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub call_reasons: bool,
    /// Its agents reach only agents of their own tenant: `send_message` to
    /// another tenant's agent (or to any other address) is refused,
    /// `list_agents` shows only theirs, and mailboxes are off. For a hub that
    /// serves many users' agents (a chat backend), so one user's agent can't
    /// reach another's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub isolated: bool,
    /// Tools answered by whoever drives its agents, not by a node
    /// (`client_tool "name" { … }`): a call waits for `answer`.
    #[serde(default, rename = "client_tool", skip_serializing_if = "IndexMap::is_empty")]
    pub client_tools: IndexMap<String, ClientToolDef>,
    /// A script type: its turns run this TypeScript (which defines
    /// `main(msg, ctx)`) instead of its model; the model is only for
    /// `ctx.think`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
}

/// `client_tool "name" { description, input_schema }` in an agent block:
/// a tool the model sees like any other (eager), answered by whoever drives
/// the agent (`answer`) instead of a node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClientToolDef {
    #[serde(default)]
    pub description: String,
    /// JSON schema of its arguments: an HCL object, a JSON text, or
    /// `jsonencode({…})`. Default: an object without properties.
    #[serde(default = "ClientToolDef::any_object")]
    pub input_schema: Value,
}

impl ClientToolDef {
    fn any_object() -> Value {
        serde_json::json!({"type": "object", "properties": {}})
    }

    /// The tool as agents are offered it.
    pub fn tool(&self, name: &str) -> subnet_core::chat::ToolDef {
        subnet_core::chat::ToolDef { name: name.to_string(), description: self.description.clone(), parameters: self.input_schema.clone() }
    }

    /// `input_schema` as an object: a JSON text (or what `jsonencode(…)`
    /// came as, which HCL here doesn't evaluate) is read.
    fn normalize(&mut self) -> Result<(), String> {
        if let Value::String(text) = &self.input_schema {
            let t = text.trim();
            self.input_schema = match t.strip_prefix("${jsonencode(").and_then(|r| r.strip_suffix(")}")) {
                Some(inner) => {
                    let v: Map<String, Value> = hcl::from_str(&format!("v = {inner}\n")).map_err(|e| format!("jsonencode: {e}"))?;
                    v.get("v").cloned().unwrap_or_default()
                }
                None => serde_json::from_str(t).map_err(|e| format!("input_schema isn't JSON: {e}"))?,
            };
        }
        match &self.input_schema {
            Value::Object(o) if o.get("type").is_none_or(|t| t == "object") => Ok(()),
            _ => Err("input_schema must be a JSON schema of an object (type = \"object\")".into()),
        }
    }
}

/// `hook "name" { ... }`: a decision made outside an agent at a point of
/// its loop (see subnet_core::hooks).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HookDef {
    pub on: subnet_core::hooks::HookPoint,
    /// pre_tool, post_tool: the tools it's for (patterns with `*`; none: all).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// on_message: the senders it's for (`user:*`, `route:chat-*`; none: all).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub from: Vec<String>,
    /// CEL over `point`, `input`, `agent`: false allows without running it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    pub run: HookRunDef,
    /// How long it may take (default 30s); then `on_lost` decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<Dur>,
    #[serde(default)]
    pub on_lost: subnet_core::hooks::OnLost,
    /// Safe to run again when its run was lost (a restart).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub idempotent: bool,
    /// on_turn_end: how often it may continue one turn (default 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_continue: Option<u32>,
    /// `run { url }`: a header the hub sends so the receiver can tell it's
    /// the hub asking (`{ header, env, prefix }`, as for HTTP MCP servers;
    /// `env` is read from the hub's environment).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<subnet_core::hooks::Credential>,
}

/// Where a hook runs: exactly one of these.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HookRunDef {
    /// A tool of an MCP server (`{ server, tool }`), on any node running it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpCall>,
    /// An HTTP endpoint the hub POSTs the question to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// A mixture (or agent type) asked to decide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpCall {
    pub server: String,
    pub tool: String,
}

impl HookDef {
    /// The hook as an agent's spec has it.
    pub fn spec(&self, name: &str) -> subnet_core::hooks::HookSpec {
        use subnet_core::hooks::{HookRun, HookSpec};
        let run = match (&self.run.mcp, &self.run.url, &self.run.spawn) {
            (Some(m), _, _) => HookRun::Mcp { server: m.server.clone(), tool: m.tool.clone() },
            (_, Some(u), _) => HookRun::Url { url: u.clone(), credential: self.credential.clone() },
            (_, _, Some(m)) => HookRun::Spawn { mixture: m.clone() },
            _ => unreachable!("validated: exactly one"),
        };
        HookSpec {
            name: name.to_string(),
            on: self.on,
            matches: if self.tools.is_empty() { self.from.clone() } else { self.tools.clone() },
            when: self.when.clone(),
            run,
            timeout_ms: self.timeout.map_or(30_000, |d| d.0.as_millis() as u64),
            on_lost: self.on_lost,
            idempotent: self.idempotent,
            max_continue: self.max_continue.unwrap_or(3),
        }
    }
}

/// `compact { ... }` of an agent: when a model call's context reaches
/// `at_tokens`, all but the task and the last `keep` messages are replaced
/// by a summary the model writes, following the built-in instructions and
/// the type's own `instructions` (what else its summaries keep), or the
/// type's own `prompt` in place of the built-in ones (a short contract,
/// "answer with the summary only", always follows). External executors
/// never compact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct CompactDef {
    pub enabled: bool,
    pub at_tokens: u64,
    pub keep: usize,
    /// Added to the summariser's instructions for this type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    /// Replaces the summariser's built-in instructions for this type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

impl Default for CompactDef {
    fn default() -> Self {
        Self { enabled: true, at_tokens: 96_000, keep: 8, instructions: None, prompt: None }
    }
}

impl CompactDef {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// What agents of a type get, if anything.
    pub fn spec(&self, executor: &Executor) -> Option<subnet_core::agent::Compact> {
        let text = |t: &Option<String>| t.as_deref().map(str::trim).filter(|i| !i.is_empty()).map(String::from);
        (self.enabled && !executor.is_external()).then(|| subnet_core::agent::Compact { at_tokens: self.at_tokens, keep: self.keep, instructions: text(&self.instructions), prompt: text(&self.prompt) })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpCredential {
    /// HTTP header to send, e.g. `Authorization`.
    pub header: String,
    /// Env var on the node holding the value.
    pub env: String,
    #[serde(default)]
    pub prefix: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpDef {
    #[serde(default)]
    pub description: String,
    /// Stdio server command.
    #[serde(default)]
    pub command: Option<Vec<String>>,
    /// Environment for the stdio server; `$VAR` reads the node's env.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Streamable-HTTP server URL.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub credential: Option<McpCredential>,
    pub nodes: Vec<String>,
    /// Tools safe to re-run after a crash interrupted them.
    #[serde(default)]
    pub idempotent: Vec<String>,
    /// Agents see only this server's tool names until they load them
    /// (`load_tools`, or a mixture's router). `false`: full schemas always.
    #[serde(default = "yes")]
    pub lazy: bool,
    /// One server per tenant (a stdio command): `${TENANT}` in `env` is the
    /// tenant of the agent calling. Started on first use, stopped when idle.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub per_tenant: bool,
    /// The tenant of the instance that lists the tools and serves agents
    /// without a tenant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tenant: Option<String>,
    /// How long it may take to start and list its tools (default 45s); then
    /// the node reports it unavailable instead of waiting on it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_timeout: Option<crate::time::Dur>,
}

fn yes() -> bool {
    true
}

/// Pre-loads lazy tools that match a message (embedding similarity between
/// the message and the tools' names and descriptions).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouterDef {
    /// At most this many tools per message.
    #[serde(default = "RouterDef::default_top_k")]
    pub top_k: usize,
    /// Cosine similarity a tool needs. e5 squeezes scores into a narrow high
    /// band (unrelated ≈ 0.75, related ≈ 0.8), so this is a coarse filter:
    /// a wrong pre-load costs a few schema tokens, a missed one is still a
    /// `load_tools` away.
    #[serde(default = "RouterDef::default_min_score")]
    pub min_score: f32,
}

impl RouterDef {
    fn default_top_k() -> usize {
        3
    }
    fn default_min_score() -> f32 {
        0.78
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MixtureDef {
    #[serde(default)]
    pub description: String,
    pub agent: String,
    #[serde(default)]
    pub mcp: Vec<String>,
    /// Mailboxes agents of this mixture may read.
    #[serde(default)]
    pub mailboxes: Vec<String>,
    /// Pre-load matching lazy tools for every message sent to its agents.
    #[serde(default)]
    pub router: Option<RouterDef>,
    /// Limits of its agents' scripts (with `scripting` in `mcp`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scripting: Option<subnet_core::scripting::Limits>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResidentDef {
    /// Mixture (or agent type) to run.
    pub mixture: String,
    /// First message when the resident is created.
    #[serde(default)]
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Webhook {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Timer {
    #[serde(default)]
    pub every: Option<Dur>,
    #[serde(default)]
    pub cron: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FileWatch {
    pub path: String,
    #[serde(default)]
    pub glob: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Source {
    #[serde(default)]
    pub exec: Option<Vec<String>>,
    /// With `exec`: the binary format the command writes (the sense publishes
    /// a stream). Alone: the name of a sense whose stream to subscribe to.
    #[serde(default)]
    pub stream: Option<String>,
    #[serde(default)]
    pub webhook: Option<Webhook>,
    #[serde(default)]
    pub timer: Option<Timer>,
    #[serde(default)]
    pub file: Option<FileWatch>,
}

/// What a source is, after validation.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceKind<'a> {
    Exec(&'a [String]),
    /// `exec` whose stdout is a binary stream of this format.
    ExecStream(&'a [String], &'a str),
    Subscribe(&'a str),
    Webhook(&'a Webhook),
    Timer(&'a Timer),
    File(&'a FileWatch),
}

impl Source {
    pub fn kind(&self) -> Result<SourceKind<'_>, String> {
        let n = [self.exec.is_some(), self.webhook.is_some(), self.timer.is_some(), self.file.is_some()]
            .iter()
            .filter(|b| **b)
            .count();
        match (n, &self.exec, &self.stream) {
            (1, Some(e), Some(f)) => Ok(SourceKind::ExecStream(e, f)),
            (1, Some(e), None) => Ok(SourceKind::Exec(e)),
            (0, None, Some(s)) => Ok(SourceKind::Subscribe(s)),
            (1, None, None) => Ok(if let Some(w) = &self.webhook {
                SourceKind::Webhook(w)
            } else if let Some(t) = &self.timer {
                SourceKind::Timer(t)
            } else {
                SourceKind::File(self.file.as_ref().unwrap())
            }),
            (1, None, Some(_)) => Err("`stream` goes with `exec` (publish) or alone (subscribe)".into()),
            _ => Err("source needs exactly one of exec, stream, webhook, timer, file".into()),
        }
    }

    /// Stream format if this source publishes a stream.
    pub fn publishes(&self) -> Option<&str> {
        match self.kind() {
            Ok(SourceKind::ExecStream(_, f)) => Some(f),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Stage {
    #[serde(default)]
    pub exec: Option<Vec<String>>,
    /// CEL → bool; sees `event` and `prev`.
    #[serde(default)]
    pub filter: Option<String>,
    /// CEL → new event data.
    #[serde(default)]
    pub map: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SenseDef {
    #[serde(default)]
    pub description: String,
    pub node: String,
    pub source: Source,
    #[serde(default)]
    pub stage: IndexMap<String, Stage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub window: Dur,
    #[serde(default)]
    pub max: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Dedupe {
    /// CEL → key.
    pub key: String,
    pub within: Dur,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpDeliver {
    pub server: String,
    pub tool: String,
    /// CEL → argument object.
    #[serde(default)]
    pub args: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Deliver {
    #[serde(default)]
    pub spawn: Option<String>,
    /// CEL → string; with `spawn`.
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub send: Option<String>,
    #[serde(default)]
    pub mailbox: Option<String>,
    #[serde(default)]
    pub mcp: Option<McpDeliver>,
    /// Freezes a hold: routes through it keep their deliveries until it's released.
    #[serde(default)]
    pub freeze: Option<String>,
    /// Releases a hold: what it kept is delivered, in order.
    #[serde(default)]
    pub release: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteDef {
    pub from: String,
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub map: Option<String>,
    #[serde(default)]
    pub throttle: Option<Rate>,
    #[serde(default)]
    pub debounce: Option<Dur>,
    #[serde(default)]
    pub batch: Option<Batch>,
    #[serde(default)]
    pub dedupe: Option<Dedupe>,
    #[serde(default)]
    pub max_active: Option<u32>,
    /// A hold this route's deliveries go through: while it's frozen they
    /// wait in it (see `freeze`/`release`).
    #[serde(default)]
    pub hold: Option<String>,
    #[serde(deserialize_with = "one_or_many")]
    pub deliver: Vec<Deliver>,
}

/// A whole cluster description.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Cluster {
    #[serde(default, rename = "user")]
    pub users: IndexMap<String, PrincipalDef>,
    #[serde(default, rename = "client")]
    pub clients: IndexMap<String, PrincipalDef>,
    #[serde(default, rename = "node")]
    pub nodes: IndexMap<String, NodeDef>,
    #[serde(default, rename = "agent")]
    pub agents: IndexMap<String, AgentDef>,
    #[serde(default, rename = "mcp")]
    pub mcps: IndexMap<String, McpDef>,
    #[serde(default, rename = "mixture")]
    pub mixtures: IndexMap<String, MixtureDef>,
    #[serde(default, rename = "resident")]
    pub residents: IndexMap<String, ResidentDef>,
    #[serde(default, rename = "sense")]
    pub senses: IndexMap<String, SenseDef>,
    #[serde(default, rename = "route")]
    pub routes: IndexMap<String, RouteDef>,
    #[serde(default, rename = "hook", skip_serializing_if = "IndexMap::is_empty")]
    pub hooks: IndexMap<String, HookDef>,
}

const KINDS: &[&str] = &["user", "client", "node", "agent", "mcp", "mixture", "resident", "sense", "route", "hook"];

impl Cluster {
    /// Parses and validates one or more files (`(name, text)`); their blocks
    /// are merged and a name may be declared only once per kind.
    ///
    /// A file that an HCL file names in `file("…")` is that call's text
    /// (see [`resolve_file`]); every other file is HCL.
    pub fn parse(files: &[(&str, &str)]) -> Result<Self, Error> {
        let parsed: Vec<_> = files.iter().map(|(name, text)| (*name, text.parse::<hcl::Body>())).collect();
        let mut named = BTreeSet::new();
        for (name, body) in &parsed {
            if let Ok(body) = body {
                let mut body = body.clone();
                inline_files(&mut body, name, &mut |path| {
                    named.insert(path.to_string());
                    Ok(None)
                })
                .map_err(|msg| Error::Parse { file: name.to_string(), msg })?;
            }
        }
        let data: BTreeMap<String, &str> =
            files.iter().map(|(n, t)| (normalize_path(n), *t)).filter(|(n, _)| named.contains(n)).collect();
        let mut seen: BTreeMap<(String, String), String> = BTreeMap::new();
        let mut merged = Cluster::default();
        for (name, body) in parsed {
            if data.contains_key(&normalize_path(name)) {
                continue;
            }
            let perr = |msg: String| Error::Parse { file: name.to_string(), msg };
            let mut body = body.map_err(|e| perr(e.to_string()))?;
            inline_files(&mut body, name, &mut |path| match data.get(path) {
                Some(text) => Ok(Some(text.to_string())),
                None => Err(format!("file({path:?}): no such file among the applied ones")),
            })
            .map_err(perr)?;
            for s in body.iter() {
                match s {
                    hcl::Structure::Attribute(a) => {
                        return Err(perr(format!("unexpected top-level attribute {:?}", a.key.as_str())));
                    }
                    hcl::Structure::Block(b) => {
                        let kind = b.identifier.as_str().to_string();
                        if !KINDS.contains(&kind.as_str()) {
                            return Err(perr(format!("unknown block {kind:?} (expected one of {})", KINDS.join(", "))));
                        }
                        let [label] = b.labels.as_slice() else {
                            return Err(perr(format!("{kind} block needs exactly one name label")));
                        };
                        let label = label.as_str().to_string();
                        if let Some(prev) = seen.insert((kind.clone(), label.clone()), name.to_string()) {
                            return Err(perr(format!("{kind} {label:?} already declared in {prev}")));
                        }
                    }
                }
            }
            let c: Cluster = hcl::from_body(body).map_err(|e| perr(e.to_string()))?;
            merged.users.extend(c.users);
            merged.clients.extend(c.clients);
            merged.nodes.extend(c.nodes);
            merged.agents.extend(c.agents);
            merged.mcps.extend(c.mcps);
            merged.mixtures.extend(c.mixtures);
            merged.residents.extend(c.residents);
            merged.senses.extend(c.senses);
            merged.routes.extend(c.routes);
            merged.hooks.extend(c.hooks);
        }
        for (name, a) in &mut merged.agents {
            for (t, d) in &mut a.client_tools {
                d.normalize().map_err(|e| Error::Invalid(format!("agent {name:?}: client_tool {t:?}: {e}")))?;
            }
        }
        merged.validate()?;
        Ok(merged)
    }

    /// Checks names, references and exclusive options.
    pub fn validate(&self) -> Result<(), Error> {
        let names = self
            .users
            .keys()
            .chain(self.clients.keys())
            .chain(self.nodes.keys())
            .chain(self.agents.keys())
            .chain(self.mcps.keys())
            .chain(self.mixtures.keys())
            .chain(self.residents.keys())
            .chain(self.senses.keys())
            .chain(self.routes.keys());
        for n in names {
            if n.is_empty() || n.contains(['@', ':', '.', '/', ' ']) {
                return invalid(format!("name {n:?} may not be empty or contain @ : . / or spaces"));
            }
        }
        if let Some(k) = self.users.keys().find(|k| self.clients.contains_key(*k)) {
            return invalid(format!("{k:?} is both a user and a client"));
        }
        let node = |ctx: &str, n: &str| -> Result<(), Error> {
            if self.nodes.contains_key(n) { Ok(()) } else { invalid(format!("{ctx}: unknown node {n:?}")) }
        };
        let spawnable = |n: &str| self.mixtures.contains_key(n) || self.agents.contains_key(n);
        for (name, a) in &self.agents {
            if a.grep_results.as_ref().is_some_and(|g| g.over() < 500) {
                return invalid(format!("agent {name:?}: grep_results cuts results at 500 characters or more"));
            }
        }
        for (name, h) in &self.hooks {
            use subnet_core::hooks::{HookPoint, OnLost};
            let ctx = format!("hook {name:?}");
            let n = [h.run.mcp.is_some(), h.run.url.is_some(), h.run.spawn.is_some()].iter().filter(|b| **b).count();
            if n != 1 {
                return invalid(format!("{ctx}: run needs exactly one of mcp, url, spawn"));
            }
            if let Some(m) = &h.run.mcp
                && !self.mcps.contains_key(&m.server)
            {
                return invalid(format!("{ctx}: unknown mcp {:?}", m.server));
            }
            if let Some(m) = &h.run.spawn
                && !spawnable(m)
            {
                return invalid(format!("{ctx}: unknown mixture or agent {m:?}"));
            }
            if let Some(u) = &h.run.url
                && !(u.starts_with("http://") || u.starts_with("https://"))
            {
                return invalid(format!("{ctx}: url must be http(s)"));
            }
            if h.credential.is_some() && h.run.url.is_none() {
                return invalid(format!("{ctx}: credential is for url hooks"));
            }
            if !h.tools.is_empty() && !matches!(h.on, HookPoint::PreTool | HookPoint::PostTool) {
                return invalid(format!("{ctx}: tools only goes with pre_tool and post_tool"));
            }
            if !h.from.is_empty() && h.on != HookPoint::OnMessage {
                return invalid(format!("{ctx}: from only goes with on_message"));
            }
            if h.on_lost == OnLost::Ask && h.on != HookPoint::PreTool {
                return invalid(format!("{ctx}: on_lost = \"ask\" only goes with pre_tool"));
            }
            if h.max_continue.is_some() && h.on != HookPoint::OnTurnEnd {
                return invalid(format!("{ctx}: max_continue only goes with on_turn_end"));
            }
        }
        for (name, a) in &self.agents {
            let ctx = format!("agent {name:?}");
            if a.script.is_none() && (a.model.is_empty() || a.credential.base_url.is_empty()) {
                return invalid(format!("{ctx}: needs a model and a credential's base_url (only a script type can do without)"));
            }
            if a.script.as_deref().is_some_and(|s| !s.contains("main")) {
                return invalid(format!("{ctx}: a script defines main(msg, ctx)"));
            }
            if a.script.is_some() && a.executor.is_external() {
                return invalid(format!("{ctx}: a script type has no executor"));
            }
            if let Some(h) = a.hooks.iter().find(|h| !self.hooks.contains_key(*h)) {
                return invalid(format!("{ctx}: unknown hook {h:?}"));
            }
            if a.nodes.is_empty() {
                return invalid(format!("{ctx}: nodes must not be empty"));
            }
            for n in &a.nodes {
                node(&ctx, n)?;
            }
            for s in &a.spawns {
                if !spawnable(s) {
                    return invalid(format!("{ctx}: spawns unknown mixture or agent {s:?}"));
                }
            }
            if a.compact.enabled && (a.compact.at_tokens == 0 || a.compact.keep == 0) {
                return invalid(format!("{ctx}: compact needs at_tokens and keep above 0"));
            }
            if a.compact.prompt.is_some() && a.compact.instructions.is_some() {
                return invalid(format!("{ctx}: compact has either instructions (added to the built-in ones) or a prompt (replacing them), not both"));
            }
            if a.executor.internal && a.executor.command.is_some() {
                return invalid(format!("{ctx}: executor is either internal or a command"));
            }
            if a.executor.command.as_ref().is_some_and(Vec::is_empty) {
                return invalid(format!("{ctx}: executor command is empty"));
            }
            let builtin: Vec<String> = subnet_core::tools::builtin_tools().into_iter().map(|t| t.name).chain(["load_tools", "call_tool", "search_history", "grep_result"].map(String::from)).collect();
            for t in a.client_tools.keys() {
                if t.is_empty() || t.len() > 64 || !t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                    return invalid(format!("{ctx}: client_tool {t:?}: names are 1-64 of a-z, A-Z, 0-9, _ and -"));
                }
                if builtin.contains(t) {
                    return invalid(format!("{ctx}: client_tool {t:?} has a built-in tool's name"));
                }
            }
        }
        for (name, m) in &self.mcps {
            let ctx = format!("mcp {name:?}");
            match (&m.command, &m.url) {
                (Some(c), None) if !c.is_empty() => {}
                (None, Some(_)) => {}
                _ => return invalid(format!("{ctx}: needs exactly one of command or url")),
            }
            if m.credential.is_some() && m.url.is_none() {
                return invalid(format!("{ctx}: credential is for url servers; use env for stdio"));
            }
            if m.per_tenant && m.command.is_none() {
                return invalid(format!("{ctx}: per_tenant needs a command (each tenant gets its own process)"));
            }
            if m.per_tenant && m.default_tenant.is_none() {
                return invalid(format!("{ctx}: per_tenant needs a default_tenant (its instance lists the tools and serves agents without a tenant)"));
            }
            if m.default_tenant.is_some() && !m.per_tenant {
                return invalid(format!("{ctx}: default_tenant only applies with per_tenant"));
            }
            if m.nodes.is_empty() {
                return invalid(format!("{ctx}: nodes must not be empty"));
            }
            for n in &m.nodes {
                node(&ctx, n)?;
            }
        }
        if self.mcps.contains_key(subnet_core::scripting::MCP) {
            return invalid("mcp \"scripting\" is built in: list it in a mixture's mcp, without an mcp block");
        }
        for (name, x) in &self.mixtures {
            let ctx = format!("mixture {name:?}");
            if !self.agents.contains_key(&x.agent) {
                return invalid(format!("{ctx}: unknown agent {:?}", x.agent));
            }
            if self.agents.contains_key(name) {
                return invalid(format!("{ctx}: an agent type has the same name"));
            }
            for m in &x.mcp {
                // `scripting` is built in: no mcp block.
                if m != subnet_core::scripting::MCP && !self.mcps.contains_key(m) {
                    return invalid(format!("{ctx}: unknown mcp {m:?}"));
                }
            }
            if x.scripting.is_some() && !x.mcp.iter().any(|m| m == subnet_core::scripting::MCP) {
                return invalid(format!("{ctx}: a scripting block needs \"scripting\" in mcp"));
            }
            if let Some(l) = &x.scripting
                && (l.memory_mb == 0 || l.cpu_ms == 0 || l.max_calls == 0)
            {
                return invalid(format!("{ctx}: scripting limits must be above 0"));
            }
            if let Some(r) = &x.router
                && (r.top_k == 0 || !(-1.0..=1.0).contains(&r.min_score))
            {
                return invalid(format!("{ctx}: router needs top_k >= 1 and min_score in -1..1"));
            }
        }
        for (name, r) in &self.residents {
            if !spawnable(&r.mixture) {
                return invalid(format!("resident {name:?}: unknown mixture or agent {:?}", r.mixture));
            }
        }
        for (name, s) in &self.senses {
            let ctx = format!("sense {name:?}");
            node(&ctx, &s.node)?;
            match s.source.kind().map_err(|e| Error::Invalid(format!("{ctx}: {e}")))? {
                SourceKind::Subscribe(from) => match self.senses.get(from) {
                    Some(src) if src.source.publishes().is_some() => {}
                    Some(_) => return invalid(format!("{ctx}: sense {from:?} publishes no stream")),
                    None => return invalid(format!("{ctx}: unknown stream {from:?}")),
                },
                SourceKind::Timer(t) => match (&t.every, &t.cron) {
                    (Some(_), None) => {}
                    (None, Some(c)) => {
                        c.parse::<croner::Cron>().map_err(|e| Error::Invalid(format!("{ctx}: cron {c:?}: {e}")))?;
                    }
                    _ => return invalid(format!("{ctx}: timer needs exactly one of every or cron")),
                },
                SourceKind::Webhook(w) if !w.path.starts_with('/') => {
                    return invalid(format!("{ctx}: webhook path must start with /"));
                }
                _ => {}
            }
            if matches!(s.source.kind(), Ok(SourceKind::Subscribe(_)))
                && !s.stage.values().next().is_some_and(|st| st.exec.is_some())
            {
                return invalid(format!("{ctx}: a stream subscriber's first stage must be exec (it gets raw bytes)"));
            }
            if s.source.publishes().is_some() && !s.stage.is_empty() {
                return invalid(format!("{ctx}: a sense publishing a stream has no stages; subscribe to it instead"));
            }
            for (sn, st) in &s.stage {
                let n = [st.exec.is_some(), st.filter.is_some(), st.map.is_some()].iter().filter(|b| **b).count();
                if n != 1 {
                    return invalid(format!("{ctx} stage {sn:?}: needs exactly one of exec, filter, map"));
                }
            }
        }
        for (name, r) in &self.routes {
            let ctx = format!("route {name:?}");
            match self.senses.get(&r.from) {
                None => return invalid(format!("{ctx}: unknown sense {:?}", r.from)),
                Some(s) if s.source.publishes().is_some() => {
                    return invalid(format!("{ctx}: sense {:?} publishes a stream, not events", r.from));
                }
                _ => {}
            }
            if r.deliver.is_empty() {
                return invalid(format!("{ctx}: needs at least one deliver"));
            }
            for d in &r.deliver {
                let n = [d.spawn.is_some(), d.send.is_some(), d.mailbox.is_some(), d.mcp.is_some(), d.freeze.is_some(), d.release.is_some()]
                    .iter()
                    .filter(|b| **b)
                    .count();
                if n != 1 {
                    return invalid(format!("{ctx}: each deliver needs exactly one of spawn, send, mailbox, mcp, freeze, release"));
                }
                if let Some(h) = d.freeze.as_ref().or(d.release.as_ref()) {
                    if r.hold.is_some() {
                        return invalid(format!("{ctx}: a route that freezes or releases a hold can't go through one (it couldn't release it)"));
                    }
                    if !self.routes.values().any(|o| o.hold.as_deref() == Some(h)) {
                        return invalid(format!("{ctx}: no route goes through hold {h:?}"));
                    }
                }
                if d.prompt.is_some() && d.spawn.is_none() {
                    return invalid(format!("{ctx}: prompt goes with spawn"));
                }
                if let Some(s) = &d.spawn
                    && !spawnable(s)
                {
                    return invalid(format!("{ctx}: unknown mixture or agent {s:?}"));
                }
                if let Some(s) = &d.send
                    && !self.residents.contains_key(s)
                {
                    return invalid(format!("{ctx}: send needs a resident, {s:?} isn't one"));
                }
                if let Some(m) = &d.mcp
                    && !self.mcps.contains_key(&m.server)
                {
                    return invalid(format!("{ctx}: unknown mcp {:?}", m.server));
                }
            }
            if r.max_active.is_some() && !r.deliver.iter().any(|d| d.spawn.is_some()) {
                return invalid(format!("{ctx}: max_active only applies to spawn deliveries"));
            }
        }
        Ok(())
    }

    /// Identity of an agent type: `name@hash` over everything but placement.
    pub fn agent_id(&self, name: &str) -> Option<String> {
        let a = self.agents.get(name)?;
        let mut v = serde_json::to_value(a).unwrap();
        v.as_object_mut().unwrap().remove("nodes");
        // Its hooks as they're defined: changing one is a new version.
        if !a.hooks.is_empty() {
            v["hook_defs"] = serde_json::json!(a.hooks.iter().map(|h| (h.clone(), serde_json::json!(self.hooks.get(h)))).collect::<Map<String, Value>>());
        }
        Some(format!("{name}@{}", hash(&v)))
    }

    /// Identity of an MCP type.
    pub fn mcp_id(&self, name: &str) -> Option<String> {
        let m = self.mcps.get(name)?;
        let mut v = serde_json::to_value(m).unwrap();
        v.as_object_mut().unwrap().remove("nodes");
        Some(format!("{name}@{}", hash(&v)))
    }

    /// What one node runs.
    pub fn node_config(&self, node: &str) -> Option<NodeConfig> {
        let def = self.nodes.get(node)?;
        let agents = self
            .agents
            .iter()
            .filter(|(_, a)| a.nodes.iter().any(|n| n == node))
            .map(|(n, a)| NodeAgent { id: self.agent_id(n).unwrap(), name: n.clone(), def: a.clone() })
            .collect();
        let mcps = self
            .mcps
            .iter()
            .filter(|(_, m)| m.nodes.iter().any(|n| n == node))
            .map(|(n, m)| NodeMcp { id: self.mcp_id(n).unwrap(), name: n.clone(), def: m.clone() })
            .collect();
        let senses: IndexMap<String, SenseDef> =
            self.senses.iter().filter(|(_, s)| s.node == node).map(|(n, s)| (n.clone(), s.clone())).collect();
        // Streams crossing nodes go through the hub's relay.
        let subscribe_to = |s: &SenseDef| match s.source.kind() {
            Ok(SourceKind::Subscribe(from)) => Some(from.to_string()),
            _ => None,
        };
        let mut relay_out: Vec<String> = senses
            .keys()
            .filter(|n| self.senses.values().any(|o| o.node != node && subscribe_to(o).as_deref() == Some(n.as_str())))
            .cloned()
            .collect();
        let mut relay_in: Vec<String> = senses
            .values()
            .filter_map(subscribe_to)
            .filter(|from| self.senses.get(from).is_some_and(|p| p.node != node))
            .collect();
        relay_out.sort();
        relay_in.sort();
        relay_in.dedup();
        Some(NodeConfig { node: node.to_string(), capacity: def.capacity, agents, mcps, senses, relay_out, relay_in })
    }

    /// Changes from `self` to `new`, per block.
    pub fn diff(&self, new: &Cluster) -> Vec<Change> {
        let a = serde_json::to_value(self).unwrap();
        let b = serde_json::to_value(new).unwrap();
        let mut out = vec![];
        for kind in KINDS {
            // Serialized field names are the block kinds.
            let empty = Map::new();
            let old = a[*kind].as_object().unwrap_or(&empty);
            let new = b[*kind].as_object().unwrap_or(&empty);
            let keys: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
            for k in keys {
                let action = match (old.get(k), new.get(k)) {
                    (None, Some(_)) => Action::Added,
                    (Some(_), None) => Action::Removed,
                    (Some(x), Some(y)) if x != y => Action::Changed,
                    _ => continue,
                };
                out.push(Change { kind: kind.to_string(), name: k.clone(), action });
            }
        }
        out
    }
}

fn hash(v: &Value) -> String {
    let bytes = serde_json::to_vec(v).unwrap();
    Sha256::digest(&bytes).iter().take(6).map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeAgent {
    pub name: String,
    /// `name@hash`
    pub id: String,
    pub def: AgentDef,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeMcp {
    pub name: String,
    pub id: String,
    pub def: McpDef,
}

/// The part of a cluster one node runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeConfig {
    pub node: String,
    pub capacity: u32,
    pub agents: Vec<NodeAgent>,
    pub mcps: Vec<NodeMcp>,
    pub senses: IndexMap<String, SenseDef>,
    /// Streams published here that senses on other nodes subscribe to.
    #[serde(default)]
    pub relay_out: Vec<String>,
    /// Streams subscribed here that other nodes publish.
    #[serde(default)]
    pub relay_in: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Added,
    Removed,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Change {
    pub kind: String,
    pub name: String,
    pub action: Action,
}

#[cfg(test)]
mod tests;
