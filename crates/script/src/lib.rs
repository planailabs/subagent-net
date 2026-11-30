//! Durable TypeScript scripts (the `scripting` MCP): the driver around the
//! vendored zapcode. No I/O: whoever runs a script (the node) answers each
//! call it makes, and a run is rebuilt from its journal by [`replay`].
//!
//! Only text crosses between the script and the host: the prelude
//! (`subnet_core::scripting::prelude`) sends each call's arguments as JSON
//! and parses each answer, and the program ends with JSON text of
//! `{value, console}`.

use serde_json::{Value, json};
use subnet_core::agent::{ScriptCallItem, Suspension};
use subnet_core::scripting::{self, Limits};
use zapcode_core::{ResourceLimits, Value as Z, VmState, ZapcodeRun, ZapcodeSnapshot};

/// The engine runs are made on: the vendored zapcode's source, hashed.
pub const ENGINE: &str = env!("SUBNET_ZAPCODE_ENGINE");

/// The one external function the prelude calls.
const CALL: &str = "__call";

/// The prelude's console: the lines a failed run had logged.
const LOGS: &str = "__logs";

/// The line before a program's own code: errors' `stack` counts lines from
/// the one after it (`script:1:…`); the prelude's frames are left out.
const CODE: &str = "//# script\n";
/// The line after it.
const END: &str = "//# end\n";

/// The program's own code run (its end awaited): what it throws is node's
/// uncaught error of a module (`uncaughtException` listeners get it, with
/// `unhandledRejection` as origin; else `exit` and the run fails with it).
/// (Its `__out` is declared before the program's own code, with the
/// prelude: the host's, which the code doesn't see.)
const RUN: &str = "try { __out = await ";
/// Then the loop, `beforeExit`/`exit`, and the result.
const AFTER: &str = " } catch (__e) { if (typeof __fatal !== \"function\") { throw __e; } __fatal(__e, \"unhandledRejection\", undefined); }\nawait __idle();\nawait __atExit();\nJSON.stringify({ value: __out === undefined ? null : __out, console: __logs.join(\"\\n\") })\n";

/// The lines a program's own code is on, first and last.
fn code_lines(source: &str) -> (u32, u32) {
    let line_after = |mark: &str| source.find(mark).map(|i| source[..i + mark.len()].matches('\n').count() as u32 + 1);
    let first = line_after(CODE).unwrap_or(1);
    (first, line_after(END).map_or(u32::MAX, |l| l.saturating_sub(2)))
}

/// What a run does next.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// It called the host: these calls (several: `tools.parallel`), to be
    /// answered in this order.
    Calls(Vec<ScriptCallItem>),
    /// It ended: what it returned (JSON) and what it logged.
    Done { value: Value, console: String },
    /// It failed: an uncaught exception or a rejection nothing handled (as
    /// node prints it), a limit, code that doesn't parse, `process.exit(n)`
    /// with `n` not 0; with what it logged until then.
    Failed { error: String, console: String },
}

/// A run waiting for its calls' answers: the interpreter's state, which
/// can live only as long as the node keeps it ([`replay`] rebuilds it).
#[derive(Debug)]
pub struct Waiting {
    snapshot: ZapcodeSnapshot,
    /// `tools.parallel`: the answers go back as one array.
    parallel: bool,
}

/// A code-mode program (`scripting.run`): the prelude, then `code` as the
/// body of an async function.
pub fn program(prelude: &str, code: &str) -> String {
    format!(
        "{prelude}\n{}async function __main() {{\n{CODE}{code}\n{END}}}\n{RUN}__main();{AFTER}",
        script_bytes(code)
    )
}

/// What node had read of the script when it starts (its source's bytes):
/// the prelude's `Buffer` pool starts after it, as node's does.
fn script_bytes(code: &str) -> String {
    format!("const __scriptBytes = {};\nlet __out;\n", code.len())
}

/// A script agent's turn: the prelude, its file (which defines
/// `main(msg, ctx)`), and the call of `main` with the turn's message.
pub fn agent_program(prelude: &str, file: &str, msg: &Value) -> String {
    let msg = serde_json::to_string(&msg.to_string()).unwrap();
    format!(
        "{prelude}\n{}const __ctx = {{ think: (prompt) => __c(\"__think\", {{ prompt: prompt }}) }};\n{CODE}{file}\n{END}{RUN}main(JSON.parse({msg}), __ctx);{AFTER}",
        script_bytes(file)
    )
}

