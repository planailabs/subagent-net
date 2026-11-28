use std::collections::HashMap;
use std::sync::Arc;

use indexmap::IndexMap;

use crate::error::{Result, ZapcodeError};
use crate::sandbox::{ResourceLimits, ResourceTracker, MAX_STRING_BYTES, MAX_VALUE_DEPTH};
use crate::value::{ClassData, ObjectData, ObjectKind, ObjectRef, Proto, Value};

/// Register built-in global objects and functions.
pub fn register_globals(globals: &mut HashMap<String, Value>) {
    // Register known globals as objects whose methods the VM intercepts.
    // (subnet patch) Each is marked as the built-in it is (outside its
    // properties): that, not the name it was loaded by, is what makes `x.m`
    // a built-in method, so a script's own `console` (or a `Math` passed
    // around) is what it is.
    let builtin = builtin_with;
    for name in ["console", "JSON", "Object", "Array", "Promise", "Set", "Map", "Function"] {
        globals.insert(name.to_string(), builtin(name, IndexMap::new()));
    }
    // (subnet patch) `Symbol`, with its well-known `Symbol.iterator` and
    // `Symbol.toPrimitive` (and (0022) `Symbol.asyncIterator`).
    let mut symbol = IndexMap::new();
    symbol.insert(Arc::from("iterator"), Value::Symbol(Arc::from(ITERATOR)));
    symbol.insert(Arc::from("asyncIterator"), Value::Symbol(Arc::from(ASYNC_ITERATOR)));
    symbol.insert(Arc::from("toPrimitive"), Value::Symbol(Arc::from(TO_PRIMITIVE)));
    symbol.insert(Arc::from("toStringTag"), Value::Symbol(Arc::from(crate::value::TO_STRING_TAG)));
    globals.insert("Symbol".to_string(), builtin("Symbol", symbol));
    // (subnet patch) The built-in global functions, as values
    // (`xs.map(Number)`, `xs.filter(Boolean)`); a call of one by name is
    // compiled to `CallBuiltin`.
    for name in GLOBAL_FUNCTIONS {
        globals.insert(name.to_string(), Value::BuiltinMethod { object_name: Arc::from("__global__"), method_name: Arc::from(name) });
    }
    // (subnet patch) The built-in error classes.
    for name in ERRORS {
        globals.insert(name.to_string(), error_class(name));
    }

    // Math gets its constants as real properties
    let mut math = IndexMap::new();
    math.insert(Arc::from("PI"), Value::Float(std::f64::consts::PI));
    math.insert(Arc::from("E"), Value::Float(std::f64::consts::E));
    math.insert(Arc::from("LN2"), Value::Float(std::f64::consts::LN_2));
    math.insert(Arc::from("LN10"), Value::Float(std::f64::consts::LN_10));
    math.insert(Arc::from("LOG2E"), Value::Float(std::f64::consts::LOG2_E));
    math.insert(Arc::from("LOG10E"), Value::Float(std::f64::consts::LOG10_E));
    math.insert(Arc::from("SQRT2"), Value::Float(std::f64::consts::SQRT_2));
    math.insert(
        Arc::from("SQRT1_2"),
        Value::Float(1.0 / std::f64::consts::SQRT_2),
    );
    globals.insert("Math".to_string(), builtin("Math", math));
}

/// (subnet patch) The well-known symbol `Symbol.iterator`, by its description.
pub(crate) const ITERATOR: &str = "Symbol.iterator";
/// (0022) `Symbol.asyncIterator`.
pub(crate) const ASYNC_ITERATOR: &str = "Symbol.asyncIterator";
/// (subnet patch) And `Symbol.toPrimitive`.
pub(crate) const TO_PRIMITIVE: &str = "Symbol.toPrimitive";

/// (subnet patch) A built-in global object (`Math`, `Object`, …) with these
/// properties, marked as the one it is.
fn builtin_with(name: &str, props: IndexMap<Arc<str>, Value>) -> Value {
    Value::Object(ObjectRef::new(ObjectData::with_kind(props, ObjectKind::Builtin(Arc::from(name)))))
}

/// (subnet patch) What a built-in's `constructor` is: the built-in global
/// (`Object`, `Array`, `Set`, `Map`, `Promise`), the error class, or the
/// global function (`String`, `Number`, `Boolean`).
pub(crate) fn builtin_constructor(name: &str) -> Value {
    if ERRORS.contains(&name) {
        return error_class(name);
    }
    if GLOBAL_FUNCTIONS.contains(&name) {
        return Value::BuiltinMethod { object_name: Arc::from("__global__"), method_name: Arc::from(name) };
    }
    builtin_with(name, IndexMap::new())
}

/// (subnet patch) The built-in global functions.
pub(crate) const GLOBAL_FUNCTIONS: [&str; 7] = ["parseInt", "parseFloat", "isNaN", "isFinite", "String", "Number", "Boolean"];

/// (subnet patch) The built-in error classes.
pub(crate) const ERRORS: [&str; 5] = ["Error", "TypeError", "ReferenceError", "SyntaxError", "RangeError"];

/// (subnet patch) A built-in prototype (`Object.prototype`, `Array.prototype`,
/// `Error.prototype`, `TypeError.prototype`, …), made afresh: it is known by
/// its name (`ObjectRef::builtin_identity`), whichever copy it is, so `===`
/// holds between copies, and it cannot be changed. What it has (`hasOwnProperty`,
/// the array methods, an error's `toString`) the VM finds by that name.
pub(crate) fn builtin_proto(name: &str) -> Value {
    let error = name.strip_suffix(".prototype").filter(|n| ERRORS.contains(n));
    let mut props = IndexMap::new();
    if let Some(n) = error {
        props.insert(Arc::from("name"), Value::String(Arc::from(n)));
        props.insert(Arc::from("message"), Value::String(Arc::from("")));
    }
    let mut data = ObjectData::with_kind(props, ObjectKind::Builtin(Arc::from(name)));
    data.proto = match (name, error) {
        ("Object.prototype", _) => Some(Value::Null),
        (_, Some(n)) if n != "Error" => Some(builtin_proto("Error.prototype")),
        _ => None,
    };
    if error.is_some() {
        data.hide(Arc::from("name"));
        data.hide(Arc::from("message"));
    }
    Value::Object(ObjectRef::new(data))
}

/// (subnet patch) A built-in error class (`Error`, `TypeError`, …): a class
/// whose constructor is the VM's (it sets `message`, and `cause` from its
/// options), so `new TypeError(m)` and `class E extends Error` with
/// `super(m)` work as in JavaScript.
pub(crate) fn error_class(name: &str) -> Value {
    let parent = (name != "Error").then(|| error_class("Error"));
    let mut data = ObjectData::with_kind(
        IndexMap::new(),
        ObjectKind::Class(Box::new(ClassData {
            name: Arc::from(name),
            constructor: Value::BuiltinMethod { object_name: Arc::from("__error__"), method_name: Arc::from(name) },
            prototype: builtin_proto(&format!("{name}.prototype")),
            parent: parent.clone(),
        })),
    );
    // Its statics are the parent's (as a class's are).
    data.proto = parent;
    Value::Object(ObjectRef::new(data))
}

