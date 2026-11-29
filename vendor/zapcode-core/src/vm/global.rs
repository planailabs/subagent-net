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

/// (0029) The globals node has as accessors of the global object.
const ACCESSORS: [&str; 3] = ["performance", "navigator", "crypto"];

/// A name `Object.keys(globalThis)` lists (not the host's internals).
fn listed(name: &str) -> bool {
    !name.starts_with("__")
}

impl Vm {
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

    /// `globalThis[name]`, if it has it.
    pub(crate) fn global_get(&self, name: &str) -> Option<Value> {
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
        match self.var_slot(name) {
            Some(i) if !self.frames.is_empty() => self.frames[0].set_local(i, v.clone()),
            _ => {
                self.globals.insert(name.to_string(), v.clone());
            }
        }
        if listed(name) && !self.is_builtin_name(name) {
            let old = obj.borrow_mut().insert(Arc::from(name), v);
            drop(old);
        }
        Ok(())
    }

    /// `name in globalThis`.
    pub(crate) fn global_has(&self, name: &str) -> bool {
        self.var_slot(name).is_some() || (self.globals.contains_key(name) && !self.program.lexical_names.iter().any(|n| n == name))
    }

    /// `delete globalThis[name]`: one assigned through it goes (a `var`, a
    /// function and the built-ins stay, as in JavaScript); `true` if it went.
    pub(crate) fn global_delete(&mut self, obj: &ObjectRef, name: &str) -> bool {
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
        let names: Vec<String> = self.program.var_names.iter().filter(|n| listed(n)).cloned().collect();
        for n in names {
            if let Some(x) = self.global_get(&n) {
                listed_props.push((Arc::from(n.as_str()), x));
            }
        }
        let lexical = &self.program.lexical_names;
        let mut own: Vec<(&String, &Value)> = self.globals.iter().filter(|(k, v)| listed(k) && !lexical.contains(k) && !matches!(v, Value::Uninit) && !(Self::BUILTIN_GLOBAL_NAMES.contains(&k.as_str()) && super::is_builtin_global(v))).collect();
        own.sort_by(|a, b| a.0.cmp(b.0));
        listed_props.extend(own.into_iter().map(|(k, x)| (Arc::from(k.as_str()), x.clone())));
        // The built-ins: not enumerable (and `undefined`, `NaN`, `Infinity` not writable either).
        let hidden: Vec<(Arc<str>, Value)> = Self::BUILTIN_GLOBAL_NAMES
            .iter()
            .filter(|n| listed(n) && !listed_props.iter().any(|(k, _)| k.as_ref() == **n))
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
            if ACCESSORS.contains(&k.as_ref()) && d.accessor(&k).is_none_or(|a| matches!(&a.get, Some(Value::BuiltinMethod { object_name, .. }) if object_name.as_ref() == "__globalget__")) {
                if d.accessor(&k).is_none() {
                    let old = d.insert(k.clone(), Value::Undefined);
                    drop(old);
                    d.define_accessor(k.clone(), Value::BuiltinMethod { object_name: Arc::from("__globalget__"), method_name: Arc::from(format!("get {k}").as_str()) }, false);
                    if k.as_ref() == "performance" {
                        d.define_accessor(k.clone(), Value::BuiltinMethod { object_name: Arc::from("__globalset__"), method_name: Arc::from(format!("set {k}").as_str()) }, true);
                    }
                }
                continue;
            }
            let old = d.insert(k, x);
            drop(old);
        }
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
