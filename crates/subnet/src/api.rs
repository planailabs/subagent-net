//! The hub's API: every operation defined once for REST/RPC, MCP and the CLI.

use std::sync::Arc;

use axum::http::HeaderMap;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use subnet_core::addr::{Addr, AgentId};
use subnet_core::agent::{PauseMode, Queued};
use subnet_core::chat::{Message, ToolCall, Usage};
use subnet_core::proto::Mail;
use subnet_ops::{Caller, ErrorKind, Method, NoArgs, Op, OpError, OpMeta, Registry, Role};

use crate::hub::auth::{Applied, PrincipalKind};
use crate::hub::db::{ClusterFile, VersionInfo};
use crate::hub::{Hub, HubError};

// ---------- result types ----------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSummary {
    pub id: AgentId,
    #[serde(rename = "type")]
    pub ty: String,
    pub parent: Option<AgentId>,
    /// idle, thinking, tools, failed or cancelled.
    pub phase: String,
    /// Why it failed (a model call that kept failing, a budget used up…):
    /// `resume` tries again from there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub pause: Option<PauseMode>,
    /// Paused and nothing left to finish.
    pub paused: bool,
    /// Node the agent currently runs on; none when dormant or pending.
    pub node: Option<String>,
    pub usage: Usage,
    /// Its token/depth/children limits.
    pub budget: subnet_core::agent::Budget,
    /// Tokens handed to children.
    pub reserved: u64,
    /// How often its conversation was compacted.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub compactions: u32,
    /// Whose work it is (per-tenant MCP servers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    /// Runs an older version of its type or MCP servers than the cluster
    /// declares: no node resumes it until it's upgraded (`upgrade`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outdated: bool,
    /// Upgraded: its work goes on in this agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<AgentId>,
    /// Number of committed events.
    pub seq: u64,
    /// The tool call waiting for approval, if any.
    pub awaiting_approval: Option<ToolCall>,
    /// Client tools' calls waiting for an answer (`answer`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub awaiting_client: Vec<ClientCall>,
    /// Hooks it waits for (`settle_hook` decides one by hand).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<WaitingHook>,
    /// Its script runs (scripting.run, a script agent's turn) and the calls they wait for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<subnet_core::agent::ScriptView>,
    /// The start of its last answer (up to 200 characters).
    pub last: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Transcript {
    #[serde(flatten)]
    pub summary: AgentSummary,
    /// What the model is sent now; with `full`, everything as it happened.
    pub messages: Vec<Message>,
    /// With `full`: where each compaction was (`messages[from..to]` were
    /// replaced, for the model, by its summary).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compacted: Vec<subnet_core::agent::Compaction>,
    /// The assistant message being streamed (or cut off by a pause).
    pub partial: Option<Message>,
    /// Messages queued for the next LLM call.
    pub inbox: Vec<Queued>,
}

/// One transcript entry for watchers; long texts are cut to `max_chars`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WatchEntry {
    /// Position in the transcript (the cursor counts entries).
    pub index: u64,
    /// user, assistant or tool.
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<WatchCall>,
    /// For tool results: the call they answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Something here was cut.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WatchCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// What changed in an agent since a cursor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Watch {
    #[serde(flatten)]
    pub summary: AgentSummary,
    /// Transcript entries from the cursor on.
    pub entries: Vec<WatchEntry>,
    /// Cursor for the next call (`after`).
    pub next: u64,
    /// The answer being streamed right now (or cut off by a pause).
    pub partial: Option<String>,
    /// Messages queued for its next LLM call.
    pub queued: u64,
    /// With `full`: where each compaction was (entry indexes `from..to`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compacted: Vec<subnet_core::agent::Compaction>,
}

/// Something that can be spawned: a mixture or a bare agent type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TypeSummary {
    pub name: String,
    /// `mixture` or `agent`.
    pub kind: String,
    /// `name@hash` of the agent type it runs.
    pub id: String,
    pub description: String,
    /// MCP types a mixture binds.
    pub mcp: Vec<String>,
    /// Live nodes offering the agent type.
    pub nodes: u32,
    /// Free agent slots on those nodes.
    pub free: u32,
}

