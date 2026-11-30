//! (0025) Property descriptors and integrity: `Object.defineProperty`,
//! `defineProperties`, `getOwnPropertyDescriptor(s)`, `freeze`, `seal`,
//! `preventExtensions` and their tests, with JavaScript's attributes
//! (writable, enumerable, configurable) and V8's `TypeError`s.

use std::sync::Arc;

use indexmap::IndexMap;

use crate::error::{Result, ZapcodeError};
use crate::value::{is_index_key, ObjectRef, Value};

fn type_error(m: String) -> ZapcodeError {
    ZapcodeError::TypeError(m)
}

fn is_object(v: &Value) -> bool {
    matches!(v, Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_) | Value::Generator(_))
}

/// A descriptor as given: each field present or not.
#[derive(Default)]
struct Desc {
    value: Option<Value>,
    writable: Option<bool>,
    get: Option<Value>,
    set: Option<Value>,
    enumerable: Option<bool>,
    configurable: Option<bool>,
}

fn field(d: &ObjectRef, k: &str) -> Option<Value> {
    let o = d.borrow();
    if o.has_own(k) {
        return o.get(k).cloned();
    }
    // Inherited fields count too (a descriptor made by `Object.create`).
    let mut cur = match o.proto_of() {
        crate::value::Proto::Object(p) => Some(p),
        _ => None,
    };
    drop(o);
    let mut n = 0;
    while let Some(p) = cur {
        n += 1;
        if n > crate::sandbox::MAX_VALUE_DEPTH {
            break;
        }
        let b = p.borrow();
        if b.has_own(k) {
            return b.get(k).cloned();
        }
        cur = match b.proto_of() {
            crate::value::Proto::Object(q) => Some(q),
            _ => None,
        };
    }
    None
}

fn to_desc(d: &Value) -> Result<Desc> {
    let shown_d = match d {
        Value::Object(_) => "#<Object>".to_string(),
        other => other.to_js_string(),
    };
    let Value::Object(o) = d else {
        return Err(type_error(format!("Property description must be an object: {}", d.to_js_string())));
    };
    let b = |k: &str| field(o, k).map(|v| v.is_truthy());
    let desc = Desc {
        value: field(o, "value"),
        writable: b("writable"),
        get: field(o, "get"),
        set: field(o, "set"),
        enumerable: b("enumerable"),
        configurable: b("configurable"),
    };
    let callable = |v: &Value| matches!(v, Value::Undefined | Value::Function(_) | Value::BuiltinMethod { .. }) || matches!(v, Value::Object(x) if x.borrow().class().is_some() || x.borrow().bound().is_some());
    if let Some(g) = &desc.get {
        if !callable(g) {
            return Err(type_error(format!("Getter must be a function: {}", g.to_js_string())));
        }
    }
    if let Some(s) = &desc.set {
        if !callable(s) {
            return Err(type_error(format!("Setter must be a function: {}", s.to_js_string())));
        }
    }
    if (desc.get.is_some() || desc.set.is_some()) && (desc.value.is_some() || desc.writable.is_some()) {
        return Err(type_error(format!("Invalid property descriptor. Cannot both specify accessors and a value or writable attribute, {shown_d}")));
    }
    Ok(desc)
}

/// A key as `ToPropertyKey` makes it.
pub(crate) enum Key {
    Str(Arc<str>),
    Sym(Arc<str>),
}

pub(crate) fn key_of(v: &Value) -> Key {
    match v {
        Value::Symbol(s) => Key::Sym(s.clone()),
        Value::String(s) => Key::Str(s.clone()),
        other => Key::Str(Arc::from(other.to_js_string().as_str())),
    }
}

fn shown(k: &Key) -> String {
    match k {
        Key::Str(s) => s.to_string(),
        Key::Sym(s) => Value::Symbol(s.clone()).to_js_string(),
    }
}

