//! scripting.run end to end: hub, node and a scripted LLM, in-process.

mod common;

use common::llm::{last_tool_result, text, tool_call};
use common::net::{Net, agent, nodes};
use serde_json::{Value, json};
use subnet_core::addr::Addr;
use subnet_core::proto::Op;

const CODER: &str = "You write scripts.";

fn cluster(extra: &str) -> String {
    format!(
        "{}{}mixture \"coder\" {{\n  agent = \"worker\"\n  mcp = [\"scripting\"]\n}}\n",
        nodes(&["s"]),
        agent("worker", CODER, "{llm}", &["s"], extra),
    )
}

/// The model runs `code`, then answers with the run's result.
fn script_then_echo(n: &Net, code: &str) {
    let code = code.to_string();
    n.llm.push(CODER, move |_| tool_call("c1", "scripting.run", json!({ "code": code })));
    n.llm.push(CODER, |body| text(&[&last_tool_result(body)]));
}

#[tokio::test]
async fn a_script_calls_tools_and_the_model_gets_what_it_returns() {
    let n = Net::new(&cluster("")).await;
    n.node("s").await;
    script_then_echo(&n, r#"
        const types = await agent.types();
        console.log("types:", types.length);
        return { names: types.map((t) => t.name) };
    "#);
    let id = n.spawn("coder", "list the types").await;
    let m = n.mail().await;
    let out: Value = serde_json::from_str(m["content"].as_str().unwrap()).unwrap();
    let mut names: Vec<String> = serde_json::from_value(out["value"]["names"].clone()).unwrap();
    names.sort();
    assert_eq!(names, ["coder", "worker"], "{out}");
    assert_eq!(out["console"], "types: 2");
    // The model was offered the scripting tools, and saw only the run's result.
    let req = &n.llm.requests()[0];
    let names: Vec<&str> = req["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"scripting__run") && names.contains(&"scripting__get_skill"), "{names:?}");
    let t = n.t(id).await;
    let tool_msgs = t["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").count();
    assert_eq!(tool_msgs, 1);
}

#[tokio::test]
async fn a_scripts_call_waits_for_approval_like_any() {
    let n = Net::new(&cluster("  approve = [\"list_agents\"]")).await;
    n.node("s").await;
    script_then_echo(&n, "const a = await agent.list(); return a.length;");
    let id = n.spawn("coder", "count agents").await;
    let t = n.until(id, "approval", |t| t["awaiting_approval"].is_object()).await;
    assert_eq!(t["awaiting_approval"]["id"], "c1/0");
    assert_eq!(t["awaiting_approval"]["function"]["name"], "list_agents");
    n.hub.op(&Addr::root(), Op::Approve { id, call_id: "c1/0".into(), approved: true, reason: None }).await.unwrap();
    let m = n.mail().await;
    let out: Value = serde_json::from_str(m["content"].as_str().unwrap()).unwrap();
    assert_eq!(out["value"], 1);
}

#[tokio::test]
async fn a_failing_script_is_the_calls_error() {
    let n = Net::new(&cluster("")).await;
    n.node("s").await;
    script_then_echo(&n, "throw new Error('no luck');");
    n.spawn("coder", "fail").await;
    let m = n.mail().await;
    assert!(m["content"].as_str().unwrap().contains("Error: no luck"), "{m}");
}

#[tokio::test]
async fn a_failed_scripts_console_comes_with_its_error() {
    // What it logged before it failed: the error as node prints it, and the
    // console, as the call's (and `run_script`'s) result.
    let n = Net::new(&cluster("")).await;
    n.node("s").await;
    script_then_echo(&n, "console.log('before'); process.stdout.write('partial'); throw new Error('no luck');");
    n.spawn("coder", "fail").await;
    let m = n.mail().await;
    let out: Value = serde_json::from_str(m["content"].as_str().unwrap()).unwrap();
    assert_eq!(out, json!({"error": "Error: no luck\n    at script:1:63\n    at ModuleJob.run (node:internal/modules/esm/module_job:343:25)\n    at async onImport.tracePromise.__proto__ (node:internal/modules/esm/loader:681:26)\n    at async asyncRunEntryPointWithESMLoader (node:internal/modules/run_main:117:5)", "console": "before\npartial"}), "{m}");
    let r = n.hub.run_script(&Addr::root(), "coder", "console.log('hi'); Promise.reject('why');", None, Some(20_000)).await.unwrap();
    assert!(r.done && r.value.is_none(), "{r:?}");
    assert_eq!(r.console.as_deref(), Some("hi"));
    assert!(r.error.as_deref().is_some_and(|e| e.starts_with("UnhandledPromiseRejection: ") && e.contains("with the reason \"why\".")), "{r:?}");
}

#[tokio::test]
async fn a_script_type_answers_each_message_with_its_main() {
    let script = r#"  script = <<-TS
    async function main(msg, ctx) {
      const types = await agent.types();
      return `${msg.content}: ${types.length} types`;
    }
  TS"#;
    let cluster = format!("{}{}agent \"watcher\" {{\n  nodes = [\"s\"]\n{script}\n}}\n", nodes(&["s"]), agent("worker", CODER, "{llm}", &["s"], ""));
    let n = Net::new(&cluster).await;
    n.node("s").await;
    let id = n.spawn("watcher", "hello").await;
    assert_eq!(n.mail().await["content"], "hello: 2 types");
    n.hub.op(&Addr::root(), Op::Send { to: Addr::Agent(id), content: "again".into() }).await.unwrap();
    assert_eq!(n.mail().await["content"], "again: 2 types");
    assert!(n.llm.requests().is_empty(), "no model was asked");
}

#[tokio::test]
async fn run_script_runs_code_for_a_caller_outside_the_cluster() {
    let n = Net::new(&cluster("  approve = [\"list_agents\"]")).await;
    n.node("s").await;
    let r = n.hub.run_script(&Addr::root(), "coder", "const t = await agent.types(); console.log('hi'); return t.length;", None, Some(20_000)).await.unwrap();
    assert!(r.done, "{r:?}");
    assert_eq!((r.value, r.console.as_deref(), r.error), (Some(json!(2)), Some("hi"), None));
    // One that waits for a person comes back unfinished, with its agent to follow.
    let r = n.hub.run_script(&Addr::root(), "coder", "return (await agent.list()).length;", None, Some(300)).await.unwrap();
    assert!(!r.done);
    let t = n.until(r.agent, "approval", |t| t["awaiting_approval"].is_object()).await;
    assert_eq!(t["awaiting_approval"]["function"]["name"], "list_agents");
    // Only mixtures that list scripting.
    let e = n.hub.run_script(&Addr::root(), "worker", "return 1;", None, None).await.unwrap_err();
    assert!(e.to_string().contains("doesn't list scripting"), "{e}");
    assert!(n.hub.script_skill("coder", "tools").await.unwrap().contains("declare const agent"));
}

#[tokio::test]
async fn a_script_type_decides_for_a_hook() {
    let judge = r#"agent "judge" {
  nodes = ["s"]
  script = <<-TS
    async function main(msg, ctx) {
      const q = JSON.parse(msg.content);
      return q.input.tool === "list_agents" ? { decision: "deny", reason: "not for " + q.agent.type.split("@")[0] } : { decision: "allow" };
    }
  TS
}
hook "guard" {
  on    = "pre_tool"
  tools = ["list_agents"]
  run   { spawn = "judge" }
}
"#;
    let cluster = format!("{}{}{judge}", nodes(&["s"]), agent("worker", CODER, "{llm}", &["s"], "  hooks = [\"guard\"]"));
    let n = Net::new(&cluster).await;
    n.node("s").await;
    n.llm.push(CODER, |_| tool_call("c1", "list_agents", json!({})));
    n.llm.push(CODER, |body| text(&[&last_tool_result(body)]));
    n.spawn("worker", "list").await;
    assert_eq!(n.mail().await["content"], "[denied by hook guard: not for worker]");
}

#[tokio::test]
async fn new_scripting_limits_make_a_mixtures_agents_outdated() {
    let n = Net::new(&cluster("")).await;
    n.node("s").await;
    n.llm.say(CODER, &["hi"]);
    let id = n.spawn("coder", "hi").await;
    n.mail().await;
    assert_eq!(n.t(id).await["outdated"], Value::Null, "listing scripting isn't a change");
    n.apply(&cluster("").replace("  mcp = [\"scripting\"]\n", "  mcp = [\"scripting\"]\n  scripting {\n    max_calls = 7\n  }\n")).await;
    assert_eq!(n.t(id).await["outdated"], true);
}

#[tokio::test]
async fn timers_overlap_and_wait_durably() {
    // Two timers in parallel take one wait, not two; `setTimeout(fn, 0)`
    // runs after the promise callbacks; an interval repeats until cleared;
    // a timer still pending when the code returns runs before the run ends.
    let n = Net::new(&cluster("")).await;
    n.node("s").await;
    script_then_echo(&n, r#"
        const log = [];
        setTimeout(() => log.push("zero"), 0);
        Promise.resolve().then(() => log.push("micro"));
        const t0 = Date.now();
        await Promise.all([new Promise((r) => setTimeout(r, 300)), new Promise((r) => setTimeout(() => r(log.push("b")), 300))]);
        const took = Date.now() - t0;
        let i = 0;
        await new Promise((r) => { const iv = setInterval(() => { if (++i === 3) { clearInterval(iv); r(); } }, 20); });
        setTimeout(() => console.log("late"), 50);
        return { log, i, overlapped: took >= 300 && took < 550 };
    "#);
    n.spawn("coder", "wait").await;
    let m = n.mail().await;
    let out: Value = serde_json::from_str(m["content"].as_str().unwrap()).unwrap();
    assert_eq!(out["value"], json!({"log": ["micro", "zero", "b"], "i": 3, "overlapped": true}), "{out}");
    assert_eq!(out["console"], "late");
}
