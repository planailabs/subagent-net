//! Regression tests for the untrusted-code hardening work.
//!
//! Every case here aborted the whole process before the fix: a native stack
//! overflow is an uncatchable signal, not a catchable panic, so on a BEAM dirty
//! scheduler one of these snippets took down every tenant on the node.
//!
//! Each runs on a deliberately small thread stack, so a regression shows up
//! here as a hard abort of the test binary rather than as a quiet pass on a
//! roomy stack. 4 MB is the same order as a BEAM dirty-CPU scheduler thread,
//! and is many thousands of times smaller than any unguarded vector needs.
//!
//! Note the profile gap: an unoptimised `dispatch` frame costs roughly 170 KB
//! of stack per nested native call, against roughly 8 KB in the release build
//! that actually ships. These tests run unoptimised, so they exercise the
//! guards under conditions far harsher than production; the constants
//! themselves are calibrated against release frames.

use zapcode_core::sandbox::{MAX_NATIVE_CALL_DEPTH, MAX_SYNTAX_DEPTH, MAX_VALUE_DEPTH};
use zapcode_core::{ResourceLimits, Value, VmState, ZapcodeError, ZapcodeRun};

const TEST_STACK_BYTES: usize = 4 * 1024 * 1024;

/// The limits `ex_zapcode` ships to untrusted guest code.
fn shipped_limits() -> ResourceLimits {
    ResourceLimits {
        memory_limit_bytes: 64 * 1024 * 1024,
        time_limit_ms: 5_000,
        max_stack_depth: 512,
        max_allocations: 1_000_000,
    }
}

/// Run `code` on a deliberately small stack and return the outcome.
fn run_on_small_stack(code: &str) -> Result<Value, ZapcodeError> {
    run_with(code, shipped_limits())
}

fn run_with(code: &str, limits: ResourceLimits) -> Result<Value, ZapcodeError> {
    let code = code.to_string();
    std::thread::Builder::new()
        .stack_size(TEST_STACK_BYTES)
        .spawn(move || {
            let runner = ZapcodeRun::new(code, vec![], vec![], limits)?;
            match runner.run(vec![])?.state {
                VmState::Complete(v) => Ok(v),
                VmState::Suspended { .. } => unreachable!("no external functions declared"),
            }
        })
        .expect("spawn")
        .join()
        .expect("the guard must return an error, never abort or panic")
}

fn expect_err(code: &str) -> ZapcodeError {
    match run_on_small_stack(code) {
        Err(e) => e,
        Ok(v) => panic!("expected a bounded error, got {v:?}"),
    }
}

// ── P0.1 — value nesting must be capped at construction ──────────────────────
//
// `Value` is a recursive enum, so *every* walk of one recurses natively: clone,
// Display, JSON.stringify, postcard, the host encoders, and Drop — which is
// uncatchable and fires on the error paths. Capping depth at construction is
// what makes all of them bounded at once.

