//! (subnet patch) Work that runs getters and setters: listing an object's
//! properties (`JSON.stringify`, spread, `Object.values`/`entries`/`assign`,
//! object rest) and assigning through a setter. Each getter or setter runs
//! as an ordinary call of the VM's loop, not in a nested native loop, so it
//! may make a tool call (and the run suspend, and resume from bytes); what
//! the work has done so far waits meanwhile in a `Continuation::Task`, which
//! snapshots keep.

use std::sync::Arc;

use indexmap::IndexMap;

use super::builtins::json_quote;
use super::Vm;
use crate::compiler::instruction::PropTag;
use crate::error::{Result, ZapcodeError};
use crate::sandbox::MAX_VALUE_DEPTH;
use crate::value::{ArrayRef, ObjectRef, Value};

/// A call a task waits for: `f` on `this` with `args`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Pending {
    f: Value,
    this: Value,
    args: Vec<Value>,
}

impl Pending {
    pub(crate) fn new(f: Value, this: Value, args: Vec<Value>) -> Self {
        Pending { f, this, args }
    }
}

/// What a task does next.
pub(crate) enum Step {
    /// Run this call and come back with what it returns.
    Call(Pending),
    /// Done: push these (values that exist already).
    Done(Vec<Value>),
    /// Done: push this new value (admitted as such).
    New(Value),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum Task {
    /// Make a call, then push `then` (not what it returned): a setter.
    Call { call: Option<Box<Pending>>, then: Vec<Value> },
    List(Box<List>),
    Assign(Box<Assign>),
    Literal(Box<Literal>),
    Json(Box<Json>),
}

impl Task {
    pub(crate) fn call(call: Pending, then: Vec<Value>) -> Task {
        Task::Call { call: Some(Box::new(call)), then }
    }

    pub(crate) fn list(obj: ObjectRef, except: Vec<String>, listed: Listed) -> Task {
        Task::List(Box::new(List { own: Own::new(obj, &except), out: Vec::new(), pending: None, listed }))
    }

    pub(crate) fn assign(target: ObjectRef, sources: Vec<Value>) -> Task {
        Task::Assign(Box::new(Assign { target, sources, next: 0, own: None, pending: None }))
    }

    pub(crate) fn literal(entries: Vec<LitEntry>) -> Task {
        Task::Literal(Box::new(Literal { obj: ObjectRef::from(IndexMap::new()), entries, next: 0, own: None, pending: None }))
    }

    pub(crate) fn json(root: Value, cap: usize) -> Task {
        Task::Json(Box::new(Json { root: Some(root), out: String::new(), stack: Vec::new(), cap, pending: None }))
    }

    /// Go on, with what the call it waited for returned.
    fn step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        match self {
            Task::Call { call, then } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None => Ok(Step::Done(std::mem::take(then))),
            },
            Task::List(t) => t.step(input),
            Task::Assign(t) => t.step(vm, input),
            Task::Literal(t) => t.step(input),
            Task::Json(t) => t.step(vm, input),
        }
    }

    /// The values it holds (for the memory audit).
    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        let pending = |p: &Option<Box<Pending>>, out: &mut Vec<Value>| {
            if let Some(p) = p {
                out.push(p.f.clone());
                out.push(p.this.clone());
                out.extend(p.args.iter().cloned());
            }
        };
        let own = |o: &Own, out: &mut Vec<Value>| out.push(Value::Object(o.obj.clone()));
        match self {
            Task::Call { call, then } => {
                pending(call, out);
                out.extend(then.iter().cloned());
            }
            Task::List(t) => {
                own(&t.own, out);
                out.extend(t.out.iter().map(|(_, v)| v.clone()));
            }
            Task::Assign(t) => {
                out.push(Value::Object(t.target.clone()));
                out.extend(t.sources.iter().cloned());
            }
            Task::Literal(t) => {
                out.push(Value::Object(t.obj.clone()));
                for e in &t.entries[t.next.min(t.entries.len())..] {
                    match e {
                        LitEntry::Kv(k, v, _) => out.extend([k.clone(), v.clone()]),
                        LitEntry::Spread(v) => out.push(v.clone()),
                    }
                }
                if let Some(o) = &t.own {
                    own(o, out);
                }
            }
            Task::Json(t) => {
                out.extend(t.root.iter().cloned());
                for f in &t.stack {
                    match f {
                        JsonFrame::Array { arr, .. } => out.push(Value::Array(arr.clone())),
                        JsonFrame::Object { own: o, .. } => own(o, out),
                    }
                }
            }
        }
    }
}

