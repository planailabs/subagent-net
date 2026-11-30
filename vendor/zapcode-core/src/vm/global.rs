//! (0026) `globalThis` (and node's `global`): the script's own globals as
//! an object. Its properties are the built-ins, the program's top-level
//! `var`s and functions (as JavaScript puts them there; its top-level
//! `let`, `const` and classes are not), and what is assigned through it,
//! which a plain name then reads (`globalThis.x = 1; x`). Nothing of the
//! host is there: the VM has no other globals.
//!
//! Reads, writes, `in` and `delete` through it reach the globals
//! themselves. Each time the script names it, the object's own properties
//! are made afresh from them (all but the built-ins, which are not
//! enumerable in JavaScript either, and the host's `__…` internals), so
//! `Object.keys`, spread and the like list what it holds.

use std::sync::Arc;


use super::{builtins, Vm};
use crate::value::{ObjectRef, Value};

/// Whether `v` is the global object.
pub(crate) fn is_global(v: &Value) -> bool {
    matches!(v, Value::Object(_)) && builtins::builtin_name(v).as_deref() == Some("globalThis")
}

/// (0029) The globals node has as accessors of the global object; (0034)
/// `process` and `Buffer` too (node's `get`/`set`, a host's globals).
const ACCESSORS: [&str; 5] = ["performance", "navigator", "crypto", "process", "Buffer"];

/// (0034) node 22's own keys of the global object, in its order.
const NODE_ORDER: &[&str] = &[
    "Object", "Function", "Array", "Number", "parseFloat", "parseInt", "Infinity", "NaN", "undefined", "Boolean", "String", "Symbol", "Date", "Promise", "RegExp", "Error", "AggregateError", "EvalError", "RangeError", "ReferenceError", "SyntaxError", "TypeError", "URIError", "globalThis", "JSON", "Math", "Intl", "ArrayBuffer", "Atomics", "Uint8Array", "Int8Array", "Uint16Array", "Int16Array", "Uint32Array", "Int32Array", "Float32Array", "Float64Array", "Uint8ClampedArray", "BigUint64Array", "BigInt64Array", "DataView", "Map", "BigInt", "Set", "WeakMap", "WeakSet", "Proxy", "Reflect", "FinalizationRegistry", "WeakRef", "decodeURI", "decodeURIComponent", "encodeURI", "encodeURIComponent", "escape", "unescape", "eval", "isFinite", "isNaN", "console", "process", "global", "Buffer", "clearImmediate", "setImmediate", "URL", "URLSearchParams", "DOMException", "AbortController", "AbortSignal", "Event", "EventTarget", "TextEncoder", "TextDecoder", "TransformStream", "TransformStreamDefaultController", "WritableStream", "WritableStreamDefaultController", "WritableStreamDefaultWriter", "ReadableStream", "ReadableStreamDefaultReader", "ReadableStreamBYOBReader", "ReadableStreamBYOBRequest", "ReadableByteStreamController", "ReadableStreamDefaultController", "ByteLengthQueuingStrategy", "CountQueuingStrategy", "TextEncoderStream", "TextDecoderStream", "CompressionStream", "DecompressionStream", "clearInterval", "clearTimeout", "setInterval", "setTimeout", "queueMicrotask", "structuredClone", "atob", "btoa", "BroadcastChannel", "MessageChannel", "MessagePort", "Blob", "File", "Performance", "PerformanceEntry", "PerformanceMark", "PerformanceMeasure", "PerformanceObserver", "PerformanceObserverEntryList", "PerformanceResourceTiming", "performance", "fetch", "FormData", "Headers", "Request", "Response", "MessageEvent", "WebSocket", "Iterator", "SharedArrayBuffer", "WebAssembly", "Navigator", "navigator", "crypto", "Crypto", "CryptoKey", "SubtleCrypto", "CustomEvent",
];

impl Vm {
    /// A name `Object.keys(globalThis)` lists (not the host's internals).
    fn listed(&self, name: &str) -> bool {
        if self.program.script_span.is_some() {
            !self.host_private(name)
        } else {
            !name.starts_with("__")
        }
    }