#[test]
fn deeply_nested_array_is_refused_not_fatal() {
    let e = expect_err("let a = []; let i = 0; while (i < 50000) { a = [a]; i = i + 1; } a");
    assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn deeply_nested_object_is_refused_not_fatal() {
    let e = expect_err("let o = {}; let i = 0; while (i < 50000) { o = { n: o }; i = i + 1; } o");
    assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn deep_nesting_via_index_assignment_is_refused() {
    let e = expect_err("let a = [0]; let i = 0; while (i < 500) { a[0] = a; i = i + 1; } a");
    assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn deep_nesting_via_push_is_refused() {
    let e = expect_err(
        "let a = []; let b = []; let i = 0; while (i < 500) { b = []; b.push(a); a = b; i = i + 1; } a",
    );
    assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn deep_nesting_via_spread_is_refused() {
    let e = expect_err("let a = [1]; let i = 0; while (i < 500) { a = [[...a]]; i = i + 1; } a");
    assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn json_stringify_of_deep_value_cannot_be_reached() {
    // The cap is at construction, so `stringify` never sees a deep tree at all.
    let e = expect_err(
        "let a = []; let i = 0; while (i < 50000) { a = [a]; i = i + 1; } JSON.stringify(a)",
    );
    assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn nesting_just_under_the_cap_still_works() {
    let depth = MAX_VALUE_DEPTH - 2;
    let code = format!("let a = []; let i = 0; while (i < {depth}) {{ a = [a]; i = i + 1; }} 1");
    assert_eq!(run_on_small_stack(&code).unwrap(), Value::Int(1));
}

// ── P0.2 — source shape must be bounded before recursive descent ─────────────
//
// Two distinct hazards: `oxc_parser` has no recursion guard of its own (so the
// shape is checked lexically *before* parsing), and zapcode's own lowering
// recurses over chains that oxc parses iteratively.

#[test]
fn deeply_nested_parens_are_refused_before_parsing() {
    let src = format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000));
    assert!(matches!(
        expect_err(&src),
        ZapcodeError::NestingLimitExceeded(_)
    ));
}

#[test]
fn deeply_nested_brackets_are_refused_before_parsing() {
    let src = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
    assert!(matches!(
        expect_err(&src),
        ZapcodeError::NestingLimitExceeded(_)
    ));
}

#[test]
fn deeply_nested_blocks_are_refused_before_parsing() {
    let src = format!("{}1{}", "if(1){".repeat(50_000), "}".repeat(50_000));
    assert!(matches!(
        expect_err(&src),
        ZapcodeError::NestingLimitExceeded(_)
    ));
}

#[test]
fn long_prefix_operator_runs_are_refused_before_parsing() {
    let src = format!("{}1", "!".repeat(100_000));
    assert!(matches!(
        expect_err(&src),
        ZapcodeError::NestingLimitExceeded(_)
    ));
}

#[test]
fn deeply_chained_conditionals_are_refused_before_parsing() {
    let src = format!("{}1{}", "1?".repeat(20_000), ":1".repeat(20_000));
    assert!(matches!(
        expect_err(&src),
        ZapcodeError::NestingLimitExceeded(_)
    ));
}

#[test]
fn long_binary_chains_are_refused_during_lowering() {
    // oxc parses `1+1+1+…` iteratively but produces a deeply left-leaning AST,
    // which the lowerer walks recursively — a lexical bracket scan cannot see
    // this one, so the depth counter in `AstLowerer` is what catches it.
    let src = format!("1{}", "+1".repeat(50_000));
    assert!(matches!(
        expect_err(&src),
        ZapcodeError::NestingLimitExceeded(_)
    ));
}

#[test]
fn long_member_chains_are_refused_during_lowering() {
    let src = format!("let o = {{a: 1}}; o{}", ".a".repeat(50_000));
    assert!(matches!(
        expect_err(&src),
        ZapcodeError::NestingLimitExceeded(_)
    ));
}

#[test]
fn oversized_source_is_refused() {
    let src = "let x = 1; ".repeat(200_000);
    assert!(matches!(expect_err(&src), ZapcodeError::SourceTooLarge(_)));
}

#[test]
fn brackets_inside_strings_and_comments_do_not_count() {
    // The lexical guard must skip data, or ordinary code gets rejected.
    let deep = "(".repeat(MAX_SYNTAX_DEPTH * 4);
    let code = format!(
        "// {deep}\n/* {deep} */\nconst s = \"{deep}\"; const t = `{deep}`; s.length + t.length"
    );
    let out = run_on_small_stack(&code).unwrap();
    assert_eq!(out, Value::Int((deep.len() * 2) as i64));
}

#[test]
fn ordinary_nesting_still_compiles() {
    let code = r#"
        const data = { rows: [{ id: 1, tags: ["a", "b"] }, { id: 2, tags: [] }] };
        const label = data.rows.length > 1 ? "many" : data.rows.length === 1 ? "one" : "none";
        `${label}:${data.rows.map(r => r.tags.join("/")).join(",")}`
    "#;
    assert_eq!(
        run_on_small_stack(code).unwrap(),
        Value::String("many:a/b,".into())
    );
}

// ── P0.3 — nested array callbacks recurse on the native stack ────────────────

#[test]
fn nested_array_callback_recursion_is_bounded() {
    // Each level is a nested native `execute` loop. `max_stack_depth` (512)
    // counts VM frames and is far too coarse: 512 of these overflow a 1 MB
    // thread stack before the frame guard ever fires.
    let e = expect_err(
        "function f(n){ if(n<=0) return 0; return [n-1].reduce((a,x)=>f(x),0);} f(1000)",
    );
    assert!(matches!(e, ZapcodeError::StackOverflow(_)), "{e}");
}

#[test]
fn nested_map_recursion_is_bounded() {
    let e = expect_err("function f(n){ if(n<=0) return 0; return [n-1].map(x=>f(x))[0];} f(1000)");
    assert!(matches!(e, ZapcodeError::StackOverflow(_)), "{e}");
}

#[test]
fn nested_sort_comparator_recursion_is_bounded() {
    let e = expect_err(
        "function f(n){ if(n<=0) return 0; return [n-1,n-1].sort((a,b)=>f(a))[0];} f(1000)",
    );
    assert!(matches!(e, ZapcodeError::StackOverflow(_)), "{e}");
}

#[test]
fn callback_nesting_within_budget_still_works() {
    // Realistic code nests a handful of callbacks; the budget must not bite it.
    const _: () = assert!(MAX_NATIVE_CALL_DEPTH >= 8);
    let code = "[[1,2],[3,4]].map(row => row.map(x => [x].reduce((a,b)=>a+b,0))).map(r => r[0]+r[1]).reduce((a,b)=>a+b,0)";
    assert_eq!(run_on_small_stack(code).unwrap(), Value::Int(10));
}

// ── P1 — the advertised memory cap must be real ──────────────────────────────

#[test]
fn template_literal_doubling_hits_the_memory_cap() {
    // Was uncapped and uncharged: this reached 10.5 GB resident before the
    // time limit stopped it, while the configured cap said 64 MB.
    let e = expect_err("let s='x'; let i=0; while(i<40){ s = `${s}${s}`; i=i+1; } s.length");
    assert!(
        matches!(
            e,
            ZapcodeError::MemoryLimitExceeded(_) | ZapcodeError::AllocationLimitExceeded
        ),
        "{e}"
    );
}

#[test]
fn array_spread_doubling_hits_the_memory_cap() {
    let e = expect_err("let a=[0]; let i=0; while(i<40){ a=[...a,...a]; i=i+1; } a.length");
    assert!(
        matches!(
            e,
            ZapcodeError::MemoryLimitExceeded(_) | ZapcodeError::AllocationLimitExceeded
        ),
        "{e}"
    );
}

#[test]
fn a_small_memory_limit_is_enforced() {
    let limits = ResourceLimits {
        memory_limit_bytes: 2 * 1024 * 1024,
        ..shipped_limits()
    };
    let code = "let a=[]; let i=0; while(i<200000){ a.push(i); i=i+1; } a.length";
    let e = run_with(code, limits).expect_err("200k live elements exceed a 2 MB cap");
    assert!(
        matches!(
            e,
            ZapcodeError::MemoryLimitExceeded(_) | ZapcodeError::AllocationLimitExceeded
        ),
        "{e}"
    );
}

#[test]
fn repeatedly_allocating_and_discarding_does_not_trip_the_cap() {
    // The cap is on *live* memory. A high-water counter would fail this run at
    // 100 MB charged even though only 50 KB is ever reachable at once.
    let code = "let n=0; let i=0; while(i<2000){ const s = 'y'.repeat(50000); n = n + s.length; i=i+1; } n";
    assert_eq!(run_on_small_stack(code).unwrap(), Value::Int(100_000_000));
}

#[test]
fn shared_strings_are_charged_once() {
    // Values are cloned by value, but strings share one `Arc` buffer. Charging
    // per reference would fail this run at ~500 MB when 5 MB is resident.
    let code = "const s = 'x'.repeat(5000000); const a = [s,s,s,s,s,s,s,s,s,s]; a.length";
    assert_eq!(run_on_small_stack(code).unwrap(), Value::Int(10));
}

#[test]
fn pad_start_cannot_request_an_unbounded_string() {
    let e = expect_err("'x'.padStart(1000000000, 'y').length");
    assert!(matches!(e, ZapcodeError::AllocationLimitExceeded), "{e}");
}

#[test]
fn repeat_cannot_request_an_unbounded_string() {
    let e = expect_err("'x'.repeat(1000000000).length");
    assert!(matches!(e, ZapcodeError::AllocationLimitExceeded), "{e}");
}

// ── Review follow-up: syntax-guard false negatives ───────────────────────────
//
// Each of these recurses in `oxc` without being counted by the first version
// of the lexical guard, and aborted a 1 MB release stack before any backstop
// ran. On this 4 MB unoptimised harness a guard regression shows up as the
// test binary dying, not as a failure.

#[test]
fn brackets_inside_template_interpolations_count() {
    // The first guard scanned `${…}` contents as inert template data.
    let src = format!("`${{{}1{}}}", "(".repeat(2000), ")".repeat(2000));
    let e = expect_err(&src);
    assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn ternary_before_a_float_literal_is_not_optional_chaining() {
    // `?.` followed by a digit is `?` plus `.5` per spec; the guard skipped it.
    let src = format!("1{}", "?.5:1".repeat(20000));
    let e = expect_err(&src);
    assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn prefix_keyword_runs_are_refused() {
    for src in [
        format!("{}1", "void ".repeat(20000)),
        format!("{}1", "typeof ".repeat(20000)),
        format!("{}1", "delete ".repeat(20000)),
        format!("{}Object", "new ".repeat(20000)),
    ] {
        let e = expect_err(&src);
        assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
    }
}

#[test]
fn label_runs_are_refused() {
    let mut src = String::new();
    for i in 0..20000 {
        src.push_str(&format!("l{i}:"));
    }
    src.push_str("1;");
    let e = expect_err(&src);
    assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn type_nesting_is_refused() {
    // `Array<` costs 7 bytes per level, so the 1 MiB source cap alone admits
    // enough nesting to overflow even a 32 MB worker stack. The lowerer
    // erases types, so the lexical guard is the only line of defence here.
    let src = format!(
        "let x: {}number{} = 1; x",
        "Array<".repeat(20000),
        ">".repeat(20000)
    );
    let e = expect_err(&src);
    assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
}

#[test]
fn right_leaning_expression_chains_are_refused() {
    // Arrows, `**`, and assignment are right-associative: the parser recurses
    // once per link.
    let arrow = format!("let f = {}1; f(0)", "x=>".repeat(2000));
    let pow = format!("2{}", "**2".repeat(20000));
    let mut assign = String::from("let a0=0;");
    for i in 1..2000 {
        assign.push_str(&format!("let a{i}=0;"));
    }
    for i in 0..2000 {
        assign.push_str(&format!("a{i}="));
    }
    assign.push_str("1; a0");
    for src in [arrow, pow, assign] {
        let e = expect_err(&src);
        assert!(matches!(e, ZapcodeError::NestingLimitExceeded(_)), "{e}");
    }
}

#[test]
fn guard_false_positives_stay_runnable() {
    // A ternary whose alternate is a float literal: `?.5` is not chaining.
    assert_eq!(run_on_small_stack("1 ? .5 : 2").unwrap(), Value::Float(0.5));
    // Nested templates and brackets inside strings inside interpolations.
    // (A template is a string, as in JavaScript, also with one lone
    // interpolation; what matters here is that nesting parses.)
    assert_eq!(
        run_on_small_stack("let a=1; `${`${`${a}`}`}`").unwrap(),
        Value::String("1".into())
    );
    assert_eq!(
        run_on_small_stack("let s = `${'(((('}`; s.length").unwrap(),
        Value::Int(4)
    );
    // Many comparisons across statements are not "type nesting".
    let many_cmps = (0..100)
        .map(|i| format!("let v{i} = {i} < 100;"))
        .collect::<Vec<_>>()
        .join("");
    assert!(run_on_small_stack(&many_cmps).is_ok());
    // Object keys are not labels; shallow type annotations are fine.
    assert!(run_on_small_stack("let o = {a: 1, b: 2, c: 3}; o.a + o.b + o.c").is_ok());
    assert_eq!(
        run_on_small_stack("let x: Array<Array<number>> = [1]; x.length").unwrap(),
        Value::Int(1)
    );
    // Currying within reason is fine.
    assert_eq!(
        run_on_small_stack("let f = x => y => z => x + y + z; f(1)(2)(3)").unwrap(),
        Value::Int(6)
    );
}

// ── Review follow-up: generator next() is a native-recursion entry point ─────

#[test]
fn nested_generator_next_recursion_is_bounded() {
    // `generator_next` drove a nested dispatch loop but carried no native
    // budget: this aborted a 1 MB stack at n=200 while max_stack_depth=512
    // never engaged. (subnet patch 0018: a generator's body runs as a frame
    // of the loop, so n=500 is 500 frames, within max_stack_depth, and a
    // deeper one is refused by it.)
    let code = |n: usize| format!("function* g(n){{ if(n<=0){{ yield 0; }} else {{ yield g(n-1).next().value; }} }} g({n}).next().value");
    assert_eq!(run_on_small_stack(&code(500)).unwrap(), Value::Int(0));
    let e = expect_err(&code(5000));
    assert!(matches!(e, ZapcodeError::StackOverflow(_)), "{e}");
}

#[test]
fn generator_nesting_within_budget_still_works() {
    let code = "function* g(n){ if(n<=0){ yield 0; } else { yield g(n-1).next().value + 1; } } g(10).next().value";
    assert_eq!(run_on_small_stack(code).unwrap(), Value::Int(10));
}

// ── Review follow-up: build-first / charge-never memory holes ────────────────

#[test]
fn console_output_counts_towards_live_memory() {
    // `stdout` was never charged and was not an audit root: this loop grew to
    // 3.6 GiB against the 64 MB cap and died by *timeout*. It must now die by
    // the memory cap, promptly.
    let e = expect_err("let i=0; while(i<100000){ console.log(\"x\".repeat(1000000)); i=i+1; } i");
    assert!(
        matches!(e, ZapcodeError::MemoryLimitExceeded(_)),
        "expected the memory cap, not a timeout: {e}"
    );
}

#[test]
fn ordinary_logging_still_works() {
    let code = "let i=0; while(i<100){ console.log('line ' + i); i=i+1; } i";
    assert_eq!(run_on_small_stack(code).unwrap(), Value::Int(100));
}

#[test]
fn replace_all_is_sized_before_built() {
    // 9 MB of `x` with a 100-byte replacement is ~900 MB, built natively
    // before the first check used to run.
    let pad = "y".repeat(100);
    let src =
        format!("let s = \"x\".repeat(9000000); s = s.replaceAll(\"x\", \"{pad}\"); s.length");
    let e = expect_err(&src);
    assert!(matches!(e, ZapcodeError::AllocationLimitExceeded), "{e}");
}

#[test]
fn string_concat_method_is_capped() {
    let e = expect_err("let a = \"x\".repeat(6000000); let b = \"y\".repeat(6000000); a.concat(b)");
    assert!(matches!(e, ZapcodeError::AllocationLimitExceeded), "{e}");
}

#[test]
fn split_is_sized_before_built() {
    // Empty separator: 9 MB in, ~9 M one-char strings out (~2 GB of Values).
    let e = expect_err("let s = \"x\".repeat(9000000); s = s.split(\"\"); s.length");
    assert!(matches!(e, ZapcodeError::MemoryLimitExceeded(_)), "{e}");
}

#[test]
fn array_from_a_string_is_sized_before_built() {
    let e = expect_err("let s = \"x\".repeat(9000000); Array.from(s).length");
    assert!(matches!(e, ZapcodeError::MemoryLimitExceeded(_)), "{e}");
}

#[test]
fn string_builtins_within_budget_still_work() {
    assert_eq!(
        run_on_small_stack("\"aaa\".replaceAll(\"a\", \"bbb\")").unwrap(),
        Value::String("bbbbbbbbb".into())
    );
    assert_eq!(
        run_on_small_stack("\"a,b,c\".split(\",\").length").unwrap(),
        Value::Int(3)
    );
    assert_eq!(
        run_on_small_stack("\"ab\".concat(\"cd\", \"ef\")").unwrap(),
        Value::String("abcdef".into())
    );
    assert_eq!(
        run_on_small_stack("[1,2,3].join(\"-\")").unwrap(),
        Value::String("1-2-3".into())
    );
}
