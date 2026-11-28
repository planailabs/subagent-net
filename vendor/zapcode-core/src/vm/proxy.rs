//! (0026) A proxy's other traps: `ownKeys`, `getOwnPropertyDescriptor`,
//! `defineProperty`, `getPrototypeOf`, `setPrototypeOf`, `isExtensible` and
//! `preventExtensions`, called where JavaScript calls them (`Object.keys`,
//! `entries`, `values`, `getOwnPropertyNames`, spread, `JSON.stringify`,
//! `for … in`, `Object.getOwnPropertyDescriptor(s)`, `hasOwnProperty`,
//! `Object.defineProperty`, an assignment without a `set` trap,
//! `Object.getPrototypeOf`, `instanceof`, `Reflect`'s), in its order, with
//! the invariants it checks (V8's messages). Each trap is a call of the loop
//! (it may suspend): the work waits in a `Task::Proxy`.
//!
//! What lists a proxy's properties and reads them (spread, `entries`,
//! `JSON.stringify`) first makes a plain object of them, read as
//! JavaScript reads them (`ownKeys`, then each key's descriptor, then the
//! value of each enumerable one through `get`), and goes on with that.

use std::sync::Arc;

use indexmap::IndexMap;

use super::tasks::{Pending, Step, Task};
use super::{builtins, ext, objects, Got, Vm};
use crate::error::{Result, ZapcodeError};
use crate::value::{ObjectRef, Value};

/// The traps that change what a proxy lists, describes or inherits.
const STRUCTURAL: [&str; 7] = ["ownKeys", "getOwnPropertyDescriptor", "defineProperty", "getPrototypeOf", "setPrototypeOf", "isExtensible", "preventExtensions"];

/// `v`'s target and handler, if it is a proxy whose handler has one of
/// `traps` (`Err`: a revoked proxy).
pub(crate) fn with_traps(v: &Value, traps: &[&str]) -> Option<std::result::Result<(Value, Value), ()>> {
    let (target, handler) = ext::proxy_of(v)?;
    let Some(handler) = handler else { return Some(Err(())) };
    traps.iter().any(|t| ext::trap(&handler, t).is_some()).then_some(Ok((target, handler)))
}

/// Whether `v` is a proxy that needs this module (a listing trap).
pub(crate) fn listed_by_traps(v: &Value) -> bool {
    matches!(with_traps(v, &["ownKeys", "getOwnPropertyDescriptor"]), Some(Ok(_)))
}

fn key_text(k: &Value) -> String {
    match k {
        Value::Symbol(_) => k.to_js_string(),
        _ => k.to_js_string(),
    }
}

fn same_key(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Symbol(x), Value::Symbol(y)) => x == y,
        (Value::Symbol(_), _) | (_, Value::Symbol(_)) => false,
        _ => a.to_js_string() == b.to_js_string(),
    }
}

/// A target's own keys (strings, then symbols), as `Reflect.ownKeys` lists them.
fn own_keys(target: &Value) -> Vec<Value> {
    match target {
        Value::Object(o) => {
            let b = o.borrow();
            let mut k: Vec<Value> = b.iter().map(|(k, _)| Value::String(k.clone())).collect();
            k.extend(b.own_symbols().into_iter().map(Value::Symbol));
            k
        }
        Value::Array(a) => {
            let mut k: Vec<Value> = a.own_keys().into_iter().map(Value::String).collect();
            k.push(Value::String(Arc::from("length")));
            k
        }
        v => builtins::own_data_entries(v).into_iter().map(|(k, _)| Value::String(k)).collect(),
    }
}

/// A field of a descriptor object (`undefined` when it has none).
fn field(desc: &Value, k: &str) -> Option<Value> {
    match desc {
        Value::Object(o) => o.borrow().get(k).cloned(),
        _ => None,
    }
}

fn truthy(v: Option<Value>) -> bool {
    v.is_some_and(|v| v.is_truthy())
}