    /// (0036) Whether `name` is the host's own, which the program's own
    /// code (after its `//# script` line) doesn't see: a `__…` name of the
    /// prelude's top level (its `var`s, functions, `let`s, `const`s and
    /// classes) or of the VM's own globals. The global object doesn't have
    /// it (`in`, reads, keys, descriptors): what the script puts there of
    /// that name is its own property.
    pub(crate) fn host_private(&self, name: &str) -> bool {
        self.program.script_span.is_some()
            && name.starts_with("__")
            && self
                .program
                .host_names
                .get_or_init(|| {
                    let p = &self.program;
                    p.var_names.iter().chain(&p.lexical_names).map(String::as_str).chain(Self::BUILTIN_GLOBAL_NAMES.iter().copied()).chain(super::timers::FUNCTIONS.iter().copied()).filter(|n| n.starts_with("__")).map(str::to_string).collect()
                })
                .contains(name)
    }

    /// The top-level frame's slot of the `var` (or function) `name`.
    fn var_slot(&self, name: &str) -> Option<usize> {
        if !self.program.var_names.iter().any(|n| n == name) {
            return None;
        }
        self.program.local_names.iter().position(|n| n == name)
    }

    fn is_builtin_name(&self, name: &str) -> bool {
        Self::BUILTIN_GLOBAL_NAMES.contains(&name) && self.globals.get(name).is_some_and(super::is_builtin_global)
    }

    /// `globalThis[name]`, if it has it. (0036) The host's own names it
    /// hasn't (`host_global`).
    pub(crate) fn global_get(&self, name: &str) -> Option<Value> {
        if self.host_private(name) {
            return None;
        }
        self.host_global(name)
    }

    /// (0036) The global `name` (the host's own too).
    pub(crate) fn host_global(&self, name: &str) -> Option<Value> {
        if let Some(i) = self.var_slot(name) {
            return self.frames.first().map(|f| match f.local(i) {
                Value::Uninit => Value::Undefined,
                v => v,
            });
        }
        if self.program.lexical_names.iter().any(|n| n == name) {
            return None;
        }
        self.globals.get(name).filter(|v| !matches!(v, Value::Uninit)).cloned()
    }

    /// `globalThis[name] = v`: the global (a `var`'s slot, or one of its own).
    pub(crate) fn global_set(&mut self, obj: &ObjectRef, name: &str, v: Value) -> crate::error::Result<()> {
        // (0033) A lazy global made (or assigned): a data property where it is.
        if self.lazy_pending(name) {
            self.lazy_settle(name, v);
            return Ok(());
        }
        if obj.borrow().has_own(name) && !obj.borrow().is_writable(name, false) {
            return Err(crate::error::ZapcodeError::TypeError(format!("Cannot assign to read only property '{name}' of object '#<Object>'")));
        }
        // (0036) One of the host's names: the script's own property.
        if self.host_private(name) {
            let old = obj.borrow_mut().insert(Arc::from(name), v);
            drop(old);
            return Ok(());
        }
        match self.var_slot(name) {
            Some(i) if !self.frames.is_empty() => self.frames[0].set_local(i, v.clone()),
            _ => {
                self.globals.insert(name.to_string(), v.clone());
            }
        }
        if self.listed(name) && !self.is_builtin_name(name) {
            let old = obj.borrow_mut().insert(Arc::from(name), v);
            drop(old);
        }
        Ok(())
    }

    /// `name in globalThis`.
    pub(crate) fn global_has(&self, name: &str) -> bool {
        // (0036) Not the host's own (the object's own, if the script made it).
        if self.host_private(name) {
            return false;
        }
        self.var_slot(name).is_some() || (self.globals.contains_key(name) && !self.program.lexical_names.iter().any(|n| n == name))
    }

    /// `delete globalThis[name]`: one assigned through it goes (a `var`, a
    /// function and the built-ins stay, as in JavaScript); `true` if it went.
    pub(crate) fn global_delete(&mut self, obj: &ObjectRef, name: &str) -> bool {
        // (0036) The script's own property of one of the host's names.
        if self.host_private(name) {
            let old = obj.borrow_mut().remove(name);
            drop(old);
            return true;
        }
        if self.var_slot(name).is_some() || self.is_builtin_name(name) {
            return false;
        }
        let old = (self.globals.remove(name), obj.borrow_mut().remove(name));
        drop(old);
        true
    }

