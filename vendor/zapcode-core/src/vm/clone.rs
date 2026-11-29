//! (0025) `structuredClone(v)`: a deep copy, as the structured clone
//! algorithm makes it. Objects (a class's instances too) become plain
//! objects with their own enumerable properties (getters run, as calls of
//! the loop), arrays keep their holes, Maps and Sets their entries, errors
//! their kind, `message`, `stack` and `cause`; sharing and cycles are kept.
//! Functions, symbols, promises and the like are a `DataCloneError`.

use std::sync::Arc;

use indexmap::IndexMap;

use super::tasks::{Own, Pending, Prop, Step};
use crate::error::{Result, ZapcodeError};
use crate::sandbox::MAX_VALUE_DEPTH;
use crate::value::{ArrayRef, MapRef, ObjectData, ObjectRef, Value};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum Frame {
    Obj { dst: ObjectRef, own: Own },
    Arr { src: ArrayRef, dst: ArrayRef, next: usize },
    Map { entries: Vec<(Value, Value)>, dst: MapRef, next: usize },
    Cause { dst: ObjectRef, cause: Option<Value> },
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct CloneTask {
    root: Option<Value>,
    out: Value,
    /// What has been copied (originals, then their copies).
    seen: Vec<(Value, Value)>,
    stack: Vec<Frame>,
    /// The key whose getter runs.
    pending: Option<Arc<str>>,
}

/// V8's error for what cannot be cloned.
pub(crate) fn data_clone_error(what: &str) -> ZapcodeError {
    let e = super::builtins::make_error("Error", &format!("{what} could not be cloned."));
    if let Value::Object(o) = &e {
        let mut b = o.borrow_mut();
        b.insert(Arc::from("name"), Value::String(Arc::from("DataCloneError")));
        b.hide(Arc::from("name"));
        b.insert(Arc::from("code"), Value::Int(25));
        b.hide(Arc::from("code"));
        b.set_symbol(Arc::from(crate::value::DOM_MARK), Value::Bool(true));
    }
    ZapcodeError::Thrown(e)
}

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Array(x), Value::Array(y)) => x.ptr_eq(y),
        (Value::Object(x), Value::Object(y)) => x.ptr_eq(y),
        (Value::Map(x), Value::Map(y)) => x.ptr_eq(y),
        _ => false,
    }
}

impl CloneTask {
    pub(crate) fn new(v: Value) -> CloneTask {
        CloneTask { root: Some(v), out: Value::Undefined, seen: Vec::new(), stack: Vec::new(), pending: None }
    }

    /// (0032) `from` moved into the copy as `to` (a `transfer` list's).
    pub(crate) fn transfer(&mut self, from: Value, to: Value) {
        self.seen.push((from, to));
    }

