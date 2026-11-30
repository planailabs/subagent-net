//! (0026) Timers: `setTimeout`, `setInterval`, `setImmediate` and their
//! `clear…`, as node runs them. A timer's callback runs once the microtask
//! queue is empty and the script's synchronous code is done (its top level
//! waits at `await`, or has ended): due timers in deadline order (ties in
//! the order they were set), each followed by the microtasks it queued,
//! then the immediates queued before that check began. A run doesn't end
//! while timers it holds (`ref()`ed ones) are pending.
//!
//! The clock is never the machine's. A script that defines `__now()` (the
//! host's logged clock) is read through it, once per turn (as node reads
//! its loop's time once per iteration): a timer's deadline is that reading
//! plus its delay. With nothing runnable but timers, the VM waits for the
//! earliest deadline by calling the script's `__wait(until)` once (the
//! host's durable sleep, a call the VM suspends at like any): what it gives
//! back is the time it woke (at least `until`). Without these hooks the VM
//! keeps a clock of its own that only waiting moves. Both are calls of the
//! loop, so the timers, their callbacks and where the wait is are kept by a
//! snapshot; the reading of the clock isn't (time passes while a run is
//! suspended), so a resumed run reads it again when it needs it.

use std::collections::VecDeque;
use std::sync::Arc;

use indexmap::IndexMap;

use super::tasks::{Pending, Step, Task};
use super::{is_callable, Vm};
use crate::error::{Result, ZapcodeError};
use crate::value::{Ext, ObjectData, ObjectKind, ObjectRef, Value};

/// The longest delay node takes (a longer one, or one under 1 ms, is 1 ms).
const TIMEOUT_MAX: f64 = 2147483647.0;

/// What kind of timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    Timeout,
    Interval,
    Immediate,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Timer {
    id: u64,
    pub(crate) kind: Kind,
    /// When it is due (ms on the clock).
    at: f64,
    /// The order it was (re)armed in: equal deadlines fire in this order.
    seq: u64,
    pub(crate) f: Value,
    pub(crate) args: Vec<Value>,
    pub(crate) delay: f64,
    /// Whether it keeps the run going (`unref()` says no).
    pub(crate) refed: bool,
    /// (0027) When it was (re)armed, on the clock since its origin
    /// (`_idleStart`), its `asyncId` and the one of what made it.
    #[serde(default)]
    pub(crate) start: f64,
    #[serde(default)]
    pub(crate) async_id: u64,
    #[serde(default)]
    pub(crate) trigger: u64,
    /// (0027) Its primitive was asked for (`kHasPrimitive`).
    #[serde(default)]
    pub(crate) primitive: bool,
    /// (0028) Its object (`setTimeout`'s result, its callback's `this`),
    /// whose own fields say how it is, as node's.
    #[serde(default)]
    pub(crate) obj: Value,
}

/// The timers a run holds.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Timers {
    /// Timeouts and intervals, armed.
    list: Vec<Timer>,
    /// Immediates queued for the next check.
    immediates: VecDeque<Timer>,
    /// The immediates of the check under way.
    running: VecDeque<Timer>,
    next_id: u64,
    seq: u64,
    /// The VM's own clock (no `__now`): moved only by waiting.
    virt: f64,
    /// `__idle()`'s promises: fulfilled once nothing is left to run.
    waiters: Vec<Value>,
    /// The clock read this turn (none after a suspension).
    #[serde(skip)]
    clock: Option<f64>,
    /// (0027) The clock's first reading (`performance.timeOrigin`).
    #[serde(default)]
    pub(crate) origin: Option<f64>,
    /// (0027) What `crypto`'s bytes are drawn from: SHA-256 of the logged
    /// randomness so far, and how many blocks were drawn since.
    #[serde(default)]
    pub(crate) entropy: Vec<u8>,
    #[serde(default)]
    pub(crate) drawn: u64,
    /// (0027) The `asyncId` of the timer whose callback runs.
    #[serde(default)]
    running_async: u64,
    /// (0027) What a timer's object shows once it fired or was cleared.
    #[serde(default)]
    gone: Vec<GoneTimer>,
    /// (0027) The wait for the next deadline is under way (its call made).
    #[serde(default)]
    pub(crate) in_wait: bool,
    /// (0027) The timers whose primitive was asked for.
    #[serde(default)]
    primitives: Vec<u64>,
    /// (0028) The `TimersList`s (by duration), and how many were made.
    #[serde(default)]
    lists: Vec<TimerList>,
    #[serde(default)]
    lists_made: i64,
    /// (0028) The object of the timer whose callback ran last, its fields
    /// still to say it is done.
    #[serde(default)]
    ran: Value,
    /// (0030) `process.nextTick`'s queue (the host's prelude queues through
    /// `__nextTick(f, ...args)`): run once the microtasks have, or first
    /// after a timer's (or immediate's) callback, drained whole (ticks the
    /// ticks queue too) before the microtasks again, as node's
    /// `processTicksAndRejections`.
    #[serde(default)]
    pub(crate) ticks: VecDeque<(Value, Vec<Value>)>,
    /// (0030) The tick queue is being drained (or is first: a callback just ran).
    #[serde(default)]
    pub(crate) ticking: bool,
    /// (0030) The event loop has run (a timer's turn): `nodeTiming.loopStart`.
    #[serde(default)]
    pub(crate) loop_started: bool,
    /// (0033) `Atomics.waitAsync`'s waiters, in the order they wait: woken
    /// by `Atomics.notify` (`"ok"`), or at their deadline (`"timed-out"`)
    /// if the run is still going then (they keep none going, as V8's).
    #[serde(default)]
    pub(crate) atomic_waits: Vec<AtomicWait>,
    /// (0033) The promises of the waiters a `notify` woke: fulfilled one a
    /// turn (V8 posts a task for each), keeping the run going till then.
    #[serde(default)]
    pub(crate) atomic_woken: VecDeque<Value>,
    /// (0033) node's poll phase: a host's callbacks of what arrived
    /// (`__poll(f, ...args)`: a `MessagePort`'s messages), run one a turn
    /// after the timers that are due and before the immediates.
    #[serde(default)]
    pub(crate) poll: VecDeque<(Value, Vec<Value>)>,
    /// (0033) A host's handles that keep the run going (`__handles(n)`: a
    /// started `MessagePort`'s); with nothing else, the run waits for ever
    /// (a sleep of node's longest timer at a time), as node's process.
    #[serde(default)]
    pub(crate) handles: i64,
}