/// `Object.defineProperty(o, key, desc)` on an object.
fn define_on_object(o: &ObjectRef, key: &Key, d: Desc) -> Result<()> {
    let (k, sym) = match key {
        Key::Str(s) => (s.clone(), false),
        Key::Sym(s) => (s.clone(), true),
    };
    let mut ob = o.borrow_mut();
    let exists = if sym { ob.symbol(&k).is_some() } else { ob.has_own(&k) };
    let was_accessor = if sym { ob.symbol_accessor(&k).is_some() } else { ob.accessor(&k).is_some() };
    let (cur_w, cur_e, cur_c) = if exists {
        (ob.is_writable(&k, sym), if sym { ob.is_symbol_enumerable(&k) } else { ob.is_enumerable(&k) }, ob.is_configurable(&k, sym))
    } else {
        (false, false, false)
    };
    if !exists && ob.level() >= 1 {
        return Err(type_error(format!("Cannot define property {}, object is not extensible", shown(key))));
    }
    let accessor = d.get.is_some() || d.set.is_some();
    if exists && !cur_c {
        let same = |a: &Option<Value>, b: Option<&Value>| a.as_ref().is_none_or(|x| b.is_some_and(|y| x.strict_eq(y)));
        let bad = d.configurable == Some(true)
            || d.enumerable.is_some_and(|e| e != cur_e)
            || (accessor && !was_accessor)
            || (!accessor && was_accessor && (d.value.is_some() || d.writable.is_some()))
            || (!was_accessor && !cur_w && (d.writable == Some(true) || !same(&d.value, if sym { ob.symbol(&k) } else { ob.get(&k) })));
        if bad {
            return Err(type_error(format!("Cannot redefine property: {}", shown(key))));
        }
    }
    let enumerable = d.enumerable.unwrap_or(exists && cur_e);
    let configurable = d.configurable.unwrap_or(exists && cur_c);
    if accessor || (was_accessor && d.value.is_none() && d.writable.is_none()) {
        let keep = if sym { ob.symbol_accessor(&k).cloned() } else { ob.accessor(&k).cloned() }.unwrap_or_default();
        let get = d.get.or(keep.get).filter(|g| !matches!(g, Value::Undefined));
        let set = d.set.or(keep.set).filter(|s| !matches!(s, Value::Undefined));
        // (0035) A data property made an accessor keeps its place among
        // the keys, as V8's (its value let go).
        if sym {
            if exists && !was_accessor {
                drop(ob.set_symbol(k.clone(), Value::Undefined));
            } else if !exists {
                ob.set_symbol(k.clone(), Value::Undefined);
            }
        } else {
            drop(ob.insert(k.clone(), Value::Undefined));
        }
        for (f, is_setter) in [(get, false), (set, true)] {
            if let Some(f) = f {
                if sym { ob.define_symbol_accessor(k.clone(), f, is_setter) } else { ob.define_accessor(k.clone(), f, is_setter) }
            }
        }
        ob.set_attributes(&k, sym, true, configurable);
    } else {
        let value = d.value.unwrap_or_else(|| if exists && !was_accessor { if sym { ob.symbol(&k).cloned() } else { ob.get(&k).cloned() }.unwrap_or_default() } else { Value::Undefined });
        let writable = d.writable.unwrap_or(exists && !was_accessor && cur_w);
        let old = if sym { ob.set_symbol(k.clone(), value) } else { ob.insert(k.clone(), value) };
        drop(old);
        ob.set_attributes(&k, sym, writable, configurable);
    }
    if sym {
        if enumerable { ob.show_symbol(&k) } else { ob.hide_symbol(k.clone()) }
    } else if enumerable {
        ob.show(&k)
    } else {
        ob.hide(k.clone())
    }
    Ok(())
}