    /// (0032) Whether `b` is in the transfer list already.
    pub(crate) fn transferred(&self, b: &Value) -> bool {
        self.seen.iter().any(|(s, _)| same(s, b))
    }

    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        out.extend(self.root.iter().cloned());
        out.push(self.out.clone());
        for (a, b) in &self.seen {
            out.extend([a.clone(), b.clone()]);
        }
    }

    /// The copy of `v` (a container made now, filled as the frames go).
    fn visit(&mut self, vm: &mut super::Vm, v: Value) -> Result<Value> {
        if let Some((_, c)) = self.seen.iter().find(|(s, _)| same(s, &v)) {
            return Ok(c.clone());
        }
        if self.stack.len() >= MAX_VALUE_DEPTH {
            return Err(ZapcodeError::NestingLimitExceeded(MAX_VALUE_DEPTH));
        }
        let copy = match &v {
            Value::Undefined | Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::String(_) | Value::BigInt(_) => return Ok(v),
            Value::Hole => return Ok(Value::Hole),
            Value::Symbol(_) => return Err(data_clone_error(&v.to_js_string())),
            Value::Function(_) | Value::BuiltinMethod { .. } => return Err(data_clone_error(&v.to_js_string())),
            Value::Generator(_) => return Err(data_clone_error("#<Generator>")),
            Value::Array(a) => {
                let dst = ArrayRef::from(Vec::with_capacity(a.len()));
                self.stack.push(Frame::Arr { src: a.clone(), dst: dst.clone(), next: 0 });
                Value::Array(dst)
            }
            // (0029) A WeakMap or WeakSet can't be.
            Value::Map(m) if m.borrow().weak => return Err(data_clone_error(if m.borrow().is_set { "#<WeakSet>" } else { "#<WeakMap>" })),
            Value::Map(m) => {
                let is_set = m.borrow().is_set;
                let Value::Map(dst) = Value::new_map(is_set) else { unreachable!() };
                let entries: Vec<(Value, Value)> = m.borrow().entries().cloned().collect();
                self.stack.push(Frame::Map { entries, dst: dst.clone(), next: 0 });
                Value::Map(dst)
            }
            Value::Object(o) => {
                if o.borrow().class().is_some() || o.borrow().bound().is_some() {
                    return Err(data_clone_error(&v.to_js_string()));
                }
                // (0026) A `Date` (the host's, a class holding its time in a hidden `t`).
                let date = match (o.borrow().proto.clone(), crate::value::date_value(o)) {
                    (Some(Value::Object(p)), Some(t)) => Some((p, t)),
                    _ => None,
                };
                if let Some((p, t)) = date {
                    let dst = ObjectRef::new(ObjectData::new(IndexMap::new(), Some(Value::Object(p))));
                    dst.borrow_mut().set_symbol(Arc::from(crate::value::HOST_VIEW), if t.fract() == 0.0 && t.abs() < 9e15 { Value::Int(t as i64) } else { Value::Float(t) });
                    Value::Object(dst)
                } else if super::binary::is_detached(&v) || super::binary::view_detached(&v) {
                    // (0032) What a transfer left.
                    return Err(data_clone_error("An ArrayBuffer is detached and"));
                } else if let Some(c) = vm.clone_special(o)? {
                    c
                } else if o.is_error() {
                    let name = match o.lookup_data("name") {
                        Some(Value::String(n)) if super::builtins::ERRORS.contains(&n.as_ref()) => n.to_string(),
                        _ => "Error".to_string(),
                    };
                    let message = match o.borrow().get("message") {
                        Some(m) => m.to_js_string(),
                        None => String::new(),
                    };
                    let e = super::builtins::make_error(&name, &message);
                    let Value::Object(dst) = &e else { unreachable!() };
                    if o.borrow().get("message").is_none() {
                        dst.borrow_mut().remove("message");
                    }
                    if o.borrow().has_own("stack") {
                        let accessor = o.borrow().accessor("stack").is_some();
                        let st = if accessor { o.stack_value() } else { o.borrow().get("stack").cloned().unwrap_or_default() };
                        dst.define_stack(None, Some(st));
                    }
                    self.stack.push(Frame::Cause { dst: dst.clone(), cause: o.borrow().get("cause").cloned() });
                    e
                } else {
                    match o.borrow().kind() {
                        crate::value::ObjectKind::Promise => return Err(data_clone_error("#<Promise>")),
                        crate::value::ObjectKind::Iterator(_) => return Err(data_clone_error("#<Object>")),
                        crate::value::ObjectKind::Builtin(_) => {}
                        _ => {}
                    }
                    let dst = ObjectRef::new(ObjectData::new(IndexMap::new(), None));
                    self.stack.push(Frame::Obj { dst: dst.clone(), own: Own::new_listing(o.clone()) });
                    Value::Object(dst)
                }
            }
            other => return Err(data_clone_error(&other.to_js_string())),
        };
        vm.tracker.track_allocation(&vm.limits)?;
        self.seen.push((v, copy.clone()));
        Ok(copy)
    }

    pub(crate) fn step(&mut self, vm: &mut super::Vm, input: Option<Value>) -> Result<Step> {
        if let Some(root) = self.root.take() {
            self.out = self.visit(vm, root)?;
        }
        if let Some(k) = self.pending.take() {
            // The frame of the object whose getter it was is on top.
            let dst = match self.stack.last() {
                Some(Frame::Obj { dst, .. }) => Some(dst.clone()),
                _ => None,
            };
            let c = self.visit(vm, input.unwrap_or_default())?;
            if let Some(dst) = dst {
                let old = dst.insert(k, c);
                drop(old);
            }
        }
        loop {
            let Some(top) = self.stack.last_mut() else {
                return Ok(Step::Done(vec![std::mem::take(&mut self.out)]));
            };
            match top {
                Frame::Obj { dst, own } => match own.next_prop() {
                    Some((k, Prop::Value(v))) => {
                        let dst = dst.clone();
                        let c = self.visit(vm, v)?;
                        let old = dst.insert(k, c);
                        drop(old);
                    }
                    Some((k, Prop::Getter(g))) => {
                        let this = own.object();
                        self.pending = Some(k);
                        return Ok(Step::Call(Pending::new(g, this, Vec::new())));
                    }
                    None => {
                        self.stack.pop();
                    }
                },
                Frame::Arr { src, dst, next } => {
                    if *next < src.len() {
                        let v = src.borrow()[*next].clone();
                        *next += 1;
                        let dst = dst.clone();
                        let c = self.visit(vm, v)?;
                        dst.push(c);
                    } else {
                        self.stack.pop();
                    }
                }
                Frame::Map { entries, dst, next } => {
                    if *next < entries.len() {
                        let (k, v) = entries[*next].clone();
                        *next += 1;
                        let dst = dst.clone();
                        let ck = self.visit(vm, k)?;
                        let cv = self.visit(vm, v)?;
                        let old = dst.borrow_mut().insert(ck, cv);
                        drop(old);
                    } else {
                        self.stack.pop();
                    }
                }
                Frame::Cause { dst, cause } => match cause.take() {
                    Some(c) => {
                        let dst = dst.clone();
                        let cc = self.visit(vm, c)?;
                        let mut d = dst.borrow_mut();
                        d.insert(Arc::from("cause"), cc);
                        d.hide(Arc::from("cause"));
                    }
                    None => {
                        self.stack.pop();
                    }
                },
            }
        }
    }
}

/// (0025) A `DOMException` named `name` (`atob`'s `InvalidCharacterError`).
pub(crate) fn dom_exception(name: &str, message: &str, code: i64) -> ZapcodeError {
    let e = super::builtins::make_error("Error", message);
    if let Value::Object(o) = &e {
        let mut b = o.borrow_mut();
        b.insert(Arc::from("name"), Value::String(Arc::from(name)));
        b.hide(Arc::from("name"));
        b.insert(Arc::from("code"), Value::Int(code));
        b.hide(Arc::from("code"));
        // (0031) The host's `DOMException`, as node throws.
        b.set_symbol(Arc::from(crate::value::DOM_MARK), Value::Bool(true));
    }
    ZapcodeError::Thrown(e)
}

/// (0025) `atob`'s and `btoa`'s error.
pub(crate) fn invalid_character() -> ZapcodeError {
    dom_exception("InvalidCharacterError", "Invalid character", 5)
}
