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
    let Step::Failed { error: e, .. } = step else { panic!("{step:?}") };
    assert!(e.contains("ToolError: gone"), "{e}");
    let (step, _) = start(&prog("throw new Error('mine');"), &lim());
    assert!(matches!(&step, Step::Failed { error: e, .. } if e.contains("Error: mine")), "{step:?}");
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
    assert!(matches!(&step, Step::Failed { error: e, .. } if e.contains("time")), "{step:?}");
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
    // names them, where they are: the code's own lines `script:…`, its top
    // level unnamed as a module's; the prelude's frames left out, as node's
    // own aren't the script's), and their own properties.
    assert_eq!(
        console,
        "failed: TypeError: Cannot read properties of null (reading 'x')\n    at script:1:12\n    at ModuleJob.run (node:internal/modules/esm/module_job:343:25)\n    at async onImport.tracePromise.__proto__ (node:internal/modules/esm/loader:681:26)\n    at async asyncRunEntryPointWithESMLoader (node:internal/modules/run_main:117:5)\nToolError: 404\n    at script:1:80\n    at ModuleJob.run (node:internal/modules/esm/module_job:343:25)\n    at async onImport.tracePromise.__proto__ (node:internal/modules/esm/loader:681:26)\n    at async asyncRunEntryPointWithESMLoader (node:internal/modules/run_main:117:5) {\n  tool: 'web.fetch'\n}\nRangeError: r\n    at script:1:145\n    at ModuleJob.run (node:internal/modules/esm/module_job:343:25)\n    at async onImport.tracePromise.__proto__ (node:internal/modules/esm/loader:681:26)\n    at async asyncRunEntryPointWithESMLoader (node:internal/modules/run_main:117:5)"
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
    // Lines count from the code's first; the prelude's frames are left
    // out, and the code's top level is unnamed (as a module's in node),
    // (0032) node's module loader below it in its first turn.
    let (step, _) = run_all(&prog("function f() {\n  return new Error('x');\n}\nreturn f().stack;"), |n, _| panic!("{n}"));
    assert_eq!(
        done_value(&step).as_str().unwrap().lines().collect::<Vec<_>>(),
        [
            "Error: x",
            "    at f (script:2:10)",
            "    at script:4:8",
            "    at ModuleJob.run (node:internal/modules/esm/module_job:343:25)",
            "    at async onImport.tracePromise.__proto__ (node:internal/modules/esm/loader:681:26)",
            "    at async asyncRunEntryPointWithESMLoader (node:internal/modules/run_main:117:5)"
        ]
    );
    // After its first `await`, none.
    let (step, _) = run_all(&prog("await null;\nreturn new Error('y').stack;"), |n, _| panic!("{n}"));
    assert_eq!(done_value(&step).as_str().unwrap(), "Error: y\n    at script:2:8");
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
    let Step::Failed { error: e, .. } = step else { panic!("{step:?}") };
    assert!(e.contains("max_calls") && e.contains("interval still pending"), "{e}");
}

