//! (0027) Iterator helpers: the global `Iterator` (`Iterator.from`,
//! `Iterator.prototype`, `class X extends Iterator`) and the methods every
//! iterator inheriting from it has: the built-in iterators (arrays', Sets',
//! Maps', strings', `matchAll`'s), generators, the helpers themselves and
//! `Iterator.from`'s wrappers. `map`, `filter`, `take`, `drop` and
//! `flatMap` give a helper that reads its iterator as it is read; `reduce`,
//! `toArray`, `forEach`, `some`, `every` and `find` read it through. Each
//! `next()` of the iterator read, and each callback, is a call of the loop
//! (so it may make a tool call, and the run suspend and resume from bytes);
//! what the work has done so far waits in a `Task::IterOp`.

use std::sync::Arc;

use indexmap::IndexMap;

use super::tasks::{Pending, Step, Task};
use super::{builtin_method, builtins, is_callable, Vm};
use crate::error::{Result, ZapcodeError};
use crate::value::{Ext, Helper, HelperOp, IterKind, ObjectData, ObjectKind, ObjectRef, Value};

/// The methods `Iterator.prototype` has.
pub(crate) const METHODS: [&str; 11] = ["map", "filter", "take", "drop", "flatMap", "reduce", "toArray", "forEach", "some", "every", "find"];

/// What `reduce`, `toArray` & co. do with each item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Eager {
    ToArray,
    ForEach,
    Reduce,
    Some,
    Every,
    Find,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Stage {
    Start,
    /// A `next()` of the iterator read is running.
    Pull,
    /// `drop`'s skipping `next()`.
    Skip,
    /// The callback is running.
    Called,
    /// `flatMap`'s inner iterable's `[Symbol.iterator]()`.
    GotInner,
    /// `flatMap`'s inner iterator's `next()`.
    PullInner,
    /// The iterator's `return()` (it is closed), then the result.
    Closed,
}

/// A helper's `next()`, `return()`, or a method reading an iterator through.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct IterOp {
    /// The helper stepped (`None`: an eager method).
    helper: Option<ObjectRef>,
    eager: Option<Eager>,
    /// `return()` of the helper.
    closing: bool,
    src: Value,
    next: Value,
    f: Value,
    counter: u64,
    acc: Option<Value>,
    out: Vec<Value>,
    item: Value,
    result: Value,
    stage: Stage,
    /// The iterators still to close (their `return()`), first first.
    to_close: Vec<Value>,
}

fn type_error(m: impl Into<String>) -> ZapcodeError {
    ZapcodeError::TypeError(m.into())
}

/// An iterator result's `done` and `value` (`TypeError` if it is no object).
fn result_of(r: &Value) -> Result<Option<Value>> {
    match r {
        Value::Object(o) => {
            let done = o.lookup_data("done").is_some_and(|d| d.is_truthy());
            Ok((!done).then(|| o.lookup_data("value").unwrap_or(Value::Undefined)))
        }
        Value::Array(_) | Value::Map(_) | Value::Function(_) => Ok(None),
        other => Err(type_error(format!("Iterator result {} is not an object", other.to_js_string()))),
    }
}

/// The iterator `v` is read as (itself) and its `next`: a built-in one's,
/// a generator's, a helper's, or a script's own `next`.
pub(crate) fn record(v: &Value) -> Option<(Value, Value)> {
    match v {
        Value::Generator(g) if !g.is_async => Some((v.clone(), builtin_method("__generator__", "next"))),
        Value::Object(o) => {
            let b = o.borrow();
            match b.kind() {
                ObjectKind::Iterator(it) if it.is_custom() => Some((it.source.clone(), it.next.clone().unwrap_or_default())),
                ObjectKind::Iterator(_) => Some((v.clone(), builtin_method("__iterator__", "next"))),
                ObjectKind::Ext(x) if matches!(**x, Ext::Helper(_)) => Some((v.clone(), builtin_method("__iterhelper__", "next"))),
                _ => {
                    drop(b);
                    let next = match super::lookup(o, "next") {
                        super::Found::Data(f) => f,
                        _ => Value::Undefined,
                    };
                    Some((v.clone(), next))
                }
            }
        }
        _ => None,
    }
}

