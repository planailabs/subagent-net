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
    for name in GLOBAL_FUNCTIONS.iter().chain(&["__format", "__formatWith", "__inspect", "__hostView", "__dateLocale", "queueMicrotask", "structuredClone"]).chain(super::timers::FUNCTIONS.iter()) {
        globals.insert(name.to_string(), Value::BuiltinMethod { object_name: Arc::from("__global__"), method_name: Arc::from(*name) });
    }
    // (subnet patch) The built-in error classes.
    for name in ERRORS {
        globals.insert(name.to_string(), error_class(name));
    }

    // (0025) The newer constructors and namespaces.
    for name in EXT_GLOBALS {
        globals.insert(name.to_string(), builtin(name, IndexMap::new()));
    }
    // (0027) `Iterator` (`Iterator.from`, `Iterator.prototype`).
    globals.insert("Iterator".to_string(), builtin("Iterator", IndexMap::new()));
    // (0027) On the run's logged clock and randomness.
    for name in ["performance", "crypto"] {
        let v = builtin(name, IndexMap::new());
        if let Value::Object(o) = &v {
            // (0034) `crypto`'s is its prototype's (`Crypto.prototype`'s).
            if name != "crypto" {
                o.borrow_mut().set_symbol(Arc::from(crate::value::TO_STRING_TAG), Value::String(Arc::from("Performance")));
                o.borrow_mut().hide_symbol(Arc::from(crate::value::TO_STRING_TAG));
            }
        }
        globals.insert(name.to_string(), v);
    }
    // (0026) node's other name for it.
    // (0029) The same object (its inspection's `global: [Circular *1]`).
    let g = globals.get("globalThis").cloned().unwrap_or_else(|| builtin("globalThis", IndexMap::new()));
    globals.insert("global".to_string(), g);
    let intl: IndexMap<Arc<str>, Value> = ["NumberFormat", "DateTimeFormat", "PluralRules", "RelativeTimeFormat", "ListFormat", "Collator", "DisplayNames", "Segmenter", "Locale"]
        .iter()
        .map(|n| (Arc::from(*n), builtin(&format!("Intl.{n}"), IndexMap::new())))
        .collect();
    let intl = builtin("Intl", intl);
    if let Value::Object(o) = &intl {
        let keys: Vec<Arc<str>> = o.borrow().keys().cloned().collect();
        let mut d = o.borrow_mut();
        for k in keys {
            d.hide(k);
        }
        d.set_symbol(Arc::from(crate::value::TO_STRING_TAG), Value::String(Arc::from("Intl")));
        d.hide_symbol(Arc::from(crate::value::TO_STRING_TAG));
    }
    globals.insert("Intl".to_string(), intl);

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
        // (0034) V8's (the nearest double; `1 / SQRT_2` is one below it).
        Value::Float(std::f64::consts::FRAC_1_SQRT_2),
    );
    // (0025) Its constants are not enumerable.
    let math = builtin("Math", math);
    if let Value::Object(o) = &math {
        let keys: Vec<Arc<str>> = o.borrow().keys().cloned().collect();
        let mut d = o.borrow_mut();
        for k in keys {
            d.set_attributes(&k, false, false, false);
            d.hide(k);
        }
    }
    globals.insert("Math".to_string(), math);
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
    // (0034) And node's functions written in JavaScript (`setTimeout`,
    // `setTimeout.prototype.constructor`).
    // (0036) And node's `Timeout` and `Immediate` (its timers' classes).
    if GLOBAL_FUNCTIONS.contains(&name) || matches!(name, "setTimeout" | "setInterval" | "setImmediate" | "clearTimeout" | "clearInterval" | "clearImmediate" | "queueMicrotask" | "structuredClone" | "Timeout" | "Immediate") {
        return Value::BuiltinMethod { object_name: Arc::from("__global__"), method_name: Arc::from(name) };
    }
    builtin_with(name, IndexMap::new())
}

/// (0025) The newer built-in constructors and namespaces (globals).
pub(crate) const EXT_GLOBALS: [&str; 27] = [
    "RegExp", "WeakMap", "WeakSet", "WeakRef", "FinalizationRegistry", "ArrayBuffer", "SharedArrayBuffer", "DataView", "Int8Array", "Uint8Array", "Uint8ClampedArray", "Int16Array", "Uint16Array", "Int32Array",
    "Uint32Array", "Float32Array", "Float64Array", "BigInt64Array", "BigUint64Array", "TextEncoder", "TextDecoder", "URL", "URLSearchParams", "Proxy", "Reflect", "globalThis", "Atomics",
];

/// (subnet patch) The built-in global functions.
pub(crate) const GLOBAL_FUNCTIONS: [&str; 16] = ["parseInt", "parseFloat", "isNaN", "isFinite", "String", "Number", "Boolean", "encodeURIComponent", "encodeURI", "decodeURIComponent", "decodeURI", "BigInt", "escape", "unescape", "atob", "btoa"];

/// (subnet patch) The built-in error classes.
pub(crate) const ERRORS: [&str; 8] = ["Error", "TypeError", "ReferenceError", "SyntaxError", "RangeError", "URIError", "EvalError", "AggregateError"];

/// (subnet patch) A built-in prototype (`Object.prototype`, `Array.prototype`,
/// `Error.prototype`, `TypeError.prototype`, …), made afresh: it is known by
/// its name (`ObjectRef::builtin_identity`), whichever copy it is, so `===`
/// holds between copies, and it cannot be changed. What it has (`hasOwnProperty`,
/// the array methods, an error's `toString`) the VM finds by that name.
/// (0032) The built-in iterators' prototypes (`%ArrayIteratorPrototype%`
/// and its kin), by their tags.
/// (0036) And `Intl.Segmenter`'s (its `Segments`' iterators).
pub(crate) const ITERATOR_PROTOS: [&str; 8] = ["Array Iterator.prototype", "Map Iterator.prototype", "Set Iterator.prototype", "String Iterator.prototype", "RegExp String Iterator.prototype", "URLSearchParams Iterator.prototype", "Segmenter String Iterator.prototype", "Iterator Helper.prototype"];

/// (0036) Where a `Segments` object (`Intl.Segmenter`'s `segment`) keeps
/// its segments: a host's private name.
pub(crate) const SEGMENTS: &str = "\u{2}0\u{2}host\u{2}#segments";

/// (0036) A `Segments` object of these segments (each `{ segment, index,
/// input, … }`): `%SegmentsPrototype%`'s (`containing`, `[Symbol.iterator]`).
pub(crate) fn segments(items: Value) -> Value {
    let mut d = ObjectData::new(IndexMap::new(), Some(builtin_proto("Segments.prototype")));
    d.set_symbol(Arc::from(SEGMENTS), items);
    Value::Object(ObjectRef::new(d))
}

/// (0036) `Iterator.from`'s wrappers' prototype (V8's
/// `%WrapForValidIteratorPrototype%`): their `next` and `return`.
pub(crate) const WRAP_PROTO: &str = "Iterator Wrap.prototype";

/// (0035) The global object's prototype, as node's: an object of its own
/// whose `constructor` is `Object`, inheriting `Object.prototype`.
pub(crate) const GLOBAL_PROTO: &str = "globalThis.prototype";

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
        // (0031) A typed array's prototype inherits `%TypedArray%.prototype`'s.
        (n, _) if n.strip_suffix(".prototype").is_some_and(super::binary::is_typed) => Some(builtin_proto("TypedArray.prototype")),
        // (0032) The iterators' and generators' prototypes, and the
        // generator and async functions'.
        (n, _) if ITERATOR_PROTOS.contains(&n) || n == "Generator.prototype" || n == WRAP_PROTO => Some(builtin_proto("Iterator.prototype")),
        ("AsyncGenerator.prototype", _) => Some(builtin_proto("AsyncIterator.prototype")),
        ("GeneratorFunction.prototype" | "AsyncGeneratorFunction.prototype" | "AsyncFunction.prototype", _) => Some(builtin_proto("Function.prototype")),
        _ => None,
    };
    if error.is_some() {
        data.hide(Arc::from("name"));
        data.hide(Arc::from("message"));
    }
    Value::Object(ObjectRef::new(data))
}

/// (0031) An error of one of node's host functions, as node throws it: of
/// `kind`, with its `code` (an own property; written in its first line too
/// when `header`), its stack with node's own frames `above` the script's.
pub(crate) fn host_error(kind: &str, message: &str, code: Option<&str>, header: bool, above: &[&str]) -> ZapcodeError {
    let e = make_error(kind, message);
    if let Value::Object(o) = &e {
        let mut b = o.borrow_mut();
        if let Some(c) = code {
            b.insert(Arc::from("code"), Value::String(Arc::from(c)));
            if header {
                b.set_symbol(Arc::from(crate::value::NODE_HEADER), Value::String(Arc::from(format!("{kind} [{c}]: {message}").as_str())));
            }
        }
        b.set_symbol(Arc::from(crate::value::NODE_ABOVE), Value::String(Arc::from(above.join("\n").as_str())));
    }
    ZapcodeError::Thrown(e)
}

/// (0031) node's `determineSpecificType`: what a "Received …" names.
pub(crate) fn specific_type(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Undefined => "undefined".to_string(),
        Value::BigInt(_) => format!("type bigint ({}n)", v.to_js_string()),
        Value::Int(_) | Value::Float(_) => format!("type number ({})", if v.to_number() == 0.0 && v.to_number().is_sign_negative() { "-0".to_string() } else { v.to_js_string() }),
        Value::Bool(b) => format!("type boolean ({b})"),
        Value::Symbol(_) => format!("type symbol ({})", v.to_js_string()),
        Value::String(s) => {
            let t = if crate::utf16::len(s) > 28 { format!("{}...", crate::utf16::slice(s, 0, 25)) } else { s.to_string() };
            if t.contains('\'') { format!("type string ({})", serde_json_like(&t)) } else { format!("type string ('{t}')") }
        }
        Value::Function(_) | Value::BuiltinMethod { .. } => format!("function {}", builtin_name(v).map(|n| n.to_string()).unwrap_or_default()),
        _ => format!("an instance of {}", builtin_name(v).map_or_else(|| match v { Value::Array(_) => "Array".to_string(), Value::Map(m) if m.borrow().is_set => "Set".to_string(), Value::Map(_) => "Map".to_string(), _ => "Object".to_string() }, |n| n.to_string())),
    }
}

fn serde_json_like(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// (0031) node's frames above the script's, added to an error object.
pub(crate) fn with_above(e: ZapcodeError, above: &[&str]) -> ZapcodeError {
    if let ZapcodeError::Thrown(Value::Object(o)) = &e {
        o.borrow_mut().set_symbol(Arc::from(crate::value::NODE_ABOVE), Value::String(Arc::from(above.join("\n").as_str())));
    }
    e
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
            fields: None,
            field_keys: Vec::new(),
            span: (0, 0),
        })),
    );
    // Its statics are the parent's (as a class's are). (0029) `Error`'s
    // own: V8's `captureStackTrace` and `stackTraceLimit`, node's
    // `prepareStackTrace`.
    if name == "Error" {
        for k in ["captureStackTrace", "prepareStackTrace"] {
            let shown = if k == "prepareStackTrace" { "ErrorPrepareStackTrace" } else { k };
            data.insert(Arc::from(k), Value::BuiltinMethod { object_name: Arc::from("__errorstatic__"), method_name: Arc::from(shown) });
            data.hide(Arc::from(k));
        }
        data.insert(Arc::from("stackTraceLimit"), Value::Int(10));
    }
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
    // (0025) `new AggregateError(errors, message, options)`: its `errors`.
    let aggregate = matches!(this.lookup_data("name"), Some(Value::String(n)) if n.as_ref() == "AggregateError") && this.borrow().get("name").is_none();
    // (0029) Its `errors` after its `message` and `cause`, as V8 has them.
    let (args, errors) = if aggregate {
        (&args[args.len().min(1)..], Some(args.first().and_then(Value::iterable_items).unwrap_or_default()))
    } else {
        (args, None)
    };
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
    if let Some(errors) = errors {
        o.insert(Arc::from("errors"), Value::array(errors));
        o.hide(Arc::from("errors"));
    }
}

