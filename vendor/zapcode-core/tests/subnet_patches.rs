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
fn errors_of_the_vm_are_caught_as_error_objects() {
    // (0017: they were their text before.)
    let v = eval_ts("let r; try { null.x; } catch (e) { r = typeof e + ' ' + (e instanceof TypeError) + ' ' + e.message; } r").unwrap();
    assert_eq!(v, Value::String("object true Cannot read properties of null (reading 'x')".into()));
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
    let e = text("const o = {}; o.self = o; let r = ''; try { JSON.stringify(o); } catch (e) { r = e.message; } r");
    assert!(e.contains("circular"), "{e}");
    let (_, out) = zapcode_core::vm::eval_ts_with_output("const a = [1]; a.push([a]); console.log(a); 0").unwrap();
    // (0025: as node's `util.inspect` shows it; it was `String(a)`.)
    assert_eq!(out, "<ref *1> [ 1, [ [Circular *1] ] ]\n");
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
    // (0028: assigning a name declared nowhere is strict mode's
    // `ReferenceError`; `g` is made a global first.)
    assert_eq!(int("globalThis.g = 0; function setG() { g = 3; } const read = () => g; setG(); read()"), 3);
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
    // The default allocation cap, but time to spare: an unoptimised build on a
    // busy machine takes seconds over these loops, and time isn't what's tested.
    let run = |code: &str| -> Value {
        let limits = ResourceLimits { time_limit_ms: 60_000, ..ResourceLimits::default() };
        match ZapcodeRun::new(code.to_string(), vec![], vec![], limits).unwrap().run(vec![]).unwrap().state {
            VmState::Complete(v) => v,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(run("let s = 0; for (let i = 0; i < 200000; i++) s += i; s"), Value::Int(19999900000));
    assert_eq!(run("let n = 0; const xs = [1, 2, 3]; for (let i = 0; i < 100000; i++) { n += xs[i % 3]; } n"), Value::Int(199999));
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
    // (0016: iterators, which spread.)
    assert_eq!(ints(&eval_ts("[...[1, 2].keys(), ...[3].values()]").unwrap()), [0, 1, 3]);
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

// ── 0010: block scoping, Set and Map, spread arguments, nested patterns ──

#[test]
fn let_and_const_are_scoped_to_their_block() {
    assert_eq!(int("const x = 1; { const x = 2; } x"), 1);
    assert_eq!(int("let a = 1; if (true) { let a = 2; a += 1; } a"), 1);
    assert_eq!(text("let s = ''; const v = 'o'; { const v = 'a'; { const v = 'b'; s += v; } s += v; } s + v"), "bao");
    assert_eq!(int("let n = 10; for (let i = 0; i < 3; i++) { let n = i; } n"), 10);
    assert_eq!(int("let n = 1; let i = 0; while (i < 2) { const n = 5; i++; } n"), 1);
    assert_eq!(int("const k = 3; let r = 0; switch (k) { case 3: { const k = 30; r = k; } } r + k"), 33);
    assert_eq!(int("const k = 3; let r = 0; switch (k) { case 3: const k2 = k * 2; r = k2; break; default: r = -1; } r"), 6);
    assert_eq!(int("const e = 1; let r = 0; try { const e = 2; throw 3; } catch (e) { const z = e; r = z; } r * 10 + e"), 31);
    assert_eq!(int("let e = 7; try { let e = 8; } finally { let e = 9; } e"), 7);
    assert_eq!(int("class A { v() { return 1; } } { class A { v() { return 2; } } } new A().v()"), 1);
    // Inside functions too, and a closure in a block sees that block's binding.
    assert_eq!(int("function f() { let x = 1; let g; { let x = 2; g = () => x; } return x * 10 + g(); } f()"), 12);
    // A name declared only in a block is not seen after it.
    assert_eq!(text("{ const hidden = 1; } typeof hidden"), "undefined");
    // `var` is the function's.
    assert_eq!(int("function f() { { var v = 4; } return v; } f()"), 4);
    assert_eq!(int("function f() { for (var x of [1, 2]) {} for (const y of [3]) {} return x + (typeof y === 'undefined' ? 10 : 0); } f()"), 12);
}

#[test]
fn function_declarations_in_blocks_are_the_functions() {
    // Hoisted to the top of their block (and, since 0013, the block's only).
    assert_eq!(text("let r; { r = g(); function g() { return 5; } } r + typeof g"), "5undefined");
    // And they see the block's bindings.
    assert_eq!(int("let h; { const k = 6; function f() { return k; } h = f; } h()"), 6);
}

#[test]
fn closures_in_loops_keep_their_block_bindings() {
    let v = eval_ts("const fs = []; for (let i = 0; i < 3; i++) { const j = i * 2; { const k = j + 1; fs.push(() => i * 100 + j * 10 + k); } } fs.map(f => f())").unwrap();
    assert_eq!(ints(&v), [1, 123, 245]);
    let v = eval_ts("const fs = []; let i = 0; while (i < 3) { let j = i; fs.push(() => j); i++; } fs.map(f => f())").unwrap();
    assert_eq!(ints(&v), [0, 1, 2]);
    let v = eval_ts("const fs = []; for (const x of [1, 2]) { if (x) { const y = x * 3; fs.push(() => y); } } fs.map(f => f())").unwrap();
    assert_eq!(ints(&v), [3, 6]);
}

#[test]
fn a_block_binding_survives_a_suspension() {
    let (v, calls) = run_ext(
        "const x = 1; let f; { const x = 2; const y = ext(x); f = () => x + y; } \
         for (let i = 0; i < 2; i++) { const x = 100 + i; ext(0); f = ((g) => () => g() + x)(f); } [x, f()]",
    );
    assert_eq!((ints(&v), calls), (vec![1, 22 + 100 + 101], 3));
}

#[test]
fn sets_and_maps() {
    assert_eq!(int("const s = new Set(); s.add(1).add(2).add(1); s.size"), 2);
    assert_eq!(ints(&eval_ts("[...new Set([3, 1, 3, 2, 1])]").unwrap()), [3, 1, 2]);
    assert_eq!(text("const s = new Set(['a', 'b']); [s.has('a'), s.has('z'), s.delete('a'), s.delete('a'), s.size].join()"), "true,false,true,false,1");
    assert_eq!(int("const s = new Set([1, 2]); s.clear(); s.size"), 0);
    let v = eval_ts("const m = new Map([['a', 1], ['b', 2]]); m.set('c', 3).set('a', 10); [m.get('a'), m.get('b'), m.get('c'), m.size, m.has('b') ? 1 : 0]").unwrap();
    assert_eq!(ints(&v), [10, 2, 3, 3, 1]);
    assert_eq!(text("const m = new Map(); m.set('k', 1); [m.get('nope'), m.delete('k'), m.size].join()"), ",true,0");
    // Insertion order, kept by a re-set; a deleted and re-added key goes last.
    assert_eq!(text("const m = new Map([['x', 1], ['y', 2], ['z', 3]]); m.set('x', 9); m.delete('y'); m.set('y', 4); [...m.keys()].join() + '|' + [...m.values()].join()"), "x,z,y|9,3,4");
    assert_eq!(text("let s = ''; for (const [k, v] of new Map([['a', 1], ['b', 2]])) { s += k + v; } s"), "a1b2");
    assert_eq!(text("let s = ''; for (const v of new Set(['p', 'q'])) { s += v; } s"), "pq");
    assert_eq!(text("let s = ''; new Map([['a', 1]]).forEach((v, k, m) => { s += k + v + m.size; }); new Set([7]).forEach((v, k) => { s += v + k; }); s"), "a1114");
    assert_eq!(text("JSON.stringify([...new Map([['a', 1]]).entries(), ...new Set([2]).entries()])"), "[[\"a\",1],[2,2]]");
    assert_eq!(ints(&eval_ts("Array.from(new Set([5, 6]))").unwrap()), [5, 6]);
    assert_eq!(text("JSON.stringify(Array.from(new Map([[1, 'x']])))"), "[[1,\"x\"]]");
    assert_eq!(text("JSON.stringify(new Set([1])) + JSON.stringify({ m: new Map([['a', 1]]) })"), "{}{\"m\":{}}");
    assert_eq!(text("const s = new Set(); const m = new Map(); [s instanceof Set, s instanceof Map, m instanceof Map, [] instanceof Array, ({}) instanceof Set].join()"), "true,false,true,true,false");
    assert_eq!(text("String(new Set()) + typeof new Map()"), "[object Set]object");
    // A Set from a string, a Map from a Map.
    assert_eq!(int("new Set('hello').size"), 4);
    assert_eq!(int("const a = new Map([['k', 1]]); const b = new Map(a); b.set('k', 2); a.get('k') * 10 + b.get('k')"), 12);
}

#[test]
fn set_and_map_keys_are_same_value_zero() {
    assert_eq!(int("const s = new Set([1, 1.0, NaN, NaN, 0, -0, '1']); s.size"), 4);
    assert_eq!(text("const m = new Map(); m.set(NaN, 'n'); m.set(-0, 'z'); [m.get(NaN), m.get(0), m.has(+0)].join()"), "n,z,true");
    // Arrays and objects by identity.
    assert_eq!(text("const a = [1]; const o = {}; const s = new Set([a, [1], o, {}]); [s.size, s.has(a), s.has([1]), s.has(o)].join()"), "4,true,false,true");
    assert_eq!(int("const k = { id: 1 }; const m = new Map([[k, 5]]); k.id = 2; m.get(k)"), 5);
    assert_eq!(text("const s = new Set([null, undefined, null, true, false, true]); s.size + ':' + s.has(undefined)"), "4:true");
}

#[test]
fn sets_and_maps_are_references() {
    assert_eq!(int("const s = new Set(); const t = s; t.add(1); function f(x) { x.add(2); } f(s); s.size"), 2);
    assert_eq!(text("const m = new Map(); const o = { m }; o.m.set('a', 1); [m.get('a'), o.m === m, new Map() === new Map()].join()"), "1,true,false");
}

#[test]
fn a_set_and_a_map_survive_a_suspension_with_their_sharing() {
    let (v, calls) = run_ext(
        "const arr = [1]; const s = new Set([arr, 'x']); const m = new Map([[arr, s], ['self', null]]); m.set('self', m); \
         const o = { s, m }; const k = ext(2); s.add(k); \
         [s.size, m.get(arr) === s ? 1 : 0, o.s === s ? 1 : 0, s.has(arr) ? 1 : 0, m.has(arr) ? 1 : 0, m.get('self') === m ? 1 : 0, s.has(20) ? 1 : 0, s instanceof Set ? 1 : 0]",
    );
    assert_eq!((ints(&v), calls), (vec![3, 1, 1, 1, 1, 1, 1, 1], 1));
    // Iteration order and NaN keys come back too.
    let (v, _) = run_ext("const m = new Map([['b', 1], [NaN, 2], ['a', 3]]); ext(1); [...m.values(), m.get(NaN)]");
    assert_eq!(ints(&v), [1, 2, 3, 2]);
}

#[test]
fn a_set_containing_itself_does_not_hang() {
    assert_eq!(text("const s = new Set(); s.add(s); s.add(1); String(s) + s.size + s.has(s)"), "[object Set]2true");
    let (_, out) = zapcode_core::vm::eval_ts_with_output("const s = new Set(); s.add(s); const m = new Map(); m.set(m, m); console.log(s, m, [s]); 0").unwrap();
    // (0025: as node's `util.inspect` shows them.)
    assert_eq!(out, "<ref *1> Set(1) { [Circular *1] } <ref *1> Map(1) { [Circular *1] => [Circular *1] } [ <ref *1> Set(1) { [Circular *1] } ]\n");
    assert_eq!(text("const s = new Set(); s.add(s); JSON.stringify([s])"), "[{}]");
    // Accounting and depth walks see it once.
    let limits = ResourceLimits { memory_limit_bytes: 4 * 1024 * 1024, ..ResourceLimits::default() };
    let v = run_small("const s = new Set(); s.add(s); const m = new Map(); m.set(m, s); s.add(m); for (let i = 0; i < 2000; i++) { const t = new Set([s, m]); t.add(t); } s.size", limits).unwrap();
    assert_eq!(v, Value::Int(2));
    // Handed to the host: an error, not a hang.
    let e = eval_ts("const s = new Set(); s.add(s); s").unwrap_err();
    assert!(matches!(e, zapcode_core::ZapcodeError::NestingLimitExceeded(_)), "{e}");
    // Rust's Debug stops at it too.
    let v = eval_ts("const s = new Set(); s.add(1); [s]").unwrap();
    assert!(format!("{v:?}").contains("Set{Int(1)}"), "{v:?}");
}

#[test]
fn a_set_counts_towards_the_memory_limit() {
    let limits = ResourceLimits { memory_limit_bytes: 2 * 1024 * 1024, ..ResourceLimits::default() };
    let e = run_small("const s = new Set(); for (let i = 0; i < 20; i++) { s.add('x'.repeat(500000) + i); } s.size", limits).unwrap_err();
    assert!(matches!(e, zapcode_core::ZapcodeError::MemoryLimitExceeded(_)), "{e}");
    // A big set is built in linear time (adding does not re-measure it).
    let limits = ResourceLimits { memory_limit_bytes: 256 * 1024 * 1024, ..roomy() };
    assert_eq!(run_small("const s = new Set(); for (let i = 0; i < 100000; i++) { s.add(i); } s.size", limits).unwrap(), Value::Int(100000));
}

#[test]
fn spread_in_call_arguments() {
    assert_eq!(int("function f(a, b, c) { return a * 100 + b * 10 + c; } const xs = [1, 2, 3]; f(...xs)"), 123);
    assert_eq!(text("const xs = [4, 9, 2]; `${Math.max(...xs)},${Math.min(...xs)},${Math.max(1, ...xs, 20)}`"), "9,2,20");
    assert_eq!(ints(&eval_ts("const xs = [1]; const ys = [2, 3]; xs.push(...ys); xs.push(...[]); xs").unwrap()), [1, 2, 3]);
    assert_eq!(text("function f(a, b, c, d) { return [a, b, c, d].join(''); } const xs = [2, 3]; f(1, ...xs, 4)"), "1234");
    assert_eq!(int("class P { constructor(x, y) { this.s = x + y; } } const args = [3, 4]; new P(...args).s"), 7);
    assert_eq!(int("function f(...r) { return r.length; } f(...new Set([1, 2, 2]), ...'ab')"), 4);
    assert_eq!(int("class A { constructor(a, b) { this.v = a * b; } } class B extends A { constructor(...xs) { super(...xs); } } new B(6, 7).v"), 42);
    assert_eq!(text("const o = { f(a, b) { return a + b; } }; o.f(...['x', 'y'])"), "xy");
    // (0022: as JavaScript words it; it said "not iterable" before.)
    let e = eval_ts("function f() {} f(...5)").unwrap_err().to_string();
    assert!(e.contains("Spread syntax requires ...iterable[Symbol.iterator] to be a function"), "{e}");
    // Into an external call, and across its suspension.
    let (v, calls) = run_ext("const xs = [4]; const r = ext(...xs); [r, Math.max(...xs, ext(...[1])) | 0]");
    assert_eq!((ints(&v), calls), (vec![40, 10], 2));
}

#[test]
fn nested_object_patterns_and_object_rest() {
    assert_eq!(int("const o = { a: { b: 2 }, c: [3] }; const { a: { b }, c: [d] } = o; b * 10 + d"), 23);
    assert_eq!(text("const { a, ...rest } = { a: 1, b: 2, c: 3 }; a + JSON.stringify(rest)"), "1{\"b\":2,\"c\":3}");
    assert_eq!(text("const { x: { y = 5, ...more } = {}, z = 'z' } = { x: { w: 1 } }; y + JSON.stringify(more) + z"), "5{\"w\":1}z");
    // Parameters, for-of heads, defaults.
    assert_eq!(int("function f({ p: { q }, r: [s = 4] = [] }) { return q * 10 + s; } f({ p: { q: 3 } })"), 34);
    assert_eq!(text("const f = ({ id, ...others }) => id + Object.keys(others).join(''); f({ id: 'i', j: 1, k: 2 })"), "ijk");
    assert_eq!(text("let s = ''; for (const { n, m: { v } } of [{ n: 'a', m: { v: 1 } }, { n: 'b', m: { v: 2 } }]) { s += n + v; } s"), "a1b2");
    assert_eq!(text("let s = ''; for (const [k, { x, ...r }] of Object.entries({ p: { x: 1, y: 2 } })) { s += k + x + JSON.stringify(r); } s"), "p1{\"y\":2}");
    assert_eq!(int("const [a = 1, [b = 2] = []] = []; a * 10 + b"), 12);
    // A rest of an instance leaves the VM's own keys out.
    assert_eq!(text("class K { constructor() { this.a = 1; this.b = 2; } } const { a, ...r } = new K(); JSON.stringify(r)"), "{\"b\":2}");
}

#[test]
fn object_from_entries() {
    assert_eq!(text("JSON.stringify(Object.fromEntries([['a', 1], ['b', [2]]]))"), "{\"a\":1,\"b\":[2]}");
    // (0024: an array index key comes first, as in JavaScript.)
    assert_eq!(text("JSON.stringify(Object.fromEntries(new Map([['x', 1], [2, 'y']])))"), "{\"2\":\"y\",\"x\":1}");
    assert_eq!(text("const o = { a: 1, b: 2 }; JSON.stringify(Object.fromEntries(Object.entries(o).map(([k, v]) => [k, v * 10])))"), "{\"a\":10,\"b\":20}");
}

#[test]
fn array_from_maps() {
    assert_eq!(ints(&eval_ts("Array.from([1, 2, 3], (x, i) => x * 10 + i)").unwrap()), [10, 21, 32]);
    assert_eq!(ints(&eval_ts("Array.from(new Set([1, 2]), x => x * 2)").unwrap()), [2, 4]);
    assert_eq!(text("Array.from('ab', c => c + c).join()"), "aa,bb");
    assert_eq!(ints(&eval_ts("Array.from({ length: 3 }, (_, i) => i * 2)").unwrap()), [0, 2, 4]);
    let e = eval_ts("Array.from({ length: 1e12 })").unwrap_err();
    assert!(matches!(e, zapcode_core::ZapcodeError::MemoryLimitExceeded(_) | zapcode_core::ZapcodeError::AllocationLimitExceeded), "{e}");
}

// ── 0011: ?? leaves one value ────────────────────────────────────────────

#[test]
fn nullish_coalescing_inside_expressions() {
    let v = eval_ts("let b; let c = 2; [5, b ?? 9, c ?? 9, 1 + (b ?? 9), null ?? undefined ?? 3]").unwrap();
    assert_eq!(format!("{v:?}"), "Array([Int(5), Int(9), Int(2), Int(10), Int(3)])");
    let v = eval_ts("function f(a, b) { return a + (b ?? 10); } [f(1), f(1, 2)]").unwrap();
    assert_eq!(format!("{v:?}"), "Array([Int(11), Int(3)])");
}

// ── 0012: constructors survive a suspension ──────────────────────────────

fn text_ext(code: &str) -> String {
    match run_ext(code).0 {
        Value::String(s) => s.to_string(),
        other => panic!("not a string: {other:?}"),
    }
}

#[test]
fn a_method_called_in_a_constructor_keeps_the_instance() {
    // `re.test` (an arrow, then a method) on another object, suspending inside.
    for test in ["(p, s) => ext(p)", "function (p, s) { return ext(p); }"] {
        let code = format!(
            "const re = {{ k: 1, test: {test} }}; \
             class K {{ constructor() {{ this.v = re.test('a', 'a'); this.w = 2; }} m() {{ return 7; }} }} \
             const k = new K(); JSON.stringify([Object.keys(k), k.m(), k.v, k.w, k instanceof K, Object.keys(re)])"
        );
        assert_eq!(text_ext(&code), r#"[["v","w"],7,"a",2,true,["k","test"]]"#, "{test}");
    }
    // Without a suspension too.
    let v = eval_ts("const re = { test: (p) => p }; class K { constructor() { this.v = re.test('a'); } m() { return 7; } } const k = new K(); JSON.stringify([Object.keys(k), k.m(), k.v])").unwrap();
    assert_eq!(format!("{v:?}"), r#"String("[[\"v\"],7,\"a\"]")"#);
}

#[test]
fn a_function_constructor_keeps_the_instance() {
    let code = "const re = { test: (p) => ext(p) }; \
        function F(n) { this.n = n; this.v = re.test(n); } F.prototype.m = function () { return this.n + this.v; }; \
        const f = new F(4); JSON.stringify([Object.keys(f), f.m(), f.n, f.v])";
    assert_eq!(text_ext(code), r#"[["n","v"],44,4,40]"#);
}

#[test]
fn a_suspension_directly_in_a_constructor() {
    let code = "class K { constructor() { this.a = ext(1); this.b = ext(2); } sum() { return this.a + this.b; } } \
        const k = new K(); JSON.stringify([k.sum(), k.a, k.b, Object.keys(k)])";
    let (v, calls) = run_ext(code);
    assert_eq!((format!("{v:?}"), calls), (r#"String("[30,10,20,[\"a\",\"b\"]]")"#.to_string(), 2));
}

#[test]
fn a_suspension_in_a_super_chain() {
    let code = "const o = { get: (n) => ext(n) }; \
        class A { constructor(n) { this.a = o.get(n); } ma() { return 'a' + this.a; } } \
        class B extends A { constructor(n) { super(n); this.b = o.get(n + 1); } mb() { return 'b' + this.b; } } \
        class C extends B { constructor() { super(1); this.c = ext(3); } } \
        const c = new C(); JSON.stringify([c.ma(), c.mb(), c.c, c instanceof A, c instanceof C, Object.keys(c).sort()])";
    assert_eq!(text_ext(code), r#"["a10","b20",30,true,true,["a","b","c"]]"#);
}

#[test]
fn a_suspension_in_a_method_called_on_this_from_a_constructor() {
    let code = "const re = { test: (p) => ext(p) }; \
        class K { constructor() { this.n = 0; this.init(2); this.after = this.n; } \
          init(x) { this.n = re.test(x) + this.helper(); } helper() { return ext(1); } m() { return this.n; } } \
        const k = new K(); JSON.stringify([k.m(), k.after, Object.keys(k)])";
    assert_eq!(text_ext(code), r#"[30,30,["n","after"]]"#);
}

#[test]
fn new_inside_a_constructor_and_return_values() {
    // A `new` inside a constructor leaves the outer instance alone.
    let code = "class In { constructor() { this.x = ext(1); } } \
        class Out { constructor() { this.inner = new In(); this.y = ext(2); } } \
        const o = new Out(); JSON.stringify([o.inner.x, o.y, Object.keys(o)])";
    assert_eq!(text_ext(code), r#"[10,20,["inner","y"]]"#);
    // A method that returns nothing returns undefined, not its receiver;
    // a constructor returning a primitive still gives the instance, one
    // returning an object gives that object.
    let v = eval_ts("const o = { f() { this.z = 1; } }; class P { constructor() { this.p = 1; return 5; } } \
        class Q { constructor() { return { q: 1 }; } } JSON.stringify([o.f() === undefined, o.z, new P().p, new Q().q])").unwrap();
    assert_eq!(format!("{v:?}"), r#"String("[true,1,1,1]")"#);
}

// ── 0013: block-level functions are block-scoped ─────────────────────────

#[test]
fn a_block_function_is_hoisted_in_its_block() {
    // Callable before its declaration, and it sees the block's bindings.
    assert_eq!(int("let r = 0; { r = f(); const k = 4; function f() { return 1; } r += g(); function g() { return k * 10; } } r"), 41);
    assert_eq!(int("function outer() { if (true) { const k = 3; return twice(); function twice() { return k * 2; } } } outer()"), 6);
    // Recursion and mutual calls inside the block.
    assert_eq!(int("let r; { r = even(10); function even(n) { return n === 0 ? 1 : odd(n - 1); } function odd(n) { return n === 0 ? 0 : even(n - 1); } } r"), 1);
}

#[test]
fn a_block_function_is_gone_after_its_block() {
    let blocks = [
        "{ function f() { return 1; } }",
        "if (true) { function f() { return 1; } }",
        "if (false) {} else { function f() { return 1; } }",
        "for (let i = 0; i < 1; i++) { function f() { return 1; } }",
        "for (const x of [1]) { function f() { return x; } }",
        "let i = 0; while (i++ < 1) { function f() { return 1; } }",
        "try { function f() { return 1; } } catch (e) {}",
        "try { throw 1; } catch (e) { function f() { return 1; } }",
        "try {} finally { function f() { return 1; } }",
        "switch (1) { case 1: function f() { return 1; } }",
    ];
    for b in blocks {
        // Not defined after the block (at the top level and inside a function) ...
        assert_eq!(text(&format!("{b} typeof f")), "undefined", "{b}");
        let e = eval_ts(&format!("{b} f()")).unwrap_err();
        assert!(e.to_string().contains("not defined") || e.to_string().contains("not a function"), "{b}: {e}");
        assert_eq!(text(&format!("function h() {{ {b} return typeof f; }} h()")), "undefined", "{b}");
        // ... or the outer binding of the name again.
        assert_eq!(int(&format!("const f = () => 7; {b} f()")), 7, "{b}");
        assert_eq!(int(&format!("function f() {{ return 8; }} {b} f()")), 8, "{b}");
        assert_eq!(int(&format!("function h() {{ let f = () => 9; {b} return f(); }} h()")), 9, "{b}");
    }
    // Inside the block it is the block's, shadowing the outer one.
    assert_eq!(int("function f() { return 1; } let r = 0; { function f() { return 2; } r = f(); } r * 10 + f()"), 21);
}

#[test]
fn top_level_functions_stay_function_scoped_and_hoisted() {
    assert_eq!(int("const r = f(); function f() { return 5; } r"), 5);
    assert_eq!(int("function o() { const r = g(); if (true) { var v = g(); } function g() { return 2; } return r + v; } o()"), 4);
    // A block function's closure keeps its block's bindings, per iteration.
    assert_eq!(ints(&eval_ts("const fs = []; for (let i = 0; i < 3; i++) { function f() { return i; } fs.push(f); } fs.map(f => f())").unwrap()), [0, 1, 2]);
}

#[test]
fn a_block_function_survives_a_suspension() {
    let code = "let r = []; \
        for (const n of [1, 2]) { r.push(f(n)); const k = ext(n); r.push(f(k)); function f(x) { return x + ext(100); } } \
        if (true) { const m = ext(3); function g() { return m; } r.push(g()); } \
        r.push(typeof f, typeof g); JSON.stringify(r)";
    let (v, calls) = run_ext(code);
    assert_eq!(format!("{v:?}"), r#"String("[1001,1010,1002,1020,30,\"undefined\",\"undefined\"]")"#);
    assert_eq!(calls, 7);
}

// ── 0014: lexical this for arrows, methods on prototypes ─────────────────

#[test]
fn an_arrow_keeps_the_this_of_where_it_was_made() {
    // Taken off its instance and called bare.
    assert_eq!(int("class C { constructor() { this.n = 1; this.f = () => this.n; } } const g = new C().f; g()"), 1);
    // Made in a method, run by `.map`, stored and called later, nested.
    assert_eq!(ints(&eval_ts("class C { constructor() { this.k = 10; } m(xs) { return xs.map((x) => x + this.k); } } new C().m([1, 2])").unwrap()), [11, 12]);
    assert_eq!(
        ints(&eval_ts("class C { constructor() { this.k = 3; } make() { return () => this.k; } } const f = new C().make(); const o = { k: 99, f }; [f(), o.f(), (() => () => f())()()]").unwrap()),
        [3, 3, 3]
    );
    // It writes to that `this` too.
    assert_eq!(int("class K { constructor() { this.c = 0; this.inc = () => { this.c++; }; } } const k = new K(); const inc = k.inc; inc(); inc(); k.c"), 2);
    // Called as a method, an arrow does not get the object as `this`.
    assert_eq!(int("const o = { f: () => 1 }; o.f()"), 1);
    assert_eq!(text("const o = { n: 1, f: () => typeof this }; o.f()"), "undefined");
    // At the top level its `this` is undefined.
    assert_eq!(text("const f = () => this; typeof f()"), "undefined");
    // A plain function called bare no longer gets its caller's `this`.
    assert_eq!(text("class C { m() { function inner() { return typeof this; } return inner(); } } new C().m()"), "undefined");
    assert_eq!(text("const o = { f() { return [1].map(function () { return typeof this; })[0]; } }; o.f()"), "undefined");
    // An arrow is not a constructor.
    assert!(eval_ts("const A = () => 1; new A()").unwrap_err().to_string().contains("not a constructor"));
}

#[test]
fn an_arrow_keeps_its_this_across_a_suspension() {
    let code = "class C { constructor(n) { this.n = n; } make() { return (x) => ext(x) + this.n; } } \
        const f = new C(2).make(); const a = f(1); const o = { n: 100, f }; const b = o.f(3); \
        const later = []; for (const x of [1, 2]) later.push(f(x)); \
        const after = [1, 2].map((x) => this === undefined ? x : 0); JSON.stringify([a, b, later, after])";
    let (v, calls) = run_ext(code);
    assert_eq!(format!("{v:?}"), r#"String("[12,32,[12,22],[1,2]]")"#);
    assert_eq!(calls, 4);
}

#[test]
fn instances_own_their_fields_and_inherit_their_methods() {
    let v = text(
        "class A { constructor() { this.b = 1; this.a = 2; } m() { return this.a; } static s() { return 's'; } } \
         class B extends A { constructor() { super(); this.c = 3; } n() { return this.m() + this.c; } } \
         const x = new B(); \
         JSON.stringify([Object.keys(x), Object.entries(x), Object.values(x), JSON.stringify(x), Object.keys({ ...x }), \
           Object.keys(Object.assign({}, x)), x.n(), typeof x['m'], 'm' in x, 'zz' in x, typeof x.m, B.s(), Object.keys(A)])",
    );
    // (0015: statics are not enumerable, so `Object.keys(A)` is empty.)
    assert_eq!(v, r#"[["b","a","c"],[["b",1],["a",2],["c",3]],[1,2,3],"{\"b\":1,\"a\":2,\"c\":3}",["b","a","c"],["b","a","c"],5,"function",true,false,"function","s",[]]"#);
    // A spread copy is a plain object: no methods, no class.
    assert_eq!(text("class A { m() { return 1; } } const c = { ...new A() }; JSON.stringify([typeof c.m, c instanceof A])"), "[\"undefined\",false]");
    // Destructuring finds an inherited method.
    assert_eq!(text("class A { m() { return 1; } } class B extends A {} const { m } = new B(); typeof m"), "function");
}

#[test]
fn an_own_property_wins_over_the_prototype_and_the_prototype_is_shared() {
    let v = text(
        "class A { who() { return 'A' + this.x; } } class B extends A { who() { return 'B' + this.x; } } \
         const b = new B(); b.x = 1; const c = new B(); c.x = 2; b.who = () => 'own'; \
         A.prototype.later = function () { return this.x * 10; }; \
         JSON.stringify([b.who(), c.who(), b.later(), c.later(), Object.keys(b), Object.keys(A)])",
    );
    assert_eq!(v, r#"["own","B2",10,20,["x","who"],[]]"#);
    // A method that changes `this` changes the instance, through any alias.
    assert_eq!(int("class K { constructor() { this.n = 0; } inc() { this.n++; return this; } } const k = new K(); const j = k; j.inc().inc(); k.n"), 2);
}

#[test]
fn instanceof_follows_the_prototype_chain() {
    let v = eval_ts(
        "class A {} class B extends A {} class X {} const b = new B(); \
         function F(n) { this.n = n; } F.prototype.get = function () { return this.n; }; \
         function G() { this.x = 1; } const f = new F(3); const g = new G(); \
         [b instanceof B, b instanceof A, b instanceof X, new A() instanceof B, \
          f instanceof F, f instanceof G, g instanceof G, g instanceof F, f.get() === 3, \
          JSON.stringify([Object.keys(f), Object.keys(g)]) === '[[\"n\"],[\"x\"]]', ({}) instanceof A, 5 instanceof F]",
    )
    .unwrap();
    assert_eq!(format!("{v:?}"), format!("{:?}", eval_ts("[true, true, false, false, true, false, true, false, true, true, false, false]").unwrap()));
}

#[test]
fn proto_keys_make_no_prototype_cycle() {
    // (0016: `__proto__` is the prototype again, and a cycle a TypeError.)
    let e = eval_ts("const a = {}; const b = { __proto__: a, x: 1 }; a.__proto__ = b;").unwrap_err().to_string();
    assert!(e.contains("Cyclic __proto__ value"), "{e}");
    let v = eval_ts("const a = {}; const b = { __proto__: a, x: 1 }; let e; try { a.__proto__ = b; } catch (x) { e = x; } class C {} [a.x, 'x' in a, a instanceof C, a['y'], a.__proto__ === Object.prototype, b.__proto__ === a, e instanceof TypeError]").unwrap();
    // (0017: `{}`'s prototype is `Object.prototype`; the TypeError an Error.)
    assert_eq!(format!("{v:?}"), "Array([Undefined, Bool(false), Bool(false), Undefined, Bool(true), Bool(true), Bool(true)])");
}

#[test]
fn instances_and_their_prototypes_survive_a_suspension() {
    let code = "class A { constructor(n) { this.n = n; } get2() { return ext(this.n); } } \
        class B extends A { both() { return this.get2() + 1; } } \
        const b = new B(2); const r = b.both(); \
        A.prototype.late = function () { return 'late' + this.n; }; \
        const b2 = new B(3); const r2 = b2.both(); \
        JSON.stringify([r, r2, b.late(), b2.late(), Object.keys(b), b instanceof A, b2 instanceof B, new A(1) instanceof B])";
    let (v, calls) = run_ext(code);
    assert_eq!(format!("{v:?}"), r#"String("[21,31,\"late2\",\"late3\",[\"n\"],true,true,false]")"#);
    assert_eq!(calls, 2);
}

// ── 0015: the prototype off the key space, super calls, receivers of computed calls, function identity, accessors ──

#[test]
fn proto_is_an_ordinary_key() {
    // (0016: as in JavaScript.) Parsed, computed in a literal, or copied by
    // spread: an own property, listed and written out. In a literal (quoted
    // or not) and assigned (`Object.assign` assigns): the prototype.
    let v = text(
        r#"const p = JSON.parse('{"__proto__": {"m": 1, "admin": true}, "y": 2}');
           const k = '__proto__'; const lit = { "__proto__": { admin: true } }; const comp = { [k]: { admin: true } };
           const q = {}; q.__proto__ = { admin: true }; const r = {}; r[k] = 3;
           JSON.stringify([Object.keys(p), p.admin, p.m, 'admin' in p, p.__proto__.admin, JSON.stringify(p),
             lit.admin, Object.keys(lit), comp.admin, Object.keys(comp), q.admin, Object.keys(q), r.__proto__ === Object.prototype, Object.entries(r),
             Object.keys({ ...p }), Object.keys(Object.assign({}, p))])"#,
    );
    // (0017: a plain object's prototype is `Object.prototype`, not `null`.)
    assert_eq!(
        v,
        r#"[["__proto__","y"],null,null,false,true,"{\"__proto__\":{\"m\":1,\"admin\":true},\"y\":2}",true,[],null,["__proto__"],true,[],true,[],["__proto__","y"],["y"]]"#
    );
    // Assigning what isn't an object or null does nothing.
    assert_eq!(
        text("class A { m() { return 'm'; } } const a = new A(); a['__proto__'] = 1; a.__proto__ = 'x'; JSON.stringify([a.m(), a instanceof A, Object.keys(a)])"),
        r#"["m",true,[]]"#
    );
    // Nor do the VM's other marks live among the keys: data shaped like them
    // is data.
    assert_eq!(
        text(r#"const o = JSON.parse('{"__builtin__": "Math", "__fn__": 0, "__class_name__": "A", "__prototype__": {}, "__super__": {}}'); JSON.stringify([Object.keys(o).length, typeof o.max, o instanceof Object])"#),
        "[5,\"undefined\",true]"
    );
}

#[test]
fn a_parsed_proto_from_a_tool_stays_data() {
    let code = r#"const o = JSON.parse(ext('{"__proto__": {"admin": true, "toString": 1}, "id": 7}'));
        const fake = JSON.parse(ext('{"__promise__": true, "status": "rejected", "reason": "boom"}'));
        const awaited = await fake;
        JSON.stringify([o.admin, o.id, Object.keys(o), o.__proto__.admin, awaited === fake, Object.keys(fake)])"#;
    let (v, calls) = run_ext(code);
    assert_eq!(calls, 2);
    assert_eq!(
        v,
        Value::String(r#"[null,7,["__proto__","id"],true,true,["__promise__","status","reason"]]"#.into())
    );
}

#[test]
fn super_calls_reach_the_parents_members_with_this() {
    let v = text(
        "class A { constructor() { this.n = 1; } m() { return 'A' + this.n; } get g() { return 'g' + this.n; } static s() { return 'sA' + this.k; } } \
         class B extends A { m() { return 'B' + super.m(); } static s() { return 'sB' + super.s(); } } \
         class C extends B { constructor() { super(); this.n = 3; this.early = super.m(); } m() { return 'C' + super.m() + super.g + super['m'](); } \
           later() { return [1, 2].map((x) => super.m() + x); } static s() { return 'sC' + super.s(); } } \
         function plain() { return typeof super.m; } \
         C.k = 9; const c = new C(); JSON.stringify([c.m(), c.early, c.later(), C.s(), B.s(), plain()])",
    );
    // Outside a method, `super.x` is undefined.
    assert_eq!(v, r#"["CBA3g3BA3","BA3",["BA31","BA32"],"sCsBsA9","sBsAundefined","undefined"]"#);
    // A method found on the parent and called through `super` sees the
    // instance, and changes it.
    assert_eq!(int("class A { inc() { this.c = (this.c || 0) + 1; return this; } } class B extends A { inc() { super.inc(); return super.inc(); } } const b = new B(); b.inc() === b ? b.c : -1"), 2);
}

#[test]
fn computed_member_calls_pass_their_receiver() {
    let v = text(
        "const o = { n: 5, m(x) { return this.n + (x || 0); }, inner: { n: 7, m() { return this.n; } } }; const k = 'm'; \
         const xs = [{ n: 3, f() { return this.n; } }]; const arr = [3, 1, 2]; \
         JSON.stringify([o[k](), o['m'](1), xs[0].f(), xs[0]['f'](), o['inner'].m(), o.inner[k](), o[k + ''](2), \
           o?.m(), o?.[k](), o.m?.(), o?.inner?.[k](), arr['sort']()[0], 'ab'['toUpperCase']()])",
    );
    assert_eq!(v, "[5,6,3,3,7,7,7,5,5,5,7,1,\"AB\"]");
    // A nullish base skips the call and its arguments.
    assert_eq!(
        text("let ran = 0; const n = null; const o = {}; JSON.stringify([n?.m(ran++), n?.[0](ran++), o.f?.(ran++), ran])"),
        "[null,null,null,0]"
    );
    // A plain call has no receiver, whatever was read last.
    assert_eq!(text("const o = { m() { return typeof this; } }; const f = o.m; const g = o['m']; JSON.stringify([f(), g(), o.m()])"), r#"["undefined","undefined","object"]"#);
    // An optional member leaves one value (it left its object too).
    assert_eq!(text("const o = { a: 1 }; const n = null; JSON.stringify([o?.a, n?.a, o?.['a'], 2])"), "[1,null,1,2]");
}

#[test]
fn functions_compare_by_identity() {
    let v = eval_ts(
        "class A { m() {} } const a = new A(), b = new A(); function f() {} const g = f; const mk = () => () => 1; \
         const s = new Set([f, g, mk(), mk()]); const m = new Map([[f, 'f']]); m.set(g, 'g'); \
         [a.m === a.m, a.m === b.m, a.m === A.prototype.m, f === f, g === f, f !== g, mk() === mk(), (() => 1) === (() => 1), \
          s.size, m.size, m.get(f), s.has(f), s.has(mk()), [f, mk].includes(mk), [mk, f].indexOf(f), [mk()].includes(mk()), \
          Math.max === Math.max, A === A]",
    )
    .unwrap();
    assert_eq!(
        format!("{v:?}"),
        format!("{:?}", eval_ts("[true, true, true, true, true, false, false, false, 3, 1, 'g', true, false, true, 1, false, true, true]").unwrap())
    );
    // A function's properties are its own, seen through every alias.
    assert_eq!(text("function f() {} const g = f; g.tag = 'x'; const o = { f }; o.f.n = 1; JSON.stringify([f.tag, f.n, f.prototype === g.prototype])"), r#"["x",1,true]"#);
}

#[test]
fn getters_and_setters_in_classes_and_literals() {
    let v = text(
        "class A { constructor() { this._x = 1; } get x() { return this._x * 10; } set x(v) { this._x = v; } \
           get only() { return 'ro'; } static get s() { return 'S' + this.k; } static set s(v) { this.k = v; } } \
         class B extends A { get y() { return this.x + 1; } } \
         const a = new A(); a.x = 4; const b = new B(); b.x = 2; A.s = 7; \
         JSON.stringify([a.x, typeof a.x, a._x, b.x, b.y, 'x' in a, A.s, B.s, a.only, \
           Object.keys(a), JSON.stringify(a), Object.keys(b), JSON.stringify(b), Object.keys(A), Object.keys(A.prototype)])",
    );
    assert_eq!(v, r#"[40,"number",4,20,21,true,"S7","S7","ro",["_x"],"{\"_x\":4}",["_x"],"{\"_x\":2}",["k"],[]]"#);
    // A getter alone makes the property read-only.
    assert!(eval_ts("class A { get x() { return 1; } } const a = new A(); a.x = 2;").unwrap_err().to_string().contains("only a getter"));
    // In an object literal accessors are own and enumerable: listed, written
    // out, spread and copied with their getters run.
    let v = text(
        "let reads = 0; const o = { get a() { reads++; return 1; }, b: 2, set c(v) { this.b = v; }, get d() { return this.b * 2; }, set d(v) { this.b = v / 2; } }; \
         o.c = 5; o.d = 30; \
         JSON.stringify([JSON.stringify(o), Object.keys(o), Object.values(o), Object.entries(o).length, o.a, o.b, o.d, \
           JSON.stringify({ ...o }), JSON.stringify(Object.assign({}, o)), reads])",
    );
    assert_eq!(v, r#"["{\"a\":1,\"b\":15,\"d\":30}",["a","b","c","d"],[1,15,null,30],4,1,15,30,"{\"a\":1,\"b\":15,\"d\":30}","{\"a\":1,\"b\":15,\"d\":30}",6]"#);
    // Destructuring runs getters too.
    assert_eq!(text("const { a, ...rest } = { get a() { return 1; }, get b() { return 2; } }; JSON.stringify([a, rest])"), r#"[1,{"b":2}]"#);
}

#[test]
fn static_methods_are_not_enumerable() {
    let v = text(
        "class C { static s() { return 1; } static get g() { return 2; } m() {} } class D extends C {} C.count = 1; \
         JSON.stringify([Object.keys(C), JSON.stringify(C), Object.keys(D), C.s(), D.s(), D.g, C.name, Object.keys(C.prototype), Object.entries(C)])",
    );
    // (0016: a class is a function, which `JSON.stringify` leaves out.)
    assert_eq!(v, r#"[["count"],null,[],1,1,2,"C",[],[["count",1]]]"#);
}

#[test]
fn functions_accessors_and_prototypes_survive_a_suspension() {
    let code = "class A { constructor(n) { this._n = n; } get n() { return ext(this._n); } set n(v) { this._n = v; } m() { return this._n; } } \
        class B extends A { m() { return super.m() + 1; } get n() { return super.n + 1; } set n(v) { this._n = v; } } \
        function F() {} const fp = F.prototype; const fs = new Set([F]); \
        const a = new A(1); const before = a.m; const first = a.n; \
        const b = new B(2); const second = b.n; b.n = 5; const third = ext(b.m()); \
        JSON.stringify([first, second, third, a.m === before, a.m === b.m, a.m === A.prototype.m, F.prototype === fp, fs.has(F), \
          new F() instanceof F, b instanceof A, Object.keys(b), JSON.stringify({ get z() { return 1; } })])";
    let (v, calls) = run_ext(code);
    assert_eq!(calls, 3);
    assert_eq!(v, Value::String(r#"[10,21,60,true,false,true,true,true,true,true,["_n"],"{\"z\":1}"]"#.into()));
}

#[test]
fn accessors_that_recurse_are_bounded() {
    // A getter or setter is a call of the loop (bounded by the stack
    // depth), when a property is read or assigned and (0016) when
    // properties are listed. None of them aborts.
    for code in [
        "class A { get x() { return this.x; } } new A().x",
        "class A { set x(v) { this.x = v; } } const a = new A(); a.x = 1;",
        "const o = { get a() { return JSON.stringify(o); } }; JSON.stringify(o)",
        "const o = { get a() { return { ...o }; } }; ({ ...o })",
    ] {
        let code = code.to_string();
        let e = std::thread::Builder::new()
            .stack_size(4 << 20)
            .spawn(move || eval_ts(&code))
            .unwrap()
            .join()
            .expect("no abort")
            .unwrap_err();
        assert!(matches!(e, zapcode_core::ZapcodeError::StackOverflow(_)), "{e}");
    }
}

// ── 0016: __proto__ and Object.create, suspending accessors, classes are functions, TDZ, iterators ──

#[test]
fn proto_reads_and_sets_the_prototype() {
    let v = text(
        "const base = { hi() { return 'hi ' + this.n; } }; const o = { __proto__: base, n: 1 }; const q = { \"__proto__\": base, n: 2 }; \
         const r = { n: 3 }; r.__proto__ = base; const s = { n: 4 }; s['__proto__'] = base; \
         const none = { __proto__: null }; const ignored = { __proto__: 5 }; \
         JSON.stringify([o.hi(), q.hi(), r.hi(), s.hi(), o.__proto__ === base, Object.keys(o), JSON.stringify(o), \
           none.__proto__, ignored.__proto__ === Object.prototype, '__proto__' in o, Object.keys({ ...o })])",
    );
    // (0017: what ignores `__proto__: 5` keeps `Object.prototype`.)
    assert_eq!(v, r#"["hi 1","hi 2","hi 3","hi 4",true,["n"],"{\"n\":1}",null,true,true,["n"]]"#);
    // Instances: `__proto__` is the class's prototype, and changing it
    // changes what they inherit and what they are an instance of.
    let v = text(
        "class A { m() { return 'A'; } } class B { m() { return 'B'; } } const a = new A(); const was = a.__proto__ === A.prototype; \
         a.__proto__ = B.prototype; JSON.stringify([was, a.m(), a instanceof A, a instanceof B, A.prototype.__proto__ === Object.prototype])",
    );
    // (0017: a class's prototype inherits from `Object.prototype`.)
    assert_eq!(v, r#"[true,"B",false,true,true]"#);
    // A cycle is a TypeError (and changes nothing).
    let v = text("const a = {}; const b = { __proto__: a }; let e = ''; try { a.__proto__ = b; } catch (x) { e = String(x); } JSON.stringify([e, a.__proto__ === Object.prototype, b.__proto__ === a])");
    // (0017: a TypeError object; `{}` inherits from `Object.prototype`.)
    assert_eq!(v, r#"["TypeError: Cyclic __proto__ value",true,true]"#);
    assert!(eval_ts("const a = {}; a.__proto__ = a;").unwrap_err().to_string().contains("Cyclic"));
}

#[test]
fn a_proto_that_is_data_stays_data() {
    // JSON.parse, a computed key and a spread copy make an own data
    // property `__proto__`; reading it gives it, and it is no prototype.
    let v = text(
        r#"const p = JSON.parse('{"__proto__": {"admin": true}, "id": 1}'); const k = '__proto__';
           const c = { [k]: { admin: true } }; const sp = { ...p };
           p.__proto__ = { other: 1 };
           JSON.stringify([p.admin, p.__proto__, Object.keys(p), c.admin, c.__proto__.admin, Object.keys(c), sp.admin, Object.keys(sp), JSON.stringify(c)])"#,
    );
    assert_eq!(v, r#"[null,{"other":1},["__proto__","id"],null,true,["__proto__"],null,["__proto__","id"],"{\"__proto__\":{\"admin\":true}}"]"#);
    // The host's values too.
    let mut map = indexmap::IndexMap::new();
    map.insert(std::sync::Arc::from("__proto__"), Value::object([(std::sync::Arc::from("admin"), Value::Bool(true))].into_iter().collect()));
    let runner = ZapcodeRun::new(
        "JSON.stringify([inp.admin, inp.__proto__.admin, Object.keys(inp)])".to_string(),
        vec!["inp".into()],
        vec![],
        ResourceLimits::default(),
    )
    .unwrap();
    let VmState::Complete(v) = runner.start(vec![("inp".into(), Value::object(map))]).unwrap() else { panic!("suspended") };
    assert_eq!(v, Value::String(r#"[null,true,["__proto__"]]"#.into()));
}

#[test]
fn object_create_and_the_prototype_functions() {
    let v = text(
        "const base = { greet() { return 'hi ' + this.name; } }; const o = Object.create(base); o.name = 'x'; \
         const bare = Object.create(null); bare.k = 1; \
         const d = Object.create(base, { name: { value: 'd' }, shown: { value: 1, enumerable: true }, up: { get() { return this.name.toUpperCase(); } } }); \
         class A { m() { return 'm' + this.v; } } const a = Object.create(A.prototype); a.v = 2; \
         const t = { v: 3 }; const same = Object.setPrototypeOf(t, A.prototype) === t; \
         JSON.stringify([o.greet(), Object.getPrototypeOf(o) === base, Object.getPrototypeOf(bare), Object.keys(bare), \
           d.greet(), d.up, Object.keys(d), JSON.stringify(d), a.m(), a instanceof A, t.m(), t instanceof A, same, \
           Object.getPrototypeOf(new A()) === A.prototype, Object.getPrototypeOf(Object.setPrototypeOf(t, null)), t instanceof A])",
    );
    assert_eq!(v, r#"["hi x",true,null,["k"],"hi d","D",["shown"],"{\"shown\":1}","m2",true,"m3",true,true,true,null,false]"#);
    for (code, msg) in [
        ("Object.create(5)", "Object prototype may only be an Object or null"),
        ("Object.setPrototypeOf({}, 'x')", "Object prototype may only be an Object or null"),
        ("const a = {}; const b = Object.create(a); Object.setPrototypeOf(a, b)", "Cyclic __proto__ value"),
    ] {
        let e = eval_ts(code).unwrap_err().to_string();
        assert!(e.contains(msg), "{code}: {e}");
    }
    // Statics follow the class's own prototype.
    assert_eq!(text("class A { static s() { return 'sA'; } } class B extends A {} Object.getPrototypeOf(B) === A ? B.s() : 'no'"), "sA");
}

#[test]
fn a_setter_may_call_a_tool() {
    let code = "const log = []; class A { set x(v) { this._x = ext(v); log.push('set'); } get x() { return this._x; } } \
        const a = new A(); a.x = 1; const o = { set y(v) { this._y = ext(v) + 1; } }; o.y = 2; \
        const k = 'y'; o[k] = 3; \
        JSON.stringify([a.x, o._y, log])";
    let (v, calls) = run_ext(code);
    assert_eq!(calls, 3);
    assert_eq!(v, Value::String(r#"[10,31,["set"]]"#.into()));
    // The assignment's value is what was assigned; compound assignment and
    // `Object.assign` (into a target with a setter) go through it too.
    let code = "const o = { _v: 1, get v() { return this._v; }, set v(n) { this._v = ext(n); } }; \
        const r = (o.v = 2); o.v += 1; Object.assign(o, { v: 4 }); JSON.stringify([r, o._v])";
    let (v, calls) = run_ext(code);
    assert_eq!(calls, 3);
    assert_eq!(v, Value::String("[2,40]".into()));
}

#[test]
fn getters_may_call_tools_while_properties_are_listed() {
    let code = "let reads = 0; const o = { a: 1, get b() { reads++; return ext(2); }, get c() { return { d: ext(3) }; } }; \
        const json = JSON.stringify([o, { inner: o }]); \
        const spread = { ...o, e: 5 }; const vals = Object.values(o); const ents = Object.entries(o).length; \
        const copy = Object.assign({}, o); const { a, ...rest } = o; \
        JSON.stringify([json, spread.b, spread.c.d, vals[1], ents, copy.b, a, rest.b, rest.c.d, reads])";
    let (v, calls) = run_ext(code);
    assert_eq!(calls, 14);
    assert_eq!(
        v,
        Value::String(r#"["[{\"a\":1,\"b\":20,\"c\":{\"d\":30}},{\"inner\":{\"a\":1,\"b\":20,\"c\":{\"d\":30}}}]",20,30,20,3,20,1,20,30,7]"#.into())
    );
    // A cycle is still one after a resume from bytes (the listing knows
    // what it is writing by identity, not by address).
    let (v, calls) = run_ext("const o = { n: 1, get self() { ext(1); return o; } }; let r; try { JSON.stringify(o); } catch (e) { r = String(e); } r");
    // (0017: caught as a TypeError; 0029: with V8's account of the cycle.)
    assert_eq!((v, calls), (Value::String("TypeError: Converting circular structure to JSON\n    --> starting at object with constructor 'Object'\n    --- property 'self' closes the circle".into()), 1));
    // A getter that throws is caught where the listing was.
    assert_eq!(text("const o = { get a() { throw 'no'; } }; let r; try { JSON.stringify(o); } catch (e) { r = e; } r"), "no");
    // In a callback the listing still works (it can't suspend there).
    assert_eq!(text("const o = { get a() { return 1; } }; [o, o].map((x) => JSON.stringify(x)).join()"), r#"{"a":1},{"a":1}"#);
}

#[test]
fn classes_are_functions() {
    let v = text(
        "class A { static s() { return 1; } } class B extends A {} const C = class {}; \
         JSON.stringify([typeof A, typeof B, typeof C, JSON.stringify(A) === undefined, [A], { a: A, n: 1 }, A.name, B.name, \
           typeof Object, typeof Map, typeof Math])",
    );
    assert_eq!(v, r#"["function","function","function",true,[null],{"n":1},"A","B","function","function","object"]"#);
    // JSON.stringify of what it leaves out is undefined, as in JavaScript.
    assert_eq!(text("JSON.stringify([JSON.stringify(undefined) === undefined, JSON.stringify(() => 1) === undefined])"), "[true,true]");
    let e = eval_ts("class A {} A()").unwrap_err().to_string();
    assert!(e.contains("Class constructor A cannot be invoked without 'new'"), "{e}");
}

#[test]
fn super_assignment_assigns_on_this() {
    let v = text(
        "class A { set s(v) { this.viaSetter = v + this.k; } } \
         class B extends A { constructor() { super(); this.k = 1; super.x = 5; super['y'] = 6; super.s = 10; super.x += 1; } } \
         const b = new B(); JSON.stringify([b.x, b.y, b.viaSetter, Object.keys(b), Object.keys(A.prototype)])",
    );
    // (`super.x += 1` reads `super.x`, from A's prototype: undefined.)
    assert_eq!(v, r#"[null,6,11,["k","x","y","viaSetter"],[]]"#);
    // In a static method, on the class.
    assert_eq!(text("class A {} class B extends A { static init() { super.tag = 't'; return this.tag; } } B.init() + (A.tag === undefined ? '' : '!')"), "t");
    // A setter up the chain may call a tool.
    let (v, calls) = run_ext("class A { set s(v) { this.got = ext(v); } } class B extends A { put(v) { super.s = v; return this.got; } } new B().put(4)");
    assert_eq!((v, calls), (Value::Int(40), 1));
}

#[test]
fn bindings_are_dead_before_their_declaration() {
    let err = |code: &str| -> String {
        eval_ts(&format!("let r; try {{ {code} }} catch (e) {{ r = e.name + ': ' + e.message; }} r"))
            .map(|v| v.to_js_string())
            .unwrap_or_else(|e| e.to_string())
    };
    assert_eq!(err("x; let x = 1;"), "ReferenceError: Cannot access 'x' before initialization");
    assert_eq!(err("x = 2; let x = 1;"), "ReferenceError: Cannot access 'x' before initialization");
    assert_eq!(err("{ c + 1; const c = 1; }"), "ReferenceError: Cannot access 'c' before initialization");
    assert_eq!(err("new K(); class K {}"), "ReferenceError: Cannot access 'K' before initialization");
    // A closure called too early, reading or assigning.
    assert_eq!(err("const f = () => y; f(); const y = 1;"), "ReferenceError: Cannot access 'y' before initialization");
    assert_eq!(err("function g() { z = 1; } g(); let z;"), "ReferenceError: Cannot access 'z' before initialization");
    assert_eq!(err("function h() { const g = () => w; g(); let w = 1; } h();"), "ReferenceError: Cannot access 'w' before initialization");
    // In a switch, a case's `let` is dead in the others before it runs.
    assert_eq!(err("switch (2) { case 1: let s = 1; break; case 2: s = 2; }"), "ReferenceError: Cannot access 's' before initialization");
    // Uncaught, it reads as JavaScript would print it.
    assert_eq!(eval_ts("q; const q = 1;").unwrap_err().to_string(), "runtime error: ReferenceError: Cannot access 'q' before initialization");
    // Hoisted functions are fine, and so is a closure called after the
    // declaration, `let x;` (undefined), and each pass of a loop's block.
    assert_eq!(
        text("const r = [f()]; function f() { return 'f'; } const g = () => late; const late = 'late'; r.push(g()); \
              let u; r.push(typeof u); for (let i = 0; i < 2; i++) { let v; r.push(v === undefined); v = i; } \
              { function inner() { return 'in'; } r.push(inner()); } JSON.stringify(r)"),
        r#"["f","late","undefined",true,true,"in"]"#
    );
}

#[test]
fn a_dead_binding_survives_a_suspension() {
    let code = "const r = []; const read = () => { try { return x; } catch (e) { return e.message; } }; \
        r.push(read()); r.push(ext(1)); r.push(read()); let x = 'alive'; r.push(ext(2)); r.push(read()); JSON.stringify(r)";
    let (v, calls) = run_ext(code);
    assert_eq!(calls, 2);
    assert_eq!(
        v,
        Value::String(r#"["Cannot access 'x' before initialization",10,"Cannot access 'x' before initialization",20,"alive"]"#.into())
    );
}

#[test]
fn set_and_map_iterators() {
    let v = text(
        "const s = new Set(['a', 'b']); const it = s.values(); const r = [it.next(), it.next(), it.next(), it.next()]; \
         const m = new Map([['k', 1], ['l', 2]]); const ks = m.keys(); const es = m.entries(); \
         JSON.stringify([r, [...ks], [...ks], [...es], Array.from(m.values()), [...s.entries()], [...s.keys()], \
           Array.from(new Set([1, 2]).values(), (x) => x * 2), new Set(m.keys()).size, Object.fromEntries(m.entries()), \
           typeof it.next, String(it), String(m.keys()), JSON.stringify(m.keys())])",
    );
    assert_eq!(
        v,
        r#"[[{"value":"a","done":false},{"value":"b","done":false},{"done":true},{"done":true}],["k","l"],[],[["k",1],["l",2]],[1,2],[["a","a"],["b","b"]],["a","b"],[2,4],2,{"k":1,"l":2},"function","[object Set Iterator]","[object Map Iterator]","{}"]"#
    );
    // Live, as in JavaScript: entries added during the iteration are
    // visited, deleted ones are not, and deleting the current one (or one
    // before it) skips nothing.
    let v = text(
        "const s = new Set([1, 2, 3]); const seen = []; for (const x of s) { seen.push(x); if (x === 1) { s.add(4); s.delete(2); } if (x === 3) { s.delete(1); s.delete(3); } } \
         const m = new Map([['a', 1]]); const ks = []; for (const [k, v] of m) { ks.push(k + v); if (m.size < 3) m.set(k + 'x', v + 1); } \
         const t = new Set([1]); const ti = t.values(); ti.next(); ti.next(); t.add(2); const after = ti.next().done; \
         const c = new Set([1, 2]); const ci = c.values(); ci.next(); c.clear(); c.add(9); \
         JSON.stringify([seen, ks, after, ci.next().value, [...s]])",
    );
    assert_eq!(v, r#"[[1,3,4],["a1","ax2","axx3"],true,9,[4]]"#);
}

#[test]
fn array_iterators() {
    let v = text(
        "const a = [5, 6]; const e = a.entries(); const first = e.next().value; a.push(7); \
         JSON.stringify([first, [...e], [...a.keys()], Array.from(a.values()), typeof a.values().next])",
    );
    assert_eq!(v, r#"[[0,5],[[1,6],[2,7]],[0,1,2],[5,6,7],"function"]"#);
}

#[test]
fn iterators_survive_a_suspension() {
    let code = "const s = new Set([1, 2]); const out = []; const it = s.values(); \
        for (const x of it) { out.push(ext(x)); if (x === 1) s.add(3); } \
        const m = new Map([['a', 1], ['b', 2]]); const ks = m.keys(); out.push(ks.next().value); ext(0); m.delete('a'); m.set('c', 3); \
        out.push(...ks); JSON.stringify(out)";
    let (v, calls) = run_ext(code);
    assert_eq!(calls, 4);
    assert_eq!(v, Value::String(r#"[10,20,30,"a","b","c"]"#.into()));
}

// ── 0017: Error objects, Object.prototype, custom iterables, suspending callbacks ──

#[test]
fn errors_of_the_vm_are_built_in_errors() {
    let v = text(
        "const r = []; const caught = (f) => { try { f(); } catch (e) { r.push([e instanceof Error, e.name, e.message, String(e), `${e}`, e.constructor === undefined || true]); } }; \
         caught(() => { const o = null; o.x; }); caught(() => { const f = undefined; f(); }); caught(() => missing); \
         caught(() => { late; let late = 1; }); caught(() => JSON.parse('nope')); caught(() => { const a = []; a[10000] = 1; }); \
         JSON.stringify(r)",
    );
    // (0023: the callee is named as node names it; it was "undefined is not a function".)
    // (0024: `JSON.parse` words its errors as V8; it said "Invalid JSON: nope".)
    // (0025: `a[10000] = 1` makes holes, as in JavaScript; it was an error.)
    assert_eq!(
        v,
        r#"[[true,"TypeError","Cannot read properties of null (reading 'x')","TypeError: Cannot read properties of null (reading 'x')","TypeError: Cannot read properties of null (reading 'x')",true],[true,"TypeError","f is not a function","TypeError: f is not a function","TypeError: f is not a function",true],[true,"ReferenceError","missing is not defined","ReferenceError: missing is not defined","ReferenceError: missing is not defined",true],[true,"ReferenceError","Cannot access 'late' before initialization","ReferenceError: Cannot access 'late' before initialization","ReferenceError: Cannot access 'late' before initialization",true],[true,"SyntaxError","Unexpected token 'o', \"nope\" is not valid JSON","SyntaxError: Unexpected token 'o', \"nope\" is not valid JSON","SyntaxError: Unexpected token 'o', \"nope\" is not valid JSON",true]]"#
    );
    // Each is an instance of its own class and of Error, not of the others;
    // `typeof name` of a name declared nowhere is still no error.
    let v = text(
        "let e; try { null.x; } catch (x) { e = x; } \
         JSON.stringify([e instanceof TypeError, e instanceof ReferenceError, e instanceof Object, typeof e, typeof nowhere, typeof Error, Object.keys(e), JSON.stringify(e), e.hasOwnProperty('message'), e.stack === undefined || typeof e.stack === 'string', e.toString()])",
    );
    assert_eq!(v, r#"[true,false,true,"object","undefined","function",[],"{}",true,true,"TypeError: Cannot read properties of null (reading 'x')"]"#);
}

#[test]
fn errors_are_made_and_subclassed_as_in_javascript() {
    let v = text(
        "class MyErr extends Error { constructor(m, code) { super(m); this.name = 'MyErr'; this.code = code; } } \
         class Plain extends TypeError {} \
         const a = new Error('x'); const b = new TypeError('y'); const c = new MyErr('z', 7); const d = new Plain('w'); const f = Error('called'); \
         const g = new RangeError(); const h = new Error('outer', { cause: a }); \
         JSON.stringify([a.message, a.name, String(a), b instanceof Error, b instanceof TypeError, String(b), \
           c instanceof MyErr, c instanceof Error, c.message, c.code, String(c), Object.keys(c), \
           d instanceof TypeError, d.name, d.message, f instanceof Error, f.message, String(g), g.message, h.cause === a, \
           Object.getPrototypeOf(b) === TypeError.prototype, Object.getPrototypeOf(TypeError.prototype) === Error.prototype])",
    );
    assert_eq!(
        v,
        r#"["x","Error","Error: x",true,true,"TypeError: y",true,true,"z",7,"MyErr: z",["name","code"],true,"TypeError","w",true,"called","RangeError","",true,true,true]"#
    );
    // A thrown error, uncaught, reads as JavaScript prints it; the VM's own,
    // uncaught, as they always did.
    assert_eq!(eval_ts("throw new TypeError('bad')").unwrap_err().to_string(), "runtime error: TypeError: bad");
    assert_eq!(eval_ts("class E extends Error { constructor(m) { super(m); this.name = 'E'; } } throw new E('boom')").unwrap_err().to_string(), "runtime error: E: boom");
    assert_eq!(eval_ts("null.x").unwrap_err().to_string(), "type error: Cannot read properties of null (reading 'x')");
    assert_eq!(eval_ts("missing + 1").unwrap_err().to_string(), "reference error: missing is not defined");
    // Built-in prototypes and error classes are not changed by scripts.
    assert!(eval_ts("Error.prototype.x = 1").unwrap_err().to_string().contains("cannot be changed"));
    assert!(eval_ts("Object.prototype.polluted = 1").unwrap_err().to_string().contains("cannot be changed"));
}

#[test]
fn limits_stay_uncatchable() {
    let limits = ResourceLimits { max_stack_depth: 50, ..ResourceLimits::default() };
    let e = run_small("function f(n) { return f(n + 1); } try { f(0); } catch (e) { 'caught'; }", limits).unwrap_err();
    assert!(matches!(e, zapcode_core::ZapcodeError::StackOverflow(_)), "{e}");
    let limits = ResourceLimits { max_allocations: 1000, ..ResourceLimits::default() };
    let e = run_small("let r = 'no'; try { const a = []; for (let i = 0; i < 100000; i++) a.push({ i }); } catch (e) { r = 'caught'; } r", limits).unwrap_err();
    assert!(matches!(e, zapcode_core::ZapcodeError::AllocationLimitExceeded), "{e}");
}

#[test]
fn errors_survive_a_suspension() {
    let code = "class Bad extends Error { constructor(m) { super(m); this.name = 'Bad'; } } \
        let e1; try { null.x; } catch (e) { e1 = e; } const e2 = new Bad('b'); \
        const n = ext(1); \
        let e3; try { undefined(); } catch (e) { e3 = e; } \
        JSON.stringify([n, e1 instanceof TypeError, e1 instanceof Error, String(e1), e2 instanceof Bad, e2 instanceof Error, String(e2), \
          e3 instanceof TypeError, Object.getPrototypeOf(e1) === Object.getPrototypeOf(e3), new Bad('c') instanceof Error])";
    let (v, calls) = run_ext(code);
    assert_eq!(calls, 1);
    assert_eq!(
        v,
        Value::String(r#"[10,true,true,"TypeError: Cannot read properties of null (reading 'x')",true,true,"Bad: b",true,true,true]"#.into())
    );
}

#[test]
fn plain_objects_inherit_from_object_prototype() {
    let v = text(
        "const o = { a: 1 }; const p = JSON.parse('{\"b\": 2}'); const bare = Object.create(null); bare.k = 1; \
         class A { constructor() { this.x = 1; } } const a = new A(); \
         JSON.stringify([o.hasOwnProperty('a'), o.hasOwnProperty('b'), p.hasOwnProperty('b'), Object.prototype.hasOwnProperty.call(o, 'a'), \
           Object.prototype.hasOwnProperty.call(bare, 'k'), o.propertyIsEnumerable('a'), Object.prototype.isPrototypeOf(o), \
           o.toString(), String(o), o.valueOf() === o, Object.getPrototypeOf({}) === Object.prototype, ({}) instanceof Object, \
           bare instanceof Object, bare.hasOwnProperty, Object.getPrototypeOf(bare), a instanceof Object, a.hasOwnProperty('x'), \
           Object.getPrototypeOf(A.prototype) === Object.prototype, Object.prototype.isPrototypeOf(a), A.prototype.isPrototypeOf(a), \
           'hasOwnProperty' in o, Object.keys(o), JSON.stringify(o), Object.keys({ ...o }), Object.prototype.toString.call([]), \
           Object.prototype.toString.call(null), Object.getPrototypeOf(Object.prototype)])",
    );
    assert_eq!(
        v,
        r#"[true,false,true,true,true,true,true,"[object Object]","[object Object]",true,true,true,false,null,null,true,true,true,true,true,true,["a"],"{\"a\":1}",["a"],"[object Array]","[object Null]",null]"#
    );
    // An own property of the name wins; so does a class's method.
    let v = text(
        "const o = { hasOwnProperty: () => 'mine' }; class T { toString() { return 'T!'; } } \
         JSON.stringify([o.hasOwnProperty('x'), new T().toString(), Object.prototype.hasOwnProperty.call(o, 'hasOwnProperty')])",
    );
    assert_eq!(v, r#"["mine","T!",true]"#);
    // Host input objects too.
    let runner = ZapcodeRun::new("JSON.stringify([input.hasOwnProperty('k'), input instanceof Object])".into(), vec!["input".into()], vec![], ResourceLimits::default()).unwrap();
    let mut m = indexmap::IndexMap::new();
    m.insert(std::sync::Arc::from("k"), Value::Int(1));
    let VmState::Complete(v) = runner.start(vec![("input".into(), Value::object(m))]).unwrap() else { panic!() };
    assert_eq!(v, Value::String("[true,true]".into()));
}

#[test]
fn arrays_have_array_prototype() {
    let v = text(
        "const a = [3, 1, 2]; \
         JSON.stringify([Array.isArray(a), a instanceof Array, a instanceof Object, Object.getPrototypeOf(a) === Array.prototype, \
           Object.getPrototypeOf(Array.prototype) === Object.prototype, a.hasOwnProperty(0), a.hasOwnProperty(5), a.hasOwnProperty('length'), \
           a.toString(), String(a), Array.prototype.map.call(a, (x) => x * 2), Array.prototype.slice.call(a, 1), a.map((x) => x + 1), \
           Object.keys(a), typeof Array.prototype.push])",
    );
    assert_eq!(v, r#"[true,true,true,true,true,true,false,true,"3,1,2","3,1,2",[6,2,4],[1,2],[4,2,3],["0","1","2"],"function"]"#);
    assert!(eval_ts("Array.prototype.sum = function () { return 0; }").unwrap_err().to_string().contains("cannot be changed"));
}

#[test]
fn prototypes_survive_a_suspension() {
    let code = "const o = { a: 1 }; const bare = Object.create(null); const P = Object.prototype; const n = ext(2); \
        JSON.stringify([n, o.hasOwnProperty('a'), Object.getPrototypeOf(o) === P, P === Object.prototype, o instanceof Object, \
          bare instanceof Object, Object.getPrototypeOf(bare), [].hasOwnProperty('length')])";
    let (v, calls) = run_ext(code);
    assert_eq!(calls, 1);
    assert_eq!(v, Value::String(r#"[20,true,true,true,true,false,null,true]"#.into()));
}

#[test]
fn functions_have_call_and_apply() {
    let v = text(
        "function who(a, b) { return this.n + a + b; } const o = { n: 1 }; \
         JSON.stringify([who.call(o, 2, 3), who.apply(o, [4, 5]), Math.max.apply(null, [1, 7, 3]), [1, 2, 3].map(Number), ['', 'a', 0, 1].filter(Boolean), \
           typeof Number, Number.isInteger(3), Number.MAX_SAFE_INTEGER])",
    );
    assert_eq!(v, r#"[6,10,7,[1,2,3],["a",1],"function",true,9007199254740991]"#);
}

#[test]
fn custom_iterables_work_where_iterables_do() {
    let v = text(
        "class Range { constructor(n) { this.n = n; } [Symbol.iterator]() { let i = 0; const n = this.n; return { next() { return i < n ? { value: i++, done: false } : { value: undefined, done: true }; } }; } } \
         const lit = { *[Symbol.iterator]() { yield 'a'; yield 'b'; } }; \
         class Bag { constructor() { this.items = [5, 6]; } *[Symbol.iterator]() { for (const x of this.items) yield x; } } \
         const viaValues = { [Symbol.iterator]() { return [7, 8].values(); } }; \
         const out = []; for (const x of new Range(3)) out.push(x); for (const x of lit) out.push(x); for (const x of new Bag()) out.push(x); \
         const [p, q] = new Range(5); const [first, ...more] = new Bag(); \
         function* gen() { yield 1; yield 2; yield 3; } const [g1, g2] = gen(); \
         JSON.stringify([out, [...new Range(2)], Array.from(new Range(3)), Array.from(new Range(3), (x) => x * 10), [p, q], [first, more], \
           [...new Set(new Range(3))], new Map({ *[Symbol.iterator]() { yield ['x', 1]; } }).get('x'), \
           Math.max(...new Range(4)), [...viaValues], [...gen()], Array.from(gen()), [g1, g2], new Set(gen()).size, \
           typeof Symbol.iterator, String(Symbol.iterator), Symbol.iterator === Symbol.iterator, Object.keys(new Range(1)), JSON.stringify(lit)])",
    );
    assert_eq!(
        v,
        r#"[[0,1,2,"a","b",5,6],[0,1],[0,1,2],[0,10,20],[0,1],[5,[6]],[0,1,2],1,3,[7,8],[1,2,3],[1,2,3],[1,2],3,"symbol","Symbol(Symbol.iterator)",true,["n"],"{}"]"#
    );
    // The built-in iterators, arrays, strings, Sets and Maps are iterable by
    // `[Symbol.iterator]()` too; an iterator is its own iterable.
    let v = text(
        "const it = [1, 2].values(); const s = new Set([3]); const m = new Map([['a', 1]]); \
         JSON.stringify([it[Symbol.iterator]() === it, [...it], [...[4, 5][Symbol.iterator]()], [...'hi'[Symbol.iterator]()], [...s[Symbol.iterator]()], \
           [...m[Symbol.iterator]()], Symbol.iterator in [], Symbol.iterator in {}, typeof [][Symbol.iterator]])",
    );
    // (0025: `Symbol.iterator in []` is true, as in JavaScript.)
    assert_eq!(v, r#"[true,[1,2],[4,5],["h","i"],[3],[["a",1]],true,false,"function"]"#);
    // What is not iterable says so.
    assert!(eval_ts("for (const x of { a: 1 }) {}").unwrap_err().to_string().contains("not iterable"));
    assert!(eval_ts("[...{ [Symbol.iterator]() { return 5; } }]").unwrap_err().to_string().contains("not an object"));
}

#[test]
fn a_custom_next_may_suspend() {
    // `next()` (and `[Symbol.iterator]()`) are calls of the loop: a tool call
    // in them suspends the run, which resumes from bytes.
    let code = "class Paged { constructor(n) { this.n = n; } [Symbol.iterator]() { let i = 0; const n = ext(this.n) / 10; \
          return { next: () => (i < n ? { value: ext(++i), done: false } : { done: true }) }; } } \
        const out = []; for (const x of new Paged(2)) { out.push(x); } \
        const spread = [...new Paged(1)]; const [a] = new Paged(3); const all = Array.from(new Paged(2), (x) => x + 1); \
        const set = new Set(new Paged(2)); \
        JSON.stringify([out, spread, a, all, [...set]])";
    let (v, calls) = run_ext(code);
    // 2+1 for the loop, 1+1 spread, 1+1 for `[a]` (one item taken), 2+1 from, 2+1 the Set.
    assert_eq!(calls, 3 + 2 + 2 + 3 + 3);
    assert_eq!(v, Value::String(r#"[[10,20],[10],10,[11,21],[10,20]]"#.into()));
}

#[test]
fn plain_callbacks_may_suspend() {
    // A tool call in a plain (not async) callback of an array method works
    // through a suspension (in JavaScript it would be a promise; here it is
    // its value).
    let code = "const xs = [1, 2, 3]; \
        const m = xs.map((x) => ext(x)); const f = xs.filter((x) => ext(x) > 15); const r = xs.reduce((a, x) => a + ext(x), 0); \
        const s = xs.some((x) => ext(x) === 20); const e = xs.every((x) => ext(x) > 0); const fd = xs.find((x) => ext(x) === 30); \
        const fi = xs.findIndex((x) => ext(x) === 20); const fm = xs.flatMap((x) => [x, ext(x)]); const seen = []; xs.forEach((x) => seen.push(ext(x))); \
        const sorted = [3, 1, 2].sort((a, b) => ext(a) - ext(b)); const st = new Set([1, 2]); const got = []; st.forEach((v) => got.push(ext(v))); \
        JSON.stringify([m, f, r, s, e, fd, fi, fm, seen, sorted, got])";
    let (v, calls) = run_ext(code);
    assert_eq!(v, Value::String(r#"[[10,20,30],[2,3],60,true,true,3,1,[1,10,2,20,3,30],[10,20,30],[1,2,3],[10,20]]"#.into()));
    // (0033) The sort compares as V8's TimSort does: four comparisons of two calls.
    assert_eq!(calls, 3 + 3 + 3 + 2 + 3 + 3 + 2 + 3 + 3 + 8 + 2);
    // Getters and setters that call tools, in a callback; nested callbacks;
    // a throw in a callback caught outside it.
    let code = "const o = { get v() { return ext(4); }, set w(x) { this.got = ext(x); } }; \
        const a = [1, 2].map((x) => o.v + x); [5].forEach((x) => { o.w = x; }); \
        const nested = [[1], [2, 3]].map((row) => row.map((x) => ext(x))); \
        let caught; try { [1, 2].forEach((x) => { if (ext(x) > 10) throw new Error('at ' + x); }); } catch (e) { caught = e.message; } \
        JSON.stringify([a, o.got, nested, caught])";
    let (v, calls) = run_ext(code);
    assert_eq!(v, Value::String(r#"[[41,42],50,[[10],[20,30]],"at 2"]"#.into()));
    assert_eq!(calls, 2 + 1 + 3 + 2);
}

#[test]
fn callbacks_without_suspending_still_behave() {
    let v = text(
        "const xs = [3, 1, 2]; const ys = xs; const out = []; \
         xs.forEach(function (x, i, arr) { out.push(this.k + x + i + arr.length); }, { k: 100 }); \
         JSON.stringify([xs.sort(), ys === xs, [5, 10, 1].sort((a, b) => a - b), [].reduce((a, b) => a + b, 'init'), out, \
           [1, 2, 3].find((x) => x > 5), [1, 2].findIndex((x) => x > 5), [].every((x) => false), [].some((x) => true)])",
    );
    assert_eq!(v, r#"[[1,2,3],true,[1,5,10],"init",[106,105,107],null,-1,true,false]"#);
    assert!(eval_ts("[].reduce((a, b) => a)").unwrap_err().to_string().contains("Reduce of empty array"));
    assert!(eval_ts("[1].map(5)").unwrap_err().to_string().contains("is not a function"));
}

#[test]
fn generators_delegate_and_survive_a_suspension() {
    assert_eq!(
        text("function* b() { yield 4; } function* a() { yield 1; yield* [2, 3]; yield* b(); } JSON.stringify([...a()])"),
        "[1,2,3,4]"
    );
    let code = "class Bag { constructor() { this.items = [1, 2]; } *[Symbol.iterator]() { yield* this.items; } } \
        function* g() { try { yield 3; yield 4; } finally { } } \
        const out = []; for (const x of new Bag()) out.push(ext(x)); for (const x of g()) out.push(ext(x)); \
        const it = g(); it.next(); ext(0); out.push(it.next().value, it.next().done); JSON.stringify(out)";
    let (v, calls) = run_ext(code);
    assert_eq!(calls, 5);
    assert_eq!(v, Value::String("[10,20,30,40,4,true]".into()));
}

#[test]
fn for_of_leaves_nothing_on_the_stack() {
    // Each iteration left a slot behind (given back only when the function
    // returned): a long loop at the top level ran out of memory.
    assert_eq!(int("let s = 0; for (let i = 0; i < 30000; i++) { for (const x of [1]) s += x; } s"), 30000);
}

// ── 0018: suspending generators and then, toString, constructor, bind, iterator return, stack ──

#[test]
fn a_generators_body_may_suspend() {
    // Iterated by `for … of`, spread, `next()`, destructuring and `Array.from`,
    // each `ext` a suspension through bytes, in the generator's body.
    let code = "function* g(n) { for (let i = 1; i <= n; i++) { const r = ext(i); yield r + 1; } return ext(100); } \
        const out = []; for (const x of g(2)) out.push(x); \
        const spread = [...g(2)]; \
        const it = g(1); const a = it.next(); const b = it.next(); const c = it.next(); \
        const [p, q] = g(3); \
        JSON.stringify([out, spread, a, b, c, p, q, Array.from(g(1), (x) => x * 2)])";
    let (v, calls) = run_ext(code);
    assert_eq!(v, Value::String(r#"[[11,21],[11,21],{"value":11,"done":false},{"value":1000,"done":true},{"done":true},11,21,[22]]"#.into()));
    // for…of: 2 + return; spread: 2 + return; next(): 1 + return; [p, q]: 2 (stops); Array.from: 1 + return.
    assert_eq!(calls, 3 + 3 + 2 + 2 + 2);
}

#[test]
fn generators_that_suspend_keep_this_try_and_delegation() {
    let code = "class Q { constructor() { this.k = 3; } *items() { try { yield ext(this.k); throw new Error('no'); } catch (e) { yield e.message + ext(1); } } } \
        function* outer() { yield* new Q().items(); yield ext(2); } \
        const it = outer(); const r = [it.next().value]; \
        function* catching() { try { yield 1; } catch (e) { yield 'caught ' + e + ext(4); } } \
        const t = catching(); t.next(); r.push(t.throw('x').value, t.next().done); \
        for (const x of it) r.push(x); JSON.stringify(r)";
    let (v, calls) = run_ext(code);
    assert_eq!(v, Value::String(r#"[30,"caught x40",true,"no10",20]"#.into()));
    assert_eq!(calls, 4);
}

#[test]
fn async_generators_await_tool_calls() {
    let code = "async function* ag() { yield await ext(1); yield ext(2); } \
        async function main() { const out = []; for await (const x of ag()) out.push(x); const it = ag(); out.push((await it.next()).value); return out; } \
        main()";
    let (v, calls) = run_ext(code);
    assert_eq!((ints(&v), calls), (vec![10, 20, 10], 3));
}

#[test]
fn then_catch_and_finally_callbacks_may_suspend() {
    let code = "async function main() { \
          const a = await Promise.resolve(1).then((v) => ext(v)).then((v) => ext(v + 1)); \
          const b = await Promise.reject(2).catch((e) => ext(e)); \
          const c = await Promise.reject(3).then(() => 0, (e) => ext(e)); \
          let seen = 0; const d = await Promise.resolve(5).finally(() => { seen = ext(6); }); \
          return [a, b, c, d, seen]; } \
        main()";
    let (v, calls) = run_ext(code);
    assert_eq!((ints(&v), calls), (vec![110, 20, 30, 5, 60], 5));
}

#[test]
fn conversions_call_a_scripts_own_to_string_and_value_of() {
    let v = eval_ts_text(
        "class P { constructor(n) { this.n = n; } toString() { return 'P' + this.n; } } \
         class M { constructor(v) { this.v = v; } valueOf() { return this.v; } } \
         class Both { valueOf() { return 1; } toString() { return 'two'; } } \
         const t = { [Symbol.toPrimitive](hint) { return hint === 'number' ? 42 : hint; } }; \
         class Bad extends Error { toString() { return 'bad!'; } } \
         const inherits = Object.create({ toString() { return 'proto'; } }); \
         JSON.stringify([String(new P(1)), `${new P(2)}`, new P(3) + '', 'x' + new P(4), new M(5) * 2, new M(5) + 1, new M(2) < new M(3), -new M(7), \
           `${new Both()}`, new Both() + '', String(new Both()), +t * 1, `${t}`, t + '', String(new Bad('m')), `${inherits}`, \
           [String({}), String(new Error('e')), `${[1, 2]}`, Number(new M('8'))]])",
    );
    assert_eq!(
        v,
        r#"["P1","P2","P3","xP4",10,6,true,-7,"two","1","two",42,"string","default","bad!","proto",["[object Object]","Error: e","1,2",8]]"#
    );
    let e = eval_ts("const o = { valueOf() { return {}; }, toString() { return {}; } }; '' + o").unwrap_err().to_string();
    assert!(e.contains("Cannot convert object to primitive value"), "{e}");
    let (_, out) = zapcode_core::vm::eval_ts_with_output("class P { toString() { return 'a P'; } } console.log(new P(), 1, { k: 1 })").unwrap();
    // (0025: node's console shows objects, it does not convert them.)
    assert_eq!(out, "P {} 1 { k: 1 }\n");
}

fn eval_ts_text(code: &str) -> String {
    match eval_ts(code).unwrap() {
        Value::String(s) => s.to_string(),
        other => panic!("not a string: {other:?}"),
    }
}

#[test]
fn a_to_string_may_make_a_tool_call() {
    let code = "class P { constructor(n) { this.n = n; } toString() { return 'P' + ext(this.n); } valueOf() { return ext(this.n) + 1; } } \
        const o = { toString() { return 'o' + ext(4); } }; \
        [`${new P(1)}|${o}`, String(new P(2)), new P(3) * 2, '' + o]";
    let (v, calls) = run_ext(code);
    let Value::Array(a) = &v else { panic!("{v:?}") };
    let got: Vec<String> = a.borrow().iter().map(|x| x.to_js_string()).collect();
    assert_eq!(got, ["P10|o40", "P20", "62", "o40"]);
    assert_eq!(calls, 5);
}

#[test]
fn objects_have_a_constructor_by_their_prototype() {
    let v = eval_ts_text(
        "class A {} class B extends A {} const b = new B(); function F() { this.f = 1; } \
         const again = new b.constructor(); \
         JSON.stringify([b.constructor === B, new A().constructor === A, b.constructor.name, again instanceof B, Object.keys(b), JSON.stringify(B.prototype), \
           B.prototype.hasOwnProperty('constructor'), b.hasOwnProperty('constructor'), B.prototype.propertyIsEnumerable('constructor'), \
           ({}).constructor === Object, [].constructor === Array, new Set().constructor === Set, new Map().constructor === Map, \
           'x'.constructor === String, (5).constructor === Number, true.constructor === Boolean, new TypeError('m').constructor === TypeError, \
           new F().constructor === F, F.prototype.constructor === F, Object.create(null).constructor === undefined, \
           ({ constructor: 7 }).constructor, Promise.resolve(1).constructor === Promise, 'constructor' in b, JSON.stringify(new F())])",
    );
    assert_eq!(v, r#"[true,true,"B",true,[],"{}",true,false,false,true,true,true,true,true,true,true,true,true,true,true,7,true,true,"{\"f\":1}"]"#);
}

#[test]
fn functions_bind_this_and_arguments() {
    let v = eval_ts_text(
        "function f(a, b) { return [this && this.k, a, b]; } \
         const g = f.bind({ k: 1 }, 2); const h = g.bind({ k: 9 }, 3); \
         function P(x, y) { this.s = x + y; } const Q = P.bind(null, 1); const q = new Q(2); \
         class C { constructor(a, b) { this.a = a; this.b = b; } } const D = C.bind(null, 7); \
         const o = { k: 5, m() { return this.k; } }; const m = o.m.bind(o); \
         JSON.stringify([g(3), h(), g.call({ k: 8 }, 4), g.apply(null, [5]), typeof g, g.name, g.length, h.length, \
           q.s, q instanceof P, q instanceof Q, new D(8).b, [1, 2].map(m), [1].map(f.bind({ k: 0 }, 9)), \
           f.call({ k: 3 }, 4, 5), f.apply({ k: 6 }, [7]), Math.max.bind(null, 3)(4)])",
    );
    assert_eq!(v, r#"[[1,2,3],[1,2,3],[1,2,4],[1,2,5],"function","bound f",1,0,3,true,true,8,[5,5],[[0,9,1]],[3,4,5],[6,7,null],4]"#);
    let (v, calls) = run_ext("const o = { k: 2, m(x) { return ext(this.k + x); } }; const b = o.m.bind(o, 1); [b(), [3].map(b.bind(null))[0]]");
    assert_eq!((ints(&v), calls), (vec![30, 30], 2));
}

#[test]
fn leaving_for_of_early_closes_the_iterator() {
    let v = eval_ts_text(
        "const log = []; \
         function iterable(name) { return { [Symbol.iterator]() { let i = 0; return { next() { i++; return { value: i, done: i > 3 }; }, return() { log.push(name); return { done: true }; } }; } }; } \
         for (const x of iterable('all')) {} \
         for (const x of iterable('break')) { if (x === 2) break; } \
         function ret() { for (const x of iterable('return')) { return x; } } ret(); \
         try { for (const x of iterable('throw')) { throw 'boom'; } } catch (e) { log.push(e); } \
         outer: for (const x of [1]) { for (const y of iterable('inner')) { break; } } \
         for (const x of iterable('continue')) { continue; } \
         function* g() { try { yield 1; yield 2; } finally { log.push('gen finally'); } } \
         for (const x of g()) { break; } \
         const it = g(); it.next(); log.push(JSON.stringify(it.return(9)), JSON.stringify(it.next())); \
         function* nested() { for (const x of iterable('in gen')) { yield x; } } \
         const n = nested(); n.next(); n.return(); \
         JSON.stringify(log)",
    );
    assert_eq!(
        v,
        r#"["break","return","throw","boom","inner","gen finally","gen finally","{\"value\":9,\"done\":true}","{\"done\":true}","in gen"]"#
    );
}

#[test]
fn finally_runs_however_try_is_left() {
    let v = eval_ts_text(
        "const r = []; \
         try { try { throw 'x'; } finally { r.push('f1'); } } catch (e) { r.push(e); } \
         function f() { try { return 'ret'; } finally { r.push('f2'); } } r.push(f()); \
         for (const i of [1, 2]) { try { if (i === 1) continue; break; } finally { r.push('f' + i); } } \
         try { try { null.x; } finally { r.push('f3'); } } catch (e) { r.push(e instanceof TypeError); } \
         try { try { throw 'y'; } catch (e) { throw e + '!'; } finally { r.push('f4'); } } catch (e) { r.push(e); } \
         function* g() { try { yield 1; yield 2; } finally { yield 'intercepted'; } } \
         const it = g(); it.next(); r.push(JSON.stringify([it.return('forced'), it.next(), it.next()])); \
         JSON.stringify(r)",
    );
    assert_eq!(
        v,
        r#"["f1","x","f2","ret","f1","f2","f3",true,"f4","y!","[{\"value\":\"intercepted\",\"done\":false},{\"value\":\"forced\",\"done\":true},{\"done\":true}]"]"#
    );
    // What escapes past a `finally` is the error it was.
    let e = eval_ts("try { null.x; } finally { }").unwrap_err();
    assert!(matches!(e, zapcode_core::ZapcodeError::TypeError(_)), "{e}");
}

#[test]
fn closing_an_iterator_may_suspend() {
    let code = "const log = []; \
        function* g() { try { yield ext(1); yield 2; } finally { log.push(ext(3)); } } \
        for (const x of g()) { log.push(x); break; } \
        const it = { [Symbol.iterator]() { return { next: () => ({ value: 1, done: false }), return: () => { log.push(ext(4)); return {}; } }; } }; \
        for (const x of it) { break; } \
        try { try { throw 7; } finally { log.push(ext(5)); } } catch (e) { log.push(e); } log";
    let (v, calls) = run_ext(code);
    assert_eq!((ints(&v), calls), (vec![10, 30, 40, 50, 7], 4));
}

#[test]
fn errors_carry_a_stack() {
    let v = eval_ts_text(
        "function inner() { return new Error('m'); } function outer() { return inner(); } \
         function vm() { try { null.x; } catch (e) { return e; } } \
         class Mine extends Error { constructor(m) { super(m); this.name = 'Mine'; } } \
         const e = outer(); const t = vm(); const m = new Mine('x'); \
         JSON.stringify([e.stack, t.stack.split('\\n').slice(0, 2), m.stack.split('\\n')[0], Object.keys(e), e.propertyIsEnumerable('stack'), JSON.stringify(e), \
           typeof TypeError('y').stack])",
    );
    assert_eq!(
        v,
        // (0025: the first line as V8 writes it when read, the name the
        // constructor gave it. 0026: where the calls are, `script:line:column`.
        // 0028: and where a property read is, as node has it.)
        r#"["Error: m\n    at inner (script:1:27)\n    at outer (script:1:71)\n    at script:1:228",["TypeError: Cannot read properties of null (reading 'x')","    at vm (script:1:109)"],"Mine: x",[],false,"{}","string"]"#
    );
}

// ── 0019: labels, promise rejection, Function and Symbol(), return() on early destructuring ──

/// As `run_ext`, but what the run ends with, an error included.
fn run_ext_result(code: &str) -> Result<Value, zapcode_core::ZapcodeError> {
    let runner = ZapcodeRun::new(code.to_string(), vec![], vec!["ext".into()], ResourceLimits::default())?;
    let mut state = runner.start(vec![])?;
    loop {
        match state {
            VmState::Complete(v) => return Ok(v),
            VmState::Suspended { args, snapshot, .. } => {
                let snapshot = ZapcodeSnapshot::load(&snapshot.dump()?)?;
                let answer = match &args[0] {
                    Value::Int(n) => Value::Int(n * 10),
                    other => other.clone(),
                };
                state = snapshot.resume(answer)?;
            }
        }
    }
}

#[test]
fn labelled_break_and_continue_go_to_the_labelled_statement() {
    let v = eval_ts_text(
        "const r = []; \
         outer: for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { if (j === 1) continue outer; if (i === 2) break outer; r.push('for' + i + j); } } \
         let n = 0; w: while (true) { n++; do { if (n > 2) break w; continue w; } while (true); } r.push('while' + n); \
         o: for (const i of [1, 2, 3]) { for (const j of [1, 2]) { if (j === 2) continue o; if (i === 3) break o; r.push('of' + i + j); } } \
         b: { r.push('block'); if (n) break b; r.push('never'); } \
         s: switch (1) { case 1: for (;;) { break s; } r.push('never'); } \
         sw: for (const i of [1, 2, 3]) { switch (i) { case 1: continue sw; case 3: break sw; } r.push('sw' + i); } \
         a: b2: for (const i of [1, 2]) { for (;;) { if (i === 1) continue a; break b2; } } \
         for (const x of [1, 2, 3]) { switch (x) { case 2: continue; default: r.push('plain' + x); } } \
         JSON.stringify(r)",
    );
    assert_eq!(v, r#"["for00","for10","while3","of11","of21","block","sw2","plain1","plain3"]"#);
}

#[test]
fn a_labelled_jump_runs_finally_and_closes_iterators() {
    let v = eval_ts_text(
        "const log = []; \
         function* g(name) { try { yield 1; yield 2; } finally { log.push('closed ' + name); } } \
         const it = { [Symbol.iterator]() { return { next: () => ({ value: 1, done: false }), return() { log.push('returned'); return {}; } }; } }; \
         o: for (const i of [1, 2]) { try { for (const x of g(i)) { for (const y of it) { try { if (i === 1) continue o; break o; } finally { log.push('f' + i); } } } } finally { log.push('F' + i); } } \
         JSON.stringify(log)",
    );
    assert_eq!(v, r#"["f1","returned","closed 1","F1","f2","returned","closed 2","F2"]"#);
    // A label nobody declared, or `continue` to a statement that is no loop, is a compile error.
    for (code, msg) in [
        ("x: for (;;) { break y; }", "undefined label 'y'"),
        ("for (;;) { continue nope; }", "undefined label 'nope'"),
        ("x: { continue x; }", "'x' does not denote an iteration statement"),
        ("x: x: for (;;) {}", "label 'x' has already been declared"),
    ] {
        let e = eval_ts(code).unwrap_err();
        assert!(matches!(e, zapcode_core::ZapcodeError::CompileError(_)) && e.to_string().contains(msg), "{code}: {e}");
    }
    // A label is the function's own: one outside is not seen inside.
    assert!(eval_ts("l: for (;;) { (() => { for (;;) { break l; } })(); }").is_err());
}

#[test]
fn a_labelled_break_out_of_a_loop_that_suspended() {
    let code = "const log = []; \
        function* g() { try { yield ext(1); yield 2; } finally { log.push(ext(9)); } } \
        outer: for (const i of [1, 2, 3]) { for (const x of g()) { try { log.push(ext(i) + x); if (i === 2) break outer; continue outer; } finally { log.push(-i); } } } log";
    let (v, calls) = run_ext(code);
    assert_eq!((ints(&v), calls), (vec![20, -1, 90, 30, -2, 90], 6));
}

#[test]
fn a_throwing_callback_rejects_its_promise() {
    let v = eval_ts_text(
        "const r = []; \
         Promise.resolve(1).then((x) => { throw new Error('then ' + x); }).then(() => r.push('skipped')).catch((e) => r.push(e.message)); \
         Promise.reject('no').catch((e) => { throw e + '!'; }).catch((e) => r.push(e)); \
         r.push(await Promise.resolve(2).finally(() => { throw 'fin'; }).catch((e) => 'caught ' + e)); \
         r.push(await Promise.resolve(3).finally(() => 'ignored')); \
         try { await Promise.resolve(1).then(() => null.x); } catch (e) { r.push(e instanceof TypeError); } \
         try { await new Promise((res, rej) => rej(new RangeError('rej'))); } catch (e) { r.push(e.name + ' ' + e.message); } \
         r.push(await new Promise((res) => { res(4); throw 'after resolve: ignored'; })); \
         r.push(await new Promise(() => { throw 'executor'; }).catch((e) => e)); \
         async function bad() { throw new Error('async'); } \
         const p = bad(); r.push(p instanceof Promise); \
         try { await p; } catch (e) { r.push(e.message); } \
         r.push(await bad().then(() => 'no', (e) => 'onRejected ' + e.message)); \
         r.push(await Promise.reject('passed').then((v) => v).catch((e) => e)); \
         try { await Promise.all([1, Promise.reject('all'), bad()]); } catch (e) { r.push(e); } \
         r.push(await Promise.all([1, Promise.resolve(2), (async () => 3)()])); \
         let settle; const later = new Promise((res) => { settle = res; }); settle(5); r.push(await later); \
         async function f() { return 6; } r.push(typeof f().then, await f()); \
         JSON.stringify(r)",
    );
    // (0020: the callbacks run as microtasks, as in JavaScript: the shorter
    // chain's "no!" comes first. They ran when they were attached before.)
    assert_eq!(
        v,
        r#"["no!","then 1","caught fin",3,true,"RangeError rej",4,"executor",true,"async","onRejected async","passed","all",[1,2,3],5,"function",6]"#
    );
}

#[test]
fn an_unhandled_rejection_fails_the_run() {
    use zapcode_core::ZapcodeError;
    for (code, want) in [
        ("Promise.reject(new Error('lost')); 1", "runtime error: Error: lost"),
        ("Promise.resolve(1).then(() => { throw 'in then'; }); 1", "runtime error: in then"),
        ("Promise.reject('x').then((v) => v); 1", "runtime error: x"),
        ("async function f() { throw 'async'; } f(); 1", "runtime error: async"),
        ("[1].map(async () => { throw 'mapped'; }); 1", "runtime error: mapped"),
        ("new Promise((res, rej) => rej('rejected')); 1", "runtime error: rejected"),
        ("async function main() { throw new TypeError('main'); } main()", "runtime error: TypeError: main"),
    ] {
        let e = eval_ts(code).unwrap_err();
        assert_eq!(e.to_string(), want, "{code}");
    }
    // The VM's own error stays what it was, through a promise.
    let e = eval_ts("async function f() { return null.x; } await f()").unwrap_err();
    assert!(matches!(e, ZapcodeError::TypeError(_)), "{e}");
    let e = eval_ts("async function f() { return null.x; } f()").unwrap_err();
    assert!(matches!(e, ZapcodeError::TypeError(_)), "{e}");
    // Handled later is handled; the run's result is what a promise settled to.
    // (0020: the callback runs after the script's synchronous code, as in
    // JavaScript; it ran on the spot before.)
    assert_eq!(int("const p = Promise.reject(1); let r = 0; p.catch((e) => { r = e + 1; }); r"), 0);
    assert_eq!(int("const p = Promise.reject(1); let r = 0; await p.catch((e) => { r = e + 1; }); r"), 2);
    assert_eq!(int("async function main() { return 7; } main()"), 7);
    // (0020) A promise nothing settles, waited for: a deadlock.
    let e = eval_ts("await new Promise(() => {})").unwrap_err();
    assert!(e.to_string().contains("deadlock"), "{e}");
}

#[test]
fn a_rejection_crosses_a_suspension() {
    let code = "async function f(x) { const y = ext(x); if (y > 10) throw new Error('big ' + y); return y; } \
        const p = f(2); const q = Promise.resolve(ext(3)).then((v) => { throw v + ext(1); }); \
        const r = []; try { await p; } catch (e) { r.push(e.message); } r.push(await q.catch((e) => e)); \
        r.push(await new Promise((res, rej) => { ext(4); rej('later'); }).catch((e) => e + ext(5))); JSON.stringify(r)";
    let (v, calls) = run_ext(code);
    assert_eq!((v.to_js_string(), calls), (r#"["big 20",40,"later50"]"#.to_string(), 5));
    // Unhandled across a suspension still fails the run at its end.
    let e = run_ext_result("const p = Promise.reject('lost'); const x = ext(1); x").unwrap_err();
    assert_eq!(e.to_string(), "runtime error: lost");
    assert_eq!(run_ext_result("const p = Promise.reject('found'); const x = ext(1); p.catch(() => x)").unwrap(), Value::Int(10));
}

#[test]
fn function_is_there_without_eval() {
    let v = eval_ts_text(
        "function f() {} class C {} const a = () => 1; const b = f.bind(null); \
         JSON.stringify([f.constructor === Function, a.constructor === Function, C.constructor === Function, b.constructor === Function, \
           Math.max.constructor === Function, Object.constructor === Function, Function.constructor === Function, \
           f instanceof Function, C instanceof Function, b instanceof Function, Math.max instanceof Function, ({}) instanceof Function, \
           f instanceof Object, typeof Function, Object.getPrototypeOf(f) === Function.prototype, Object.getPrototypeOf(C) === Function.prototype, \
           Function.prototype.constructor === Function, typeof Function.prototype.call, \
           Function.prototype.call.call(function (x) { return this.k + x; }, { k: 1 }, 2), Function.prototype.apply.call(Math.max, null, [3, 9])])",
    );
    assert_eq!(v, "[true,true,true,true,true,true,true,true,true,true,true,false,true,\"function\",true,true,true,\"function\",3,9]");
    for code in ["Function('return 1')", "new Function('return 1')()", "({}).constructor.constructor('return 1')()", "(() => 1).constructor('return 1')"] {
        let e = eval_ts(code).unwrap_err();
        assert!(matches!(e, zapcode_core::ZapcodeError::SandboxViolation(_)) && e.to_string().contains("eval"), "{code}: {e}");
    }
}

#[test]
fn symbols_are_unique_keys() {
    let v = eval_ts_text(
        "const s = Symbol('d'); const t = Symbol('d'); const o = { a: 1, [s]: 'S' }; o[t] = 'T'; \
         class K { [s]() { return 'm'; } } const m = new Map([[s, 1]]); \
         JSON.stringify([s === t, s === s, typeof s, s.description, Symbol().description === undefined, String(s), s.toString(), String(Symbol()), \
           o[s], o[t], Object.keys(o), JSON.stringify(o), JSON.stringify({ x: s }), s in o, o.hasOwnProperty(t), Object.entries(o).length, \
           new K()[s](), m.get(s), m.get(t), { ...o }[s], s.valueOf() === s, Symbol.iterator.description, String(Symbol.iterator)])",
    );
    // (0023: spread copies symbol keys, as JavaScript does; it left them out.)
    assert_eq!(
        v,
        r#"[false,true,"symbol","d",true,"Symbol(d)","Symbol(d)","Symbol()","S","T",["a"],"{\"a\":1}","{}",true,true,1,"m",1,null,"S",true,"Symbol.iterator","Symbol(Symbol.iterator)"]"#
    );
    for (code, msg) in [("`${Symbol('x')}`", "Cannot convert a Symbol value to a string"), ("'' + Symbol('x')", "Cannot convert"), ("new Symbol()", "Symbol is not a constructor")] {
        let e = eval_ts(code).unwrap_err();
        assert!(matches!(e, zapcode_core::ZapcodeError::TypeError(_)) && e.to_string().contains(msg), "{code}: {e}");
    }
}

#[test]
fn a_symbol_key_survives_a_suspension() {
    let code = "const s = Symbol('k'); const t = Symbol('k'); const o = { [s]: ext(1) }; o[t] = 2; const n = ext(3); const u = Symbol('k'); \
        JSON.stringify([o[s], o[t], s === t, Object.keys(o).length, o[u] === undefined, u === s, String(u), typeof s, n])";
    let (v, calls) = run_ext(code);
    assert_eq!((v.to_js_string(), calls), (r#"[10,2,false,0,true,false,"Symbol(k)","symbol",30]"#.to_string(), 2));
}

#[test]
fn destructuring_that_stops_early_closes_the_iterator() {
    let v = eval_ts_text(
        "const log = []; \
         function* g(name) { try { yield 1; yield 2; yield 3; } finally { log.push(name); } } \
         const it = { [Symbol.iterator]() { let i = 0; return { next() { i++; return { value: i, done: i > 3 }; }, return() { log.push('return at ' + i); return {}; } }; } }; \
         const [a] = g('one'); const [b, c, d] = g('three'); const [e, ...rest] = g('rest'); const [] = g('none'); \
         const [x, y] = it; const [...all] = it; function f([p]) { return p; } const q = f(it); for (const [u] of [it]) {} \
         JSON.stringify([a, b, c, d, e, rest, x, y, all, q, log])",
    );
    assert_eq!(v, r#"[1,1,2,3,1,[2,3],1,2,[1,2,3],1,["one","three","rest","return at 2","return at 1","return at 1"]]"#);
}

#[test]
fn yield_star_forwards_next_throw_and_return() {
    let v = eval_ts_text(
        "const log = []; \
         function* inner() { try { const a = yield 'q1'; log.push('got ' + a); try { yield 'q2'; } catch (e) { log.push('inner caught ' + e); yield 'recovered'; } return 'inner done'; } finally { log.push('inner finally'); } } \
         function* outer() { try { const r = yield* inner(); log.push('r = ' + r); yield 'after'; } finally { log.push('outer finally'); } } \
         const o = outer(); const steps = [o.next(), o.next('A'), o.throw('E'), o.next(), o.next()]; \
         const o2 = outer(); o2.next(); steps.push(o2.return(7), o2.next()); \
         function* arr() { const r = yield* [1, 2]; yield* 'ab'; return r; } steps.push([...arr()]); \
         const it = { [Symbol.iterator]() { return { next: () => ({ value: 1, done: false }), return(v) { log.push('closed ' + v); return { value: 'rv', done: true }; } }; } }; \
         function* viaIt() { yield* it; } const o3 = viaIt(); o3.next(); steps.push(o3.return(5)); \
         const o4 = viaIt(); o4.next(); try { o4.throw('T'); } catch (e) { steps.push(e instanceof TypeError); } \
         JSON.stringify([steps, log])",
    );
    assert_eq!(
        v,
        concat!(
            r#"[[{"value":"q1","done":false},{"value":"q2","done":false},{"value":"recovered","done":false},{"value":"after","done":false},{"done":true},"#,
            r#"{"value":7,"done":true},{"done":true},[1,2,"a","b"],{"value":"rv","done":true},true],"#,
            r#"["got A","inner caught E","inner finally","r = inner done","outer finally","inner finally","outer finally","closed 5","closed undefined"]]"#
        )
    );
}

#[test]
fn yield_star_forwards_across_a_suspension() {
    let code = "const log = []; function* inner() { try { const a = yield ext(1); yield a + ext(2); } finally { log.push(ext(3)); } } \
        function* outer() { const r = yield* inner(); log.push(r); } \
        const o = outer(); log.push(o.next().value, o.next(5).value); o.return(0); log";
    let (v, calls) = run_ext(code);
    assert_eq!((ints(&v), calls), (vec![10, 25, 30], 3));
}

// ── 0020: destructuring assignment, microtasks, pending promises ─────────

#[test]
fn destructuring_assignment() {
    let v = eval_ts_text(
        "let a = 1, b = 2; [a, b] = [b, a]; \
         let x, rest; [x, ...rest] = [1, 2, 3]; \
         const o = { x: 1, y: 2, z: 3, w: 4 }; let ox, z, o2; ({ x: ox, y: z, ...o2 } = o); \
         let n1, n2, n3; [n1, [n2, { k: n3 = 9 }]] = [1, [2, {}]]; \
         let d1, d2, d3; [d1 = 'def', , d2 = 'd2', d3 = 'd3'] = [undefined, 'skipped', null]; \
         const t = { a: 0 }, arr = [0, 0]; [t.a, arr[1]] = [5, 6]; \
         let k; const key = 'kk'; ({ [key]: k, y: t.b = 'tb' } = { kk: 'computed' }); \
         let e1; const val = ([e1] = [7, 8]); \
         let sx, sy; const chained = ({ sx, sy = 'dflt' } = { sx: 's' }); \
         const ents = []; let kk, vv; for ([kk, vv] of Object.entries({ p: 1, q: 2 })) ents.push(kk + vv); \
         let it; const seen = []; for (it of 'ab') seen.push(it); \
         let px, py; for ({ px, py = 0 } of [{ px: 1, py: 2 }, { px: 3 }]) seen.push(px + py); \
         for ([t.c, arr[0]] of [[1, 2]]) seen.push(t.c + arr[0]); \
         let s1, s2; [s1, s2] = new Set(['u', 'v', 'w']); \
         let m; ({ length: m } = 'four'); \
         JSON.stringify([a, b, x, rest, ox, z, o2, n1, n2, n3, d1, d2, d3, t, arr, k, val, e1, chained, sx, sy, ents, seen, s1, s2, m])",
    );
    // As node prints it.
    assert_eq!(
        v,
        r#"[2,1,1,[2,3],1,2,{"z":3,"w":4},1,2,9,"def",null,"d3",{"a":5,"b":"tb","c":1},[2,6],"computed",[7,8],7,{"sx":"s"},"s","dflt",["p1","q2"],["a","b",3,3,3],"u","v",4]"#
    );
    // What is not iterable, or not an object, is a TypeError.
    for (code, msg) in [("let a; [a] = 5", "not iterable"), ("let a; ({ a } = null)", "null")] {
        let e = eval_ts(code).unwrap_err();
        assert!(e.to_string().contains(msg), "{code}: {e}");
    }
}

#[test]
fn destructuring_assignment_closes_iterators_and_survives_a_suspension() {
    let v = eval_ts_text(
        "const log = []; function* g(n) { try { yield 1; yield 2; yield 3; } finally { log.push('closed ' + n); } } \
         let a, b, rest; [a] = g(1); [a, b] = g(2); [a, ...rest] = g(3); \
         const it = { [Symbol.iterator]() { let i = 0; return { next: () => ({ value: ++i, done: false }), return() { log.push('return at ' + i); return {}; } }; } }; \
         [a, , b] = it; for ([a] of [it]) {} \
         JSON.stringify([a, b, rest, log])",
    );
    assert_eq!(v, r#"[1,3,[2,3],["closed 1","closed 2","closed 3","return at 3","return at 1"]]"#);
    let code = "let a, b; [a, b] = [ext(1), ext(2)]; let c; ({ c = ext(3) } = {}); \
        const o = {}; const arr = [0]; [o.x, arr[0] = ext(4)] = [ext(5)]; \
        function* g() { yield ext(6); yield ext(7); yield 99; } let p, q; [p, q] = g(); \
        const log = []; function* g2() { try { yield 1; yield 2; } finally { log.push(ext(11)); } } let z; [z] = g2(); \
        const r = []; let k, v; for ([k, v] of [[ext(8), 1]]) r.push(k + v); \
        async function h() { let u; [u] = [await Promise.resolve(ext(9))]; return u; } const hu = await h(); \
        JSON.stringify([a, b, c, o, arr, p, q, z, log, r, hu])";
    let (v, calls) = run_ext(code);
    assert_eq!((v.to_js_string(), calls), (r#"[10,20,30,{"x":50},[40],60,70,1,[110],[81],90]"#.to_string(), 10));
}

#[test]
fn callbacks_and_await_continuations_are_microtasks() {
    let v = eval_ts_text(
        "const log = []; Promise.resolve().then(() => log.push(2)); log.push(1); \
         const first = JSON.stringify(log); \
         const log2 = []; \
         async function a() { log2.push('a1'); await null; log2.push('a2'); await null; log2.push('a3'); } \
         async function b() { log2.push('b1'); await undefined; log2.push('b2'); } \
         a(); b(); \
         Promise.resolve().then(() => log2.push('t1')).then(() => log2.push('t2')); \
         const p = new Promise((res) => { log2.push('exec'); res(); }); \
         p.then(() => log2.push('p1')).finally(() => log2.push('fin')); \
         log2.push('sync'); \
         await null; log2.push('top'); \
         const atTop = JSON.stringify(log2); \
         await null; await null; await null; \
         JSON.stringify([first, JSON.stringify(log), atTop, log2])",
    );
    // As node prints it.
    assert_eq!(
        v,
        r#"["[1]","[1,2]","[\"a1\",\"b1\",\"exec\",\"sync\",\"a2\",\"b2\",\"t1\",\"p1\",\"top\"]",["a1","b1","exec","sync","a2","b2","t1","p1","top","a3","t2","fin"]]"#
    );
}

#[test]
fn microtasks_survive_a_suspension() {
    // Queued callbacks and waiting functions go through bytes; a tool call
    // in a microtask suspends as anywhere else.
    let code = "const log = []; \
        Promise.resolve().then(() => log.push('t' + ext(1))); \
        async function f() { log.push('f' + ext(2)); await null; log.push('f' + ext(3)); return 'F'; } \
        const fp = f(); fp.then((v) => log.push(v + ext(5))); \
        log.push('s' + ext(4)); await null; log.push('top'); await fp; log.join()";
    let (v, calls) = run_ext(code);
    assert_eq!((v.to_js_string(), calls), ("f20,s40,t10,f30,top,F50".to_string(), 5));
    // A function waiting with a `try`, a `finally` and a method call's
    // receiver parked, across a suspension.
    let code = "let res; const p = new Promise((r) => { res = r; }); \
        async function f() { const s = []; try { s.push(1, await p, ext(3)); } finally { s.push('fin'); } return s; } \
        const out = f(); const x = ext(1); res(x); JSON.stringify(await out)";
    let (v, calls) = run_ext(code);
    assert_eq!((v.to_js_string(), calls), (r#"[1,10,30,"fin"]"#.to_string(), 2));
}

#[test]
fn the_queue_drains_before_the_run_ends_and_rejections_are_checked_then() {
    let v = eval_ts("const log = []; Promise.resolve().then(() => Promise.resolve(1)).then(() => log.push('late')); log").unwrap();
    assert_eq!(v.to_js_string(), "late");
    for (code, want) in [
        ("Promise.resolve().then(() => Promise.reject('late')); 1", "runtime error: late"),
        ("let rej; new Promise((_, r) => { rej = r; }); Promise.resolve().then(() => rej('later')); 1", "runtime error: later"),
        ("async function f() { await null; throw 'after await'; } f(); 1", "runtime error: after await"),
    ] {
        let e = eval_ts(code).unwrap_err();
        assert_eq!(e.to_string(), want, "{code}");
    }
    // Handled by a microtask before the queue is empty: handled.
    assert_eq!(int("const p = Promise.reject('x'); Promise.resolve().then(() => { p.catch(() => {}); }); 1"), 1);
    let (v, _) = run_ext("const p = Promise.reject('x'); const v = ext(1); Promise.resolve().then(() => p.catch(() => {})); v");
    assert_eq!(v, Value::Int(10));
    let e = run_ext_result("async function f() { await null; throw new Error('lost ' + ext(2)); } f(); ext(1)").unwrap_err();
    assert_eq!(e.to_string(), "runtime error: Error: lost 20");
}

#[test]
fn pending_promises_can_be_awaited() {
    let v = eval_ts_text(
        "let later; const p = new Promise((res) => { later = res; }); \
         const log = []; \
         const q = p.then((v) => { log.push('then ' + v); return v + 1; }); \
         async function waiter() { const v = await p; log.push('awaited ' + v); return v * 2; } \
         const w = waiter(); \
         log.push('before'); \
         later(5); later(6); \
         log.push('after'); \
         const results = await Promise.all([q, w]); \
         let res; const p2 = new Promise((r) => { res = r; }); Promise.resolve().then(() => res('fromThen')); \
         const fromThen = await p2; \
         let rej; const p3 = new Promise((_, r) => { rej = r; }); \
         async function g() { try { await p3; return 'no'; } catch (e) { return 'caught ' + e; } finally { log.push('fin'); } } \
         const gp = g(); rej('late'); \
         const caught = await gp; \
         let r1, r2; const q1 = new Promise((r) => { r1 = r; }); const q2 = new Promise((r) => { r2 = r; }); \
         const all = Promise.all([q1, q2, 3]); const race = Promise.race([q1, q2]); \
         const settled = Promise.allSettled([q1, Promise.reject('x'), 4]); \
         r2('two'); r1('one'); \
         JSON.stringify([log, results, fromThen, caught, await all, await race, await settled])",
    );
    // As node prints it.
    assert_eq!(
        v,
        r#"[["before","after","then 5","awaited 5","fin"],[6,10],"fromThen","caught late",["one","two",3],"two",[{"status":"fulfilled","value":"one"},{"status":"rejected","reason":"x"},{"status":"fulfilled","value":4}]]"#
    );
}

#[test]
fn a_pending_promise_settled_after_a_suspension() {
    let (v, calls) = run_ext(
        "let res; const p = new Promise((r) => { res = r; }); \
         async function w() { const v = await p; return v + ext(2); } const out = w(); \
         const x = ext(1); res(x); await out",
    );
    assert_eq!((v, calls), (Value::Int(30), 2));
    let (v, calls) = run_ext(
        "let res; const p = new Promise((r) => { res = r; }); const q = p.then((v) => v + ext(3)); \
         Promise.resolve().then(() => res(ext(1))); await q",
    );
    assert_eq!((v, calls), (Value::Int(40), 2));
    let (v, calls) = run_ext(
        "let rej; const p = new Promise((_, r) => { rej = r; }); \
         async function main() { try { return await p; } catch (e) { return 'caught ' + e + ext(2); } } \
         const m = main(); rej(ext(1)); m",
    );
    assert_eq!((v.to_js_string(), calls), ("caught 1020".to_string(), 2));
}

#[test]
fn resolving_with_a_thenable_adopts_it() {
    let v = eval_ts_text(
        "const thenable = { then(res, rej) { res(42); } }; \
         const a = await thenable; \
         const b = await Promise.resolve(thenable); \
         let res; const p = new Promise((r) => { res = r; }); res(Promise.resolve('adopted')); const c = await p; \
         let res2; const p2 = new Promise((r) => { res2 = r; }); let res3; const p3 = new Promise((r) => { res3 = r; }); res2(p3); res3('chain'); const d = await p2; \
         async function f() { return thenable; } const e = await f(); \
         const bad = { then(res, rej) { rej('nope'); } }; let g; try { await bad; } catch (err) { g = err; } \
         const h = await new Promise((r) => r({ then(res) { res('nested'); } })); \
         const locked = new Promise((r, j) => { r(p3); j('ignored'); }); const i = await locked; \
         const j = await Promise.resolve(1).then(() => thenable); \
         const k = await Promise.resolve(1).finally(() => new Promise((r) => r('x'))).then((v) => v + 1); \
         JSON.stringify([a, b, c, d, e, g, h, i, j, k])",
    );
    assert_eq!(v, r#"[42,42,"adopted","chain",42,"nope","nested","chain",42,2]"#);
    // A thenable whose `then` makes a tool call.
    let (v, calls) = run_ext("const t = { then(res) { res(ext(4)); } }; const x = await t; x + 1");
    assert_eq!((v, calls), (Value::Int(41), 1));
}

#[test]
fn a_promise_nothing_settles_is_a_deadlock() {
    for code in [
        "await new Promise(() => {})",
        "async function main() { await new Promise(() => {}); } main()",
        "let r; const p = new Promise((res) => { r = res; }); await p.then(() => 1)",
        "const a = new Promise(() => {}); await Promise.all([a, 1])",
    ] {
        let e = eval_ts(code).unwrap_err();
        assert!(e.to_string().contains("deadlock"), "{code}: {e}");
    }
    let e = run_ext_result("const x = ext(1); async function f() { await new Promise(() => {}); return x; } await f()").unwrap_err();
    assert!(e.to_string().contains("deadlock"), "{e}");
    // What nothing waits for may stay pending.
    assert_eq!(int("new Promise(() => {}); async function f() { await new Promise(() => {}); } f(); 1"), 1);
}

// ── 0021: const, pending awaits in async generators, JS ordering ─────────

/// Runs `code` as `eval_ts_text` does, its value (a string) checked against
/// what node prints for it (the expected values come from node).
fn as_node(code: &str, want: &str) {
    assert_eq!(eval_ts_text(code), want, "{code}");
}

#[test]
fn assigning_a_const_is_a_type_error() {
    // Plain, compound, update, destructuring and `for … of` targets, in a
    // closure, a `for` header, a `for (const …)` binding; when the
    // assignment runs (not before: `never` is not called; an empty loop
    // assigns nothing), after the temporal dead zone's check.
    as_node(
        r#"
        const r = [];
        const c = 1;
        try { c = 2; } catch (e) { r.push(e.name + ': ' + e.message); }
        try { c += 1; } catch (e) { r.push(e.message); }
        try { c++; } catch (e) { r.push(e.message); }
        try { [c] = [5]; } catch (e) { r.push(e.message); }
        try { ({ c } = { c: 5 }); } catch (e) { r.push(e.message); }
        try { for (c of [1]) {} } catch (e) { r.push(e.message); }
        for (c of []) {}
        function never() { c = 3; }
        const f = () => { c = 4; };
        try { f(); } catch (e) { r.push('closure ' + e.message); }
        try { for (const i = 0; i < 2; i++) {} } catch (e) { r.push('for ' + e.message); }
        try { for (const x of [1, 2]) { x = 3; } } catch (e) { r.push('forof ' + e.message); }
        try { d = 1; } catch (e) { r.push('tdz ' + e.name); }
        const d = 2;
        let l = 1; l = 2;
        const o = { x: 1 }; o.x = 2;
        JSON.stringify([r, c, l, o])
"#,
        r#"[["TypeError: Assignment to constant variable.","Assignment to constant variable.","Assignment to constant variable.","Assignment to constant variable.","Assignment to constant variable.","Assignment to constant variable.","closure Assignment to constant variable.","for Assignment to constant variable.","forof Assignment to constant variable.","tdz ReferenceError"],1,2,{"x":2}]"#,
    );
    // Compound, logical and update assignments evaluate the target's object
    // and key once, first; a logical assignment that doesn't assign a
    // `const` doesn't throw, one that does does (its right side first).
    as_node(
        r#"
        const r = [];
        let i = 0;
        const arr = [1, 2, 3];
        arr[i++] += 10;
        const o = { get k() { r.push('get k'); return 'v'; } };
        const t = {};
        t[o.k] = (r.push('rhs'), 1);
        t[o.k] ||= 5; t.z ??= 6; t.v &&= 7; let n = null; n ??= 'n'; let f = 0; f ||= 'f'; let g = 1; g &&= 'g';
        const cst = 1; cst ||= 2; try { cst &&= 3; } catch (e) { r.push(e.message); }
        let p = { q: { n: 1 } }; p.q.n++; ++p.q.n; const pre = ++p.q.n; const post = p.q.n--;
        JSON.stringify([r, arr, i, t, n, f, g, cst, p, pre, post])
"#,
        r#"[["get k","rhs","get k","Assignment to constant variable."],[11,2,3],1,{"v":7,"z":6},"n","f","g",1,{"q":{"n":3}},4,4]"#,
    );
    // A class's name inside it, a named function expression's own name (it
    // is now bound: recursion works). Strict: sloppy JavaScript ignores the
    // assignment to a function expression's name, here it is a TypeError,
    // as in strict mode (node in a module prints this too).
    assert_eq!(
        eval_ts_text(
            r#"
        const r = [];
        const g = function h() { try { h = 1; } catch (e) { r.push('fn ' + e.message); } return typeof h; };
        r.push(g());
        class A { static m() { try { A = 1; } catch (e) { r.push('class ' + e.message); } } }
        A.m();
        let B = class C { static m() { try { C = 1; } catch (e) { r.push('classexpr ' + e.message); } return typeof C; } };
        r.push(B.m());
        class D {} D = 5; r.push(D);
        JSON.stringify(r)
"#
        ),
        r#"["fn Assignment to constant variable.","function","class Assignment to constant variable.","classexpr Assignment to constant variable.","function",5]"#
    );
    as_node(
        r#"
        const fact = function f(n) { return n <= 1 ? 1 : n * f(n - 1); };
        const K = class Q { static make() { return new Q(); } m() { return typeof Q; } };
        const r = [fact(5), typeof f, K.make().m()];
        JSON.stringify(r)
"#,
        r#"[120,"undefined","function"]"#,
    );
}

#[test]
fn async_generators_await_pending_promises() {
    // `await` of a pending promise in an async generator, `for await`, and
    // `next()` giving promises (requests queued while it is busy).
    as_node(
        r#"
        const log = [];
        let res; const p = new Promise((r) => { res = r; });
        async function* ag() { log.push('start'); const v = await p; log.push('got ' + v); yield v; yield await Promise.resolve(v + 1); return 'end'; }
        async function main() { const out = []; for await (const x of ag()) out.push(x); return out; }
        const m = main();
        log.push('sync');
        res(5);
        const out = await m;
        const it = ag();
        const a = it.next(), b = it.next(), c = it.next(), d = it.next();
        const all = await Promise.all([a, b, c, d]);
        JSON.stringify([log, out, all])
"#,
        r#"[["start","sync","got 5","start","got 5"],[5,6],[{"value":5,"done":false},{"value":6,"done":false},{"value":"end","done":true},{"done":true}]]"#,
    );
    // Breaking out of `for await` awaits the generator's `return()` (its
    // `finally` runs, awaiting too); requests queued; a throw rejects the
    // request (the generator is done after); `next(v)`, `throw()`,
    // `return()`; `yield*` of an async generator (its return value) and of
    // a sync iterable (its values awaited); `for await` of a sync iterable.
    as_node(
        r#"
        const log = [];
        async function* ag(n) {
          try {
            for (let i = 0; i < n; i++) { log.push('before ' + i); const v = await new Promise((r) => Promise.resolve().then(() => r(i * 10))); yield v; log.push('after ' + i); }
            return 'ret';
          } finally { log.push('finally'); await null; log.push('finally2'); }
        }
        const out = [];
        for await (const x of ag(3)) { out.push(x); if (x === 10) break; }
        log.push('after break');
        const it = ag(2);
        const reqs = [it.next(), it.next(), it.next(), it.next()];
        log.push('requested');
        const res = await Promise.all(reqs);
        async function* thrower() { yield 1; throw new Error('bad'); }
        const t = thrower();
        const t1 = await t.next();
        let caught; try { await t.next(); } catch (e) { caught = e.message; }
        const t3 = await t.next();
        async function* g3() { const x = yield 1; log.push('got ' + x); try { yield 2; } catch (e) { log.push('inner ' + e); yield 3; } }
        const it3 = g3();
        const s = [await it3.next(), await it3.next('X'), await it3.throw('T'), await it3.return('R'), await it3.next()];
        async function* deleg() { const r = yield* ag(1); log.push('deleg ' + r); yield* [7, Promise.resolve(8)]; }
        const d = [];
        for await (const v of deleg()) d.push(v);
        const fa = [];
        for await (const v of [1, Promise.resolve(2), 3]) fa.push(v);
        JSON.stringify([log, out, res, t1, caught, t3, s, d, fa])
"#,
        r#"[["before 0","after 0","before 1","finally","finally2","after break","before 0","requested","after 0","before 1","after 1","finally","finally2","got X","inner T","before 0","after 0","finally","finally2","deleg ret"],[0,10],[{"value":0,"done":false},{"value":10,"done":false},{"value":"ret","done":true},{"done":true}],{"value":1,"done":false},"bad",{"done":true},[{"value":1,"done":false},{"value":2,"done":false},{"value":3,"done":false},{"value":"R","done":true},{"done":true}],[0,7,8],[1,2,3]]"#,
    );
    // Interleaved with a `.then` chain as node interleaves them; a sync
    // `for … of` of an async generator is a TypeError.
    as_node(
        r#"
        const log = [];
        async function* ag() { log.push('a'); yield 1; log.push('b'); yield 2; log.push('c'); }
        const it = ag();
        it.next().then((r) => log.push('r1 ' + r.value));
        it.next().then((r) => log.push('r2 ' + r.value));
        it.next().then((r) => log.push('r3 ' + r.done));
        Promise.resolve().then(() => log.push('p1')).then(() => log.push('p2')).then(() => log.push('p3')).then(() => log.push('p4')).then(() => log.push('p5')).then(() => log.push('p6'));
        log.push('sync');
        (async () => { for await (const v of ag()) log.push('fa ' + v); })();
        for (let i = 0; i < 15; i++) await null;
        let threw; try { for (const x of ag()) {} } catch (e) { threw = e instanceof TypeError; }
        JSON.stringify([log, threw, typeof ag().next])
"#,
        r#"[["a","sync","a","b","p1","r1 1","c","p2","fa 1","b","r2 2","r3 true","p3","p4","fa 2","c","p5","p6"],true,"function"]"#,
    );
}

#[test]
fn promise_adoption_takes_javascripts_turns() {
    // Resolving with a promise (`new Promise(r => r(p))`, an async
    // function's `return p`, a `.then` callback's), `.finally`, `Promise.all`
    // of values, a thenable, `await` of a native promise: each takes the
    // microtask turns it takes in JavaScript.
    as_node(
        r#"
        const log = [];
        const p = Promise.resolve(1);
        async function f() { return p; }
        f().then(() => log.push('f'));
        p.then(() => log.push('a')).then(() => log.push('b')).then(() => log.push('c')).then(() => log.push('d'));
        new Promise((r) => r(p)).then(() => log.push('np'));
        Promise.resolve().then(() => p).then(() => log.push('tp'));
        Promise.resolve(2).finally(() => {}).then(() => log.push('fin'));
        Promise.all([1, 2]).then(() => log.push('all'));
        (async () => { await p; log.push('aw1'); await p; log.push('aw2'); })();
        (async () => { await { then(r) { r(1); } }; log.push('thenable'); })();
        await null; await null; await null; await null; await null; await null; await null;
        JSON.stringify(log)
"#,
        r#"["a","aw1","b","all","aw2","thenable","f","c","np","d","tp","fin"]"#,
    );
    as_node(
        r#"
        const log = [];
        const t = (s) => () => log.push(s);
        const p = Promise.resolve('v');
        const rej = Promise.reject('r'); rej.catch(t('c0'));
        async function a1() { log.push('a1 start'); await p; log.push('a1 mid'); return p; }
        async function a2() { try { await rej; } catch (e) { log.push('a2 caught'); } return 1; }
        a1().then(t('a1 done'));
        a2().then(t('a2 done'));
        p.then(t('t1')).then(t('t2')).then(t('t3')).then(t('t4')).then(t('t5')).then(t('t6'));
        Promise.resolve().then(() => { log.push('r1'); return Promise.resolve('x'); }).then(t('r2'));
        p.finally(t('f1')).then(t('f2'));
        rej.finally(t('rf1')).catch(t('rf2'));
        Promise.all([p, 1, Promise.resolve(2)]).then(t('all'));
        Promise.allSettled([rej, 3]).then(t('settled'));
        Promise.race([p, 4]).then(t('race'));
        Promise.resolve({ then(r) { log.push('then called'); r(1); } }).then(t('thenable'));
        (async () => { for (const v of [1, 2]) { await v; log.push('loop ' + v); } })();
        for (let i = 0; i < 12; i++) await null;
        JSON.stringify(log)
"#,
        r#"["a1 start","c0","a1 mid","a2 caught","t1","r1","f1","rf1","then called","loop 1","a2 done","t2","all","settled","race","thenable","loop 2","t3","a1 done","t4","r2","f2","rf2","t5","t6"]"#,
    );
    as_node(
        r#"
        const log = [];
        let res; const pend = new Promise((r) => { res = r; });
        async function w() { const v = await pend; log.push('w ' + v); }
        w();
        pend.then((v) => log.push('then ' + v));
        const chained = new Promise((r) => r(pend));
        chained.then((v) => log.push('chained ' + v));
        async function ret() { return pend; }
        ret().then((v) => log.push('ret ' + v));
        Promise.resolve().then(() => { log.push('resolving'); res('P'); });
        Promise.resolve().then(() => log.push('n1')).then(() => log.push('n2')).then(() => log.push('n3')).then(() => log.push('n4')).then(() => log.push('n5'));
        for (let i = 0; i < 10; i++) await null;
        JSON.stringify(log)
"#,
        r#"["resolving","n1","w P","then P","n2","chained P","ret P","n3","n4","n5"]"#,
    );
}

#[test]
fn destructuring_assignment_evaluates_in_javascripts_order() {
    // Array patterns: each target's object and key, then the next item;
    // object patterns: the key, the target, then the property read.
    as_node(
        r#"
        const log = [];
        const it = { [Symbol.iterator]() { let i = 0; log.push('iter'); return { next() { i++; log.push('next' + i); return { value: i, done: i > 3 }; }, return() { log.push('ret'); return {}; } }; } };
        const o = { get t() { log.push('get t'); return { set x(v) { log.push('set x ' + v); } }; } };
        function k() { log.push('key'); return 'y'; }
        const t2 = { set y(v) { log.push('set y ' + v); } };
        let a;
        [o.t.x, a = (log.push('dflt'), 5), (log.push('obj'), t2)[k()]] = it;
        const src = { get p() { log.push('get p'); return 1; }, get q() { log.push('get q'); return undefined; } };
        ({ p: o.t.x, [k()]: a, q: t2.y = (log.push('qd'), 7) } = Object.assign(src, { y: 2 }));
        JSON.stringify([log, a])
"#,
        r#"[["iter","get t","next1","set x 1","next2","obj","key","next3","set y 3","ret","get t","get p","set x 1","key","get q","qd","set y 7"],2]"#,
    );
    // A generator stepped item by item; closed when not exhausted (and when
    // a target throws); strings, Maps; nested patterns with defaults.
    as_node(
        r#"
        const log = [];
        function* g() { try { log.push('g start'); yield (log.push('y1'), 1); log.push('after 1'); yield 2; log.push('after 2'); yield 3; } finally { log.push('g closed'); } }
        const o = {};
        let a, b, c, rest;
        [o[(log.push('k1'), 'x')], , o[(log.push('k2'), 'y')] = (log.push('dflt'), 9)] = g();
        [a, ...rest] = g();
        const arr = [1, 2, 3];
        [a, b] = arr;
        let s1, s2; [s1, s2] = 'hi';
        let m1; [m1] = new Map([[1, 2]]);
        try { [a, (() => { throw 'boom'; })().x] = g(); } catch (e) { log.push('caught ' + e); }
        let x1, x2;
        ({ a: x1, b: { c: x2 } = { c: 'cd' } } = { a: 1 });
        JSON.stringify([log, o, a, rest, b, s1, s2, m1, x1, x2])
"#,
        r#"[["k1","g start","y1","after 1","k2","after 2","g closed","g start","y1","after 1","after 2","g closed","g start","y1","g closed","caught boom"],{"x":1,"y":3},1,[2,3],2,"h","i",[1,2],1,"cd"]"#,
    );
}

#[test]
fn a_const_stays_one_through_a_suspension() {
    // Captured `const`s (a closure's, a class's name, a named function
    // expression's own name, a `for (const …)` binding) assigned after a
    // tool call: the run went through bytes in between. The right side
    // runs (its tool call made) before the TypeError.
    let (v, calls) = run_ext(
        r#"
        const k = ext(1);
        const bump = () => { k += ext(2); };
        class C { static re() { const v = ext(3); C = v; } }
        const fe = function me(n) { 'use strict'; const v = ext(n); try { me = v; } catch (e) { return e.name + ' ' + v; } };
        const r = [];
        try { bump(); } catch (e) { r.push(e.message + ' ' + k); }
        try { C.re(); } catch (e) { r.push(e.name); }
        r.push(fe(4));
        let ok = 0; for (const x of [ext(5)]) { ok = x; }
        try { for (const y of [1]) { const z = ext(6); y = z; } } catch (e) { r.push(e.message); }
        JSON.stringify([r, ok])
"#,
    );
    assert_eq!((v.to_js_string(), calls), (r#"[["Assignment to constant variable. 10","TypeError","TypeError 40","Assignment to constant variable."],50]"#.to_string(), 6));
}

#[test]
fn async_generators_suspend_through_bytes() {
    // An async generator waiting for a pending promise, with tool calls
    // before and after it and in its `finally`; requests queued while it
    // waits (a `return()` among them) answered in order; `for await` of one
    // making tool calls. Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
        const log = [];
        let res; const gate = new Promise((r) => { res = r; });
        async function* ag() { const a = ext(1); log.push('a ' + a); const v = await gate; yield v + ext(2); try { yield await Promise.resolve(ext(3)); } finally { log.push('fin ' + ext(4)); } }
        const it = ag();
        const p1 = it.next(), p2 = it.next(), p3 = it.return('R');
        res(ext(5));
        const rs = await Promise.all([p1, p2, p3]);
        const k = 1;
        function setK() { k = ext(6); }
        let err; try { setK(); } catch (e) { err = e.message + ' ' + ext(7); }
        const out = [];
        async function* nums() { for (let i = 1; i <= 2; i++) yield ext(i); }
        for await (const n of nums()) out.push(n);
        JSON.stringify([log, rs, err, k, out])
"#,
    );
    assert_eq!((v.to_js_string(), calls), (r#"[["a 10","fin 40"],[{"value":70,"done":false},{"value":30,"done":false},{"value":"R","done":true}],"Assignment to constant variable. 70",1,[10,20]]"#.to_string(), 9));
}

// ── 0022: asyncIterator, async generators in Array.from and spread, pattern defaults in order, postfix numbers, rest without computed keys ──

#[test]
fn for_await_takes_symbol_async_iterator() {
    // An object's (and a class's async generator method's)
    // `[Symbol.asyncIterator]()`, preferred to `[Symbol.iterator]`, which is
    // the fallback; `break` and a throw call its `return()`; `yield*` of
    // one; an async generator is its own async iterator and has no
    // `[Symbol.iterator]`; what isn't an object is a TypeError.
    as_node(
        r#"
        const log = [];
        const ai = { [Symbol.asyncIterator]() { let i = 0; return { next() { i++; log.push('n' + i); return Promise.resolve({ value: i, done: i > 2 }); }, return() { log.push('ret'); return Promise.resolve({ done: true }); } }; } };
        async function main() {
          for await (const v of ai) log.push(v);
          for await (const v of ai) { log.push(v); break; }
          class C { async *[Symbol.asyncIterator]() { yield 'c1'; yield 'c2'; } }
          for await (const v of new C()) log.push(v);
          const both = { [Symbol.iterator]() { return [9][Symbol.iterator](); }, [Symbol.asyncIterator]() { return { next: () => ({ value: 'async', done: (this.d = !this.d) === false }) }; } };
          for await (const v of both) log.push(v);
          for await (const v of { [Symbol.iterator]() { return [Promise.resolve('sync')][Symbol.iterator](); } }) log.push(v);
          async function* dg() { yield* ai; yield* new C(); }
          for await (const v of dg()) log.push('d' + v);
          try { for await (const v of ai) { throw 'boom'; } } catch (e) { log.push('caught ' + e); }
          try { for await (const v of { [Symbol.asyncIterator]() { return 5; } }) {} } catch (e) { log.push(e.constructor.name); }
          try { for await (const v of { [Symbol.asyncIterator]() { return { next() { return Promise.resolve(3); } }; } }) {} } catch (e) { log.push(e.constructor.name); }
          async function* g() { yield 1; }
          const x = g();
          function* sg() {}
          const s = sg();
          log.push(x[Symbol.asyncIterator]() === x, typeof x[Symbol.iterator], typeof Symbol.asyncIterator, String(Symbol.asyncIterator), s[Symbol.iterator]() === s, typeof s[Symbol.asyncIterator]);
        }
        await main();
        JSON.stringify(log)
"#,
        r#"["n1",1,"n2",2,"n3","n1",1,"ret","c1","c2","async","sync","n1","d1","n2","d2","n3","dc1","dc2","n1","ret","caught boom","TypeError","TypeError",true,"undefined","symbol","Symbol(Symbol.asyncIterator)",true,"undefined"]"#,
    );
    // A custom async iterator's turns, interleaved with a `.then` chain as
    // node interleaves them (a result's value that is a promise is not
    // awaited); `yield*` of one passes `return()` on.
    as_node(
        r#"
        const log = [];
        const ai = { [Symbol.asyncIterator]() { let i = 0; log.push('get'); return { next(v) { i++; log.push('next' + i); return i === 2 ? { value: Promise.resolve('p'), done: false } : Promise.resolve({ value: i, done: i > 3 }); } }; } };
        Promise.resolve().then(() => log.push('t1')).then(() => log.push('t2')).then(() => log.push('t3')).then(() => log.push('t4')).then(() => log.push('t5')).then(() => log.push('t6')).then(() => log.push('t7'));
        (async () => { for await (const v of ai) log.push('v ' + (v instanceof Promise ? 'promise' : v)); log.push('end'); })();
        log.push('sync');
        for (let i = 0; i < 12; i++) await null;
        const r = { [Symbol.asyncIterator]() { return { i: 0, next() { this.i++; return Promise.resolve({ value: this.i, done: this.i > 2 }); }, return() { log.push('ret'); return Promise.resolve({ done: true }); } }; } };
        async function* dg() { const x = yield* r; log.push('r ' + x); }
        const out = [];
        for await (const v of dg()) out.push(v);
        const it = dg();
        const a = await it.next(), b = await it.return('R');
        JSON.stringify([log, out, a, b])
"#,
        r#"[["get","next1","sync","t1","v 1","next2","t2","v promise","next3","t3","v 3","next4","t4","end","t5","t6","t7","r 3","ret"],[1,2],{"value":1,"done":false},{"done":true}]"#,
    );
}

#[test]
fn async_generators_in_array_from_and_spread() {
    // Not iterable: `Array.from` takes it as an array-like without a
    // length, spreading it (or any other non-iterable) is a TypeError
    // worded as node words it.
    as_node(
        r#"
        async function* g() { yield 1; yield 2; }
        const r = [];
        r.push(JSON.stringify(Array.from(g())), JSON.stringify(Array.from(g(), (x) => x * 2)));
        const x = g(); const o = { m: g, p: g() };
        for (const f of [() => [...g()], () => [...x], () => [...o.m()], () => [...o.p], () => [...o['p']], () => Math.max(...x), () => [...5], () => [...{}], () => new Set(x), () => [...null], () => [...o[0]]]) {
          try { f(); r.push('ok'); } catch (e) { r.push(e.name + ': ' + e.message); }
        }
        JSON.stringify(r)
"#,
        r#"["[]","[]","TypeError: g is not a function or its return value is not iterable","TypeError: x is not iterable","TypeError: o.m is not a function or its return value is not iterable","TypeError: o.p is not iterable","TypeError: o.p is not iterable","TypeError: Spread syntax requires ...iterable[Symbol.iterator] to be a function","TypeError: 5 is not iterable","TypeError: {} is not iterable","TypeError: object is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: null is not iterable","TypeError: o[0] is not iterable"]"#,
    );
}

#[test]
fn array_pattern_defaults_run_in_order() {
    // Declarations, parameters and `for … of` bindings: each item taken,
    // its default (or nested pattern) done, then the next item; the
    // iterator closed when not exhausted, and when a default throws.
    as_node(
        r#"
        const log = [];
        function* gen(n) { try { for (let i = 1; i <= n; i++) { log.push('y' + i); yield i === 2 || i === 3 ? undefined : i; } } finally { log.push('fin'); } }
        const f = (s) => (log.push(s), s);
        const [a, b = f('b'), [c, d = f('d')] = f(['c']), , ...r] = gen(6);
        log.push('|');
        let [p = f('p')] = gen(1);
        log.push('|');
        try { const [q, w = (() => { throw 'bad'; })()] = gen(5); } catch (e) { log.push('caught ' + e); }
        log.push('|');
        function params(x, [y = f('y'), z] = f([]), { k = f('k') } = {}) { return [x, y, z, k]; }
        const pr = params(1, gen(3));
        log.push('|');
        const fs = []; for (const [i, j = f('j' + i)] of [[1], [2, 3]]) fs.push(i, j);
        const [h1, , h3 = 'h'] = 'ab';
        const [{ m } = { m: f('m') }] = [];
        JSON.stringify([log, a, b, c, d, r, p, pr, fs, h1, h3, m])
"#,
        r#"[["y1","y2","b","y3",["c"],"d","y4","y5","y6","fin","|","y1","fin","|","y1","y2","fin","caught bad","|","y1","y2","fin","k","|","j1","m"],1,"b","c","d",[5,6],1,[1,1,null,"k"],[1,"j1",2,3],"a","h","m"]"#,
    );
}

#[test]
fn postfix_gives_the_old_value_as_a_number() {
    // Names and members; strings, booleans, `null`, `undefined`, objects
    // (`valueOf`, `[Symbol.toPrimitive]` with the hint "number"), prefix too.
    as_node(
        r#"
        const r = [];
        let s = '1'; r.push(s++, s, s--, s);
        const o = { valueOf() { r.push('vo'); return 7; } }; let u = o; r.push(u++, u);
        let w = o; r.push(++w, w);
        const tp = { [Symbol.toPrimitive](h) { r.push(h); return '3'; } }; let t = tp; r.push(t--, t);
        const m = { x: '3', y: { z: true } }; r.push(m.x++, m.x, m.y.z--, m.y.z, m['x']--, m.x);
        const arr = ['9', null]; r.push(arr[0]++, arr[0], arr[1]++, arr[1]);
        let b = false; r.push(b++, b); let un; r.push(String(un++)); let nl = null; r.push(nl--, nl);
        let big = 9007199254740991; r.push(big++, big);
        let i = 0; for (let k = 0; k < 3; k++) i++; r.push(i);
        JSON.stringify(r)
"#,
        r#"[1,2,2,1,"vo",7,8,"vo",8,8,"number",3,2,3,4,1,0,4,3,9,10,0,1,0,1,"NaN",0,-1,9007199254740991,9007199254740992,3]"#,
    );
}

#[test]
fn object_rest_leaves_out_computed_keys() {
    // Declarations, assignments, parameters, `for … of` bindings: the
    // computed key evaluated in its turn, its property left out of the
    // rest; with defaults and nested patterns; symbol keys.
    as_node(
        r#"
        const log = [];
        const k = () => (log.push('key'), 'b');
        const sym = Symbol('s');
        const o = { a: 1, b: 2, c: 3, get g() { log.push('get g'); return 5; } };
        const { [k()]: v, ...rest } = o;
        let v2, rest2; ({ [k()]: v2, ...rest2 } = o);
        function f({ [k()]: v3 = 'dflt', a: { x } = { x: 'xx' }, ...r3 }) { return [v3, x, r3]; }
        const { [sym]: sv, ['a']: av, [1 + 1]: nv, ...r4 } = { [sym]: 4, a: 1, 2: 'two', b: 2 };
        const { [k()]: { deep } } = { b: { deep: 'D' } };
        for (const { [k()]: lv, ...lr } of [{ a: 9, b: 8 }]) log.push(lv, JSON.stringify(lr));
        const n = 'c'; const { [n]: cc } = o;
        JSON.stringify([log, v, rest, v2, rest2, f(o), f({ c: 1 }), sv, av, nv, r4, deep, cc])
"#,
        r#"[["key","get g","key","get g","key","key",8,"{\"a\":9}","key","get g","key"],2,{"a":1,"c":3,"g":5},2,{"a":1,"c":3,"g":5},[2,null,{"c":3,"g":5}],["dflt","xx",{"c":1}],4,1,"two",{"b":2},"D",3]"#,
    );
}

#[test]
fn for_await_and_pattern_defaults_suspend_through_bytes() {
    // Tool calls in a custom async iterator's `next()` and `return()`, in
    // the loop's body, in a declaration's and a parameter's default (the
    // generator stepped around them, closed after), in a computed key and
    // in a `valueOf` that `c++` calls. Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
        const log = [];
        const ai = { [Symbol.asyncIterator]() { let i = 0; return { next() { i++; return Promise.resolve({ value: ext(i), done: i > 3 }); }, return() { log.push('ret ' + ext(9)); return Promise.resolve({ done: true }); } }; } };
        async function main() {
          const out = [];
          for await (const v of ai) { out.push(v + ext(1)); }
          for await (const v of ai) { if (v === ext(2)) break; out.push(v); }
          function* g() { try { yield undefined; log.push('g2'); yield 5; log.push('g3'); yield 6; } finally { log.push('g fin ' + ext(3)); } }
          const [a = ext(4), b = ext(5)] = g();
          const { [`k${ext(1)}`]: kv, ...kr } = { k10: 1, k20: 2 };
          let c = { valueOf() { return ext(7); } }; const old = c++;
          function p([x = ext(8)] = []) { return x; }
          return [out, a, b, kv, kr, old, c, p()];
        }
        const r = await main();
        JSON.stringify([log, r])
"#,
    );
    assert_eq!((v.to_js_string(), calls), (r#"[["ret 90","g2","g fin 30"],[[20,30,40,10],40,5,1,{"k20":2},70,71,80]]"#.to_string(), 17));
}

// ── 0023: Array.fromAsync, node's TypeErrors, symbol keys in spread and rest, toString tags ──

#[test]
fn array_from_async() {
    // Async iterables, sync iterables (their items awaited), array-likes,
    // `mapFn` (and its `this`) awaited in order; a promise, rejected for a
    // non-callable `mapFn`, `null`/`undefined` items, a rejected item or a
    // throwing `mapFn` (which closes the iterator); in node's turns.
    as_node(
        r#"
        const log = [];
        async function* ag() { yield 1; log.push('ag2'); yield Promise.resolve(2); yield 3; }
        function* sg() { yield Promise.resolve('a'); yield 'b'; }
        const r = [];
        r.push(await Array.fromAsync(ag()), await Array.fromAsync([Promise.resolve(1), 2, Promise.resolve(3)]), await Array.fromAsync(sg(), (v, i) => v + i));
        r.push(await Array.fromAsync({ length: 2, 0: Promise.resolve('x'), 1: 'y' }), await Array.fromAsync(ag(), async (v) => v * 10), await Array.fromAsync(new Set([1, Promise.resolve(5)])));
        r.push(await Array.fromAsync('ab'), await Array.fromAsync({ [Symbol.asyncIterator]() { let i = 0; return { next() { i++; return Promise.resolve({ value: i, done: i > 2 }); } }; } }));
        r.push(await Array.fromAsync(new Map([[1, 2]])), await Array.fromAsync({ length: 0 }), await Array.fromAsync({}), await Array.fromAsync(5));
        r.push(await Array.fromAsync([1, 2], function (v) { return this.k + v; }, { k: 10 }));
        r.push(Array.fromAsync([1]) instanceof Promise, typeof Array.fromAsync);
        for (const f of [() => Array.fromAsync(null), () => Array.fromAsync(undefined), () => Array.fromAsync([1], 5), () => Array.fromAsync([Promise.reject('rej')]), () => Array.fromAsync([1, 2], (v) => { if (v === 2) throw 'mf'; return v; })]) {
          try { await f(); r.push('ok'); } catch (e) { r.push(typeof e === 'string' ? 'caught ' + e : e.name + ': ' + e.message); }
        }
        const closed = [];
        const it = { [Symbol.iterator]() { return { i: 0, next() { this.i++; return { value: this.i, done: false }; }, return() { closed.push('ret'); return {}; } }; } };
        try { await Array.fromAsync(it, (v) => { if (v === 2) throw 'stop'; return v; }); } catch (e) { closed.push(e); }
        const order = [];
        async function* og() { order.push('a1'); yield 1; order.push('a2'); yield 2; }
        Promise.resolve().then(() => order.push('t1')).then(() => order.push('t2')).then(() => order.push('t3')).then(() => order.push('t4')).then(() => order.push('t5')).then(() => order.push('t6')).then(() => order.push('t7')).then(() => order.push('t8')).then(() => order.push('t9')).then(() => order.push('t10'));
        Array.fromAsync(og()).then((v) => order.push('og ' + v));
        Array.fromAsync([1, Promise.resolve(2)], (v) => { order.push('m' + v); return v; }).then((v) => order.push('arr ' + v));
        Array.fromAsync({ length: 1, 0: 'x' }).then((v) => order.push('like ' + v));
        order.push('sync');
        for (let i = 0; i < 12; i++) await null;
        JSON.stringify([r, log, closed, order])
"#,
        r#"[[[1,2,3],[1,2,3],["a0","b1"],["x","y"],[10,20,30],[1,5],["a","b"],[1,2],[[1,2]],[],[],[],[11,12],true,"function","TypeError: Cannot read properties of null (reading 'Symbol(Symbol.asyncIterator)')","TypeError: Cannot read properties of undefined (reading 'Symbol(Symbol.asyncIterator)')","TypeError: 5 is not a function","caught rej","caught mf"],["ag2","ag2"],["ret","stop"],["a1","sync","t1","t2","a2","m1","like x","t3","t4","t5","m2","t6","og 1,2","t7","t8","t9","arr 1,2","t10"]]"#,
    );
}

#[test]
fn type_errors_are_worded_as_node_words_them() {
    // Calls and `new` of what is not a function or constructor (the callee
    // as V8 writes it), reading and setting on `null`/`undefined` and
    // primitives, getter-only properties, `const`, symbols as numbers,
    // what is not iterable (named by V8's rules for each place, else
    // V8's message naming the value), destructuring `null`/`undefined`.
    as_node(
        r#"
        const r = [];
        const t = (f) => { try { f(); r.push('ok'); } catch (e) { r.push(e.name + ': ' + e.message); } };
        const o = { a: 1, p: {}, n: null, f: 5, m() { return 1; } }; let u; const c = 1; function f() { return 1; } const arrow = () => 1;
        async function* ag() {} const x = ag(); class K { get x() { return 1; } } const k = new K(); const g = { get x() { return 1; } };
        // calls and new
        t(() => u()); t(() => o.f()); t(() => o.zz()); t(() => o['f']()); t(() => f()()); t(() => o.m()()); t(() => [f][0]()()); t(() => o?.zz()); t(() => o[1]()); t(() => 'abc'()); t(() => (o.a + 1)()); t(() => (o.a ? u : u)());
        t(() => new o.f()); t(() => new arrow()); t(() => new u()); t(() => new o()); t(() => new (f())()); t(() => new o.p.q()); t(() => new Math.max()); t(() => new Object().x.y);
        // reading and setting on null/undefined, getters only, constants
        t(() => o.n.x); t(() => u.x); t(() => u[0]); t(() => o.n['k']); t(() => o.a.b.c); t(() => { const s = Symbol('q'); null[s]; });
        t(() => { o.n.x = 1; }); t(() => { u.y = 1; }); t(() => { u[0] = 1; }); t(() => { const n = 5; n.x = 1; }); t(() => { 'str'.y = 1; });
        t(() => { k.x = 1; }); t(() => { g.x = 2; }); t(() => { c = 2; });
        // symbols as numbers and strings
        t(() => { const s = Symbol(); s + 1; }); t(() => { let s = Symbol(); s++; }); t(() => { let s = Symbol(); --s; }); t(() => { const s = Symbol(); s * 2; }); t(() => { const s = Symbol(); -s; }); t(() => { const s = Symbol(); s < 1; }); t(() => { let s = Symbol(); s += 1; }); t(() => { const s = Symbol(); Number(s); }); t(() => { const s = Symbol(); s | 0; }); t(() => { const s = Symbol(); s + 'a'; }); t(() => `${Symbol()}`);
        // not iterable: for...of, new Set/Map, spread, declarations, assignments, parameters
        t(() => { for (const v of 5) {} }); t(() => { for (const v of o) {} }); t(() => { for (const v of u) {} }); t(() => { for (const v of o.p) {} }); t(() => { for (const v of x) {} }); t(() => { for (const v of ag()) {} }); t(() => { for (const v of o.m()) {} }); t(() => { for (const v of null) {} }); t(() => { for (const v of (o.a ? o : o)) {} }); t(() => { for (const v of o.a + 1) {} });
        t(() => new Set(5)); t(() => new Set(true)); t(() => new Map(o)); t(() => new Set(x)); t(() => new Set(f)); t(() => new Set(1.5)); t(() => new Map([1]));
        t(() => [...(o.a + 1)]); t(() => [...{ a: 1, b: 2 }]); t(() => [...[o.a, , 2].length]); t(() => [...(o.a ? o.p : 1)]); t(() => [...-1]); t(() => [...!o]); t(() => [...new f()]); t(() => [...o?.p]); t(() => [...o[o.a + 1]]); t(() => [...'s'.length]); t(() => [...(() => 1)]); t(() => [...x]); t(() => Math.max(...o.p));
        t(() => { const [a] = o; }); t(() => { const [a] = 5; }); t(() => { const [a] = u; }); t(() => { const [a] = x; }); t(() => { const [a] = ag(); }); t(() => { const [a] = o.p; }); t(() => { const [a = 1, b] = o; }); t(() => { const [a] = null; });
        t(() => { let a; [a] = 5; }); t(() => { let a; [a] = o; }); t(() => { function h([a]) {} h(u); }); t(() => { function h([a]) {} h(5); });
        // destructuring null and undefined
        t(() => { const { a } = null; }); t(() => { const { a } = u; }); t(() => { const { a } = o.p.q; }); t(() => { const {} = null; }); t(() => { const { a: { b } } = { a: null }; }); t(() => { function h({ a }) {} h(); }); t(() => { function h({ a }) {} h(null); }); t(() => { let a; ({ a } = null); }); t(() => { const { [f()]: a } = u; }); t(() => { const { ...a } = null; });
        JSON.stringify(r)
"#,
        r#"["TypeError: u is not a function","TypeError: o.f is not a function","TypeError: o.zz is not a function","TypeError: o.f is not a function","TypeError: f(...) is not a function","TypeError: o.m(...) is not a function","TypeError: [f][0](...) is not a function","TypeError: o?.zz is not a function","TypeError: o[1] is not a function","TypeError: \"abc\" is not a function","TypeError: (o.a + 1) is not a function","TypeError: (intermediate value)(intermediate value)(intermediate value) is not a function","TypeError: o.f is not a constructor","TypeError: arrow is not a constructor","TypeError: u is not a constructor","TypeError: o is not a constructor","TypeError: f(...) is not a constructor","TypeError: o.p.q is not a constructor","TypeError: Math.max is not a constructor","TypeError: Cannot read properties of undefined (reading 'y')","TypeError: Cannot read properties of null (reading 'x')","TypeError: Cannot read properties of undefined (reading 'x')","TypeError: Cannot read properties of undefined (reading '0')","TypeError: Cannot read properties of null (reading 'k')","TypeError: Cannot read properties of undefined (reading 'c')","TypeError: Cannot read properties of null (reading 'Symbol(q)')","TypeError: Cannot set properties of null (setting 'x')","TypeError: Cannot set properties of undefined (setting 'y')","TypeError: Cannot set properties of undefined (setting '0')","TypeError: Cannot create property 'x' on number '5'","TypeError: Cannot create property 'y' on string 'str'","TypeError: Cannot set property x of #<K> which has only a getter","TypeError: Cannot set property x of #<Object> which has only a getter","TypeError: Assignment to constant variable.","TypeError: Cannot convert a Symbol value to a number","TypeError: Cannot convert a Symbol value to a number","TypeError: Cannot convert a Symbol value to a number","TypeError: Cannot convert a Symbol value to a number","TypeError: Cannot convert a Symbol value to a number","TypeError: Cannot convert a Symbol value to a number","TypeError: Cannot convert a Symbol value to a number","TypeError: Cannot convert a Symbol value to a number","TypeError: Cannot convert a Symbol value to a number","TypeError: Cannot convert a Symbol value to a string","TypeError: Cannot convert a Symbol value to a string","TypeError: 5 is not iterable","TypeError: o is not iterable","TypeError: u is not iterable","TypeError: o.p is not iterable","TypeError: x is not iterable","TypeError: ag is not a function or its return value is not iterable","TypeError: o.m is not a function or its return value is not iterable","TypeError: null is not iterable","TypeError: object is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: (o.a + 1) is not iterable","TypeError: number 5 is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: boolean true is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: object is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: object is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: function is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: number 1.5 is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: Iterator value 1 is not an entry object","TypeError: (o.a + 1) is not iterable","TypeError: {(intermediate value)(intermediate value)} is not iterable","TypeError: [o.a,(intermediate value),2].length is not iterable","TypeError: (intermediate value)(intermediate value)(intermediate value) is not iterable","TypeError: -1 is not iterable","TypeError: (!o) is not iterable","TypeError: f is not a function or its return value is not iterable","TypeError: (intermediate value) is not iterable","TypeError: o[(o.a + 1)] is not iterable","TypeError: \"s\".length is not iterable","TypeError: (intermediate value) is not iterable","TypeError: x is not iterable","TypeError: Spread syntax requires ...iterable[Symbol.iterator] to be a function","TypeError: o is not iterable","TypeError: 5 is not iterable","TypeError: u is not iterable","TypeError: x is not iterable","TypeError: ag is not a function or its return value is not iterable","TypeError: object is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: o is not iterable","TypeError: null is not iterable","TypeError: number 5 is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: object is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: undefined is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: number 5 is not iterable (cannot read property Symbol(Symbol.iterator))","TypeError: Cannot destructure property 'a' of 'null' as it is null.","TypeError: Cannot destructure property 'a' of 'u' as it is undefined.","TypeError: Cannot destructure property 'a' of 'o.p.q' as it is undefined.","TypeError: Cannot destructure 'null' as it is null.","TypeError: Cannot read properties of null (reading 'b')","TypeError: Cannot destructure property 'a' of 'undefined' as it is undefined.","TypeError: Cannot destructure property 'a' of 'object null' as it is null.","TypeError: Cannot destructure property 'a' of 'null' as it is null.","TypeError: Cannot destructure 'u' as it is undefined.","TypeError: Cannot destructure 'null' as it is null."]"#,
    );
}

#[test]
fn async_iterators_close_and_sync_iterators_as_node() {
    // `[Symbol.asyncIterator]()` giving a sync iterator (a built-in one, a
    // generator) is stepped as given: its results awaited, not its values;
    // a `for await` over a sync iterable takes the wrapper's turns, done
    // too; a `return()` (sync or async) giving no object is a TypeError
    // when the loop or pattern is left normally (not on a throw); what is
    // not async iterable is worded as node words it.
    as_node(
        r#"
        const log = [];
        const syncRet = { [Symbol.asyncIterator]() { return [Promise.resolve('p1'), 2][Symbol.iterator](); } };
        const genRet = { [Symbol.asyncIterator]() { return (function* () { yield Promise.resolve('gp'); yield 3; })(); } };
        const badRet = { [Symbol.asyncIterator]() { return { next() { return Promise.resolve({ value: 1, done: false }); }, return() { return 5; } }; } };
        const badRet2 = { [Symbol.asyncIterator]() { return { next() { return Promise.resolve({ value: 1, done: false }); }, return() { return Promise.resolve(7); } }; } };
        const sbad = { [Symbol.iterator]() { return { next() { return { value: 1, done: false }; }, return() { return 5; } }; } };
        Promise.resolve().then(() => log.push('t1')).then(() => log.push('t2')).then(() => log.push('t3')).then(() => log.push('t4')).then(() => log.push('t5')).then(() => log.push('t6')).then(() => log.push('t7'));
        async function main() {
          for await (const v of syncRet) log.push(v instanceof Promise ? 'promise' : v);
          for await (const v of genRet) log.push(v instanceof Promise ? 'promise' : v);
          for await (const v of []) log.push('never');
          log.push('empty');
          for (const f of [async () => { for await (const v of badRet) break; }, async () => { for await (const v of badRet2) break; }, async () => { for await (const v of sbad) break; }, async () => { for (const v of sbad) break; }, async () => { const [a] = sbad; }, async () => { const [a, b = 2] = sbad; },
            async () => { for await (const v of 5) {} }, async () => { for await (const v of {}) {} }, async () => { for await (const v of null) {} }, async () => { for (const v of sbad) throw 'thrown'; }]) {
            try { await f(); log.push('ok'); } catch (e) { log.push(typeof e === 'string' ? e : e.name + ': ' + e.message); }
          }
        }
        await main();
        JSON.stringify(log)
"#,
        r#"["t1","promise","t2",2,"t3","t4","promise","t5",3,"t6","t7","empty","TypeError: Iterator result 5 is not an object","TypeError: Iterator result 7 is not an object","TypeError: Iterator result 5 is not an object","TypeError: Iterator result 5 is not an object","TypeError: Iterator result 5 is not an object","TypeError: Iterator result 5 is not an object","TypeError: 5 is not async iterable","TypeError: {} is not async iterable","TypeError: Cannot read properties of null (reading 'Symbol(Symbol.asyncIterator)')","thrown"]"#,
    );
}

#[test]
fn computed_keys_convert_objects() {
    // An object as a key (object literals, members read and assigned, `in`,
    // class members, destructuring) is converted by its
    // `[Symbol.toPrimitive]("string")`, `toString` or `valueOf`, in order; a
    // symbol it gives stays a symbol.
    as_node(
        r#"
        const log = [];
        const k = { toString() { log.push('ts'); return 'kk'; } };
        const p = { [Symbol.toPrimitive](h) { log.push(h); return 'pp'; } };
        const v = { valueOf() { log.push('vo'); return 3; }, toString() { log.push('ts2'); return 'tt'; } };
        const sk = { [Symbol.toPrimitive]() { return Symbol.iterator; } };
        const o = { [k]: 1, [p]: 2, [v]: 3, [[1, 2]]: 4, [{}]: 5, [null]: 6, [1.5]: 7 };
        const q = {}; q[k] = 8; q[p] = 9; const z = q[k]; const z2 = o[p]; const has = k in o;
        class C { [k]() { return "m"; } } class D { static [p]() { return "s"; } }
        const arr = ['a', 'b']; const idx = { toString() { return '1'; } };
        const { [k]: d1, ...rest } = o;
        const w = { [sk]: 'sym' };
        JSON.stringify([log, o, z, z2, q, has, new C().kk(), D.pp(), arr[idx], d1, rest, w[Symbol.iterator], { [k]: 1, ...{} }])
"#,
        r#"[["ts","string","ts2","ts","string","ts","string","ts","ts","string","ts","ts"],{"kk":1,"pp":2,"tt":3,"1,2":4,"[object Object]":5,"null":6,"1.5":7},8,2,{"kk":8,"pp":9},true,"m","s","b",1,{"pp":2,"tt":3,"1,2":4,"[object Object]":5,"null":6,"1.5":7},"sym",{"kk":1}]"#,
    );
}

#[test]
fn symbol_keys_are_copied_by_spread_assign_and_rest() {
    // Own symbol-keyed properties are copied by `{ ...o }` and
    // `Object.assign` and kept by object rest (a computed symbol key taken
    // is left out), but are still not in `Object.keys`, entries or JSON;
    // `Object.getOwnPropertySymbols`.
    as_node(
        r#"
        const s = Symbol('s'); const t = Symbol('t');
        const o = { a: 1, [s]: 2 };
        const sp = { ...o }; const as = Object.assign({}, o, { [t]: 3 }); const { a, ...rest } = o; let r2; ({ a: r2, ...r2 } = o);
        const { [s]: taken, ...noS } = o;
        const later = { ...o, [s]: 'over' };
        JSON.stringify([sp[s], as[s], as[t], rest[s], r2[s], taken, noS[s], later[s], Object.keys(sp), JSON.stringify(sp), Object.entries(as), Object.getOwnPropertySymbols(as).map(String), Object.getOwnPropertySymbols(o)[0] === s, Object.getOwnPropertySymbols({}).length, Object.getOwnPropertySymbols([]).length, typeof Object.getOwnPropertySymbols, { ...{ [Symbol.iterator]: 1 } }[Symbol.iterator], Object.assign({}, { [s]: 1 }, null, { b: 2 })[s]])
"#,
        r#"[2,2,3,2,2,2,null,"over",["a"],"{\"a\":1}",[["a",1]],["Symbol(s)","Symbol(t)"],true,0,0,"function",1,1]"#,
    );
}

#[test]
fn to_string_tags_as_node() {
    // `String(x)` and `Object.prototype.toString.call(x)` of async
    // generators, generators, Maps, Sets, promises, symbols, iterators,
    // `Math`, `JSON`, functions, and a `[Symbol.toStringTag]` (own or
    // inherited data).
    as_node(
        r#"
        async function* ag() {} function* sg() {} const ts = Object.prototype.toString;
        JSON.stringify([String(ag()), String(sg()), `${ag()}`, '' + sg(), ts.call(ag()), ts.call(sg()), ts.call(new Map()), ts.call(new Set()), ts.call(Promise.resolve()), String(Promise.resolve()), String(new Map()), String(new Set()), ts.call([]), ts.call(null), ts.call(undefined), ts.call(1), ts.call('s'), ts.call(true), ts.call(() => 1), ts.call(class {}), ts.call(new Error('x')), ts.call(new TypeError('q')), ts.call(Symbol()), ts.call({ [Symbol.toStringTag]: 'Mine' }), String({ [Symbol.toStringTag]: 'Mine' }), `${Object.create({ [Symbol.toStringTag]: 'Inherited' })}`, ts.call(new (class Foo {})()), ts.call([].values()), ts.call(new Map().entries()), ts.call(new Set().values()), ts.call(Math), ts.call(JSON), String(Math), typeof Symbol.toStringTag, String(Symbol.toStringTag), ts.call({}), ts.call(Object.create(null)), ts.call(f => f), ts.call(Array), ts.call(ts.bind(null))])
"#,
        r#"["[object AsyncGenerator]","[object Generator]","[object AsyncGenerator]","[object Generator]","[object AsyncGenerator]","[object Generator]","[object Map]","[object Set]","[object Promise]","[object Promise]","[object Map]","[object Set]","[object Array]","[object Null]","[object Undefined]","[object Number]","[object String]","[object Boolean]","[object Function]","[object Function]","[object Error]","[object Error]","[object Symbol]","[object Mine]","[object Mine]","[object Inherited]","[object Object]","[object Array Iterator]","[object Map Iterator]","[object Set Iterator]","[object Math]","[object JSON]","[object Math]","symbol","Symbol(Symbol.toStringTag)","[object Object]","[object Object]","[object Function]","[object Function]","[object Function]"]"#,
    );
}

#[test]
fn array_from_async_suspends_through_bytes() {
    // Tool calls in an async iterator's `next()`, in `mapFn` (plain and
    // `async`), in a generator's body and in an array-like's getter, inside
    // `Array.fromAsync`. Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
        const ai = { [Symbol.asyncIterator]() { let i = 0; return { next() { i++; return Promise.resolve({ value: ext(i), done: i > 2 }); } }; } };
        function* g() { yield ext(3); yield 4; }
        const a = await Array.fromAsync(ai, (v, i) => v + ext(i + 1));
        const b = await Array.fromAsync(g(), async (v) => ext(v));
        const c = await Array.fromAsync({ length: 2, get 0() { return ext(5); }, 1: Promise.resolve(6) });
        JSON.stringify([a, b, c])
"#,
    );
    assert_eq!((v.to_js_string(), calls), (r#"[[20,40],[300,40],[50,6]]"#.to_string(), 9));
}

// ── 0024: class fields, private names, static blocks, number formatting, for…in, delete, V8's messages ──

#[test]
fn array_from_async_by_computed_name() {
    // `Array.fromAsync` is there however it is reached (a computed name, a
    // variable).
    as_node(
        r#"
        const name = 'from' + 'Async';
        const f = Array[name];
        const a = await Array[name]([1, Promise.resolve(2)]);
        const b = await f.call(Array, [3]);
        JSON.stringify([typeof f, a, b])
"#,
        r#"["function",[1,2],[3]]"#,
    );
}

#[test]
fn class_fields_and_static_blocks_as_node() {
    // Instance fields (named, computed, without a value) defined in source order
    // with the instance as `this` (arrows in them keep it), before a base
    // class's constructor body and right after `super(…)` in a derived one (also
    // with the implicit constructor); static fields and blocks run once the
    // class is made (its name bound); computed keys evaluated in source order
    // with the methods'; `super.x` in a field; fields of a class made by a
    // factory; of a subclass of `Error`.
    as_node(
        r#"
        const log = [];
        const k = (n) => { log.push('key ' + n); return n; };
        class A {
          static [k('s1')]() { return 's1'; }
          [k('m1')]() { return 'm1'; }
          x = (log.push('x init ' + typeof this), 1);
          [k('f1')] = 'f1v';
          y;
          static sy = (log.push('static sy ' + A.name), 2);
          static { log.push('static block ' + this.sy); }
          arrow = () => this.x;
          constructor(z) { log.push('ctor ' + this.x + ' ' + z); this.z = z; }
        }
        const a = new A(9);
        log.push(JSON.stringify(a), Object.keys(a).join(), a.arrow.call(null), a.f1, a.y === undefined && 'y' in a, A.s1(), a.m1(), A.sy);
        class B extends A {
          w = (log.push('B field ' + this.x), 'w');
          constructor() { log.push('B before super'); super(1); log.push('B after super ' + this.w); }
        }
        log.push(JSON.stringify(new B()));
        class C extends A { c = 1; }
        log.push(JSON.stringify(new C(2)));
        class D { static count = 0; id = ++D.count; }
        new D(); new D();
        log.push(D.count, new D().id);
        class E { ['a' + 'b'] = 1; 'quoted' = 2; 3 = 'three'; static ['s' + 1] = 's1'; }
        log.push(JSON.stringify(new E()), E.s1);
        class Base { greet() { return 'hi'; } }
        class Kid extends Base { msg = super.greet() + '!'; static make = () => new Kid(); }
        const factory = (n) => class { v = n * 2; };
        const K1 = factory(1), K2 = factory(2);
        class Ord { a = this.b; b = 2; c = this.b + 1; }
        class Err2 extends Error { code = 'E1'; }
        const e = new Err2('boom');
        log.push(Kid.make().msg, new K1().v, new K2().v, JSON.stringify(new Ord()), e.message, e.code, e instanceof Error);
        JSON.stringify(log)
"#,
        r#"["key s1","key m1","key f1","static sy A","static block 2","x init object","ctor 1 9","{\"x\":1,\"f1\":\"f1v\",\"z\":9}","x,f1,y,arrow,z",1,"f1v",true,"s1","m1",2,"B before super","x init object","ctor 1 1","B field 1","B after super w","{\"x\":1,\"f1\":\"f1v\",\"z\":1,\"w\":\"w\"}","x init object","ctor 1 2","{\"x\":1,\"f1\":\"f1v\",\"z\":2,\"c\":1}",2,3,"{\"3\":\"three\",\"ab\":1,\"quoted\":2}","s1","hi!",2,4,"{\"b\":2,\"c\":3}","boom","E1",true]"#,
    );
}

#[test]
fn class_members_in_order_and_not_enumerable() {
    // Computed keys of methods and fields (static or not) evaluated in source
    // order; class methods, getters and symbol-keyed ones not enumerable (not
    // copied by spread); symbol-keyed getters and setters (an object literal's
    // too) run.
    as_node(
        r#"
        const log = [];
        const s = Symbol('s');
        class C { static [(log.push('a'), 'a')]() {} [(log.push('b'), 'b')]() {} static [(log.push('c'), 'c')] = 1; [(log.push('d'), 'd')] = 2; [s]() { return 1; } static [s]() {} get g() { return 1; } *[Symbol.iterator]() { yield 1; } }
        const c = new C(); c.own = 1;
        const spreadProto = { ...C.prototype }; const spreadClass = { ...C };
        log.push(Object.keys(c).join(), Object.getOwnPropertySymbols(spreadClass).length, Object.getOwnPropertySymbols(spreadProto).length, Object.getOwnPropertySymbols(C.prototype).length, Object.keys(C.prototype).length, Object.keys(spreadClass).join(), C.prototype.propertyIsEnumerable(s), ({ [s]: 1 }).propertyIsEnumerable(s), [...c].join());
        const o = { get [s]() { return 'got'; }, set [s](v) { log.push('set ' + v); } };
        o[s] = 5;
        log.push(o[s]);
        JSON.stringify(log)
"#,
        r#"["a","b","c","d","d,own",0,0,2,0,"c",false,true,"1","set 5","got"]"#,
    );
}

#[test]
fn compound_assignment_converts_keys_twice() {
    // `o[k] += v`, `o[k]++`, `--o[k]` and the logical assignments convert an
    // object key when they read it and again when they assign it (after the
    // right side), as V8 does; plain assignments and patterns once.
    as_node(
        r#"
        const log = []; const k = { toString() { log.push('ts'); return 'a'; } }; const o = { a: 1 };
        o[k] += (log.push('rhs'), 1); log.push('|'); o[k]++; log.push('|'); --o[k]; log.push('|'); o[k] ??= 5; log.push('|'); o[k] ||= 5; log.push('|'); o[k] &&= 2; log.push('|'); o[k] = 7; log.push('|'); [o[k]] = [3]; log.push('|'); ({ x: o[k] } = { x: 4 }); log.push('|'); o[k] *= 2;
        JSON.stringify([log.join(','), o])
"#,
        r#"["ts,rhs,ts,|,ts,ts,|,ts,ts,|,ts,|,ts,|,ts,ts,|,ts,|,ts,|,ts,|,ts,ts",{"a":8}]"#,
    );
}

#[test]
fn for_in_and_delete() {
    // `for … in` (own and inherited enumerable string keys, each once; arrays'
    // and strings' indices; nothing for `null`; labels) and `delete`; array-
    // index keys listed first, ascending, as in JavaScript.
    as_node(
        r#"
        const o = { a: 1, b: 2, [Symbol('s')]: 3 };
        const c = Object.create(o); c.own = 1; c.a = 5;
        class P { x = 1; m() {} static s = 2; }
        const r = [];
        for (const k in o) r.push(k);
        for (const k in c) r.push(k);
        for (const k in new P()) r.push(k);
        for (const k in [10, 20]) r.push(typeof k + k);
        for (const k in 'ab') r.push(k);
        for (const k in null) r.push('never');
        for (let k in P) r.push(k);
        for (const k in { 2: 'b', z: 1, 1: 'a' }) r.push(k);
        let key; for (key in { z: 1 }) r.push(key);
        const d = { p: 1, q: 2, r: 3 }; delete d.q; const del = delete d['r']; r.push(JSON.stringify(d), del, delete d.nope, Object.keys(d).join());
        const arr = [1, 2, 3]; delete arr[1]; r.push(arr.length, JSON.stringify(arr));
        const s = Symbol('t'); const e = { [s]: 1 }; delete e[s]; r.push(e[s] === undefined);
        const g = { get x() { return 1; } }; delete g.x; r.push('x' in g);
        outer: for (const k in { a: 1, b: 2 }) { for (const j in { c: 1 }) { if (k === 'a') continue outer; r.push(k + j); } }
        try { delete null.x; } catch (err) { r.push(err.name + ': ' + err.message); }
        const counts = {}; for (const w of ['b', 'a', 'b', '10', '9']) counts[w] = (counts[w] || 0) + 1;
        r.push(JSON.stringify(counts), Object.keys(JSON.parse('{"x":1,"2":2,"1":3}')).join());
        JSON.stringify(r)
"#,
        r#"["a","b","own","a","b","x","string0","string1","0","1","s","1","2","z","z","{\"p\":1}",true,true,"p",3,"[1,null,3]",true,false,"bc","TypeError: Cannot convert undefined or null to object","{\"9\":1,\"10\":1,\"b\":2,\"a\":1}","1,2,x"]"#,
    );
}

#[test]
fn methods_are_not_constructors() {
    // Methods (of classes and object literals, getters, statics), arrows,
    // `async` functions and generators are no constructors (V8's `TypeError`);
    // they (but generators) have no `prototype`.
    as_node(
        r#"
        const r = []; const t = (f) => { try { f(); r.push('ok'); } catch (e) { r.push(e.name + ': ' + e.message); } };
        const o = { m() {}, get g() { return 1; }, f: function () {}, a: () => 1, async am() {}, *gm() {} };
        class A { m() {} static s() {} }
        const a = new A();
        async function af() {} function* gf() {} const ag = async function* () {};
        t(() => new o.m()); t(() => new a.m()); t(() => new A.s()); t(() => new o.a()); t(() => new af()); t(() => new gf()); t(() => new ag()); t(() => new o.am()); t(() => new o.gm()); t(() => new o.f());
        r.push(typeof o.m.prototype, typeof o.f.prototype, typeof af.prototype, typeof gf.prototype);
        JSON.stringify(r)
"#,
        r#"["TypeError: o.m is not a constructor","TypeError: a.m is not a constructor","TypeError: A.s is not a constructor","TypeError: o.a is not a constructor","TypeError: af is not a constructor","TypeError: gf is not a constructor","TypeError: ag is not a constructor","TypeError: o.am is not a constructor","TypeError: o.gm is not a constructor","ok","undefined","object","undefined","object"]"#,
    );
}

#[test]
fn numbers_as_javascript_writes_them() {
    // Numbers as JavaScript writes them (`1e+21`, `1e-7`, `-0` as `0`), and
    // `toFixed`, `toPrecision`, `toExponential`, `toString(radix)`,
    // `toLocaleString('en-US', …)`, `valueOf`, a boolean's `toString`; their
    // `RangeError`s; `Object.is`.
    as_node(
        r#"
        const r = [];
        const xs = [0, -0, 1, -1, 0.5, 2.5, -2.5, 1.005, 1.255, 0.1, 0.000001, 1e-7, 1.23e-18, 1e21, 1.5e21, 123456789.123, 2 ** 53, 2 ** 70, 255 / 7, -1e-10, 5e-324, 1.7976931348623157e308, 0.1 + 0.2, 1234.5678, 99.995, 9.995, 0.045, 1e20];
        for (const x of xs) {
          r.push([String(x), x.toFixed(2), x.toFixed(0), x.toPrecision(3), x.toExponential(2), x.toExponential(), x.toString(2), x.toString(16), x.toString(36), x.toLocaleString('en-US'), x.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 }), JSON.stringify(x), `${x}`].join(' '));
        }
        r.push([(1).toFixed(20), (0.1).toFixed(20), (123.456).toFixed(10), (1e-10).toPrecision(2), (123456).toPrecision(2), (0.00001234).toPrecision(2), (true).toString(), (5).valueOf(), (1 / 3).toString(3), (-255).toString(16), (0.5).toString(36), NaN.toFixed(2), Infinity.toString(2), 1 / -0, Object.is(-0, 0), JSON.stringify({ [1e21]: 1, [1.5]: 2 })].join(' '));
        for (const f of [() => (1).toFixed(101), () => (1).toPrecision(0), () => (1).toString(1), () => (1).toString(37)]) { try { f(); } catch (e) { r.push(e.name + ': ' + e.message); } }
        r.join('\n')
"#,
        r#"0 0.00 0 0.00 0.00e+0 0e+0 0 0 0 0 0.00 0 0
0 0.00 0 0.00 0.00e+0 0e+0 0 0 0 -0 -0.00 0 0
1 1.00 1 1.00 1.00e+0 1e+0 1 1 1 1 1.00 1 1
-1 -1.00 -1 -1.00 -1.00e+0 -1e+0 -1 -1 -1 -1 -1.00 -1 -1
0.5 0.50 1 0.500 5.00e-1 5e-1 0.1 0.8 0.i 0.5 0.50 0.5 0.5
2.5 2.50 3 2.50 2.50e+0 2.5e+0 10.1 2.8 2.i 2.5 2.50 2.5 2.5
-2.5 -2.50 -3 -2.50 -2.50e+0 -2.5e+0 -10.1 -2.8 -2.i -2.5 -2.50 -2.5 -2.5
1.005 1.00 1 1.00 1.00e+0 1.005e+0 1.00000001010001111010111000010100011110101110000101 1.0147ae147ae14 1.06ha2voha2i 1.005 1.01 1.005 1.005
1.255 1.25 1 1.25 1.25e+0 1.255e+0 1.01000001010001111010111000010100011110101110000101 1.4147ae147ae14 1.96ha2voha2i 1.255 1.26 1.255 1.255
0.1 0.10 0 0.100 1.00e-1 1e-1 0.0001100110011001100110011001100110011001100110011001101 0.1999999999999a 0.3lllllllllm 0.1 0.10 0.1 0.1
0.000001 0.00 0 0.00000100 1.00e-6 1e-6 0.000000000000000000010000110001101111011110100000101101011110110110001101 0.000010c6f7a0b5ed8d 0.0001ogs5wo29m8 0 0.00 0.000001 0.000001
1e-7 0.00 0 1.00e-7 1.00e-7 1e-7 0.0000000000000000000000011010110101111111001010011010101111001010111101001 0.000001ad7f29abcaf48 0.000061oezo085tl 0 0.00 1e-7 1e-7
1.23e-18 0.00 0 1.23e-18 1.23e-18 1.23e-18 0.000000000000000000000000000000000000000000000000000000000001011010110000100000101100001000010100100010111000111 0.0000000000000016b082c2148b8e 0.000000000005ttcx5y55sh 0 0.00 1.23e-18 1.23e-18
1e+21 1e+21 1e+21 1.00e+21 1.00e+21 1e+21 1101100011010111001001101011011100010111011110101000000000000000000000 3635c9adc5dea00000 5v1j4f4ds7c000 1,000,000,000,000,000,000,000 1,000,000,000,000,000,000,000.00 1e+21 1e+21
1.5e+21 1.5e+21 1.5e+21 1.50e+21 1.50e+21 1.5e+21 10100010101000010101110100001001010100011001101111100000000000000000000 5150ae84a8cdf00000 8skaomokoaw000 1,500,000,000,000,000,000,000 1,500,000,000,000,000,000,000.00 1.5e+21 1.5e+21
123456789.123 123456789.12 123456789 1.23e+8 1.23e+8 1.23456789123e+8 111010110111100110100010101.0001111101111100111011011 75bcd15.1f7ced8 21i3v9.4feor 123,456,789.123 123,456,789.12 123456789.123 123456789.123
9007199254740992 9007199254740992.00 9007199254740992 9.01e+15 9.01e+15 9.007199254740992e+15 100000000000000000000000000000000000000000000000000000 20000000000000 2gosa7pa2gw 9,007,199,254,740,992 9,007,199,254,740,992.00 9007199254740992 9007199254740992
1.1805916207174113e+21 1.1805916207174113e+21 1.1805916207174113e+21 1.18e+21 1.18e+21 1.1805916207174113e+21 10000000000000000000000000000000000000000000000000000000000000000000000 400000000000000000 6x5kxtvuwik000 1,180,591,620,717,411,300,000 1,180,591,620,717,411,300,000.00 1.1805916207174113e+21 1.1805916207174113e+21
36.42857142857143 36.43 36 36.4 3.64e+1 3.642857142857143e+1 100100.0110110110110110110110110110110110110110110111 24.6db6db6db6dc 10.fffffffffn 36.429 36.43 36.42857142857143 36.42857142857143
-1e-10 -0.00 -0 -1.00e-10 -1.00e-10 -1e-10 -0.00000000000000000000000000000000011011011111001101111111011001110101111011110110111011 -0.000000006df37f675ef6ec -0.0000007u3zudtyhc3 -0 -0.00 -1e-10 -1e-10
5e-324 0.00 0 4.94e-324 4.94e-324 5e-324 0.000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000001 0.00000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000004 0.0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000003 0 0.00 5e-324 5e-324
1.7976931348623157e+308 1.7976931348623157e+308 1.7976931348623157e+308 1.80e+308 1.80e+308 1.7976931348623157e+308 1111111111111111111111111111111111111111111111111111100000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000 fffffffffffff800000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000 1a1e4vngaiqo0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000 179,769,313,486,231,570,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000 179,769,313,486,231,570,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000,000.00 1.7976931348623157e+308 1.7976931348623157e+308
0.30000000000000004 0.30 0 0.300 3.00e-1 3.0000000000000004e-1 0.0100110011001100110011001100110011001100110011001101 0.4cccccccccccd 0.asssssssssv 0.3 0.30 0.30000000000000004 0.30000000000000004
1234.5678 1234.57 1235 1.23e+3 1.23e+3 1.2345678e+3 10011010010.100100010101101101010111001111101010101101 4d2.915b573eab4 ya.kfv9yqdpm 1,234.568 1,234.57 1234.5678 1234.5678
99.995 100.00 100 100 1.00e+2 9.9995e+1 1100011.1111111010111000010100011110101110000101001 63.feb851eb852 2r.ztipx4biq 99.995 100.00 99.995 99.995
9.995 9.99 10 9.99 9.99e+0 9.995e+0 1001.1111111010111000010100011110101110000101000111101 9.feb851eb851e8 9.ztipx4bipu 9.995 10.00 9.995 9.995
0.045 0.04 0 0.0450 4.50e-2 4.5e-2 0.00001011100001010001111010111000010100011110101110000101 0.0b851eb851eb85 0.1mbipx4bipx 0.045 0.05 0.045 0.045
100000000000000000000 100000000000000000000.00 100000000000000000000 1.00e+20 1.00e+20 1e+20 1010110101111000111010111100010110101100011000100000000000000000000 56bc75e2d63100000 l3r41ifs0p800 100,000,000,000,000,000,000 100,000,000,000,000,000,000.00 100000000000000000000 100000000000000000000
1.00000000000000000000 0.10000000000000000555 123.4560000000 1.0e-10 1.2e+5 0.000012 true 5 0.1 -ff 0.i NaN Infinity -Infinity false {"1e+21":1,"1.5":2}
RangeError: toFixed() digits argument must be between 0 and 100
RangeError: toPrecision() argument must be between 1 and 100
RangeError: toString() radix argument must be between 2 and 36
RangeError: toString() radix argument must be between 2 and 36"#,
    );
}

#[test]
fn private_names_as_node() {
    // Private fields, methods, getters and setters (static ones too), `#x in o`,
    // nested classes' own `#x`; never listed (keys, JSON, spread, symbols); V8's
    // `TypeError`s for an object without them, a private method assigned, an
    // accessor without its half, `in` of a primitive.
    as_node(
        r#"
        const r = []; const t = (f) => { try { r.push(String(f())); } catch (e) { r.push(e.name + ': ' + e.message); } };
        class A {
          #p = 3; static #sp = 5; #m() { return 'pm' + this.#p; } static #sm() { return 'sm'; }
          get #g() { return 'g' + this.#p; } set #s(v) { this.#p = v; }
          static { r.push('block ' + A.#sp + A.#sm()); }
          getP() { return this.#p; } callM() { return this.#m(); } readG() { return this.#g; } writeS(v) { this.#s = v; return this.#p; }
          static has(o) { return #p in o; }
          inc = () => ++this.#p;
          static run(o) {
            t(() => o.#m()); t(() => o.#g); t(() => { o.#s = 1; }); t(() => o.#p); t(() => { o.#p = 2; }); t(() => o.#sm()); t(() => o.#sp);
            t(() => { o.#m = 1; }); t(() => { const a = new A(); a.#m = 5; }); t(() => { const a = new A(); a.#g = 5; }); t(() => { const a = new A(); return a.#s; }); t(() => #p in 5);
          }
        }
        const a = new A();
        t(() => a.getP()); t(() => a.callM()); t(() => a.readG()); t(() => a.writeS(7)); t(() => A.has(a)); t(() => A.has({})); t(() => a.inc());
        t(() => JSON.stringify(a)); t(() => Object.keys(a).join()); t(() => Object.getOwnPropertySymbols(a).length); t(() => JSON.stringify({ ...a }).length);
        A.run({});
        const B = class { #m() {} static run(o) { t(() => o.#m()); } }; B.run({});
        class Outer { #x = 'outer'; static peek(o) { class Inner { #x = 'inner'; static get(i) { return i.#x; } } return o.#x + Inner.get(new Inner()); } }
        t(() => Outer.peek(new Outer()));
        t(() => 'x' in 'abc'); t(() => 'x' in null);
        JSON.stringify(r)
"#,
        r#"["block 5sm","3","pm3","g3","7","true","false","8","{}","inc","0","2","TypeError: Receiver must be an instance of class A","TypeError: Receiver must be an instance of class A","TypeError: Receiver must be an instance of class A","TypeError: Cannot read private member #p from an object whose class did not declare it","TypeError: Cannot write private member #p to an object whose class did not declare it","TypeError: Receiver must be class A","TypeError: Cannot read private member #sp from an object whose class did not declare it","TypeError: Receiver must be an instance of class A","TypeError: Private method '#m' is not writable","TypeError: '#g' was defined without a setter","TypeError: '#s' was defined without a getter","TypeError: Cannot use 'in' operator to search for '#p' in 5","TypeError: Receiver must be an instance of class anonymous","outerinner","TypeError: Cannot use 'in' operator to search for 'x' in abc","TypeError: Cannot use 'in' operator to search for 'x' in null"]"#,
    );
}

#[test]
fn to_string_tag_getters_and_function_tags() {
    // A `[Symbol.toStringTag]` getter (own, inherited, an object literal's; one
    // giving no string) runs for `String(x)`, template literals, `+` and
    // `Object.prototype.toString`; `async` functions, generators and async
    // generators have their own tags.
    as_node(
        r#"
        const ts = Object.prototype.toString;
        class T { get [Symbol.toStringTag]() { return 'Tee'; } }
        class U extends T {}
        const lit = { get [Symbol.toStringTag]() { return 'Lit'; } };
        const bad = { get [Symbol.toStringTag]() { return 5; } };
        JSON.stringify([String(new T()), ts.call(new T()), `${new T()}`, '' + new U(), ts.call(lit), String(bad), ts.call(async () => 1), ts.call(async function () {}), ts.call(function* () {}), ts.call(async function* () {}), ts.call(() => 1), ts.call(function () {}), ts.call(class {}), ts.call({ m() {} }.m)])
"#,
        r#"["[object Tee]","[object Tee]","[object Tee]","[object Tee]","[object Lit]","[object Object]","[object AsyncFunction]","[object AsyncFunction]","[object GeneratorFunction]","[object AsyncGeneratorFunction]","[object Function]","[object Function]","[object Function]","[object Function]"]"#,
    );
}

#[test]
fn typescript_parameter_properties() {
    // TypeScript's parameter properties (assigned first, then the fields, after
    // `super(…)` in a derived class); `declare` and abstract fields and abstract
    // methods left out; `(o as T).x = v` and `o!.y = v` as targets.
    as_node(
        r#"
        class Svc { private count: number = 0; readonly tag?: string; constructor(private readonly name: string, public level = 1) { this.count++; } describe(): string { return `${this.name}:${this.level}:${this.count}`; } }
        class Sub extends Svc { extra: string[] = []; constructor(n: string, protected z: number) { super(n, 2); this.extra.push('e' + this.z); } }
        abstract class Sh { abstract area(): number; declare kind: string; label = 'shape'; }
        class Sq extends Sh { constructor(public side: number) { super(); } area() { return this.side ** 2; } }
        const obj: any = {}; (obj as any).x = 1; obj!.y = 2;
        JSON.stringify([new Svc('a').describe(), new Sub('x', 7).describe(), new Sub('x', 7), new Sq(3), new Sq(3).area(), obj])
"#,
        r#"["a:1:1","x:2:1",{"name":"x","level":2,"count":1,"z":7,"extra":["e7"]},{"label":"shape","side":3},9,{"x":1,"y":2}]"#,
    );
}

#[test]
fn v8_messages_m() {
    // V8's wording: `.for` for what a `for … of` binding pattern destructures, a
    // template literal as its substitutions, `null[Symbol.iterator]`, an object
    // literal with a computed key in `for … of`, an iterator whose `next` is no
    // function, a `[Symbol.iterator]()` giving no object.
    as_node(
        r#"
        const r = []; const t = (f) => { try { f(); r.push('ok'); } catch (e) { r.push(e.message); } };
        let u; const o = { a: 1, n: null }; const x = 5;
        t(() => { for (const { a } of [null]) {} });
        t(() => { for (const [a] of [null]) {} });
        t(() => { for (const { a } of [u]) {} });
        t(() => { let a; for ({ a } of [null]) {} });
        t(() => { const [{ a }] = [null]; });
        t(() => { const { p: { a } } = { p: u }; });
        t(() => { const { p: [a] } = { p: 5 }; });
        t(() => { const [[a]] = [5]; });
        t(() => { function h([{ a }]) {} h([null]); });
        t(() => { for (const v of `a${x}`.length) {} });
        t(() => { [...`${x}`.length]; });
        t(() => { const [a] = `${x}`.length; });
        t(() => { `${x}`.length(); });
        t(() => { new `a`.length(); });
        t(() => { for (const v of (1).length) {} });
        t(() => { null[Symbol.iterator]; });
        t(() => { u[Symbol.iterator](); });
        t(() => { o.n[Symbol.iterator]; });
        t(() => { const s = Symbol.iterator; null[s]; });
        t(() => { null[Symbol.asyncIterator]; });
        t(() => { u[Symbol.toPrimitive]; });
        t(() => { for (const v of { [Symbol.iterator]: null }) {} });
        t(() => { for (const v of { [Symbol.iterator]: 5 }) {} });
        t(() => { for (const v of { [Symbol.iterator]() { return 5; } }) {} });
        t(() => { for (const v of { [Symbol.iterator]() { return {}; } }) {} });
        t(() => { const [{ a }, { b }] = [{a: 1}, null]; });
        t(() => { const { a: { b: { c } } } = { a: { b: null } }; });
        t(() => { let a; [{ a }] = [null]; });
        t(() => { let a; ({ p: { a } } = { p: null }); });
        r.join("\n")
"#,
        r#"Cannot destructure property 'a' of '.for' as it is null.
.for is not iterable
Cannot destructure property 'a' of '.for' as it is undefined.
Cannot read properties of null (reading 'a')
Cannot read properties of null (reading 'a')
Cannot read properties of undefined (reading 'a')
{(intermediate value)} is not iterable (cannot read property Symbol(Symbol.iterator))
number 5 is not iterable (cannot read property Symbol(Symbol.iterator))
Cannot read properties of null (reading 'a')
x.length is not iterable
x.length is not iterable
number 1 is not iterable (cannot read property Symbol(Symbol.iterator))
x.length is not a function
"a".length is not a constructor
1.length is not iterable
object null is not iterable (cannot read property Symbol(Symbol.iterator))
undefined is not iterable (cannot read property Symbol(Symbol.iterator))
object null is not iterable (cannot read property Symbol(Symbol.iterator))
object null is not iterable (cannot read property Symbol(Symbol.iterator))
Cannot read properties of null (reading 'Symbol(Symbol.asyncIterator)')
Cannot read properties of undefined (reading 'Symbol(Symbol.toPrimitive)')
object is not iterable (cannot read property Symbol(Symbol.iterator))
object is not iterable (cannot read property Symbol(Symbol.iterator))
Result of the Symbol.iterator method is not an object
undefined is not a function
Cannot read properties of null (reading 'b')
Cannot read properties of null (reading 'c')
Cannot read properties of null (reading 'a')
Cannot read properties of null (reading 'a')"#,
    );
}

#[test]
fn v8_messages_m2() {
    // V8's wording, more of it: an array pattern in the outermost object pattern
    // named by the whole source (`q`, `f(...)`, `{(intermediate value)}`),
    // template literals in members and calls.
    as_node(
        r#"
        const r = []; const t = (f) => { try { f(); r.push('ok'); } catch (e) { r.push(e.message); } };
        let u; const o = { a: 1, n: null }; const x = 5; const q = { p: 5 }; function f() { return q; }
        t(() => { for (const v of { [Symbol.iterator]: undefined }) {} });
        t(() => { const it = { [Symbol.iterator]: 5 }; for (const v of it) {} });
        t(() => { const it = { [Symbol.iterator]: 5 }; [...it]; });
        t(() => { const it = { [Symbol.iterator]: 5 }; const [a] = it; });
        t(() => { const it = { [Symbol.iterator]: undefined }; const [a] = it; });
        t(() => { const { p: [a] } = q; });
        t(() => { const { p: [a] } = f(); });
        t(() => { const { p: { z: [a] } } = { p: { z: 5 } }; });
        t(() => { const [{ p: [a] }] = [{ p: 5 }]; });
        t(() => { const { p: [a] } = { p: null }; });
        t(() => { const { p: [a] = 1 } = { p: 5 }; });
        t(() => { function h({ p: [a] }) {} h({ p: 5 }); });
        t(() => { let a; ({ p: [a] } = { p: 5 }); });
        t(() => { for (const { p: [a] } of [{ p: 5 }]) {} });
        t(() => { for (const [[a]] of [[5]]) {} });
        t(() => { for (const [a] of [5]) {} });
        t(() => { for (const [a] of [u]) {} });
        t(() => { for (const {a} of [5]) {} });
        t(() => { for (const [a, b] of [null]) {} });
        t(() => { for (const {a, b} of [null]) {} });
        t(() => { for (const {} of [null]) {} });
        t(() => { for (const [a] of [{}]) {} });
        t(() => { u[Symbol.iterator] = 1; });
        t(() => { [...`${x}`]; for (const v of `${x}${x}`.length) {} });
        t(() => { for (const v of `${x + 1}`.length) {} });
        t(() => { for (const v of `${o.a}`.length) {} });
        t(() => { for (const v of `a${x}b${o.a}`.length) {} });
        t(() => { [...`${x}`.foo]; });
        t(() => { `${x}`.foo(); });
        t(() => { `a`.foo(); });
        t(() => { (`a` + x).foo(); });
        t(() => { const it = { [Symbol.iterator]() { return {}; } }; [...it]; });
        t(() => { const it = { [Symbol.iterator]() { return { next: 5 }; } }; [...it]; });
        t(() => { const it = { [Symbol.iterator]() { return { next() { return 5; } }; } }; [...it]; });
        t(() => { const it = { [Symbol.iterator]() { return 5; } }; const [a] = it; });
        r.join("\n")
"#,
        r#"object is not iterable (cannot read property Symbol(Symbol.iterator))
it is not iterable
it is not iterable
it is not iterable
it is not iterable
q is not iterable (cannot read property Symbol(Symbol.iterator))
f(...) is not iterable (cannot read property Symbol(Symbol.iterator))
number 5 is not iterable (cannot read property Symbol(Symbol.iterator))
number 5 is not iterable (cannot read property Symbol(Symbol.iterator))
Cannot destructure property 'Symbol(Symbol.iterator)' of '{(intermediate value)}' as it is null.
number 5 is not iterable (cannot read property Symbol(Symbol.iterator))
number 5 is not iterable (cannot read property Symbol(Symbol.iterator))
{(intermediate value)} is not iterable (cannot read property Symbol(Symbol.iterator))
.for is not iterable (cannot read property Symbol(Symbol.iterator))
number 5 is not iterable (cannot read property Symbol(Symbol.iterator))
.for is not iterable
.for is not iterable
ok
.for is not iterable
Cannot destructure property 'a' of '.for' as it is null.
Cannot destructure '.for' as it is null.
.for is not iterable
Cannot set properties of undefined (setting 'Symbol(Symbol.iterator)')
xx.length is not iterable
(x + 1).length is not iterable
o.a.length is not iterable
xo.a.length is not iterable
x.foo is not iterable
x.foo is not a function
"a".foo is not a function
("a" + x).foo is not a function
it is not iterable
it is not iterable
Iterator result 5 is not an object
Result of the Symbol.iterator method is not an object"#,
    );
}

#[test]
fn v8_messages_m3() {
    // V8's wording, more of it: spreads of iterators whose `next` is no function
    // (an array literal names its source, a call its callee), `Array.from` of a
    // `[Symbol.iterator]` that is no function.
    as_node(
        r#"
        const r = []; const t = (f) => { try { f(); r.push('ok'); } catch (e) { r.push(e.message); } };
        let u; const o = { a: 1, n: null }; const x = 5; const k = 'a';
        t(() => { [...{ [k]: 1 }]; });
        t(() => { [...{ a: 1, [k]: 2 }]; });
        t(() => { [...{ a() {} }]; });
        t(() => { [...{ ...o }]; });
        t(() => { [...{ get a() { return 1; } }]; });
        t(() => { [...{ a }]; var a; });
        t(() => { for (const v of { [k]: 1 }) {} });
        t(() => { const [z] = { [k]: 1 }; });
        t(() => { ({ [k]: 1 }).foo(); });
        t(() => { const it = { [Symbol.iterator]() { return { next: 5 }; } }; for (const v of it) {} });
        t(() => { const it = { [Symbol.iterator]() { return { next: 5 }; } }; const [a] = it; });
        t(() => { const it = { [Symbol.iterator]() { return {}; } }; for (const v of it) {} });
        t(() => { const it = { [Symbol.iterator]() { return {}; } }; const [a] = it; });
        t(() => { const it = { [Symbol.iterator]() { return {}; } }; let a; [a] = it; });
        t(() => { const it = { [Symbol.iterator]() { return {}; } }; new Set(it); });
        t(() => { const it = { [Symbol.iterator]() { return {}; } }; Array.from(it); });
        t(() => { const it = { [Symbol.iterator]() { return {}; } }; Math.max(...it); });
        t(() => { const it = { [Symbol.iterator]() { return 5; } }; for (const v of it) {} });
        t(() => { const it = { [Symbol.iterator]() { return 5; } }; [...it]; });
        t(() => { const it = { [Symbol.iterator]() { return 5; } }; new Map(it); });
        t(() => { const it = { [Symbol.iterator]() { return { next() { return 5; } }; } }; for (const v of it) {} });
        t(() => { const { p: [a] } = { p: u }; });
        t(() => { const { p: [a], q: [b] } = { p: [1], q: 5 }; });
        t(() => { const { p: [a] } = o.n; });
        t(() => { let a; for ([a] of [5]) {} });
        t(() => { let a; for ({ a } of [null]) {} });
        t(() => { for (let [a] of [5]) {} });
        t(() => { for (const [a] of new Set([5])) {} });
        t(() => { const it = { [Symbol.iterator]: 5 }; new Set(it); });
        t(() => { const it = { [Symbol.iterator]: 5 }; Array.from(it); });
        t(() => { const it = { [Symbol.iterator]: null }; [...it]; });
        r.join("\n")
"#,
        r#"{(intermediate value)} is not iterable
{(intermediate value)(intermediate value)} is not iterable
{(intermediate value)} is not iterable
{(intermediate value)} is not iterable
{(intermediate value)} is not iterable
{(intermediate value)} is not iterable
object is not iterable (cannot read property Symbol(Symbol.iterator))
{(intermediate value)} is not iterable
{(intermediate value)}.foo is not a function
number 5 is not a function
number 5 is not a function
undefined is not a function
undefined is not a function
undefined is not a function
undefined is not a function
undefined is not a function
Math.max is not a function
Result of the Symbol.iterator method is not an object
Result of the Symbol.iterator method is not an object
Result of the Symbol.iterator method is not an object
Iterator result 5 is not an object
Cannot destructure property 'Symbol(Symbol.iterator)' of '{(intermediate value)}' as it is undefined.
{(intermediate value)(intermediate value)} is not iterable (cannot read property Symbol(Symbol.iterator))
Cannot destructure property 'p' of 'o.n' as it is null.
number 5 is not iterable (cannot read property Symbol(Symbol.iterator))
Cannot read properties of null (reading 'a')
.for is not iterable
.for is not iterable
object is not iterable (cannot read property Symbol(Symbol.iterator))
%Array%.from requires that the property of the first argument, items[Symbol.iterator], when exists, be a function
it is not iterable"#,
    );
}

#[test]
fn v8_messages_m4() {
    // V8's wording for array patterns of declarations: object literals,
    // functions, conditionals, unary operators and `this` named; members, binary
    // operators and sequences by their value; nested in the outermost object
    // pattern, defaults, rests and computed keys.
    as_node(
        r#"
        const r = []; const t = (f) => { try { f(); r.push('ok'); } catch (e) { r.push(e.message); } };
        let u; const o = { a: 1, n: null, p: {} }; const x = 5; const k = 'a'; class Foo {}
        t(() => { const [a] = { a: 1 }; });
        t(() => { const [a] = {}; });
        t(() => { const [a] = () => 1; });
        t(() => { const [a] = (1, x); });
        t(() => { const [a] = x ? o : o; });
        t(() => { const [a] = !x; });
        t(() => { const [a] = -x; });
        t(() => { const [a] = x + 1; });
        t(() => { const [a] = new Foo(); });
        t(() => { const [a] = o.p; });
        t(() => { const [a] = o['p']; });
        t(() => { const [a] = this; });
        t(() => { const [a, ...b] = { a: 1 }; });
        t(() => { const [a = 1] = { a: 1 }; });
        t(() => { let a; [a] = { a: 1 }; });
        t(() => { let a; [a] = x; });
        t(() => { let a; [a] = o.p; });
        t(() => { const { p: [a] } = { p: 5 }, z = 1; });
        t(() => { const { p: [a] } = o; });
        t(() => { const { a: [z] } = o; });
        t(() => { const { p: [a] } = o.p.q ?? { p: 1 }; });
        t(() => { const { p: [a] } = { p: 1, ...o }; });
        t(() => { const { p: [a, b = 1] } = { p: 5 }; });
        t(() => { const { p: [...a] } = { p: 5 }; });
        t(() => { const { [k]: [a] } = { a: 5 }; });
        t(() => { const { p: [a], ...rest } = { p: 5 }; });
        r.join("\n")
"#,
        r#"{(intermediate value)} is not iterable
{} is not iterable
(intermediate value) is not iterable
number 5 is not iterable (cannot read property Symbol(Symbol.iterator))
(intermediate value)(intermediate value)(intermediate value) is not iterable
(!x) is not iterable
(-x) is not iterable
number 6 is not iterable (cannot read property Symbol(Symbol.iterator))
Foo is not a function or its return value is not iterable
object is not iterable (cannot read property Symbol(Symbol.iterator))
object is not iterable (cannot read property Symbol(Symbol.iterator))
this is not iterable
{(intermediate value)} is not iterable
{(intermediate value)} is not iterable
object is not iterable (cannot read property Symbol(Symbol.iterator))
number 5 is not iterable (cannot read property Symbol(Symbol.iterator))
object is not iterable (cannot read property Symbol(Symbol.iterator))
{(intermediate value)} is not iterable (cannot read property Symbol(Symbol.iterator))
o is not iterable (cannot read property Symbol(Symbol.iterator))
o is not iterable (cannot read property Symbol(Symbol.iterator))
(o.p.q ?? {(intermediate value)}) is not iterable (cannot read property Symbol(Symbol.iterator))
{(intermediate value)(intermediate value)} is not iterable (cannot read property Symbol(Symbol.iterator))
{(intermediate value)} is not iterable (cannot read property Symbol(Symbol.iterator))
{(intermediate value)} is not iterable (cannot read property Symbol(Symbol.iterator))
number 5 is not iterable (cannot read property Symbol(Symbol.iterator))
{(intermediate value)} is not iterable (cannot read property Symbol(Symbol.iterator))"#,
    );
}

#[test]
fn class_members_suspend_through_bytes() {
    // Tool calls in instance fields (a base class's, a private one, a
    // derived class's after `super(…)`), a static field, a static block, a
    // `[Symbol.toStringTag]` getter, a private method, an arrow made in a
    // field, a key's `toString` (twice for `+=`) and a symbol-keyed getter.
    // Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
        const log = [];
        class A {
          x = ext(1);
          static s = ext(2);
          static { log.push(ext(3)); }
          #p = ext(4);
          get [Symbol.toStringTag]() { return 'T' + ext(5); }
          #m() { return ext(6) + this.#p; }
          call() { return this.#m(); }
          f = () => ext(this.x);
        }
        class B extends A { y = ext(7) + this.x; constructor() { super(); log.push(this.y); } }
        const b = new B();
        const k = { toString() { return 'k' + ext(8); } };
        const o = { k80: 1 };
        o[k] += 1;
        const sym = Symbol('g'); const g = { get [sym]() { return ext(9); } };
        JSON.stringify([b.x, A.s, log, String(b), b.call(), b.f(), b.y, o, g[sym]])
"#,
    );
    assert_eq!((v.to_js_string(), calls), (r#"[10,20,[30,80],"[object T50]",100,100,80,{"k80":2},90]"#.to_string(), 11));
}
#[test]
fn array_methods_from_the_end_and_copying() {
    // `findLast`, `findLastIndex`, `reduceRight` (indices counting back),
    // `toSorted`, `toReversed`, `with`, `toSpliced`, `flat(depth)`, `new
    // Array(n)`, `Array(…)` and their errors.
    as_node(
        r#"
        const nums = [5, 3, 8, 1, 9, 2];
        const r = [nums.findLast((n) => n < 5), nums.findLastIndex((n) => n < 5), nums.findLast((n) => n > 100), nums.findLastIndex((n) => n > 100), nums.reduceRight((a, b) => a + '-' + b), [1, 2, 3].reduceRight((acc, x, i) => acc + x * i, 0), nums.toSorted((a, b) => a - b), nums.toSorted(), nums.toReversed(), nums.with(0, 99), nums.with(-1, 0), nums.toSpliced(1, 2, 'a', 'b', 'c'), nums.toSpliced(2), nums];
        const idx = []; nums.findLast((n, i, a) => { idx.push(i + ':' + (a === nums)); return false; });
        r.push(idx, [[1, [2, [3, [4]]]]].flat(), [[1, [2, [3, [4]]]]].flat(2), [[1, [2, [3, [4]]]]].flat(Infinity), [1, [2]].flat(0));
        r.push(new Array(3).fill(0), new Array(2).length, new Array('a', 'b'), Array(3).length, Array(1, 2), [...Array(4).keys()], new Array(), Array.from(new Array(2)));
        for (const f of [() => new Array(-1), () => new Array(1.5), () => nums.with(10, 1), () => [].reduceRight((a, b) => a)]) { try { f(); } catch (e) { r.push(e.name + ': ' + e.message); } }
        JSON.stringify(r)
"#,
        r#"[2,5,null,-1,"2-9-1-8-3-5",8,[1,2,3,5,8,9],[1,2,3,5,8,9],[2,9,1,8,3,5],[99,3,8,1,9,2],[5,3,8,1,9,0],[5,"a","b","c",1,9,2],[5,3],[5,3,8,1,9,2],["5:true","4:true","3:true","2:true","1:true","0:true"],[1,[2,[3,[4]]]],[1,2,[3,[4]]],[1,2,3,4],[1,[2]],[0,0,0],2,["a","b"],3,[1,2],[0,1,2,3],[],[null,null],"RangeError: Invalid array length","RangeError: Invalid array length","RangeError: Invalid index : 10","TypeError: Reduce of empty array with no initial value"]"#,
    );
}

#[test]
fn comparisons_bits_and_number_conversion() {
    // Two strings compare as strings with `<`, `<=`, `>`, `>=` (they compared as
    // numbers: always false); bitwise operators wrap to 32 bits; strings convert
    // to numbers as JavaScript reads them (whitespace, empty, `0x`/`0b`/`0o`,
    // not `inf`); `Math.round` rounds a half up; more of `Math`; `Object.is`.
    as_node(
        r#"
        const r = [];
        r.push('a' < 'b', 'abc' < 'abd', '10' < '9', 'B' < 'a', 'ab' <= 'ab', 'b' > 'a', 'Z' >= 'a', '2' > 1, 'x' < 1, null >= 0, undefined < 1, ['zoe', 'adam', 'bob', 'ève'].sort((a, b) => (a < b ? -1 : 1)).join());
        const big = 2 ** 31; const neg = -5;
        r.push(big | 0, big >>> 0, neg >>> 0, neg >> 1, 1 << 31, ~big, (2 ** 32 + 5) | 0, NaN | 0, Infinity >>> 0, -1 >>> 28);
        const xs = ['', ' 12 ', '0x1f', '0b101', '0o17', '1e3', '.5', '5.', '-3', '+4', 'inf', 'Infinity', '-Infinity', 'NaN', '12px', '1_0', '\n7\t', '1e', '--1', '0x', 'e5', '-.5e-2'];
        r.push(xs.map((x) => [Number(x), +x, x * 1, isNaN(x)]));
        r.push(Math.round(-2.5), Math.round(2.5), Math.round(-0.4), Math.round(0.49999999999999994), Math.round(-3.7), Math.hypot(3, 4, 12), Math.imul(3, 4), Math.clz32(1), Math.fround(5.5), Math.sinh(0), Math.log1p(0), Object.is(NaN, NaN), Object.is(0, -0), Object.is(-0, -0), Object.is('a', 'a'), Object.is({}, {}));
        JSON.stringify(r)
"#,
        r#"[true,true,true,true,true,true,false,true,false,true,false,"adam,bob,zoe,ève",-2147483648,2147483648,4294967291,-3,-2147483648,2147483647,5,0,0,15,[[0,0,0,false],[12,12,12,false],[31,31,31,false],[5,5,5,false],[15,15,15,false],[1000,1000,1000,false],[0.5,0.5,0.5,false],[5,5,5,false],[-3,-3,-3,false],[4,4,4,false],[null,null,null,true],[null,null,null,false],[null,null,null,false],[null,null,null,true],[null,null,null,true],[null,null,null,true],[7,7,7,false],[null,null,null,true],[null,null,null,true],[null,null,null,true],[null,null,null,true],[-0.005,-0.005,-0.005,false]],-2,3,0,0,-4,13,12,31,5.5,0,0,true,false,true,true,false]"#,
    );
}

#[test]
fn json_parse_as_v8() {
    // `JSON.parse` by JSON's grammar, strictly (it took `{bad}` and `[1,]`), its
    // escapes (`\u00e9`, surrogate pairs, `\\n`) decoded, its argument converted
    // to a string, its `SyntaxError`s worded as V8's (positions, lines and
    // columns, the source quoted or cut around the token).
    as_node(
        r#"
        const out = [];
        for (const s of ["{bad}", "", "[1,]", "{\"a\":1,}", "abc", "{\"a\" 1}", "[1 2]", "{\"a\":1 \"b\"}", "\"abc", "1 2", "\"a\tb\"", "\"\\x\"", "[", "{", "{\"a\":", "tru", "01", "1.", "-", "1e", "[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,x]", "x23456789012345678901234567890123456789", "{\"a\":1}\n{", "[\n1,\n]", "nul", "\"\\u12\"", "  ", "NaN", "-Infinity", "[-]", "1}", "[1,2,3,4,5,6,7,8,9,10,x,12,13,14,15,16,17,18,19,20,21,22]"]) {
          try { JSON.parse(s); out.push("ok " + JSON.stringify(s)); } catch (e) { out.push(JSON.stringify(s) + " => " + e.name + ": " + e.message); }
        }
        out.push(JSON.stringify(JSON.parse("{\"a\\u00e9\\n\":\"C:\\\\new\\\\x \\u00e9 \\ud83d\\ude00 \\/ \\b\\f\\r\",\"n\":-1.5e3,\"z\":-0,\"big\":12345678901234567890,\"d\":1.0,\"__proto__\":{\"x\":1},\"e\":[],\"o\":{},\"t\":[true,false,null]}")));
        out.push(JSON.parse(5), JSON.parse(null), JSON.parse('"x"'), JSON.parse(' [1] ').length, Object.keys(JSON.parse('{"__proto__":1}')).join(), JSON.parse('{"a":1,"a":2}').a);
        try { JSON.parse({}); } catch (e) { out.push(e.message); }
        try { JSON.parse(undefined); } catch (e) { out.push(e.message); }
        out.join("\n")
"#,
        r#""{bad}" => SyntaxError: Expected property name or '}' in JSON at position 1 (line 1 column 2)
"" => SyntaxError: Unexpected end of JSON input
"[1,]" => SyntaxError: Unexpected token ']', "[1,]" is not valid JSON
"{\"a\":1,}" => SyntaxError: Expected double-quoted property name in JSON at position 7 (line 1 column 8)
"abc" => SyntaxError: Unexpected token 'a', "abc" is not valid JSON
"{\"a\" 1}" => SyntaxError: Expected ':' after property name in JSON at position 5 (line 1 column 6)
"[1 2]" => SyntaxError: Expected ',' or ']' after array element in JSON at position 3 (line 1 column 4)
"{\"a\":1 \"b\"}" => SyntaxError: Expected ',' or '}' after property value in JSON at position 7 (line 1 column 8)
"\"abc" => SyntaxError: Unterminated string in JSON at position 4 (line 1 column 5)
"1 2" => SyntaxError: Unexpected non-whitespace character after JSON at position 2 (line 1 column 3)
"\"a\tb\"" => SyntaxError: Bad control character in string literal in JSON at position 2 (line 1 column 3)
"\"\\x\"" => SyntaxError: Bad escaped character in JSON at position 2 (line 1 column 3)
"[" => SyntaxError: Unexpected end of JSON input
"{" => SyntaxError: Expected property name or '}' in JSON at position 1 (line 1 column 2)
"{\"a\":" => SyntaxError: Unexpected end of JSON input
"tru" => SyntaxError: Unexpected end of JSON input
"01" => SyntaxError: Unexpected number in JSON at position 1 (line 1 column 2)
"1." => SyntaxError: Unterminated fractional number in JSON at position 2 (line 1 column 3)
"-" => SyntaxError: No number after minus sign in JSON at position 1 (line 1 column 2)
"1e" => SyntaxError: Exponent part is missing a number in JSON at position 2 (line 1 column 3)
"[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,x]" => SyntaxError: Unexpected token 'x', ...",20,21,22,x]" is not valid JSON
"x23456789012345678901234567890123456789" => SyntaxError: Unexpected token 'x', "x234567890"... is not valid JSON
"{\"a\":1}\n{" => SyntaxError: Unexpected non-whitespace character after JSON at position 8 (line 2 column 1)
"[\n1,\n]" => SyntaxError: Unexpected token ']', "[
1,
]" is not valid JSON
"nul" => SyntaxError: Unexpected end of JSON input
"\"\\u12\"" => SyntaxError: Bad Unicode escape in JSON at position 5 (line 1 column 6)
"  " => SyntaxError: Unexpected end of JSON input
"NaN" => SyntaxError: "NaN" is not valid JSON
"-Infinity" => SyntaxError: No number after minus sign in JSON at position 1 (line 1 column 2)
"[-]" => SyntaxError: No number after minus sign in JSON at position 2 (line 1 column 3)
"1}" => SyntaxError: Unexpected non-whitespace character after JSON at position 1 (line 1 column 2)
"[1,2,3,4,5,6,7,8,9,10,x,12,13,14,15,16,17,18,19,20,21,22]" => SyntaxError: Unexpected token 'x', ...",7,8,9,10,x,12,13,14"... is not valid JSON
{"aé\n":"C:\\new\\x é 😀 / \b\f\r","n":-1500,"z":0,"big":12345678901234567000,"d":1,"__proto__":{"x":1},"e":[],"o":{},"t":[true,false,null]}
5

x
1
__proto__
2
"[object Object]" is not valid JSON
"undefined" is not valid JSON"#,
    );
}

#[test]
fn json_stringify_indent_and_to_json() {
    // `JSON.stringify`'s indentation (a number of spaces, at most 10, or a
    // string), and `toJSON(key)` (a class's, an object literal's, one giving
    // `undefined`).
    as_node(
        r#"
        class Money { constructor(c) { this.c = c; } toJSON(key) { return `$${(this.c / 100).toFixed(2)}@${key}`; } }
        const o = { a: [1, { b: 2 }, []], e: {}, m: new Money(1234), list: [new Money(5)], s: 'x', n: null, u: undefined, f() {}, nested: { toJSON() { return { inner: true }; } }, gone: { toJSON() { return undefined; } } };
        JSON.stringify([JSON.stringify(o, null, 2), JSON.stringify(o, null, '\t'), JSON.stringify([], null, 2), JSON.stringify({}, null, 4), JSON.stringify([1, [2, [3]]], null, 1), JSON.stringify(o, null, 20).split('\n')[1], JSON.stringify('s', null, 2), JSON.stringify(new Money(1)), JSON.stringify({ toJSON() { return undefined; } }), JSON.stringify(o, undefined, 'ab')])
"#,
        r#"["{\n  \"a\": [\n    1,\n    {\n      \"b\": 2\n    },\n    []\n  ],\n  \"e\": {},\n  \"m\": \"$12.34@m\",\n  \"list\": [\n    \"$0.05@0\"\n  ],\n  \"s\": \"x\",\n  \"n\": null,\n  \"nested\": {\n    \"inner\": true\n  }\n}","{\n\t\"a\": [\n\t\t1,\n\t\t{\n\t\t\t\"b\": 2\n\t\t},\n\t\t[]\n\t],\n\t\"e\": {},\n\t\"m\": \"$12.34@m\",\n\t\"list\": [\n\t\t\"$0.05@0\"\n\t],\n\t\"s\": \"x\",\n\t\"n\": null,\n\t\"nested\": {\n\t\t\"inner\": true\n\t}\n}","[]","{}","[\n 1,\n [\n  2,\n  [\n   3\n  ]\n ]\n]","          \"a\": [","\"s\"","\"$0.01@\"",null,"{\nab\"a\": [\nabab1,\nabab{\nababab\"b\": 2\nabab},\nabab[]\nab],\nab\"e\": {},\nab\"m\": \"$12.34@m\",\nab\"list\": [\nabab\"$0.05@0\"\nab],\nab\"s\": \"x\",\nab\"n\": null,\nab\"nested\": {\nabab\"inner\": true\nab}\n}"]"#,
    );
}

#[test]
fn optional_chains_short_circuit() {
    // A `?.` on `null` or `undefined` ends the whole chain (`a?.b.c`, calls and
    // computed members in it, their arguments not evaluated); parentheses end a
    // chain.
    as_node(
        r#"
        const u = { profile: { emails: [], f: null, g() { return { h: 1 }; } }, s: undefined, arr: null };
        const r = [u.s?.a.b.c, u.s?.a.b(), u.s?.[0].x, u.profile?.emails?.[0]?.x.y, u.arr?.map((x) => x.y).join(), u.profile.f?.().z, u.profile.nope?.(1).x, u.s?.a?.b, typeof u.s?.a.b, u?.profile.emails.length, [1].map((x) => u.s?.k ?? x), u.profile?.g().h, u.profile.g?.().h];
        let n = 0; const side = () => { n++; return 1; }; u.s?.[side()].z; u.s?.a(side()); r.push(n);
        const f = (o) => o?.a.b ?? 'dflt'; r.push(f(null), f({ a: { b: 2 } }), f({ a: { b: null } }));
        try { (u.s?.a).b; } catch (e) { r.push(e.message); }
        try { u.profile.nope.x?.y; } catch (e) { r.push(e.message); }
        JSON.stringify(r)
"#,
        r#"[null,null,null,null,null,null,null,null,"undefined",0,[1],1,1,0,"dflt",2,"dflt","Cannot read properties of undefined (reading 'b')","Cannot read properties of undefined (reading 'x')"]"#,
    );
}

#[test]
fn strings_by_characters_and_locale_compare() {
    // String methods count characters, not bytes (a non-ASCII string could
    // panic), and take their position arguments; `split`'s limit; `codePointAt`,
    // `String.fromCharCode`/`fromCodePoint`; `localeCompare` close to ICU's root
    // collation (base letters, then accents, then case; `numeric`,
    // `sensitivity`).
    as_node(
        r#"
        const s = 'héllo wörld';
        const r = [s.length, s.indexOf('l'), s.lastIndexOf('l'), s.slice(1, 4), s.slice(-3), s.substring(2, 5), s.substr(1, 3), s.indexOf('o', 5), s.lastIndexOf('o', 5), s.includes('ö', 8), s.startsWith('llo', 2), s.endsWith('hé', 2), s.charAt(1), s.at(-1), s.split('ö'), s.padStart(13, 'é'), 'abc'.indexOf('', 1), 'aXbXc'.split('X', 2), 'abc'.split(), 'x'.codePointAt(0), 'é'.charCodeAt(0), String.fromCharCode(72, 105), String.fromCodePoint(233, 128512)];
        const people = ['Zoe', 'adam', 'Bob', 'Ève', 'émile', 'Emil', 'bob', 'item10', 'item9', 'Item2', '_x', '10', '9', 'a b', 'ab'];
        r.push([...people].sort((a, b) => a.localeCompare(b)), [...people].sort((a, b) => a.localeCompare(b, undefined, { numeric: true })), 'a'.localeCompare('B'), 'b'.localeCompare('a'), 'a'.localeCompare('a'), 'a'.localeCompare('A'), 'é'.localeCompare('e'), 'é'.localeCompare('E', undefined, { sensitivity: 'base' }), 'a'.localeCompare('A', 'en', { sensitivity: 'accent' }));
        JSON.stringify(r)
"#,
        r#"[11,2,9,"éll","rld","llo","éll",-1,4,false,true,true,"é","d",["héllo w","rld"],"ééhéllo wörld",1,["a","b"],["abc"],120,233,"Hi","é😀",["_x","10","9","a b","ab","adam","bob","Bob","Emil","émile","Ève","item10","Item2","item9","Zoe"],["_x","9","10","a b","ab","adam","bob","Bob","Emil","émile","Ève","Item2","item9","item10","Zoe"],-1,1,0,-1,1,0,0]"#,
    );
}

#[test]
fn typescript_enums() {
    // TypeScript enums as TypeScript compiles them: numbered on (from an
    // initializer too), numbers mapped back to names, string members,
    // initializers seeing earlier members, `const enum`, `declare enum`.
    as_node(
        r#"
        enum Color { Red, Green = 5, Blue }
        enum Dir { Up = 'UP', Down = 'DOWN' }
        enum Mixed { A = 1, B = A * 2, C, 'with space' = 9 }
        const enum K { X = 3 }
        declare enum Ambient { Z }
        function paint(c: Color): string { return Color[c]; }
        JSON.stringify([Color, Dir, Mixed, K.X, paint(Color.Blue), Object.keys(Dir), Color.Green, Mixed['with space'], typeof Color])
"#,
        r#"[{"0":"Red","5":"Green","6":"Blue","Red":0,"Green":5,"Blue":6},{"Up":"UP","Down":"DOWN"},{"1":"A","2":"B","3":"C","9":"with space","A":1,"B":2,"C":3,"with space":9},3,"Blue",["Up","Down"],5,9,"object"]"#,
    );
}

#[test]
fn uri_functions_and_object_helpers() {
    // `encodeURIComponent`, `encodeURI`, `decodeURIComponent`, `decodeURI` (a
    // malformed one a `URIError`), `Object.getOwnPropertyDescriptor`,
    // `Object.hasOwn`, `Object.getOwnPropertyNames`.
    as_node(
        r#"
        const r = [encodeURIComponent('a b&c/é?=#😀'), decodeURIComponent('%C3%A9%20x%2F'), encodeURI('http://x.y/a b?q=1&é#f'), decodeURI('%3F%20%C3%A9'), typeof encodeURIComponent, [' x', 'y&'].map(encodeURIComponent)];
        try { decodeURIComponent('%'); } catch (e) { r.push(e.name + ' ' + e.message + ' ' + (e instanceof Error) + ' ' + (e instanceof URIError)); }
        const s = Symbol('s');
        class C { m() {} get g() { return 1; } }
        r.push(Object.getOwnPropertyDescriptor({ a: 1 }, 'a'), typeof Object.getOwnPropertyDescriptor({ get g() { return 1; } }, 'g').get, Object.getOwnPropertyDescriptor([7], 0), Object.getOwnPropertyDescriptor([], 'length'), Object.getOwnPropertyDescriptor({}, 'x') === undefined, Object.getOwnPropertyDescriptor({ [s]: 2 }, s), Object.getOwnPropertyDescriptor(C.prototype, 'm').enumerable, Object.getOwnPropertyDescriptor(C.prototype, 'g').enumerable);
        r.push(Object.hasOwn({ a: 1 }, 'a'), Object.hasOwn({ a: 1 }, 'b'), Object.getOwnPropertyNames({ b: 1, a: 2 }), Object.getOwnPropertyNames([1, 2]), Object.getOwnPropertyNames(C.prototype));
        JSON.stringify(r)
"#,
        r#"["a%20b%26c%2F%C3%A9%3F%3D%23%F0%9F%98%80","é x/","http://x.y/a%20b?q=1&%C3%A9#f","%3F é","function",["%20x","y%26"],"URIError URI malformed true true",{"value":1,"writable":true,"enumerable":true,"configurable":true},"function",{"value":7,"writable":true,"enumerable":true,"configurable":true},{"value":0,"writable":true,"enumerable":false,"configurable":false},true,{"value":2,"writable":true,"enumerable":true,"configurable":true},false,false,true,false,["b","a"],["0","1","length"],["constructor","m","g"]]"#,
    );
}

#[test]
fn callbacks_and_to_json_suspend_through_bytes() {
    // Tool calls in `findLast`'s, `findLastIndex`'s, `reduceRight`'s and
    // `toSorted`'s callbacks, in a `toJSON` and in a `localeCompare` sort's
    // comparator. Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
        const xs = [1, 2, 3];
        const a = xs.findLast((x) => ext(x) > 15);
        const b = xs.findLastIndex((x) => ext(x) < 15);
        const c = xs.reduceRight((acc, x) => acc + ext(x), 0);
        const d = xs.toSorted((p, q) => ext(q) - ext(p));
        const e = JSON.stringify({ t: { toJSON() { return ext(7); } } }, null, 1);
        const f = ['b', 'a'].sort((p, q) => (ext(1) && p.localeCompare(q)));
        JSON.stringify([a, b, c, d, xs, e, f])
"#,
    );
    // (0025: a merge sort compares 3 items twice, not three times.)
    assert_eq!((v.to_js_string(), calls), (r#"[3,0,60,[3,2,1],[1,2,3],"{\n \"t\": 70\n}",["a","b"]]"#.to_string(), 1 + 3 + 3 + 4 + 1 + 1));
}
#[test]
fn builtins_as_callbacks() {
    // The built-in functions as callbacks: `String`/`Number` running an object's
    // own conversions, `Object.keys`/`values`/`entries`, `Math.abs`,
    // `Number.isInteger`, `JSON.parse`, `Array.isArray`, `encodeURIComponent`.
    as_node(
        r#"
        class P { constructor(n) { this.n = n; } toString() { return 'P' + this.n; } valueOf() { return this.n * 10; } }
        const ps = [new P(1), new P(2)];
        const objs = [{ a: 1, b: 2 }, { c: 3 }];
        JSON.stringify([ps.map(String), ps.map(Number), objs.flatMap(Object.keys), objs.map(Object.values), objs.map(Object.entries), [-1, 2.5].map(Math.abs), ['1', '2'].map(Number), [1.5, 2].map(Number.isInteger), ['[1]', '{"a":2}'].map(JSON.parse), [72, 105].map((c) => String.fromCharCode(c)), [[1], 2].map(Array.isArray), ['a', 'b'].map(encodeURIComponent)])
"#,
        r#"[["P1","P2"],[10,20],["a","b","c"],[[1,2],[3]],[[["a",1],["b",2]],[["c",3]]],[1,2.5],[1,2],[false,true],[[1],{"a":2}],["H","i"],[true,false],["a","b"]]"#,
    );
}

#[test]
fn loose_equality_as_node() {
    // `==` and `!=` are JavaScript's loose equality (they were `===`): `null`
    // and `undefined` equal each other only, numbers, strings and booleans
    // compare as numbers, an object with a primitive by its conversion (its own
    // `valueOf`/`toString` run), objects and symbols by identity.
    as_node(
        r#"
        const o = {}; const s = Symbol('s'); const p = { valueOf() { return 42; } }; const t = { toString() { return 'x'; } };
        const pairs = [[undefined, null], [null, 0], [undefined, 0], ['', 0], ['1', 1], ['1.0', 1], [true, 1], [false, ''], [true, '1'], [NaN, NaN], [[1], 1], [[1, 2], '1,2'], [{}, '[object Object]'], [o, o], [o, {}], [s, s], [p, 42], [t, 'x'], [42, p], [null, false], [' \n', 0], ['0x10', 16], [[], ''], [[], 0], [[0], false]];
        const f = (v) => (v == null ? 'E' : 'N');
        JSON.stringify([pairs.map(([a, b]) => [a == b, a != b, b == a]), f(undefined), f(o.x), f(null), f(0), f('')])
"#,
        r#"[[[true,false,true],[false,true,false],[false,true,false],[true,false,true],[true,false,true],[true,false,true],[true,false,true],[true,false,true],[true,false,true],[false,true,false],[true,false,true],[true,false,true],[true,false,true],[true,false,true],[false,true,false],[true,false,true],[true,false,true],[true,false,true],[true,false,true],[false,true,false],[true,false,true],[true,false,true],[true,false,true],[true,false,true],[true,false,true]],"E","E","E","N","N"]"#,
    );
}

#[test]
fn conversions_in_equality_and_callbacks_suspend_through_bytes() {
    // Tool calls in an object's `valueOf` that `==` runs, and in its
    // `toString` that `String` as a `map` callback runs. Every suspension
    // goes through bytes.
    let (v, calls) = run_ext(
        r#"
        class P { constructor(n) { this.n = n; } toString() { return 'P' + ext(this.n); } valueOf() { return ext(this.n); } }
        const ps = [new P(1), new P(2)];
        JSON.stringify([ps.map(String), ps[0] == 10, 20 != ps[1], ps.map(Number)])
"#,
    );
    assert_eq!((v.to_js_string(), calls), (r#"[["P10","P20"],true,false,[10,20]]"#.to_string(), 6));
}
#[test]
fn catch_patterns_and_array_positions() {
    // A `catch` parameter that is a pattern is destructured (it was dropped: its
    // names were undefined); arrays' `indexOf`, `lastIndexOf` and `includes`
    // take a position, and `includes` finds `NaN`.
    as_node(
        r#"
        const r = [];
        try { throw { code: 7, info: { a: [1, 2] } }; } catch ({ code, info: { a: [, second] } }) { r.push(code, second); }
        try { null.x; } catch ({ name, message }) { r.push(name, message); }
        try { throw [1, 2]; } catch ([p, q]) { r.push(p + q); }
        try { throw new Error('m1'); } catch ({ message: m = 'none', stack }) { r.push(m, typeof stack); }
        const a = [1, 2, NaN, 1, 2];
        r.push(a.includes(NaN), a.indexOf(NaN), a.indexOf(1, 1), a.indexOf(2, -2), a.lastIndexOf(1), a.lastIndexOf(1, 2), a.lastIndexOf(2, -4), a.includes(1, 4), a.includes(2, -1), [].lastIndexOf(1), a.indexOf(1, 99), a.lastIndexOf(2, -99));
        JSON.stringify(r)
"#,
        r#"[7,2,"TypeError","Cannot read properties of null (reading 'x')",3,"m1","string",true,-1,3,4,3,0,1,false,true,-1,-1,-1]"#,
    );
}

// ── 0025: BigInt, Intl, RegExp, tagged templates, UTF-16 strings, holes, structuredClone, property attributes, node's console, and the rest ──

#[test]
fn bigint_as_node() {
    // BigInt literals, `BigInt(x)`, the operators, comparisons and `==` with numbers and strings, `toString(radix)`, `asIntN`/`asUintN`, and V8's errors for mixing types, `JSON.stringify` and division by zero.
    as_node(
        r#"
const a = 123456789012345678901234567890n, r = [];
r.push(String(a * a), String(a / 7n), String(-7n / 2n), String(-7n % 2n), String(2n ** 100n), typeof a, String(5n & 3n), String(-5n | 2n), String(~5n), String(1n << 70n), String(-9n >> 2n));
r.push(1n < 2, 2n > 1.5, 1n == 1, 1n === 1, 1n == '1', 0n == false, 10n > '9', a.toString(36), String(BigInt.asIntN(8, 255n)), String(BigInt.asUintN(8, -1n)), String(BigInt('0x1f')), String(BigInt(true)), `${10n}`, 10n + 'x', Number(2n ** 60n));
let x = 5n; x++; x += 2n; r.push(String(x), String(x--), String(--x), [3n, 1n, 2n].sort().join(), new Set([1n, 1n, 1]).size, (1234567n).toLocaleString());
for (const t of [() => 1n + 1, () => +1n, () => 1n / 0n, () => 1n >>> 1n, () => BigInt(1.5), () => BigInt('1.5'), () => JSON.stringify({ a: 1n }), () => Math.max(1n), () => new BigInt(1)]) { try { r.push(String(t())); } catch (e) { r.push(e.name + ': ' + e.message); } }
JSON.stringify(r)
"#,
        r#"["15241578753238836750495351562536198787501905199875019052100","17636684144620811271604938270","-3","-1","1267650600228229401496703205376","bigint","1","-5","-6","1180591620717411303424","-3",true,true,true,false,true,true,true,"byw97um9s91dlz68tsi","-1","255","31","1","10","10x",1152921504606847000,"8","8","6","1,2,3",2,"1,234,567","TypeError: Cannot mix BigInt and other types, use explicit conversions","TypeError: Cannot convert a BigInt value to a number","RangeError: Division by zero","TypeError: BigInts have no unsigned right shift, use >> instead","RangeError: The number 1.5 cannot be converted to a BigInt because it is not an integer","SyntaxError: Cannot convert 1.5 to a BigInt","TypeError: Do not know how to serialize a BigInt","TypeError: Cannot convert a BigInt value to a number","TypeError: BigInt is not a constructor"]"#,
    );
}

#[test]
fn intl_as_node() {
    // `Intl` with real locale data (ICU4X, CLDR 48): NumberFormat (currency, percent, unit, compact, grouping), DateTimeFormat (styles, components, IANA zones), PluralRules, RelativeTimeFormat, ListFormat, Collator (and `localeCompare`), DisplayNames, Segmenter, Locale, `supportedLocalesOf`; the default locale `en-US`, the default time zone `UTC`.
    as_node(
        r#"
const r = [];
r.push((1234567.891).toLocaleString(), (1234567.891).toLocaleString('de-DE'), (0.256).toLocaleString('en-US', { style: 'percent' }), (12.5).toLocaleString('ja-JP', { style: 'currency', currency: 'JPY' }), new Intl.NumberFormat('en-IN').format(12345678.95));
r.push(new Intl.NumberFormat('en', { notation: 'compact' }).format(1234567), new Intl.NumberFormat('en', { style: 'unit', unit: 'kilometer-per-hour', unitDisplay: 'long' }).format(50), new Intl.NumberFormat('fr-FR', { style: 'currency', currency: 'EUR' }).format(1234.5));
r.push(new Intl.DateTimeFormat('en-US', { dateStyle: 'full', timeStyle: 'long', timeZone: 'America/New_York' }).format(1705321800000), new Intl.DateTimeFormat('de-DE', { year: 'numeric', month: 'long', day: '2-digit' }).format(0), new Intl.DateTimeFormat().resolvedOptions().timeZone, new Intl.DateTimeFormat().resolvedOptions().locale);
r.push(new Intl.PluralRules('en-US', { type: 'ordinal' }).select(22), new Intl.RelativeTimeFormat('en', { numeric: 'auto' }).format(-1, 'day'), new Intl.ListFormat('en', { type: 'disjunction' }).format(['a', 'b', 'c']));
r.push(['b', 'a', 'Z', 'ä'].sort(new Intl.Collator('de').compare).join(), 'a'.localeCompare('B'), ['item10', 'item2'].sort(new Intl.Collator(undefined, { numeric: true }).compare).join(), 'résumé'.localeCompare('resume', 'en', { sensitivity: 'base' }));
r.push(new Intl.DisplayNames(['en'], { type: 'region' }).of('DE'), [...new Intl.Segmenter('en', { granularity: 'grapheme' }).segment('👨‍👩‍👧e')].length, new Intl.Locale('en-Latn-US').language, Intl.getCanonicalLocales('EN-us')[0], Intl.NumberFormat.supportedLocalesOf(['de', 'xx']).join());
try { new Intl.NumberFormat('en', { style: 'currency' }); } catch (e) { r.push(e.name + ': ' + e.message); }
JSON.stringify(r)
"#,
        r#"["1,234,567.891","1.234.567,891","26%","￥13","1,23,45,678.95","1.2M","50 kilometers per hour","1 234,50 €","Monday, January 15, 2024 at 7:30:00 AM EST","01. Januar 1970","UTC","en-US","two","yesterday","a, b, or c","a,ä,b,Z",-1,"item2,item10",0,"Germany",2,"en","en-US","de","TypeError: Currency code is required with currency style."]"#,
    );
}

#[test]
fn tagged_templates_as_node() {
    // Tagged templates: the cooked and `raw` strings (an invalid escape cooked as `undefined`), one frozen strings array per call site, the tag called with its receiver; `String.raw`; template literals' escapes read.
    as_node(
        r#"
function tag(strings, ...subs) { return JSON.stringify([strings, strings.raw, subs, Object.isFrozen(strings), Array.isArray(strings)]); }
const seen = []; function t2(s) { seen.push(s); return s; }
for (let i = 0; i < 3; i++) t2`same`;
t2`other`;
const obj = { n: 5, t(s, v) { return this.n + s[0] + v; } };
function bad(s) { return s[0] === undefined && s.raw[0]; }
JSON.stringify([tag`x${1}y\n${'z'}`, seen[0] === seen[1], seen[1] === seen[2], seen[0] === seen[3], String.raw`C:\new\x${1}\u`, String.raw({ raw: ['a', 'b', 'c'] }, 1, 2, 3), obj.t`n=${2}`, bad`\unicode`, `a\nb\u0041 ${1 + 1} \u{1F600}`])
"#,
        r#"["[[\"x\",\"y\\n\",\"\"],[\"x\",\"y\\\\n\",\"\"],[1,\"z\"],true,true]",true,true,false,"C:\\new\\x1\\u","a1b2c","5n=2","\\unicode","a\nbA 2 😀"]"#,
    );
}

#[test]
fn structured_clone_as_node() {
    // `structuredClone`: a deep copy keeping sharing and cycles, Maps, Sets, errors (their kind, message and cause) and BigInts; a class's instance a plain object, getters run; functions, symbols and promises a `DataCloneError`.
    as_node(
        r#"
class Pt { constructor() { this.x = 1; } }
const shared = { z: 1 };
const src = { a: [1, , { b: 2 }], m: new Map([[{ k: 1 }, new Set([1, 2])]]), p: new Pt(), big: 10n, two: [shared, shared], get gg() { return 'got'; } };
src.self = src;
const c = structuredClone(src);
const e = structuredClone(new TypeError('bad', { cause: 'why' }));
const errs = [];
for (const v of [() => 1, Symbol('s'), Promise.resolve(1), { f() {} }]) { try { structuredClone(v); errs.push('ok'); } catch (err) { errs.push(err.name + ': ' + err.message); } }
JSON.stringify([c.self === c, c.a !== src.a, 1 in c.a, c.p instanceof Pt, c.p.x, c.gg, typeof Object.getOwnPropertyDescriptor(c, 'gg').get, [...c.m.values()][0].has(2), String(c.big), c.two[0] === c.two[1], e instanceof TypeError, e.message, e.cause, errs])
"#,
        r#"[true,true,false,false,1,"got","undefined",true,"10",true,true,"bad","why",["DataCloneError: () => 1 could not be cloned.","DataCloneError: Symbol(s) could not be cloned.","DataCloneError: #<Promise> could not be cloned.","DataCloneError: f() {} could not be cloned."]]"#,
    );
}

#[test]
fn grouping_and_promise_combinators_as_node() {
    // `Object.groupBy`, `Map.groupBy` (arrays, strings, Sets, generators), `Promise.any` with `AggregateError`, `Promise.allSettled`, `Promise.withResolvers`.
    as_node(
        r#"
const inv = [{ name: 'a', type: 'veg', qty: 5 }, { name: 'b', type: 'fruit', qty: 0 }, { name: 'c', type: 'veg', qty: 9 }];
const g = Object.groupBy(inv, ({ type }) => type);
const m = Map.groupBy(inv, ({ qty }) => (qty > 5 ? 'ok' : 'restock'));
function* gen() { yield 1; yield 2; yield 3; }
const r = [Object.keys(g), g.veg.length, Object.getPrototypeOf(g), [...m.keys()], Object.groupBy(gen(), (x) => x > 1), Object.groupBy('abca', (c) => c), [...Map.groupBy(new Set([1, 1.5, -0, 0]), Math.floor)]];
try { Object.groupBy(null, (x) => x); } catch (e) { r.push(e.message); }
const delay = (v, fail) => new Promise((res, rej) => Promise.resolve().then(() => (fail ? rej(new Error(v)) : res(v))));
r.push(await Promise.any([delay('a', true), delay('b'), delay('c')]));
try { await Promise.any([delay('x', true), Promise.reject(new TypeError('y'))]); } catch (e) { r.push(e.name, e.message, e.errors.map((x) => x.message).join(), e instanceof AggregateError, e instanceof Error); }
try { await Promise.any([]); } catch (e) { r.push(e.message); }
r.push((await Promise.allSettled([delay(1), delay(2, true)])).map((x) => x.status).join());
const { promise, resolve } = Promise.withResolvers(); resolve(9); r.push(await promise, String(new AggregateError([1], 'msg')));
JSON.stringify(r)
"#,
        r#"[["veg","fruit"],2,null,["restock","ok"],{"false":[1],"true":[2,3]},{"a":["a","a"],"b":["b"],"c":["c"]},[[1,[1,1.5]],[0,[0]]],"Object.groupBy called on null or undefined","b","AggregateError","All promises were rejected","x,y",true,true,"All promises were rejected","fulfilled,rejected",9,"AggregateError: msg"]"#,
    );
}

#[test]
fn property_attributes_as_node() {
    // `Object.defineProperty`/`defineProperties` with writable, enumerable, configurable and accessors; `getOwnPropertyDescriptor(s)` giving them; `freeze`, `seal`, `preventExtensions` and their tests, as strict mode has them (assigning, adding or deleting what they forbid is V8's `TypeError`), arrays too.
    as_node(
        r#"
const r = [];
const o = {};
Object.defineProperty(o, 'x', { value: 1 });
r.push(JSON.stringify(Object.getOwnPropertyDescriptor(o, 'x')), Object.keys(o).length, o.x);
for (const f of [() => { o.x = 2; }, () => { delete o.x; }, () => Object.defineProperty(o, 'x', { value: 3 })]) { try { f(); } catch (e) { r.push(e.message); } }
Object.defineProperty(o, 'g', { get() { return 42; }, enumerable: true, configurable: true });
r.push(o.g, JSON.stringify(o));
const fr = Object.freeze({ a: 1, n: { b: 2 } });
for (const f of [() => { fr.a = 2; }, () => { fr.z = 2; }, () => { delete fr.a; }]) { try { f(); } catch (e) { r.push(e.message); } }
fr.n.b = 3; r.push(fr.n.b, Object.isFrozen(fr), Object.isFrozen(fr.n), Object.isSealed(fr), Object.isExtensible(fr));
const se = Object.seal({ a: 1 }); se.a = 5; r.push(se.a); try { se.b = 1; } catch (e) { r.push(e.message); }
const fa = Object.freeze([1, 2]);
for (const f of [() => fa.push(3), () => { fa[0] = 9; }]) { try { f(); } catch (e) { r.push(e.message); } }
Object.defineProperties(o, { y: { value: 'y', enumerable: true }, z: { value: 'z', writable: true } });
r.push(Object.keys(o).join(), JSON.stringify(Object.getOwnPropertyDescriptors({ a: 1 })));
for (const f of [() => Object.defineProperty(o, 'w', { get: 1 }), () => Object.defineProperty(o, 'w', { get() {}, value: 1 }), () => Object.defineProperty(1, 'w', {})]) { try { f(); } catch (e) { r.push(e.message); } }
JSON.stringify(r)
"#,
        r#"["{\"value\":1,\"writable\":false,\"enumerable\":false,\"configurable\":false}",0,1,"Cannot assign to read only property 'x' of object '#<Object>'","Cannot delete property 'x' of #<Object>","Cannot redefine property: x",42,"{\"g\":42}","Cannot assign to read only property 'a' of object '#<Object>'","Cannot add property z, object is not extensible","Cannot delete property 'a' of #<Object>",3,true,false,true,false,5,"Cannot add property b, object is not extensible","Cannot add property 2, object is not extensible","Cannot assign to read only property '0' of object '[object Array]'","g,y","{\"a\":{\"value\":1,\"writable\":true,\"enumerable\":true,\"configurable\":true}}","Getter must be a function: 1","Invalid property descriptor. Cannot both specify accessors and a value or writable attribute, #<Object>","Object.defineProperty called on non-object"]"#,
    );
}

#[test]
fn classes_extend_any_expression_as_node() {
    // `extends` takes any expression (`ns.Base`, `mixin(B)`, a conditional, a function), class expressions, and V8's error for what is no constructor; a class's `length`.
    as_node(
        r#"
const ns = { Base: class { hi() { return 'base ' + this.constructor.name; } } };
class A extends ns.Base {}
const mixin = (B) => class extends B { m() { return 'mixed'; } };
class C extends mixin(ns.Base) {}
const flag = true;
class D extends (flag ? A : C) {}
const E = class Named { static who() { return Named.name; } };
function Old(a) { this.a = a; }
class H extends Old { constructor() { super(3); } }
const r = [new A().hi(), new C().m(), new C().hi(), new C() instanceof ns.Base, new D().hi(), E.name, E.who(), (class {}).name, new H().a, class { constructor(a, b) {} }.length];
for (const v of [5, {}, undefined]) { try { class G extends v {} } catch (e) { r.push(e.message); } }
JSON.stringify(r)
"#,
        r#"["base A","mixed","base C",true,"base D","Named","Named","",3,2,"Class extends value 5 is not a constructor or null","Class extends value #<Object> is not a constructor or null","Class extends value undefined is not a constructor or null"]"#,
    );
}

#[test]
fn strings_are_utf16_as_node() {
    // Strings count, index and cut by UTF-16 units (an emoji is two), iterate by code points, keep lone surrogates (and join a pair of them back into its character), and compare by units; `String.fromCharCode` of surrogates, `isWellFormed`, `normalize`, `escape`/`unescape`.
    as_node(
        r#"
const e = 'a😀b€';
const r = [e.length, e[1] + e[2] === '😀', e.charCodeAt(1), e.codePointAt(1), e.codePointAt(2), e.slice(1, 3), e.slice(-1), e.substring(3), e.indexOf('b'), e.at(-2), [...e].length, Array.from(e).join('|'), e.split('').length];
r.push(JSON.stringify(e.split('')), JSON.stringify(e[1]), String.fromCharCode(0xD83D, 0xDE00), String.fromCharCode(0xD83D) + String.fromCharCode(0xDE00) === '😀', '😀'.split('').join('') === '😀');
r.push('x'.padStart(5, '😀'), '😀'.repeat(2).length, '\uFEFF hi \u0085'.trim().length, 'ﬀ'.normalize('NFKC'), 'é'.normalize('NFD').length, '\uFF5E' < '😀', ['😀', '\uFF5E', 'z'].sort().join());
r.push(JSON.parse('"\\ud83d"').length, '\uD83D'.isWellFormed(), '😀'.isWellFormed(), [...'a\uD83Db'].length, escape('ä b😀'), unescape('%E4%20b%uD83D%uDE00'), 'aXbXc'.replace('X', '[$&]'), 'abc'.replaceAll('', '-'));
JSON.stringify(r)
"#,
        r#"[5,true,55357,128512,56832,"😀","€","b€",3,"b",4,"a|😀|b|€",5,"[\"a\",\"\\ud83d\",\"\\ude00\",\"b\",\"€\"]","\"\\ud83d\"","😀",true,true,"😀😀x",4,4,"ff",2,false,"z,😀,～",1,false,true,3,"%E4%20b%uD83D%uDE00","ä b😀","a[X]bXc","-a-b-c-"]"#,
    );
}

#[test]
fn array_holes_as_node() {
    // Holes (`[1, , 3]`, `new Array(n)`, `delete a[i]`, growing an array or its `length`): not `in` it, skipped by `forEach`/`map`/`filter`/`reduce`/`Object.keys`/`for … in`, `null` in JSON, kept by `map` and in-place `sort` (after `undefined`s); other properties of arrays.
    as_node(
        r#"
const a = [1, , 3], b = new Array(3), c = [1, 2, 3, 4]; delete c[1];
const r = [a.length, 1 in a, 0 in a, JSON.stringify(a), a.join('-'), Object.keys(a).join(), JSON.stringify(b), Object.keys(c).join()];
let n = 0; a.forEach(() => n++); r.push(n, JSON.stringify(a.map((x) => x * 2)), 1 in a.map((x) => x), a.filter(() => true).length, a.reduce((s, x) => s + x), a.indexOf(undefined), a.includes(undefined), a.findIndex((x) => x === undefined), [...a].length);
const d = []; d[3] = 'x'; r.push(d.length, 0 in d);
const f = [1, 2, 3, 4, 5]; f.length = 2; r.push(JSON.stringify(f)); f.length = 4; r.push(JSON.stringify(f), 3 in f);
const s = [3, undefined, 1, , 2]; s.sort(); r.push(JSON.stringify(s), 4 in s, 3 in s, JSON.stringify([, 'b', undefined, 'a'].toSorted()));
const ks = []; for (const k in a) ks.push(k); r.push(ks.join(), Object.getOwnPropertyNames(a).join(), [, 1].flat().length);
const arr = [1, 2]; arr.foo = 'bar'; r.push(arr.foo, Object.keys(arr).join(), JSON.stringify(arr), 'foo' in arr, 'map' in arr);
JSON.stringify(r)
"#,
        r#"[3,false,true,"[1,null,3]","1--3","0,2","[null,null,null]","0,2,3",2,"[2,null,6]",false,2,4,-1,true,1,3,4,false,"[1,2]","[1,2,null,null]",false,"[1,2,3,null,null]",false,true,"[\"a\",\"b\",null,null]","0,2","0,2,length",1,"bar","0,1,foo","[1,2]",true,true]"#,
    );
}

#[test]
fn sort_as_node() {
    // `sort`: by default as strings by UTF-16 units, `undefined`s and holes last; with a comparator stable and O(n log n) (a merge sort), any comparator result read as a number; a comparator that is no function a `TypeError`.
    as_node(
        r#"
const items = [{ n: 'b', p: 2 }, { n: 'a', p: 2 }, { n: 'c', p: 1 }, { n: 'd', p: 3 }];
const big = Array.from({ length: 2000 }, (_, i) => (i * 7919) % 2000); let cmps = 0; big.sort((x, y) => { cmps++; return x - y; });
const st = [{ k: 1, v: 'a' }, { k: 0, v: 'b' }, { k: 1, v: 'c' }, { k: 0, v: 'd' }];
const r = [items.toSorted((x, y) => x.p - y.p || x.n.localeCompare(y.n)).map((i) => i.n).join(''), [10, 1, 5, 100].sort().join(), [10, 1, 5, 100].sort((a, b) => a - b).join(), big[0], big[1999], cmps < 25000, st.sort((x, y) => x.k - y.k).map((x) => x.v).join(''), ['b', 'B', 'a', 'A'].sort().join(), [2, 1].sort(() => NaN).join(), [3, 1, 2].sort((a, b) => String(b - a)).join()];
try { [1].sort(5); } catch (e) { r.push(e.message); }
JSON.stringify(r)
"#,
        r#"["cabd","1,10,100,5","1,5,10,100",0,1999,true,"bdac","A,B,a,b","2,1","3,2,1","The comparison function must be either a function or undefined: 5"]"#,
    );
}

#[test]
fn json_replacer_and_reviver_as_node() {
    // `JSON.stringify` with a replacer function (called on each holder, the root's `{ "": v }` too) or an array of keys (in its order), and `JSON.parse` with a reviver (innermost first; `undefined` deletes); `JSON.stringify` as a callback.
    as_node(
        r#"
const data = { name: 'x', pass: 'secret', n: 3, list: [1, 2, { pass: 'p', k: 1 }], d: { toJSON() { return 'D'; } } };
const seen = []; JSON.stringify({ a: [1, { b: 2 }] }, function (k, v) { seen.push(k + ':' + (Array.isArray(this) ? 'arr' : typeof this)); return v; });
const order = []; JSON.parse('{"a":{"b":1},"c":[2,3]}', function (k, v) { order.push(k); return v; });
JSON.stringify([JSON.stringify(data, (k, v) => (k === 'pass' ? undefined : v)), JSON.stringify(data, ['name', 'n', 'list', 'k']), JSON.stringify(data, (k, v) => (typeof v === 'number' ? v * 10 : v), 2), seen.join(' '), JSON.stringify(5, (k, v) => v + 1), JSON.stringify(JSON.parse('{"a":1,"b":[1,2,{"c":"x"}]}', (k, v) => (typeof v === 'number' ? v * 2 : v))), order.join(), JSON.stringify(JSON.parse('[1,2,3]', (k, v) => (v === 2 ? undefined : v))), ['a', 'b'].map(JSON.stringify), JSON.stringify({ a: 1n }, (k, v) => (typeof v === 'bigint' ? v.toString() : v))])
"#,
        r#"["{\"name\":\"x\",\"n\":3,\"list\":[1,2,{\"k\":1}],\"d\":\"D\"}","{\"name\":\"x\",\"n\":3,\"list\":[1,2,{\"k\":1}]}","{\n  \"name\": \"x\",\n  \"pass\": \"secret\",\n  \"n\": 30,\n  \"list\": [\n    10,\n    20,\n    {\n      \"pass\": \"p\",\n      \"k\": 10\n    }\n  ],\n  \"d\": \"D\"\n}",":object a:object 0:arr 1:arr b:object","6","{\"a\":2,\"b\":[2,4,{\"c\":\"x\"}]}","b,a,0,1,c,","[1,null,3]",["\"a\"","\"b\""],"{\"a\":\"1\"}"]"#,
    );
}

#[test]
fn getters_of_symbols_as_node() {
    // A `[Symbol.iterator]` getter is run by `for … of`, spread, destructuring, `Array.from` and `new Set`; object spread, `Object.assign` and rest copy a symbol-keyed getter's value.
    as_node(
        r#"
const o = { get [Symbol.iterator]() { return function* () { yield 1; yield 2; }; } };
const r = [];
for (const x of o) r.push(x);
const [a, b] = o;
class Coll { constructor() { this.items = [3, 4]; } get [Symbol.iterator]() { const it = this.items; return () => it[Symbol.iterator](); } }
const s = Symbol('s'); const src = { get [s]() { return 'computed'; }, plain: 1 };
const copy = { ...src }, asg = Object.assign({}, src), { plain, ...rest } = src;
r.push([...o].join(), Array.from(o).join(), a, b, [...new Coll()].join(), new Set(new Coll()).size, copy[s], Object.getOwnPropertyDescriptor(copy, s).value, typeof Object.getOwnPropertyDescriptor(copy, s).get, asg[s], rest[s]);
JSON.stringify(r)
"#,
        r#"[1,2,"1,2","1,2",1,2,"3,4",2,"computed","computed","undefined","computed","computed"]"#,
    );
}

#[test]
fn private_names_per_class_evaluation_as_node() {
    // A class's private names are its evaluation's: two classes a factory makes don't share their brands (`#x in o`, reading one of the other's is V8's `TypeError`); arrows and nested functions in the class see its own.
    as_node(
        r#"
function make() { return class { #x = 1; static has(o) { return #x in o; } get() { return this.#x; } }; }
const A = make(), B = make();
const a = new A();
const r = [A.has(a), B.has(a), a.get()];
try { B.prototype.get.call(a); } catch (e) { r.push(e.constructor.name + ': ' + e.message); }
class C { #v = 5; v() { const f = () => this.#v; function g(o) { return o.#v; } return [f(), g(this)]; } }
r.push(new C().v(), [new A(), new B()].map((o) => A.has(o)));
JSON.stringify(r)
"#,
        r#"[true,false,1,"TypeError: Cannot read private member #x from an object whose class did not declare it",[5,5],[true,false]]"#,
    );
}

#[test]
fn names_by_where_functions_stand_as_node() {
    // Anonymous functions, arrows and classes are named by where they stand: declarations, assignments, object literal properties (methods, getters as `get x`), class fields, defaults of parameters and patterns.
    as_node(
        r#"
const f = () => {}; let g = function () {}; const h = async () => 1;
const o = { m: () => 1, n: function () {}, k() {}, get gg() { return 1; } };
class K { x = () => 1; static y = function () {}; #p = () => 1; pn() { return this.#p.name; } }
function d(a = () => 1, { b = () => 2 } = {}) { return [a.name, b.name]; }
let z; z = () => 1;
const Cls = class {};
const named = function inner() {};
JSON.stringify([f.name, g.name, h.name, o.m.name, o.n.name, o.k.name, Object.getOwnPropertyDescriptor(o, 'gg').get.name, new K().x.name, K.y.name, new K().pn(), d(), z.name, Cls.name, named.name, (() => {}).name, (class {}).name])
"#,
        r##"["f","g","h","m","n","k","get gg","x","y","#p",["a","b"],"z","Cls","inner","",""]"##,
    );
}

#[test]
fn function_source_text_as_node() {
    // `String(f)` and `f.toString()` give a function's or class's source text, as V8 slices it (methods from their name); a built-in's is `function name() { [native code] }`.
    as_node(
        r#"
function add(a, b) { return a + b; }
const arrow = (x) => x * 2;
class Pt { constructor(x) { this.x = x; } static of(x) { return new Pt(x); } }
const o = { m(a) { return a; }, async n() {}, get g() { return 1; } };
JSON.stringify([String(add), arrow.toString(), `${Pt}`, String(Pt.of), o.m.toString(), String(o.n), String(Math.max), String(Object), String(JSON.stringify), String(add.bind(null)), String(Object.getOwnPropertyDescriptor(o, 'g').get), String(async function* gen() { yield 1; }), [1].map.toString(), Function.prototype.toString.call(Math.min)])
"#,
        r#"["function add(a, b) { return a + b; }","(x) => x * 2","class Pt { constructor(x) { this.x = x; } static of(x) { return new Pt(x); } }","of(x) { return new Pt(x); }","m(a) { return a; }","async n() {}","function max() { [native code] }","function Object() { [native code] }","function stringify() { [native code] }","function () { [native code] }","get g() { return 1; }","async function* gen() { yield 1; }","function map() { [native code] }","function min() { [native code] }"]"#,
    );
}

#[test]
fn negative_zero_as_node() {
    // `-0` from arithmetic (`-5 * 0`, `0 * -1`, `-5 % 5`), `-0 + 0` is `0`, `Math.round(-0.4)` and `Math.min(0, -0)` are `-0`, as `Object.is` and `1 / x` see it.
    as_node(
        r#"
JSON.stringify([Object.is(-5 * 0, -0), 1 / (0 * -1), Object.is(-0 + 0, 0), Object.is(Math.round(-0.4), -0), Object.is(-5 % 5, -0), 1 / (-3 % 3), Object.is(Math.min(0, -0), -0), Object.is(Math.max(-0, 0), 0), Object.is(-0 * -1, 0), String(-0), (-0).toFixed(1)])
"#,
        r#"[true,null,true,true,true,null,true,true,true,"0","0.0"]"#,
    );
}

#[test]
fn map_and_set_properties_are_in_them_as_node() {
    // `'size' in new Map()` and the like: a Map's, Set's, array's and function's inherited properties are `in` them; WeakMap, WeakSet and WeakRef; the ES2025 Set methods.
    as_node(
        r#"
const k = {}; const wm = new WeakMap([[k, 1]]); const ws = new WeakSet([k]);
const a = new Set([1, 2, 3]), b = new Set([2, 3, 4]);
const r = ['size' in new Map(), 'has' in new Set(), 'nope' in new Map(), 'map' in [], 'call' in (() => 1), Symbol.iterator in [], wm.get(k), wm.has({}), ws.has(k), String(ws), new WeakRef(k).deref() === k, 'size' in wm];
try { wm.set(1, 2); } catch (e) { r.push(e.message); }
r.push([...a.union(b)], [...a.intersection(b)], [...a.difference(b)], [...a.symmetricDifference(b)], a.isSubsetOf(new Set([1, 2, 3, 4])), a.isDisjointFrom(new Set([9])));
JSON.stringify(r)
"#,
        r#"[true,true,false,true,true,true,1,false,true,"[object WeakSet]",true,false,"Invalid value used as weak map key",[1,2,3,4],[2,3],[1],[1,4],true,true]"#,
    );
}

#[test]
fn builtins_as_values_behave_as_called_as_node() {
    // A built-in used as a value behaves as it does called directly: `Object.values`/`entries` as callbacks run getters, `JSON.stringify` and `structuredClone` as callbacks, `Array.prototype.x.call` on array-likes and strings, `Map.prototype.has.call`, `Math` functions converting objects by their `valueOf`.
    as_node(
        r#"
const objs = [{ get a() { return 'g'; }, b: 2 }];
JSON.stringify([objs.map(Object.values), objs.map(Object.entries), [{ x: 1 }].map(JSON.stringify), [[1, [2]]].map((x) => structuredClone(x)), Array.prototype.slice.call({ length: 2, 0: 'a', 1: 'b' }), Array.prototype.map.call('ab', (c) => c + c), Map.prototype.has.call(new Map([[1, 1]]), 1), Math.max({ valueOf() { return 7; } }, 3), String.prototype.toUpperCase.call('abc'), Promise.prototype.then.name])
"#,
        r#"[[["g",2]],[[["a","g"],["b",2]]],["{\"x\":1}"],[[1,[2]]],["a","b"],["aa","bb"],true,7,"ABC","then"]"#,
    );
}

#[test]
fn regexps_as_node() {
    // Regular expressions: literals and `new RegExp`, flags `dgimsuvy`, `exec`/`test`/`lastIndex`, named groups and lookbehind, `match`/`matchAll`/`replace`/`replaceAll` (with `$1`, `$<name>` and functions)/`split`/`search`, V8's errors.
    as_node(
        r#"
const re = /(\d{4})-(?<m>\d{2})/g, s = 'from 2024-01 to 2025-12';
const r = [s.match(re), re.lastIndex, String(re), re.source, re.flags, re instanceof RegExp];
let m; while ((m = re.exec(s)) !== null) r.push(m[0] + '@' + m.index + ':' + m.groups.m + ':' + re.lastIndex);
r.push(s.replace(/(\d{4})/g, '[$1]'), s.replace(/(?<y>\d{4})-(\d{2})/, '$<y>/$2'), s.replace(/\d+/g, (x, off) => x.length + '@' + off), 'a, b;c  d'.split(/[,; ]+/), 'a1b2c3'.split(/(\d)/), 'Hello World'.search(/o/), [...'a1b22c333'.matchAll(/\d+/g)].map((x) => [x[0], x.index]), 'x'.match(/y/), new RegExp('a+', 'gi').toString(), RegExp('\\d').test('5'), 'ÄÖü'.match(/\p{Lu}/gu).join(''), /(?<=\$)\d+/.exec('cost $42')[0], /a(?<n>b)/d.exec('ab').indices.groups.n);
for (const f of [() => new RegExp('('), () => 'x'.matchAll(/x/), () => 'x'.replaceAll(/x/, 'y'), () => 'x'.includes(/x/)]) { try { f(); } catch (e) { r.push(e.name + ': ' + e.message); } }
const sticky = /a/y; r.push(sticky.test('ba'), sticky.lastIndex);
JSON.stringify(r)
"#,
        r#"[["2024-01","2025-12"],0,"/(\\d{4})-(?<m>\\d{2})/g","(\\d{4})-(?<m>\\d{2})","g",true,"2024-01@5:01:12","2025-12@16:12:23","from [2024]-01 to [2025]-12","from 2024/01 to 2025-12","from 4@5-2@10 to 4@16-2@21",["a","b","c","d"],["a","1","b","2","c","3",""],4,[["1",1],["22",3],["333",6]],null,"/a+/gi",true,"ÄÖ","42",[1,2],"SyntaxError: Invalid regular expression: /(/: Unterminated group","TypeError: String.prototype.matchAll called with a non-global RegExp argument","TypeError: String.prototype.replaceAll called with a non-global RegExp argument","TypeError: First argument to String.prototype.includes must not be a regular expression",false,0]"#,
    );
}

#[test]
fn binary_data_and_web_apis_as_node() {
    // Typed arrays, `ArrayBuffer`, `DataView`, `TextEncoder`/`TextDecoder`, `atob`/`btoa`, `URL` (live `searchParams`) and `URLSearchParams`, `Proxy` (get, set, has, deleteProperty, apply, construct traps, revocable), `Reflect`, `Symbol.for`, `queueMicrotask`, `arguments`.
    as_node(
        r#"
const u8 = new Uint8Array([1, 2, 300, -1]); const f = new Float64Array(3); f[0] = 1.5;
const buf = new ArrayBuffer(4); const dv = new DataView(buf); dv.setUint16(0, 0x1234);
const enc = new TextEncoder().encode('héllo 😀');
const url = new URL('https://user:pw@example.com:8080/a/b?x=1&y=two#frag'); url.searchParams.append('z', 'a b'); url.pathname = '/c';
const log = []; const p = new Proxy({ a: 1 }, { get(t, k) { log.push('get ' + String(k)); return k in t ? t[k] : 'dflt'; }, has(t, k) { return k !== 'b'; } });
const fp = new Proxy(function (x) { return x + 1; }, { apply(t, thisArg, args) { return t(...args) * 10; } });
const { proxy, revoke } = Proxy.revocable({}, {}); revoke(); let rev; try { proxy.x; } catch (e) { rev = e.message; }
const order = []; queueMicrotask(() => order.push('qm')); order.push('sync');
function args() { return Array.from(arguments); }
JSON.stringify([[...u8], u8[2], Array.from(f.map((x) => x * 2)), [...new Uint8Array(buf)], dv.getUint16(0), Array.from(enc).length, new TextDecoder().decode(enc), btoa('hello'), atob('aGVsbG8='), url.href, url.searchParams.get('z'), String(new URLSearchParams({ q: 'x y', n: 5 })), p.a, p.zz, 'b' in p, log.join(), fp(1), typeof fp, rev, Reflect.ownKeys({ a: 1, [Symbol('s')]: 2 }).length, Reflect.has({ x: 1 }, 'x'), Symbol.for('k') === Symbol.for('k'), Symbol.keyFor(Symbol.for('k')), order.join(), args(1, 2)])
"#,
        r#"[[1,2,44,255],44,[3,0,0],[18,52,0,0],4660,11,"héllo 😀","aGVsbG8=","hello","https://user:pw@example.com:8080/c?x=1&y=two&z=a+b#frag","a b","q=x+y&n=5",1,"dflt",false,"get a,get zz",20,"function","Cannot perform 'get' on a proxy that has been revoked",2,true,true,"k","sync",[1,2]]"#,
    );
}

#[test]
fn sort_comparator_calls_suspend_through_bytes() {
    // A tool call in a merge sort's comparator; every suspension through bytes. Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
const xs = [5, 3, 8, 1, 9, 2];
JSON.stringify(xs.sort((a, b) => ext(a) - ext(b)))
"#,
    );
    assert_eq!(v.to_js_string(), r#"[1,2,3,5,8,9]"#);
    assert!(calls > 0);
}

#[test]
fn json_replacer_and_reviver_calls_suspend_through_bytes() {
    // Tool calls in `JSON.stringify`'s replacer and `JSON.parse`'s reviver. Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
JSON.stringify([JSON.stringify({ a: 1, b: [2] }, (k, v) => (typeof v === 'number' ? ext(v) : v)), JSON.parse('{"a":1,"b":[2,3]}', (k, v) => (typeof v === 'number' ? ext(v) : v))])
"#,
    );
    assert_eq!(v.to_js_string(), r#"["{\"a\":10,\"b\":[20]}",{"a":10,"b":[20,30]}]"#);
    assert!(calls > 0);
}

#[test]
fn group_by_and_replace_calls_suspend_through_bytes() {
    // Tool calls in `Object.groupBy`'s and `Map.groupBy`'s callbacks and in a replacement function. Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
const g = Object.groupBy([1, 2, 3], (x) => (ext(x) > 15 ? 'big' : 'small'));
const m = Map.groupBy([1, 2], (x) => ext(x));
JSON.stringify([g, [...m.keys()], 'a1b2'.replace(/\d/g, (d) => String(ext(Number(d)))), 'x-y'.replace('-', () => String(ext(4)))])
"#,
    );
    assert_eq!(v.to_js_string(), r#"[{"small":[1],"big":[2,3]},[10,20],"a10b20","x40y"]"#);
    assert!(calls > 0);
}

#[test]
fn getters_in_clones_and_iterators_suspend_through_bytes() {
    // Tool calls in a getter `structuredClone` runs, in a `[Symbol.iterator]` getter, in a symbol-keyed getter object spread runs, and in `Object.values` as a callback. Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
const s = Symbol('s');
const c = structuredClone({ get v() { return ext(1); } });
const it = { get [Symbol.iterator]() { ext(2); return function* () { yield 1; }; } };
const sp = { ...{ get [s]() { return ext(3); } } };
JSON.stringify([c.v, [...it], sp[s], [{ get a() { return ext(4); } }].map(Object.values)])
"#,
    );
    assert_eq!(v.to_js_string(), r#"[10,[1],30,[[40]]]"#);
    assert!(calls > 0);
}

#[test]
fn proxy_traps_suspend_through_bytes() {
    // Tool calls in a proxy's `get`, `set`, `has` and `apply` traps, and through its `get` trap in `JSON.stringify` and spread. Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
const t = { a: 1 };
const p = new Proxy(t, { get: (o, k) => (typeof k === 'string' ? ext(1) : undefined), set: (o, k, v) => { o[k] = ext(v); return true; }, has: (o, k) => ext(1) > 5 });
p.b = 2;
const f = new Proxy(() => 1, { apply: (fn, th, args) => ext(args[0]) });
JSON.stringify([p.a, t.b, 'z' in p, f(7), JSON.stringify(p), { ...p }])
"#,
    );
    assert_eq!(v.to_js_string(), r#"[10,20,true,70,"{\"a\":10,\"b\":10}",{"a":10,"b":10}]"#);
    assert!(calls > 0);
}

#[test]
fn typed_array_and_params_callbacks_suspend_through_bytes() {
    // Tool calls in typed arrays' `map`/`filter`/`sort` callbacks and `URLSearchParams.forEach`. Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
const u = new Int32Array([3, 1, 2]);
const seen = []; new URLSearchParams('a=1&b=2').forEach((v, k) => seen.push(k + ext(Number(v))));
JSON.stringify([[...u.map((x) => ext(x))], [...u.filter((x) => ext(x) > 15)], [...u.sort((a, b) => ext(a) - ext(b))], seen])
"#,
    );
    assert_eq!(v.to_js_string(), r#"[[30,10,20],[3,2],[1,2,3],["a10","b20"]]"#);
    assert!(calls > 0);
}

#[test]
fn conversions_and_promises_suspend_through_bytes() {
    // Tool calls in a `valueOf` `Math.max` runs, in a `toString` a `%s` of `console.log` runs, in `Promise.any`'s promises and in a `queueMicrotask` callback. Every suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
const v = { valueOf() { return ext(2); } };
console.log('%s!', { toString() { return 'T' + ext(5); } });
let q; queueMicrotask(() => { q = ext(6); });
const any = await Promise.any([Promise.reject(new Error('x')), (async () => ext(7))()]);
JSON.stringify([Math.max(v, 3), any, q])
"#,
    );
    assert_eq!(v.to_js_string(), r#"[20,70,60]"#);
    assert!(calls > 0);
}

#[test]
fn values_of_the_new_kinds_survive_a_suspension_through_bytes() {
    // BigInts, holes, a regexp's `lastIndex`, `Intl` objects, typed arrays sharing a buffer, a URL with its live `searchParams`, WeakMaps, proxies, a tagged template's strings array and a factory's class brands are kept by a snapshot (taken at each tool call, through bytes).
    let (v, calls) = run_ext(
        r#"
const big = 2n ** 70n, holes = [1, , 3], re = /a/g; re.test('aa');
const nf = new Intl.NumberFormat('de-DE', { style: 'currency', currency: 'EUR' });
const u8 = new Uint8Array(4), view = new Uint16Array(u8.buffer); u8[0] = 1;
const url = new URL('https://h.io/?a=1'); const sp = url.searchParams;
const k = {}; const wm = new WeakMap([[k, 'w']]);
const px = new Proxy({}, { get: (t, key) => 'p:' + String(key) });
const site = () => ((s) => s)`x`; const t1 = site();
const make = () => class { #x = 1; static has(o) { return #x in o; } }; const A = make(), B = make(); const a = new A();
ext(1);
sp.append('b', '2'); view[1] = 513;
const t2 = site();
ext(2);
JSON.stringify([String(big * 2n), 1 in holes, holes.length, re.lastIndex, re.test('aa'), nf.format(1234.5), [...u8], url.href, wm.get(k), px.foo, t1 === t2, A.has(a), B.has(a)])
"#,
    );
    assert_eq!((v.to_js_string(), calls), (r#"["2361183241434822606848",false,3,1,true,"1.234,50 €",[1,0,1,2],"https://h.io/?a=1&b=2","w","p:foo",true,true,false]"#.to_string(), 2));
}


// ── 0026: timers, globalThis, subclasses of the built-ins, arguments objects, proxies' other traps, %o, interruptible regexps, stack positions ──

#[test]
fn timers_as_node() {
    // `setTimeout`/`setInterval`/`setImmediate` and their `clear…` as node runs them: after the microtasks, in deadline order (ties in the order set), each followed by its microtasks; arguments passed on; an interval repeating until cleared; `Timeout` objects (`ref`/`unref`/`hasRef`, a number as a primitive); node's errors for a callback that is no function. (No `__now`/`__wait`: the VM's own clock.)
    as_node(
        r#"
const log = [];
setTimeout(() => log.push('t10'), 10);
setTimeout(() => log.push('t0'), 0);
const gone = setTimeout(() => log.push('never'), 5);
clearTimeout(gone);
setTimeout((a, b) => log.push('args:' + a + b), 1, 'x', 'y');
Promise.resolve().then(() => log.push('micro'));
queueMicrotask(() => log.push('qm'));
setTimeout(() => { log.push('a'); Promise.resolve().then(() => log.push('a.micro')); }, 20);
setTimeout(() => log.push('b'), 20);
log.push('sync');
await new Promise((r) => setTimeout(r, 30));
let n = 0;
await new Promise((r) => { const iv = setInterval(() => { log.push('iv' + n); if (++n === 3) { clearInterval(iv); r(); } }, 5); });
const t = setTimeout(() => {}, 1);
const kinds = [typeof t, typeof t.ref, t.hasRef(), t.unref() === t, t.hasRef(), typeof +t, typeof setImmediate(() => {})];
clearTimeout(t);
let errs = [];
for (const bad of [() => setTimeout('x'), () => setTimeout(), () => setInterval(null, 1)]) { try { bad(); } catch (e) { errs.push(e.name + ': ' + e.message); } }
JSON.stringify([log, kinds, errs])
"#,
        r#"[["sync","micro","qm","t0","args:xy","t10","a","a.micro","b","iv0","iv1","iv2"],["object","function",true,true,false,"number","object"],["TypeError: The \"callback\" argument must be of type function. Received type string ('x')","TypeError: The \"callback\" argument must be of type function. Received undefined","TypeError: The \"callback\" argument must be of type function. Received null"]]"#,
    );
}

#[test]
fn global_this_as_node() {
    // `globalThis` (and `global`): the script's own globals: the built-ins, its top-level `var`s and functions (not `let`), what is assigned through it (read as a plain name then), `in`, `delete`, `Object.keys`, `[object global]`; a `var` and its property are one.
    as_node(
        r#"
var v = 1;
function f() { return 2; }
let l = 3;
globalThis.counter = 10;
counter += 1;
global.cache = new Map([['k', 'v']]);
const r = [globalThis.v, globalThis.f(), globalThis.l, counter, globalThis.counter, cache.get('k'), globalThis === global, globalThis.globalThis === globalThis];
r.push(typeof globalThis.Array, globalThis.JSON === JSON, 'Math' in globalThis, 'nope' in globalThis, 'counter' in globalThis, delete globalThis.counter, typeof globalThis.counter);
globalThis['dyn' + 1] = 'x';
r.push(dyn1, Object.keys(globalThis).filter((k) => ['v', 'f', 'cache', 'dyn1'].includes(k)).sort().join(), Object.prototype.toString.call(globalThis));
v = 5; r.push(globalThis.v);
globalThis.v = 6; r.push(v);
JSON.stringify(r)
"#,
        r#"[1,2,null,11,11,"v",true,true,"function",true,true,false,true,true,"undefined","x","cache,dyn1,f,v","[object global]",5,6]"#,
    );
}

#[test]
fn subclasses_of_built_ins_as_node() {
    // Subclasses of `Array`, `Map`, `Set`, `Error`, `Promise` and `RegExp`: instances of the built-in's kind with the subclass's prototype, their members (getters, private fields, `super.m()`) first, `instanceof`, `Array.isArray`; species (`map`, `filter`, `slice`, `concat`, `then`, a constructor of its own run with the length, `Symbol.species` overridden) and the statics (`X.from`, `X.of`, `X.resolve`).
    as_node(
        r#"
const r = [];
class Stack extends Array { peek() { return this[this.length - 1]; } get top() { return this.peek(); } }
const s = new Stack(); s.push(1, 2, 3);
r.push(s.length, s.peek(), s.top, Array.isArray(s), s instanceof Stack, s instanceof Array, s.constructor === Stack, Object.getPrototypeOf(s) === Stack.prototype);
const m = s.map((x) => x * 2);
r.push(m instanceof Stack, m.peek(), s.filter((x) => x > 1) instanceof Stack, s.slice(1) instanceof Stack, s.concat([4]) instanceof Stack, JSON.stringify(s), [...s].join());
r.push(Stack.from([5, 6]) instanceof Stack, Stack.of(7).peek(), Stack.from({ length: 2 }, (_, i) => i).top, new Stack(3).length, new Stack(1, 2).length);
const ctors = []; class Logged extends Array { constructor(...a) { ctors.push(a.length); super(...a); } }
new Logged(1, 2, 3).map((x) => x); r.push(ctors.join());
class NoSpecies extends Array { static get [Symbol.species]() { return Array; } }
r.push(new NoSpecies(1, 2).map((x) => x) instanceof NoSpecies);
class Counter extends Map { inc(k) { this.set(k, (this.get(k) ?? 0) + 1); return this; } }
const c = new Counter([['x', 5]]); c.inc('a').inc('a').inc('x');
r.push(c.get('a'), c.get('x'), c.size, c instanceof Map, c instanceof Counter, [...c.keys()].join());
class DefaultMap extends Map { constructor(def) { super(); this.def = def; } get(k) { if (!this.has(k)) super.set(k, this.def()); return super.get(k); } }
const dm = new DefaultMap(() => []); dm.get('a').push(1); dm.get('a').push(2); r.push(dm.get('a').join(), dm.size, dm.def.name);
class Tags extends Set { #n = 0; add(x) { this.#n++; return super.add(x); } get adds() { return this.#n; } }
const t = new Tags(); t.add(1).add(1).add(2); r.push(t.size, t.adds);
class HttpError extends Error { constructor(status, msg) { super(msg); this.name = 'HttpError'; this.status = status; } }
const e = new HttpError(404, 'nope'); r.push(e instanceof Error, e.status, String(e));
class Deferred extends Promise { static make() { let res; const p = new Deferred((ok) => { res = ok; }); p.resolve = res; return p; } }
const d = Deferred.make(); d.resolve(42);
r.push(await d, d instanceof Promise, d instanceof Deferred, d.then((x) => x) instanceof Deferred, Deferred.resolve(1) instanceof Deferred);
class R extends RegExp { find(s) { return this.exec(s)?.[0]; } } r.push(new R('a+').find('caab'));
JSON.stringify(r)
"#,
        r#"[3,3,3,true,true,true,true,true,true,6,true,true,true,"[1,2,3]","1,2,3",true,7,1,3,2,"3,1",false,2,6,2,true,true,"x,a","1,2",1,"",2,3,true,404,"HttpError: nope",42,true,true,true,true,"aa"]"#,
    );
}

#[test]
fn arguments_objects_as_node() {
    // `arguments` is an arguments object: array-like, not an array, `[object Arguments]`, iterable, its `length` and strict mode's `callee` not enumerable, unmapped (assigning a parameter leaves it), no array methods.
    as_node(
        r#"
function f() { return arguments; }
const a = f(1, 'two', [3]);
function sum() { let s = 0; for (const x of arguments) s += x; return s + arguments.length; }
function g(x) { x = 5; return arguments[0]; }
let err; try { (function () { return arguments.map((x) => x); })(1); } catch (e) { err = e.message; }
let callee; try { f().callee; } catch (e) { callee = e.name; }
JSON.stringify([Array.isArray(a), a.length, a[1], Object.prototype.toString.call(a), a instanceof Array, [...a].length, Array.from(a).length, Array.prototype.slice.call(a, 1), a, Object.keys(a), sum(1, 2, 3), g(1), err, callee, Object.getOwnPropertyNames(f(7))])
"#,
        r#"[false,3,"two","[object Arguments]",false,3,3,["two",[3]],{"0":1,"1":"two","2":[3]},["0","1","2"],9,1,"arguments.map is not a function","TypeError",["0","length","callee"]]"#,
    );
}

#[test]
fn proxy_traps_as_node() {
    // A proxy's `ownKeys`, `getOwnPropertyDescriptor`, `defineProperty`, `getPrototypeOf` and `isExtensible` traps, called by `Object.keys`/`entries`, spread, `JSON.stringify` (its `toJSON` through `get` first), `for … in`, `Reflect.ownKeys`, `getOwnPropertyDescriptor`, `hasOwnProperty`, `instanceof`, an assignment without a `set` trap and `defineProperty`, in node's order and with V8's invariant errors.
    as_node(
        r#"
const log = [];
const p = new Proxy({ a: 1, b: 2 }, {
  ownKeys() { log.push('ownKeys'); return ['a', 'b', 'v']; },
  getOwnPropertyDescriptor(t, k) { log.push('gopd:' + k); return k === 'v' ? { value: 'V', enumerable: true, configurable: true } : Reflect.getOwnPropertyDescriptor(t, k); },
  get(t, k) { if (typeof k === 'string') log.push('get:' + k); return k === 'v' ? 'V' : t[k]; },
});
const r = [];
r.push(Object.keys(p), log.splice(0));
r.push(Object.entries(p), log.splice(0));
r.push({ ...p }, log.splice(0));
r.push(JSON.stringify(p), log.splice(0));
const fk = []; for (const k in p) fk.push(k); r.push(fk, log.splice(0));
r.push(Reflect.ownKeys(p), Object.getOwnPropertyDescriptor(p, 'v'), p.hasOwnProperty('v'), log.splice(0));
class A {}
const pp = new Proxy({}, { getPrototypeOf() { log.push('gpo'); return A.prototype; } });
r.push(pp instanceof A, Object.getPrototypeOf(pp) === A.prototype, log.splice(0));
const d = new Proxy({}, { defineProperty(t, k, desc) { log.push('def:' + k + ':' + JSON.stringify(desc)); return Reflect.defineProperty(t, k, desc); } });
d.x = 1; Object.defineProperty(d, 'y', { value: 2 }); r.push(d.x, d.y, log.splice(0));
const errs = [];
const nc = {}; Object.defineProperty(nc, 'fixed', { value: 1 });
for (const bad of [() => Object.keys(new Proxy({}, { ownKeys: () => ['a', 'a'] })), () => Object.keys(new Proxy(nc, { ownKeys: () => [] })), () => Object.keys(new Proxy({}, { ownKeys: () => [1] })), () => Object.defineProperty(new Proxy({}, { defineProperty: () => false }), 'z', { value: 1 }), () => Object.isExtensible(new Proxy({}, { isExtensible: () => false })), () => Object.getPrototypeOf(new Proxy({}, { getPrototypeOf: () => 5 }))]) {
  try { bad(); } catch (e) { errs.push(e.message); }
}
r.push(errs, Reflect.defineProperty(new Proxy({}, { defineProperty: () => false }), 'z', {}));
r.push(JSON.stringify({ j: new Proxy({ v: 1 }, { get: (t, k) => (k === 'toJSON' ? () => 'custom' : t[k]) }) }));
JSON.stringify(r)
"#,
        r#"[["a","b","v"],["ownKeys","gopd:a","gopd:b","gopd:v"],[["a",1],["b",2],["v","V"]],["ownKeys","gopd:a","get:a","gopd:b","get:b","gopd:v","get:v"],{"a":1,"b":2,"v":"V"},["ownKeys","gopd:a","get:a","gopd:b","get:b","gopd:v","get:v"],"{\"a\":1,\"b\":2,\"v\":\"V\"}",["get:toJSON","ownKeys","gopd:a","gopd:b","gopd:v","get:a","get:b","get:v"],["a","b","v"],["ownKeys","gopd:a","gopd:b","gopd:v"],["a","b","v"],{"value":"V","writable":false,"enumerable":true,"configurable":true},true,["ownKeys","gopd:v","get:hasOwnProperty","gopd:v"],true,true,["gpo","gpo"],1,2,["def:x:{\"value\":1,\"writable\":true,\"enumerable\":true,\"configurable\":true}","def:y:{\"value\":2}"],["'ownKeys' on proxy: trap returned duplicate entries","'ownKeys' on proxy: trap result did not include 'fixed'","1 is not a valid property name","'defineProperty' on proxy: trap returned falsish for property 'z'","'isExtensible' on proxy: trap result does not reflect extensibility of proxy target (which is 'true')","'getPrototypeOf' on proxy: trap returned neither object nor null"],false,"{\"j\":\"custom\"}"]"#,
    );
}
#[test]
fn percent_o_shows_hidden_properties() {
    // `%o` as node's: `showHidden` (an array's `[length]`, keys that are not
    // enumerable, a function's `[length]`/`[name]`/`[prototype]`, a class's
    // members), depth 4; only for the arguments it takes.
    let code = r#"
const o = { a: 1 }; Object.defineProperty(o, 'h', { value: 2 }); o.c = 3;
class B { static s = 1; get g() { return 1; } }
console.log('%o', [1, 'x', { y: [2] }]);
console.log('%o', o);
console.log('%o', function foo(a, b) {});
console.log('%o', (x) => x);
console.log('%o', B);
console.log('%o and %s', [1], [2]);
0"#;
    let (_, out) = zapcode_core::vm::eval_ts_with_output(code).unwrap();
    assert_eq!(out.trim_end(), "[ 1, 'x', { y: [ 2, [length]: 1 ] }, [length]: 3 ]\n{ a: 1, [h]: 2, c: 3 }\n<ref *1> [Function: foo] {\n  [length]: 2,\n  [name]: 'foo',\n  [prototype]: { [constructor]: [Circular *1] }\n}\n[Function (anonymous)] { [length]: 1, [name]: '' }\n<ref *1> [class B] {\n  [length]: 0,\n  [name]: 'B',\n  [prototype]: { [constructor]: [Circular *1], [g]: [Getter] },\n  s: 1\n}\n[ 1, [length]: 1 ] and [ 2 ]");
}

/// Runs `code` with the script's clock hooks (`__now`, `__wait`) calling the
/// external `clock`: the host's clock starts at 1000 and moves only when the
/// run waits (to the time it asked for). Every suspension goes through bytes.
/// Gives the result and the calls made.
fn run_clock(code: &str) -> (Value, Vec<String>) {
    let code = format!("function __now() {{ return clock('now'); }}\nfunction __wait(t) {{ return clock(t); }}\n{code}");
    let runner = ZapcodeRun::new(code, vec![], vec!["clock".into()], ResourceLimits::default()).unwrap();
    let mut state = runner.start(vec![]).unwrap();
    let mut now = 1000.0;
    let mut calls = vec![];
    loop {
        match state {
            VmState::Complete(v) => return (v, calls),
            VmState::Suspended { args, snapshot, .. } => {
                let snapshot = ZapcodeSnapshot::load(&snapshot.dump().unwrap()).unwrap();
                let answer = match &args[0] {
                    Value::String(s) if s.as_ref() == "now" => {
                        calls.push("now".to_string());
                        now
                    }
                    t => {
                        let t = match t { Value::Int(n) => *n as f64, Value::Float(f) => *f, _ => panic!("{t:?}") };
                        calls.push(format!("wait {t}"));
                        now = f64::max(now, t);
                        now
                    }
                };
                state = snapshot.resume(Value::Float(answer)).unwrap();
            }
        }
    }
}

#[test]
fn timers_wait_on_the_hosts_clock_through_bytes() {
    // Deadlines come from `__now()` (read once per turn); with nothing else
    // to run the VM waits once, for the earliest (`__wait(until)`), so two
    // timers in parallel take one wait; one due within the millisecond needs
    // none. Callbacks may make external calls; an interval survives
    // suspensions; a timer pending when the program ends runs before it ends.
    let (v, calls) = run_clock(
        r#"
const log = [];
const t0 = __now();
await Promise.all([new Promise((r) => setTimeout(r, 500)), new Promise((r) => setTimeout(() => r(log.push('b')), 500))]);
setTimeout(() => log.push('zero:' + (__now() - t0)), 0);
await new Promise((r) => setTimeout(r, 1));
let n = 0;
await new Promise((r) => { const iv = setInterval(() => { log.push('iv' + n); if (++n === 2) { clearInterval(iv); r(); } }, 100); });
setTimeout(() => log.push('late'), 50);
log
"#,
    );
    assert_eq!(v.to_js_string(), "b,zero:500,iv0,iv1,late");
    // (The script's own `__now()` in a callback is a call: after it the
    // clock is read again, by the wait for the next deadline.)
    assert_eq!(calls, ["now", "now", "wait 1500", "now", "wait 1501", "wait 1601", "wait 1701", "wait 1751"]);
}

#[test]
fn intl_formats_now_on_the_hosts_clock() {
    // `format()` and `formatToParts()` of no date are now: read through
    // `__now()` (a call of the loop, the host's logged clock), never the
    // machine's.
    let (v, calls) = run_clock(
        r#"
const f = new Intl.DateTimeFormat('en-US', { timeZone: 'UTC', hour: 'numeric', minute: 'numeric', second: 'numeric', fractionalSecondDigits: 3 });
[f.format(), f.formatToParts().length, f.format(1000)].join('|')
"#,
    );
    assert_eq!(v.to_js_string(), "12:00:01.000 AM|9|12:00:01.000 AM");
    assert_eq!(calls, ["now"], "read once in a turn");
}

#[test]
fn values_of_0026_survive_a_suspension_through_bytes() {
    // A subclass's array, map and promise (their prototype, fields, private
    // names), an arguments object, the globals assigned through `globalThis`
    // and pending timers are kept by a snapshot (taken at each call, through
    // bytes); proxies' traps and a species' constructor may make tool calls.
    let (v, calls) = run_ext(
        r#"
class Stack extends Array { #id = 7; peek() { return this[this.length - 1]; } id() { return this.#id; } }
class Bag extends Map { constructor() { super(); this.tag = 'bag'; } }
class Later extends Promise {}
const s = new Stack(); s.push(1, 2);
const b = new Bag(); b.set('k', 3);
const l = new Later((r) => r(ext(4)));
function f() { return arguments; }
const a = f(5, 6);
globalThis.g = ext(1);
const fired = [];
setTimeout(() => fired.push(ext(2)), 10);
const p = new Proxy({}, { ownKeys: () => [String(ext(3))], getOwnPropertyDescriptor: () => ({ value: 1, enumerable: true, configurable: true }), get: (t, k) => ext(9) });
const keys = Object.keys(p), entries = JSON.stringify(Object.entries(p));
class Big extends Array { constructor(...xs) { super(...xs); this.n = ext(8); } }
const m = new Big(1, 2).map((x) => x);
ext(0);
await new Promise((r) => setTimeout(r, 20));
JSON.stringify([s.peek(), s.id(), s instanceof Stack, b.get('k'), b.tag, b instanceof Bag, await l, l instanceof Later, Object.prototype.toString.call(a), a.length, g, fired, keys, entries, m instanceof Big, m.n])
"#,
    );
    assert_eq!(v.to_js_string(), r#"[2,7,true,3,"bag",true,40,true,"[object Arguments]",2,10,[20],["30"],"[[\"30\",90]]",true,80]"#);
    assert!(calls > 5);
}

#[test]
fn a_regexp_match_is_cut_short_by_the_time_limit() {
    // A catastrophic pattern ends with the time limit's error (it would run
    // for ages), however the match is made.
    for code in [r#"/^(a+)+$/.test("a".repeat(40) + "b")"#, r#""a".repeat(40).concat("b").replace(/(a|aa)+$/g, "x")"#, r#"new RegExp("(x+x+)+y").exec("x".repeat(60))"#] {
        let limits = ResourceLimits { time_limit_ms: 200, ..ResourceLimits::default() };
        let r = ZapcodeRun::new(code.to_string(), vec![], vec![], limits).unwrap().run_simple();
        assert!(matches!(r, Err(zapcode_core::ZapcodeError::TimeLimitExceeded)), "{code}: {r:?}");
    }
    // A run after it matches as ever.
    assert_eq!(eval_ts_text(r#"String(/^(a+)+$/.test("aaa"))"#), "true");
}

#[test]
fn regexps_as_node_0026() {
    // Back-references with `i` but not `u` compare by Canonicalize (`ſ`, `ı`
    // are not `s`, `i`; `K` is not the Kelvin sign), groups nest 300 deep.
    as_node(
        r#"
const deep = '('.repeat(300) + 'a' + ')'.repeat(300);
JSON.stringify([/(ſ)\1/i.test('ſs'), /(ı)\1/i.test('ıi'), /(s)\1/i.test('sſ'), /(k)\1/i.test('kK'), /(K)\1/i.test('KK'), /(é)\1/i.test('éÉ'), new RegExp(deep).test('a')])
"#,
        r#"[false,false,false,true,false,true,true]"#,
    );
}

#[test]
fn errors_stacks_say_where() {
    // Each frame as V8 names it (`new C`, `C.method`, `Object.method`, an
    // anonymous one by its place only) with `script:line:column` of the call
    // (or the `new`) it is at.
    let v = eval_ts_text(
        r#"function inner() { throw new Error('boom'); }
function outer() { inner(); }
class A { m() { return new Error('m'); } static s() { return new Error('s'); } constructor(x) { if (x) this.e = new Error('c'); } }
const o = { f() { return new Error('o'); } };
let e; try { outer(); } catch (x) { e = x; }
[e.stack, new A().m().stack.split('\n')[1], A.s().stack.split('\n')[1], new A(1).e.stack.split('\n')[1], o.f().stack.split('\n')[1]].join('|')"#,
    );
    assert_eq!(v, "Error: boom\n    at inner (script:1:26)\n    at outer (script:2:20)\n    at script:5:14|    at A.m (script:3:24)|    at A.s (script:3:62)|    at new A (script:3:113)|    at Object.f (script:4:26)");
}

#[test]
fn subclass_constructors_use_their_own_methods_as_node() {
    // `super(entries)` of a Map (Set) subclass calls its own `set` (`add`)
    // for each, as JavaScript does; `X.from` of a generator (mapped or not)
    // makes an `X`; `X.all` a promise of the subclass, an `async` function's
    // stays a plain promise.
    as_node(
        r#"
const seen = []; class Watched extends Map { set(k, v) { seen.push(k); return super.set(k, v); } } const w = new Watched([['a', 1], ['b', 2]]); class WSet extends Set { add(x) { seen.push('add' + x); return super.add(x); } } new WSet([1, 2]); function* gen() { yield 1; yield 2; } class V extends Array {} class P2 extends Promise {} JSON.stringify([seen, w.size, V.from(gen(), (x) => x * 2) instanceof V, V.from(gen()) instanceof V, P2.all([1]) instanceof P2, (async () => 1)() instanceof P2])
"#,
        r#"[["a","b","add1","add2"],2,true,true,true,false]"#,
    );
}

#[test]
fn what_the_survey_found_as_node() {
    // Proxies of arrays (`push` through the `set` trap, iterated, `Array.isArray`), `instanceof` through a proxy, falsish `set`/`deleteProperty` traps as strict mode has them (not `Reflect.set`), `join` calling elements' `toString`, `parseInt` rounding decimals, a non-writable property defined on `globalThis`, the built-ins its own properties, a timer as a number, a subclass's promise's `constructor`, a subclass's `toString` in a template.
    as_node(
        r#"
const r = [];
const sets = [];
const arr = new Proxy([], { set(t, k, v) { sets.push(String(k)); t[k] = v; return true; } });
arr.push('a', 'b'); r.push(sets.join(), arr.length, Array.isArray(arr), [...arr].join(), arr.map((x) => x + x).join());
class Model { constructor() { return new Proxy(this, {}); } }
r.push(new Model() instanceof Model);
for (const bad of [() => { new Proxy({}, { set: () => false }).x = 1; }, () => { delete new Proxy({ x: 1 }, { deleteProperty: () => false }).x; }]) { try { bad(); } catch (e) { r.push(e.message); } }
r.push(Reflect.set(new Proxy({}, { set: () => false }), 'x', 1));
class M { constructor(v) { this.v = v; } toString() { return '$' + this.v; } }
r.push([new M(1), null, new M(2)].join(' | '), parseInt('99999999999999999999'));
Object.defineProperty(globalThis, 'constant', { value: 42, writable: false });
let g; try { constant = 1; } catch (e) { g = e.message; }
r.push(constant, g, Object.getOwnPropertyNames(globalThis).includes('Array'), globalThis.NaN !== globalThis.NaN);
const t = setTimeout(() => {}, 1); r.push(Number.isInteger(+t)); clearTimeout(t);
class TP extends Promise {} r.push(TP.resolve(1).then((x) => x).constructor.name);
class TagSet extends Set { toString() { return [...this].join('|'); } } r.push(`${new TagSet(['x', 'y'])}`);
JSON.stringify(r)
"#,
        r#"["0,1,length",2,true,"a,b","aa,bb",true,"'set' on proxy: trap returned falsish for property 'x'","'deleteProperty' on proxy: trap returned falsish for property 'x'",false,"$1 |  | $2",100000000000000000000,42,"Cannot assign to read only property 'constant' of object '#<Object>'",true,true,true,"TP","x|y"]"#,
    );
}

#[test]
fn arguments_spread_apply_and_regexp_subclass_members_as_node() {
    // `[...arguments]` as the only use of it, `f.apply(this, arguments)` and
    // other array-likes, a timer cleared by its number, a `RegExp`
    // subclass's own `test` before the built-in's.
    as_node(
        r#"
function f() { return [...arguments]; }
function sum(a, b) { return a + b; } function g() { return sum.apply(null, arguments); }
let fired = false; const t = setTimeout(() => { fired = true; }, 1); clearTimeout(+t);
class T extends RegExp { test() { return 'over'; } }
await new Promise((r) => setTimeout(r, 5));
JSON.stringify([f(1, 2), g(1, 2), sum.apply(null, { length: 2, 0: 1, 1: 2 }), Reflect.apply(sum, null, { length: 2, 0: 3, 1: 4 }), fired, new T('a').test('a'), parseInt('123456789012345678901234567890')])
"#,
        r#"[[1,2],3,3,7,false,"over",1.2345678901234568e+29]"#,
    );
}

// ── 0027: strings that round-trip, async stack traces, iterator helpers, wrappers, proxies through their traps, Timeout objects, performance and crypto, ICU4C's lunar calendars, v-flag folding, and the rest ──

#[test]
fn copy_within_as_node_0027() {
    // `copyWithin` of arrays (holes copied as holes) and typed arrays, the array itself given back.
    as_node(
        r###"
const a = [1, 2, 3, 4, 5];
JSON.stringify([[1,2,3,4,5].copyWithin(0, 3), [1,2,3,4,5].copyWithin(-2), [1,2,3,4,5].copyWithin(0, 3, 4), [1,2,3,4,5].copyWithin(-2, -3, -1), a.copyWithin(1, 0) === a, a, 1 in [1, , 3].copyWithin(0, 1), [...new Uint8Array([1,2,3,4,5]).copyWithin(0, 3)], [...new Float64Array([1,2,3]).copyWithin(1, 0)]])
"###,
        r###"[[4,5,3,4,5],[1,2,3,1,2],[4,2,3,4,5],[1,2,3,3,4],true,[1,1,2,3,4],true,[4,5,3,4,5],[1,1,2]]"###,
    );
}

#[test]
fn typed_array_subclasses_keep_their_class_as_node() {
    // What a typed array subclass's `map`, `filter`, `slice`, `subarray` and its `from`/`of` make is of the subclass (`toReversed`, `toSorted`, `with` make the base kind); inspected by its class.
    as_node(
        r###"
class Bytes extends Uint8Array { sum() { return this.reduce((a, b) => a + b, 0); } }
const b = new Bytes([1, 2, 3, 4]);
const m = b.map((x) => x * 2), f = b.filter((x) => x > 1), s = b.slice(1), sa = b.subarray(1);
JSON.stringify([m instanceof Bytes, f instanceof Bytes, s instanceof Bytes, sa instanceof Bytes, m.sum(), Bytes.from([5, 6]) instanceof Bytes, Bytes.of(1) instanceof Bytes, b.toReversed() instanceof Bytes, b.with(0, 9) instanceof Bytes, __inspect(b, 2)])
"###,
        r###"[true,true,true,true,20,true,true,false,false,"Bytes(4) [Uint8Array] [ 1, 2, 3, 4 ]"]"###,
    );
}

#[test]
fn wrapper_objects_as_node() {
    // `new String`/`Number`/`Boolean` and `Object(primitive)`: objects (`typeof`, truthy, identity) converted to their value by the operators, `==`, `JSON.stringify`, with their value's methods and a string's characters; `instanceof`; inspected as node; `extends String`/`Number`/`Boolean`.
    as_node(
        r###"
const s = new String('ab'), n = new Number(3), b = new Boolean(false);
class Name extends String { shout() { return this.toUpperCase() + '!'; } }
class Money extends Number { fmt() { return '$' + this.toFixed(2); } }
const x = new Name('hi'), m = new Money(4.5);
JSON.stringify([typeof s, typeof n, s.valueOf(), n + 1, b ? 'truthy' : 'falsy', s.length, s[1], s + 'c', s instanceof String, n instanceof Number, s == 'ab', s === 'ab', new String('a') == new String('a'), [s, n, b], Object.prototype.toString.call(s), n.toFixed(2), s.toUpperCase(), x.shout(), x.length, x instanceof String, `${x}`, m.fmt(), m + 1, __inspect([s, n, b, x, m, Object(1), Object('x')], 2)])
"###,
        r###"["object","object","ab",4,"truthy",2,"b","abc",true,true,true,false,false,["ab",3,false],"[object String]","3.00","AB","HI!",2,true,"hi","$4.50",5.5,"[\n  [String: 'ab'],\n  [Number: 3],\n  [Boolean: false],\n  [String (Name): 'hi'],\n  [Number (Money): 4.5],\n  [Number: 1],\n  [String: 'x']\n]"]"###,
    );
}

#[test]
fn a_promise_subclass_own_then_is_called_as_node() {
    // `await` and `Promise.resolve` adopt a promise whose constructor is not `Promise` through its `then` (a subclass's own is called), in JavaScript's turns; `X.resolve(v)` of a subclass settles at once.
    as_node(
        r###"
const log = [];
class P extends Promise { then(a, b) { log.push('then'); return super.then(a, b); } }
const p = P.resolve(1);
(async () => { log.push('v' + await p); })();
Promise.resolve(p).then((v) => log.push('r' + v));
class Q extends Promise {}
const q = Q.resolve(2);
(async () => { await q; log.push('aq'); })();
Promise.resolve().then(() => log.push('t1')).then(() => log.push('t2')).then(() => log.push('t3')).then(() => log.push('t4'));
const same = Promise.resolve(q) === q;
await new Promise((r) => setTimeout(r, 1));
JSON.stringify([log, same])
"###,
        r###"[["then","then","t1","t2","v1","r1","aq","t3","t4"],false]"###,
    );
}

#[test]
fn proxy_trap_invariants_as_node() {
    // A proxy's `get`, `has`, `set` and `deleteProperty` traps checked against the target's non-configurable (and a non-extensible target's) properties, with V8's messages; `Reflect.set`/`deleteProperty` say `false` for a falsish trap.
    as_node(
        r###"
const t = {}; Object.defineProperty(t, 'x', { value: 1, writable: false, configurable: false });
Object.defineProperty(t, 'g', { set(v) {}, configurable: false });
const p = new Proxy(t, { get: () => 2, has: () => false, deleteProperty: () => true, set: () => true });
const fr = Object.preventExtensions({ k: 1 });
const q = new Proxy(fr, { has: () => false, deleteProperty: () => true });
const out = [];
for (const f of [() => p.x, () => p['g'], () => 'x' in p, () => delete p.x, () => { p.x = 5; }, () => Reflect.get(p, 'x'), () => 'k' in q, () => delete q.k, () => Reflect.set(new Proxy({}, { set: () => false }), 'a', 1), () => { 'use strict'; new Proxy({}, { set: () => 0 }).a = 1; }]) {
  try { out.push(f()); } catch (e) { out.push(e.name + ': ' + e.message); }
}
JSON.stringify(out)
"###,
        r###"["TypeError: 'get' on proxy: property 'x' is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value (expected '1' but got '2')","TypeError: 'get' on proxy: property 'g' is a non-configurable accessor property on the proxy target and does not have a getter function, but the trap did not return 'undefined' (got '2')","TypeError: 'has' on proxy: trap returned falsish for property 'x' which exists in the proxy target as non-configurable","TypeError: 'deleteProperty' on proxy: trap returned truish for property 'x' which is non-configurable in the proxy target","TypeError: 'set' on proxy: trap returned truish for property 'x' which exists in the proxy target as a non-configurable and non-writable data property with a different value","TypeError: 'get' on proxy: property 'x' is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value (expected '1' but got '2')","TypeError: 'has' on proxy: trap returned falsish for property 'k' but the proxy target is not extensible","TypeError: 'deleteProperty' on proxy: trap returned truish for property 'k' but the proxy target is non-extensible",false,"TypeError: 'set' on proxy: trap returned falsish for property 'a'"]"###,
    );
}

#[test]
fn proxies_of_arrays_through_their_traps_as_node() {
    // `for … in` over a proxy asks for each key's descriptor as it gets to it; iterating a proxy of an array, spreading it, `JSON.stringify` and the reading array methods go through its `get` (and `has`) traps, as node calls them.
    as_node(
        r###"
const log = [];
const h = { ownKeys(t) { log.push('ownKeys'); return Reflect.ownKeys(t); }, getOwnPropertyDescriptor(t, k) { log.push('gopd ' + String(k)); return Reflect.getOwnPropertyDescriptor(t, k); }, get(t, k, r) { log.push('get ' + String(k)); return Reflect.get(t, k, r); }, has(t, k) { log.push('has ' + String(k)); return Reflect.has(t, k); } };
const p = new Proxy({ a: 1, b: 2 }, h);
for (const k in p) { log.push('body ' + k); }
const pa = new Proxy([10, 20], h);
for (const x of pa) log.push('v' + x);
const spread = [...pa];
const mapped = pa.map((x) => x + 1);
const json = JSON.stringify(pa);
const joined = pa.join('-');
JSON.stringify([log, spread, mapped, json, joined])
"###,
        r###"[["ownKeys","gopd a","body a","gopd b","body b","get Symbol(Symbol.iterator)","get length","get 0","v10","get length","get 1","v20","get length","get Symbol(Symbol.iterator)","get length","get 0","get length","get 1","get length","get map","get length","get constructor","has 0","get 0","has 1","get 1","get toJSON","get length","get 0","get 1","get join","get length","get 0","get 1"],[10,20],[11,21],"[10,20]","10-20"]"###,
    );
}

#[test]
fn iterator_helpers_as_node() {
    // `Iterator`, `Iterator.from`, and `map`/`filter`/`take`/`drop`/`flatMap` (lazy: each item read when asked for) and `reduce`/`toArray`/`forEach`/`some`/`every`/`find` on generators, the built-in iterators, helpers and subclasses of `Iterator`; closing what they read; node's errors; `async` callbacks give promises.
    as_node(
        r###"
const log = [];
function* nums() { try { for (let i = 1; i <= 5; i++) { log.push('y' + i); yield i; } } finally { log.push('closed'); } }
const it = nums().map((x) => { log.push('m' + x); return x * 2; }).filter((x) => x % 4 === 0).take(2);
log.push('made');
for (const v of it) log.push('v' + v);
class Range extends Iterator { #i = 0; #n; constructor(n) { super(); this.#n = n; } next() { return this.#i < this.#n ? { value: this.#i++, done: false } : { value: undefined, done: true }; } }
const errs = [];
for (const f of [() => nums().map(1), () => nums().take(-1), () => [].values().reduce((a, b) => a), () => new Iterator(), () => Iterator.from(5)]) { try { f(); } catch (e) { errs.push(e.name + ': ' + e.message); } }
const h = [1, 2].values().map((x) => x);
const promised = await Promise.all(nums().map(async (x) => x * 3).toArray());
JSON.stringify([log, nums().flatMap((x) => (x < 3 ? [x, x] : [])).toArray(), nums().reduce((a, x, i) => a + x * i, 0), nums().some((x) => x > 2), nums().every((x) => x > 0), nums().find((x) => x > 3), new Range(4).map((x) => x * x).toArray(), new Range(3) instanceof Iterator, [...new Range(2)], Iterator.from({ i: 0, next() { return this.i < 2 ? { value: this.i++, done: false } : { done: true }; } }).toArray(), Object.fromEntries(['a=1', 'b=2'].values().map((l) => l.split('='))), errs, String(h), __inspect(h, 2), promised])
"###,
        r###"[["made","y1","m1","y2","m2","v4","y3","m3","y4","m4","v8","closed","y1","y2","y3","y4","y5","closed","y1","y2","y3","y4","y5","closed","y1","y2","y3","y4","y5","closed","y1","y2","y3","closed","y1","y2","y3","y4","y5","closed","y1","y2","y3","y4","closed"],[1,1,2,2],40,true,true,4,[0,1,4,9],true,[0,1],[0,1],{"a":"1","b":"2"},["TypeError: string \"Iterator.prototype.map\" is not a function","RangeError: -1 must be positive","TypeError: Reduce of a done iterator with no initial value","TypeError: Abstract class Iterator not directly constructable","TypeError: Iterator.from called on non-object"],"[object Iterator Helper]","Object [Iterator Helper] {}",[3,6,9,12,15]]"###,
    );
}

#[test]
fn timer_objects_show_node_s_fields() {
    // A `Timeout`'s and an `Immediate`'s fields as node shows them (`[TimersList]` while armed, `_destroyed` once fired or cleared, `-1` and `null` once cleared), with values
    // that don't depend on the machine: `_idleStart` on the run's clock from its first reading, the `asyncId`s (a `Timeout`'s number) from 2 in the order the timers were made
    // (node's also count its other resources). An `Immediate` has no number.
    as_node(
        r###"
const a = setTimeout(() => {}, 10);
const b = setInterval(function tick() {}, 20, 'x');
const c = setImmediate(() => {}, 1);
const armed = [__inspect(a, 2), __inspect(b, 2), __inspect(c, 2)];
clearTimeout(a); clearInterval(b);
const ids = [+a, +b, +c];
armed.concat([__inspect(a, 2), JSON.stringify(ids)]).join('\n')
"###,
        r###"Timeout {
  _idleTimeout: 10,
  _idlePrev: [TimersList],
  _idleNext: [TimersList],
  _idleStart: 0,
  _onTimeout: [Function (anonymous)],
  _timerArgs: undefined,
  _repeat: null,
  _destroyed: false,
  [Symbol(refed)]: true,
  [Symbol(kHasPrimitive)]: false,
  [Symbol(asyncId)]: 2,
  [Symbol(triggerId)]: 0,
  [Symbol(kAsyncContextFrame)]: undefined
}
Timeout {
  _idleTimeout: 20,
  _idlePrev: [TimersList],
  _idleNext: [TimersList],
  _idleStart: 0,
  _onTimeout: [Function: tick],
  _timerArgs: [Array],
  _repeat: 20,
  _destroyed: false,
  [Symbol(refed)]: true,
  [Symbol(kHasPrimitive)]: false,
  [Symbol(asyncId)]: 3,
  [Symbol(triggerId)]: 0,
  [Symbol(kAsyncContextFrame)]: undefined
}
Immediate {
  _idleNext: null,
  _idlePrev: null,
  _onImmediate: [Function (anonymous)],
  _argv: [ 1 ],
  _destroyed: false,
  [Symbol(refed)]: true,
  [Symbol(asyncId)]: 4,
  [Symbol(triggerId)]: 0,
  [Symbol(kAsyncContextFrame)]: undefined
}
Timeout {
  _idleTimeout: -1,
  _idlePrev: null,
  _idleNext: null,
  _idleStart: 0,
  _onTimeout: null,
  _timerArgs: undefined,
  _repeat: null,
  _destroyed: true,
  [Symbol(refed)]: true,
  [Symbol(kHasPrimitive)]: true,
  [Symbol(asyncId)]: 2,
  [Symbol(triggerId)]: 0,
  [Symbol(kAsyncContextFrame)]: undefined
}
[2,3,null]"###,
    );
}

#[test]
fn timer_order_as_node() {
    // Timers and immediates in node's order (a main module's first turn: an immediate before a 0 ms timeout; due timers before the immediates of a later check, those set by an immediate after them).
    // (node's usual order: its timers are compared with the time elapsed, which varies from run to run; here time moves only by waiting.)
    as_node(
        r###"
const log = [];
setImmediate(() => { setTimeout(() => log.push('t-in-i'), 0); setImmediate(() => log.push('i-in-i')); });
setTimeout(() => { setTimeout(() => log.push('t-in-t'), 0); setImmediate(() => log.push('i-in-t')); }, 0);
setTimeout(() => log.push('t1'), 1); setTimeout(() => log.push('t2'), 2);
setImmediate(() => log.push('i0'));
await new Promise((r) => setTimeout(r, 50));
log.join(' ')
"###,
        r###"i0 i-in-i t1 t-in-i i-in-t t2 t-in-t"###,
    );
}

#[test]
fn errors_stacks_have_async_callers_as_node() {
    // An error's `stack` lists the `async` functions waiting at `await` for the one it was made in (`at async f (…)`, the top level too, `Promise.all` by index) and the built-in a callback ran in (`Array.map`), each with where it is.
    as_node(
        r###"
async function leaf() { await null; throw new Error('deep'); }
async function mid() { await leaf(); }
async function top() { await mid(); }
const o = { async m() { await null; return new Error('m').stack; } };
async function par() { await Promise.all([1].map(async (x) => { await null; throw new Error('in all'); })); }
const out = [];
try { await top(); } catch (e) { out.push(e.stack); }
out.push(await o.m());
try { await par(); } catch (e) { out.push(e.stack); }
[1].map(function cb() { out.push(new Error('in map').stack); });
out.join('\n')
"###,
        r###"Error: deep
    at leaf (script:2:43)
    at async mid (script:3:24)
    at async top (script:4:24)
    at async script:8:7
Error: m
    at Object.m (script:5:44)
    at async script:9:10
Error: in all
    at script:6:83
    at async Promise.all (index 0)
    at async par (script:6:24)
    at async script:10:7
Error: in map
    at cb (script:11:34)
    at Array.map (<anonymous>)
    at script:11:5"###,
    );
}

#[test]
fn chinese_and_dangi_calendars_as_node() {
    // The Chinese and Korean calendars' dates as node's ICU computes them (before 1900 too).
    as_node(
        r###"
const fc = new Intl.DateTimeFormat('en-u-ca-chinese', { timeZone: 'UTC', year: 'numeric', month: 'long', day: 'numeric' });
const fd = new Intl.DateTimeFormat('en-u-ca-dangi', { timeZone: 'UTC', year: 'numeric', month: 'numeric', day: 'numeric' });
const days = [-7000000000000, -4500000000000, -2524521600000, -2208988800000, -1700000000000, 1735689600000, 2745014400000, 3000000000000];
days.map((t) => fc.format(t) + ' | ' + fd.format(t)).join('\n')
"###,
        r###"Second Month 8, 1748(wu-chen) | 2/8/1748
Fifth Month 2, 1827(ding-hai) | 5/2/1827
Twelfth Month 11, 1889(ji-chou) | 12/11/1889
Twelfth Month 1, 1899(ji-hai) | 12/1/1899
First Month 16, 1916(bing-chen) | 1/15/1916
Twelfth Month 2, 2024(jia-chen) | 12/2/2024
Eleventh Month 20, 2056(bing-zi) | 11/20/2056
Twelfth Month 18, 2064(jia-shen) | 12/18/2064"###,
    );
}

#[test]
fn v_flag_case_insensitive_sets_as_node() {
    // With `v` and `i` each operand of `--`, `&&` and `[^…]` is case-folded first (as V8 has it: not a first operand that is a single character, not an operation's result again).
    as_node(
        r###"
const t = (p, x) => (new RegExp(p, 'vi').test(x) ? 1 : 0);
[t('[\\p{L}--[a-z]]', 'A'), t('[\\p{Lu}&&[A-Z]]', 'a'), t('[[a-z]--[aeiou]]', 'E'), t('[^[a-z]--[x]]', 'X'), t('[\\q{abc}--\\q{ABC}]', 'abc'), t('[[ſ]--[s]]', 'S'), t('[a--b]', 'A'), t('[a&&a]', 'A'), t('[[a]&&a]', 'A'), t('[[a--b]x]', 'A'), t('[^a--b]', 'A'), t('[\\p{Ll}--a]', 'A')].join('')
"###,
        r###"010100001010"###,
    );
}

#[test]
fn performance_and_crypto_shapes_as_node() {
    // `performance` and `crypto` are there (on the VM's own clock and sequence here: no host hooks), `crypto.subtle.digest` computing SHA-1/256/384/512, its errors as node's.
    as_node(
        r###"
const hex = (b) => [...new Uint8Array(b)].map((x) => x.toString(16).padStart(2, '0')).join('');
const enc = new TextEncoder().encode('hello');
const out = [typeof performance.now(), typeof performance.timeOrigin, crypto.randomUUID().length, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(crypto.randomUUID()), crypto.getRandomValues(new Uint8Array(8)).length, Object.prototype.toString.call(crypto)];
for (const alg of ['SHA-1', 'SHA-256', 'SHA-384', 'SHA-512', { name: 'sha-256' }]) out.push(hex(await crypto.subtle.digest(alg, enc)).slice(0, 16));
try { await crypto.subtle.digest('MD5', enc); } catch (e) { out.push(e.name + ': ' + e.message); }
try { crypto.getRandomValues(new Float64Array(1)); } catch (e) { out.push(e.name + ': ' + e.message); }
JSON.stringify(out)
"###,
        r###"["number","number",36,true,8,"[object Crypto]","aaf4c61ddcc5e8a2","2cf24dba5fb0a30e","59e1748777448c69","9b71d224bd62f378","2cf24dba5fb0a30e","NotSupportedError: Unrecognized algorithm name","TypeMismatchError: The data argument must be an integer-type TypedArray"]"###,
    );
}

#[test]
fn iterator_helpers_and_proxy_traps_suspend_through_bytes() {
    // An iterator helper's callbacks, the iterator it reads (a generator
    // making tool calls), `toArray`/`reduce`/`some`'s, a checked `get` trap,
    // a proxy of an array read through its traps, `for … in`'s descriptor
    // trap and a typed subclass's `map` may each make a tool call: every
    // suspension goes through bytes.
    let (v, calls) = run_ext(
        r#"
function* g() { yield ext(1); yield ext(2); yield ext(3); }
const lazy = g().map((x) => x + ext(4)).filter((x) => x !== 50);
const a = [...lazy];
const r = g().reduce((s, x) => s + ext(x), 0);
const some = g().some((x) => ext(x) > 150);
const flat = g().flatMap((x) => [x, ext(5)]).take(4).toArray();
const p = new Proxy([7, 8], { get: (t, k, rc) => (k === '0' ? ext(9) : Reflect.get(t, k, rc)), has: (t, k) => ext(1) > 0 && k in t });
const viaTraps = [[...p], p.map((x) => x), JSON.stringify(p)];
const desc = [];
for (const k in new Proxy({ x: 1, y: 2 }, { getOwnPropertyDescriptor: (t, k) => (desc.push(ext(6)), Reflect.getOwnPropertyDescriptor(t, k)) })) desc.push(k);
const frozen = {}; Object.defineProperty(frozen, 'z', { value: 70, writable: false, configurable: false });
const checked = new Proxy(frozen, { get: () => ext(7) }).z;
class B extends Uint8Array {}
const typed = new B([1, 2]).map((x) => ext(x));
JSON.stringify([a, r, some, flat, viaTraps, desc, checked, typed instanceof B, [...typed]])
"#,
    );
    assert_eq!(v.to_js_string(), r#"[[60,70],600,true,[10,50,20,50],[[90,8],[90,8],"[90,8]"],[60,"x",60,"y"],70,true,[10,20]]"#);
    assert!(calls > 20, "{calls}");
}

#[test]
fn strings_from_outside_round_trip_through_bytes() {
    // (0027) U+10F800–U+10FFFF from the host are characters (two units),
    // not lone surrogates, and leave the VM as they came, through
    // suspensions too; a lone surrogate made inside still is one (and
    // leaves as U+FFFD, as node writes it).
    let text = "a\u{10F800}b\u{10FFFF}\u{1F600}";
    let code = r#"const s = ext(t); [s.length, s.codePointAt(1).toString(16), [...s].length, s.isWellFormed(), encodeURIComponent(s.slice(1, 3)), JSON.parse(JSON.stringify(s)) === s, s, s.slice(1, 2)].join('|')"#;
    let runner = ZapcodeRun::new(code.to_string(), vec!["t".into()], vec!["ext".into()], ResourceLimits::default()).unwrap();
    let mut state = runner.start(vec![("t".to_string(), Value::String(text.into()))]).unwrap();
    loop {
        match state {
            VmState::Complete(v) => {
                assert_eq!(v.to_js_string(), format!("8|10f800|5|true|%F4%8F%A0%80|true|{text}|\u{FFFD}"));
                break;
            }
            VmState::Suspended { args, snapshot, .. } => {
                assert_eq!(args[0], Value::String(text.into()), "the host gets the text it gave");
                let snapshot = ZapcodeSnapshot::load(&snapshot.dump().unwrap()).unwrap();
                state = snapshot.resume(args[0].clone()).unwrap();
            }
        }
    }
}

/// Runs `code` with `__now`, `__wait` and `__random` hooks on the host's
/// clock and randomness (each a call through bytes), as `run_clock`.
fn run_hooks(code: &str) -> (Value, Vec<String>) {
    let code = format!("function __now() {{ return clock('now'); }}\nfunction __wait(t) {{ return clock(t); }}\nfunction __random() {{ return clock('random'); }}\n{code}");
    let runner = ZapcodeRun::new(code, vec![], vec!["clock".into()], ResourceLimits::default()).unwrap();
    let mut state = runner.start(vec![]).unwrap();
    let (mut now, mut r) = (1_700_000_000_000.0, 0.125);
    let mut calls = vec![];
    loop {
        match state {
            VmState::Complete(v) => return (v, calls),
            VmState::Suspended { args, snapshot, .. } => {
                let snapshot = ZapcodeSnapshot::load(&snapshot.dump().unwrap()).unwrap();
                let answer = match &args[0] {
                    Value::String(s) if s.as_ref() == "now" => {
                        calls.push("now".to_string());
                        now += 3.0;
                        now
                    }
                    Value::String(s) if s.as_ref() == "random" => {
                        calls.push("random".to_string());
                        r += 0.25;
                        r
                    }
                    t => {
                        let t = t.to_number();
                        calls.push(format!("wait {t}"));
                        now = f64::max(now, t);
                        now
                    }
                };
                state = snapshot.resume(Value::Float(answer)).unwrap();
            }
        }
    }
}

#[test]
fn performance_and_crypto_on_the_hosts_hooks_through_bytes() {
    // `performance.now()` is the host's clock since its first reading
    // (`timeOrigin`), read once in a turn; `crypto.randomUUID()` and
    // `getRandomValues()` read the host's randomness once each: the same
    // answers give the same bytes (a run replays to them).
    let code = r#"
const t0 = performance.now(), origin = performance.timeOrigin;
await new Promise((r) => setTimeout(r, 100));
const t1 = performance.now();
const u = crypto.randomUUID();
const bytes = crypto.getRandomValues(new Uint8Array(4));
JSON.stringify([t0, origin, t1, u, [...bytes]])
"#;
    let (v, calls) = run_hooks(code);
    let (again, _) = run_hooks(code);
    assert_eq!(v.to_js_string(), again.to_js_string());
    let out: Vec<String> = v.to_js_string().trim_matches(['[', ']']).split(',').map(String::from).collect();
    assert_eq!(&out[..3], ["0", "1700000000003", "100"]);
    assert!(out[3].len() == 38 && out[3].as_bytes()[15] == b'4', "{}", out[3]);
    assert_eq!(calls, ["now", "wait 1700000000103", "random", "random"]);
}

#[test]
fn an_interval_never_cleared_says_so_when_a_limit_ends_the_run() {
    // As node's process, a run with an interval never cleared goes on
    // until its limits end it; the error says an interval was pending.
    let limits = ResourceLimits { time_limit_ms: 300, ..ResourceLimits::default() };
    let r = ZapcodeRun::new("let n = 0; setInterval(() => { n++; }, 10); 'set'".to_string(), vec![], vec![], limits).unwrap().run_simple();
    let e = r.unwrap_err();
    assert!(e.to_string().starts_with("execution time limit exceeded (the run was kept going by an interval still pending"), "{e}");
    // Cleared, it ends.
    assert_eq!(eval_ts_text("const iv = setInterval(() => {}, 10); clearInterval(iv); 'done'"), "done");
}
#[test]
fn collator_search_usage_as_node() {
    // `Intl.Collator`'s `usage: "search"` compares by ICU's search collations (`de`: `ä` as `ae`; `da`: `aa` as `å`; Arabic's and Persian's letters alike), as node.
    as_node(
        r###"
const words = ['a', 'A', 'á', 'ä', 'ae', 'aa', 'å', 'ö', 'oe', 'ø', 'ß', 'ss', 'ك', 'ک', 'ي', 'ی', 'ü', 'ue', '가', 'ㄱ'];
const out = [];
for (const loc of ['en', 'de', 'da', 'sv', 'fa', 'ar', 'ko', 'tr']) {
  const c = new Intl.Collator(loc, { usage: 'search', sensitivity: 'base' });
  let line = loc + ' ';
  for (let i = 0; i < words.length; i++) for (let j = i + 1; j < words.length; j++) line += c.compare(words[i], words[j]) + 1;
  out.push(line);
}
out.push(new Intl.Collator('de', { usage: 'search' }).resolvedOptions().collation, ['resume', 'Résumé', 'other'].filter((w) => new Intl.Collator('en', { usage: 'search', sensitivity: 'base' }).compare(w, 'resume') === 0).join());
out.join('\n')
"###,
        r###"en 1110010000000000000110010000000000000100100000000000000010000000000000220000000000000200000000000000000000000000010000000000200000000000000000000100000000000000000002200002200022002200000002
de 1100010000000000000100010000000000000000100000000000001220000000000000220000000000000200000000000000000000000000120000000000200000000000000000000100000000000000000002200002200022002200100002
da 1100000000000000000100000000000000000000000000000000002000202200002200000000000000000122222000022002222200002200212200002200000000000002200002200100000000000000000002200002200022002200200002
sv 1100000000000000000100000000000000000000000000000000002220202200002200200000000000000000000000000000202200002200212200002200000000000002200002200100000000000000000002200002200022002200200002
fa 1110010000000000000110010000000000000100100000000000000010000000000000220000000000000200000000000000000000000000010000000000200000000000000000000100000000000000000002200002200022002200000002
ar 1110010000000000000110010000000000000100100000000000000010000000000000220000000000000200000000000000000000000000010000000000200000000000000000000100000000000000000002200002200022002200000002
ko 1110010000000000000110010000000000000100100000000000000010000000000000220000000000000200000000000000000000000000010000000000200000000000000000000100000000000000000002200002200022002200000002
tr 1110010000000000000110010000000000000100100000000000000010000000000000220000000000000200000000000000000000000000220000000000200000000000000000000100000000000000000002200002200022002200200002
default
resume,Résumé"###,
    );
}

// ── 0028: v-flag strings, array methods and listings through proxies' traps, string wrappers' characters, timer fields, helpers closing on a throw, typed array species, functions' own properties, host frames left out of stacks ──

#[test]
fn v_flag_one_character_strings_as_node() {
    // `\q{…}`'s one-character strings with `i` in `v` mode: folded but not closed under case (`/[\q{a}]/iv` takes no `A`, `/[\q{A}]/iv` takes `a`), longer ones matched ignoring case, as V8 has them.
    as_node(
        r###"
const cases = [[/[\q{a}]/iv, 'A'], [/[\q{a}]/iv, 'a'], [/[\q{A}]/iv, 'a'], [/[\q{a|bc}]/iv, 'A'], [/[\q{a|bc}]/iv, 'BC'], [/[\q{a}--b]/iv, 'A'], [/[\q{a}&&a]/iv, 'a'], [/[^\q{a}]/iv, 'A'], [/[^\q{a}]/iv, 'a'], [/[x\q{a}]/iv, 'A'], [/[\q{ſ}]/iv, 's'], [/[\q{k}]/iv, 'K'], [/[\q{ab}]/iv, 'Ab'], [/[\q{a}]/v, 'A']];
cases.map(([r, s]) => `${r} ${s} ${r.test(s)}`).join('\n')
"###,
        r###"/[\q{a}]/iv A false
/[\q{a}]/iv a true
/[\q{A}]/iv a true
/[\q{a|bc}]/iv A false
/[\q{a|bc}]/iv BC true
/[\q{a}--b]/iv A false
/[\q{a}&&a]/iv a true
/[^\q{a}]/iv A true
/[^\q{a}]/iv a false
/[x\q{a}]/iv A false
/[\q{ſ}]/iv s true
/[\q{k}]/iv K false
/[\q{ab}]/iv Ab true
/[\q{a}]/v A false"###,
    );
}

#[test]
fn array_methods_change_proxies_through_their_traps_as_node() {
    // Array methods that change their object, on a proxy of an array (or an array-like, or a string's wrapper): each read, write, `in` and `delete` an operation on it, in node's order (a `set` that `Reflect.set`s through the receiver defining it through its `getOwnPropertyDescriptor` and `defineProperty` traps); the readers with callbacks interleave their reads and calls; `Proxy.push` in the stack.
    as_node(
        r###"
const log = [];
const h = {};
for (const t of ['get', 'set', 'has', 'deleteProperty', 'defineProperty', 'getOwnPropertyDescriptor']) h[t] = (...a) => { log.push(t + ' ' + String(a[1]) + (t === 'set' ? '=' + JSON.stringify(a[2]) : t === 'defineProperty' ? '=' + JSON.stringify(a[2].value) : '')); return Reflect[t](...a); };
const out = [];
const run = (name, init, f) => { log.length = 0; const p = new Proxy(init, h); const r = f(p); out.push(name + ' ' + JSON.stringify(r === p ? 'p' : r) + ' ' + JSON.stringify(init) + ': ' + log.join(', ')); };
run('push', [1, 2], (p) => p.push(3, 4));
run('pop', [1, 2], (p) => p.pop());
run('shift', [1, , 3], (p) => p.shift());
run('unshift', [1, 2], (p) => p.unshift(0));
run('splice', [1, 2, 3, 4], (p) => p.splice(1, 2, 'a'));
run('reverse', [1, , 3], (p) => p.reverse());
run('fill', [1, 2, 3], (p) => p.fill(0, 1));
run('copyWithin', [1, 2, 3, 4], (p) => p.copyWithin(0, 2));
run('sort', [3, 1, , 2], (p) => p.sort());
run('forEach', [1, 2], (p) => p.forEach((x) => log.push('cb ' + x)));
run('find', [1, 2, 3], (p) => p.find((x) => x === 2));
run('includes', [1, 2], (p) => p.includes(1));
try { new Proxy([1], { set() { return false; } }).push(2); } catch (e) { out.push(e.message); }
try { new Proxy([1], { set() { throw new Error('nope'); } }).push(2); } catch (e) { out.push(e.stack.split('\n').slice(0, 2).join(' | ')); }
const like = { 0: 'a', 1: 'b', length: 2 };
out.push(Array.prototype.push.call(like, 'c'), JSON.stringify(like), Array.prototype.pop.call(like), Array.prototype.reverse.call(like)[0], JSON.stringify(Array.prototype.splice.call(like, 0, 1)), JSON.stringify(like));
try { Array.prototype.push.call('ab', 'c'); } catch (e) { out.push(e.message); }
out.join('\n')
"###,
        r###"push 4 [1,2,3,4]: get push, get length, set 2=3, getOwnPropertyDescriptor 2, defineProperty 2=3, set 3=4, getOwnPropertyDescriptor 3, defineProperty 3=4, set length=4, getOwnPropertyDescriptor length, defineProperty length=4
pop 2 [1]: get pop, get length, get 1, deleteProperty 1, set length=1, getOwnPropertyDescriptor length, defineProperty length=1
shift 1 [null,3]: get shift, get length, get 0, has 1, deleteProperty 0, has 2, get 2, set 1=3, getOwnPropertyDescriptor 1, defineProperty 1=3, deleteProperty 2, set length=2, getOwnPropertyDescriptor length, defineProperty length=2
unshift 3 [0,1,2]: get unshift, get length, has 1, get 1, set 2=2, getOwnPropertyDescriptor 2, defineProperty 2=2, has 0, get 0, set 1=1, getOwnPropertyDescriptor 1, defineProperty 1=1, set 0=0, getOwnPropertyDescriptor 0, defineProperty 0=0, set length=3, getOwnPropertyDescriptor length, defineProperty length=3
splice [2,3] [1,"a",4]: get splice, get length, get constructor, has 1, get 1, has 2, get 2, has 3, get 3, set 2=4, getOwnPropertyDescriptor 2, defineProperty 2=4, deleteProperty 3, set 1="a", getOwnPropertyDescriptor 1, defineProperty 1="a", set length=3, getOwnPropertyDescriptor length, defineProperty length=3
reverse "p" [3,null,1]: get reverse, get length, has 0, get 0, has 2, get 2, set 0=3, getOwnPropertyDescriptor 0, defineProperty 0=3, set 2=1, getOwnPropertyDescriptor 2, defineProperty 2=1
fill "p" [1,0,0]: get fill, get length, set 1=0, getOwnPropertyDescriptor 1, defineProperty 1=0, set 2=0, getOwnPropertyDescriptor 2, defineProperty 2=0
copyWithin "p" [3,4,3,4]: get copyWithin, get length, has 2, get 2, set 0=3, getOwnPropertyDescriptor 0, defineProperty 0=3, has 3, get 3, set 1=4, getOwnPropertyDescriptor 1, defineProperty 1=4
sort "p" [1,2,3,null]: get sort, get length, has 0, get 0, has 1, get 1, has 2, has 3, get 3, set 0=1, getOwnPropertyDescriptor 0, defineProperty 0=1, set 1=2, getOwnPropertyDescriptor 1, defineProperty 1=2, set 2=3, getOwnPropertyDescriptor 2, defineProperty 2=3, deleteProperty 3
forEach undefined [1,2]: get forEach, get length, has 0, get 0, cb 1, has 1, get 1, cb 2
find 2 [1,2,3]: get find, get length, get 0, get 1
includes true [1,2]: get includes, get length, get 0
'set' on proxy: trap returned falsish for property '1'
Error: nope |     at Object.set (script:20:38)
3
{"0":"a","1":"b","2":"c","length":3}
c
b
["b"]
{"0":"a","length":1}
Cannot assign to read only property 'length' of object '[object String]'"###,
    );
}

#[test]
fn string_wrappers_own_their_characters_as_node() {
    // A string's wrapper owns its characters (enumerable, read-only, fixed) and `length` (hidden): listed by `Object.keys` & co., `for … in`, spread, `Object.assign` (strings as sources too), shown only as node shows them; writing one is strict mode's `TypeError` (`[object String]`); `new String(o)`, `new Number(o)` and a subclass's `super(o)` convert by the object's own methods.
    as_node(
        r###"
const s = new String('ab');
s.x = 1;
const keys = []; for (const k in s) keys.push(k);
const out = [JSON.stringify([Object.keys(s), Object.entries(s), Object.values(s), Object.getOwnPropertyNames(s), keys, 0 in s, 2 in s, s.hasOwnProperty('length'), Object.hasOwn(s, 1)])];
out.push(JSON.stringify(Object.getOwnPropertyDescriptors(new String('a'))), JSON.stringify({ ...s }), JSON.stringify(Object.assign({}, 'hi', s)));
out.push(__inspect(s, 2), __inspect(Object('😀'), 2));
for (const f of [() => { s[0] = 'z'; }, () => { s.length = 1; }, () => { delete s[1]; }]) { try { f(); } catch (e) { out.push(e.message); } }
s[5] = 'q'; out.push(JSON.stringify(Object.keys(s)), s[5]);
class X extends String { constructor(v) { super(v); this.y = 2; } }
out.push(JSON.stringify(Object.keys(new X('hi'))), __inspect(new X('hi'), 2));
const o = { toString() { return 'T'; }, valueOf() { return 7; } };
out.push(__inspect([new String(o), new Number(o), new Number({ [Symbol.toPrimitive](h) { return h === 'number' ? 42 : 'x'; } }), new String({ [Symbol.toPrimitive](h) { return h; } })], 2));
class Y extends String {} out.push(String(new Y(o)), Object.keys(new Y(o)).join());
out.join('\n')
"###,
        r###"[["0","1","x"],[["0","a"],["1","b"],["x",1]],["a","b",1],["0","1","length","x"],["0","1","x"],true,false,true,true]
{"0":{"value":"a","writable":false,"enumerable":true,"configurable":false},"length":{"value":1,"writable":false,"enumerable":false,"configurable":false}}
{"0":"a","1":"b","x":1}
{"0":"a","1":"b","x":1}
[String: 'ab'] { x: 1 }
[String: '😀']
Cannot assign to read only property '0' of object '[object String]'
Cannot assign to read only property 'length' of object '[object String]'
Cannot delete property '1' of [object String]
["0","1","5","x"]
q
["0","1","y"]
[String (X): 'hi'] { y: 2 }
[ [String: 'T'], [Number: 7], [Number: 42], [String: 'string'] ]
T
0"###,
    );
}

#[test]
fn timer_fields_are_own_properties_as_node() {
    // A `Timeout`'s and an `Immediate`'s fields are its own properties, kept as node keeps them (linked in node's `TimersList`s while armed, as its `append` links them; `_destroyed` once its callback ran; cleared: `-1`, `null`); the callback's `this` is the timer object itself; what node prints is what they hold.
    as_node(
        r###"
const out = [];
const t = setTimeout(function () { out.push('in ' + (this === t) + ' ' + t._destroyed + ' ' + t._idlePrev); }, 100);
out.push(JSON.stringify(Object.keys(t)), t._idleTimeout, t._idlePrev === t._idleNext, t._idlePrev._idleNext === t, t._idlePrev.msecs, typeof t._idleStart, t._repeat, t._destroyed, t.hasOwnProperty('_onTimeout'));
const u = setTimeout(() => {}, 100); out.push(t._idleNext === u, u._idlePrev === t, u._idleNext === t._idlePrev);
clearTimeout(u);
await new Promise((r) => setTimeout(r, 150));
out.push('after ' + t._destroyed + ' ' + t._idleTimeout + ' ' + (t._onTimeout !== null) + ' ' + t._idlePrev);
const iv = setInterval(() => {}, 50); out.push(iv._repeat, iv._timerArgs); clearInterval(iv); out.push(iv._idleTimeout, iv._onTimeout, iv._destroyed);
const im = setImmediate((a) => {}, 1); out.push(JSON.stringify(Object.keys(im)), JSON.stringify(im._argv), im._destroyed);
t.foo = 1; out.push(__inspect(t, 2).split('\n').filter((l) => !l.includes('_idleStart')).join('\n'));
out.join('\n')
"###,
        r###"["_idleTimeout","_idlePrev","_idleNext","_idleStart","_onTimeout","_timerArgs","_repeat","_destroyed"]
100
true
true
100
number

false
true
false
false
false
in true false null
after true 100 true null
50

-1

true
["_idleNext","_idlePrev","_onImmediate","_argv","_destroyed"]
[1]
false
Timeout {
  _idleTimeout: 100,
  _idlePrev: null,
  _idleNext: null,
  _onTimeout: [Function (anonymous)],
  _timerArgs: undefined,
  _repeat: null,
  _destroyed: true,
  foo: 1,
  [Symbol(refed)]: true,
  [Symbol(kHasPrimitive)]: false,
  [Symbol(asyncId)]: 2,
  [Symbol(triggerId)]: 0,
  [Symbol(kAsyncContextFrame)]: undefined
}"###,
    );
}

#[test]
fn iterator_helpers_close_what_they_read_on_a_throw_as_node() {
    // A throw out of an iterator helper's callback (or of `reduce` & co.'s, a built-in one's too) closes the iterator it reads (its `return()`; one that throws gives way to the callback's throw) and leaves the helper done.
    as_node(
        r###"
const out = [];
function* g(tag) { try { yield 1; yield 2; yield 3; } finally { out.push('closed ' + tag); } }
for (const m of ['map', 'filter', 'flatMap', 'forEach', 'some', 'every', 'find', 'reduce']) {
  try { const r = g(m)[m]((x) => { if (x === 2) throw new Error('boom ' + m); return m === 'flatMap' ? [x] : x; }, 0); if (r && typeof r.next === 'function') r.toArray(); } catch (e) { out.push(e.message); }
}
const it = { i: 0, next() { return { value: this.i++, done: false }; }, return() { out.push('return called'); return {}; }, [Symbol.iterator]() { return this; } };
try { Iterator.from(it).map((x) => { if (x === 1) throw new Error('x'); return x; }).toArray(); } catch (e) { out.push(e.message); }
function* g2() { try { yield '{"a":1}'; yield 'bad'; } finally { out.push('g2 closed'); } }
try { g2().map(JSON.parse).toArray(); } catch (e) { out.push(e.name); }
const it4 = { next() { return { value: 1, done: false }; }, return() { throw new Error('from return'); } };
try { Iterator.from(it4).map(() => { throw new Error('from cb'); }).next(); } catch (e) { out.push(e.message); }
const h = g('h').map(() => { throw 1; }); try { h.next(); } catch (e) { out.push('caught ' + e); } out.push(JSON.stringify(h.next()));
out.join('\n')
"###,
        r###"closed map
boom map
closed filter
boom filter
closed flatMap
boom flatMap
closed forEach
boom forEach
closed some
closed every
boom every
closed find
closed reduce
return called
x
g2 closed
SyntaxError
from cb
closed h
caught 1
{"done":true}"###,
    );
}

#[test]
fn typed_array_subclass_constructors_run_for_species_as_node() {
    // A typed array subclass's own constructor (or its `Symbol.species`) makes what `map`, `filter`, `slice`, `subarray`, `from` and `of` give, in the specification's order, checked as V8 checks it; `Symbol.species` of the built-ins that have one is the constructor.
    as_node(
        r###"
const out = [];
class Bytes extends Uint8Array { constructor(...a) { out.push('ctor ' + a.length + ' ' + typeof a[0]); super(...a); this.tag = 'b'; } sum() { return this.reduce((x, y) => x + y, 0); } }
const b = new Bytes([1, 2, 3]);
const m = b.map((x) => x * 2);
out.push(__inspect(m, 2), m instanceof Bytes, m.tag, m.sum());
out.push(__inspect(b.filter((x) => x > 1), 2), __inspect(b.slice(1), 2), __inspect(b.subarray(1), 2));
out.push(__inspect(Bytes.from([5, 6]), 2), __inspect(Bytes.of(7), 2));
class Small extends Uint8Array { static get [Symbol.species]() { return Uint8Array; } }
out.push(__inspect(new Small(2).map((x) => x), 2), new Small([1, 2]).slice(0) instanceof Small, Bytes[Symbol.species] === Bytes, Array[Symbol.species] === Array);
let small = false;
class T extends Uint8Array { constructor(...a) { if (small && typeof a[0] === 'number') super(1); else super(...a); } }
const t = T.from([1, 2, 3, 4]); small = true;
for (const f of [() => t.slice(0), () => t.map((x) => x), () => T.of(1, 2), () => t.filter(() => true)]) { try { out.push(__inspect(f(), 2)); } catch (e) { out.push(e.message); } }
out.push(__inspect(t.subarray(1), 2));
out.join('\n')
"###,
        r###"ctor 1 object
ctor 1 number
Bytes(3) [Uint8Array] [ 2, 4, 6, tag: 'b' ]
true
b
12
ctor 1 number
ctor 1 number
ctor 3 object
Bytes(2) [Uint8Array] [ 2, 3, tag: 'b' ]
Bytes(2) [Uint8Array] [ 2, 3, tag: 'b' ]
Bytes(2) [Uint8Array] [ 2, 3, tag: 'b' ]
ctor 1 number
ctor 1 number
Bytes(2) [Uint8Array] [ 5, 6, tag: 'b' ]
Bytes(1) [Uint8Array] [ 7, tag: 'b' ]
Uint8Array(2) [ 0, 0 ]
false
true
true
Derived TypedArray constructor created an array which was too small
Derived TypedArray constructor created an array which was too small
Derived TypedArray constructor created an array which was too small
Derived TypedArray constructor created an array which was too small
T(3) [Uint8Array] [ 2, 3, 4 ]"###,
    );
}

#[test]
fn proxy_listings_check_the_get_trap_as_node() {
    // Listing a proxy (`Object.entries`/`values`, spread, `Object.assign`, `JSON.stringify`, object rest) reads its values through its `get` trap, checked against a non-configurable, non-writable property of its target, in node's order of traps; `Reflect.set` with a proxy receiver defines through the receiver's traps.
    as_node(
        r###"
const t = {}; Object.defineProperty(t, 'x', { value: 1, enumerable: true, writable: false, configurable: false });
const p = new Proxy(t, { get() { return 2; } });
const out = [];
for (const [name, f] of [['entries', () => Object.entries(p)], ['values', () => Object.values(p)], ['spread', () => ({ ...p })], ['assign', () => Object.assign({}, p)], ['json', () => JSON.stringify(p)], ['rest', () => { const { ...r } = p; return r; }]]) {
  try { out.push(name + ' ' + JSON.stringify(f())); } catch (e) { out.push(name + ' ' + e.constructor.name + ': ' + e.message); }
}
const log = [];
const q = new Proxy({ a: 1, b: 2 }, { get(t, k, r) { log.push('get ' + String(k)); return Reflect.get(t, k, r); }, ownKeys(t) { log.push('ownKeys'); return Reflect.ownKeys(t); }, getOwnPropertyDescriptor(t, k) { log.push('gopd ' + k); return Reflect.getOwnPropertyDescriptor(t, k); } });
for (const f of [() => Object.entries(q), () => JSON.stringify(q), () => ({ ...q }), () => Object.assign({}, q), () => { const { a, ...r } = q; return r; }]) { log.length = 0; out.push(JSON.stringify(f()) + ': ' + log.join(', ')); }
const r = new Proxy({}, { getOwnPropertyDescriptor(t, k) { log.push('gopd ' + k); return Reflect.getOwnPropertyDescriptor(t, k); }, defineProperty(t, k, d) { log.push('def ' + k + '=' + d.value); return Reflect.defineProperty(t, k, d); } });
log.length = 0; Reflect.set({}, 'k', 5, r); out.push(log.join(', ') + ' ' + JSON.stringify(r));
out.join('\n')
"###,
        r###"entries TypeError: 'get' on proxy: property 'x' is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value (expected '1' but got '2')
values TypeError: 'get' on proxy: property 'x' is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value (expected '1' but got '2')
spread TypeError: 'get' on proxy: property 'x' is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value (expected '1' but got '2')
assign TypeError: 'get' on proxy: property 'x' is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value (expected '1' but got '2')
json TypeError: 'get' on proxy: property 'x' is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value (expected '1' but got '2')
rest TypeError: 'get' on proxy: property 'x' is a read-only and non-configurable data property on the proxy target but the proxy did not return its actual value (expected '1' but got '2')
[["a",1],["b",2]]: ownKeys, gopd a, get a, gopd b, get b
"{\"a\":1,\"b\":2}": get toJSON, ownKeys, gopd a, gopd b, get a, get b
{"a":1,"b":2}: ownKeys, gopd a, get a, gopd b, get b
{"a":1,"b":2}: ownKeys, gopd a, get a, gopd b, get b
{"b":2}: get a, ownKeys, gopd b, get b
gopd k, def k=5 {"k":5}"###,
    );
}

#[test]
fn functions_own_length_name_and_prototype_as_node() {
    // Functions and classes own `length`, `name` and `prototype` (as V8 lists and describes them); getters and setters are named `get x`/`set x`, functions at computed keys by the key (`[Symbol.iterator]`); `Function.prototype` has an empty name; a generator function's `prototype` is a `Generator`'s; `new.target`; built-in functions' `length`s; an error's `stack` its first own property.
    as_node(
        r###"
const show = (o) => Reflect.ownKeys(o).map((k) => { const d = Object.getOwnPropertyDescriptor(o, k); const kind = 'value' in d ? (typeof d.value === 'function' ? 'fn(' + d.value.name + '/' + d.value.length + ')' : 'v') : 'acc(' + (d.get ? d.get.name : '-') + ',' + (d.set ? d.set.name : '-') + ')'; return String(k) + ':' + kind + ':' + (d.enumerable ? 'e' : '') + (d.configurable ? 'c' : '') + (d.writable ? 'w' : ''); }).join(' ');
function f(a, b) {} const ar = (x) => x; async function af() {} function* gf() {}
class C { static s = 1; static m() {} get g() { return 1; } set g(v) {} [Symbol.iterator]() {} ['comp' + 'uted']() {} static get [Symbol.species]() { return C; } }
class D extends C { constructor(x, y) { super(); } }
const o = { get a() { return 1; }, set a(v) {}, ['k' + 1]: () => 1, [Symbol('s')]() {}, method() {} };
const out = [];
for (const [n, v] of [['f', f], ['ar', ar], ['af', af], ['gf', gf], ['C', C], ['D', D], ['bound', f.bind(null, 1)], ['Cproto', C.prototype], ['o', o]]) out.push(n + ' ' + show(v));
out.push([Function.prototype.name === '', Function.prototype.length, Object.getPrototypeOf(class {}).name === '', Object.prototype.toString.call(gf.prototype), Object.getOwnPropertyNames(gf.prototype).length].join());
function F() { if (!new.target) return new F(); this.x = new.target === F; }
class B { constructor() { this.t = new.target.name; } } class E extends B {}
out.push([F().x, new F().x, new B().t, new E().t].join());
function g() {} g.extra = 1; g.prototype.m = 1;
out.push(JSON.stringify([Object.keys(g), Object.entries(g), Object.getOwnPropertyNames(g), Object.getOwnPropertyNames(new TypeError('t', { cause: 1 }))]));
out.push([Math.max, parseInt, JSON.parse, Array.isArray, Object.keys, String.prototype.trim, Promise.all, [].push, setTimeout].map((f) => `${f.name}/${f.length}`).join(' '));
out.join('\n')
"###,
        r###"f length:v:c name:v:c prototype:v:w
ar length:v:c name:v:c
af length:v:c name:v:c
gf length:v:c name:v:c prototype:v:w
C length:v:c name:v:c prototype:v: m:fn(m/0):cw s:v:ecw Symbol(Symbol.species):acc(get [Symbol.species],-):c
D length:v:c name:v:c prototype:v:
bound length:v:c name:v:c
Cproto constructor:fn(C/0):cw g:acc(get g,set g):c computed:fn(computed/0):cw Symbol(Symbol.iterator):fn([Symbol.iterator]/0):cw
o a:acc(get a,set a):ec k1:fn(k1/0):ecw method:fn(method/0):ecw Symbol(s):fn([s]/0):ecw
true,0,true,[object Generator],0
true,true,B,E
[["extra"],[["extra",1]],["length","name","prototype","extra"],["stack","message","cause"]]
max/2 parseInt/2 parse/2 isArray/1 keys/1 trim/0 all/1 push/1 setTimeout/2"###,
    );
}

#[test]
fn what_the_0028_survey_found_as_node() {
    // `Object.assign` of strings and arrays; Set and Map iterators previewed, a string's iterator a `String Iterator`; V8's words for built-in methods on receivers they can't take; assigning a name declared nowhere is a `ReferenceError`; `Reflect.get`'s receiver; a stack leaves out the constructors making the error and says where a property read failed; `Symbol.toStringTag` over an error's tag; a timer's callback is the timer's `_onTimeout`/`_onImmediate` in a stack.
    as_node(
        r###"
const out = [];
out.push(JSON.stringify([Object.assign({}, null, { a: 1 }, 'hi'), Object.assign({}, [7, 8])]));
const m = new Map([['a', 1], ['b', { x: 1 }]]); const it = m.entries(); it.next();
out.push(__inspect([it, m.keys(), m.values(), new Set([1, 2]).entries(), [1][Symbol.iterator](), 'ab'[Symbol.iterator]()], 2), String('x'[Symbol.iterator]()));
for (const f of [() => Array.prototype.map.call(null, (x) => x), () => Array.prototype.push.call(undefined), () => String.prototype.trim.call(null), () => Map.prototype.get.call({}), () => Promise.prototype.then.call(1), () => Promise.prototype.finally.call(1), () => { undeclared = 1; }]) { try { f(); } catch (e) { out.push(e.name + ': ' + e.message); } }
out.push(Reflect.get({ get g() { return this; } }, 'g', 42), Reflect.get(new Proxy({}, { get(t, k, r) { return r; } }), 'x', 7));
class ValidationError extends Error { constructor(m) { super(m); this.name = 'ValidationError'; } }
function make() { return new ValidationError('bad'); }
const ve = make();
out.push(ve.stack.split('\n').slice(0, 3).join(' | '), JSON.stringify(Object.getOwnPropertyNames(ve)));
function vm() { try { null.x; } catch (e) { return e; } }
out.push(vm().stack.split('\n')[1]);
class Tagged extends Error { get [Symbol.toStringTag]() { return 'T'; } }
out.push(Object.prototype.toString.call(new Tagged()), Object.prototype.toString.call(Object.defineProperty(new Error(), Symbol.toStringTag, { value: 'E2' })));
await new Promise((r) => setTimeout(() => { out.push(new Error('t').stack.split('\n')[1]); r(); }, 1));
await new Promise((r) => setTimeout(function tick() { out.push(new Error('t').stack.split('\n')[1]); r(); }, 1));
await new Promise((r) => setImmediate(() => { out.push(new Error('t').stack.split('\n')[1]); r(); }));
out.push(__inspect([1, 2, 3, 4, 5], 0), __inspect({ a: [1, 2] }, 0));
out.join('\n')
"###,
        r###"[{"0":"h","1":"i","a":1},{"0":7,"1":8}]
[
  [Map Entries] { [ 'b', { x: 1 } ] },
  [Map Iterator] { 'a', 'b' },
  [Map Iterator] { 1, { x: 1 } },
  [Set Entries] { [ 1, 1 ], [ 2, 2 ] },
  Object [Array Iterator] {},
  Object [String Iterator] {}
]
[object String Iterator]
TypeError: Array.prototype.map called on null or undefined
TypeError: Cannot convert undefined or null to object
TypeError: String.prototype.trim called on null or undefined
TypeError: Method Map.prototype.get called on incompatible receiver #<Object>
TypeError: Method Promise.prototype.then called on incompatible receiver 1
TypeError: Promise.prototype.finally called on non-object
ReferenceError: undeclared is not defined
42
7
ValidationError: bad |     at make (script:9:26) |     at script:10:12
["stack","message","name"]
    at vm (script:12:28)
[object T]
[object E2]
    at Timeout._onTimeout (script:16:54)
    at Timeout.tick [as _onTimeout] (script:17:64)
    at Immediate._onImmediate (script:18:56)
[ 1, 2, 3, 4, 5 ]
{ a: [Array] }"###,
    );
}

#[test]
fn proxy_traps_helpers_species_and_conversions_of_0028_suspend_through_bytes() {
    // Each new call of the loop may make a tool call and resume from bytes:
    // a proxy's trap in a generic array method and in `Reflect.set`'s
    // receiver, a typed array subclass's constructor run for species, a
    // generator's `finally` run by a helper closing it, `new String(o)`'s
    // `toString`, a listing's `get` trap.
    let (v, calls) = run_ext(
        r###"
const log = [];
const p = new Proxy([1, 2], { set(t, k, v) { log.push(ext(1)); t[k] = v; return true; } });
p.push(3); p.unshift(0);
class B extends Uint8Array { constructor(...a) { super(...a); this.z = ext(2); } }
const m = new B([1, 2]).map((x) => x + ext(3));
function* g() { try { yield 1; yield 2; } finally { log.push(ext(4)); } }
try { g().map(() => { throw 0; }).toArray(); } catch {}
const s = new String({ toString() { return 'v' + ext(5); } });
const q = new Proxy({ a: 1 }, { get(t, k) { return ext(6); } });
const e = Object.entries(q);
const r = new Proxy({}, { defineProperty(t, k, d) { log.push(ext(7)); return Reflect.defineProperty(t, k, d); } });
Reflect.set({}, 'k', 1, r);
JSON.stringify([log, [...m], m.z, String(s), e, Object.keys(r), [...p]])
"###,
    );
    assert_eq!(v.to_js_string(), r#"[[10,10,10,10,10,10,10,40,70],[31,32],20,"v50",[["a",60]],["k"],[0,1,2,3]]"#);
    assert_eq!(calls, 15);
}

#[test]
fn host_frames_are_left_out_of_stacks() {
    // With an origin, a stack shows the script's own code only: the host's
    // frames (its prelude, its wrapper's caller) are left out, and a host's
    // function running the script's lines (the wrapper it is the body of)
    // shows unnamed, as a module's top level does in node (`wrap` is the
    // host's: not shown); so do the `async` frames waiting for it.
    let src = "function wrap(f) { return f(); }\nasync function main() {\nfunction inner() { return new Error('x'); }\nconst a = wrap(inner).stack;\nawait null;\nreturn [a, new Error('y').stack, await (async () => { await null; return new Error('z').stack; })()].join('\\n');\n}\nconst r = await main();\nr";
    let runner = ZapcodeRun::new(src.to_string(), vec![], vec![], ResourceLimits::default()).unwrap().with_origin("script", 3, 6);
    let VmState::Complete(v) = runner.run(vec![]).unwrap().state else { panic!() };
    assert_eq!(
        v.to_js_string(),
        "Error: x\n    at inner (script:1:27)\n    at script:2:11\nError: y\n    at script:4:12\nError: z\n    at script:4:74\n    at async script:4:34"
    );
}

// ── 0029: own inspections, node's symbols on timers, errors' stack accessor, captureStackTrace, collections' own methods, the global object's accessors kept by snapshots ──

#[test]
fn own_inspections_are_called_as_node_calls_them() {
    // An object's `[Symbol.for('nodejs.util.inspect.custom')]` (its own, its class's, a getter's) called
    // as node's `util.inspect` calls it: with the depth left, node's options and `inspect`, before the
    // depth cut (so past it too) and the cycle check, not for a prototype's own (`A.prototype` is `{}`), a
    // string shown as it is (re-indented), anything else inspected in its place, the object itself as if
    // it had none; `%s` and `%o` call it, `customInspect: false` doesn't; what it throws is thrown.
    as_node(
        r###"
const c = Symbol.for('nodejs.util.inspect.custom');
const out = [];
let seen;
class A { [c](d, o, i) { seen = [d, o, i]; return 'A!'; } }
out.push(__format([new A()]));
out.push(__format(seen[0], Object.keys(seen[1]).join(), seen[1].depth, seen[1].stylize('x', 'number'), seen[2].name, typeof seen[2]));
out.push(__format('%o', new A()), __format(seen[0], seen[1].showHidden, seen[1].depth));
class B { constructor() { this.x = 1; } [c]() { return { y: 2, self: this }; } }
out.push(__format(new B(), [new B()]));
class C { [c]() { return 5; } }
out.push(__format(new C(), '%s|%d|%j', new A(), new A(), new A()));
class D { [c](d, o, inspect) { return 'D(' + inspect({ a: [1, 2, { b: 3 }] }, o) + ')'; } }
out.push(__format({ d: new D() }));
class E { [c]() { throw new Error('nope'); } }
try { __format(new E()); } catch (e) { out.push('caught ' + e.message); }
const o = { [c]: () => 'arrow' };
out.push(__format(o, { o }), __format(A.prototype, Object.create(A.prototype)));
class F { [c](d) { return `F${d}`; } }
out.push(__format({ a: { b: { c: { d: new F() } } } }, { a: { b: { c: new F() } } }, [[[new F()]]]));
class G { get [c]() { return () => 'getter'; } }
out.push(__format(new G()));
class M { [c](d, o, inspect) { return 'M ' + inspect({ x: 'a'.repeat(30), y: 'b'.repeat(30), z: 1 }, { ...o, depth: o.depth - 1 }); } }
out.push(__format({ level1: { m: new M() } }));
out.push(__inspect(new A(), 2, { customInspect: false }), __inspect({ f: new F() }, 0), __inspect({ f: new F() }, null));
class P extends A {} class Q extends B {}
out.push(__format(new P(), P.prototype, Q.prototype, new Map([[new F(), new F()]])));
out.join('\n')
"###,
        r###"[ A! ]
1 stylize,showHidden,depth,colors,customInspect,showProxy,maxArrayLength,maxStringLength,breakLength,compact,sorted,getters,numericSeparator 2 x inspect function
A!
4 true 4
{ y: 2, self: { y: 2, self: { y: 2, self: [Object] } } } [ { y: 2, self: { y: 2, self: [Object] } } ]
5 %s|%d|%j A! A! A!
{ d: D({ a: [ 1, 2, { b: 3 } ] }) }
caught nope
arrow { o: arrow }
{} A!
{ a: { b: { c: [Object] } } } { a: { b: { c: F-1 } } } [ [ [ F-1 ] ] ]
getter
{
  level1: {
    m: M {
      x: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
      y: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
      z: 1
    }
  }
}
A {}
{ f: F-1 }
{ f: Fnull }
A! A {} B {} Map(1) { F1 => F1 }"###,
    );
}

#[test]
fn timers_have_nodes_symbols_and_own_inspection() {
    // A `Timeout`'s and an `Immediate`'s node's symbols (`Symbol(refed)`, `Symbol(kHasPrimitive)`,
    // `Symbol(asyncId)`, `Symbol(triggerId)`, `Symbol(kAsyncContextFrame)`) are their own properties, kept
    // up to date by `ref`/`unref` and `+t`; a `Timeout`'s `[Symbol.toPrimitive]` is no own property; a
    // `Timeout` is inspected at depth 0 wherever it is (its own inspection), not with `customInspect:
    // false`; a prototype's own `constructor` doesn't name it (`A.prototype` is `{}`, a subclass's
    // prototype its parent's).
    as_node(
        r###"
const out = [];
const t = setTimeout(() => {}, 5); const i = setImmediate(() => {});
out.push(Reflect.ownKeys(t).map(String).join(), Reflect.ownKeys(i).map(String).join());
const sym = (o, d) => o[Object.getOwnPropertySymbols(o).find((s) => s.description === d)];
out.push(__format(sym(t, 'refed'), sym(t, 'kHasPrimitive'), typeof sym(t, 'asyncId')));
t.unref(); +t; out.push(__format(sym(t, 'refed'), sym(t, 'kHasPrimitive'), t[Symbol.toPrimitive] === t[Symbol.toPrimitive], Object.getOwnPropertySymbols(t).length));
out.push(__format({ a: { b: { t } } }).replace(/_idleStart: \d+/, '_idleStart: N').replace(/asyncId\)\]: \d+/, 'asyncId)]: N').replace(/expiry: \d+/g, 'expiry: N'));
out.push(__inspect(t, 0, { customInspect: false }).split('\n').length > 3 ? 'raw' : 'custom');
clearTimeout(t); clearImmediate(i);
class A { m() {} } class B extends A {} function F() {}
out.push(__format(A.prototype, B.prototype, Object.create(B.prototype), F.prototype, [A.prototype]));
out.join('\n')
"###,
        r###"_idleTimeout,_idlePrev,_idleNext,_idleStart,_onTimeout,_timerArgs,_repeat,_destroyed,Symbol(refed),Symbol(kHasPrimitive),Symbol(asyncId),Symbol(triggerId),Symbol(kAsyncContextFrame)
_idleNext,_idlePrev,_onImmediate,_argv,_destroyed,Symbol(refed),Symbol(asyncId),Symbol(triggerId),Symbol(kAsyncContextFrame)
true false number
false true true 5
{
  a: {
    b: {
      t: Timeout {
        _idleTimeout: 5,
        _idlePrev: [TimersList],
        _idleNext: [TimersList],
        _idleStart: N,
        _onTimeout: [Function (anonymous)],
        _timerArgs: undefined,
        _repeat: null,
        _destroyed: false,
        [Symbol(refed)]: false,
        [Symbol(kHasPrimitive)]: true,
        [Symbol(asyncId)]: N,
        [Symbol(triggerId)]: 0,
        [Symbol(kAsyncContextFrame)]: undefined
      }
    }
  }
}
raw
{} A {} B {} {} [ {} ]"###,
    );
}

#[test]
fn an_errors_stack_is_v8s_accessor() {
    // An error's `stack` is V8's own accessor (one anonymous getter and setter all errors share, not
    // enumerable, its first own property), its first line made when it is first read (a `name` set in the
    // constructor, a `message` changed before), then kept; assigning it keeps the accessor; `delete`
    // removes it; `structuredClone` keeps it; `Error.captureStackTrace(o, f)` (leaving out `f` and the
    // calls above it), `Error.stackTraceLimit`, `Error.prepareStackTrace`; an `AggregateError`'s `errors`
    // after its `message`.
    as_node(
        r###"
const out = [];
const e = new Error('x'), e2 = new TypeError('y');
const d = Object.getOwnPropertyDescriptor(e, 'stack'), d2 = Object.getOwnPropertyDescriptor(e2, 'stack');
out.push(__format(d.get === d2.get, d.set === d2.set, JSON.stringify(d.get.name), d.get.length, d.set.length, String(d.get), d.enumerable, d.configurable, 'value' in d));
out.push(__format(Object.getOwnPropertyNames(e), Object.getOwnPropertyNames(new Error('c', { cause: 1 })), Object.getOwnPropertyNames(new AggregateError([1], 'm'))));
e.stack = 'custom'; out.push(__format(Object.getOwnPropertyDescriptor(e, 'stack').get === d.get, e.stack, d.get.call({}), d.get.call(Object.create(e))));
class E extends Error { constructor(m) { super(m); this.name = 'E'; } }
out.push(__format(Object.getOwnPropertyNames(new E('z')), new E('z').stack.split('\n')[0]));
out.push(__format(delete e2.stack, e2.stack, Object.getOwnPropertyNames(e2)));
const m = new Error('a'); m.message = 'b'; out.push(m.stack.split('\n')[0]); m.message = 'c'; out.push(m.stack.split('\n')[0]);
out.push(__format(Object.getOwnPropertyDescriptor(Object.freeze(new Error('fz')), 'stack').configurable, { ...new Error('sp') }, JSON.stringify(new Error('j')), Object.keys(new Error('k'))));
try { null.x; } catch (err) { out.push(__format(Object.getOwnPropertyDescriptor(err, 'stack').set === d.set)); }
const c = structuredClone(new RangeError('cl')); out.push(c.stack.split('\n')[0]);
const p = new Error('p'); Object.defineProperty(p, 'stack', { value: 'mine' }); out.push(__format(p));
out.push(__format(typeof Error.captureStackTrace, Error.stackTraceLimit, Object.getOwnPropertyNames(Error), Object.getOwnPropertyNames(TypeError), String(Error.captureStackTrace), Error.captureStackTrace.length));
class AppError extends Error { constructor(msg, code) { super(msg); this.name = 'AppError'; this.code = code; Error.captureStackTrace(this, AppError); } }
function thrower() { throw new AppError('bad', 42); }
try { thrower(); } catch (x) { out.push(__format(x.stack.split('\n')[0], x.stack.split('\n')[1].trim().split(' ')[1], x.code, Object.getOwnPropertyNames(x))); }
const o = { message: 'hi' }; Error.captureStackTrace(o); out.push(__format(o.stack.split('\n')[0], Object.getOwnPropertyDescriptor(o, 'stack').enumerable, Object.keys(o)));
function outer() { const x = {}; Error.captureStackTrace(x, outer); return x.stack.split('\n')[1].includes('outer'); } out.push(String(outer()));
try { Error.captureStackTrace(5); } catch (x) { out.push(x.message); }
out.join('\n')
"###,
        r###"true true "" 0 1 function () { [native code] } false true false
[ 'stack', 'message' ] [ 'stack', 'message', 'cause' ] [ 'stack', 'message', 'errors' ]
true custom undefined custom
[ 'stack', 'message', 'name' ] E: z
true undefined [ 'message' ]
Error: b
Error: b
false {} {} []
true
RangeError: cl
[mine]
function 10 [
  'length',
  'name',
  'prototype',
  'captureStackTrace',
  'prepareStackTrace',
  'stackTraceLimit'
] [ 'length', 'name', 'prototype' ] function captureStackTrace() { [native code] } 2
AppError: bad thrower 42 [ 'stack', 'message', 'name', 'code' ]
Error: hi false [ 'message' ]
false
invalid_argument"###,
    );
}

#[test]
fn collections_methods_are_their_kinds_own() {
    // `Set.prototype.has` is no `Map.prototype.has`: each kind's methods (and `[Symbol.iterator]`) are its
    // own, and called on any other receiver say whose they are (`Method Set.prototype.has called on
    // incompatible receiver #<Map>`, a Set's `keys` and iterator its `values`); a callback that is no
    // function in V8's words (`number 1 is not a function`); a Set method's argument that is no object.
    as_node(
        r###"
const out = [];
const recv = [{}, [], new Map(), new Set(), 1, null, new WeakMap(), new WeakSet()];
const cases = [[Map, 'get'], [Map, 'forEach'], [Set, 'has'], [Set, 'add'], [Set, 'keys'], [Set, 'union'], [WeakMap, 'set'], [WeakSet, 'add'], [WeakSet, 'has']];
for (const [C, k] of cases) for (const r of recv) { try { C.prototype[k].call(r, 1, 2); } catch (e) { out.push(`${C.name}.${k} ${e.message}`); } }
for (const r of [{}, new Set()]) { try { Map.prototype[Symbol.iterator].call(r); } catch (e) { out.push(e.message); } try { Set.prototype[Symbol.iterator].call(r); } catch (e) { out.push(e.message); } }
class Bag extends Set {} try { Map.prototype.get.call(new Bag()); } catch (e) { out.push(e.message); }
out.push(__format(Set.prototype.has === Map.prototype.has, new Set().has === Set.prototype.has, new WeakMap().get === WeakMap.prototype.get, new Map()[Symbol.iterator] === Map.prototype[Symbol.iterator]));
for (const v of [1, 'abc', {}, [], null, undefined, true, 10n]) { try { [1].forEach(v); } catch (e) { out.push(e.message); } try { new Map([[1, 1]]).forEach(v); } catch (e) { out.push(e.message); } try { new Set([1]).union(v); } catch (e) { out.push(e.message); } }
out.join('\n')
"###,
        r###"Map.get Method Map.prototype.get called on incompatible receiver #<Object>
Map.get Method Map.prototype.get called on incompatible receiver [object Array]
Map.get Method Map.prototype.get called on incompatible receiver #<Set>
Map.get Method Map.prototype.get called on incompatible receiver 1
Map.get Method Map.prototype.get called on incompatible receiver null
Map.get Method Map.prototype.get called on incompatible receiver #<WeakMap>
Map.get Method Map.prototype.get called on incompatible receiver #<WeakSet>
Map.forEach Method Map.prototype.forEach called on incompatible receiver #<Object>
Map.forEach Method Map.prototype.forEach called on incompatible receiver [object Array]
Map.forEach number 1 is not a function
Map.forEach Method Map.prototype.forEach called on incompatible receiver #<Set>
Map.forEach Method Map.prototype.forEach called on incompatible receiver 1
Map.forEach Method Map.prototype.forEach called on incompatible receiver null
Map.forEach Method Map.prototype.forEach called on incompatible receiver #<WeakMap>
Map.forEach Method Map.prototype.forEach called on incompatible receiver #<WeakSet>
Set.has Method Set.prototype.has called on incompatible receiver #<Object>
Set.has Method Set.prototype.has called on incompatible receiver [object Array]
Set.has Method Set.prototype.has called on incompatible receiver #<Map>
Set.has Method Set.prototype.has called on incompatible receiver 1
Set.has Method Set.prototype.has called on incompatible receiver null
Set.has Method Set.prototype.has called on incompatible receiver #<WeakMap>
Set.has Method Set.prototype.has called on incompatible receiver #<WeakSet>
Set.add Method Set.prototype.add called on incompatible receiver #<Object>
Set.add Method Set.prototype.add called on incompatible receiver [object Array]
Set.add Method Set.prototype.add called on incompatible receiver #<Map>
Set.add Method Set.prototype.add called on incompatible receiver 1
Set.add Method Set.prototype.add called on incompatible receiver null
Set.add Method Set.prototype.add called on incompatible receiver #<WeakMap>
Set.add Method Set.prototype.add called on incompatible receiver #<WeakSet>
Set.keys Method Set.prototype.values called on incompatible receiver #<Object>
Set.keys Method Set.prototype.values called on incompatible receiver [object Array]
Set.keys Method Set.prototype.values called on incompatible receiver #<Map>
Set.keys Method Set.prototype.values called on incompatible receiver 1
Set.keys Method Set.prototype.values called on incompatible receiver null
Set.keys Method Set.prototype.values called on incompatible receiver #<WeakMap>
Set.keys Method Set.prototype.values called on incompatible receiver #<WeakSet>
Set.union Method Set.prototype.union called on incompatible receiver #<Object>
Set.union Method Set.prototype.union called on incompatible receiver [object Array]
Set.union Method Set.prototype.union called on incompatible receiver #<Map>
Set.union Set.prototype.union argument must be an object
Set.union Method Set.prototype.union called on incompatible receiver 1
Set.union Method Set.prototype.union called on incompatible receiver null
Set.union Method Set.prototype.union called on incompatible receiver #<WeakMap>
Set.union Method Set.prototype.union called on incompatible receiver #<WeakSet>
WeakMap.set Method WeakMap.prototype.set called on incompatible receiver #<Object>
WeakMap.set Method WeakMap.prototype.set called on incompatible receiver [object Array]
WeakMap.set Method WeakMap.prototype.set called on incompatible receiver #<Map>
WeakMap.set Method WeakMap.prototype.set called on incompatible receiver #<Set>
WeakMap.set Method WeakMap.prototype.set called on incompatible receiver 1
WeakMap.set Method WeakMap.prototype.set called on incompatible receiver null
WeakMap.set Invalid value used as weak map key
WeakMap.set Method WeakMap.prototype.set called on incompatible receiver #<WeakSet>
WeakSet.add Method WeakSet.prototype.add called on incompatible receiver #<Object>
WeakSet.add Method WeakSet.prototype.add called on incompatible receiver [object Array]
WeakSet.add Method WeakSet.prototype.add called on incompatible receiver #<Map>
WeakSet.add Method WeakSet.prototype.add called on incompatible receiver #<Set>
WeakSet.add Method WeakSet.prototype.add called on incompatible receiver 1
WeakSet.add Method WeakSet.prototype.add called on incompatible receiver null
WeakSet.add Method WeakSet.prototype.add called on incompatible receiver #<WeakMap>
WeakSet.add Invalid value used in weak set
WeakSet.has Method WeakSet.prototype.has called on incompatible receiver #<Object>
WeakSet.has Method WeakSet.prototype.has called on incompatible receiver [object Array]
WeakSet.has Method WeakSet.prototype.has called on incompatible receiver #<Map>
WeakSet.has Method WeakSet.prototype.has called on incompatible receiver #<Set>
WeakSet.has Method WeakSet.prototype.has called on incompatible receiver 1
WeakSet.has Method WeakSet.prototype.has called on incompatible receiver null
WeakSet.has Method WeakSet.prototype.has called on incompatible receiver #<WeakMap>
Method Map.prototype.entries called on incompatible receiver #<Object>
Method Set.prototype.values called on incompatible receiver #<Object>
Method Map.prototype.entries called on incompatible receiver #<Set>
Method Map.prototype.get called on incompatible receiver #<Bag>
false true true true
number 1 is not a function
number 1 is not a function
Set.prototype.union argument must be an object
string "abc" is not a function
string "abc" is not a function
Set.prototype.union argument must be an object
object is not a function
object is not a function
The .size property is NaN
object is not a function
object is not a function
The .size property is NaN
object null is not a function
object null is not a function
Set.prototype.union argument must be an object
undefined is not a function
undefined is not a function
Set.prototype.union argument must be an object
boolean true is not a function
boolean true is not a function
Set.prototype.union argument must be an object
bigint is not a function
bigint is not a function
Set.prototype.union argument must be an object"###,
    );
}

#[test]
fn globals_node_has_as_accessors() {
    // `performance` and `crypto` are the global object's accessors, as node's (`get performance`/`set
    // performance`, `get crypto`), giving the globals.
    as_node(
        r###"
const out = [];
const show = (d) => __format(d.get && d.get.name, d.set && d.set.name, d.enumerable, d.configurable, 'value' in d);
out.push(show(Object.getOwnPropertyDescriptor(globalThis, 'performance')), show(Object.getOwnPropertyDescriptor(globalThis, 'crypto')));
out.push(__format(Object.getOwnPropertyDescriptor(globalThis, 'performance').get() === performance, globalThis.crypto === crypto));
out.join('\n')
"###,
        r###"get performance set performance true true false
get crypto undefined true true false
true true"###,
    );
}

#[test]
fn own_inspections_and_hidden_globals_go_through_bytes() {
    // An own inspection is a call of the loop: it may make a tool call (the
    // run suspends and resumes from bytes in it); the global object's
    // properties' attributes (a host's hidden globals) are kept by a
    // snapshot.
    let (v, calls) = run_ext(
        r###"
const c = Symbol.for('nodejs.util.inspect.custom');
class T { constructor(n) { this.n = n; } [c](d, o, inspect) { return 'T' + ext(this.n) + inspect({ d }); } }
var hidden = 1;
Object.defineProperty(globalThis, 'hidden', { enumerable: false });
const a = __format([new T(1), { t: new T(2) }]);
const b = ext(3);
JSON.stringify([a, b, Object.keys(globalThis).includes('hidden'), Object.getOwnPropertyDescriptor(globalThis, 'hidden').enumerable, hidden])
"###,
    );
    assert_eq!(v.to_js_string(), r#"["[ T10{ d: 1 }, { t: T20{ d: 0 } } ]",30,false,false,1]"#);
    assert_eq!(calls, 3);
}

#[test]
fn what_the_0029_survey_found_as_node() {
    // An array converted to a string (`String(xs)`, a template, `+`, a
    // nested `join`) converts its items by their own `toString` (calls of
    // the loop; an array inside its own `join` is `""`); `slice` from past
    // the end; `%s` of an object with its own `toString` in `__format`;
    // V8's account of a cycle in `JSON.stringify`; a `[Symbol.toStringTag]`
    // getter and an error's `name` getter read by inspection; `Intl`'s
    // constructors by their own names; `global` the global object itself
    // (`<ref *1> Object [global]`); a WeakMap or WeakSet not cloned; the
    // async callers through `.catch` and an `async` function's `return p`.
    as_node(
        r###"const out = [];
class M { toString() { return 'M!'; } }
const o = { toString() { return 'O!'; } };
const cyc = [1]; cyc.push(cyc, new M());
out.push(String([new M(), o]), `${[o, [new M()]]}`, [[new M()], o].join('|'), String(cyc), [new M()] + '', 'x' + [o]);
out.push(__format([1, 2].slice(5), [1, 2].slice(5, 9), [1, 2, 3].slice(-10, 99)));
out.push(__format('%s|%s|%s', new M(), o, [1]));
const a = { name: 'a' }; a.self = a; const b = { list: [1, { back: null }] }; b.list[1].back = b;
for (const v of [a, b]) { try { JSON.stringify(v); } catch (e) { out.push(e.message); } }
class Temp { get [Symbol.toStringTag]() { return 'Temperature'; } }
class Named extends Error { get name() { return 'NamedError'; } }
out.push(__format(new Temp(), [new Temp()]), __format(new Named('m')).split('\n')[0]);
out.push(__format(Intl.DateTimeFormat, [Intl.Locale], Intl.Collator.name));
out.push(__format(global === globalThis, Object.prototype.toString.call(globalThis)), __inspect(globalThis, 0).split('\n')[0]);
try { structuredClone(new WeakMap()); } catch (e) { out.push(`${e.name} ${e.message}`); }
try { structuredClone(new WeakSet()); } catch (e) { out.push(`${e.name} ${e.message}`); }
async function f(i) { await null; throw new Error('e' + i); }
const caught = await Promise.allSettled([f(0), f(1).catch((e) => { throw e; }), (async () => f(2))()]);
out.push(...caught.map((r) => r.reason.stack.split('\n').slice(1).join(' | ')));
out.join('\n')
"###,
        r###"M!,O!
O!,M!
M!|O!
1,,M!
M!
xO!
[] [] [ 1, 2, 3 ]
M!|O!|[ 1 ]
Converting circular structure to JSON
    --> starting at object with constructor 'Object'
    --- property 'self' closes the circle
Converting circular structure to JSON
    --> starting at object with constructor 'Object'
    |     property 'list' -> object with constructor 'Array'
    |     index 1 -> object with constructor 'Object'
    --- property 'back' closes the circle
Temp [Temperature] {} [ Temp [Temperature] {} ]
Named [NamedError]: m
[Function: DateTimeFormat] [ [Function: Locale] ] Collator
true [object global]
<ref *1> Object [global] {
DataCloneError #<WeakMap> could not be cloned.
DataCloneError #<WeakSet> could not be cloned.
    at f (script:17:41) |     at async Promise.allSettled (index 0) |     at async script:18:16
    at f (script:17:41) |     at async Promise.allSettled (index 1) |     at async script:18:16
    at f (script:17:41)"###,
    );
}

// ── 0030: a host's process (ticks, exit), failures reported with their console, built-ins reflected as node's, native stand-ins, V8's guessed names, node's frames ──

/// Runs `code` as a host reporting its failures does (`with_report`, an
/// origin from line 1), `ext(x)` answering `x * 10` through bytes.
fn run_reported(code: &str) -> Result<Value, zapcode_core::ZapcodeError> {
    let runner = ZapcodeRun::new(code.to_string(), vec![], vec!["ext".into()], ResourceLimits::default())?.with_origin("script", 1, u32::MAX).with_report("logs");
    let mut state = runner.start(vec![])?;
    loop {
        match state {
            VmState::Complete(v) => return Ok(v),
            VmState::Suspended { args, snapshot, .. } => {
                let snapshot = ZapcodeSnapshot::load(&snapshot.dump()?)?;
                let answer = match &args[0] {
                    Value::Int(n) => Value::Int(n * 10),
                    other => other.clone(),
                };
                state = snapshot.resume(answer)?;
            }
        }
    }
}

fn report_of(code: &str) -> (String, String) {
    match run_reported(code) {
        Err(zapcode_core::ZapcodeError::Uncaught { report, console, .. }) => (report, console),
        other => panic!("not reported: {other:?}"),
    }
}

#[test]
fn failures_are_reported_as_node_prints_them_with_the_console() {
    // `with_report`: an uncaught error as node prints it (its inspection),
    // a rejection nothing handled in node's words (or as the error it is),
    // the VM's own errors with the stack of where they were raised (through
    // an `await` too: the object a `catch` gets is the one thrown), a
    // deadlock and a limit their own words; with the console global's lines.
    let (r, c) = report_of("const logs = ['a', 'b'];\nconst e = new Error('boom'); e.code = 'X';\nthrow e;");
    assert_eq!((r.as_str(), c.as_str()), ("Error: boom\n    at script:2:11 {\n  code: 'X'\n}", "a\nb"));
    let (r, c) = report_of("const logs = [];\nasync function f() { await null; logs.push(String(ext(1))); null.x; }\nawait f();");
    assert_eq!((r.as_str(), c.as_str()), ("TypeError: Cannot read properties of null (reading 'x')\n    at f (script:2:66)\n    at async script:3:1", "10"));
    let (r, _) = report_of("Promise.reject({ a: 1 }); await null;");
    assert!(r.starts_with("UnhandledPromiseRejection: This error originated") && r.contains("with the reason \"#<Object>\".\n    at throwUnhandledRejectionsMode (node:internal/process/promises:392:7)"), "{r}");
    let (r, _) = report_of("class Q {} Promise.reject(new Q()); setTimeout(() => {}, 5); await null;");
    assert!(r.contains("with the reason \"#<Q>\"."), "{r}");
    let (r, _) = report_of("Promise.reject(new RangeError('r')); await null;");
    assert_eq!(r, "RangeError: r\n    at script:1:16");
    let (r, _) = report_of("throw 'plain';");
    assert_eq!(r, "plain");
    let (r, c) = report_of("const logs = ['w']; await new Promise(() => {});");
    assert!(r.starts_with("runtime error: deadlock") && c == "w", "{r}");
    assert!(matches!(run_reported("__exit(0)"), Err(zapcode_core::ZapcodeError::Uncaught { ref error, .. }) if matches!(**error, zapcode_core::ZapcodeError::Exit(0))));
    let (r, _) = report_of("try { __exit(4); } finally { ext(1); }");
    assert_eq!(r, "the process exited with code 4");
    let v = run_reported("async function f() { null.y; } let a; try { await f(); } catch (e) { a = e; } const b = await f().catch((e) => e); [a.stack, a instanceof TypeError, a === b].join(' | ')").unwrap();
    assert_eq!(v.to_js_string(), "TypeError: Cannot read properties of null (reading 'y')\n    at f (script:1:27)\n    at script:1:51 | true | false");
}

#[test]
fn ticks_run_in_nodes_turns_through_bytes() {
    // `__nextTick(f, ...args)` (a host's `process.nextTick`): once the
    // microtasks of the top level ran, drained whole (ticks they queue too)
    // before the microtasks again; first after a timer's callback; a tick's
    // callback may make a call (the run suspends in it and resumes from bytes).
    let (v, calls) = run_ext(
        r#"const log = [];
__nextTick(() => { log.push("t1"); __nextTick(() => log.push("t1.1")); Promise.resolve().then(() => log.push("p-in-t")); });
Promise.resolve().then(() => { log.push("p1"); __nextTick((a) => log.push("t-in-p" + a + ext(1)), "!"); });
setTimeout(() => { log.push("timer"); __nextTick(() => log.push("timer-tick")); Promise.resolve().then(() => log.push("timer-p")); }, 1);
await new Promise((r) => setTimeout(r, 5));
log.join(" ")"#,
    );
    assert_eq!(v.to_js_string(), "p1 t1 t-in-p!10 t1.1 p-in-t timer timer-tick timer-p");
    assert_eq!(calls, 1);
}

#[test]
fn built_ins_reflect_node_s_members_frozen() {
    // A built-in prototype, namespace, constructor or function lists node's
    // own members (those the VM has) in node's order, a namespace's and
    // constructor's with node's attributes, the prototypes' and functions'
    // neither writable nor configurable (they can't be changed: frozen);
    // their accessors' getters (`get size`); a namespace has only what node's
    // has (`JSON.foo` is `undefined`); `in` finds the members; the legacy
    // `__defineGetter__` & co.
    as_node(
        r#"const out = [];
out.push(Object.getOwnPropertyNames(Array.prototype).slice(0, 6).join());
out.push(Reflect.ownKeys(Map.prototype).map(String).join());
out.push(Object.getOwnPropertyNames(JSON).join(), Object.getOwnPropertyNames(Reflect).length, Object.getOwnPropertyNames(Object.prototype).join());
out.push(JSON.stringify(Object.getOwnPropertyDescriptor(Array.prototype, "map")), JSON.stringify(Object.getOwnPropertyDescriptor(Array, "from")), JSON.stringify(Object.getOwnPropertyDescriptor(Number, "EPSILON")));
out.push([Object.isFrozen(Array.prototype), Object.isExtensible(Array.prototype), Object.isFrozen(Array), "parse" in JSON, typeof JSON.foo, JSON.name, Object.hasOwn(Array, "from"), Array.prototype.hasOwnProperty("map"), "fromCharCode" in String].join());
const d = Object.getOwnPropertyDescriptor(Map.prototype, "size"); out.push(d.get.name, d.get.call(new Map([[1, 1]])), d.set, String(Map.prototype[Symbol.toStringTag]));
const o = {}; o.__defineGetter__("x", () => 5); out.push(o.x, typeof o.__lookupGetter__("x"), Object.keys(o).join());
out.push(Object.getOwnPropertyNames(String).join(), Object.getOwnPropertyNames(Error).join(), Object.getOwnPropertyNames(TypeError.prototype).join());
out.join("\n")"#,
        r#"length,constructor,at,concat,copyWithin,fill
constructor,get,set,has,delete,clear,entries,forEach,keys,size,values,Symbol(Symbol.toStringTag),Symbol(Symbol.iterator)
parse,stringify,rawJSON,isRawJSON
13
constructor,__defineGetter__,__defineSetter__,hasOwnProperty,__lookupGetter__,__lookupSetter__,isPrototypeOf,propertyIsEnumerable,toString,valueOf,__proto__,toLocaleString
{"writable":false,"enumerable":false,"configurable":false}
{"writable":true,"enumerable":false,"configurable":true}
{"value":2.220446049250313e-16,"writable":false,"enumerable":false,"configurable":false}
true,false,false,true,undefined,,true,true,true
get size
1

undefined
5
function
x
length,name,prototype,fromCharCode,fromCodePoint,raw
length,name,prototype,captureStackTrace,prepareStackTrace,stackTraceLimit
constructor,name,message"#,
    );
}

#[test]
fn a_hosts_stand_ins_write_as_native_code() {
    // `__native(f)`: a host's function standing in for a built-in writes as
    // V8 writes a native one (by its name, or the one given); a class stays
    // one (`[class E]`), unless it stands in for a native function
    // (`__native(C, "function")`: `[Function: C]`, called without `new`
    // through its host view).
    as_node(
        r#"const f = __native({ random() { return 4; } }.random);
const g = __native((...xs) => xs.length, "");
class C { constructor() { this.made = true; } }
__native(C, "function");
__hostView(C, function () { return "called"; });
class E {}
__native(E);
[String(f), f.name, f(), String(g), g.name, g(1, 2), String(C), __inspect(C), C(), new C().made, String(E), __inspect(E), String(class F {}).length].join("\n")"#,
        "function random() { [native code] }\nrandom\n4\nfunction () { [native code] }\n\n2\nfunction C() { [native code] }\n[Function: C]\ncalled\ntrue\nfunction E() { [native code] }\n[class E]\n10",
    );
}

#[test]
fn stacks_name_frames_and_calls_as_v8() {
    // V8's guess at an anonymous function's name where it was assigned
    // (`withRetry.retries`, `o.<computed>`, `o.x.o.y`) or the variable an array of it
    // was declared as (`Array.arr`); a method call after its receiver's type
    // (`Object.f`, `Map.named`, `Number.named`), with the key it was found at
    // (`[as m]`), an anonymous one `Type.<anonymous>`; a call whose callee
    // doesn't end in a name (`xs[0]()`, `f()()`) at its `(`.
    let v = run_reported(
        r#"const fr = (f, t) => { try { f.call(t); } catch (e) { return e.stack.split("\n")[1].trim().replace(/ \(.*/, ""); } };
const withRetry = {}; withRetry.retries = function () { throw new Error(); };
const q = {}; q.m = function named() { throw new Error(); };
const z = {}; z["k" + 1] = function () { throw new Error(); };
const arr = [function () { throw new Error(); }];
const o = {}; o.x = o.y = function () { throw new Error(); };
class C { static s = function () { throw new Error(); }; }
const out = [fr(withRetry.retries, withRetry), fr(q.m, q), fr(z.k1, z), fr(arr[0], arr), fr(o.x, o), fr(C.s, new C()), fr(function () { throw new Error(); }, {}), fr(function named() { throw new Error(); }, new Map()), fr(function named() { throw new Error(); }, 5), fr(withRetry.retries)];
const at = (f) => { try { f(); } catch (e) { return e.stack.split("\n")[2].trim(); } };
out.push(at(() => arr[0]()), at(() => (() => withRetry.retries)()()));
out.join("\n")"#,
    )
    .unwrap();
    assert_eq!(
        v.to_js_string(),
        "at withRetry.retries\nat Object.named [as m]\nat z.<computed> [as k1]\nat Array.arr\nat o.x.o.y\nat C.s\nat Object.<anonymous>\nat Map.named\nat Number.named\nat withRetry.retries\nat script:10:25\nat script:10:66"
    );
}

#[test]
fn timers_ticks_and_the_loop_as_node_shows_them_through_bytes() {
    // node's frames below the callbacks it calls (a timeout's, with
    // arguments or not, an immediate's, a tick's); `setTimeout`'s and
    // `setImmediate`'s promisified ones (`[util.promisify.custom]`, a getter
    // giving the host's `__promisified_setTimeout`), listed and inspected as
    // node's; `__loopStarted()` once a timer's turn came; an error's `name`
    // getter called for its `stack`'s first line and `String(e)` (a call of
    // the loop: it may make a call).
    let (v, calls) = run_ext(
        r#"const tail = (e) => e.stack.split("\n").slice(2).join(" | ");
const out = [__loopStarted()];
await new Promise((r) => setTimeout((x) => { out.push(tail(new Error())); r(); }, 1, 5));
await new Promise((r) => setImmediate(() => { out.push(tail(new Error())); r(); }));
await new Promise((r) => __nextTick(() => { out.push(tail(new Error())); r(); }));
var __promisified_setTimeout = function setTimeout(ms, v) { return new Promise((r) => globalThis.setTimeout(() => r(v), ms)); };
const c = Symbol.for("nodejs.util.promisify.custom");
out.push(__loopStarted(), await setTimeout[c](1, "v"), typeof Object.getOwnPropertyDescriptor(setTimeout, c).get, Reflect.ownKeys(setTimeout).map(String).join(), __inspect(setTimeout));
class Named extends Error { get name() { return "N" + ext(1); } }
const e = new Named("m");
out.push(e.stack.split("\n")[0], String(e), `${e}`);
out.join("\n")"#,
    );
    assert_eq!(
        v.to_js_string(),
        "false\n    at listOnTimeout (node:internal/timers:587:11) |     at process.processTimers (node:internal/timers:521:7)\n    at process.processImmediate (node:internal/timers:484:21)\n    at process.processTicksAndRejections (node:internal/process/task_queues:84:11)\ntrue\nv\nfunction\nlength,name,prototype,Symbol(nodejs.util.promisify.custom)\n[Function: setTimeout] {\n  [Symbol(nodejs.util.promisify.custom)]: [Getter]\n}\nN10: m\nN10: m\nN10: m"
    );
    assert_eq!(calls, 3);
}

#[test]
fn process_is_a_name_only_a_program_declaring_it_has() {
    // A bare engine has no `process` (a sandbox violation to name); a host's
    // program declaring one at its top level (its prelude's) has it.
    assert!(matches!(eval_ts("process.exit(1)"), Err(zapcode_core::ZapcodeError::SandboxViolation(_))));
    assert_eq!(eval_ts_text("var process = { platform: 'linux' }; process.platform"), "linux");
}

// ── 0031: node's modules, members that exist, the fatal hook, node's frames ──

#[test]
fn the_members_node_lists_exist() {
    // (0031) Annex B's string HTML methods; the regexps' `[Symbol.split]`
    // & co., `Function.prototype[Symbol.hasInstance]`,
    // `Symbol.prototype[Symbol.toPrimitive]`, node 22's `Symbol.dispose`
    // (`Symbol.for("nodejs.dispose")`); `BYTES_PER_ELEMENT` on the typed
    // arrays' prototypes; the newer kinds' prototypes' methods (for
    // `.call`); `%TypedArray%`; `ArrayBuffer`'s `transfer` and `resize`;
    // `for … in` over a typed array's elements. (node 22's output.)
    assert_eq!(eval_ts_text(r#"const out = [];
out.push("x".anchor('a"b'), "x".big(), "x".blink(), "x".bold(), "x".fixed(), "x".fontcolor("red"), "x".fontsize(7), "x".italics(), "x".link("u"), "x".small(), "x".strike(), "x".sub(), "x".sup());
out.push(typeof RegExp.prototype[Symbol.split], RegExp.prototype[Symbol.split].call(/,/, "a,b").join("|"), /b/[Symbol.replace]("abc", "X"), /c/[Symbol.search]("abc"), /a./g[Symbol.match]("abac").join(), [.../a(\d)/g[Symbol.matchAll]("a1a2")].map((m) => m[1]).join());
out.push(typeof Function.prototype[Symbol.hasInstance], Function.prototype[Symbol.hasInstance].call(Array, []), Function.prototype[Symbol.hasInstance].call(Map, []));
out.push(typeof Symbol.prototype[Symbol.toPrimitive], String(Symbol.dispose), String(Symbol.asyncDispose), Symbol.keyFor(Symbol.dispose));
out.push(Uint8Array.prototype.BYTES_PER_ELEMENT, Float64Array.prototype.BYTES_PER_ELEMENT, typeof RegExp.prototype.compile, Int16Array.BYTES_PER_ELEMENT);
out.push(Uint8Array.prototype.fill.call(new Uint8Array(2), 7).join(), DataView.prototype.getInt8.call(new DataView(new Uint8Array([200]).buffer), 0), ArrayBuffer.prototype.slice.call(new ArrayBuffer(4), 1).byteLength);
const TA = Object.getPrototypeOf(Int8Array);
out.push(TA.name, Object.getPrototypeOf(Uint8Array.prototype) === TA.prototype, new Uint8Array(1) instanceof TA, TA.prototype[Symbol.iterator] === TA.prototype.values);
try { new TA(); } catch (e) { out.push(e.message); }
const ab = new ArrayBuffer(3); new Uint8Array(ab)[0] = 5; const t = ab.transfer(5); out.push(t.byteLength, new Uint8Array(t)[0], ab.byteLength);
try { ab.resize(1); } catch (e) { out.push(e.constructor.name); }
const keys = []; for (const k in new Uint8Array(3)) keys.push(k); out.push(keys.join());
out.join("\n")"#), "<a name=\"a&quot;b\">x</a>\n<big>x</big>\n<blink>x</blink>\n<b>x</b>\n<tt>x</tt>\n<font color=\"red\">x</font>\n<font size=\"7\">x</font>\n<i>x</i>\n<a href=\"u\">x</a>\n<small>x</small>\n<strike>x</strike>\n<sub>x</sub>\n<sup>x</sup>\nfunction\na|b\naXc\n2\nab,ac\n1,2\nfunction\ntrue\nfalse\nfunction\nSymbol(nodejs.dispose)\nSymbol(nodejs.asyncDispose)\nnodejs.dispose\n1\n8\nfunction\n2\n7,7\n-56\n3\nTypedArray\ntrue\ntrue\ntrue\nAbstract class TypedArray not directly constructable\n5\n5\n0\nTypeError\n0,1,2");
}

#[test]
fn patterns_symbol_methods_and_has_instance_are_called_through_bytes() {
    // (0031) A string method given an object with its own `[Symbol.split]`
    // (`[Symbol.replace]`, `match`, `search`) calls it; `instanceof` calls
    // a class's static `[Symbol.hasInstance]`; both calls of the loop.
    // V8's `TypeError`s for what is no function or object on the right.
    let (v, calls) = run_ext(r#"const sp = { [Symbol.split](s, l) { return [ext(1), s, l]; } };
class Even { static [Symbol.hasInstance](n) { return n % 2 === 0 && ext(2) > 0; } }
const r = { [Symbol.replace](s, x) { return s + x + ext(3); } };
const m = { [Symbol.match](s) { return [s, ext(4)]; }, [Symbol.search](s) { return ext(5); } };
const out = ["a,b".split(sp, 2).join("|"), 4 instanceof Even, 3 instanceof Even, "q".replace(r, "!"), "q".replaceAll(r, "?"), "z".match(m).join(), "z".search(m)];
try { 1 instanceof {}; } catch (e) { out.push(e.message); }
try { 1 instanceof 5; } catch (e) { out.push(e.message); }
try { ({}) instanceof { [Symbol.hasInstance]: 1 }; } catch (e) { out.push(e.message); }
out.join("\n")"#);
    assert_eq!(v.to_js_string(), "10|a,b|2\ntrue\nfalse\nq!30\nq?30\nz,40\n50\nRight-hand side of 'instanceof' is not callable\nRight-hand side of 'instanceof' is not an object\nnumber 1 is not a function");
    assert_eq!(calls, 6);
}

#[test]
fn frames_name_arrows_by_receiver_and_show_nodes_own() {
    // (0031) An arrow called as a method is named as V8 names it
    // (`Object.m`); node's frames below a `queueMicrotask` callback; a
    // `.then` callback's async callers (what awaits its promise); node's
    // frames above the host errors (`atob`, `btoa`, `TextDecoder`,
    // `crypto.getRandomValues`, `URL`, `encodeInto`) and their codes.
    let v = run_reported(r#"const lines = [];
const o = { m: () => new Error("e").stack.split("\n")[1].trim() };
class K { f = () => new Error("e").stack.split("\n")[1].trim(); }
lines.push(o.m(), new K().f());
await new Promise((r) => queueMicrotask(() => { lines.push(new Error("q").stack.split("\n").slice(1).map((l) => l.trim()).join("|")); r(); }));
async function g() { await Promise.resolve().then(() => lines.push(new Error("t").stack.split("\n").slice(1).map((l) => l.trim()).join("|"))); }
await g();
const t = (f) => { try { f(); } catch (e) { lines.push(e.stack.split("\n")[1].trim() + " " + e.code); } };
t(() => atob("***"));
t(() => btoa("Ā"));
t(() => atob());
t(() => new TextDecoder("nope"));
t(() => new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array([255])));
t(() => new TextDecoder().decode(5));
t(() => crypto.getRandomValues(new Float64Array(1)));
t(() => crypto.getRandomValues(new Uint8Array(70000)));
t(() => new URL("x"));
t(() => new TextEncoder().encodeInto("a", 1));
lines.join("\n")"#).unwrap();
    assert_eq!(v.to_js_string(), "at Object.m (script:2:22)\nat K.f (script:3:21)\nat script:5:60|at node:internal/process/task_queues:149:7|at AsyncResource.runInAsyncScope (node:async_hooks:214:14)|at AsyncResource.runMicrotask (node:internal/process/task_queues:146:8)\nat script:6:68|at async g (script:6:22)|at async script:7:1\nat atob (node:buffer:1306:13) 5\nat btoa (node:buffer:1292:11) 5\nat atob (node:buffer:1299:11) ERR_MISSING_ARGS\nat new TextDecoder (node:internal/encoding:409:15) ERR_ENCODING_NOT_SUPPORTED\nat TextDecoder.decode (node:internal/encoding:449:16) ERR_ENCODING_INVALID_ENCODED_DATA\nat TextDecoder.decode (node:internal/encoding:449:16) ERR_INVALID_ARG_TYPE\nat Crypto.getRandomValues (node:internal/crypto/random:325:11) 17\nat Crypto.getRandomValues (node:internal/crypto/random:330:11) 22\nat new URL (node:internal/url:818:25) ERR_INVALID_URL\nat TextEncoder.encodeInto (node:internal/encoding:360:13) ERR_INVALID_ARG_TYPE");
}

#[test]
fn an_errors_name_getter_is_called_as_node_calls_it_through_bytes() {
    // (0031) Inspecting an error whose `stack` is still to be made reads
    // its `name` getter twice (node's own read, V8's first line), once
    // when its `stack` was read before.
    let (v, calls) = run_ext(r#"let n = 0;
class E extends Error { get name() { n++; return "Custom" + ext(1); } }
const e = new E("m");
const shown = __format(e).split("\n")[0];
const calls = n;
const e2 = new E("again"); e2.stack; n = 0;
const shown2 = __format(e2).split("\n")[0];
[shown, calls, shown2, n].join("|")"#);
    assert_eq!(v.to_js_string(), "Custom10: m|2|Custom10: again|1");
    assert_eq!(calls, 4);
}

#[test]
fn the_fatal_hook_gets_what_the_loop_left_uncaught_through_bytes() {
    // (0031) A program's `__fatal(error, origin, promise)` gets an error no
    // handler caught in a callback of the loop (a microtask's, a timer's)
    // and a rejection nothing handled, and the run goes on (the top level's
    // `try` around its `await` doesn't get them); the hook may make a call.
    let (v, calls) = run_ext(r#"const log = [];
function __fatal(err, origin, p) { log.push(origin + ":" + (err instanceof Error ? err.message : String(err)) + ":" + ext(1) + ":" + (p === undefined ? "-" : "p")); }
setTimeout(() => { throw new Error("t"); }, 1);
queueMicrotask(() => { throw new Error("q"); });
Promise.reject(7);
try { await new Promise((r) => setTimeout(r, 5)); } catch (e) { log.push("wrongly caught " + e.message); }
log.push("end");
log.join("\n")"#);
    assert_eq!(v.to_js_string(), "uncaughtException:q:10:-\nunhandledRejection:7:10:p\nuncaughtException:t:10:-\nend");
    assert_eq!(calls, 3);
    // A throw out of it (which unset itself) ends the run.
    let r = run_reported(r#"const log = [];
var __fatal = function (err, origin) { __fatal = undefined; log.push("first " + err.message); throw new Error("again"); };
setTimeout(() => { throw new Error("t"); }, 1);
await new Promise((r) => setTimeout(r, 5));
log.join("\n")"#);
    match r {
        Err(zapcode_core::ZapcodeError::Uncaught { report, .. }) => assert!(report.starts_with("Error: again"), "{report}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn modules_are_a_program_declaring_import() {
    // (0031) A program declaring `__import` has modules: `import` as
    // `__import(specifier, names)` (default, named, renamed, namespace, bare,
    // type-only ones nothing), `export` declarations as the declarations,
    // `import(s)` as `__import(s)`, `require` a name like any other; `import`
    // and `export` elsewhere than at the top level, and `using`, V8's
    // `SyntaxError`s. A bare engine still refuses `import` and `require`.
    let (v, _) = run_ext(r#"function __import(s, names) {
  const mods = { "node:m": { default: "D", a: 1, b: 2 } };
  const ns = mods[s];
  if (names === undefined) return ns ? Promise.resolve(ns) : Promise.reject(new Error("no " + s));
  if (!ns) throw new Error("no " + s);
  for (const n of names) if (!(n in ns)) throw new SyntaxError(`missing ${n}`);
  return ns;
}
import d, { a, b as bee } from "node:m";
import * as ns from "node:m";
import "node:m";
import type { T } from "node:m";
export function f() { return a + bee; }
export const c = 3;
export default 5;
const dyn = await import("node:m");
const miss = await import("nope").catch((e) => e.message);
let req; try { require("x"); } catch (e) { req = e.message; }
[d, a, bee, ns.b, f(), c, dyn.a, miss, req, typeof require].join("|")"#);
    assert_eq!(v.to_js_string(), "D|1|2|2|3|3|1|no nope|require is not defined|undefined");
    let err = |code: &str| match eval_ts(code) {
        Err(e) => e.to_string(),
        Ok(v) => panic!("{v:?}"),
    };
    assert_eq!(err("function __import() {}\nfunction g() { import x from 'y'; }\n1"), "parse error: SyntaxError: Unexpected identifier 'x'");
    assert_eq!(err("function __import() {}\nfunction g() { export const z = 1; }\n1"), "parse error: SyntaxError: Unexpected token 'export'");
    assert!(err("import x from 'y';\n1").starts_with("sandbox violation: import declarations are forbidden"));
    assert!(err("require('x')").starts_with("sandbox violation: require is forbidden"));
    assert_eq!(err("{ using x = null; }"), "parse error: SyntaxError: Unexpected identifier 'x'");
}

#[test]
fn hashes_source_lines_and_shallow_inspections() {
    // (0031) `__digest(alg, bytes)` (md5, sha1, sha2: a host's node
    // `crypto.createHash`), `__sourceLine(n)` (the script's own lines, for
    // node's `assert.ok` message), an inspection at a depth below 0 as
    // node's (`[Emitter]`), a function's `name` and `length` defined (not
    // listed), `maxArrayLength: Infinity`. (node 22's digests.)
    let v = run_reported(r#"const hex = (u) => Array.from(u, (b) => b.toString(16).padStart(2, "0")).join("");
const bytes = new TextEncoder().encode("abc");
const out = ["md5", "sha1", "sha224", "sha256", "sha384", "sha512", "sha512_224", "sha512_256"].map((a) => hex(__digest(a, bytes)).slice(0, 16));
out.push(__sourceLine(1).slice(0, 11), __sourceLine(99), __sourceLine(0));
class Emitter { constructor() { this.n = 1; } }
out.push(__inspect(new Emitter(), -1), __inspect([1, [2]], -1), __inspect({ a: 1 }, -1), __inspect(5, -1));
const f = function () {}; Object.defineProperty(f, "name", { value: "renamed" }); Object.defineProperty(f, "length", { value: 3 });
out.push(__inspect(f), f.name, f.length, Object.keys(f).length);
out.push(__inspect(Array.from({ length: 3 }, (_, i) => i), 2, { maxArrayLength: Infinity }));
out.join("\n")"#).unwrap();
    assert_eq!(
        v.to_js_string(),
        "900150983cd24fb0\na9993e364706816a\n23097d223405d822\nba7816bf8f01cfea\ncb00753f45a35e8b\nddaf35a193617aba\n4634270f707b6a54\n53048e2681941ef9\nconst hex =\n\n\n[Emitter]\n[Array]\n[Object]\n5\n[Function: renamed]\nrenamed\n3\n0\n[ 0, 1, 2 ]"
    );
}

#[test]
fn bytes_in_nodes_encodings() {
    // (0031) `__bytesOf(s, enc)` and `__textOf(bytes, enc, start, end)`: a
    // host's node `Buffer`'s encodings (utf8, latin1, ascii, utf16le, hex
    // up to the first pair that isn't, forgiving base64 and base64url).
    // (node 22's `Buffer.from` and `toString`.)
    assert_eq!(eval_ts_text(r#"const hex = (u) => Array.from(u, (b) => b.toString(16).padStart(2, "0")).join(" ");
const out = [["aGk=x", "base64"], ["a G k", "base64"], ["ab-_", "base64"], ["a", "base64"], ["zz11", "hex"], ["11zz", "hex"], ["abc", "hex"], ["€", "latin1"], ["é", "ascii"], ["hi", "utf16le"], ["\ud800x", "utf8"], ["héllo", "utf8"]].map(([s, e]) => hex(__bytesOf(s, e)));
const b = new Uint8Array([0xff, 0xc3, 0x68, 0x69, 0x21]);
out.push(...["ascii", "latin1", "hex", "base64", "base64url", "utf16le", "utf8"].map((e) => JSON.stringify(__textOf(b, e))), __textOf(b, "hex", 1, 3), __textOf(new Uint8Array([0xef, 0xbb, 0xbf, 0x61]), "utf8").length);
out.join("\n")"#), r#"68 69
68 69
69 bf bf


11
ab
ac
e9
68 00 69 00
ef bf bd 78
68 c3 a9 6c 6c 6f
"Chi!"
"ÿÃhi!"
"ffc3686921"
"/8NoaSE="
"_8NoaSE"
"쏿楨"
"��hi!"
c368
2"#);
}

// ── 0032: functions' properties, host modules (lazily compiled, node's frames), module scope and hoisted imports, iterator and generator prototypes, SharedArrayBuffer and Atomics, detached buffers, typed arrays in JSON, V8's forgotten names, inspect's options, node's errors ──

#[test]
fn functions_have_an_objects_properties_through_bytes() {
    // (0032) A function's own properties are an object's: accessors (a
    // getter, a setter: calls of the loop), symbol keys, attributes,
    // freezing; its `length`, `name` and `prototype` its own until
    // deleted, read-only ones refusing assignment as V8 words it; a class's
    // statics too. (node 22's output.)
    let (v, calls) = run_ext(r#"let n = 0;
function f() {}
Object.defineProperty(f, 'acc', { get() { return ext(1) + (++n); }, set(v) { n = v * 10; }, enumerable: true, configurable: true });
const s = Symbol('s'); f[s] = 1; f[Symbol.for('x')] = 2;
Object.defineProperty(f, 'hid', { value: 3, enumerable: false });
const out = [f.acc, (f.acc = 5, n), Object.getOwnPropertyNames(f).join(), Object.getOwnPropertySymbols(f).length, Reflect.ownKeys(f).length, JSON.stringify(Object.getOwnPropertyDescriptor(f, 'hid')), Object.keys(f).join(), s in f, delete f[s], s in f];
const a = () => 1; a.x = 1; Object.freeze(a);
try { a.y = 2; } catch (e) { out.push(e.message); }
try { a.x = 3; } catch (e) { out.push(e.message); }
out.push(Object.isFrozen(a), JSON.stringify(Object.getOwnPropertyDescriptor(a, 'length')));
function g() {} delete g.name; out.push(JSON.stringify(g.name), g.hasOwnProperty('name'), Object.getOwnPropertyNames(g).join());
try { (function h() {}).name = 'z'; } catch (e) { out.push(e.message); }
class C {} C[s] = 'cs'; Object.defineProperty(C, 'g', { get() { return 'G' + ext(2); } }); out.push(C[s], C.g);
out.join('\n')"#);
    assert_eq!(v.to_js_string(), r#"11
50
length,name,prototype,acc,hid
2
7
{"value":3,"writable":false,"enumerable":false,"configurable":false}
acc
true
true
false
Cannot add property y, object is not extensible
Cannot assign to read only property 'x' of function '() => 1'
true
{"value":0,"writable":false,"enumerable":false,"configurable":false}
""
false
length,prototype
Cannot assign to read only property 'name' of function 'function h() {}'
cs
G20"#);
    assert_eq!(calls, 2);
}

#[test]
fn iterator_and_generator_prototypes_are_nodes() {
    // (0032) `%ArrayIteratorPrototype%` and its kin, `%IteratorPrototype%`,
    // `%AsyncIteratorPrototype%`, the generator functions' prototypes and
    // constructors: their tags, chains, `next` checking its receiver.
    assert_eq!(eval_ts(r#"const AIP = Object.getPrototypeOf([][Symbol.iterator]()), IP = Object.getPrototypeOf(AIP);
const out = [Object.prototype.toString.call(AIP), IP === Iterator.prototype, AIP[Symbol.toStringTag], Reflect.ownKeys(AIP).length, AIP.next === [].values().next];
const MIP = Object.getPrototypeOf(new Map().entries()), SIP = Object.getPrototypeOf(new Set().values()), StrIP = Object.getPrototypeOf(''[Symbol.iterator]()), RIP = Object.getPrototypeOf('a'.matchAll(/a/g));
out.push([MIP, SIP, StrIP, RIP].map((p) => p[Symbol.toStringTag] + ':' + (Object.getPrototypeOf(p) === IP)).join());
try { MIP.next.call([].values()); } catch (e) { out.push(e.message); }
try { AIP.next.call(5); } catch (e) { out.push(e.message); }
const AsyncIP = Object.getPrototypeOf(Object.getPrototypeOf(Object.getPrototypeOf((async function* () {})())));
out.push(Reflect.ownKeys(AsyncIP).length, AsyncIP[Symbol.asyncIterator].name, AsyncIP[Symbol.asyncIterator].call(7));
const gen = function* () {}; const GF = Object.getPrototypeOf(gen);
out.push(GF.constructor.name, Object.getPrototypeOf(GF) === Function.prototype, GF.prototype[Symbol.toStringTag], Object.getPrototypeOf(gen.prototype) === GF.prototype, Object.getPrototypeOf(GF.prototype) === IP, GF.prototype.constructor === GF);
out.push(Object.getPrototypeOf(gen()) === gen.prototype, gen() instanceof gen, Object.prototype.toString.call(GF));
const AGF = Object.getPrototypeOf(async function* () {}); out.push(AGF.constructor.name, Object.getPrototypeOf(AGF.prototype) === AsyncIP, Object.getPrototypeOf(async () => {}).constructor.name);
out.join('\n')"#).unwrap().to_js_string(), r#"[object Array Iterator]
true
Array Iterator
2
true
Map Iterator:true,Set Iterator:true,String Iterator:true,RegExp String Iterator:true
Method Map Iterator.prototype.next called on incompatible receiver [object Array Iterator]
Method Array Iterator.prototype.next called on incompatible receiver 5
1
[Symbol.asyncIterator]
7
GeneratorFunction
true
Generator
true
true
true
true
true
[object GeneratorFunction]
AsyncGeneratorFunction
true
AsyncFunction"#);
}

#[test]
fn shared_array_buffers_and_atomics() {
    // (0032) `SharedArrayBuffer` (growable) and `Atomics` on integer typed
    // arrays, with V8's errors; no other thread: a wait that would block
    // times out at once.
    assert_eq!(eval_ts(r#"const sab = new SharedArrayBuffer(8, { maxByteLength: 16 }); const ia = new Int32Array(sab);
const out = [Object.prototype.toString.call(sab), sab.growable, sab.maxByteLength, Atomics.add(ia, 0, 5), Atomics.load(ia, 0), Atomics.compareExchange(ia, 0, 5, 7), Atomics.exchange(ia, 1, 3), ia.join(), Atomics.store(ia, 1, 9.7), Atomics.sub(ia, 1, 2), Atomics.and(ia, 0, 3), Atomics.or(ia, 0, 8), Atomics.xor(ia, 0, 1), ia.join(), Atomics.isLockFree(4), Atomics.notify(ia, 0, 1), Atomics.wait(ia, 0, 0, 0), Atomics.wait(ia, 0, ia[0], 0), JSON.stringify(Atomics.waitAsync(ia, 0, 0, 0))];
sab.grow(12); out.push(sab.byteLength, sab.slice(4).byteLength, sab.slice(0) instanceof SharedArrayBuffer);
for (const f of [() => Atomics.add([], 0, 1), () => Atomics.add(new Float64Array(1), 0, 1), () => Atomics.wait(new Int16Array(4), 0, 0), () => Atomics.wait(new Int32Array(1), 0, 0), () => Atomics.load(ia, 9)]) { try { f(); } catch (e) { out.push(e.constructor.name + ': ' + e.message); } }
out.join('\n')"#).unwrap().to_js_string(), r#"[object SharedArrayBuffer]
true
16
0
5
5
0
7,3
9
9
7
3
11
10,7
true
0
not-equal
timed-out
{"async":false,"value":"not-equal"}
12
8
true
TypeError: [object Array] is not an integer typed array.
TypeError: [object Float64Array] is not an integer typed array.
TypeError: [object Int16Array] is not an int32 or BigInt64 typed array.
TypeError: [object Int32Array] is not a shared typed array.
RangeError: Invalid atomic access index"#);
}

#[test]
fn detached_buffers_and_typed_arrays_in_json() {
    // (0032) A transferred `ArrayBuffer` is detached (`transfer()`,
    // `structuredClone`'s `transfer`): its views of nothing, their methods,
    // the `DataView`'s sizes and its constructors V8's `TypeError`s, a
    // clone of it node's `DataCloneError`; `JSON.stringify` of a typed
    // array its elements by index.
    assert_eq!(eval_ts(r#"const ab = new ArrayBuffer(8); const u = new Uint8Array(ab); const dv = new DataView(ab, 2); u[0] = 7;
const t = ab.transfer();
const out = [ab.detached, t.detached, ab.byteLength, u.length, u.byteLength, u.byteOffset, u[0], new Uint8Array(t)[0], dv.buffer === ab];
for (const f of [() => dv.byteLength, () => dv.getInt8(0), () => ab.slice(0), () => new Uint8Array(ab), () => new DataView(ab), () => ab.transfer(), () => u.fill(1), () => u.subarray(0), () => [...u], () => u.join(), () => Array.from(u), () => structuredClone(ab), () => structuredClone(u)]) { try { out.push('ok ' + f()); } catch (e) { out.push(e.name + ': ' + e.message); } }
const ab2 = new ArrayBuffer(4); const v2 = new Uint8Array(ab2); v2[1] = 9; const moved = structuredClone(ab2, { transfer: [ab2] }); out.push(ab2.detached, v2.length, new Uint8Array(moved)[1]);
try { structuredClone(1, { transfer: [ab2] }); } catch (e) { out.push(e.name + ': ' + e.message); }
out.push(JSON.stringify(new Uint8Array([1, 2])), JSON.stringify({ f: new Float64Array([1.5]), d: new DataView(new ArrayBuffer(1)), b: new ArrayBuffer(1) }), JSON.stringify(new Int8Array([-1]), (k, v) => typeof v === 'number' ? v * 2 : v));
out.join('\n')"#).unwrap().to_js_string(), r#"true
false
0
0
0
0

7
true
TypeError: Cannot perform get DataView.prototype.byteLength on a detached ArrayBuffer
TypeError: Cannot perform DataView.prototype.getInt8 on a detached ArrayBuffer
TypeError: Cannot perform ArrayBuffer.prototype.slice on a detached ArrayBuffer
TypeError: Cannot perform Construct on a detached ArrayBuffer
TypeError: Cannot perform DataView constructor on a detached ArrayBuffer
TypeError: Cannot perform ArrayBuffer.prototype.transfer on a detached ArrayBuffer
TypeError: Cannot perform %TypedArray%.prototype.fill on a detached ArrayBuffer
TypeError: Cannot perform Construct on a detached ArrayBuffer
TypeError: Cannot perform %TypedArray%.prototype.values on a detached ArrayBuffer
TypeError: Cannot perform %TypedArray%.prototype.join on a detached ArrayBuffer
TypeError: Cannot perform %TypedArray%.prototype.values on a detached ArrayBuffer
DataCloneError: An ArrayBuffer is detached and could not be cloned.
DataCloneError: An ArrayBuffer is detached and could not be cloned.
true
0
9
DataCloneError: Cannot transfer object of unsupported type.
{"0":1,"1":2}
{"f":{"0":1.5},"d":{},"b":{}}
{"0":-2}"#);
}

#[test]
fn v8_forgets_names_as_its_parser_does() {
    // (0032) V8 names a function by where it is assigned only if no call is
    // parsed after it in the same initializer before the name is given (an
    // arrow's body is parsed then, a `function`'s later; a parenthesized
    // one at once, and unnamed); an accessor's key after a name of its own
    // (`Function.set [as acc]`).
    assert_eq!(eval_ts(r#"const at = () => new Error().stack.split('\n')[2].trim().replace(/ \(.*\)/, '');
const a1 = [() => at(), () => { return at(); }], a3 = [() => at(), Math.abs(1), () => at()], a5 = [() => at(), (function () { return at(); })];
const a9 = [function () { return at(); }, () => at()], a11 = [() => at(), () => 1, () => at()], a15 = Math.min.call(null, 0) || [() => at(), () => at()];
const c4 = [() => at(), 'after', () => at()], cases = [['atob', () => at()], [1, () => at()]];
const o = { f() {} }; const E = function () {}; Object.defineProperty(E, 'acc', { get: function () { return at(); }, set: function (v) { E.v = at(); }, enumerable: true }); E.acc = 1;
const z = { get g() { return at(); } };
[a1[0](), a1[1](), a3[0](), a3[2](), a5[0](), a5[1](), a9[0](), a9[1](), a11[0](), a11[2](), c4[0](), c4[2](), cases[0][1](), cases[1][1](), E.acc, E.v, z.g].join('\n')"#).unwrap().to_js_string(), r#"at Array.<anonymous>
at Array.a1
at Array.<anonymous>
at Array.a3
at Array.<anonymous>
at Array.<anonymous>
at Array.<anonymous>
at Array.a9
at Array.a11
at Array.a11
at Array.<anonymous>
at Array.c4
at Array.<anonymous>
at Array.cases
at Function.get [as acc]
at Function.set [as acc]
at get g"#);
}

#[test]
fn inspect_options_colors_compact_separators_comparators_getters_through_bytes() {
    // (0032) `util.inspect`'s `colors` (the styles a host resolves, as
    // `__styles`: node's ANSI codes), `compact: true` (node's older layout),
    // `numericSeparator`, `sorted` a comparator and `getters` (calls of the
    // loop, the inspection made again with what they gave), and
    // `__formatWith(options, …)` (`util.formatWithOptions`). (node 22's.)
    let (v, calls) = run_ext(r#"const st = { special: ["\x1b[36m", "\x1b[39m"], number: ["\x1b[33m", "\x1b[39m"], bigint: ["\x1b[33m", "\x1b[39m"], boolean: ["\x1b[33m", "\x1b[39m"], undefined: ["\x1b[90m", "\x1b[39m"], null: ["\x1b[1m", "\x1b[22m"], string: ["\x1b[32m", "\x1b[39m"], symbol: ["\x1b[32m", "\x1b[39m"], date: ["\x1b[35m", "\x1b[39m"], regexp: ["\x1b[31m", "\x1b[39m"], module: ["\x1b[4m", "\x1b[24m"] };
const v = { a: 1, s: 'two', n: null, u: undefined, l: [1, 2n], f() {}, r: /x/g, sym: Symbol('q'), deep: { x: { y: { z: 1 } } } };
const out = [__inspect(v, 2, { colors: true, __styles: st }), __inspect(v, 2, { compact: true, breakLength: 40 }), __inspect([1234567.891, -1234567n, 1e21], 2, { numericSeparator: true })];
out.push(__inspect({ b: 1, a: 2, c: 3 }, 2, { sorted: (x, y) => (ext(1) > 0 ? (x < y ? 1 : -1) : 0) }));
out.push(__inspect({ get g() { return ext(2); }, get o() { return { k: 1 }; }, set s(x) {} }, 2, { getters: true }));
out.push(__formatWith({ colors: true, compact: false, __styles: st }, 'n=%d', 5, { a: [1] }));
out.join('\n---\n')"#);
    assert_eq!(v.to_js_string(), "{\n  a: \u{1b}[33m1\u{1b}[39m,\n  s: \u{1b}[32m'two'\u{1b}[39m,\n  n: \u{1b}[1mnull\u{1b}[22m,\n  u: \u{1b}[90mundefined\u{1b}[39m,\n  l: [ \u{1b}[33m1\u{1b}[39m, \u{1b}[33m2n\u{1b}[39m ],\n  f: \u{1b}[36m[Function: f]\u{1b}[39m,\n  r: \u{1b}[31m/x/g\u{1b}[39m,\n  sym: \u{1b}[32mSymbol(q)\u{1b}[39m,\n  deep: { x: { y: \u{1b}[36m[Object]\u{1b}[39m } }\n}\n---\n{ a: 1,\n  s: 'two',\n  n: null,\n  u: undefined,\n  l: [ 1, 2n ],\n  f: [Function: f],\n  r: /x/g,\n  sym: Symbol(q),\n  deep: { x: { y: [Object] } } }\n---\n[ 1_234_567.891, -1_234_567n, 1e+21 ]\n---\n{ c: 3, b: 1, a: 2 }\n---\n{ g: [Getter: 20], o: [Getter] { k: 1 }, s: [Setter] }\n---\nn=5 {\n  a: [\n    \u{1b}[33m1\u{1b}[39m\n  ]\n}");
    assert!(calls >= 3, "{calls}");
}

/// (0032) Runs `code` with `ext(x)` (`x * 10`), its script's lines from
/// `first` (a host's prelude before), every suspension through bytes.
fn run_origin(code: &str, first: u32) -> Result<(Value, usize), zapcode_core::ZapcodeError> {
    let runner = ZapcodeRun::new(code.to_string(), vec![], vec!["ext".into()], ResourceLimits::default())?.with_origin("script", first, u32::MAX).with_report("logs");
    let mut state = runner.start(vec![])?;
    let mut calls = 0;
    loop {
        match state {
            VmState::Complete(v) => return Ok((v, calls)),
            VmState::Suspended { args, snapshot, .. } => {
                calls += 1;
                let snapshot = ZapcodeSnapshot::load(&snapshot.dump()?)?;
                let answer = match &args[0] {
                    Value::Int(n) => Value::Int(n * 10),
                    other => other.clone(),
                };
                state = snapshot.resume(answer)?;
            }
        }
    }
}

#[test]
fn host_modules_are_compiled_when_first_loaded_through_bytes() {
    // (0032) A host's module (`register_host_module`) is compiled only
    // when the program first loads it (`__loadModule(name)`: its wrapper,
    // `undefined` for none), its code seeing the prelude's top level as a
    // function written there would (`base`, `viaExt`), its frames its own
    // file's (`node:t32/m:4:…`) and a file-less one's not shown; its code
    // survives a suspension (and the snapshot's bytes) inside it and after.
    zapcode_core::register_host_module("t32/m", "node:t32/m", "exports, require, module", "\nconst k = base * 2;\nmodule.exports = { k, call: (x) => viaExt(x) + k,\n  fail() { return new Error('m').stack.split('\\n').slice(0, 3).join('|'); } };\n");
    zapcode_core::register_host_module("t32/hidden", "", "exports, require, module", "module.exports = { stack: () => new Error('h').stack.split('\\n').slice(0, 2).join('|') };");
    let code = "const base = 5;\nfunction viaExt(x) { return ext(x); }\nfunction load(name) { const module = { exports: {} }; __loadModule(name)(module.exports, undefined, module); return module.exports; }\n\
const m = load('t32/m');\nconst out = [m.k, m.call(2), m.fail(), load('t32/hidden').stack(), typeof __loadModule('nope'), m.call(3)];\nout.join('\\n')";
    let (v, calls) = run_origin(code, 4).unwrap();
    assert_eq!(v.to_js_string(), "10\n30\nError: m|    at Object.fail (node:t32/m:4:19)|    at script:2:32\nError: h|    at script:2:59\nundefined\n40");
    assert_eq!(calls, 2);
}

#[test]
fn imports_are_hoisted_and_a_module_has_its_own_scope() {
    // (0032) A module's `import`s run before its body (as ESM links them),
    // `import.meta` is the host's `__importMeta`, and the program's own code
    // after `//# script` is a module of its own: its names (an import's, a
    // `const`, a `var`) not the prelude's of the same name, which the
    // prelude's own code still sees; a host module's free names the global
    // object's (`LoadGlobalObject`), not the module's.
    zapcode_core::register_host_module("t32/g", "", "exports, require, module", "module.exports = () => typeof performance + ':' + shared;");
    let code = r#"const log = [];
var shared = 'prelude';
function seen() { return shared; }
function __import(s, names) { log.push('import ' + s); return { a: 'A', default: 'D' }; }
const __importMeta = { url: 'file:///script.mjs' };
function g() { const module = { exports: {} }; __loadModule('t32/g')(module.exports, undefined, module); return module.exports(); }
//# script
log.push('body');
import { a } from 'm';
import d from 'n';
const shared = 'mine';
var performance = 'mine-perf';
[log.join(','), a, d, import.meta.url, shared, seen(), g(), typeof globalThis.shared].join('|')"#;
    let v = eval_ts(code).unwrap();
    assert_eq!(v.to_js_string(), "import m,import n,body|A|D|file:///script.mjs|mine|prelude|object:prelude|string");
}

#[test]
fn nodes_errors_have_its_first_line_and_hide_their_frames() {
    // (0032) An error that has `Symbol.for("kIsNodeError")` (on its chain:
    // node's error classes' getter) gets node's first line in its `stack`
    // (`TypeError [ERR_X]: …`); `Error.captureStackTrace(e, f)` from a
    // wrapper leaves out what is above `f` (node's `hideStackFrames`);
    // inspected, an error whose `constructor` is a getter is named by the
    // chain's next one (as node's `getConstructorName`).
    let code = r#"class NodeError extends TypeError {
  code = 'ERR_X';
  constructor(m) { super(); Object.defineProperty(this, 'message', { value: m, enumerable: false, writable: true, configurable: true }); }
  get ['constructor']() { return TypeError; }
  get [Symbol.for('kIsNodeError')]() { return true; }
}
function hide(fn) { function wrapped(...a) { try { return fn(...a); } catch (e) { Error.captureStackTrace(e, wrapped); throw e; } } return wrapped; }
const validate = hide((v) => { if (typeof v !== 'string') { throw new NodeError('not a string'); } });
function api(v) { validate(v); }
let e; try { api(1); } catch (x) { e = x; }
[e.stack.split('\n').slice(0, 3).join('|'), Reflect.ownKeys(e).join(), __inspect(e, 0, {}).split('\n')[0]].join('\n')"#;
    let (v, _) = run_origin(code, 1).unwrap();
    assert_eq!(v.to_js_string(), "TypeError [ERR_X]: not a string|    at api (script:9:19)|    at script:10:14\nstack,code,message\nTypeError [ERR_X]: not a string");
}

#[test]
fn a_modules_first_turn_has_nodes_loader_below_it() {
    // (0032) As node's: an error made in a module's first turn (before its
    // top level, or what runs the script's code as it, waits at an
    // `await`) has node's module loader's frames below the top level's.
    let code = "function __import(s) { return {}; }\nconst a = new Error('a').stack;\nawait null;\nconst b = new Error('b').stack;\n[a, b].join('\\n')";
    let (v, _) = run_origin(code, 2).unwrap();
    assert_eq!(v.to_js_string(), "Error: a\n    at script:1:11\n    at ModuleJob.run (node:internal/modules/esm/module_job:343:25)\n    at async onImport.tracePromise.__proto__ (node:internal/modules/esm/loader:681:26)\n    at async asyncRunEntryPointWithESMLoader (node:internal/modules/run_main:117:5)\nError: b\n    at script:3:11");
}

#[test]
fn halves_of_a_pair_joined_the_other_way_round_stay_halves() {
    // (0032) A low surrogate then a high one is no pair (joining them
    // overflowed: a panic). (node 22's output.)
    assert_eq!(text(r#"const r = '🌍'.split('').reverse().join(''); [r.length, r.charCodeAt(0).toString(16), r.charCodeAt(1).toString(16), ('\ud83c' + '\udf0d') === '🌍', ('\udf0d' + '\ud83c').length].join()"#), "2,df0d,d83c,true,2");
}

#[test]
fn web_prototypes_and_params_iterators_inspect_as_nodes() {
    // (0032) `URL.prototype` & co. show their enumerable members and have
    // node's `[util.inspect.custom]`; a `URLSearchParams`'s iterators are
    // node's `URLSearchParams Iterator` (its entries left shown). (node 22's.)
    assert_eq!(
        text(r#"[__inspect(TextEncoder.prototype, 2, {}), Reflect.ownKeys(URL.prototype).filter((k) => typeof k === 'symbol').map(String).join(), URL.prototype[Symbol.for('nodejs.util.inspect.custom')].name, __inspect(new URLSearchParams('a=1&b=2').entries(), 2, {}), Object.prototype.toString.call(new URLSearchParams('').keys())].join('\n')"#),
        "Object [TextEncoder] {\n  encoding: [Getter],\n  encode: [Function: encode],\n  encodeInto: [Function: encodeInto]\n}\nSymbol(nodejs.util.inspect.custom),Symbol(Symbol.toStringTag)\n[nodejs.util.inspect.custom]\nURLSearchParams Iterator { [ 'a', '1' ], [ 'b', '2' ] }\n[object URLSearchParams Iterator]"
    );
}

// ── 0033: the global object no function, Atomics' waits, resizable buffers, V8's sort order, lazy globals, web crypto's and node crypto's primitives ──

#[test]
fn the_global_object_has_no_length_or_name() {
    // (0033) The global object is no function: no own `length` or `name`
    // (node 22's).
    assert_eq!(text("[Object.getOwnPropertyDescriptor(globalThis, 'length'), Object.getOwnPropertyDescriptor(globalThis, 'name'), Object.getOwnPropertyNames(globalThis).includes('length')].join()"), ",,false");
}

#[test]
fn atomics_wait_blocks_the_run_durably_through_bytes() {
    // (0033) `Atomics.wait` that would block blocks the run until its
    // timeout (a durable wait on the host's clock, timers not firing
    // meanwhile), `"timed-out"`; `waitAsync`'s promise is fulfilled by
    // `notify` (`"ok"`, in the order they waited, `notify` counting them)
    // or at its deadline while the run goes on (it keeps none going, as
    // V8's). (node 22's results.)
    let (v, calls) = run_clock(
        r#"
const ia = new Int32Array(new SharedArrayBuffer(16));
const log = [];
const t0 = __now();
setTimeout(() => log.push('timer'), 1);
log.push(Atomics.wait(ia, 0, 1), Atomics.wait(ia, 0, 0, 0), Atomics.wait(ia, 0, 0, -5));
log.push(Atomics.wait(ia, 0, 0, 300), __now() - t0);
Atomics.waitAsync(ia, 0, 0, 10).value.then((v) => log.push('a ' + v));
Atomics.waitAsync(ia, 0, 0, 30).value.then((v) => log.push('b ' + v));
const c = Atomics.waitAsync(ia, 0, 0);
c.value.then((v) => log.push('c ' + v));
Atomics.waitAsync(ia, 1, 0, 50).value.then((v) => log.push('never ' + v));
log.push(JSON.stringify(Atomics.waitAsync(ia, 0, 5)), c.async, Atomics.waitAsync.length);
await new Promise((r) => setTimeout(() => { log.push('notify ' + Atomics.notify(ia, 0) + ' ' + Atomics.notify(ia, 0)); r(); }, 20));
log.join('|')"#,
    );
    assert_eq!(v.to_js_string(), "not-equal|timed-out|timed-out|timed-out|300|{\"async\":false,\"value\":\"not-equal\"}|true|4|timer|a timed-out|notify 2 0");
    assert_eq!(calls, ["now", "now", "wait 1300", "now", "now", "wait 1310", "wait 1320"]);
}

#[test]
fn resizable_buffers_and_length_tracking_views() {
    // (0033) `new ArrayBuffer(n, { maxByteLength })`: `resizable`,
    // `resize`, views without a length tracking it (`subarray` to the end
    // too), fixed ones out of bounds when it shrinks (length 0, their
    // operations V8's detached `TypeError`s), `transfer` keeping it
    // resizable, `transferToFixedLength` not, `structuredClone` keeping it.
    // (node 22's output.)
    let code = r#"const rab = new ArrayBuffer(4, { maxByteLength: 16 });
const out = [rab.resizable, rab.maxByteLength, new ArrayBuffer(4).resizable];
const track = new Uint8Array(rab), fixed = new Uint8Array(rab, 0, 2), off = new Uint16Array(rab, 2), sub = track.subarray(1);
rab.resize(10); track.fill(7);
out.push(track.length, fixed.length, off.length, sub.length, off[0]);
rab.resize(1);
out.push(track.length, fixed.length, off.byteOffset, track[0]);
try { fixed.fill(1); } catch (e) { out.push(e.message); }
try { rab.resize(17); } catch (e) { out.push(e.message); }
try { new ArrayBuffer(8, { maxByteLength: 4 }); } catch (e) { out.push(e.message); }
try { new ArrayBuffer(4).resize(2); } catch (e) { out.push(e.message); }
const dv = new DataView(rab); rab.resize(8); out.push(dv.byteLength);
out.push(structuredClone(rab).maxByteLength);
const t = rab.transfer(); out.push(t.resizable, t.maxByteLength, rab.detached, track.length, t.transferToFixedLength().resizable);
out.join('|')"#;
    assert_eq!(text(code), "true|16|false|10|2|4|9|1799|1|0|0|7|Cannot perform %TypedArray%.prototype.fill on a detached ArrayBuffer|ArrayBuffer.prototype.resize: Invalid length parameter|Invalid array buffer max length|Method ArrayBuffer.prototype.resize called on incompatible receiver #<ArrayBuffer>|8|16|true|16|true|0|false");
}

#[test]
fn sorts_compare_in_v8s_order_through_bytes() {
    // (0033) A comparator is called as V8 calls it: TimSort's runs, binary
    // insertion and galloping merges for arrays, the top-down merge sort
    // for typed arrays (node 22's sequences); each comparison may suspend.
    let code = r#"const log = [], tlog = [];
[5, 1, 4, 2, 3, 9, 8, 7, 6, 0].sort((a, b) => { log.push(a + '' + b); return a - b; });
new Int8Array([5, 1, 4, 2, 3, 9, 8, 7, 6, 0]).sort((a, b) => { tlog.push(a + '' + b); return a - b; });
const big = Array.from({ length: 100 }, (_, i) => (i * 37) % 101);
let n = 0;
const sorted = big.toSorted((a, b) => { n++; return ext(a) - ext(b); });
[log.join(' '), tlog.join(' '), n, sorted.slice(0, 5).join()].join('\n')"#;
    let (v, calls) = run_origin(code, 1).unwrap();
    assert_eq!(v.to_js_string(), "15 41 45 41 24 21 34 32 93 95 84 89 85 74 78 75 65 68 67 05 03 02 01\n51 23 42 43 12 52 53 54 98 60 70 76 80 86 87 10 16 26 36 46 56\n531\n0,1,2,3,4");
    assert_eq!(calls, 2 * 531);
}

#[test]
fn lazy_globals_are_made_when_first_used() {
    // (0033) `__lazyGlobal(name, get)`: a global made when first used —
    // read by name, `typeof`, through `globalThis`, described — its getter
    // making it (assigning it, which makes it a data property where it is);
    // listed before (not enumerable), assigned before it is made: that value.
    let code = r#"const log = [];
function lazy(name, make) { __lazyGlobal(name, function () { log.push('make ' + name); const v = make(); globalThis[name] = v; return v; }); }
lazy('Lz', () => class Lz {});
lazy('Ld', () => ({ d: 1 }));
lazy('La', () => 5);
lazy('Lt', () => 'never');
const before = Object.getOwnPropertyNames(globalThis).filter((k) => k[0] === 'L').join();
const out = [before, Object.keys(globalThis).includes('Lz'), typeof Lz, typeof Lz, Lz.name, new Lz() instanceof Lz];
const d = Object.getOwnPropertyDescriptor(globalThis, 'Ld');
out.push(JSON.stringify(d), globalThis.Ld === d.value);
La = 7;
out.push(La, Object.getOwnPropertyNames(globalThis).filter((k) => k[0] === 'L').join(), typeof Lt);
out.push(log.join(','));
out.join('|')"#;
    assert_eq!(text(code), "Lz,Ld,La,Lt|false|function|function|Lz|true|{\"value\":{\"d\":1},\"writable\":true,\"enumerable\":false,\"configurable\":true}|true|7|Lz,Ld,La,Lt|string|make Lz,make Ld,make Lt");
    // Through a suspension (and the snapshot's bytes), before and inside the making.
    let code = "function lazy(name, make) { __lazyGlobal(name, function () { const v = make(); globalThis[name] = v; return v; }); }\nlazy('Lz', () => ext(4));\nconst a = ext(1);\n[a, Lz, Lz, typeof Lt].join()";
    let (v, calls) = run_origin(code, 1).unwrap();
    assert_eq!((v.to_js_string(), calls), ("10,40,40,undefined".to_string(), 2));
}

#[test]
fn functions_inherit_from_functions_and_construct_for_a_new_target() {
    // (0033) `Object.setPrototypeOf(F, G)`: `F` has what `G` has (node's
    // streams' statics); an async generator has properties of its own
    // (`iter.stream`, as node's `Readable` sets); `Reflect.construct(f, args,
    // C)` makes an object of `C.prototype`; `Reflect.get` of a built-in
    // prototype's getter reads the receiver's (`size`, `byteLength`).
    // (node 22's output.)
    let code = r#"function G() {} G.stat = 5; G.hi = function () { return 'hi ' + this.name; };
function F() {} Object.setPrototypeOf(F, G);
async function* ag() { yield 1; } const it = ag(); it.stream = 'S';
class A { get x() { return 1; } }
const o = Reflect.construct(function () { this.y = 2; }, [], A);
const m = new Map([[1, 2]]);
[F.stat, F.hi(), Object.getPrototypeOf(F) === G, it.stream, o.x, o.y, o instanceof A, Reflect.get(Map.prototype, 'size', m), Reflect.get(Uint8Array.prototype, 'byteLength', new Uint8Array(3))].join()"#;
    assert_eq!(text(code), "5,hi F,true,S,1,2,true,1,3");
}

#[test]
fn methods_under_symbols_and_class_keys_are_named_as_v8_names_them() {
    // (0033) A frame of a method found under a symbol (`at [s]`, `at get
    // [Symbol.iterator]`) or a class's computed key (`at C.m2`), by its
    // closure's name. (node 22's output.)
    let code = r#"const sym = Symbol('s'); const so = { [sym]() { return new Error().stack.split('\n')[1].trim(); }, ['k' + 1]() { return new Error().stack.split('\n')[1].trim(); } };
const out = [so[sym](), so.k1()];
class C { get [Symbol.iterator]() { return new Error().stack.split('\n')[1].trim(); } static [Symbol.for('q')]() { return new Error().stack.split('\n')[1].trim(); } ['m' + 2]() { return new Error().stack.split('\n')[1].trim(); } }
out.push(new C()[Symbol.iterator], C[Symbol.for('q')](), new C().m2());
out.join('|')"#;
    let (v, _) = run_origin(code, 1).unwrap();
    assert_eq!(v.to_js_string(), "at [s] (script:1:56)|at Object.k1 (script:1:121)|at get [Symbol.iterator] (script:3:44)|at [q] (script:3:123)|at C.m2 (script:3:187)");
}

#[test]
fn the_poll_phase_comes_between_the_timers_and_the_immediates_through_bytes() {
    // (0033) A host's `__poll(f, ...args)` runs in node's poll phase: after
    // the timers that are due (one due within the millisecond too), before
    // the immediates, one a turn (microtasks between); `__handles(n)` keeps
    // the run going (a wait at a time) until they are let go;
    // `__promiseState(p)`.
    let (v, calls) = run_clock(
        r#"
const log = [];
setImmediate(() => log.push('immediate'));
setTimeout(() => log.push('timeout'), 0);
__poll((x) => { log.push('poll ' + x); Promise.resolve().then(() => log.push('micro')); }, 1);
__poll((x) => log.push('poll ' + x), 2);
const p = new Promise(() => {});
log.push(__promiseState(p), __promiseState(Promise.resolve(1)), __promiseState(5));
__handles(1);
setTimeout(() => { log.push('later'); __handles(-1); }, 100);
await new Promise((r) => setTimeout(r, 50));
log.join('|')"#,
    );
    assert_eq!(v.to_js_string(), "pending|fulfilled||timeout|poll 1|micro|poll 2|immediate");
    assert_eq!(calls, ["now", "wait 1050", "wait 1100"]);
}

#[test]
fn a_hosts_deep_module_compiles_on_a_small_stack() {
    // (0033) A host's module is compiled on a thread of its own (room for
    // node's deepest expressions, whatever stack the run's thread has: here
    // 1 MiB, less than a debug build's lowering of these 50 levels takes).
    let deep = format!("module.exports = {};", (0..50).map(|i| format!("'{i}'")).collect::<Vec<_>>().join(" + "));
    zapcode_core::register_host_module("t33/deep", "", "exports, require, module", &deep);
    let code = "const module = { exports: {} }; __loadModule('t33/deep')(module.exports, undefined, module); module.exports.length";
    let v = std::thread::Builder::new().stack_size(1 << 20).spawn(move || eval_ts(code).unwrap().to_js_string()).unwrap().join().unwrap();
    assert_eq!(v, (0..50).map(|i| i.to_string()).collect::<String>().len().to_string());
}

#[test]
fn crypto_primitives_are_deterministic_from_their_seed() {
    // (0033) `__crypto`: AES-CBC (a known answer: NIST SP 800-38A F.2.1),
    // GCM's keystream and tag (McGrew–Viega test case 2), a key pair made
    // from a seed (the same twice), its signature verifying.
    let code = r#"const hex = (b) => Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
const un = (h) => Uint8Array.from(h.match(/../g).map((x) => parseInt(x, 16)));
const key = un('2b7e151628aed2a6abf7158809cf4f3c'), iv = un('000102030405060708090a0b0c0d0e0f');
const cbc = hex(__crypto('aes_cbc', key, iv, un('6bc1bee22e409f96e93d7e117393172a'), true));
const z = new Uint8Array(16), n = new Uint8Array(12);
const ct = __crypto('gcm_ctr', z, n, 0, z), tag = hex(__crypto('gcm_tag', z, n, new Uint8Array(0), ct, 16));
const seed = new Uint8Array(32).fill(7);
const a = __crypto('keygen', 'ec', { namedCurve: 'prime256v1' }, seed), b = __crypto('keygen', 'ec', { namedCurve: 'prime256v1' }, seed);
const sig = __crypto('sign', a[0], 'sha256', un('01'), 1, undefined, true, seed);
[cbc, hex(ct), tag, hex(a[1]) === hex(b[1]), sig.length, __crypto('verify', a[1], false, 'sha256', un('01'), sig, 1, undefined, true), __crypto('verify', a[1], false, 'sha256', un('02'), sig, 1, undefined, true)].join('|')"#;
    assert_eq!(text(code), "7649abac8119b246cee98e9b12e9197d|0388dace60b6a392f328c2b971b2fe78|ab6e47d42cec13bdf53a67b21257bddf|true|64|true|false");
}

// 0034

#[test]
fn built_in_functions_have_nodes_lengths_and_names() {
    // (0034) node's `length` and `name` of the built-ins (a table made in
    // node 22), the functions node has under two keys one function here too,
    // `Boolean.prototype`'s and `Symbol.prototype`'s own methods, an array's
    // `toLocaleString` of its elements', V8's `Math.SQRT1_2`.
    let code = r#"[[URLSearchParams.prototype.set.length, URLSearchParams.prototype.sort.length, Array.prototype.sort.length, Error.length, TypeError.length, Map.length, Symbol.length, Symbol.for.length, Intl.DisplayNames.length, Intl.DateTimeFormat.prototype.formatRange.length, Uint8Array.length, DataView.length, RegExp.prototype[Symbol.replace].length, BigInt.asIntN.length, Proxy.revocable.length].join(","),
[Set.prototype.keys === Set.prototype.values, Set.prototype.keys.name, [][Symbol.iterator] === [].values, Map.prototype[Symbol.iterator].name, "".trimLeft.name, Number.parseFloat === parseFloat, Uint8Array.prototype.toString === Array.prototype.toString, Math.SQRT1_2, new Uint8Array([1, 2]).toString()].join(","),
[Boolean.prototype.toString.call(true), Symbol.prototype.toString.call(Symbol("a")), [1234.5, { toLocaleString() { return "x"; } }, null].toLocaleString()].join("|"),
(() => { try { Boolean.prototype.valueOf.call(1); } catch (e) { return e.message; } })()].join("\n")"#;
    assert_eq!(
        text(code),
        "2,0,1,1,1,0,0,1,2,2,3,1,2,2,2\ntrue,values,true,entries,trimStart,true,true,0.7071067811865476,1,2\ntrue|Symbol(a)|1,234.5,x,\nBoolean.prototype.valueOf requires that 'this' be a Boolean"
    );
}

#[test]
fn a_default_sort_converts_each_pair_through_bytes() {
    // (0034) A sort without a comparator converts both items of a pair at
    // each comparison, in TimSort's order, as V8's (a `toString` that calls
    // a tool sees each); a symbol can't be converted. Every suspension goes
    // through bytes. (node 22's output, with `ext(x)` x * 10.)
    let (v, calls) = run_ext(
        r#"
        const log = [];
        const mk = (n) => ({ n, toString() { log.push(ext(n)); return String(n); } });
        const a = [5, 3, 9, 1, 7, 2, 8, 6, 4, 0].map(mk);
        a.sort();
        const b = [mk(2), undefined, mk(1), , mk(3)].toSorted();
        let err; try { [1, Symbol('s')].sort(); } catch (e) { err = e.message; }
        JSON.stringify([a.map((x) => x.n), b.map((x) => x === undefined ? null : x.n), log.length, log.slice(0, 12), err])
"#,
    );
    assert_eq!((v.to_js_string(), calls), (r#"[[0,1,2,3,4,5,6,7,8,9],[1,2,3,null,null],52,[30,50,90,30,90,50,10,50,10,30,70,50],"Cannot convert a Symbol value to a string"]"#.to_string(), 52));
}

#[test]
fn finite_field_and_448_primitives_are_the_rfcs() {
    // (0034) `__crypto`: AES key wrap (RFC 3394 4.1) and with padding (RFC
    // 5649), X448 (RFC 7748 6.2), Ed448 (RFC 8032 7.4, the empty message), a
    // MODP group, DH's values and checks (OpenSSL's `DH_check` flags), and
    // DSA keys made from a seed (the same twice) whose signatures verify.
    let code = r#"const hex = (b) => Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
const un = (h) => Uint8Array.from(h.match(/../g).map((x) => parseInt(x, 16)));
const out = [];
out.push(hex(__crypto('aes_kw', un('000102030405060708090a0b0c0d0e0f'), un('a6a6a6a6a6a6a6a6'), un('00112233445566778899aabbccddeeff'), true, false)));
out.push(hex(__crypto('aes_kw', un('5840df6e29b02af1ab493b705bf16ea1ae8338f4dcc176a8'), un('a65959a6'), un('466f7250617369'), true, true)));
out.push(hex(__crypto('aes_kw', un('5840df6e29b02af1ab493b705bf16ea1ae8338f4dcc176a8'), un('a65959a6'), un('afbeb0f07dfbf5419200f2ccb50bb24f'), false, true)));
out.push(__crypto('aes_kw', un('000102030405060708090a0b0c0d0e0f'), un('a6a6a6a6a6a6a6a7'), un('1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5'), false, false).err);
const x = __crypto('key_from_raw', 'x448', '', un('9a8f4925d1519f5775cf46b04b5800d4ee9ee8bae8bc5565d498c28dd9c9baf574a9419744897391006382a6f127ab1d9ac2d8c0a598726b'), true);
const y = __crypto('key_from_raw', 'x448', '', un('3eb7a829b0cd20f5bcfc0b599b6feccf6da4627107bdb0d4f345b43027d8b972fc3e34fb4232a13ca706dcb57aec3dae07bdc1c67bf33609'), false);
out.push(hex(__crypto('dh', x, y)));
const e = __crypto('key_from_raw', 'ed448', '', un('6c82a562cb808d10d632be89c8513ebf6c929f34ddfa8c9f63c9960ef6e348a3528c8a3fcc2f044e39a3fc5b94492f8f032e7549a20098f95b'), true);
const sig = __crypto('sign', e, '', new Uint8Array(0), -1, undefined, false, new Uint8Array(32));
out.push(hex(sig).slice(0, 32), __crypto('verify', e, true, '', new Uint8Array(0), sig, -1, undefined, false), __crypto('verify', e, true, '', un('00'), sig, -1, undefined, false));
const p = __crypto('dh_group', 'modp5');
out.push(p.length, hex(p).slice(0, 16), hex(__crypto('dh_keys', p, un('02'), un('03'), '', new Uint8Array(32))[1]));
const s = __crypto('dh_compute', p, un('02'), un('08'));
out.push(s.length, s[s.length - 1], __crypto('dh_compute', p, un('02'), un('01')).err, __crypto('dh_check', un('17'), un('05'), new Uint8Array(32)), __crypto('dh_check', un('15'), un('02'), new Uint8Array(32)));
const seed = new Uint8Array(32).fill(9);
const d1 = __crypto('keygen', 'dsa', { modulusLength: 1024 }, seed), d2 = __crypto('keygen', 'dsa', { modulusLength: 1024 }, seed);
const ds = __crypto('sign', d1[0], 'sha256', un('01'), -1, undefined, true, seed);
out.push(hex(d1[1]) === hex(d2[1]), JSON.stringify(__crypto('key_details', d1[1], false)), ds.length, __crypto('verify', d1[1], false, 'sha256', un('01'), ds, -1, undefined, true), __crypto('verify', d1[1], false, 'sha256', un('02'), ds, -1, undefined, true));
out.push(__crypto('keygen', 'dsa', { modulusLength: 512 }, seed).err, __crypto('keygen', 'rsa', { modulusLength: 256 }, seed).err);
out.join('|')"#;
    assert_eq!(
        text(code),
        "1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5|afbeb0f07dfbf5419200f2ccb50bb24f|466f7250617369|wrap|07fff4181ac6cc95ec1c16a94a0f74d12da232ce40a77552281d282bb60c0b56fd2464c335543936521c24403085d59a449a5037514a879d|533a37f6bbe457251f023c0d88f976ae|true|false|192|ffffffffffffffff|08|192|64|too small|128|129|true|{\"modulusLength\":1024,\"divisorLength\":224}|56|true|false|bad ffc parameters|key size too small"
    );
}

#[test]
fn small_rsa_and_rsa_pss_keys_sign_as_openssl() {
    // (0034) RSA keys under 1024 bits (OpenSSL's least is 512), PSS's
    // encoding of the engine's own (any salt length, MGF1 of another
    // digest), rsa-pss keys with their restrictions (RFC 4055's parameters).
    let code = r#"const un = (h) => Uint8Array.from(h.match(/../g).map((x) => parseInt(x, 16)));
const seed = new Uint8Array(32).fill(3), m = un('6d');
const [priv, pub] = __crypto('keygen', 'rsa', { modulusLength: 512 }, seed);
const out = [JSON.stringify(__crypto('key_details', pub, false).modulusLength)];
for (const [pad, salt] of [[-1, undefined], [6, undefined], [6, 0], [6, 20]]) {
  const s = __crypto('sign', priv, 'sha256', m, pad, salt, false, seed);
  out.push(s.length, __crypto('verify', pub, false, 'sha256', m, s, pad, salt, false), __crypto('verify', pub, false, 'sha256', un('6e'), s, pad, salt, false));
}
out.push(__crypto('sign', priv, 'sha256', m, 6, -1, false, seed).err);
const [pp, pq] = __crypto('keygen', 'rsa-pss', { modulusLength: 1024, hashAlgorithm: 'sha256', mgf1HashAlgorithm: 'sha512', saltLength: 16 }, seed);
const d = __crypto('key_details', pq, false);
out.push(d.hashAlgorithm, d.mgf1HashAlgorithm, d.saltLength);
const ps = __crypto('sign', pp, '', m, -1, undefined, false, seed);
out.push(__crypto('verify', pq, false, '', m, ps, -1, undefined, false), __crypto('sign', pp, 'sha1', m, -1, undefined, false, seed).err, __crypto('sign', pp, '', m, -1, 8, false, seed).err, __crypto('sign', pp, '', m, 1, undefined, false, seed).err, __crypto('rsa', pq, false, true, m, 1, 'sha1', undefined, seed).err);
out.join('|')"#;
    assert_eq!(text(code), "512|64|true|false|64|true|false|64|true|false|64|true|false|salt too large|sha256|sha512|16|true|digest not allowed|pss saltlen too small|illegal or unsupported padding mode|rsa-pss operation not supported");
}

// 0035

#[test]
fn function_prototype_is_a_function_and_the_global_object_inherits_nodes_object() {
    // (0035) `Function.prototype` is callable (it gives `undefined`) and of
    // type "function", inheriting `Object.prototype`, as V8's; the global
    // object's prototype is node's object of its own (its `constructor`
    // `Object`), which inherits `Object.prototype`. (node 22's output.)
    let code = r#"const F = Function.prototype;
const g = Object.getPrototypeOf(globalThis);
let ne; try { new F(); } catch (e) { ne = e.constructor.name; }
[[typeof F, F(), F(1, 2), F.call(1), F.bind(null)(), String(F), F.name, F.length, Object.prototype.toString.call(F), F instanceof Function, F instanceof Object, Object.getPrototypeOf(F) === Object.prototype, ne, [1, 2].map(F).length].join(","),
 [Reflect.ownKeys(g).join(), g.constructor === Object, Object.getPrototypeOf(g) === Object.prototype, g === Object.getPrototypeOf(globalThis), Object.prototype.toString.call(g), globalThis instanceof Object, JSON.stringify(Object.keys(Object.getOwnPropertyDescriptor(g, "constructor")))].join(",")].join("\n")"#;
    assert_eq!(text(code), "function,,,,,function () { [native code] },,0,[object Function],false,true,true,TypeError,2\nconstructor,true,true,true,[object Object],true,[\"value\",\"writable\",\"enumerable\",\"configurable\"]");
}

#[test]
fn static_functions_node_writes_with_function_have_prototypes() {
    // (0035) `URL.createObjectURL`, `URL.revokeObjectURL` and
    // `Error.prepareStackTrace` have a `prototype` of their own, as node's;
    // a host's stand-in for a native function lists its own `arguments` and
    // `caller` before it, as V8 does (a script's own function after).
    let code = r#"function sloppy() {}
function own() {}
__native(sloppy);
for (const f of [sloppy, own]) { for (const k of ["arguments", "caller"]) { Object.defineProperty(f, k, { value: null, writable: false, enumerable: false, configurable: false }); } }
[Reflect.ownKeys(sloppy).join(), Reflect.ownKeys(own).join(), Reflect.ownKeys(URL.createObjectURL).join(), typeof URL.createObjectURL.prototype, URL.createObjectURL.prototype.constructor === URL.createObjectURL, URL.revokeObjectURL.prototype === URL.revokeObjectURL.prototype, Reflect.ownKeys(Error.prepareStackTrace).join(), Error.prepareStackTrace.prototype.constructor === Error.prepareStackTrace].join("|")"#;
    assert_eq!(text(code), "length,name,arguments,caller,prototype|length,name,prototype,arguments,caller|length,name,prototype|object|true|true|length,name,prototype|true");
}

#[test]
fn a_named_function_last_with_a_ternary_parses() {
    // (0035) A source that ends with a named function whose body has a `:`
    // (a ternary) is no object literal to wrap: it parses as written; an
    // object literal last is still the value.
    assert!(eval_ts("function f(a, b) { return a < b ? -1 : 1; }").is_ok());
    assert!(eval_ts("function clamp(x, len) { return x <= 0 ? 0 : x >= len ? len : x; }").is_ok());
    assert_eq!(text("function f(a, b) { return a < b ? -1 : 1; }\nconst o = { a: f(1, 2), b: f(2, 1) };\nJSON.stringify(o)"), r#"{"a":-1,"b":1}"#);
    let v = eval_ts("{ a: 1 }").unwrap();
    assert!(matches!(v, Value::Object(_)), "{v:?}");
}

#[test]
fn maps_functions_and_keys_reflect_as_v8() {
    // (0035) A Map given a prototype of a script's (node's `SafeMap`'s), a
    // Set subclass's own keys and symbols, its own `size` getter, a frozen
    // one; a data property made an accessor keeps its place; a generator
    // method's `prototype`; a class extending a function inherits it; a
    // function's own `Symbol.toPrimitive` and `Symbol.hasInstance`; a
    // function's prototype a built-in function. (node 22's output.)
    let code = r#"const P = Object.freeze(Object.setPrototypeOf({ get: Map.prototype.get, set: Map.prototype.set, tag: "P" }, null));
const m = new Map([[1, "a"]]); Object.setPrototypeOf(m, P);
const k = Symbol("k");
class S extends Set { constructor() { super(); this[k] = 1; this.x = 2; } get size() { return 42; } }
const s = new S(); Object.freeze(s);
const o = { a: 1, b: 2 }; Object.defineProperty(o, "a", { get() { return 3; } });
const so = { [k]: 1, z: 2 }; const k2 = Symbol("k2"); so[k2] = 3; Object.defineProperty(so, k, { get() { return 4; } });
class G { *gen() { yield 1; } }
function F() {} F.st = 5; class A extends F {}
function T() {} T[Symbol.toPrimitive] = (h) => h === "number" ? 7 : "tee";
function H() {} Object.defineProperty(H, Symbol.hasInstance, { value: (x) => x === 1 });
function W() {} Object.setPrototypeOf(W, Array.isArray);
[[Object.getPrototypeOf(m) === P, m.get(1), m.tag, m instanceof Map].join(),
 [Reflect.ownKeys(s).map(String).join(), Object.getOwnPropertySymbols(s).length, Object.getOwnPropertyNames(s).join(), s.size, Object.isFrozen(s), Object.isFrozen(new Set())].join(),
 [Object.keys(o).join(), Reflect.ownKeys(so).map(String).join()].join("|"),
 [typeof G.prototype.gen.prototype, Object.getPrototypeOf(G.prototype.gen.prototype) === Object.getPrototypeOf(function* () {}).prototype, Reflect.ownKeys(G.prototype.gen).join()].join(),
 [Object.getPrototypeOf(A) === F, A.st].join(),
 [`${T}`, +T, T + ""].join(),
 [1 instanceof H, 2 instanceof H].join(),
 [Object.getPrototypeOf(W) === Array.isArray].join()].join("\n")"#;
    assert_eq!(text(code), "true,a,P,false\nx,Symbol(k),1,x,42,true,false\na,b|z,Symbol(k),Symbol(k2)\nobject,true,length,name,prototype\ntrue,5\ntee,7,tee\ntrue,false\ntrue");
}

// 0036

#[test]
fn the_hosts_names_are_none_of_the_programs_own() {
    // (0036) A program's own code (after its `//# script` line, before
    // `//# end`) sees none of the host's `__…` names of its top level or of
    // the VM: node's `ReferenceError`, `typeof` `"undefined"`, none of the
    // global object's; what it binds or puts there of such a name is its
    // own. The code around it (the host's) still sees them.
    let code = "var __secret = 1;\nfunction __helper() { return 2; }\nlet __lexical = 3;\nvar visible = 4;\n//# script\nconst t = (f) => { try { return String(f()); } catch (e) { return e.name + ': ' + e.message; } };\nglobalThis.out = [t(() => __secret), t(() => __helper()), t(() => __lexical), t(() => typeof __secret), t(() => typeof __format), t(() => '__secret' in globalThis), t(() => globalThis.__helper), t(() => __inspect(1)), t(() => visible), t(() => Object.keys(globalThis).filter((k) => k.startsWith('__')).join())];\nglobalThis.__secret = 'mine';\nlet __own = 5;\nout.push(t(() => __secret), String(__own), t(() => { __nope = 1; }), t(() => typeof __proto__), t(() => Object.keys(globalThis).filter((k) => k.startsWith('__')).join()));\n//# end\nout.join('|') + '|' + __secret + __helper() + __lexical";
    assert_eq!(
        text(code),
        "ReferenceError: __secret is not defined|ReferenceError: __helper is not defined|ReferenceError: __lexical is not defined|undefined|undefined|false|undefined|ReferenceError: __inspect is not defined|4||mine|5|ReferenceError: __nope is not defined|object|__secret|123"
    );
}

#[test]
fn show_hidden_lists_the_builtins_members_as_node() {
    // (0036) `showHidden` lists a built-in's own members as reflected
    // (`Reflect.ownKeys` and the descriptors), one of node's names is the
    // one however reached (`[Circular]`), node's prototype properties
    // (`protoProps`: `TypedArray`'s `[Symbol.species]`, a class's getters),
    // an error class's prototype as an error, a weak collection's entries,
    // a negative depth past the value itself. (node 22's output.)
    let i = |x: &str, d: i64| text(&format!("__inspect({x}, {d}, {{ showHidden: true, depth: {d}, breakLength: 120 }})"));
    assert_eq!(i("Function.prototype", 0), "[Function (anonymous)] Object {\n  [length]: 0,\n  [name]: '',\n  [arguments]: [Getter/Setter],\n  [caller]: [Getter/Setter],\n  [constructor]: [Function],\n  [apply]: [Function],\n  [bind]: [Function],\n  [call]: [Function],\n  [toString]: [Function],\n  [Symbol(Symbol.hasInstance)]: [Function]\n}");
    assert_eq!(i("Array.prototype", 0).split('\n').take(3).collect::<Vec<_>>().join("|"), "Object(0) [|  [length]: 0,|  [constructor]: [Function],");
    assert_eq!(i("Reflect", 0).split('\n').count(), 16);
    assert_eq!(i("TypeError.prototype", 0), "[Error [TypeError]] { [constructor]: [Function], [name]: 'TypeError', [message]: '' }");
    assert_eq!(i("Uint8Array", 0), "[Function: Uint8Array] {\n  [length]: 3,\n  [name]: 'Uint8Array',\n  [prototype]: [TypedArray],\n  [BYTES_PER_ELEMENT]: 1,\n  [Symbol(Symbol.species)]: [Getter]\n}");
    assert_eq!(i("new WeakSet([Array])", 0), "WeakSet { [Function] }");
    assert_eq!(i("[].values()", 0), "Object [Array Iterator] { [Symbol(Symbol.toStringTag)]: 'Array Iterator' }");
    assert_eq!(i("{ a: 1 }", -1), "[Object]");
    assert_eq!(i("new (class extends Map { get q() { return 1; } })()", 0), "Map(0) { [q]: [Getter] }");
}

#[test]
fn builtin_instances_reflect_as_v8s() {
    // (0036) A built-in kind's instance has its kind's prototype; a typed
    // array's elements are its own properties (listed, `in`, described,
    // spread, not frozen); a subclass's own iterator is iterated; an
    // `Intl.Segmenter`'s `segment` is a `Segments` (`containing`); the
    // iterator helpers' `next`/`return` are their prototypes'; strict
    // mode's `callee` is not configurable; `Proxy` has no `prototype`; a
    // streaming `TextDecoder` keeps an incomplete sequence for the next
    // bytes; a promise's state is none of its keys. (node 22's output, in
    // strict mode.)
    let code = r#"const P = Object.getPrototypeOf;
const out = [];
out.push([[new Map(), Map], [new WeakSet(), WeakSet], [Promise.resolve(), Promise], [/a/, RegExp], [new ArrayBuffer(1), ArrayBuffer], [new DataView(new ArrayBuffer(1)), DataView], [new Uint8Array(1), Uint8Array], [new Number(1), Number], [new Intl.Collator(), Intl.Collator]].map(([v, C]) => P(v) === C.prototype).join());
const u = new Uint8Array([5, 6]); u.x = 1;
out.push(JSON.stringify([Object.keys(u), "1" in u, "2" in u, Object.hasOwn(u, 0), { ...u }, Object.entries(u), Object.getOwnPropertyDescriptor(u, "1")]), JSON.stringify(u));
try { Object.freeze(u); } catch (e) { out.push(e.message); }
class S extends Set { *[Symbol.iterator]() { yield "own"; } }
out.push(JSON.stringify([[...new S([1])], Array.from(new S([1])), [...new Map(new (class extends Map { *[Symbol.iterator]() { yield [1, 2]; } })())]]));
const segs = new Intl.Segmenter("en", { granularity: "word" }).segment("hi there");
out.push([segs.containing(4).segment, [...segs].length, Object.prototype.toString.call(segs[Symbol.iterator]()), Object.prototype.toString.call(segs)].join());
const h = [1].values().map((x) => x), w = Iterator.from({ next() { return { done: true }; } });
out.push(JSON.stringify([Reflect.ownKeys(h).length, Reflect.ownKeys(P(h)).map(String), Reflect.ownKeys(P(w)), P(P(h)) === Iterator.prototype, P(h) === P(w)]));
out.push([Object.getOwnPropertyDescriptor((function () { return arguments; })(), "callee").configurable, typeof Proxy.prototype, "prototype" in Proxy].join());
const d = new TextDecoder(); out.push(JSON.stringify([d.decode(new Uint8Array([0xE2, 0x82]), { stream: true }), d.decode(new Uint8Array([0xAC])), d.decode(new Uint8Array([0xEF, 0xBB, 0xBF, 65]))]));
const p = Promise.resolve(1); p.status = "x"; out.push(JSON.stringify([Reflect.ownKeys(Promise.resolve(2)), Reflect.ownKeys(p)]));
out.join("\n")"#;
    assert_eq!(
        text(code),
        r#"true,true,true,true,true,true,true,true,true
[["0","1","x"],true,false,true,{"0":5,"1":6,"x":1},[["0",5],["1",6],["x",1]],{"value":6,"writable":true,"enumerable":true,"configurable":true}]
{"0":5,"1":6,"x":1}
Cannot freeze array buffer views with elements
[["own"],["own"],[[1,2]]]
there,3,[object Segmenter String Iterator],[object Object]
[0,["next","return","Symbol(Symbol.toStringTag)"],["next","return"],true,false]
false,undefined,false
["","€","A"]
[[],["status"]]"#
    );
}
