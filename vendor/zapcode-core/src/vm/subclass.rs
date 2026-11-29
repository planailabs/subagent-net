//! (0026) Subclasses of the built-ins: `class X extends Array` (`Map`,
//! `Set`, `WeakMap`, `WeakSet`, `Promise`, `Object`, `RegExp`, typed arrays,
//! `URL` and the other newer kinds; `Error` and its kin were already). An
//! instance is the built-in's own kind of value (a real array, map,
//! promise, …) whose prototype is the subclass's: `new X()` makes it empty,
//! and `super(…)` (an implicit constructor's too) does what the built-in's
//! constructor does to it. Its class's members are found before the
//! built-in's (which its prototype chain ends in); the built-in's statics
//! are the class's (`X.from`); what an array's `map`, `filter`, `slice`,
//! `splice`, `concat`, `flat` and `flatMap` and a promise's `then`,
//! `catch` and `finally` make (and the statics `X.from`, `X.of`,
//! `X.resolve`, …) is an `X` again, as `Symbol.species` has it.

use std::sync::Arc;

use indexmap::IndexMap;

use super::{builtins, Vm};
use crate::error::{Result, ZapcodeError};
use crate::value::{self, ObjectData, ObjectRef, Proto, Value};

/// The built-ins a class may extend (besides the error classes).
pub(crate) fn subclassable(name: &str) -> bool {
    matches!(name, "Array" | "Map" | "Set" | "WeakMap" | "WeakSet" | "Promise" | "Object" | "String" | "Number" | "Boolean" | "Iterator")
        || (super::is_ext_constructor(name) && !matches!(name, "Proxy" | "Symbol"))
}

/// The built-in a class's chain of parents ends in (its name).
pub(crate) fn builtin_base(class: &ObjectRef) -> Option<Arc<str>> {
    let mut cur = class.clone();
    for _ in 0..=crate::sandbox::MAX_VALUE_DEPTH {
        let parent = cur.borrow().class().map(|c| c.parent.clone())?;
        match parent {
            Some(Value::Object(p)) if p.borrow().class().is_some() => cur = p,
            Some(p @ Value::Object(_)) => return builtins::builtin_name(&p).filter(|n| subclassable(n)),
            _ => return None,
        }
    }
    None
}

/// The base of the class `v` is, if it is one.
pub(crate) fn base_of_value(v: &Value) -> Option<Arc<str>> {
    match v {
        Value::Object(c) if c.borrow().class().is_some() => builtin_base(c),
        _ => None,
    }
}

