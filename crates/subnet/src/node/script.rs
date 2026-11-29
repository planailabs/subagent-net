//! The node's script host: runs `scripting.run` and goes on with runs the
//! state machine resumes (`Effect::ResumeScript`). An interpreter waiting at
//! a call is kept in memory; without it (another node, a restart, a hard
//! pause, another engine) the run is rebuilt from its journal, which the
//! agent's state holds.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use subnet_core::agent::{Agent, Event, ScriptCallItem};
use subnet_core::chat::{Message, ToolCall};
use subnet_core::scripting;
use subnet_script::{ENGINE, Step, Waiting};

use crate::wire::ToHub;

/// Interpreters waiting at a call, by run: the suspension they wait at.
#[derive(Default)]
pub struct Live(Mutex<HashMap<String, (usize, Waiting)>>);

/// What a run is, from the agent's state: enough to build its program.
pub struct Run {
    pub call_id: String,
    prelude: String,
    limits: scripting::Limits,
    /// `scripting.run`'s code, or a script agent's (its type's, now).
    code: String,
    /// A script agent's turn: its message.
    msg: Option<Value>,
    /// The code it started with (`blob:<sha256>`), once it has.
    pub started: Option<String>,
    engine: String,
    journal: Vec<subnet_core::agent::Suspension>,
}

impl Run {
    pub fn of(a: &Agent, call_id: &str) -> Option<Run> {
        let call = a.pending_call(call_id)?;
        let args = serde_json::from_str::<Value>(&call.function.arguments).ok()?;
        let (code, msg) = if call.function.name == scripting::TURN {
            (a.spec.script.clone()?, Some(args))
        } else {
            (args["code"].as_str()?.to_string(), None)
        };
        let (started, engine, journal) = match a.script_run(call_id) {
            Some((code, engine, journal)) => (Some(code.to_string()), engine.to_string(), journal.to_vec()),
            None => (None, ENGINE.to_string(), vec![]),
        };
        Some(Run { call_id: call_id.into(), prelude: scripting::prelude(&a.spec.tools, &a.spec.client_tools), limits: a.spec.scripting.clone().unwrap_or_default(), code, msg, started, engine, journal })
    }

    /// The code's blob reference.
    pub fn code_ref(&self) -> String {
        format!("blob:{}", crate::hub::blobs::hash(self.code.as_bytes()))
    }

    /// The run started with other code than its type has now (an upgrade
    /// meanwhile): it goes on with its own, `code`.
    pub fn with_code(mut self, code: String) -> Self {
        self.code = code;
        self
    }

    fn source(&self) -> String {
        match &self.msg {
            Some(msg) => subnet_script::agent_program(&self.prelude, &self.code, msg),
            None => subnet_script::program(&self.prelude, &self.code),
        }
    }
}

/// Stack of an interpreter's thread: callbacks nest natively (zapcode
/// budgets 12 levels, a few MB in an unoptimised build).
const SEGMENT_STACK: usize = 16 * 1024 * 1024;