    /// The global object, its own properties brought up to date with the
    /// globals (what the script defined on it itself is kept).
    pub(crate) fn global_object(&mut self, v: Value) -> Value {
        let Value::Object(o) = &v else { return v };
        let mut listed_props: Vec<(Arc<str>, Value)> = Vec::new();
        // node's own enumerable globals first (those there are here), in its order.
        // (0028) `performance` and `crypto` too (node's `fetch` isn't
        // here), (0029) and a host's `navigator`.
        for n in ["global", "clearImmediate", "setImmediate", "clearInterval", "clearTimeout", "setInterval", "setTimeout", "queueMicrotask", "structuredClone", "atob", "btoa", "performance", "navigator", "crypto"] {
            if let Some(x) = self.global_get(n) {
                listed_props.push((Arc::from(n), x));
            }
        }
        let names: Vec<String> = self.program.var_names.iter().filter(|n| self.listed(n)).cloned().collect();
        for n in names {
            if let Some(x) = self.global_get(&n) {
                listed_props.push((Arc::from(n.as_str()), x));
            }
        }
        let lexical = &self.program.lexical_names;
        let mut own: Vec<(&String, &Value)> = self.globals.iter().filter(|(k, v)| self.listed(k) && !lexical.contains(k) && !matches!(v, Value::Uninit) && !(Self::BUILTIN_GLOBAL_NAMES.contains(&k.as_str()) && super::is_builtin_global(v))).collect();
        own.sort_by(|a, b| a.0.cmp(b.0));
        listed_props.extend(own.into_iter().map(|(k, x)| (Arc::from(k.as_str()), x.clone())));
        // The built-ins: not enumerable (and `undefined`, `NaN`, `Infinity` not writable either).
        let hidden: Vec<(Arc<str>, Value)> = Self::BUILTIN_GLOBAL_NAMES
            .iter()
            .filter(|n| self.listed(n) && !listed_props.iter().any(|(k, _)| k.as_ref() == **n))
            .filter_map(|n| self.globals.get(*n).filter(|x| super::is_builtin_global(x)).map(|x| (Arc::from(*n), x.clone())))
            .collect();
        let mut d = o.borrow_mut();
        if d.get("NaN").is_none() {
            for (k, x) in [("undefined", Value::Undefined), ("NaN", Value::Float(f64::NAN)), ("Infinity", Value::Float(f64::INFINITY))] {
                d.insert(Arc::from(k), x);
                d.hide(Arc::from(k));
                d.set_attributes(&Arc::from(k), false, false, false);
            }
            d.set_symbol(Arc::from(crate::value::TO_STRING_TAG), Value::String(Arc::from("global")));
            d.hide_symbol(Arc::from(crate::value::TO_STRING_TAG));
        }
        for (k, x) in hidden {
            if !d.has_own(&k) {
                d.insert(k.clone(), x);
                d.hide(k);
            }
        }
        for (k, x) in listed_props {
            // (0029) node's accessors (`get performance`, …): what they
            // give is the global's (reads through it are the global's).
            if ACCESSORS.contains(&k.as_ref()) && d.accessor(&k).is_none_or(|a| matches!(&a.get, Some(Value::BuiltinMethod { object_name, .. }) if super::builtin_base(object_name) == "__globalget__")) {
                if d.accessor(&k).is_none() {
                    let old = d.insert(k.clone(), Value::Undefined);
                    drop(old);
                    // (0034) `process`'s and `Buffer`'s are named `get` and `set`.
                    let plain = matches!(k.as_ref(), "process" | "Buffer");
                    let (get, set) = if plain { (Arc::from(format!("__globalget__@{k}").as_str()), Arc::from(format!("__globalset__@{k}").as_str())) } else { (Arc::from("__globalget__"), Arc::from("__globalset__")) };
                    d.define_accessor(k.clone(), Value::BuiltinMethod { object_name: get, method_name: Arc::from(if plain { "get".to_string() } else { format!("get {k}") }.as_str()) }, false);
                    if k.as_ref() == "performance" || plain {
                        d.define_accessor(k.clone(), Value::BuiltinMethod { object_name: set, method_name: Arc::from(if plain { "set".to_string() } else { format!("set {k}") }.as_str()) }, true);
                    }
                    if plain {
                        d.hide(k.clone());
                    }
                }
                continue;
            }
            let old = d.insert(k, x);
            drop(old);
        }
        // (0034) node's globals in node's order (`Reflect.ownKeys(globalThis)`),
        // the host's and the script's own after them.
        d.rank_keys(|k| NODE_ORDER.iter().position(|n| *n == k));
        drop(d);
        v
    }

