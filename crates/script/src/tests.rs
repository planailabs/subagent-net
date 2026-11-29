use super::*;
use subnet_core::agent::ScriptResult;
use subnet_core::chat::ToolDef;

fn tools() -> Vec<ToolDef> {
    let t = |n: &str| ToolDef { name: n.into(), description: format!("{n}."), parameters: json!({"type": "object"}) };
    let mut v = vec![t("web.search"), t("web.fetch"), t("shell.run"), t("ask")];
    v.extend(subnet_core::tools::builtin_tools());
    v
}

fn prog(code: &str) -> String {
    program(&scripting::prelude(&tools(), &["ask".into()]), code)
}

fn lim() -> Limits {
    Limits { cpu_ms: 2000, ..Default::default() }
}

/// Runs to the end, answering each call with `answer(name, input)` as
/// the node would (text results), and records the journal.
fn run_all(source: &str, mut answer: impl FnMut(&str, &Value) -> (String, bool)) -> (Step, Vec<Suspension>) {
    let (mut step, mut w) = start(source, &lim());
    let mut journal = vec![];
    while let Step::Calls(calls) = &step {
        let results: Vec<Option<ScriptResult>> = calls
            .iter()
            .map(|c| {
                let (content, is_error) = answer(&c.name, &c.input);
                Some(ScriptResult { content, is_error })
            })
            .collect();
        let s = Suspension { calls: calls.clone(), results };
        let answers = answers_of(&s);
        journal.push(s);
        (step, w) = resume(w.take().unwrap(), &answers);
    }
    (step, journal)
}

fn done_value(step: &Step) -> &Value {
    match step {
        Step::Done { value, .. } => value,
        other => panic!("not done: {other:?}"),
    }
}

#[test]
fn engine_names_the_vendored_source() {
    assert!(ENGINE.starts_with("zapcode-") && ENGINE.len() == "zapcode-".len() + 12, "{ENGINE}");
}

#[test]
fn a_script_loops_over_calls_and_returns_json() {
    let code = r#"
        const out = [];
        for (const q of ["a", "b"]) {
            const r = JSON.parse(await tools.web.search({ q }));
            out.push(`${q}:${r.hits}`);
        }
        console.log("searched", out.length, { n: 2 });
        return { out, total: out.length };
    "#;
    let (step, journal) = run_all(&prog(code), |name, input| {
        assert_eq!(name, "web.search");
        (json!({"hits": input["q"].as_str().unwrap().len() * 10}).to_string(), false)
    });
    assert_eq!(journal.len(), 2);
    assert_eq!(journal[1].calls[0].input, json!({"q": "b"}));
    let Step::Done { value, console } = &step else { panic!("{step:?}") };
    assert_eq!(value, &json!({"out": ["a:10", "b:10"], "total": 2}));
    assert_eq!(console, "searched 2 { n: 2 }");
}

#[test]
fn parallel_calls_are_one_suspension() {
    let code = r#"const rs = await tools.parallel([{ tool: "web.fetch", args: { url: "u1" } }, { tool: "web.fetch", args: { url: "u2" } }]); return rs;"#;
    let (step, journal) = run_all(&prog(code), |_, input| (format!("page {}", input["url"].as_str().unwrap()), false));
    assert_eq!(journal.len(), 1);
    assert_eq!(journal[0].calls.len(), 2);
    assert_eq!(done_value(&step), &json!(["page u1", "page u2"]));
}

#[test]
fn errors_and_refusals_are_thrown_as_their_classes() {
    let code = r#"
        const seen = [];
        try { await tools.shell.run({ cmd: "rm" }); } catch (e) { seen.push([e instanceof Denied, e instanceof Error, e.by, e.message]); }
        try { await tools.web.fetch({ url: "x" }); } catch (e) { seen.push([e instanceof ToolError, e instanceof Denied, e.tool, e.message]); }
        return seen;
    "#;
    let (step, _) = run_all(&prog(code), |name, _| match name {
        "shell.run" => ("[denied by hook no-rm: not here]".into(), false),
        _ => ("error: 404".into(), true),
    });
    assert_eq!(done_value(&step), &json!([[true, true, "no-rm", "not here"], [true, false, "web.fetch", "404"]]));
}