/// (subnet patch) What `Object.getPrototypeOf(v)` and `v.__proto__` give.
pub(crate) fn proto_value(v: &Value) -> Value {
    match v {
        // (subnet patch 0019) A class, a bound function and a built-in
        // constructor inherit from `Function.prototype`.
        // (0031) A typed array constructor's is `%TypedArray%`.
        Value::Object(o) if matches!(o.borrow().kind(), ObjectKind::Builtin(n) if super::binary::is_typed(n)) && matches!(o.proto_of(), Proto::Default) => builtin_constructor("TypedArray"),
        // (0034) The generator and async functions' constructors inherit `Function`.
        Value::Object(o) if matches!(o.borrow().kind(), ObjectKind::Builtin(n) if matches!(n.as_ref(), "AsyncFunction" | "GeneratorFunction" | "AsyncGeneratorFunction")) && matches!(o.proto_of(), Proto::Default) => builtin_constructor("Function"),
        // (0032) A built-in iterator's: its kind's prototype.
        Value::Object(o) if matches!(o.proto_of(), Proto::Default) && o.borrow().is_iterator() && o.borrow().iterator().is_some_and(|it| it.tag_name() != "Object") => {
            builtin_proto(&format!("{}.prototype", o.borrow().iterator().map(|it| it.tag_name()).unwrap_or_default()))
        }
        Value::Object(o) if matches!(o.proto_of(), Proto::Default) && matches!(o.borrow().ext(), Some(crate::value::Ext::Helper(_))) => builtin_proto("Iterator Helper.prototype"),
        // (0036) A built-in kind's instance: its kind's prototype
        // (`Object.getPrototypeOf(new Map()) === Map.prototype`).
        Value::Object(o) if matches!(o.proto_of(), Proto::Default) && kind_proto(o).is_some() => builtin_proto(&kind_proto(o).unwrap_or_default()),
        // (0036) An `Intl` object's: its kind's prototype (`Intl.Collator.prototype`).
        Value::Object(o) if matches!(o.proto_of(), Proto::Default) && matches!(o.borrow().ext(), Some(crate::value::Ext::Intl(_))) => {
            let kind = match o.borrow().ext() {
                Some(crate::value::Ext::Intl(i)) => i.kind_name(),
                _ => "",
            };
            builtin_proto(&format!("Intl.{kind}.prototype"))
        }
        // (0035) The global object's: node's, an object of its own (its
        // `constructor` `Object`) inheriting `Object.prototype`.
        Value::Object(o) if matches!(o.proto_of(), Proto::Default) && o.builtin_identity().as_deref() == Some("globalThis") => builtin_proto(GLOBAL_PROTO),
        // (0035) A class extending a function (`class X extends EventEmitter`): that function.
        Value::Object(o) if matches!(o.proto_of(), Proto::Default) && matches!(o.borrow().class().and_then(|c| c.parent.clone()), Some(Value::Function(_) | Value::BuiltinMethod { .. })) => o.borrow().class().and_then(|c| c.parent.clone()).unwrap_or_default(),
        Value::Object(o) => match o.proto_of() {
            Proto::Default if is_function_object(o) => builtin_proto("Function.prototype"),
            Proto::Default => builtin_proto("Object.prototype"),
            Proto::Null => Value::Null,
            Proto::Object(p) => Value::Object(p),
        },
        // (0026) A subclass's instance: its class's prototype.
        Value::Array(_) | Value::Map(_) if super::subclass::custom_proto(v).is_some() => Value::Object(super::subclass::custom_proto(v).expect("a prototype")),
        Value::Array(_) => builtin_proto("Array.prototype"),
        // (0036) A Set's, a Map's, a WeakSet's, a WeakMap's.
        Value::Map(m) => {
            let m = m.borrow();
            builtin_proto(match (m.weak, m.is_set) {
                (true, true) => "WeakSet.prototype",
                (true, false) => "WeakMap.prototype",
                (false, true) => "Set.prototype",
                (false, false) => "Map.prototype",
            })
        }
        // (0032) A generator: its function's `prototype`.
        Value::Generator(g) => match g.proto() {
            Some(p @ Value::Object(_)) => p.clone(),
            _ => builtin_proto(if g.is_async { "AsyncGenerator.prototype" } else { "Generator.prototype" }),
        },
        Value::BuiltinMethod { .. } => builtin_proto("Function.prototype"),
        // (0033) One set (`Object.setPrototypeOf(f, g)`).
        Value::Function(f) if f.props().is_some_and(|p| p.borrow().symbol(crate::value::FN_PROTO).is_some()) => f.props().and_then(|p| p.borrow().symbol(crate::value::FN_PROTO).cloned()).unwrap_or_default(),
        // (0032) A generator function's, an `async` one's: their own kinds'.
        Value::Function(f) => builtin_proto(match crate::value::function_kind(f.func_id().0) {
            3 => "AsyncGeneratorFunction.prototype",
            2 => "GeneratorFunction.prototype",
            1 => "AsyncFunction.prototype",
            _ => "Function.prototype",
        }),
        Value::Null | Value::Undefined => Value::Null,
        _ => builtin_proto("Object.prototype"),
    }
}

/// (0036) The prototype of a built-in kind's instance, by its name.
pub(crate) fn kind_proto(o: &ObjectRef) -> Option<String> {
    use crate::value::Ext;
    let d = o.borrow();
    Some(match d.kind() {
        ObjectKind::Promise => "Promise.prototype".to_string(),
        _ => match d.ext()? {
            Ext::RegExp(_) => "RegExp.prototype".to_string(),
            Ext::WeakRef(_) => "WeakRef.prototype".to_string(),
            Ext::Registry(_) => "FinalizationRegistry.prototype".to_string(),
            Ext::Buffer(_) if d.symbol(crate::value::SHARED).is_some() => "SharedArrayBuffer.prototype".to_string(),
            Ext::Buffer(_) => "ArrayBuffer.prototype".to_string(),
            Ext::View { kind, .. } => format!("{kind}.prototype"),
            Ext::Encoder => "TextEncoder.prototype".to_string(),
            Ext::Decoder { .. } => "TextDecoder.prototype".to_string(),
            Ext::Url { .. } => "URL.prototype".to_string(),
            Ext::Params { .. } => "URLSearchParams.prototype".to_string(),
            Ext::Timer { kind, .. } if *kind == super::timers::Kind::Immediate => "Immediate.prototype".to_string(),
            Ext::Timer { .. } => "Timeout.prototype".to_string(),
            Ext::Boxed(v) => match v {
                Value::String(_) => "String.prototype",
                Value::Bool(_) => "Boolean.prototype",
                Value::Symbol(_) => "Symbol.prototype",
                Value::BigInt(_) => "BigInt.prototype",
                _ => "Number.prototype",
            }
            .to_string(),
            _ => return None,
        },
    })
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
                (Value::Object(o), Some(Value::Symbol(s))) => if enumerable { o.borrow().is_symbol_enumerable(s) } else { o.borrow().symbol(s).is_some() && !crate::value::is_private_name(s) },
                // (0036) A typed array's elements.
                (v @ Value::Object(_), _) if super::binary::typed_has(v, &key) => true,
                (Value::Object(o), _) => {
                    let o = o.borrow();
                    o.has_own(&key) && (!enumerable || o.is_enumerable(&key))
                }
                (Value::Array(a), _) => a.has_own(&key) && !(enumerable && key == "length"),
                (Value::String(s), _) => (crate::value::is_index_key(&key) && key.parse::<usize>().is_ok_and(|i| i < crate::utf16::len(s))) || (!enumerable && key == "length"),
                // (0032) Its own object's (a symbol key too).
                (Value::Function(f), Some(Value::Symbol(s))) => f.props().is_some_and(|p| { let b = p.borrow(); if enumerable { b.is_symbol_enumerable(s) } else { b.symbol(s).is_some() && !crate::value::is_private_name(s) } }),
                (Value::Function(f), _) => f.props().is_some_and(|p| { let b = p.borrow(); b.has_own(&key) && (!enumerable || b.is_enumerable(&key)) }),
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
            // (0028) `Symbol.toStringTag` over the built-in tag (an error's too).
            Value::Object(o) if o.is_error() && crate::value::to_string_tag(o).is_some() => {
                return Some(Value::String(Arc::from(format!("[object {}]", crate::value::to_string_tag(o).unwrap_or_default()).as_str())));
            }
            Value::Object(o) if o.is_error() => "[object Error]",
            // (0032) A built-in prototype by its own tag (`[object Array Iterator]`,
            // `[object GeneratorFunction]`).
            Value::Object(o) if o.borrow().builtin_proto().is_some_and(|p| super::reflect::has_member(p, "@@toStringTag") == Some(true) && p != "TypedArray.prototype") => {
                let p = o.borrow().builtin_proto().unwrap_or_default().to_string();
                return Some(Value::String(Arc::from(format!("[object {}]", p.trim_end_matches(".prototype")).as_str())));
            }
            Value::Object(o) if is_function_object(o) => "[object Function]",
            // (0035) `Function.prototype` is a function.
            Value::Object(o) if o.builtin_identity().as_deref() == Some("Function.prototype") => "[object Function]",
            // (0034) `crypto` before node's `Crypto.prototype` is its prototype.
            Value::Object(o) if o.builtin_identity().as_deref() == Some("crypto") && o.borrow().proto.is_none() => "[object Crypto]",
            // (0023) The built-ins' tags, and `[Symbol.toStringTag]`.
            Value::Symbol(_) => "[object Symbol]",
            Value::BigInt(_) => "[object BigInt]",
            Value::Map(m) => match (m.borrow().is_set, m.borrow().weak) {
                (true, false) => "[object Set]",
                (false, false) => "[object Map]",
                (true, true) => "[object WeakSet]",
                (false, true) => "[object WeakMap]",
            },
            // (0025) The newer kinds' tags.
            Value::Object(o) if o.borrow().ext().is_some() => {
                let tag = match o.borrow().ext() {
                    Some(crate::value::Ext::RegExp(_)) => "RegExp".to_string(),
                    Some(crate::value::Ext::View { kind, .. }) => kind.to_string(),
                    Some(crate::value::Ext::Buffer(_)) if o.borrow().symbol(crate::value::SHARED).is_some() => "SharedArrayBuffer".to_string(),
                    Some(crate::value::Ext::Buffer(_)) => "ArrayBuffer".to_string(),
                    Some(crate::value::Ext::Url { .. }) => "URL".to_string(),
                    Some(crate::value::Ext::Params { .. }) => "URLSearchParams".to_string(),
                    Some(crate::value::Ext::WeakRef(_)) => "WeakRef".to_string(),
                    Some(crate::value::Ext::Registry(_)) => "FinalizationRegistry".to_string(),
                    Some(crate::value::Ext::Encoder) => "TextEncoder".to_string(),
                    Some(crate::value::Ext::Arguments) => "Arguments".to_string(),
                    Some(crate::value::Ext::Decoder { .. }) => "TextDecoder".to_string(),
                    Some(crate::value::Ext::Intl(x)) => format!("Intl.{}", x.kind_name()),
                    Some(crate::value::Ext::Helper(h)) => if h.op == crate::value::HelperOp::Wrap { "Iterator" } else { "Iterator Helper" }.to_string(),
                    Some(crate::value::Ext::Boxed(v)) => match v {
                        Value::String(_) => "String",
                        Value::Bool(_) => "Boolean",
                        Value::BigInt(_) => "BigInt",
                        Value::Symbol(_) => "Symbol",
                        _ => "Number",
                    }
                    .to_string(),
                    _ => "Object".to_string(),
                };
                return Some(Value::String(Arc::from(format!("[object {tag}]").as_str())));
            }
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
        // (0025) Holes kept where a method keeps or skips them, else read
        // as `undefined`.
        Value::Array(arr) if matches!(method, "slice" | "concat" | "flat" | "indexOf" | "lastIndexOf" | "join" | "toString") => call_array_method(&arr.raw_vec(), method, args),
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
    // (0025) A BigInt is no number.
    if args.iter().any(|a| matches!(a, Value::BigInt(_))) {
        return Err(ZapcodeError::TypeError("Cannot convert a BigInt value to a number".to_string()));
    }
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
        // (0024) A half rounds up (to +∞): `Math.round(-2.5)` is `-2`.
        "round" => {
            let n = arg_num(args, 0);
            let f = n.floor();
            let r = if n - f >= 0.5 { f + 1.0 } else { f };
            Value::Float(if r == 0.0 && n.is_sign_negative() { -0.0 } else { r })
        }
        // (0024) The rest of `Math`'s functions.
        "hypot" => Value::Float(args.iter().map(|a| a.to_number()).fold(0.0f64, |acc, x| acc.hypot(x))),
        "log1p" => Value::Float(arg_num(args, 0).ln_1p()),
        "expm1" => Value::Float(arg_num(args, 0).exp_m1()),
        "sinh" => Value::Float(arg_num(args, 0).sinh()),
        "cosh" => Value::Float(arg_num(args, 0).cosh()),
        "tanh" => Value::Float(arg_num(args, 0).tanh()),
        "asinh" => Value::Float(arg_num(args, 0).asinh()),
        "acosh" => Value::Float(arg_num(args, 0).acosh()),
        "atanh" => Value::Float(arg_num(args, 0).atanh()),
        "fround" => Value::Float(arg_num(args, 0) as f32 as f64),
        "clz32" => Value::Int(i64::from((arg_num(args, 0) as i64 as u32).leading_zeros())),
        "imul" => Value::Int(i64::from((arg_num(args, 0) as i64 as i32).wrapping_mul(arg_num(args, 1) as i64 as i32))),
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
        // (0025) `NaN` if any is; `-0` below `0`.
        "max" | "min" => {
            let max = method == "max";
            let mut best = if max { f64::NEG_INFINITY } else { f64::INFINITY };
            for a in args {
                let n = a.to_number();
                if n.is_nan() || best.is_nan() {
                    best = f64::NAN;
                    continue;
                }
                let better = if max { n > best || (n == 0.0 && best == 0.0 && best.is_sign_negative() && !n.is_sign_negative()) } else { n < best || (n == 0.0 && best == 0.0 && n.is_sign_negative()) };
                if better {
                    best = n;
                }
            }
            Value::Float(best)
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
        // (0024) Its argument as a string (`JSON.parse(5)` is 5).
        "parse" => {
            let s = match args.first() {
                Some(Value::String(s)) => s.to_string(),
                Some(v) => v.to_js_string(),
                None => "undefined".to_string(),
            };
            let val = json_to_value(&s)?;
            Ok(Some(val))
        }
        _ => Ok(None),
    }
}

