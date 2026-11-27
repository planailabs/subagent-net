//! Regression tests for subagent-net's patches (patches/zapcode/ in subagent-net).

use zapcode_core::vm::eval_ts;
use zapcode_core::{ResourceLimits, Value, VmState, ZapcodeRun, ZapcodeSnapshot};

/// Runs `code` with one external, `ext(x)`, answering `x * 10`, and every
/// suspension going through bytes (as across processes).
fn run_ext(code: &str) -> (Value, usize) {
    let runner = ZapcodeRun::new(code.to_string(), vec![], vec!["ext".into()], ResourceLimits::default()).unwrap();
    let mut state = runner.start(vec![]).unwrap();
    let mut calls = 0;
    loop {
        match state {
            VmState::Complete(v) => return (v, calls),
            VmState::Suspended { args, snapshot, .. } => {
                calls += 1;
                let snapshot = ZapcodeSnapshot::load(&snapshot.dump().unwrap()).unwrap();
                let answer = match &args[0] {
                    Value::Int(n) => Value::Int(n * 10),
                    other => other.clone(),
                };
                state = snapshot.resume(answer).unwrap();
            }
        }
    }
}

fn ints(v: &Value) -> Vec<i64> {
    match v {
        Value::Array(a) => a.borrow().iter().map(|x| if let Value::Int(n) = x { *n } else { panic!("{x:?}") }).collect(),
        other => panic!("not an array: {other:?}"),
    }
}

// ── 0003: a method's receiver survives its arguments ─────────────────────

#[test]
fn receiver_survives_property_access_in_arguments() {
    let v = eval_ts("const s = []; const o = { a: 1 }; function f() { return o.a; } s.push(f()); s.push(o.a); s").unwrap();
    assert_eq!(ints(&v), [1, 1]);
}

#[test]
fn receiver_survives_a_suspension_in_its_arguments() {
    let (v, calls) = run_ext("const t = { x: { f: (n) => ext(n) } }; const s = []; for (const i of [1, 2, 3]) { s.push(t.x.f(i)); } s");
    assert_eq!((ints(&v), calls), (vec![10, 20, 30], 3));
}

#[test]
fn receivers_unwind_with_a_caught_throw() {
    let v = eval_ts("const s = []; function bad() { throw 'x'; } try { s.push(bad()); } catch (e) {} s.push(2); s").unwrap();
    assert_eq!(ints(&v), [2]);
}

// ── 0004: catch gets the thrown value ────────────────────────────────────

#[test]
fn catch_gets_the_thrown_object() {
    let v = eval_ts("let r; try { throw { code: 7 }; } catch (e) { r = e.code; } r").unwrap();
    assert_eq!(v, Value::Int(7));
    let v = eval_ts("let r; try { throw 'plain'; } catch (e) { r = e; } r").unwrap();
    assert_eq!(v, Value::String("plain".into()));
}

#[test]
fn an_uncaught_object_reads_as_its_message() {
    let e = eval_ts("class ToolError { constructor(m) { this.name = 'ToolError'; this.message = m; } } throw new ToolError('boom')").unwrap_err().to_string();
    assert_eq!(e, "runtime error: ToolError: boom");
}

#[test]
fn errors_of_the_vm_are_still_caught_as_text() {
    let v = eval_ts("let r; try { null.x; } catch (e) { r = typeof e; } r").unwrap();
    assert_eq!(v, Value::String("string".into()));
}

// ── 0005: instanceof sees parent classes ─────────────────────────────────

#[test]
fn instanceof_holds_for_every_ancestor() {
    let v = eval_ts(
        "class A {} class B extends A { constructor() { super(); } } class C extends B { constructor() { super(); } } \
         class X {} const c = new C(); [c instanceof C, c instanceof B, c instanceof A, c instanceof X]",
    )
    .unwrap();
    assert_eq!(format!("{v:?}"), "Array([Bool(true), Bool(true), Bool(true), Bool(false)])");
}

// ── 0005: super() runs the parent of the class being constructed ─────────

#[test]
fn super_follows_the_class_chain() {
    let v = eval_ts(
        "class A { constructor(x) { this.a = x; } } class B extends A { constructor(x) { super(x + 1); this.b = x; } } \
         class C extends B { constructor(x) { super(x * 10); this.c = x; } } const o = new C(1); [o.a, o.b, o.c]",
    )
    .unwrap();
    assert_eq!(ints(&v), [11, 10, 1]);
}

