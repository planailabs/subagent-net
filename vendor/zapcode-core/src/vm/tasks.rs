//! (subnet patch) Work that runs getters and setters: listing an object's
//! properties (`JSON.stringify`, spread, `Object.values`/`entries`/`assign`,
//! object rest) and assigning through a setter. Each getter or setter runs
//! as an ordinary call of the VM's loop, not in a nested native loop, so it
//! may make a tool call (and the run suspend, and resume from bytes); what
//! the work has done so far waits meanwhile in a `Continuation::Task`, which
//! snapshots keep.

use std::sync::Arc;

use indexmap::IndexMap;

use super::builtins::{json_quote, promise_state, PromiseState};
use super::Vm;
use crate::compiler::instruction::PropTag;
use crate::error::{Result, ZapcodeError};
use crate::sandbox::MAX_VALUE_DEPTH;
use crate::value::{ArrayRef, IterState, ObjectData, ObjectKind, ObjectRef, Value};

/// A call a task waits for: `f` on `this` with `args`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Pending {
    f: Value,
    this: Value,
    args: Vec<Value>,
    /// (0026) `new f(...args)`, not a call.
    #[serde(default)]
    construct: bool,
}

impl Pending {
    pub(crate) fn new(f: Value, this: Value, args: Vec<Value>) -> Self {
        Pending { f, this, args, construct: false }
    }

    /// (0026) `new f(...args)` (a species' constructor).
    pub(crate) fn construct(f: Value, args: Vec<Value>) -> Self {
        Pending { f, this: Value::Undefined, args, construct: true }
    }

    /// (0026) One more argument, last.
    pub(crate) fn push_arg(&mut self, v: Value) {
        self.args.push(v);
    }

    /// (0026) What it holds (for the memory audit).
    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        out.extend([self.f.clone(), self.this.clone()]);
        out.extend(self.args.iter().cloned());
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
    /// Done collecting: `Array.from(items, f)` maps them (as `map` does).
    Map(Vec<Value>, Value),
    /// (0025) Done collecting: grouped by `f` (into a Map if `true`).
    Group(Vec<Value>, Value, bool),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum Task {
    /// Make a call, then push `then` (not what it returned): a setter.
    Call { call: Option<Box<Pending>>, then: Vec<Value> },
    List(Box<List>),
    Assign(Box<Assign>),
    Literal(Box<Literal>),
    Json(Box<Json>),
    /// (subnet patch) `for … of` over an iterable a script made: getting
    /// its iterator, or stepping it.
    Iter(Box<IterTask>),
    /// (subnet patch) Iterating something into an array (spread,
    /// destructuring, `Array.from`, `new Set`/`new Map`).
    Collect(Box<Collect>),
    /// (subnet patch) An array method's callback run on each element.
    Each(Box<Each>),
    /// (subnet patch) A promise's `.then`/`.catch` callback (a microtask):
    /// a call, whose result resolves `derived` (what it throws rejects it).
    Then { call: Option<Box<Pending>>, derived: Value },
    /// (subnet patch) A promise's `.finally` callback (a microtask): a call;
    /// `derived` settles as `promise` did, unless the callback throws (or
    /// gives a rejected promise), which rejects it (a pending one is waited
    /// for).
    Finally { call: Option<Box<Pending>>, promise: Value, derived: Value },
    /// (subnet patch) `new Promise(executor)`: the executor called with the
    /// promise's `resolve` and `reject`, then the promise pushed; what the
    /// executor throws rejects it (unless `pair`, the resolving functions'
    /// mark, says they were called). Also a thenable's `then` adopted.
    Executor { call: Option<Box<Pending>>, promise: Value, pair: Value },
    /// (subnet patch) A call whose result is pushed as it is.
    Get { call: Option<Box<Pending>> },
    /// (0026) A getter of `this`: what it gives is pushed, and if it is a
    /// function, `this` is its receiver (a method call of it).
    Getter { call: Option<Box<Pending>>, this: Value },
    /// (subnet patch) A call (closing an iterator), then this thrown.
    Raise { call: Option<Box<Pending>>, raise: Value },
    /// (subnet patch) Values converted to primitives (an object's
    /// `[Symbol.toPrimitive]`, `valueOf`, `toString` called, as calls of the
    /// loop), then an operation on them.
    Prim(Box<Prim>),
    /// (0023) An iterator's `return()` (left normally), then `then` pushed:
    /// what it gives must be an object.
    Close { call: Option<Box<Pending>>, then: Vec<Value> },
    /// (0025) `JSON.parse(text, reviver)`: the reviver called on each value,
    /// innermost first, as calls of the loop.
    Revive(Box<Revive>),
    /// (0025) `structuredClone(v)`.
    Clone(Box<super::clone::CloneTask>),
    /// (0025) `s.replace(pattern, f)`: `f` on each match.
    Replace(Box<super::re::Replace>),
    /// (0026) The clock read or waited for (timers).
    Clock(Box<super::timers::Clock>),
    /// (0026) A proxy's traps (`ownKeys` & co.).
    Proxy(Box<super::proxy::ProxyTask>),
    /// (0027) A proxy's `get`, `has`, `set` or `deleteProperty` trap, its
    /// result checked against the target.
    Checked(Box<super::proxy::Checked>),
    /// (0027) A proxy of an array read through its traps.
    ProxyRead(Box<super::proxy::ProxyRead>),
    /// (0027) An iterator helper's `next()`/`return()`, or `toArray()` & co.
    IterOp(Box<super::iterhelp::IterOp>),
    /// (0027) `Iterator.from(v)`: `v[Symbol.iterator]()`, then what it
    /// gave (wrapped unless it is one of `Iterator`'s).
    IterFrom { call: Option<Box<Pending>> },
    /// (0026) A species `new`ed (`slice` of a subclass's array), then
    /// given these items.
    Fill { call: Option<Box<Pending>>, items: Vec<Value> },
    /// (0026) Calls made in turn (what they give dropped), then `result`
    /// pushed.
    Seq { calls: Vec<Pending>, next: usize, result: Value },
    /// (0033) Calls made in turn (what they give dropped), then `last`,
    /// whose result is pushed (a built-in run again once the lazy globals
    /// it reflects are made).
    Redo { calls: Vec<Pending>, next: usize, last: Option<Box<Pending>> },
    /// (0026) A proxy's `set` or `deleteProperty` trap: what it gives must
    /// be truthy (else this `TypeError`, as strict mode has it); then `then`
    /// pushed (`true` without it).
    Trap { call: Option<Box<Pending>>, then: Option<Value>, error: String },
    /// (0026) `super(entries)` of a subclass of `Map` (`Set`) whose `set`
    /// (`add`) is its own: that called with each, then `this` pushed.
    Feed { f: Value, this: Value, items: Vec<Value>, next: usize, pairs: bool },
    /// (0029) Values inspected with their own inspections
    /// (`[nodejs.util.inspect.custom]`) made as calls of the loop: the text
    /// pushed, or written as a line of the console's (`Some(method)`).
    Inspect { req: super::show::Req, results: Vec<Value>, waiting: bool, console: Option<Arc<str>> },
    /// (0030) An error's `name: message` (`Error.prototype.toString`, the
    /// first line of its `stack` when first read: then kept) with `name` or
    /// `message` a getter, called as calls of the loop.
    ErrText { err: Value, parts: Vec<Value>, stack: bool },
}

/// (0025) Where `JSON.parse`'s reviver is: the values being walked, each
/// with its holder and key, outermost first.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Revive {
    reviver: Value,
    stack: Vec<ReviveFrame>,
    waiting: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ReviveFrame {
    holder: Value,
    key: Arc<str>,
    val: Value,
    keys: Option<Vec<Arc<str>>>,
    next: usize,
}

impl Revive {
    pub(crate) fn task(root: Value, reviver: Value) -> Task {
        let holder = Value::Object(ObjectRef::from(IndexMap::from([(Arc::from(""), root.clone())])));
        Task::Revive(Box::new(Revive { reviver, stack: vec![ReviveFrame { holder, key: Arc::from(""), val: root, keys: None, next: 0 }], waiting: false }))
    }

    fn step(&mut self, input: Option<Value>) -> Result<Step> {
        if std::mem::take(&mut self.waiting) {
            let r = input.unwrap_or_default();
            let done = self.stack.pop().expect("a frame");
            let Some(parent) = self.stack.last() else {
                return Ok(Step::Done(vec![r]));
            };
            match &parent.val {
                Value::Array(a) => {
                    if let Ok(i) = done.key.parse::<usize>() {
                        let old = if matches!(r, Value::Undefined) {
                            a.borrow_mut().get_mut(i).map(|x| std::mem::replace(x, Value::Hole))
                        } else {
                            a.borrow_mut().get_mut(i).map(|x| std::mem::replace(x, r))
                        };
                        drop(old);
                    }
                }
                Value::Object(o) => {
                    let old = if matches!(r, Value::Undefined) { o.borrow_mut().remove(&done.key) } else { o.borrow_mut().insert(done.key.clone(), r) };
                    drop(old);
                }
                _ => {}
            }
        }
        loop {
            let top = self.stack.last_mut().expect("a frame");
            if top.keys.is_none() {
                top.keys = Some(match &top.val {
                    Value::Array(a) => (0..a.len()).map(|i| Arc::from(i.to_string().as_str())).collect(),
                    Value::Object(o) => o.borrow().enumerable().map(|(k, _)| k.clone()).collect(),
                    _ => Vec::new(),
                });
            }
            let keys = top.keys.as_ref().expect("keys");
            if top.next < keys.len() {
                let k = keys[top.next].clone();
                top.next += 1;
                let v = match &top.val {
                    Value::Array(a) => a.get(k.parse().unwrap_or(usize::MAX)).unwrap_or_default(),
                    Value::Object(o) => o.borrow().get(&k).cloned().unwrap_or_default(),
                    _ => Value::Undefined,
                };
                let holder = top.val.clone();
                if self.stack.len() >= MAX_VALUE_DEPTH {
                    return Err(ZapcodeError::NestingLimitExceeded(MAX_VALUE_DEPTH));
                }
                self.stack.push(ReviveFrame { holder, key: k, val: v, keys: None, next: 0 });
                continue;
            }
            self.waiting = true;
            let call = Pending::new(self.reviver.clone(), top.holder.clone(), vec![Value::String(top.key.clone()), top.val.clone()]);
            return Ok(Step::Call(call));
        }
    }
}

impl Task {
    pub(crate) fn call(call: Pending, then: Vec<Value>) -> Task {
        Task::Call { call: Some(Box::new(call)), then }
    }

    pub(crate) fn close(call: Pending, then: Vec<Value>) -> Task {
        Task::Close { call: Some(Box::new(call)), then }
    }

    pub(crate) fn then(call: Pending, derived: Value) -> Task {
        Task::Then { call: Some(Box::new(call)), derived }
    }

    pub(crate) fn finally(call: Pending, promise: Value, derived: Value) -> Task {
        Task::Finally { call: Some(Box::new(call)), promise, derived }
    }

    pub(crate) fn executor(call: Pending, promise: Value, pair: Value) -> Task {
        Task::Executor { call: Some(Box::new(call)), promise, pair }
    }

    pub(crate) fn get(call: Pending) -> Task {
        Task::Get { call: Some(Box::new(call)) }
    }

    pub(crate) fn raise(call: Pending, raise: Value) -> Task {
        Task::Raise { call: Some(Box::new(call)), raise }
    }

    /// (0028) What a throw out of its call does before it goes on: close
    /// an iterator (a helper's), or (closing one for a throw) give way to the
    /// throw it closes for.
    pub(crate) fn closer(&self) -> Option<TaskCloser> {
        match self {
            Task::IterOp(op) => op.closer().map(|(s, h)| TaskCloser::Helper(s, h)),
            Task::Raise { call: None, raise } => Some(TaskCloser::Raise(raise.clone())),
            _ => None,
        }
    }

    /// (subnet patch) Whether what its call throws rejects a promise (a
    /// promise callback's).
    fn rejects(&self) -> bool {
        matches!(self, Task::Then { .. } | Task::Finally { .. } | Task::Executor { .. })
    }

    pub(crate) fn prim(values: Vec<Value>, hint: Hint, op: PrimOp) -> Task {
        Task::Prim(Box::new(Prim { values, hint, op, i: 0, stage: 0, waiting: false }))
    }