/// (subnet patch) A new built-in error (`name` one of `ERRORS`).
pub(crate) fn make_error(name: &str, message: &str) -> Value {
    let o = ObjectRef::new(ObjectData::new(IndexMap::new(), Some(builtin_proto(&format!("{name}.prototype")))));
    init_error(&o, &[Value::String(Arc::from(message))]);
    Value::Object(o)
}

/// (subnet patch) What a built-in error's constructor does to `this`: its
/// own `message` (unless it is `undefined`) and `cause` (from the options),
/// neither enumerable, as in JavaScript.
pub(crate) fn init_error(this: &ObjectRef, args: &[Value]) {
    let mut o = this.borrow_mut();
    match args.first() {
        None | Some(Value::Undefined) => {}
        Some(m) => {
            o.insert(Arc::from("message"), Value::String(Arc::from(m.to_js_string().as_str())));
            o.hide(Arc::from("message"));
        }
    }
    if let Some(Value::Object(opts)) = args.get(1) {
        if opts.contains_key("cause") {
            o.insert(Arc::from("cause"), opts.get("cause").unwrap_or(Value::Undefined));
            o.hide(Arc::from("cause"));
        }
    }
}

/// (subnet patch) What `Object.getPrototypeOf(v)` and `v.__proto__` give.
pub(crate) fn proto_value(v: &Value) -> Value {
    match v {
        // (subnet patch 0019) A class, a bound function and a built-in
        // constructor inherit from `Function.prototype`.
        Value::Object(o) => match o.proto_of() {
            Proto::Default if is_function_object(o) => builtin_proto("Function.prototype"),
            Proto::Default => builtin_proto("Object.prototype"),
            Proto::Null => Value::Null,
            Proto::Object(p) => Value::Object(p),
        },
        Value::Array(_) => builtin_proto("Array.prototype"),
        Value::Function(_) | Value::BuiltinMethod { .. } => builtin_proto("Function.prototype"),
        Value::Null | Value::Undefined => Value::Null,
        _ => builtin_proto("Object.prototype"),
    }
}

/// (subnet patch) Whether the object is a function: a class, a bound
/// function, a built-in constructor.
fn is_function_object(o: &ObjectRef) -> bool {
    let o = o.borrow();
    o.class().is_some() || o.bound().is_some() || matches!(o.kind(), ObjectKind::Builtin(n) if crate::value::is_builtin_function(n))
}

/// (subnet patch) `Object.prototype`'s methods, called on `this`.
pub(crate) fn object_proto_method(this: Option<&Value>, method: &str, args: &[Value]) -> Option<Value> {
    let this = this.unwrap_or(&Value::Undefined);
    let key = args.first().map(|k| k.to_js_string()).unwrap_or_else(|| "undefined".to_string());
    Some(match method {
        "hasOwnProperty" | "propertyIsEnumerable" => {
            let enumerable = method == "propertyIsEnumerable";
            Value::Bool(match (this, args.first()) {
                (Value::Object(o), Some(Value::Symbol(s))) => !enumerable && o.borrow().symbol(s).is_some(),
                (Value::Object(o), _) => {
                    let o = o.borrow();
                    o.has_own(&key) && (!enumerable || o.is_enumerable(&key))
                }
                (Value::Array(a), _) => key.parse::<usize>().is_ok_and(|i| i < a.len()) || (!enumerable && key == "length"),
                (Value::String(s), _) => key.parse::<usize>().is_ok_and(|i| i < s.chars().count()) || (!enumerable && key == "length"),
                (Value::Function(f), _) => f.get(&key).is_some(),
                _ => false,
            })
        }
        "isPrototypeOf" => {
            let Value::Object(p) = this else { return Some(Value::Bool(false)) };
            let Some(Value::Object(o)) = args.first() else { return Some(Value::Bool(false)) };
            let object_proto = p.borrow().builtin_proto() == Some("Object.prototype");
            let mut cur = o.proto_of();
            let mut found = false;
            for _ in 0..=MAX_VALUE_DEPTH {
                match cur {
                    Proto::Object(c) if c.same(p) => {
                        found = true;
                        break;
                    }
                    Proto::Object(c) => cur = c.proto_of(),
                    Proto::Default => {
                        found = object_proto;
                        break;
                    }
                    Proto::Null => break,
                }
            }
            Value::Bool(found)
        }
        "toString" => Value::String(Arc::from(match this {
            Value::Undefined => "[object Undefined]",
            Value::Null => "[object Null]",
            Value::Array(_) => "[object Array]",
            Value::Function(_) | Value::BuiltinMethod { .. } => "[object Function]",
            Value::String(_) => "[object String]",
            Value::Int(_) | Value::Float(_) => "[object Number]",
            Value::Bool(_) => "[object Boolean]",
            Value::Object(o) if o.is_error() => "[object Error]",
            Value::Object(o) if is_function_object(o) => "[object Function]",
            // (0023) The built-ins' tags, and `[Symbol.toStringTag]`.
            Value::Symbol(_) => "[object Symbol]",
            Value::Map(m) if m.borrow().is_set => "[object Set]",
            Value::Map(_) => "[object Map]",
            Value::Generator(g) if g.is_async => "[object AsyncGenerator]",
            Value::Generator(_) => "[object Generator]",
            Value::Object(_) => return Some(Value::String(Arc::from(this.to_js_string().as_str()))),
            _ => "[object Object]",
        })),
        "toLocaleString" => Value::String(Arc::from(this.to_js_string().as_str())),
        "valueOf" => this.clone(),
        _ => return None,
    })
}