/// The `return` of the iterator `v`, if it has one.
fn return_of(v: &Value) -> Option<Value> {
    match v {
        Value::Generator(_) => Some(builtin_method("__generator__", "return")),
        Value::Object(o) => match o.borrow().kind() {
            ObjectKind::Iterator(_) => None,
            ObjectKind::Ext(x) if matches!(**x, Ext::Helper(_)) => Some(builtin_method("__iterhelper__", "return")),
            _ => match super::lookup(o, "return") {
                super::Found::Data(f) if is_callable(&f) => Some(f),
                _ => None,
            },
        },
        _ => None,
    }
}

/// Whether `v` inherits from `Iterator.prototype` (a built-in iterator, a
/// generator, a helper, an object whose chain has it).
pub(crate) fn is_iterator_instance(v: &Value) -> bool {
    match v {
        Value::Generator(g) => !g.is_async,
        Value::Object(o) => {
            if o.borrow().is_iterator() || matches!(o.borrow().ext(), Some(Ext::Helper(_))) {
                return true;
            }
            match builtins::builtin_proto("Iterator.prototype") {
                Value::Object(p) => super::inherits_from(v, &p),
                _ => false,
            }
        }
        _ => false,
    }
}

/// A built-in iterator over `v`, if it is one of the built-in iterables
/// (an iterator, a generator or a helper is itself).
pub(crate) fn builtin_iterator(v: &Value) -> Option<Value> {
    Some(match v {
        Value::Array(a) => Value::iterator(Value::Array(a.clone()), IterKind::Values),
        Value::String(s) => Value::string_iterator(s),
        Value::Map(m) if !m.borrow().weak => {
            let kind = if m.borrow().is_set { IterKind::Values } else { IterKind::Entries };
            Value::iterator(Value::Map(m.clone()), kind)
        }
        Value::Generator(g) if !g.is_async => v.clone(),
        Value::Object(o) if o.borrow().is_iterator() || matches!(o.borrow().ext(), Some(Ext::Helper(_))) => v.clone(),
        Value::Object(o) if matches!(o.borrow().ext(), Some(Ext::View { kind, .. }) if kind.as_ref() != "DataView") => Value::iterator(Value::array(super::binary::typed_items(v).unwrap_or_default()), IterKind::Values),
        _ => return None,
    })
}

/// A helper object.
fn helper_object(h: Helper) -> Value {
    let tag = if h.op == HelperOp::Wrap { "Iterator" } else { "Iterator Helper" };
    let mut d = ObjectData::with_kind(IndexMap::new(), ObjectKind::Ext(Box::new(Ext::Helper(Box::new(h)))));
    // Its `next`, `return` and `[Symbol.iterator]` (itself) as a script's
    // iterator has them, so everything that iterates takes it.
    for k in ["next", "return"] {
        d.insert(Arc::from(k), builtin_method("__iterhelper__", k));
        d.hide(Arc::from(k));
    }
    d.set_symbol(Arc::from(builtins::ITERATOR), builtin_method("__iterator__", "@@iterator"));
    d.hide_symbol(Arc::from(builtins::ITERATOR));
    d.set_symbol(Arc::from(crate::value::TO_STRING_TAG), Value::String(Arc::from(tag)));
    d.hide_symbol(Arc::from(crate::value::TO_STRING_TAG));
    Value::Object(ObjectRef::new(d))
}

fn with_helper<R>(o: &ObjectRef, f: impl FnOnce(&mut Helper) -> R) -> Option<R> {
    let mut b = o.borrow_mut();
    match b.ext_mut() {
        Some(Ext::Helper(h)) => Some(f(h)),
        _ => None,
    }
}

