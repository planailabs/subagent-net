//! (subnet patch) Promises as JavaScript has them. A promise's
//! `.then`/`.catch`/`.finally` callbacks and `await` continuations run as
//! microtasks: queued (in `Vm::jobs`, first in first out) when the promise
//! settles, or at once if it has, and run when the script's synchronous code
//! is done — when its top level waits at an `await` or has ended. An
//! `async` function waiting at `await` is off the frame stack (in the
//! reaction that resumes it), so a promise still pending can be waited for:
//! whoever settles it later (other code, a callback, after a suspension)
//! queues what waited. The queue, the reactions and the frames waiting in
//! them are kept by snapshots. A run whose result (or top level) waits for
//! a promise nothing can settle any more ends with a deadlock error.

use std::sync::Arc;

use indexmap::IndexMap;

use super::builtins::{self, promise_state, PromiseState};
use super::tasks::{Pending, Task};
use super::{is_callable, lookup, CallFrame, Found, ReceiverSource, Resume, Resumed, TryInfo, Vm};
use crate::error::{Result, ZapcodeError};
use crate::value::{Closure, FunctionId, GeneratorObject, ObjectData, ObjectKind, ObjectRef, Value};

/// A `try` handler of a frame waiting at `await`, relative to the frame.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct SavedHandler {
    catch_ip: usize,
    stack_offset: usize,
    receivers_offset: usize,
    finally: bool,
    reject: bool,
}

/// An `async` function's frame waiting at `await`: the frame, its operands,
/// its handlers (its own rejection boundary among them) and the receivers it
/// had parked.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct AsyncFrame {
    frame: CallFrame,
    stack: Vec<Value>,
    handlers: Vec<SavedHandler>,
    receivers: Vec<Option<Value>>,
}

/// What waits for a promise to settle.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum Reaction {
    /// `.then(fulfilled, rejected)` (`.catch(rejected)`): the callback for
    /// how it settled, its result resolving `derived`; without one, `derived`
    /// settles as the promise did.
    Then { fulfilled: Value, rejected: Value, derived: Value },
    /// `.finally(f)`.
    Finally { f: Value, derived: Value },
    /// `.finally`'s callback gave a promise: once that is fulfilled,
    /// `derived` settles as `original` did (rejected, it rejects `derived`).
    FinallyPass { original: Value, derived: Value },
    /// An `async` function waiting at `await`.
    Await(Box<AsyncFrame>),
    /// The script's top level waiting at `await`.
    Top,
    /// A promise resolved with this one: it settles as this one does.
    Adopt(Value),
    /// An element of `Promise.all` (`settled`: `Promise.allSettled`).
    All { state: Value, index: usize, settled: bool },
    /// (0025) An element of `Promise.any`.
    Any { state: Value, index: usize },
}

/// A microtask.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum Job {
    /// A reaction to `settled`, which has.
    React { reaction: Reaction, settled: Value },
    /// A promise resolved with a thenable: `then.call(thenable, resolve, reject)`.
    Thenable { promise: Value, thenable: Value, then: Value },
    /// (0021) A promise resolved with a promise the VM made: it waits for
    /// that (its `then`, as JavaScript's PromiseResolveThenableJob calls it).
    Adopt { promise: Value, source: Value },
}

/// (subnet patch) A request made of an `async` generator while it was busy:
/// `how` (0 `next`, 1 `return`, 2 `throw`) with `value`, and the promise it
/// was given.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct AsyncRequest {
    how: u8,
    value: Value,
    promise: Value,
}

impl AsyncRequest {
    fn new(how: Resume, promise: Value) -> Self {
        let (how, value) = match how {
            Resume::Next(v) => (0, v),
            Resume::Return(v) => (1, v),
            Resume::Throw(v) => (2, v),
        };
        AsyncRequest { how, value, promise }
    }

    fn take(self) -> (Resume, Value) {
        let how = match self.how {
            1 => Resume::Return(self.value),
            2 => Resume::Throw(self.value),
            _ => Resume::Next(self.value),
        };
        (how, self.promise)
    }

    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        out.extend([self.value.clone(), self.promise.clone()]);
    }
}

/// Where the top level is while microtasks run.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum Idle {
    /// Waiting at `await` (its operands below `base`).
    Waiting { base: usize },
    /// Ended, with `value` (the run's result once the queue is empty).
    Ending { value: Value, base: usize },
}

impl Idle {
    fn base(&self) -> usize {
        match self {
            Idle::Waiting { base } | Idle::Ending { base, .. } => *base,
        }
    }
}

/// Both values are the one object.
fn same(a: &Value, b: &Value) -> bool {
    matches!((a, b), (Value::Object(x), Value::Object(y)) if x.ptr_eq(y))
}

fn is_pending(p: &Value) -> bool {
    matches!(promise_state(p), Some(PromiseState::Pending))
}

/// The `then` of a thenable that is not a promise the VM made.
pub(crate) fn thenable(v: &Value) -> Option<Value> {
    match v {
        Value::Object(o) if !builtins::is_promise(v) => match lookup(o, "then") {
            Found::Data(f) if is_callable(&f) => Some(f),
            _ => None,
        },
        _ => None,
    }
}

