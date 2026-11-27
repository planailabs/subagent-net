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
        Value::Array(a) => a.iter().map(|x| if let Value::Int(n) = x { *n } else { panic!("{x:?}") }).collect(),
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