    /// (0033) The global object's own getter of `name` (and the object),
    /// if it has one and no global of that name is there.
    pub(crate) fn global_getter(&self, name: &str) -> Option<(Value, Value)> {
        if self.globals.contains_key(name) || self.var_slot(name).is_some() {
            return None;
        }
        let g = self.globals.get("globalThis")?.clone();
        let Value::Object(o) = &g else { return None };
        let f = o.borrow().accessor(name).and_then(|a| a.get.clone())?;
        Some((f, g))
    }

    /// (0033) Whether `name` is a lazy global not yet made (`__lazyGlobal`).
    pub(crate) fn lazy_pending(&self, name: &str) -> bool {
        let Some(Value::Object(o)) = self.globals.get("globalThis") else { return false };
        let d = o.borrow();
        matches!(d.accessor(name).and_then(|a| a.set.as_ref()), Some(Value::BuiltinMethod { object_name, .. }) if object_name.as_ref() == super::LAZY_SET)
    }

    /// (0033) The lazy globals not yet made that `Object.<method>(globalThis,
    /// key)` reflects (`getOwnPropertyDescriptor`: the key's, if it is one;
    /// `getOwnPropertyDescriptors`: all).
    pub(crate) fn lazies_of(&self, method: &str, args: &[Value]) -> Vec<String> {
        let Some(Value::Object(o)) = self.globals.get("globalThis") else { return Vec::new() };
        let keys: Vec<String> = match method {
            "getOwnPropertyDescriptor" => match args.get(1) {
                Some(Value::String(k)) => vec![k.to_string()],
                _ => Vec::new(),
            },
            _ => o.borrow().keys().map(|k| k.to_string()).collect(),
        };
        keys.into_iter().filter(|k| self.lazy_pending(k)).collect()
    }

    /// (0033) A lazy global made (or assigned): a data property of `v`
    /// (writable, configurable, not enumerable, as node's).
    pub(crate) fn lazy_settle(&mut self, name: &str, v: Value) {
        if let Some(Value::Object(o)) = self.globals.get("globalThis").cloned() {
            if self.lazy_pending(name) {
                o.borrow_mut().settle_accessor(name, v);
            }
        }
    }

    /// A global the script defined on the global object itself
    /// (`Object.defineProperty(globalThis, …)`), read as a plain name.
    pub(crate) fn global_own(&self, name: &str) -> Option<Value> {
        let g = self.globals.get("globalThis")?;
        let Value::Object(o) = g else { return None };
        o.borrow().get(name).cloned()
    }

    /// `name = v` of a global that is the global object's own property
    /// only: a `TypeError` if it isn't writable (`Some(Err)`), else set
    /// (`Some(Ok)`); `None` if it is none.
    pub(crate) fn global_own_set(&mut self, name: &str, v: &Value) -> Option<crate::error::Result<()>> {
        let Some(Value::Object(o)) = self.globals.get("globalThis").cloned() else { return None };
        if !o.borrow().has_own(name) {
            return None;
        }
        // (0033) A lazy global assigned before it was made.
        if self.lazy_pending(name) {
            self.lazy_settle(name, v.clone());
            return Some(Ok(()));
        }
        if !o.borrow().is_writable(name, false) {
            return Some(Err(crate::error::ZapcodeError::TypeError(format!("Cannot assign to read only property '{name}' of object '#<Object>'"))));
        }
        let old = o.borrow_mut().insert(Arc::from(name), v.clone());
        drop(old);
        Some(Ok(()))
    }
}