impl Vm {
    /// (subnet patch) Run `task` (going on with `input`, what the call it
    /// waited for returned): until it is done, or until it calls a getter or
    /// setter, which is pushed as a frame of the loop with the task waiting
    /// for it.
    #[inline(never)]
    pub(super) fn drive_task(&mut self, mut task: Task, mut input: Option<Value>) -> Result<()> {
        loop {
            match task.step(self, input.take())? {
                Step::Done(values) => {
                    for v in values {
                        self.push(v)?;
                    }
                    return Ok(());
                }
                Step::New(v) => return self.push_new(v),
                Step::Call(Pending { f: Value::Function(c), this, args }) => {
                    let caller_frame_depth = self.frames.len();
                    self.last_receiver = None;
                    self.last_receiver_source = None;
                    self.push_call_frame(&c, &args, Some(this))?;
                    self.continuations.push(super::Continuation::Task {
                        task: Box::new(task),
                        caller_frame_depth,
                        callback_frame_index: caller_frame_depth,
                    });
                    return Ok(());
                }
                // Not a function: as if it returned `undefined`.
                Step::Call(_) => input = Some(Value::Undefined),
            }
        }
    }
}

/// An object's own enumerable properties, one at a time: the keys as they
/// are when the listing starts, each read when it is reached (a key deleted
/// meanwhile is skipped).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Own {
    obj: ObjectRef,
    keys: Vec<Arc<str>>,
    next: usize,
}

/// A property as read: its value, or the getter to run for it.
enum Prop {
    Value(Value),
    Getter(Value),
}

impl Own {
    fn new(obj: ObjectRef, except: &[String]) -> Own {
        let keys = obj
            .borrow()
            .enumerable()
            .map(|(k, _)| k.clone())
            .filter(|k| !except.iter().any(|x| x.as_str() == k.as_ref()))
            .collect();
        Own { obj, keys, next: 0 }
    }

    fn next(&mut self) -> Option<(Arc<str>, Prop)> {
        while let Some(k) = self.keys.get(self.next).cloned() {
            self.next += 1;
            let data = self.obj.borrow();
            if let Some(a) = data.accessor(&k) {
                return Some((k, a.get.clone().map_or(Prop::Value(Value::Undefined), Prop::Getter)));
            }
            if let Some(v) = data.get(&k) {
                return Some((k, Prop::Value(v.clone())));
            }
        }
        None
    }

    /// A call of `getter` on the object.
    fn get(&self, getter: Value) -> Step {
        Step::Call(Pending::new(getter, Value::Object(self.obj.clone()), Vec::new()))
    }
}

/// What a listing gives.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(crate) enum Listed {
    /// `Object.values`: the values.
    Values,
    /// `Object.entries`: `[key, value]` pairs.
    Entries,
    /// Object rest: an object of them.
    Rest,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct List {
    own: Own,
    out: Vec<(Arc<str>, Value)>,
    /// The key whose getter runs.
    pending: Option<Arc<str>>,
    listed: Listed,
}

impl List {
    fn step(&mut self, input: Option<Value>) -> Result<Step> {
        if let Some(k) = self.pending.take() {
            self.out.push((k, input.unwrap_or(Value::Undefined)));
        }
        while let Some((k, p)) = self.own.next() {
            match p {
                Prop::Value(v) => self.out.push((k, v)),
                Prop::Getter(g) => {
                    self.pending = Some(k);
                    return Ok(self.own.get(g));
                }
            }
        }
        let out = std::mem::take(&mut self.out);
        Ok(Step::New(match self.listed {
            Listed::Values => Value::array(out.into_iter().map(|(_, v)| v).collect()),
            Listed::Entries => Value::array(out.into_iter().map(|(k, v)| Value::array(vec![Value::String(k), v])).collect()),
            Listed::Rest => Value::object(out.into_iter().collect()),
        }))
    }
}

/// `Object.assign(target, ...sources)`: each source's own enumerable
/// properties read (getters run) and assigned to the target (setters run),
/// one after the other.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Assign {
    target: ObjectRef,
    sources: Vec<Value>,
    next: usize,
    own: Option<Own>,
    /// The key whose getter runs (to be assigned what it returns).
    pending: Option<Arc<str>>,
}