    /// (0024) `Object.prototype.toString.call(v)`, `v`'s
    /// `[Symbol.toStringTag]` a getter (run as a call of the loop).
    pub(crate) fn tag(v: Value) -> Task {
        Task::Prim(Box::new(Prim { values: vec![v], hint: Hint::String, op: PrimOp::Tag, i: 0, stage: 6, waiting: false }))
    }

    /// (0025) Listing what `own` lists.
    pub(crate) fn list_own(own: Own, listed: Listed) -> Task {
        Task::List(Box::new(List { own, out: Vec::new(), pending: None, listed, except_symbols: Vec::new() }))
    }

    pub(crate) fn list(obj: ObjectRef, except: Vec<String>, listed: Listed) -> Task {
        Task::List(Box::new(List { own: Own::new(obj, &except), out: Vec::new(), pending: None, listed, except_symbols: Vec::new() }))
    }

    /// (0023) Object rest: without the `except` keys and `except_symbols`
    /// (its symbol-keyed properties are kept, as JavaScript keeps them).
    pub(crate) fn rest(obj: ObjectRef, except: Vec<String>, except_symbols: Vec<Arc<str>>) -> Task {
        Task::List(Box::new(List { own: Own::new(obj, &except).with_symbols(&except_symbols), out: Vec::new(), pending: None, listed: Listed::Rest, except_symbols }))
    }

    pub(crate) fn assign(target: ObjectRef, sources: Vec<Value>) -> Task {
        Task::Assign(Box::new(Assign { target, sources, next: 0, own: None, pending: None, view: false }))
    }

    pub(crate) fn literal(entries: Vec<LitEntry>) -> Task {
        Task::Literal(Box::new(Literal { obj: ObjectRef::from(IndexMap::new()), entries, next: 0, own: None, pending: None, view: false }))
    }

    /// (0025) `JSON.stringify(v, replacer, indent)`: a function replacer, or
    /// an array of the keys to keep.
    pub(crate) fn json_with(root: Value, cap: usize, indent: String, replacer: Option<Value>, allow: Option<Vec<Arc<str>>>) -> Task {
        let holder = replacer.as_ref().map(|_| ObjectRef::from(IndexMap::from([(Arc::from(""), root.clone())])));
        Task::Json(Box::new(Json { root: Some(root), out: String::new(), stack: Vec::new(), cap, pending: None, indent, replacer, allow, holder, proxy: None }))
    }