/// `Object.defineProperty(target, key, desc)`.
pub(crate) fn define_property(target: &Value, key: &Value, desc: &Value) -> Result<()> {
    if !is_object(target) {
        return Err(type_error("Object.defineProperty called on non-object".to_string()));
    }
    let d = to_desc(desc)?;
    let key = key_of(key);
    match target {
        Value::Object(o) => define_on_object(o, &key, d),
        Value::Array(a) => {
            let level = a.borrow().level;
            match &key {
                Key::Str(k) if is_index_key(k) => {
                    let i: usize = k.parse().unwrap_or(usize::MAX);
                    if level >= 3 || (i >= a.len() && level >= 1) {
                        return Err(type_error(format!("Cannot redefine property: {k}")));
                    }
                    let mut items = a.borrow_mut();
                    while items.len() <= i {
                        items.push(Value::Hole);
                    }
                    if let Some(v) = d.value {
                        items[i] = v;
                    } else if matches!(items[i], Value::Hole) {
                        items[i] = Value::Undefined;
                    }
                    Ok(())
                }
                Key::Str(k) if k.as_ref() == "length" => {
                    if let Some(v) = d.value {
                        let n = v.to_number();
                        if !(n >= 0.0 && n.fract() == 0.0 && n <= u32::MAX as f64) {
                            return Err(ZapcodeError::RangeError("Invalid array length".to_string()));
                        }
                        a.borrow_mut().resize(n as usize, Value::Hole);
                    }
                    if d.writable == Some(false) {
                        a.borrow_mut().level = 3;
                    }
                    Ok(())
                }
                _ => {
                    if level >= 1 {
                        return Err(type_error(format!("Cannot define property {}, object is not extensible", shown(&key))));
                    }
                    let p = a.borrow_mut().props_mut();
                    define_on_object(&p, &key, d)
                }
            }
        }
        // (0032) In its own object, as any object's (the VM makes its
        // `length`, `name` and `prototype` that object's first).
        Value::Function(f) => {
            // (0031) Its `name` is the one it shows (`[Function: x]`).
            if let (Key::Str(k), Some(Value::String(n))) = (&key, &d.value) {
                if k.as_ref() == "name" {
                    f.borrow_mut().name = Some(n.clone());
                }
            }
            let p = f.props_mut();
            define_on_object(&p, &key, d)
        }
        _ => Ok(()),
    }
}

/// `Object.defineProperties(target, props)` (each own enumerable one).
pub(crate) fn define_properties(target: &Value, props: &Value) -> Result<()> {
    let Value::Object(p) = props else {
        if matches!(props, Value::Undefined | Value::Null) {
            return Err(type_error("Cannot convert undefined or null to object".to_string()));
        }
        return Ok(());
    };
    let entries: Vec<(Arc<str>, Value)> = p.borrow().enumerable().map(|(k, v)| (k.clone(), v.clone())).collect();
    let syms = p.borrow().symbol_entries();
    let descs: Vec<(Value, Desc)> = entries
        .into_iter()
        .map(|(k, v)| Ok((Value::String(k), to_desc(&v)?)))
        .chain(syms.into_iter().map(|(k, v)| Ok((Value::Symbol(k), to_desc(&v)?))))
        .collect::<Result<_>>()?;
    for (k, d) in descs {
        match target {
            Value::Object(o) => define_on_object(o, &key_of(&k), d)?,
            // (0032) A function's, accessors and attributes too.
            Value::Function(f) => {
                if let (Value::String(n), Some(Value::String(v))) = (&k, &d.value) {
                    if n.as_ref() == "name" {
                        f.borrow_mut().name = Some(v.clone());
                    }
                }
                define_on_object(&f.props_mut(), &key_of(&k), d)?
            }
            _ => {
                let mut m = IndexMap::new();
                if let Some(v) = d.value {
                    m.insert(Arc::from("value"), v);
                }
                define_property(target, &k, &Value::object(m))?;
            }
        }
    }
    Ok(())
}

fn bool_v(b: bool) -> Value {
    Value::Bool(b)
}