/// (0033) An `Atomics.waitAsync` waiting: on a shared buffer's byte, its
/// promise, its deadline (none for an infinite one).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct AtomicWait {
    pub(crate) buffer: Value,
    pub(crate) index: usize,
    pub(crate) promise: Value,
    pub(crate) delay: f64,
    pub(crate) at: Option<f64>,
    pub(crate) seq: u64,
}

/// (0027) A timer no longer pending, as its object shows it.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct GoneTimer {
    pub(crate) id: u64,
    pub(crate) kind: Kind,
    pub(crate) delay: f64,
    pub(crate) interval: bool,
    pub(crate) start: f64,
    pub(crate) f: Value,
    pub(crate) args: Vec<Value>,
    pub(crate) async_id: u64,
    pub(crate) trigger: u64,
    pub(crate) refed: bool,
    /// Cleared (`_onTimeout: null`, `_idleTimeout: -1`), not fired.
    pub(crate) cleared: bool,
    /// (0028) Its object.
    #[serde(default)]
    pub(crate) obj: Value,
}

/// (0028) A `TimersList`: node's list of the timers of one duration, what
/// their `_idlePrev`/`_idleNext` link to.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct TimerList {
    delay: f64,
    obj: Value,
}

impl Timers {
    /// The values timers hold (for the memory audit).
    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        for t in self.list.iter().chain(&self.immediates).chain(&self.running) {
            out.push(t.f.clone());
            out.extend(t.args.iter().cloned());
            out.push(t.obj.clone());
        }
        for g in &self.gone {
            out.push(g.obj.clone());
        }
        for l in &self.lists {
            out.push(l.obj.clone());
        }
        out.push(self.ran.clone());
        out.extend(self.waiters.iter().cloned());
        for w in &self.atomic_waits {
            out.push(w.buffer.clone());
            out.push(w.promise.clone());
        }
        out.extend(self.atomic_woken.iter().cloned());
        for (f, args) in &self.poll {
            out.push(f.clone());
            out.extend(args.iter().cloned());
        }
        for (f, args) in &self.ticks {
            out.push(f.clone());
            out.extend(args.iter().cloned());
        }
    }

    pub(crate) fn find(&self, id: u64) -> Option<&Timer> {
        self.list.iter().chain(&self.immediates).chain(&self.running).find(|t| t.id == id)
    }

    fn find_mut(&mut self, id: u64) -> Option<&mut Timer> {
        self.list.iter_mut().chain(self.immediates.iter_mut()).chain(self.running.iter_mut()).find(|t| t.id == id)
    }

    fn keeps_alive(&self) -> bool {
        self.list.iter().chain(&self.immediates).chain(&self.running).any(|t| t.refed) || !self.atomic_woken.is_empty() || !self.poll.is_empty() || self.handles > 0
    }

    /// (0027) The clock's origin, from its first reading.
    fn note_origin(&mut self) {
        if self.origin.is_none() {
            self.origin = self.clock;
        }
    }

    /// (0027) A timer is gone (fired, or cleared): what its object shows.
    fn retire(&mut self, t: &Timer, cleared: bool) {
        if self.gone.iter().any(|g| g.id == t.id) {
            return;
        }
        self.gone.push(GoneTimer {
            id: t.id,
            kind: t.kind,
            delay: t.delay,
            interval: t.kind == Kind::Interval,
            start: t.start,
            f: t.f.clone(),
            args: t.args.clone(),
            async_id: t.async_id,
            trigger: t.trigger,
            refed: t.refed,
            cleared,
            obj: t.obj.clone(),
        });
        // Only the newest are kept (an object shows a fallback after).
        if self.gone.len() > 256 {
            self.gone.remove(0);
        }
    }

    pub(crate) fn find_gone(&self, id: u64) -> Option<&GoneTimer> {
        self.gone.iter().find(|g| g.id == id)
    }

    /// (0027) Whether a pending interval is what keeps the run going.
    pub(crate) fn interval_pending(&self) -> bool {
        self.list.iter().any(|t| t.refed && t.kind == Kind::Interval)
    }

    /// (0027) Mark that a timer's primitive was asked for.
    pub(crate) fn mark_primitive(&mut self, id: u64) {
        if let Some(t) = self.find_mut(id) {
            t.primitive = true;
        }
        if !self.primitives.contains(&id) {
            self.primitives.push(id);
        }
    }


}

/// The timer functions (globals).
pub(crate) const FUNCTIONS: [&str; 22] = ["setTimeout", "setInterval", "setImmediate", "clearTimeout", "clearInterval", "clearImmediate", "__idle", "__nextTick", "__pending", "__exit", "__loopStarted", "__native", "__digest", "__sourceLine", "__bytesOf", "__textOf", "__loadModule", "__lazyGlobal", "__crypto", "__poll", "__handles", "__promiseState"];

/// Where a `Task::Clock` is.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum Clock {
    /// A timer waits for the clock to be read, to be armed.
    Arm { timer: Box<Timer>, waiting: bool, refresh: bool },
    /// The run waits until `until`.
    Wait { until: f64, waiting: bool },
    /// `__now()` read for a caller (`Intl.DateTimeFormat#format()`): then
    /// `then` is called with the time (`this` and its other arguments).
    Read { then: Box<Pending>, waiting: bool, called: bool },
    /// (0027) `__random()` read for a caller (`crypto`): then `then` is
    /// called with it (the VM's own sequence without the hook).
    Random { then: Box<Pending>, waiting: bool, called: bool },
    /// (0033) `Atomics.wait` blocking the run `ms` (durably: a sleep), then
    /// `"timed-out"` pushed; an infinite one blocks for ever, as node's main
    /// thread does (a sleep of node's longest timer at a time).
    Block { ms: f64, until: Option<f64>, waiting: bool },
    /// (0033) An `Atomics.waitAsync` with a deadline: the clock read, then
    /// it waits; `then` (its result object) pushed.
    ArmWait { wait: Box<AtomicWait>, then: Value, waiting: bool },
}