    /// Go on, with what the call it waited for returned.
    fn step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        match self {
            Task::Call { call, then } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None => Ok(Step::Done(std::mem::take(then))),
            },
            Task::Close { call, then } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None => {
                    check_close_result(&input.unwrap_or_default())?;
                    Ok(Step::Done(std::mem::take(then)))
                }
            },
            Task::List(t) => t.step(input),
            Task::Assign(t) => t.step(vm, input),
            Task::Literal(t) => t.step(vm, input),
            Task::Json(t) => t.step(vm, input),
            Task::Iter(t) => t.step(vm, input),
            Task::Collect(t) => t.step(vm, input),
            Task::Each(t) => t.step(input),
            Task::Then { call, derived } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None => {
                    vm.resolve_promise(derived, input.unwrap_or_default())?;
                    Ok(Step::Done(Vec::new()))
                }
            },
            Task::Finally { call, promise, derived } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None => {
                    // (0021) As JavaScript's `finally`: what the callback gave
                    // as a promise, a promise of it that settles as `promise`
                    // did once that is fulfilled (rejected: as it was), and
                    // `derived` resolved with that (so adopting it).
                    let r = input.unwrap_or_default();
                    let q = vm.promise_of(r)?;
                    let pass = vm.new_pending()?;
                    vm.react(&q, super::Reaction::FinallyPass { original: promise.clone(), derived: pass.clone() })?;
                    vm.resolve_promise(derived, pass)?;
                    Ok(Step::Done(Vec::new()))
                }
            },
            Task::Executor { call, promise, pair } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None => {
                    let r = input.unwrap_or_default();
                    let promise = std::mem::take(promise);
                    // It threw (or, being `async`, gave a rejected promise).
                    if let Some(PromiseState::Rejected(reason, vm_error)) = promise_state(&r) {
                        vm.handle_promise(&r);
                        if super::jobs::take_pair(pair) {
                            vm.settle_with(&promise, PromiseState::Rejected(reason, vm_error))?;
                        }
                    }
                    Ok(Step::Done(vec![promise]))
                }
            },
            Task::Get { call } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None => Ok(Step::Done(vec![input.unwrap_or_default()])),
            },
            Task::Getter { call, this } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None => {
                    let v = input.unwrap_or_default();
                    if super::is_callable(&v) || matches!(v, Value::BuiltinMethod { .. }) {
                        vm.last_receiver = Some(std::mem::take(this));
                        vm.last_receiver_source = None;
                    }
                    Ok(Step::Done(vec![v]))
                }
            },
            Task::Raise { call, raise } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None => Err(ZapcodeError::Thrown(std::mem::take(raise))),
            },
            Task::Prim(t) => t.step(vm, input),
            Task::Revive(t) => t.step(input),
            Task::Clone(t) => t.step(vm, input),
            Task::Replace(t) => t.step(input),
            Task::Clock(t) => t.step(vm, input),
            Task::Proxy(t) => t.step(vm, input),
            Task::Checked(t) => t.step(input),
            Task::ProxyRead(t) => t.step(vm, input),
            Task::IterOp(t) => t.step(vm, input),
            Task::IterFrom { call } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None => match input.unwrap_or_default() {
                    r @ (Value::Object(_) | Value::Generator(_)) => Ok(Step::New(super::iterhelp::wrap(r))),
                    _ => Err(ZapcodeError::TypeError("Result of the Symbol.iterator method is not an object".to_string())),
                },
            },
            Task::ErrText { err, parts, stack } => {
                if let Some(v) = input {
                    parts.push(v);
                }
                while parts.len() < 2 {
                    let key = if parts.is_empty() { "name" } else { "message" };
                    let Value::Object(o) = &*err else { return Ok(Step::Done(vec![Value::Undefined])) };
                    match super::lookup(o, key) {
                        super::Found::Accessor(a) => match a.get {
                            Some(g) => return Ok(Step::Call(Pending::new(g, err.clone(), Vec::new()))),
                            None => parts.push(Value::Undefined),
                        },
                        super::Found::Data(v) => parts.push(v),
                        super::Found::Missing => parts.push(Value::Undefined),
                    }
                }
                let text = |v: &Value, d: &str| if matches!(v, Value::Undefined) { d.to_string() } else { v.to_js_string() };
                let (name, message) = (text(&parts[0], "Error"), text(&parts[1], ""));
                let line = match (name.is_empty(), message.is_empty()) {
                    (true, _) => message,
                    (_, true) => name,
                    _ => format!("{name}: {message}"),
                };
                vm.tracker.track_allocation(&vm.limits)?;
                if !*stack {
                    return Ok(Step::Done(vec![Value::String(Arc::from(line.as_str()))]));
                }
                let Value::Object(o) = &*err else { return Ok(Step::Done(vec![Value::Undefined])) };
                Ok(Step::Done(vec![o.stack_with_header(&line)]))
            }
            Task::Redo { calls, next, last } => match calls.get(*next).cloned() {
                Some(c) => {
                    *next += 1;
                    Ok(Step::Call(c))
                }
                None => match last.take() {
                    Some(l) => Ok(Step::Call(*l)),
                    None => Ok(Step::Done(vec![input.unwrap_or_default()])),
                },
            },
            Task::Seq { calls, next, result } => match calls.get(*next).cloned() {
                Some(c) => {
                    *next += 1;
                    Ok(Step::Call(c))
                }
                None => Ok(Step::Done(vec![std::mem::take(result)])),
            },
            Task::Trap { call, then, error } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None if !input.unwrap_or_default().is_truthy() => Err(ZapcodeError::TypeError(std::mem::take(error))),
                None => Ok(Step::Done(vec![then.take().unwrap_or(Value::Bool(true))])),
            },
            Task::Feed { f, this, items, next, pairs } => {
                let Some(item) = items.get(*next).cloned() else {
                    return Ok(Step::Done(vec![this.clone()]));
                };
                *next += 1;
                let args = if *pairs {
                    match &item {
                        Value::Array(p) => vec![p.get(0).unwrap_or_default(), p.get(1).unwrap_or_default()],
                        other => return Err(ZapcodeError::TypeError(format!("Iterator value {} is not an entry object", other.to_js_string()))),
                    }
                } else {
                    vec![item]
                };
                Ok(Step::Call(Pending::new(f.clone(), this.clone(), args)))
            }
            Task::Inspect { req, results, waiting, console } => {
                if std::mem::take(waiting) {
                    results.push(input.unwrap_or_default());
                }
                match vm.render(req, results) {
                    Err(call) => {
                        *waiting = true;
                        vm.tracker.track_allocation(&vm.limits)?;
                        Ok(Step::Call(call))
                    }
                    Ok(text) => match console.take() {
                        Some(method) => {
                            vm.console_text(&method, &text);
                            Ok(Step::Done(vec![Value::Undefined]))
                        }
                        None => Ok(Step::New(Value::String(Arc::from(crate::utf16::display(&text).as_ref())))),
                    },
                }
            }
            Task::Fill { call, items } => match call.take() {
                Some(c) => Ok(Step::Call(*c)),
                None => {
                    let made = input.unwrap_or_default();
                    if let Value::Array(a) = &made {
                        let old = a.set_items(std::mem::take(items));
                        drop(old);
                    }
                    Ok(Step::Done(vec![made]))
                }
            },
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
            Task::Call { call, then } | Task::Close { call, then } => {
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
                out.extend(t.replacer.iter().cloned());
                out.extend(t.holder.iter().map(|h| Value::Object(h.clone())));
                for f in &t.stack {
                    match f {
                        JsonFrame::Array { arr, .. } => out.push(Value::Array(arr.clone())),
                        JsonFrame::Object { own: o, .. } => own(o, out),
                    }
                }
            }
            Task::Iter(t) => match &**t {
                IterTask::Get(v) | IterTask::GetAsync(v) | IterTask::Via(v) => out.push(v.clone()),
                IterTask::Next(o) => out.push(Value::Object(o.clone())),
                IterTask::Step(o, source, next) => out.extend([Value::Object(o.clone()), source.clone(), next.clone()]),
            },
            Task::Collect(t) => {
                out.extend(t.source.iter().cloned());
                out.extend(t.iter.iter().cloned());
                out.extend(t.next.iter().cloned());
                out.extend(t.out.iter().cloned());
                if let After::ArrayFrom(Some(f)) | After::Group(f, _) = &t.after {
                    out.push(f.clone());
                }
            }
            Task::Get { call } => pending(call, out),
            Task::Getter { call, this } => {
                pending(call, out);
                out.push(this.clone());
            }
            Task::Then { call, derived } => {
                pending(call, out);
                out.push(derived.clone());
            }
            Task::Finally { call, promise, derived: pair } | Task::Executor { call, promise, pair } => {
                pending(call, out);
                out.push(promise.clone());
                out.push(pair.clone());
            }
            Task::Raise { call, raise } => {
                pending(call, out);
                out.push(raise.clone());
            }
            Task::Prim(t) => {
                out.extend(t.values.iter().cloned());
                if let PrimOp::JoinIn(_, outer) = &t.op {
                    out.extend(outer.iter().cloned());
                }
            }
            Task::Clone(t) => t.collect(out),
            Task::Replace(t) => t.collect(out),
            Task::Clock(t) => t.collect(out),
            Task::Proxy(t) => t.collect(out),
            Task::Checked(t) => t.collect(out),
            Task::ProxyRead(t) => t.collect(out),
            Task::IterOp(t) => t.collect(out),
            Task::IterFrom { call } => pending(call, out),
            Task::Fill { call, items } => {
                pending(call, out);
                out.extend(items.iter().cloned());
            }
            Task::ErrText { err, parts, .. } => {
                out.push(err.clone());
                out.extend(parts.iter().cloned());
            }
            Task::Redo { calls, last, .. } => {
                for c in calls {
                    c.collect(out);
                }
                if let Some(l) = last {
                    l.collect(out);
                }
            }
            Task::Seq { calls, result, .. } => {
                for c in calls {
                    c.collect(out);
                }
                out.push(result.clone());
            }
            Task::Trap { call, then, .. } => {
                pending(call, out);
                out.extend(then.iter().cloned());
            }
            Task::Feed { f, this, items, .. } => {
                out.extend([f.clone(), this.clone()]);
                out.extend(items.iter().cloned());
            }
            Task::Inspect { req, results, .. } => {
                req.collect(out);
                out.extend(results.iter().cloned());
            }
            Task::Revive(t) => {
                out.push(t.reviver.clone());
                for f in &t.stack {
                    out.extend([f.holder.clone(), f.val.clone()]);
                }
            }
            Task::Each(t) => {
                out.extend([t.callback.clone(), t.this.clone(), t.source.clone()]);
                out.extend(t.items.iter().cloned());
                out.extend(t.keys.iter().cloned());
                out.extend(t.out.iter().cloned());
                out.extend(t.acc.iter().cloned());
                if let Some(m) = &t.merge {
                    m.collect(out);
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
    pub(super) fn drive_task(&mut self, task: Task, input: Option<Value>) -> Result<()> {
        // (0028) A call of an iterator helper's (or of an iterator close's)
        // that throws at once (a built-in callback): as one whose frame threw.
        let before = self.continuations.len();
        let r = self.drive_task_inner(task, input);
        let closer = self.task_closer.take();
        match (r, closer) {
            (Err(e), Some(c)) if !e.is_uncatchable() && self.continuations.len() == before => {
                let thrown = self.thrown_value(&e)?;
                match c {
                    TaskCloser::Helper(src, helper) => {
                        if self.close_helper_on_throw(src, helper, thrown.clone())? {
                            return Ok(());
                        }
                        Err(e)
                    }
                    // `return()` threw while closing for a throw: that throw wins.
                    TaskCloser::Raise(raise) => Err(ZapcodeError::Thrown(raise)),
                }
            }
            (r, _) => r,
        }
    }

    fn drive_task_inner(&mut self, mut task: Task, mut input: Option<Value>) -> Result<()> {
        loop {
            self.task_closer = None;
            let call = match task.step(self, input.take())? {
                Step::Done(values) => {
                    for v in values {
                        self.push(v)?;
                    }
                    return Ok(());
                }
                Step::New(v) => return self.push_new(v),
                Step::Map(items, f) => {
                    if let Some(v) = self.execute_array_callback_method(items, None, "map", vec![f])? {
                        self.push_new(v)?;
                    }
                    return Ok(());
                }
                Step::Group(items, f, map) => return self.start_group(items, f, map),
                Step::Call(call) => call,
            };
            self.task_closer = task.closer();
            // (subnet patch) A bound function: its target, with its `this`
            // and arguments (bound once: a binding of a binding is flat).
            // (0026) `new f(...args)`: its frame waited for (what it makes the input).
            if call.construct {
                let depth = self.frames.len();
                let conts = self.continuations.len();
                let height = self.stack.len();
                let n = call.args.len();
                self.push(call.f)?;
                for a in call.args {
                    self.push(a)?;
                }
                self.op_construct(n, None)?;
                if self.frames.len() == depth && self.continuations.len() == conts && self.stack.len() == height + 1 {
                    input = Some(self.pop()?);
                    continue;
                }
                self.continuations.insert(conts, super::Continuation::Task { task: Box::new(task), caller_frame_depth: depth, callback_frame_index: depth });
                return Ok(());
            }
            let Pending { f, this, args, .. } = match &call.f {
                Value::Object(o) if o.borrow().bound().is_some() => {
                    let (f, this, args) = o.borrow().bound().expect("bound").call(call.args);
                    Pending { f, this, args, construct: false }
                }
                _ => call,
            };
            match (f, this) {
                // (0023) A built-in iterator's `next()` (`[Symbol.asyncIterator]()`
                // may give one): its result at once.
                (Value::BuiltinMethod { object_name, method_name }, Value::Object(o))
                    if object_name.as_ref() == "__iterator__" && method_name.as_ref() == "next" && matches!(o.borrow().kind(), ObjectKind::Iterator(st) if !st.is_custom()) =>
                {
                    let item = o.borrow_mut().iterator_mut().and_then(IterState::next_item);
                    self.tracker.track_allocation(&self.limits)?;
                    input = Some(self.make_iterator_result(item.clone().unwrap_or_default(), item.is_none()));
                }
                // (subnet patch) A built-in global function (`Number`,
                // `String`, `Boolean`, …): called at once.
                (Value::BuiltinMethod { object_name, method_name }, _) if object_name.as_ref() == "__global__" => {
                    // (0024) `String(o)`, `Number(o)` convert an object by its
                    // own methods; a malformed URI is a `URIError`.
                    // (Its `[Symbol.toPrimitive]`, or its first `toString`/
                    // `valueOf` of its own, a call whose result is taken as
                    // it is.)
                    if let (true, Some(Value::Object(o))) = (matches!(method_name.as_ref(), "String" | "Number"), args.first().filter(|a| super::needs_prim(a))) {
                        let hint = if method_name.as_ref() == "String" { Hint::String } else { Hint::Number };
                        let (f, fargs) = match super::lookup_symbol(o, super::builtins::TO_PRIMITIVE) {
                            Some(f) if super::is_callable(&f) => (f, vec![Value::String(Arc::from(hint.name()))]),
                            _ => (
                                hint.order().iter().find_map(|k| match super::lookup(o, k) {
                                    super::Found::Data(f @ Value::Function(_)) => Some(f),
                                    _ => None,
                                }).unwrap_or_default(),
                                Vec::new(),
                            ),
                        };
                        if let Value::Function(c) = f {
                            let caller_frame_depth = self.frames.len();
                            self.last_receiver = None;
                            self.last_receiver_source = None;
                            self.push_call_frame(&c, &fargs, Some(Value::Object(o.clone())))?;
                            self.continuations.push(super::Continuation::Task { task: Box::new(task), caller_frame_depth, callback_frame_index: caller_frame_depth });
                            return Ok(());
                        }
                    }
                    super::check_uri(&method_name, &args)?;
                    input = super::builtins::call_global(&method_name, &args)?;
                }
                // (0024) The built-in global objects' functions. (0025) Those
                // that are pure, at once.
                (Value::BuiltinMethod { object_name, method_name }, _) if matches!(object_name.as_ref(), "Math" | "__number__" | "__string_static__") => {
                    input = Some(self.native_builtin(&object_name, &method_name, &args)?.unwrap_or(Value::Undefined));
                }
                // (subnet patch) A `new Promise` executor's `resolve`/`reject`.
                (Value::BuiltinMethod { object_name, method_name }, p) if object_name.as_ref() == "__settle__" => {
                    self.settle_call(&p, method_name.as_ref() == "reject", args)?;
                    input = Some(Value::Undefined);
                }
                // (subnet patch) A generator stepped (`next()`, `return()`):
                // its body runs as a frame of the loop, the task waiting for
                // what its `yield` (or its return) gives.
                // (0021) An `async` generator's: a promise of its result
                // (pushed by its frame, if one runs it, which is waited for).
                (Value::BuiltinMethod { object_name, method_name }, Value::Generator(g)) if object_name.as_ref() == "__generator__" && self.is_async_gen(&g) => {
                    let arg = args.into_iter().next().unwrap_or(Value::Undefined);
                    let caller_frame_depth = self.frames.len();
                    let raise = self.async_gen_request(g.id, super::Resume::of(&method_name, arg))?;
                    if self.frames.len() == caller_frame_depth {
                        input = Some(self.pop()?);
                    } else {
                        self.continuations.push(super::Continuation::Task {
                            task: Box::new(task),
                            caller_frame_depth,
                            callback_frame_index: caller_frame_depth,
                        });
                        return match raise {
                            Some(e) => Err(e),
                            None => Ok(()),
                        };
                    }
                }
                (Value::BuiltinMethod { object_name, method_name }, Value::Generator(g)) if object_name.as_ref() == "__generator__" => {
                    let arg = args.into_iter().next().unwrap_or(Value::Undefined);
                    let caller_frame_depth = self.frames.len();
                    match self.resume_generator(g.id, super::Resume::of(&method_name, arg), false)? {
                        super::Resumed::Done(r) => input = Some(r),
                        super::Resumed::Running(raise) => {
                            self.continuations.push(super::Continuation::Task {
                                task: Box::new(task),
                                caller_frame_depth,
                                callback_frame_index: caller_frame_depth,
                            });
                            return match raise {
                                Some(e) => Err(e),
                                None => Ok(()),
                            };
                        }
                    }
                }
                // (subnet patch) A generator function makes its generator.
                (Value::Function(c), this) if self.program.functions[c.func_id().0].is_generator => {
                    self.tracker.track_allocation(&self.limits)?;
                    input = Some(self.make_generator(&c, args, Some(this)));
                }
                (Value::Function(c), this) => {
                    let caller_frame_depth = self.frames.len();
                    self.last_receiver = None;
                    self.last_receiver_source = None;
                    let is_async = self.program.functions[c.func_id().0].is_async;
                    self.push_call_frame(&c, &args, Some(this))?;
                    // (subnet patch) A promise callback's throw rejects (an
                    // `async` one's frame does so itself).
                    if task.rejects() && !is_async {
                        self.push_reject_boundary()?;
                    }
                    self.continuations.push(super::Continuation::Task {
                        task: Box::new(task),
                        caller_frame_depth,
                        callback_frame_index: caller_frame_depth,
                    });
                    return Ok(());
                }
                // (0025) Any other built-in: called as a script's call of it
                // would be (`Object.values` running getters, `JSON.stringify`,
                // …); what it starts (a frame, a task of its own) is waited for.
                (f @ (Value::BuiltinMethod { .. } | Value::Object(_)), this) if super::is_callable(&f) || matches!(f, Value::BuiltinMethod { .. }) => {
                    let depth = self.frames.len();
                    let conts = self.continuations.len();
                    let height = self.stack.len();
                    self.last_receiver = (!matches!(this, Value::Undefined)).then_some(this);
                    self.last_receiver_source = None;
                    self.callee_text = None;
                    match self.call_value(f, args) {
                        Ok(Some(_)) => return Err(ZapcodeError::RuntimeError("a built-in suspended in a callback".to_string())),
                        Ok(None) => {}
                        // (0027) What it started raises in the frame it runs
                        // (a generator's `return()` at a `yield` in a `try`):
                        // this task waits for that frame all the same.
                        Err(e) if self.frames.len() > depth => {
                            self.continuations.insert(conts, super::Continuation::Task { task: Box::new(task), caller_frame_depth: depth, callback_frame_index: depth });
                            return Err(e);
                        }
                        Err(e) => return Err(e),
                    }
                    if self.frames.len() == depth && self.continuations.len() == conts && self.stack.len() == height + 1 {
                        input = Some(self.pop()?);
                    } else {
                        self.continuations.insert(conts, super::Continuation::Task { task: Box::new(task), caller_frame_depth: depth, callback_frame_index: depth });
                        return Ok(());
                    }
                }
                // Not a function: as if it returned `undefined`.
                _ => input = Some(Value::Undefined),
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
    /// (0025) Then its enumerable symbol-keyed ones (keys marked with
    /// `SYM`), getters run too (spread, `Object.assign`, rest), but these.
    #[serde(default)]
    syms: Option<Vec<Arc<str>>>,
    /// (0025) Listed through a proxy: its `get` trap (with its handler and
    /// the proxy) reads each property.
    #[serde(default)]
    trap: Option<(Value, Value, Value)>,
}

/// (0025) What marks a symbol key among an `Own`'s keys.
pub(crate) const SYM: char = '\u{3}';

/// (0025) A key `Own` gave: a symbol's (`Some`), or a string.
fn sym_key(k: &str) -> Option<Arc<str>> {
    k.strip_prefix(SYM).map(Arc::from)
}

/// A property as read: its value, or the getter to run for it.
pub(crate) enum Prop {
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
        Own { obj, keys, next: 0, syms: None, trap: None }
    }

    /// (0025) A value's own properties: a proxy's target's, read through
    /// its `get` trap if it has one.
    pub(crate) fn of_value(v: &Value) -> Option<Own> {
        match super::ext::proxy_of(v) {
            Some((Value::Object(t), Some(h))) => {
                let mut own = Own::new(t, &[]);
                own.trap = super::ext::trap(&h, "get").map(|f| (f, h, v.clone()));
                Some(own)
            }
            Some((t, _)) => Own::of_value(&t),
            None => match v {
                Value::Object(o) => Some(Own::new(o.clone(), &[])),
                _ => None,
            },
        }
    }

    /// (0025) Its own enumerable string-keyed properties, one at a time.
    pub(crate) fn new_listing(obj: ObjectRef) -> Own {
        Own::new(obj, &[])
    }

    /// (0025) The next of them.
    pub(crate) fn next_prop(&mut self) -> Option<(Arc<str>, Prop)> {
        self.next()
    }

    /// (0025) The object listed.
    pub(crate) fn object(&self) -> Value {
        Value::Object(self.obj.clone())
    }

    /// (0025) With its symbol-keyed properties last (but `except`).
    fn with_symbols(mut self, except: &[Arc<str>]) -> Own {
        let mut syms = self.obj.borrow().symbol_entries().into_iter().map(|(k, _)| k).collect::<Vec<_>>();
        syms.retain(|k| !except.contains(k));
        self.keys.extend(syms.iter().map(|k| Arc::from(format!("{SYM}{k}").as_str())));
        self.syms = Some(syms);
        self
    }

    fn next(&mut self) -> Option<(Arc<str>, Prop)> {
        while let Some(k) = self.keys.get(self.next).cloned() {
            self.next += 1;
            if let Some((f, h, p)) = &self.trap {
                let key = match sym_key(&k) {
                    Some(sym) => Value::Symbol(sym),
                    None => Value::String(k.clone()),
                };
                return Some((k, Prop::Getter(super::ext::bound_call(f.clone(), h.clone(), vec![Value::Object(self.obj.clone()), key, p.clone()]))));
            }
            let data = self.obj.borrow();
            if let Some(sym) = sym_key(&k) {
                if let Some(a) = data.symbol_accessor(&sym) {
                    return Some((k, a.get.clone().map_or(Prop::Value(Value::Undefined), Prop::Getter)));
                }
                if let Some(v) = data.symbol(&sym) {
                    return Some((k, Prop::Value(v.clone())));
                }
                continue;
            }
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
    /// (0023) A rest's symbol keys taken by the pattern.
    #[serde(default)]
    except_symbols: Vec<Arc<str>>,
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
            Listed::Rest => {
                let (syms, strs): (Vec<_>, Vec<_>) = out.into_iter().partition(|(k, _)| sym_key(k).is_some());
                let rest = Value::object(strs.into_iter().collect());
                if let Value::Object(o) = &rest {
                    for (k, v) in syms {
                        o.borrow_mut().set_symbol(sym_key(&k).unwrap_or(k), v);
                    }
                }
                rest
            }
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
    /// (0028) A proxy source is being read (into a plain object).
    #[serde(default)]
    view: bool,
}

impl Assign {
    fn step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        let mut input = input;
        if std::mem::take(&mut self.view) {
            if let Some(Value::Object(o)) = input.take() {
                self.own = Some(Own::new(o, &[]).with_symbols(&[]));
            }
            self.next += 1;
        }
        if let Some(k) = self.pending.take() {
            if let Some(sym) = sym_key(&k) {
                let v = input.unwrap_or(Value::Undefined);
                vm.admit_inserted(std::slice::from_ref(&v), "set", 0)?;
                self.target.borrow_mut().set_symbol(sym, v);
            } else if let Some(setter) = vm.assign(&self.target, k, input.unwrap_or(Value::Undefined))? {
                return Ok(Step::Call(setter));
            }
        }
        loop {
            if let Some(own) = &mut self.own {
                match own.next() {
                    Some((k, Prop::Value(v))) if sym_key(&k).is_some() => {
                        vm.admit_inserted(std::slice::from_ref(&v), "set", 0)?;
                        self.target.borrow_mut().set_symbol(sym_key(&k).unwrap_or(k), v);
                        continue;
                    }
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
                    // (0023) Its symbol-keyed ones came last.
                    None => self.own = None,
                }
            }
            match self.sources.get(self.next) {
                // (0028) A proxy with traps: read through them first (into a plain object).
                Some(src @ Value::Object(_)) if super::proxy::listed_by_traps(src) => {
                    let src = src.clone();
                    self.sources[self.next] = Value::Undefined;
                    self.view = true;
                    return Ok(Step::Call(Pending::new(super::builtin_method("__proxy__", "spread"), Value::Undefined, vec![src])));
                }
                Some(Value::Object(src)) => self.own = Some(Own::new(src.clone(), &[]).with_symbols(&[])),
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
    /// (0026) A proxy's properties are being read (by its traps): what
    /// comes back is a plain object of them, spread next.
    #[serde(default)]
    view: bool,
}

impl Literal {
    fn step(&mut self, vm: &Vm, input: Option<Value>) -> Result<Step> {
        if std::mem::take(&mut self.view) {
            self.own = Own::of_value(&input.unwrap_or_default());
            return self.step(vm, None);
        }
        if let Some(k) = self.pending.take() {
            match sym_key(&k) {
                Some(sym) => drop(self.obj.borrow_mut().set_symbol(sym, input.unwrap_or(Value::Undefined))),
                None => drop(self.obj.insert(k, input.unwrap_or(Value::Undefined))),
            }
        }
        loop {
            if let Some(own) = &mut self.own {
                match own.next() {
                    Some((k, Prop::Value(v))) => {
                        match sym_key(&k) {
                            Some(sym) => drop(self.obj.borrow_mut().set_symbol(sym, v)),
                            None => drop(self.obj.insert(k, v)),
                        }
                        continue;
                    }
                    Some((k, Prop::Getter(g))) => {
                        self.pending = Some(k);
                        return Ok(own.get(g));
                    }
                    // (0023) Its symbol-keyed ones came last.
                    None => self.own = None,
                }
            }
            let Some(entry) = self.entries.get_mut(self.next) else {
                return Ok(Step::New(Value::Object(self.obj.clone())));
            };
            self.next += 1;
            let entry = std::mem::replace(entry, LitEntry::Spread(Value::Undefined));
            // (0028) A function at a computed key is named by it.
            if let LitEntry::Kv(k, Value::Function(c), _) = &entry {
                let prefix = vm.program.functions.get(c.func_id().0).and_then(|f| f.computed_prefix.clone());
                let unnamed = c.borrow().name.is_none();
                if let (Some(p), true) = (prefix, unnamed) {
                    c.borrow_mut().name = Some(Arc::from(format!("{p}{}", crate::value::key_function_name(k)).as_str()));
                }
            }
            match entry {
                // (subnet patch) A symbol key (`[Symbol.iterator]() {}`).
                // (0024) Getters and setters too.
                LitEntry::Kv(Value::Symbol(sym), val, tag) => match tag {
                    PropTag::Get | PropTag::Set => self.obj.borrow_mut().define_symbol_accessor(sym, val, tag == PropTag::Set),
                    _ => {
                        self.obj.borrow_mut().set_symbol(sym, val);
                    }
                },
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
                LitEntry::Spread(src) => match super::ext::unwrap_proxy(&src) {
                    // (0026) One with `ownKeys`/`getOwnPropertyDescriptor` traps: read by them first.
                    Value::Object(_) if super::proxy::listed_by_traps(&src) => {
                        self.view = true;
                        return Ok(Step::Call(Pending::new(super::builtin_method("__proxy__", "spread"), Value::Undefined, vec![src])));
                    }
                    Value::Object(_) if super::ext::proxy_of(&src).is_some() => self.own = Own::of_value(&src),
                    // (0036) A typed array's elements first, then its own properties.
                    Value::Object(map) if super::binary::typed_count(&src).is_some() => {
                        for (i, x) in super::binary::typed_items(&src).unwrap_or_default().into_iter().enumerate() {
                            self.obj.insert(Arc::from(i.to_string().as_str()), x);
                        }
                        self.own = Some(Own::new(map, &[]).with_symbols(&[]));
                    }
                    Value::Object(map) => self.own = Some(Own::new(map, &[]).with_symbols(&[])),
                    // (0025) An array's elements (not its holes) and other
                    // properties, a string's units, a function's properties.
                    v @ (Value::Array(_) | Value::String(_) | Value::Function(_)) => {
                        for (k, x) in super::builtins::own_data_entries(&v) {
                            self.obj.insert(k, x);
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
    /// (0024) Where the value a call gives goes (a getter's, a
    /// `toJSON`'s), and whether it is `toJSON`'s (not called again).
    pending: Option<(Slot, u8)>,
    /// (0024) The indentation of a level (`JSON.stringify(v, null, 2)`).
    #[serde(default)]
    indent: String,
    /// (0025) A replacer function (called with each key and value, on
    /// their holder), or the keys an array replacer allows (in its order).
    #[serde(default)]
    replacer: Option<Value>,
    #[serde(default)]
    allow: Option<Vec<Arc<str>>>,
    /// (0025) The root's holder (`{ "": value }`), for the replacer.
    #[serde(default)]
    holder: Option<ObjectRef>,
    /// (0026) A proxy whose `toJSON` was asked for (through its `get` trap).
    #[serde(default)]
    proxy: Option<Value>,
}

/// (0024) Where a value `JSON.stringify` writes goes.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum Slot {
    Root,
    Elem { index: usize },
    Member(Arc<str>),
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum JsonFrame {
    Array { arr: ArrayRef, next: usize, len: usize },
    Object { own: Own, first: bool },
}

/// (0024) An object's `toJSON` (own or inherited), if it is a function.
fn to_json_fn(v: &Value) -> Option<Value> {
    match v {
        // (0025) A URL's `toJSON`.
        Value::Object(o) if matches!(o.borrow().ext(), Some(crate::value::Ext::Url { .. })) => Some(super::builtin_method("__ext__@URL.prototype", "toJSON")),
        Value::Object(o) => match super::lookup(o, "toJSON") {
            super::Found::Data(f) if super::is_callable(&f) => Some(f),
            _ => None,
        },
        _ => None,
    }
}

/// What `JSON.stringify` leaves out: undefined, functions (classes too).
fn omitted(v: &Value) -> bool {
    match v {
        Value::Undefined | Value::Uninit | Value::Function(_) | Value::BuiltinMethod { .. } | Value::Generator(_) | Value::Spread(_) | Value::Symbol(_) => true,
        Value::Object(o) => o.borrow().class().is_some(),
        _ => false,
    }
}

impl Json {
    fn step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        if let Some(root) = self.root.take() {
            if let Some(call) = self.place(Slot::Root, root, 0)? {
                return Ok(call);
            }
        } else if let Some((slot, stage)) = self.pending.take() {
            if let Some(call) = self.place(slot, input.unwrap_or(Value::Undefined), stage)? {
                return Ok(call);
            }
        }
        if self.stack.is_empty() && self.out.is_empty() {
            // The root was left out.
            return Ok(Step::Done(vec![Value::Undefined]));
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
                        Some((Slot::Elem { index: *next - 1 }, Prop::Value(v)))
                    }
                }
                Some(JsonFrame::Object { own, .. }) => match own.next() {
                    None => None,
                    Some((k, Prop::Getter(g))) => {
                        let call = own.get(g);
                        self.pending = Some((Slot::Member(k), 0));
                        return Ok(call);
                    }
                    Some((k, p)) => Some((Slot::Member(k), p)),
                },
            };
            match next {
                Some((slot, Prop::Value(v))) => {
                    if let Some(call) = self.place(slot, v, 0)? {
                        return Ok(call);
                    }
                }
                Some((_, Prop::Getter(_))) => unreachable!("getters are called above"),
                // The container is written.
                None => {
                    let (close, written) = match self.stack.pop() {
                        Some(JsonFrame::Array { len, .. }) => (']', len > 0),
                        Some(JsonFrame::Object { first, .. }) => ('}', !first),
                        None => ('}', false),
                    };
                    if written {
                        self.newline();
                    }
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

    /// (0024) Write `v` where it goes, after (unless `converted`) its
    /// `toJSON(key)` (a call: what it gives comes back here).
    fn place(&mut self, slot: Slot, v: Value, stage: u8) -> Result<Option<Step>> {
        let key = || -> Arc<str> {
            match &slot {
                Slot::Root => Arc::from(""),
                Slot::Elem { index } => Arc::from(index.to_string().as_str()),
                Slot::Member(k) => k.clone(),
            }
        };
        // (0026) A proxy: its `toJSON` read through its `get` trap first.
        if stage == 0 {
            if let Some((target, Some(handler))) = super::ext::proxy_of(&v) {
                if let Some(get) = super::ext::trap(&handler, "get") {
                    self.proxy = Some(v.clone());
                    self.pending = Some((slot, 5));
                    return Ok(Some(Step::Call(Pending::new(get, handler, vec![target, Value::String(Arc::from("toJSON")), v]))));
                }
            }
        }
        let (v, stage) = if stage == 5 {
            let p = self.proxy.take().unwrap_or_default();
            if super::is_callable(&v) {
                let k = key();
                self.pending = Some((slot, 1));
                return Ok(Some(Step::Call(Pending::new(v, p, vec![Value::String(k)]))));
            }
            (p, 1)
        } else {
            (v, stage)
        };
        if stage == 0 {
            if let Some(f) = to_json_fn(&v) {
                let k = key();
                self.pending = Some((slot, 1));
                return Ok(Some(Step::Call(Pending::new(f, v, vec![Value::String(k)]))));
            }
        }
        // (0025) The replacer, on the value's holder.
        if stage < 2 {
            if let Some(f) = self.replacer.clone() {
                let holder = match (&slot, self.stack.last()) {
                    (Slot::Root, _) => self.holder.clone().map_or(Value::Undefined, Value::Object),
                    (_, Some(JsonFrame::Array { arr, .. })) => Value::Array(arr.clone()),
                    (_, Some(JsonFrame::Object { own, .. })) => Value::Object(own.obj.clone()),
                    _ => Value::Undefined,
                };
                let k = key();
                self.pending = Some((slot, 2));
                return Ok(Some(Step::Call(Pending::new(f, holder, vec![Value::String(k), v]))));
            }
        }
        // (0026) A proxy with `ownKeys`/`getOwnPropertyDescriptor` traps:
        // its properties read by them first (into a plain object).
        // (0027) A proxy of an array: its elements read through its traps.
        if stage < 3 && super::proxy::trapped_array(&v) {
            self.pending = Some((slot, 3));
            return Ok(Some(Step::Call(Pending::new(super::builtin_method("__proxy__", "arrayCopy"), Value::Undefined, vec![v]))));
        }
        if stage < 3 && super::proxy::listed_by_traps(&v) {
            self.pending = Some((slot, 3));
            return Ok(Some(Step::Call(Pending::new(super::builtin_method("__proxy__", "json"), Value::Undefined, vec![v]))));
        }
        // (0027) A wrapper (`new String(s)`) as its value.
        let v = match super::builtins::unboxed(&v) {
            Some(p @ (Value::String(_) | Value::Int(_) | Value::Float(_) | Value::Bool(_))) => p,
            _ => v,
        };
        // (0032) A typed array as the object it is: its elements by index
        // (`{"0":1,"1":2}`).
        let v = match super::binary::view_of(&v) {
            // (0036) And its own enumerable properties after them.
            Some((kind, ..)) if kind.as_ref() != "DataView" => {
                let m: indexmap::IndexMap<Arc<str>, Value> = super::builtins::own_data_entries(&v).into_iter().collect();
                Value::object(m)
            }
            _ => v,
        };
        match slot {
            Slot::Root if omitted(&v) => {}
            Slot::Root => self.value(v)?,
            Slot::Elem { index } => {
                if index > 0 {
                    self.out.push(',');
                }
                self.newline();
                if omitted(&v) {
                    self.out.push_str("null");
                } else {
                    self.value(v)?;
                }
            }
            Slot::Member(k) => self.member(k, v)?,
        }
        Ok(None)
    }

    /// (0024) With an indentation, a new line indented to the depth.
    fn newline(&mut self) {
        if self.indent.is_empty() {
            return;
        }
        self.out.push('\n');
        for _ in 0..self.stack.len() {
            self.out.push_str(&self.indent);
        }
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
        self.newline();
        self.out.push_str(&json_quote(&k));
        self.out.push(':');
        if !self.indent.is_empty() {
            self.out.push(' ');
        }
        self.value(v)
    }

    /// A value that is not left out: written, or (a container) begun.
    fn value(&mut self, v: Value) -> Result<()> {
        // (0025) A proxy: as its target, read through its `get` trap.
        if super::ext::proxy_of(&v).is_some() {
            if let (Value::Object(o), Some(own)) = (super::ext::unwrap_proxy(&v), Own::of_value(&v)) {
                self.enter(&Value::Object(o))?;
                self.out.push('{');
                self.stack.push(JsonFrame::Object { own, first: true });
                return Ok(());
            }
        }
        let v = super::ext::unwrap_proxy(&v);
        match v {
            Value::Null => self.out.push_str("null"),
            Value::Bool(b) => self.out.push_str(if b { "true" } else { "false" }),
            Value::Int(n) => self.out.push_str(&n.to_string()),
            Value::Float(n) => {
                if n.is_nan() || n.is_infinite() {
                    self.out.push_str("null")
                } else {
                    // (0024) As JavaScript writes numbers.
                    self.out.push_str(&crate::value::js_number(n))
                }
            }
            Value::String(s) => self.out.push_str(&json_quote(&s)),
            // (0025) As V8.
            Value::BigInt(_) => return Err(ZapcodeError::TypeError("Do not know how to serialize a BigInt".to_string())),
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
                // (0025) An array replacer's keys, in its order.
                let own = match &self.allow {
                    Some(keys) => Own { obj: o.clone(), keys: keys.iter().filter(|k| o.borrow().has_own(k)).cloned().collect(), next: 0, syms: None, trap: None },
                    None => Own::new(o, &[]),
                };
                self.stack.push(JsonFrame::Object { own, first: true });
            }
            Value::Hole => self.out.push_str("null"),
            _ => self.out.push_str("null"),
        }
        Ok(())
    }

    /// Check that `v` may be begun: not one being written (a cycle), not
    /// too deep.
    fn enter(&self, v: &Value) -> Result<()> {
        let circular = self.stack.iter().position(|f| match (f, v) {
            (JsonFrame::Array { arr, .. }, Value::Array(a)) => arr.ptr_eq(a),
            (JsonFrame::Object { own, .. }, Value::Object(o)) => own.obj.ptr_eq(o),
            _ => false,
        });
        if let Some(start) = circular {
            // (0029) V8's account of the cycle: where it starts, the path
            // around it, the key that closes it.
            let ctor = |f: &JsonFrame| match f {
                JsonFrame::Array { .. } => "Array".to_string(),
                JsonFrame::Object { own, .. } => match super::lookup(&own.obj, "constructor") {
                    super::Found::Data(Value::Object(c)) => c.borrow().class().map(|c| c.name.to_string()).or_else(|| super::builtins::builtin_name(&Value::Object(c.clone())).map(|n| n.to_string())).unwrap_or_else(|| "Object".to_string()),
                    super::Found::Data(f @ Value::Function(_)) => match f.to_js_string() {
                        t if t.starts_with("function ") => t[9..].split('(').next().unwrap_or("Object").to_string(),
                        _ => "Object".to_string(),
                    },
                    _ => "Object".to_string(),
                },
            };
            let key = |f: &JsonFrame| match f {
                JsonFrame::Array { next, .. } => format!("index {}", next.saturating_sub(1)),
                JsonFrame::Object { own, .. } => format!("property '{}'", own.keys.get(own.next.saturating_sub(1)).map_or("", |k| k.as_ref())),
            };
            let mut msg = format!("Converting circular structure to JSON\n    --> starting at object with constructor '{}'", ctor(&self.stack[start]));
            for j in start + 1..self.stack.len() {
                msg.push_str(&format!("\n    |     {} -> object with constructor '{}'", key(&self.stack[j - 1]), ctor(&self.stack[j])));
            }
            msg.push_str(&format!("\n    --- {} closes the circle", key(&self.stack[self.stack.len() - 1])));
            return Err(ZapcodeError::TypeError(msg));
        }
        if self.stack.len() >= MAX_VALUE_DEPTH {
            return Err(ZapcodeError::NestingLimitExceeded(MAX_VALUE_DEPTH));
        }
        Ok(())
    }
}

/// (subnet patch) A script's iterable in `for … of`: getting its iterator
/// (`v[Symbol.iterator]()`, which may be a generator, a built-in iterator or
/// an object with `next()`), then stepping it (`next()` on it, each a call
/// of the loop: it may suspend).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum IterTask {
    /// Call `[Symbol.iterator]` of this.
    Get(Value),
    /// (0025) Its `[Symbol.iterator]` getter was called: call what it gave.
    Via(Value),
    /// (0022) Call `[Symbol.asyncIterator]` of this (`for await`).
    GetAsync(Value),
    /// Step this wrapper (a custom `IterState`).
    Next(ObjectRef),
    /// (0021) Step an array pattern's iterator: this wrapper's source (taken
    /// out of it meanwhile, so a throw of its `next` leaves it done, not to
    /// be closed) and `next`; once done, the item is `undefined`.
    Step(ObjectRef, Value, Value),
}

/// (0025) The getter a script's object has as `[sym]`, if it is one.
pub(crate) fn iterator_getter(v: &Value, sym: &str) -> Option<Value> {
    match v {
        Value::Object(o) if !o.borrow().is_iterator() => match super::lookup_symbol_found(o, sym) {
            super::Found::Accessor(a) => a.get,
            _ => None,
        },
        _ => None,
    }
}

/// (subnet patch) The function a script's iterable has as `[Symbol.iterator]`
/// (not an array, string, Set, Map or built-in iterator: the VM iterates
/// those itself).
pub(crate) fn script_iterator_fn(v: &Value) -> Option<Value> {
    // (0027) A proxy of an array with a `get` or `has` trap: iterated through them.
    if super::proxy::trapped_array(v) {
        return Some(super::builtin_method("__proxy__", "iterator"));
    }
    if let Some(g) = iterator_getter(v, super::builtins::ITERATOR) {
        return Some(g);
    }
    match v {
        // (0036) A subclass's instance (an array, a Set, a Map) whose class
        // has an iterator of its own: that one.
        Value::Array(_) | Value::Map(_) => {
            let p = super::subclass::custom_proto(v)?;
            match super::lookup_symbol(&p, super::builtins::ITERATOR) {
                Some(f @ Value::Function(_)) => Some(f),
                Some(f @ Value::Object(_)) if super::is_callable(&f) => Some(f),
                _ => None,
            }
        }
        Value::Object(o) if !o.borrow().is_iterator() => match super::lookup_symbol(o, super::builtins::ITERATOR) {
            Some(f @ Value::Function(_)) => Some(f),
            // (0026) A built-in one (`arguments`' is `Array.prototype.values`), a bound one.
            Some(f) if super::is_callable(&f) || matches!(f, Value::BuiltinMethod { .. }) => Some(f),
            _ => None,
        },
        _ => None,
    }
}

/// (0022) The function a script's object has as `[Symbol.asyncIterator]`.
pub(crate) fn script_async_iterator_fn(v: &Value) -> Option<Value> {
    match v {
        Value::Object(o) if !o.borrow().is_iterator() => match super::lookup_symbol(o, super::builtins::ASYNC_ITERATOR) {
            Some(f @ Value::Function(_)) => Some(f),
            _ => None,
        },
        _ => None,
    }
}

/// (0022) The result of `[Symbol.asyncIterator]()` as what `for await`
/// steps: an async generator as it is, another generator or an object with
/// `next()` in a wrapper that calls it (its results awaited), a built-in
/// iterator as it is (stepped as a sync one).
fn as_async_iterator(vm: &Vm, r: Value) -> Result<Value> {
    let next = match &r {
        Value::Generator(g) if vm.is_async_gen(g) => return Ok(r),
        Value::Generator(_) => generator_next(),
        // (0023) A built-in (sync) iterator too: its `next()` results are
        // awaited, not their values.
        Value::Object(o) if o.borrow().is_iterator() => Value::BuiltinMethod { object_name: Arc::from("__iterator__"), method_name: Arc::from("next") },
        Value::Object(o) => match super::lookup(o, "next") {
            super::Found::Data(f) => f,
            _ => Value::Undefined,
        },
        other => return Err(ZapcodeError::TypeError(format!("Result of the Symbol.asyncIterator method is not an object ({})", other.to_js_string()))),
    };
    Ok(Value::Object(ObjectRef::new(ObjectData::with_kind(
        IndexMap::new(),
        ObjectKind::Iterator(Box::new(IterState::custom_async(r, next))),
    ))))
}

/// The result of `[Symbol.iterator]()` as what `for … of` steps: a
/// generator or a built-in iterator as it is, an object with `next()` in a
/// wrapper that calls it.
fn as_iterator(r: Value) -> Result<Value> {
    match r {
        Value::Generator(_) => Ok(r),
        Value::Object(ref o) if o.borrow().is_iterator() => Ok(r),
        Value::Object(ref o) => {
            let next = match super::lookup(o, "next") {
                super::Found::Data(f) => f,
                _ => Value::Undefined,
            };
            // (0024) A `next` that is no function: V8's TypeError, when it
            // would be called first.
            if !super::is_callable(&next) && !matches!(next, Value::BuiltinMethod { .. }) {
                return Err(ZapcodeError::TypeError(format!("{} is not a function", super::v8_value_name(&next))));
            }
            Ok(Value::Object(ObjectRef::new(ObjectData::with_kind(
                IndexMap::new(),
                ObjectKind::Iterator(Box::new(IterState::custom(r.clone(), next))),
            ))))
        }
        // (0024) As V8 words it.
        _ => Err(ZapcodeError::TypeError("Result of the Symbol.iterator method is not an object".to_string())),
    }
}

/// An iterator result (`{ value, done }`): `None` once done, else the value.
/// (0023) What an iterator's `return()` gave, left normally: an object.
pub(crate) fn check_close_result(r: &Value) -> Result<()> {
    match r {
        Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_) | Value::Generator(_) => Ok(()),
        other => Err(ZapcodeError::TypeError(format!("Iterator result {} is not an object", other.to_js_string()))),
    }
}

fn iter_result(r: &Value) -> Result<Option<Value>> {
    match r {
        Value::Object(o) => {
            let done = o.lookup_data("done").is_some_and(|d| d.is_truthy());
            Ok((!done).then(|| o.lookup_data("value").unwrap_or(Value::Undefined)))
        }
        other => Err(ZapcodeError::TypeError(format!("Iterator result {} is not an object", other.to_js_string()))),
    }
}

/// (subnet patch) A generator's `next`.
fn generator_next() -> Value {
    Value::BuiltinMethod { object_name: Arc::from("__generator__"), method_name: Arc::from("next") }
}

/// A call of a custom wrapper's `next()`.
fn next_call(o: &ObjectRef) -> Step {
    let (target, next) = match o.borrow().kind() {
        ObjectKind::Iterator(it) => (it.source.clone(), it.next.clone().unwrap_or(Value::Undefined)),
        _ => (Value::Undefined, Value::Undefined),
    };
    Step::Call(Pending::new(next, target, Vec::new()))
}

impl IterTask {
    fn step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        match self {
            IterTask::Get(v) => match input {
                // (0025) A getter: called, then what it gave on `v`.
                None if iterator_getter(v, super::builtins::ITERATOR).is_some() => {
                    let g = iterator_getter(v, super::builtins::ITERATOR).unwrap_or_default();
                    let src = std::mem::take(v);
                    *self = IterTask::Via(src.clone());
                    Ok(Step::Call(Pending::new(g, src, Vec::new())))
                }
                None => match script_iterator_fn(v) {
                    Some(f) => Ok(Step::Call(Pending::new(f, v.clone(), Vec::new()))),
                    None => Err(super::not_iterable(v, None)),
                },
                Some(r) => {
                    let it = as_iterator(r)?;
                    vm.tracker.track_allocation(&vm.limits)?;
                    Ok(Step::Done(vec![vm.loop_iterator(it)?]))
                }
            },
            IterTask::Via(v) => {
                let f = input.unwrap_or_default();
                if !super::is_callable(&f) {
                    return Err(super::not_iterable(v, None));
                }
                let src = std::mem::take(v);
                *self = IterTask::Get(src.clone());
                Ok(Step::Call(Pending::new(f, src, Vec::new())))
            }
            IterTask::GetAsync(v) => match input {
                None => match script_async_iterator_fn(v) {
                    Some(f) => Ok(Step::Call(Pending::new(f, v.clone(), Vec::new()))),
                    None => Err(ZapcodeError::TypeError(format!("{} is not async iterable", v.type_name()))),
                },
                Some(r) => {
                    let it = as_async_iterator(vm, r)?;
                    vm.tracker.track_allocation(&vm.limits)?;
                    Ok(Step::Done(vec![it]))
                }
            },
            IterTask::Step(o, source, next) => match input {
                None => Ok(Step::Call(Pending::new(next.clone(), source.clone(), Vec::new()))),
                Some(r) => match iter_result(&r)? {
                    Some(v) => {
                        if let Some(it) = o.borrow_mut().iterator_mut() {
                            it.source = std::mem::take(source);
                        }
                        Ok(Step::Done(vec![v]))
                    }
                    None => Ok(Step::Done(vec![Value::Undefined])),
                },
            },
            IterTask::Next(o) => match input {
                None => Ok(next_call(o)),
                Some(r) => match iter_result(&r)? {
                    Some(v) => Ok(Step::Done(vec![v])),
                    None => {
                        if let Some(it) = o.borrow_mut().iterator_mut() {
                            it.source = Value::Undefined;
                        }
                        Ok(Step::Done(vec![Value::Undefined]))
                    }
                },
            },
        }
    }
}

/// What collected items become.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum After {
    /// An array (destructuring).
    Array,
    /// A spread of them (`[...it]`, `f(...it)`).
    Spread,
    /// `new Set(it)` (`true`) or `new Map(it)`.
    Collection(bool),
    /// `Array.from(it, f?)`.
    ArrayFrom(Option<Value>),
    /// (0025) `Object.groupBy(it, f)` (`false`), `Map.groupBy` (`true`).
    Group(Value, bool),
    /// (0026) `X.from(it, f?)` of a subclass `X` of `Array`: an `X`.
    ArrayFromOf(Option<Value>, Value),
    /// (0027) `Object.fromEntries(it)`.
    FromEntries,
}

/// Iterating `source` into an array: a generator stepped, a script's
/// iterator's `next()` called (each a call of the loop: it may suspend),
/// anything else iterable taken as it is.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Collect {
    /// The iterable, until its iterator is asked for.
    source: Option<Value>,
    /// A script's iterator, and its `next`, once got.
    iter: Option<Value>,
    next: Option<Value>,
    out: Vec<Value>,
    /// At most this many items (an array pattern without `...rest`).
    limit: Option<usize>,
    after: After,
    /// (subnet patch) It stopped before the iterator was done (an array
    /// pattern took what it needs): its `return()` was called, and what
    /// that returns is not wanted.
    #[serde(default)]
    closing: bool,
    /// (0024) A spread's message (its source as V8 writes it) for an
    /// iterator whose `next` is no function.
    #[serde(default)]
    msg: Option<String>,
    /// (0025) The iterable's `[Symbol.iterator]` is a getter, which was
    /// called: what it gave is to be called on the iterable.
    #[serde(default)]
    via: Option<Value>,
}

impl Task {
    pub(crate) fn iter_get(v: Value) -> Task {
        Task::Iter(Box::new(IterTask::Get(v)))
    }

    /// (0022) `v[Symbol.asyncIterator]()`, for `for await`.
    pub(crate) fn iter_get_async(v: Value) -> Task {
        Task::Iter(Box::new(IterTask::GetAsync(v)))
    }

    pub(crate) fn iter_next(o: ObjectRef) -> Task {
        Task::Iter(Box::new(IterTask::Next(o)))
    }

    /// (0021) An array pattern's step of `o`, whose source and `next` these are.
    pub(crate) fn iter_step(o: ObjectRef, source: Value, next: Value) -> Task {
        Task::Iter(Box::new(IterTask::Step(o, source, next)))
    }

    /// (0021) What is left of a script's iterator (`source`, with `next`),
    /// as an array (an array pattern's `...rest`).
    pub(crate) fn collect_rest(source: Value, next: Value) -> Task {
        Task::Collect(Box::new(Collect { via: None, source: None, iter: Some(source), next: Some(next), out: Vec::new(), limit: None, after: After::Array, closing: false, msg: None }))
    }

    pub(crate) fn collecting(source: Value, limit: Option<usize>, after: After) -> Task {
        Task::Collect(Box::new(Collect { source: Some(source), iter: None, next: None, out: Vec::new(), limit, after, closing: false, msg: None, via: None }))
    }

    /// (0024) An array literal's spread of `source` (`msg`: V8's text).
    pub(crate) fn spreading(source: Value, msg: Option<String>) -> Task {
        Task::Collect(Box::new(Collect { source: Some(source), iter: None, next: None, out: Vec::new(), limit: None, after: After::Spread, closing: false, msg, via: None }))
    }

    pub(crate) fn each(each: Each) -> Task {
        Task::Each(Box::new(each))
    }
}

impl Collect {
    fn full(&self) -> bool {
        self.limit.is_some_and(|n| self.out.len() >= n)
    }

    fn add(&mut self, vm: &mut Vm, v: Value) -> Result<()> {
        vm.admit_inserted(std::slice::from_ref(&v), "push", 0)?;
        self.out.push(v);
        Ok(())
    }

    /// Take what the built-in iterator `it` has.
    fn drain(&mut self, vm: &mut Vm, it: Value) -> Result<()> {
        loop {
            if self.full() {
                return Ok(());
            }
            let item = match &it {
                Value::Object(o) => o.borrow_mut().iterator_mut().and_then(IterState::next_item),
                _ => None,
            };
            match item {
                Some(v) => self.add(vm, v)?,
                None => return Ok(()),
            }
        }
    }

    /// (subnet patch) Stop before the iterator is done: a generator returned
    /// (its `finally` blocks run), a script's iterator's `return()` called
    /// (if it has one), as JavaScript closes what an array pattern leaves.
    fn close(&mut self, vm: &mut Vm) -> Result<Step> {
        let ret = match self.iter.take() {
            Some(g @ Value::Generator(_)) => Some((Value::BuiltinMethod { object_name: Arc::from("__generator__"), method_name: Arc::from("return") }, g)),
            Some(Value::Object(o)) => match super::lookup(&o, "return") {
                super::Found::Data(f) if super::is_callable(&f) => Some((f, Value::Object(o))),
                _ => None,
            },
            _ => None,
        };
        match ret {
            Some((f, target)) => {
                self.closing = true;
                Ok(Step::Call(Pending::new(f, target, Vec::new())))
            }
            None => self.finish(vm),
        }
    }

    fn step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        if self.closing {
            // (0023) What `return()` gave must be an object.
            check_close_result(&input.unwrap_or_default())?;
            return self.finish(vm);
        }
        if let Some(source) = self.source.take() {
            match source {
                // (0021) An `async` generator is iterated by `for await`.
                Value::Generator(ref g) if vm.is_async_gen(g) => {
                    return Err(ZapcodeError::TypeError("object is not iterable (cannot read property Symbol(Symbol.iterator))".to_string()));
                }
                // (subnet patch) A generator: its `next()` called (its body
                // a frame of the loop).
                Value::Generator(_) => {
                    self.iter = Some(source);
                    self.next = Some(generator_next());
                    if self.full() {
                        return self.close(vm);
                    }
                    return Ok(Step::Call(Pending::new(generator_next(), self.iter.clone().unwrap_or_default(), Vec::new())));
                }
                Value::Object(ref o) if o.borrow().is_iterator() => self.drain(vm, source)?,
                // (0025) A getter's function, called on it.
                ref v if iterator_getter(v, super::builtins::ITERATOR).is_some() => {
                    let g = iterator_getter(v, super::builtins::ITERATOR).unwrap_or_default();
                    self.via = Some(source.clone());
                    return Ok(Step::Call(Pending::new(g, source, Vec::new())));
                }
                ref v => match script_iterator_fn(v) {
                    Some(f) => return Ok(Step::Call(Pending::new(f, source, Vec::new()))),
                    None => match v.iterable_items() {
                        Some(items) => {
                            for item in items {
                                if self.full() {
                                    break;
                                }
                                self.out.push(item);
                            }
                        }
                        None => return Err(super::not_iterable(v, None)),
                    },
                },
            }
            return self.finish(vm);
        }
        if let Some(src) = self.via.take() {
            let f = input.unwrap_or_default();
            if !super::is_callable(&f) {
                return Err(super::not_iterable(&src, self.msg.clone()));
            }
            return Ok(Step::Call(Pending::new(f, src, Vec::new())));
        }
        match (self.iter.is_some(), input) {
            // What `[Symbol.iterator]()` returned.
            (false, Some(r)) => match as_iterator(r).map_err(|e| match (&self.msg, e) {
                (Some(m), ZapcodeError::TypeError(t)) if t.ends_with(" is not a function") => ZapcodeError::TypeError(m.clone()),
                (_, e) => e,
            })? {
                g @ Value::Generator(_) => {
                    self.iter = Some(g);
                    self.next = Some(generator_next());
                }
                Value::Object(w) if matches!(w.borrow().kind(), ObjectKind::Iterator(it) if it.is_custom()) => {
                    let (target, next) = match w.borrow().kind() {
                        ObjectKind::Iterator(it) => (it.source.clone(), it.next.clone()),
                        _ => unreachable!(),
                    };
                    self.iter = Some(target);
                    self.next = next;
                }
                it => {
                    self.drain(vm, it)?;
                    return self.finish(vm);
                }
            },
            // What `next()` returned.
            (true, Some(r)) => match iter_result(&r)? {
                Some(v) => self.add(vm, v)?,
                None => return self.finish(vm),
            },
            (_, None) => {}
        }
        if self.full() {
            return self.close(vm);
        }
        let (Some(target), next) = (self.iter.clone(), self.next.clone()) else {
            return self.finish(vm);
        };
        Ok(Step::Call(Pending::new(next.unwrap_or(Value::Undefined), target, Vec::new())))
    }

    fn finish(&mut self, vm: &mut Vm) -> Result<Step> {
        let items = std::mem::take(&mut self.out);
        Ok(match std::mem::replace(&mut self.after, After::Array) {
            After::Array => Step::New(Value::array(items)),
            After::Spread => Step::New(Value::Spread(Box::new(Value::array(items)))),
            After::Collection(is_set) => Step::New(super::construct_collection(is_set, Some(&Value::array(items)))?),
            After::ArrayFrom(None) => Step::New(Value::array(items)),
            After::ArrayFrom(Some(f)) => Step::Map(items, f),
            After::ArrayFromOf(None, class) => {
                let a = Value::array(items);
                if let Some(p) = super::subclass::class_proto(&class) {
                    super::subclass::set_proto_of(&a, &p);
                }
                Step::New(a)
            }
            After::ArrayFromOf(Some(f), class) => {
                vm.from_species = Some(class);
                Step::Map(items, f)
            }
            After::Group(f, map) => Step::Group(items, f, map),
            After::FromEntries => Step::New(super::builtins::call_object_method("fromEntries", &[Value::array(items)])?.unwrap_or_default()),
        })
    }
}

/// (subnet patch) Which array method an `Each` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum EachKind {
    Map,
    Filter,
    ForEach,
    Find,
    FindIndex,
    Every,
    Some,
    Reduce,
    FlatMap,
    Sort,
    /// A Set's or a Map's `forEach` (`items` its values, `keys` its keys).
    Entries,
    /// (0025) `Object.groupBy` (`acc` the object made), `Map.groupBy`
    /// (`acc` the Map).
    GroupObj,
    GroupMap,
}

impl Task {
    /// (0027) The built-in a callback it calls shows in a `stack` (`Array.map`).
    pub(crate) fn shown(&self) -> Option<String> {
        let Task::Each(e) = self else { return None };
        let owner = match (&e.source, &e.typed) {
            (_, Some((k, _))) => k.to_string(),
            (Value::Map(m), _) if m.borrow().is_set => "Set".to_string(),
            (Value::Map(_), _) => "Map".to_string(),
            _ => "Array".to_string(),
        };
        let m = match (e.kind, e.reversed) {
            (EachKind::Map, _) => "map",
            (EachKind::Filter, _) => "filter",
            (EachKind::ForEach | EachKind::Entries, _) => "forEach",
            (EachKind::Find, false) => "find",
            (EachKind::Find, true) => "findLast",
            (EachKind::FindIndex, false) => "findIndex",
            (EachKind::FindIndex, true) => "findLastIndex",
            (EachKind::Every, _) => "every",
            (EachKind::Some, _) => "some",
            (EachKind::Reduce, false) => "reduce",
            (EachKind::Reduce, true) => "reduceRight",
            (EachKind::FlatMap, _) => "flatMap",
            (EachKind::Sort, _) => "sort",
            (EachKind::GroupObj, _) => return Some("Function.groupBy".to_string()),
            (EachKind::GroupMap, _) => return Some("Map.groupBy".to_string()),
        };
        Some(format!("{owner}.{m}"))
    }
}

impl EachKind {
    pub(crate) fn of(method: &str) -> Option<EachKind> {
        Some(match method {
            "map" => EachKind::Map,
            "filter" => EachKind::Filter,
            "forEach" => EachKind::ForEach,
            "find" => EachKind::Find,
            "findIndex" => EachKind::FindIndex,
            "every" => EachKind::Every,
            "some" => EachKind::Some,
            "reduce" => EachKind::Reduce,
            "flatMap" => EachKind::FlatMap,
            "sort" => EachKind::Sort,
            _ => return None,
        })
    }
}

/// (subnet patch) An array method running its callback on the elements,
/// each call a call of the loop (so a callback may make a tool call, and the
/// run suspend and resume from bytes), not a nested native loop.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Each {
    pub(crate) kind: EachKind,
    pub(crate) callback: Value,
    pub(crate) this: Value,
    /// The elements (a copy, taken when the method starts).
    pub(crate) items: Vec<Value>,
    /// A Set's or Map's keys (`Entries`).
    pub(crate) keys: Vec<Value>,
    /// The callback's third argument (the array, Set or Map), if any.
    pub(crate) source: Value,
    /// `sort`: the array sorted in place at the end.
    pub(crate) target: Option<ArrayRef>,
    /// The element the running call is for; `sort`'s other cursor.
    pub(crate) i: usize,
    pub(crate) j: usize,
    pub(crate) acc: Option<Value>,
    pub(crate) out: Vec<Value>,
    /// Whether a call is running (its result due).
    pub(crate) waiting: bool,
    /// (0024) `items` are the array's from its end (`findLast`,
    /// `findLastIndex`, `reduceRight`): the indices count back.
    #[serde(default)]
    pub(crate) reversed: bool,
    /// (0025) `sort`: a merge sort's place (stable, O(n log n), one
    /// comparison per call).
    #[serde(default)]
    pub(crate) merge: Option<Box<Merge>>,
    /// (0025) A typed array's method: its result made a typed array of this
    /// kind, or (sorting) written back into this one.
    #[serde(default)]
    pub(crate) typed: Option<(Arc<str>, Option<Value>)>,
    /// (0027) The subclass's prototype what a typed `map`/`filter` makes gets.
    #[serde(default)]
    pub(crate) typed_proto: Option<Value>,
    /// (0026) `map`, `filter`, `flatMap` of a subclass's array whose class
    /// has a constructor of its own: that class, `new`ed first (with the
    /// length the result starts with); then what it made, which gets the
    /// results.
    #[serde(default)]
    pub(crate) species: Option<(Value, usize)>,
    #[serde(default)]
    pub(crate) made: Option<Value>,
    #[serde(default)]
    pub(crate) constructing: bool,
}

/// (0025) A sort with a comparator under way: (0033) V8's (`timsort`:
/// TimSort, or the typed arrays' merge sort), the comparisons its calls of
/// the loop; `undefined`s and holes set aside, put last when it is done.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Merge {
    sorter: Option<super::timsort::Sorter>,
    undefineds: usize,
    holes: usize,
    /// `toSorted`: holes become `undefined`.
    copy: bool,
}

impl Merge {
    /// The items to sort (without `undefined`s and holes) and the state.
    pub(crate) fn start(items: Vec<Value>, copy: bool) -> (Vec<Value>, Box<Merge>) {
        let mut m = Merge { copy, ..Merge::default() };
        let mut keep = Vec::with_capacity(items.len());
        for v in items {
            match v {
                Value::Hole => m.holes += 1,
                Value::Undefined => m.undefineds += 1,
                v => keep.push(v),
            }
        }
        (keep, Box::new(m))
    }

    /// Take a comparison's result, then: the next pair to compare, or
    /// `None` when sorted (`typed`: the typed arrays' sort).
    fn next(&mut self, items: &mut [Value], result: Option<f64>, typed: bool) -> Option<(Value, Value)> {
        let sorter = self.sorter.get_or_insert_with(|| super::timsort::Sorter::new(items, typed));
        sorter.next(items, result)
    }

    /// (0033) The values it holds (for the memory audit).
    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        if let Some(s) = &self.sorter {
            s.collect(out);
        }
    }

    pub(crate) fn finish_items(&self, items: Vec<Value>) -> Vec<Value> {
        self.finish(items)
    }

    fn finish(&self, mut items: Vec<Value>) -> Vec<Value> {
        items.extend(std::iter::repeat_n(Value::Undefined, self.undefineds));
        let hole = if self.copy { Value::Undefined } else { Value::Hole };
        items.extend(std::iter::repeat_n(hole, self.holes));
        items
    }
}

impl Each {
    /// (0025) Whether this method skips holes (`find`s read them as
    /// `undefined`).
    fn skips_holes(&self) -> bool {
        !matches!(self.kind, EachKind::Find | EachKind::FindIndex | EachKind::Sort | EachKind::GroupObj | EachKind::GroupMap)
    }

    /// (0025) `sort`: compare the next pair, or put the sorted items back.
    fn sort_step(&mut self, input: Option<Value>) -> Result<Step> {
        let result = if std::mem::take(&mut self.waiting) {
            let n = input.unwrap_or_default().to_number();
            Some(if n.is_nan() { 0.0 } else { n })
        } else {
            None
        };
        let mut merge = self.merge.take().unwrap_or_else(|| {
            let (items, m) = Merge::start(std::mem::take(&mut self.items), self.target.is_none());
            self.items = items;
            m
        });
        let typed = self.typed.is_some();
        if let Some((x, y)) = merge.next(&mut self.items, result, typed) {
            self.merge = Some(merge);
            self.waiting = true;
            return Ok(Step::Call(Pending::new(self.callback.clone(), Value::Undefined, vec![x, y])));
        }
        let items = merge.finish(std::mem::take(&mut self.items));
        if let Some((kind, back)) = self.typed.take() {
            return Ok(match back {
                Some(t) => {
                    for (i, v) in items.iter().enumerate() {
                        super::binary::set_elem(&t, i, v)?;
                    }
                    Step::Done(vec![t])
                }
                None => Step::New(super::binary::typed_of(&kind, &items)?),
            });
        }
        Ok(match &self.target {
            Some(t) => {
                let old = t.set_items(items);
                drop(old);
                Step::Done(vec![Value::Array(t.clone())])
            }
            None => Step::New(Value::array(items)),
        })
    }

    /// (0024) The array index of `items[i]`.
    fn index(&self, i: usize) -> i64 {
        if self.reversed { self.items.len() as i64 - 1 - i as i64 } else { i as i64 }
    }

    fn args(&self) -> Vec<Value> {
        let i = self.i;
        let item = match self.items.get(i) {
            Some(Value::Hole) | None => Value::Undefined,
            Some(v) => v.clone(),
        };
        let mut args = match self.kind {
            EachKind::Reduce => vec![self.acc.clone().unwrap_or(Value::Undefined), item, Value::Int(self.index(i))],
            EachKind::Entries => vec![item, self.keys.get(i).cloned().unwrap_or(Value::Undefined)],
            EachKind::Sort => return Vec::new(),
            _ => vec![item, Value::Int(self.index(i))],
        };
        if !matches!(self.source, Value::Undefined) {
            args.push(self.source.clone());
        }
        args
    }

    /// (0026) Its result a plain array (a species that is `Array`).
    pub(crate) fn source_species_plain(&mut self) {
        self.made = Some(Value::Null);
    }

    fn step(&mut self, input: Option<Value>) -> Result<Step> {
        if self.kind == EachKind::Sort {
            return self.sort_step(input);
        }
        // (0026) The species' constructor first.
        if let Some((c, len)) = self.species.take() {
            self.constructing = true;
            return Ok(Step::Call(Pending::construct(c, vec![Value::Int(len as i64)])));
        }
        let input = if std::mem::take(&mut self.constructing) {
            self.made = input;
            None
        } else {
            input
        };
        if std::mem::take(&mut self.waiting) {
            let r = input.unwrap_or(Value::Undefined);
            let i = self.i;
            match self.kind {
                EachKind::Map => self.out.push(r),
                EachKind::Filter => {
                    if r.is_truthy() {
                        self.out.push(self.items[i].clone());
                    }
                }
                EachKind::ForEach | EachKind::Entries => {}
                EachKind::Find if r.is_truthy() => return Ok(Step::Done(vec![self.args().swap_remove(0)])),
                EachKind::FindIndex if r.is_truthy() => return Ok(Step::Done(vec![Value::Int(self.index(i))])),
                EachKind::Every if !r.is_truthy() => return Ok(Step::Done(vec![Value::Bool(false)])),
                EachKind::Some if r.is_truthy() => return Ok(Step::Done(vec![Value::Bool(true)])),
                EachKind::Find | EachKind::FindIndex | EachKind::Every | EachKind::Some => {}
                EachKind::Reduce => self.acc = Some(r),
                EachKind::FlatMap => match r {
                    Value::Array(inner) => self.out.extend(inner.raw_vec().into_iter().filter(|v| !matches!(v, Value::Hole))),
                    other => self.out.push(other),
                },
                EachKind::Sort => {}
                EachKind::GroupObj | EachKind::GroupMap => {
                    let item = self.items[i].clone();
                    let key = match (self.kind, r) {
                        (EachKind::GroupMap, Value::Float(f)) if f == 0.0 => Value::Int(0),
                        (EachKind::GroupMap, k) => k,
                        (_, Value::Symbol(s)) => Value::Symbol(s),
                        (_, k) => Value::String(Arc::from(k.to_js_string().as_str())),
                    };
                    match (&self.acc, &key) {
                        (Some(Value::Map(m)), _) => {
                            let group = m.borrow().get(&key);
                            match group {
                                Some(Value::Array(g)) => g.push(item),
                                _ => drop(m.borrow_mut().insert(key, Value::array(vec![item]))),
                            }
                        }
                        (Some(Value::Object(o)), Value::Symbol(sym)) => {
                            let group = o.borrow().symbol(sym).cloned();
                            match group {
                                Some(Value::Array(g)) => g.push(item),
                                _ => drop(o.borrow_mut().set_symbol(sym.clone(), Value::array(vec![item]))),
                            }
                        }
                        (Some(Value::Object(o)), Value::String(k)) => {
                            let group = o.borrow().get(k).cloned();
                            match group {
                                Some(Value::Array(g)) => g.push(item),
                                _ => drop(o.insert(k.clone(), Value::array(vec![item]))),
                            }
                        }
                        _ => {}
                    }
                }
            }
            self.i += 1;
        }
        // (0025) Holes are skipped (`map` keeps them).
        while self.skips_holes() && matches!(self.items.get(self.i), Some(Value::Hole)) {
            if self.kind == EachKind::Map {
                self.out.push(Value::Hole);
            }
            self.i += 1;
        }
        if self.i < self.items.len() {
            self.waiting = true;
            return Ok(Step::Call(Pending::new(self.callback.clone(), self.this.clone(), self.args())));
        }
        let out = std::mem::take(&mut self.out);
        if let (Some((kind, _)), EachKind::Map | EachKind::Filter) = (&self.typed, self.kind) {
            let made = super::binary::typed_of(kind, &out)?;
            if let Some(p) = &self.typed_proto {
                super::subclass::set_typed_proto(&made, p);
            }
            return Ok(Step::New(made));
        }
        Ok(match self.kind {
            EachKind::Map | EachKind::Filter | EachKind::FlatMap => match self.made.take() {
                // (0026) What the species' constructor made gets the results.
                Some(Value::Array(m)) => {
                    let old = m.set_items(out);
                    drop(old);
                    Step::Done(vec![Value::Array(m)])
                }
                Some(Value::Null) => Step::New(Value::array(out)),
                _ => {
                    let a = Value::array(out);
                    // (0026) A subclass's instance makes one of its own.
                    if let Some(p) = super::subclass::custom_proto(&self.source) {
                        super::subclass::set_proto_of(&a, &p);
                    }
                    Step::New(a)
                }
            },
            EachKind::ForEach | EachKind::Entries => Step::Done(vec![Value::Undefined]),
            EachKind::Find => Step::Done(vec![Value::Undefined]),
            EachKind::FindIndex => Step::Done(vec![Value::Int(-1)]),
            EachKind::Every => Step::Done(vec![Value::Bool(true)]),
            EachKind::Some => Step::Done(vec![Value::Bool(false)]),
            EachKind::Reduce => Step::Done(vec![self.acc.take().unwrap_or(Value::Undefined)]),
            EachKind::Sort => unreachable!("sort_step"),
            EachKind::GroupObj | EachKind::GroupMap => Step::Done(vec![self.acc.take().unwrap_or_default()]),
        })
    }
}

/// (subnet patch) What a conversion to a primitive prefers (JavaScript's
/// hint): a string first (`toString`, then `valueOf`), or a number
/// (`valueOf` first; `default` as `+` has it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Hint {
    Default,
    Number,
    String,
}

impl Hint {
    fn name(self) -> &'static str {
        match self {
            Hint::Default => "default",
            Hint::Number => "number",
            Hint::String => "string",
        }
    }

    fn order(self) -> [&'static str; 2] {
        match self {
            Hint::String => ["toString", "valueOf"],
            _ => ["valueOf", "toString"],
        }
    }
}