/// A descriptor as `Object.getOwnPropertyDescriptor` gives one: complete.
fn complete(desc: &Value) -> Value {
    let mut m: IndexMap<Arc<str>, Value> = IndexMap::new();
    let accessor = field(desc, "get").is_some() || field(desc, "set").is_some();
    if accessor {
        m.insert(Arc::from("get"), field(desc, "get").unwrap_or_default());
        m.insert(Arc::from("set"), field(desc, "set").unwrap_or_default());
    } else {
        m.insert(Arc::from("value"), field(desc, "value").unwrap_or_default());
        m.insert(Arc::from("writable"), Value::Bool(truthy(field(desc, "writable"))));
    }
    m.insert(Arc::from("enumerable"), Value::Bool(truthy(field(desc, "enumerable"))));
    m.insert(Arc::from("configurable"), Value::Bool(truthy(field(desc, "configurable"))));
    Value::object(m)
}

fn type_error(m: String) -> ZapcodeError {
    ZapcodeError::TypeError(m)
}

/// What keys a listing gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Keys {
    /// `Object.keys`: its enumerable string keys.
    Enumerable,
    /// `Object.getOwnPropertyNames`.
    Names,
    /// `Object.getOwnPropertySymbols`.
    Symbols,
    /// `Reflect.ownKeys`.
    All,
    /// `for … in`: its enumerable string keys, then its target's chain's.
    ForIn,
}

/// What a read listing makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum View {
    /// `Object.entries`.
    Entries,
    /// `Object.values`.
    Values,
    /// Spread, `Object.assign`'s source: a plain object (symbols too).
    Spread,
    /// `JSON.stringify`: a plain object (the descriptors all read first).
    Json,
    /// `Object.getOwnPropertyDescriptors`.
    Descriptors,
}