/// `Object.getOwnPropertyDescriptor(o, key)`.
pub(crate) fn descriptor(target: &Value, key: &Value) -> Value {
    let mut d: IndexMap<Arc<str>, Value> = IndexMap::new();
    let mut put = |k: &str, v: Value| {
        d.insert(Arc::from(k), v);
    };
    // (0036) A typed array's element: writable, enumerable, configurable.
    if !matches!(key, Value::Symbol(_)) && super::binary::typed_has(target, &key.to_js_string()) {
        let i: usize = key.to_js_string().parse().unwrap_or(0);
        put("value", super::binary::typed_items(target).and_then(|x| x.get(i).cloned()).unwrap_or_default());
        put("writable", bool_v(true));
        put("enumerable", bool_v(true));
        put("configurable", bool_v(true));
        return Value::object(d);
    }
    match target {
        Value::Object(o) => {
            let (k, sym) = match key_of(key) {
                Key::Str(s) => (s, false),
                Key::Sym(s) => (s, true),
            };
            let o = o.borrow();
            let acc = if sym { o.symbol_accessor(&k) } else { o.accessor(&k) };
            let val = if sym { o.symbol(&k) } else { o.get(&k) };
            if sym && crate::value::is_private_name(&k) {
                return Value::Undefined;
            }
            match (acc, val) {
                (Some(a), _) => {
                    put("get", a.get.clone().unwrap_or_default());
                    put("set", a.set.clone().unwrap_or_default());
                }
                (None, Some(v)) => {
                    put("value", v.clone());
                    put("writable", bool_v(o.is_writable(&k, sym)));
                }
                _ => return Value::Undefined,
            }
            put("enumerable", bool_v(if sym { o.is_symbol_enumerable(&k) } else { o.is_enumerable(&k) }));
            put("configurable", bool_v(o.is_configurable(&k, sym)));
        }
        Value::Array(a) => {
            let k = key.to_js_string();
            let level = a.borrow().level;
            if !is_index_key(&k) && k != "length" {
                return match a.props() {
                    Some(p) => descriptor(&Value::Object(p), key),
                    None => Value::Undefined,
                };
            }
            if !a.has_own(&k) {
                return Value::Undefined;
            }
            let v = if k == "length" { Value::Int(a.len() as i64) } else { a.get(k.parse().unwrap_or(0)).unwrap_or_default() };
            put("value", v);
            put("writable", bool_v(level < 3));
            put("enumerable", bool_v(k != "length"));
            put("configurable", bool_v(k != "length" && level < 2));
        }
        Value::String(s) => {
            let k = key.to_js_string();
            let n = crate::utf16::len(s);
            if k == "length" {
                put("value", Value::Int(n as i64));
                put("writable", bool_v(false));
                put("enumerable", bool_v(false));
                put("configurable", bool_v(false));
            } else if is_index_key(&k) && k.parse::<usize>().is_ok_and(|i| i < n) {
                let i: usize = k.parse().unwrap_or(0);
                put("value", Value::String(Arc::from(crate::utf16::slice(s, i, i + 1).as_str())));
                put("writable", bool_v(false));
                put("enumerable", bool_v(true));
                put("configurable", bool_v(false));
            } else {
                return Value::Undefined;
            }
        }
        // (0032) Its own object's (its `length`, `name` and `prototype`, the
        // VM's, are the VM's).
        Value::Function(f) => {
            return match f.props() {
                Some(p) => descriptor(&Value::Object(p), key),
                None => Value::Undefined,
            };
        }
        _ => return Value::Undefined,
    }
    Value::object(d)
}