/// (0027) A promise's `then` when it is a script's (a subclass's own
/// `then`, or one set on it): resolving with it calls that, as
/// JavaScript's NewPromiseResolveThenableJob does.
pub(crate) fn own_then(v: &Value) -> Option<Value> {
    let Value::Object(o) = v else { return None };
    if !builtins::is_promise(v) {
        return None;
    }
    if !o.borrow().has_own("then") && super::subclass::species_proto(v).is_none() {
        return None;
    }
    match lookup(o, "then") {
        Found::Data(f @ Value::Function(_)) => Some(f),
        Found::Data(f @ Value::Object(_)) if is_callable(&f) && !super::is_builtin_global(&f) => Some(f),
        _ => None,
    }
}

/// A pair of resolving functions' shared "already resolved": `true` the
/// first time (and marks it), `false` after.
pub(crate) fn take_pair(pair: &Value) -> bool {
    let Value::Object(o) = pair else { return true };
    if o.borrow().has_own("done") {
        return false;
    }
    let mut data = o.borrow_mut();
    data.insert(Arc::from("done"), Value::Bool(true));
    data.hide(Arc::from("done"));
    true
}

/// The deadlock: what the run waits for, nothing can settle any more.
pub(crate) fn deadlock() -> ZapcodeError {
    ZapcodeError::RuntimeError(
        "deadlock: the script waits for a promise that nothing can settle any more (its resolve or reject is never called)".to_string(),
    )
}

impl Vm {
    /// `reaction` waits for `p` (queued at once if `p` has settled); `p` is
    /// handled.
    pub(crate) fn react(&mut self, p: &Value, reaction: Reaction) -> Result<()> {
        self.tracker.track_allocation(&self.limits)?;
        self.handle_promise(p);
        if is_pending(p) {
            self.reactions.push((p.clone(), reaction));
        } else {
            self.jobs.push_back(Job::React { reaction, settled: p.clone() });
        }
        Ok(())
    }