/// What a descriptor is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Ask {
    Descriptor,
    HasOwn,
    IsEnumerable,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum Op {
    Keys(Keys),
    View(View),
    Describe { key: Value, ask: Ask },
    Define { key: Value, desc: Value, reflect: bool },
    /// An assignment without a `set` trap: `[[DefineOwnProperty]]`.
    Assign { key: Value, value: Value },
    /// `[[GetPrototypeOf]]`, then: `None` the prototype, `Some(p)` whether
    /// `p` is on the chain from there (`instanceof`).
    GetProto { on_chain: Option<Value> },
    SetProto { proto: Value, reflect: bool },
    IsExtensible,
    PreventExtensions { reflect: bool },
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProxyTask {
    proxy: Value,
    target: Value,
    handler: Value,
    op: Op,
    stage: u8,
    keys: Vec<Value>,
    i: usize,
    /// The keys found enumerable (or, for descriptors, all with theirs).
    found: Vec<(Value, Value)>,
    out: Vec<(Value, Value)>,
}

impl ProxyTask {
    pub(crate) fn new(proxy: Value, target: Value, handler: Value, op: Op) -> Task {
        Task::Proxy(Box::new(ProxyTask { proxy, target, handler, op, stage: 0, keys: Vec::new(), i: 0, found: Vec::new(), out: Vec::new() }))
    }

    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        out.extend([self.proxy.clone(), self.target.clone(), self.handler.clone()]);
        out.extend(self.keys.iter().cloned());
        for (k, v) in self.found.iter().chain(&self.out) {
            out.extend([k.clone(), v.clone()]);
        }
        match &self.op {
            Op::Describe { key, .. } => out.push(key.clone()),
            Op::Define { key, desc, .. } => out.extend([key.clone(), desc.clone()]),
            Op::Assign { key, value } => out.extend([key.clone(), value.clone()]),
            Op::GetProto { on_chain } => out.extend(on_chain.iter().cloned()),
            Op::SetProto { proto, .. } => out.push(proto.clone()),
            _ => {}
        }
    }

    fn call(&self, trap: &str, args: Vec<Value>) -> Option<Step> {
        ext::trap(&self.handler, trap).map(|f| Step::Call(Pending::new(f, self.handler.clone(), args)))
    }

    /// Whether the keys asked for take descriptors (not names only).
    fn wants_descriptors(&self) -> bool {
        !matches!(self.op, Op::Keys(Keys::Names | Keys::Symbols | Keys::All))
    }

    /// Whether the listing takes symbol keys.
    fn takes_symbols(&self) -> bool {
        matches!(self.op, Op::View(View::Spread | View::Descriptors))
    }

    pub(crate) fn step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        match self.op.clone() {
            Op::Keys(_) | Op::View(_) => self.listing(vm, input),
            Op::Describe { key, ask } => {
                let desc = match self.stage {
                    0 => {
                        self.stage = 1;
                        if let Some(call) = self.call("getOwnPropertyDescriptor", vec![self.target.clone(), key.clone()]) {
                            return Ok(call);
                        }
                        objects::descriptor(&self.target, &key)
                    }
                    _ => self.checked_descriptor(&key, input.unwrap_or_default())?,
                };
                Ok(Step::Done(vec![match ask {
                    Ask::Descriptor if matches!(desc, Value::Undefined) => Value::Undefined,
                    Ask::Descriptor => complete(&desc),
                    Ask::HasOwn => Value::Bool(!matches!(desc, Value::Undefined)),
                    Ask::IsEnumerable => Value::Bool(truthy(field(&desc, "enumerable"))),
                }]))
            }
            Op::Define { key, desc, reflect } => match self.stage {
                0 => {
                    self.stage = 1;
                    match self.call("defineProperty", vec![self.target.clone(), key.clone(), desc.clone()]) {
                        Some(call) => Ok(call),
                        None => {
                            let r = objects::define_property(&self.target, &key, &desc);
                            match (r, reflect) {
                                (Ok(()), true) => Ok(Step::Done(vec![Value::Bool(true)])),
                                (Ok(()), false) => Ok(Step::Done(vec![self.proxy.clone()])),
                                (Err(ZapcodeError::TypeError(_)), true) => Ok(Step::Done(vec![Value::Bool(false)])),
                                (Err(e), _) => Err(e),
                            }
                        }
                    }
                }
                _ => {
                    let ok = input.unwrap_or_default().is_truthy();
                    if !ok {
                        if reflect {
                            return Ok(Step::Done(vec![Value::Bool(false)]));
                        }
                        return Err(type_error(format!("'defineProperty' on proxy: trap returned falsish for property '{}'", key_text(&key))));
                    }
                    self.check_define(&key, &desc)?;
                    Ok(Step::Done(vec![if reflect { Value::Bool(true) } else { self.proxy.clone() }]))
                }
            },
            Op::Assign { key, value } => match self.stage {
                0 => {
                    self.stage = 1;
                    // OrdinarySet on the proxy as receiver: its own property
                    // (a descriptor asked first), else a new one.
                    if let Some(call) = self.call("getOwnPropertyDescriptor", vec![self.target.clone(), key.clone()]) {
                        return Ok(call);
                    }
                    let d = objects::descriptor(&self.target, &key);
                    self.assign_with(&key, value, d)
                }
                1 => {
                    let d = self.checked_descriptor(&key, input.unwrap_or_default())?;
                    self.assign_with(&key, value, d)
                }
                _ => {
                    if !input.unwrap_or_default().is_truthy() {
                        return Err(type_error(format!("'defineProperty' on proxy: trap returned falsish for property '{}'", key_text(&key))));
                    }
                    Ok(Step::Done(vec![self.proxy.clone()]))
                }
            },
            Op::GetProto { on_chain } => {
                let p = match self.stage {
                    0 => {
                        self.stage = 1;
                        if let Some(call) = self.call("getPrototypeOf", vec![self.target.clone()]) {
                            return Ok(call);
                        }
                        builtins::proto_value(&self.target)
                    }
                    _ => {
                        let p = input.unwrap_or_default();
                        if !matches!(p, Value::Object(_) | Value::Null | Value::Array(_) | Value::Function(_) | Value::Map(_)) {
                            return Err(type_error("'getPrototypeOf' on proxy: trap returned neither object nor null".to_string()));
                        }
                        if objects::is_closed(&self.target, 1) && !builtins::proto_value(&self.target).strict_eq(&p) {
                            return Err(type_error("'getPrototypeOf' on proxy: proxy target is non-extensible but the trap did not return its actual prototype".to_string()));
                        }
                        p
                    }
                };
                Ok(Step::Done(vec![match on_chain {
                    None => p,
                    Some(Value::Object(want)) => Value::Bool(match &p {
                        Value::Object(o) => o.ptr_eq(&want) || super::inherits_from(&p, &want),
                        _ => false,
                    }),
                    Some(_) => Value::Bool(false),
                }]))
            }
            Op::SetProto { proto, reflect } => match self.stage {
                0 => {
                    self.stage = 1;
                    if let Some(call) = self.call("setPrototypeOf", vec![self.target.clone(), proto.clone()]) {
                        return Ok(call);
                    }
                    let ok = match &self.target {
                        Value::Object(o) => builtins::set_proto(o, &proto).is_ok(),
                        _ => false,
                    };
                    Ok(Step::Done(vec![if reflect { Value::Bool(ok) } else { self.proxy.clone() }]))
                }
                _ => {
                    let ok = input.unwrap_or_default().is_truthy();
                    if !ok && !reflect {
                        return Err(type_error("'setPrototypeOf' on proxy: trap returned falsish for property 'undefined'".to_string()));
                    }
                    if ok && objects::is_closed(&self.target, 1) && !builtins::proto_value(&self.target).strict_eq(&proto) {
                        return Err(type_error("'setPrototypeOf' on proxy: trap returned truish for setting a new prototype on the non-extensible proxy target".to_string()));
                    }
                    Ok(Step::Done(vec![if reflect { Value::Bool(ok) } else { self.proxy.clone() }]))
                }
            },
            Op::IsExtensible => match self.stage {
                0 => {
                    self.stage = 1;
                    if let Some(call) = self.call("isExtensible", vec![self.target.clone()]) {
                        return Ok(call);
                    }
                    Ok(Step::Done(vec![Value::Bool(!objects::is_closed(&self.target, 1))]))
                }
                _ => {
                    let r = input.unwrap_or_default().is_truthy();
                    let actual = !objects::is_closed(&self.target, 1);
                    if r != actual {
                        return Err(type_error(format!("'isExtensible' on proxy: trap result does not reflect extensibility of proxy target (which is '{actual}')")));
                    }
                    Ok(Step::Done(vec![Value::Bool(r)]))
                }
            },
            Op::PreventExtensions { reflect } => match self.stage {
                0 => {
                    self.stage = 1;
                    if let Some(call) = self.call("preventExtensions", vec![self.target.clone()]) {
                        return Ok(call);
                    }
                    objects::close(&self.target, 1);
                    Ok(Step::Done(vec![if reflect { Value::Bool(true) } else { self.proxy.clone() }]))
                }
                _ => {
                    let r = input.unwrap_or_default().is_truthy();
                    if r && !objects::is_closed(&self.target, 1) {
                        return Err(type_error("'preventExtensions' on proxy: trap returned truish but the proxy target is extensible".to_string()));
                    }
                    if !r && !reflect {
                        return Err(type_error("'preventExtensions' on proxy: trap returned falsish".to_string()));
                    }
                    Ok(Step::Done(vec![if reflect { Value::Bool(r) } else { self.proxy.clone() }]))
                }
            },
        }
    }

    /// An assignment's define, knowing the property's descriptor `d`.
    fn assign_with(&mut self, key: &Value, value: Value, d: Value) -> Result<Step> {
        let desc = if matches!(d, Value::Undefined) {
            let mut m: IndexMap<Arc<str>, Value> = IndexMap::new();
            m.insert(Arc::from("value"), value.clone());
            m.insert(Arc::from("writable"), Value::Bool(true));
            m.insert(Arc::from("enumerable"), Value::Bool(true));
            m.insert(Arc::from("configurable"), Value::Bool(true));
            Value::object(m)
        } else {
            if field(&d, "get").is_some() || field(&d, "set").is_some() || !truthy(field(&d, "writable")) {
                return Err(type_error(format!("Cannot assign to read only property '{}' of object '#<Object>'", key_text(key))));
            }
            let mut m: IndexMap<Arc<str>, Value> = IndexMap::new();
            m.insert(Arc::from("value"), value.clone());
            Value::object(m)
        };
        self.stage = 2;
        match self.call("defineProperty", vec![self.target.clone(), key.clone(), desc.clone()]) {
            Some(call) => Ok(call),
            None => {
                objects::define_property(&self.target, key, &desc)?;
                Ok(Step::Done(vec![self.proxy.clone()]))
            }
        }
    }

    /// The invariants of a `defineProperty` trap that said yes.
    fn check_define(&self, key: &Value, desc: &Value) -> Result<()> {
        let target_desc = objects::descriptor(&self.target, key);
        let setting_nc = field(desc, "configurable").is_some_and(|c| !c.is_truthy());
        if matches!(target_desc, Value::Undefined) {
            if objects::is_closed(&self.target, 1) {
                return Err(type_error(format!("'defineProperty' on proxy: trap returned truish for adding property '{}'  to the non-extensible proxy target", key_text(key))));
            }
            if setting_nc {
                return Err(type_error(format!("'defineProperty' on proxy: trap returned truish for defining non-configurable property '{}' which is either non-existent or configurable in the proxy target", key_text(key))));
            }
        } else if setting_nc && truthy(field(&target_desc, "configurable")) {
            return Err(type_error(format!("'defineProperty' on proxy: trap returned truish for defining non-configurable property '{}' which is either non-existent or configurable in the proxy target", key_text(key))));
        }
        Ok(())
    }

    /// A `getOwnPropertyDescriptor` trap's result, checked.
    fn checked_descriptor(&self, key: &Value, r: Value) -> Result<Value> {
        let k = key_text(key);
        let target_desc = objects::descriptor(&self.target, key);
        match &r {
            Value::Undefined => {
                if !matches!(target_desc, Value::Undefined) {
                    if !truthy(field(&target_desc, "configurable")) {
                        return Err(type_error(format!("'getOwnPropertyDescriptor' on proxy: trap returned undefined for property '{k}' which is non-configurable in the proxy target")));
                    }
                    if objects::is_closed(&self.target, 1) {
                        return Err(type_error(format!("'getOwnPropertyDescriptor' on proxy: trap returned undefined for property '{k}' which exists in the non-extensible proxy target")));
                    }
                }
                Ok(Value::Undefined)
            }
            Value::Object(_) => {
                if matches!(target_desc, Value::Undefined) && objects::is_closed(&self.target, 1) {
                    return Err(type_error(format!("'getOwnPropertyDescriptor' on proxy: trap returned descriptor for property '{k}' that is incompatible with the existing property in the proxy target")));
                }
                if !truthy(field(&r, "configurable")) && (matches!(target_desc, Value::Undefined) || truthy(field(&target_desc, "configurable"))) {
                    return Err(type_error(format!("'getOwnPropertyDescriptor' on proxy: trap reported non-configurability for property '{k}' which is either non-existent or configurable in the proxy target")));
                }
                Ok(r)
            }
            _ => Err(type_error(format!("'getOwnPropertyDescriptor' on proxy: trap returned neither object nor undefined for property '{k}'"))),
        }
    }

    /// The `ownKeys` trap's result, checked: its keys.
    fn checked_keys(&self, r: Value) -> Result<Vec<Value>> {
        let items = match &r {
            Value::Array(a) => a.to_vec().into_iter().map(|v| if matches!(v, Value::Hole) { Value::Undefined } else { v }).collect::<Vec<_>>(),
            Value::Object(_) => r.iterable_items().unwrap_or_default(),
            _ => return Err(type_error("CreateListFromArrayLike called on non-object".to_string())),
        };
        let mut keys: Vec<Value> = Vec::new();
        for v in items {
            if !matches!(v, Value::String(_) | Value::Symbol(_)) {
                return Err(type_error(format!("{} is not a valid property name", v.to_js_string())));
            }
            if keys.iter().any(|k| same_key(k, &v)) {
                return Err(type_error("'ownKeys' on proxy: trap returned duplicate entries".to_string()));
            }
            keys.push(v);
        }
        let closed = objects::is_closed(&self.target, 1);
        let target_keys = own_keys(&self.target);
        for tk in &target_keys {
            let d = objects::descriptor(&self.target, tk);
            let nc = !matches!(d, Value::Undefined) && !truthy(field(&d, "configurable"));
            if (nc || closed) && !keys.iter().any(|k| same_key(k, tk)) {
                return Err(type_error(format!("'ownKeys' on proxy: trap result did not include '{}'", key_text(tk))));
            }
        }
        if closed && keys.iter().any(|k| !target_keys.iter().any(|t| same_key(t, k))) {
            return Err(type_error("'ownKeys' on proxy: trap returned extra keys but proxy target is non-extensible".to_string()));
        }
        Ok(keys)
    }

    /// The keys and values of a listing, one trap call at a time.
    fn listing(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        loop {
            match self.stage {
                // The keys.
                0 => {
                    self.stage = 1;
                    if let Some(call) = self.call("ownKeys", vec![self.target.clone()]) {
                        return Ok(call);
                    }
                    self.keys = own_keys(&self.target);
                    self.stage = 2;
                }
                1 => {
                    self.keys = self.checked_keys(input.clone().unwrap_or_default())?;
                    self.stage = 2;
                }
                // Names only: done.
                2 if !self.wants_descriptors() => {
                    let keys = std::mem::take(&mut self.keys);
                    let keys: Vec<Value> = match self.op {
                        Op::Keys(Keys::Names) => keys.into_iter().filter(|k| !matches!(k, Value::Symbol(_))).collect(),
                        Op::Keys(Keys::Symbols) => keys.into_iter().filter(|k| matches!(k, Value::Symbol(_))).collect(),
                        _ => keys,
                    };
                    return Ok(Step::New(Value::array(keys)));
                }
                // Each key's descriptor.
                2 => {
                    if self.i >= self.keys.len() {
                        self.i = 0;
                        self.stage = 5;
                        continue;
                    }
                    let k = self.keys[self.i].clone();
                    if matches!(k, Value::Symbol(_)) && !self.takes_symbols() {
                        self.i += 1;
                        continue;
                    }
                    self.stage = 3;
                    if let Some(call) = self.call("getOwnPropertyDescriptor", vec![self.target.clone(), k.clone()]) {
                        return Ok(call);
                    }
                    let d = objects::descriptor(&self.target, &k);
                    if let Some(step) = self.described(vm, k, d)? {
                        return Ok(step);
                    }
                }
                3 => {
                    let k = self.keys[self.i].clone();
                    let d = self.checked_descriptor(&k, input.clone().unwrap_or_default())?;
                    if let Some(step) = self.described(vm, k, d)? {
                        return Ok(step);
                    }
                }
                // A value read (interleaved with the descriptors).
                4 => {
                    let k = self.keys[self.i].clone();
                    self.out.push((k, input.clone().unwrap_or_default()));
                    self.i += 1;
                    self.stage = 2;
                }
                // The values, after all the descriptors (`JSON.stringify`).
                5 if matches!(self.op, Op::View(View::Json)) => {
                    if self.i >= self.found.len() {
                        return Ok(self.finish(vm));
                    }
                    let k = self.found[self.i].0.clone();
                    self.stage = 6;
                    return self.read(vm, &k);
                }
                6 => {
                    let k = self.found[self.i].0.clone();
                    self.out.push((k, input.clone().unwrap_or_default()));
                    self.i += 1;
                    self.stage = 5;
                }
                _ => return Ok(self.finish(vm)),
            }
        }
    }

    /// A key's descriptor `d` is known: the next step (a read), if any.
    fn described(&mut self, vm: &mut Vm, k: Value, d: Value) -> Result<Option<Step>> {
        let enumerable = !matches!(d, Value::Undefined) && truthy(field(&d, "enumerable"));
        match self.op {
            Op::View(View::Descriptors) => {
                if !matches!(d, Value::Undefined) {
                    self.out.push((k, complete(&d)));
                }
            }
            Op::View(View::Json) | Op::Keys(_) => {
                if enumerable {
                    self.found.push((k, d));
                }
            }
            Op::View(_) if enumerable => {
                self.stage = 4;
                return self.read(vm, &k).map(Some);
            }
            _ => {}
        }
        self.i += 1;
        self.stage = 2;
        Ok(None)
    }

    /// `proxy[k]`: its `get` trap, or the target's property (a getter
    /// called on the proxy); a value there at once comes back through a
    /// call that gives it.
    fn read(&mut self, vm: &mut Vm, k: &Value) -> Result<Step> {
        if let Some(call) = self.call("get", vec![self.target.clone(), k.clone(), self.proxy.clone()]) {
            return Ok(call);
        }
        let got = match k {
            Value::Symbol(s) => match &self.target {
                Value::Object(o) => Got::Value(super::lookup_symbol(o, s).unwrap_or_default()),
                _ => Got::Value(Value::Undefined),
            },
            _ => vm.get_property(&self.target, &k.to_js_string())?,
        };
        Ok(match got {
            Got::Value(v) => Step::Call(Pending::new(super::builtin_method("__proxy__", "identity"), Value::Undefined, vec![v])),
            Got::Getter(g) => Step::Call(Pending::new(g, self.proxy.clone(), Vec::new())),
        })
    }

    fn finish(&mut self, vm: &mut Vm) -> Step {
        let _ = vm;
        match self.op {
            Op::Keys(Keys::ForIn) => {
                let mut keys: Vec<Value> = self.found.iter().map(|(k, _)| k.clone()).collect();
                let proto = builtins::proto_value(&self.target);
                for k in super::for_in_keys(&proto) {
                    if !keys.iter().any(|x| same_key(x, &k)) && !self.keys.iter().any(|x| same_key(x, &k)) {
                        keys.push(k);
                    }
                }
                Step::New(Value::array(keys))
            }
            Op::Keys(_) => Step::New(Value::array(self.found.iter().map(|(k, _)| k.clone()).collect())),
            Op::View(View::Entries) => Step::New(Value::array(self.out.iter().map(|(k, v)| Value::array(vec![k.clone(), v.clone()])).collect())),
            Op::View(View::Values) => Step::New(Value::array(self.out.iter().map(|(_, v)| v.clone()).collect())),
            Op::View(_) => {
                let o = ObjectRef::from(IndexMap::new());
                for (k, v) in std::mem::take(&mut self.out) {
                    match k {
                        Value::Symbol(s) => {
                            o.borrow_mut().set_symbol(s, v);
                        }
                        k => {
                            o.insert(Arc::from(k.to_js_string().as_str()), v);
                        }
                    }
                }
                Step::New(Value::Object(o))
            }
            _ => Step::Done(Vec::new()),
        }
    }
}

