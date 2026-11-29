//! The engine gate: recorded runs (their whole program, journal and end)
//! must replay to the same end on this engine. A zapcode change (a patch,
//! another base) that fails this changes how scripts behave: runs in
//! flight would fail to resume. `SUBNET_RECORD=1` records the corpus anew
//! (only when the change of behaviour is meant).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use subnet_core::agent::{ScriptResult, Suspension};
use subnet_core::chat::ToolDef;
use subnet_core::scripting::{self, Limits};
use subnet_script::{Step, replay, resume, start};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/journals")
}

/// Scripts as agents write them, and how the host answers their calls.
fn corpus() -> Vec<(&'static str, &'static str)> {
    vec![
        ("paging", r#"
            let cursor = null; const open = [];
            do {
              const page = JSON.parse(await tools.gitlab.list_merge_requests({ state: "opened", cursor }));
              for (const mr of page.items) if (mr.labels.includes("review")) open.push(mr);
              cursor = page.next;
            } while (cursor && open.length < 5);
            return open.map((mr) => `!${mr.iid} ${mr.title}`).join("\n");
        "#),
        ("fan-out", r#"
            const hits = JSON.parse(await tools.web.search({ q: "zapcode" }));
            const pages = await tools.parallel(hits.slice(0, 3).map((h) => ({ tool: "web.fetch", args: { url: h.url } })));
            const counts = {};
            for (const [i, p] of pages.entries()) counts[hits[i].url] = p.length;
            console.log("fetched", pages.length);
            return counts;
        "#),
        ("errors", r#"
            const seen = [];
            for (const cmd of ["ls", "rm -rf /", "boom"]) {
              try { seen.push(await tools.shell.run({ cmd })); }
              catch (e) { seen.push(e instanceof Denied ? "denied:" + e.by : "error:" + e.message); }
            }
            return seen;
        "#),
        ("helpers", r#"
            function score(t) { return t.split(" ").filter((w) => w.length > 3).length; }
            class Tally { constructor() { this.n = 0; } add(x) { this.n += x; return this; } }
            const t = new Tally();
            const words = ["the quick brown fox", "jumps over", "a lazy dog"];
            words.forEach((w) => t.add(score(w)));
            const shared = []; const alias = shared; alias.push(t.n);
            let n = 0; const inc = () => { n += 1; }; inc(); inc();
            return { tally: t.n, shared, n, re: re.match("(\\w+) (\\w+)", words[0]) };
        "#),
        ("clock", r#"
            const t0 = now();
            await sleep("10m");
            const r = Math.random();
            const kids = [(await agent.spawn("helper", "a")).id];
            const reports = await agent.wait(kids);
            return { waited: now() - t0 >= 0, r, reports: Object.keys(reports).length };
        "#),
    ]
}

/// The host's answers: deterministic, by call.
fn answer(name: &str, input: &Value, n: usize) -> (String, bool) {
    match name {
        "gitlab.list_merge_requests" => {
            let page = if input["cursor"].is_null() { 0 } else { input["cursor"].as_i64().unwrap() };
            let items: Vec<Value> = (0..3).map(|i| json!({"iid": page * 3 + i, "title": format!("mr {}", page * 3 + i), "labels": if i % 2 == 0 { json!(["review"]) } else { json!([]) }})).collect();
            (json!({"items": items, "next": if page < 3 { json!(page + 1) } else { Value::Null }}).to_string(), false)
        }
        "web.search" => (json!([{"url": "a"}, {"url": "b"}, {"url": "c"}, {"url": "d"}]).to_string(), false),
        "web.fetch" => (format!("page {}", input["url"].as_str().unwrap()).repeat(2), false),
        "shell.run" => match input["cmd"].as_str().unwrap() {
            "rm -rf /" => ("[denied by hook guard: no]".into(), false),
            "boom" => ("error: exit 1".into(), true),
            other => (format!("ran {other}"), false),
        },
        "__now" => ((1_700_000_000_000u64 + n as u64 * 1000).to_string(), false),
        "__random" => ("0.5".into(), false),
        "__sleep" => (String::new(), false),
        "spawn_agent" => (json!({"id": "agent-1"}).to_string(), false),
        "wait_for" => (json!({"agent-1": [{"status": "idle", "content": "ok"}]}).to_string(), false),
        other => panic!("unexpected call {other}"),
    }
}

fn tools() -> Vec<ToolDef> {
    let t = |n: &str| ToolDef { name: n.into(), description: format!("{n}."), parameters: json!({"type": "object"}) };
    let mut v = vec![t("gitlab.list_merge_requests"), t("web.search"), t("web.fetch"), t("shell.run")];
    v.extend(subnet_core::tools::builtin_tools());
    v
}

fn record(source: &str) -> (Step, Vec<Suspension>) {
    let lim = Limits::default();
    let (mut step, mut w) = start(source, &lim);
    let mut journal: Vec<Suspension> = vec![];
    while let Step::Calls(calls) = &step {
        let results = calls.iter().map(|c| { let (content, is_error) = answer(&c.name, &c.input, journal.len()); Some(ScriptResult { content, is_error }) }).collect();
        let s = Suspension { calls: calls.clone(), results };
        let answers = subnet_script::answers_of(&s);
        journal.push(s);
        (step, w) = resume(w.take().unwrap(), &answers);
    }
    (step, journal)
}

fn end(step: &Step) -> Value {
    match step {
        Step::Done { value, console } => json!({"value": value, "console": console}),
        Step::Failed { error, console } => json!({"failed": error, "console": console}),
        Step::Calls(c) => panic!("not at its end: {c:?}"),
    }
}

#[test]
fn recorded_runs_replay_on_this_engine() {
    let prelude = scripting::prelude(&tools(), &[]);
    for (name, code) in corpus() {
        let path = dir().join(format!("{name}.json"));
        if std::env::var_os("SUBNET_RECORD").is_some() {
            let source = subnet_script::program(&prelude, code);
            let (step, journal) = record(&source);
            assert!(matches!(step, Step::Done { .. }), "{name} must finish when recorded: {step:?}");
            let fixture = json!({"engine": subnet_script::ENGINE, "source": source, "journal": journal, "end": end(&step)});
            std::fs::write(&path, serde_json::to_string_pretty(&fixture).unwrap() + "\n").unwrap();
        }
        let f: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e} (record with SUBNET_RECORD=1)", path.display()))).unwrap();
        let journal: Vec<Suspension> = serde_json::from_value(f["journal"].clone()).unwrap();
        let (step, w) = replay(f["source"].as_str().unwrap(), &Limits::default(), &journal).unwrap_or_else(|e| panic!("{name} (recorded on {}): {e}", f["engine"]));
        assert!(w.is_none(), "{name}: replayed to its end");
        assert_eq!(end(&step), f["end"], "{name} (recorded on {}) ends otherwise on {}", f["engine"], subnet_script::ENGINE);
    }
}