#[test]
fn an_uncaught_error_fails_the_run_with_its_message() {
    let (step, _) = run_all(&prog("await tools.web.fetch({ url: 'x' });"), |_, _| ("error: gone".into(), true));
    let Step::Failed(e) = step else { panic!("{step:?}") };
    assert!(e.contains("ToolError: gone"), "{e}");
    let (step, _) = start(&prog("throw new Error('mine');"), &lim());
    assert!(matches!(&step, Step::Failed(e) if e.contains("Error: mine")), "{step:?}");
}

#[test]
fn built_ins_and_clients_and_the_clock_are_calls_too() {
    let code = r#"
        const a = await agent.spawn("helper", "do it");
        const r = await agent.wait([a.id]);
        const yes = await client.ask({ question: "ok?" });
        const t = now();
        await sleep("10m");
        return [a.id, r[a.id].length, yes, t];
    "#;
    let (step, journal) = run_all(&prog(code), |name, _| match name {
        "spawn_agent" => (json!({"id": "agent-1"}).to_string(), false),
        "wait_for" => (json!({"agent-1": [{"status": "idle", "content": "done"}]}).to_string(), false),
        "ask" => ("yes".into(), false),
        "__now" => ("1700000000000".into(), false),
        "__sleep" => (String::new(), false),
        other => panic!("{other}"),
    });
    let names: Vec<&str> = journal.iter().map(|s| s.calls[0].name.as_str()).collect();
    assert_eq!(names, ["spawn_agent", "wait_for", "ask", "__now", "__sleep"]);
    assert_eq!(journal[4].calls[0].input, json!({"d": "10m"}));
    assert_eq!(done_value(&step), &json!(["agent-1", 1, "yes", 1700000000000i64]));
}

#[test]
fn regular_expressions_run_here_and_are_not_calls() {
    let code = r#"return [re.test("^a.c$", "ABC", "i"), re.match("(\\d+)-(\\d+)", "x 12-34 y"), re.replace("o", "foo", "0"), re.split(",\\s*", "a, b,c")];"#;
    let (step, journal) = run_all(&prog(code), |n, _| panic!("no call expected: {n}"));
    assert!(journal.is_empty());
    assert_eq!(done_value(&step), &json!([true, ["12-34", "12", "34"], "f00", ["a", "b", "c"]]));
}

#[test]
fn replay_rebuilds_a_run_from_its_journal() {
    let code = r#"let n = 0; for (const u of ["a", "b", "c"]) { n += (await tools.web.fetch({ url: u })).length; } return n;"#;
    let source = prog(code);
    let (end, journal) = run_all(&source, |_, i| (i["url"].as_str().unwrap().repeat(2), false));
    // At its end: the same result.
    let (step, w) = replay(&source, &lim(), &journal).unwrap();
    assert_eq!((step, w.is_none()), (end, true));
    // Mid-run, with its newest call still unanswered: waiting there.
    let mut part = journal[..2].to_vec();
    part[1].results = vec![None];
    let (step, w) = replay(&source, &lim(), &part).unwrap();
    assert_eq!(step, Step::Calls(vec![ScriptCallItem { name: "web.fetch".into(), input: json!({"url": "b"}) }]));
    // ... and it goes on from there.
    let (step, _) = resume(w.unwrap(), &[json!({"ok": true, "value": "bb"})]);
    assert!(matches!(step, Step::Calls(_)));
}

#[test]
fn replay_refuses_a_run_that_changed() {
    let (_, journal) = run_all(&prog("return await tools.web.fetch({ url: 'a' });"), |_, _| ("x".into(), false));
    let e = replay(&prog("return await tools.web.fetch({ url: 'b' });"), &lim(), &journal).unwrap_err();
    assert!(e.contains("changed at call 0"), "{e}");
    let e = replay(&prog("return 1;"), &lim(), &journal).unwrap_err();
    assert!(e.contains("it ends now"), "{e}");
}

#[test]
fn a_sleep_replays_with_the_nodes_until_in_its_input() {
    let source = prog("await sleep('1h'); return 1;");
    let (_, mut journal) = run_all(&source, |_, _| (String::new(), false));
    journal[0].calls[0].input["until"] = json!(123);
    assert!(replay(&source, &lim(), &journal).is_ok());
}