impl IterOp {
    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        if let Some(h) = &self.helper {
            out.push(Value::Object(h.clone()));
        }
        out.extend([self.src.clone(), self.next.clone(), self.f.clone(), self.item.clone(), self.result.clone()]);
        out.extend(self.acc.iter().cloned());
        out.extend(self.out.iter().cloned());
        out.extend(self.to_close.iter().cloned());
    }

    fn pull(&mut self, stage: Stage) -> Step {
        self.stage = stage;
        Step::Call(Pending::new(self.next.clone(), self.src.clone(), Vec::new()))
    }

    /// Close the iterator read (its `return()`), then give `result`.
    fn close(&mut self, vm: &Vm, result: Value) -> Step {
        self.result = result;
        self.to_close.push(self.src.clone());
        self.stage = Stage::Closed;
        self.closed_step(vm)
    }

    /// The next `return()` to call, or the result.
    fn closed_step(&mut self, vm: &Vm) -> Step {
        while !self.to_close.is_empty() {
            let it = self.to_close.remove(0);
            if let Some(r) = return_of(&it) {
                return Step::Call(Pending::new(r, it, Vec::new()));
            }
        }
        let r = std::mem::take(&mut self.result);
        match &self.helper {
            Some(_) => Step::New(vm.make_iterator_result(Value::Undefined, true)),
            None => Step::Done(vec![r]),
        }
    }

    fn count(&mut self) -> Value {
        let c = self.counter;
        self.counter += 1;
        if let Some(h) = &self.helper {
            with_helper(h, |h| h.counter = self.counter);
        }
        Value::Int(c as i64)
    }

    /// (0028) While its callback (or `flatMap`'s inner iterable) runs: the
    /// iterator it reads, which a throw there closes (its `return()`), and
    /// the helper that is then done.
    pub(crate) fn closer(&self) -> Option<(Value, Option<ObjectRef>)> {
        let closes = matches!(self.stage, Stage::Called) || (self.eager.is_none() && matches!(self.stage, Stage::GotInner | Stage::PullInner));
        (closes && !self.closing).then(|| (self.src.clone(), self.helper.clone()))
    }

    pub(crate) fn step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        match self.eager {
            Some(kind) => self.eager_step(vm, kind, input),
            None => self.lazy_step(vm, input),
        }
    }

    fn eager_step(&mut self, vm: &mut Vm, kind: Eager, input: Option<Value>) -> Result<Step> {
        let input = input.unwrap_or_default();
        match self.stage {
            Stage::Start => Ok(self.pull(Stage::Pull)),
            Stage::Pull => {
                let Some(v) = result_of(&input)? else {
                    return Ok(match kind {
                        Eager::ToArray => Step::New(Value::array(std::mem::take(&mut self.out))),
                        Eager::ForEach | Eager::Find => Step::Done(vec![Value::Undefined]),
                        Eager::Reduce => match self.acc.take() {
                            Some(a) => Step::Done(vec![a]),
                            None => return Err(type_error("Reduce of a done iterator with no initial value")),
                        },
                        Eager::Some => Step::Done(vec![Value::Bool(false)]),
                        Eager::Every => Step::Done(vec![Value::Bool(true)]),
                    });
                };
                match kind {
                    Eager::ToArray => {
                        vm.admit_inserted(std::slice::from_ref(&v), "push", 0)?;
                        self.out.push(v);
                        Ok(self.pull(Stage::Pull))
                    }
                    Eager::Reduce if self.acc.is_none() => {
                        self.acc = Some(v);
                        self.count();
                        Ok(self.pull(Stage::Pull))
                    }
                    Eager::Reduce => {
                        let c = self.count();
                        self.stage = Stage::Called;
                        Ok(Step::Call(Pending::new(self.f.clone(), Value::Undefined, vec![self.acc.clone().unwrap_or_default(), v, c])))
                    }
                    _ => {
                        let c = self.count();
                        self.item = v.clone();
                        self.stage = Stage::Called;
                        Ok(Step::Call(Pending::new(self.f.clone(), Value::Undefined, vec![v, c])))
                    }
                }
            }
            Stage::Called => match kind {
                Eager::Reduce => {
                    self.acc = Some(input);
                    Ok(self.pull(Stage::Pull))
                }
                Eager::Some if input.is_truthy() => Ok(self.close(vm, Value::Bool(true))),
                Eager::Every if !input.is_truthy() => Ok(self.close(vm, Value::Bool(false))),
                Eager::Find if input.is_truthy() => {
                    let item = std::mem::take(&mut self.item);
                    Ok(self.close(vm, item))
                }
                _ => Ok(self.pull(Stage::Pull)),
            },
            Stage::Closed => Ok(self.closed_step(vm)),
            _ => Ok(Step::Done(vec![Value::Undefined])),
        }
    }

    fn lazy_step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        let h = self.helper.clone().expect("a helper");
        let state = || -> Helper {
            match h.borrow().ext() {
                Some(Ext::Helper(x)) => (**x).clone(),
                _ => unreachable!("a helper"),
            }
        };
        let done = |vm: &Vm| Step::New(vm.make_iterator_result(Value::Undefined, true));
        let mut input = input;
        loop {
            let st = state();
            match self.stage {
                Stage::Start => {
                    if self.closing {
                        if st.done {
                            return Ok(done(vm));
                        }
                        with_helper(&h, |x| {
                            x.done = true;
                            x.inner = None
                        });
                        // An inner iterator first, then the outer one.
                        if let Some((inner, _)) = st.inner.clone() {
                            self.to_close.push(inner);
                        }
                        return Ok(self.close(vm, Value::Undefined));
                    }
                    if st.done {
                        return Ok(done(vm));
                    }
                    match st.op {
                        HelperOp::Take if st.remaining <= 0.0 => {
                            with_helper(&h, |x| x.done = true);
                            return Ok(self.close(vm, Value::Undefined));
                        }
                        HelperOp::Drop if st.remaining > 0.0 => return Ok(self.pull(Stage::Skip)),
                        HelperOp::FlatMap if st.inner.is_some() => {
                            let (it, next) = st.inner.clone().expect("an inner iterator");
                            self.stage = Stage::PullInner;
                            return Ok(Step::Call(Pending::new(next, it, Vec::new())));
                        }
                        _ => return Ok(self.pull(Stage::Pull)),
                    }
                }
                Stage::Skip => {
                    let r = input.take().unwrap_or_default();
                    if result_of(&r)?.is_none() {
                        with_helper(&h, |x| x.done = true);
                        return Ok(done(vm));
                    }
                    with_helper(&h, |x| x.remaining -= 1.0);
                    self.stage = Stage::Start;
                }
                Stage::Pull => {
                    let r = input.take().unwrap_or_default();
                    if st.op == HelperOp::Wrap {
                        return Ok(Step::Done(vec![r]));
                    }
                    let Some(v) = result_of(&r)? else {
                        with_helper(&h, |x| x.done = true);
                        return Ok(done(vm));
                    };
                    match st.op {
                        HelperOp::Take => {
                            with_helper(&h, |x| x.remaining -= 1.0);
                            return Ok(Step::New(vm.make_iterator_result(v, false)));
                        }
                        HelperOp::Drop => return Ok(Step::New(vm.make_iterator_result(v, false))),
                        _ => {
                            let c = self.count();
                            self.item = v.clone();
                            self.stage = Stage::Called;
                            return Ok(Step::Call(Pending::new(st.f.clone(), Value::Undefined, vec![v, c])));
                        }
                    }
                }
                Stage::Called => {
                    let r = input.take().unwrap_or_default();
                    match st.op {
                        HelperOp::Map => return Ok(Step::New(vm.make_iterator_result(r, false))),
                        HelperOp::Filter if r.is_truthy() => return Ok(Step::New(vm.make_iterator_result(std::mem::take(&mut self.item), false))),
                        HelperOp::Filter => self.stage = Stage::Start,
                        _ => {
                            // flatMap: what the callback gave, iterated (a
                            // string is refused, as JavaScript does).
                            if !matches!(r, Value::Object(_) | Value::Array(_) | Value::Map(_) | Value::Generator(_)) {
                                return Err(type_error("Iterator.prototype.flatMap called on non-object"));
                            }
                            if let Some(it) = builtin_iterator(&r) {
                                let rec = record(&it).expect("an iterator");
                                with_helper(&h, |x| x.inner = Some(rec));
                                self.stage = Stage::Start;
                            } else if let Some(f) = super::tasks::script_iterator_fn(&r) {
                                self.stage = Stage::GotInner;
                                return Ok(Step::Call(Pending::new(f, r, Vec::new())));
                            } else {
                                let rec = record(&r).expect("an object");
                                with_helper(&h, |x| x.inner = Some(rec));
                                self.stage = Stage::Start;
                            }
                        }
                    }
                }
                Stage::GotInner => {
                    let r = input.take().unwrap_or_default();
                    let Some(rec) = record(&r).filter(|_| matches!(r, Value::Object(_) | Value::Generator(_))) else {
                        return Err(type_error(format!("Result of the Symbol.iterator method is not an object")));
                    };
                    with_helper(&h, |x| x.inner = Some(rec));
                    self.stage = Stage::Start;
                }
                Stage::PullInner => {
                    let r = input.take().unwrap_or_default();
                    match result_of(&r)? {
                        Some(v) => return Ok(Step::New(vm.make_iterator_result(v, false))),
                        None => {
                            with_helper(&h, |x| x.inner = None);
                            self.stage = Stage::Start;
                        }
                    }
                }
                Stage::Closed => return Ok(self.closed_step(vm)),
            }
        }
    }
}

