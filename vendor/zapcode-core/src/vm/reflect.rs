//! (0030) The built-ins reflected as node has them: `Object.getOwnPropertyNames`,
//! `Reflect.ownKeys`, `Object.getOwnPropertySymbols`, the descriptors and
//! `hasOwn` of a built-in prototype (`Array.prototype`), namespace (`JSON`,
//! `Reflect`), constructor (`Map`, `String`, `Error`) or function list node's
//! own members, in node's order (`js/members.txt`, made by `js/members.js`
//! in node 22), as far as the VM has them. The prototypes, the error classes
//! and the built-in functions can't be changed (the VM's own decision), so
//! they say so: their members neither writable nor configurable, the objects
//! frozen (`Object.isFrozen`); the namespaces and constructors that are kept
//! (`JSON.x = 1` stays) have node's attributes.

use std::sync::Arc;

use indexmap::IndexMap;

use super::{symbol_property, Got, Vm};
use crate::error::Result;
use crate::value::{ObjectKind, Value};

/// node's members: `name|key:flags …` rows (flags: `w` writable, `e`
/// enumerable, `c` configurable, `f` a function, `g`/`s` an accessor's
/// getter and setter; a key `@@x` is `Symbol.x`).
const MEMBERS: &str = include_str!("js/members.txt");

/// One of node's own members.
struct Member {
    key: Value,
    writable: bool,
    enumerable: bool,
    configurable: bool,
    getter: bool,
    setter: bool,
}

fn members(name: &str) -> Option<Vec<Member>> {
    let line = MEMBERS.lines().find(|l| l.split_once('|').is_some_and(|(n, _)| n == name))?;
    let (_, rows) = line.split_once('|')?;
    Some(
        rows.split(' ')
            .filter(|r| !r.is_empty())
            .filter_map(|r| {
                let (k, f) = r.rsplit_once(':')?;
                let key = match k.strip_prefix("@@") {
                    // (a registered one: `Symbol.for(…)`)
                    Some(s) if s.starts_with("for:") => Value::Symbol(Arc::from(format!("\u{1}for\u{1}{}", &s[4..]).as_str())),
                    Some(s) => Value::Symbol(Arc::from(format!("Symbol.{s}").as_str())),
                    None => Value::String(Arc::from(k)),
                };
                Some(Member { key, writable: f.contains('w'), enumerable: f.contains('e'), configurable: f.contains('c'), getter: f.contains('g'), setter: f.contains('s') })
            })
            .collect(),
    )
}

/// Whether node's built-in `name` has a member `key` of its own (`None`:
/// no table of it).
pub(crate) fn has_member(name: &str, key: &str) -> Option<bool> {
    // A typed array's statics are `%TypedArray%`'s (`Uint8Array.from`).
    if super::binary::is_typed(name) && has_member("TypedArray", key) == Some(true) {
        return Some(true);
    }
    let line = MEMBERS.lines().find(|l| l.split_once('|').is_some_and(|(n, _)| n == name))?;
    let (_, rows) = line.split_once('|')?;
    Some(rows.split(' ').any(|r| r.rsplit_once(':').is_some_and(|(k, _)| k == key)))
}

/// (0032) node's built-in `name`'s own enumerable string-keyed members:
/// each key, and whether it is an accessor's (with a getter, a setter).
pub(crate) fn enumerable_members(name: &str) -> Vec<(String, Option<(bool, bool)>)> {
    members(name)
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.enumerable)
        .filter_map(|m| match m.key {
            Value::String(k) => Some((k.to_string(), (m.getter || m.setter).then_some((m.getter, m.setter)))),
            _ => None,
        })
        .collect()
}

/// (0031) Whether node's built-in `name` has a function `key` of its own
/// (a method, not an accessor).
pub(crate) fn member_function(name: &str, key: &str) -> bool {
    let Some(line) = MEMBERS.lines().find(|l| l.split_once('|').is_some_and(|(n, _)| n == name)) else { return false };
    let Some((_, rows)) = line.split_once('|') else { return false };
    rows.split(' ').any(|r| r.rsplit_once(':').is_some_and(|(k, f)| k == key && f.contains('f')))
}

/// (0033) Whether `key` is a getter of the built-in `name` (node's table:
/// `get buffer` of `TypedArray.prototype`, `get size` of `Map.prototype`).
pub(crate) fn member_getter(name: &str, key: &str) -> bool {
    let Some(line) = MEMBERS.lines().find(|l| l.split_once('|').is_some_and(|(n, _)| n == name)) else { return false };
    let Some((_, rows)) = line.split_once('|') else { return false };
    rows.split(' ').any(|r| r.rsplit_once(':').is_some_and(|(k, f)| k == key && f.contains('g')))
}