#[test]
fn limits_stop_a_runaway_script() {
    let (step, _) = start(&prog("while (true) {}"), &Limits { cpu_ms: 50, ..Default::default() });
    assert!(matches!(&step, Step::Failed(e) if e.contains("time")), "{step:?}");
}

#[test]
fn a_script_agent_turn_calls_main_with_its_message() {
    let file = r#"async function main(msg, ctx) { const why = await ctx.think("why " + msg.content); return { from: msg.from, why }; }"#;
    let source = agent_program(&scripting::prelude(&tools(), &[]), file, &json!({"from": "user:root", "content": "x"}));
    let (step, journal) = run_all(&source, |name, input| {
        assert_eq!((name, input["prompt"].as_str()), ("__think", Some("why x")));
        ("because".into(), false)
    });
    assert_eq!(journal.len(), 1);
    assert_eq!(done_value(&step), &json!({"from": "user:root", "why": "because"}));
}

#[test]
fn math_random_is_the_logged_random() {
    let (step, journal) = run_all(&prog("return [Math.random(), Math.floor(2.7), Math.max(1, 3)];"), |name, _| {
        assert_eq!(name, "__random");
        ("0.25".into(), false)
    });
    assert_eq!(journal.len(), 1);
    assert_eq!(done_value(&step), &json!([0.25, 2, 3]));
}

#[test]
fn math_random_stays_the_logged_random_after_a_call() {
    // The engine kept the built-in `Math` of a resume, not the prelude's
    // `Math.random`: after the first call it gave 0.5.
    let code = "const a = Math.random(); await tools.web.search({ q: 'x' }); return [a, Math.random(), Math.floor(2.7)];";
    let mut n = 0;
    let (step, journal) = run_all(&prog(code), |name, _| match name {
        "__random" => {
            n += 1;
            (format!("0.{n}"), false)
        }
        _ => ("found".into(), false),
    });
    assert_eq!(journal.len(), 3);
    assert_eq!(done_value(&step), &json!([0.1, 0.2, 2]));
    // And so it is on a replay.
    let (step, _) = replay(&prog(code), &lim(), &journal).unwrap();
    assert_eq!(done_value(&step), &json!([0.1, 0.2, 2]));
}

#[test]
fn dates_are_utc_on_the_logged_clock() {
    let code = r#"
        const d = new Date();
        const x = new Date("2024-02-29T13:45:30.250Z");
        const off = new Date("2024-03-01T01:00:00+02:00");
        const u = new Date(Date.UTC(1999, 11, 31, 23, 59, 59, 999));
        return [
            d.getTime(), d.toISOString(),
            x.getUTCFullYear(), x.getUTCMonth(), x.getUTCDate(), x.getUTCDay(), x.getUTCHours(), x.getUTCMinutes(), x.getUTCSeconds(), x.getUTCMilliseconds(),
            off.toISOString(), u.toISOString(), new Date(0).toISOString(), new Date(-86400000).toISOString(),
            Date.parse("nope"), new Date(x.getTime() + 86400000).toISOString().slice(0, 10), x.toJSON(),
        ];
    "#;
    let (step, journal) = run_all(&prog(code), |name, _| {
        assert_eq!(name, "__now");
        ("1700000000000".into(), false)
    });
    assert_eq!(journal.len(), 1, "one clock read, logged");
    assert_eq!(
        done_value(&step),
        &json!([
            1700000000000i64, "2023-11-14T22:13:20.000Z",
            2024, 1, 29, 4, 13, 45, 30, 250,
            "2024-02-29T23:00:00.000Z", "1999-12-31T23:59:59.999Z", "1970-01-01T00:00:00.000Z", "1969-12-31T00:00:00.000Z",
            null, "2024-03-01", "2024-02-29T13:45:30.250Z"
        ])
    );
}