/// A connected node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeSummary {
    pub name: String,
    pub capacity: u32,
    /// Agents it runs now.
    pub running: u32,
    /// Has reported what it can run for the current cluster version.
    pub configured: bool,
    /// Agent types (ids) it can run.
    pub agents: Vec<String>,
    /// MCP types (ids) it runs.
    pub mcps: Vec<String>,
    /// What it couldn't start (id → error), e.g. a missing credential.
    pub errors: std::collections::BTreeMap<String, String>,
    /// Its senses and their last problem (`null` = fine).
    pub senses: std::collections::BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Spawned {
    pub id: AgentId,
    #[serde(rename = "type")]
    pub ty: String,
}

/// `run_script`'s answer: its agent, and its result once it's done.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScriptRunResult {
    /// The script agent (follow it with watch_agent when it isn't done).
    pub agent: AgentId,
    pub done: bool,
    /// What the code returned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
    /// What it logged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console: Option<String>,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct RunScriptArgs {
    /// A mixture that lists scripting: whose tools, hooks and approvals the run has.
    pub mixture: String,
    /// TypeScript: the body of an async function (await and return work at its top level).
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    /// How long to wait for the result (default 30000, at most 120000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_ms: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ScriptSkillArgs {
    pub mixture: String,
    /// overview, tools, durability or language.
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct SearchToolsArgs {
    pub mixture: String,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Done {
    pub ok: bool,
}

impl Done {
    pub const OK: Done = Done { ok: true };
}

// ---------- the caller ----------

#[derive(Debug, Clone, PartialEq)]
pub struct Principal {
    pub addr: Addr,
    pub role: Role,
}

impl Caller for Principal {
    fn role(&self) -> Role {
        self.role
    }
}

impl From<HubError> for OpError {
    fn from(e: HubError) -> Self {
        let kind = match &e {
            HubError::Bad(_) => ErrorKind::BadRequest,
            HubError::NotFound(_) => ErrorKind::NotFound,
            HubError::Forbidden(_) => ErrorKind::Forbidden,
            HubError::Unauthorized(_) => ErrorKind::Unauthorized,
            HubError::NotLeader => ErrorKind::Unavailable,
            HubError::Db(_) | HubError::Internal(_) => ErrorKind::Internal,
        };
        OpError::new(kind, e.to_string())
    }
}

// ---------- operations ----------

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct IdArgs {
    /// Agent id.
    pub id: AgentId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct TranscriptArgs {
    /// Agent id.
    pub id: AgentId,
    /// The whole conversation as it happened, compacted parts included
    /// (with where each compaction was), instead of what the model is sent.
    #[serde(default)]
    pub full: bool,
    /// The state as it was after `at` events: the log replayed to that point,
    /// nothing written (the flight recorder's scrub). Default: now.
    #[serde(default)]
    pub at: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct WatchArgs {
    /// Agent id.
    pub id: AgentId,
    /// Cursor from the last call (`next`). Without one, the call returns at
    /// once with the last `tail` entries.
    #[serde(default)]
    pub after: Option<u64>,
    /// Entries to start with when there's no cursor (default 20).
    #[serde(default)]
    pub tail: Option<u64>,
    /// How long to wait for something new, in ms (default 25000, max 120000;
    /// 0 = don't wait). Any event of the agent ends the wait, streamed text
    /// included.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Cut texts and tool arguments longer than this (default 2000; 0 = no cap).
    #[serde(default)]
    pub max_chars: Option<usize>,
    /// Follow the whole conversation, compacted parts included (a cursor
    /// then never goes back: compaction doesn't shorten it).
    #[serde(default)]
    pub full: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct SpawnArgs {
    /// Agent type (or mixture) name, see list_types.
    #[serde(rename = "type")]
    pub ty: String,
    /// The task: the agent's first message.
    pub prompt: String,
    /// Whose work it is: per-tenant MCP servers run once per tenant. The
    /// agent's descendants inherit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct SendArgs {
    /// Agent id, `user`, or `client:<name>`.
    pub to: Addr,
    pub content: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct InboxArgs {
    /// How long to block for mail, in ms (default 30000, max 300000; 0 = don't wait).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct PauseArgs {
    pub id: AgentId,
    /// safe: finish the turn; quick: finish the in-flight call; hard: abort now, keep partial output.
    pub mode: PauseMode,
    /// Also pause all descendants.
    #[serde(default)]
    pub tree: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ResumeArgs {
    pub id: AgentId,
    /// Also resume all descendants.
    #[serde(default)]
    pub tree: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ApproveArgs {
    pub id: AgentId,
    /// The waiting tool call (see awaiting_approval).
    pub call_id: String,
    /// true to run the call, false to deny it.
    pub approved: bool,
    /// Why (optional): the model reads it.
    #[serde(default)]
    pub reason: Option<String>,
}

/// A client tool's call waiting for its answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClientCall {
    pub call_id: String,
    /// The client tool.
    pub name: String,
    /// Its arguments, as the model gave them.
    pub input: serde_json::Value,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct AnswerArgs {
    pub id: AgentId,
    /// The waiting call (see awaiting_client, or the client_tool_call event).
    pub call_id: String,
    /// The answer: what the model reads as the tool's result.
    pub content: String,
    /// The tool failed (the model reads `error: <content>`).
    #[serde(default)]
    pub is_error: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ForkArgs {
    pub id: AgentId,
    /// Number of events to copy; default all.
    #[serde(default)]
    pub at: Option<u64>,
    /// Also fork the children it had spawned by then (with their descendants).
    #[serde(default)]
    pub tree: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct EventsArgs {
    /// Agent id.
    pub id: AgentId,
    /// First seq to include (default: the beginning; the first is 1).
    #[serde(default)]
    pub from: Option<u64>,
    /// Last seq to include (default: the end).
    #[serde(default)]
    pub to: Option<u64>,
    /// Include the log entries themselves alongside the steps.
    #[serde(default)]
    pub raw: bool,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct DiffArgs {
    /// First agent (the original, say).
    pub a: AgentId,
    /// Second agent (a fork of the first, or another run of the same task).
    pub b: AgentId,
    /// Cut A's log after `at_a` events (default: all of it).
    #[serde(default)]
    pub at_a: Option<u64>,
    /// Cut B's log after `at_b` events (default: all of it).
    #[serde(default)]
    pub at_b: Option<u64>,
}

/// A log entry with its seq and time (unix milliseconds).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventEntry {
    pub seq: u64,
    pub at_ms: i64,
    pub event: serde_json::Value,
}

/// An agent's log as a timeline of steps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct EventLog {
    pub id: AgentId,
    /// The seq of its last committed event (0 before the first one).
    pub head: u64,
    /// The range included: `[from, to)`.
    pub from: u64,
    pub to: u64,
    pub steps: Vec<subnet_core::replay::Step>,
    /// The entries themselves (only with `raw`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<EventEntry>,
}

/// Two runs, aligned.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentDiff {
    pub a: AgentId,
    pub b: AgentId,
    /// Each run's agent type (with its version hash).
    pub a_ty: String,
    pub b_ty: String,
    /// How many events of each log were compared.
    pub a_len: u64,
    pub b_len: u64,
    /// Built differently: another type, model, tools, budget or tenant.
    pub spec_changed: bool,
    /// A's steps (its rows index into these).
    pub steps_a: Vec<subnet_core::replay::Step>,
    /// B's steps.
    pub steps_b: Vec<subnet_core::replay::Step>,
    pub diff: subnet_core::replay::Diff,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct UpgradeArgs {
    pub id: AgentId,
    /// Move its children too (otherwise they're cancelled).
    #[serde(default)]
    pub tree: bool,
    /// Onto another mixture or agent type (its history goes on with another model); default: its own.
    #[serde(default)]
    pub to: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ApplyArgs {
    /// Cluster files; their blocks are merged.
    pub files: Vec<ClusterFile>,
    /// Only validate and show the changes.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClusterView {
    /// None before the first apply.
    pub version: Option<VersionInfo>,
    pub files: Vec<ClusterFile>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct VersionArgs {
    pub version: i64,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct PrincipalArgs {
    pub kind: PrincipalKind,
    /// Name as declared in the cluster file.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Token {
    /// Shown once; the hub keeps only its hash.
    pub token: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Revoked {
    pub revoked: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WhoAmI {
    pub addr: Addr,
    pub role: Role,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct DeliveriesArgs {
    /// Only this route.
    #[serde(default)]
    pub route: Option<String>,
    /// Newest first; default 100.
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct MailArgs {
    /// Any address: `mailbox:<name>`, `route:<name>`, `user:<name>`, …
    pub addr: Addr,
    #[serde(default)]
    pub max: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WaitingHook {
    /// The run's id (`settle_hook` takes it).
    pub run: String,
    /// The hook's name.
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct SettleArgs {
    /// Agent id.
    pub id: AgentId,
    /// The hook run (an agent summary's `hooks`).
    pub run: String,
    /// allow, deny, ask, rewrite or continue (what the hook's point takes).
    pub decision: subnet_core::hooks::Decision,
    #[serde(default)]
    pub reason: Option<String>,
    /// Rewrite: the text (a result, a message, an answer); continue: the message.
    #[serde(default)]
    pub text: Option<String>,
    /// Rewrite (pre_tool): the arguments.
    #[serde(default)]
    pub args: Option<serde_json::Value>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct HoldArgs {
    /// A hold some route goes through.
    pub name: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct InjectArgs {
    /// A sense declared in the cluster.
    pub sense: String,
    /// The event data.
    pub data: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Injected {
    pub id: String,
}

/// A sense from the cluster and how it is doing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SenseSummary {
    pub name: String,
    pub node: String,
    /// exec, stream-publisher, stream-subscriber, webhook, timer or file.
    pub source: String,
    /// Stages, in order.
    pub stages: Vec<String>,
    /// Its node is connected and reported the sense started.
    pub running: bool,
    pub error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct BlobPutArgs {
    pub base64: String,
    #[serde(default = "octet_stream")]
    pub mime: String,
}

fn octet_stream() -> String {
    "application/octet-stream".into()
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct BlobGetArgs {
    /// The sha256 (or `blob:<sha256>`).
    pub hash: String,
}

macro_rules! op {
    ($t:ident, $name:literal, $role:ident, $http:expr, $args:ty, $out:ty, $summary:literal) => {
        pub struct $t;
        impl Op for $t {
            const NAME: &'static str = $name;
            const SUMMARY: &'static str = $summary;
            const ROLE: Role = Role::$role;
            const HTTP: Option<(Method, &'static str)> = $http;
            type Args = $args;
            type Out = $out;
        }
    };
}

op!(ListTypes, "list_types", Viewer, Some((Method::Get, "/v1/types")), NoArgs, Vec<TypeSummary>, "List agent types that live nodes offer.");
op!(ListNodes, "list_nodes", Viewer, Some((Method::Get, "/v1/nodes")), NoArgs, Vec<NodeSummary>, "List connected nodes and what they run.");
op!(ListAgents, "list_agents", Viewer, Some((Method::Get, "/v1/agents")), NoArgs, Vec<AgentSummary>, "List all agents with phase, pause state, node and usage.");
op!(GetAgent, "transcript", Viewer, Some((Method::Get, "/v1/agents/{id}")), TranscriptArgs, Transcript, "An agent's transcript, partial output, queued inbox and state; with full, the whole conversation as it happened, compacted parts included.");
op!(WatchAgent, "watch_agent", Viewer, Some((Method::Get, "/v1/agents/{id}/watch")), WatchArgs, Watch, "Follow an agent live: what's new in its transcript after a cursor (waiting for it if nothing is), its streamed partial and state, and the next cursor.");
op!(Spawn, "spawn", Operator, Some((Method::Post, "/v1/agents")), SpawnArgs, Spawned, "Spawn an agent with a task. Its answer arrives in your inbox.");
op!(RunScript, "run_script", Operator, Some((Method::Post, "/v1/scripts")), RunScriptArgs, ScriptRunResult, "Run TypeScript that calls a mixture's tools (one listing scripting), as a short-lived script agent: its hooks and approvals judge each call. Waits up to wait_ms for the result; a run still waiting (an approval, a sleep, a client tool) is followed by its agent.");
op!(ScriptSkill, "script_skill", Viewer, None, ScriptSkillArgs, String, "A guide to scripting for a mixture's agents: overview, tools (the TypeScript declarations of its tools), durability or language.");
op!(SearchTools, "search_tools", Viewer, None, SearchToolsArgs, serde_json::Value, "Search a mixture's tools a script can call; their TypeScript declarations.");
op!(Send, "send", Operator, Some((Method::Post, "/v1/messages")), SendArgs, Done, "Send a message to an agent (it answers into your inbox), a user or a client.");
op!(WaitInbox, "wait_inbox", Viewer, Some((Method::Get, "/v1/inbox")), InboxArgs, Vec<Mail>, "Take the messages addressed to you, waiting for some if there are none.");
op!(Pause, "pause", Operator, Some((Method::Post, "/v1/agents/{id}/pause")), PauseArgs, Done, "Pause an agent: safe (finish turn), quick (finish in-flight call) or hard (abort, keep partial output).");
op!(Resume, "resume", Operator, Some((Method::Post, "/v1/agents/{id}/resume")), ResumeArgs, Done, "Resume a paused or failed agent.");
op!(Cancel, "cancel", Operator, Some((Method::Post, "/v1/agents/{id}/cancel")), IdArgs, Done, "Cancel an agent and all its descendants.");
op!(Compact, "compact", Operator, Some((Method::Post, "/v1/agents/{id}/compact")), IdArgs, Done, "Compact an agent's conversation now, whatever its size: an idle agent at once (and it stays idle), a busy one before its next model call. Nothing is lost: transcript with full shows everything.");
op!(Approve, "approve", Operator, Some((Method::Post, "/v1/agents/{id}/approve")), ApproveArgs, Done, "Approve or deny the tool call an agent is waiting on.");
op!(Answer, "answer", Operator, Some((Method::Post, "/v1/agents/{id}/answer")), AnswerArgs, Done, "Answer a client tool's call an agent waits for: the content is the call's result, and the agent goes on.");
op!(ApplyCluster, "apply_cluster", Admin, Some((Method::Put, "/v1/cluster")), ApplyArgs, Applied, "Validate cluster files and make them the desired state (or just diff with dry_run).");
op!(GetCluster, "get_cluster", Viewer, Some((Method::Get, "/v1/cluster")), NoArgs, ClusterView, "The applied cluster files and their version.");
op!(ClusterHistory, "cluster_history", Viewer, Some((Method::Get, "/v1/cluster/history")), NoArgs, Vec<VersionInfo>, "All applied cluster versions, newest first.");
op!(RollbackCluster, "rollback_cluster", Admin, Some((Method::Post, "/v1/cluster/rollback")), VersionArgs, Applied, "Re-apply an earlier cluster version as a new version.");
op!(IssueToken, "issue_token", Admin, Some((Method::Post, "/v1/tokens")), PrincipalArgs, Token, "Create a token for a user, client or node declared in the cluster.");
op!(RevokeTokens, "revoke_tokens", Admin, Some((Method::Post, "/v1/tokens/revoke")), PrincipalArgs, Revoked, "Revoke all tokens of a principal.");
op!(WhoAmIOp, "whoami", Viewer, Some((Method::Get, "/v1/whoami")), NoArgs, WhoAmI, "Who the hub thinks you are.");
op!(ListRoutes, "list_routes", Viewer, Some((Method::Get, "/v1/routes")), NoArgs, Vec<crate::hub::switchboard::RouteSummary>, "Switchboard routes with their counters.");
op!(ListDeliveries, "list_deliveries", Viewer, Some((Method::Get, "/v1/deliveries")), DeliveriesArgs, Vec<crate::hub::db::DeliveryRow>, "Recent switchboard deliveries and their outcomes.");
op!(SettleHook, "settle_hook", Operator, Some((Method::Post, "/v1/agents/{id}/hooks")), SettleArgs, Done, "Decide a hook an agent waits for by hand, as if the hook had answered (its summary lists the runs it waits for).");
op!(ListHolds, "list_holds", Viewer, Some((Method::Get, "/v1/holds")), NoArgs, Vec<crate::hub::switchboard::HoldSummary>, "Holds: whether each is frozen, since when, how many deliveries wait in it, and its routes.");
op!(FreezeHold, "freeze_hold", Operator, Some((Method::Post, "/v1/holds/{name}/freeze")), HoldArgs, crate::hub::switchboard::HoldSummary, "Freeze a hold: the deliveries of routes going through it wait in it until it's released.");
op!(ReleaseHold, "release_hold", Operator, Some((Method::Post, "/v1/holds/{name}/release")), HoldArgs, crate::hub::switchboard::HoldSummary, "Release a hold: what it kept is delivered, in order, and its routes deliver again.");
op!(ListSenses, "list_senses", Viewer, Some((Method::Get, "/v1/senses")), NoArgs, Vec<SenseSummary>, "Senses of the cluster and whether they run.");
op!(PeekMail, "peek_mail", Operator, Some((Method::Get, "/v1/mail")), MailArgs, Vec<Mail>, "Pending messages at any address (not taken).");
op!(InjectEvent, "inject_event", Operator, Some((Method::Post, "/v1/senses/{sense}/events")), InjectArgs, Injected, "Feed an event into the switchboard as if the sense had produced it.");
op!(BlobPut, "blob_put", Operator, Some((Method::Post, "/v1/blobs")), BlobPutArgs, crate::hub::blobs::BlobRef, "Store a blob; returns its blob:<sha256> reference.");
op!(BlobGetOp, "blob_get", Viewer, Some((Method::Get, "/v1/blobs/{hash}")), BlobGetArgs, crate::hub::blobs::Blob, "Read a blob as base64 (raw bytes: GET /v1/blobs/{hash}/raw).");
op!(Fork, "fork", Operator, Some((Method::Post, "/v1/agents/{id}/fork")), ForkArgs, Spawned, "Copy an agent's history (optionally only the first `at` events, optionally with its children) into a new agent.");
op!(Events, "events", Viewer, Some((Method::Get, "/v1/agents/{id}/events")), EventsArgs, EventLog, "An agent's log as a timeline of steps (a streamed answer is one step), with the raw entries on request: the flight recorder.");
op!(DiffAgents, "diff", Viewer, Some((Method::Get, "/v1/diff")), DiffArgs, AgentDiff, "Two runs aligned side by side: where they part first and why (a different input, model, tool result, compaction, control step or spec).");
op!(Upgrade, "upgrade", Operator, Some((Method::Post, "/v1/agents/{id}/upgrade")), UpgradeArgs, Spawned, "Move an agent (a root; with `tree` its children too) onto the current version of its type, or (`to`) of another mixture or agent type: its history is copied into a new agent built from the cluster as it is now, the old one is cancelled, and a resident follows. Agents listed `outdated` need this to run again.");

/// Metadata of every operation (what the CLI needs; no hub required).
pub fn metas() -> Vec<OpMeta> {
    vec![
        OpMeta::of::<ListTypes>(),
        OpMeta::of::<ListNodes>(),
        OpMeta::of::<ListAgents>(),
        OpMeta::of::<GetAgent>(),
        OpMeta::of::<Compact>(),
        OpMeta::of::<WatchAgent>(),
        OpMeta::of::<Spawn>(),
        OpMeta::of::<Send>(),
        OpMeta::of::<RunScript>(),
        OpMeta::of::<ScriptSkill>(),
        OpMeta::of::<SearchTools>(),
        OpMeta::of::<WaitInbox>(),
        OpMeta::of::<Pause>(),
        OpMeta::of::<Resume>(),
        OpMeta::of::<Cancel>(),
        OpMeta::of::<Approve>(),
        OpMeta::of::<Answer>(),
        OpMeta::of::<Fork>(),
        OpMeta::of::<Events>(),
        OpMeta::of::<DiffAgents>(),
        OpMeta::of::<Upgrade>(),
        OpMeta::of::<ApplyCluster>(),
        OpMeta::of::<GetCluster>(),
        OpMeta::of::<ClusterHistory>(),
        OpMeta::of::<RollbackCluster>(),
        OpMeta::of::<IssueToken>(),
        OpMeta::of::<RevokeTokens>(),
        OpMeta::of::<WhoAmIOp>(),
        OpMeta::of::<ListRoutes>(),
        OpMeta::of::<ListDeliveries>(),
        OpMeta::of::<SettleHook>(),
        OpMeta::of::<ListHolds>(),
        OpMeta::of::<FreezeHold>(),
        OpMeta::of::<ReleaseHold>(),
        OpMeta::of::<ListSenses>(),
        OpMeta::of::<PeekMail>(),
        OpMeta::of::<InjectEvent>(),
        OpMeta::of::<BlobPut>(),
        OpMeta::of::<BlobGetOp>(),
    ]
}

pub fn registry(hub: Arc<Hub>) -> Registry<Principal> {
    let mut r = Registry::<Principal>::new();
    let h = hub.clone();
    r.add::<ListTypes, _, _>(move |_, _: NoArgs| {
        let h = h.clone();
        async move { Ok(h.list_types().await) }
    });
    let h = hub.clone();
    r.add::<ListNodes, _, _>(move |_, _: NoArgs| {
        let h = h.clone();
        async move { Ok(h.list_nodes().await) }
    });
    let h = hub.clone();
    r.add::<ListAgents, _, _>(move |_, _: NoArgs| {
        let h = h.clone();
        async move { Ok(h.list_agents().await) }
    });
    let h = hub.clone();
    r.add::<GetAgent, _, _>(move |_, a| {
        let h = h.clone();
        async move { Ok(h.transcript_of(a.id, a.full, a.at).await?) }
    });
    let h = hub.clone();
    r.add::<WatchAgent, _, _>(move |_, a| {
        let h = h.clone();
        async move { Ok(h.watch(a).await?) }
    });
    let h = hub.clone();
    r.add::<Spawn, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.spawn_for(&c.addr, &a.ty, a.prompt, a.tenant).await?) }
    });
    let h = hub.clone();
    r.add::<RunScript, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.run_script(&c.addr, &a.mixture, &a.code, a.tenant, a.wait_ms).await?) }
    });
    let h = hub.clone();
    r.add::<ScriptSkill, _, _>(move |_, a| {
        let h = h.clone();
        async move { Ok(h.script_skill(&a.mixture, &a.name).await?) }
    });
    let h = hub.clone();
    r.add::<SearchTools, _, _>(move |_, a| {
        let h = h.clone();
        async move { Ok(h.search_mixture_tools(&a.mixture, &a.query).await?) }
    });
    let h = hub.clone();
    r.add::<Send, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.send(&c.addr, a.to, a.content).await?) }
    });
    let h = hub.clone();
    r.add::<WaitInbox, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.wait_inbox(&c.addr, a.timeout_ms).await?) }
    });
    let h = hub.clone();
    r.add::<Pause, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.pause(&c.addr, a.id, a.mode, a.tree).await?) }
    });
    let h = hub.clone();
    r.add::<Resume, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.resume(&c.addr, a.id, a.tree).await?) }
    });
    let h = hub.clone();
    r.add::<Cancel, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.cancel(&c.addr, a.id).await?) }
    });
    let h = hub.clone();
    r.add::<Compact, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.compact(&c.addr, a.id).await?) }
    });
    let h = hub.clone();
    r.add::<Approve, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.approve(&c.addr, a.id, a.call_id, a.approved, a.reason).await?) }
    });
    let h = hub.clone();
    r.add::<Answer, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.answer(&c.addr, a.id, a.call_id, a.content, a.is_error).await?) }
    });
    let h = hub.clone();
    r.add::<Fork, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.fork(&c.addr, a.id, a.at, a.tree).await?) }
    });
    let h = hub.clone();
    r.add::<Events, _, _>(move |_, a| {
        let h = h.clone();
        async move { Ok(h.event_log(a.id, a.from.unwrap_or(0), a.to, a.raw).await?) }
    });
    let h = hub.clone();
    r.add::<DiffAgents, _, _>(move |_, a| {
        let h = h.clone();
        async move { Ok(h.diff(a.a, a.b, a.at_a, a.at_b).await?) }
    });
    let h = hub.clone();
    r.add::<Upgrade, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.upgrade(&c.addr, a.id, a.tree, a.to.as_deref()).await?) }
    });
    let h = hub.clone();
    r.add::<ApplyCluster, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.apply_cluster(a.files, a.dry_run, &c.addr).await?) }
    });
    let h = hub.clone();
    r.add::<GetCluster, _, _>(move |_, _: NoArgs| {
        let h = h.clone();
        async move {
            let c = h.cluster();
            Ok(ClusterView { version: c.version, files: c.files })
        }
    });
    let h = hub.clone();
    r.add::<ClusterHistory, _, _>(move |_, _: NoArgs| {
        let h = h.clone();
        async move { Ok(h.cluster_history().await?) }
    });
    let h = hub.clone();
    r.add::<RollbackCluster, _, _>(move |c, a| {
        let h = h.clone();
        async move { Ok(h.rollback_cluster(a.version, &c.addr).await?) }
    });
    let h = hub.clone();
    r.add::<IssueToken, _, _>(move |_, a| {
        let h = h.clone();
        async move { Ok(Token { token: h.issue_token(a.kind, &a.name).await? }) }
    });
    let h = hub.clone();
    r.add::<RevokeTokens, _, _>(move |_, a| {
        let h = h.clone();
        async move { Ok(Revoked { revoked: h.revoke_tokens(a.kind, &a.name).await? }) }
    });
    r.add::<WhoAmIOp, _, _>(|c, _: NoArgs| async move { Ok(WhoAmI { addr: c.addr, role: c.role }) });
    let h = hub.clone();
    r.add::<ListRoutes, _, _>(move |_, _: NoArgs| {
        let h = h.clone();
        async move { Ok(h.list_routes().await) }
    });
    let h = hub.clone();
    r.add::<ListDeliveries, _, _>(move |_, a| {
        let h = h.clone();
        async move { Ok(h.list_deliveries(a.route.as_deref(), a.limit.unwrap_or(100)).await?) }
    });
    let h = hub.clone();
    r.add::<ListSenses, _, _>(move |_, _: NoArgs| {
        let h = h.clone();
        async move { Ok(h.list_senses().await) }
    });
    let h = hub.clone();
    r.add::<PeekMail, _, _>(move |_, a| {
        let h = h.clone();
        async move { Ok(h.peek_mail(&a.addr, a.max.unwrap_or(50)).await?) }
    });
    let h = hub.clone();
    r.add::<SettleHook, _, _>(move |_, a: SettleArgs| {
        let h = h.clone();
        async move {
            let outcome = subnet_core::hooks::Outcome { decision: a.decision, reason: a.reason, args: a.args, text: a.text, note: None, inject: vec![] };
            Ok(h.settle_hook(a.id, &a.run, outcome).await?)
        }
    });
    let h = hub.clone();
    r.add::<ListHolds, _, _>(move |_, _: NoArgs| {
        let h = h.clone();
        async move { Ok(h.list_holds()) }
    });
    let h = hub.clone();
    r.add::<FreezeHold, _, _>(move |_, a: HoldArgs| {
        let h = h.clone();
        async move { Ok(h.set_hold(&a.name, true)?) }
    });
    let h = hub.clone();
    r.add::<ReleaseHold, _, _>(move |_, a: HoldArgs| {
        let h = h.clone();
        async move { Ok(h.set_hold(&a.name, false)?) }
    });
    let h = hub.clone();
    r.add::<InjectEvent, _, _>(move |_, a| {
        let h = h.clone();
        async move { Ok(Injected { id: h.inject_event(&a.sense, a.data)? }) }
    });
    let h = hub.clone();
    r.add::<BlobPut, _, _>(move |_, a| {
        let h = h.clone();
        async move {
            let data = crate::hub::blobs::decode_b64(&a.base64)?;
            Ok(h.put_blob(&data, &a.mime).await?)
        }
    });
    let h = hub;
    r.add::<BlobGetOp, _, _>(move |_, a| {
        let h = h.clone();
        async move {
            let (mime, data) = h.get_blob(&a.hash).await?;
            Ok(crate::hub::blobs::Blob { mime, size: data.len() as u64, base64: crate::hub::blobs::encode_b64(&data) })
        }
    });
    r
}

/// The caller's token: `Authorization: Bearer`, else the web UI's session cookie.
pub fn token_from(h: &HeaderMap) -> Option<String> {
    if let Some(b) = h.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")) {
        return Some(b.to_string());
    }
    h.get_all("cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(&format!("{SESSION_COOKIE}=")).map(String::from))
}

pub const SESSION_COOKIE: &str = "subnet_token";

/// Token → principal (see `Hub::authenticate`).
pub fn auth(hub: Arc<Hub>) -> subnet_ops::http::Auth<Principal> {
    Arc::new(move |h: HeaderMap| {
        let hub = hub.clone();
        Box::pin(async move { Ok(hub.authenticate(token_from(&h).as_deref())?) })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metas_cover_every_op_once() {
        let names: Vec<_> = metas().iter().map(|m| m.name).collect();
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "duplicate op names");
        // Every REST path parameter is a field of the arguments.
        for m in metas() {
            for p in m.path_params() {
                assert!(m.args["properties"].get(p).is_some(), "{}: {p}", m.name);
            }
        }
    }
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}