impl Assign {
    fn step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        if let Some(k) = self.pending.take() {
            if let Some(setter) = vm.assign(&self.target, k, input.unwrap_or(Value::Undefined))? {
                return Ok(Step::Call(setter));
            }
        }
        loop {
            if let Some(own) = &mut self.own {
                match own.next() {
                    Some((k, Prop::Value(v))) => {
                        if let Some(setter) = vm.assign(&self.target, k, v)? {
                            return Ok(Step::Call(setter));
                        }
                        continue;
                    }
                    Some((k, Prop::Getter(g))) => {
                        self.pending = Some(k);
                        return Ok(own.get(g));
                    }
                    None => self.own = None,
                }
            }
            match self.sources.get(self.next) {
                Some(Value::Object(src)) => self.own = Some(Own::new(src.clone(), &[])),
                Some(_) => {}
                None => return Ok(Step::Done(vec![Value::Object(self.target.clone())])),
            }
            self.next += 1;
        }
    }
}

/// An entry of an object literal.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum LitEntry {
    /// A key and its value (or getter, or setter, or prototype).
    Kv(Value, Value, PropTag),
    /// `...source`.
    Spread(Value),
}

/// An object literal being made: its entries in order, a spread source's
/// own enumerable properties copied with their getters run.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Literal {
    obj: ObjectRef,
    entries: Vec<LitEntry>,
    next: usize,
    own: Option<Own>,
    pending: Option<Arc<str>>,
}

impl Literal {
    fn step(&mut self, input: Option<Value>) -> Result<Step> {
        if let Some(k) = self.pending.take() {
            self.obj.insert(k, input.unwrap_or(Value::Undefined));
        }
        loop {
            if let Some(own) = &mut self.own {
                match own.next() {
                    Some((k, Prop::Value(v))) => {
                        self.obj.insert(k, v);
                        continue;
                    }
                    Some((k, Prop::Getter(g))) => {
                        self.pending = Some(k);
                        return Ok(own.get(g));
                    }
                    None => self.own = None,
                }
            }
            let Some(entry) = self.entries.get_mut(self.next) else {
                return Ok(Step::New(Value::Object(self.obj.clone())));
            };
            self.next += 1;
            match std::mem::replace(entry, LitEntry::Spread(Value::Undefined)) {
                LitEntry::Kv(key, val, tag) => {
                    let k = match key {
                        Value::String(k) => k,
                        other => Arc::from(other.to_js_string().as_str()),
                    };
                    match tag {
                        PropTag::Get | PropTag::Set => self.obj.borrow_mut().define_accessor(k, val, tag == PropTag::Set),
                        // A new object is on no chain: no cycle can form.
                        PropTag::Proto => super::builtins::set_proto(&self.obj, &val)?,
                        _ => {
                            self.obj.insert(k, val);
                        }
                    }
                }
                // Merge the source's own enumerable properties; a later
                // key overrides an earlier one (keeping its position).
                LitEntry::Spread(src) => match src {
                    Value::Object(map) => self.own = Some(Own::new(map, &[])),
                    Value::Array(items) => {
                        for (i, v) in items.to_vec().into_iter().enumerate() {
                            self.obj.insert(Arc::from(i.to_string().as_str()), v);
                        }
                    }
                    Value::String(s) => {
                        for (i, c) in s.chars().enumerate() {
                            self.obj.insert(Arc::from(i.to_string().as_str()), Value::String(Arc::from(c.to_string().as_str())));
                        }
                    }
                    // {...null}, {...undefined}, {...5}: no own props — ignore.
                    _ => {}
                },
            }
        }
    }
}

/// `JSON.stringify(v)` as JavaScript has it, written as it goes: an
/// object's keys are listed when it is reached, and each getter runs when
/// its key is (before the next one's), as a call of the loop. A circular
/// structure is a TypeError; nesting past `MAX_VALUE_DEPTH` is refused; the
/// output is capped as it is written (a shared DAG expands exponentially).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Json {
    /// The value, until it is started on.
    root: Option<Value>,
    out: String,
    /// The containers being written, outermost first (so a cycle is seen by
    /// identity: no addresses are kept, which a snapshot would make stale).
    stack: Vec<JsonFrame>,
    cap: usize,
    /// The key whose getter runs.
    pending: Option<Arc<str>>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum JsonFrame {
    Array { arr: ArrayRef, next: usize, len: usize },
    Object { own: Own, first: bool },
}

/// What `JSON.stringify` leaves out: undefined, functions (classes too).
fn omitted(v: &Value) -> bool {
    match v {
        Value::Undefined | Value::Uninit | Value::Function(_) | Value::BuiltinMethod { .. } | Value::Generator(_) | Value::Spread(_) => true,
        Value::Object(o) => o.borrow().class().is_some(),
        _ => false,
    }
}