impl Vm {
    /// `it.m(…)` of `Iterator.prototype` (`Ok(true)`: done, its result
    /// pushed or a task started that pushes it).
    pub(crate) fn iterator_method(&mut self, receiver: Option<Value>, method: &str, args: Vec<Value>) -> Result<()> {
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        let this = receiver.unwrap_or_default();
        let Some((src, next)) = record(&this).filter(|_| matches!(this, Value::Object(_) | Value::Generator(_))) else {
            return Err(type_error(format!("Iterator.prototype.{method} called on non-object")));
        };
        let needs_fn = !matches!(method, "take" | "drop" | "toArray");
        if needs_fn && !is_callable(&arg(0)) {
            return Err(type_error(format!("string \"Iterator.prototype.{method}\" is not a function")));
        }
        let op = match method {
            "map" => Some(HelperOp::Map),
            "filter" => Some(HelperOp::Filter),
            "take" => Some(HelperOp::Take),
            "drop" => Some(HelperOp::Drop),
            "flatMap" => Some(HelperOp::FlatMap),
            _ => None,
        };
        if let Some(op) = op {
            let mut remaining = 0.0;
            if matches!(op, HelperOp::Take | HelperOp::Drop) {
                let n = arg(0).to_number();
                if n.is_nan() || n < 0.0 {
                    let shown = match arg(0) {
                        Value::Undefined => "undefined".to_string(),
                        v => v.to_js_string(),
                    };
                    return Err(ZapcodeError::RangeError(format!("{shown} must be positive")));
                }
                remaining = n.trunc();
            }
            self.tracker.track_allocation(&self.limits)?;
            let f = if needs_fn { arg(0) } else { Value::Undefined };
            return self.push_new(helper_object(Helper { op, src, next, f, counter: 0, remaining, inner: None, done: false }));
        }
        let eager = match method {
            "toArray" => Eager::ToArray,
            "forEach" => Eager::ForEach,
            "reduce" => Eager::Reduce,
            "some" => Eager::Some,
            "every" => Eager::Every,
            _ => Eager::Find,
        };
        let acc = (eager == Eager::Reduce && args.len() > 1).then(|| arg(1));
        let task = IterOp { helper: None, eager: Some(eager), closing: false, src, next, f: arg(0), counter: 0, acc, out: Vec::new(), item: Value::Undefined, result: Value::Undefined, stage: Stage::Start, to_close: Vec::new() };
        self.drive_task(Task::IterOp(Box::new(task)), None)
    }