/// (subnet patch) The name of the built-in global `v` is, if it is one.
pub(crate) fn builtin_name(v: &Value) -> Option<Arc<str>> {
    match v {
        Value::Object(o) => match o.borrow().kind() {
            ObjectKind::Builtin(n) => Some(n.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Execute a built-in method call. Returns Some(value) if handled, None if not a builtin.
///
/// `tracker`/`limits` let the size-driven methods refuse an over-limit result
/// *before* it is built: a builtin that constructs a megabytes-to-gigabytes
/// value natively and is only measured afterwards has already put the host at
/// its peak.
pub fn call_builtin(
    object: &Value,
    method: &str,
    args: &[Value],
    _stdout: &mut String,
    tracker: &ResourceTracker,
    limits: &ResourceLimits,
) -> Result<Option<Value>> {
    match object {
        Value::String(s) => call_string_method(s, method, args, tracker, limits),
        Value::Array(arr) => call_array_method(&arr.to_vec(), method, args),
        _ => Ok(None),
    }
}

/// Execute a global builtin function/method like console.log, Math.floor, JSON.parse.
pub fn call_global_method(
    global_name: &str,
    method: &str,
    args: &[Value],
    stdout: &mut String,
    tracker: &ResourceTracker,
    limits: &ResourceLimits,
) -> Result<Option<Value>> {
    match global_name {
        "console" => call_console_method(method, args, stdout),
        "Math" => call_math_method(method, args),
        "JSON" => call_json_method(method, args),
        "Object" => call_object_method(method, args),
        "Array" => call_array_static_method(method, args, tracker, limits),
        "Promise" => call_promise_method(method, args),
        _ => Ok(None),
    }
}

// ── Console ──────────────────────────────────────────────────────────

fn call_console_method(method: &str, args: &[Value], stdout: &mut String) -> Result<Option<Value>> {
    match method {
        "log" | "info" | "warn" | "error" | "debug" => {
            let output: Vec<String> = args.iter().map(|v| v.to_js_string()).collect();
            let line = output.join(" ");
            stdout.push_str(&line);
            stdout.push('\n');
            Ok(Some(Value::Undefined))
        }
        _ => Ok(None),
    }
}

// ── Math ─────────────────────────────────────────────────────────────

fn call_math_method(method: &str, args: &[Value]) -> Result<Option<Value>> {
    let result = match method {
        "abs" => {
            let n = arg_num(args, 0);
            Value::Float(n.abs())
        }
        "floor" => {
            let n = arg_num(args, 0);
            Value::Float(n.floor())
        }
        "ceil" => {
            let n = arg_num(args, 0);
            Value::Float(n.ceil())
        }
        "round" => {
            let n = arg_num(args, 0);
            Value::Float(n.round())
        }
        "trunc" => {
            let n = arg_num(args, 0);
            Value::Float(n.trunc())
        }
        "sqrt" => {
            let n = arg_num(args, 0);
            Value::Float(n.sqrt())
        }
        "cbrt" => {
            let n = arg_num(args, 0);
            Value::Float(n.cbrt())
        }
        "pow" => {
            let base = arg_num(args, 0);
            let exp = arg_num(args, 1);
            Value::Float(base.powf(exp))
        }
        "log" => {
            let n = arg_num(args, 0);
            Value::Float(n.ln())
        }
        "log2" => {
            let n = arg_num(args, 0);
            Value::Float(n.log2())
        }
        "log10" => {
            let n = arg_num(args, 0);
            Value::Float(n.log10())
        }
        "exp" => {
            let n = arg_num(args, 0);
            Value::Float(n.exp())
        }
        "sin" => {
            let n = arg_num(args, 0);
            Value::Float(n.sin())
        }
        "cos" => {
            let n = arg_num(args, 0);
            Value::Float(n.cos())
        }
        "tan" => {
            let n = arg_num(args, 0);
            Value::Float(n.tan())
        }
        "asin" => {
            let n = arg_num(args, 0);
            Value::Float(n.asin())
        }
        "acos" => {
            let n = arg_num(args, 0);
            Value::Float(n.acos())
        }
        "atan" => {
            let n = arg_num(args, 0);
            Value::Float(n.atan())
        }
        "atan2" => {
            let y = arg_num(args, 0);
            let x = arg_num(args, 1);
            Value::Float(y.atan2(x))
        }
        "max" => {
            if args.is_empty() {
                Value::Float(f64::NEG_INFINITY)
            } else {
                let mut max = arg_num(args, 0);
                for arg in &args[1..] {
                    let n = arg.to_number();
                    if n > max {
                        max = n;
                    }
                }
                Value::Float(max)
            }
        }
        "min" => {
            if args.is_empty() {
                Value::Float(f64::INFINITY)
            } else {
                let mut min = arg_num(args, 0);
                for arg in &args[1..] {
                    let n = arg.to_number();
                    if n < min {
                        min = n;
                    }
                }
                Value::Float(min)
            }
        }
        "sign" => {
            let n = arg_num(args, 0);
            if n > 0.0 {
                Value::Float(1.0)
            } else if n < 0.0 {
                Value::Float(-1.0)
            } else {
                Value::Float(0.0)
            }
        }
        "random" => {
            // Deterministic for sandbox reproducibility — use a simple LCG
            // In production this should be configurable
            Value::Float(0.5) // TODO: proper PRNG
        }
        "PI" => Value::Float(std::f64::consts::PI),
        "E" => Value::Float(std::f64::consts::E),
        _ => return Ok(None),
    };
    Ok(Some(result))
}

// ── JSON ─────────────────────────────────────────────────────────────

fn call_json_method(method: &str, args: &[Value]) -> Result<Option<Value>> {
    match method {
        // (subnet patch) `stringify` is the VM's (`tasks`): it runs getters.
        "parse" => {
            let s = match args.first() {
                Some(Value::String(s)) => s.to_string(),
                _ => {
                    return Err(ZapcodeError::TypeError(
                        "JSON.parse requires a string argument".to_string(),
                    ))
                }
            };
            let val = json_to_value(&s)?;
            Ok(Some(val))
        }
        _ => Ok(None),
    }
}

/// A JSON string literal, escaped as JSON requires (control characters too).
pub(crate) fn json_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Maximum nesting depth for JSON parsing. Kept equal to the runtime value
/// cap so that anything `JSON.parse` accepts can also be constructed.
const JSON_MAX_DEPTH: usize = MAX_VALUE_DEPTH;

fn json_to_value(s: &str) -> Result<Value> {
    json_to_value_depth(s, 0)
}

fn json_to_value_depth(s: &str, depth: usize) -> Result<Value> {
    if depth > JSON_MAX_DEPTH {
        return Err(ZapcodeError::SyntaxError(format!(
            "JSON nesting depth exceeded (max {JSON_MAX_DEPTH})"
        )));
    }
    let s = s.trim();
    if s == "null" {
        return Ok(Value::Null);
    }
    if s == "true" {
        return Ok(Value::Bool(true));
    }
    if s == "false" {
        return Ok(Value::Bool(false));
    }
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        let inner = &s[1..s.len() - 1];
        let unescaped = inner
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
            .replace("\\n", "\n")
            .replace("\\t", "\t");
        return Ok(Value::String(Arc::from(unescaped.as_str())));
    }
    if let Ok(n) = s.parse::<i64>() {
        return Ok(Value::Int(n));
    }
    if let Ok(n) = s.parse::<f64>() {
        return Ok(Value::Float(n));
    }
    if s.starts_with('[') {
        return parse_json_array(s, depth);
    }
    if s.starts_with('{') {
        return parse_json_object(s, depth);
    }
    Err(ZapcodeError::SyntaxError(format!("Invalid JSON: {}", s)))
}

fn parse_json_array(s: &str, depth: usize) -> Result<Value> {
    let inner = &s[1..s.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Value::array(Vec::new()));
    }
    let mut items = Vec::new();
    for part in split_json_top_level(inner) {
        items.push(json_to_value_depth(part.trim(), depth + 1)?);
    }
    Ok(Value::array(items))
}

fn parse_json_object(s: &str, depth: usize) -> Result<Value> {
    let inner = &s[1..s.len() - 1].trim();
    if inner.is_empty() {
        return Ok(Value::object(IndexMap::new()));
    }
    let mut map = IndexMap::new();
    for part in split_json_top_level(inner) {
        let part = part.trim();
        if let Some(colon_pos) = find_json_colon(part) {
            let key = part[..colon_pos].trim();
            let val = part[colon_pos + 1..].trim();
            let key = if key.starts_with('"') && key.ends_with('"') {
                &key[1..key.len() - 1]
            } else {
                key
            };
            map.insert(Arc::from(key), json_to_value_depth(val, depth + 1)?);
        }
    }
    Ok(Value::object(map))
}

/// Count consecutive backslashes preceding position `i` in `bytes`.
/// A quote is escaped only if preceded by an odd number of backslashes.
fn count_preceding_backslashes(bytes: &[u8], i: usize) -> usize {
    let mut count = 0;
    let mut pos = i;
    while pos > 0 {
        pos -= 1;
        if bytes[pos] == b'\\' {
            count += 1;
        } else {
            break;
        }
    }
    count
}

/// Returns true if the quote at position `i` is NOT escaped.
fn is_unescaped_quote(bytes: &[u8], i: usize) -> bool {
    count_preceding_backslashes(bytes, i).is_multiple_of(2)
}

fn split_json_top_level(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut in_string = false;
    let mut start = 0;
    let bytes = s.as_bytes();

    for i in 0..bytes.len() {
        match bytes[i] {
            b'"' if !in_string => in_string = true,
            b'"' if in_string && is_unescaped_quote(bytes, i) => in_string = false,
            b'[' | b'{' if !in_string => depth += 1,
            b']' | b'}' if !in_string => depth -= 1,
            b',' if !in_string && depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < s.len() {
        parts.push(&s[start..]);
    }
    parts
}

fn find_json_colon(s: &str) -> Option<usize> {
    let mut in_string = false;
    let bytes = s.as_bytes();
    for i in 0..bytes.len() {
        match bytes[i] {
            b'"' if !in_string => in_string = true,
            b'"' if in_string && is_unescaped_quote(bytes, i) => in_string = false,
            b':' if !in_string => return Some(i),
            _ => {}
        }
    }
    None
}

// ── String methods ───────────────────────────────────────────────────

fn call_string_method(
    s: &Arc<str>,
    method: &str,
    args: &[Value],
    tracker: &ResourceTracker,
    limits: &ResourceLimits,
) -> Result<Option<Value>> {
    let result = match method {
        "length" => Value::Int(s.len() as i64),
        "charAt" => {
            let idx = arg_int(args, 0) as usize;
            match s.chars().nth(idx) {
                Some(c) => Value::String(Arc::from(c.to_string().as_str())),
                None => Value::String(Arc::from("")),
            }
        }
        "charCodeAt" => {
            let idx = arg_int(args, 0) as usize;
            match s.chars().nth(idx) {
                Some(c) => Value::Int(c as i64),
                None => Value::Float(f64::NAN),
            }
        }
        "indexOf" => {
            let search = arg_str(args, 0);
            match s.find(&*search) {
                Some(pos) => Value::Int(pos as i64),
                None => Value::Int(-1),
            }
        }
        "lastIndexOf" => {
            let search = arg_str(args, 0);
            match s.rfind(&*search) {
                Some(pos) => Value::Int(pos as i64),
                None => Value::Int(-1),
            }
        }
        "includes" => {
            let search = arg_str(args, 0);
            Value::Bool(s.contains(&*search))
        }
        "startsWith" => {
            let search = arg_str(args, 0);
            Value::Bool(s.starts_with(&*search))
        }
        "endsWith" => {
            let search = arg_str(args, 0);
            Value::Bool(s.ends_with(&*search))
        }
        "slice" => {
            let len = s.len() as i64;
            let start = normalize_index(arg_int(args, 0), len);
            let end = if args.len() > 1 {
                normalize_index(arg_int(args, 1), len)
            } else {
                len as usize
            };
            if start >= end {
                Value::String(Arc::from(""))
            } else {
                Value::String(Arc::from(&s[start..end.min(s.len())]))
            }
        }
        "substring" => {
            let len = s.len();
            let start = (arg_int(args, 0).max(0) as usize).min(len);
            let end = if args.len() > 1 {
                (arg_int(args, 1).max(0) as usize).min(len)
            } else {
                len
            };
            let (start, end) = if start > end {
                (end, start)
            } else {
                (start, end)
            };
            Value::String(Arc::from(&s[start..end]))
        }
        "toUpperCase" => Value::String(Arc::from(s.to_uppercase().as_str())),
        "toLowerCase" => Value::String(Arc::from(s.to_lowercase().as_str())),
        "trim" => Value::String(Arc::from(s.trim())),
        "trimStart" | "trimLeft" => Value::String(Arc::from(s.trim_start())),
        "trimEnd" | "trimRight" => Value::String(Arc::from(s.trim_end())),
        "repeat" => {
            let count = arg_int(args, 0).max(0) as usize;
            let result_len = s.len().saturating_mul(count);
            if result_len > MAX_STRING_BYTES {
                return Err(ZapcodeError::AllocationLimitExceeded);
            }
            Value::String(Arc::from(s.repeat(count).as_str()))
        }
        "padStart" => {
            let target_len = arg_int(args, 0).max(0) as usize;
            let pad = if args.len() > 1 {
                arg_str(args, 1)
            } else {
                " ".to_string()
            };
            let current_len = s.len();
            if target_len > MAX_STRING_BYTES {
                return Err(ZapcodeError::AllocationLimitExceeded);
            }
            if current_len >= target_len {
                Value::String(s.clone())
            } else {
                let pad_len = target_len - current_len;
                let padding: String = pad.chars().cycle().take(pad_len).collect();
                Value::String(Arc::from(format!("{}{}", padding, s).as_str()))
            }
        }
        "padEnd" => {
            let target_len = arg_int(args, 0).max(0) as usize;
            let pad = if args.len() > 1 {
                arg_str(args, 1)
            } else {
                " ".to_string()
            };
            let current_len = s.len();
            if target_len > MAX_STRING_BYTES {
                return Err(ZapcodeError::AllocationLimitExceeded);
            }
            if current_len >= target_len {
                Value::String(s.clone())
            } else {
                let pad_len = target_len - current_len;
                let padding: String = pad.chars().cycle().take(pad_len).collect();
                Value::String(Arc::from(format!("{}{}", s, padding).as_str()))
            }
        }
        "split" => {
            let separator = arg_str(args, 0);
            // Size the result *before* building it: an empty separator turns
            // a 10 MB string into ~10 M one-char strings (~700 MB of Values).
            let parts = if separator.is_empty() {
                s.chars().count()
            } else {
                s.matches(&*separator).count().saturating_add(1)
            };
            let estimate = parts
                .saturating_mul(2 * std::mem::size_of::<Value>())
                .saturating_add(s.len());
            tracker.check_alloc_request(estimate, limits)?;
            let parts: Vec<Value> = if separator.is_empty() {
                s.chars()
                    .map(|c| Value::String(Arc::from(c.to_string().as_str())))
                    .collect()
            } else {
                s.split(&*separator)
                    .map(|p| Value::String(Arc::from(p)))
                    .collect()
            };
            Value::array(parts)
        }
        "replace" => {
            let search = arg_str(args, 0);
            let replacement = arg_str(args, 1);
            // Cap the result before building it (replacen allocates the full
            // new string up front).
            let result_len = if s.contains(&*search) {
                s.len()
                    .saturating_sub(search.len())
                    .saturating_add(replacement.len())
            } else {
                s.len()
            };
            if result_len > MAX_STRING_BYTES {
                return Err(ZapcodeError::AllocationLimitExceeded);
            }
            Value::String(Arc::from(s.replacen(&*search, &replacement, 1).as_str()))
        }
        "replaceAll" => {
            let search = arg_str(args, 0);
            let replacement = arg_str(args, 1);
            // As `replace`, but the amplification is per match: 9 MB of `x`
            // replaced by 100 bytes each is ~900 MB built natively.
            let count = if search.is_empty() {
                s.len().saturating_add(1)
            } else {
                s.matches(&*search).count()
            };
            let result_len = if replacement.len() > search.len() {
                s.len()
                    .saturating_add(count.saturating_mul(replacement.len() - search.len()))
            } else {
                s.len()
            };
            if result_len > MAX_STRING_BYTES {
                return Err(ZapcodeError::AllocationLimitExceeded);
            }
            Value::String(Arc::from(s.replace(&*search, &replacement).as_str()))
        }
        "concat" => {
            let mut result_len = s.len();
            for arg in args {
                result_len = result_len.saturating_add(arg.to_js_string().len());
            }
            if result_len > MAX_STRING_BYTES {
                return Err(ZapcodeError::AllocationLimitExceeded);
            }
            let mut result = s.to_string();
            for arg in args {
                result.push_str(&arg.to_js_string());
            }
            Value::String(Arc::from(result.as_str()))
        }
        "at" => {
            let idx = arg_int(args, 0);
            let len = s.len() as i64;
            let normalized = if idx < 0 {
                (len + idx).max(0) as usize
            } else {
                idx as usize
            };
            match s.chars().nth(normalized) {
                Some(c) => Value::String(Arc::from(c.to_string().as_str())),
                None => Value::Undefined,
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(result))
}

// ── Array methods ────────────────────────────────────────────────────

fn call_array_method(arr: &[Value], method: &str, args: &[Value]) -> Result<Option<Value>> {
    let result = match method {
        "length" => Value::Int(arr.len() as i64),
        "indexOf" => {
            let search = args.first().unwrap_or(&Value::Undefined);
            let pos = arr.iter().position(|v| v.strict_eq(search));
            Value::Int(pos.map(|p| p as i64).unwrap_or(-1))
        }
        "lastIndexOf" => {
            let search = args.first().unwrap_or(&Value::Undefined);
            let pos = arr.iter().rposition(|v| v.strict_eq(search));
            Value::Int(pos.map(|p| p as i64).unwrap_or(-1))
        }
        "includes" => {
            let search = args.first().unwrap_or(&Value::Undefined);
            Value::Bool(arr.iter().any(|v| v.strict_eq(search)))
        }
        // (subnet patch) As arrays rather than iterators: what `for … of`
        // and spreading take.
        "entries" => Value::array(
            arr.iter()
                .enumerate()
                .map(|(i, v)| Value::array(vec![Value::Int(i as i64), v.clone()]))
                .collect(),
        ),
        "keys" => Value::array((0..arr.len()).map(|i| Value::Int(i as i64)).collect()),
        // (subnet patch) `Array.prototype.toString` is `join()`.
        "toString" => return call_array_method(arr, "join", &[]),
        "values" => Value::array(arr.to_vec()),
        "join" => {
            let sep = if args.is_empty() {
                ",".to_string()
            } else {
                arg_str(args, 0)
            };
            // (subnet patch) null and undefined elements join as "".
            let joined: Vec<String> = arr
                .iter()
                .map(|v| match v {
                    Value::Null | Value::Undefined => String::new(),
                    v => v.to_js_string(),
                })
                .collect();
            // The join itself is one big native allocation: cap it first.
            let total: usize = joined
                .iter()
                .map(|p| p.len())
                .fold(0, usize::saturating_add)
                .saturating_add(sep.len().saturating_mul(joined.len().saturating_sub(1)));
            if total > MAX_STRING_BYTES {
                return Err(ZapcodeError::AllocationLimitExceeded);
            }
            Value::String(Arc::from(joined.join(&sep).as_str()))
        }
        "slice" => {
            let len = arr.len() as i64;
            let start = normalize_index(arg_int(args, 0), len);
            let end = if args.len() > 1 {
                normalize_index(arg_int(args, 1), len)
            } else {
                len as usize
            };
            if start >= end {
                Value::array(Vec::new())
            } else {
                Value::array(arr[start..end.min(arr.len())].to_vec())
            }
        }
        "concat" => {
            let mut result = arr.to_vec();
            for arg in args {
                match arg {
                    Value::Array(other) => result.extend(other.to_vec()),
                    other => result.push(other.clone()),
                }
            }
            Value::array(result)
        }
        "reverse" => {
            let mut result = arr.to_vec();
            result.reverse();
            Value::array(result)
        }
        "flat" => {
            let mut result = Vec::new();
            for item in arr {
                match item {
                    Value::Array(inner) => result.extend(inner.to_vec()),
                    other => result.push(other.clone()),
                }
            }
            Value::array(result)
        }
        "at" => {
            let idx = arg_int(args, 0);
            let len = arr.len() as i64;
            let normalized = if idx < 0 {
                (len + idx).max(0) as usize
            } else {
                idx as usize
            };
            arr.get(normalized).cloned().unwrap_or(Value::Undefined)
        }
        "fill" => {
            let fill_val = args.first().unwrap_or(&Value::Undefined);
            let len = arr.len();
            let start = if args.len() > 1 {
                normalize_index(arg_int(args, 1), len as i64)
            } else {
                0
            };
            let end = if args.len() > 2 {
                normalize_index(arg_int(args, 2), len as i64)
            } else {
                len
            };
            let mut result = arr.to_vec();
            for item in result.iter_mut().take(end.min(len)).skip(start) {
                *item = fill_val.clone();
            }
            Value::array(result)
        }
        "push" => {
            let new_len = (arr.len() + args.len()) as i64;
            Value::Int(new_len)
        }
        "pop" => arr.last().cloned().unwrap_or(Value::Undefined),
        "shift" => arr.first().cloned().unwrap_or(Value::Undefined),
        "unshift" => {
            let new_len = (arr.len() + args.len()) as i64;
            Value::Int(new_len)
        }
        "splice" => {
            let len = arr.len() as i64;
            let raw_start = if args.is_empty() { 0 } else { arg_int(args, 0) };
            let start = if raw_start < 0 {
                (len + raw_start).max(0) as usize
            } else {
                (raw_start as usize).min(arr.len())
            };
            let delete_count = if args.len() > 1 {
                (arg_int(args, 1).max(0) as usize).min(arr.len() - start)
            } else {
                arr.len() - start
            };
            let deleted: Vec<Value> = arr[start..start + delete_count].to_vec();
            Value::array(deleted)
        }
        "every" | "some" | "map" | "filter" | "reduce" | "forEach" | "find" | "findIndex"
        | "sort" | "flatMap" => {
            // These require function callbacks — handled in VM dispatch
            return Ok(None);
        }
        _ => return Ok(None),
    };
    Ok(Some(result))
}

/// Dispatch a global builtin function call (parseInt, isNaN, Number, …).
/// Returns `None` only for an unrecognized name (the compiler shouldn't emit one).
pub fn call_global_function(name: &str, args: &[Value]) -> Option<Value> {
    let value = match name {
        "parseInt" => parse_int(args),
        "parseFloat" => parse_float(args),
        "isNaN" => Value::Bool(arg_num(args, 0).is_nan()),
        "isFinite" => Value::Bool(arg_num(args, 0).is_finite()),
        "String" => match args.first() {
            Some(v) => Value::String(Arc::from(v.to_js_string().as_str())),
            None => Value::String(Arc::from("")),
        },
        "Number" => match args.first() {
            Some(v) => narrow_number(v.to_number()),
            None => Value::Int(0),
        },
        "Boolean" => Value::Bool(args.first().map(|v| v.is_truthy()).unwrap_or(false)),
        _ => return None,
    };
    Some(value)
}

/// (subnet patch) `Number.x`.
pub(crate) fn number_static(name: &str) -> Value {
    match name {
        "MAX_SAFE_INTEGER" => Value::Int(9007199254740991),
        "MIN_SAFE_INTEGER" => Value::Int(-9007199254740991),
        "EPSILON" => Value::Float(f64::EPSILON),
        "MAX_VALUE" => Value::Float(f64::MAX),
        "MIN_VALUE" => Value::Float(5e-324),
        "POSITIVE_INFINITY" => Value::Float(f64::INFINITY),
        "NEGATIVE_INFINITY" => Value::Float(f64::NEG_INFINITY),
        "NaN" => Value::Float(f64::NAN),
        "isInteger" | "isSafeInteger" | "isFinite" | "isNaN" | "parseInt" | "parseFloat" => {
            Value::BuiltinMethod { object_name: Arc::from("__number__"), method_name: Arc::from(name) }
        }
        _ => Value::Undefined,
    }
}

/// (subnet patch) `Number.isInteger(v)` and the like: no conversion.
pub(crate) fn call_number_static(name: &str, args: &[Value]) -> Option<Value> {
    let n = match args.first() {
        Some(Value::Int(i)) => Some(*i as f64),
        Some(Value::Float(f)) => Some(*f),
        _ => None,
    };
    Some(match name {
        "isInteger" => Value::Bool(n.is_some_and(|n| n.is_finite() && n.fract() == 0.0)),
        "isSafeInteger" => Value::Bool(n.is_some_and(|n| n.is_finite() && n.fract() == 0.0 && n.abs() <= 9007199254740991.0)),
        "isFinite" => Value::Bool(n.is_some_and(f64::is_finite)),
        "isNaN" => Value::Bool(n.is_some_and(f64::is_nan)),
        "parseInt" | "parseFloat" => return call_global_function(name, args),
        _ => return None,
    })
}

/// Represent a finite integral number as `Int` (nicer `===`), else `Float`.
fn narrow_number(n: f64) -> Value {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < i64::MAX as f64 {
        Value::Int(n as i64)
    } else {
        Value::Float(n)
    }
}

fn parse_int(args: &[Value]) -> Value {
    let s = args.first().map(|v| v.to_js_string()).unwrap_or_default();
    let chars: Vec<char> = s.trim_start().chars().collect();
    let mut i = 0;
    let mut sign = 1.0;
    if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
        if chars[i] == '-' {
            sign = -1.0;
        }
        i += 1;
    }

    let radix_arg = args.get(1).map(|v| v.to_number()).unwrap_or(f64::NAN);
    let mut radix: i64 = if radix_arg.is_nan() || radix_arg == 0.0 {
        0
    } else {
        radix_arg as i64
    };
    if radix != 0 && !(2..=36).contains(&radix) {
        return Value::Float(f64::NAN);
    }
    if (radix == 0 || radix == 16)
        && i + 1 < chars.len()
        && chars[i] == '0'
        && (chars[i + 1] == 'x' || chars[i + 1] == 'X')
    {
        i += 2;
        radix = 16;
    }
    if radix == 0 {
        radix = 10;
    }

    let mut value = 0.0;
    let mut any = false;
    while i < chars.len() {
        match chars[i].to_digit(36) {
            Some(d) if (d as i64) < radix => {
                value = value * radix as f64 + d as f64;
                any = true;
                i += 1;
            }
            _ => break,
        }
    }
    if !any {
        return Value::Float(f64::NAN);
    }
    narrow_number(sign * value)
}

fn parse_float(args: &[Value]) -> Value {
    let s = args.first().map(|v| v.to_js_string()).unwrap_or_default();
    let s = s.trim_start();
    if s.starts_with("Infinity") || s.starts_with("+Infinity") {
        return Value::Float(f64::INFINITY);
    }
    if s.starts_with("-Infinity") {
        return Value::Float(f64::NEG_INFINITY);
    }
    let b = s.as_bytes();
    let n = b.len();
    let mut i = 0;
    if i < n && (b[i] == b'+' || b[i] == b'-') {
        i += 1;
    }
    let mut saw_digit = false;
    while i < n && b[i].is_ascii_digit() {
        i += 1;
        saw_digit = true;
    }
    if i < n && b[i] == b'.' {
        i += 1;
        while i < n && b[i].is_ascii_digit() {
            i += 1;
            saw_digit = true;
        }
    }
    if saw_digit && i < n && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < n && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        if j < n && b[j].is_ascii_digit() {
            while j < n && b[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    if !saw_digit {
        return Value::Float(f64::NAN);
    }
    s[..i]
        .parse::<f64>()
        .map(Value::Float)
        .unwrap_or(Value::Float(f64::NAN))
}

/// True for array methods that mutate the receiver in place. These are dispatched
/// through [`call_array_mutator`] on the array itself.
pub(crate) fn is_mutating_array_method(method: &str) -> bool {
    matches!(
        method,
        "push" | "pop" | "shift" | "unshift" | "splice" | "reverse" | "fill"
    )
}

/// What an in-place array method returns.
pub(crate) enum MutatorResult {
    Value(Value),
    /// The array itself (`reverse`, `fill`).
    This,
}

/// Apply an in-place array mutation, returning the method's JS result value.
/// (subnet patch) `arr` is the array itself (borrowed), not a copy.
pub(crate) fn call_array_mutator(
    arr: &mut Vec<Value>,
    method: &str,
    args: &[Value],
) -> Option<MutatorResult> {
    let result = match method {
        "push" => {
            arr.extend(args.iter().cloned());
            Value::Int(arr.len() as i64)
        }
        "pop" => arr.pop().unwrap_or(Value::Undefined),
        "shift" => {
            if arr.is_empty() {
                Value::Undefined
            } else {
                arr.remove(0)
            }
        }
        "unshift" => {
            for (i, a) in args.iter().enumerate() {
                arr.insert(i, a.clone());
            }
            Value::Int(arr.len() as i64)
        }
        "reverse" => {
            arr.reverse();
            return Some(MutatorResult::This);
        }
        "fill" => {
            let len = arr.len();
            let fill_val = args.first().cloned().unwrap_or(Value::Undefined);
            let start = if args.len() > 1 {
                normalize_index(arg_int(args, 1), len as i64)
            } else {
                0
            };
            let end = if args.len() > 2 {
                normalize_index(arg_int(args, 2), len as i64)
            } else {
                len
            };
            for item in arr.iter_mut().take(end.min(len)).skip(start) {
                *item = fill_val.clone();
            }
            return Some(MutatorResult::This);
        }
        "splice" => {
            let len = arr.len() as i64;
            let raw_start = if args.is_empty() { 0 } else { arg_int(args, 0) };
            let start = if raw_start < 0 {
                (len + raw_start).max(0) as usize
            } else {
                (raw_start as usize).min(arr.len())
            };
            let delete_count = if args.len() > 1 {
                (arg_int(args, 1).max(0) as usize).min(arr.len() - start)
            } else {
                arr.len() - start
            };
            let inserts = args.iter().skip(2).cloned();
            let deleted: Vec<Value> = arr.splice(start..start + delete_count, inserts).collect();
            Value::array(deleted)
        }
        _ => return None,
    };
    Some(MutatorResult::Value(result))
}

// ── Object static methods ────────────────────────────────────────────

fn call_object_method(method: &str, args: &[Value]) -> Result<Option<Value>> {
    match method {
        "keys" => {
            let obj = args.first().unwrap_or(&Value::Undefined);
            match obj {
                // (subnet patch) An array's indices.
                Value::Array(a) => Ok(Some(Value::array((0..a.len()).map(|i| Value::String(Arc::from(i.to_string().as_str()))).collect()))),
                Value::Object(map) => {
                    let keys: Vec<Value> = map.borrow().enumerable().map(|(k, _)| Value::String(k.clone())).collect();
                    Ok(Some(Value::array(keys)))
                }
                _ => Ok(Some(Value::array(Vec::new()))),
            }
        }
        // (0023) Its own symbol keys.
        "getOwnPropertySymbols" => Ok(Some(Value::array(match args.first() {
            Some(Value::Object(map)) => map.borrow().symbol_entries().into_iter().map(|(k, _)| Value::Symbol(k)).collect(),
            _ => Vec::new(),
        }))),
        // (subnet patch) `values`, `entries` and `assign` are the VM's: they
        // run getters.
        // (subnet patch) From an iterable of `[key, value]` pairs (an array
        // of them, or a Map).
        "fromEntries" => {
            let items = args.first().and_then(Value::iterable_items).ok_or_else(|| {
                ZapcodeError::TypeError("Object.fromEntries needs an iterable of [key, value] pairs".to_string())
            })?;
            let mut map = IndexMap::new();
            for item in items {
                let (k, v) = match &item {
                    Value::Array(pair) => (pair.get(0).unwrap_or(Value::Undefined), pair.get(1).unwrap_or(Value::Undefined)),
                    other => {
                        return Err(ZapcodeError::TypeError(format!(
                            "Iterator value {} is not an entry object",
                            other.to_js_string()
                        )))
                    }
                };
                let key: Arc<str> = match k {
                    Value::String(s) => s,
                    other => Arc::from(other.to_js_string().as_str()),
                };
                map.insert(key, v);
            }
            Ok(Some(Value::object(map)))
        }
        // (subnet patch) Prototypes.
        "create" => {
            let proto = args.first().cloned().unwrap_or(Value::Undefined);
            if !matches!(proto, Value::Object(_) | Value::Null) {
                return Err(ZapcodeError::TypeError(format!(
                    "Object prototype may only be an Object or null: {}",
                    proto.to_js_string()
                )));
            }
            let obj = ObjectRef::from(IndexMap::new());
            set_proto(&obj, &proto)?;
            if let Some(Value::Object(props)) = args.get(1) {
                define_properties(&obj, props);
            }
            Ok(Some(Value::Object(obj)))
        }
        "getPrototypeOf" => Ok(Some(proto_value(args.first().unwrap_or(&Value::Undefined)))),
        "setPrototypeOf" => {
            let target = args.first().cloned().unwrap_or(Value::Undefined);
            let proto = args.get(1).cloned().unwrap_or(Value::Undefined);
            if !matches!(proto, Value::Object(_) | Value::Null) {
                return Err(ZapcodeError::TypeError(format!(
                    "Object prototype may only be an Object or null: {}",
                    proto.to_js_string()
                )));
            }
            if let Value::Object(o) = &target {
                set_proto(o, &proto)?;
            }
            Ok(Some(target))
        }
        "freeze" | "seal" => {
            // No-op in sandbox — return object as-is
            Ok(args.first().cloned())
        }
        _ => Ok(None),
    }
}

/// (subnet patch) Make `proto` (an object, or `null` for none) `obj`'s
/// prototype; anything else is ignored, as `o.__proto__ = 5` is. A cycle is
/// a TypeError, as in JavaScript, and so (here) is a chain longer than
/// `MAX_VALUE_DEPTH`, the length lookups follow.
pub(crate) fn set_proto(obj: &ObjectRef, proto: &Value) -> Result<()> {
    let new = match proto {
        Value::Object(p) => Some(p.clone()),
        Value::Null => None,
        _ => return Ok(()),
    };
    if obj.builtin_identity().is_some() {
        return Err(ZapcodeError::TypeError("a built-in object's prototype cannot be changed".to_string()));
    }
    if let Some(p) = &new {
        let mut cur = Some(p.clone());
        let mut steps = 0;
        while let Some(c) = cur {
            if c.ptr_eq(obj) {
                return Err(ZapcodeError::TypeError("Cyclic __proto__ value".to_string()));
            }
            steps += 1;
            if steps > MAX_VALUE_DEPTH {
                return Err(ZapcodeError::TypeError(format!("prototype chain longer than {MAX_VALUE_DEPTH}")));
            }
            cur = match c.proto() {
                Some(Value::Object(n)) => Some(n),
                _ => None,
            };
        }
    }
    // (subnet patch) Held as `None` for the default (`Object.prototype`),
    // `Some(null)` for none.
    obj.borrow_mut().proto = match new {
        Some(p) if p.borrow().builtin_proto() == Some("Object.prototype") => None,
        Some(p) => Some(Value::Object(p)),
        None => Some(Value::Null),
    };
    Ok(())
}

/// (subnet patch) `Object.create`'s second argument: each own enumerable
/// property a descriptor (`value`, or `get`/`set`; `enumerable` defaults to
/// false; `writable` and `configurable` are not kept).
fn define_properties(obj: &ObjectRef, props: &ObjectRef) {
    let descriptors: Vec<(Arc<str>, Value)> = props.borrow().enumerable().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (k, d) in descriptors {
        let Value::Object(d) = d else { continue };
        let (get, set, value, enumerable) = (d.get("get"), d.get("set"), d.get("value"), d.get("enumerable"));
        let mut o = obj.borrow_mut();
        match (get, set) {
            (None, None) => {
                o.insert(k.clone(), value.unwrap_or(Value::Undefined));
            }
            (get, set) => {
                if let Some(g) = get {
                    o.define_accessor(k.clone(), g, false);
                }
                if let Some(s) = set {
                    o.define_accessor(k.clone(), s, true);
                }
            }
        }
        if !enumerable.is_some_and(|e| e.is_truthy()) {
            o.hide(k);
        }
    }
}

fn call_array_static_method(
    method: &str,
    args: &[Value],
    tracker: &ResourceTracker,
    limits: &ResourceLimits,
) -> Result<Option<Value>> {
    match method {
        "isArray" => {
            let val = args.first().unwrap_or(&Value::Undefined);
            Ok(Some(Value::Bool(matches!(val, Value::Array(_)))))
        }
        "from" => {
            let val = args.first().unwrap_or(&Value::Undefined);
            match val {
                Value::Array(arr) => Ok(Some(Value::array(arr.to_vec()))),
                // (subnet patch) A Set's values, a Map's [key, value] pairs.
                Value::Map(m) => Ok(Some(Value::array(m.borrow().items()))),
                // (subnet patch) What an iterator has left.
                Value::Object(o) if o.borrow().is_iterator() => Ok(Some(Value::array(val.iterable_items().unwrap_or_default()))),
                // (subnet patch) An array-like: `Array.from({ length: n }, f)`.
                Value::Object(o) if matches!(o.get("length"), Some(Value::Int(_) | Value::Float(_))) => {
                    let n = o.get("length").map(|v| v.to_number()).unwrap_or(0.0);
                    let n = if n.is_finite() && n > 0.0 { n as usize } else { 0 };
                    tracker.check_alloc_request(n.saturating_mul(std::mem::size_of::<Value>()), limits)?;
                    let items = (0..n).map(|i| o.get(i.to_string().as_str()).unwrap_or(Value::Undefined)).collect();
                    Ok(Some(Value::array(items)))
                }
                Value::String(s) => {
                    // As `split`: size the element Vec before building it.
                    let chars = s.chars().count();
                    let estimate = chars
                        .saturating_mul(2 * std::mem::size_of::<Value>())
                        .saturating_add(s.len());
                    tracker.check_alloc_request(estimate, limits)?;
                    let chars: Vec<Value> = s
                        .chars()
                        .map(|c| Value::String(Arc::from(c.to_string().as_str())))
                        .collect();
                    Ok(Some(Value::array(chars)))
                }
                _ => Ok(Some(Value::array(Vec::new()))),
            }
        }
        "of" => Ok(Some(Value::array(args.to_vec()))),
        _ => Ok(None),
    }
}

// ── Promise ──────────────────────────────────────────────────────────

fn call_promise_method(method: &str, args: &[Value]) -> Result<Option<Value>> {
    match method {
        "resolve" => {
            let val = args.first().cloned().unwrap_or(Value::Undefined);
            // If the value is already a promise, return it as-is
            if is_promise(&val) {
                return Ok(Some(val));
            }
            let mut obj = IndexMap::new();
            obj.insert(Arc::from("status"), Value::String(Arc::from("resolved")));
            obj.insert(Arc::from("value"), val);
            Ok(Some(promise(obj)))
        }
        "reject" => {
            let reason = args.first().cloned().unwrap_or(Value::Undefined);
            let mut obj = IndexMap::new();
            obj.insert(Arc::from("status"), Value::String(Arc::from("rejected")));
            obj.insert(Arc::from("reason"), reason);
            Ok(Some(promise(obj)))
        }
        "all" => {
            // Basic Promise.all: takes an array of resolved promises and returns
            // a resolved promise with an array of their values.
            let arr = match args.first() {
                Some(Value::Array(arr)) => arr.to_vec(),
                _ => Vec::new(),
            };
            let mut results = Vec::with_capacity(arr.len());
            for item in &arr {
                if is_promise(item) {
                    if let Value::Object(map) = item {
                        if let Some(Value::String(status)) = map.get("status") {
                            if status.as_ref() == "rejected" {
                                // Promise.all rejects with the first rejection reason
                                return Ok(Some(item.clone()));
                            }
                        }
                        results.push(map.get("value").unwrap_or(Value::Undefined));
                    }
                } else {
                    results.push(item.clone());
                }
            }
            let mut obj = IndexMap::new();
            obj.insert(Arc::from("status"), Value::String(Arc::from("resolved")));
            obj.insert(Arc::from("value"), Value::array(results));
            Ok(Some(promise(obj)))
        }
        _ => Ok(None),
    }
}

/// (subnet patch) A promise the VM made: marked as one outside its
/// properties (so no data can pass for one), which are not enumerable.
fn promise(props: IndexMap<Arc<str>, Value>) -> Value {
    let mut data = ObjectData::with_kind(props, ObjectKind::Promise);
    for k in ["status", "value", "reason", "vmerror"] {
        data.hide(Arc::from(k));
    }
    Value::Object(ObjectRef::new(data))
}

/// (subnet patch) Where a promise the VM made is.
pub(crate) enum PromiseState {
    /// Made by `new Promise(…)`, its `resolve`/`reject` not called (yet).
    Pending,
    Resolved(Value),
    /// Its reason, and whether that is an error the VM raised (a
    /// `TypeError` of its own, say: raised again as that error).
    Rejected(Value, bool),
}

/// (subnet patch) The state of `v`, if it is a promise the VM made.
pub(crate) fn promise_state(v: &Value) -> Option<PromiseState> {
    if !is_promise(v) {
        return None;
    }
    let Value::Object(o) = v else { return None };
    let o = o.borrow();
    Some(match o.get("status") {
        Some(Value::String(s)) if s.as_ref() == "resolved" => PromiseState::Resolved(o.get("value").cloned().unwrap_or_default()),
        Some(Value::String(s)) if s.as_ref() == "rejected" => {
            PromiseState::Rejected(o.get("reason").cloned().unwrap_or_default(), o.get("vmerror").is_some_and(Value::is_truthy))
        }
        _ => PromiseState::Pending,
    })
}

/// (subnet patch) A new rejected promise (`vm_error`: its reason is an
/// error the VM raised).
pub(crate) fn rejected_promise(reason: Value, vm_error: bool) -> Value {
    let mut obj = IndexMap::new();
    obj.insert(Arc::from("status"), Value::String(Arc::from("rejected")));
    obj.insert(Arc::from("reason"), reason);
    if vm_error {
        obj.insert(Arc::from("vmerror"), Value::Bool(true));
    }
    promise(obj)
}

/// (subnet patch) A new promise, pending (`new Promise(…)`, before its
/// executor settles it).
pub(crate) fn pending_promise() -> Value {
    let mut obj = IndexMap::new();
    obj.insert(Arc::from("status"), Value::String(Arc::from("pending")));
    promise(obj)
}

/// (subnet patch) Settle the pending promise `p`: resolved with `value`,
/// or rejected with `reason`.
pub(crate) fn settle_promise(p: &Value, outcome: PromiseState) {
    let Value::Object(o) = p else { return };
    let mut o = o.borrow_mut();
    let (status, key, v, vm_error) = match outcome {
        PromiseState::Resolved(v) => ("resolved", "value", v, false),
        PromiseState::Rejected(r, vm) => ("rejected", "reason", r, vm),
        PromiseState::Pending => return,
    };
    o.insert(Arc::from("status"), Value::String(Arc::from(status)));
    o.insert(Arc::from(key), v);
    o.hide(Arc::from(key));
    if vm_error {
        o.insert(Arc::from("vmerror"), Value::Bool(true));
        o.hide(Arc::from("vmerror"));
    }
}

/// Check if a value is a promise object (subnet patch: one the VM made).
pub fn is_promise(val: &Value) -> bool {
    match val {
        Value::Object(map) => matches!(map.borrow().kind(), ObjectKind::Promise),
        _ => false,
    }
}

/// Create a resolved promise wrapping the given value.
pub fn make_resolved_promise(val: Value) -> Value {
    // If the value is already a promise, return it as-is (thenable unwrapping)
    if is_promise(&val) {
        return val;
    }
    let mut obj = IndexMap::new();
    obj.insert(Arc::from("status"), Value::String(Arc::from("resolved")));
    obj.insert(Arc::from("value"), val);
    promise(obj)
}

// ── Helpers ──────────────────────────────────────────────────────────

fn arg_num(args: &[Value], idx: usize) -> f64 {
    args.get(idx).map(|v| v.to_number()).unwrap_or(f64::NAN)
}

fn arg_int(args: &[Value], idx: usize) -> i64 {
    args.get(idx)
        .map(|v| match v {
            Value::Int(n) => *n,
            other => other.to_number() as i64,
        })
        .unwrap_or(0)
}

fn arg_str(args: &[Value], idx: usize) -> String {
    args.get(idx).map(|v| v.to_js_string()).unwrap_or_default()
}

fn normalize_index(idx: i64, len: i64) -> usize {
    if idx < 0 {
        (len + idx).max(0) as usize
    } else {
        idx as usize
    }
}