impl Clock {
    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        match self {
            Clock::Arm { timer, .. } => {
                out.push(timer.f.clone());
                out.extend(timer.args.iter().cloned());
                out.push(timer.obj.clone());
            }
            Clock::Wait { .. } | Clock::Block { .. } => {}
            Clock::Read { then, .. } | Clock::Random { then, .. } => then.collect(out),
            Clock::ArmWait { wait, then, .. } => out.extend([wait.buffer.clone(), wait.promise.clone(), then.clone()]),
        }
    }

    pub(crate) fn step(&mut self, vm: &mut Vm, input: Option<Value>) -> Result<Step> {
        match self {
            Clock::Arm { timer, waiting, refresh } => {
                if *waiting {
                    vm.timers.clock = Some(reading(input));
                } else if vm.timers.clock.is_none() {
                    if let Some(f) = vm.hook("__now") {
                        *waiting = true;
                        return Ok(Step::Call(Pending::new(f, Value::Undefined, Vec::new())));
                    }
                    vm.timers.clock = Some(vm.timers.virt);
                }
                vm.timers.note_origin();
                let now = vm.timers.clock.unwrap_or_default();
                let mut t = (**timer).clone();
                t.at = now + t.delay;
                t.start = now - vm.timers.origin.unwrap_or(now);
                t.seq = vm.timers.next_seq();
                let (id, kind) = (t.id, t.kind);
                if *refresh {
                    vm.timers.list.retain(|x| x.id != id);
                }
                let obj = if matches!(t.obj, Value::Object(_)) { t.obj.clone() } else { timer_object(id, kind) };
                vm.timers.list.push(t);
                vm.timers.sync();
                Ok(Step::Done(vec![obj]))
            }
            Clock::Wait { until, waiting } => {
                if !*waiting {
                    if let Some(f) = vm.hook("__wait") {
                        *waiting = true;
                        vm.timers.in_wait = true;
                        return Ok(Step::Call(Pending::new(f, Value::Undefined, vec![number(*until)])));
                    }
                    vm.timers.virt = vm.timers.virt.max(*until);
                    vm.timers.clock = Some(vm.timers.virt);
                    return Ok(Step::Done(Vec::new()));
                }
                // It woke at the time it says (at least `until`).
                vm.timers.in_wait = false;
                let t = reading(input);
                vm.timers.clock = Some(if t >= *until { t } else { *until });
                Ok(Step::Done(Vec::new()))
            }
            Clock::Block { ms, until, waiting } => {
                if until.is_none() {
                    // The clock first (when the wait began).
                    let now = if *waiting {
                        *waiting = false;
                        reading(input.clone())
                    } else if let Some(c) = vm.timers.clock {
                        c
                    } else if let Some(f) = vm.hook("__now") {
                        *waiting = true;
                        return Ok(Step::Call(Pending::new(f, Value::Undefined, Vec::new())));
                    } else {
                        vm.timers.virt
                    };
                    vm.timers.clock = Some(now);
                    vm.timers.note_origin();
                    *until = Some(now + ms.min(TIMEOUT_MAX));
                } else if *waiting {
                    // It woke.
                    *waiting = false;
                    vm.timers.in_wait = false;
                    let u = until.unwrap_or_default();
                    let t = reading(input);
                    let now = if t >= u { t } else { u };
                    vm.timers.clock = Some(now);
                    if ms.is_finite() {
                        return Ok(Step::Done(vec![Value::String(Arc::from("timed-out"))]));
                    }
                    *until = Some(now + TIMEOUT_MAX);
                }
                let u = until.unwrap_or_default();
                if let Some(f) = vm.hook("__wait") {
                    *waiting = true;
                    vm.timers.in_wait = true;
                    return Ok(Step::Call(Pending::new(f, Value::Undefined, vec![number(u)])));
                }
                if !ms.is_finite() {
                    // No clock to wait on: no one can wake it.
                    return Err(ZapcodeError::RuntimeError("Atomics.wait: blocked for ever (no other thread can notify it)".to_string()));
                }
                vm.timers.virt = vm.timers.virt.max(u);
                vm.timers.clock = Some(vm.timers.virt);
                Ok(Step::Done(vec![Value::String(Arc::from("timed-out"))]))
            }
            Clock::ArmWait { wait, then, waiting } => {
                let now = if *waiting {
                    reading(input)
                } else if let Some(c) = vm.timers.clock {
                    c
                } else if let Some(f) = vm.hook("__now") {
                    *waiting = true;
                    return Ok(Step::Call(Pending::new(f, Value::Undefined, Vec::new())));
                } else {
                    vm.timers.virt
                };
                vm.timers.clock = Some(now);
                vm.timers.note_origin();
                let mut w = (**wait).clone();
                w.at = Some(now + w.delay);
                w.seq = vm.timers.next_seq();
                vm.timers.atomic_waits.push(w);
                Ok(Step::Done(vec![then.clone()]))
            }
            Clock::Random { then, waiting, called } => {
                if *called {
                    return Ok(Step::Done(vec![input.unwrap_or_default()]));
                }
                let r = if *waiting {
                    reading(input)
                } else if let Some(f) = vm.hook("__random") {
                    *waiting = true;
                    return Ok(Step::Call(Pending::new(f, Value::Undefined, Vec::new())));
                } else {
                    vm.timers.drawn as f64
                };
                let mut call = (**then).clone();
                call.push_arg(Value::Float(r));
                *called = true;
                Ok(Step::Call(call))
            }
            Clock::Read { then, waiting, called } => {
                if *called {
                    return Ok(Step::Done(vec![input.unwrap_or_default()]));
                }
                let t = if *waiting {
                    reading(input)
                } else if let Some(c) = vm.timers.clock {
                    c
                } else if let Some(f) = vm.hook("__now") {
                    *waiting = true;
                    return Ok(Step::Call(Pending::new(f, Value::Undefined, Vec::new())));
                } else {
                    vm.timers.virt
                };
                vm.timers.clock = Some(t);
                vm.timers.note_origin();
                let mut call = (**then).clone();
                call.push_arg(number(t));
                *called = true;
                Ok(Step::Call(call))
            }
        }
    }
}

/// A time as the clock gave it (a number, or text of one).
fn reading(v: Option<Value>) -> f64 {
    let n = v.unwrap_or_default().to_number();
    if n.is_finite() {
        n
    } else {
        0.0
    }
}

fn number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        Value::Int(n as i64)
    } else {
        Value::Float(n)
    }
}

/// What `setTimeout` & co. give: a `Timeout` (or `Immediate`) object.
pub(crate) fn timer_object(id: u64, kind: Kind) -> Value {
    let o = ObjectRef::new(ObjectData::with_kind(IndexMap::new(), ObjectKind::Ext(Box::new(Ext::Timer { id, kind }))));
    // (0028) Its fields, in node's order (`sync` gives them their values).
    let fields: &[&str] = if kind == Kind::Immediate {
        &["_idleNext", "_idlePrev", "_onImmediate", "_argv", "_destroyed"]
    } else {
        &["_idleTimeout", "_idlePrev", "_idleNext", "_idleStart", "_onTimeout", "_timerArgs", "_repeat", "_destroyed"]
    };
    for k in fields {
        put(&o, k, Value::Null);
    }
    Value::Object(o)
}