    /// A helper's `next()` or `return()`.
    pub(crate) fn helper_method(&mut self, receiver: Option<Value>, method: &str) -> Result<()> {
        let Some(Value::Object(h)) = receiver.filter(|r| matches!(r, Value::Object(o) if matches!(o.borrow().ext(), Some(Ext::Helper(_))))) else {
            return Err(type_error(format!("Method Iterator Helper.prototype.{method} called on incompatible receiver")));
        };
        let (src, next) = with_helper(&h, |x| (x.src.clone(), x.next.clone())).unwrap_or_default();
        let op = with_helper(&h, |x| x.op).unwrap_or(HelperOp::Map);
        // A wrapper's `return()` is its iterator's (or `{ value: undefined, done: true }`).
        if method == "return" && op == HelperOp::Wrap {
            return match return_of(&src) {
                Some(r) => self.drive_task(Task::get(Pending::new(r, src, Vec::new())), None),
                None => {
                    let r = self.make_iterator_result(Value::Undefined, true);
                    self.push_new(r)
                }
            };
        }
        let task = IterOp { helper: Some(h), eager: None, closing: method == "return", src, next, f: Value::Undefined, counter: 0, acc: None, out: Vec::new(), item: Value::Undefined, result: Value::Undefined, stage: Stage::Start, to_close: Vec::new() };
        let counter = with_helper(task.helper.as_ref().expect("a helper"), |x| x.counter).unwrap_or(0);
        let mut task = task;
        task.counter = counter;
        self.drive_task(Task::IterOp(Box::new(task)), None)
    }

