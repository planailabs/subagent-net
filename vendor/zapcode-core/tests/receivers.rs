//! Regression tests for method-receiver bookkeeping.
//!
//! A method call has to remember *where its receiver lives* so that mutations
//! to `this` can be written back — arrays and objects are value-typed on the
//! stack, so an in-place `push` would otherwise be lost. That bookkeeping used
//! to record only the last variable that had been loaded, which made it wrong
//! for any receiver reached through more than one step: `o.a.r()` recorded `o`
//! while the receiver was `o.a`, so returning from `r` wrote `o.a` over `o`
//! itself. Silently, with no error — the failure mode these tests exist to
//! prevent.

use zapcode_core::vm::eval_ts;
use zapcode_core::Value;

fn json(code: &str) -> String {
    match eval_ts(code).unwrap() {
        Value::String(s) => s.to_string(),
        other => panic!("expected a string, got {other:?}"),
    }
}

#[test]
fn calling_through_two_levels_leaves_the_base_intact() {
    // `o` must still be `{a: {...}}` afterwards, not the inner object.
    let out = json(
        r#"const o = {"a": {"r": (n) => n + 1}};
           const x = o.a.r(1);
           JSON.stringify([x, Object.keys(o)])"#,
    );
    assert_eq!(out, r#"[2,["a"]]"#);
}

#[test]
fn a_namespaced_call_surface_survives_repeated_use() {
    // The shape the API bridge generates: `apis.<name>.request(...)`. This used
    // to work exactly once per run, because the first call replaced `apis`
    // with the namespace object it had just called through.
    let out = json(
        r#"const apis = {"pet": {"request": (p) => "pet " + p},
                         "store": {"request": (p) => "store " + p}};
           const a = apis.pet.request("/pets");
           const b = apis.pet.request("/pets/1");
           const c = apis.store.request("/orders");
           JSON.stringify([a, b, c, Object.keys(apis)])"#,
    );
    assert_eq!(
        out,
        r#"["pet /pets","pet /pets/1","store /orders",["pet","store"]]"#
    );
}

#[test]
fn in_place_mutation_through_a_property_lands_in_the_property() {
    let out = json(r#"const o = {"a": []}; o.a.push(1); o.a.push(2); JSON.stringify(o)"#);
    assert_eq!(out, r#"{"a":[1,2]}"#);
}

#[test]
fn in_place_mutation_through_an_index_lands_in_the_element() {
    let out = json(r#"const xs = [[], []]; xs[0].push("f"); xs[1].push("s"); JSON.stringify(xs)"#);
    assert_eq!(out, r#"[["f"],["s"]]"#);
}

#[test]
fn in_place_mutation_through_a_computed_index_lands_in_the_element() {
    // The index operand occupies a stack slot between the container and the
    // element, so this is the case that needs provenance tracked by slot
    // rather than "the most recent load".
    let out = json(
        r#"const xs = [[], []];
           let i = 1;
           xs[i].push("here");
           JSON.stringify(xs)"#,
    );
    assert_eq!(out, r#"[[],["here"]]"#);
}

#[test]
fn deep_this_mutation_lands_in_the_nested_object() {
    let out = json(
        r#"const o = {"c": {"n": 0, "bump": function() { this.n = this.n + 1; return this.n; }}};
           const a = o.c.bump();
           const b = o.c.bump();
           JSON.stringify([a, b, o.c.n])"#,
    );
    assert_eq!(out, "[1,2,2]");
}

#[test]
fn a_builtin_method_does_not_disturb_its_base() {
    let out = json(
        r#"const spec = {"info": {"title": "PetStore"}};
           JSON.stringify([spec.info.title.toLowerCase(), Object.keys(spec)])"#,
    );
    assert_eq!(out, r#"["petstore",["info"]]"#);
}

#[test]
fn a_receiver_that_is_not_a_variable_is_not_written_back_anywhere() {
    // The receiver here is a fresh object from a call, so there is no variable
    // to write back to. It must not inherit whatever was loaded last.
    let out = json(
        r#"const keep = {"n": 99};
           const mk = () => ({"n": 0, "bump": function(){ this.n = this.n + 1; return this.n; }});
           const v = mk().bump();
           JSON.stringify([v, keep.n])"#,
    );
    assert_eq!(out, "[1,99]");
}

#[test]
fn depth_one_calls_still_write_back() {
    let out = json(
        r#"const c = {"n": 0, "bump": function() { this.n = this.n + 1; return this.n; }};
           c.bump(); c.bump();
           JSON.stringify(c.n)"#,
    );
    assert_eq!(out, "2");
}