/// (0027) A built-in global object by name (`String` as a class's parent).
pub(crate) fn builtin_object(name: &str) -> Value {
    builtin_with(name, IndexMap::new())
}

/// (0027) The kind of wrapper a primitive has (`String`, `Number`, …).
pub(crate) fn boxed_kind(v: &Value) -> &'static str {
    match v {
        Value::String(_) => "String",
        Value::Bool(_) => "Boolean",
        Value::BigInt(_) => "BigInt",
        Value::Symbol(_) => "Symbol",
        _ => "Number",
    }
}

/// (0027) A wrapper object of the primitive `v` (`new String(s)`,
/// `Object(1)`), with this prototype (a subclass's) if any.
pub(crate) fn boxed(v: Value, proto: Option<Value>) -> Value {
    // (0028) A string's wrapper owns its characters (enumerable, read-only,
    // fixed) and `length` (hidden too), as JavaScript's String exotic object.
    let mut props = IndexMap::new();
    if let Value::String(t) = &v {
        let n = crate::utf16::len(t);
        for i in 0..n {
            props.insert(Arc::from(i.to_string().as_str()), Value::String(Arc::from(crate::utf16::slice(t, i, i + 1))));
        }
        props.insert(Arc::from("length"), Value::Int(n as i64));
    }
    let keys: Vec<Arc<str>> = props.keys().cloned().collect();
    let mut d = ObjectData::with_kind(props, ObjectKind::Ext(Box::new(crate::value::Ext::Boxed(v))));
    if !keys.is_empty() {
        d.fix_all(&keys);
        d.hide(Arc::from("length"));
    }
    if proto.is_some() {
        d.proto = proto;
    }
    Value::Object(ObjectRef::new(d))
}