/// The timer `v` names: a `Timeout` object, or its number.
fn id_of(v: &Value) -> Option<u64> {
    match v {
        Value::Object(o) => match o.borrow().ext() {
            Some(Ext::Timer { id, .. }) => Some(*id),
            _ => None,
        },
        Value::Int(n) if *n > 0 => Some(*n as u64),
        Value::Float(f) if *f > 0.0 && f.fract() == 0.0 => Some(*f as u64),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// node's `ERR_INVALID_ARG_TYPE` for a callback that is no function.
fn not_a_function(v: &Value) -> ZapcodeError {
    let received = match v {
        Value::Undefined => "undefined".to_string(),
        Value::Null => "null".to_string(),
        Value::String(s) => {
            let s = crate::utf16::display(s);
            let shown: String = if s.chars().count() > 25 { format!("{}...", s.chars().take(25).collect::<String>()) } else { s.to_string() };
            format!("type string ('{shown}')")
        }
        Value::Int(_) | Value::Float(_) => format!("type number ({})", v.to_js_string()),
        Value::Bool(b) => format!("type boolean ({b})"),
        Value::BigInt(b) => format!("type bigint ({b}n)"),
        Value::Symbol(_) => format!("type symbol ({})", v.to_js_string()),
        Value::Array(_) => "an instance of Array".to_string(),
        Value::Map(m) => format!("an instance of {}", if m.borrow().is_set { "Set" } else { "Map" }),
        _ => "an instance of Object".to_string(),
    };
    ZapcodeError::TypeError(format!("The \"callback\" argument must be of type function. Received {received}"))
}

impl Timers {
    fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }
}

impl Vm {
    /// A function the script defines (`__now`, `__wait`), if it does.
    pub(crate) fn hook(&self, name: &str) -> Option<Value> {
        let slot = self.program.local_names.iter().position(|n| n == name);
        let v = match (slot, self.frames.first()) {
            (Some(i), Some(top)) => Some(top.local(i)),
            _ => self.globals.get(name).cloned(),
        };
        v.filter(|f| matches!(f, Value::Function(_)) || (is_callable(f) && !super::is_builtin_global(f)))
    }

    /// `setTimeout(f, delay, ...args)` and the rest: what it gives (pushed
    /// by the caller), or `None` when a task started (to read the clock)
    /// pushes it.
    pub(crate) fn timer_call(&mut self, name: &str, args: Vec<Value>) -> Result<Option<Value>> {
        let mut args = args.into_iter();
        match name {
            "setTimeout" | "setInterval" | "setImmediate" => {
                let f = args.next().unwrap_or_default();
                if !is_callable(&f) {
                    return Err(not_a_function(&f));
                }
                let kind = match name {
                    "setTimeout" => Kind::Timeout,
                    "setInterval" => Kind::Interval,
                    _ => Kind::Immediate,
                };
                let delay = if kind == Kind::Immediate {
                    0.0
                } else {
                    let d = args.next().unwrap_or_default().to_number();
                    if d >= 1.0 && d <= TIMEOUT_MAX {
                        d
                    } else {
                        1.0
                    }
                };
                self.tracker.track_allocations(&self.limits, 2)?;
                // (0027) Its number is node's `asyncId` (a main module's
                // first timer has 2), what `+t` gives.
                self.timers.next_id = self.timers.next_id.max(1) + 1;
                let id = self.timers.next_id;
                let async_id = id;
                let trigger = self.timers.running_async;
                let obj = timer_object(id, kind);
                // (0029) node's symbols, its own properties as node's are.
                if let Value::Object(o) = &obj {
                    let mut d = o.borrow_mut();
                    d.set_symbol(node_symbol("refed"), Value::Bool(true));
                    if kind != Kind::Immediate {
                        d.set_symbol(node_symbol("kHasPrimitive"), Value::Bool(false));
                    }
                    d.set_symbol(node_symbol("asyncId"), Value::Int(async_id as i64));
                    d.set_symbol(node_symbol("triggerId"), Value::Int(trigger as i64));
                    d.set_symbol(node_symbol("kAsyncContextFrame"), Value::Undefined);
                }
                let timer = Timer { id, kind, at: 0.0, seq: 0, f, args: args.collect(), delay, refed: true, start: 0.0, async_id, trigger, primitive: false, obj: obj.clone() };
                if kind == Kind::Immediate {
                    self.timers.immediates.push_back(timer);
                    self.timers.sync();
                    return Ok(Some(obj));
                }
                self.drive_task(Task::Clock(Box::new(Clock::Arm { timer: Box::new(timer), waiting: false, refresh: false })), None)?;
                Ok(None)
            }
            "clearTimeout" | "clearInterval" => {
                if let Some(id) = args.next().as_ref().and_then(id_of) {
                    self.clear_timer(id);
                }
                Ok(Some(Value::Undefined))
            }
            "clearImmediate" => {
                if let Some(id) = args.next().as_ref().and_then(id_of) {
                    self.clear_timer(id);
                }
                Ok(Some(Value::Undefined))
            }
            // (0030) `process.nextTick(f, ...args)`'s queue (each tick an
            // `asyncId`, as node's).
            "__nextTick" => {
                let f = args.next().unwrap_or_default();
                if !is_callable(&f) {
                    return Err(not_a_function(&f));
                }
                self.tracker.track_allocation(&self.limits)?;
                self.timers.next_id = self.timers.next_id.max(1) + 1;
                self.timers.ticks.push_back((f, args.collect()));
                Ok(Some(Value::Undefined))
            }
            // (0033) A callback of node's poll phase (see `Timers::poll`).
            "__poll" => {
                let f = args.next().unwrap_or_default();
                if !is_callable(&f) {
                    return Err(not_a_function(&f));
                }
                self.tracker.track_allocation(&self.limits)?;
                self.timers.poll.push_back((f, args.collect()));
                Ok(Some(Value::Undefined))
            }
            // (0033) `__handles(n)`: `n` more (or fewer) handles keep the run going.
            "__handles" => {
                let n = args.next().unwrap_or_default().to_number();
                if n.is_finite() {
                    self.timers.handles = (self.timers.handles + n as i64).max(0);
                }
                Ok(Some(Value::Int(self.timers.handles)))
            }
            // (0033) A promise's state (`"pending"`, `"fulfilled"`, `"rejected"`).
            "__promiseState" => Ok(Some(match super::builtins::promise_state(&args.next().unwrap_or_default()) {
                Some(super::builtins::PromiseState::Pending) => Value::String(Arc::from("pending")),
                Some(super::builtins::PromiseState::Resolved(_)) => Value::String(Arc::from("fulfilled")),
                Some(super::builtins::PromiseState::Rejected(..)) => Value::String(Arc::from("rejected")),
                None => Value::Undefined,
            })),
            // (0030) Whether a timer (`ref()`ed) keeps the run going.
            "__pending" => Ok(Some(Value::Bool(self.timers.keeps_alive()))),
            "__loopStarted" => Ok(Some(Value::Bool(self.timers.loop_started))),
            // (0030) A host's stand-in for a built-in: `String(f)` writes it
            // as native code (`__native(f)` by its name, `__native(f, n)` as
            // `n`; a class keeps being one, `__native(C, "function")` is a
            // native function as V8's `Date`). It gives `f`.
            "__native" => {
                let f = args.next().unwrap_or_default();
                let mode = args.next();
                match &f {
                    Value::Function(c) => {
                        let name = match &mode {
                            Some(Value::String(n)) => n.clone(),
                            _ => match c.borrow().name.clone() {
                                Some(n) => n,
                                None => Arc::from(self.program.functions[c.func_id().0].name.clone().unwrap_or_default().as_str()),
                            },
                        };
                        c.borrow_mut().native = Some(name);
                    }
                    Value::Object(o) => {
                        let function = matches!(&mode, Some(Value::String(m)) if m.as_ref() == "function");
                        if let Some(cd) = o.borrow_mut().class_mut() {
                            cd.span = if function { (0, 0) } else { (1, 0) };
                        }
                    }
                    _ => {}
                }
                Ok(Some(f))
            }
            // (0031) `__digest(alg, bytes)`: the hash (`md5`, `sha1`,
            // `sha224`, `sha256`, `sha384`, `sha512`, `sha512_224`,
            // `sha512_256`) of a typed array's bytes, a `Uint8Array` (a
            // host's node `crypto.createHash`).
            "__digest" => {
                let alg = args.next().unwrap_or_default().to_js_string();
                let data = args.next().unwrap_or_default();
                let bytes = super::binary::view_bytes(&data).or_else(|| super::binary::buffer_bytes(&data)).ok_or_else(|| ZapcodeError::TypeError("__digest: the data is no typed array".to_string()))?;
                self.tracker.check_time(&self.limits)?;
                let out = super::webapi::hash(&alg, &bytes).ok_or_else(|| ZapcodeError::TypeError(format!("__digest: no hash {alg}")))?;
                self.tracker.track_allocations(&self.limits, out.len() / 8 + 2)?;
                let n = out.len();
                Ok(Some(super::binary::view("Uint8Array", super::binary::buffer(out), 0, n)))
            }
            // (0031) `__bytesOf(s, enc)`: a string's bytes (a `Uint8Array`) in
            // one of node's encodings (`utf8`, `latin1`, `ascii`, `utf16le`,
            // `hex`, `base64`, `base64url`), as node's `Buffer.from` makes
            // them; `__textOf(bytes, enc, start, end)` the string of bytes.
            "__bytesOf" => {
                let s = args.next().unwrap_or_default().to_js_string();
                let enc = args.next().unwrap_or_default().to_js_string();
                self.tracker.check_alloc_request(s.len().saturating_mul(2), &self.limits)?;
                let bytes = super::binary::bytes_of(&s, &enc).ok_or_else(|| ZapcodeError::TypeError(format!("__bytesOf: no encoding {enc}")))?;
                let n = bytes.len();
                Ok(Some(super::binary::view("Uint8Array", super::binary::buffer(bytes), 0, n)))
            }
            "__textOf" => {
                let v = args.next().unwrap_or_default();
                let enc = args.next().unwrap_or_default().to_js_string();
                let bytes = super::binary::view_bytes(&v).or_else(|| super::binary::buffer_bytes(&v)).ok_or_else(|| ZapcodeError::TypeError("__textOf: no typed array".to_string()))?;
                let at = |x: Option<Value>, d: usize| match x {
                    Some(Value::Undefined) | None => d,
                    Some(x) => (x.to_number().max(0.0) as usize).min(bytes.len()),
                };
                let (a, b) = (at(args.next(), 0), at(args.next(), bytes.len()));
                let part = bytes.get(a..b.max(a)).unwrap_or(&[]);
                self.tracker.check_alloc_request(part.len().saturating_mul(4), &self.limits)?;
                let t = super::binary::text_of(part, &enc).ok_or_else(|| ZapcodeError::TypeError(format!("__textOf: no encoding {enc}")))?;
                Ok(Some(Value::String(Arc::from(t.as_str()))))
            }
            // (0031) `__sourceLine(n)`: line `n` of the script's own code
            // (see `CompiledProgram::origin`; `undefined` past it): what
            // node's `assert.ok` shows of its call.
            "__sourceLine" => {
                let n = args.next().unwrap_or_default().to_number();
                let Some((_, first, last)) = self.program.origin.clone() else { return Ok(Some(Value::Undefined)) };
                if !(n >= 1.0 && n.fract() == 0.0) {
                    return Ok(Some(Value::Undefined));
                }
                let line = first as u64 + n as u64 - 1;
                if line > last as u64 {
                    return Ok(Some(Value::Undefined));
                }
                let text = self.program.source.split('\n').nth(line as usize - 1).map(|l| l.to_string());
                Ok(Some(match text {
                    Some(t) => {
                        self.tracker.track_allocations(&self.limits, t.len() / 8 + 1)?;
                        Value::String(Arc::from(t.as_str()))
                    }
                    None => Value::Undefined,
                }))
            }
            // (0033) `__lazyGlobal(name, get)`: a global made when first
            // used (a host's, whose code is loaded then): the global
            // object's accessor until then (`get` defines it, as a data
            // property, and gives it), read as a plain name too, a data
            // property for what reflects it, assigning it its value.
            "__lazyGlobal" => {
                let name = args.next().unwrap_or_default().to_js_string();
                let get = args.next().unwrap_or_default();
                if let Some(Value::Object(g)) = self.globals.get("globalThis").cloned() {
                    let k: Arc<str> = Arc::from(name.as_str());
                    let mut d = g.borrow_mut();
                    d.define_accessor(k.clone(), get, false);
                    d.define_accessor(k.clone(), Value::BuiltinMethod { object_name: Arc::from(super::LAZY_SET), method_name: k.clone() }, true);
                    d.hide(k);
                }
                Ok(Some(Value::Undefined))
            }
            // (0033) node's crypto's primitives (see `crypto`).
            "__crypto" => {
                let rest: Vec<Value> = args.collect();
                Ok(Some(self.crypto_call(&rest)?))
            }
            // (0032) A host's module (see `hostmod`).
            "__loadModule" => {
                let name = args.next().unwrap_or_default().to_js_string();
                Ok(Some(self.load_host_module(&name)?))
            }
            // (0030) `process.exit(code)`: the run ends here.
            "__exit" => {
                let code = args.next().unwrap_or_default().to_number();
                Err(ZapcodeError::Exit(if code.is_finite() { code as i64 } else { 0 }))
            }
            // The host's: a promise fulfilled once nothing is left to run
            // (no microtask, no timer): a program's result is made after it.
            _ => {
                let p = self.new_pending()?;
                self.timers.waiters.push(p.clone());
                Ok(Some(p))
            }
        }
    }

    /// A `Timeout`'s (or `Immediate`'s) methods: what one gives (`Ok(None)`:
    /// a task pushes it; `Err` of a method it has not).
    pub(crate) fn timer_method(&mut self, this: &Value, id: u64, kind: Kind, method: &str) -> Result<Option<Value>> {
        Ok(Some(match method {
            "ref" | "unref" => {
                if let Some(t) = self.timers.find_mut(id) {
                    t.refed = method == "ref";
                }
                // (0027) One gone keeps what it says.
                if let Some(g) = self.timers.gone.iter_mut().find(|g| g.id == id) {
                    g.refed = method == "ref";
                }
                if let Value::Object(o) = this {
                    o.borrow_mut().set_symbol(node_symbol("refed"), Value::Bool(method == "ref"));
                }
                this.clone()
            }
            "hasRef" => Value::Bool(match self.timers.find(id) {
                Some(t) => t.refed,
                None => self.timers.find_gone(id).is_none_or(|g| g.refed),
            }),
            "close" => {
                self.clear_timer(id);
                this.clone()
            }
            // (0036) `[Symbol.dispose]()` (node's `Symbol.for('nodejs.dispose')`): cleared.
            "@@dispose" => {
                self.clear_timer(id);
                Value::Undefined
            }
            "refresh" if kind != Kind::Immediate => {
                let Some(t) = self.timers.list.iter().find(|t| t.id == id).cloned() else { return Ok(Some(this.clone())) };
                // What it gives (the timer) the task pushes.
                self.drive_task(Task::Clock(Box::new(Clock::Arm { timer: Box::new(t), waiting: false, refresh: true })), None)?;
                return Ok(None);
            }
            "@@toPrimitive" => {
                self.timers.mark_primitive(id);
                if let Value::Object(o) = this {
                    o.borrow_mut().set_symbol(node_symbol("kHasPrimitive"), Value::Bool(true));
                }
                Value::Int(id as i64)
            }
            _ => return Err(ZapcodeError::TypeError(format!("timer.{method} is not a function"))),
        }))
    }

    /// (0033) `Atomics.wait`, `waitAsync` and `notify`: the run's own
    /// waiters (no other thread can wake one). A `wait` that would block
    /// blocks the run until its timeout (a durable sleep), for ever without
    /// one (as node's main thread); a `waitAsync`'s promise is fulfilled by
    /// a `notify` (`"ok"`) or at its deadline (`"timed-out"`) if the run is
    /// still going then.
    pub(crate) fn atomics_wait(&mut self, method: &str, args: &[Value]) -> Result<Option<Value>> {
        let r = super::binary::atomics(method, args)?;
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        let (buffer, index) = match super::binary::view_of(&arg(0)) {
            Some((kind, b, off, _)) => (b, off + (arg(1).to_number().max(0.0) as usize) * super::binary::elem_size(&kind)),
            None => (Value::Undefined, 0),
        };
        let same = |a: &Value, b: &Value| matches!((a, b), (Value::Object(x), Value::Object(y)) if x.ptr_eq(y));
        if method == "notify" {
            let c = arg(2);
            let count = if matches!(c, Value::Undefined) {
                f64::INFINITY
            } else {
                let n = c.to_number();
                if n.is_nan() { 0.0 } else { n.trunc().max(0.0) }
            };
            let mut woken = 0usize;
            let mut i = 0;
            while i < self.timers.atomic_waits.len() && (woken as f64) < count {
                let w = &self.timers.atomic_waits[i];
                if w.index == index && same(&w.buffer, &buffer) {
                    let w = self.timers.atomic_waits.remove(i);
                    self.timers.atomic_woken.push_back(w.promise);
                    woken += 1;
                } else {
                    i += 1;
                }
            }
            return Ok(Some(Value::Int(woken as i64)));
        }
        let t = match arg(3) {
            Value::Undefined => f64::INFINITY,
            v => {
                let n = v.to_number();
                if n.is_nan() { f64::INFINITY } else { n.max(0.0) }
            }
        };
        let blocks = matches!(&r, Value::String(s) if s.as_ref() == "timed-out") || matches!(&r, Value::Object(o) if matches!(o.borrow().get("value"), Some(Value::String(s)) if s.as_ref() == "timed-out"));
        if !blocks || t == 0.0 {
            return Ok(Some(r));
        }
        if method == "wait" {
            self.drive_task(Task::Clock(Box::new(Clock::Block { ms: t, until: None, waiting: false })), None)?;
            return Ok(None);
        }
        let p = self.new_pending()?;
        let mut m = IndexMap::new();
        m.insert(Arc::from("async"), Value::Bool(true));
        m.insert(Arc::from("value"), p.clone());
        let result = Value::object(m);
        let wait = AtomicWait { buffer, index, promise: p, delay: t, at: None, seq: 0 };
        if t.is_finite() {
            self.drive_task(Task::Clock(Box::new(Clock::ArmWait { wait: Box::new(wait), then: result, waiting: false })), None)?;
            return Ok(None);
        }
        self.timers.atomic_waits.push(wait);
        Ok(Some(result))
    }

    /// `f(…args, now)` with the clock read first (a task: `f`'s result is
    /// pushed).
    pub(crate) fn with_clock(&mut self, then: Pending) -> Result<()> {
        self.drive_task(Task::Clock(Box::new(Clock::Read { then: Box::new(then), waiting: false, called: false })), None)
    }

    /// (0027) `f(…args, r)` with the script's randomness read first.
    pub(crate) fn with_random(&mut self, then: Pending) -> Result<()> {
        self.drive_task(Task::Clock(Box::new(Clock::Random { then: Box::new(then), waiting: false, called: false })), None)
    }

    /// The top level waits or has ended and no microtask is left: the next
    /// timer, immediate or wait (`Some(None)`: go on), the end of the run
    /// (`Some(Some(…))`), or nothing to do with timers (`None`).
    pub(crate) fn timer_turn(&mut self) -> Option<Option<Result<super::VmState>>> {
        self.timers.running_async = 0;
        // (0028) The callback that ran is done: its timer's fields say so.
        let ran = std::mem::take(&mut self.timers.ran);
        if let Value::Object(o) = &ran {
            let id = match o.borrow().ext() {
                Some(Ext::Timer { id, .. }) => Some(*id),
                _ => None,
            };
            if let Some(id) = id {
                if self.timers.find(id).is_none() {
                    put(o, "_destroyed", Value::Bool(true));
                }
            }
            self.timers.sync();
        }
        // As node: a rejection nothing handled by the time the microtasks
        // ran ends the run, timers or not. (0031) Before the waiters of
        // `__idle()` are woken: it ends the run there, as node's.
        if let Some(p) = self.unhandled.first().cloned() {
            // (0031) The host's `__fatal` first.
            match self.fatal_hook(&ZapcodeError::RuntimeError(String::new()), Some(p.clone())) {
                Ok(true) => return Some(None),
                Ok(false) => {}
                Err(e) => return Some(Some(Err(e))),
            }
            self.failed_unhandled = true;
            return Some(Some(Err(self.rejection(&p))));
        }
        if !self.timers.keeps_alive() {
            if self.timers.waiters.is_empty() {
                return None;
            }
            for p in std::mem::take(&mut self.timers.waiters) {
                if let Err(e) = self.resolve_promise(&p, Value::Undefined) {
                    return Some(Some(Err(e)));
                }
            }
            return Some(None);
        }
        if let Some(t) = self.timers.running.pop_front() {
            return self.fire(t);
        }
        // (0033) A waiter `Atomics.notify` woke.
        if let Some(p) = self.timers.atomic_woken.pop_front() {
            return match self.resolve_promise(&p, Value::String(Arc::from("ok"))) {
                Ok(()) => Some(None),
                Err(e) => Some(Some(Err(e))),
            };
        }
        let now = self.timers.clock.or_else(|| self.hook("__now").is_none().then_some(self.timers.virt));
        let earliest = self.timers.list.iter().enumerate().min_by(|(_, a), (_, b)| a.at.total_cmp(&b.at).then(a.seq.cmp(&b.seq))).map(|(i, t)| (i, t.at));
        // (0033) An `Atomics.waitAsync` at its deadline (before a timer due no earlier).
        let wait_due = self.timers.atomic_waits.iter().enumerate().filter_map(|(i, w)| w.at.map(|a| (i, a, w.seq))).min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.cmp(&b.2)));
        if let (Some(now), Some((i, at, _))) = (now, wait_due) {
            if at <= now && earliest.is_none_or(|(_, t)| at <= t) {
                let w = self.timers.atomic_waits.remove(i);
                return match self.resolve_promise(&w.promise, Value::String(Arc::from("timed-out"))) {
                    Ok(()) => Some(None),
                    Err(e) => Some(Some(Err(e))),
                };
            }
        }
        if let (Some(now), Some((i, at))) = (now, earliest) {
            if at <= now {
                let mut t = self.timers.list.remove(i);
                if t.kind == Kind::Interval {
                    let mut again = t.clone();
                    again.at = now + t.delay;
                    again.start = now - self.timers.origin.unwrap_or(now);
                    again.seq = self.timers.next_seq();
                    self.timers.list.push(again);
                }
                t.args.shrink_to_fit();
                return self.fire(t);
            }
        }
        // (0033) node's poll phase: what arrived (after the due timers, a
        // timer due within the millisecond among them, as node's).
        if !self.timers.poll.is_empty() {
            if let (Some(now), Some((_, at))) = (now, earliest) {
                if at <= now + 1.0 {
                    self.timers.clock = Some(now.max(at));
                    if self.hook("__now").is_none() {
                        self.timers.virt = self.timers.virt.max(at);
                    }
                    return Some(None);
                }
            }
        }
        if let Some((f, args)) = self.timers.poll.pop_front() {
            self.timers.ticking = true;
            self.timers.loop_started = true;
            return match self.drive_task(Task::call(Pending::new(f, Value::Undefined, args), Vec::new()), None) {
                Ok(()) => Some(None),
                Err(e) => match self.try_handle_error(&e, self.idle_floor()) {
                    Ok(true) => Some(None),
                    Ok(false) => match self.fatal_hook(&e, None) {
                        Ok(true) => Some(None),
                        Ok(false) => Some(Some(Err(e))),
                        Err(e) => Some(Some(Err(e))),
                    },
                    Err(e) => Some(Some(Err(e))),
                },
            };
        }
        if !self.timers.immediates.is_empty() {
            self.timers.running = std::mem::take(&mut self.timers.immediates);
            let t = self.timers.running.pop_front().expect("an immediate");
            return self.fire(t);
        }
        // (0033) No timer: an `Atomics.waitAsync`'s deadline, or for ever
        // (a host's handle keeps the run going).
        let at = match (earliest, wait_due) {
            (Some((_, t)), Some((_, w, _))) => t.min(w),
            (Some((_, t)), None) => t,
            (None, Some((_, w, _))) => w,
            (None, None) if self.timers.handles > 0 => now.unwrap_or(self.timers.virt) + TIMEOUT_MAX,
            (None, None) => return None,
        };
        // Due within the millisecond node's timers take at least: no wait.
        if let Some(now) = now {
            if at <= now + 1.0 {
                self.timers.clock = Some(now.max(at));
                if self.hook("__now").is_none() {
                    self.timers.virt = self.timers.virt.max(at);
                }
                return Some(None);
            }
        }
        match self.drive_task(Task::Clock(Box::new(Clock::Wait { until: at, waiting: false })), None) {
            Ok(()) => Some(None),
            Err(e) => Some(Some(Err(e))),
        }
    }

    /// (0027) A timer cleared: gone, its object showing it so.
    fn clear_timer(&mut self, id: u64) {
        let gone: Vec<Timer> = self.timers.list.iter().chain(&self.timers.immediates).chain(&self.timers.running).filter(|t| t.id == id).cloned().collect();
        for t in &gone {
            self.timers.retire(t, true);
        }
        self.timers.list.retain(|t| t.id != id);
        self.timers.immediates.retain(|t| t.id != id);
        self.timers.running.retain(|t| t.id != id);
        for t in &gone {
            if let Value::Object(o) = &t.obj {
                if t.kind == Kind::Immediate {
                    put(o, "_onImmediate", Value::Null);
                } else {
                    put(o, "_idleTimeout", Value::Int(-1));
                    put(o, "_onTimeout", Value::Null);
                }
                put(o, "_idlePrev", Value::Null);
                put(o, "_idleNext", Value::Null);
                put(o, "_destroyed", Value::Bool(true));
            }
        }
        self.timers.sync();
    }

    /// Run a timer's callback (`this` its timer object, as in node).
    fn fire(&mut self, t: Timer) -> Option<Option<Result<super::VmState>>> {
        // (0027) A timeout or immediate is gone once it fires (an interval is armed again).
        if t.kind != Kind::Interval {
            self.timers.retire(&t, false);
        }
        self.timers.running_async = t.async_id;
        let this = if matches!(t.obj, Value::Object(_)) { t.obj.clone() } else { timer_object(t.id, t.kind) };
        // (0028) Out of its list while its callback runs (an interval is
        // linked again after it), an immediate destroyed before it, as node.
        if let Value::Object(o) = &this {
            if t.kind == Kind::Immediate {
                put(o, "_destroyed", Value::Bool(true));
            } else {
                put(o, "_idlePrev", Value::Null);
                put(o, "_idleNext", Value::Null);
            }
        }
        self.timers.sync_except(t.id);
        self.timers.ran = this.clone();
        // (0030) After a callback, its ticks run before the microtasks.
        self.timers.ticking = true;
        self.timers.loop_started = true;
        let depth = self.frames.len();
        let has_args = !t.args.is_empty();
        let r = self.drive_task(Task::call(Pending::new(t.f, this, t.args), Vec::new()), None);
        // (0028) Its frame is the timer's `_onTimeout` (`_onImmediate`), as node calls it.
        if let Some(f) = self.frames.get_mut(depth) {
            f.timer = if t.kind == Kind::Immediate { 2 } else { 1 };
            f.node_below = if t.kind == Kind::Immediate { 3 } else { 1 } + u8::from(has_args);
        }
        match r {
            Ok(()) => Some(None),
            Err(e) => match self.try_handle_error(&e, self.idle_floor()) {
                Ok(true) => Some(None),
                Ok(false) => match self.fatal_hook(&e, None) {
                    Ok(true) => Some(None),
                    Ok(false) => Some(Some(Err(e))),
                    Err(e) => Some(Some(Err(e))),
                },
                Err(e) => Some(Some(Err(e))),
            },
        }
    }
}