#[test]
fn console_prints_what_json_has_no_text_for() {
    let (step, _) = run_all(&prog("console.log(undefined, 'a', 1, { b: 2 }, null); return 0;"), |n, _| panic!("{n}"));
    let Step::Done { console, .. } = step else { panic!("{step:?}") };
    // As node's `util.inspect` shows them.
    assert_eq!(console, "undefined a 1 { b: 2 } null");
    // An error as JavaScript prints it (`JSON.stringify` of one is `{}`).
    let code = "try { null.x; } catch (e) { console.log('failed:', e); } try { await tools.web.fetch({ url: 'x' }); } catch (e) { console.log(e); } console.log(new RangeError('r')); return 0;";
    let (step, _) = run_all(&prog(code), |_, _| ("error: 404".into(), true));
    let Step::Done { console, .. } = step else { panic!("{step:?}") };
    // As node prints errors: their `stack` (the frames as the interpreter
    // names them, where their calls are: the code's own lines `script:…`,
    // the prelude's `prelude:…`), and their own properties.
    assert_eq!(
        console,
        "failed: TypeError: Cannot read properties of null (reading 'x')\n    at __main\n    at prelude:448:21\nToolError: 404\n    at new ToolError (prelude:1:78)\n    at __u (prelude:3:117)\n    at __c (prelude:4:35)\n    at fetch (prelude:22:70)\n    at __main (script:1:80)\n    at prelude:448:21 {\n  tool: 'web.fetch'\n}\nRangeError: r\n    at __main (script:1:145)\n    at prelude:448:21"
    );
}

#[test]
fn a_date_converts_as_in_javascript() {
    let (step, _) = run_all(&prog("const a = new Date(1000), b = new Date(4000); return ['' + a, `${a}`, b - a, a < b];"), |n, _| panic!("{n}"));
    assert_eq!(done_value(&step), &json!(["Thu Jan 01 1970 00:00:01 GMT+0000 (Coordinated Universal Time)", "Thu Jan 01 1970 00:00:01 GMT+0000 (Coordinated Universal Time)", 3000, true]));
}

#[test]
fn for_await_works_at_a_scripts_top_level() {
    let code = "async function* g() { yield JSON.parse(await tools.web.search({ q: 'a' })).n; yield 2; } let s = 0; for await (const x of g()) s += x; return s;";
    let (step, journal) = run_all(&prog(code), |_, _| (json!({"n": 40}).to_string(), false));
    assert_eq!((done_value(&step), journal.len()), (&json!(42), 1));
}

#[test]
fn timers_wait_once_on_the_logged_clock_and_replay() {
    // Two timers in parallel: the clock read once (`__now`), one wait until
    // the earliest deadline (`__sleep` with its `until`, from the logged
    // clock), answered with the time it woke. The run replays from its
    // journal; a wait for another time is a change.
    let source = prog("const log = []; await Promise.all([new Promise((r) => setTimeout(r, 1000)), new Promise((r) => setTimeout(() => r(log.push('b')), 1000))]); setTimeout(() => console.log('after'), 5); return log;");
    let (step, journal) = run_all(&source, |name, input| match name {
        "__now" => ("5000".into(), false),
        "__sleep" => (input["until"].to_string(), false),
        n => panic!("{n}"),
    });
    let calls: Vec<String> = journal.iter().map(|s| format!("{} {}", s.calls[0].name, s.calls[0].input)).collect();
    assert_eq!(calls, ["__now {}", "__sleep {\"until\":6000}", "__sleep {\"until\":6005}"]);
    let Step::Done { value, console } = &step else { panic!("{step:?}") };
    assert_eq!((value, console.as_str()), (&json!(["b"]), "after"));
    let (again, _) = replay(&source, &lim(), &journal).unwrap();
    assert_eq!(again, step);
    let mut other = journal.clone();
    other[1].calls[0].input["until"] = json!(7000);
    assert!(replay(&source, &lim(), &other).unwrap_err().contains("changed at call 1"));
}

#[test]
fn errors_say_where_in_the_code() {
    // Lines count from the code's first: the prelude's frames are `prelude:…`.
    let (step, _) = run_all(&prog("function f() {\n  return new Error('x');\n}\nreturn f().stack;"), |n, _| panic!("{n}"));
    assert_eq!(done_value(&step).as_str().unwrap().lines().take(3).collect::<Vec<_>>(), ["Error: x", "    at f (script:2:10)", "    at __main (script:4:8)"]);
}