/// (subnet patch) What converted values are for.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum PrimOp {
    /// A binary operator (`+`, `-`, `<`, …), on the two of them.
    Binary(crate::compiler::instruction::Instruction),
    /// A unary one (`-x`, `~x`).
    Unary(crate::compiler::instruction::Instruction),
    /// A template literal's parts.
    Concat,
    /// `String(x)`, `Number(x)`.
    Global(Arc<str>),
    /// `console.log(…)` and the like.
    Console(Arc<str>),
    /// (0025) A built-in global object's function (`Math.max`) of the
    /// values converted to numbers.
    Builtin(Arc<str>, Arc<str>),
    /// (0025) `console.log(fmt, …)` with these arguments, the ones at
    /// these positions (taken by a `%s`) being the values converted.
    ConsoleSome(Arc<str>, Vec<Value>, Vec<usize>),
    /// (0023) A computed key: the primitive (a symbol kept, else a string).
    Key,
    /// (0024) `Object.prototype.toString` of an object whose
    /// `[Symbol.toStringTag]` is a getter: its string.
    Tag,
    /// (0026) `xs.join(sep)` (`xs.toString()`) of elements converted to
    /// strings by their own `toString`.
    Join(Arc<str>),
    /// (0028) `new String(x)`, `new Number(x)`: a wrapper of what `String(x)`
    /// gives (made into `this`, a subclass's instance, if any).
    Boxed(Arc<str>, Option<Value>),
    /// (0029) A `join` inside the `join`s of these arrays (an item that is
    /// one of them gives `""`, as V8's cycle check has it).
    JoinIn(Arc<str>, Vec<Value>),
}