/// `Object.getOwnPropertyDescriptors(o)`.
pub(crate) fn descriptors(target: &Value) -> Value {
    let mut out: IndexMap<Arc<str>, Value> = IndexMap::new();
    let mut syms: Vec<(Arc<str>, Value)> = Vec::new();
    let keys: Vec<Value> = match target {
        Value::Object(o) => {
            // (0036) A typed array's indices first.
            let mut k: Vec<Value> = super::binary::typed_keys(target);
            let b = o.borrow();
            k.extend(b.iter().map(|(k, _)| Value::String(k.clone())));
            k.extend(b.own_symbols().into_iter().map(Value::Symbol));
            k
        }
        Value::Array(a) => {
            let mut k: Vec<Value> = (0..a.len()).filter(|i| a.has_own(&i.to_string())).map(|i| Value::String(Arc::from(i.to_string().as_str()))).collect();
            k.push(Value::String(Arc::from("length")));
            if let Some(p) = a.props() {
                k.extend(p.borrow().iter().map(|(k, _)| Value::String(k.clone())));
            }
            k
        }
        Value::String(s) => (0..crate::utf16::len(s)).map(|i| Value::String(Arc::from(i.to_string().as_str()))).chain([Value::String(Arc::from("length"))]).collect(),
        // (0032) Its own object's.
        Value::Function(f) => match f.props() {
            Some(p) => {
                let b = p.borrow();
                let mut k: Vec<Value> = b.iter().map(|(k, _)| Value::String(k.clone())).collect();
                k.extend(b.own_symbols().into_iter().map(Value::Symbol));
                k
            }
            None => Vec::new(),
        },
        _ => Vec::new(),
    };
    for k in keys {
        let d = descriptor(target, &k);
        match k {
            Value::Symbol(s) => syms.push((s, d)),
            other => {
                out.insert(Arc::from(other.to_js_string().as_str()), d);
            }
        }
    }
    let o = ObjectRef::from(out);
    for (s, d) in syms {
        o.borrow_mut().set_symbol(s, d);
    }
    Value::Object(o)
}

/// `Object.freeze` (3), `seal` (2), `preventExtensions` (1).
pub(crate) fn close(target: &Value, level: u8) {
    match target {
        Value::Object(o) => {
            if o.builtin_identity().is_none() {
                o.borrow_mut().close(level);
            }
        }
        Value::Array(a) => {
            let p = {
                let mut d = a.borrow_mut();
                d.level = d.level.max(level);
                d.props.clone()
            };
            if let Some(p) = p {
                p.borrow_mut().close(level);
            }
        }
        // (0032) Its own object (the VM made its `length`, `name` and
        // `prototype` that object's first, for a seal or a freeze).
        Value::Function(f) => f.props_mut().borrow_mut().close(level),
        // (0035) A Set's or Map's own properties (its entries stay its own to change).
        Value::Map(_) => {
            if let Some(h) = super::subclass::holder(target, true) {
                h.borrow_mut().close(level);
            }
        }
        _ => {}
    }
}

/// `Object.isFrozen` (3), `isSealed` (2), `!isExtensible` (1).
pub(crate) fn is_closed(target: &Value, level: u8) -> bool {
    match target {
        Value::Object(o) => {
            let b = o.borrow();
            if b.level() >= level {
                return true;
            }
            // Not extensible, and every property as closed as asked.
            b.level() >= 1
                && level >= 2
                && b.iter().all(|(k, _)| !b.is_configurable(k, false) && (level < 3 || !b.is_writable(k, false)))
                && b.own_symbols().iter().all(|k| !b.is_configurable(k, true) && (level < 3 || !b.is_writable(k, true)))
        }
        Value::Array(a) => {
            let d = a.borrow();
            d.level >= level || (d.level >= 1 && level >= 2 && d.items.is_empty() && d.props.is_none())
        }
        // (0035) A Set's or Map's, by its own properties' object.
        Value::Map(_) => super::subclass::holder(target, false).is_some_and(|h| is_closed(&Value::Object(h), level)),
        // (0032) Its own object's, its `length` and `name` (configurable)
        // counting while they are the VM's.
        Value::Function(f) => match f.props() {
            Some(p) => {
                let own = p.borrow().symbol(FN_OWN).is_some();
                let b = p.borrow();
                if b.level() >= level {
                    return true;
                }
                b.level() >= 1
                    && (level == 1 || own)
                    && b.iter().all(|(k, _)| !b.is_configurable(k, false) && (level < 3 || !b.is_writable(k, false) || b.accessor(k).is_some()))
                    && b.own_symbols().iter().all(|k| !b.is_configurable(k, true) && (level < 3 || !b.is_writable(k, true)))
            }
            None => false,
        },
        Value::Generator(_) => false,
        _ => true,
    }
}

/// (0032) The mark a function's own object has once its `length`, `name`
/// and `prototype` are its (made so for a redefinition, a deletion, a seal
/// or a freeze): the VM's are then no more.
pub(crate) const FN_OWN: &str = "\u{2}0\u{2}host\u{2}#fnown";