/// (0028) Set an own field of a timer's (or list's) object.
/// (0029) One of node's own symbols (`Symbol(refed)`): the same in every
/// run and snapshot, registered nowhere.
pub(crate) fn node_symbol(name: &str) -> Arc<str> {
    Arc::from(format!("\u{1}node\u{1}{name}").as_str())
}

fn put(o: &ObjectRef, key: &str, v: Value) {
    o.borrow_mut().insert(Arc::from(key), v);
}

/// (0028) `TimersList`, as what a list's `constructor` names.
fn timers_list(delay: f64, id: i64) -> Value {
    let ctor = super::builtins::builtin_object("TimersList");
    let mut proto = ObjectData::new(IndexMap::new(), None);
    proto.insert(Arc::from("constructor"), ctor);
    proto.hide(Arc::from("constructor"));
    let mut d = ObjectData::new(IndexMap::new(), None);
    d.proto = Some(Value::Object(ObjectRef::new(proto)));
    let o = ObjectRef::new(d);
    for (k, v) in [("_idleNext", Value::Null), ("_idlePrev", Value::Null), ("expiry", Value::Int(0)), ("id", Value::Int(id)), ("msecs", number(delay)), ("priorityQueuePosition", Value::Int(0))] {
        put(&o, k, v);
    }
    Value::Object(o)
}