/// (0029) What marks the arrays a nested `join` is inside (its hidden
/// second argument).
pub(crate) const JOIN_MARK: &str = "\u{1}join";

/// (0028) See `Task::closer`.
#[derive(Debug, Clone)]
pub(crate) enum TaskCloser {
    Helper(Value, Option<crate::value::ObjectRef>),
    Raise(Value),
}

/// (subnet patch) Values converted to primitives one after the other, as
/// JavaScript's `ToPrimitive` does: an object's `[Symbol.toPrimitive](hint)`
/// if it has one, else its `valueOf()` and `toString()` (in the hint's
/// order) until one gives a primitive, each a call of the loop (it may make
/// a tool call); built-in ones (`Object.prototype`'s, an error's) as the VM
/// has them. Then the operation runs on what they became.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Prim {
    values: Vec<Value>,
    hint: Hint,
    op: PrimOp,
    /// The value being converted.
    i: usize,
    /// 0: not started; 1: its `[Symbol.toPrimitive]` runs; 2, 3: the first,
    /// the second of `valueOf`/`toString` is next (or runs); 4: neither
    /// gave a primitive.
    stage: u8,
    waiting: bool,
}

fn is_primitive(v: &Value) -> bool {
    !matches!(v, Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_) | Value::Generator(_))
}