#[test]
fn prelude_classes_reflect_as_node() {
    // The prelude's `EventTarget`, `Event`, `CustomEvent`, `AbortController`,
    // `AbortSignal`, `DOMException` and `performance`'s classes as node has
    // them: their members in node's order, WebIDL's enumerable accessors and
    // methods, `Symbol.toStringTag` data, the constants, the names and
    // lengths of node's functions, node's error codes (`TypeError
    // [ERR_MISSING_ARGS]`), a `DOMException`'s name and message on its
    // prototype; only node's own globals listed on `globalThis` (string
    // keys here: node's symbols are `host_objects_carry_nodes_symbols_…`'s).
    let code = r###"
const show = (o) => Reflect.ownKeys(o).filter((k) => typeof k === 'string' || k === Symbol.toStringTag).map((k) => { const d = Object.getOwnPropertyDescriptor(o, k); const kind = 'value' in d ? (typeof d.value === 'function' ? 'fn(' + d.value.name + '/' + d.value.length + ')' : 'v') : 'acc(' + (d.get ? d.get.name : '-') + ',' + (d.set ? d.set.name : '-') + ')'; return String(k) + ':' + kind + ':' + (d.enumerable ? 'e' : '') + (d.configurable ? 'c' : '') + (d.writable ? 'w' : ''); }).join(' ');
const out = [];
for (const C of [EventTarget, Event, CustomEvent, AbortController, AbortSignal, DOMException, PerformanceEntry, PerformanceMark, PerformanceMeasure, Performance]) {
  out.push(`${C.name} ${C.length} ${Object.getPrototypeOf(C).name} ${Object.prototype.toString.call(C.prototype)}`, '  ' + show(C), '  ' + show(C.prototype));
}
const e = new DOMException('m', 'AbortError');
out.push(JSON.stringify([Object.getOwnPropertyNames(e), e.name, e.message, e.code, String(e), e instanceof Error, Object.prototype.toString.call(e), DOMException.ABORT_ERR]));
const errs = [];
for (const f of [() => new Event(), () => new EventTarget().addEventListener('x', 5), () => new AbortSignal(), () => performance.mark(), () => new PerformanceEntry()]) { try { f(); } catch (x) { errs.push(`${x.name} ${x.code}: ${x.message} | ${x.stack.split('\n')[0]}`); } }
out.push(...errs);
out.push(JSON.stringify(Object.keys(globalThis).filter((k) => !['fetch', 'navigator'].includes(k))), Object.prototype.toString.call(console));
const { inspect } = await import('node:util');
class Emitter extends EventTarget {} out.push(inspect(new Emitter(), { depth: 2 }), inspect(new AbortController(), { depth: 2 }));
return out.join('\n');
"###;
    let (step, _) = run_all(&prog(code), |n, _| panic!("{n}"));
    assert_eq!(done_value(&step).as_str().unwrap(), r###"EventTarget 0  [object EventTarget]
  length:v:c name:v:c prototype:v:
  constructor:fn(EventTarget/0):cw addEventListener:fn(addEventListener/2):ecw removeEventListener:fn(removeEventListener/2):ecw dispatchEvent:fn(dispatchEvent/1):ecw Symbol(Symbol.toStringTag):v:c
Event 1  [object Event]
  length:v:c name:v:c prototype:v: NONE:v:e CAPTURING_PHASE:v:e AT_TARGET:v:e BUBBLING_PHASE:v:e
  constructor:fn(Event/1):cw initEvent:fn(initEvent/1):ecw stopImmediatePropagation:fn(stopImmediatePropagation/0):ecw preventDefault:fn(preventDefault/0):ecw target:acc(get target,-):ec currentTarget:acc(get currentTarget,-):ec srcElement:acc(get srcElement,-):ec type:acc(get type,-):ec cancelable:acc(get cancelable,-):ec defaultPrevented:acc(get defaultPrevented,-):ec timeStamp:acc(get timeStamp,-):ec composedPath:fn(composedPath/0):ecw returnValue:acc(get returnValue,set returnValue):ec bubbles:acc(get bubbles,-):ec composed:acc(get composed,-):ec eventPhase:acc(get eventPhase,-):ec cancelBubble:acc(get cancelBubble,set cancelBubble):ec stopPropagation:fn(stopPropagation/0):ecw isTrusted:acc(get isTrusted,-):e Symbol(Symbol.toStringTag):v:c
CustomEvent 1 Event [object CustomEvent]
  length:v:c name:v:c prototype:v:
  constructor:fn(CustomEvent/1):cw detail:acc(get detail,-):ec Symbol(Symbol.toStringTag):v:c
AbortController 0  [object AbortController]
  length:v:c name:v:c prototype:v:
  constructor:fn(AbortController/0):cw signal:acc(get signal,-):ec abort:fn(abort/0):ecw Symbol(Symbol.toStringTag):v:c
AbortSignal 0 EventTarget [object AbortSignal]
  length:v:c name:v:c prototype:v: abort:fn(abort/0):cw timeout:fn(timeout/1):cw any:fn(any/1):cw
  constructor:fn(AbortSignal/0):cw aborted:acc(get aborted,-):ec reason:acc(get reason,-):c throwIfAborted:fn(throwIfAborted/0):cw onabort:acc(get onabort,set onabort):ec Symbol(Symbol.toStringTag):v:c
DOMException 0  [object DOMException]
  length:v:c name:v:c prototype:v: INDEX_SIZE_ERR:v:e DOMSTRING_SIZE_ERR:v:e HIERARCHY_REQUEST_ERR:v:e WRONG_DOCUMENT_ERR:v:e INVALID_CHARACTER_ERR:v:e NO_DATA_ALLOWED_ERR:v:e NO_MODIFICATION_ALLOWED_ERR:v:e NOT_FOUND_ERR:v:e NOT_SUPPORTED_ERR:v:e INUSE_ATTRIBUTE_ERR:v:e INVALID_STATE_ERR:v:e SYNTAX_ERR:v:e INVALID_MODIFICATION_ERR:v:e NAMESPACE_ERR:v:e INVALID_ACCESS_ERR:v:e VALIDATION_ERR:v:e TYPE_MISMATCH_ERR:v:e SECURITY_ERR:v:e NETWORK_ERR:v:e ABORT_ERR:v:e URL_MISMATCH_ERR:v:e QUOTA_EXCEEDED_ERR:v:e TIMEOUT_ERR:v:e INVALID_NODE_TYPE_ERR:v:e DATA_CLONE_ERR:v:e
  constructor:fn(DOMException/0):cw name:acc(get name,-):ec message:acc(get message,-):ec code:acc(get code,-):ec INDEX_SIZE_ERR:v:e DOMSTRING_SIZE_ERR:v:e HIERARCHY_REQUEST_ERR:v:e WRONG_DOCUMENT_ERR:v:e INVALID_CHARACTER_ERR:v:e NO_DATA_ALLOWED_ERR:v:e NO_MODIFICATION_ALLOWED_ERR:v:e NOT_FOUND_ERR:v:e NOT_SUPPORTED_ERR:v:e INUSE_ATTRIBUTE_ERR:v:e INVALID_STATE_ERR:v:e SYNTAX_ERR:v:e INVALID_MODIFICATION_ERR:v:e NAMESPACE_ERR:v:e INVALID_ACCESS_ERR:v:e VALIDATION_ERR:v:e TYPE_MISMATCH_ERR:v:e SECURITY_ERR:v:e NETWORK_ERR:v:e ABORT_ERR:v:e URL_MISMATCH_ERR:v:e QUOTA_EXCEEDED_ERR:v:e TIMEOUT_ERR:v:e INVALID_NODE_TYPE_ERR:v:e DATA_CLONE_ERR:v:e Symbol(Symbol.toStringTag):v:c
PerformanceEntry 0  [object Object]
  length:v:c name:v:c prototype:v:
  constructor:fn(PerformanceEntry/0):cw name:acc(get name,-):ec entryType:acc(get entryType,-):ec startTime:acc(get startTime,-):ec duration:acc(get duration,-):ec toJSON:fn(toJSON/0):ecw
PerformanceMark 1 PerformanceEntry [object PerformanceMark]
  length:v:c name:v:c prototype:v:
  constructor:fn(PerformanceMark/1):cw detail:acc(get detail,-):ec toJSON:fn(toJSON/0):cw Symbol(Symbol.toStringTag):v:c
PerformanceMeasure 0 PerformanceEntry [object PerformanceMeasure]
  length:v:c name:v:c prototype:v:
  constructor:fn(PerformanceMeasure/0):cw detail:acc(get detail,-):ec toJSON:fn(toJSON/0):cw Symbol(Symbol.toStringTag):v:c
Performance 0 EventTarget [object Performance]
  length:v:c name:v:c prototype:v:
  constructor:fn(Performance/0):cw clearMarks:fn(clearMarks/0):ecw clearMeasures:fn(clearMeasures/0):ecw clearResourceTimings:fn(clearResourceTimings/0):ecw getEntries:fn(getEntries/0):ecw getEntriesByName:fn(getEntriesByName/1):ecw getEntriesByType:fn(getEntriesByType/1):ecw mark:fn(mark/1):ecw measure:fn(measure/1):ecw now:fn(now/0):ecw setResourceTimingBufferSize:fn(setResourceTimingBufferSize/1):ecw timeOrigin:acc(get timeOrigin,-):ec toJSON:fn(toJSON/0):ecw eventLoopUtilization:fn(eventLoopUtilization/2):cw nodeTiming:v:cw markResourceTiming:fn(markResourceTiming/7):cw timerify:fn(timerify/1):cw onresourcetimingbufferfull:acc(get onresourcetimingbufferfull,set onresourcetimingbufferfull):ec Symbol(Symbol.toStringTag):v:c
[["stack"],"AbortError","m",20,"AbortError: m",true,"[object DOMException]",20]
TypeError ERR_MISSING_ARGS: The "type" argument must be specified | TypeError [ERR_MISSING_ARGS]: The "type" argument must be specified
TypeError ERR_INVALID_ARG_TYPE: The "listener" argument must be an instance of EventListener. Received type number (5) | TypeError [ERR_INVALID_ARG_TYPE]: The "listener" argument must be an instance of EventListener. Received type number (5)
TypeError ERR_ILLEGAL_CONSTRUCTOR: Illegal constructor | TypeError [ERR_ILLEGAL_CONSTRUCTOR]: Illegal constructor
TypeError ERR_MISSING_ARGS: The "name" argument must be specified | TypeError [ERR_MISSING_ARGS]: The "name" argument must be specified
TypeError ERR_ILLEGAL_CONSTRUCTOR: Illegal constructor | TypeError [ERR_ILLEGAL_CONSTRUCTOR]: Illegal constructor
["global","clearImmediate","setImmediate","clearInterval","clearTimeout","setInterval","setTimeout","queueMicrotask","structuredClone","atob","btoa","performance","crypto"]
[object console]
Emitter {}
AbortController { signal: AbortSignal { aborted: false } }"###);
}

#[test]
fn host_objects_carry_nodes_symbols_and_inspections() {
    // The prelude's host objects as node's: node's internal symbols their
    // own properties (`Symbol(kEvents)`, `Symbol(kAborted)`, …, holding
    // what node's hold: `SafeMap`s of `Listener` lists, `eventHandler`s),
    // node's symbol-keyed members on their prototypes and classes, their
    // own inspections (`[nodejs.util.inspect.custom]`, `EventTarget` and
    // `Event` by name past the depth, the others as themselves), a
    // `DOMException`'s name and message where no listing sees them;
    // `navigator` (fixed: `Node.js/22`, `en-US`, `Linux x86_64`, one core)
    // listed on `globalThis` as node lists it, an accessor; listeners kept
    // and dispatched as node's (a capture listener not removed by `true`,
    // a recursive dispatch refused), node's errors for bad arguments.
    let code = r###"
const show = (o) => Reflect.ownKeys(o).map((k) => { const d = Object.getOwnPropertyDescriptor(o, k); const kind = 'value' in d ? (typeof d.value === 'function' ? 'fn(' + d.value.name + '/' + d.value.length + ')' : 'v') : 'acc(' + (d.get ? d.get.name : '-') + ',' + (d.set ? d.set.name : '-') + ')'; return String(k) + ':' + kind + ':' + (d.enumerable ? 'e' : '') + (d.configurable ? 'c' : '') + (d.writable ? 'w' : ''); }).join(' ');
const out = [];
for (const C of [EventTarget, Event, AbortController, AbortSignal, DOMException, PerformanceEntry, Performance, Navigator]) out.push(C.name + ' ' + show(C).split(' ').filter((k) => k.startsWith('Symbol')).join(' ') + ' | ' + show(C.prototype).split(' ').filter((k) => k.startsWith('Symbol')).join(' '));
const ac = new AbortController();
for (const o of [new EventTarget(), ac, ac.signal, new Event('x'), new CustomEvent('y', { detail: 1 }), performance.mark('m'), performance, navigator, new DOMException('q'), AbortSignal.timeout(5), AbortSignal.any([ac.signal]), AbortSignal.abort()]) out.push(show(o));
out.push(JSON.stringify(Object.keys(globalThis).filter((k) => k !== 'fetch')), String(navigator), navigator.userAgent, navigator.language, JSON.stringify(navigator.languages), Object.isFrozen(navigator.languages), navigator.languages === navigator.languages, navigator.platform, Object.getOwnPropertyDescriptor(globalThis, 'navigator').get.name);
let e1; try { new Navigator(); } catch (e) { e1 = e.code + ' ' + e.message; } out.push(e1);
const et = new EventTarget(); et.addEventListener('x', () => {}); et.addEventListener('x', { handleEvent() {} }, { once: true });
const s2 = new AbortController().signal; s2.onabort = () => {};
const ev = new Event('q', { cancelable: true }); ev.stopImmediatePropagation(); ev.preventDefault();
const { format } = await import('node:util');
out.push(format({ ...et }), format({ ...s2 }), format(Reflect.ownKeys(ev)), format(navigator, [navigator], ac, { a: { b: { c: new EventTarget(), d: new AbortController(), e: ac.signal } } }));
const log = []; const t2 = new EventTarget(); t2.addEventListener('z', (e) => log.push(e.eventPhase, e.currentTarget === t2, e.composedPath().length)); t2.dispatchEvent(new Event('z'));
const f = () => log.push('cap'); t2.addEventListener('c', f, true); t2.removeEventListener('c', f, true); t2.dispatchEvent(new Event('c'));
const r = new Event('r'); t2.addEventListener('r', () => { try { t2.dispatchEvent(r); } catch (e) { log.push(e.code); } }); t2.dispatchEvent(r);
for (const g of [() => AbortSignal.timeout('5'), () => AbortSignal.timeout(1.5), () => AbortSignal.any([1]), () => EventTarget.prototype.addEventListener.call({}, 'x', f)]) { try { g(); } catch (e) { log.push(e.code + ': ' + e.message); } }
out.push(log.join('\n'));
return out.join('\n');
"###;
    let (step, _) = run_all(&prog(code), |n, _| match n {
        "__now" => ("1000".into(), false),
        n => panic!("{n}"),
    });
    assert_eq!(done_value(&step).as_str().unwrap(), r###"EventTarget Symbol(nodejs.event_target):v:ecw | Symbol(kNewListener):fn([kNewListener]/7):cw Symbol(kRemoveListener):fn([kRemoveListener]/4):cw Symbol(kRemoveWeakListenerHelper):fn([kRemoveWeakListenerHelper]/2):cw Symbol(nodejs.internal.kHybridDispatch):fn([nodejs.internal.kHybridDispatch]/3):cw Symbol(kCreateEvent):fn([kCreateEvent]/2):cw Symbol(nodejs.util.inspect.custom):fn([nodejs.util.inspect.custom]/2):cw Symbol(Symbol.toStringTag):v:c
Event  | Symbol(nodejs.util.inspect.custom):fn([nodejs.util.inspect.custom]/2):cw Symbol(Symbol.toStringTag):v:c
AbortController Symbol(kMakeTransferable):fn([kMakeTransferable]/0):cw | Symbol(nodejs.util.inspect.custom):fn([nodejs.util.inspect.custom]/2):cw Symbol(Symbol.toStringTag):v:c
AbortSignal  | Symbol(nodejs.util.inspect.custom):fn([nodejs.util.inspect.custom]/2):cw Symbol(kNewListener):fn([kNewListener]/7):cw Symbol(kRemoveListener):fn([kRemoveListener]/4):cw Symbol(messaging_transfer_symbol):fn([messaging_transfer_symbol]/0):cw Symbol(messaging_transfer_list_symbol):fn([messaging_transfer_list_symbol]/0):cw Symbol(messaging_deserialize_symbol):fn([messaging_deserialize_symbol]/1):cw Symbol(Symbol.toStringTag):v:c
DOMException  | Symbol(messaging_clone_symbol):fn([messaging_clone_symbol]/0):cw Symbol(messaging_deserialize_symbol):fn([messaging_deserialize_symbol]/1):cw Symbol(Symbol.toStringTag):v:c
PerformanceEntry  | Symbol(nodejs.util.inspect.custom):fn([nodejs.util.inspect.custom]/2):cw
Performance  | Symbol(nodejs.util.inspect.custom):fn([nodejs.util.inspect.custom]/2):cw Symbol(Symbol.toStringTag):v:c
Navigator  | 
Symbol(kEvents):v:ecw Symbol(events.maxEventTargetListeners):v:ecw Symbol(events.maxEventTargetListenersWarned):v:ecw Symbol(kHandlers):v:ecw

Symbol(kEvents):v:ecw Symbol(events.maxEventTargetListeners):v:ecw Symbol(events.maxEventTargetListenersWarned):v:ecw Symbol(kHandlers):v:ecw Symbol(kAborted):v:ecw Symbol(kReason):v:ecw Symbol(kComposite):v:ecw Symbol(kDependantSignals):v:ecw
Symbol(type):v:ecw Symbol(kTarget):v:ecw Symbol(kIsBeingDispatched):v:ecw Symbol(kInPassiveListener):v:ecw
Symbol(type):v:ecw Symbol(kTarget):v:ecw Symbol(kIsBeingDispatched):v:ecw Symbol(kInPassiveListener):v:ecw Symbol(detail):v:ecw
Symbol(PerformanceEntry.Name):v:ecw Symbol(PerformanceEntry.EntryType):v:ecw Symbol(PerformanceEntry.StartTime):v:ecw Symbol(PerformanceEntry.Duration):v:ecw Symbol(kDetail):v:ecw
Symbol(kEvents):v:ecw Symbol(events.maxEventTargetListeners):v:ecw Symbol(events.maxEventTargetListenersWarned):v:ecw Symbol(kHandlers):v:ecw Symbol(performance):v:ecw

stack:acc(,):c
Symbol(kEvents):v:ecw Symbol(events.maxEventTargetListeners):v:ecw Symbol(events.maxEventTargetListenersWarned):v:ecw Symbol(kHandlers):v:ecw Symbol(kAborted):v:ecw Symbol(kReason):v:ecw Symbol(kComposite):v:ecw Symbol(kTimeout):v:ecw
Symbol(kEvents):v:ecw Symbol(events.maxEventTargetListeners):v:ecw Symbol(events.maxEventTargetListenersWarned):v:ecw Symbol(kHandlers):v:ecw Symbol(kAborted):v:ecw Symbol(kReason):v:ecw Symbol(kComposite):v:ecw Symbol(kSourceSignals):v:ecw
Symbol(kEvents):v:ecw Symbol(events.maxEventTargetListeners):v:ecw Symbol(events.maxEventTargetListenersWarned):v:ecw Symbol(kHandlers):v:ecw Symbol(kAborted):v:ecw Symbol(kReason):v:ecw Symbol(kComposite):v:ecw
["global","clearImmediate","setImmediate","clearInterval","clearTimeout","setInterval","setTimeout","queueMicrotask","structuredClone","atob","btoa","performance","navigator","crypto"]
[object Object]
Node.js/22
en-US
["en-US"]
true
true
Linux x86_64
get navigator
ERR_ILLEGAL_CONSTRUCTOR Illegal constructor
{
  [Symbol(kEvents)]: SafeMap(1) {
    'x' => { size: 2, next: [Listener], resistStopPropagation: false }
  },
  [Symbol(events.maxEventTargetListeners)]: 10,
  [Symbol(events.maxEventTargetListenersWarned)]: false,
  [Symbol(kHandlers)]: SafeMap(0) {}
}
{
  [Symbol(kEvents)]: SafeMap(1) {
    'abort' => { size: 1, next: [Listener], resistStopPropagation: false }
  },
  [Symbol(events.maxEventTargetListeners)]: 0,
  [Symbol(events.maxEventTargetListenersWarned)]: false,
  [Symbol(kHandlers)]: SafeMap(1) {
    'abort' => [Function: eventHandler] { handler: [Function (anonymous)] }
  },
  [Symbol(kAborted)]: false,
  [Symbol(kReason)]: undefined,
  [Symbol(kComposite)]: false
}
[
  Symbol(type),
  Symbol(kTarget),
  Symbol(kIsBeingDispatched),
  Symbol(kInPassiveListener),
  Symbol(kStop)
]
Navigator {} [ Navigator {} ] AbortController { signal: AbortSignal { aborted: false } } {
  a: { b: { c: EventTarget, d: AbortController {}, e: [AbortSignal] } }
}
2
true
1
cap
ERR_EVENT_RECURSION
ERR_INVALID_ARG_TYPE: The "delay" argument must be of type number. Received type string ('5')
ERR_OUT_OF_RANGE: The value of "delay" is out of range. It must be an integer. Received 1.5
ERR_INVALID_ARG_TYPE: The "signals[0]" argument must be an instance of AbortSignal. Received type number (1)
ERR_INVALID_THIS: Value of "this" must be of type EventTarget"###);
}

#[test]
fn inspecting_performance_reads_the_clock_once() {
    // `console.log(performance)` before the clock was read shows its
    // `timeOrigin` (and `nodeTiming`'s `duration`): its own inspection
    // reads the logged clock, one `__now` call; a run that doesn't inspect
    // it makes none.
    let code = "console.log(performance); return performance.timeOrigin;";
    let (step, journal) = run_all(&prog(code), |n, _| match n {
        "__now" => ("1000".into(), false),
        n => panic!("{n}"),
    });
    assert_eq!(journal.iter().map(|s| s.calls[0].name.as_str()).collect::<Vec<_>>(), ["__now"]);
    let Step::Done { value, console } = &step else { panic!("{step:?}") };
    assert_eq!(value, &json!(1000));
    assert_eq!(
        console,
        "Performance {\n  nodeTiming: PerformanceNodeTiming {\n    name: 'node',\n    entryType: 'node',\n    startTime: 0,\n    duration: 0,\n    nodeStart: 0,\n    v8Start: 0,\n    bootstrapComplete: 0,\n    environment: 0,\n    loopStart: -1,\n    loopExit: -1,\n    idleTime: 0\n  },\n  timeOrigin: 1000\n}"
    );
    let (step, journal) = run_all(&prog("console.log(new AbortController(), [new Event('x')].length); return 1;"), |n, _| match n {
        "__now" => ("1000".into(), false),
        n => panic!("{n}"),
    });
    assert_eq!((journal.len(), done_value(&step)), (1, &json!(1)));
}

#[test]
fn performance_marks_and_console_tables_as_node() {
    // `performance.mark`/`measure`/`getEntries…` on the logged clock (read
    // when asked for: a mark, `now()`), `console.time` on it, and
    // `console.table` as node writes it.
    let code = r#"
        performance.mark('a');
        console.time('t');
        await new Promise((r) => setTimeout(r, 50));
        performance.mark('b', { detail: { x: 1 } });
        console.timeEnd('t');
        const m = performance.measure('a-b', 'a', 'b');
        const m2 = performance.measure('since', { start: 'a', duration: 7 });
        console.table([{ a: 1, b: 'x' }, { a: 2, c: [1, 2, 3, 4] }]);
        let err; try { performance.measure('x', 'nope'); } catch (e) { err = `${e.name} ${e.code} ${e.message}`; }
        return [m.duration, m2.duration, performance.getEntries().map((e) => e.name + ':' + e.entryType), JSON.stringify(performance.getEntriesByName('b')[0]), err, performance.getEntriesByType('mark').length, String(m), Object.keys(m).length];
    "#;
    let mut t = 5000;
    let (step, _) = run_all(&prog(code), |n, input| match n {
        "__now" => (t.to_string(), false),
        "__sleep" => {
            t = input["until"].as_i64().unwrap();
            (t.to_string(), false)
        }
        n => panic!("{n}"),
    });
    let Step::Done { value, console } = &step else { panic!("{step:?}") };
    assert_eq!(
        value,
        &json!([50, 7, ["a:mark", "a-b:measure", "since:measure", "b:mark"], "{\"name\":\"b\",\"entryType\":\"mark\",\"startTime\":50,\"duration\":0,\"detail\":{\"x\":1}}", "SyntaxError 12 The \"nope\" performance mark has not been set", 2, "[object PerformanceMeasure]", 0])
    );
    assert_eq!(
        console,
        "t: 50ms\n┌─────────┬───┬─────┬──────────────────────────────┐\n│ (index) │ a │ b   │ c                            │\n├─────────┼───┼─────┼──────────────────────────────┤\n│ 0       │ 1 │ 'x' │                              │\n│ 1       │ 2 │     │ [ 1, 2, 3, ... 1 more item ] │\n└─────────┴───┴─────┴──────────────────────────────┘"
    );
}

#[test]
fn process_is_a_fixed_safe_one_as_node() {
    // (0030) `process` as node's (a fixed one: `linux`, `x64`, node 22,
    // pid 1): `nextTick` in node's turns (after the microtasks of the top
    // level, first after a timer's callback), `hrtime`/`uptime` on the logged
    // clock, `emitWarning` printed as node prints it (on a tick), its
    // EventEmitter with `beforeExit` and `exit` at the end, `stdout.write`
    // into the console's lines, no other process; what stands in for node's
    // built-ins writes as native code (`Date` a function, `Date()` text, its
    // time value no listing sees); an abort's `DOMException` with node's own
    // frames; `setTimeout`'s promisified one; `nodeTiming.loopStart` once the
    // loop ran; V8's guess at an assigned function's name in a stack.
    let code = r#"const out = [];
process.nextTick(() => out.push("tick"));
Promise.resolve().then(() => out.push("promise"));
setTimeout(() => { out.push("timeout"); process.nextTick(() => out.push("timeout-tick")); Promise.resolve().then(() => out.push("timeout-promise")); }, 1);
await new Promise((r) => setTimeout(r, 5));
console.log(out.join(" "));
console.log(process.platform, process.arch, process.version, Object.prototype.toString.call(process), typeof process.hrtime.bigint(), process.hrtime().length, process.uptime() >= 0);
process.emitWarning("careful", "DeprecationWarning", "DEP0001");
process.on("exit", (c) => console.log("exit", c));
process.on("beforeExit", (c) => console.log("beforeExit", c));
process.stdout.write("a"); process.stdout.write("b\n");
try { process.kill(4242424); } catch (e) { console.log(e.message, e.code); }
console.log(String(Math.random), String(console.log), String(Date), Date.length, typeof Date());
console.log(Object.getOwnPropertyNames(new Date(0)), Object.getOwnPropertyNames(Date.prototype).slice(0, 4), Object.prototype.toString.call(new Date(0)));
const ac = new AbortController(); ac.abort();
console.log(ac.signal.reason.stack);
console.log(await setTimeout[Symbol.for("nodejs.util.promisify.custom")](1, "v"), performance.nodeTiming.loopStart >= 0);
const withRetry = {}; withRetry.next = function () { return new Error("x").stack.split("\n")[1]; }; console.log(withRetry.next());"#;
    let mut t = 1_000;
    let (step, _) = run_all(&prog(code), |n, input| match n {
        "__now" => (t.to_string(), false),
        "__sleep" => {
            t = input["until"].as_i64().unwrap();
            (t.to_string(), false)
        }
        n => panic!("{n}"),
    });
    let Step::Done { console, .. } = &step else { panic!("{step:?}") };
    assert_eq!(console, r#"promise tick timeout timeout-tick timeout-promise
linux x64 v22.23.3 [object process] bigint 2 true
ab
kill ESRCH ESRCH
function random() { [native code] } function () { [native code] } function Date() { [native code] } 7 string
[] [ 'constructor', 'toString', 'toDateString', 'toTimeString' ] [object Date]
AbortError: This operation was aborted
    at new DOMException (node:internal/per_context/domexception:76:18)
    at AbortController.abort (node:internal/abort_controller:504:18)
    at script:15:38
(node:1) [DEP0001] DeprecationWarning: careful
(Use `node --trace-deprecation ...` to show where the warning was created)
v true
    at withRetry.next (script:18:61)
beforeExit 0
exit 0"#);
}

/// Runs to the end with only the clock to answer (its time moved by waits).
fn on_clock(source: &str, l: &Limits) -> Step {
    let mut t = 1_000;
    let (mut step, mut w) = start(source, l);
    while let Step::Calls(calls) = &step {
        let answers: Vec<Value> = calls
            .iter()
            .map(|c| match c.name.as_str() {
                "__now" => scripting::host_answer(&t.to_string(), false, "__now"),
                "__sleep" => {
                    t = c.input["until"].as_i64().unwrap_or(t);
                    scripting::host_answer(&t.to_string(), false, "__sleep")
                }
                n => panic!("{n}"),
            })
            .collect();
        (step, w) = resume(w.take().unwrap(), &answers);
    }
    step
}

#[test]
fn process_exit_ends_the_run() {
    // (0030) `process.exit()` ends the run where it is (no timer runs, no
    // `finally`), with what it logged and no value; another code (or a
    // `process.exitCode` left at the end) fails it.
    let step = on_clock(&prog("console.log('x'); setTimeout(() => console.log('never'), 50); try { process.exit(); } finally { console.log('no'); }"), &lim());
    assert_eq!(step, Step::Done { value: Value::Null, console: "x".into() });
    let step = on_clock(&prog("process.on('exit', (c) => console.log('exit', c)); console.log('y'); process.exit(3);"), &lim());
    assert_eq!(step, Step::Failed { error: "the process exited with code 3".into(), console: "y\nexit 3".into() });
    let step = on_clock(&prog("process.exitCode = 2; return 1;"), &lim());
    assert_eq!(step, Step::Failed { error: "the process exited with code 2".into(), console: String::new() });
}

#[test]
fn a_failed_run_keeps_its_console_and_fails_as_node_prints_it() {
    // (0030) What was logged before a failure comes with it; an uncaught
    // error is its inspection (stack, own properties), a rejection nothing
    // handled node's words, a deadlock and a limit their own.
    let step = on_clock(&prog("console.log('a');\nprocess.stdout.write('b');\nconst e = new Error('boom'); e.code = 'X';\nthrow e;"), &lim());
    assert_eq!(step, Step::Failed { error: "Error: boom\n    at script:3:11\n    at ModuleJob.run (node:internal/modules/esm/module_job:343:25)\n    at async onImport.tracePromise.__proto__ (node:internal/modules/esm/loader:681:26)\n    at async asyncRunEntryPointWithESMLoader (node:internal/modules/run_main:117:5) {\n  code: 'X'\n}".into(), console: "a\nb".into() });
    let step = on_clock(&prog("console.log('c'); Promise.reject('why'); await new Promise((r) => setTimeout(r, 10)); console.log('never');"), &lim());
    let Step::Failed { error, console } = &step else { panic!("{step:?}") };
    assert!(error.starts_with("UnhandledPromiseRejection: This error originated either by throwing inside of an async function without a catch block, or by rejecting a promise which was not handled with .catch(). The promise rejected with the reason \"why\".\n    at throwUnhandledRejectionsMode (node:internal/process/promises:392:7)") && error.ends_with("{\n  code: 'ERR_UNHANDLED_REJECTION'\n}"), "{error}");
    assert_eq!(console, "c");
    let step = on_clock(&prog("console.log('d'); await new Promise(() => {});"), &lim());
    assert!(matches!(&step, Step::Failed { error, console } if error.contains("deadlock") && console == "d"), "{step:?}");
    let step = on_clock(&prog("console.log('e'); null.x;"), &lim());
    assert_eq!(step, Step::Failed { error: "TypeError: Cannot read properties of null (reading 'x')\n    at script:1:24\n    at ModuleJob.run (node:internal/modules/esm/module_job:343:25)\n    at async onImport.tracePromise.__proto__ (node:internal/modules/esm/loader:681:26)\n    at async asyncRunEntryPointWithESMLoader (node:internal/modules/run_main:117:5)".into(), console: "e".into() });
    let step = on_clock(&prog("console.log('f'); await null; while (true) {}"), &Limits { cpu_ms: 500, ..Default::default() });
    assert!(matches!(&step, Step::Failed { error, console } if error.contains("time limit") && console == "f"), "{step:?}");
}

fn done_console(step: &Step) -> &str {
    match step {
        Step::Done { console, .. } => console,
        other => panic!("not done: {other:?}"),
    }
}

#[test]
fn buffer_is_nodes() {
    // (0031) node's `Buffer` (a `Uint8Array` of `Buffer.prototype`): its
    // encodings, reads and writes, `<Buffer …>` inspection, node's errors.
    // (node 22's output.)
    let step = on_clock(&prog(r#"const b = Buffer.from('héllo');
console.log(b, b.length, b.toString('hex'), b.toString('base64'), b.toString('latin1'), Buffer.from('aGk', 'base64url').toString());
const w = Buffer.alloc(12); w.writeUInt32BE(0xdeadbeef); w.writeInt16LE(-2, 4); w.writeDoubleLE(1.5, 4);
console.log(w, w.readUInt32BE(0).toString(16), w.readDoubleLE(4), w.readBigUInt64LE(0));
console.log(Buffer.concat([b, Buffer.from([0])]).subarray(-2), b.indexOf('l'), b.equals(Buffer.from(b)), Buffer.compare(b, Buffer.alloc(1)), Buffer.byteLength('€'), b.toJSON().data.length);
console.log(Buffer.isBuffer(b), b instanceof Uint8Array, Object.getPrototypeOf(b) === Buffer.prototype, b.slice(1).buffer === b.buffer, JSON.stringify(Buffer.from('x')));
try { w.readUInt32LE(10); } catch (e) { console.log(e.code, e.message); }
try { Buffer.from('x', 'nope'); } catch (e) { console.log(e.code, e.message); }
try { Buffer.alloc(1).writeUInt8(256); } catch (e) { console.log(e.code, e.message); }
console.log(Buffer.alloc(60, 1));"#), &lim());
    assert_eq!(done_console(&step), r#"<Buffer 68 c3 a9 6c 6c 6f> 6 68c3a96c6c6f aMOpbGxv hÃ©llo hi
<Buffer de ad be ef 00 00 00 00 00 00 f8 3f> deadbeef 1.5 4022250974n
<Buffer 6f 00> 3 true 1 3 6
true true true true {"type":"Buffer","data":[120]}
ERR_OUT_OF_RANGE The value of "offset" is out of range. It must be >= 0 and <= 8. Received 10
ERR_UNKNOWN_ENCODING Unknown encoding: nope
ERR_OUT_OF_RANGE The value of "value" is out of range. It must be >= 0 and <= 255. Received 256
<Buffer 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 01 ... 10 more bytes>"#);
}

#[test]
fn node_modules_import_as_node() {
    // (0031) `await import("node:…")` (and the bare names) of the modules a
    // script has: util, events, assert, path, crypto, querystring,
    // string_decoder, timers/promises, as node's (their own code, node's
    // messages); a module's namespace; one that needs a machine (`fs`) or
    // a package isn't there; `require` isn't (an ES module's). (node 22's
    // output, but for `fs`, which node has.)
    let step = on_clock(&prog(r#"const util = await import('node:util');
const { EventEmitter, once } = await import('events');
const assert = (await import('node:assert/strict')).default;
const path = await import('node:path');
const { createHash, createHmac } = await import('node:crypto');
const qs = await import('node:querystring');
const { StringDecoder } = await import('node:string_decoder');
const { setTimeout: sleep } = await import('node:timers/promises');
const e = new EventEmitter();
setTimeout(() => e.emit('ready', 1), 1);
console.log(await once(e, 'ready'), await sleep(1, 'slept'));
try { assert.deepEqual({ a: [1, 2] }, { a: [1, 3] }); } catch (err) { console.log(err.message); }
try { assert.ok(1 > 2); } catch (err) { console.log(err.message); }
console.log(util.inspect({ a: { b: { c: {} } } }, { depth: 0 }), util.format('%s=%d', 'n', 4), util.isDeepStrictEqual([1], [1]));
console.log(path.join('/a', '../b', 'c.txt'), path.parse('/x/y.tar.gz').ext, qs.stringify({ q: 'a b', n: [1, 2] }));
console.log(createHash('sha256').update('x').digest('hex').slice(0, 12), createHmac('md5', 'k').update('d').digest('base64'));
const d = new StringDecoder('utf8'); console.log(d.write(Buffer.from([0xe2, 0x82])) + d.write(Buffer.from([0xac])));
console.log(util.inspect(await import('node:string_decoder')));
console.log(await import('node:fs').catch((err) => err.code), await import('left-pad').catch((err) => err.code), typeof require);"#), &lim());
    assert_eq!(done_console(&step), r#"[ 1 ] slept
Expected values to be strictly deep-equal:
+ actual - expected

  {
    a: [
      1,
+     2
-     3
    ]
  }

The expression evaluated to a falsy value:

  assert.ok(1 > 2)

{ a: [Object] } n=4 true
/b/c.txt .gz q=a%20b&n=1&n=2
2d711642b726 fzMO2zqE8xf3ykM9YDj/mg==
€
[Module: null prototype] {
  StringDecoder: [Function: StringDecoder],
  default: { StringDecoder: [Function: StringDecoder] }
}
ERR_UNKNOWN_BUILTIN_MODULE ERR_MODULE_NOT_FOUND undefined"#);
}

#[test]
fn an_agent_file_imports_node_modules() {
    // (0031) A script agent's file is a module: static `import`s (default,
    // named, renamed, namespace, type-only), `export`ed `main`.
    let step = on_clock(&agent_program(&scripting::prelude(&tools(), &[]), r#"import util, { inspect, format as fmt } from 'node:util';
import * as path from 'path';
import { EventEmitter, once } from 'node:events';
import assert from 'node:assert/strict';
import type { Foo } from './types';
export async function main(msg, ctx) {
  const e = new EventEmitter();
  setTimeout(() => e.emit('ready', 42), 1);
  const [v] = await once(e, 'ready');
  assert.equal(v, 42);
  console.log(inspect({ a: 1 }), fmt('%s!', msg), path.join('a', 'b'), util === (await import('node:util')).default, typeof require);
  return 'ok';
}"#, &json!("hi")), &lim());
    assert_eq!(step, Step::Done { value: json!("ok"), console: "{ a: 1 } hi! a/b true undefined".into() });
    // `import` in `scripting.run`'s code (an async function's body) is V8's `SyntaxError`.
    let step = on_clock(&prog("import util from 'node:util';"), &lim());
    assert!(matches!(&step, Step::Failed { error, .. } if error.contains("SyntaxError: Unexpected identifier 'util'")), "{step:?}");
}

#[test]
fn process_events_and_stdin_as_node() {
    // (0031) `uncaughtException` and `unhandledRejection` listeners get what
    // nothing caught and the run goes on; `process.stdin` a pipe with
    // nothing in it; `process.stdout` a pipe. (node 22's output.)
    let step = on_clock(&prog(r#"process.on('uncaughtException', (err, origin) => console.log('caught', err.message, origin));
process.on('unhandledRejection', (reason) => console.log('unhandled', reason));
process.on('exit', (code) => console.log('exit', code));
setTimeout(() => { throw new Error('in a timer'); }, 1);
Promise.reject(5);
let input = '';
for await (const chunk of process.stdin) input += chunk;
console.log('stdin', JSON.stringify(input), process.stdin.isTTY, process.stdout.isTTY, process.stdout._type);
await new Promise((r) => setTimeout(r, 5));
console.log('after');"#), &lim());
    assert_eq!(done_console(&step), r#"unhandled 5
caught in a timer uncaughtException
stdin "" undefined undefined pipe
after
exit 0"#);
    // Without listeners, `exit` is emitted with 1 and the error fails the run.
    let step = on_clock(&prog(r#"process.on('exit', (code) => console.log('exit', code, process.exitCode));
console.log('before');
setTimeout(() => Promise.reject(new TypeError('late')), 1);"#), &lim());
    let Step::Failed { error, console } = &step else { panic!("{step:?}") };
    assert!(error.starts_with("TypeError: late\n    at Timeout._onTimeout (script:3:33)"), "{error}");
    assert_eq!(console, "before\nexit 1 1");
}

// ── 0033: node:stream and the web streams, messaging, Headers and FormData, node:crypto and crypto.subtle ──

/// Runs a program to its end as the node would, its tools answering
/// (`web.fetch` gives "page <url>"), on a clock (`__now`, `__sleep`) and a
/// fixed randomness (`__random`), every suspension through the snapshot's
/// bytes; gives the end and how many tool calls it made.
fn on_tools(source: &str) -> (Step, usize) {
    let mut t = 1_000;
    let mut calls = 0;
    let (mut step, mut w) = start(source, &Limits { cpu_ms: 20_000, memory_mb: 128, ..Default::default() });
    while let Step::Calls(cs) = &step {
        let answers: Vec<Value> = cs
            .iter()
            .map(|c| match c.name.as_str() {
                "__now" => scripting::host_answer(&t.to_string(), false, "__now"),
                "__sleep" => {
                    t = c.input["until"].as_i64().unwrap_or(t);
                    scripting::host_answer(&t.to_string(), false, "__sleep")
                }
                "__random" => scripting::host_answer("0.375", false, "__random"),
                "web.fetch" => {
                    calls += 1;
                    scripting::host_answer(&format!("page {}", c.input["url"].as_str().unwrap_or_default()), false, "web.fetch")
                }
                n => panic!("{n}"),
            })
            .collect();
        let waiting = w.take().unwrap();
        let waiting = Waiting { snapshot: ZapcodeSnapshot::load(&waiting.snapshot.dump().unwrap()).unwrap(), ..waiting };
        (step, w) = resume(waiting, &answers);
    }
    (step, calls)
}

#[test]
fn streams_are_nodes_through_bytes() {
    // (0033) node:stream (node's own code): pipeline, a Transform whose
    // callback calls a tool (a suspension in it), the operators, `finished`;
    // the web streams (globals made when first used): a TransformStream
    // calling a tool, TextEncoderStream, `Blob.stream()` a part at a time,
    // `Readable.toWeb`, node's errors and inspections. (node 22's output.)
    let (step, calls) = on_tools(&prog(r#"const { Readable, Transform, Writable, PassThrough } = await import('node:stream');
const { pipeline, finished } = await import('node:stream/promises');
const out = [];
await pipeline(Readable.from(['a', 'b']), new Transform({ async transform(chunk, enc, cb) { cb(null, (await tools.web.fetch({ url: String(chunk) })).toUpperCase()); } }), new Writable({ write(chunk, enc, cb) { out.push(String(chunk)); cb(); } }));
console.log(out, await Readable.from([1, 2, 3]).filter((x) => x > 1).map((x) => x * 10).toArray());
const p = new PassThrough(); p.end('xyz'); const got = []; p.on('data', (d) => got.push(d)); await finished(p); console.log(got);
const rs = new ReadableStream({ start(c) { c.enqueue('w'); c.close(); } }).pipeThrough(new TransformStream({ async transform(ch, c) { c.enqueue(await tools.web.fetch({ url: ch })); } }));
for await (const c of rs) console.log('web', c);
const enc = new TextEncoderStream(); const ew = enc.writable.getWriter(); ew.write('é'); ew.close(); for await (const c of enc.readable) console.log(c);
const chunks = []; for await (const c of new Blob(['ab', 'cd']).stream()) chunks.push(c.length); console.log(chunks);
for await (const c of Readable.toWeb(Readable.from(['q']))) console.log('toWeb', c);
const r = new ReadableStream(); r.getReader(); try { r.getReader(); } catch (e) { console.log(e.name, e.code, e.message); }
console.log(new ReadableStream(), new CountQueuingStrategy({ highWaterMark: 2 }), Object.getOwnPropertyDescriptor(globalThis, 'WritableStream').writable);"#));
    assert_eq!(done_console(&step), r#"[ 'PAGE A', 'PAGE B' ] [ 20, 30 ]
[ <Buffer 78 79 7a> ]
web page w
Uint8Array(2) [ 195, 169 ]
[ 2, 2 ]
toWeb q
TypeError ERR_INVALID_STATE Invalid state: ReadableStream is locked
ReadableStream { locked: false, state: 'readable', supportsBYOB: false } CountQueuingStrategy { highWaterMark: 2 } true"#);
    assert_eq!(calls, 3);
}

#[test]
fn message_ports_deliver_on_the_loop_through_bytes() {
    // (0033) MessageChannel: messages cloned and delivered in node's poll
    // phase, a handler calling tools, a transferred buffer detached,
    // node-style listeners getting the data, BroadcastChannel within the
    // run, DataCloneError for what can't be cloned. (node 22's output.)
    let (step, calls) = on_tools(&prog(r#"const log = [];
const { port1, port2 } = new MessageChannel();
port2.onmessage = async (e) => { log.push(await tools.web.fetch({ url: JSON.stringify(e.data) })); if (e.data.n === 2) port2.close(); };
setTimeout(() => log.push('timeout'), 5);
setImmediate(() => log.push('immediate'));
port1.postMessage({ n: 1 }); port1.postMessage({ n: 2 });
const ab = new ArrayBuffer(4); const c = new MessageChannel(); c.port2.on('message', (d) => { log.push('ab ' + d.byteLength + ' ' + ab.byteLength); c.port2.close(); }); c.port1.postMessage(ab, [ab]);
const bc = new BroadcastChannel('ch'), bc2 = new BroadcastChannel('ch'); bc2.onmessage = (e) => { log.push('bc ' + e.data); bc.close(); bc2.close(); }; bc.postMessage('hi');
try { port1.postMessage(() => 1); } catch (e) { log.push(e.name + ': ' + e.message); }
await new Promise((r) => setTimeout(r, 20));
console.log(log.join('\n'));
console.log(new MessageEvent('message', { data: 1 }).data, typeof MessagePort, bc);"#));
    assert_eq!(done_console(&step), r#"DataCloneError: () => 1 could not be cloned.
page {"n":1}
page {"n":2}
ab 4 0
bc hi
immediate
timeout
1 function BroadcastChannel { name: 'ch', active: false }"#);
    assert_eq!(calls, 2);
}

#[test]
fn headers_and_form_data_are_undicis() {
    // (0033) undici's Headers and FormData (node's globals): combined values,
    // sorted iteration, set-cookie apart, its errors and inspection. (node
    // 22's output.)
    let (step, calls) = on_tools(&prog(r#"const h = new Headers({ 'Content-Type': 'text/plain' }); h.append('X-A', 'one'); h.append('x-a', 'two'); h.append('Set-Cookie', 'a=1'); h.append('set-cookie', 'b=2');
console.log(h, [...h], h.get('x-a'), h.getSetCookie());
try { h.append('a b', 'x'); } catch (e) { console.log(e.name, e.message); }
const fd = new FormData(); fd.append('a', '1'); fd.append('a', '2'); fd.set('f', new Blob(['xy']), 'n.txt');
console.log(fd.getAll('a'), fd.get('f').name, fd.get('f').size, [...fd.keys()], String(fd));"#));
    assert_eq!(done_console(&step), r#"Headers {
  'Content-Type': 'text/plain',
  'X-A': 'one, two',
  'Set-Cookie': 'a=1, b=2'
} [
  [ 'content-type', 'text/plain' ],
  [ 'set-cookie', 'a=1' ],
  [ 'set-cookie', 'b=2' ],
  [ 'x-a', 'one, two' ]
] one, two [ 'a=1', 'b=2' ]
TypeError Headers.append: "a b" is an invalid header name.
[ '1', '2' ] n.txt 2 [ 'a', 'a', 'f' ] [object FormData]"#);
    assert_eq!(calls, 0);
}

#[test]
fn crypto_is_nodes() {
    // (0033) node:crypto on RustCrypto: AES (CBC, CTR, ECB, GCM) and
    // ChaCha20-Poly1305 streamed, OpenSSL's errors, EC/Ed25519 keys and
    // signatures, JWK and PEM, ECDH, PBKDF2 and scrypt, crypto.subtle; only
    // the curves it has are listed. (node 22's output, but for `getCurves`.)
    let (step, calls) = on_tools(&prog(r#"const c = await import('node:crypto');
const key = Buffer.alloc(32, 7), iv = Buffer.alloc(16, 3);
for (const alg of ['aes-256-cbc', 'aes-128-ctr', 'aes-192-ecb', 'aes-256-gcm', 'chacha20-poly1305']) {
  const k = key.subarray(0, alg.includes('128') ? 16 : alg.includes('192') ? 24 : 32), v = alg.endsWith('ecb') ? null : alg.includes('gcm') || alg.includes('chacha') ? iv.subarray(0, 12) : iv;
  const e = c.createCipheriv(alg, k, v); const ct = Buffer.concat([e.update('streamed '), e.update('text'), e.final()]);
  const tag = alg.includes('gcm') || alg.includes('chacha') ? e.getAuthTag() : null;
  const d = c.createDecipheriv(alg, k, v); if (tag) d.setAuthTag(tag);
  console.log(alg, ct.toString('hex'), tag?.toString('hex'), Buffer.concat([d.update(ct), d.final()]).toString());
}
try { const d = c.createDecipheriv('aes-128-cbc', key.subarray(0, 16), iv); d.update(Buffer.alloc(16)); d.final(); } catch (e) { console.log(e.code, e.message, e.reason); }
try { c.createCipheriv('aes-128-cbc', Buffer.alloc(5), iv); } catch (e) { console.log(e.name, e.code, e.message); }
const { publicKey, privateKey } = c.generateKeyPairSync('ec', { namedCurve: 'P-256' });
const sig = c.sign('sha256', Buffer.from('m'), privateKey);
console.log(c.verify('sha256', Buffer.from('m'), publicKey, sig), c.verify('sha256', Buffer.from('n'), publicKey, sig), privateKey.asymmetricKeyDetails, Object.keys(publicKey.export({ format: 'jwk' })));
const ed = c.generateKeyPairSync('ed25519', { privateKeyEncoding: { type: 'pkcs8', format: 'pem' }, publicKeyEncoding: { type: 'spki', format: 'pem' } });
console.log(ed.privateKey.split('\n')[0], ed.publicKey.split('\n')[0], c.verify(null, Buffer.from('x'), ed.publicKey, c.sign(null, Buffer.from('x'), ed.privateKey)));
const a = c.createECDH('prime256v1'), b = c.createECDH('prime256v1'); a.generateKeys(); b.generateKeys();
console.log(a.computeSecret(b.getPublicKey()).equals(b.computeSecret(a.getPublicKey())), c.pbkdf2Sync('pw', 'salt', 100, 8, 'sha256').toString('hex'), c.scryptSync('pw', 'salt', 8).toString('hex'), c.getCurves());
const sk = await crypto.subtle.importKey('raw', key, 'AES-GCM', false, ['encrypt']);
console.log(Buffer.from(await crypto.subtle.encrypt({ name: 'AES-GCM', iv: new Uint8Array(12) }, sk, new TextEncoder().encode('hi'))).toString('hex'), Buffer.from(await crypto.subtle.digest('SHA-256', new Uint8Array([1]))).toString('hex').slice(0, 16));"#));
    assert_eq!(done_console(&step), r#"aes-256-cbc ac80e544d7c3a40e2b58b34ef7592317 undefined streamed text
aes-128-ctr f388ed0a22c6a25debe46672cd undefined streamed text
aes-192-ecb de507871fb4c915e5d5356d1bcefab19 undefined streamed text
aes-256-gcm 568ad1663b453b265a3426249f 878ef7b7f8640faa2cf6d9e50f41b793 streamed text
chacha20-poly1305 98d23f02f7f93d9d794ff4a5bf b6b393e110ec5df700fbe1c0b67318f6 streamed text
ERR_OSSL_BAD_DECRYPT error:1C800064:Provider routines::bad decrypt bad decrypt
RangeError ERR_CRYPTO_INVALID_KEYLEN Invalid key length
true false { namedCurve: 'prime256v1' } [ 'kty', 'x', 'y', 'crv' ]
-----BEGIN PRIVATE KEY----- -----BEGIN PUBLIC KEY----- true
true 2abfac6a729e5abc c0b515908e61334c [ 'prime256v1', 'secp384r1' ]
09b112bf7158df362422bbec53457bb66926 4bf5122f344554c5"#);
    assert_eq!(calls, 0);
}

// ── 0034: node:crypto's other key kinds (DSA, DH, Ed448/X448, rsa-pss), AES-KW, SPKAC, `Crypto`; node's shapes of the globals ──

#[test]
fn crypto_has_nodes_other_key_kinds() {
    // (0034) DSA, finite-field Diffie-Hellman (groups, primes, key objects),
    // Ed448 and X448, rsa-pss keys and their restrictions, RSA keys of 512
    // bits, AES key wrap (node's ciphers and crypto.subtle's AES-KW), SPKAC,
    // and the global `crypto` a `Crypto` (node's, once its module is
    // loaded). (node 22's output.)
    let (step, calls) = on_tools(&prog(r#"const c = await import('node:crypto');
const dsa = c.generateKeyPairSync('dsa', { modulusLength: 1024, divisorLength: 160 });
const ds = c.sign('sha256', Buffer.from('m'), { key: dsa.privateKey, dsaEncoding: 'ieee-p1363' });
console.log(dsa.privateKey.asymmetricKeyType, dsa.publicKey.asymmetricKeyDetails, ds.length, c.verify('sha256', Buffer.from('m'), { key: dsa.publicKey, dsaEncoding: 'ieee-p1363' }, ds), c.createPrivateKey(dsa.privateKey.export({ type: 'pkcs8', format: 'pem' })).equals(dsa.privateKey));
try { c.generateKeyPairSync('dsa', { modulusLength: 512 }); } catch (e) { console.log(e.message); }
const g = c.getDiffieHellman('modp14'), h = c.createDiffieHellman(g.getPrime(), 2);
g.generateKeys(); h.generateKeys();
console.log(g.verifyError, h.verifyError, g.computeSecret(h.getPublicKey()).equals(h.computeSecret(g.getPublicKey())), g.computeSecret(h.getPublicKey()).length);
try { g.computeSecret(Buffer.from([1])); } catch (e) { console.log(e.name, e.code, e.message); }
try { c.getDiffieHellman('modp3'); } catch (e) { console.log(e.code, e.message); }
const k1 = c.generateKeyPairSync('dh', { group: 'modp5' }), k2 = c.generateKeyPairSync('dh', { group: 'modp5' });
console.log(c.diffieHellman({ privateKey: k1.privateKey, publicKey: k2.publicKey }).equals(c.diffieHellman({ privateKey: k2.privateKey, publicKey: k1.publicKey })), k1.publicKey.asymmetricKeyType);
for (const t of ['ed448', 'x448']) { const k = c.generateKeyPairSync(t); console.log(t, Object.keys(k.privateKey.export({ format: 'jwk' })), k.publicKey.export({ type: 'spki', format: 'der' }).length); }
const ed = c.generateKeyPairSync('ed448'); const es = c.sign(null, Buffer.from('m'), ed.privateKey);
console.log(es.length, c.verify(null, Buffer.from('m'), ed.publicKey, es));
const pss = c.generateKeyPairSync('rsa-pss', { modulusLength: 1024, hashAlgorithm: 'sha256', saltLength: 20 });
console.log(pss.privateKey.asymmetricKeyDetails, c.verify(undefined, Buffer.from('m'), pss.publicKey, c.sign(undefined, Buffer.from('m'), pss.privateKey)));
try { c.sign('sha1', Buffer.from('m'), pss.privateKey); } catch (e) { console.log(e.code, e.message); }
const small = c.generateKeyPairSync('rsa', { modulusLength: 512 });
console.log(small.privateKey.asymmetricKeyDetails.modulusLength, c.privateDecrypt(small.privateKey, c.publicEncrypt(small.publicKey, Buffer.from('hi'))).toString());
const kek = Buffer.from('000102030405060708090A0B0C0D0E0F', 'hex'), w = c.createCipheriv('id-aes128-wrap', kek, Buffer.from('A6A6A6A6A6A6A6A6', 'hex'));
console.log(Buffer.concat([w.update(Buffer.from('00112233445566778899AABBCCDDEEFF', 'hex')), w.final()]).toString('hex'), c.getCipherInfo('aes256-wrap-pad'));
const kk = await crypto.subtle.importKey('raw', kek, 'AES-KW', true, ['wrapKey', 'unwrapKey']);
const hk = await crypto.subtle.importKey('raw', Buffer.alloc(16, 1), { name: 'HMAC', hash: 'SHA-256' }, true, ['sign']);
console.log(Buffer.from(await crypto.subtle.wrapKey('raw', hk, kk, 'AES-KW')).toString('hex'));
const spkac = 'MIIBTTCBtzCBnzANBgkqhkiG9w0BAQEFAAOBjQAwgYkCgYEA6jyD5I1q8gmsqDaUzXpQ1q2ttslcunJgVylzw3WQQyY6nMcauZNVTP01PCyJjri8BMu35cMr0gow3Fjwi0FVTmBQIbfpUwjZ1L6Ak2Yv3ALUEOSaZ8KNbfct57Em4WkWJIQ0gFS7PojrBaxkLHAZwlOiKNlW/NUi4NVxzRcQ3RUCAwEAARYTdGhpcyBpcyBhIGNoYWxsZW5nZTANBgkqhkiG9w0BAQQFAAOBgQCr9VCrXXN/CLhA86Vtbuy731ru9tkJfMGqGqtHXMzYXkuPsuSCwsUe6O2R6+veetMYbHOv0e4GY4ryE8xghB4a4E+g10b12QWfo4aOQxnpHx1aAl180OwduWAExjnbZTkPLIY0eLJvf2frErg7flJTKbWWZS9xdjze4Cqn8pNT5g==';
console.log(c.Certificate.verifySpkac(Buffer.from(spkac)), c.Certificate.exportChallenge(spkac).toString(), c.Certificate.exportPublicKey(spkac).toString().split('\n')[0], c.Certificate.verifySpkac(Buffer.from('x')));
console.log(crypto instanceof Crypto, Object.getPrototypeOf(crypto) === Crypto.prototype, Reflect.ownKeys(crypto), c.webcrypto === crypto, crypto.getRandomValues === Crypto.prototype.getRandomValues, String(crypto));"#));
    assert_eq!(done_console(&step), r#"dsa { modulusLength: 1024, divisorLength: 160 } 40 true true
error:05000072:dsa routines::bad ffc parameters
0 0 true 256
RangeError ERR_CRYPTO_INVALID_KEYLEN Supplied key is too small
ERR_CRYPTO_UNKNOWN_DH_GROUP Unknown DH group
true dh
ed448 [ 'crv', 'd', 'x', 'kty' ] 69
x448 [ 'crv', 'd', 'x', 'kty' ] 68
114 true
{
  modulusLength: 1024,
  publicExponent: 65537n,
  hashAlgorithm: 'sha256',
  mgf1HashAlgorithm: 'sha256',
  saltLength: 20
} true
ERR_OSSL_DIGEST_NOT_ALLOWED error:1C8000AE:Provider routines::digest not allowed
512 hi
1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5 {
  mode: 'wrap',
  name: 'id-aes256-wrap-pad',
  nid: 903,
  blockSize: 8,
  ivLength: 4,
  keyLength: 32
}
378817bed4f7362b20239e6fddd97c5117a75b873d31b600
true this is a challenge -----BEGIN PUBLIC KEY----- false
true true [] true true [object Crypto]"#);
    assert_eq!(calls, 0);
}

#[test]
fn globals_have_nodes_shapes() {
    // (0034) The global object's keys in node's order, `process` and
    // `Buffer` node's accessors, the prelude's functions of node's lengths
    // and names (`console`'s, `Date`'s, `Buffer`'s, the messaging's and
    // performance's), EventEmitter's aliases. (node 22's output.)
    let (step, calls) = on_tools(&prog(r#"console.log(Reflect.ownKeys(globalThis).slice(0, 12).join(), Object.keys(globalThis).filter((k) => k !== 'fetch').join());
const d = Object.getOwnPropertyDescriptor(globalThis, 'process'); console.log(d.get.name, d.set.length, d.enumerable, Object.getOwnPropertyDescriptor(globalThis, 'Buffer').get.name);
console.log(console.time.length, console.dir.length, console.table.length, console._stdoutErrorHandler.length, console._stdoutErrorHandler.name, typeof Object.getOwnPropertyDescriptor(console, '_stdout').get);
const { EventEmitter } = await import('node:events'); const P = EventEmitter.prototype; console.log(P.on === P.addListener, P.off === P.removeListener, Object.keys(P).length);
console.log(Date.length, Object.getOwnPropertyNames(Date).join(), Date.prototype.toGMTString === Date.prototype.toUTCString, Date.prototype.toJSON.length, Date.prototype.toLocaleString.length);
console.log(Buffer.prototype.readFloatLE.name, Object.getOwnPropertyDescriptor(Buffer, Symbol.species).get.name, MessagePort.prototype.postMessage.length, PerformanceObserverEntryList.length);
console.log(Object.getOwnPropertyNames(setTimeout.prototype), [1, new Date(0)].toLocaleString());"#));
    assert_eq!(done_console(&step), r#"Object,Function,Array,Number,parseFloat,parseInt,Infinity,NaN,undefined,Boolean,String,Symbol global,clearImmediate,setImmediate,clearInterval,clearTimeout,setInterval,setTimeout,queueMicrotask,structuredClone,atob,btoa,performance,navigator,crypto
get 1 false get
0 0 0 1  function
true true 18
7 length,name,prototype,now,parse,UTC true 1 0
readFloatForwards get 0 0
[ 'constructor' ] 1,1/1/1970, 12:00:00 AM"#);
    assert_eq!(calls, 0);
}

#[test]
fn util_has_mime_types_and_diff() {
    // (0034) node's `util.MIMEType`/`MIMEParams` and `util.diff` (node's own
    // code, loaded when first asked for), its lazy members data once read.
    let (step, _) = on_tools(&prog(r#"const util = await import("node:util"), ns = util;
const m = new util.MIMEType('text/html; charset="utf-8"; q=1');
console.log(String(m), m.type, m.subtype, m.essence, m.params.get("charset"), [...m.params.keys()], m);
try { new util.MIMEType("x"); } catch (e) { console.log(e.name, e.code, e.message); }
console.log(util.diff(["a", "b", "c"], ["a", "c", "d"]), typeof ns.MIMEParams, Object.getOwnPropertyDescriptor(util, "MIMEType").writable, typeof ns.diff);"#));
    assert_eq!(done_console(&step), r#"text/html;charset=utf-8;q=1 text html text/html utf-8 [ 'charset', 'q' ] MIMEType {}
TypeError ERR_INVALID_MIME_SYNTAX The MIME syntax for a type in "x" is invalid
[ [ 0, 'a' ], [ 1, 'b' ], [ 0, 'c' ], [ -1, 'd' ] ] function true function"#);
}

// 0035

#[test]
fn process_has_every_member_of_nodes() {
    // (0035) Every member node 22's `process` has, with fixed, safe figures:
    // its bindings and native addons none (node's errors), no `.env` file,
    // no other program, no ids to set; source maps, `features`, `config`,
    // `allowedNodeEnvironmentFlags` and `report` as node's; `ref`/`unref`;
    // node's names, lengths and prototypes of its functions; a capture
    // callback takes what nothing caught. (node 22's output.)
    let (step, calls) = on_tools(&prog(r#"const t = (f) => { try { console.log("ok", f()); } catch (e) { console.log(e.name, e.code, e.message); } };
t(() => process.binding("xyz")); t(() => process._linkedBinding("x")); t(() => process.dlopen()); t(() => process.dlopen({}, "/x.node")); t(() => process.dlopen({ exports: {} }, "/x.node"));
t(() => process.loadEnvFile()); t(() => process.execve(1)); t(() => process.setuid(0)); t(() => process.setSourceMapsEnabled(1));
t(() => process.getBuiltinModule("node:os").EOL === "\n"); t(() => process.getBuiltinModule("nope"));
console.log(process.sourceMapsEnabled, process.debugPort, process._preload_modules, process.features.inspector, process.features.typescript, Object.keys(process.config), typeof process.report.getReport);
const f = process.allowedNodeEnvironmentFlags; console.log(f.has("--max-old-space-size=4"), f.has("max_old_space_size"), f.has("--nope"), Object.isFrozen(f), Object.getOwnPropertyDescriptor(process, "allowedNodeEnvironmentFlags").writable);
const o = { ref() { console.log("ref"); }, [Symbol.for("nodejs.unref")]() { console.log("unref sym"); } }; process.ref(o); process.unref(o);
console.log([process.cwd, process.umask, process.chdir, process.hrtime.bigint, process.openStdin, process._tickCallback, process.setuid, process.uptime, process.memoryUsage.rss].map((g) => `${g.name}/${g.length}/${Object.hasOwn(g, "prototype")}`).join(" "));
console.log(Object.getOwnPropertyDescriptor(process, "stdin").get.name, Object.getOwnPropertyDescriptor(process, "report").get.name, Reflect.ownKeys(process.constructor).join());
process.setUncaughtExceptionCaptureCallback((e) => console.log("captured", e.message));
setTimeout(() => { throw new Error("late"); }, 1);"#));
    assert_eq!(done_console(&step), r#"Error undefined No such module: xyz
Error ERR_INVALID_MODULE No such binding was linked: x
TypeError ERR_MISSING_ARGS process.dlopen needs at least 2 arguments
TypeError undefined Cannot convert undefined or null to object
Error ERR_DLOPEN_FAILED /x.node: cannot open shared object file: No such file or directory
Error ENOENT ENOENT: no such file or directory, open '.env'
TypeError ERR_INVALID_ARG_TYPE The "execPath" argument must be of type string. Received type number (1)
Error EPERM EPERM, Operation not permitted
TypeError ERR_INVALID_ARG_TYPE The "enabled" argument must be of type boolean. Received type number (1)
ok true
ok undefined
false 9229 [] true strip [ 'variables', 'target_defaults' ] function
true true false true true
ref
unref sym
wrappedCwd/0/true wrappedUmask/1/true /1/true hrtimeBigInt/0/true /0/true runNextTicks/0/true /1/true uptime/0/false rss/0/false
getStdin get length,name,arguments,caller,prototype
(node:1) ExperimentalWarning: process.execve is an experimental feature and might change at any time
(Use `node --trace-warnings ...` to show where the warning was created)
captured late"#);
    assert_eq!(calls, 0);
    // Its fixed figures (node's are the machine's): ids 1000, no handles,
    // and a module node has but a script hasn't fails as its import does.
    let (step, _) = on_tools(&prog(r#"let e; try { process.getBuiltinModule("node:fs"); } catch (err) { e = err.code; }
console.log(process.getuid(), process.getegid(), process.getgroups(), process._getActiveHandles(), e, process.constrainedMemory(), process.moduleLoadList.length > 0);"#));
    assert_eq!(done_console(&step), "1000 1000 [ 1000 ] [] ERR_UNKNOWN_BUILTIN_MODULE 0 true");
}

#[test]
fn process_stdio_are_nodes_streams() {
    // (0035) `process.stdout`, `stderr` and `stdin` are node's own streams
    // (made when first asked for), pipes: writes go to the console, a
    // write's callback after it, node's errors; stdin a pipe with nothing
    // in it that ends in the poll phase, closed after the immediates.
    // (node 22's output.)
    let (step, calls) = on_tools(&prog(r#"const { Writable, Readable } = await import("node:stream");
process.stdout.write("a");
process.stdout.write("b\n", (...a) => console.log("written", a.length));
console.log(process.stdout instanceof Writable, process.stdin instanceof Readable, process.stdout.fd, process.stderr.fd, process.stdout._type, process.stdout.isTTY, process.stdout._isStdio, process.stdout._destroy.name);
process.stderr.write(Buffer.from("buf\n"));
try { process.stdout.write(1); } catch (e) { console.log(e.code); }
process.stdin.on("data", (d) => console.log("data", d));
process.stdin.on("end", () => console.log("end"));
process.stdin.on("close", () => console.log("close"));
setImmediate(() => console.log("immediate"));
process.nextTick(() => console.log("tick"));
console.log(console._stdout === process.stdout);"#));
    assert_eq!(done_console(&step), r#"ab
true true 1 2 pipe undefined true dummyDestroy
buf
ERR_INVALID_ARG_TYPE
true
written 1
tick
end
immediate
close"#);
    assert_eq!(calls, 0);
}

#[test]
fn built_ins_have_nodes_shapes_and_prototypes() {
    // (0035) `crypto` a `Crypto` from the start, `Function.prototype` a
    // function, the global object's prototype node's, node's sloppy
    // functions' `arguments` and `caller`, its `function`s' prototypes, its
    // internals' symbols and member orders (MessagePort, NodeEventTarget,
    // Blob, Console, the performance observers), `SafeMap`s, `os`'s checked
    // and converting functions and null-prototype constants, `util.types`'
    // unnamed functions, `timers`' deprecated ones. (node 22's output.)
    let (step, calls) = on_tools(&prog(r#"const util = await import("node:util"), os = await import("node:os"), timers = await import("node:timers"), perf = await import("node:perf_hooks");
console.log(Object.getPrototypeOf(crypto) === Crypto.prototype, crypto.constructor === Crypto, crypto.foo, Reflect.ownKeys(Crypto.prototype).map(String).join());
try { crypto.getRandomValues.call({}, new Uint8Array(1)); } catch (e) { console.log(e.code); }
console.log(typeof Function.prototype, Function.prototype(), Object.prototype.toString.call(Function.prototype), Reflect.ownKeys(Object.getPrototypeOf(globalThis)).join(), Object.getPrototypeOf(Object.getPrototypeOf(globalThis)) === Object.prototype);
console.log(Reflect.ownKeys(MessageChannel).join(), Reflect.ownKeys(MessagePort.prototype).map(String).join(), Object.keys(Object.getPrototypeOf(MessagePort.prototype)).join(), Object.getPrototypeOf(MessagePort.prototype).off.length);
console.log(Reflect.ownKeys(URL.createObjectURL).join(), Reflect.ownKeys(Buffer.from).join(), Reflect.ownKeys(Buffer.of).join(), Reflect.ownKeys(Blob.prototype).map(String).join());
console.log(console._times, Object.getPrototypeOf(console._times).constructor.name, Reflect.ownKeys(console.Console.prototype).length, console.Console.prototype.dirxml === console.Console.prototype.log, console instanceof console.Console, typeof console.Console[Symbol.hasInstance]);
console.log(`${os.platform}`, `${os.arch}`, os.homedir.name, os.homedir.withoutStackTrace.name, Object.getPrototypeOf(os.constants), Object.isFrozen(os.constants.signals), os.constants.errno.EAFNOSUPPORT, os.availableParallelism.name);
console.log(util.types.isDate.name, util.types.isDate.length, util.isDate.length, util.types.isUint8Array.name, util.types.isKeyObject.name, util.types.isKeyObject({}), typeof util.promisify.custom, Object.getPrototypeOf(util.isArray) === Array.isArray, util.setTraceSigInt.length);
console.log(timers.active.name, Object.getPrototypeOf(timers.active).name, Object.getOwnPropertyDescriptor(timers.default, "promises").set, Object.keys(performance.nodeTiming).join(), Object.getPrototypeOf(Object.getPrototypeOf(performance.nodeTiming)) === PerformanceEntry.prototype);
console.log(new PerformanceObserver(() => {}), Object.prototype.toString.call(PerformanceObserverEntryList.prototype), Reflect.ownKeys(PerformanceResourceTiming.prototype).length, Object.getOwnPropertyNames(perf.constants).length, Object.keys(perf.constants).length);
console.log(Object.getPrototypeOf(process.env).constructor.name, (await import("node:buffer")).SlowBuffer.name, Object.keys(await import("node:buffer")).length);"#));
    assert_eq!(done_console(&step), r#"true true undefined constructor,subtle,getRandomValues,randomUUID,Symbol(Symbol.toStringTag)
ERR_INVALID_THIS
function undefined [object Function] constructor true
length,name,arguments,caller,prototype postMessage,start,constructor,ref,unref,hasRef,onmessage,onmessageerror,close,Symbol(kCreateEvent),Symbol(oninit),Symbol(handle_onclose),Symbol(nodejs.util.inspect.custom) setMaxListeners,getMaxListeners,eventNames,listenerCount,off,removeListener,on,addListener,emit,once,removeAllListeners 3
length,name,prototype length,name,prototype length,name constructor,type,size,slice,arrayBuffer,text,bytes,stream,Symbol(nodejs.util.inspect.custom),Symbol(messaging_clone_symbol),Symbol(messaging_deserialize_symbol),Symbol(Symbol.toStringTag)
SafeMap(0) {} SafeMap 27 true true function
linux x64 wrappedFn checkError null true 97 
 0 0 isUint8Array value false symbol true 1
deprecated active undefined name,entryType,startTime,duration,nodeStart,v8Start,environment,loopStart,loopExit,bootstrapComplete,idleTime,uvMetricsInfo true
PerformanceObserver { connected: false, pending: false, entryTypes: [], buffer: [] } [object PerformanceObserverEntryList] 25 24 11
 SlowBuffer 15"#);
    assert_eq!(calls, 0);
}

#[test]
fn process_callbacks_call_tools_through_bytes() {
    // (0035) What node calls back may call a tool: a performance observer
    // (its own turn), a stdout write's callback, stdin's `end`, a
    // finalization callback at the exit, an uncaught exception's capture
    // callback; every suspension through bytes. (node 22's output.)
    let (step, calls) = on_tools(&prog(r#"const log = [];
new PerformanceObserver((list, obs) => { log.push(tools.web.fetch({ url: list.getEntries().map((e) => e.name).join() })); obs.disconnect(); }).observe({ type: "mark" });
performance.mark("m1"); performance.mark("m2");
process.stdout.write("x\n", () => log.push(tools.web.fetch({ url: "written" })));
process.stdin.on("end", () => log.push(tools.web.fetch({ url: "stdin end" })));
process.stdin.resume();
const held = { name: "held" };
process.finalization.register(held, (obj, event) => console.log(event, obj.name, tools.web.fetch({ url: "fin" })));
process.setUncaughtExceptionCaptureCallback((e) => log.push(tools.web.fetch({ url: e.message })));
setImmediate(() => { throw new Error("thrown"); });
process.on("beforeExit", () => console.log(log));"#));
    assert_eq!(done_console(&step), r#"x
(node:1) ExperimentalWarning: process.finalization.register is an experimental feature and might change at any time
(Use `node --trace-warnings ...` to show where the warning was created)
[ 'page written', 'page stdin end', 'page m1,m2', 'page thrown' ]
exit held page fin"#);
    assert_eq!(calls, 5);
}

// 0036

#[test]
fn the_preludes_names_are_none_of_the_scripts() {
    // (0036) The prelude's own names (`__subtle`, `__c`, `__format`, …,
    // the engine's `__call`, its helpers `Listener`, `FastBuffer`, the
    // program's `__main` and `__out`) are none of the script's: node's
    // `ReferenceError`, `typeof` `"undefined"`, not on `globalThis`; what
    // the script puts there or binds of such a name is its own; `import()`
    // still works. (node 22's output, the same code as a module.)
    let (step, calls) = on_tools(&prog(r###"const t = (f) => { try { return String(f()); } catch (e) { return e.name + ": " + e.message; } };
console.log([t(() => __subtle), t(() => __call("x", "{}")), t(() => __c("__now", {})), t(() => typeof __format), t(() => typeof __logs), t(() => "__inspect" in globalThis), t(() => globalThis.__format), t(() => Object.getOwnPropertyNames(globalThis).some((k) => k.startsWith("__"))), t(() => Listener), t(() => FastBuffer), t(() => typeof __main), t(() => __out)].join("\n"));
globalThis.__mine = 5; globalThis.__format = 7;
console.log(__mine, __format, Object.keys(globalThis).includes("__mine"), delete globalThis.__format, typeof __format, typeof __proto__, __proto__ === Object.getPrototypeOf(globalThis));
var __v = 1; let __w = 2; function __f() { return 3; } console.log(__v + __w + __f());
const { inspect } = await import("node:util"); console.log(inspect(new Map([[1, 2]])), typeof crypto.subtle);"###));
    assert_eq!(done_console(&step), r###"ReferenceError: __subtle is not defined
ReferenceError: __call is not defined
ReferenceError: __c is not defined
undefined
undefined
false
undefined
false
ReferenceError: Listener is not defined
ReferenceError: FastBuffer is not defined
undefined
ReferenceError: __out is not defined
5 7 true true undefined object true
6
Map(1) { 1 => 2 } object"###);
    assert_eq!(calls, 0);
}

#[test]
fn an_agent_files_names_are_its_own() {
    // (0036) A script agent's file (a module) neither sees the program's
    // `__ctx` and `__out` nor clashes with them (its own `let __out`).
    let step = on_clock(&agent_program(&scripting::prelude(&tools(), &[]), r#"export async function main(msg, ctx) {
  const r = [];
  try { __ctx; } catch (e) { r.push(e.name); }
  r.push(__out, typeof __import, typeof __importMeta, import.meta.url, typeof (await import("node:path")).join, typeof ctx.think);
  return r.join();
}
let __out = "mine";"#, &json!("hi")), &lim());
    assert_eq!(step, Step::Done { value: json!("ReferenceError,mine,undefined,undefined,file:///script.mjs,function,function"), console: String::new() });
}

#[test]
fn util_inspect_shows_hidden_members_of_builtins() {
    // (0036) `util.inspect(x, { showHidden: true })` lists a built-in's
    // non-enumerable members as node does (`Math`, `JSON`, prototypes,
    // classes, typed arrays' `[BYTES_PER_ELEMENT]` and the rest, weak
    // collections' entries, node's prototype properties: a class's getters,
    // `TypedArray`'s species, an `Intl` object's prototype's; a URL's
    // context, a `TextDecoder`'s flags and handle). (node 22's output.)
    let (step, calls) = on_tools(&prog(r###"const { inspect } = await import("node:util"); const s = (x, d = 0) => inspect(x, { showHidden: true, depth: d, breakLength: 160 });
console.log([s(Math), s(JSON), s(Function.prototype), s(Map.prototype), s(Array.prototype), s(TypeError, 1), s(Uint8Array.prototype), s(new Uint8Array(2)), s(new WeakMap([[{}, 1]])), s(class A { static k = 1; get x() { return 1; } }), s(new (class B { get y() { return 2; } })()), s(new URL("https://u:p@h.com:8080/x?q#f")), s(new TextDecoder()), s(new Intl.Collator("en")), s(Object.prototype), s(Symbol), s([1, 2].values()), s(new Error("e").constructor.prototype), s({ a: 1 }, -1), s(new AbortController())].join("\n"));"###));
    assert_eq!(done_console(&step), r###"{
  [abs]: [Function],
  [acos]: [Function],
  [acosh]: [Function],
  [asin]: [Function],
  [asinh]: [Function],
  [atan]: [Function],
  [atanh]: [Function],
  [atan2]: [Function],
  [ceil]: [Function],
  [cbrt]: [Function],
  [expm1]: [Function],
  [clz32]: [Function],
  [cos]: [Function],
  [cosh]: [Function],
  [exp]: [Function],
  [floor]: [Function],
  [fround]: [Function],
  [hypot]: [Function],
  [imul]: [Function],
  [log]: [Function],
  [log1p]: [Function],
  [log2]: [Function],
  [log10]: [Function],
  [max]: [Function],
  [min]: [Function],
  [pow]: [Function],
  [random]: [Function],
  [round]: [Function],
  [sign]: [Function],
  [sin]: [Function],
  [sinh]: [Function],
  [sqrt]: [Function],
  [tan]: [Function],
  [tanh]: [Function],
  [trunc]: [Function],
  [E]: 2.718281828459045,
  [LN10]: 2.302585092994046,
  [LN2]: 0.6931471805599453,
  [LOG10E]: 0.4342944819032518,
  [LOG2E]: 1.4426950408889634,
  [PI]: 3.141592653589793,
  [SQRT1_2]: 0.7071067811865476,
  [SQRT2]: 1.4142135623730951,
  [Symbol(Symbol.toStringTag)]: 'Math'
}
{ [parse]: [Function], [stringify]: [Function], [rawJSON]: [Function], [isRawJSON]: [Function], [Symbol(Symbol.toStringTag)]: 'JSON' }
[Function (anonymous)] Object {
  [length]: 0,
  [name]: '',
  [arguments]: [Getter/Setter],
  [caller]: [Getter/Setter],
  [constructor]: [Function],
  [apply]: [Function],
  [bind]: [Function],
  [call]: [Function],
  [toString]: [Function],
  [Symbol(Symbol.hasInstance)]: [Function]
}
{
  [constructor]: [Function],
  [get]: [Function],
  [set]: [Function],
  [has]: [Function],
  [delete]: [Function],
  [clear]: [Function],
  [entries]: [Function],
  [forEach]: [Function],
  [keys]: [Function],
  [size]: [Getter],
  [values]: [Function],
  [Symbol(Symbol.toStringTag)]: 'Map',
  [Symbol(Symbol.iterator)]: [Function]
}
Object(0) [
  [length]: 0,
  [constructor]: [Function],
  [at]: [Function],
  [concat]: [Function],
  [copyWithin]: [Function],
  [fill]: [Function],
  [find]: [Function],
  [findIndex]: [Function],
  [findLast]: [Function],
  [findLastIndex]: [Function],
  [lastIndexOf]: [Function],
  [pop]: [Function],
  [push]: [Function],
  [reverse]: [Function],
  [shift]: [Function],
  [unshift]: [Function],
  [slice]: [Function],
  [sort]: [Function],
  [splice]: [Function],
  [includes]: [Function],
  [indexOf]: [Function],
  [join]: [Function],
  [keys]: [Function],
  [entries]: [Function],
  [values]: [Function],
  [forEach]: [Function],
  [filter]: [Function],
  [flat]: [Function],
  [flatMap]: [Function],
  [map]: [Function],
  [every]: [Function],
  [some]: [Function],
  [reduce]: [Function],
  [reduceRight]: [Function],
  [toReversed]: [Function],
  [toSorted]: [Function],
  [toSpliced]: [Function],
  [with]: [Function],
  [toLocaleString]: [Function],
  [toString]: [Function],
  [Symbol(Symbol.iterator)]: [Function],
  [Symbol(Symbol.unscopables)]: [Object: null prototype]
]
<ref *1> [Function: TypeError] {
  [length]: 1,
  [name]: 'TypeError',
  [prototype]: [Error [TypeError]] { [constructor]: [Circular *1], [name]: 'TypeError', [message]: '' },
  stackTraceLimit: 10
}
TypedArray { [constructor]: [Function], [BYTES_PER_ELEMENT]: 1 }
Uint8Array(2) [ 0, 0, [BYTES_PER_ELEMENT]: 1, [length]: 2, [byteLength]: 2, [byteOffset]: 0, [buffer]: ArrayBuffer { [byteLength]: 2 } ]
WeakMap { {} => 1 }
[class A] { [length]: 0, [name]: 'A', [prototype]: [Object], k: 1 }
B { [y]: [Getter] }
URL {
  href: 'https://u:p@h.com:8080/x?q#f',
  origin: 'https://h.com:8080',
  protocol: 'https:',
  username: 'u',
  password: 'p',
  host: 'h.com:8080',
  hostname: 'h.com',
  port: '8080',
  pathname: '/x',
  search: '?q',
  searchParams: [Object],
  hash: '#f',
  [Symbol(context)]: [URLContext]
}
TextDecoder {
  encoding: 'utf-8',
  fatal: false,
  ignoreBOM: false,
  [Symbol(flags)]: 0,
  [Symbol(handle)]: undefined
}
Collator [Intl.Collator] { [compare]: [Getter], [Symbol(Symbol.toStringTag)]: 'Intl.Collator' }
[Object: null prototype] {
  [constructor]: [Function],
  [__defineGetter__]: [Function],
  [__defineSetter__]: [Function],
  [hasOwnProperty]: [Function],
  [__lookupGetter__]: [Function],
  [__lookupSetter__]: [Function],
  [isPrototypeOf]: [Function],
  [propertyIsEnumerable]: [Function],
  [toString]: [Function],
  [valueOf]: [Function],
  ['__proto__']: [Getter/Setter],
  [toLocaleString]: [Function]
}
[Function: Symbol] {
  [length]: 0,
  [name]: 'Symbol',
  [prototype]: [Object],
  [for]: [Function],
  [keyFor]: [Function],
  [asyncIterator]: Symbol(Symbol.asyncIterator),
  [hasInstance]: Symbol(Symbol.hasInstance),
  [isConcatSpreadable]: Symbol(Symbol.isConcatSpreadable),
  [iterator]: Symbol(Symbol.iterator),
  [match]: Symbol(Symbol.match),
  [matchAll]: Symbol(Symbol.matchAll),
  [replace]: Symbol(Symbol.replace),
  [search]: Symbol(Symbol.search),
  [species]: Symbol(Symbol.species),
  [split]: Symbol(Symbol.split),
  [toPrimitive]: Symbol(Symbol.toPrimitive),
  [toStringTag]: Symbol(Symbol.toStringTag),
  [unscopables]: Symbol(Symbol.unscopables),
  [dispose]: Symbol(nodejs.dispose),
  [asyncDispose]: Symbol(nodejs.asyncDispose)
}
Object [Array Iterator] { [Symbol(Symbol.toStringTag)]: 'Array Iterator' }
{ [constructor]: [Function], [name]: 'Error', [message]: '', [toString]: [Function] }
[Object]
AbortController [Object]"###);
    assert_eq!(calls, 0);
}

#[test]
fn subclass_iterators_call_tools_through_bytes() {
    // (0036) A Set's or Map's subclass's own iterator is what spreading,
    // `Array.from`, `new Set`, `for … of` and `util.inspect` (with its
    // class's `size` getter) iterate, and it may call a tool; node's
    // `allowedNodeEnvironmentFlags` lists its flags so. Every suspension
    // through bytes. (node 22's output, `web.fetch` stubbed alike.)
    let (step, calls) = on_tools(&prog(r###"class S extends Set { *[Symbol.iterator]() { yield tools.web.fetch({ url: "a" }); yield 2; } get size() { return tools.web.fetch({ url: "size" }).length; } }
const s = new S([5]);
console.log([...s], Array.from(s), new Set(s).size);
for (const x of s) console.log(x);
const { inspect } = await import("node:util");
console.log(inspect(s), [...new (class M extends Map { *[Symbol.iterator]() { yield [tools.web.fetch({ url: "k" }), 1]; } })()]);
const f = process.allowedNodeEnvironmentFlags;
console.log(inspect(f, { maxArrayLength: 2 }), [...f].length === f.size);"###));
    assert_eq!(done_console(&step), r###"[ 'page a', 2 ] [ 'page a', 2 ] 2
page a
2
S(1) [Set] { 'page a', 2 } [ [ 'page k', 1 ] ]
NodeEnvironmentFlagsSet(0) {
  '--heap-prof',
  '--no-heap-prof',
  ... 269 more items,
  [Symbol(internal properties)]: {
    array: [ '--heap-prof', '--no-heap-prof', ... 269 more items ],
    set: Set(268) { '--heap-prof', '--no-heap-prof', ... 266 more items }
  }
} false"###);
    assert_eq!(calls, 7);
}

#[test]
fn builtin_instances_and_host_objects_reflect_as_nodes() {
    // (0036) Built-in kinds' instances have their kinds' prototypes; a typed
    // array's elements are its own properties; node's timers' prototypes
    // (`Timeout`, `Immediate`), `Intl.Segmenter`'s `Segments`, the
    // iterator helpers' prototypes; strict mode's `callee`; no
    // `Proxy.prototype`; a streaming `TextDecoder` and node's own symbols
    // of it, of `Blob`, `File`, `BroadcastChannel`; `MessageChannel`'s
    // ports writable; `process.config` frozen, as node's. (node 22's
    // output.)
    let (step, calls) = on_tools(&prog(r###"const { inspect } = await import("node:util");
const P = Object.getPrototypeOf;
const kinds = [[new Map(), Map], [new Set(), Set], [new WeakMap(), WeakMap], [Promise.resolve(), Promise], [/a/, RegExp], [new ArrayBuffer(1), ArrayBuffer], [new SharedArrayBuffer(1), SharedArrayBuffer], [new DataView(new ArrayBuffer(1)), DataView], [new Uint8Array(1), Uint8Array], [new URL("http://a"), URL], [new TextEncoder(), TextEncoder], [new WeakRef({}), WeakRef], [new Number(1), Number], [Object(1n), BigInt], [new Intl.Collator(), Intl.Collator]];
console.log(kinds.map(([v, C]) => P(v) === C.prototype).join());
const u = new Uint8Array([5, 6]); u.x = 1;
console.log(Object.keys(u), "1" in u, "2" in u, Object.hasOwn(u, 0), { ...u }, JSON.stringify(u), Object.getOwnPropertyDescriptor(u, "1"));
try { Object.freeze(u); } catch (e) { console.log(e.message); }
const t = setTimeout(() => {}, 1), i = setImmediate(() => {});
console.log(P(t).constructor.name, t instanceof P(t).constructor, Reflect.ownKeys(P(t)), Reflect.ownKeys(P(i)), P(t).close.name === "", typeof t[Symbol.for("nodejs.dispose")]);
t[Symbol.for("nodejs.dispose")](); clearImmediate(i);
const segs = new Intl.Segmenter("en", { granularity: "word" }).segment("hi there");
console.log(segs.containing(4).segment, [...segs].length, Object.prototype.toString.call(segs[Symbol.iterator]()), Reflect.ownKeys(P(segs)));
const h = Iterator.from([1]).map((x) => x), w = Iterator.from({ next() { return { done: true }; } });
console.log(Reflect.ownKeys(h), Reflect.ownKeys(P(h)), Reflect.ownKeys(P(w)), P(P(h)) === Iterator.prototype);
console.log(Object.getOwnPropertyDescriptor((function () { return arguments; })(), "callee").configurable, typeof Proxy.prototype, "prototype" in Proxy);
const d = new TextDecoder(); console.log(JSON.stringify(d.decode(new Uint8Array([0xE2, 0x82]), { stream: true }) + d.decode(new Uint8Array([0xAC]))), Reflect.ownKeys(d).map(String));
console.log(Reflect.ownKeys(new Blob(["a"])).map(String), Reflect.ownKeys(new File(["a"], "f")).map(String), Object.getOwnPropertyDescriptor(new MessageChannel(), "port1").writable);
const bc = new BroadcastChannel("x"); console.log(Reflect.ownKeys(bc).map(String)); bc.close();
console.log(Object.isFrozen(process.config), inspect(process.config, { depth: 0 }), Object.isFrozen(process.config.variables));"###));
    assert_eq!(done_console(&step), r###"true,true,true,true,true,true,true,true,true,true,true,true,true,true,true
[ '0', '1', 'x' ] true false true { '0': 5, '1': 6, x: 1 } {"0":5,"1":6,"x":1} { value: 6, writable: true, enumerable: true, configurable: true }
Cannot freeze array buffer views with elements
Timeout true [
  'constructor',
  'refresh',
  'unref',
  'ref',
  'hasRef',
  'close',
  Symbol(nodejs.util.inspect.custom),
  Symbol(nodejs.dispose),
  Symbol(Symbol.toPrimitive)
] [ 'constructor', 'ref', 'unref', 'hasRef', Symbol(nodejs.dispose) ] true function
there 3 [object Segmenter String Iterator] [ 'containing', Symbol(Symbol.iterator) ]
[] [ 'next', 'return', Symbol(Symbol.toStringTag) ] [ 'next', 'return' ] true
false undefined false
"€" [
  'Symbol(decoder)',
  'Symbol(flags)',
  'Symbol(encoding)',
  'Symbol(kIgnoreBOM)',
  'Symbol(kFatal)',
  'Symbol(kUTF8FastPath)',
  'Symbol(kWindows1252FastPath)',
  'Symbol(handle)'
]
[ 'Symbol(kHandle)', 'Symbol(kLength)', 'Symbol(kType)' ] [ 'Symbol(kHandle)', 'Symbol(kLength)', 'Symbol(kType)' ] true
[
  'Symbol(kEvents)',
  'Symbol(events.maxEventTargetListeners)',
  'Symbol(events.maxEventTargetListenersWarned)',
  'Symbol(kHandlers)',
  'Symbol(kType)',
  'Symbol(kName)',
  'Symbol(kHandle)',
  'Symbol(kOnMessage)',
  'Symbol(kOnMessageError)'
]
true { variables: [Object], target_defaults: [Object] } true"###);
    assert_eq!(calls, 0);
}

#[test]
fn the_preludes_top_level_names_are_nodes_the_apis_or_the_hosts() {
    // (0036) Every name the prelude declares at its top level is one of
    // node's globals, the host's API, or the host's own (`__…`, which a
    // script doesn't see): no helper of the prelude's is a script's name.
    use zapcode_core::parser::ir::{AssignTarget, Statement};
    let pre = scripting::prelude(&tools(), &["ask".into()]);
    let p = zapcode_core::parser::parse(&pre).unwrap();
    let public = [
        "console", "Date", "DOMException", "Event", "CustomEvent", "EventTarget", "AbortSignal", "AbortController", "PerformanceEntry", "PerformanceMark", "PerformanceMeasure", "PerformanceObserverEntryList", "PerformanceObserver",
        "PerformanceResourceTiming", "Performance", "Navigator", "navigator", "process", "Buffer", "Blob", "File", "ToolError", "Denied", "tools", "client", "now", "random", "sleep", "re", "agent", "mailbox", "blob",
    ];
    let mut names = Vec::new();
    for st in &p.body {
        match st {
            Statement::VariableDecl { declarations, .. } => names.extend(declarations.iter().filter_map(|d| match &d.pattern {
                AssignTarget::Ident(n) => Some(n.clone()),
                other => panic!("a pattern at the prelude's top level: {other:?}"),
            })),
            Statement::FunctionDecl { func_index, .. } => names.extend(p.functions[*func_index].name.clone()),
            Statement::ClassDecl { name, .. } => names.push(name.clone()),
            _ => {}
        }
    }
    assert!(names.len() > 200, "{}", names.len());
    let leaked: Vec<&String> = names.iter().filter(|n| !n.starts_with("__") && !public.contains(&n.as_str())).collect();
    assert!(leaked.is_empty(), "{leaked:?}");
}