/// What a built-in subject is: its name in the table, and whether it is
/// one that can't be changed.
pub(crate) fn builtin_subject(v: &Value) -> Option<(String, bool)> {
    match v {
        Value::Object(o) => {
            if let Some(n) = o.builtin_identity() {
                if let Some(class) = n.strip_prefix("class ") {
                    return Some((class.to_string(), true));
                }
                let frozen = n.ends_with(".prototype");
                return Some((n.to_string(), frozen));
            }
            None
        }
        Value::BuiltinMethod { object_name, method_name } if object_name.as_ref() == "__global__" => Some((method_name.to_string(), true)),
        // (0035) A static function of node's tables (`URL.createObjectURL`).
        Value::BuiltinMethod { object_name, method_name } if super::STATIC_FN_PROTOS.contains(&(object_name.as_ref(), method_name.as_ref())) => Some((format!("{}.{method_name}", super::static_owner(object_name)), true)),
        Value::BuiltinMethod { .. } => Some((String::new(), true)),
        _ => None,
    }
}

/// What node has that the VM gives no value of where it is read: a
/// prototype's `length` (`Array.prototype` is an array), a built-in's
/// `name` and `length`, its `Symbol.toStringTag`, `Array.prototype`'s
/// `Symbol.unscopables`.
fn fallback(name: &str, key: &Value) -> Value {
    let proto = name.strip_suffix(".prototype");
    match key {
        Value::String(k) if k.as_ref() == "length" => Value::Int(if proto.is_some() { 0 } else { super::builtin_length("__global__", name) }),
        Value::String(k) if k.as_ref() == "name" => Value::String(Arc::from(if proto.is_some() { "" } else { name.rsplit('.').next().unwrap_or(name) })),
        Value::Symbol(s) if s.as_ref() == crate::value::TO_STRING_TAG => Value::String(Arc::from(proto.unwrap_or(name))),
        Value::Symbol(s) if s.as_ref() == "Symbol.unscopables" && name == "Array.prototype" => {
            let mut d = crate::value::ObjectData::new(IndexMap::new(), Some(Value::Null));
            for k in ["at", "copyWithin", "entries", "fill", "find", "findIndex", "findLast", "findLastIndex", "flat", "flatMap", "includes", "keys", "toReversed", "toSorted", "toSpliced", "values"] {
                d.insert(Arc::from(k), Value::Bool(true));
            }
            Value::Object(crate::value::ObjectRef::new(d))
        }
        _ => Value::Undefined,
    }
}

/// An own member found: its key, and either its value or its accessor.
pub(crate) struct Own {
    pub(crate) key: Value,
    pub(crate) value: Value,
    pub(crate) get: Option<Value>,
    pub(crate) set: Option<Value>,
    writable: bool,
    pub(crate) enumerable: bool,
    configurable: bool,
}

fn key_text(k: &Value) -> String {
    match k {
        Value::Symbol(s) => format!("[{}]", crate::value::symbol_description(s).unwrap_or_default()),
        other => other.to_js_string(),
    }
}