fn no_primitive() -> ZapcodeError {
    ZapcodeError::TypeError("Cannot convert object to primitive value".to_string())
}

impl Prim {
    fn done_with(&mut self, v: Value) {
        self.values[self.i] = v;
        self.i += 1;
        self.stage = 0;
    }

    fn step(&mut self, vm: &mut Vm, mut input: Option<Value>) -> Result<Step> {
        loop {
            // (0024) What a `[Symbol.toStringTag]` getter gave: the tag.
            if self.stage == 5 && std::mem::take(&mut self.waiting) {
                let tag = match input.take() {
                    Some(Value::String(t)) => format!("[object {t}]"),
                    _ => "[object Object]".to_string(),
                };
                self.done_with(Value::String(Arc::from(tag.as_str())));
            }
            if std::mem::take(&mut self.waiting) {
                let r = input.take().unwrap_or(Value::Undefined);
                if is_primitive(&r) {
                    self.done_with(r);
                } else if self.stage == 1 {
                    return Err(no_primitive());
                }
            }
            let Some(v) = self.values.get(self.i).cloned() else {
                return vm.finish_prim(&self.op, std::mem::take(&mut self.values));
            };
            if is_primitive(&v) {
                self.done_with(v);
                continue;
            }
            // (0029) A plain array whose items convert by their own
            // methods: its `join()` (a call of the loop) is its primitive.
            if matches!(v, Value::Array(_)) && self.stage != 6 && super::subclass::custom_proto(&v).is_none() && super::needs_prim(&v) {
                self.waiting = true;
                self.stage = 2;
                let inside = match &self.op {
                    PrimOp::JoinIn(_, outer) => {
                        let mut a = vec![Value::String(Arc::from(JOIN_MARK))];
                        a.extend(outer.iter().cloned());
                        vec![Value::String(Arc::from(",")), Value::array(a)]
                    }
                    _ => Vec::new(),
                };
                return Ok(Step::Call(Pending::new(super::builtin_method("__array__", "join"), v, inside)));
            }
            let o = match &v {
                Value::Object(o) if super::needs_prim(&v) => o.clone(),
                // (0026) A subclass's array, Set or Map: its class's methods.
                Value::Array(_) | Value::Map(_) if super::needs_prim(&v) => super::subclass::custom_proto(&v).expect("a subclass's"),
                // (0035) A function's own (its own object's).
                Value::Function(f) if super::needs_prim(&v) => f.props().expect("its own object"),
                // Without methods of its own: as the VM writes it.
                _ => {
                    self.done_with(Value::String(Arc::from(v.to_js_string().as_str())));
                    continue;
                }
            };
            // (0024) Straight to the tag (`Object.prototype.toString.call(o)`).
            if self.stage == 6 {
                match super::tag_getter(&o) {
                    Some(g) => {
                        self.stage = 5;
                        self.waiting = true;
                        return Ok(Step::Call(Pending::new(g, v, Vec::new())));
                    }
                    None => {
                        self.done_with(Value::String(Arc::from(v.to_js_string().as_str())));
                        continue;
                    }
                }
            }
            if self.stage == 0 {
                match super::lookup_symbol(&o, super::builtins::TO_PRIMITIVE) {
                    Some(f) if super::is_callable(&f) => {
                        self.stage = 1;
                        self.waiting = true;
                        return Ok(Step::Call(Pending::new(f, v, vec![Value::String(Arc::from(self.hint.name()))])));
                    }
                    _ => self.stage = 2,
                }
            }
            if self.stage >= 4 {
                return Err(no_primitive());
            }
            let name = self.hint.order()[usize::from(self.stage - 2)];
            self.stage += 1;
            // (0027) A wrapper's built-in `valueOf`: its value.
            if name == "valueOf" && !matches!(super::lookup(&o, name), super::Found::Data(Value::Function(_))) {
                if let Some(p) = super::builtins::unboxed(&v) {
                    self.done_with(p);
                    continue;
                }
            }
            match super::lookup(&o, name) {
                super::Found::Data(f) if super::is_callable(&f) => {
                    self.waiting = true;
                    return Ok(Step::Call(Pending::new(f, v, Vec::new())));
                }
                // A built-in `toString` (`Object.prototype`'s, an error's).
                super::Found::Data(Value::BuiltinMethod { object_name, .. }) if name == "toString" => {
                    // (0024) `Object.prototype.toString` runs a
                    // `[Symbol.toStringTag]` getter.
                    if object_name.as_ref() == "Object.prototype" {
                        if let Some(g) = super::tag_getter(&o) {
                            self.stage = 5;
                            self.waiting = true;
                            return Ok(Step::Call(Pending::new(g, v, Vec::new())));
                        }
                    }
                    // (0030) An error's, its `name` or `message` a getter: called.
                    if object_name.as_ref() == "Error.prototype" && o.error_text_calls() {
                        self.waiting = true;
                        return Ok(Step::Call(Pending::new(super::builtin_method("Error.prototype", "toString"), v, Vec::new())));
                    }
                    self.done_with(Value::String(Arc::from(v.to_js_string().as_str())));
                }
                // (0026) A subclass's array, Set or Map without a `toString`
                // of its class's: the built-in's.
                super::Found::Missing if name == "toString" && !matches!(v, Value::Object(_)) => {
                    self.done_with(Value::String(Arc::from(v.to_js_string().as_str())));
                }
                // `Object.prototype.valueOf` gives the object: no primitive.
                _ => {}
            }
        }
    }
}