impl Vm {
    /// A static (`Object.*`, `Reflect.*`) or `Object.prototype` method on
    /// a proxy that has the traps it calls: started (it pushes its result),
    /// or `false` when this is not one.
    pub(crate) fn proxy_method(&mut self, object: &str, method: &str, receiver: Option<&Value>, args: &[Value]) -> Result<bool> {
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        let key = |v: Value| if matches!(v, Value::Symbol(_)) { v } else { Value::String(Arc::from(v.to_js_string().as_str())) };
        let (subject, op) = match (object, method) {
            ("Object", "keys") => (arg(0), Op::Keys(Keys::Enumerable)),
            ("Object", "getOwnPropertyNames") => (arg(0), Op::Keys(Keys::Names)),
            ("Object", "getOwnPropertySymbols") => (arg(0), Op::Keys(Keys::Symbols)),
            ("Reflect", "ownKeys") => (arg(0), Op::Keys(Keys::All)),
            ("Object", "entries") => (arg(0), Op::View(View::Entries)),
            ("Object", "values") => (arg(0), Op::View(View::Values)),
            ("Object", "getOwnPropertyDescriptors") => (arg(0), Op::View(View::Descriptors)),
            ("Object" | "Reflect", "getOwnPropertyDescriptor") => (arg(0), Op::Describe { key: key(arg(1)), ask: Ask::Descriptor }),
            ("Object", "hasOwn") => (arg(0), Op::Describe { key: key(arg(1)), ask: Ask::HasOwn }),
            ("Object.prototype", "hasOwnProperty") => (receiver.cloned().unwrap_or_default(), Op::Describe { key: key(arg(0)), ask: Ask::HasOwn }),
            ("Object.prototype", "propertyIsEnumerable") => (receiver.cloned().unwrap_or_default(), Op::Describe { key: key(arg(0)), ask: Ask::IsEnumerable }),
            ("Object", "defineProperty") => (arg(0), Op::Define { key: key(arg(1)), desc: arg(2), reflect: false }),
            ("Reflect", "defineProperty") => (arg(0), Op::Define { key: key(arg(1)), desc: arg(2), reflect: true }),
            ("Object" | "Reflect", "getPrototypeOf") => (arg(0), Op::GetProto { on_chain: None }),
            ("Object.prototype", "isPrototypeOf") => (arg(0), Op::GetProto { on_chain: receiver.cloned() }),
            ("Object", "setPrototypeOf") => (arg(0), Op::SetProto { proto: arg(1), reflect: false }),
            ("Reflect", "setPrototypeOf") => (arg(0), Op::SetProto { proto: arg(1), reflect: true }),
            ("Object" | "Reflect", "isExtensible") => (arg(0), Op::IsExtensible),
            ("Object", "preventExtensions") => (arg(0), Op::PreventExtensions { reflect: false }),
            ("Reflect", "preventExtensions") => (arg(0), Op::PreventExtensions { reflect: true }),
            _ => return Ok(false),
        };
        let traps: &[&str] = match &op {
            Op::Keys(Keys::Names | Keys::Symbols | Keys::All) => &["ownKeys"],
            Op::Keys(_) | Op::View(_) => &["ownKeys", "getOwnPropertyDescriptor"],
            Op::Describe { .. } => &["getOwnPropertyDescriptor"],
            Op::Define { .. } | Op::Assign { .. } => &["defineProperty"],
            Op::GetProto { .. } => &["getPrototypeOf"],
            Op::SetProto { .. } => &["setPrototypeOf"],
            Op::IsExtensible => &["isExtensible"],
            Op::PreventExtensions { .. } => &["preventExtensions"],
        };
        let (target, handler) = match with_traps(&subject, traps) {
            None => return Ok(false),
            Some(Err(())) => return Err(ext::revoked(method)),
            Some(Ok(th)) => th,
        };
        self.drive_task(ProxyTask::new(subject, target, handler, op), None)?;
        Ok(true)
    }

    /// `proxy[key] = value` without a `set` trap, with a `defineProperty`
    /// trap: started, or `false`.
    pub(crate) fn proxy_assign(&mut self, proxy: &Value, key: Value, value: Value) -> Result<bool> {
        let Some(Ok((target, handler))) = with_traps(proxy, &["defineProperty"]) else { return Ok(false) };
        if ext::trap(&handler, "set").is_some() {
            return Ok(false);
        }
        self.drive_task(ProxyTask::new(proxy.clone(), target, handler, Op::Assign { key, value }), None)?;
        Ok(true)
    }

    /// `for (k in proxy)`, spread of a proxy, `JSON.stringify` of one:
    /// started (pushing the keys, or the plain object read), or `false`.
    pub(crate) fn proxy_listing(&mut self, v: &Value, op: Op) -> Result<bool> {
        if !listed_by_traps(v) {
            return Ok(false);
        }
        let Some(Ok((target, handler))) = with_traps(v, &STRUCTURAL) else { return Ok(false) };
        self.drive_task(ProxyTask::new(v.clone(), target, handler, op), None)?;
        Ok(true)
    }
}