/// (0027) The primitive a wrapper holds.
pub(crate) fn unboxed(v: &Value) -> Option<Value> {
    match v {
        Value::Object(o) => match o.borrow().ext() {
            Some(crate::value::Ext::Boxed(p)) => Some(p.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// A JSON string literal, escaped as JSON requires (control characters too).
pub(crate) fn json_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    let mut pair_next = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            // (0025) A lone surrogate escaped (well-formed JSON.stringify).
            c if crate::utf16::unescape(c).is_some() => {
                // (0027) Unless it is the first of a character kept as two.
                let u = crate::utf16::unescape(c).unwrap_or(0);
                if pair_next {
                    pair_next = false;
                    out.push(c);
                } else if (0xD800..0xDC00).contains(&u) && chars.peek().copied().and_then(crate::utf16::unescape).is_some_and(|l| (0xDC00..0xE000).contains(&l)) {
                    pair_next = true;
                    out.push(c);
                } else {
                    out.push_str(&format!("\\u{:04x}", u));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Maximum nesting depth for JSON parsing. Kept equal to the runtime value
/// cap so that anything `JSON.parse` accepts can also be constructed.
const JSON_MAX_DEPTH: usize = MAX_VALUE_DEPTH;

/// (0024) `JSON.parse`'s grammar, strictly, with V8's `SyntaxError`s
/// (it took `{bad}` and `[1,]`, and mangled escapes: `\u00e9`, `\\n`).
fn json_to_value(s: &str) -> Result<Value> {
    let chars: Vec<char> = s.chars().collect();
    let mut p = JsonParser { s: &chars, src: s, i: 0 };
    p.ws();
    let v = p.value(0)?;
    p.ws();
    if p.i < chars.len() {
        return Err(p.at_pos("Unexpected non-whitespace character after JSON", p.i));
    }
    Ok(v)
}

struct JsonParser<'a> {
    s: &'a [char],
    src: &'a str,
    i: usize,
}

impl JsonParser<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], ' ' | '\t' | '\n' | '\r') {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    /// `msg in JSON at position N (line L column C)`.
    fn at(&self, msg: &str, pos: usize) -> ZapcodeError {
        self.at_pos(&format!("{msg} in JSON"), pos)
    }

    /// `msg at position N (line L column C)`.
    fn at_pos(&self, msg: &str, pos: usize) -> ZapcodeError {
        let before = &self.s[..pos.min(self.s.len())];
        let line = before.iter().filter(|c| **c == '\n').count() + 1;
        let col = pos - before.iter().rposition(|c| *c == '\n').map_or(0, |n| n + 1) + 1;
        ZapcodeError::SyntaxError(format!("{msg} at position {pos} (line {line} column {col})"))
    }

    /// What V8 says of an unexpected character (or the end).
    fn unexpected(&self) -> ZapcodeError {
        let Some(c) = self.peek() else {
            return ZapcodeError::SyntaxError("Unexpected end of JSON input".to_string());
        };
        if matches!(self.src, "NaN" | "Infinity" | "undefined" | "[object Object]") {
            return ZapcodeError::SyntaxError(format!("\"{}\" is not valid JSON", self.src));
        }
        let n = self.s.len();
        let pos = self.i;
        const CTX: usize = 10;
        let sub = |a: usize, b: usize| self.s[a..b.min(n)].iter().collect::<String>();
        let ctx = if n <= 2 * CTX + 1 {
            format!("\"{}\"", self.src)
        } else if pos < CTX {
            format!("\"{}\"...", sub(0, pos + CTX))
        } else if pos < n - CTX {
            format!("...\"{}\"...", sub(pos - CTX, pos + CTX))
        } else {
            format!("...\"{}\"", sub(pos - CTX, n))
        };
        ZapcodeError::SyntaxError(format!("Unexpected token '{c}', {ctx} is not valid JSON"))
    }

    fn value(&mut self, depth: usize) -> Result<Value> {
        if depth > JSON_MAX_DEPTH {
            return Err(ZapcodeError::SyntaxError(format!("JSON nesting depth exceeded (max {JSON_MAX_DEPTH})")));
        }
        match self.peek() {
            Some('{') => self.object(depth),
            Some('[') => self.array(depth),
            Some('"') => Ok(Value::String(Arc::from(self.string()?.as_str()))),
            Some('-' | '0'..='9') => self.number(),
            Some('t') => self.word("true", Value::Bool(true)),
            Some('f') => self.word("false", Value::Bool(false)),
            Some('n') => self.word("null", Value::Null),
            _ => Err(self.unexpected()),
        }
    }

    fn word(&mut self, w: &str, v: Value) -> Result<Value> {
        for expected in w.chars() {
            if self.peek() != Some(expected) {
                return Err(self.unexpected());
            }
            self.i += 1;
        }
        Ok(v)
    }

    fn digits(&mut self) -> usize {
        let start = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.i += 1;
        }
        self.i - start
    }

    fn number(&mut self) -> Result<Value> {
        let start = self.i;
        if self.peek() == Some('-') {
            self.i += 1;
            if !self.peek().is_some_and(|c| c.is_ascii_digit()) {
                return Err(self.at("No number after minus sign", self.i));
            }
        }
        if self.peek() == Some('0') {
            self.i += 1;
            if self.peek().is_some_and(|c| c.is_ascii_digit()) {
                return Err(self.at("Unexpected number", self.i));
            }
        } else {
            self.digits();
        }
        if self.peek() == Some('.') {
            self.i += 1;
            if self.digits() == 0 {
                return Err(self.at("Unterminated fractional number", self.i));
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.i += 1;
            if matches!(self.peek(), Some('+' | '-')) {
                self.i += 1;
            }
            if self.digits() == 0 {
                return Err(self.at("Exponent part is missing a number", self.i));
            }
        }
        let text: String = self.s[start..self.i].iter().collect();
        let n: f64 = text.parse().unwrap_or(f64::NAN);
        Ok(if n.fract() == 0.0 && n.abs() < 9007199254740992.0 && !(n == 0.0 && n.is_sign_negative()) { Value::Int(n as i64) } else { Value::Float(n) })
    }

    fn string(&mut self) -> Result<String> {
        // At the opening quote.
        self.i += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.peek() else {
                return Err(self.at("Unterminated string", self.i));
            };
            match c {
                '"' => {
                    self.i += 1;
                    return Ok(out);
                }
                '\\' => {
                    self.i += 1;
                    let Some(e) = self.peek() else {
                        return Err(self.at("Unterminated string", self.i));
                    };
                    match e {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let unit = |p: &mut Self| -> Result<u32> {
                                let mut v = 0;
                                for _ in 0..4 {
                                    p.i += 1;
                                    match p.peek().and_then(|h| h.to_digit(16)) {
                                        Some(d) => v = v * 16 + d,
                                        None => return Err(p.at("Bad Unicode escape", p.i)),
                                    }
                                }
                                Ok(v)
                            };
                            let hi = unit(self)?;
                            // A surrogate pair makes one character.
                            if (0xD800..0xDC00).contains(&hi) && self.s.get(self.i + 1) == Some(&'\\') && self.s.get(self.i + 2) == Some(&'u') {
                                let save = self.i;
                                self.i += 2;
                                let lo = unit(self)?;
                                if (0xDC00..0xE000).contains(&lo) {
                                    crate::utf16::push_code_point(&mut out, 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00));
                                } else {
                                    self.i = save;
                                    out.push(crate::utf16::escape(hi as u16));
                                }
                            } else if (0xD800..0xE000).contains(&hi) {
                                // (0025) A lone surrogate is kept.
                                out.push(crate::utf16::escape(hi as u16));
                            } else {
                                out.push(char::from_u32(hi).unwrap_or('\u{FFFD}'));
                            }
                        }
                        _ => return Err(self.at("Bad escaped character", self.i)),
                    }
                    self.i += 1;
                }
                c if (c as u32) < 0x20 => return Err(self.at("Bad control character in string literal", self.i)),
                c => {
                    out.push(c);
                    self.i += 1;
                }
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value> {
        self.i += 1;
        let mut items = Vec::new();
        self.ws();
        if self.peek() == Some(']') {
            self.i += 1;
            return Ok(Value::array(items));
        }
        loop {
            self.ws();
            items.push(self.value(depth + 1)?);
            self.ws();
            match self.peek() {
                Some(',') => self.i += 1,
                Some(']') => {
                    self.i += 1;
                    return Ok(Value::array(items));
                }
                // (0027) The end too, as V8 says.
                _ => return Err(self.at("Expected ',' or ']' after array element", self.i)),
            }
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value> {
        self.i += 1;
        let mut map = IndexMap::new();
        self.ws();
        if self.peek() == Some('}') {
            self.i += 1;
            return Ok(Value::object(map));
        }
        let mut first = true;
        loop {
            self.ws();
            if self.peek() != Some('"') {
                let msg = if first { "Expected property name or '}'" } else { "Expected double-quoted property name" };
                return Err(self.at(msg, self.i));
            }
            first = false;
            let key = self.string()?;
            self.ws();
            if self.peek() != Some(':') {
                return Err(self.at("Expected ':' after property name", self.i));
            }
            self.i += 1;
            self.ws();
            let v = self.value(depth + 1)?;
            map.insert(Arc::from(key.as_str()), v);
            self.ws();
            match self.peek() {
                Some(',') => self.i += 1,
                Some('}') => {
                    self.i += 1;
                    return Ok(Value::object(map));
                }
                _ => return Err(self.at("Expected ',' or '}' after property value", self.i)),
            }
        }
    }
}


// ── String methods ───────────────────────────────────────────────────

fn call_string_method(
    s: &Arc<str>,
    method: &str,
    args: &[Value],
    tracker: &ResourceTracker,
    limits: &ResourceLimits,
) -> Result<Option<Value>> {
    // (0025) By UTF-16 units, as JavaScript counts.
    if method != "localeCompare" {
        if let Some(v) = super::strings::method(s, method, args, tracker, limits)? {
            return Ok(Some(v));
        }
    }
    // (0024) Indices count characters (code points), not bytes.
    if let Some(v) = string_method_by_chars(s, method, args, tracker, limits)? {
        return Ok(Some(v));
    }
    let result = match method {
        "length" => Value::Int(s.chars().count() as i64),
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
        // (0024) From a position (relative to the end when negative);
        // `includes` finds `NaN` (SameValueZero).
        "indexOf" => {
            let search = args.first().unwrap_or(&Value::Undefined);
            let from = rel_index(pos_arg(args, 1, 0.0), arr.len());
            let pos = arr.iter().skip(from).position(|v| !matches!(v, Value::Hole) && v.strict_eq(search)).map(|p| p + from);
            Value::Int(pos.map(|p| p as i64).unwrap_or(-1))
        }
        "lastIndexOf" => {
            let search = args.first().unwrap_or(&Value::Undefined);
            let len = arr.len() as f64;
            let from = pos_arg(args, 1, len - 1.0);
            let from = if from < 0.0 { len + from } else { from.min(len - 1.0) };
            let pos = if from < 0.0 { None } else { arr[..=from as usize].iter().rposition(|v| !matches!(v, Value::Hole) && v.strict_eq(search)) };
            Value::Int(pos.map(|p| p as i64).unwrap_or(-1))
        }
        "includes" => {
            let search = args.first().unwrap_or(&Value::Undefined);
            let from = rel_index(pos_arg(args, 1, 0.0), arr.len());
            let nan = |v: &Value| matches!(v, Value::Float(f) if f.is_nan());
            Value::Bool(arr.iter().skip(from).any(|v| v.strict_eq(search) || (nan(v) && nan(search))))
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
                    Value::Null | Value::Undefined | Value::Hole => String::new(),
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
            let mut out = String::with_capacity(total);
            for (i, p) in joined.iter().enumerate() {
                if i > 0 {
                    crate::utf16::push(&mut out, &sep);
                }
                crate::utf16::push(&mut out, p);
            }
            Value::String(Arc::from(out.as_str()))
        }
        "slice" => {
            let len = arr.len() as i64;
            let start = normalize_index(arg_int(args, 0), len);
            let end = if args.len() > 1 {
                normalize_index(arg_int(args, 1), len)
            } else {
                len as usize
            };
            // (0029) A start past the end is an empty slice.
            if start >= end || start >= arr.len() {
                Value::array(Vec::new())
            } else {
                Value::array(arr[start..end.min(arr.len())].to_vec())
            }
        }
        "concat" => {
            let mut result = arr.to_vec();
            for arg in args {
                match arg {
                    Value::Array(other) => result.extend(other.raw_vec()),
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
        // (0024) To a depth (1, or the argument's: `Infinity` too).
        "flat" => {
            let depth = match args.first() {
                None | Some(Value::Undefined) => 1.0,
                Some(v) => v.to_number(),
            };
            fn flat_into(out: &mut Vec<Value>, items: &[Value], depth: f64, level: usize) {
                for item in items {
                    match item {
                        Value::Array(inner) if depth >= 1.0 && level < MAX_VALUE_DEPTH => flat_into(out, &inner.raw_vec(), depth - 1.0, level + 1),
                        // (0025) Holes are skipped.
                        Value::Hole => {}
                        other => out.push(other.clone()),
                    }
                }
            }
            let mut result = Vec::new();
            flat_into(&mut result, arr, if depth.is_nan() { 0.0 } else { depth }, 0);
            Value::array(result)
        }
        // (0024) The copying methods.
        "toReversed" => {
            let mut result = arr.to_vec();
            result.reverse();
            Value::array(result)
        }
        "with" => {
            let len = arr.len() as i64;
            let i = arg_int(args, 0);
            let i = if i < 0 { len + i } else { i };
            if i < 0 || i >= len {
                return Err(ZapcodeError::RangeError("Invalid index : ".to_string() + &args.first().map(|v| v.to_js_string()).unwrap_or_default()));
            }
            let mut result = arr.to_vec();
            result[i as usize] = args.get(1).cloned().unwrap_or(Value::Undefined);
            Value::array(result)
        }
        "toSpliced" => {
            let len = arr.len() as i64;
            let start = match args.first() {
                None => len,
                Some(_) => {
                    let s = arg_int(args, 0);
                    if s < 0 { (len + s).max(0) } else { s.min(len) }
                }
            } as usize;
            let count = match args.get(1) {
                None if args.is_empty() => 0,
                None => arr.len() - start,
                Some(_) => (arg_int(args, 1).max(0) as usize).min(arr.len() - start),
            };
            let mut result = arr[..start].to_vec();
            result.extend(args.iter().skip(2).cloned());
            result.extend(arr[start + count..].iter().cloned());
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
/// (0025) A built-in global function, which may throw.
pub fn call_global(name: &str, args: &[Value]) -> Result<Option<Value>> {
    let arg = || args.first().cloned().unwrap_or_default();
    Ok(Some(match name {
        "BigInt" => match arg() {
            v @ (Value::Int(_) | Value::Float(_) | Value::BigInt(_) | Value::Bool(_) | Value::String(_) | Value::Undefined | Value::Null | Value::Symbol(_)) => super::bigint::big(super::bigint::to_bigint(&v, true)?)?,
            other => super::bigint::big(super::bigint::to_bigint(&Value::String(Arc::from(other.to_js_string().as_str())), true)?)?,
        },
        "Number" if matches!(args.first(), Some(Value::BigInt(_))) => {
            let Some(Value::BigInt(b)) = args.first() else { unreachable!() };
            narrow_number(super::bigint::to_f64(b))
        }
        "isNaN" | "isFinite" if matches!(args.first(), Some(Value::BigInt(_))) => {
            return Err(ZapcodeError::TypeError("Cannot convert a BigInt value to a number".to_string()))
        }
        "escape" => Value::String(Arc::from(js_escape(&arg().to_js_string()).as_str())),
        // (0025) Base64 of Latin-1 text.
        // (0031) With node's frames (`at atob (node:buffer:1306:13)`).
        "btoa" | "atob" if args.is_empty() => {
            return Err(host_error("TypeError", "The \"input\" argument must be specified", Some("ERR_MISSING_ARGS"), true, &[if name == "atob" { "atob (node:buffer:1299:11)" } else { "btoa (node:buffer:1288:11)" }]))
        }
        "btoa" => Value::String(Arc::from(super::binary::btoa(&arg().to_js_string()).map_err(|e| with_above(e, &["btoa (node:buffer:1292:11)"]))?.as_str())),
        "atob" => Value::String(Arc::from(super::binary::atob(&arg().to_js_string()).map_err(|e| with_above(e, &["atob (node:buffer:1306:13)"]))?.as_str())),
        "unescape" => Value::String(Arc::from(js_unescape(&arg().to_js_string()).as_str())),
        _ => return Ok(call_global_function(name, args)),
    }))
}

/// (0025) `escape(s)`: what is not `A-Za-z0-9@*_+-./` as `%XX` or `%uXXXX`.
fn js_escape(s: &str) -> String {
    let mut out = String::new();
    for u in crate::utf16::units(s) {
        match u {
            0x41..=0x5A | 0x61..=0x7A | 0x30..=0x39 | 0x40 | 0x2A | 0x5F | 0x2B | 0x2D | 0x2E | 0x2F => out.push(char::from(u as u8)),
            0..=0xFF => out.push_str(&format!("%{u:02X}")),
            _ => out.push_str(&format!("%u{u:04X}")),
        }
    }
    out
}

/// (0025) `unescape(s)`.
fn js_unescape(s: &str) -> String {
    let u = crate::utf16::units(s);
    let mut out = Vec::with_capacity(u.len());
    let hex = |xs: &[u16]| -> Option<u16> {
        let t: String = xs.iter().map(|c| char::from_u32(*c as u32).unwrap_or('g')).collect();
        u16::from_str_radix(&t, 16).ok().filter(|_| t.chars().all(|c| c.is_ascii_hexdigit()))
    };
    let mut i = 0;
    while i < u.len() {
        if u[i] == u16::from(b'%') {
            if u.get(i + 1) == Some(&u16::from(b'u')) && i + 6 <= u.len() {
                if let Some(v) = hex(&u[i + 2..i + 6]) {
                    out.push(v);
                    i += 6;
                    continue;
                }
            }
            if i + 3 <= u.len() {
                if let Some(v) = hex(&u[i + 1..i + 3]) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(u[i]);
        i += 1;
    }
    crate::utf16::from_units(&out)
}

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
        // (0024) URI encoding (UTF-8); a malformed one decodes as it is
        // (see `uri_malformed`).
        "encodeURIComponent" | "encodeURI" => {
            let keep: &[u8] = if name == "encodeURI" { b"-_.!~*'();/?:@&=+$,#" } else { b"-_.!~*'()" };
            let s = args.first().map_or_else(|| "undefined".to_string(), |v| v.to_js_string());
            // (0027) A character kept as two escapes is itself (a lone
            // surrogate, which has no UTF-8, `check_uri` refuses).
            let s = crate::utf16::outward(&s);
            let mut out = String::with_capacity(s.len());
            for b in s.bytes() {
                if b.is_ascii_alphanumeric() || keep.contains(&b) {
                    out.push(char::from(b));
                } else {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
            Value::String(Arc::from(out.as_str()))
        }
        "decodeURIComponent" | "decodeURI" => {
            let s = args.first().map_or_else(|| "undefined".to_string(), |v| v.to_js_string());
            Value::String(Arc::from(uri_decode(&s, name == "decodeURI").unwrap_or(s).as_str()))
        }
        _ => return None,
    };
    Some(value)
}

/// (0024) `String.fromCharCode(…)`, `String.fromCodePoint(…)`.
pub(crate) fn string_from_codes(method: &str, args: &[Value]) -> Result<Value> {
    // (0025) Code units, surrogates among them (joined into pairs).
    if method == "fromCharCode" {
        let u: Vec<u16> = args.iter().map(|a| { let n = a.to_number(); if n.is_finite() { (n.trunc() as i64).rem_euclid(65536) as u16 } else { 0 } }).collect();
        return Ok(Value::String(Arc::from(crate::utf16::from_units(&u).as_str())));
    }
    let mut out = String::new();
    for a in args {
        let n = a.to_number();
        let ch = if method == "fromCodePoint" {
            if n.fract() != 0.0 || !(0.0..=1114111.0).contains(&n) {
                return Err(ZapcodeError::RangeError(format!("Invalid code point {}", a.to_js_string())));
            }
            n as u32
        } else {
            (n as i64 as u32) & 0xFFFF
        };
        // (0027) Surrogates as the VM keeps them (joined when they pair).
        crate::utf16::push_code_point(&mut out, ch);
    }
    Ok(Value::String(Arc::from(out.as_str())))
}

/// (0024) `%XX` escapes decoded as UTF-8 (`reserved`: `decodeURI` keeps
/// the escapes of `;/?:@&=+$,#`); `None` if malformed.
pub(crate) fn uri_decode(s: &str, reserved: bool) -> Option<String> {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            let v = u8::from_str_radix(hex, 16).ok()?;
            if reserved && b";/?:@&=+$,#".contains(&v) {
                out.extend_from_slice(&b[i..i + 3]);
            } else {
                out.push(v);
            }
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok().map(|s| crate::utf16::inward(&s).into_owned())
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
        // (0034) node's `Number.parseInt` is the global `parseInt`.
        "parseInt" | "parseFloat" => Value::BuiltinMethod { object_name: Arc::from("__global__"), method_name: Arc::from(name) },
        "isInteger" | "isSafeInteger" | "isFinite" | "isNaN" => {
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
pub(crate) fn narrow_number(n: f64) -> Value {
    // (0025) Up to 2^53 (past it an `Int` would write digits no number has).
    if n.is_finite() && n.fract() == 0.0 && n.abs() <= 9007199254740992.0 && !(n == 0.0 && n.is_sign_negative()) {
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
    let start = i;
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
    // (0026) Decimal digits as JavaScript reads them: correctly rounded.
    if radix == 10 && i - start > 15 {
        if let Ok(v) = chars[start..i].iter().collect::<String>().parse::<f64>() {
            value = v;
        }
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
        "push" | "pop" | "shift" | "unshift" | "splice" | "reverse" | "fill" | "copyWithin"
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
        // (0027) `copyWithin(target, start, end)`: holes copied as holes.
        "copyWithin" => {
            let len = arr.len();
            let (to, from, end) = copy_within_range(args, len);
            let src: Vec<Value> = arr[from..end].to_vec();
            for (i, v) in src.into_iter().enumerate().take(len - to) {
                arr[to + i] = v;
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

pub(crate) fn call_object_method(method: &str, args: &[Value]) -> Result<Option<Value>> {
    // (0025) A proxy: as its target.
    let unwrapped: Vec<Value>;
    let args = if args.first().is_some_and(|a| super::ext::proxy_of(a).is_some()) {
        unwrapped = std::iter::once(super::ext::unwrap_proxy(&args[0])).chain(args[1..].iter().cloned()).collect();
        &unwrapped[..]
    } else {
        args
    };
    match method {
        "keys" => {
            let obj = args.first().unwrap_or(&Value::Undefined);
            match obj {
                // (subnet patch) An array's indices.
                Value::Array(a) => Ok(Some(Value::array(a.own_keys().into_iter().map(Value::String).collect()))),
                Value::String(st) => Ok(Some(Value::array((0..crate::utf16::len(st)).map(|i| Value::String(Arc::from(i.to_string().as_str()))).collect()))),
                // (0028) A function's own properties (not its `prototype`).
                // (0032) Its own enumerable ones.
                Value::Function(f) => Ok(Some(Value::array(f.props().map(|p| p.borrow().enumerable().map(|(k, _)| Value::String(k.clone())).collect()).unwrap_or_default()))),
                Value::Object(map) => {
                    // (0036) A typed array's indices first.
                    let mut keys = super::binary::typed_keys(obj);
                    keys.extend(map.borrow().enumerable().map(|(k, _)| Value::String(k.clone())));
                    Ok(Some(Value::array(keys)))
                }
                _ => Ok(Some(Value::array(Vec::new()))),
            }
        }
        // (0023) Its own symbol keys.
        "getOwnPropertySymbols" => Ok(Some(Value::array(match args.first() {
            Some(Value::Object(map)) => map.borrow().own_symbols().into_iter().map(Value::Symbol).collect(),
            // (0032) A function's own object's.
            Some(Value::Function(f)) => f.props().map(|p| p.borrow().own_symbols().into_iter().map(Value::Symbol).collect()).unwrap_or_default(),
            // (0035) An array's, a Set's or Map's (a subclass's).
            Some(v @ (Value::Map(_) | Value::Array(_))) => super::subclass::holder(v, false).map(|h| h.borrow().own_symbols().into_iter().map(Value::Symbol).collect()).unwrap_or_default(),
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
            if let Some(props @ Value::Object(_)) = args.get(1) {
                super::objects::define_properties(&Value::Object(obj.clone()), props)?;
            }
            Ok(Some(Value::Object(obj)))
        }
        "getPrototypeOf" => Ok(Some(proto_value(args.first().unwrap_or(&Value::Undefined)))),
        "setPrototypeOf" => {
            let target = args.first().cloned().unwrap_or(Value::Undefined);
            let proto = args.get(1).cloned().unwrap_or(Value::Undefined);
            // (0033) A function's: another function (static members
            // inherited, as node's `ObjectSetPrototypeOf(Readable, Stream)`),
            // an object or `null`.
            // (0035) Or a built-in function (node's `deprecate(Array.isArray)`).
            if let (Value::Function(f), Value::Function(_) | Value::Object(_) | Value::Null | Value::BuiltinMethod { .. }) = (&target, &proto) {
                let p = f.props_mut();
                p.borrow_mut().set_symbol(Arc::from(crate::value::FN_PROTO), proto);
                p.borrow_mut().hide_symbol(Arc::from(crate::value::FN_PROTO));
                return Ok(Some(target));
            }
            if !matches!(proto, Value::Object(_) | Value::Null) {
                return Err(ZapcodeError::TypeError(format!(
                    "Object prototype may only be an Object or null: {}",
                    proto.to_js_string()
                )));
            }
            if let Value::Object(o) = &target {
                set_proto(o, &proto)?;
            }
            // (0035) A Set's or Map's (and an array's): another object
            // (node's `SafeMap.prototype`), kept as a subclass's would be.
            if let (Value::Map(_) | Value::Array(_), Value::Object(p)) = (&target, &proto) {
                if p.builtin_identity().is_none() {
                    super::subclass::set_proto_of(&target, p);
                }
            }
            Ok(Some(target))
        }
        // (0025) As JavaScript closes objects (assigning, adding or deleting
        // what they no longer allow is a `TypeError`).
        "freeze" | "seal" | "preventExtensions" => {
            let v = args.first().cloned().unwrap_or_default();
            // (0036) V8's: a typed array's elements can't be frozen.
            if method == "freeze" && super::binary::typed_count(&v).is_some_and(|n| n > 0) {
                return Err(ZapcodeError::TypeError("Cannot freeze array buffer views with elements".to_string()));
            }
            super::objects::close(&v, match method { "freeze" => 3, "seal" => 2, _ => 1 });
            Ok(Some(v))
        }
        "isFrozen" | "isSealed" => Ok(Some(Value::Bool(super::objects::is_closed(args.first().unwrap_or(&Value::Undefined), if method == "isFrozen" { 3 } else { 2 })))),
        "isExtensible" => Ok(Some(Value::Bool(!super::objects::is_closed(args.first().unwrap_or(&Value::Undefined), 1)))),
        "defineProperty" => {
            let t = args.first().cloned().unwrap_or_default();
            super::objects::define_property(&t, args.get(1).unwrap_or(&Value::Undefined), args.get(2).unwrap_or(&Value::Undefined))?;
            Ok(Some(t))
        }
        "defineProperties" => {
            let t = args.first().cloned().unwrap_or_default();
            if !matches!(t, Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_)) {
                return Err(ZapcodeError::TypeError("Object.defineProperties called on non-object".to_string()));
            }
            super::objects::define_properties(&t, args.get(1).unwrap_or(&Value::Undefined))?;
            Ok(Some(t))
        }
        "getOwnPropertyDescriptors" => Ok(Some(super::objects::descriptors(args.first().unwrap_or(&Value::Undefined)))),
        // (0024) `Object.is`: SameValue (`NaN` is itself, `-0` is not `0`).
        "is" => {
            let a = args.first().cloned().unwrap_or_default();
            let b = args.get(1).cloned().unwrap_or_default();
            let num = |v: &Value| match v {
                Value::Int(n) => Some(*n as f64),
                Value::Float(f) => Some(*f),
                _ => None,
            };
            Ok(Some(Value::Bool(match (num(&a), num(&b)) {
                (Some(x), Some(y)) => (x.is_nan() && y.is_nan()) || (x == y && x.is_sign_negative() == y.is_sign_negative()),
                _ => a.strict_eq(&b),
            })))
        }
        // (0025) With the property's real attributes.
        "getOwnPropertyDescriptor" => Ok(Some(super::objects::descriptor(args.first().unwrap_or(&Value::Undefined), args.get(1).unwrap_or(&Value::Undefined)))),
        // (0024) `Object.hasOwn(o, k)`, `Object.getOwnPropertyNames(o)`.
        "hasOwn" => Ok(object_proto_method(args.first(), "hasOwnProperty", args.get(1..).unwrap_or(&[]))),
        "getOwnPropertyNames" => Ok(Some(Value::array(match args.first() {
            // (0036) A typed array's indices first.
            Some(v @ Value::Object(o)) => super::binary::typed_keys(v).into_iter().chain(o.borrow().iter().map(|(k, _)| Value::String(k.clone()))).collect(),
            Some(Value::Array(a)) => {
                let mut keys: Vec<Value> = a.own_keys().into_iter().map(Value::String).collect();
                let n = a.borrow().iter().filter(|v| !matches!(v, Value::Hole)).count();
                keys.insert(n, Value::String(Arc::from("length")));
                keys
            }
            Some(Value::String(st)) => (0..crate::utf16::len(st)).map(|i| Value::String(Arc::from(i.to_string().as_str()))).chain(std::iter::once(Value::String(Arc::from("length")))).collect(),
            // (0035) A Set's or Map's own (a subclass's fields).
            Some(m @ Value::Map(_)) => super::subclass::holder(m, false).map(|h| h.borrow().iter().map(|(k, _)| Value::String(k.clone())).collect()).unwrap_or_default(),
            _ => Vec::new(),
        }))),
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
    // (0034) node's `crypto` is an ordinary object (a `Crypto`): a host's
    // `node:crypto` makes `Crypto.prototype` its prototype.
    if obj.builtin_identity().is_some_and(|n| n.as_ref() != "crypto") {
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

fn call_array_static_method(
    method: &str,
    args: &[Value],
    tracker: &ResourceTracker,
    limits: &ResourceLimits,
) -> Result<Option<Value>> {
    match method {
        "isArray" => {
            let val = args.first().unwrap_or(&Value::Undefined);
            // (0026) A proxy of an array is one too.
            Ok(Some(Value::Bool(matches!(val, Value::Array(_)) || matches!(super::ext::proxy_of(val), Some((Value::Array(_), _))))))
        }
        "from" => {
            let val = args.first().unwrap_or(&Value::Undefined);
            // (0032) Not of a detached buffer.
            if super::binary::view_detached(val) {
                return Err(super::binary::detached_error("%TypedArray%.prototype.values"));
            }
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
                    let chars: Vec<Value> = crate::utf16::point_strs(s).into_iter().map(|c| Value::String(Arc::from(c))).collect();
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
            Ok(Some(promise("resolved", Some(("value", val)), false)))
        }
        "reject" => {
            let reason = args.first().cloned().unwrap_or(Value::Undefined);
            Ok(Some(promise("rejected", Some(("reason", reason)), false)))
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
                match promise_state(item) {
                    // Promise.all rejects with the first rejection reason
                    Some(PromiseState::Rejected(..)) => return Ok(Some(item.clone())),
                    Some(PromiseState::Resolved(v)) => results.push(v),
                    Some(PromiseState::Pending) => results.push(Value::Undefined),
                    None => results.push(item.clone()),
                }
            }
            Ok(Some(promise("resolved", Some(("value", Value::array(results))), false)))
        }
        _ => Ok(None),
    }
}

/// (subnet patch) A promise the VM made: marked as one outside its
/// properties (so no data can pass for one). (0036) Its state is the
/// host's (`promise_slot`): none of its properties, which a script's own
/// (`p.status = …`) can't change and no listing shows.
fn promise(status: &str, slot: Option<(&str, Value)>, vm_error: bool) -> Value {
    let mut data = ObjectData::with_kind(IndexMap::new(), ObjectKind::Promise);
    data.set_symbol(promise_slot("status"), Value::String(Arc::from(status)));
    if let Some((k, v)) = slot {
        data.set_symbol(promise_slot(k), v);
    }
    if vm_error {
        data.set_symbol(promise_slot("vmerror"), Value::Bool(true));
    }
    Value::Object(ObjectRef::new(data))
}

/// (0036) Where a promise keeps its `status`, `value`, `reason` and
/// `vmerror`: a host's private name.
fn promise_slot(k: &str) -> Arc<str> {
    Arc::from(format!("\u{2}0\u{2}host\u{2}#promise.{k}").as_str())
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
    let get = |k: &str| o.symbol(&promise_slot(k)).cloned();
    Some(match get("status") {
        Some(Value::String(s)) if s.as_ref() == "resolved" => PromiseState::Resolved(get("value").unwrap_or_default()),
        Some(Value::String(s)) if s.as_ref() == "rejected" => PromiseState::Rejected(get("reason").unwrap_or_default(), get("vmerror").is_some_and(|v| v.is_truthy())),
        _ => PromiseState::Pending,
    })
}

/// (subnet patch) A new rejected promise (`vm_error`: its reason is an
/// error the VM raised).
pub(crate) fn rejected_promise(reason: Value, vm_error: bool) -> Value {
    promise("rejected", Some(("reason", reason)), vm_error)
}

/// (subnet patch) A new promise, pending (`new Promise(…)`, before its
/// executor settles it).
pub(crate) fn pending_promise() -> Value {
    promise("pending", None, false)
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
    let old = (o.set_symbol(promise_slot("status"), Value::String(Arc::from(status))), o.set_symbol(promise_slot(key), v));
    drop(old);
    if vm_error {
        o.set_symbol(promise_slot("vmerror"), Value::Bool(true));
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
    promise("resolved", Some(("value", val)), false)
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

/// (0027) `copyWithin`'s target and source range, clamped to `len`.
pub(crate) fn copy_within_range(args: &[Value], len: usize) -> (usize, usize, usize) {
    let rel = |v: Option<&Value>, d: usize| -> usize {
        match v {
            None | Some(Value::Undefined) => d,
            Some(v) => {
                let n = v.to_number();
                let n = if n.is_nan() { 0.0 } else { n.trunc() };
                if n < 0.0 {
                    (len as f64 + n).max(0.0) as usize
                } else {
                    n.min(len as f64) as usize
                }
            }
        }
    };
    let to = rel(args.first().or(Some(&Value::Int(0))), 0);
    let from = rel(args.get(1).or(Some(&Value::Int(0))), 0);
    let end = rel(args.get(2), len).max(from);
    (to, from, end)
}

fn normalize_index(idx: i64, len: i64) -> usize {
    if idx < 0 {
        (len + idx).max(0) as usize
    } else {
        idx as usize
    }
}

// ── (0024) Strings by characters ────────────────────────────────────

/// (0024) A position argument: `undefined` (or none) is `dflt`, `NaN` is 0,
/// else truncated.
fn pos_arg(args: &[Value], i: usize, dflt: f64) -> f64 {
    match args.get(i) {
        None | Some(Value::Undefined) => dflt,
        Some(v) => {
            let n = v.to_number();
            if n.is_nan() { 0.0 } else { n.trunc() }
        }
    }
}

/// (0024) A relative index (negative from the end) clamped to `0..=len`.
fn rel_index(n: f64, len: usize) -> usize {
    let len_f = len as f64;
    (if n < 0.0 { (len_f + n).max(0.0) } else { n.min(len_f) }) as usize
}

fn find_chars(hay: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(hay.len()));
    }
    (from..=hay.len().saturating_sub(needle.len())).find(|&i| i + needle.len() <= hay.len() && hay[i..i + needle.len()] == *needle)
}

fn chars_str(c: &[char]) -> Value {
    Value::String(Arc::from(c.iter().collect::<String>().as_str()))
}

/// (0024) The string methods whose indices are positions: by characters
/// (they went by bytes, and a non-ASCII string could panic), with their
/// position arguments.
fn string_method_by_chars(s: &Arc<str>, method: &str, args: &[Value], tracker: &ResourceTracker, limits: &ResourceLimits) -> Result<Option<Value>> {
    if !matches!(method, "indexOf" | "lastIndexOf" | "includes" | "startsWith" | "endsWith" | "slice" | "substring" | "substr" | "at" | "padStart" | "padEnd" | "charCodeAt" | "codePointAt" | "localeCompare" | "normalize" | "split") {
        return Ok(None);
    }
    let c: Vec<char> = s.chars().collect();
    let len = c.len();
    let needle = || -> Vec<char> { arg_str(args, 0).chars().collect() };
    Ok(Some(match method {
        "indexOf" => {
            let from = pos_arg(args, 1, 0.0).clamp(0.0, len as f64) as usize;
            Value::Int(find_chars(&c, &needle(), from).map_or(-1, |i| i as i64))
        }
        "lastIndexOf" => {
            let n = needle();
            let from = match args.get(1) {
                None | Some(Value::Undefined) => len as f64,
                Some(v) => {
                    let x = v.to_number();
                    if x.is_nan() { len as f64 } else { x.trunc() }
                }
            };
            let from = from.clamp(0.0, len as f64) as usize;
            let last = len.checked_sub(n.len()).map(|m| m.min(from));
            Value::Int(last.and_then(|m| (0..=m).rev().find(|&i| c[i..i + n.len()] == *n)).map_or(-1, |i| i as i64))
        }
        "includes" => {
            let from = pos_arg(args, 1, 0.0).clamp(0.0, len as f64) as usize;
            Value::Bool(find_chars(&c, &needle(), from).is_some())
        }
        "startsWith" => {
            let n = needle();
            let from = pos_arg(args, 1, 0.0).clamp(0.0, len as f64) as usize;
            Value::Bool(from + n.len() <= len && c[from..from + n.len()] == *n)
        }
        "endsWith" => {
            let n = needle();
            let end = pos_arg(args, 1, len as f64).clamp(0.0, len as f64) as usize;
            Value::Bool(n.len() <= end && c[end - n.len()..end] == *n)
        }
        "slice" => {
            let start = rel_index(pos_arg(args, 0, 0.0), len);
            let end = rel_index(pos_arg(args, 1, len as f64), len);
            if start >= end { Value::String(Arc::from("")) } else { chars_str(&c[start..end]) }
        }
        "substring" => {
            let a = pos_arg(args, 0, 0.0).clamp(0.0, len as f64) as usize;
            let b = pos_arg(args, 1, len as f64).clamp(0.0, len as f64) as usize;
            let (a, b) = if a > b { (b, a) } else { (a, b) };
            chars_str(&c[a..b])
        }
        "substr" => {
            let start = rel_index(pos_arg(args, 0, 0.0), len);
            let n = pos_arg(args, 1, len as f64).clamp(0.0, (len - start) as f64) as usize;
            chars_str(&c[start..start + n])
        }
        "at" => {
            let i = pos_arg(args, 0, 0.0);
            let i = if i < 0.0 { len as f64 + i } else { i };
            if i < 0.0 || i >= len as f64 { Value::Undefined } else { chars_str(&c[i as usize..i as usize + 1]) }
        }
        "padStart" | "padEnd" => {
            let target = pos_arg(args, 0, 0.0).max(0.0);
            if target > MAX_STRING_BYTES as f64 {
                return Err(ZapcodeError::AllocationLimitExceeded);
            }
            let target = target as usize;
            let pad: Vec<char> = match args.get(1) {
                None | Some(Value::Undefined) => vec![' '],
                Some(v) => v.to_js_string().chars().collect(),
            };
            if target <= len || pad.is_empty() {
                Value::String(s.clone())
            } else {
                let padding: String = pad.iter().cycle().take(target - len).collect();
                Value::String(Arc::from(if method == "padStart" { format!("{padding}{s}") } else { format!("{s}{padding}") }.as_str()))
            }
        }
        // A character outside the first plane gives its first UTF-16 unit.
        "charCodeAt" => {
            let i = pos_arg(args, 0, 0.0);
            match (i >= 0.0).then(|| c.get(i as usize)).flatten() {
                Some(&ch) if (ch as u32) > 0xFFFF => Value::Int(i64::from(0xD800 + ((ch as u32 - 0x10000) >> 10))),
                Some(&ch) => Value::Int(ch as i64),
                None => Value::Float(f64::NAN),
            }
        }
        "codePointAt" => {
            let i = pos_arg(args, 0, 0.0);
            match (i >= 0.0).then(|| c.get(i as usize)).flatten() {
                Some(&ch) => Value::Int(ch as i64),
                None => Value::Undefined,
            }
        }
        "localeCompare" => Value::Int(locale_compare(s, &arg_str(args, 0), args.get(2)) as i64),
        // No Unicode tables here: as it is.
        "normalize" => Value::String(s.clone()),
        "split" => {
            let limit = match args.get(1) {
                None | Some(Value::Undefined) => usize::MAX,
                Some(v) => v.to_number().max(0.0) as usize,
            };
            let parts: Vec<Value> = match args.first() {
                None | Some(Value::Undefined) => vec![Value::String(s.clone())],
                Some(sep) => {
                    let sep = sep.to_js_string();
                    let count = if sep.is_empty() { len } else { s.matches(sep.as_str()).count().saturating_add(1) };
                    let estimate = count.min(limit).saturating_mul(2 * std::mem::size_of::<Value>()).saturating_add(s.len());
                    tracker.check_alloc_request(estimate, limits)?;
                    if sep.is_empty() {
                        c.iter().take(limit).map(|ch| Value::String(Arc::from(ch.to_string().as_str()))).collect()
                    } else {
                        s.split(sep.as_str()).take(limit).map(|p| Value::String(Arc::from(p))).collect()
                    }
                }
            };
            Value::array(parts)
        }
        _ => return Ok(None),
    }))
}

/// (0024) A letter's base (lowercase, without its accent), for collation.
fn base_letter(c: char) -> (String, bool) {
    let l: String = c.to_lowercase().collect();
    let b = match l.as_str() {
        "à" | "á" | "â" | "ã" | "ä" | "å" | "ā" | "ă" | "ą" => "a",
        "ç" | "ć" | "č" | "ĉ" => "c",
        "ď" | "đ" => "d",
        "è" | "é" | "ê" | "ë" | "ē" | "ė" | "ę" | "ě" => "e",
        "ğ" | "ĝ" => "g",
        "ì" | "í" | "î" | "ï" | "ī" | "į" | "ı" => "i",
        "ł" | "ľ" | "ĺ" => "l",
        "ñ" | "ń" | "ň" => "n",
        "ò" | "ó" | "ô" | "õ" | "ö" | "ø" | "ō" | "ő" => "o",
        "ŕ" | "ř" => "r",
        "ś" | "š" | "ş" | "ș" => "s",
        "ť" | "ţ" | "ț" => "t",
        "ù" | "ú" | "û" | "ü" | "ū" | "ů" | "ű" | "ų" => "u",
        "ý" | "ÿ" => "y",
        "ź" | "ż" | "ž" => "z",
        "ß" => "ss",
        "æ" => "ae",
        "œ" => "oe",
        _ => return (l, false),
    };
    (b.to_string(), true)
}

/// (0024) `a.localeCompare(b, locale, options)` without `Intl`: close to
/// ICU's root collation for Latin text: spaces and punctuation before
/// digits before letters; letters by their base, then accents (none
/// first), then case (lowercase first). `options`: `numeric` (digit runs
/// as numbers) and `sensitivity` (`base`, `accent`, `case`, `variant`).
pub(crate) fn locale_compare(a: &str, b: &str, options: Option<&Value>) -> i32 {
    let opt = |k: &str| match options {
        Some(Value::Object(o)) => o.lookup_data(k),
        _ => None,
    };
    let numeric = opt("numeric").is_some_and(|v| v.is_truthy());
    let sensitivity = opt("sensitivity").map(|v| v.to_js_string()).unwrap_or_else(|| "variant".to_string());
    #[derive(PartialEq, PartialOrd)]
    enum Unit {
        Space,
        Punct(u32),
        Num(f64),
        Digit(u32),
        Letter(String),
    }
    let units = |s: &str| -> (Vec<Unit>, Vec<u8>, Vec<u8>) {
        let mut prim = Vec::new();
        let mut accents = Vec::new();
        let mut cases = Vec::new();
        let chars: Vec<char> = s.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let ch = chars[i];
            if numeric && ch.is_ascii_digit() {
                let start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                let run: String = chars[start..i].iter().collect();
                prim.push(Unit::Num(run.parse().unwrap_or(0.0)));
                continue;
            }
            if ch.is_alphabetic() {
                let (base, accented) = base_letter(ch);
                for bc in base.chars() {
                    prim.push(Unit::Letter(bc.to_string()));
                    accents.push(u8::from(accented));
                    cases.push(u8::from(ch.is_uppercase()));
                }
            } else if ch.is_ascii_digit() {
                prim.push(Unit::Digit(ch as u32));
            } else if ch.is_whitespace() {
                prim.push(Unit::Space);
            } else {
                prim.push(Unit::Punct(ch as u32));
            }
            i += 1;
        }
        (prim, accents, cases)
    };
    let (pa, aa, ca) = units(a);
    let (pb, ab, cb) = units(b);
    let ord = |o: Option<std::cmp::Ordering>| match o {
        Some(std::cmp::Ordering::Less) => -1,
        Some(std::cmp::Ordering::Greater) => 1,
        _ => 0,
    };
    let p = ord(pa.partial_cmp(&pb));
    if p != 0 || sensitivity == "base" {
        return p;
    }
    if sensitivity != "case" {
        let x = ord(aa.partial_cmp(&ab));
        if x != 0 || sensitivity == "accent" {
            return x;
        }
    }
    ord(ca.partial_cmp(&cb))
}

// ── (0024) Number.prototype ─────────────────────────────────────────

/// (0024) The exact decimal digits of `|x|` (finite) and where the decimal
/// point is: `x = 0.d1d2d3… × 10^point`. No leading zeros (empty for 0).
fn exact_digits(x: f64) -> (Vec<u8>, i64) {
    // A double has at most 1074 decimal places: this is exact.
    let s = format!("{:.1100}", x.abs());
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let mut digits: Vec<u8> = int.bytes().chain(frac.bytes()).map(|b| b - b'0').collect();
    let mut point = int.len() as i64;
    let lead = digits.iter().take_while(|d| **d == 0).count();
    digits.drain(..lead);
    point -= lead as i64;
    while digits.last() == Some(&0) {
        digits.pop();
    }
    if digits.is_empty() {
        point = 0;
    }
    (digits, point)
}

/// (0024) `digits` (`0.d1d2… × 10^point`) rounded to the first `keep`
/// digits, a tie going up (to the larger), as `toFixed`/`toPrecision` do;
/// padded with zeros to `keep`. `point` grows when it rounds up to a new
/// digit (`9.99` → `10.0`).
fn round_digits(mut digits: Vec<u8>, mut point: i64, keep: usize) -> (Vec<u8>, i64) {
    if digits.len() > keep {
        let up = digits[keep] >= 5;
        digits.truncate(keep);
        if up {
            let mut i = keep;
            loop {
                if i == 0 {
                    digits.insert(0, 1);
                    digits.truncate(keep.max(1));
                    point += 1;
                    break;
                }
                i -= 1;
                if digits[i] == 9 {
                    digits[i] = 0;
                } else {
                    digits[i] += 1;
                    break;
                }
            }
        }
    }
    digits.resize(keep, 0);
    (digits, point)
}

fn digit_str(d: &[u8]) -> String {
    d.iter().map(|d| char::from(b'0' + d)).collect()
}

/// (0024) `0.d1d2… × 10^point` with `f` decimals (digits past them dropped,
/// missing ones zeros).
fn layout(d: &[u8], point: i64, f: usize) -> String {
    let s = digit_str(d);
    let (int, frac) = if point <= 0 {
        ("0".to_string(), format!("{}{s}", "0".repeat((-point) as usize)))
    } else {
        let p = point as usize;
        let s = if s.len() < p { format!("{s}{}", "0".repeat(p - s.len())) } else { s };
        (s[..p].to_string(), s[p..].to_string())
    };
    let mut frac: String = frac.chars().take(f).collect();
    while frac.len() < f {
        frac.push('0');
    }
    if f == 0 { int } else { format!("{int}.{frac}") }
}

/// (0024) `x.toFixed(f)`.
pub(crate) fn to_fixed(x: f64, f: usize) -> String {
    if !x.is_finite() || x.abs() >= 1e21 {
        return crate::value::js_number(x);
    }
    let (digits, point) = exact_digits(x);
    // Digits before the point, then `f` after it.
    let keep = point + f as i64;
    let (d, point) = if keep <= 0 {
        // Below the last place kept: 0, or (at least half) one unit there.
        let up = keep == 0 && digits.first().is_some_and(|d| *d >= 5);
        if up { (vec![1], 1 - f as i64) } else { (Vec::new(), 0) }
    } else {
        round_digits(digits, point, keep as usize)
    };
    let mut out = String::from(if x < 0.0 { "-" } else { "" });
    out.push_str(&layout(&d, point, f));
    out
}

/// (0024) Exponential notation of `digits` (`p` of them, the first before
/// the point), for exponent `e`.
fn exp_form(digits: &[u8], e: i64) -> String {
    let s = digit_str(digits);
    let exp = if e >= 0 { format!("+{e}") } else { e.to_string() };
    if s.len() == 1 {
        format!("{s}e{exp}")
    } else {
        format!("{}.{}e{exp}", &s[..1], &s[1..])
    }
}

/// (0024) `x.toPrecision(p)`.
pub(crate) fn to_precision(x: f64, p: usize) -> String {
    if !x.is_finite() {
        return crate::value::js_number(x);
    }
    let sign = if x < 0.0 { "-" } else { "" };
    if x == 0.0 {
        return if p == 1 { "0".to_string() } else { format!("0.{}", "0".repeat(p - 1)) };
    }
    let (digits, point) = exact_digits(x);
    let (d, point) = round_digits(digits, point, p);
    let e = point - 1;
    if e < -6 || e >= p as i64 {
        return format!("{sign}{}", exp_form(&d, e));
    }
    let s = digit_str(&d);
    let body = if e >= 0 {
        let e = e as usize;
        if e + 1 >= p { s } else { format!("{}.{}", &s[..=e], &s[e + 1..]) }
    } else {
        format!("0.{}{s}", "0".repeat((-e - 1) as usize))
    };
    format!("{sign}{body}")
}

/// (0024) `x.toExponential(f)` (`None`: as many digits as it takes).
pub(crate) fn to_exponential(x: f64, f: Option<usize>) -> String {
    if !x.is_finite() {
        return crate::value::js_number(x);
    }
    let sign = if x < 0.0 { "-" } else { "" };
    if x == 0.0 {
        let f = f.unwrap_or(0);
        return if f == 0 { "0e+0".to_string() } else { format!("0.{}e+0", "0".repeat(f)) };
    }
    let (d, e) = match f {
        Some(f) => {
            let (digits, point) = exact_digits(x);
            let (d, point) = round_digits(digits, point, f + 1);
            (d, point - 1)
        }
        None => {
            let sci = format!("{:e}", x.abs());
            let (m, e) = sci.split_once('e').unwrap_or((&sci, "0"));
            (m.bytes().filter(|b| b.is_ascii_digit()).map(|b| b - b'0').collect(), e.parse().unwrap_or(0))
        }
    };
    format!("{sign}{}", exp_form(&d, e))
}

/// (0024) `x.toString(radix)`, as V8 writes it.
pub(crate) fn to_radix(x: f64, radix: u32) -> String {
    if radix == 10 || !x.is_finite() {
        return crate::value::js_number(x);
    }
    const CHARS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let neg = x < 0.0;
    let value = x.abs();
    let mut integer = value.floor();
    let mut fraction = value - integer;
    let next = |v: f64| f64::from_bits(v.to_bits() + 1);
    let mut delta = (0.5 * (next(value) - value)).max(next(0.0));
    let r = f64::from(radix);
    let mut frac_digits: Vec<u8> = Vec::new();
    if fraction >= delta {
        loop {
            fraction *= r;
            delta *= r;
            let digit = fraction as usize;
            frac_digits.push(CHARS[digit]);
            fraction -= digit as f64;
            if (fraction > 0.5 || (fraction == 0.5 && digit & 1 == 1)) && fraction + delta > 1.0 {
                // Round up, carrying.
                loop {
                    match frac_digits.pop() {
                        None => {
                            integer += 1.0;
                            break;
                        }
                        Some(c) => {
                            let d = if c > b'9' { (c - b'a' + 10) as u32 } else { (c - b'0') as u32 };
                            if d + 1 < radix {
                                frac_digits.push(CHARS[(d + 1) as usize]);
                                break;
                            }
                        }
                    }
                }
                break;
            }
            if fraction < delta {
                break;
            }
        }
    }
    let mut int_digits: Vec<u8> = Vec::new();
    while integer / r >= 9007199254740992.0 {
        integer /= r;
        int_digits.push(b'0');
    }
    loop {
        let rem = integer % r;
        int_digits.push(CHARS[rem as usize]);
        integer = (integer - rem) / r;
        if integer <= 0.0 {
            break;
        }
    }
    int_digits.reverse();
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    out.push_str(std::str::from_utf8(&int_digits).unwrap_or("0"));
    if !frac_digits.is_empty() {
        out.push('.');
        out.push_str(std::str::from_utf8(&frac_digits).unwrap_or(""));
    }
    out
}

/// (0024) `x.toLocaleString(locale?, options?)` as `en-US` writes it (no
/// `Intl` here): grouped thousands, `minimumFractionDigits` (0) and
/// `maximumFractionDigits` (3) of the options.
fn to_locale(x: f64, options: Option<&Value>) -> Result<String> {
    if x.is_nan() {
        return Ok("NaN".to_string());
    }
    if x.is_infinite() {
        return Ok(if x > 0.0 { "∞" } else { "-∞" }.to_string());
    }
    let opt = |k: &str| match options {
        Some(Value::Object(o)) => o.lookup_data(k).and_then(|v| match v {
            Value::Int(n) => Some(n as f64),
            Value::Float(f) => Some(f),
            _ => None,
        }),
        _ => None,
    };
    let min = opt("minimumFractionDigits");
    let max = opt("maximumFractionDigits");
    for v in [min, max].into_iter().flatten() {
        if !(0.0..=100.0).contains(&v) {
            return Err(ZapcodeError::RangeError("maximumFractionDigits value is out of range.".to_string()));
        }
    }
    let min = min.map_or(0, |v| v as usize);
    let max = max.map_or(3usize.max(min), |v| v as usize);
    if min > max {
        return Err(ZapcodeError::RangeError("maximumFractionDigits value is out of range.".to_string()));
    }
    // As `Intl` does: the shortest digits rounded (a tie away from zero).
    let (d, point) = if x == 0.0 {
        (Vec::new(), 0)
    } else {
        let sci = format!("{:e}", x.abs());
        let (m, e) = sci.split_once('e').unwrap_or((&sci, "0"));
        let digits: Vec<u8> = m.bytes().filter(|b| b.is_ascii_digit()).map(|b| b - b'0').collect();
        let point = e.parse::<i64>().unwrap_or(0) + 1;
        let keep = point + max as i64;
        if keep < 0 {
            (Vec::new(), 0)
        } else if keep == 0 {
            if digits[0] >= 5 { (vec![1], point + 1) } else { (Vec::new(), 0) }
        } else {
            round_digits(digits, point, keep as usize)
        }
    };
    let fixed = layout(&d, point, max);
    let (int, frac) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let mut frac = frac.trim_end_matches('0').to_string();
    while frac.len() < min {
        frac.push('0');
    }
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    Ok(if frac.is_empty() { format!("{sign}{grouped}") } else { format!("{sign}{grouped}.{frac}") })
}

/// (0024) A number's (or a boolean's) methods: `toFixed`, `toPrecision`,
/// `toExponential`, `toString(radix)`, `toLocaleString`, `valueOf`.
pub(crate) fn call_number_method(receiver: &Value, method: &str, args: &[Value]) -> Result<Option<Value>> {
    let x = match receiver {
        Value::Int(n) => *n as f64,
        Value::Float(f) => *f,
        Value::Bool(b) => {
            return Ok(Some(match method {
                "valueOf" => Value::Bool(*b),
                _ => Value::String(Arc::from(if *b { "true" } else { "false" })),
            }))
        }
        _ => return Ok(None),
    };
    let arg = |i: usize| match args.get(i) {
        None | Some(Value::Undefined) => None,
        Some(v) => Some(v.to_number()),
    };
    let digits = |v: Option<f64>, lo: f64, what: &str| -> Result<Option<usize>> {
        match v {
            None => Ok(None),
            Some(d) => {
                let d = if d.is_nan() { 0.0 } else { d.trunc() };
                if !(lo..=100.0).contains(&d) {
                    return Err(ZapcodeError::RangeError(format!("{what} argument must be between {lo} and 100")));
                }
                Ok(Some(d as usize))
            }
        }
    };
    let s = match method {
        "valueOf" => return Ok(Some(receiver.clone())),
        "toFixed" => {
            let f = digits(arg(0), 0.0, "toFixed() digits")?.unwrap_or(0);
            to_fixed(x, f)
        }
        "toPrecision" => match arg(0) {
            None => crate::value::js_number(x),
            Some(_) if !x.is_finite() => crate::value::js_number(x),
            p => to_precision(x, digits(p, 1.0, "toPrecision()")?.unwrap_or(1)),
        },
        "toExponential" => {
            let f = arg(0);
            if !x.is_finite() {
                crate::value::js_number(x)
            } else {
                to_exponential(x, digits(f, 0.0, "toExponential()")?)
            }
        }
        "toString" => {
            let r = arg(0).map_or(10.0, f64::trunc);
            if !(2.0..=36.0).contains(&r) {
                return Err(ZapcodeError::RangeError("toString() radix argument must be between 2 and 36".to_string()));
            }
            to_radix(x, r as u32)
        }
        "toLocaleString" => to_locale(x, args.get(1))?,
        _ => return Ok(None),
    };
    Ok(Some(Value::String(Arc::from(s.as_str()))))
}

/// (0025) `JSON.stringify(v)` without running anything (for `console.log`'s
/// `%j`): data properties only; a cycle is `"[Circular]"`, as node writes it.
pub(crate) fn json_plain(v: &Value) -> Option<String> {
    fn go(v: &Value, out: &mut String, path: &mut Vec<usize>) -> bool {
        match v {
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Int(n) => out.push_str(&n.to_string()),
            Value::Float(f) if f.is_finite() => out.push_str(&crate::value::js_number(*f)),
            Value::Float(_) => out.push_str("null"),
            Value::String(s) => out.push_str(&json_quote(s)),
            Value::Map(_) => out.push_str("{}"),
            Value::Array(a) => {
                if path.contains(&a.addr()) {
                    return false;
                }
                path.push(a.addr());
                out.push('[');
                for (i, x) in a.to_vec().iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if !go(x, out, path) {
                        out.push_str("null");
                    }
                }
                out.push(']');
                path.pop();
            }
            Value::Object(o) if o.borrow().class().is_none() => {
                if path.contains(&o.addr()) {
                    return false;
                }
                path.push(o.addr());
                out.push('{');
                let mut first = true;
                let entries: Vec<(Arc<str>, Value)> = o.borrow().enumerable().map(|(k, v)| (k.clone(), v.clone())).collect();
                for (k, x) in entries {
                    let mut item = String::new();
                    if go(&x, &mut item, path) {
                        if !first {
                            out.push(',');
                        }
                        first = false;
                        out.push_str(&json_quote(&k));
                        out.push(':');
                        out.push_str(&item);
                    }
                }
                out.push('}');
                path.pop();
            }
            _ => return false,
        }
        true
    }
    let mut out = String::new();
    let mut path = Vec::new();
    let circular = std::cell::Cell::new(false);
    let _ = &circular;
    if go(v, &mut out, &mut path) {
        Some(out)
    } else if matches!(v, Value::Array(_) | Value::Object(_)) {
        Some("[Circular]".to_string())
    } else {
        None
    }
}

/// (0025) A value's own enumerable string-keyed data properties (an
/// array's elements and other properties, a string's characters, an
/// object's or a function's own).
pub(crate) fn own_data_entries(v: &Value) -> Vec<(Arc<str>, Value)> {
    match v {
        Value::Array(a) => a
            .own_keys()
            .into_iter()
            .map(|k| {
                let x = if crate::value::is_index_key(&k) { a.get(k.parse().unwrap_or(0)).unwrap_or_default() } else { a.props().and_then(|p| p.borrow().get(&k).cloned()).unwrap_or_default() };
                (k, x)
            })
            .collect(),
        Value::String(s) => (0..crate::utf16::len(s)).map(|i| (Arc::from(i.to_string().as_str()), Value::String(Arc::from(crate::utf16::slice(s, i, i + 1).as_str())))).collect(),
        // (0036) A typed array's elements first.
        Value::Object(o) if super::binary::typed_count(v).is_some() => {
            let items = super::binary::typed_items(v).unwrap_or_default();
            items.into_iter().enumerate().map(|(i, x)| (Arc::from(i.to_string().as_str()), x)).chain(o.borrow().enumerable().map(|(k, x)| (k.clone(), x.clone()))).collect()
        }
        Value::Object(o) => o.borrow().enumerable().map(|(k, x)| (k.clone(), x.clone())).collect(),
        // (0028) Not its `prototype` (not enumerable).
        // (0032) Its own enumerable data ones.
        Value::Function(f) => f.props().map(|p| p.borrow().enumerable().filter(|(k, _)| p.borrow().accessor(k).is_none()).map(|(k, x)| (k.clone(), x.clone())).collect()).unwrap_or_default(),
        // (0026) A Set's or Map's own properties (a subclass's fields).
        Value::Map(m) => m.borrow().props.as_ref().map(|p| p.borrow().enumerable().map(|(k, x)| (k.clone(), x.clone())).collect()).unwrap_or_default(),
        _ => Vec::new(),
    }
}