fn limits(l: &Limits) -> ResourceLimits {
    // Recursion as deep as node's (frames live on the heap; the memory limit
    // bounds them).
    ResourceLimits { memory_limit_bytes: l.memory_mb as usize * 1024 * 1024, time_limit_ms: l.cpu_ms, max_stack_depth: 10_000, ..ResourceLimits::default() }
}

/// node's own modules, registered with the engine once (compiled by a run
/// only when it first imports one).
fn register_modules() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for (id, source) in scripting::NODE_MODULES {
            zapcode_core::register_host_module(id, &format!("node:{id}"), scripting::NODE_MODULE_PARAMS, source);
        }
        for (id, source) in scripting::SCRIPT_MODULES {
            zapcode_core::register_host_module(id, "", scripting::NODE_MODULE_PARAMS, source);
        }
    });
}

/// Starts a program.
pub fn start(source: &str, l: &Limits) -> (Step, Option<Waiting>) {
    register_modules();
    let state = ZapcodeRun::new(source.to_string(), vec![], vec![CALL.into()], limits(l)).and_then(|r| {
        let (first, last) = code_lines(source);
        r.with_origin("script", first, last).with_report(LOGS).start(vec![])
    });
    drive(state)
}

/// Goes on with a waiting run: one answer per call it made (as
/// [`scripting::host_answer`] gives them).
pub fn resume(w: Waiting, answers: &[Value]) -> (Step, Option<Waiting>) {
    let answer = if w.parallel { Value::Array(answers.to_vec()) } else { answers.first().cloned().unwrap_or(Value::Null) };
    drive(w.snapshot.resume(Z::String(answer.to_string().into())))
}

/// The answers a suspension of the journal had, as the script reads them.
pub fn answers_of(s: &Suspension) -> Vec<Value> {
    s.calls
        .iter()
        .zip(&s.results)
        .map(|(c, r)| r.as_ref().map_or(Value::Null, |r| scripting::host_answer(&r.content, r.is_error, &c.name)))
        .collect()
}

/// Whether the call the code makes now is the one the journal has. A
/// sleep's input is the script's `d` plus the node's `until`.
fn same(made: &ScriptCallItem, logged: &ScriptCallItem) -> bool {
    if made.name != logged.name {
        return false;
    }
    // A timers' wait (`{until}`, from the logged clock) is compared whole.
    if made.name == scripting::SLEEP && made.input.get("d").is_some() {
        return made.input["d"] == logged.input["d"];
    }
    made.input == logged.input
}

/// Rebuilds a run from its journal: runs the program again, checking that
/// each suspension makes the calls the journal has and answering them from
/// it, up to where the journal ends. Then it's where the run was: waiting
/// for its newest suspension's answers (still to come), or past them.
/// A call that isn't the logged one is an error: the run changed.
pub fn replay(source: &str, l: &Limits, journal: &[Suspension]) -> Result<(Step, Option<Waiting>), String> {
    let (mut step, mut waiting) = start(source, l);
    for (n, s) in journal.iter().enumerate() {
        let Step::Calls(made) = &step else {
            return Err(format!("the run changed at call {n}: it ends now ({}), the log has {}", describe(&step), names(&s.calls)));
        };
        if made.len() != s.calls.len() || !made.iter().zip(&s.calls).all(|(m, c)| same(m, c)) {
            return Err(format!("the run changed at call {n} (was {}, now {})", names(&s.calls), names(made)));
        }
        if s.results.iter().any(Option::is_none) {
            // Its newest suspension, still waiting: the run is there.
            return Ok((step, waiting));
        }
        let w = waiting.take().expect("a run that called waits");
        (step, waiting) = resume(w, &answers_of(s));
    }
    Ok((step, waiting))
}

fn names(calls: &[ScriptCallItem]) -> String {
    calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn describe(step: &Step) -> String {
    match step {
        Step::Calls(c) => format!("calls {}", names(c)),
        Step::Done { .. } => "it returned".into(),
        Step::Failed { error, .. } => format!("it failed: {error}"),
    }
}

/// Runs until the program needs the host or ends; `re.*` is answered here.
fn drive(mut state: Result<VmState, zapcode_core::ZapcodeError>) -> (Step, Option<Waiting>) {
    loop {
        match state {
            Err(e) => return (failed(e), None),
            Ok(VmState::Complete(v)) => return (done(v), None),
            Ok(VmState::Suspended { function_name, args, snapshot }) => {
                if function_name != CALL {
                    return (Step::Failed { error: format!("unknown external function {function_name}"), console: String::new() }, None);
                }
                let text = |i: usize| match args.get(i) {
                    Some(Z::String(s)) => s.to_string(),
                    _ => String::new(),
                };
                let (name, input) = (text(0), serde_json::from_str::<Value>(&well_formed(&text(1))).unwrap_or(Value::Null));
                if name == scripting::RE {
                    state = snapshot.resume(Z::String(regex_answer(&input).to_string().into()));
                    continue;
                }
                if name == scripting::PARALLEL {
                    let calls: Vec<ScriptCallItem> = input
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|c| ScriptCallItem { name: c["tool"].as_str().unwrap_or_default().to_string(), input: c.get("args").cloned().unwrap_or(json!({})) })
                        .collect();
                    if calls.is_empty() {
                        state = snapshot.resume(Z::String("[]".into()));
                        continue;
                    }
                    return (Step::Calls(calls), Some(Waiting { snapshot, parallel: true }));
                }
                return (Step::Calls(vec![ScriptCallItem { name, input }]), Some(Waiting { snapshot, parallel: false }));
            }
        }
    }
}