impl Vm {
    /// The own members of a built-in, in node's order.
    fn builtin_own(&mut self, subject: &Value, name: &str, frozen: bool) -> Result<Vec<Own>> {
        let mut out: Vec<Own> = Vec::new();
        // (0034) `crypto` has none of its own (they are `Crypto.prototype`'s).
        if name == "crypto" {
            return Ok(out);
        }
        let table = members(name).unwrap_or_else(|| {
            // (0033) The global object is no function: none.
            if name == "globalThis" {
                return Vec::new();
            }
            // (0034) A prototype of none of them (`setTimeout.prototype`): its `constructor`.
            if name.ends_with(".prototype") {
                return vec![Member { key: Value::String(Arc::from("constructor")), writable: true, enumerable: false, configurable: true, getter: false, setter: false }];
            }
            // A built-in function of none of node's tables: its `length` and `name`.
            ["length", "name"].iter().map(|k| Member { key: Value::String(Arc::from(*k)), writable: false, enumerable: false, configurable: true, getter: false, setter: false }).collect()
        });
        let own_data = |k: &Value| -> bool {
            match (subject, k) {
                (Value::Object(o), Value::String(s)) => o.borrow().has_own(s),
                (Value::Object(o), Value::Symbol(s)) => o.borrow().symbol(s).is_some(),
                _ => false,
            }
        };
        for m in table {
            self.tracker.check_time(&self.limits)?;
            let (w, c) = (m.writable && !frozen, m.configurable && !frozen);
            if m.getter || m.setter {
                // (node's getters of registered symbols are plain `get`s: `setTimeout`'s.)
                let shown = match &m.key {
                    Value::Symbol(s) if s.starts_with("\u{1}for\u{1}") => String::new(),
                    k => key_text(k),
                };
                let get = m.getter.then(|| super::builtin_method("__builtinget__", format!("get {shown}").trim_end()));
                let set = m.setter.then(|| super::builtin_method("__builtinset__", &format!("set {shown}")));
                // (0034) `Function.prototype`'s `arguments` and `caller`: V8's
                // `%ThrowTypeError%` (no name), getter and setter both.
                let (get, set) = if name == "Function.prototype" && matches!(&m.key, Value::String(k) if matches!(k.as_ref(), "arguments" | "caller")) {
                    (Some(super::builtin_method("__thrower__", "")), Some(super::builtin_method("__thrower__", "")))
                } else {
                    (get, set)
                };
                out.push(Own { key: m.key, value: Value::Undefined, get, set, writable: false, enumerable: m.enumerable, configurable: c });
                continue;
            }
            // A script's own value of it (on a namespace that is kept: an
            // assignment keeps a member's attributes, as JavaScript's).
            let value = if own_data(&m.key) {
                match (subject, &m.key) {
                    (Value::Object(o), Value::String(k)) => o.borrow().get(k).cloned().unwrap_or_default(),
                    (Value::Object(o), Value::Symbol(k)) => o.borrow().symbol(k).cloned().unwrap_or_default(),
                    _ => Value::Undefined,
                }
            } else {
                match &m.key {
                    Value::Symbol(s) => symbol_property(subject, s),
                    Value::String(k) => match self.get_property(subject, k)? {
                        Got::Value(v) => v,
                        Got::Getter(_) => Value::Undefined,
                    },
                    _ => Value::Undefined,
                }
            };
            let value = match (value, &m.key) {
                (Value::Undefined, k) => fallback(name, k),
                (v, _) => v,
            };
            if matches!(value, Value::Undefined) {
                continue;
            }
            out.push(Own { key: m.key, value, get: None, set: None, writable: w, enumerable: m.enumerable, configurable: c });
        }
        Ok(out)
    }

    /// (0036) A built-in's own members, as `Reflect.ownKeys` and the
    /// descriptors have them (`None`: not one): what `showHidden` shows.
    pub(crate) fn builtin_members(&mut self, subject: &Value) -> Result<Option<Vec<Own>>> {
        let Some((name, frozen)) = builtin_subject(subject) else { return Ok(None) };
        if let Value::Object(o) = subject {
            if matches!(o.borrow().kind(), ObjectKind::Class(_)) && !name.ends_with("Error") {
                return Ok(None);
            }
        }
        self.members_of(subject, &name, frozen).map(Some)
    }

    /// node's members of the built-in `name`, and (after them) what the
    /// object has of its own besides.
    fn members_of(&mut self, subject: &Value, name: &str, frozen: bool) -> Result<Vec<Own>> {
        let subject = subject.clone();
        let mut own = self.builtin_own(&subject, name, frozen)?;
        // The rest: what the object has of its own besides (a kept
        // namespace's script-set members, an error prototype's).
        if let Value::Object(o) = &subject {
            let d = super::objects::descriptors(&subject);
            if let Value::Object(m) = &d {
                let b = m.borrow();
                for (k, v) in b.iter() {
                    if own.iter().any(|x| matches!(&x.key, Value::String(s) if s == k)) {
                        continue;
                    }
                    let flag = |f: &str| matches!(&v, Value::Object(dd) if matches!(dd.borrow().get(f), Some(Value::Bool(true))));
                    let field = |f: &str| match &v {
                        Value::Object(dd) => dd.borrow().get(f).cloned(),
                        _ => None,
                    };
                    let accessor = field("get").is_some() || field("set").is_some();
                    own.push(Own {
                        key: Value::String(k.clone()),
                        value: field("value").unwrap_or_default(),
                        get: field("get").filter(|_| accessor),
                        set: field("set").filter(|_| accessor),
                        writable: flag("writable") && !frozen,
                        enumerable: flag("enumerable"),
                        configurable: flag("configurable") && !frozen,
                    });
                }
            }
            for s in o.borrow().own_symbols() {
                if own.iter().any(|x| matches!(&x.key, Value::Symbol(t) if *t == s)) {
                    continue;
                }
                let value = o.borrow().symbol(&s).cloned().unwrap_or_default();
                own.push(Own { key: Value::Symbol(s), value, get: None, set: None, writable: !frozen, enumerable: false, configurable: !frozen });
            }
        }
        Ok(own)
    }