impl Json {
    fn step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        if let Some(root) = self.root.take() {
            if omitted(&root) {
                return Ok(Step::Done(vec![Value::Undefined]));
            }
            self.value(root)?;
        }
        if let Some(k) = self.pending.take() {
            self.member(k, input.unwrap_or(Value::Undefined))?;
        }
        loop {
            if self.out.len() > self.cap {
                return Err(ZapcodeError::AllocationLimitExceeded);
            }
            let next = match self.stack.last_mut() {
                None => break,
                Some(JsonFrame::Array { arr, next, len }) => {
                    if *next >= *len {
                        None
                    } else {
                        let v = arr.get(*next).unwrap_or(Value::Undefined);
                        *next += 1;
                        Some((None, Prop::Value(v), *next == 1))
                    }
                }
                Some(JsonFrame::Object { own, .. }) => match own.next() {
                    None => None,
                    Some((k, Prop::Getter(g))) => {
                        let call = own.get(g);
                        self.pending = Some(k);
                        return Ok(call);
                    }
                    Some((k, p)) => Some((Some(k), p, false)),
                },
            };
            match next {
                // An element.
                Some((None, Prop::Value(v), first)) => {
                    if !first {
                        self.out.push(',');
                    }
                    if omitted(&v) {
                        self.out.push_str("null");
                    } else {
                        self.value(v)?;
                    }
                }
                Some((Some(k), Prop::Value(v), _)) => self.member(k, v)?,
                Some((_, Prop::Getter(_), _)) => unreachable!("getters are called above"),
                // The container is written.
                None => {
                    let close = match self.stack.pop() {
                        Some(JsonFrame::Array { .. }) => ']',
                        _ => '}',
                    };
                    self.out.push(close);
                }
            }
        }
        if self.out.len() > self.cap {
            return Err(ZapcodeError::AllocationLimitExceeded);
        }
        vm.tracker.check_alloc_request(self.out.len(), &vm.limits)?;
        Ok(Step::New(Value::String(Arc::from(std::mem::take(&mut self.out).as_str()))))
    }

    /// An object's member `k: v` (nothing, if `v` is left out).
    fn member(&mut self, k: Arc<str>, v: Value) -> Result<()> {
        if omitted(&v) {
            return Ok(());
        }
        if let Some(JsonFrame::Object { first, .. }) = self.stack.last_mut() {
            if !*first {
                self.out.push(',');
            }
            *first = false;
        }
        self.out.push_str(&json_quote(&k));
        self.out.push(':');
        self.value(v)
    }

    /// A value that is not left out: written, or (a container) begun.
    fn value(&mut self, v: Value) -> Result<()> {
        match v {
            Value::Null => self.out.push_str("null"),
            Value::Bool(b) => self.out.push_str(if b { "true" } else { "false" }),
            Value::Int(n) => self.out.push_str(&n.to_string()),
            Value::Float(n) => {
                if n.is_nan() || n.is_infinite() {
                    self.out.push_str("null")
                } else {
                    self.out.push_str(&n.to_string())
                }
            }
            Value::String(s) => self.out.push_str(&json_quote(&s)),
            // A Set or Map has no own enumerable properties.
            Value::Map(_) => self.out.push_str("{}"),
            Value::Array(arr) => {
                self.enter(&Value::Array(arr.clone()))?;
                self.out.push('[');
                let len = arr.len();
                self.stack.push(JsonFrame::Array { arr, next: 0, len });
            }
            Value::Object(o) => {
                self.enter(&Value::Object(o.clone()))?;
                self.out.push('{');
                self.stack.push(JsonFrame::Object { own: Own::new(o, &[]), first: true });
            }
            _ => self.out.push_str("null"),
        }
        Ok(())
    }

    /// Check that `v` may be begun: not one being written (a cycle), not
    /// too deep.
    fn enter(&self, v: &Value) -> Result<()> {
        let circular = self.stack.iter().any(|f| match (f, v) {
            (JsonFrame::Array { arr, .. }, Value::Array(a)) => arr.ptr_eq(a),
            (JsonFrame::Object { own, .. }, Value::Object(o)) => own.obj.ptr_eq(o),
            _ => false,
        });
        if circular {
            return Err(ZapcodeError::TypeError("Converting circular structure to JSON".to_string()));
        }
        if self.stack.len() >= MAX_VALUE_DEPTH {
            return Err(ZapcodeError::NestingLimitExceeded(MAX_VALUE_DEPTH));
        }
        Ok(())
    }
}