/// The prototype an array or a Set or Map has of its own (a subclass's).
pub(crate) fn custom_proto(v: &Value) -> Option<ObjectRef> {
    match v {
        Value::Array(a) => match &a.borrow().proto {
            Some(Value::Object(p)) => Some(p.clone()),
            _ => None,
        },
        Value::Map(m) => match &m.borrow().proto {
            Some(Value::Object(p)) => Some(p.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// `v` made an instance of the class whose prototype `proto` is (what a
/// species makes): an array, map or object with that prototype.
pub(crate) fn set_proto_of(v: &Value, proto: &ObjectRef) {
    match v {
        Value::Array(a) => a.borrow_mut().proto = Some(Value::Object(proto.clone())),
        Value::Map(m) => m.borrow_mut().proto = Some(Value::Object(proto.clone())),
        Value::Object(o) => o.borrow_mut().proto = Some(Value::Object(proto.clone())),
        _ => {}
    }
}

/// The object an array's or a Set's or Map's other properties (and
/// symbol-keyed ones, private names among them) are kept in (made if
/// `make`).
pub(crate) fn holder(v: &Value, make: bool) -> Option<ObjectRef> {
    match v {
        Value::Array(a) if make => Some(a.borrow_mut().props_mut()),
        Value::Array(a) => a.props(),
        Value::Map(m) if make => Some(m.borrow_mut().props.get_or_insert_with(|| ObjectRef::new(ObjectData::new(IndexMap::new(), Some(Value::Null)))).clone()),
        Value::Map(m) => m.borrow().props.clone(),
        _ => None,
    }
}

/// An array's or a Set's or Map's symbol-keyed property: its own, else its
/// class's (a private method, a `[Symbol.x]` member).
pub(crate) fn symbol_found(v: &Value, sym: &str) -> super::Found {
    if let Some(h) = holder(v, false) {
        let f = super::lookup_symbol_found(&h, sym);
        if !matches!(f, super::Found::Missing) {
            return f;
        }
    }
    match custom_proto(v) {
        Some(p) => super::lookup_symbol_found(&p, sym),
        None => super::Found::Missing,
    }
}

/// (0027) The prototype a typed array has of its own (a subclass's), as
/// what its species makes gets it.
pub(crate) fn typed_species(v: &Value) -> Option<Value> {
    match v {
        Value::Object(o) if super::binary::view_of(v).is_some_and(|(k, ..)| k.as_ref() != "DataView") => match o.proto_of() {
            Proto::Object(p) if p.builtin_identity().is_none() => Some(Value::Object(p)),
            _ => None,
        },
        _ => None,
    }
}

/// (0027) A typed array made one of the subclass whose prototype `p` is.
pub(crate) fn set_typed_proto(v: &Value, p: &Value) {
    if let Value::Object(o) = v {
        o.borrow_mut().proto = Some(p.clone());
    }
}

/// The name of the class whose prototype `p` is.
fn class_name(p: &ObjectRef) -> String {
    match p.borrow().get("constructor") {
        Some(Value::Object(c)) => c.borrow().class().map(|c| c.name.to_string()).unwrap_or_default(),
        _ => String::new(),
    }
}

/// The prototype of `v` when it is an instance of a subclass of a built-in.
pub(crate) fn species_proto(v: &Value) -> Option<ObjectRef> {
    if let Some(p) = custom_proto(v) {
        return Some(p);
    }
    match v {
        Value::Object(o) if builtins::is_promise(v) => match o.proto_of() {
            Proto::Object(p) if p.builtin_identity().is_none() => Some(p),
            _ => None,
        },
        _ => None,
    }
}

/// The prototype of the class `v` (a constructor a static was called on).
pub(crate) fn class_proto(v: &Value) -> Option<ObjectRef> {
    match v {
        Value::Object(c) => match c.borrow().class().map(|c| c.prototype.clone()) {
            Some(Value::Object(p)) => Some(p),
            _ => None,
        },
        _ => None,
    }
}

/// What an array's species is (`ArraySpeciesCreate`).
pub(crate) enum Species {
    /// A plain array.
    Plain,
    /// One with this prototype (a subclass without a constructor of its
    /// own: making it runs nothing of the script's).
    Proto(ObjectRef),
    /// One `new`ed by this class (its constructor is the script's).
    Construct(Value),
}

/// Whether the class (or one of its parents) has a constructor of its own.
pub(crate) fn has_own_constructor(class: &ObjectRef) -> bool {
    matches!(super::own_or_inherited_constructor(class), (Some(Value::Function(_)), _))
}

impl Vm {
    /// The species of an array `v` (its constructor's `[Symbol.species]`,
    /// a getter of a class run at once).
    pub(crate) fn species_of(&mut self, v: &Value) -> Result<Species> {
        let Some(p) = custom_proto(v) else { return Ok(Species::Plain) };
        let ctor = match super::lookup(&p, "constructor") {
            super::Found::Data(c) => c,
            _ => return Ok(Species::Plain),
        };
        let Value::Object(c) = &ctor else { return Ok(Species::Plain) };
        if c.borrow().class().is_none() {
            return Ok(Species::Plain);
        }
        let species = match super::lookup_symbol_found(c, "Symbol.species") {
            super::Found::Accessor(a) => match a.get {
                Some(g @ Value::Function(_)) => self.call_method_internal(&g, Some(ctor.clone()), Vec::new())?,
                _ => Value::Undefined,
            },
            super::Found::Data(d) => d,
            super::Found::Missing => ctor.clone(),
        };
        match &species {
            Value::Object(s) if s.borrow().class().is_some() && builtin_base(s).as_deref() == Some("Array") => {
                if has_own_constructor(s) {
                    Ok(Species::Construct(species.clone()))
                } else {
                    Ok(class_proto(&species).map_or(Species::Plain, Species::Proto))
                }
            }
            _ => Ok(Species::Plain),
        }
    }

    /// `obj[name] = value` on a subclass's instance (an array, a Set or
    /// Map): a setter of its class runs; a Set's or Map's property is its
    /// own. Pushes `obj` (`true`), or leaves it to the caller (`false`).
    pub(crate) fn subclass_set(&mut self, obj: &Value, name: &str, value: &Value) -> Result<bool> {
        if !matches!(obj, Value::Array(_) | Value::Map(_)) || value::is_index_key(name) {
            return Ok(false);
        }
        if let Some(p) = custom_proto(obj) {
            if let super::Found::Accessor(a) = super::lookup(&p, name) {
                return match a.set {
                    Some(setter) => {
                        self.drive_task(super::Task::call(super::tasks::Pending::new(setter, obj.clone(), vec![value.clone()]), vec![obj.clone()]), None)?;
                        Ok(true)
                    }
                    None => Err(ZapcodeError::TypeError(format!("Cannot set property {name} of #<{}> which has only a getter", class_name(&p)))),
                };
            }
        }
        if let Value::Map(m) = obj {
            if name == "size" {
                return Ok(false);
            }
            self.admit_inserted(std::slice::from_ref(value), "set", 0)?;
            let props = {
                let mut d = m.borrow_mut();
                d.props.get_or_insert_with(|| ObjectRef::new(ObjectData::new(IndexMap::new(), Some(Value::Null)))).clone()
            };
            let old = props.insert(Arc::from(name), value.clone());
            drop(old);
            self.push(obj.clone())?;
            return Ok(true);
        }
        Ok(false)
    }

    /// What `new C(…)` starts from, `C` (prototype `proto`) extending the
    /// built-in `base`: an empty one of its kind.
    pub(crate) fn subclass_instance(&mut self, base: &str, proto: &Value) -> Result<Value> {
        self.tracker.track_allocation(&self.limits)?;
        Ok(match base {
            "Array" => {
                let a = Value::array(Vec::new());
                if let Value::Array(arr) = &a {
                    arr.borrow_mut().proto = Some(proto.clone());
                }
                a
            }
            "Map" | "Set" | "WeakMap" | "WeakSet" => {
                let m = Value::new_map(matches!(base, "Set" | "WeakSet"));
                if let Value::Map(md) = &m {
                    let mut d = md.borrow_mut();
                    d.weak = base.starts_with("Weak");
                    d.proto = Some(proto.clone());
                }
                m
            }
            "Promise" => {
                let p = builtins::pending_promise();
                if let Value::Object(o) = &p {
                    o.borrow_mut().proto = Some(proto.clone());
                }
                p
            }
            // (0027) A wrapper.
            "String" => builtins::boxed(Value::String(Arc::from("")), Some(proto.clone())),
            "Number" => builtins::boxed(Value::Int(0), Some(proto.clone())),
            "Boolean" => builtins::boxed(Value::Bool(false), Some(proto.clone())),
            _ => Value::Object(ObjectRef::new(ObjectData::new(IndexMap::new(), Some(proto.clone())))),
        })
    }

    /// `super(…args)` reaching the built-in `base`: `this` made what its
    /// constructor makes. Pushes what `super(…)` gives (`this`), or starts
    /// what will (a promise's executor).
    pub(crate) fn init_builtin(&mut self, base: &str, this: Value, args: Vec<Value>) -> Result<()> {
        match (base, &this) {
            ("Array", Value::Array(arr)) => {
                let made = self.new_array(args)?;
                if let Value::Array(m) = made {
                    let items = m.take_items();
                    let old = arr.set_items(items);
                    drop(old);
                }
                self.push(this)
            }
            ("Map" | "Set" | "WeakMap" | "WeakSet", Value::Map(m)) => {
                let is_set = matches!(base, "Set" | "WeakSet");
                // Its own `set` (`add`): called with each entry, as JavaScript does.
                let own = custom_proto(&this).and_then(|p| match super::lookup(&p, if is_set { "add" } else { "set" }) {
                    super::Found::Data(f @ Value::Function(_)) => Some(f),
                    _ => None,
                });
                if let (Some(f), Some(src)) = (own, args.first().filter(|v| !matches!(v, Value::Undefined | Value::Null))) {
                    let items = src.iterable_items().ok_or_else(|| super::not_iterable(src, None))?;
                    return self.drive_task(super::Task::Feed { f, this, items, next: 0, pairs: !is_set }, None);
                }
                if let Some(src) = args.first().filter(|v| !matches!(v, Value::Undefined | Value::Null)) {
                    let made = super::construct_collection(is_set, Some(src))?;
                    if let Value::Map(made) = made {
                        let entries: Vec<(Value, Value)> = made.borrow().entries().map(|(k, v)| (k.clone(), v.clone())).collect();
                        let mut d = m.borrow_mut();
                        for (k, v) in entries {
                            if d.weak && !matches!(k, Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_)) {
                                return Err(ZapcodeError::TypeError(format!("Invalid value used {}", if is_set { "in weak set" } else { "as weak map key" })));
                            }
                            d.insert(k, v);
                        }
                    }
                }
                self.push(this)
            }
            ("Promise", Value::Object(_)) => {
                let executor = args.into_iter().next().unwrap_or_default();
                if !super::is_callable(&executor) {
                    return Err(ZapcodeError::TypeError(format!("Promise resolver {} is not a function", executor.to_js_string())));
                }
                let (resolve, reject, pair) = self.settlers(&this)?;
                self.last_receiver = None;
                self.drive_task(super::Task::executor(super::tasks::Pending::new(executor, Value::Undefined, vec![resolve, reject]), this, pair), None)
            }
            ("Object" | "Iterator", _) => self.push(this),
            // (0027) A wrapper of what the built-in makes of its argument.
            ("String" | "Number" | "Boolean", Value::Object(o)) => {
                // (0028) An object's own conversions run first (calls of the loop).
                if base != "Boolean" && args.first().is_some_and(super::needs_prim) {
                    let hint = if base == "String" { super::tasks::Hint::String } else { super::tasks::Hint::Number };
                    return self.drive_task(super::Task::prim(args[..1].to_vec(), hint, super::tasks::PrimOp::Boxed(Arc::from(base), Some(this.clone()))), None);
                }
                let v = if args.is_empty() && base != "Boolean" {
                    if base == "String" { Value::String(Arc::from("")) } else { Value::Int(0) }
                } else {
                    builtins::call_global_function(base, &args).unwrap_or_default()
                };
                box_into(o, v);
                self.push(this)
            }
            (_, Value::Object(o)) => {
                // A newer kind: made, then its kind and contents are the instance's.
                let made = self.construct_ext(base, args)?.unwrap_or_default();
                if let Value::Object(m) = made {
                    let proto = o.borrow().proto.clone();
                    let mut data = std::mem::take(&mut *m.borrow_mut());
                    data.proto = proto;
                    let old = std::mem::replace(&mut *o.borrow_mut(), data);
                    drop(old);
                }
                self.push(this)
            }
            _ => self.push(this),
        }
    }

    /// A static of the built-in (`from`, `of`, `resolve`, …) called on a
    /// subclass `class`: what it made, an instance of the subclass.
    pub(crate) fn species_static(&mut self, class: &Value, base: &str, method: &str, made: Value) -> Result<Option<Value>> {
        let Some(proto) = class_proto(class) else { return Ok(Some(made)) };
        match (base, method) {
            ("Array", "from" | "of") => {
                // A constructor of its own: `new`ed (with the length), given the items.
                if let (Value::Object(c), Value::Array(a)) = (class, &made) {
                    if has_own_constructor(c) {
                        let items = a.take_items();
                        let n = items.len();
                        self.drive_task(super::Task::Fill { call: Some(Box::new(super::tasks::Pending::construct(class.clone(), vec![Value::Int(n as i64)]))), items }, None)?;
                        return Ok(None);
                    }
                }
                set_proto_of(&made, &proto);
                Ok(Some(made))
            }
            // (0027) A typed array of the subclass.
            (k, "from" | "of") if super::binary::is_typed(k) => {
                set_typed_proto(&made, &Value::Object(proto));
                Ok(Some(made))
            }
            // A promise of the subclass that adopts what was made.
            ("Promise", "resolve" | "reject" | "all" | "allSettled" | "race" | "any") => {
                if builtins::is_promise(&made) && species_proto(&made).is_some_and(|p| p.ptr_eq(&proto)) {
                    return Ok(Some(made));
                }
                let p = self.subclass_instance("Promise", &Value::Object(proto))?;
                self.resolve_promise(&p, made)?;
                Ok(Some(p))
            }
            _ => Ok(Some(made)),
        }
    }
}

/// (0027) The instance `o` (a subclass's) made a wrapper of `v`.
pub(super) fn box_into(o: &crate::value::ObjectRef, v: Value) {
    let proto = o.borrow().proto.clone();
    if let Value::Object(m) = builtins::boxed(v, proto) {
        let data = std::mem::take(&mut *m.borrow_mut());
        let old = std::mem::replace(&mut *o.borrow_mut(), data);
        drop(old);
    }
}