    /// `Iterator.from(v)`: a built-in iterable's iterator, an iterator that
    /// inherits from `Iterator.prototype` as it is, any other wrapped.
    pub(crate) fn iterator_from(&mut self, v: Value) -> Result<()> {
        if let Some(it) = builtin_iterator(&v) {
            return self.push_new(it);
        }
        if !matches!(v, Value::Object(_)) {
            return Err(type_error("Iterator.from called on non-object"));
        }
        if let Some(f) = super::tasks::script_iterator_fn(&v) {
            return self.drive_task(Task::IterFrom { call: Some(Box::new(Pending::new(f, v, Vec::new()))) }, None);
        }
        let w = wrap(v);
        self.push_new(w)
    }
}

/// `Iterator.from`'s wrapper of `it` (unless it inherits from `Iterator.prototype`).
pub(crate) fn wrap(it: Value) -> Value {
    if is_iterator_instance(&it) {
        return it;
    }
    let next = match &it {
        Value::Object(o) => match super::lookup(o, "next") {
            super::Found::Data(f) => f,
            _ => Value::Undefined,
        },
        _ => Value::Undefined,
    };
    helper_object(Helper { op: HelperOp::Wrap, src: it, next, f: Value::Undefined, counter: 0, remaining: 0.0, inner: None, done: false })
}

impl Vm {
    /// (0028) What a callback of an iterator helper (or of `reduce` & co.)
    /// threw leaves it: the helper done, and the iterator it reads closed
    /// (its `return()`, a call of the loop), then the throw goes on. `Ok(true)`:
    /// the `return()` runs; `false`: it has none.
    pub(crate) fn close_helper_on_throw(&mut self, src: Value, helper: Option<ObjectRef>, thrown: Value) -> Result<bool> {
        if let Some(h) = &helper {
            with_helper(h, |x| {
                x.done = true;
                x.inner = None;
            });
        }
        let Some(r) = return_of(&src) else { return Ok(false) };
        self.drive_task(Task::raise(Pending::new(r, src, Vec::new()), thrown), None)?;
        Ok(true)
    }
}