#[test]
fn siblings_each_reach_their_own_parent() {
    let v = eval_ts(
        "class P { constructor() { this.p = 1; } } class Q { constructor() { this.q = 2; } } \
         class X extends P { constructor() { super(); } } class Y extends Q { constructor() { super(); } } \
         [new X().p, new Y().q, new X().p]",
    )
    .unwrap();
    assert_eq!(ints(&v), [1, 2, 1]);
}

#[test]
fn a_class_without_a_constructor_runs_its_parents() {
    let v = eval_ts("class E { constructor(m) { this.message = m; } } class T extends E {} const t = new T('hi'); [t.message, t instanceof E]").unwrap();
    assert_eq!(format!("{v:?}"), r#"Array([String("hi"), Bool(true)])"#);
}


// ── 0006: JSON.stringify as JavaScript has it; internal keys hidden ──────

#[test]
fn stringify_escapes_and_leaves_out_what_json_has_no_value_for() {
    let v = eval_ts(r#"JSON.stringify({ "a\"b": "line\none\ttab\u0001", f: () => 1, u: undefined, xs: [undefined, 1] })"#).unwrap();
    assert_eq!(v, Value::String(r#"{"a\"b":"line\none\ttab\u0001","xs":[null,1]}"#.into()));
    // It parses back.
    let v = eval_ts(r#"JSON.parse(JSON.stringify({ s: "a\nb" })).s"#).unwrap();
    assert_eq!(v, Value::String("a\nb".into()));
}

#[test]
fn instances_list_and_serialise_only_their_own_fields() {
    let v = eval_ts("class E { constructor(m) { this.message = m; } } class D extends E { constructor(m) { super(m); } } const d = new D('x'); [Object.keys(d).join(','), JSON.stringify(d)]").unwrap();
    assert_eq!(format!("{v:?}"), r#"Array([String("message"), String("{\"message\":\"x\"}")])"#);
}

// ── 0007: functions and classes declared inside functions ────────────────

#[test]
fn functions_declared_inside_functions_are_callable() {
    let v = eval_ts("function make() { function g(x) { return x * 2; } function h(x) { return g(x) + 1; } return h(3); } make()").unwrap();
    assert_eq!(v, Value::Int(7));
    let v = eval_ts("async function m() { function g() { return 5; } return g(); } await m()").unwrap();
    assert_eq!(v, Value::Int(5));
}

#[test]
fn classes_declared_inside_functions_keep_their_methods() {
    let v = eval_ts("function make() { class A { constructor(x) { this.x = x; } twice() { return this.x * 2; } } return new A(4).twice(); } make()").unwrap();
    assert_eq!(v, Value::Int(8));
}

#[test]
fn classes_inside_functions_have_parents_too() {
    let v = eval_ts("function make() { class A { constructor() { this.a = 1; } } class B extends A { constructor() { super(); this.b = 2; } } return new B(); } const o = make(); [o.a, o.b]").unwrap();
    assert_eq!(ints(&v), [1, 2]);
}

// ── 0008: arrays and objects are references ──────────────────────────────

fn int(code: &str) -> i64 {
    match eval_ts(code).unwrap() {
        Value::Int(n) => n,
        other => panic!("not an int: {other:?}"),
    }
}

fn text(code: &str) -> String {
    match eval_ts(code).unwrap() {
        Value::String(s) => s.to_string(),
        other => panic!("not a string: {other:?}"),
    }
}

/// Runs `code` with `limits` on a small stack, with no externals.
fn run_small(code: &str, limits: ResourceLimits) -> Result<Value, zapcode_core::ZapcodeError> {
    let code = code.to_string();
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || ZapcodeRun::new(code, vec![], vec![], limits)?.run_simple())
        .unwrap()
        .join()
        .expect("no panic, no abort")
}

fn roomy() -> ResourceLimits {
    ResourceLimits { max_allocations: 10_000_000, time_limit_ms: 20_000, ..ResourceLimits::default() }
}

#[test]
fn an_alias_sees_a_push() {
    assert_eq!(ints(&eval_ts("const a = []; const b = a; b.push(1); a").unwrap()), [1]);
}

#[test]
fn a_function_changes_the_array_it_is_given() {
    assert_eq!(ints(&eval_ts("function add(xs) { xs.push(1); } const a = []; add(a); add(a); a").unwrap()), [1, 1]);
}

#[test]
fn a_property_read_out_is_the_same_array() {
    assert_eq!(int("const o = { list: [] }; const l = o.list; l.push(1); o.list.length"), 1);
}

#[test]
fn an_alias_sees_a_property_set() {
    assert_eq!(int("const p = {}; const q = p; q.x = 1; p.x"), 1);
}

#[test]
fn a_loop_variable_changes_the_rows() {
    assert_eq!(
        text("const rows = [{ id: 1 }, { id: 2 }]; for (const r of rows) r.done = true; JSON.stringify(rows)"),
        r#"[{"id":1,"done":true},{"id":2,"done":true}]"#
    );
}

#[test]
fn a_function_changes_the_object_it_is_given() {
    assert_eq!(int("function mark(o) { o.n = (o.n || 0) + 1; o.tags.push('x'); } const o = { tags: [] }; mark(o); mark(o); o.n * 10 + o.tags.length"), 22);
}

#[test]
fn methods_change_this_through_any_alias() {
    let code = "class Box { constructor() { this.items = []; this.n = 0; } add(x) { this.items.push(x); this.n += 1; } } \
                const b = new Box(); const c = b; c.add(1); b.add(2); const all = [b]; for (const x of all) x.add(3); \
                b.n * 10 + c.items.length";
    assert_eq!(int(code), 33);
}

#[test]
fn sort_and_reverse_change_the_array_itself() {
    assert_eq!(ints(&eval_ts("const a = [3, 1, 2]; const b = a; b.sort(); a").unwrap()), [1, 2, 3]);
    assert_eq!(ints(&eval_ts("const a = [3, 1, 2]; const b = a; b.sort((x, y) => y - x); a").unwrap()), [3, 2, 1]);
    assert_eq!(ints(&eval_ts("const a = [1, 2, 3]; const b = a; b.reverse(); a").unwrap()), [3, 2, 1]);
    assert_eq!(int("const a = [2, 1]; (a.sort() === a && a.reverse() === a) ? 1 : 0"), 1);
}

#[test]
fn strict_equality_is_identity() {
    assert_eq!(
        ints(&eval_ts("const a = []; const b = a; const o = {}; [a === b, [] === [], o === o, {} === {}, [a].includes(a), [[]].includes([])].map(x => x ? 1 : 0)").unwrap()),
        [1, 0, 1, 0, 1, 0]
    );
}

#[test]
fn copies_are_new_containers() {
    let code = "const a = [1]; const o = { k: 1 }; \
                const copies = [[...a], a.slice(), a.map(x => x), a.filter(x => true), a.concat([]), Array.from(a)]; \
                for (const c of copies) c.push(9); \
                const oc = [{ ...o }, Object.assign({}, o), JSON.parse(JSON.stringify(o))]; \
                for (const c of oc) c.k = 9; \
                a.length * 10 + o.k";
    assert_eq!(int(code), 11);
}

#[test]
fn copies_share_their_elements() {
    assert_eq!(int("const rows = [{ id: 1 }]; rows.filter(r => r.id === 1)[0].done = 5; [...rows][0].done + rows.slice()[0].done"), 10);
}

#[test]
fn object_assign_changes_its_target() {
    assert_eq!(int("const t = { a: 1 }; const r = Object.assign(t, { b: 2 }); (r === t ? 100 : 0) + t.a + t.b"), 103);
}

#[test]
fn closures_see_the_arrays_they_captured() {
    assert_eq!(int("const xs = []; const add = (x) => xs.push(x); add(1); add(2); xs.length"), 2);
}

#[test]
fn an_object_returned_by_a_call_can_be_assigned_to() {
    assert_eq!(int("const o = {}; function f() { return o; } f().x = 4; f()['y'] = 5; o.x + o.y"), 9);
}

#[test]
fn aliasing_survives_a_suspension() {
    let (v, calls) = run_ext(
        "const a = []; const b = a; const o = { a, rows: [{ n: 0 }] }; const r = o.rows[0]; \
         b.push(ext(1)); a.push(ext(2)); r.n = ext(3); \
         [a.length, b.length, o.a.length, a === b ? 1 : 0, o.a === a ? 1 : 0, o.rows[0].n]",
    );
    assert_eq!((ints(&v), calls), (vec![2, 2, 2, 1, 1, 30], 3));
}

#[test]
fn methods_on_an_alias_survive_a_suspension() {
    let (v, _) = run_ext("class C { constructor() { this.n = 0; } inc() { this.n += ext(1); } } const c = new C(); const d = c; d.inc(); c.inc(); c.n");
    assert_eq!(v, Value::Int(20));
}

#[test]
fn a_cycle_survives_a_suspension() {
    let (v, calls) = run_ext(
        "const a = [1]; a.push(a); const o = { n: 1 }; o.self = o; const k = ext(1); \
         [a.length, a[1] === a ? 1 : 0, o.self.self === o ? 1 : 0, a[1][1][1][0] + k]",
    );
    assert_eq!((ints(&v), calls), (vec![2, 1, 1, 11], 1));
}

#[test]
fn a_cycle_prints_and_stringifies_without_hanging() {
    assert_eq!(text("const a = [1]; a.push(a); String(a) + '|' + a.join('-')"), "1,|1-1,");
    assert_eq!(text("const o = {}; o.self = o; '' + o"), "[object Object]");
    let e = text("const o = {}; o.self = o; let r = ''; try { JSON.stringify(o); } catch (e) { r = e; } r");
    assert!(e.contains("circular"), "{e}");
    let (_, out) = zapcode_core::vm::eval_ts_with_output("const a = [1]; a.push([a]); console.log(a); 0").unwrap();
    assert_eq!(out, "1,\n");
}

#[test]
fn a_tree_with_parent_links_keeps_working() {
    let code = "const root = { name: 'r', children: [] }; \
                for (const n of ['a', 'b', 'c']) { const c = { name: n, parent: root, children: [] }; root.children.push(c); c.children.push({ parent: c }); } \
                const leaf = root.children[2].children[0]; \
                [leaf.parent.parent.children.length, root.children.map(c => c.parent === root ? 1 : 0).reduce((x, y) => x + y, 0)]";
    assert_eq!(ints(&eval_ts(code).unwrap()), [3, 3]);
}

#[test]
fn a_cycle_handed_to_the_host_is_a_clean_error() {
    let e = eval_ts("const a = []; a.push(a); a").unwrap_err();
    assert!(matches!(e, zapcode_core::ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn a_cycle_formats_in_rust_without_hanging() {
    let a = zapcode_core::value::ArrayRef::default();
    a.push(Value::Int(1));
    a.push(Value::Array(a.clone()));
    let v = Value::Array(a.clone());
    assert_eq!(format!("{v:?}"), "Array([Int(1), Array([Circular])])");
    assert_eq!(v.to_js_string(), "1,");
    assert!(zapcode_core::value::retained_size([&v], &|| true).is_some());
    assert!(!v.exceeds_depth(3));
    assert_eq!(v, v.clone());
    a.take(); // break the cycle
}

#[test]
fn a_shared_dag_is_measured_by_its_size_not_its_expansion() {
    // 3 * 2^40 elements written out; 41 arrays in memory.
    let code = "let a = [1, 2, 3]; for (let i = 0; i < 40; i++) { a = [a, a]; } let n = 0; let x = a; while (Array.isArray(x)) { x = x[1]; n++; } n";
    let limits = ResourceLimits { memory_limit_bytes: 1 << 20, ..ResourceLimits::default() };
    assert_eq!(run_small(code, limits).unwrap(), Value::Int(41));
}

#[test]
fn a_shared_dag_cannot_be_written_out_whole() {
    let dag = "let a = ['x']; for (let i = 0; i < 40; i++) { a = [a, a]; } ";
    let limits = ResourceLimits { memory_limit_bytes: 1 << 20, ..ResourceLimits::default() };
    for tail in ["JSON.stringify(a).length", "String(a).length"] {
        let e = run_small(&format!("{dag}{tail}"), limits.clone()).unwrap_err();
        assert!(matches!(e, zapcode_core::ZapcodeError::AllocationLimitExceeded | zapcode_core::ZapcodeError::MemoryLimitExceeded(_)), "{tail}: {e}");
    }
    // Nor handed to the host, which would write it out.
    let e = run_small(&format!("{dag}a"), limits).unwrap_err();
    assert!(matches!(e, zapcode_core::ZapcodeError::MemoryLimitExceeded(_)), "{e}");
}

#[test]
fn sharing_one_array_many_times_is_charged_once() {
    let code = "const s = []; for (let i = 0; i < 1000; i++) s.push(i); const rows = []; for (let i = 0; i < 2000; i++) rows.push({ s }); rows.length";
    // Written out, it is two million slots (over 100 MB).
    let limits = ResourceLimits { memory_limit_bytes: 4 << 20, ..roomy() };
    assert_eq!(run_small(code, limits).unwrap(), Value::Int(2000));
}

#[test]
fn a_long_chain_made_by_mutation_is_dropped_and_refused_safely() {
    let chain = "const head = {}; let cur = head; for (let i = 0; i < 100000; i++) { const n = {}; cur.next = n; cur = n; } ";
    assert_eq!(run_small(&format!("{chain}1"), roomy()).unwrap(), Value::Int(1));
    let e = run_small(&format!("{chain}head"), roomy()).unwrap_err();
    assert!(matches!(e, zapcode_core::ZapcodeError::NestingLimitExceeded(_)), "{e}");
    let e = run_small(&format!("{chain}JSON.stringify(head)"), roomy()).unwrap_err();
    assert!(matches!(e, zapcode_core::ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn a_long_chain_snapshots_without_recursing() {
    let code = "const head = {}; let cur = head; for (let i = 0; i < 50000; i++) { const n = {}; cur.next = n; cur = n; } \
                const k = ext(1); let len = 0; let x = head; while (x.next) { x = x.next; len++; } len + k";
    let code = code.to_string();
    let v = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            let runner = ZapcodeRun::new(code, vec![], vec!["ext".into()], roomy()).unwrap();
            match runner.start(vec![]).unwrap() {
                VmState::Suspended { snapshot, .. } => {
                    let snapshot = ZapcodeSnapshot::load(&snapshot.dump().unwrap()).unwrap();
                    match snapshot.resume(Value::Int(10)).unwrap() {
                        VmState::Complete(v) => v,
                        other => panic!("{other:?}"),
                    }
                }
                other => panic!("{other:?}"),
            }
        })
        .unwrap()
        .join()
        .expect("no overflow");
    assert_eq!(v, Value::Int(50010));
}

#[test]
fn cycles_left_behind_are_freed_and_host_values_kept() {
    let h = zapcode_core::value::ArrayRef::default();
    let cfg = zapcode_core::value::ObjectRef::default();
    let code = "const c = { h, cfg }; c.self = c; cfg.list = [1, 2]; cfg.me = cfg; 0";
    let runner = ZapcodeRun::new(code.into(), vec!["h".into(), "cfg".into()], vec![], ResourceLimits::default()).unwrap();
    runner.run(vec![("h".into(), Value::Array(h.clone())), ("cfg".into(), Value::Object(cfg.clone()))]).unwrap();
    // The cycle through `c` was emptied, so it no longer holds `h`.
    assert_eq!(h.references(), 1);
    // What the script put into the host's own object stays.
    match cfg.get("list") {
        Some(Value::Array(l)) => assert_eq!(l.len(), 2),
        other => panic!("{other:?}"),
    }
    cfg.take(); // break the host's cycle
}

// ── 0009: closures capture variables; scripts' bindings shadow built-ins ──

#[test]
fn a_closure_assigns_the_variable_it_captured() {
    assert_eq!(int("let n = 0; const inc = () => { n += 1; }; inc(); inc(); n"), 2);
    assert_eq!(int("let x = 1; const f = () => x; x = 5; f()"), 5);
}

#[test]
fn counters_keep_their_own_count() {
    assert_eq!(int("function counter() { let c = 0; return () => ++c; } const f = counter(); f(); f()"), 2);
    let v = eval_ts("function counter() { let c = 0; return () => ++c; } const a = counter(); const b = counter(); a(); a(); b(); [a(), b()]").unwrap();
    assert_eq!(ints(&v), [3, 2]);
}

#[test]
fn closures_in_a_loop_each_see_their_iteration() {
    let v = eval_ts("const fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); fs.map(f => f())").unwrap();
    assert_eq!(ints(&v), [0, 1, 2]);
    let v = eval_ts("const fs = []; for (const x of [4, 5, 6]) { fs.push(() => x); } fs.map(f => f())").unwrap();
    assert_eq!(ints(&v), [4, 5, 6]);
    let v = eval_ts("const fs = []; let i = 0; while (i < 3) { const j = i * 2; fs.push(() => j); i++; } fs.map(f => f())").unwrap();
    assert_eq!(ints(&v), [0, 2, 4]);
    // A `var`, and a `let` outside the loop, is one variable for all.
    let v = eval_ts("const fs = []; let k = 0; for (; k < 3; k++) fs.push(() => k); fs.map(f => f())").unwrap();
    assert_eq!(ints(&v), [3, 3, 3]);
}

#[test]
fn nested_closures_share_through_every_level() {
    let v = eval_ts("function outer() { let n = 1; function mid() { return () => { n *= 10; return n; }; } const f = mid(); f(); return [n, f()]; } outer()").unwrap();
    assert_eq!(ints(&v), [10, 100]);
}

#[test]
fn globals_are_read_live_not_copied() {
    assert_eq!(int("function setG() { g = 3; } const read = () => g; setG(); read()"), 3);
    let runner = ZapcodeRun::new("const f = () => limit * 2; f()".into(), vec!["limit".into()], vec![], ResourceLimits::default()).unwrap();
    match runner.run(vec![("limit".into(), Value::Int(21))]).unwrap().state {
        VmState::Complete(v) => assert_eq!(v, Value::Int(42)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn functions_are_hoisted_and_call_each_other() {
    assert_eq!(int("const r = twice(4); function twice(x) { return add(x, x); } function add(a, b) { return a + b; } r"), 8);
    assert_eq!(int("function even(n) { return n === 0 ? 1 : odd(n - 1); } function odd(n) { return n === 0 ? 0 : even(n - 1); } even(10)"), 1);
    assert_eq!(int("function fact(n) { return n <= 1 ? 1 : n * fact(n - 1); } fact(5)"), 120);
}

#[test]
fn a_closure_shares_its_variable_across_a_suspension() {
    // Made before the suspension, called after it: still the same `n`.
    let (v, calls) = run_ext("let n = 0; const inc = () => { n += 1; return n; }; inc(); const a = ext(1); inc(); [n, a, inc()]");
    assert_eq!((ints(&v), calls), (vec![2, 10, 3], 1));
    // ... and with the frame of the function that declared it.
    let (v, _) = run_ext("function mk() { let c = 0; const f = () => ++c; f(); ext(1); f(); return [f(), c]; } mk()");
    assert_eq!(ints(&v), [3, 3]);
    // Two closures of one variable stay one variable.
    let (v, _) = run_ext("function pair() { let x = 0; return [() => ++x, () => x]; } const [inc, get] = pair(); inc(); ext(2); inc(); [get(), ext(3)]");
    assert_eq!(ints(&v), [2, 30]);
}

#[test]
fn a_closure_in_the_variable_it_captures_is_fine() {
    assert_eq!(int("const o = {}; o.f = () => o; let g = () => g; (o.f() === o && typeof g()().length === 'number') ? 1 : 0"), 1);
    let (v, _) = run_ext("const o = { n: 1 }; o.f = () => o.n; let g = (n) => n > 0 ? g(n - 1) + 1 : 0; ext(1); o.n = 7; [o.f(), g(3)]");
    assert_eq!(ints(&v), [7, 3]);
}

#[test]
fn captured_values_count_towards_the_memory_limit() {
    let limits = ResourceLimits { memory_limit_bytes: 2 * 1024 * 1024, ..ResourceLimits::default() };
    let e = run_small("const keep = []; for (let i = 0; i < 20; i++) { const big = 'x'.repeat(500000) + i; keep.push(() => big); } keep.length", limits).unwrap_err();
    assert!(matches!(e, zapcode_core::ZapcodeError::MemoryLimitExceeded(_)), "{e}");
}

#[test]
fn a_prelude_of_many_objects_of_arrows_is_cheap() {
    // Each object's arrows call the one before's: made once, they capture
    // only what they use.
    let mut code = String::from("const m0 = { f: (a) => a + 1, g: (a) => a * 2 };\n");
    for i in 1..40 {
        code += &format!("const m{i} = {{ f: (a) => m{}.f(a) + 1, g: (a) => m{}.g(a), h: () => m{i}.f(0) }};\n", i - 1, i - 1);
    }
    code += "[m39.f(0), m39.g(3), m39.h()]";
    let limits = ResourceLimits { time_limit_ms: 200, ..ResourceLimits::default() };
    let started = std::time::Instant::now();
    let v = run_small(&code, limits).unwrap();
    assert_eq!(ints(&v), [40, 6, 40]);
    assert!(started.elapsed() < std::time::Duration::from_millis(100), "{:?}", started.elapsed());
}

#[test]
fn a_scripts_own_globals_shadow_the_built_ins_inside_functions() {
    let code = r#"
        const out = [];
        const console = { log: (x) => out.push("log " + x) };
        const JSON = { stringify: (x) => "J" };
        const Math = { max: (a, b) => -1 };
        const Object = { keys: (o) => ["k"] };
        const Array = { isArray: (x) => "no" };
        const Promise = { all: (xs) => "P" };
        function f() { console.log(1); return [JSON.stringify({}), Math.max(1, 2), Object.keys({})[0], Array.isArray([]), Promise.all([])]; }
        const g = () => { console.log(2); return f(); };
        const r = g();
        console.log(3);
        out.concat(r).join(",")
    "#;
    assert_eq!(text(code), "log 2,log 1,log 3,J,-1,k,no,P");
    // The built-ins still work where nothing shadows them.
    assert_eq!(text("function f() { return JSON.stringify({ a: Math.max(1, 2) }); } f()"), r#"{"a":2}"#);
    // ... and a property no built-in has is undefined, not a method.
    assert_eq!(text("const o = {}; Math.floor(1.5); typeof o.nope"), "undefined");
}

#[test]
fn a_scripts_own_error_class_is_usable() {
    let code = r#"
        class Error { constructor(message) { this.name = "Error"; this.message = message; } }
        class ToolError extends Error { constructor(message) { super(message); this.name = "ToolError"; } }
        function fail() { throw new ToolError("boom"); }
        const check = () => { try { fail(); } catch (e) { return [e instanceof Error, e instanceof ToolError, e.message].join(","); } };
        check() + "," + (new Error("x")).message
    "#;
    assert_eq!(text(code), "true,true,boom,x");
}

#[test]
fn a_long_loop_does_not_hit_the_allocation_cap() {
    assert_eq!(int("let s = 0; for (let i = 0; i < 200000; i++) s += i; s"), 19999900000);
    assert_eq!(int("let n = 0; const xs = [1, 2, 3]; for (let i = 0; i < 100000; i++) { n += xs[i % 3]; } n"), 199999);
}

#[test]
fn for_of_destructures() {
    assert_eq!(text("const o = { a: 1, b: 2 }; let s = ''; for (const [k, v] of Object.entries(o)) { s += k + v; } s"), "a1b2");
    assert_eq!(text("let s = ''; for (const { a, b } of [{ a: 1, b: 2 }, { a: 3, b: 4 }]) { s += a + '-' + b + ';'; } s"), "1-2;3-4;");
    assert_eq!(text("let s = ''; for (let [i, x] of ['p', 'q'].entries()) { s += i + x; } s"), "0p1q");
    assert_eq!(text("let s = ''; for (const { a, b = 9 } of [{ a: 1 }]) { s += a + ',' + b; } s"), "1,9");
    assert_eq!(text("let s = ''; for (const [a, [b, c]] of [[1, [2, 3]]]) { s += [a, b, c].join(''); } s"), "123");
    assert_eq!(int("let n = 0; for (const [h, ...t] of [[1, 2, 3]]) { n = h * 100 + t.length; } n"), 102);
    // Each iteration's binding is its own.
    let v = eval_ts("const fs = []; for (const [k, v] of Object.entries({ a: 1, b: 2 })) fs.push(() => v); fs.map(f => f())").unwrap();
    assert_eq!(ints(&v), [1, 2]);
    // Declarations and parameters take defaults and nest.
    assert_eq!(int("function f(a = 1, { b, c = 3 } = {}, [d] = [4]) { return a + (b || 0) + c + d; } f() * 100 + f(10, { b: 20 }, [30])"), 863);
    assert_eq!(text("const { a = 5, b } = { b: 2 }; const [x, [y]] = [1, [2]]; '' + a + b + x + y"), "5212");
    assert_eq!(ints(&eval_ts("[[1, 2].keys(), [3].values()].flat()").unwrap()), [0, 1, 3]);
}

#[test]
fn null_and_undefined_elements_are_empty_strings() {
    assert_eq!(text("String([null, undefined, 1])"), ",,1");
    assert_eq!(text("[null].join()"), "");
    assert_eq!(text("[1, null, 2].join('-')"), "1--2");
    assert_eq!(text("`${[undefined, 'a']}`"), ",a");
    // A template of one expression is a string too.
    assert_eq!(text("const n = 12; `${n}`"), "12");
}