#[test]
fn abort_controllers_and_events_as_node() {
    // The prelude's `AbortController`/`AbortSignal` (`AbortSignal.timeout`
    // on the timers, so the logged clock), `EventTarget`, `Event`,
    // `CustomEvent` and `DOMException`, printed as node prints them.
    let code = r#"
        const log = [];
        const ac = new AbortController();
        ac.signal.addEventListener('abort', (e) => log.push(e.type + ':' + (e.target === ac.signal) + ':' + e.isTrusted));
        ac.signal.onabort = () => log.push('onabort');
        const before = [ac.signal.aborted, String(ac.signal.reason)];
        ac.abort();
        let thrown; try { ac.signal.throwIfAborted(); } catch (e) { thrown = [e.name, e.message, e.code, e instanceof DOMException, e instanceof Error, String(e)]; }
        const keep = setTimeout(() => {}, 50);
        const t = AbortSignal.timeout(10);
        const reason = await new Promise((r) => t.addEventListener('abort', () => r(t.reason)));
        clearTimeout(keep);
        const et = new EventTarget();
        et.addEventListener('ping', (e) => log.push('ping ' + e.detail), { once: true });
        et.dispatchEvent(new CustomEvent('ping', { detail: 7 })); et.dispatchEvent(new CustomEvent('ping', { detail: 8 }));
        const ev = new Event('x', { cancelable: true }); et.addEventListener('x', (e) => e.preventDefault());
        const c2 = new AbortController(); et.addEventListener('y', () => log.push('y'), { signal: c2.signal }); c2.abort(); et.dispatchEvent(new Event('y'));
        let bad; try { new AbortSignal(); } catch (e) { bad = e.message; }
        console.log(new AbortController(), new EventTarget());
        return [before, log, thrown, [reason.name, reason.message, reason.code], et.dispatchEvent(ev), ev.defaultPrevented, AbortSignal.abort(42).reason, AbortSignal.any([t]).aborted, bad];
    "#;
    let (step, journal) = run_all(&prog(code), |name, input| match name {
        "__now" => ("1000".into(), false),
        "__sleep" => (input["until"].to_string(), false),
        _ => ("?".into(), true),
    });
    assert_eq!(
        done_value(&step).to_string(),
        r#"[[false,"undefined"],["abort:true:true","onabort","ping 7"],["AbortError","This operation was aborted",20,true,true,"AbortError: This operation was aborted"],["TimeoutError","The operation was aborted due to timeout",23],false,true,42,true,"Illegal constructor"]"#
    );
    let Step::Done { console, .. } = &step else { unreachable!() };
    assert_eq!(console, "AbortController { signal: AbortSignal { aborted: false } } EventTarget {}");
    // The timeout signal's timer waited on the logged clock.
    assert!(journal.iter().any(|s| s.calls[0].name == scripting::SLEEP && s.calls[0].input["until"] == json!(1010)));
}

#[test]
fn crypto_randomness_is_the_logged_random_and_replays() {
    // `crypto.randomUUID()`/`getRandomValues()` read `__random` once each:
    // a replay of the journal gives the same bytes.
    let code = r#"return [crypto.randomUUID(), [...crypto.getRandomValues(new Uint8Array(4))], performance.now()];"#;
    let source = prog(code);
    let mut r = 0.0;
    let (step, journal) = run_all(&source, |name, _| match name {
        "__random" => {
            r += 0.3;
            (r.to_string(), false)
        }
        "__now" => ("5000".into(), false),
        _ => ("?".into(), true),
    });
    let names: Vec<&str> = journal.iter().map(|s| s.calls[0].name.as_str()).collect();
    assert_eq!(names, ["__random", "__random", "__now"]);
    let (again, _) = replay(&source, &lim(), &journal).unwrap();
    assert_eq!(done_value(&again), done_value(&step));
    let uuid = done_value(&step)[0].as_str().unwrap().to_string();
    assert!(uuid.len() == 36 && &uuid[14..15] == "4", "{uuid}");
}

#[test]
fn an_interval_never_cleared_says_so_when_max_calls_ends_it() {
    // Each wait for an interval is a call: past `max_calls` the run fails,
    // and the error says an interval kept it going.
    let source = prog("setInterval(() => {}, 1000); return 'set';");
    let mut until = 0u64;
    let mut n = 0;
    let (step, _) = run_all(&source, |name, input| match name {
        "__now" => ("0".into(), false),
        "__sleep" if n < 3 => {
            n += 1;
            until = input["until"].as_u64().unwrap();
            (until.to_string(), false)
        }
        _ => ("error: the script made its 3 calls (max_calls)".into(), true),
    });
    let Step::Failed(e) = step else { panic!("{step:?}") };
    assert!(e.contains("max_calls") && e.contains("interval still pending"), "{e}");
}