/// JSON text with its lone surrogates (`"\ud83d"`, which `JSON.stringify`
/// writes for a string holding one) as U+FFFD, as node prints them: serde
/// takes no lone surrogate.
fn well_formed(s: &str) -> std::borrow::Cow<'_, str> {
    let unit = |b: &[u8], i: usize| -> Option<u16> {
        let h = b.get(i..i + 6)?;
        if h[0] != b'\\' || h[1] != b'u' {
            return None;
        }
        u16::from_str_radix(std::str::from_utf8(&h[2..]).ok()?, 16).ok()
    };
    let b = s.as_bytes();
    if !s.contains("\\ud") && !s.contains("\\uD") {
        return std::borrow::Cow::Borrowed(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && b.get(i + 1) == Some(&b'\\') {
            out.push_str("\\\\");
            i += 2;
            continue;
        }
        match unit(b, i) {
            Some(h @ 0xD800..=0xDBFF) => match unit(b, i + 6) {
                Some(0xDC00..=0xDFFF) => {
                    out.push_str(&s[i..i + 12]);
                    i += 12;
                }
                _ => {
                    let _ = h;
                    out.push_str("\\ufffd");
                    i += 6;
                }
            },
            Some(0xDC00..=0xDFFF) => {
                out.push_str("\\ufffd");
                i += 6;
            }
            _ => {
                let c = s[i..].chars().next().unwrap_or(' ');
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    std::borrow::Cow::Owned(out)
}

/// How a run failed: the error as node prints it, with what it logged;
/// `process.exit(0)` is an end without a value.
fn failed(e: zapcode_core::ZapcodeError) -> Step {
    match e {
        zapcode_core::ZapcodeError::Uncaught { error, report, console } => match *error {
            zapcode_core::ZapcodeError::Exit(0) => Step::Done { value: Value::Null, console },
            _ => Step::Failed { error: report, console },
        },
        e => Step::Failed { error: e.to_string(), console: String::new() },
    }
}

/// The program's last value: JSON text of `{value, console}`.
fn done(v: Z) -> Step {
    let fail = |error: String| Step::Failed { error, console: String::new() };
    let Z::String(s) = v else { return fail(format!("the program ended without its result ({v:?})")) };
    match serde_json::from_str::<Value>(&well_formed(&s)) {
        Ok(mut o) => Step::Done { value: o["value"].take(), console: o["console"].as_str().unwrap_or_default().to_string() },
        Err(e) => fail(format!("the program's result isn't JSON: {e}")),
    }
}

/// `re.*`: `{op, pattern, text, replacement, flags}` → a host answer.
fn regex_answer(a: &Value) -> Value {
    let s = |k: &str| a[k].as_str().unwrap_or_default();
    let flags = s("flags");
    let re = match regex::RegexBuilder::new(s("pattern"))
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .size_limit(1 << 20)
        .build()
    {
        Ok(r) => r,
        Err(e) => return json!({"ok": false, "kind": "error", "error": format!("bad pattern: {e}"), "tool": "re"}),
    };
    let text = s("text");
    let groups = |c: regex::Captures| -> Value { c.iter().map(|g| g.map_or(Value::Null, |m| json!(m.as_str()))).collect() };
    let value = match s("op") {
        "test" => json!(re.is_match(text)),
        "match" => re.captures(text).map_or(Value::Null, groups),
        "matchAll" => Value::Array(re.captures_iter(text).map(groups).collect()),
        "replace" => json!(re.replace_all(text, s("replacement")).into_owned()),
        "split" => json!(re.split(text).collect::<Vec<_>>()),
        op => return json!({"ok": false, "kind": "error", "error": format!("no re.{op}"), "tool": "re"}),
    };
    json!({"ok": true, "value": value})
}

#[cfg(test)]
mod tests;