impl Timers {
    /// (0028) The pending timers' objects' fields, as node's: each linked
    /// in the list of its duration (`_idleNext` toward the ones armed
    /// before it, as node's `append` links them), the lists ordered by when
    /// they expire.
    pub(crate) fn sync(&mut self) {
        self.sync_except(0);
    }

    pub(crate) fn sync_except(&mut self, firing: u64) {
        // Immediates.
        let imm: Vec<Timer> = self.running.iter().chain(&self.immediates).cloned().collect();
        for (i, t) in imm.iter().enumerate() {
            let Value::Object(o) = &t.obj else { continue };
            if t.id == firing {
                continue;
            }
            put(o, "_idleNext", imm.get(i + 1).map_or(Value::Null, |n| n.obj.clone()));
            put(o, "_idlePrev", if i == 0 { Value::Null } else { imm[i - 1].obj.clone() });
            put(o, "_onImmediate", t.f.clone());
            put(o, "_argv", if t.args.is_empty() { Value::Undefined } else { Value::array(t.args.clone()) });
            put(o, "_destroyed", Value::Bool(false));
        }
        // Timeouts and intervals, by duration.
        let mut live: Vec<Timer> = self.list.iter().filter(|t| t.id != firing).cloned().collect();
        live.sort_by_key(|t| t.seq);
        let mut delays: Vec<f64> = Vec::new();
        for t in &live {
            if !delays.contains(&t.delay) {
                delays.push(t.delay);
            }
        }
        self.lists.retain(|l| delays.contains(&l.delay));
        for d in &delays {
            if !self.lists.iter().any(|l| l.delay == *d) {
                let id = -9007199254740991 + self.lists_made;
                self.lists_made += 1;
                self.lists.push(TimerList { delay: *d, obj: timers_list(*d, id) });
            }
        }
        let origin = self.origin.unwrap_or(0.0);
        let mut expiries: Vec<(f64, usize)> = Vec::new();
        for (k, l) in self.lists.iter().enumerate() {
            let members: Vec<&Timer> = live.iter().filter(|t| t.delay == l.delay).collect();
            let Value::Object(lo) = &l.obj else { continue };
            // As node's `append`: the newest first after the list.
            let oldest = members.first().map_or(Value::Null, |t| t.obj.clone());
            let newest = members.last().map_or(Value::Null, |t| t.obj.clone());
            put(lo, "_idleNext", newest);
            put(lo, "_idlePrev", oldest);
            let expiry = members.iter().map(|t| t.at - origin).fold(f64::INFINITY, f64::min);
            put(lo, "expiry", number(expiry.floor()));
            expiries.push((expiry, k));
            for (i, t) in members.iter().enumerate() {
                let Value::Object(o) = &t.obj else { continue };
                put(o, "_idleTimeout", number(t.delay));
                put(o, "_idleNext", if i == 0 { l.obj.clone() } else { members[i - 1].obj.clone() });
                put(o, "_idlePrev", members.get(i + 1).map_or(l.obj.clone(), |n| n.obj.clone()));
                put(o, "_idleStart", number(t.start.floor()));
                put(o, "_onTimeout", t.f.clone());
                put(o, "_timerArgs", if t.args.is_empty() { Value::Undefined } else { Value::array(t.args.clone()) });
                put(o, "_repeat", if t.kind == Kind::Interval { number(t.delay) } else { Value::Null });
                put(o, "_destroyed", Value::Bool(false));
            }
        }
        expiries.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (pos, (_, k)) in expiries.iter().enumerate() {
            if let Value::Object(lo) = &self.lists[*k].obj {
                put(lo, "priorityQueuePosition", Value::Int(pos as i64 + 1));
            }
        }
    }
}