    /// (0030) `Object.getOwnPropertyNames`, `Reflect.ownKeys`,
    /// `Object.getOwnPropertySymbols`, the descriptors, `hasOwn` and
    /// `hasOwnProperty`, and `isFrozen`/`isSealed`/`isExtensible`, of a
    /// built-in: node's members (`None`: not one, or the VM's own answer).
    pub(crate) fn builtin_reflect(&mut self, object: &str, method: &str, receiver: Option<&Value>, args: &[Value]) -> Result<Option<Value>> {
        let subject = if object == "Object.prototype" { receiver.cloned().unwrap_or_default() } else { args.first().cloned().unwrap_or_default() };
        let wanted = matches!(
            (object, method),
            ("Object", "getOwnPropertyNames" | "getOwnPropertySymbols" | "getOwnPropertyDescriptor" | "getOwnPropertyDescriptors" | "hasOwn" | "isFrozen" | "isSealed" | "isExtensible")
                | ("Reflect", "ownKeys" | "getOwnPropertyDescriptor" | "isExtensible")
                | ("Object.prototype", "hasOwnProperty")
        );
        if !wanted {
            return Ok(None);
        }
        let Some((name, frozen)) = builtin_subject(&subject) else { return Ok(None) };
        // A class of the script's (or a function) isn't one.
        if let Value::Object(o) = &subject {
            if matches!(o.borrow().kind(), ObjectKind::Class(_)) && !name.ends_with("Error") {
                return Ok(None);
            }
        }
        match method {
            "isFrozen" | "isSealed" if frozen => return Ok(Some(Value::Bool(true))),
            "isExtensible" if frozen => return Ok(Some(Value::Bool(false))),
            "isFrozen" | "isSealed" | "isExtensible" => return Ok(None),
            _ => {}
        }
        let own = self.members_of(&subject, &name, frozen)?;
        self.tracker.track_allocations(&self.limits, own.len() + 1)?;
        let descriptor = |x: &Own| -> Value {

            let mut m: IndexMap<Arc<str>, Value> = IndexMap::new();
            if x.get.is_some() || x.set.is_some() {
                m.insert(Arc::from("get"), x.get.clone().unwrap_or_default());
                m.insert(Arc::from("set"), x.set.clone().unwrap_or_default());
            } else {
                m.insert(Arc::from("value"), x.value.clone());
                m.insert(Arc::from("writable"), Value::Bool(x.writable));
            }
            m.insert(Arc::from("enumerable"), Value::Bool(x.enumerable));
            m.insert(Arc::from("configurable"), Value::Bool(x.configurable));
            Value::object(m)
        };
        let key_arg = if object == "Object.prototype" { args.first() } else { args.get(1) };
        let same = |x: &Own| match (key_arg, &x.key) {
            (Some(Value::Symbol(a)), Value::Symbol(b)) => a == b,
            (Some(Value::Symbol(_)), _) | (_, Value::Symbol(_)) => false,
            (Some(k), Value::String(s)) => k.to_js_string() == s.as_ref(),
            (None, Value::String(s)) => s.as_ref() == "undefined",
            _ => false,
        };
        Ok(Some(match method {
            "getOwnPropertyNames" => Value::array(own.iter().filter(|x| !matches!(x.key, Value::Symbol(_))).map(|x| x.key.clone()).collect()),
            "getOwnPropertySymbols" => Value::array(own.iter().filter(|x| matches!(x.key, Value::Symbol(_))).map(|x| x.key.clone()).collect()),
            "ownKeys" => {
                let mut keys: Vec<Value> = own.iter().filter(|x| !matches!(x.key, Value::Symbol(_))).map(|x| x.key.clone()).collect();
                keys.extend(own.iter().filter(|x| matches!(x.key, Value::Symbol(_))).map(|x| x.key.clone()));
                Value::array(keys)
            }
            "getOwnPropertyDescriptor" => match own.iter().find(|x| same(x)) {
                Some(x) => descriptor(x),
                None => Value::Undefined,
            },
            "getOwnPropertyDescriptors" => {
                let out = crate::value::ObjectRef::from(IndexMap::new());
                for x in own.iter().filter(|x| !matches!(x.key, Value::Symbol(_))) {
                    if let Value::String(k) = &x.key {
                        out.insert(k.clone(), descriptor(x));
                    }
                }
                for x in own.iter() {
                    if let Value::Symbol(s) = &x.key {
                        out.borrow_mut().set_symbol(s.clone(), descriptor(x));
                    }
                }
                Value::Object(out)
            }
            _ => Value::Bool(own.iter().any(|x| same(x))),
        }))
    }
}