/// Runs one segment of a run (until its next call) on a thread of its own;
/// without one, the run's call fails (`propose` gets its error).
fn segment(call_id: &str, propose: impl Fn(Vec<Event>) + Send + Clone + 'static, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name("script".into()).stack_size(SEGMENT_STACK).spawn(f) {
        tracing::error!(%call_id, error = %e, "no thread for a script run");
        propose(vec![Event::ToolResult { call_id: call_id.into(), content: format!("error: no thread to run the script on: {e}"), is_error: true, usage: None }]);
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// `"30s"`, `"10m"`, `"2h"`, `"1d"`, `"250ms"`, or milliseconds.
fn duration_ms(d: &Value) -> Option<u64> {
    if let Some(n) = d.as_u64() {
        return Some(n);
    }
    let s = d.as_str()?.trim();
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (n, unit) = s.split_at(split);
    let n: u64 = n.parse().ok()?;
    Some(n * match unit.trim() {
        "" | "ms" => 1,
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    })
}

/// The events a run's next step comes to, as its `n`th suspension.
fn step_events(call_id: &str, n: usize, step: Step) -> Vec<Event> {
    let end = |content: String, is_error: bool| Event::ToolResult { call_id: call_id.into(), content, is_error, usage: None };
    match step {
        Step::Calls(calls) => {
            let mut calls: Vec<ScriptCallItem> = calls;
            for c in &mut calls {
                // A sleep ends at a time: the node's clock decides it once, and it's logged.
                // (A timers' wait comes with its `until`, from the logged clock.)
                if c.name == scripting::SLEEP && !(c.input.get("d").is_none() && c.input["until"].is_u64()) {
                    match duration_ms(&c.input["d"]) {
                        Some(ms) => c.input["until"] = json!(now_ms() + ms),
                        None => return vec![end(format!("error: sleep({}): not a duration (\"30s\", \"10m\", \"2h\", \"1d\" or milliseconds)", c.input["d"]), true)],
                    }
                }
            }
            vec![Event::ScriptCall { call_id: call_id.into(), n, calls }]
        }
        Step::Done { value, console } => vec![end(json!({"value": value, "console": console}).to_string(), false)],
        // As node prints it, and what it logged before (as the end's `console`).
        Step::Failed { error, console } => vec![end(json!({"error": error, "console": console}).to_string(), true)],
    }
}

impl Live {
    /// Starts a run (again, after a crash: nothing ran that a script could
    /// have changed before its first call). Its code goes to the blob store.
    pub fn start(self: &Arc<Self>, run: Run, propose: impl Fn(Vec<Event>) + Send + Clone + 'static, blob: impl FnOnce(ToHub) + Send + 'static) {
        let hash = crate::hub::blobs::hash(run.code.as_bytes());
        blob(ToHub::Blob { hash: hash.clone(), mime: "text/plain".into(), base64: crate::hub::blobs::encode_b64(run.code.as_bytes()) });
        let live = self.clone();
        let (id, fail) = (run.call_id.clone(), propose.clone());
        segment(&id, fail, move || {
            let (step, waiting) = subnet_script::start(&run.source(), &run.limits);
            let mut events = vec![Event::ScriptStarted { call_id: run.call_id.clone(), code: format!("blob:{hash}"), engine: ENGINE.into() }];
            live.keep(&run.call_id, 0, waiting);
            events.extend(step_events(&run.call_id, 0, step));
            propose(events);
        });
    }

    /// Goes on with a run: its newest suspension is answered (or it has
    /// none yet, after a crash).
    pub fn resume(self: &Arc<Self>, run: Run, propose: impl Fn(Vec<Event>) + Send + Clone + 'static) {
        let held = self.0.lock().unwrap().remove(&run.call_id);
        let live = self.clone();
        let (id, fail) = (run.call_id.clone(), propose.clone());
        segment(&id, fail, move || {
            let (call_id, n) = (run.call_id.clone(), run.journal.len());
            let mut events = vec![];
            let (step, waiting) = match (held, run.journal.last()) {
                // Its interpreter waits at exactly this suspension: on with the answers.
                (Some((at, w)), Some(last)) if at + 1 == n && run.engine == ENGINE => subnet_script::resume(w, &subnet_script::answers_of(last)),
                _ => {
                    if run.engine != ENGINE {
                        events.push(Event::ScriptReplayed { call_id: call_id.clone(), from_engine: run.engine.clone(), to_engine: ENGINE.into() });
                    }
                    match subnet_script::replay(&run.source(), &run.limits, &run.journal) {
                        Ok(r) => r,
                        Err(e) => {
                            tracing::warn!(%call_id, error = %e, "a script run can't be rebuilt");
                            events.push(Event::ToolResult { call_id, content: format!("error: {e}"), is_error: true, usage: None });
                            return propose(events);
                        }
                    }
                }
            };
            live.keep(&call_id, n, waiting);
            events.extend(step_events(&call_id, n, step));
            propose(events);
        });
    }

    fn keep(&self, call_id: &str, n: usize, w: Option<Waiting>) {
        if let Some(w) = w {
            self.0.lock().unwrap().insert(call_id.to_string(), (n, w));
        }
    }

    /// Forgets the runs of a step that's over.
    pub fn retain(&self, a: &Agent) {
        self.0.lock().unwrap().retain(|id, _| a.script_run(id).is_some());
    }
}

/// A script's internal call the node answers (`__now`, `__random`): its
/// result, or `None` for one it doesn't.
pub fn internal_answer(name: &str) -> Option<String> {
    match name {
        scripting::NOW => Some(now_ms().to_string()),
        scripting::RANDOM => {
            // Not reproducible, and needn't be: the answer is logged.
            use std::hash::{BuildHasher, Hasher};
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
            Some(((h.finish() >> 11) as f64 / (1u64 << 53) as f64).to_string())
        }
        _ => None,
    }
}

/// `ctx.think(prompt)`'s model call: the agent's system prompt and the
/// prompt alone, no tools.
pub fn think_messages(system: &str, call: &ToolCall) -> Result<Vec<Message>, String> {
    let prompt = serde_json::from_str::<Value>(&call.function.arguments).ok().and_then(|v| v["prompt"].as_str().map(String::from)).ok_or("think needs a prompt")?;
    Ok(vec![Message::system(system.to_string()), Message::user(prompt)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_as_sleep_takes_them() {
        assert_eq!(duration_ms(&json!("30s")), Some(30_000));
        assert_eq!(duration_ms(&json!("10m")), Some(600_000));
        assert_eq!(duration_ms(&json!("2h")), Some(7_200_000));
        assert_eq!(duration_ms(&json!("1d")), Some(86_400_000));
        assert_eq!(duration_ms(&json!("250ms")), Some(250));
        assert_eq!(duration_ms(&json!(1500)), Some(1500));
        assert_eq!(duration_ms(&json!("soon")), None);
    }

    #[test]
    fn a_sleep_gets_its_end_from_the_nodes_clock() {
        let before = now_ms();
        let ev = step_events("c1", 3, Step::Calls(vec![ScriptCallItem { name: scripting::SLEEP.into(), input: json!({"d": "1s"}) }]));
        let [Event::ScriptCall { n: 3, calls, .. }] = &ev[..] else { panic!("{ev:?}") };
        let until = calls[0].input["until"].as_u64().unwrap();
        assert!(until >= before + 1000 && until <= now_ms() + 1000);
        // A timers' wait keeps the `until` it was given.
        let wait = step_events("c1", 4, Step::Calls(vec![ScriptCallItem { name: scripting::SLEEP.into(), input: json!({"until": 1234}) }]));
        let [Event::ScriptCall { calls, .. }] = &wait[..] else { panic!("{wait:?}") };
        assert_eq!(calls[0].input, json!({"until": 1234}));
        let bad = step_events("c1", 0, Step::Calls(vec![ScriptCallItem { name: scripting::SLEEP.into(), input: json!({"d": "x"}) }]));
        assert!(matches!(&bad[..], [Event::ToolResult { is_error: true, .. }]));
    }
}