    /// Settle the pending promise `p` (one settled stays as it is): what
    /// waits for it is queued; rejected with nothing waiting, it is
    /// unhandled.
    pub(crate) fn settle_with(&mut self, p: &Value, state: PromiseState) -> Result<()> {
        if !is_pending(p) {
            return Ok(());
        }
        let rejected = matches!(state, PromiseState::Rejected(..));
        builtins::settle_promise(p, state);
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.reactions).into_iter().partition(|(q, _)| same(q, p));
        self.reactions = rest;
        if rejected && mine.is_empty() {
            self.unhandled.push(p.clone());
        }
        for (_, reaction) in mine {
            self.jobs.push_back(Job::React { reaction, settled: p.clone() });
        }
        Ok(())
    }

    /// `resolve(v)` of the pending promise `p`: a promise adopted (at once,
    /// if it has settled), a thenable's `then` called as a microtask, any
    /// other value fulfilling it.
    pub(crate) fn resolve_promise(&mut self, p: &Value, v: Value) -> Result<()> {
        if !is_pending(p) {
            return Ok(());
        }
        if same(p, &v) {
            let e = builtins::make_error("TypeError", "Chaining cycle detected for promise");
            return self.settle_with(p, PromiseState::Rejected(e, false));
        }
        match promise_state(&v) {
            // (0021) A promise is adopted as JavaScript adopts it: a job
            // (its PromiseResolveThenableJob) waits for it, so its reaction
            // runs a turn after that (it settled at once, before).
            Some(_) => {
                self.tracker.track_allocation(&self.limits)?;
                // (0027) Its own `then` (a subclass's) is called.
                if let Some(then) = own_then(&v) {
                    self.jobs.push_back(Job::Thenable { promise: p.clone(), thenable: v, then });
                    return Ok(());
                }
                self.jobs.push_back(Job::Adopt { promise: p.clone(), source: v });
                Ok(())
            }
            None => match thenable(&v) {
                Some(then) => {
                    self.tracker.track_allocation(&self.limits)?;
                    self.jobs.push_back(Job::Thenable { promise: p.clone(), thenable: v, then });
                    Ok(())
                }
                None => self.settle_with(p, PromiseState::Resolved(v)),
            },
        }
    }

    /// `v` as a promise (`Promise.resolve(v)`): itself if it is one, a
    /// promise adopting it if it is a thenable, else one fulfilled with it.
    pub(crate) fn promise_of(&mut self, v: Value) -> Result<Value> {
        // (0027) Itself only if its constructor is `Promise` (a subclass's
        // is adopted by a new one, its own `then` called).
        if builtins::is_promise(&v) && super::subclass::species_proto(&v).is_none() {
            return Ok(v);
        }
        if builtins::is_promise(&v) {
            self.tracker.track_allocation(&self.limits)?;
            let p = builtins::pending_promise();
            self.resolve_promise(&p, v)?;
            return Ok(p);
        }
        self.tracker.track_allocation(&self.limits)?;
        if thenable(&v).is_some() {
            let p = builtins::pending_promise();
            self.resolve_promise(&p, v)?;
            return Ok(p);
        }
        Ok(builtins::make_resolved_promise(v))
    }

    /// A new pending promise.
    pub(crate) fn new_pending(&mut self) -> Result<Value> {
        self.tracker.track_allocation(&self.limits)?;
        Ok(builtins::pending_promise())
    }

    /// `p`'s resolving functions (`resolve`, `reject`), sharing their
    /// "already resolved".
    pub(crate) fn settlers(&mut self, p: &Value) -> Result<(Value, Value, Value)> {
        self.tracker.track_allocations(&self.limits, 3)?;
        let pair = Value::Object(ObjectRef::from(IndexMap::new()));
        let settler = |how: &str| {
            let bound = crate::value::Bound::new(super::builtin_method("__settle__", how), p.clone(), vec![pair.clone()]);
            Value::Object(ObjectRef::new(ObjectData::with_kind(IndexMap::new(), ObjectKind::Bound(Box::new(bound)))))
        };
        Ok((settler("resolve"), settler("reject"), pair))
    }

    /// A resolving function of `p` called (`args`: its pair's mark, then
    /// what it was called with): the first call of the pair counts.
    pub(crate) fn settle_call(&mut self, p: &Value, reject: bool, args: Vec<Value>) -> Result<()> {
        let mut args = args.into_iter();
        let pair = args.next().unwrap_or_default();
        let v = args.next().unwrap_or_default();
        if !take_pair(&pair) {
            return Ok(());
        }
        if reject {
            self.settle_with(p, PromiseState::Rejected(v, false))
        } else {
            self.resolve_promise(p, v)
        }
    }

    /// What an `async` function that never waited gives for `v`, its
    /// return value: a promise.
    pub(crate) fn async_result(&mut self, v: Value) -> Result<Value> {
        // (0021) A new promise, resolved with it (a promise returned is
        // adopted, not given back itself).
        let p = self.new_pending()?;
        self.resolve_promise(&p, v)?;
        Ok(p)
    }

    /// The frame on top, an `async` function's, ends with `v` (`None`: it
    /// threw `reason`): its promise settles, if it waited before (then
    /// nothing waits for its frame: `true`).
    pub(crate) fn async_frame_ended(&mut self, frame: &CallFrame, outcome: std::result::Result<Value, (Value, bool)>) -> Result<bool> {
        if frame.generator.is_some() {
            return Ok(false);
        }
        let Some(p) = frame.async_promise.clone() else { return Ok(false) };
        match outcome {
            Ok(v) => self.resolve_promise(&p, v)?,
            Err((r, vm)) => self.settle_with(&p, PromiseState::Rejected(r, vm))?,
        }
        Ok(true)
    }

    /// `await v`: the top level waits (microtasks run meanwhile), or the
    /// `async` function on top waits off the frame stack (its caller, the
    /// first time, gets its promise); either goes on as a microtask once
    /// `v` settles. (An `async` generator's `await` takes a settled
    /// promise's value at once, as before; 0021: it waits as an `async`
    /// function does.)
    pub(crate) fn await_value(&mut self, v: Value) -> Result<()> {
        let frame = self.current_frame();
        let func = frame.func_index.map(|i| &self.program.functions[i]);
        match func {
            None if self.frames.len() == 1 => {
                let p = self.promise_of(v)?;
                self.react(&p, Reaction::Top)?;
                self.idle = Some(Idle::Waiting { base: self.stack.len() });
                Ok(())
            }
            Some(f) if f.is_async && (!f.is_generator && frame.generator.is_none() || f.is_generator && frame.generator.is_some()) => {
                let p = self.promise_of(v)?;
                self.suspend_async(p)
            }
            _ => match promise_state(&v) {
                Some(PromiseState::Resolved(inner)) => self.push(inner),
                Some(PromiseState::Rejected(..)) => Err(self.rejection(&v)),
                Some(PromiseState::Pending) => Err(ZapcodeError::TypeError(
                    "an async generator cannot wait for a pending promise".to_string(),
                )),
                None => self.push(v),
            },
        }
    }

    /// The `async` function's frame on top waits for `p`.
    fn suspend_async(&mut self, p: Value) -> Result<()> {
        let depth = self.frames.len();
        if self.continuations.iter().any(|c| c.frames().1 >= depth) {
            return Err(ZapcodeError::RuntimeError("cannot wait here: work of this function is still running".to_string()));
        }
        let stack_base = self.current_frame().stack_base;
        let mine: Vec<TryInfo> = self.try_stack.iter().filter(|t| t.frame_depth == depth).cloned().collect();
        let receivers_base = mine.iter().find(|t| t.reject).map_or(self.receivers.len(), |t| t.receivers_depth).min(self.receivers.len());
        let operands = self.stack.len().saturating_sub(stack_base);
        self.tracker.track_allocations(&self.limits, mine.len().saturating_add(operands).saturating_add(1))?;
        let handlers = mine
            .iter()
            .map(|t| SavedHandler {
                catch_ip: t.catch_ip,
                stack_offset: t.stack_depth.saturating_sub(stack_base),
                receivers_offset: t.receivers_depth.saturating_sub(receivers_base),
                finally: t.finally,
                reject: t.reject,
            })
            .collect();
        let mut frame = self.pop_call_frame().expect("the async function's frame");
        let stack: Vec<Value> = self.stack.drain(frame.stack_base.min(self.stack.len())..).collect();
        // A parked receiver's source names frames by depth, which a resume
        // changes: the receivers are references, so nothing needs writing back.
        let receivers = self.receivers.drain(receivers_base..).map(|(r, _)| r).collect();
        frame.receiver_source = None;
        self.last_receiver = None;
        self.last_receiver_source = None;
        // (0021) An `async` generator's frame has its request's promise.
        let first = if frame.generator.is_some() { !frame.handed } else { frame.async_promise.is_none() };
        if frame.generator.is_some() {
            frame.handed = true;
        } else if first {
            frame.async_promise = Some(self.new_pending()?);
        }
        let result = frame.async_promise.clone().unwrap_or_default();
        self.react(&p, Reaction::Await(Box::new(AsyncFrame { frame, stack, handlers, receivers })))?;
        if first {
            self.push_new(result)?;
        }
        Ok(())
    }

    /// Resume a waiting `async` function with how what it waited for settled.
    fn resume_async(&mut self, saved: AsyncFrame, state: PromiseState) -> Result<()> {
        self.tracker.track_allocations(&self.limits, saved.handlers.len())?;
        self.tracker.push_frame();
        self.tracker.check_stack(&self.limits)?;
        let AsyncFrame { mut frame, stack, handlers, receivers } = saved;
        let stack_base = self.stack.len();
        for v in stack {
            self.push(v)?;
        }
        frame.stack_base = stack_base;
        self.frames.push(frame);
        let depth = self.frames.len();
        let receivers_base = self.receivers.len();
        self.receivers.extend(receivers.into_iter().map(|r| (r, None::<ReceiverSource>)));
        self.try_stack.extend(handlers.into_iter().map(|h| TryInfo {
            catch_ip: h.catch_ip,
            frame_depth: depth,
            stack_depth: stack_base + h.stack_offset,
            receivers_depth: receivers_base + h.receivers_offset,
            finally: h.finally,
            reject: h.reject,
        }));
        self.last_receiver = None;
        self.last_receiver_source = None;
        match state {
            PromiseState::Resolved(v) => self.push(v),
            PromiseState::Rejected(r, vm) => Err(self.rejected(r, vm)),
            PromiseState::Pending => Err(ZapcodeError::RuntimeError("resumed by a promise still pending".to_string())),
        }
    }

    /// (0031) The frames whose handlers a throw may reach: while the top
    /// level waits (or has ended), a callback of the loop's throw is no
    /// throw of the top level's (its `try` around the `await` doesn't get it).
    pub(crate) fn idle_floor(&self) -> usize {
        usize::from(self.idle.is_some())
    }

    /// (0031) An error nothing caught in a callback of the loop (a timer's,
    /// an immediate's, a tick's, a microtask's), or a rejection nothing
    /// handled (`rejected`: its promise): given to the host's
    /// `__fatal(error, origin, promise)` (node's `process._fatalException`:
    /// `uncaughtException` and `unhandledRejection` listeners), the loop
    /// going on, if the program has one (`true`). The callback's frames are
    /// gone. A throw out of `__fatal` (it unsets itself) ends the run.
    pub(crate) fn fatal_hook(&mut self, err: &ZapcodeError, rejected: Option<Value>) -> Result<bool> {
        let catchable = matches!(err, ZapcodeError::Thrown(_) | ZapcodeError::TypeError(_) | ZapcodeError::ReferenceError(_) | ZapcodeError::SyntaxError(_) | ZapcodeError::RangeError(_));
        if self.idle.is_none() || (rejected.is_none() && !catchable) {
            return Ok(false);
        }
        let Some(hook) = self.hook("__fatal") else { return Ok(false) };
        let (value, origin, promise) = match rejected {
            Some(p) => {
                self.handle_promise(&p);
                let reason = match promise_state(&p) {
                    Some(PromiseState::Rejected(r, _)) => r,
                    _ => Value::Undefined,
                };
                (reason, "unhandledRejection", p)
            }
            None => (self.thrown_value(err)?, "uncaughtException", Value::Undefined),
        };
        let base = self.idle.as_ref().map_or(0, Idle::base);
        self.frames.truncate(1);
        self.continuations.retain(|c| c.frames().0 < 1);
        self.try_stack.retain(|t| t.frame_depth <= 1);
        self.stack.truncate(base);
        self.last_receiver = None;
        self.last_receiver_source = None;
        self.failed_unhandled = origin == "unhandledRejection";
        self.drive_task(Task::call(Pending::new(hook, Value::Undefined, vec![value, Value::String(std::sync::Arc::from(origin)), promise]), Vec::new()), None)?;
        Ok(true)
    }

    /// The top level ended with `v`: microtasks run, then the run ends.
    pub(crate) fn begin_end(&mut self, v: Value) {
        self.idle = Some(Idle::Ending { value: v, base: self.stack.len() });
    }

    /// The top level waits or has ended: run the next microtask (`None`),
    /// or, with none left, end the run (`Some`).
    pub(crate) fn idle_step(&mut self) -> Option<Result<super::VmState>> {
        let base = self.idle.as_ref().map_or(0, Idle::base);
        self.stack.truncate(base);
        self.last_receiver = None;
        self.last_receiver_source = None;
        // (0030) `process.nextTick`'s callbacks: once no microtask is left
        // (or first after a timer's callback), all of them (those they
        // queue too) before the microtasks again.
        if self.timers.ticking || self.jobs.is_empty() {
            if let Some((f, args)) = self.timers.ticks.pop_front() {
                self.timers.ticking = true;
                let (depth, below) = (self.frames.len(), if args.is_empty() { 5 } else { 6 });
                let r = self.drive_task(super::tasks::Task::call(super::tasks::Pending::new(f, Value::Undefined, args), Vec::new()), None);
                if let Some(fr) = self.frames.get_mut(depth) {
                    fr.node_below = below;
                }
                return match r {
                    Ok(()) => None,
                    Err(e) => match self.try_handle_error(&e, self.idle_floor()) {
                        Ok(true) => None,
                        Ok(false) => match self.fatal_hook(&e, None) {
                            Ok(true) => None,
                            Ok(false) => Some(Err(e)),
                            Err(e) => Some(Err(e)),
                        },
                        Err(e) => Some(Err(e)),
                    },
                };
            }
            self.timers.ticking = false;
        }
        if let Some(job) = self.jobs.pop_front() {
            return match self.run_job(job) {
                Ok(()) => None,
                Err(e) => match self.try_handle_error(&e, self.idle_floor()) {
                    Ok(true) => None,
                    Ok(false) => match self.fatal_hook(&e, None) {
                        Ok(true) => None,
                        Ok(false) => Some(Err(e)),
                        Err(e) => Some(Err(e)),
                    },
                    Err(e) => Some(Err(e)),
                },
            };
        }
        // (0026) Timers, once no microtask is left.
        if let Some(r) = self.timer_turn() {
            return r;
        }
        match self.idle.take() {
            // (0031) A rejection nothing handled, for the host's `__fatal`.
            Some(Idle::Ending { value, base }) if !self.unhandled.is_empty() && self.hook("__fatal").is_some() => {
                self.idle = Some(Idle::Ending { value, base });
                let p = self.unhandled[0].clone();
                let e = ZapcodeError::RuntimeError(String::new());
                match self.fatal_hook(&e, Some(p)) {
                    Ok(true) => None,
                    Ok(false) => match self.idle.take() {
                        Some(Idle::Ending { value, .. }) => Some(self.complete(value)),
                        _ => None,
                    },
                    Err(e) => Some(Err(e)),
                }
            }
            Some(Idle::Ending { value, .. }) => Some(self.complete(value)),
            Some(Idle::Waiting { .. }) => Some(Err(deadlock())),
            None => None,
        }
    }

    /// Run a microtask.
    fn run_job(&mut self, job: Job) -> Result<()> {
        let (reaction, settled) = match job {
            Job::Thenable { promise, thenable, then } => {
                let (resolve, reject, pair) = self.settlers(&promise)?;
                return self.drive_task(Task::executor(Pending::new(then, thenable, vec![resolve, reject]), promise, pair), None);
            }
            Job::React { reaction, settled } => (reaction, settled),
            Job::Adopt { promise, source } => return self.react(&source, Reaction::Adopt(promise)),
        };
        let state = promise_state(&settled).unwrap_or(PromiseState::Pending);
        match reaction {
            Reaction::Then { fulfilled, rejected, derived } => {
                let (handler, arg) = match &state {
                    PromiseState::Resolved(v) => (fulfilled, v.clone()),
                    PromiseState::Rejected(r, _) => (rejected, r.clone()),
                    PromiseState::Pending => return Ok(()),
                };
                if !is_callable(&handler) {
                    return self.settle_with(&derived, state);
                }
                let microtask = matches!(&handler, Value::Object(o) if o.borrow().symbol(crate::value::MICROTASK_MARK).is_some());
                let depth = self.frames.len();
                // (0031) A `queueMicrotask` callback's throw is an uncaught
                // error (node's), not a rejection.
                let r = if microtask {
                    self.settle_with(&derived, PromiseState::Resolved(Value::Undefined))?;
                    self.drive_task(Task::call(Pending::new(handler, Value::Undefined, Vec::new()), Vec::new()), None)
                } else {
                    self.drive_task(Task::then(Pending::new(handler, Value::Undefined, vec![arg]), derived), None)
                };
                // (0031) node's frames below a `queueMicrotask` callback.
                if microtask {
                    if let Some(fr) = self.frames.get_mut(depth) {
                        fr.node_below = 7;
                    }
                }
                r
            }
            Reaction::Finally { f, derived } => {
                if !is_callable(&f) {
                    return self.settle_with(&derived, state);
                }
                self.drive_task(Task::finally(Pending::new(f, Value::Undefined, Vec::new()), settled, derived), None)
            }
            Reaction::FinallyPass { original, derived } => match state {
                PromiseState::Rejected(..) => self.settle_with(&derived, state),
                _ => {
                    let state = promise_state(&original).unwrap_or(PromiseState::Pending);
                    self.settle_with(&derived, state)
                }
            },
            Reaction::Await(frame) => self.resume_async(*frame, state),
            Reaction::Top => {
                self.idle = None;
                match state {
                    PromiseState::Resolved(v) => self.push(v),
                    PromiseState::Rejected(r, vm) => Err(self.rejected(r, vm)),
                    PromiseState::Pending => Err(deadlock()),
                }
            }
            Reaction::Adopt(p) => self.settle_with(&p, state),
            Reaction::All { state: all, index, settled: all_settled } => self.all_element(&all, index, all_settled, state),
            Reaction::Any { state: any, index } => self.any_element(&any, index, state),
        }
    }

    /// `Promise.all(items)` (`settled`: `Promise.allSettled`): a promise
    /// fulfilled with their values once each is (the first rejection
    /// rejects it), or with how each settled.
    pub(crate) fn promise_all(&mut self, items: Vec<Value>, settled: bool) -> Result<Value> {
        let derived = self.new_pending()?;
        let n = items.len();
        let values = crate::value::ArrayRef::from(vec![Value::Undefined; n]);
        self.tracker.track_allocations(&self.limits, 2)?;
        let all = Value::array(vec![Value::Array(values.clone()), Value::Int(0), derived.clone()]);
        let mut remaining = 0;
        // (0021) Each item as a promise, waited for (a value too, as
        // JavaScript's `Promise.resolve(item).then(…)` takes a turn).
        for (index, item) in items.into_iter().enumerate() {
            let p = self.promise_of(item)?;
            remaining += 1;
            self.react(&p, Reaction::All { state: all.clone(), index, settled })?;
        }
        if let Value::Array(a) = &all {
            a.borrow_mut()[1] = Value::Int(remaining);
        }
        if remaining == 0 {
            self.settle_with(&derived, PromiseState::Resolved(Value::Array(values)))?;
        }
        Ok(derived)
    }

    /// `{ status, value }` / `{ status, reason }` (`Promise.allSettled`).
    fn settled_record(&mut self, state: PromiseState) -> Result<Value> {
        self.tracker.track_allocation(&self.limits)?;
        let mut o = IndexMap::new();
        match state {
            PromiseState::Rejected(r, _) => {
                o.insert(Arc::from("status"), Value::String(Arc::from("rejected")));
                o.insert(Arc::from("reason"), r);
            }
            PromiseState::Resolved(v) => {
                o.insert(Arc::from("status"), Value::String(Arc::from("fulfilled")));
                o.insert(Arc::from("value"), v);
            }
            PromiseState::Pending => {}
        }
        Ok(Value::object(o))
    }

    fn all_element(&mut self, all: &Value, index: usize, settled: bool, state: PromiseState) -> Result<()> {
        let Value::Array(a) = all else { return Ok(()) };
        let (values, remaining, derived) = {
            let items = a.borrow();
            (items[0].clone(), items[1].clone(), items[2].clone())
        };
        let Value::Array(values) = values else { return Ok(()) };
        let v = match state {
            PromiseState::Rejected(..) if !settled => return self.settle_with(&derived, state),
            PromiseState::Resolved(v) if !settled => v,
            other => self.settled_record(other)?,
        };
        if let Some(slot) = values.borrow_mut().get_mut(index) {
            *slot = v;
        }
        let left = match remaining {
            Value::Int(n) => n - 1,
            _ => 0,
        };
        a.borrow_mut()[1] = Value::Int(left);
        if left == 0 {
            self.settle_with(&derived, PromiseState::Resolved(Value::Array(values)))?;
        }
        Ok(())
    }

    /// (0025) `Promise.any(items)`: fulfilled with the first of them to be,
    /// rejected with an `AggregateError` of their reasons if all are.
    pub(crate) fn promise_any(&mut self, items: Vec<Value>) -> Result<Value> {
        let derived = self.new_pending()?;
        let n = items.len();
        let errors = crate::value::ArrayRef::from(vec![Value::Undefined; n]);
        self.tracker.track_allocations(&self.limits, 2)?;
        let any = Value::array(vec![Value::Array(errors.clone()), Value::Int(n as i64), derived.clone()]);
        for (index, item) in items.into_iter().enumerate() {
            let p = self.promise_of(item)?;
            self.react(&p, Reaction::Any { state: any.clone(), index })?;
        }
        if n == 0 {
            let e = self.aggregate_error(Value::Array(errors))?;
            self.settle_with(&derived, PromiseState::Rejected(e, false))?;
        }
        Ok(derived)
    }

    fn aggregate_error(&mut self, errors: Value) -> Result<Value> {
        let e = builtins::make_error("AggregateError", "All promises were rejected");
        if let Value::Object(o) = &e {
            let mut b = o.borrow_mut();
            b.insert(Arc::from("message"), Value::String(Arc::from("All promises were rejected")));
            b.hide(Arc::from("message"));
            b.insert(Arc::from("errors"), errors);
            b.hide(Arc::from("errors"));
            drop(b);
            self.set_stack(o)?;
        }
        Ok(e)
    }

    fn any_element(&mut self, any: &Value, index: usize, state: PromiseState) -> Result<()> {
        let Value::Array(a) = any else { return Ok(()) };
        let (errors, remaining, derived) = {
            let items = a.borrow();
            (items[0].clone(), items[1].clone(), items[2].clone())
        };
        match state {
            PromiseState::Resolved(v) => self.settle_with(&derived, PromiseState::Resolved(v)),
            PromiseState::Rejected(r, _) => {
                if let Value::Array(es) = &errors {
                    if let Some(slot) = es.borrow_mut().get_mut(index) {
                        *slot = r;
                    }
                }
                let left = match remaining {
                    Value::Int(n) => n - 1,
                    _ => 0,
                };
                a.borrow_mut()[1] = Value::Int(left);
                if left == 0 {
                    let e = self.aggregate_error(errors)?;
                    self.settle_with(&derived, PromiseState::Rejected(e, false))?;
                }
                Ok(())
            }
            PromiseState::Pending => Ok(()),
        }
    }

    /// `Promise.race(items)`: settled as the first of them to settle.
    pub(crate) fn promise_race(&mut self, items: Vec<Value>) -> Result<Value> {
        let derived = self.new_pending()?;
        for item in items {
            let p = self.promise_of(item)?;
            self.react(&p, Reaction::Adopt(derived.clone()))?;
        }
        Ok(derived)
    }

    /// (subnet patch) Whether `g` is an `async` generator.
    pub(crate) fn is_async_gen(&self, g: &GeneratorObject) -> bool {
        self.program.functions.get(g.func_id.0).is_some_and(|f| f.is_async)
    }

    /// (0022) Whether `for await` (or an async generator's `yield*`) steps
    /// `v` as an async iterator: an async generator, or a script's async
    /// iterator (its `next()` gives promises).
    pub(crate) fn is_async_iter(&self, v: &Value) -> bool {
        match v {
            Value::Generator(g) => self.is_async_gen(g),
            Value::Object(o) => matches!(o.borrow().kind(), ObjectKind::Iterator(st) if st.is_async()),
            _ => false,
        }
    }

    /// (0021) `next(v)`, `return(v)` or `throw(v)` of the `async` generator
    /// `id`: a promise of its result, pushed. A busy generator (running a
    /// request, or waiting at an `await` in one) queues it; an idle one
    /// runs it, its body a frame of the loop that settles the promise when
    /// it yields, returns or throws, pushing it then, or when it first waits
    /// at an `await` (whichever comes first). What it gives back: an error
    /// to raise in the frame it pushed (a `throw()` or `return()` at its
    /// `yield`).
    pub(crate) fn async_gen_request(&mut self, id: u64, how: Resume) -> Result<Option<ZapcodeError>> {
        let p = self.new_pending()?;
        if let Some(q) = self.async_gens.get_mut(&id) {
            q.push_back(AsyncRequest::new(how, p.clone()));
            self.tracker.track_allocation(&self.limits)?;
            self.push(p)?;
            return Ok(None);
        }
        self.async_gens.insert(id, std::collections::VecDeque::new());
        match self.async_gen_run(id, how, p, false)? {
            Some(raise) => Ok(raise),
            None => self.async_gen_drain(id).map(|_| None),
        }
    }

    /// Run a request of the idle `async` generator `id` (`handed`: its
    /// promise was given out already): `Some` if its frame runs it (with
    /// what to raise there), `None` if it was answered at once (its promise
    /// pushed, unless handed).
    fn async_gen_run(&mut self, id: u64, how: Resume, p: Value, handed: bool) -> Result<Option<Option<ZapcodeError>>> {
        let key = format!("__gen_{id}");
        let (live, started) = match self.globals.get(&key) {
            Some(Value::Generator(g)) if !g.done => (true, g.suspended.is_some()),
            _ => (false, false),
        };
        // A `throw()` of one not started (it is done then) or done: rejected.
        if let Resume::Throw(v) = &how {
            if !started {
                if live {
                    if let Some(Value::Generator(g)) = self.globals.remove(&key) {
                        self.finish_generator(g, Value::Undefined)?;
                    }
                }
                self.settle_with(&p, PromiseState::Rejected(v.clone(), false))?;
                if !handed {
                    self.push(p)?;
                }
                return Ok(None);
            }
        }
        match self.resume_generator(id, how, true)? {
            Resumed::Done(r) => {
                self.settle_with(&p, PromiseState::Resolved(r))?;
                if !handed {
                    self.push(p)?;
                }
                Ok(None)
            }
            Resumed::Running(raise) => {
                let frame = self.current_frame_mut();
                frame.async_promise = Some(p);
                frame.handed = handed;
                Ok(Some(raise))
            }
        }
    }

    /// The `async` generator `id` is idle again: the next request queued
    /// runs (each answered at once until one runs a frame); with none left,
    /// it is no longer busy. A `throw()`/`return()` run at its `yield` is
    /// raised (its frame is on top).
    pub(crate) fn async_gen_drain(&mut self, id: u64) -> Result<()> {
        loop {
            let Some(q) = self.async_gens.get_mut(&id) else { return Ok(()) };
            let Some(req) = q.pop_front() else {
                self.async_gens.remove(&id);
                return Ok(());
            };
            let (how, p) = req.take();
            match self.async_gen_run(id, how, p, true)? {
                Some(Some(e)) => return Err(e),
                Some(None) => return Ok(()),
                None => {}
            }
        }
    }

    /// An `async` generator's frame (popped, its generator parked or done)
    /// ended the request it ran with `state`: a `{ value, done }` fulfilling
    /// its promise, or a throw rejecting it. Whoever asked gets the promise,
    /// if it has not, and the next request queued runs.
    pub(crate) fn async_gen_step(&mut self, frame: &mut CallFrame, id: u64, state: PromiseState) -> Result<()> {
        let p = frame.async_promise.take().unwrap_or_default();
        self.settle_with(&p, state)?;
        if !frame.handed {
            self.push(p)?;
        }
        self.async_gen_drain(id)
    }

    /// An `async` generator's frame (popped) returned `v` (`Ok`) or threw:
    /// it is done.
    pub(crate) fn async_gen_ended(&mut self, frame: &mut CallFrame, g: GeneratorObject, outcome: std::result::Result<Value, (Value, bool)>) -> Result<()> {
        let id = g.id;
        let state = match outcome {
            Ok(v) => PromiseState::Resolved(self.finish_generator(g, v)?),
            Err((r, vm)) => {
                self.finish_generator(g, Value::Undefined)?;
                PromiseState::Rejected(r, vm)
            }
        };
        self.async_gen_step(frame, id, state)
    }

    /// The values the queue and the reactions hold (for the memory audit).
    pub(crate) fn collect_jobs(&self, out: &mut Vec<Value>) {
        fn frame(f: &AsyncFrame, out: &mut Vec<Value>) {
            out.extend(f.frame.locals.iter().cloned());
            out.extend(f.frame.this_value.iter().cloned());
            out.extend(f.frame.arrow_receiver.iter().cloned());
            out.extend(f.frame.home.iter().cloned());
            out.extend(f.frame.async_promise.iter().cloned());
            out.extend(f.frame.generator.iter().map(|g| Value::Generator((**g).clone())));
            out.extend(f.stack.iter().cloned());
            out.extend(f.receivers.iter().flatten().cloned());
            let cells = f.frame.cells.iter().flatten().chain(f.frame.upvalues.iter()).cloned().collect();
            out.push(Value::function(Closure::new(FunctionId(0), cells)));
        }
        fn reaction(r: &Reaction, out: &mut Vec<Value>) {
            match r {
                Reaction::Then { fulfilled, rejected, derived } => out.extend([fulfilled.clone(), rejected.clone(), derived.clone()]),
                Reaction::Finally { f, derived } => out.extend([f.clone(), derived.clone()]),
                Reaction::FinallyPass { original, derived } => out.extend([original.clone(), derived.clone()]),
                Reaction::Await(f) => frame(f, out),
                Reaction::Top => {}
                Reaction::Adopt(p) => out.push(p.clone()),
                Reaction::All { state, .. } | Reaction::Any { state, .. } => out.push(state.clone()),
            }
        }
        for job in &self.jobs {
            match job {
                Job::React { reaction: r, settled } => {
                    reaction(r, out);
                    out.push(settled.clone());
                }
                Job::Thenable { promise, thenable, then } => out.extend([promise.clone(), thenable.clone(), then.clone()]),
                Job::Adopt { promise, source } => out.extend([promise.clone(), source.clone()]),
            }
        }
        for (p, r) in &self.reactions {
            out.push(p.clone());
            reaction(r, out);
        }
        if let Some(Idle::Ending { value, .. }) = &self.idle {
            out.push(value.clone());
        }
    }
}

