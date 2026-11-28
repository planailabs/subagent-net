use zapcode_core::vm::eval_ts;
use zapcode_core::ZapcodeError;

#[test]
fn test_import_blocked() {
    let result = eval_ts("import fs from 'fs'");
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(matches!(err, ZapcodeError::SandboxViolation(_)));
}

#[test]
fn test_require_blocked() {
    let result = eval_ts("require('fs')");
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(matches!(err, ZapcodeError::SandboxViolation(_)));
}

#[test]
fn test_eval_blocked() {
    let result = eval_ts("eval('1 + 1')");
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(matches!(err, ZapcodeError::SandboxViolation(_)));
}

#[test]
fn test_function_constructor_blocked() {
    let result = eval_ts("Function('return 1')");
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(matches!(err, ZapcodeError::SandboxViolation(_)));
}

#[test]
fn test_process_blocked() {
    let result = eval_ts("process.exit(1)");
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(matches!(err, ZapcodeError::SandboxViolation(_)));
}

// (subnet patch 0026) `globalThis` is there: an object of the script's own
// globals (the built-ins, its top-level `var`s and functions, what it assigns
// through it), with nothing of the host's. What was blocked by blocking the
// name stays blocked by not being there: no `process`, `require`, `eval`,
// and `Function` still refuses to compile code.
#[test]
fn test_globalthis_holds_only_the_scripts_globals() {
    let v = eval_ts("globalThis.x = 1; x + 1").unwrap();
    assert_eq!(v, zapcode_core::Value::Int(2));
    let v = eval_ts("[typeof globalThis.process, typeof globalThis.require, typeof globalThis.eval, typeof globalThis.Deno, typeof globalThis.fetch, typeof global.module].join()").unwrap();
    assert_eq!(v, zapcode_core::Value::String("undefined,undefined,undefined,undefined,undefined,undefined".into()));
    let err = eval_ts("globalThis.Function('return 1')()").unwrap_err();
    assert!(matches!(err, ZapcodeError::SandboxViolation(_)), "{err:?}");
    let err = eval_ts("globalThis['ev' + 'al']('1')").unwrap_err();
    assert!(matches!(err, ZapcodeError::TypeError(_)), "{err:?}");
}

#[test]
fn test_dynamic_import_blocked() {
    let result = eval_ts("import('fs')");
    assert!(result.is_err());
}

#[test]
fn test_export_blocked() {
    let result = eval_ts("export default 42");
    assert!(result.is_err());
}