impl Vm {
    /// (0027) What waits at `await` for the `async` function `frame` runs
    /// (its promise), then for that one's, and so on, as lines of a
    /// `stack` (`async f (script:1:2)`, `async Promise.all (index 0)`).
    pub(crate) fn async_callers(&self, frame: &CallFrame) -> Vec<String> {
        let is_async = frame.func_index.is_some_and(|i| self.program.functions.get(i).is_some_and(|f| f.is_async && !f.is_generator));
        self.async_callers_of(if is_async { frame.async_promise.clone() } else { None })
    }

    /// (0031) What waits for the promise `p`, as `async_callers` says it
    /// (a `.then` callback's: its derived promise's).
    pub(crate) fn async_callers_of(&self, p: Option<Value>) -> Vec<String> {
        let mut out = Vec::new();
        let mut p = p;
        while let Some(pr) = p.take() {
            if out.len() >= 10 {
                break;
            }
            // (0029) Through `.then`/`.catch`/`.finally` and adoption
            // (an `async` function's `return p`) to what waits further, as
            // V8 follows them.
            match self.reactions.iter().find(|(q, r)| same(q, &pr) && matches!(r, Reaction::Await(_) | Reaction::Top | Reaction::All { .. } | Reaction::Any { .. } | Reaction::Then { .. } | Reaction::Finally { .. } | Reaction::Adopt(_))) {
                Some((_, Reaction::Then { derived, .. } | Reaction::Finally { derived, .. })) => p = Some(derived.clone()),
                Some((_, Reaction::Adopt(next))) => p = Some(next.clone()),
                // (0028) The host's frames aren't shown.
                Some((_, Reaction::Await(af))) => {
                    if let Some(l) = self.shown_frame(&af.frame) {
                        out.push(format!("async {l}"));
                    }
                    p = af.frame.async_promise.clone();
                }
                Some((_, Reaction::Top)) => {
                    if let Some(l) = self.shown_frame(&self.frames[0]) {
                        out.push(format!("async {l}"));
                    }
                }
                Some((_, Reaction::All { state, index, settled })) => {
                    out.push(format!("async Promise.{} (index {index})", if *settled { "allSettled" } else { "all" }));
                    p = match state {
                        Value::Array(a) => a.get(2),
                        _ => None,
                    };
                }
                Some((_, Reaction::Any { state, index })) => {
                    out.push(format!("async Promise.any (index {index})"));
                    p = match state {
                        Value::Array(a) => a.get(2),
                        _ => None,
                    };
                }
                _ => {}
            }
        }
        out
    }
}
