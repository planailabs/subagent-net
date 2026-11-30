use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexMap;

use crate::compiler::instruction::{ClassSlot, Constant, Instruction, MethodKind, PropTag};
use crate::compiler::{Capture, CompiledProgram};
use crate::error::{Result, ZapcodeError};
use crate::sandbox::{
    ResourceLimits, ResourceTracker, MAX_NATIVE_CALL_DEPTH, MAX_STRING_BYTES, MAX_VALUE_DEPTH,
};
use crate::snapshot::ZapcodeSnapshot;
use crate::trace::{ExecutionTrace, SpanBuilder, TraceStatus};
use crate::value::{self, Accessor, ArrayRef, CellRef, ClassData, Closure, Collector, FunctionId, FunctionRef, GeneratorObject, IterKind, IterState, MapRef, ObjectData, ObjectKind, ObjectRef, SuspendedFrame, Value};

mod bigint;
mod ext;
mod builtins;
mod clone;
mod binary;
mod intl_vm;
mod objects;
mod web;
pub(crate) use binary::typed_items;
pub(crate) use ext::is_ext_constructor;
pub(crate) use web::params_text;
mod re;
mod show;
mod strings;
mod jobs;
mod tasks;
pub mod timers;
mod global;
mod proxy;
mod iterhelp;
mod webapi;
mod subclass;
mod reflect;
pub mod hostmod;
mod timsort;
mod crypto;
mod ffc;

pub(crate) use jobs::{AsyncRequest, Idle, Job, Reaction};
use tasks::{Pending, Task};

/// The result of VM execution.
#[derive(Debug)]
pub enum VmState {
    Complete(Value),
    Suspended {
        function_name: String,
        args: Vec<Value>,
        snapshot: ZapcodeSnapshot,
    },
}

/// Tracks where a method receiver originated so that mutations to `this`
/// inside the method can be written back to the source variable.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum ReceiverSource {
    /// The receiver was loaded from a global variable with the given name.
    Global(String),
    /// The receiver was loaded from a local variable at the given slot index
    /// in the frame at the given depth (index into `self.frames`).
    Local { frame_index: usize, slot: usize },
    /// The receiver was reached by stepping through a property (or index) of
    /// another source: `o.a.r()` makes `o.a` the receiver, and mutations to it
    /// belong in `o.a` — not, as they once did, on top of `o` itself.
    Property {
        base: Box<ReceiverSource>,
        key: String,
    },
}

/// (subnet patch) What a frame was called for: a constructor's frame (by
/// `new` or by `super(…)`) gives back its `this`; any other frame gives back
/// what it returns, whatever its `this`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Construct {
    #[default]
    No,
    New,
    Super,
}

/// A call frame in the VM stack.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct CallFrame {
    pub(crate) func_index: Option<usize>,
    pub(crate) ip: usize,
    pub(crate) locals: Vec<Value>,
    pub(crate) stack_base: usize,
    /// The `this` value for method/constructor calls.
    pub(crate) this_value: Option<Value>,
    /// Where the method receiver came from, so we can write back mutations.
    pub(crate) receiver_source: Option<ReceiverSource>,
    /// (subnet patch) The class whose constructor this frame runs: where
    /// `super(…)` looks for the parent.
    #[serde(default)]
    pub(crate) home_class: Option<Box<Value>>,
    /// (subnet patch) The locals closures captured, by slot: such a local
    /// lives in its cell (shared with the closures), not in `locals`.
    #[serde(default)]
    pub(crate) cells: Vec<Option<CellRef>>,
    /// (subnet patch) The running closure's captured variables.
    #[serde(default)]
    pub(crate) upvalues: Vec<CellRef>,
    /// (subnet patch) Whether this frame runs a constructor. A frame's `this`
    /// alone does not say: a method call has one too.
    #[serde(default)]
    pub(crate) construct: Construct,
    /// (subnet patch) The running method's home object (see
    /// `Closure::home`): where `super.x` looks, one step up its chain.
    #[serde(default)]
    pub(crate) home: Option<Value>,
    /// (subnet patch) The generator whose body this frame runs (its state
    /// while it runs: back in the registry when it yields). A generator's
    /// body runs as a frame of the loop, so it may make a tool call.
    #[serde(default)]
    pub(crate) generator: Option<Box<GeneratorObject>>,
    /// (subnet patch) An `async` function's promise, once it has waited at
    /// an `await` (its caller got it then): what its return or throw
    /// settles.
    #[serde(default)]
    pub(crate) async_promise: Option<Value>,
    /// (subnet patch) An `async` generator's frame: whoever made the request
    /// it runs (`async_promise`) has its promise already (the frame waited
    /// at an `await` since, or runs a request queued while it was busy).
    #[serde(default)]
    pub(crate) handed: bool,
    /// (0028) A timer's callback (1: a `Timeout`'s, 2: an `Immediate`'s):
    /// node calls it as the timer's `_onTimeout`/`_onImmediate`.
    #[serde(default)]
    pub(crate) timer: u8,
    /// (0030) node's own frames below a callback it calls (see `NODE_BELOW`).
    #[serde(default)]
    pub(crate) node_below: u8,
    /// (0031) What an arrow was called on (`o.m()`): V8's frame name says
    /// so (`Object.m`), though its `this` is its own.
    #[serde(default)]
    pub(crate) arrow_receiver: Option<Value>,
}

/// (0030) node's frames below the callbacks it calls, as its stacks show
/// them (by `CallFrame::node_below`): a timeout's (with arguments, without),
/// an immediate's, a tick's.
const NODE_BELOW: [&[&str]; 7] = [
    &["listOnTimeout (node:internal/timers:585:17)", "process.processTimers (node:internal/timers:521:7)"],
    &["listOnTimeout (node:internal/timers:587:11)", "process.processTimers (node:internal/timers:521:7)"],
    &["process.processImmediate (node:internal/timers:484:21)"],
    &["process.processImmediate (node:internal/timers:486:21)"],
    &["process.processTicksAndRejections (node:internal/process/task_queues:84:11)"],
    &["process.processTicksAndRejections (node:internal/process/task_queues:88:21)"],
    // (0031) A `queueMicrotask` callback's.
    &["node:internal/process/task_queues:149:7", "AsyncResource.runInAsyncScope (node:async_hooks:214:14)", "AsyncResource.runMicrotask (node:internal/process/task_queues:146:8)"],
];

impl CallFrame {
    fn new(func_index: Option<usize>, ip: usize, locals: Vec<Value>, stack_base: usize, this_value: Option<Value>) -> Self {
        CallFrame {
            func_index,
            ip,
            locals,
            stack_base,
            this_value,
            receiver_source: None,
            home_class: None,
            cells: Vec::new(),
            upvalues: Vec::new(),
            construct: Construct::No,
            home: None,
            generator: None,
            async_promise: None,
            handed: false,
            timer: 0,
            node_below: 0,
            arrow_receiver: None,
        }
    }

    /// (subnet patch) The local in `slot` (in its cell, if captured).
    fn local(&self, slot: usize) -> Value {
        match self.cells.get(slot) {
            Some(Some(cell)) => cell.get(),
            _ => self.locals.get(slot).cloned().unwrap_or(Value::Undefined),
        }
    }

    /// (subnet patch) Assign the local in `slot` (in its cell, if captured).
    fn set_local(&mut self, slot: usize, value: Value) {
        if let Some(Some(cell)) = self.cells.get(slot) {
            cell.set(value);
            return;
        }
        while self.locals.len() <= slot {
            self.locals.push(Value::Undefined);
        }
        let old = std::mem::replace(&mut self.locals[slot], value);
        drop(old);
    }

    /// (subnet patch) The cell of the local in `slot`, moving it into one
    /// the first time a closure captures it.
    fn cell(&mut self, slot: usize) -> (CellRef, bool) {
        if let Some(Some(cell)) = self.cells.get(slot) {
            return (cell.clone(), false);
        }
        let value = match self.locals.get_mut(slot) {
            Some(v) => std::mem::replace(v, Value::Undefined),
            None => Value::Undefined,
        };
        let cell = CellRef::cell(value);
        while self.cells.len() <= slot {
            self.cells.push(None);
        }
        self.cells[slot] = Some(cell.clone());
        (cell, true)
    }

    /// (subnet patch) Whether the local in `slot` is in its temporal dead zone.
    fn is_uninit(&self, slot: usize) -> bool {
        match self.cells.get(slot) {
            Some(Some(cell)) => matches!(cell.borrow().0, Value::Uninit),
            _ => matches!(self.locals.get(slot), Some(Value::Uninit)),
        }
    }

    /// (subnet patch) A new binding of the local in `slot`, uninitialized:
    /// the closures that captured the old one keep it.
    fn uninit_local(&mut self, slot: usize) {
        if let Some(c) = self.cells.get_mut(slot) {
            *c = None;
        }
        self.set_local(slot, Value::Uninit);
    }

    /// (subnet patch) A new binding of the local in `slot`, with its value:
    /// the closures that captured the old one keep it.
    fn fresh_local(&mut self, slot: usize) {
        if let Some(cell) = self.cells.get_mut(slot).and_then(Option::take) {
            let value = cell.get();
            self.set_local(slot, value);
        }
    }
}

/// A continuation for array callback methods that may suspend (e.g., `.map()` with async callbacks).
/// Instead of running callbacks in a Rust for-loop (which can't be suspended), the continuation
/// tracks progress so the main `execute()` loop can drive iteration one callback at a time.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum Continuation {
    /// Collecting `.map()` results element-by-element.
    ArrayMap {
        callback: Value,
        source: Vec<Value>,
        results: Vec<Value>,
        next_index: usize,
        /// Frame depth of the caller — the continuation fires when
        /// we return to this depth AND the callback's frame has been popped.
        caller_frame_depth: usize,
        /// The frame index of the currently-executing callback. Only when
        /// this specific frame is popped does the continuation advance.
        callback_frame_index: usize,
    },
    /// Collecting `.forEach()` calls element-by-element.
    ArrayForEach {
        callback: Value,
        source: Vec<Value>,
        next_index: usize,
        caller_frame_depth: usize,
        callback_frame_index: usize,
    },
    /// (subnet patch) Work waiting for a getter or setter it called (see
    /// `tasks`): run as a call of the loop, so it may suspend.
    Task {
        task: Box<Task>,
        caller_frame_depth: usize,
        callback_frame_index: usize,
    },
}

impl Continuation {
    /// (the frame of the call it waits for, the frame it was started in)
    fn frames(&self) -> (usize, usize) {
        match self {
            Continuation::ArrayMap { callback_frame_index, caller_frame_depth, .. }
            | Continuation::ArrayForEach { callback_frame_index, caller_frame_depth, .. }
            | Continuation::Task { callback_frame_index, caller_frame_depth, .. } => (*callback_frame_index, *caller_frame_depth),
        }
    }
}

/// The Zapcode VM.
pub struct Vm {
    /// (0031) Shared with the run's snapshots (not encoded at each one).
    pub(crate) program: Arc<CompiledProgram>,
    pub(crate) stack: Vec<Value>,
    pub(crate) frames: Vec<CallFrame>,
    pub(crate) globals: HashMap<String, Value>,
    pub(crate) stdout: String,
    pub(crate) limits: ResourceLimits,
    pub(crate) tracker: ResourceTracker,
    pub(crate) external_functions: HashSet<String>,
    pub(crate) try_stack: Vec<TryInfo>,
    /// Active continuations for array callback methods that may suspend.
    pub(crate) continuations: Vec<Continuation>,
    /// The last object a property was accessed on — used for method dispatch.
    pub(crate) last_receiver: Option<Value>,
    /// (0023) The callee of the call (or `new`) being made, as the source
    /// writes it: its `TypeError` names it. Taken by the call.
    pub(crate) callee_text: Option<Arc<str>>,
    /// Where the last receiver came from — used to write back `this` mutations.
    pub(crate) last_receiver_source: Option<ReceiverSource>,
    /// Where recently loaded values came from, each tagged with the stack slot
    /// it was pushed into.
    ///
    /// Two entries is enough for every shape the compiler emits: a member
    /// access reads the slot one below the top (`o.a`), while an index access
    /// reads two below (`xs[i]`, whose index operand sits in the slot
    /// between). Tagging by slot is what makes this safe — a source is only
    /// ever used for the exact value it was recorded for, and any push into a
    /// slot clears whatever was recorded for it.
    last_load_sources: [Option<(usize, ReceiverSource)>; 2],
    /// Counter for assigning unique generator IDs.
    pub(crate) next_generator_id: u64,
    /// How many guest calls are currently running inside a *nested native*
    /// `execute` loop (synchronous array callbacks and promise callbacks).
    /// Unlike ordinary calls, each of these consumes real native stack.
    native_call_depth: usize,
    pub(crate) generator_try_handlers: HashMap<u64, Vec<SuspendedTryHandler>>,
    /// (subnet patch) Receivers of method calls whose arguments are running.
    pub(crate) receivers: Vec<(Option<Value>, Option<ReceiverSource>)>,
    /// (subnet patch) Rejected promises nothing has handled yet (no
    /// `.then`/`.catch`/`.finally`, no `await`): one still unhandled when
    /// the run ends fails it with its reason.
    pub(crate) unhandled: Vec<Value>,
    /// (subnet patch) The next `Symbol()`'s number: what makes it unique.
    pub(crate) next_symbol_id: u64,
    /// (0032) Whether the module's top level (or what runs the script's
    /// code as it) has waited at an `await`: before, its stack has node's
    /// module loader's frames below it, as node's first turn has.
    pub(crate) top_awaited: bool,
    /// (0025) Tagged templates' strings arrays, by site (each made once).
    pub(crate) templates: Vec<(usize, Value)>,
    /// (0025) A typed array's callback method under way: the kind its
    /// result is made (`map`, `filter`), or the array sorted into.
    pub(crate) pending_typed: Option<(Arc<str>, Option<Value>)>,
    /// (0027) A typed subclass's prototype, for what `map`/`filter` make.
    pub(crate) pending_typed_proto: Option<Value>,
    /// (0028) What a throw out of the call a task just made closes (see
    /// `Task::closer`), while that call runs at once.
    pub(crate) task_closer: Option<tasks::TaskCloser>,
    /// (0026) `X.from(items, f)` of a subclass `X` under way: what its
    /// mapping makes is an `X`.
    pub(crate) from_species: Option<Value>,
    /// (0025) `console.group`'s indentation, `console.count`'s counts.
    pub(crate) console_indent: usize,
    pub(crate) console_counts: Vec<(String, u64)>,
    /// (subnet patch) The microtask queue (see `jobs`).
    pub(crate) jobs: std::collections::VecDeque<Job>,
    /// (subnet patch) What waits for pending promises, by promise.
    pub(crate) reactions: Vec<(Value, Reaction)>,
    /// (subnet patch) The top level waits at `await`, or has ended:
    /// microtasks run.
    pub(crate) idle: Option<Idle>,
    /// (subnet patch) The `async` generators running a request (or waiting
    /// at an `await` in one), by id, with the requests (`next`, `return`,
    /// `throw`) made of them meanwhile, in order.
    pub(crate) async_gens: HashMap<u64, std::collections::VecDeque<AsyncRequest>>,
    /// (0026) The timers (see `timers`).
    pub(crate) timers: timers::Timers,
    /// (0030) The reason of the rejection last raised as the VM's own error
    /// (its object keeps its `stack`), and whether the run fails for a
    /// rejection nothing handled: what a failure's report shows.
    pub(crate) last_reason: Option<Value>,
    pub(crate) failed_unhandled: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct TryInfo {
    pub(crate) catch_ip: usize,
    pub(crate) frame_depth: usize,
    pub(crate) stack_depth: usize,
    /// (subnet patch) Receivers parked when the try began.
    #[serde(default)]
    pub(crate) receivers_depth: usize,
    /// (subnet patch) A `finally` block's handler (`SetupFinally`): it gets
    /// what it caught with what it was, and a generator's `return()` stops
    /// at it.
    #[serde(default)]
    pub(crate) finally: bool,
    /// (subnet patch) Not a `try`: the frame `frame_depth` is an `async`
    /// function's, or a promise callback's (`.then`, `.catch`, `.finally`,
    /// `new Promise`'s executor), and what is thrown out of it becomes its
    /// result, a rejected promise.
    #[serde(default)]
    pub(crate) reject: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct SuspendedTryHandler {
    catch_ip: usize,
    stack_offset: usize,
    #[serde(default)]
    finally: bool,
}

/// (subnet patch) How a generator is resumed.
#[derive(Debug, Clone)]
pub(crate) enum Resume {
    Next(Value),
    Return(Value),
    Throw(Value),
}

impl Resume {
    pub(crate) fn of(method: &str, arg: Value) -> Resume {
        match method {
            "return" => Resume::Return(arg),
            "throw" => Resume::Throw(arg),
            _ => Resume::Next(arg),
        }
    }
}

/// (subnet patch) What resuming a generator did: gave its result at once
/// (it was done, or had not started), or pushed its frame, whose `yield` or
/// return will push the result (raising this first, if any: a `throw()` or
/// a `return()` at the `yield` it waits at).
pub(crate) enum Resumed {
    Done(Value),
    Running(Option<ZapcodeError>),
}

/// (subnet patch) What a `finally` handler is given with what it caught.
const CAUGHT_THROW: i64 = 0;
const CAUGHT_RETURN: i64 = 1;
const CAUGHT_VM_ERROR: i64 = 2;

impl Vm {
    fn new(
        program: CompiledProgram,
        limits: ResourceLimits,
        external_functions: HashSet<String>,
    ) -> Self {
        let mut globals = HashMap::new();
        publish_text(&program);

        // Register built-in globals
        builtins::register_globals(&mut globals);

        let program = Arc::new(program);
        Self {
            program,
            stack: Vec::new(),
            frames: Vec::new(),
            globals,
            stdout: String::new(),
            limits,
            tracker: ResourceTracker::default(),
            external_functions,
            try_stack: Vec::new(),
            continuations: Vec::new(),
            last_receiver: None,
            callee_text: None,
            last_receiver_source: None,
            last_load_sources: [None, None],
            next_generator_id: 0,
            native_call_depth: 0,
            generator_try_handlers: HashMap::new(),
            receivers: Vec::new(),
            unhandled: Vec::new(),
            next_symbol_id: 0,
            top_awaited: false,
            templates: Vec::new(),
            pending_typed: None,
            pending_typed_proto: None,
            task_closer: None,
            from_species: None,
            console_indent: 0,
            console_counts: Vec::new(),
            jobs: std::collections::VecDeque::new(),
            reactions: Vec::new(),
            idle: None,
            async_gens: HashMap::new(),
            timers: timers::Timers::default(),
            last_reason: None,
            failed_unhandled: false,
        }
    }

    /// Names of all builtin globals registered by `register_globals`.
    pub(crate) const BUILTIN_GLOBAL_NAMES: &'static [&'static str] =
        &["console", "JSON", "Object", "Array", "Math", "Promise", "Set", "Map", "Symbol", "Function", "Error", "TypeError", "ReferenceError", "SyntaxError", "RangeError", "URIError",
          "parseInt", "parseFloat", "isNaN", "isFinite", "String", "Number", "Boolean", "encodeURIComponent", "encodeURI", "decodeURIComponent", "decodeURI", "BigInt", "escape", "unescape", "__format", "__formatWith", "__inspect", "__hostView", "__dateLocale", "queueMicrotask", "EvalError", "AggregateError", "structuredClone", "atob", "btoa", "Intl",
          "RegExp", "WeakMap", "WeakSet", "WeakRef", "FinalizationRegistry", "ArrayBuffer", "SharedArrayBuffer", "DataView", "Int8Array", "Uint8Array", "Uint8ClampedArray", "Int16Array", "Uint16Array", "Int32Array",
          "Uint32Array", "Float32Array", "Float64Array", "BigInt64Array", "BigUint64Array", "TextEncoder", "TextDecoder", "URL", "URLSearchParams", "Proxy", "Reflect", "globalThis", "Atomics", "Iterator", "performance", "crypto",
          "setTimeout", "setInterval", "setImmediate", "clearTimeout", "clearInterval", "clearImmediate", "__idle", "global", "__nextTick", "__pending", "__exit", "__loopStarted", "__native", "__digest", "__sourceLine", "__bytesOf", "__textOf", "__lazyGlobal", "__crypto"];

    /// Restore a VM from snapshot state and continue execution.
    /// Builtins are re-registered after restoring user globals.
    /// The return_value is pushed onto the stack (result of the external call).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_snapshot(
        program: Arc<CompiledProgram>,
        stack: Vec<Value>,
        frames: Vec<CallFrame>,
        user_globals: HashMap<String, Value>,
        try_stack: Vec<TryInfo>,
        continuations: Vec<Continuation>,
        stdout: String,
        limits: ResourceLimits,
        external_functions: HashSet<String>,
    ) -> Self {
        let mut globals = HashMap::new();
        publish_text(&program);
        // Re-register builtins first
        builtins::register_globals(&mut globals);
        // Then overlay user globals (user globals take precedence if names collide)
        for (k, v) in user_globals {
            globals.insert(k, v);
        }

        Self {
            program,
            stack,
            frames,
            globals,
            stdout,
            limits,
            tracker: ResourceTracker::default(),
            external_functions,
            try_stack,
            continuations,
            last_receiver: None,
            callee_text: None,
            last_receiver_source: None,
            last_load_sources: [None, None],
            next_generator_id: 0,
            native_call_depth: 0,
            generator_try_handlers: HashMap::new(),
            receivers: Vec::new(),
            unhandled: Vec::new(),
            next_symbol_id: 0,
            top_awaited: false,
            templates: Vec::new(),
            pending_typed: None,
            pending_typed_proto: None,
            task_closer: None,
            from_species: None,
            console_indent: 0,
            console_counts: Vec::new(),
            jobs: std::collections::VecDeque::new(),
            reactions: Vec::new(),
            idle: None,
            async_gens: HashMap::new(),
            timers: timers::Timers::default(),
            last_reason: None,
            failed_unhandled: false,
        }
    }

    /// Resume execution after a snapshot restore. The return value from
    /// the external function should already be pushed onto the stack.
    pub(crate) fn resume_execution(&mut self) -> Result<VmState> {
        self.tracker.start();
        // (0026) A regexp's match stops at the time limit too.
        crate::regress::interrupt::arm(Some(self.limits.time_limit_ms + 1));
        let state = self.execute();
        crate::regress::interrupt::arm(None);
        let state = self.interval_note(state);
        let state = self.failure_report(state);
        self.check_escaping(state)
    }

    /// (0030) A run reporting its failures (`with_report`): the error as
    /// node prints it, and the console so far.
    fn failure_report(&mut self, state: Result<VmState>) -> Result<VmState> {
        let Some(name) = self.program.report.clone() else { return state };
        let Err(e) = state else { return state };
        if matches!(e, ZapcodeError::Uncaught { .. }) {
            return Err(e);
        }
        let mut console = String::new();
        // A top-level binding (its slot in the top frame), or a global.
        let lines = self.program.local_names.iter().position(|n| *n == name).and_then(|i| self.frames.first().map(|f| f.local(i))).or_else(|| self.globals.get(&name).cloned());
        if let Some(Value::Array(a)) = &lines {
            for (i, line) in a.borrow().iter().enumerate() {
                if i > 0 {
                    console.push('\n');
                }
                console.push_str(&line.to_js_string());
                if console.len() > crate::sandbox::MAX_STRING_BYTES {
                    break;
                }
            }
        }
        let report = self.uncaught_text(&e);
        Err(ZapcodeError::Uncaught { error: Box::new(e), report, console })
    }

    /// (0030) What node prints of an uncaught error (its inspection: the
    /// `stack`, its own properties, its `cause`; a string as itself), or of
    /// a rejection nothing handled (an error-like reason as an uncaught
    /// error, any other in node's `UnhandledPromiseRejection`). A limit, a
    /// deadlock, an exit: their own words.
    fn uncaught_text(&mut self, e: &ZapcodeError) -> String {
        let inner = match e {
            ZapcodeError::IntervalPending(_) | ZapcodeError::Exit(_) => return e.to_string(),
            e if e.is_limit() => return e.to_string(),
            ZapcodeError::RuntimeError(m) if m.starts_with("deadlock:") => return e.to_string(),
            ZapcodeError::ParseError(_) | ZapcodeError::CompileError(_) | ZapcodeError::UnsupportedSyntax { .. } | ZapcodeError::SnapshotError(_) | ZapcodeError::SandboxViolation(_) | ZapcodeError::SourceTooLarge(_) | ZapcodeError::UnknownExternalFunction(_) => return e.to_string(),
            e => e,
        };
        // The VM's own error a rejection carried: its object, with its stack.
        let reason = match inner {
            ZapcodeError::Thrown(v) => Some(v.clone()),
            e => self.reason_of(e),
        };
        let value = match reason {
            Some(v) => v,
            None => match self.thrown_value(inner) {
                Ok(v) => v,
                Err(_) => return inner.to_string(),
            },
        };
        let error_like = matches!(&value, Value::Object(o) if o.borrow().has_own("stack") || o.is_error());
        if self.failed_unhandled && !error_like {
            return format!(
                "UnhandledPromiseRejection: This error originated either by throwing inside of an async function without a catch block, or by rejecting a promise which was not handled with .catch(). The promise rejected with the reason \"{}\".\n    at throwUnhandledRejectionsMode (node:internal/process/promises:392:7)\n    at processPromiseRejections (node:internal/process/promises:475:17)\n    at process.processTicksAndRejections (node:internal/process/task_queues:104:32) {{\n  code: 'ERR_UNHANDLED_REJECTION'\n}}",
                self.no_side_effects_text(&value)
            );
        }
        if let Value::String(s) = &value {
            return crate::utf16::display(s).into_owned();
        }
        let req = show::Req::Inspect { value: value.clone(), depth: None, opts: Value::Undefined };
        match self.render(&req, &[]) {
            Ok(t) => crate::utf16::display(&t).into_owned(),
            Err(_) => value.to_js_string(),
        }
    }

    /// (0030) V8's `NoSideEffectsToString`: a primitive's text, an error's
    /// `name: message`, `#<C>` of an object with `Object.prototype`'s
    /// `toString` and a constructor `C`, else `[object Tag]`.
    fn no_side_effects_text(&self, v: &Value) -> String {
        match v {
            Value::String(s) => crate::utf16::display(s).into_owned(),
            Value::Symbol(s) => format!("Symbol({})", crate::value::symbol_description(s).unwrap_or_default()),
            Value::Function(_) | Value::BuiltinMethod { .. } => v.to_js_string(),
            Value::Object(o) if o.is_error() => {
                let text = |k: &str| o.lookup_data(k).map(|v| v.to_js_string());
                let name = text("name").unwrap_or_else(|| "Error".to_string());
                match text("message").filter(|m| !m.is_empty()) {
                    Some(m) if !name.is_empty() => format!("{name}: {m}"),
                    Some(m) => m,
                    None => name,
                }
            }
            Value::Object(o) if o.borrow().class().is_some() => v.to_js_string(),
            Value::Object(o) => {
                let plain_to_string = match o.lookup_data("toString") {
                    Some(Value::BuiltinMethod { object_name, method_name }) => object_name.as_ref() == "Object.prototype" && method_name.as_ref() == "toString",
                    None => !o.borrow().proto.as_ref().is_some_and(|p| matches!(p, Value::Null)),
                    _ => false,
                };
                if plain_to_string {
                    // (`Object.prototype`'s own, which the default chain ends in.)
                    let c = o.lookup_data("constructor").or_else(|| (!o.borrow().proto.as_ref().is_some_and(|p| matches!(p, Value::Null))).then(|| builtins::builtin_constructor("Object")));
                    if let Some(c) = c {
                        let name = match &c {
                            Value::Object(co) => co.borrow().class().map(|cd| cd.name.to_string()).or_else(|| co.builtin_identity().map(|n| n.to_string())),
                            Value::Function(f) => f.get("name").map(|n| n.to_js_string()),
                            Value::BuiltinMethod { method_name, .. } => Some(method_name.to_string()),
                            _ => None,
                        };
                        if let Some(n) = name.filter(|n| !n.is_empty()) {
                            return format!("#<{n}>");
                        }
                    }
                }
                let tag = match o.borrow().symbol(crate::value::TO_STRING_TAG) {
                    Some(Value::String(t)) => t.to_string(),
                    _ => "Object".to_string(),
                };
                format!("[object {tag}]")
            }
            Value::Array(_) => "[object Array]".to_string(),
            Value::Map(_) => v.to_js_string(),
            other => other.to_js_string(),
        }
    }

    /// (0027) A run ended by a limit (or a failed wait for a timer) while an
    /// interval was pending says so.
    fn interval_note(&self, state: Result<VmState>) -> Result<VmState> {
        match state {
            Err(e) if !matches!(e, ZapcodeError::IntervalPending(_) | ZapcodeError::Exit(_)) && self.timers.interval_pending() && (e.is_limit() || self.timers.in_wait) => Err(ZapcodeError::IntervalPending(Box::new(e))),
            s => s,
        }
    }

    /// (subnet patch) What the host gets — the result, or a call's arguments —
    /// must be a tree it can walk: no cycles, no deeper than
    /// `MAX_VALUE_DEPTH`, and no bigger than the memory limit once shared
    /// parts are written out (a DAG of 30 levels expands a billion-fold).
    /// Inside the VM sharing and cycles are fine; this is the one place
    /// values leave it.
    fn check_escaping(&self, state: Result<VmState>) -> Result<VmState> {
        let mut state = state?;
        // (0027) Its text as the host reads it.
        let out = |s: &str| match crate::utf16::outward(s) {
            std::borrow::Cow::Owned(o) => Some(o),
            std::borrow::Cow::Borrowed(_) => None,
        };
        match &mut state {
            VmState::Complete(v) => crate::value::map_strings(v, &out),
            VmState::Suspended { args, .. } => args.iter_mut().for_each(|v| crate::value::map_strings(v, &out)),
        }
        let roots: Vec<&Value> = match &state {
            VmState::Complete(v) => vec![v],
            VmState::Suspended { args, .. } => args.iter().collect(),
        };
        match crate::value::measure(roots, MAX_VALUE_DEPTH, true, false, &|| true) {
            Ok(m) => {
                let bytes = m.expanded.saturating_mul(std::mem::size_of::<Value>());
                if bytes > self.limits.memory_limit_bytes {
                    return Err(ZapcodeError::MemoryLimitExceeded(format!(
                        "the value handed to the host is {} bytes written out, over the {} byte limit",
                        bytes, self.limits.memory_limit_bytes
                    )));
                }
                Ok(state)
            }
            // A circular value nests without end.
            Err(_) => Err(ZapcodeError::NestingLimitExceeded(MAX_VALUE_DEPTH)),
        }
    }

    /// Push a value that already exists in the VM — a variable being loaded, an
    /// argument being passed, a result being moved.
    ///
    /// Deliberately O(1). Such a value was admitted by `push_new` when it was
    /// built, and re-pushing it neither deepens it nor allocates, so re-walking
    /// it here would make an ordinary loop over a large array quadratic.
    ///
    /// (subnet patch) Not an allocation: `max_allocations` counts the values
    /// made (`push_new`), not every push.
    fn push(&mut self, value: Value) -> Result<()> {
        self.clear_load_source(self.stack.len());
        self.stack.push(value);
        Ok(())
    }

    /// Push a value that was just *constructed*: enforce the nesting cap and
    /// charge its size towards the memory limit.
    ///
    /// This is the gate constructed values enter through: it refuses a value
    /// built deeper than `MAX_VALUE_DEPTH`. (subnet patch) Arrays and objects
    /// are references, so a later mutation can still deepen what this
    /// admitted, or close a cycle; the walks of values are therefore iterative
    /// or depth-capped themselves, and `check_escaping` holds the host's side.
    ///
    /// Depth only ever grows by placing a value inside a container, so every
    /// site that builds an array, an object, a closure, a generator, a spread
    /// marker or a class instance must push through here. Sites that merely
    /// move an existing value use `push`.
    fn push_new(&mut self, value: Value) -> Result<()> {
        let size = value
            .depth_checked_size(MAX_VALUE_DEPTH)
            .ok_or(ZapcodeError::NestingLimitExceeded(MAX_VALUE_DEPTH))?;
        self.tracker.check_alloc_request(size, &self.limits)?;
        if self.tracker.charge_bytes(size, &self.limits) {
            self.audit_memory()?;
        }
        // (subnet patch) A string, array, object or function is an
        // allocation; a number is not.
        if !matches!(
            value,
            Value::Undefined | Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::BuiltinMethod { .. }
        ) {
            self.tracker.track_allocation(&self.limits)?;
        }
        self.clear_load_source(self.stack.len());
        self.stack.push(value);
        Ok(())
    }

    /// Forget any provenance recorded for a stack slot that is about to hold a
    /// different value.
    fn clear_load_source(&mut self, slot: usize) {
        for entry in self.last_load_sources.iter_mut() {
            if matches!(entry, Some((i, _)) if *i == slot) {
                *entry = None;
            }
        }
    }

    /// Record where the value now sitting in `slot` came from.
    fn record_load_source(&mut self, slot: usize, source: ReceiverSource) {
        self.last_load_sources[1] = self.last_load_sources[0].take();
        self.last_load_sources[0] = Some((slot, source));
    }

    /// Take the provenance of the value in `slot`, if it is still known.
    fn take_load_source(&mut self, slot: usize) -> Option<ReceiverSource> {
        for entry in self.last_load_sources.iter_mut() {
            if matches!(entry, Some((i, _)) if *i == slot) {
                return entry.take().map(|(_, source)| source);
            }
        }
        None
    }

    /// Measure everything the VM can still reach and fail if it exceeds
    /// `memory_limit_bytes`.
    ///
    /// Charging is an approximation used only to decide when to run this; the
    /// verdict comes from this exact, sharing-aware measurement, so repeatedly
    /// building and discarding a large value does not accumulate a phantom
    /// charge the way a pure high-water counter would.
    ///
    /// `stdout` is part of the measurement: it is retained by the VM and
    /// returned to the host, so it is live memory like any other.
    fn audit_memory(&mut self) -> Result<()> {
        let live = {
            let mut roots: Vec<&Value> = Vec::new();
            roots.extend(self.stack.iter());
            roots.extend(self.globals.values());
            for frame in &self.frames {
                roots.extend(frame.locals.iter());
                roots.extend(frame.this_value.iter());
                roots.extend(frame.arrow_receiver.iter());
            }
            // (subnet patch) The frames' cells, as one closure holding them
            // all, so each is counted once however many closures share it.
            let cells = Value::function(Closure::new(
                FunctionId(0),
                self.frames
                    .iter()
                    .flat_map(|f| f.cells.iter().flatten().chain(f.upvalues.iter()))
                    .cloned()
                    .collect(),
            ));
            roots.push(&cells);
            roots.extend(self.frames.iter().filter_map(|f| f.home.as_ref()));
            // (subnet patch) What tasks hold, and the running generators.
            let mut held: Vec<Value> = self.frames.iter().filter_map(|f| f.generator.as_deref().cloned().map(Value::Generator)).collect();
            for cont in &self.continuations {
                if let Continuation::Task { task, .. } = cont {
                    task.collect(&mut held);
                }
            }
            self.collect_jobs(&mut held);
            for q in self.async_gens.values() {
                for r in q {
                    r.collect(&mut held);
                }
            }
            held.extend(self.frames.iter().filter_map(|f| f.async_promise.clone()));
            held.extend(self.templates.iter().map(|(_, v)| v.clone()));
            self.timers.collect(&mut held);
            let held = Value::array(held);
            roots.push(&held);
            for cont in &self.continuations {
                match cont {
                    Continuation::ArrayMap {
                        callback,
                        source,
                        results,
                        ..
                    } => {
                        roots.push(callback);
                        roots.extend(source.iter());
                        roots.extend(results.iter());
                    }
                    Continuation::ArrayForEach {
                        callback, source, ..
                    } => {
                        roots.push(callback);
                        roots.extend(source.iter());
                    }
                    Continuation::Task { .. } => {}
                }
            }
            roots.extend(self.last_receiver.iter());
            roots.extend(self.receivers.iter().filter_map(|(r, _)| r.as_ref()));
            roots.extend(self.unhandled.iter());
            // A huge live set makes the walk itself long; honour the
            // wall-clock limit inside it.
            match crate::value::retained_size(roots, &|| {
                self.tracker.check_time(&self.limits).is_ok()
            }) {
                Some(size) => size.saturating_add(self.stdout.len()),
                None => {
                    // The walk aborted because the time check failed; surface
                    // that error (the re-check cannot pass here).
                    self.tracker.check_time(&self.limits)?;
                    0
                }
            }
        };
        Collector::prune();
        self.tracker.record_audit(live, &self.limits)
    }

    fn pop(&mut self) -> Result<Value> {
        self.stack
            .pop()
            .ok_or_else(|| ZapcodeError::RuntimeError("stack underflow".to_string()))
    }

    /// Admit the values an in-place array method is about to insert.
    ///
    /// `arr.push(x)` deepens the array to `1 + depth(x)` and grows it by
    /// `size(x)`, so the arguments alone decide both answers — and checking
    /// only them keeps building an array linear rather than quadratic.
    /// `fill` is the exception: it replicates its argument across the array,
    /// so it is charged per slot.
    fn admit_inserted(&mut self, args: &[Value], method: &str, arr_len: usize) -> Result<()> {
        let mut inserted = 0usize;
        for arg in args {
            let size = arg
                .depth_checked_size(MAX_VALUE_DEPTH - 1)
                .ok_or(ZapcodeError::NestingLimitExceeded(MAX_VALUE_DEPTH))?;
            inserted = inserted.saturating_add(size);
        }
        if method == "fill" {
            inserted = inserted.saturating_mul(arr_len);
        }
        self.tracker.check_alloc_request(inserted, &self.limits)?;
        if self.tracker.charge_bytes(inserted, &self.limits) {
            self.audit_memory()?;
        }
        Ok(())
    }

    /// How many property hops a source takes before it reaches a variable.
    /// A bare global or local is zero; `o.a.b` is two.
    fn source_path_depth(source: &ReceiverSource) -> usize {
        let mut hops = 0;
        let mut cur = source;
        while let ReceiverSource::Property { base, .. } = cur {
            hops += 1;
            cur = base;
        }
        hops
    }

    /// Read whatever a receiver source currently points at.
    fn read_source(&self, source: &ReceiverSource) -> Option<Value> {
        match source {
            ReceiverSource::Global(name) => self.globals.get(name).cloned(),
            ReceiverSource::Local { frame_index, slot } => self.frames.get(*frame_index).map(|f| f.local(*slot)),
            ReceiverSource::Property { base, key } => match self.read_source(base)? {
                Value::Object(map) => map.get(key.as_str()),
                Value::Array(arr) => key.parse::<usize>().ok().and_then(|i| arr.get(i)),
                _ => None,
            },
        }
    }

    /// Write a receiver back to where it came from, admitting the extra depth
    /// a property path adds.
    ///
    /// The value was measured as a root, but it lands `hops` levels down, so
    /// the depth invariant needs the remaining budget checked here. A bare
    /// variable costs nothing, which keeps the common `arr.push(x)` path as
    /// cheap as it was.
    fn write_back(&mut self, source: &ReceiverSource, value: Value) -> Result<()> {
        // (subnet patch) Arrays and objects are references: a mutation is
        // already where it belongs, and writing the receiver back would only
        // clobber a variable reassigned meanwhile. So are functions, Sets
        // and Maps.
        if matches!(value, Value::Array(_) | Value::Object(_) | Value::Function(_) | Value::Map(_)) {
            return Ok(());
        }
        let hops = Self::source_path_depth(source);
        if hops > 0 {
            let budget = MAX_VALUE_DEPTH.saturating_sub(hops);
            if value.depth_checked_size(budget).is_none() {
                return Err(ZapcodeError::NestingLimitExceeded(MAX_VALUE_DEPTH));
            }
        }
        self.write_back_unchecked(source, value);
        Ok(())
    }

    /// Write a value back to the variable a method receiver was loaded from.
    /// (subnet patch) Containers and functions are references and never
    /// need it (see `write_back`).
    ///
    /// The caller is responsible for having admitted whatever is new about
    /// `value` — see `admit_inserted`.
    fn write_back_unchecked(&mut self, source: &ReceiverSource, value: Value) {
        match source {
            ReceiverSource::Global(name) => {
                self.globals.insert(name.clone(), value);
            }
            ReceiverSource::Local { frame_index, slot } => {
                if let Some(target_frame) = self.frames.get_mut(*frame_index) {
                    target_frame.set_local(*slot, value);
                }
            }
            ReceiverSource::Property { base, key } => {
                // Rebuild the parent with the new child in place, then write
                // that back one level up. The recursion is as deep as the
                // member chain that produced the path, which the syntax guard
                // already bounds.
                // (subnet patch) The parent is a reference: change it in place.
                match self.read_source(base) {
                    Some(Value::Object(map)) => {
                        map.insert(Arc::from(key.as_str()), value);
                    }
                    Some(Value::Array(arr)) => {
                        if let Ok(i) = key.parse::<usize>() {
                            let mut items = arr.borrow_mut();
                            if i < items.len() {
                                let old = std::mem::replace(&mut items[i], value);
                                drop(items);
                                drop(old);
                            }
                        }
                    }
                    // The base is gone, or is no longer a container: there is
                    // nowhere to write to, so drop the mutation rather than
                    // resurrect a stale parent.
                    _ => {}
                }
            }
        }
    }

    fn pop_call_frame(&mut self) -> Option<CallFrame> {
        let frame = self.frames.pop()?;
        self.tracker.pop_frame();
        let remaining_depth = self.frames.len();
        self.try_stack
            .retain(|try_info| try_info.frame_depth <= remaining_depth);
        Some(frame)
    }

    fn take_try_handler(&mut self, min_frame_depth: usize) -> Option<TryInfo> {
        while let Some(try_info) = self.try_stack.last() {
            if try_info.frame_depth > self.frames.len() {
                self.try_stack.pop();
                continue;
            }
            if try_info.frame_depth <= min_frame_depth {
                return None;
            }
            return self.try_stack.pop();
        }
        None
    }

    fn try_handle_error(&mut self, err: &ZapcodeError, min_frame_depth: usize) -> Result<bool> {
        if err.is_uncatchable() {
            return Ok(false);
        }
        // (subnet patch) A generator's `return()` stops at a `finally`
        // handler of its frame, or the generator is done.
        if let ZapcodeError::GeneratorReturn(v) = err {
            return self.generator_return(v.clone(), min_frame_depth);
        }

        // (0028) A throw out of an iterator helper's callback closes the
        // iterator it reads; one out of an iterator's `return()` while it is
        // closed for a throw gives way to that throw.
        if let Some(handled) = self.unwind_closing_task(err, min_frame_depth)? {
            return Ok(handled);
        }

        let Some(try_info) = self.take_try_handler(min_frame_depth) else {
            return Ok(false);
        };

        // (subnet patch) What `catch` binds: the thrown value itself, or the
        // VM's own error as the built-in error JavaScript would throw (a
        // `TypeError`, a `ReferenceError`, …, with its `message`), with a
        // `stack` of the frames it was raised in (still there).
        let (caught, kind) = match err {
            ZapcodeError::Thrown(v) => {
                if let Value::Object(o) = v {
                    if o.is_error() && !o.borrow().has_own("stack") {
                        self.set_stack(o)?;
                    }
                }
                (v.clone(), CAUGHT_THROW)
            }
            e => match self.reason_of(e) {
                // (0030) The object a rejection carried (the same error).
                Some(v) => (v, CAUGHT_VM_ERROR),
                None => {
                    let (name, message) = e.js_error();
                    self.tracker.track_allocation(&self.limits)?;
                    let made = builtins::make_error(name, &message);
                    if let Value::Object(o) = &made {
                        self.set_stack(o)?;
                    }
                    (made, CAUGHT_VM_ERROR)
                }
            },
        };
        // (subnet patch) An `async` function's (or a promise callback's)
        // frame: what is thrown out of it is its result, a rejected promise.
        if try_info.reject {
            self.unwind_to(&try_info);
            let mut frame = self.pop_call_frame().expect("the frame the throw rejects");
            self.stack.truncate(frame.stack_base);
            // (0021) An `async` generator's: its request's promise is
            // rejected, and it is done.
            if let Some(g) = frame.generator.take() {
                let r = self.async_gen_ended(&mut frame, *g, Err((caught, kind == CAUGHT_VM_ERROR)));
                if let Err(e) = r.and_then(|_| self.process_continuations()) {
                    return self.try_handle_error(&e, min_frame_depth);
                }
                return Ok(true);
            }
            // (subnet patch) One that waited before: its promise is rejected
            // (nothing waits for its frame).
            if self.async_frame_ended(&frame, Err((caught.clone(), kind == CAUGHT_VM_ERROR)))? {
                return Ok(true);
            }
            let p = self.reject_promise(caught, kind == CAUGHT_VM_ERROR)?;
            self.push_new(p)?;
            // A task may wait for it.
            if let Err(e) = self.process_continuations() {
                return self.try_handle_error(&e, min_frame_depth);
            }
            return Ok(true);
        }
        self.unwind_to(&try_info);
        self.push(caught)?;
        if try_info.finally {
            self.push(Value::Int(kind))?;
        }
        let frame = self
            .frames
            .last_mut()
            .ok_or_else(|| ZapcodeError::RuntimeError("no active call frame".to_string()))?;
        frame.ip = try_info.catch_ip;
        Ok(true)
    }

    /// (subnet patch) An error's `stack`, not enumerable: `Name: message`,
    /// then a line for each frame it was made in (innermost first, at most
    /// ten), naming the frame's function.
    /// (0026) A frame as V8 names it in a `stack` (`new C`, `C.method`), and
    /// where it is (`script:line:column`).
    /// (0028) Whether the source offset is in the script proper (`None`:
    /// no origin was given, all of it is).
    fn in_code(&self, offset: u32) -> Option<bool> {
        // (0032) A host module's file is shown (as node shows its own), one
        // of no file not.
        if let Some((_, _, file)) = self.file_at(offset) {
            return Some(!file.is_empty());
        }
        let (_, first, last) = self.program.origin.as_ref()?;
        let src = &self.program.source;
        let before = src.get(..(offset as usize).min(src.len())).unwrap_or("");
        let line = before.matches('\n').count() as u32 + 1;
        Some(line >= *first && line <= *last)
    }

    /// (0032) Whether a frame shows as the module's top level: the top
    /// level itself, or a host's function running the script's code.
    fn shown_as_top(&self, frame: &CallFrame) -> bool {
        let Some(i) = frame.func_index else { return true };
        let Some(f) = self.program.functions.get(i) else { return false };
        if f.span == (0, 0) || self.in_code(f.span.0) != Some(false) {
            return false;
        }
        let ip = frame.ip.saturating_sub(1) as u32;
        let at = f.positions.partition_point(|(p, _)| *p <= ip);
        at.checked_sub(1).map(|k| f.positions[k].1).and_then(|o| self.in_code(o)) == Some(true)
    }

    /// (0032) The host module's file a source offset is in.
    fn file_at(&self, offset: u32) -> Option<&(u32, u32, String)> {
        self.program.files.iter().find(|(a, b, _)| offset >= *a && offset < *b)
    }

    /// (0028) A frame as an error's `stack` shows it, or `None` for one of
    /// the host's (where it is is outside the script proper, with an
    /// origin): a script's stack shows its own code only. A host's function
    /// running the script's code (the wrapper it is the body of) shows as
    /// its top level does, without a name.
    pub(crate) fn shown_frame(&self, frame: &CallFrame) -> Option<String> {
        let positions = match frame.func_index {
            Some(i) => self.program.functions.get(i).map(|f| &f.positions[..]).unwrap_or(&[]),
            None => &self.program.positions[..],
        };
        let ip = frame.ip.saturating_sub(1) as u32;
        let at = positions.partition_point(|(p, _)| *p <= ip);
        let offset = at.checked_sub(1).map(|k| positions[k].1);
        let generic = frame.func_index.and_then(|i| self.program.functions.get(i)).and_then(|f| f.name.as_deref()).is_some_and(|n| n.starts_with('\u{1}'));
        // (0034) V8's default comparison is no frame of its own (its sort's is).
        if frame.func_index.and_then(|i| self.program.functions.get(i)).and_then(|f| f.name.as_deref()) == Some("\u{1}sortCompareDefault") {
            return None;
        }
        let defined_here = match frame.func_index.and_then(|i| self.program.functions.get(i)) {
            Some(f) if f.span != (0, 0) => self.in_code(f.span.0).unwrap_or(true),
            Some(_) => generic,
            None => self.program.origin.is_none(),
        };
        let running_here = offset.and_then(|o| self.in_code(o));
        match running_here {
            Some(false) => return None,
            None if self.program.origin.is_some() && !defined_here => return None,
            _ => {}
        }
        if !defined_here && frame.func_index.is_some() {
            // The wrapper: as the top level.
            return Some(offset.map_or_else(|| "<anonymous>".to_string(), |o| self.location(o)));
        }
        Some(self.frame_text(frame))
    }

    fn frame_text(&self, frame: &CallFrame) -> String {
            // (0026) As V8 names a frame (`new C`, `C.method`), and where it is.
            let name = match frame.func_index {
                Some(i) => self.program.functions.get(i).and_then(|f| f.name.clone()).filter(|n| !n.is_empty()).map(|n| {
                    let class = |h: &Value| match h {
                        Value::Object(p) => match p.borrow().class() {
                            Some(c) => Some(c.name.to_string()),
                            None => match p.borrow().get("constructor") {
                                Some(Value::Object(c)) => c.borrow().class().map(|c| c.name.to_string()),
                                _ => None,
                            },
                        },
                        _ => None,
                    };
                    if frame.timer != 0 {
                        let (owner, prop) = if frame.timer == 2 { ("Immediate", "_onImmediate") } else { ("Timeout", "_onTimeout") };
                        return format!("{owner}.{n} [as {prop}]");
                    }
                    match (frame.construct, frame.home.as_ref().and_then(class)) {
                        (Construct::New, _) => format!("new {}", frame.home_class.as_deref().and_then(class).unwrap_or(n)),
                        _ => self.method_frame_name(frame, i, Some(n)).unwrap_or_default(),
                    }
                }).or_else(|| (frame.timer == 0 && frame.construct == Construct::No).then(|| self.method_frame_name(frame, i, None)).flatten()),
                None => None,
            };
            // (0028) A timer's anonymous callback: as the timer's method.
            let name = match (name, frame.timer) {
                (None, 1) => Some("Timeout._onTimeout".to_string()),
                (None, 2) => Some("Immediate._onImmediate".to_string()),
                (n, _) => n,
            };
            let positions = match frame.func_index {
                Some(i) => self.program.functions.get(i).map(|f| &f.positions[..]).unwrap_or(&[]),
                None => &self.program.positions[..],
            };
            let ip = frame.ip.saturating_sub(1) as u32;
            let at = positions.partition_point(|(p, _)| *p <= ip);
            let loc = at.checked_sub(1).map(|k| self.location(positions[k].1));
            match (name, loc) {
                // (0028) A built-in's (`Proxy.push`), as V8 shows one.
                (Some(n), _) if n.starts_with('\u{1}') => format!("{} (<anonymous>)", self.generic_frame_name(frame, &n[1..])),
                (Some(n), Some(l)) => format!("{n} ({l})"),
                (Some(n), None) => n,
                (None, Some(l)) => l,
                (None, None) => "<anonymous>".to_string(),
            }
    }

    /// (0030) A frame's name as V8 writes it: the function's name (its own,
    /// else V8's guess at it); for a method call (a receiver) after its
    /// receiver's type (`Object.f`, `C.m`, `Array.xs`) unless the name isn't
    /// an identifier (`retry.next`, `get x`) or starts with it, with the key
    /// it was found at when that is another (`Object.f [as g]`); an
    /// anonymous method `Type.key` (`Type.<anonymous>`).
    fn method_frame_name(&self, frame: &CallFrame, func: usize, own: Option<String>) -> Option<String> {
        let f = self.program.functions.get(func)?;
        let receiver = if f.is_arrow { frame.arrow_receiver.as_ref() } else { frame.this_value.as_ref() };
        let receiver = receiver.filter(|r| !matches!(r, Value::Undefined | Value::Null) && !global::is_global(r));
        let own_name = frame_function_name(frame, f);
        let found = receiver.and_then(|r| method_key(r, func, own_name.as_deref()));
        let name = found.as_ref().and_then(|(_, c, _)| c.clone()).or(own).filter(|n| !n.is_empty()).or_else(|| f.guessed_name.clone());
        let Some(r) = receiver else { return name };
        let mut ty = type_name(r);
        // (0031) A constructor that is a plain function (`process`'s): its name.
        if ty == "Object" {
            if let Value::Object(o) = r {
                if let Found::Data(Value::Function(c)) = lookup(o, "constructor") {
                    let n = c.borrow().name.clone().map(|n| n.to_string()).or_else(|| self.program.functions.get(c.func_id().0).and_then(|f| f.name.clone()));
                    if let Some(n) = n.filter(|n| !n.is_empty()) {
                        ty = n;
                    }
                }
            }
        }
        let accessor = found.as_ref().is_some_and(|(_, _, a)| *a);
        let key = found.map(|(k, _, _)| k);
        Some(match name {
            Some(n) => {
                let ident = !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') && !n.starts_with(|c: char| c.is_ascii_digit());
                let mut out = if ident && !n.starts_with(ty.as_str()) { format!("{ty}.{n}") } else { n.clone() };
                // (0032) An accessor's key only after a name of its own (`Function.set [as x]`, not `get x`).
                if let Some(k) = key.filter(|k| *k != n && !n.ends_with(&format!(".{k}")) && (ident || !accessor)) {
                    out.push_str(&format!(" [as {k}]"));
                }
                out
            }
            None => format!("{ty}.{}", key.unwrap_or_else(|| "<anonymous>".to_string())),
        })
    }

    /// (0028) A generic method's frame as V8 names it: `Proxy.push`,
    /// `Bytes.map` (by what it is called on), `Bytes.from`.
    fn generic_frame_name(&self, frame: &CallFrame, name: &str) -> String {
        let method = match name.strip_prefix("typed") {
            Some(m) => format!("{}{}", m[..1].to_lowercase(), &m[1..]),
            None => name.to_string(),
        };
        let on = frame.locals.first().cloned().unwrap_or_default();
        let owner = if ext::proxy_of(&on).is_some() {
            "Proxy".to_string()
        } else {
            match &on {
                Value::Object(o) if o.borrow().class().is_some() => o.borrow().class().map(|c| c.name.to_string()).unwrap_or_default(),
                Value::Object(o) => match lookup(o, "constructor") {
                    Found::Data(Value::Object(c)) => c.borrow().class().map(|c| c.name.to_string()).or_else(|| builtins::builtin_name(&Value::Object(c.clone())).map(|n| n.to_string())).unwrap_or_else(|| "Object".to_string()),
                    _ => "Object".to_string(),
                },
                _ => "Array".to_string(),
            }
        };
        format!("{owner}.{method}")
    }

    fn set_stack(&mut self, o: &ObjectRef) -> Result<()> {
        let dom = o.borrow().symbol(value::DOM_MARK).is_some() && self.global_get("DOMException").is_some() && matches!(o.lookup_data("name"), Some(Value::String(n)) if n.as_ref() == "DataCloneError");
        self.dom_exception(o);
        self.capture_stack(o, None)?;
        // (0030) node's frames of its `DOMException`'s making (`structuredClone`'s).
        if dom {
            let frames = match o.borrow().symbol(value::ERR_FRAMES) {
                Some(Value::String(f)) => f.to_string(),
                _ => String::new(),
            };
            let mut lines: Vec<&str> = vec!["", "    at new DOMException (node:internal/per_context/domexception:76:18)", "    at structuredClone (node:internal/worker/js_transferable:126:26)"];
            lines.extend(frames.split('\n').filter(|l| !l.is_empty()));
            lines.truncate(11);
            o.borrow_mut().set_symbol(Arc::from(value::ERR_FRAMES), Value::String(Arc::from(lines.join("\n").as_str())));
        }
        Ok(())
    }

    /// (0029) An error the VM made that node throws as a `DOMException`
    /// (`DataCloneError`): one of the host's class (its prototype, its view:
    /// name and message), if the host has it.
    fn dom_exception(&self, o: &ObjectRef) {
        if o.borrow().symbol(value::DOM_MARK).is_none() {
            return;
        }
        let proto = match self.global_get("DOMException") {
            Some(Value::Object(c)) => c.borrow().class().map(|cd| cd.prototype.clone()),
            _ => None,
        };
        let Some(proto @ Value::Object(_)) = proto else { return };
        let text = |k: &str| o.lookup_data(k).map_or(String::new(), |v| v.to_js_string());
        let mut view = indexmap::IndexMap::new();
        view.insert(Arc::from("name"), Value::String(Arc::from(text("name").as_str())));
        view.insert(Arc::from("message"), Value::String(Arc::from(text("message").as_str())));
        let mut d = o.borrow_mut();
        for k in ["name", "message", "code"] {
            d.remove(k);
        }
        d.remove_symbol(value::DOM_MARK);
        d.set_symbol(Arc::from(show::HOST_VIEW), Value::object(view));
        d.proto = Some(proto);
    }

    /// (0029) `Error.captureStackTrace(o, above)`: the frames of the calls
    /// below the innermost call of `above` (all, without it).
    fn capture_stack(&mut self, o: &ObjectRef, above: Option<usize>) -> Result<()> {
        // (0027) The top level waiting at `await` is not running: it shows
        // as an `async` caller, as V8 shows it.
        let top_waiting = matches!(self.idle, Some(jobs::Idle::Waiting { .. })) && self.frames.len() > 1;
        // (0028) As V8's: not the frames of the constructors making it
        // (`new ValidationError` calling `super(m)`).
        let making = |f: &CallFrame| f.construct != Construct::No && matches!(&f.this_value, Some(Value::Object(t)) if t.same(o));
        let mut running: Vec<(usize, &CallFrame)> = self.frames.iter().enumerate().rev().filter(|(_, f)| !(top_waiting && f.func_index.is_none()) && !making(f)).collect();
        if let Some(fi) = above {
            if let Some(at) = running.iter().position(|(_, f)| f.func_index == Some(fi)) {
                running.drain(..=at);
            }
        }
        let mut lines: Vec<String> = Vec::new();
        // (0031) A host error's node frames, above the script's.
        let above = o.borrow().symbol(value::NODE_ABOVE).cloned();
        if let Some(Value::String(a)) = above {
            lines.extend(a.split('\n').filter(|l| !l.is_empty()).map(str::to_string));
        }
        for (k, f) in &running {
            if lines.len() >= 10 {
                break;
            }
            // (0028) The host's frames aren't shown. (0034) V8's default
            // comparison isn't, but its sort is (`at Array.sort`).
            let Some(line) = self.shown_frame(f) else {
                if f.func_index.and_then(|i| self.program.functions.get(i)).and_then(|g| g.name.as_deref()) == Some("\u{1}sortCompareDefault") {
                    if let Some(b) = self.continuations.iter().find_map(|c| match c {
                        Continuation::Task { task, callback_frame_index, .. } if callback_frame_index == k => task.shown(),
                        _ => None,
                    }) {
                        lines.push(format!("{b} (<anonymous>)"));
                    }
                }
                continue;
            };
            lines.push(line);
            // (0032) node's module loader below the module's first turn.
            if !self.top_awaited && self.program.origin.is_some() && self.program.var_names.iter().any(|n| n == crate::parser::IMPORT) && self.shown_as_top(f) {
                for l in MODULE_LOADER {
                    if lines.len() < 10 {
                        lines.push(l.to_string());
                    }
                }
                break;
            }
            // (0030) node's own below a callback it called.
            if let Some(below) = f.node_below.checked_sub(1).and_then(|i| NODE_BELOW.get(i as usize)) {
                for l in below.iter() {
                    if lines.len() < 10 {
                        lines.push(l.to_string());
                    }
                }
            }
            // (0027) A built-in that called it (`Array.map`), as V8 shows one.
            if let Some(b) = self.continuations.iter().find_map(|c| match c {
                Continuation::Task { task, callback_frame_index, .. } if callback_frame_index == k => task.shown(),
                Continuation::ArrayMap { callback_frame_index, .. } if callback_frame_index == k => Some("Array.map".to_string()),
                Continuation::ArrayForEach { callback_frame_index, .. } if callback_frame_index == k => Some("Array.forEach".to_string()),
                _ => None,
            }) {
                if lines.len() < 10 {
                    lines.push(format!("{b} (<anonymous>)"));
                }
            }
        }
        let running: Vec<&CallFrame> = running.into_iter().map(|(_, f)| f).collect();
        // (0027) Then the `async` functions waiting at `await` for the
        // outermost one running (`at async f (…)`), as V8's async stack
        // traces have them.
        if lines.len() < 10 {
            if let Some(outer) = running.last() {
                // (0031) A `.then` callback's: what waits for its derived promise.
                let outer_index = self.frames.iter().position(|f| std::ptr::eq(f, *outer));
                let derived = outer_index.and_then(|k| {
                    self.continuations.iter().find_map(|c| match c {
                        Continuation::Task { task, callback_frame_index, .. } if *callback_frame_index == k => match &**task {
                            tasks::Task::Then { derived, .. } | tasks::Task::Finally { derived, .. } => Some(derived.clone()),
                            _ => None,
                        },
                        _ => None,
                    })
                });
                let callers = match derived {
                    Some(d) => self.async_callers_of(Some(d)),
                    None => self.async_callers(outer),
                };
                for caller in callers {
                    if lines.len() >= 10 {
                        break;
                    }
                    lines.push(caller);
                }
            }
        }
        // (0029) The frames, under `name: message` as they are when the
        // `stack` accessor is first read.
        let mut frames = String::new();
        for l in lines {
            frames.push_str("\n    at ");
            frames.push_str(&l);
        }
        self.tracker.track_allocation(&self.limits)?;
        o.define_stack(Some(Value::String(Arc::from(frames.as_str()))), None);
        // (0031) The first line node writes (`RangeError [ERR_X]: …`).
        let header = o.borrow().symbol(value::NODE_HEADER).cloned();
        if let Some(Value::String(h)) = header {
            o.borrow_mut().set_symbol(Arc::from(value::ERR_STACK), Value::String(Arc::from(format!("{h}{frames}").as_str())));
        }
        Ok(())
    }

    /// (0026) `file:line:column` of a source offset (the column in UTF-16
    /// units, both 1-based), the lines counted from the script proper (see
    /// `CompiledProgram::origin`): before it, the host's prelude's.
    fn location(&self, offset: u32) -> String {
        let src = &self.program.source;
        // (0032) In a host module's file: its own lines.
        if let Some((start, _, name)) = self.file_at(offset) {
            let (start, offset) = (*start as usize, (offset as usize).min(src.len()));
            let part = src.get(start..offset).unwrap_or("");
            let line = part.matches('\n').count() + 1;
            let from = part.rfind('\n').map_or(start, |i| start + i + 1);
            let col = src.get(from..offset).map_or(0, |s| s.encode_utf16().count()) + 1;
            return format!("{name}:{line}:{col}");
        }
        let offset = (offset as usize).min(src.len());
        let before = src.get(..offset).unwrap_or("");
        let line = before.matches('\n').count() as u32 + 1;
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        let col = src.get(start..offset).map_or(0, |s| s.encode_utf16().count()) + 1;
        match &self.program.origin {
            Some((name, first, last)) if line >= *first && line <= *last => format!("{name}:{}:{col}", line - first + 1),
            Some(_) => format!("prelude:{line}:{col}"),
            None => format!("script:{line}:{col}"),
        }
    }

    /// (0028) The error as the value a `catch` would get (the VM's own one
    /// made a built-in error), with its `stack` of the frames still there.
    pub(crate) fn thrown_value(&mut self, err: &ZapcodeError) -> Result<Value> {
        Ok(match err {
            ZapcodeError::Thrown(v) => {
                if let Value::Object(o) = v {
                    if o.is_error() && !o.borrow().has_own("stack") {
                        self.set_stack(o)?;
                    }
                }
                v.clone()
            }
            e => {
                if let Some(v) = self.reason_of(e) {
                    return Ok(v);
                }
                let (name, message) = e.js_error();
                self.tracker.track_allocation(&self.limits)?;
                let made = builtins::make_error(name, &message);
                if let Value::Object(o) = &made {
                    self.set_stack(o)?;
                }
                made
            }
        })
    }

    /// (0028) A throw that leaves the call a task made (no handler inside
    /// it) when that task closes something for it (`Task::closer`): the
    /// call's frames dropped, and what the task does instead started
    /// (`Some(true)`), or the throw that wins handled (`Some(…)`, or `Err`).
    fn unwind_closing_task(&mut self, err: &ZapcodeError, min_frame_depth: usize) -> Result<Option<bool>> {
        let Some(at) = self.continuations.iter().rposition(|c| matches!(c, Continuation::Task { .. }) && c.frames().0 < self.frames.len()) else { return Ok(None) };
        let (callback, _) = self.continuations[at].frames();
        if callback < min_frame_depth {
            return Ok(None);
        }
        // Of the tasks waiting for that call (a built-in's task may wait
        // inside another's), the innermost that closes something.
        let mut found = None;
        for i in (0..=at).rev() {
            if self.continuations[i].frames().0 != callback {
                break;
            }
            if let Continuation::Task { task, .. } = &self.continuations[i] {
                if let Some(c) = task.closer() {
                    found = Some((i, c));
                    break;
                }
            }
        }
        let Some((at, closer)) = found else { return Ok(None) };
        // A handler inside the call catches it first.
        let inner = self.try_stack.iter().rev().find(|t| t.frame_depth <= self.frames.len()).is_some_and(|t| t.frame_depth > callback);
        if inner {
            return Ok(None);
        }
        let thrown = self.thrown_value(err)?;
        let base = self.frames.get(callback).map_or(self.stack.len(), |f| f.stack_base);
        self.try_stack.retain(|t| t.frame_depth <= callback);
        self.continuations.truncate(at);
        while self.frames.len() > callback {
            self.pop_call_frame();
        }
        self.stack.truncate(base);
        match closer {
            tasks::TaskCloser::Helper(src, helper) => {
                match self.close_helper_on_throw(src, helper, thrown.clone()) {
                    Ok(true) => return Ok(Some(true)),
                    Ok(false) => {}
                    // What the `return()` started raised (a generator's return).
                    Err(e2) => {
                        return match self.try_handle_error(&e2, min_frame_depth)? {
                            true => Ok(Some(true)),
                            false => Err(e2),
                        }
                    }
                }
                let e = ZapcodeError::Thrown(thrown);
                match self.try_handle_error(&e, min_frame_depth)? {
                    true => Ok(Some(true)),
                    false => Err(e),
                }
            }
            tasks::TaskCloser::Raise(raise) => {
                let e = ZapcodeError::Thrown(raise);
                match self.try_handle_error(&e, min_frame_depth)? {
                    true => Ok(Some(true)),
                    false => Err(e),
                }
            }
        }
    }

    /// (subnet patch) Drop what is above the handler `try_info`.
    fn unwind_to(&mut self, try_info: &TryInfo) {
        self.continuations.retain(|continuation| continuation.frames().0 < try_info.frame_depth);
        self.receivers.truncate(try_info.receivers_depth);
        while self.frames.len() > try_info.frame_depth {
            self.pop_call_frame();
        }
        self.stack.truncate(try_info.stack_depth);
    }

    /// (subnet patch) A generator's `return(v)` from the `yield` it waited
    /// at (or from the end of a `finally` block it ran): the next `finally`
    /// handler of its frame runs (the `catch` handlers are passed); with none
    /// left, the generator is done, and its result `{ value: v, done: true }`
    /// is what its frame gives back.
    fn generator_return(&mut self, v: Value, min_frame_depth: usize) -> Result<bool> {
        let Some(at) = self.frames.iter().rposition(|f| f.generator.is_some()) else {
            return Ok(false);
        };
        let depth = at + 1;
        if depth <= min_frame_depth {
            return Ok(false);
        }
        while let Some(t) = self.try_stack.last() {
            if t.frame_depth > self.frames.len() {
                self.try_stack.pop();
                continue;
            }
            if t.frame_depth < depth {
                break;
            }
            let t = self.try_stack.pop().expect("a handler");
            if t.finally {
                self.unwind_to(&t);
                self.push(v)?;
                self.push(Value::Int(CAUGHT_RETURN))?;
                self.current_frame_mut().ip = t.catch_ip;
                return Ok(true);
            }
        }
        self.continuations.retain(|c| c.frames().0 <= at);
        while self.frames.len() > depth {
            self.pop_call_frame();
        }
        let mut frame = self.pop_call_frame().expect("the generator's frame");
        self.stack.truncate(frame.stack_base);
        match frame.generator.take() {
            // (0021) An `async` generator's request is answered.
            Some(g) if self.is_async_gen(&g) => {
                if let Err(e) = self.async_gen_ended(&mut frame, *g, Ok(v)) {
                    return self.try_handle_error(&e, min_frame_depth);
                }
            }
            Some(g) => {
                let result = self.finish_generator(*g, v)?;
                self.push_new(result)?;
            }
            None => {
                let result = self.make_iterator_result(v, true);
                self.push_new(result)?;
            }
        }
        // A task may wait for it (0027: and one waiting for that task).
        if let Err(e) = self.process_continuations() {
            return self.try_handle_error(&e, min_frame_depth);
        }
        Ok(true)
    }

    fn peek(&self) -> Result<&Value> {
        self.stack
            .last()
            .ok_or_else(|| ZapcodeError::RuntimeError("stack underflow".to_string()))
    }

    fn current_frame(&self) -> &CallFrame {
        // Frames are always non-empty during execution (run() pushes the initial frame).
        // This is an internal invariant, not reachable by guest code.
        self.frames.last().expect("internal error: no active frame")
    }

    fn current_frame_mut(&mut self) -> &mut CallFrame {
        self.frames
            .last_mut()
            .expect("internal error: no active frame")
    }

    #[allow(dead_code)]
    fn instructions(&self) -> &[Instruction] {
        match self.current_frame().func_index {
            Some(idx) => &self.program.functions[idx].instructions,
            None => &self.program.instructions,
        }
    }

    /// Build the locals vec by binding `args` to the function's declared `params`.
    /// (subnet patch) One local per parameter, as the compiler declares
    /// them: destructuring and defaults are the function's own code.
    fn bind_params(params: &[ParamPattern], args: &[Value], local_count: usize) -> Vec<Value> {
        let mut locals = Vec::with_capacity(local_count);
        for (i, param) in params.iter().enumerate() {
            match param {
                ParamPattern::Rest(_) => {
                    let rest: Vec<Value> = args.get(i..).map(|s| s.to_vec()).unwrap_or_default();
                    locals.push(Value::array(rest));
                }
                _ => locals.push(args.get(i).cloned().unwrap_or(Value::Undefined)),
            }
        }
        locals
    }

    /// Common setup for calling a closure: inject captures, bind params, push frame.
    fn push_call_frame(
        &mut self,
        closure: &FunctionRef,
        args: &[Value],
        this_value: Option<Value>,
    ) -> Result<()> {
        self.tracker.push_frame();
        self.tracker.check_stack(&self.limits)?;

        let closure = closure.borrow();
        let func = &self.program.functions[closure.func_id.0];
        let mut locals = Self::bind_params(&func.params, args, func.local_count);
        // (0025) `arguments`: (0026) an arguments object.
        if func.uses_arguments {
            locals.push(arguments_object(args));
        }
        let is_async = func.is_async && !func.is_generator;

        // (subnet patch) An arrow's `this` is the one it was made with,
        // whatever it is called on.
        let (this_value, arrow_receiver) = if func.is_arrow {
            self.last_receiver_source = None;
            (closure.captured.get(func.captures.len()).map(CellRef::get), this_value)
        } else {
            (this_value, None)
        };

        // If this is a method call (has this_value from a receiver), transfer
        // the receiver source so we can write back mutations on return.
        let receiver_source = if this_value.is_some() && !func.is_arrow {
            self.last_receiver_source.take()
        } else {
            self.last_receiver_source = None;
            None
        };

        let mut frame = CallFrame::new(Some(closure.func_id.0), 0, locals, self.stack.len(), this_value);
        frame.receiver_source = receiver_source;
        frame.arrow_receiver = arrow_receiver;
        // (subnet patch) Its captured variables, shared, not copied.
        frame.upvalues = closure.captured.clone();
        frame.home = closure.home.clone();
        drop(closure);
        self.frames.push(frame);
        // (subnet patch) An `async` function gives a promise: rejected with
        // what is thrown out of it.
        if is_async {
            self.push_reject_boundary()?;
        }
        Ok(())
    }

    /// (subnet patch) What is thrown out of the frame on top becomes its
    /// result, a rejected promise (an `async` function's frame, a promise
    /// callback's).
    pub(crate) fn push_reject_boundary(&mut self) -> Result<()> {
        self.tracker.track_allocation(&self.limits)?;
        let stack_depth = self.current_frame().stack_base;
        self.try_stack.push(TryInfo {
            catch_ip: 0,
            frame_depth: self.frames.len(),
            stack_depth,
            receivers_depth: self.receivers.len(),
            finally: false,
            reject: true,
        });
        Ok(())
    }

    /// (subnet patch) A new rejected promise, unhandled until something
    /// handles it (`vm_error`: the reason is an error the VM raised).
    pub(crate) fn reject_promise(&mut self, reason: Value, vm_error: bool) -> Result<Value> {
        self.tracker.track_allocation(&self.limits)?;
        let p = builtins::rejected_promise(reason, vm_error);
        self.unhandled.push(p.clone());
        Ok(p)
    }

    /// (subnet patch) `p` is handled (a `.then`, `.catch`, `.finally` or
    /// `await` took it): it no longer fails the run.
    pub(crate) fn handle_promise(&mut self, p: &Value) {
        if let Value::Object(o) = p {
            self.unhandled.retain(|u| !matches!(u, Value::Object(x) if x.ptr_eq(o)));
        }
    }

    /// (subnet patch) What a rejected promise raises where it is awaited:
    /// its reason, thrown (or the VM's own error it was, again). It is handled.
    pub(crate) fn rejection(&mut self, p: &Value) -> ZapcodeError {
        self.handle_promise(p);
        match builtins::promise_state(p) {
            Some(builtins::PromiseState::Rejected(reason, vm_error)) => self.rejected(reason, vm_error),
            _ => ZapcodeError::RuntimeError("not a rejected promise".to_string()),
        }
    }

    /// (0030) What a rejection raises where it is awaited, its reason kept
    /// when it is the VM's own error (its object, with its `stack`: what a
    /// `catch` gets again, and a failure's report shows).
    pub(crate) fn rejected(&mut self, reason: Value, vm_error: bool) -> ZapcodeError {
        self.last_reason = vm_error.then(|| reason.clone());
        rejection_error(reason, vm_error)
    }

    /// (0030) The object of the VM's own error `e` that a rejection raised.
    fn reason_of(&mut self, e: &ZapcodeError) -> Option<Value> {
        let Some(Value::Object(o)) = &self.last_reason else { return None };
        if matches!(e, ZapcodeError::Thrown(_)) || e.is_uncatchable() {
            return None;
        }
        let (name, message) = e.js_error();
        let same = o.lookup_data("name").map(|v| v.to_js_string()).as_deref() == Some(name) && o.lookup_data("message").map(|v| v.to_js_string()) == Some(message);
        if same { self.last_reason.take() } else { None }
    }

    /// (subnet patch) The end of the run, with `v`: a promise is what it
    /// settled to (the host gets the value of `main()`, not a promise); a
    /// rejected promise nothing handled fails the run with its reason.
    fn complete(&mut self, v: Value) -> Result<VmState> {
        let v = match builtins::promise_state(&v) {
            Some(builtins::PromiseState::Resolved(inner)) => inner,
            Some(builtins::PromiseState::Rejected(..)) => return Err(self.rejection(&v)),
            // (subnet patch) Nothing is left that could settle it.
            Some(builtins::PromiseState::Pending) => return Err(jobs::deadlock()),
            None => v,
        };
        if let Some(p) = self.unhandled.first().cloned() {
            self.failed_unhandled = true;
            return Err(self.rejection(&p));
        }
        Ok(VmState::Complete(v))
    }

    fn run(&mut self) -> Result<VmState> {
        self.tracker.start();

        // Set up top-level frame
        self.frames.push(CallFrame::new(None, 0, Vec::new(), 0, None));

        // (0026) A regexp's match stops at the time limit too.
        crate::regress::interrupt::arm(Some(self.limits.time_limit_ms + 1));
        let state = self.execute();
        crate::regress::interrupt::arm(None);
        let state = self.interval_note(state);
        let state = self.failure_report(state);
        self.check_escaping(state)
    }

    fn execute(&mut self) -> Result<VmState> {
        loop {
            // Resource checks
            self.tracker.check_time(&self.limits)?;

            // (subnet patch) The top level waits or has ended: microtasks run.
            if self.idle.is_some() && self.frames.len() == 1 {
                match self.idle_step() {
                    Some(state) => return state,
                    None => continue,
                }
            }

            let frame = self
                .frames
                .last()
                .ok_or_else(|| ZapcodeError::RuntimeError("no active call frame".to_string()))?;
            let instructions = match frame.func_index {
                Some(idx) => &self.program.functions[idx].instructions,
                None => &self.program.instructions,
            };

            if frame.ip >= instructions.len() {
                // End of function/program
                if self.frames.len() <= 1 {
                    // Top-level: return last value on stack or undefined
                    let result = if self.stack.is_empty() {
                        Value::Undefined
                    } else {
                        self.stack.pop().unwrap_or(Value::Undefined)
                    };
                    // (subnet patch) Microtasks run first.
                    self.begin_end(result);
                    continue;
                } else {
                    // Return from function
                    self.fall_off()?;
                    // Check if a continuation callback just completed
                    // (subnet patch: what it raises may be caught).
                    if let Err(err) = self.process_continuations() {
                        if !self.try_handle_error(&err, self.idle_floor())? && !self.fatal_hook(&err, None)? {
                            return Err(err);
                        }
                    }
                    continue;
                }
            }

            let instr = instructions[frame.ip].clone();
            // After dispatch, check if a continuation callback returned
            // (via Return instruction or ip overflow).
            // (0025) Every continuation whose call is done goes on (a task
            // waiting for a built-in that ran a task of its own too).
            let result = match self.dispatch(instr) {
                Ok(None) => self.process_continuations().map(|_| None),
                r => r,
            };

            match result {
                Ok(Some(state)) => return Ok(state),
                Ok(None) => {}
                Err(err) => {
                    // (0031) Or the host's `__fatal`'s (a callback of the loop's).
                    if !self.try_handle_error(&err, self.idle_floor())? && !self.fatal_hook(&err, None)? {
                        return Err(err);
                    }
                }
            }
        }
    }

    /// (subnet patch) The running frame ends without a `return` (the
    /// compiler ends every function with one, so this is a backstop): a
    /// constructor gives its `this`, a generator `{ value: undefined, done:
    /// true }`, anything else `undefined`.
    fn fall_off(&mut self) -> Result<()> {
        let mut frame = self.pop_call_frame().expect("a frame");
        self.stack.truncate(frame.stack_base);
        if let Some(g) = frame.generator.take() {
            if self.is_async_gen(&g) {
                return self.async_gen_ended(&mut frame, *g, Ok(Value::Undefined));
            }
            let result = self.finish_generator(*g, Value::Undefined)?;
            return self.push_new(result);
        }
        if frame.func_index.is_some_and(|i| self.program.functions[i].is_async) {
            if self.async_frame_ended(&frame, Ok(Value::Undefined))? {
                return Ok(());
            }
            return self.push_new(builtins::make_resolved_promise(Value::Undefined));
        }
        match frame.this_value {
            Some(this_val) if frame.construct != Construct::No => self.push(this_val),
            _ => self.push(Value::Undefined),
        }
    }

    /// Process the top continuation if the current frame depth indicates a callback
    /// has returned. Returns `true` if a continuation was processed (caller should
    /// `continue` the execute loop).
    /// (0025) `process_continuation` while one goes on.
    fn process_continuations(&mut self) -> Result<bool> {
        let mut any = false;
        while self.process_continuation()? {
            any = true;
        }
        Ok(any)
    }

    fn process_continuation(&mut self) -> Result<bool> {
        let cont = match self.continuations.last() {
            Some(c) => c,
            None => return Ok(false),
        };

        // Check if the callback's specific frame has been popped — only then
        // has the callback returned. This avoids false triggers when inner
        // helper functions return to the same depth.
        let (callback_frame_index, caller_frame_depth) = cont.frames();

        // The callback frame is still active — not done yet
        if self.frames.len() > callback_frame_index {
            return Ok(false);
        }

        // Guard against stale continuations on stack unwinds — we must be
        // back at the original caller's frame depth.
        if self.frames.len() != caller_frame_depth {
            return Ok(false);
        }

        // The callback just returned — collect its result from the stack.
        // The compiler always emits PushUndefined+Return for implicit returns,
        // so an empty stack here indicates a VM bug.
        let callback_result = self.pop()?;

        // (subnet patch) A task goes on with what its call returned.
        if matches!(self.continuations.last(), Some(Continuation::Task { .. })) {
            if let Some(Continuation::Task { task, .. }) = self.continuations.pop() {
                self.drive_task(*task, Some(callback_result))?;
            }
            return Ok(true);
        }

        // (subnet patch) An `async` callback's result is its promise, as
        // in JavaScript (it was unwrapped when it had settled).
        // Pop the continuation, take ownership to avoid cloning results
        let cont = self.continuations.pop().unwrap();

        match cont {
            Continuation::ArrayMap {
                callback,
                source,
                mut results,
                next_index,
                caller_frame_depth,
                ..
            } => {
                results.push(callback_result);
                let next = next_index + 1;

                if next < source.len() {
                    // Set up next callback call
                    let item = source[next].clone();
                    let closure = match &callback {
                        Value::Function(c) => c.clone(),
                        _ => unreachable!("callback validated at start"),
                    };
                    self.push_call_frame(&closure, &[item, Value::Int(next as i64)], None)?;
                    let new_frame_index = self.frames.len() - 1;
                    // Push updated continuation back
                    self.continuations.push(Continuation::ArrayMap {
                        callback,
                        source,
                        results,
                        next_index: next,
                        caller_frame_depth,
                        callback_frame_index: new_frame_index,
                    });
                    Ok(true)
                } else {
                    // All done — push final array, no clone needed
                    self.push_new(Value::array(results))?;
                    Ok(true)
                }
            }
            Continuation::ArrayForEach {
                callback,
                source,
                next_index,
                caller_frame_depth,
                ..
            } => {
                let next = next_index + 1;

                if next < source.len() {
                    let item = source[next].clone();
                    let closure = match &callback {
                        Value::Function(c) => c.clone(),
                        _ => unreachable!("callback validated at start"),
                    };
                    self.push_call_frame(&closure, &[item, Value::Int(next as i64)], None)?;
                    let new_frame_index = self.frames.len() - 1;
                    self.continuations.push(Continuation::ArrayForEach {
                        callback,
                        source,
                        next_index: next,
                        caller_frame_depth,
                        callback_frame_index: new_frame_index,
                    });
                    Ok(true)
                } else {
                    self.push(Value::Undefined)?;
                    Ok(true)
                }
            }
            Continuation::Task { .. } => unreachable!("tasks went on above"),
        }
    }

    /// (subnet patch) In a nested loop that runs down to `floor` frames: go
    /// on with a continuation started inside it whose call returned.
    fn continue_above(&mut self, floor: usize) -> Result<()> {
        if self.continuations.last().is_some_and(|c| c.frames().1 > floor) {
            self.process_continuation()?;
        }
        Ok(())
    }

    /// Call a function value with the given arguments and run it to completion.
    /// Returns the function's return value.
    ///
    /// This drives a *nested* `execute` loop, so it recurses on the native
    /// stack once per level. `max_stack_depth` counts VM frames and is far
    /// too coarse to bound that — 512 nested loops overflow a 1 MB thread
    /// stack, and a native overflow is an uncatchable abort — so nesting here
    /// carries its own, much smaller budget.
    ///
    /// (subnet patch) With a `this`: a getter run where a value is needed at
    /// once (`DestructureObject`, which the compiler no longer emits). Every
    /// other call (array callbacks, getters, setters, promise callbacks,
    /// generators' bodies) runs as a call of the loop.
    #[inline(never)]
    fn call_method_internal(&mut self, callee: &Value, this: Option<Value>, args: Vec<Value>) -> Result<Value> {
        self.native_call_depth += 1;
        if self.native_call_depth > MAX_NATIVE_CALL_DEPTH {
            self.native_call_depth -= 1;
            return Err(ZapcodeError::StackOverflow(self.native_call_depth));
        }
        let result = self.call_function_nested(callee, this, args);
        self.native_call_depth -= 1;
        result
    }

    fn call_function_nested(&mut self, callee: &Value, this: Option<Value>, args: Vec<Value>) -> Result<Value> {
        let closure = match callee {
            Value::Function(c) => c.clone(),
            other => {
                return Err(ZapcodeError::TypeError(format!(
                    "{} is not a function",
                    other.to_js_string()
                )));
            }
        };

        let target_frame_depth = self.frames.len();
        self.last_receiver_source = None;
        self.push_call_frame(&closure, &args, this)?;

        // Run until the new frame returns
        loop {
            self.tracker.check_time(&self.limits)?;

            let frame = self
                .frames
                .last()
                .ok_or_else(|| ZapcodeError::RuntimeError("no active call frame".to_string()))?;
            let instructions = match frame.func_index {
                Some(idx) => &self.program.functions[idx].instructions,
                None => &self.program.instructions,
            };

            if frame.ip >= instructions.len() {
                // End of function without explicit return
                if self.frames.len() > target_frame_depth + 1 {
                    // Inner function ended, pop and continue
                    self.fall_off()?;
                    continue;
                } else {
                    // Our target function ended
                    self.pop_call_frame();
                    return Ok(Value::Undefined);
                }
            }

            let instr = instructions[frame.ip].clone();
            // (subnet patch) Continuations started inside go on here too.
            let result = match self.dispatch(instr) {
                Ok(None) => self.continue_above(target_frame_depth).map(|_| None),
                r => r,
            };

            match result {
                Ok(Some(VmState::Complete(val))) => {
                    // A return happened that completed the top-level program.
                    // This shouldn't happen inside a callback but handle gracefully.
                    return Ok(val);
                }
                // (subnet patch) What still runs here may not suspend.
                Ok(Some(VmState::Suspended { .. })) => {
                    return Err(ZapcodeError::RuntimeError(
                        "cannot suspend inside a getter run while destructuring".to_string(),
                    ));
                }
                Ok(None) => {
                    // Check if the frame was popped by a Return instruction
                    if self.frames.len() == target_frame_depth {
                        // The function returned; return value is on the stack
                        return Ok(self.pop().unwrap_or(Value::Undefined));
                    }
                }
                Err(err) => {
                    if !self.try_handle_error(&err, target_frame_depth)? {
                        return Err(err);
                    }
                    // (subnet patch) The function's frame itself may have
                    // ended so (an `async` one's throw, its rejected promise).
                    if self.frames.len() == target_frame_depth {
                        return Ok(self.pop().unwrap_or(Value::Undefined));
                    }
                }
            }
        }
    }

    /// Check if a callback value is an async function that might suspend.
    fn is_async_callback(&self, callback: &Value) -> bool {
        if let Value::Function(closure) = callback {
            if let Some(func) = self.program.functions.get(closure.func_id().0) {
                return func.is_async;
            }
        }
        false
    }

    /// Start a continuation-based `.map()` call: push the continuation and set up
    /// the first callback invocation. Returns `None` to signal that the main
    /// `execute()` loop should drive the iteration.
    fn start_continuation_map(
        &mut self,
        callback: Value,
        arr: Vec<Value>,
    ) -> Result<Option<Value>> {
        if arr.is_empty() {
            return Ok(Some(Value::array(Vec::new())));
        }

        // Validate callback type BEFORE pushing continuation
        let closure = match &callback {
            Value::Function(c) => c.clone(),
            _ => {
                return Err(ZapcodeError::TypeError(
                    "map callback is not a function".to_string(),
                ))
            }
        };

        let caller_frame_depth = self.frames.len();
        let first_item = arr[0].clone();

        self.push_call_frame(&closure, &[first_item, Value::Int(0)], None)?;
        let callback_frame_index = self.frames.len() - 1;

        self.continuations.push(Continuation::ArrayMap {
            callback,
            source: arr,
            results: Vec::new(),
            next_index: 0,
            caller_frame_depth,
            callback_frame_index,
        });

        Ok(None) // Signal: continuation in progress
    }

    /// Start a continuation-based `.forEach()` call.
    fn start_continuation_foreach(
        &mut self,
        callback: Value,
        arr: Vec<Value>,
    ) -> Result<Option<Value>> {
        if arr.is_empty() {
            return Ok(Some(Value::Undefined));
        }

        // Validate callback type BEFORE pushing continuation
        let closure = match &callback {
            Value::Function(c) => c.clone(),
            _ => {
                return Err(ZapcodeError::TypeError(
                    "forEach callback is not a function".to_string(),
                ))
            }
        };

        let caller_frame_depth = self.frames.len();
        let first_item = arr[0].clone();

        self.push_call_frame(&closure, &[first_item, Value::Int(0)], None)?;
        let callback_frame_index = self.frames.len() - 1;

        self.continuations.push(Continuation::ArrayForEach {
            callback,
            source: arr,
            next_index: 0,
            caller_frame_depth,
            callback_frame_index,
        });

        Ok(None)
    }

    /// Execute an array callback method (map, filter, reduce, forEach, etc.)
    /// Returns `Ok(Some(value))` if the method completed synchronously, or
    /// `Ok(None)` if it has pushed its result or started (subnet patch: a
    /// plain callback runs as a task, each call a call of the loop, so it may
    /// suspend; an async one of `map`/`forEach` as the continuation it was).
    /// `target`: the array itself (sorted in place; the callbacks' third
    /// argument).
    fn execute_array_callback_method(
        &mut self,
        arr: Vec<Value>,
        target: Option<ArrayRef>,
        method: &str,
        all_args: Vec<Value>,
    ) -> Result<Option<Value>> {
        // (0024) `findLast`, `findLastIndex`, `reduceRight`: from the end;
        // `toSorted`: a sorted copy.
        let (method, reversed) = match method {
            "findLast" => ("find", true),
            "findLastIndex" => ("findIndex", true),
            "reduceRight" => ("reduce", true),
            "toSorted" => ("sort", false),
            m => (m, false),
        };
        let mut arr = arr;
        if reversed {
            arr.reverse();
        }
        let mut callback = all_args.first().cloned().unwrap_or(Value::Undefined);
        // (0034) Items that convert by code of their own (a `toString`) or
        // can't (symbols): V8's default comparison, which converts both of
        // a pair at each comparison, in TimSort's order.
        if method == "sort" && matches!(callback, Value::Undefined) && arr.iter().any(|v| needs_prim(v) || matches!(v, Value::Symbol(_))) {
            let full = format!("{}sortCompareDefault", crate::compiler::ARRAY_GENERIC_PREFIX);
            if let Some(idx) = self.program.functions.iter().position(|f| f.name.as_deref() == Some(full.as_str())) {
                callback = Value::function(Closure::new(FunctionId(idx), Vec::new()));
            }
        }
        // (0025) The default order: as strings, by UTF-16 units (stable),
        // `undefined`s then holes last.
        if method == "sort" && matches!(callback, Value::Undefined) {
            let (mut items, m) = tasks::Merge::start(arr, target.is_none() || reversed);
            let mut keyed: Vec<(String, Value)> = items.drain(..).map(|v| (v.to_js_string(), v)).collect();
            keyed.sort_by(|a, b| crate::utf16::cmp(&a.0, &b.0));
            let sorted = m.finish_items(keyed.into_iter().map(|(_, v)| v).collect());
            return Ok(Some(Value::array(sorted)));
        }
        if method == "sort" && !is_callable(&callback) {
            return Err(ZapcodeError::TypeError(format!("The comparison function must be either a function or undefined: {}", callback.to_js_string())));
        }
        // (0025) Any other method takes an `async` callback as JavaScript
        // does: what it returns is a promise (`reduce` chains them).
        if self.is_async_callback(&callback) && matches!(method, "map" | "forEach") && self.pending_typed.is_none() {
            return match method {
                "map" => self.start_continuation_map(callback, arr),
                _ => self.start_continuation_foreach(callback, arr),
            };
        }
        let Some(kind) = tasks::EachKind::of(method) else {
            return Err(ZapcodeError::TypeError(format!("Unknown array callback method: {}", method)));
        };

        if !is_callable(&callback) {
            return Err(ZapcodeError::TypeError(not_callable(&callback)));
        }
        let mut acc = None;
        let mut start = 0;
        if kind == tasks::EachKind::Reduce {
            match all_args.get(1).cloned() {
                Some(init) => acc = Some(init),
                // (0025) The first element that is no hole.
                None => match arr.iter().position(|v| !matches!(v, Value::Hole)) {
                    Some(p) => {
                        acc = Some(arr[p].clone());
                        start = p + 1;
                    }
                    None => return Err(ZapcodeError::TypeError("Reduce of empty array with no initial value".to_string())),
                },
            }
        }
        let this = match kind {
            tasks::EachKind::Reduce | tasks::EachKind::Sort => Value::Undefined,
            _ => all_args.get(1).cloned().unwrap_or(Value::Undefined),
        };
        let each = tasks::Each {
            kind,
            callback,
            this,
            items: arr,
            keys: Vec::new(),
            source: target.clone().map_or(Value::Undefined, Value::Array),
            target: if kind == tasks::EachKind::Sort { target } else { None },
            i: start,
            j: 0,
            acc,
            out: Vec::new(),
            waiting: false,
            reversed,
            merge: None,
            typed: self.pending_typed.take(),
            typed_proto: self.pending_typed_proto.take(),
            species: None,
            made: None,
            constructing: false,
            
        };
        // (0026) A subclass's species, made first (a constructor of its own runs).
        let mut each = each;
        if let Some(c) = self.from_species.take().filter(|_| each.kind == tasks::EachKind::Map) {
            match &c {
                Value::Object(co) if subclass::has_own_constructor(co) => each.species = Some((c.clone(), each.items.len())),
                _ => {
                    if let Some(p) = subclass::class_proto(&c) {
                        each.made = Some(self.subclass_instance("Array", &Value::Object(p))?);
                    }
                }
            }
        }
        if matches!(each.kind, tasks::EachKind::Map | tasks::EachKind::Filter | tasks::EachKind::FlatMap) && each.typed.is_none() && each.made.is_none() && each.species.is_none() && subclass::custom_proto(&each.source).is_some() {
            let len = if each.kind == tasks::EachKind::Map { each.items.len() } else { 0 };
            match self.species_of(&each.source)? {
                subclass::Species::Construct(c) => each.species = Some((c, len)),
                subclass::Species::Plain => each.source_species_plain(),
                subclass::Species::Proto(_) => {}
            }
        }
        self.drive_task(Task::each(each), None)?;
        Ok(None)
    }

    /// (subnet patch) Close the iterator `it` (a `for … of` left early): a
    /// script's iterator's `return()` is called, if it has one (a call of
    /// the loop, what it returns dropped), a generator is returned (its
    /// `finally` blocks run); a built-in iterator has nothing to close.
    fn iter_close(&mut self, it: Value) -> Result<()> {
        self.iter_close_then(it, Vec::new(), false)
    }

    /// (subnet patch) As `iter_close`, then `then` pushed. (0023) `check`:
    /// left normally, so what `return()` gives must be an object.
    fn iter_close_then(&mut self, it: Value, then: Vec<Value>, check: bool) -> Result<()> {
        let source = match &it {
            Value::Object(o) => match o.borrow_mut().iterator_mut() {
                Some(state) if state.is_custom() => std::mem::take(&mut state.source),
                _ => Value::Undefined,
            },
            _ => Value::Undefined,
        };
        let ret = match &source {
            Value::Generator(_) => builtin_method("__generator__", "return"),
            Value::Object(src) => match lookup(src, "return") {
                Found::Data(f) if is_callable(&f) => f,
                _ => Value::Undefined,
            },
            _ => Value::Undefined,
        };
        if matches!(ret, Value::Undefined) {
            for v in then {
                self.push(v)?;
            }
            return Ok(());
        }
        let call = Pending::new(ret, source, Vec::new());
        self.drive_task(if check { Task::close(call, then) } else { Task::call(call, then) }, None)
    }

    /// `.then()`, `.catch()`, `.finally()` on a promise.
    /// (0020) A new promise, pending; the callback runs as a microtask once
    /// the promise has settled (at once queued, if it has), as a call of the
    /// loop (a task), so it may make a tool call; its result resolves the
    /// new promise, what it throws rejects it. The promise it was called on
    /// is handled.
    fn execute_promise_method(
        &mut self,
        promise: Value,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Option<Value>> {
        if builtins::promise_state(&promise).is_none() {
            // (0028) As V8 words it.
            return Err(ZapcodeError::TypeError(match method {
                "then" => format!("Method Promise.prototype.then called on incompatible receiver {}", match &promise {
                    Value::Object(_) | Value::Array(_) | Value::Map(_) => "#<Object>".to_string(),
                    v => v.to_js_string(),
                }),
                "finally" if !matches!(promise, Value::Object(_) | Value::Array(_) | Value::Map(_) | Value::Function(_)) => "Promise.prototype.finally called on non-object".to_string(),
                _ => "undefined is not a function".to_string(),
            }));
        }
        let mut args = args.into_iter();
        let first = args.next().unwrap_or(Value::Undefined);
        let second = args.next().unwrap_or(Value::Undefined);
        let derived = self.new_pending()?;
        // (0026) A subclass's promise makes one of its own.
        if let Some(p) = subclass::species_proto(&promise) {
            subclass::set_proto_of(&derived, &p);
        }
        let reaction = match method {
            "then" => Reaction::Then { fulfilled: first, rejected: second, derived: derived.clone() },
            "catch" => Reaction::Then { fulfilled: Value::Undefined, rejected: first, derived: derived.clone() },
            "finally" => Reaction::Finally { f: first, derived: derived.clone() },
            _ => return Err(ZapcodeError::TypeError(format!("promise.{method} is not a function"))),
        };
        self.react(&promise, reaction)?;
        Ok(Some(derived))
    }

    /// (subnet patch) `Promise.resolve`, `Promise.reject`, `Promise.all`,
    /// `Promise.allSettled`, `Promise.race`.
    fn promise_static(&mut self, method: &str, args: Vec<Value>) -> Result<Option<Value>> {
        let arg = args.into_iter().next().unwrap_or(Value::Undefined);
        let items = |arg: &Value| match arg {
            Value::Array(a) => Ok(a.to_vec()),
            other => other.iterable_items().ok_or_else(|| ZapcodeError::TypeError(format!("{} is not iterable", other.type_name()))),
        };
        Ok(Some(match method {
            "resolve" => self.promise_of(arg)?,
            "reject" => self.reject_promise(arg, false)?,
            "all" => self.promise_all(items(&arg)?, false)?,
            "allSettled" => self.promise_all(items(&arg)?, true)?,
            "race" => self.promise_race(items(&arg)?)?,
            "any" => self.promise_any(items(&arg)?)?,
            // (0025) `Promise.withResolvers()`.
            "withResolvers" => {
                let p = self.new_pending()?;
                let (resolve, reject, _) = self.settlers(&p)?;
                let mut o = IndexMap::new();
                o.insert(Arc::from("promise"), p);
                o.insert(Arc::from("resolve"), resolve);
                o.insert(Arc::from("reject"), reject);
                Value::object(o)
            }
            _ => return Ok(None),
        }))
    }

    /// (subnet patch) `new Promise(executor)`: the executor is called at
    /// once with the promise's `resolve` and `reject` (a call of the loop:
    /// it may make a tool call); what it throws rejects the promise.
    fn construct_promise(&mut self, args: Vec<Value>) -> Result<()> {
        let executor = args.into_iter().next().unwrap_or(Value::Undefined);
        if !is_callable(&executor) {
            return Err(ZapcodeError::TypeError(format!("Promise resolver {} is not a function", executor.to_js_string())));
        }
        let p = self.new_pending()?;
        let (resolve, reject, pair) = self.settlers(&p)?;
        self.last_receiver = None;
        self.drive_task(Task::executor(Pending::new(executor, Value::Undefined, vec![resolve, reject]), p, pair), None)
    }

    /// What `for … of` iterates `val` with, pushed. (0023) What is not
    /// iterable is a `TypeError`: `msg`, or V8's naming the value.
    fn op_get_iterator(&mut self, val: Value, msg: Option<String>) -> Result<()> {
        // (0026) A proxy of an array: its target's items.
        let val = proxied_array(val);
        // (0027) A string's wrapper: its string's characters.
        let val = match builtins::unboxed(&val) {
            Some(s @ Value::String(_)) if tasks::script_iterator_fn(&val).is_none() => s,
            _ => val,
        };
        match val {
            // (0036) A subclass's own iterator: called (a call of the loop).
            Value::Array(_) | Value::Map(_) if tasks::script_iterator_fn(&val).is_some() => self.drive_task(Task::iter_get(val), None)?,
            Value::Array(arr) => {
                // Push an iterator object: [array, index]. It holds
                // the array by reference and deepens nothing the
                // guest can reach, so it is not re-measured.
                let iter_obj = Value::array(vec![Value::Array(arr), Value::Int(0)]);
                self.push(iter_obj)?;
            }
            Value::String(s) => {
                let chars: Vec<Value> = crate::utf16::point_strs(&s).into_iter().map(|c| Value::String(Arc::from(c))).collect();
                let iter_obj = Value::array(vec![Value::array(chars), Value::Int(0)]);
                self.push_new(iter_obj)?;
            }
            // (subnet patch) A Set's values, a Map's [key, value]
            // pairs, live (entries added in the loop are visited).
            Value::Map(m) => {
                let is_set = m.borrow().is_set;
                let kind = if is_set { IterKind::Values } else { IterKind::Entries };
                self.push_new(Value::iterator(Value::Map(m), kind))?;
            }
            // (subnet patch) An iterator is its own.
            Value::Object(ref o) if o.borrow().is_iterator() => self.push(val)?,
            // (0025) A typed array's elements, URLSearchParams' pairs.
            Value::Object(ref o) if matches!(o.borrow().ext(), Some(value::Ext::View { kind, .. }) if kind.as_ref() != "DataView") => {
                // (0032) Not of a detached buffer.
                if binary::view_detached(&val) {
                    return Err(binary::detached_error("%TypedArray%.prototype.values"));
                }
                let items = binary::typed_items(&val).unwrap_or_default();
                self.push_new(Value::iterator(Value::array(items), IterKind::Values))?;
            }
            Value::Object(ref o) if matches!(o.borrow().ext(), Some(value::Ext::Params { .. })) => {
                let it = web::params_call(o, "entries", &[]).unwrap_or_default();
                self.push_new(it)?;
            }
            // (0021) An `async` generator is iterated by `for await`.
            Value::Generator(ref g) if self.is_async_gen(g) => return Err(not_iterable(&val, msg)),
            Value::Generator(_) => {
                let iter_obj = self.loop_iterator(val)?;
                self.push_new(iter_obj)?;
            }
            // (subnet patch) A script's iterable: `[Symbol.iterator]()`,
            // a call of the loop.
            Value::Object(_) if tasks::script_iterator_fn(&val).is_some() => self.drive_task(Task::iter_get(val), None)?,
            _ => return Err(not_iterable(&val, msg)),
        }
        Ok(())
    }

    /// (subnet patch) `yield*`: the inner iterator `it`'s `next(v)`,
    /// `throw(v)` or `return(v)` (`how`), its result pushed (a call of the
    /// loop, where it is a script's iterator or a generator). Without a
    /// `return()`, the outer generator returns `v`; without a `throw()`, the
    /// inner iterator is closed and a `TypeError` thrown.
    fn delegate_call(&mut self, it: Value, how: &str, v: Value) -> Result<()> {
        // (0021) An async generator's `yield*` keeps an async generator as it is.
        let it = match it {
            g @ Value::Generator(_) => {
                self.tracker.track_allocation(&self.limits)?;
                Value::Object(ObjectRef::new(ObjectData::with_kind(
                    IndexMap::new(),
                    ObjectKind::Iterator(Box::new(IterState::custom(g, builtin_method("__generator__", "next")))),
                )))
            }
            other => other,
        };
        let Value::Object(o) = &it else {
            return Err(ZapcodeError::TypeError(format!("{} is not an iterator", it.to_js_string())));
        };
        let (custom, source, next) = match o.borrow().kind() {
            ObjectKind::Iterator(st) => (st.is_custom(), st.source.clone(), st.next.clone()),
            _ => return Err(ZapcodeError::TypeError(format!("{} is not an iterator", it.to_js_string()))),
        };
        let no_throw = || builtins::make_error("TypeError", "The iterator does not provide a 'throw' method");
        if !custom {
            return match how {
                "next" => {
                    let item = o.borrow_mut().iterator_mut().and_then(IterState::next_item);
                    let done = item.is_none();
                    let r = self.make_iterator_result(item.unwrap_or_default(), done);
                    self.push_new(r)
                }
                "return" => {
                    let r = self.make_iterator_result(v, true);
                    self.push_new(r)
                }
                _ => Err(ZapcodeError::Thrown(no_throw())),
            };
        }
        let method = |name: &str| match &source {
            Value::Generator(_) => builtin_method("__generator__", name),
            Value::Object(src) => match lookup(src, name) {
                Found::Data(f) if is_callable(&f) => f,
                _ => Value::Undefined,
            },
            _ => Value::Undefined,
        };
        let f = match how {
            "next" => next.unwrap_or_default(),
            _ => method(how),
        };
        if matches!(f, Value::Undefined) {
            return match how {
                "return" => {
                    let r = self.make_iterator_result(v, true);
                    self.push_new(r)
                }
                "throw" => match method("return") {
                    Value::Undefined => Err(ZapcodeError::Thrown(no_throw())),
                    ret => self.drive_task(Task::raise(Pending::new(ret, source, Vec::new()), no_throw()), None),
                },
                _ => Err(ZapcodeError::TypeError("the iterator's next is not a function".to_string())),
            };
        }
        self.drive_task(Task::get(Pending::new(f, source, vec![v])), None)
    }

    fn alloc_generator_id(&mut self) -> u64 {
        let id = self.next_generator_id;
        self.next_generator_id += 1;
        id
    }

    /// (subnet patch) Resume the generator `id` (`next(v)`, `return(v)`,
    /// `throw(v)`): its body runs as a frame of the loop (so it may make a
    /// tool call, and the run suspend and resume from bytes), not in a nested
    /// loop of its own; its `yield` (or its return) gives the frame's result,
    /// `{ value, done }`, to whoever resumed it. While it runs it is out of
    /// the registry (in its frame), so resuming it from inside reads as done.
    /// (0021) `boundary`: an `async` generator's, whose frame rejects its
    /// request's promise with what is thrown out of it.
    fn resume_generator(&mut self, id: u64, how: Resume, boundary: bool) -> Result<Resumed> {
        let gen_key = format!("__gen_{}", id);
        let gen_obj = match self.globals.remove(&gen_key) {
            Some(Value::Generator(g)) if !g.done => g,
            _ => {
                return match how {
                    Resume::Next(_) => Ok(Resumed::Done(self.make_iterator_result(Value::Undefined, true))),
                    Resume::Return(v) => Ok(Resumed::Done(self.make_iterator_result(v, true))),
                    Resume::Throw(v) => Err(ZapcodeError::Thrown(v)),
                };
            }
        };
        let mut gen_obj = gen_obj;
        let func_idx = gen_obj.func_id.0;
        let suspended = gen_obj.suspended.take();
        let has_handlers = self.generator_try_handlers.contains_key(&gen_obj.id);
        match (suspended, how) {
            // Not started, or waiting outside any `try`: done at once.
            (None, Resume::Return(v)) => Ok(Resumed::Done(self.finish_generator(gen_obj, v)?)),
            (Some(_), Resume::Return(v)) if !has_handlers => Ok(Resumed::Done(self.finish_generator(gen_obj, v)?)),
            (None, Resume::Throw(v)) => {
                self.finish_generator(gen_obj, Value::Undefined)?;
                Err(ZapcodeError::Thrown(v))
            }
            (None, Resume::Next(_)) => {
                let func = &self.program.functions[func_idx];
                self.tracker.push_frame();
                self.tracker.check_stack(&self.limits)?;
                // (subnet patch) Its arguments bound as a call's are.
                let mut locals = Self::bind_params(&func.params, &gen_obj.args, func.local_count);
                if func.uses_arguments {
                    locals.push(arguments_object(&gen_obj.args));
                }
                let mut frame = CallFrame::new(Some(func_idx), 0, locals, self.stack.len(), gen_obj.this_value());
                frame.upvalues = gen_obj.captured.clone();
                frame.generator = Some(Box::new(gen_obj));
                self.frames.push(frame);
                if boundary {
                    self.push_reject_boundary()?;
                }
                Ok(Resumed::Running(None))
            }
            (Some(suspended), how) => {
                let handler_count = self.generator_try_handlers.get(&gen_obj.id).map_or(0, Vec::len);
                self.tracker.track_allocations(&self.limits, handler_count)?;
                self.tracker.push_frame();
                self.tracker.check_stack(&self.limits)?;
                let stack_base = self.stack.len();
                for val in &suspended.stack {
                    self.push(val.clone())?;
                }
                let raise = match how {
                    Resume::Next(arg) => {
                        self.push(arg)?;
                        None
                    }
                    Resume::Throw(v) => Some(ZapcodeError::Thrown(v)),
                    Resume::Return(v) => Some(ZapcodeError::GeneratorReturn(v)),
                };
                let gen_id = gen_obj.id;
                let mut frame = CallFrame::new(Some(func_idx), suspended.ip, suspended.locals, stack_base, gen_obj.this_value());
                frame.cells = suspended.cells;
                frame.upvalues = gen_obj.captured.clone();
                frame.generator = Some(Box::new(gen_obj));
                self.frames.push(frame);
                if boundary {
                    self.push_reject_boundary()?;
                }
                let frame_depth = self.frames.len();
                if let Some(handlers) = self.generator_try_handlers.remove(&gen_id) {
                    let receivers_depth = self.receivers.len();
                    self.try_stack.extend(handlers.into_iter().map(|handler| TryInfo {
                        catch_ip: handler.catch_ip,
                        frame_depth,
                        stack_depth: stack_base + handler.stack_offset,
                        receivers_depth,
                        finally: handler.finally,
                        reject: false,
                    }));
                }
                Ok(Resumed::Running(raise))
            }
        }
    }

    /// (subnet patch) `yield v` in a generator's frame: the generator waits
    /// here (in the registry: its frame's ip, locals, cells, operands and
    /// handlers), and its frame gives `{ value: v, done: false }`.
    fn op_yield(&mut self) -> Result<()> {
        let Some(mut gen_obj) = self.current_frame_mut().generator.take() else {
            return Err(ZapcodeError::RuntimeError("yield can only be used inside a generator function".to_string()));
        };
        let frame_depth = self.frames.len();
        let frame_stack_base = self.current_frame().stack_base;
        let handler_count = self.try_stack.iter().filter(|t| t.frame_depth == frame_depth && !t.reject).count();
        let frame_stack_len = self.stack.len().saturating_sub(frame_stack_base + 1);
        let map_entry_count = usize::from(handler_count > 0);
        self.tracker.track_allocations(&self.limits, handler_count.saturating_add(frame_stack_len).saturating_add(map_entry_count))?;
        let yielded_value = self.pop()?;
        let try_handlers: Vec<SuspendedTryHandler> = self
            .try_stack
            .iter()
            // (0021) An `async` generator's boundary is pushed anew each time.
            .filter(|t| t.frame_depth == frame_depth && !t.reject)
            .map(|t| SuspendedTryHandler {
                catch_ip: t.catch_ip,
                stack_offset: t.stack_depth.saturating_sub(frame_stack_base),
                finally: t.finally,
            })
            .collect();
        let mut frame = self.pop_call_frame().expect("the generator's frame");
        let frame_stack: Vec<Value> = self.stack.drain(frame.stack_base..).collect();
        let async_gen = self.is_async_gen(&gen_obj);
        let gen_id = gen_obj.id;
        if try_handlers.is_empty() {
            self.generator_try_handlers.remove(&gen_obj.id);
        } else {
            self.generator_try_handlers.insert(gen_obj.id, try_handlers);
        }
        gen_obj.suspended = Some(SuspendedFrame {
            ip: frame.ip,
            locals: std::mem::take(&mut frame.locals),
            cells: std::mem::take(&mut frame.cells),
            stack: frame_stack,
        });
        gen_obj.done = false;
        self.store_generator(*gen_obj)?;
        let result = self.make_iterator_result(yielded_value, false);
        // (0021) An `async` generator's request is answered.
        if async_gen {
            self.tracker.track_allocation(&self.limits)?;
            return self.async_gen_step(&mut frame, gen_id, builtins::PromiseState::Resolved(result));
        }
        self.push_new(result)
    }

    /// Store generator state back into the globals registry.
    /// For done generators, the key is removed to prevent unbounded growth.
    /// Park a suspended generator in the registry it is looked up from.
    ///
    /// Wrapping a frame's locals and operand stack in a `GeneratorObject` adds
    /// a level to each of them, and this is the one place a value becomes
    /// reachable without passing `push_new` — so it admits here instead.
    /// Without it a generator that suspends over already-deep values could sit
    /// in `globals` one level past the cap.
    fn store_generator(&mut self, gen_obj: GeneratorObject) -> Result<()> {
        let gen_key = format!("__gen_{}", gen_obj.id);
        if gen_obj.done {
            self.globals.remove(&gen_key);
            self.generator_try_handlers.remove(&gen_obj.id);
            return Ok(());
        }
        let parked = Value::Generator(gen_obj);
        let size = parked
            .depth_checked_size(MAX_VALUE_DEPTH)
            .ok_or(ZapcodeError::NestingLimitExceeded(MAX_VALUE_DEPTH))?;
        if self.tracker.charge_bytes(size, &self.limits) {
            self.audit_memory()?;
        }
        self.globals.insert(gen_key, parked);
        Ok(())
    }

    /// Mark a generator as done, store it, and return the final iterator result.
    fn finish_generator(&mut self, mut gen_obj: GeneratorObject, value: Value) -> Result<Value> {
        gen_obj.done = true;
        gen_obj.suspended = None;
        self.store_generator(gen_obj)?;
        Ok(self.make_iterator_result(value, true))
    }

    /// A generator object for a call of the generator function `closure`
    /// (registered, so it is found by its id).
    pub(crate) fn make_generator(&mut self, closure: &FunctionRef, args: Vec<Value>, this: Option<Value>) -> Value {
        let gen_id = self.alloc_generator_id();
        // (0032) What it inherits from: its function's `prototype`.
        let proto = self.function_prototype(closure).ok();
        let is_async = self.program.functions.get(closure.func_id().0).is_some_and(|f| f.is_async);
        // (0033) An async generator has an object of its own properties.
        let props = is_async.then(|| ObjectRef::from(IndexMap::new()));
        let gen_obj = GeneratorObject {
            id: gen_id,
            func_id: closure.func_id(),
            captured: closure.borrow().captured.clone(),
            args,
            this: (this.is_some() || proto.is_some() || props.is_some()).then(|| Box::new(value::GenLinks { this, proto, props })),
            suspended: None,
            done: false,
            is_async,
        };
        // Store in globals registry so we can look it up by ID later
        self.globals.insert(format!("__gen_{}", gen_id), Value::Generator(gen_obj.clone()));
        Value::Generator(gen_obj)
    }

    /// (subnet patch) What `for … of` steps for an iterator: a generator
    /// as an iterator calling its `next()` (a call of the loop: its body may
    /// suspend), anything else as it is.
    pub(crate) fn loop_iterator(&mut self, it: Value) -> Result<Value> {
        Ok(match it {
            g @ Value::Generator(_) => Value::Object(ObjectRef::new(ObjectData::with_kind(
                IndexMap::new(),
                ObjectKind::Iterator(Box::new(IterState::custom(g, builtin_method("__generator__", "next")))),
            ))),
            other => other,
        })
    }

    fn make_iterator_result(&self, value: Value, done: bool) -> Value {
        let mut obj = IndexMap::new();
        obj.insert(Arc::from("value"), value);
        obj.insert(Arc::from("done"), Value::Bool(done));
        Value::object(obj)
    }

    fn dispatch(&mut self, instr: Instruction) -> Result<Option<VmState>> {
        self.current_frame_mut().ip += 1;

        match instr {
            Instruction::Push(constant) => {
                let value = match constant {
                    Constant::Undefined => Value::Undefined,
                    Constant::Null => Value::Null,
                    Constant::Bool(b) => Value::Bool(b),
                    Constant::Int(n) => Value::Int(n),
                    Constant::Float(n) => Value::Float(n),
                    Constant::String(s) => Value::String(Arc::from(s.as_str())),
                    Constant::BigInt(s) => bigint::literal(&s),
                    Constant::Hole => Value::Hole,
                };
                self.push(value)?;
            }
            Instruction::Pop => {
                self.pop()?;
            }
            Instruction::Dup => {
                let val = self.peek()?.clone();
                self.push(val)?;
            }
            Instruction::LoadLocal(idx) => {
                let frame_index = self.frames.len() - 1;
                let val = self.current_frame().local(idx);
                if matches!(val, Value::Uninit) {
                    return Err(self.tdz_local(idx));
                }
                self.push(val)?;
                self.record_load_source(
                    self.stack.len() - 1,
                    ReceiverSource::Local {
                        frame_index,
                        slot: idx,
                    },
                );
            }
            Instruction::StoreLocal(idx) => {
                let val = self.pop()?;
                if self.current_frame().is_uninit(idx) {
                    return Err(self.tdz_local(idx));
                }
                self.current_frame_mut().set_local(idx, val);
            }
            Instruction::InitLocal(idx) => {
                let val = self.pop()?;
                self.current_frame_mut().set_local(idx, val);
            }
            Instruction::Uninit(idx) => self.current_frame_mut().uninit_local(idx),
            Instruction::LoadUpvalue(i) => {
                let val = self
                    .current_frame()
                    .upvalues
                    .get(i)
                    .map(CellRef::get)
                    .ok_or_else(|| ZapcodeError::RuntimeError(format!("no captured variable {i}")))?;
                if matches!(val, Value::Uninit) {
                    return Err(self.tdz_upvalue(i));
                }
                self.push(val)?;
            }
            Instruction::StoreUpvalue(i) => {
                let val = self.pop()?;
                let cell = self
                    .current_frame()
                    .upvalues
                    .get(i)
                    .cloned()
                    .ok_or_else(|| ZapcodeError::RuntimeError(format!("no captured variable {i}")))?;
                if matches!(cell.borrow().0, Value::Uninit) {
                    return Err(self.tdz_upvalue(i));
                }
                cell.set(val);
            }
            Instruction::FreshLocal(idx) => {
                self.current_frame_mut().fresh_local(idx);
            }
            Instruction::LoadGlobal(name) => {
                // (subnet patch) A name declared nowhere is a ReferenceError.
                let val = match self.globals.get(&name) {
                    Some(v) => v.clone(),
                    // (0033) An accessor of the global object (a lazy
                    // global's, made now): its getter run.
                    None if self.global_getter(&name).is_some() => {
                        let (f, g) = self.global_getter(&name).expect("a getter");
                        return self.call_getter(f, g).map(|_| None);
                    }
                    // (0026) One the script defined on `globalThis` itself.
                    None => match self.global_own(&name) {
                        Some(v) => v,
                        None => return Err(ZapcodeError::ReferenceError(name)),
                    },
                };
                // (0026) The global object, listing what the globals hold now.
                let val = if global::is_global(&val) { self.global_object(val) } else { val };
                // Only track receiver source for user-defined globals — builtins
                // (console, Math, JSON, etc.) contain non-serializable BuiltinMethod
                // values that would break snapshot serialization if written back.
                let builtin = Self::BUILTIN_GLOBAL_NAMES.contains(&name.as_str());
                self.push(val)?;
                if !builtin {
                    self.record_load_source(self.stack.len() - 1, ReceiverSource::Global(name));
                }
            }
            // (0032) The global object's property (its getter run).
            // (0036) `LoadGlobalObjectIfAny`: `undefined` if it has none.
            Instruction::LoadGlobalObject(ref name) | Instruction::LoadGlobalObjectIfAny(ref name) => {
                let any = matches!(instr, Instruction::LoadGlobalObjectIfAny(_));
                let name = name.clone();
                let g = self.globals.get("globalThis").cloned().unwrap_or_default();
                let g = if global::is_global(&g) { self.global_object(g) } else { g };
                let found = match &g {
                    // (0036) `__proto__` (a plain name) too: `Object.prototype`'s accessor.
                    Value::Object(o) => self.global_get(&name).is_some() || o.borrow().has_own(&name) || !matches!(lookup(o, &name), Found::Missing) || (self.globals.contains_key(&name) && !self.host_private(&name)) || name == "__proto__",
                    _ => false,
                };
                if !found && any {
                    self.push(Value::Undefined)?;
                    return Ok(None);
                }
                if !found {
                    return Err(ZapcodeError::ReferenceError(name));
                }
                match self.get_property(&g, &name)? {
                    Got::Value(v) => self.push(v)?,
                    Got::Getter(f) => return self.call_getter(f, g).map(|_| None),
                }
            }
            // (0036) The host's name in the program's own code: the global
            // object's property, if it has one (as the script sees it).
            Instruction::StoreGlobalObject(name) => {
                let val = self.pop()?;
                let g = self.globals.get("globalThis").cloned().unwrap_or_default();
                let g = if global::is_global(&g) { self.global_object(g) } else { g };
                let found = match &g {
                    Value::Object(o) => self.global_get(&name).is_some() || o.borrow().has_own(&name) || !matches!(lookup(o, &name), Found::Missing) || name == "__proto__",
                    _ => false,
                };
                if !found {
                    return Err(ZapcodeError::ReferenceError(name));
                }
                self.push(val)?;
                self.push(g)?;
                self.op_set_property(&name)?;
                self.pop()?;
            }
            Instruction::StoreGlobal(name) => {
                let val = self.pop()?;
                // (0026) One the script defined on `globalThis` itself.
                if !self.globals.contains_key(&name) {
                    if let Some(r) = self.global_own_set(&name, &val) {
                        return r.map(|_| None);
                    }
                    // (0028) Strict mode's: assigning a name declared nowhere.
                    return Err(ZapcodeError::ReferenceError(name));
                }
                self.globals.insert(name, val);
            }
            Instruction::DeclareLocal(_) => {
                let frame = self.current_frame_mut();
                frame.locals.push(Value::Undefined);
            }

            // Arithmetic and comparison (subnet patch: an object operand
            // with a `valueOf`/`toString`/`[Symbol.toPrimitive]` of its own
            // is converted first, by calls of the loop: a task).
            Instruction::Add
            | Instruction::Sub
            | Instruction::Mul
            | Instruction::Div
            | Instruction::Rem
            | Instruction::Pow
            | Instruction::BitAnd
            | Instruction::BitOr
            | Instruction::BitXor
            | Instruction::Shl
            | Instruction::Shr
            | Instruction::Ushr
            | Instruction::Lt
            | Instruction::Lte
            | Instruction::Gt
            | Instruction::Gte => {
                let right = self.pop()?;
                let left = self.pop()?;
                if needs_prim(&left) || needs_prim(&right) {
                    let hint = if matches!(instr, Instruction::Add) { tasks::Hint::Default } else { tasks::Hint::Number };
                    return self.drive_task(Task::prim(vec![left, right], hint, tasks::PrimOp::Binary(instr)), None).map(|_| None);
                }
                let result = self.binary_value(&instr, left, right)?;
                self.push(result)?;
            }
            Instruction::Neg | Instruction::BitNot | Instruction::ToNumber | Instruction::Plus => {
                let val = self.pop()?;
                if needs_prim(&val) {
                    return self.drive_task(Task::prim(vec![val], tasks::Hint::Number, tasks::PrimOp::Unary(instr)), None).map(|_| None);
                }
                let result = self.unary_value(&instr, val)?;
                self.push(result)?;
            }

            // Comparison
            Instruction::StrictEq => {
                let right = self.pop()?;
                let left = self.pop()?;
                self.push(Value::Bool(left.strict_eq(&right)))?;
            }
            Instruction::StrictNeq => {
                let right = self.pop()?;
                let left = self.pop()?;
                self.push(Value::Bool(!left.strict_eq(&right)))?;
            }
            // (0024) `==` and `!=` are JavaScript's loose equality (they were
            // `===`: `undefined == null` was false, `'1' == 1` too); an object
            // compared with a primitive is converted (its own conversions are
            // calls of the loop).
            Instruction::Eq | Instruction::Neq => self.op_loose_eq(instr)?,

            // Logical
            Instruction::Not => {
                let val = self.pop()?;
                self.push(Value::Bool(!val.is_truthy()))?;
            }

            // Objects & Arrays
            Instruction::CreateArray(count) => {
                let mut popped = Vec::with_capacity(count);
                for _ in 0..count {
                    popped.push(self.pop()?);
                }
                popped.reverse();

                // Size the flattened result first. `a = [...a, ...a]` doubles an
                // array per iteration, and a spread element contributes its whole
                // source, so the element count is not `count`.
                let flattened_len = popped
                    .iter()
                    .map(|v| match v {
                        Value::Spread(inner) => inner.iterable_len().unwrap_or(1),
                        _ => 1,
                    })
                    .fold(0usize, usize::saturating_add);
                self.tracker.check_alloc_request(
                    flattened_len.saturating_mul(std::mem::size_of::<Value>()),
                    &self.limits,
                )?;

                let mut arr = Vec::with_capacity(count);
                for v in popped {
                    match v {
                        // A spread element flattens its source into the array.
                        Value::Spread(inner) => match *inner {
                            // A copy: the new array shares the elements, not the source.
                            Value::Array(items) => arr.extend(items.to_vec()),
                            // (subnet patch) Strings, Sets and Maps.
                            other => match other.iterable_items() {
                                Some(items) => arr.extend(items),
                                None => {
                                    return Err(ZapcodeError::TypeError(format!(
                                        "{} is not iterable (cannot spread into array)",
                                        other.type_name()
                                    )));
                                }
                            },
                        },
                        other => arr.push(other),
                    }
                }
                self.push_new(Value::array(arr))?;
            }
            Instruction::CreateObject(count) => self.op_create_object(count, None)?,
            Instruction::CreateObjectWith(tags) => self.op_create_object(tags.len(), Some(&tags))?,
            Instruction::GetProperty(name) => self.op_get_property(&name)?,
            Instruction::SetProperty(name) => self.op_set_property(&name)?,
            Instruction::GetIndex => self.op_get_index()?,
            Instruction::SetIndex => self.op_set_index()?,
            Instruction::GetSuper(name) => self.op_get_super(name)?,
            Instruction::SetSuper(name) => self.op_set_super(name)?,
            Instruction::ClearReceiver => {
                self.last_receiver = None;
                self.last_receiver_source = None;
            }
            Instruction::Spread => {
                // Wrap the top value in a transient marker that CreateArray /
                // CreateObject recognize and flatten.
                let v = self.pop()?;
                self.push_new(Value::Spread(Box::new(v)))?;
            }
            // (subnet patch) Spreading a script's iterable or a generator iterates it.
            Instruction::SpreadIter(msg) => {
                // (0026) A proxy of an array: its target's items.
                let v = proxied_array(self.pop()?);
                if matches!(&v, Value::Generator(g) if !self.is_async_gen(g)) || tasks::script_iterator_fn(&v).is_some() {
                    // (0024) An array literal's names its source when the
                    // iterator's `next` is no function.
                    // A call's names its callee (V8's message).
                    let msg = match msg {
                        Some(m) if m.starts_with("Spread syntax") => m.split_once('\u{1}').map(|(_, c)| c.to_string()),
                        m => m,
                    };
                    return self.drive_task(Task::spreading(v, msg), None).map(|_| None);
                }
                // (0022) What is not iterable (an async generator too) says
                // so, as JavaScript does.
                let iterable = match &v {
                    Value::Array(_) | Value::String(_) => true,
                    Value::Map(m) => !m.borrow().weak,
                    Value::Object(o) => o.borrow().is_iterator() || v.iterable_items_cheap(),
                    _ => false,
                };
                // (0032) A typed array of a detached buffer.
                if binary::view_detached(&v) {
                    return Err(binary::detached_error("%TypedArray%.prototype.values"));
                }
                if !iterable {
                    let msg = msg.map(|m| m.split('\u{1}').next().unwrap_or_default().to_string()).unwrap_or_else(|| match &v {
                        Value::Undefined | Value::Null | Value::Bool(_) | Value::Int(_) | Value::Float(_) => format!("{} is not iterable", v.to_js_string()),
                        _ => "(intermediate value) is not iterable".to_string(),
                    });
                    return Err(ZapcodeError::TypeError(msg));
                }
                self.push_new(Value::Spread(Box::new(v)))?;
            }
            // (subnet patch) An array pattern takes an iterable's items.
            Instruction::ToArray(limit, msg) => {
                let v = self.pop()?;
                // (0023) An async generator is not iterable.
                if matches!(&v, Value::Generator(g) if self.is_async_gen(g)) {
                    return Err(not_iterable(&v, msg));
                }
                let iterate = match &v {
                    Value::Map(_) | Value::Generator(_) => true,
                    Value::Object(o) => o.borrow().is_iterator() || tasks::script_iterator_fn(&v).is_some() || v.iterable_items_cheap(),
                    _ => false,
                };
                if iterate {
                    return self.drive_task(Task::collecting(v, limit, tasks::After::Array), None).map(|_| None);
                }
                // (0020) What is not iterable is a TypeError, as in JavaScript.
                if !matches!(v, Value::Array(_) | Value::String(_)) {
                    return Err(not_iterable(&v, msg));
                }
                self.push(v)?;
            }
            Instruction::In => self.op_in()?,
            Instruction::InstanceOf => {
                let right = self.pop()?;
                let left = self.pop()?;
                // (0031) A `[Symbol.hasInstance]` of its own (a class's static
                // one, an object's): called, as JavaScript's `instanceof` does.
                // (0035) A function's own too (node's `Console`'s).
                if let Value::Function(f) = &right {
                    if let Some(h) = f.props().and_then(|p| p.borrow().symbol("Symbol.hasInstance").cloned()).filter(is_callable) {
                        self.drive_task(Task::Getter { call: Some(Box::new(Pending::new(h, right.clone(), vec![left]))), this: right }, None)?;
                        return Ok(None);
                    }
                }
                if matches!(&right, Value::Object(_)) {
                    let h = symbol_property(&right, "Symbol.hasInstance");
                    let default = matches!(&h, Value::BuiltinMethod { object_name, method_name } if object_name.as_ref() == "__fn__" && method_name.as_ref() == "@@hasInstance");
                    if is_callable(&h) && !default {
                        self.drive_task(Task::Getter { call: Some(Box::new(Pending::new(h, right.clone(), vec![left]))), this: right }, None)?;
                        return Ok(None);
                    }
                    if !matches!(h, Value::Undefined | Value::Null) && !default {
                        return Err(ZapcodeError::TypeError(not_callable(&h)));
                    }
                    let plain = matches!(&right, Value::Object(o) if o.borrow().class().is_none() && o.borrow().bound().is_none() && ext::proxy_of(&right).is_none()) && builtins::builtin_name(&right).is_none() && !is_callable(&right);
                    if plain {
                        return Err(ZapcodeError::TypeError("Right-hand side of 'instanceof' is not callable".to_string()));
                    }
                }
                if matches!(&right, Value::Int(_) | Value::Float(_) | Value::String(_) | Value::Bool(_) | Value::Null | Value::Undefined | Value::Symbol(_) | Value::BigInt(_)) {
                    return Err(ZapcodeError::TypeError("Right-hand side of 'instanceof' is not an object".to_string()));
                }
                // (subnet patch) A bound function's target decides.
                let right = match &right {
                    Value::Object(o) if o.borrow().bound().is_some() => o.borrow().bound().map(|b| b.target.clone()).unwrap_or_default(),
                    _ => right,
                };
                // (subnet patch) Whether the class's (or function's)
                // prototype is on the instance's prototype chain.
                let class_proto = match &right {
                    Value::Object(c) => c.borrow().class().map(|c| c.prototype.clone()),
                    _ => None,
                };
                // (0026) A proxy's `getPrototypeOf` trap.
                let wanted = class_proto.clone().or_else(|| match &right {
                    Value::Function(f) => f.get("prototype"),
                    // (0027) A built-in's prototype (`instanceof Array`).
                    Value::Object(_) => builtins::builtin_name(&right).filter(|n| value::is_builtin_function(n)).map(|n| builtins::builtin_proto(&format!("{n}.prototype"))),
                    _ => None,
                });
                if let (Some(p @ Value::Object(_)), Some(Ok((target, handler)))) = (wanted, proxy::with_traps(&left, &["getPrototypeOf"])) {
                    self.drive_task(proxy::ProxyTask::new(left, target, handler, proxy::Op::GetProto { on_chain: Some(p) }), None)?;
                    return Ok(None);
                }
                // (0026) A proxy without one: its target's chain.
                let left = ext::unwrap_proxy(&left);
                let result = match (&left, &right) {
                    (_, Value::Object(_)) if class_proto.is_some() => match class_proto {
                        Some(Value::Object(proto)) => inherits_from(&left, &proto),
                        _ => false,
                    },
                    (_, Value::Function(f)) => match f.get("prototype") {
                        Some(Value::Object(proto)) => inherits_from(&left, &proto),
                        _ => false,
                    },
                    // (subnet patch) `instanceof Set`, `Map`, `Array`, `Object`.
                    (_, Value::Object(_)) => match builtins::builtin_name(&right) {
                        // (0027) Or its prototype on the chain (`Object.create(Array.prototype)`).
                        Some(name) => builtin_instanceof(&left, &name) || (matches!(left, Value::Object(_)) && value::is_builtin_function(&name) && matches!(builtins::builtin_proto(&format!("{name}.prototype")), Value::Object(p) if inherits_from(&left, &p))),
                        None => false,
                    },
                    // (0027) `instanceof String` (`Number`, `Boolean`): a wrapper.
                    (_, Value::BuiltinMethod { object_name, method_name }) if object_name.as_ref() == "__global__" => builtin_instanceof(&left, method_name),
                    _ => false,
                };
                self.push(Value::Bool(result))?;
            }

            // Functions
            Instruction::CreateClosure(func_idx) => {
                // (subnet patch) Capture the variables the function uses
                // from the functions around it — the cells of this frame's
                // locals, or this closure's own captures — not copies of
                // every variable in scope.
                let (captures, is_arrow) = self
                    .program
                    .functions
                    .get(func_idx)
                    .map(|f| (f.captures.clone(), f.is_arrow))
                    .ok_or_else(|| ZapcodeError::RuntimeError(format!("no function {func_idx}")))?;
                let mut captured = Vec::with_capacity(captures.len() + usize::from(is_arrow));
                for capture in captures {
                    match capture {
                        Capture::Local(slot) => {
                            let (cell, new) = self.current_frame_mut().cell(slot);
                            if new {
                                self.tracker.track_allocation(&self.limits)?;
                            }
                            captured.push(cell);
                        }
                        Capture::Upvalue(i) => {
                            let cell = self
                                .current_frame()
                                .upvalues
                                .get(i)
                                .cloned()
                                .ok_or_else(|| ZapcodeError::RuntimeError(format!("no captured variable {i}")))?;
                            captured.push(cell);
                        }
                    }
                }
                // (subnet patch) An arrow keeps the `this` of where it is
                // made, in one more cell after its captures (so snapshots,
                // walks and the collector see it as they see captures).
                if is_arrow {
                    let this = self.current_frame().this_value.clone().unwrap_or(Value::Undefined);
                    self.tracker.track_allocation(&self.limits)?;
                    captured.push(CellRef::cell(this));
                }
                let mut closure = Closure::new(FunctionId(func_idx), captured);
                // (subnet patch) An arrow's `super` is that of where it is made.
                if is_arrow {
                    closure.home = self.current_frame().home.clone();
                }
                self.push_new(Value::function(closure))?;
            }
            Instruction::Call(arg_count) => {
                let args = self.pop_args(arg_count)?;
                let callee = self.pop()?;
                return self.call_value(callee, args);
            }
            Instruction::CallNamed(arg_count, text) => {
                let args = self.pop_args(arg_count)?;
                let callee = self.pop()?;
                self.callee_text = Some(text);
                return self.call_value(callee, args);
            }
            Instruction::Return => {
                let return_val = self.pop().unwrap_or(Value::Undefined);

                if self.frames.len() <= 1 {
                    // (subnet patch) Microtasks run first.
                    self.begin_end(return_val);
                    return Ok(None);
                }

                let mut frame = self.pop_call_frame().unwrap();

                // (subnet patch) A generator's return: it is done, and its
                // frame gives `{ value, done: true }`.
                if let Some(g) = frame.generator.take() {
                    self.stack.truncate(frame.stack_base);
                    if self.is_async_gen(&g) {
                        self.async_gen_ended(&mut frame, *g, Ok(return_val))?;
                        return Ok(None);
                    }
                    let result = self.finish_generator(*g, return_val)?;
                    self.push_new(result)?;
                    return Ok(None);
                }

                // Write back the mutated `this` to the original variable
                // that the method receiver came from. This ensures that
                // value-type semantics work correctly for method calls
                // that mutate `this` properties (e.g., this.count += 1).
                if let (Some(this_val), Some(source)) = (&frame.this_value, &frame.receiver_source) {
                    self.write_back(source, this_val.clone())?;
                }
                // (subnet patch) A constructor's frame gives back its `this`,
                // unless it returns an object of its own; any other frame
                // gives back what it returns. Only a `super(…)` call hands its
                // result to the frame below as that frame's `this` (the
                // instance is a reference, so that only matters when the
                // parent's constructor returned another object). Before, every
                // frame with a `this` did both, so a method called in a
                // constructor (`this.v = re.test(s)`) made its receiver the
                // instance being built, and a method that returned nothing
                // returned its receiver.
                let actual_return = match (&frame.this_value, frame.construct) {
                    (Some(this_val), Construct::New | Construct::Super) => {
                        let result = if matches!(return_val, Value::Object(_) | Value::Array(_) | Value::Map(_) | Value::Function(_)) {
                            return_val
                        } else {
                            this_val.clone()
                        };
                        if frame.construct == Construct::Super {
                            if let Some(parent) = self.frames.last_mut() {
                                if parent.this_value.is_some() {
                                    parent.this_value = Some(result.clone());
                                }
                            }
                        }
                        // (0025) An error's `stack` as V8 writes it when read:
                        // with the `name` and `message` the constructor gave
                        // it, without the constructors' frames.
                        if frame.construct == Construct::New {
                            if let Value::Object(o) = &result {
                                if o.is_error() {
                                    refresh_stack(o);
                                }
                            }
                        }
                        result
                    }
                    _ => return_val,
                };

                self.stack.truncate(frame.stack_base);
                // (subnet patch) An `async` function gives a promise.
                if frame.func_index.is_some_and(|i| self.program.functions[i].is_async) {
                    // (subnet patch) One that waited before settles its
                    // promise (its caller has it); else its caller gets one.
                    if self.async_frame_ended(&frame, Ok(actual_return.clone()))? {
                        return Ok(None);
                    }
                    let p = self.async_result(actual_return)?;
                    self.push_new(p)?;
                    return Ok(None);
                }
                self.push(actual_return)?;
            }
            Instruction::CallExternal(name, arg_count) => {
                if !self.external_functions.contains(&name) {
                    return Err(ZapcodeError::UnknownExternalFunction(name));
                }
                let args = self.pop_args(arg_count)?;
                // Suspend execution
                let snapshot = ZapcodeSnapshot::capture(self)?;
                return Ok(Some(VmState::Suspended {
                    function_name: name,
                    args,
                    snapshot,
                }));
            }
            Instruction::CallBuiltin(name, arg_count) => {
                let args = self.pop_args(arg_count)?;
                // (subnet patch) `String(o)`, `Number(o)` convert an object
                // with its own `toString`/`valueOf`.
                if matches!(name.as_str(), "String" | "Number") && args.first().is_some_and(needs_prim) {
                    let hint = if name == "String" { tasks::Hint::String } else { tasks::Hint::Number };
                    return self.drive_task(Task::prim(args[..1].to_vec(), hint, tasks::PrimOp::Global(Arc::from(name.as_str()))), None).map(|_| None);
                }
                symbol_to_number(&name, &args)?;
                // (0024) A malformed URI is a `URIError`.
                check_uri(&name, &args)?;
                match builtins::call_global(&name, &args)? {
                    Some(val) => self.push_new(val)?,
                    None => {
                        return Err(ZapcodeError::TypeError(format!(
                            "{} is not a function",
                            name
                        )))
                    }
                }
            }

            // Control flow
            Instruction::Jump(target) => {
                self.current_frame_mut().ip = target;
            }
            Instruction::JumpIfFalse(target) => {
                let val = self.pop()?;
                if !val.is_truthy() {
                    self.current_frame_mut().ip = target;
                }
            }
            Instruction::JumpIfTrue(target) => {
                let val = self.pop()?;
                if val.is_truthy() {
                    self.current_frame_mut().ip = target;
                }
            }
            Instruction::JumpIfNullish(target) => {
                let val = self.peek()?;
                if matches!(val, Value::Null | Value::Undefined) {
                    self.current_frame_mut().ip = target;
                }
            }

            // Loops
            Instruction::SetupLoop => {}
            Instruction::Break | Instruction::Continue => {
                // These should have been compiled to jumps
            }

            // Iterators
            Instruction::GetIterator(msg) => {
                let val = self.pop()?;
                self.op_get_iterator(val, msg)?;
            }
            // (subnet patch) `yield*`'s iterator.
            Instruction::DelegateIter => {
                let val = self.pop()?;
                match val {
                    Value::Array(_) => self.push_new(Value::iterator(val, IterKind::Values))?,
                    Value::String(_) => {
                        let chars = Value::array(val.iterable_items().unwrap_or_default());
                        self.push_new(Value::iterator(chars, IterKind::Values))?
                    }
                    other => self.op_get_iterator(other, None)?,
                }
            }
            Instruction::DelegateCall => {
                let mode = self.pop()?;
                let recv = self.pop()?;
                let it = self.peek()?.clone();
                self.push(mode.clone())?;
                let how = match mode {
                    Value::Int(CAUGHT_THROW) => "throw",
                    Value::Int(CAUGHT_RETURN) => "return",
                    _ => "next",
                };
                self.delegate_call(it, how, recv)?;
            }
            Instruction::DelegateResult(end) => {
                let r = self.pop()?;
                let mode = self.pop()?;
                let Value::Object(o) = &r else {
                    return Err(ZapcodeError::TypeError(format!("Iterator result {} is not an object", r.to_js_string())));
                };
                let value = o.lookup_data("value").unwrap_or_default();
                if o.lookup_data("done").is_some_and(|d| d.is_truthy()) {
                    self.pop()?;
                    if matches!(mode, Value::Int(CAUGHT_RETURN)) {
                        return Err(ZapcodeError::GeneratorReturn(value));
                    }
                    self.push(value)?;
                    self.current_frame_mut().ip = end;
                } else {
                    self.push(value)?;
                }
            }
            // (0021) A `const`.
            Instruction::ConstAssign => return Err(ZapcodeError::TypeError("Assignment to constant variable.".to_string())),
            Instruction::Rotate(n) => {
                let len = self.stack.len();
                if n >= 2 {
                    if len < self.current_frame().stack_base + n {
                        return Err(ZapcodeError::RuntimeError("stack underflow".to_string()));
                    }
                    let v = self.stack.pop().expect("a value");
                    self.stack.insert(len - n, v);
                }
                // What was recorded of the values moved no longer matches.
                self.last_load_sources = [None, None];
            }
            Instruction::Dup2 => {
                let len = self.stack.len();
                if len < self.current_frame().stack_base + 2 {
                    return Err(ZapcodeError::RuntimeError("stack underflow".to_string()));
                }
                let (a, b) = (self.stack[len - 2].clone(), self.stack[len - 1].clone());
                self.push(a)?;
                self.push(b)?;
            }
            Instruction::PatternIter(msg) => {
                let v = self.pop()?;
                match v {
                    // (0022) As `for … of`'s: not counted as an allocation
                    // (it reaches nothing new).
                    Value::Array(_) => self.push(Value::iterator(v, IterKind::Values))?,
                    Value::String(_) => {
                        let chars = Value::array(v.iterable_items().unwrap_or_default());
                        self.push_new(Value::iterator(chars, IterKind::Values))?
                    }
                    Value::Map(_) | Value::Generator(_) => self.op_get_iterator(v, msg)?,
                    Value::Object(ref o) if o.borrow().is_iterator() || tasks::script_iterator_fn(&v).is_some() || v.iterable_items_cheap() => self.op_get_iterator(v, msg)?,
                    other => return Err(not_iterable(&other, msg)),
                }
            }
            Instruction::IterStep(slot) => {
                let it = self.current_frame().local(slot);
                let Value::Object(o) = &it else { return self.push(Value::Undefined).map(|_| None) };
                let custom = matches!(o.borrow().kind(), ObjectKind::Iterator(st) if st.is_custom());
                if custom {
                    let (source, next) = match o.borrow_mut().iterator_mut() {
                        Some(st) => (std::mem::take(&mut st.source), st.next.clone().unwrap_or_default()),
                        None => (Value::Undefined, Value::Undefined),
                    };
                    if matches!(source, Value::Undefined) {
                        return self.push(Value::Undefined).map(|_| None);
                    }
                    return self.drive_task(Task::iter_step(o.clone(), source, next), None).map(|_| None);
                }
                let item = o.borrow_mut().iterator_mut().and_then(IterState::next_item);
                self.push(item.unwrap_or(Value::Undefined))?;
            }
            Instruction::IterRest(slot) => {
                let it = self.current_frame().local(slot);
                let custom = matches!(&it, Value::Object(o) if matches!(o.borrow().kind(), ObjectKind::Iterator(st) if st.is_custom()));
                match &it {
                    Value::Object(o) if custom => {
                        let (source, next) = match o.borrow_mut().iterator_mut() {
                            Some(st) => (std::mem::take(&mut st.source), st.next.clone().unwrap_or_default()),
                            None => (Value::Undefined, Value::Undefined),
                        };
                        if matches!(source, Value::Undefined) {
                            self.push_new(Value::array(Vec::new()))?;
                        } else {
                            return self.drive_task(Task::collect_rest(source, next), None).map(|_| None);
                        }
                    }
                    Value::Object(_) => return self.drive_task(Task::collecting(it, None, tasks::After::Array), None).map(|_| None),
                    _ => self.push_new(Value::array(Vec::new()))?,
                }
            }
            // (0021) `for await`.
            Instruction::GetAsyncIterator(msg) => {
                let val = self.pop()?;
                match val {
                    Value::Generator(ref g) if self.is_async_gen(g) => self.push(val)?,
                    // (0022) A script's async iterable: `[Symbol.asyncIterator]()`,
                    // a call of the loop.
                    Value::Object(_) if tasks::script_async_iterator_fn(&val).is_some() => {
                        return self.drive_task(Task::iter_get_async(val), None).map(|_| None);
                    }
                    Value::Array(_) => self.push_new(Value::iterator(val, IterKind::Values))?,
                    Value::String(_) => {
                        let chars = Value::array(val.iterable_items().unwrap_or_default());
                        self.push_new(Value::iterator(chars, IterKind::Values))?
                    }
                    // (0023) As V8 words it.
                    Value::Null | Value::Undefined => {
                        return Err(ZapcodeError::TypeError(format!("Cannot read properties of {} (reading 'Symbol(Symbol.asyncIterator)')", val.to_js_string())));
                    }
                    other => {
                        let msg = msg.unwrap_or_else(|| format!("{} is not async iterable", other.to_js_string()));
                        self.op_get_iterator(other, Some(msg))?
                    }
                }
            }
            Instruction::IsAsyncIter => {
                let is = self.is_async_iter(self.peek()?);
                self.push(Value::Bool(is))?;
            }
            Instruction::AsyncIterNext => {
                let it = self.pop()?;
                match it {
                    Value::Generator(g) => {
                        if let Some(e) = self.async_gen_request(g.id, Resume::Next(Value::Undefined))? {
                            return Err(e);
                        }
                    }
                    // (0022) A script's async iterator: its `next()`, a call
                    // of the loop, whose result (a promise) is pushed.
                    Value::Object(o) => {
                        let (source, next) = match o.borrow().kind() {
                            ObjectKind::Iterator(st) if st.is_async() => (st.source.clone(), st.next.clone().unwrap_or_default()),
                            _ => return Err(ZapcodeError::TypeError("not an async iterator".to_string())),
                        };
                        // (0023) A generator's `next` (or a built-in iterator's) too.
                        if !is_callable(&next) && !matches!(next, Value::BuiltinMethod { .. }) {
                            return Err(ZapcodeError::TypeError(format!("{} is not a function", next.to_js_string())));
                        }
                        self.last_receiver = None;
                        return self.drive_task(Task::get(Pending::new(next, source, Vec::new())), None).map(|_| None);
                    }
                    _ => return Err(ZapcodeError::TypeError("not an async iterator".to_string())),
                }
            }
            Instruction::AsyncIterClose => {
                let it = self.pop()?;
                match it {
                    Value::Generator(ref g) if self.is_async_gen(g) => {
                        if let Some(e) = self.async_gen_request(g.id, Resume::Return(Value::Undefined))? {
                            return Err(e);
                        }
                    }
                    // (0022) A script's async iterator: its `return()`, if it
                    // has one (what it gives is awaited), a call of the loop.
                    Value::Object(ref o) if self.is_async_iter(&it) => {
                        let source = match o.borrow().kind() {
                            ObjectKind::Iterator(st) => st.source.clone(),
                            _ => Value::Undefined,
                        };
                        let ret = match &source {
                            Value::Generator(_) => builtin_method("__generator__", "return"),
                            Value::Object(src) => match lookup(src, "return") {
                                Found::Data(f) if is_callable(&f) => f,
                                _ => Value::Undefined,
                            },
                            _ => Value::Undefined,
                        };
                        if matches!(ret, Value::Undefined) {
                            // (0023) As a result it would give (an object).
                            self.push_new(Value::object(IndexMap::new()))?;
                        } else {
                            self.last_receiver = None;
                            return self.drive_task(Task::get(Pending::new(ret, source, Vec::new())), None).map(|_| None);
                        }
                    }
                    // (0023) A sync iterator's `return()` gives an object, or
                    // that is a TypeError (as its async wrapper has it).
                    other => self.iter_close_then(other, vec![Value::object(IndexMap::new())], true)?,
                }
            }
            Instruction::AwaitUnlessAsync => {
                let below = self.stack.len().checked_sub(2).and_then(|i| self.stack.get(i));
                if !below.is_some_and(|b| self.is_async_iter(b)) {
                    let v = self.pop()?;
                    self.await_value(v)?;
                }
            }
            Instruction::IterResultDone => {
                let r = self.pop()?;
                let Value::Object(o) = &r else {
                    return Err(ZapcodeError::TypeError(format!("Iterator result {} is not an object", r.to_js_string())));
                };
                let done = o.lookup_data("done").is_some_and(|d| d.is_truthy());
                if !done {
                    self.push(o.lookup_data("value").unwrap_or_default())?;
                }
                self.push(Value::Bool(done))?;
            }
            Instruction::IteratorNext => {
                let iter = self.pop()?;
                // (subnet patch) The loop's copy goes too: what is pushed
                // below (the iterator as it now is, then the value) replaces
                // it. It was left behind, a stack slot per iteration that only
                // returning from the function gave back.
                self.pop()?;
                // (subnet patch) A script's iterator: its `next()`, a call of the loop.
                if let Value::Object(o) = &iter {
                    if matches!(o.borrow().kind(), ObjectKind::Iterator(it) if it.is_custom() && !matches!(it.source, Value::Undefined)) {
                        let o = o.clone();
                        self.push(iter)?;
                        return self.drive_task(Task::iter_next(o), None).map(|_| None);
                    }
                }
                // (subnet patch) An iterator object.
                if let Value::Object(o) = &iter {
                    let item = o.borrow_mut().iterator_mut().and_then(IterState::next_item);
                    self.push(iter)?;
                    return self.push(item.unwrap_or(Value::Undefined)).map(|_| None);
                }
                let iter_items = match &iter {
                    Value::Array(a) => Some(a.to_vec()),
                    _ => None,
                };
                match iter_items {
                    Some(ref items) if items.len() == 2 => {
                        let arr = match &items[0] {
                            Value::Array(a) => a,
                            _ => return Err(ZapcodeError::RuntimeError("invalid iterator".into())),
                        };
                        let idx = match &items[1] {
                            Value::Int(i) => *i as usize,
                            _ => return Err(ZapcodeError::RuntimeError("invalid iterator".into())),
                        };
                        // (subnet patch) The array is live, as in JavaScript;
                        // the iterator is internal and not re-measured.
                        let new_iter = Value::array(vec![items[0].clone(), Value::Int((idx + 1) as i64)]);
                        match arr.get(idx) {
                            Some(value) => {
                                // Push updated iterator back, then the value
                                self.push(new_iter)?;
                                self.push(value)?;
                            }
                            None => {
                                // Done — increment index past the end so IteratorDone sees idx > len
                                self.push(new_iter)?;
                                self.push(Value::Undefined)?;
                            }
                        }
                    }
                    _ => {
                        return Err(ZapcodeError::RuntimeError("invalid iterator state".into()));
                    }
                }
            }
            Instruction::IteratorDone => {
                let value = self.pop()?;
                // (subnet patch) An iterator object is done once it let go of
                // what it iterates.
                if let Value::Object(o) = self.peek()? {
                    let done = match o.borrow().kind() {
                        ObjectKind::Iterator(it) => matches!(it.source, Value::Undefined),
                        _ => true,
                    };
                    if !done {
                        self.push(value)?;
                    }
                    self.push(Value::Bool(done))?;
                    return Ok(None);
                }
                let iter_items = match self.peek()? {
                    Value::Array(a) => Some(a.to_vec()),
                    _ => None,
                };
                match &iter_items {
                    Some(items) if items.len() == 2 => {
                        let arr = match &items[0] {
                            Value::Array(a) => a,
                            _ => {
                                self.push(value)?;
                                self.push(Value::Bool(true))?;
                                return Ok(None);
                            }
                        };
                        let idx = match &items[1] {
                            Value::Int(i) => *i as usize,
                            _ => {
                                self.push(value)?;
                                self.push(Value::Bool(true))?;
                                return Ok(None);
                            }
                        };
                        let done = idx > arr.len();
                        if !done {
                            // Push value back for the binding
                            self.push(value)?;
                        }
                        self.push(Value::Bool(done))?;
                    }
                    _ => {
                        self.push(value)?;
                        self.push(Value::Bool(true))?;
                    }
                }
            }

            // Error handling
            Instruction::SetupTry(catch_ip, _) => {
                self.tracker.track_allocation(&self.limits)?;
                self.try_stack.push(TryInfo {
                    catch_ip,
                    frame_depth: self.frames.len(),
                    stack_depth: self.stack.len(),
                    receivers_depth: self.receivers.len(),
                    finally: false,
                    reject: false,
                });
            }
            Instruction::SetupFinally(catch_ip) => {
                self.tracker.track_allocation(&self.limits)?;
                self.try_stack.push(TryInfo {
                    catch_ip,
                    frame_depth: self.frames.len(),
                    stack_depth: self.stack.len(),
                    receivers_depth: self.receivers.len(),
                    finally: true,
                    reject: false,
                });
            }
            // (subnet patch) What the `finally` handler caught goes on.
            Instruction::EndFinally => {
                let kind = self.pop()?;
                let caught = self.pop()?;
                return Err(match kind {
                    Value::Int(CAUGHT_RETURN) => ZapcodeError::GeneratorReturn(caught),
                    Value::Int(CAUGHT_VM_ERROR) => {
                        let text = |o: &ObjectRef, k: &str| o.lookup_data(k).map(|v| v.to_js_string()).unwrap_or_default();
                        match &caught {
                            Value::Object(o) => ZapcodeError::from_js_error(&text(o, "name"), text(o, "message")),
                            other => ZapcodeError::Thrown(other.clone()),
                        }
                    }
                    _ => ZapcodeError::Thrown(caught),
                });
            }
            Instruction::IterClose => {
                let it = self.pop()?;
                self.iter_close(it)?;
            }
            Instruction::IterCloseChecked => {
                let it = self.pop()?;
                self.iter_close_then(it, Vec::new(), true)?;
            }
            Instruction::NewTarget => {
                let frame = self.frames.last().expect("a frame");
                let t = match (&frame.construct, &frame.this_value) {
                    (Construct::No, _) => Value::Undefined,
                    (_, Some(Value::Object(o))) => match o.borrow().proto_of() {
                        value::Proto::Object(p) => match lookup(&p, "constructor") {
                            Found::Data(c) => c,
                            _ => Value::Undefined,
                        },
                        _ => Value::Undefined,
                    },
                    _ => Value::Undefined,
                };
                self.push(t)?;
            }
            Instruction::CheckIterResult => {
                let r = self.pop()?;
                tasks::check_close_result(&r)?;
            }
            Instruction::Throw => {
                let val = self.pop()?;
                return Err(ZapcodeError::Thrown(val));
            }
            Instruction::EndTry => {
                self.try_stack.pop();
            }

            Instruction::SaveReceiver => {
                let r = (self.last_receiver.take(), self.last_receiver_source.take());
                self.receivers.push(r);
            }
            Instruction::RestoreReceiver => {
                let (r, source) = self.receivers.pop().ok_or_else(|| ZapcodeError::RuntimeError("no parked receiver".to_string()))?;
                self.last_receiver = r;
                self.last_receiver_source = source;
            }

            // (subnet patch) `typeof name` of a name declared nowhere.
            Instruction::TypeOfGlobal(name) => {
                // (0033) A lazy global: made (its getter defines it), then
                // this again.
                if !self.globals.contains_key(&name) && self.lazy_pending(&name) {
                    let (f, g) = self.global_getter(&name).expect("a getter");
                    self.current_frame_mut().ip -= 1;
                    self.drive_task(Task::call(Pending::new(f, g, Vec::new()), Vec::new()), None)?;
                    return Ok(None);
                }
                // (0027) `typeof null` is "object". (0033) One the script
                // defined on `globalThis` itself too.
                let own = if self.globals.contains_key(&name) { None } else { self.global_own(&name) };
                let t = self.globals.get(&name).or(own.as_ref()).map_or("undefined", |v| if matches!(v, Value::Null) { "object" } else { v.type_name() });
                self.push(Value::String(Arc::from(t)))?;
            }
            // Typeof
            Instruction::TypeOf => {
                let val = self.pop()?;
                // (0027) `typeof null` is "object".
                let type_str = if matches!(val, Value::Null) { "object" } else { val.type_name() };
                self.push(Value::String(Arc::from(type_str)))?;
            }

            // Void
            Instruction::Void => {
                self.pop()?;
                self.push(Value::Undefined)?;
            }

            // Update
            // (0022) An object is converted first (its `valueOf`, …: a call of the loop).
            Instruction::Increment | Instruction::Decrement => {
                let val = self.pop()?;
                if needs_prim(&val) {
                    return self.drive_task(Task::prim(vec![val], tasks::Hint::Number, tasks::PrimOp::Unary(instr)), None).map(|_| None);
                }
                let result = self.unary_value(&instr, val)?;
                self.push(result)?;
            }

            // Template literals
            Instruction::ConcatStrings(count) => {
                let mut parts = Vec::with_capacity(count);
                for _ in 0..count {
                    parts.push(self.pop()?);
                }
                parts.reverse();
                // (subnet patch) An object part's own `toString` is called.
                if parts.iter().any(needs_prim) {
                    return self.drive_task(Task::prim(parts, tasks::Hint::String, tasks::PrimOp::Concat), None).map(|_| None);
                }
                let result = self.concat_value(&parts)?;
                self.push_new(result)?;
            }

            // Destructuring
            Instruction::DestructureObject(keys) => {
                let obj = self.pop()?;
                for key in keys {
                    let val = self.read_property(&obj, &key)?;
                    self.push(val)?;
                }
            }
            Instruction::DestructureArray(count) => {
                let arr = self.pop()?;
                match arr {
                    Value::Array(items) => {
                        for i in 0..count {
                            self.push(items.get(i).unwrap_or(Value::Undefined))?;
                        }
                    }
                    _ => {
                        for _ in 0..count {
                            self.push(Value::Undefined)?;
                        }
                    }
                }
            }

            Instruction::Nop => {}
            Instruction::ObjectRest(keys) => {
                let obj = self.pop()?;
                self.object_rest(&obj, keys, Vec::new())?;
            }
            Instruction::ObjectRestExcept(mut keys, n) => {
                let mut computed = Vec::with_capacity(n);
                for _ in 0..n {
                    computed.push(self.pop()?);
                }
                let obj = self.pop()?;
                // (0023) A symbol key is left out of the symbols it copies.
                let symbols = computed.iter().filter_map(|k| match k {
                    Value::Symbol(s) => Some(s.clone()),
                    _ => None,
                }).collect();
                keys.extend(computed.iter().filter(|k| !matches!(k, Value::Symbol(_))).map(Value::to_js_string));
                self.object_rest(&obj, keys, symbols)?;
            }

            // Generators
            Instruction::CreateGenerator(_func_idx) => {
                // Generator creation is handled at Call time via is_generator check.
            }
            // (subnet patch) In a generator's frame, as a call's return.
            Instruction::Yield => self.op_yield()?,

            Instruction::Await => {
                // (0032) The module's first turn ends here.
                if !self.top_awaited && self.frames.last().is_some_and(|f| self.shown_as_top(f)) {
                    self.top_awaited = true;
                }
                // Check if the value on the stack is a Promise object.
                // If resolved, unwrap its value. If rejected, throw its reason.
                // If it's a regular (non-promise) value, leave it as-is.
                // (subnet patch) A rejected promise throws its reason (it is
                // handled), as in JavaScript; a pending one can't be waited
                // for (nothing else runs meanwhile that could settle it).
                // (0020) It waits: what is queued runs first, and a pending
                // promise can be waited for (see `jobs`).
                let val = self.pop()?;
                self.await_value(val)?;
            }

            // Classes
            Instruction::NewRegExp { pattern, flags } => {
                let re = crate::regexp::RegExp::new_literal(&pattern, &flags).map_err(ZapcodeError::SyntaxError)?;
                let v = self.make_regexp(re)?;
                self.push(v)?;
            }
            Instruction::NewBrand => {
                self.next_symbol_id += 1;
                self.push(Value::Int(self.next_symbol_id as i64))?;
            }
            Instruction::PrivateKey(key) => {
                let brand = self.pop()?;
                self.push(Value::Symbol(value::branded(&key, &brand.to_js_string())))?;
            }
            Instruction::TemplateObject { site, cooked, raw } => {
                let v = self.template_object(site, cooked, raw)?;
                self.push(v)?;
            }
            Instruction::CreateClass { name, slots, has_super, span } => self.op_create_class(&name, &slots, has_super, span)?,
            // (0024) Out of `dispatch`, which stays small.
            instr @ (Instruction::DeleteProperty
            | Instruction::ForInKeys
            | Instruction::PushSymbol(_)
            | Instruction::DefineField
            | Instruction::FieldKey(_)
            | Instruction::InitFields
            | Instruction::RunStaticInit) => self.op_0024(instr)?,

            Instruction::Construct(arg_count) => self.op_construct(arg_count, None)?,
            Instruction::ConstructNamed(arg_count, text) => self.op_construct(arg_count, Some(text))?,
            // (0023) `null`/`undefined` destructured, as V8 words it.
            Instruction::CheckDestructure(text, key) => {
                let v = self.peek()?;
                if matches!(v, Value::Null | Value::Undefined) {
                    let what = v.to_js_string();
                    let src = text.unwrap_or_else(|| if matches!(v, Value::Null) { "object null".to_string() } else { what.clone() });
                    return Err(ZapcodeError::TypeError(match key {
                        Some(k) => format!("Cannot destructure property '{k}' of '{src}' as it is {what}."),
                        None => format!("Cannot destructure '{src}' as it is {what}."),
                    }));
                }
            }
            Instruction::ToPropertyKey => {
                if needs_prim(self.peek()?) {
                    let v = self.pop()?;
                    return self.drive_task(Task::prim(vec![v], tasks::Hint::String, tasks::PrimOp::Key), None).map(|_| None);
                }
            }

            // (subnet patch) `this` is the running frame's own: what the
            // function was called on, or an arrow's from where it was made.
            // Not, as before, the nearest one up the call stack, which gave a
            // function or arrow its caller's `this`.
            Instruction::LoadThis => {
                let this_val = self.current_frame().this_value.clone().unwrap_or(Value::Undefined);
                self.push(this_val)?;
            }
            Instruction::StoreThis => {
                let val = self.pop()?;
                let frame = self.current_frame_mut();
                if frame.this_value.is_some() {
                    frame.this_value = Some(val);
                }
            }
            Instruction::CallSuper(arg_count) => {
                let args = self.pop_args(arg_count)?;

                // Get current `this` value (the instance being constructed)
                let this_val = self.current_frame().this_value.clone().unwrap_or(Value::Undefined);

                // (subnet patch) The parent of the class whose constructor is
                // running (not any class found among the globals), and the
                // constructor it has or inherits.
                let parent = self.frames.iter().rev().find_map(|f| f.home_class.as_deref()).and_then(|c| match c {
                    Value::Object(c) => c.borrow().class().and_then(|c| c.parent.clone()),
                    _ => None,
                });
                let (super_ctor, owner) = match &parent {
                    Some(Value::Object(p)) => own_or_inherited_constructor(p),
                    Some(f @ Value::Function(_)) => (Some(f.clone()), None),
                    _ => (None, None),
                };

                // (0026) `super(…)` of a built-in.
                let builtin_parent = match &parent {
                    Some(p @ Value::Object(o)) if o.borrow().class().is_none() => builtins::builtin_name(p).filter(|n| subclass::subclassable(n)),
                    _ => None,
                };
                if let Some(b) = builtin_parent {
                    self.last_receiver = None;
                    self.init_builtin(&b, this_val, args)?;
                } else if let Some(Value::BuiltinMethod { .. }) = super_ctor {
                    if let Value::Object(o) = &this_val {
                        builtins::init_error(o, &args);
                        self.set_stack(o)?;
                    }
                    self.last_receiver = None;
                    self.push(Value::Undefined)?;
                } else if let Some(Value::Function(closure)) = super_ctor {
                    self.last_receiver_source = None;
                    self.push_call_frame(&closure, &args, Some(this_val))?;
                    if let Some(f) = self.frames.last_mut() {
                        f.home_class = owner.map(Box::new);
                        f.construct = Construct::Super;
                    }
                    self.last_receiver = None;
                } else {
                    // No super constructor found — push undefined
                    self.push(Value::Undefined)?;
                }
            }
        }

        Ok(None)
    }

    /// (subnet patch) Call `callee` with `args` (its receiver, if any, in
    /// `last_receiver`): what `Call` does, also for `f.call(…)`/`f.apply(…)`.
    #[inline(never)]
    fn call_value(&mut self, callee: Value, args: Vec<Value>) -> Result<Option<VmState>> {
        // (0023) This call's callee as written, if the instruction knew it.
        let text = self.callee_text.take();
        match callee {
            Value::Function(closure) => {
                let func_idx = closure.func_id().0;
                let is_generator = self.program.functions[func_idx].is_generator;

                // Generator function: create a Generator object instead of running
                if is_generator {
                    let this = self.last_receiver.take();
                    let g = self.make_generator(&closure, args, this);
                    self.push_new(g)?;
                    self.last_receiver = None;
                    self.last_receiver_source = None;
                } else {
                    let this_value = self.last_receiver.take();
                    self.push_call_frame(&closure, &args, this_value)?;
                }
            }
            Value::BuiltinMethod {
                object_name,
                method_name,
            } => {
                let receiver = self.last_receiver.take();
                // (0027) A wrapper's value is `this` for its primitive's methods.
                let receiver = match receiver {
                    Some(r) if matches!(builtin_base(&object_name), "__string__" | "__numproto__" | "__bigintproto__" | "__symbol__") => Some(builtins::unboxed(&r).unwrap_or(r)),
                    r => r,
                };
                // (0028) For the error when it can't take it.
                let receiver_seen = receiver.clone();
                // console.* appends to `stdout`, which is live memory
                // (returned to the host): charge the append so audits
                // get scheduled, exactly as for value construction.
                let stdout_before = self.stdout.len();
                // (0026) What a subclass's instance's method, or a static
                // called on a subclass, makes is of the subclass.
                let species = match (object_name.as_ref(), method_name.as_ref(), &receiver) {
                    ("__array__", "slice" | "splice" | "concat" | "flat", Some(r)) => Some(self.species_of(r)?),
                    _ => None,
                };
                let species_static = match (&receiver, object_name.as_ref(), method_name.as_ref()) {
                    (Some(c), "Array", "from" | "of") | (Some(c), "Promise", "resolve" | "reject" | "all" | "allSettled" | "race" | "any") if subclass::base_of_value(c).as_deref() == Some(object_name.as_ref()) => Some(c.clone()),
                    // (0027) A typed array's.
                    (Some(c), k, "from" | "of") if binary::is_typed(k) && subclass::base_of_value(c).as_deref() == Some(k) => Some(c.clone()),
                    _ => None,
                };
                // (0028) A script's typed array subclass's `from`/`of`: its own constructor makes it.
                if let Some(c) = species_static.clone().filter(|_| binary::is_typed(&object_name)) {
                    return self.typed_generic(&method_name, &object_name, c, args);
                }
                self.from_species = species_static.clone().filter(|_| object_name.as_ref() == "Array" && method_name.as_ref() == "from");
                // (0027) `X.resolve(v)`/`X.reject(r)` of a subclass: a new `X`
                // resolved with `v` at once (`v` itself if it is an `X`).
                if let (Some(c), "Promise", "resolve" | "reject") = (&species_static, object_name.as_ref(), method_name.as_ref()) {
                    let v = args.first().cloned().unwrap_or_default();
                    if let Some(proto) = subclass::class_proto(c).filter(|_| !matches!(c, Value::Object(co) if subclass::has_own_constructor(co))) {
                        if method_name.as_ref() == "resolve" && builtins::is_promise(&v) && subclass::species_proto(&v).is_some_and(|p| p.ptr_eq(&proto)) {
                            self.push(v)?;
                            return Ok(None);
                        }
                        let p = self.subclass_instance("Promise", &Value::Object(proto))?;
                        if method_name.as_ref() == "resolve" {
                            self.resolve_promise(&p, v)?;
                        } else {
                            self.settle_with(&p, builtins::PromiseState::Rejected(v, false))?;
                        }
                        self.push(p)?;
                        return Ok(None);
                    }
                }
                // (0033) The global object described: its lazy globals
                // (those asked for) made first, as node's are there.
                if matches!(object_name.as_ref(), "Object" | "Reflect") && matches!(method_name.as_ref(), "getOwnPropertyDescriptor" | "getOwnPropertyDescriptors") && args.first().is_some_and(global::is_global) && !self.lazies_of(&method_name, &args).is_empty() {
                    let names = self.lazies_of(&method_name, &args);
                    let calls: Vec<Pending> = names.iter().filter_map(|n| self.global_getter(n)).map(|(f, g)| Pending::new(f, g, Vec::new())).collect();
                    let last = Pending::new(Value::BuiltinMethod { object_name: object_name.clone(), method_name: method_name.clone() }, Value::Undefined, args);
                    self.drive_task(Task::Redo { calls, next: 0, last: Some(Box::new(last)) }, None)?;
                    return Ok(None);
                }
                // (0026) A proxy's other traps (`ownKeys` & co.).
                if matches!(object_name.as_ref(), "Object" | "Reflect" | "Object.prototype") && self.proxy_method(&object_name, &method_name, receiver.as_ref(), &args)? {
                    return Ok(None);
                }
                // (0030) A built-in's own members, as node's.
                if matches!(object_name.as_ref(), "Object" | "Reflect" | "Object.prototype") {
                    if let Some(v) = self.builtin_reflect(&object_name, &method_name, receiver.as_ref(), &args)? {
                        self.push(v)?;
                        return Ok(None);
                    }
                }
                // (0032) A function's own `length`, `name` and `prototype`
                // made its own object's before they change.
                if matches!(object_name.as_ref(), "Object" | "Reflect") {
                    self.fn_prepare(&object_name, &method_name, &args)?;
                }
                // (0028) A function's or class's own `length`, `name` and `prototype`.
                if matches!(object_name.as_ref(), "Object" | "Reflect" | "Object.prototype") {
                    if let Some(v) = self.function_reflect(&object_name, &method_name, receiver.as_ref(), &args)? {
                        self.push(v)?;
                        return Ok(None);
                    }
                }
                // (0027) A `get` trap whose result is checked.
                if object_name.as_ref() == "__proxy__" && method_name.as_ref() == "get" {
                    let mut a = args.into_iter();
                    let (t, target, key, recv) = (a.next().unwrap_or_default(), a.next().unwrap_or_default(), a.next().unwrap_or_default(), a.next().unwrap_or_default());
                    let handler = receiver.unwrap_or_default();
                    self.drive_task(proxy::Checked::task(Pending::new(t, handler, vec![target.clone(), key.clone(), recv]), proxy::Trapped::Get, target, key, Value::Undefined, None), None)?;
                    return Ok(None);
                }
                // (0027) A proxy of an array read through its traps.
                if object_name.as_ref() == "__proxy__" && matches!(method_name.as_ref(), "has" | "read" | "hasOwn" | "iterator" | "next" | "forInNext" | "arrayCopy") {
                    let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
                    match method_name.as_ref() {
                        "has" => {
                            let handler = receiver.unwrap_or_default();
                            return self.drive_task(proxy::Checked::task(Pending::new(arg(0), handler, vec![arg(1), arg(2)]), proxy::Trapped::Has, arg(1), arg(2), Value::Undefined, None), None).map(|_| None);
                        }
                        "read" => {
                            let (target, key) = (arg(0), arg(1));
                            let v = match (&target, &key) {
                                (Value::Array(_), Value::Symbol(s)) if s.as_ref() == builtins::ITERATOR => builtin_method("__array__", "values"),
                                (_, Value::Symbol(s)) => symbol_property(&target, s),
                                (Value::Array(a), Value::String(k)) if k.as_ref() == "length" => Value::Int(a.len() as i64),
                                (Value::Array(a), Value::String(k)) if value::is_index_key(k) => match a.get(k.parse().unwrap_or(usize::MAX)) {
                                    Some(Value::Hole) | None => Value::Undefined,
                                    Some(v) => v,
                                },
                                (_, k) => match self.get_property(&target, &k.to_js_string())? {
                                    Got::Value(v) => v,
                                    Got::Getter(g) => return self.call_getter(g, target).map(|_| None),
                                },
                            };
                            self.push(v)?;
                            return Ok(None);
                        }
                        "hasOwn" => {
                            let (target, key) = (arg(0), arg(1));
                            let has = match (&target, &key) {
                                (Value::Array(a), Value::String(k)) => a.has_own(k) || k.as_ref() == "length",
                                _ => !matches!(objects::descriptor(&target, &key), Value::Undefined),
                            };
                            self.push(Value::Bool(has))?;
                            return Ok(None);
                        }
                        "iterator" => {
                            let p = receiver.unwrap_or_default();
                            return self.drive_task(proxy::ProxyRead::task(p, proxy::ReadMode::Iterator), None).map(|_| None);
                        }
                        "forInNext" => {
                            let Some(Value::Object(state)) = receiver else { return Err(ZapcodeError::TypeError("next method called on incompatible receiver".to_string())) };
                            let p = state.borrow().get("proxy").cloned().unwrap_or_default();
                            return self.drive_task(proxy::ProxyRead::task(p, proxy::ReadMode::ForIn(state)), None).map(|_| None);
                        }
                        "next" => {
                            let Some(Value::Object(state)) = receiver else { return Err(ZapcodeError::TypeError("next method called on incompatible receiver".to_string())) };
                            let p = state.borrow().get("proxy").cloned().unwrap_or_default();
                            return self.drive_task(proxy::ProxyRead::task(p, proxy::ReadMode::Next(state)), None).map(|_| None);
                        }
                        _ => {
                            return self.drive_task(proxy::ProxyRead::task(arg(0), proxy::ReadMode::Copy { has: false, species: false, method: None }), None).map(|_| None);
                        }
                    }
                }
                // (0028) What a typed array subclass's constructor made, checked.
                if object_name.as_ref() == "__typedcheck__" {
                    let a = args.first().cloned().unwrap_or_default();
                    let n = args.get(1).map_or(0.0, Value::to_number);
                    let Some((k, _, _, len)) = binary::view_of(&a).filter(|(k, ..)| k.as_ref() != "DataView") else {
                        let shown = match &a {
                            Value::Object(o) => self.object_tag(o),
                            v => v.to_js_string(),
                        };
                        return Err(ZapcodeError::TypeError(format!("Method %TypedArray%.prototype.{method_name} called on incompatible receiver {shown}")));
                    };
                    let _ = k;
                    if (len as f64) < n {
                        return Err(ZapcodeError::TypeError("Derived TypedArray constructor created an array which was too small".to_string()));
                    }
                    self.push(a)?;
                    return Ok(None);
                }
                if object_name.as_ref() == "__proxy__" {
                    let v = args.into_iter().next().unwrap_or_default();
                    // A value read at once (`identity`), or a proxy's listing.
                    let op = match method_name.as_ref() {
                        "spread" => proxy::Op::View(proxy::View::Spread),
                        "json" => proxy::Op::View(proxy::View::Json),
                        _ => {
                            self.push(v)?;
                            return Ok(None);
                        }
                    };
                    if !self.proxy_listing(&v, op)? {
                        self.push(v)?;
                    }
                    return Ok(None);
                }
                let result = match builtin_base(object_name.as_ref()) {
                    // (0026) `join` of elements with a `toString` of their own: called.
                    "__array__" if matches!(method_name.as_ref(), "join" | "toString") && matches!(&receiver, Some(r @ Value::Array(_)) if array_needs_prim(r, &mut std::collections::HashSet::new())) => {
                        let Some(Value::Array(a)) = &receiver else { unreachable!() };
                        let sep = match (method_name.as_ref(), args.first()) {
                            ("join", Some(s)) if !matches!(s, Value::Undefined) => Arc::from(s.to_js_string().as_str()),
                            _ => Arc::from(","),
                        };
                        // (0029) Inside the `join`s of arrays (a nested one's):
                        // one of them again gives `""` (V8's cycle check).
                        let mut outer: Vec<Value> = match args.get(1) {
                            Some(Value::Array(m)) if matches!(m.get(0), Some(Value::String(k)) if k.as_ref() == tasks::JOIN_MARK) => m.to_vec().into_iter().skip(1).collect(),
                            _ => Vec::new(),
                        };
                        if outer.iter().any(|x| matches!(x, Value::Array(o) if o.addr() == a.addr())) {
                            self.push_new(Value::String(Arc::from("")))?;
                            return Ok(None);
                        }
                        if outer.len() > 200 {
                            self.push_new(Value::String(Arc::from(Value::Array(a.clone()).to_js_string().as_str())))?;
                            return Ok(None);
                        }
                        let items = a.to_vec();
                        outer.push(Value::Array(a.clone()));
                        self.drive_task(Task::prim(items, tasks::Hint::String, tasks::PrimOp::JoinIn(sep, outer)), None)?;
                        return Ok(None);
                    }
                    // (0028) A method that changes its object, on what is no array of
                    // the VM's (a proxy, an array-like, a wrapper): as the specification
                    // has it, each read, write, `in` and `delete` an operation on it (so
                    // a proxy's traps see each, in JavaScript's order).
                    // (0034) `Array.prototype.toString` of a typed array (which
                    // `%TypedArray%.prototype.toString` is): its `join`.
                    "__array__" if method_name.as_ref() == "toString" && matches!(&receiver, Some(r) if binary::view_of(r).is_some_and(|(k, ..)| k.as_ref() != "DataView")) => {
                        self.last_receiver = receiver;
                        return self.call_value(builtin_method("__ext__@TypedArray.prototype", "join"), Vec::new());
                    }
                    // (0034) Each element's own `toLocaleString(locales, options)`.
                    "__array__" if method_name.as_ref() == "toLocaleString" && receiver.is_some() => {
                        return self.array_generic(&method_name, receiver.unwrap_or_default(), args);
                    }
                    "__array__"
                        if crate::compiler::is_array_generic(&method_name)
                            && matches!(&receiver, Some(Value::Object(_) | Value::String(_) | Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Function(_)))
                            && (!crate::compiler::ARRAY_GENERIC_READERS.contains(&method_name.as_ref()) || matches!(receiver.as_ref().and_then(ext::proxy_of), Some((_, Some(_))))) =>
                    {
                        return self.array_generic(&method_name, receiver.unwrap_or_default(), args);
                    }
                    // (0026) `push` on a proxy of an array: through its `set` trap (each
                    // element, then `length`), as JavaScript's `push` sets them.
                    "__array__" if method_name.as_ref() == "push" && matches!(&receiver, Some(r) if matches!(ext::proxy_of(r), Some((Value::Array(_), Some(_))))) => {
                        let proxy = receiver.clone().expect("a receiver");
                        let Some((Value::Array(t), Some(h))) = ext::proxy_of(&proxy) else { unreachable!() };
                        let len = t.len();
                        match ext::trap(&h, "set") {
                            Some(set) => {
                                let mut calls: Vec<Pending> = args.iter().enumerate().map(|(i, x)| Pending::new(set.clone(), h.clone(), vec![Value::Array(t.clone()), Value::String(Arc::from((len + i).to_string().as_str())), x.clone(), proxy.clone()])).collect();
                                let n = len + args.len();
                                calls.push(Pending::new(set, h.clone(), vec![Value::Array(t.clone()), Value::String(Arc::from("length")), Value::Int(n as i64), proxy.clone()]));
                                self.drive_task(Task::Seq { calls, next: 0, result: Value::Int(n as i64) }, None)?;
                                return Ok(None);
                            }
                            None => {
                                self.last_receiver = Some(Value::Array(t));
                                return self.call_value(Value::BuiltinMethod { object_name, method_name }, args);
                            }
                        }
                    }
                    // (0027) A method that reads a proxy of an array: through its traps.
                    "__array__" if matches!(&receiver, Some(r) if proxy::trapped_array(r)) && proxy::array_reads(&method_name).is_some() => {
                        let (has, species) = proxy::array_reads(&method_name).unwrap_or_default();
                        let p = receiver.unwrap_or_default();
                        return self.drive_task(proxy::ProxyRead::task(p, proxy::ReadMode::Copy { has, species, method: Some((method_name.clone(), args)) }), None).map(|_| None);
                    }
                    // (0026) Any other array method on a proxy of an array: on its target.
                    "__array__" if matches!(&receiver, Some(r) if matches!(ext::proxy_of(r), Some((Value::Array(_), Some(_))))) => {
                        self.last_receiver = receiver.map(proxied_array);
                        return self.call_value(Value::BuiltinMethod { object_name, method_name }, args);
                    }
                    "__array__" if builtins::is_mutating_array_method(&method_name) => {
                        // (subnet patch) In place: the array is a
                        // reference, so every alias sees the change.
                        if let Some(Value::Array(arr)) = receiver {
                            // (0025) A frozen, sealed or closed array.
                            self.check_mutation(&arr, &method_name, &args)?;
                            // Only the arguments are new: the array
                            // itself was admitted when it was built, so
                            // checking the whole thing on every `push`
                            // would make building an array quadratic.
                            self.admit_inserted(&args, &method_name, arr.len())?;
                            self.last_receiver_source = None;
                            let ret = {
                                let mut items = arr.borrow_mut();
                                builtins::call_array_mutator(&mut items, &method_name, &args)
                            };
                            // `reverse` and `fill` return the array itself.
                            ret.map(|r| match r {
                                builtins::MutatorResult::Value(v) => v,
                                builtins::MutatorResult::This => Value::Array(arr.clone()),
                            })
                        } else {
                            None
                        }
                    }
                    // (0025) `Math`'s functions convert objects (their own
                    // `valueOf`, a Date's time) first.
                    "Math" if args.iter().any(needs_prim) => {
                        self.drive_task(Task::prim(args, tasks::Hint::Number, tasks::PrimOp::Builtin(object_name.clone(), method_name.clone())), None)?;
                        return Ok(None);
                    }
                    // (0025) An array method called on an array-like (or a
                    // string): on a copy of its elements.
                    "__array__" if matches!(&receiver, Some(Value::Object(_) | Value::String(_) | Value::Function(_))) && !builtins::is_mutating_array_method(&method_name) => {
                        let items = array_like(receiver.as_ref().expect("a receiver"));
                        self.last_receiver = Some(Value::array(items));
                        return self.call_value(Value::BuiltinMethod { object_name, method_name }, args);
                    }
                    "__array__" => {
                        if let Some(Value::Array(arr)) = &receiver {
                            // Check if this is a callback method first
                            match method_name.as_ref() {
                                // (subnet patch) Iterators over the array itself.
                                "keys" => Some(Value::iterator(Value::Array(arr.clone()), IterKind::Keys)),
                                "values" | "@@iterator" => Some(Value::iterator(Value::Array(arr.clone()), IterKind::Values)),
                                "entries" => Some(Value::iterator(Value::Array(arr.clone()), IterKind::Entries)),
                                "map" | "filter" | "forEach" | "find" | "findIndex"
                                | "every" | "some" | "reduce" | "sort" | "flatMap"
                                // (0024)
                                | "findLast" | "findLastIndex" | "reduceRight" | "toSorted" => {
                                    match self.execute_array_callback_method(
                                        arr.raw_vec(),
                                        (method_name.as_ref() != "toSorted").then(|| arr.clone()),
                                        &method_name,
                                        args,
                                    )? {
                                        // (subnet patch) `sort` sorts the
                                        // array itself and returns it.
                                        Some(Value::Array(sorted)) if method_name.as_ref() == "sort" => {
                                            let old = arr.set_items(sorted.take_items());
                                            drop(old);
                                            Some(Value::Array(arr.clone()))
                                        }
                                        Some(val) => Some(val),
                                        None => {
                                            // Continuation started — the main execute()
                                            // loop will drive the callbacks. Don't push
                                            // a result; just return Ok(None).
                                            return Ok(None);
                                        }
                                    }
                                }
                                _ => builtins::call_builtin(
                                    &Value::Array(arr.clone()),
                                    &method_name,
                                    &args,
                                    &mut self.stdout,
                                    &self.tracker,
                                    &self.limits,
                                )?,
                            }
                        } else {
                            None
                        }
                    }
                    // (subnet patch) A string's `[Symbol.iterator]()`.
                    "__string__" if method_name.as_ref() == "@@iterator" => match &receiver {
                        Some(Value::String(s)) => Some(Value::string_iterator(s)),
                        _ => None,
                    },
                    // (0025) Through `Intl`.
                    "__string__" if method_name.as_ref() == "localeCompare" && matches!(&receiver, Some(Value::String(_))) => {
                        let Some(Value::String(a)) = &receiver else { unreachable!() };
                        Some(Value::Int(i64::from(self.locale_compare(a, &args)?)))
                    }
                    // (0031) A pattern of the script's with its own
                    // `[Symbol.split]` (`[Symbol.match]`, …): called with the
                    // string, as JavaScript's string methods call it.
                    "__string__" if string_symbol_method(&method_name, args.first()).is_some() => {
                        let (pattern, f) = string_symbol_method(&method_name, args.first()).expect("checked");
                        let text = match &receiver {
                            Some(Value::String(s)) => Value::String(s.clone()),
                            Some(v) => Value::String(Arc::from(v.to_js_string().as_str())),
                            None => Value::String(Arc::from("undefined")),
                        };
                        let mut call_args = vec![text];
                        call_args.extend(args.into_iter().skip(1));
                        self.last_receiver = Some(pattern);
                        self.last_receiver_source = None;
                        return self.call_value(f, call_args);
                    }
                    // (0025) With a regexp, or a replacement function.
                    "__string__" if matches!(&receiver, Some(Value::String(_))) && matches!(method_name.as_ref(), "match" | "matchAll" | "search" | "split" | "replace" | "replaceAll" | "includes" | "startsWith" | "endsWith") => {
                        let Some(Value::String(s)) = &receiver else { unreachable!() };
                        match self.string_regexp(s, &method_name, &args)? {
                            Some(Some(v)) => Some(v),
                            Some(None) => return Ok(None),
                            None => builtins::call_builtin(&Value::String(s.clone()), &method_name, &args, &mut self.stdout, &self.tracker, &self.limits)?,
                        }
                    }
                    "__string__" => {
                        if let Some(Value::String(s)) = &receiver {
                            builtins::call_builtin(
                                &Value::String(s.clone()),
                                &method_name,
                                &args,
                                &mut self.stdout,
                                &self.tracker,
                                &self.limits,
                            )?
                        } else {
                            None
                        }
                    }
                    "__generator__" => {
                        if let Some(Value::Generator(gen_obj)) = receiver {
                            // (0021) An `async` generator's requests give promises.
                            if self.is_async_gen(&gen_obj) {
                                return match method_name.as_ref() {
                                    // (0022) It is its own async iterator.
                                    "@@asyncIterator" => {
                                        self.push(Value::Generator(gen_obj))?;
                                        Ok(None)
                                    }
                                    "next" | "return" | "throw" => {
                                        let arg = args.into_iter().next().unwrap_or(Value::Undefined);
                                        match self.async_gen_request(gen_obj.id, Resume::of(&method_name, arg))? {
                                            Some(e) => Err(e),
                                            None => Ok(None),
                                        }
                                    }
                                    _ => Err(ZapcodeError::TypeError("object is not iterable (cannot read property Symbol(Symbol.iterator))".to_string())),
                                };
                            }
                            match method_name.as_ref() {
                                // (subnet patch) A generator is its own iterator.
                                "@@iterator" => {
                                    self.push(Value::Generator(gen_obj))?;
                                    return Ok(None);
                                }
                                // (subnet patch) Its body runs as a frame of
                                // the loop, which pushes the result.
                                "next" | "return" | "throw" => {
                                    let arg = args.into_iter().next().unwrap_or(Value::Undefined);
                                    match self.resume_generator(gen_obj.id, Resume::of(&method_name, arg), false)? {
                                        Resumed::Done(v) => Some(v),
                                        Resumed::Running(None) => return Ok(None),
                                        Resumed::Running(Some(e)) => return Err(e),
                                    }
                                }
                                _ => None,
                            }
                        } else {
                            None
                        }
                    }
                    // (subnet patch) Set and Map methods.
                    // (0029) Each kind's own (`Set.prototype.has` isn't
                    // `Map.prototype.has`), on its kind only.
                    "__collection__" | "__setcoll__" | "__weakmap__" | "__weakset__" => match receiver {
                        Some(Value::Map(m)) if coll_object(m.borrow().is_set, m.borrow().weak) == object_name.as_ref() => match self.call_collection_method(m, &method_name, args)? {
                            Collected::Existing(v) => {
                                self.push(v)?;
                                return Ok(None);
                            }
                            Collected::New(v) => Some(v),
                            Collected::Started => return Ok(None),
                            Collected::Unknown => None,
                        },
                        _ => None,
                    },
                    // (0031) `re[Symbol.split](s, limit)` & co.: `s.split(re, limit)`.
                    "__regexp__" if method_name.starts_with("@@") => {
                        if !receiver.as_ref().is_some_and(|r| re::regexp_of(r).is_some()) {
                            return Err(ZapcodeError::TypeError(format!("Method RegExp.prototype.{} called on incompatible receiver {}", &method_name[2..], receiver.as_ref().map_or("undefined".to_string(), |t| t.to_js_string()))));
                        }
                        let s: Arc<str> = Arc::from(args.first().map_or("undefined".to_string(), |v| v.to_js_string()).as_str());
                        let method = &method_name[2..];
                        let mut a = vec![receiver.clone().unwrap_or_default()];
                        a.extend(args.into_iter().skip(1));
                        match self.string_regexp(&s, method, &a)? {
                            Some(Some(v)) => Some(v),
                            Some(None) => return Ok(None),
                            None => builtins::call_builtin(&Value::String(s.clone()), method, &a, &mut self.stdout, &self.tracker, &self.limits)?,
                        }
                    }
                    // (0025) A RegExp's methods; the newer kinds'.
                    "__regexp__" => self.regexp_method(receiver, &method_name, &args)?,
                    // (0025) The registry's symbols are known by their key.
                    "__symbolstatic__" => Some(match method_name.as_ref() {
                        "for" => Value::Symbol(Arc::from(format!("\u{1}for\u{1}{}", args.first().map_or("undefined".to_string(), |v| v.to_js_string())).as_str())),
                        _ => match args.first() {
                            Some(Value::Symbol(k)) => k.strip_prefix("\u{1}for\u{1}").map_or(Value::Undefined, |d| Value::String(Arc::from(d))),
                            Some(v) => return Err(ZapcodeError::TypeError(format!("{} is not a symbol", v.to_js_string()))),
                            None => return Err(ZapcodeError::TypeError("undefined is not a symbol".to_string())),
                        },
                    }),
                    // (0026) A `DateTimeFormat`'s `format()` of no date: now, on
                    // the script's clock (`__now()`, a call of the loop).
                    "__intl__" if intl_vm::needs_clock(receiver.as_ref(), &method_name, &args) => {
                        self.with_clock(Pending::new(builtin_method("__intl__", &method_name), receiver.unwrap_or_default(), Vec::new()))?;
                        return Ok(None);
                    }
                    "__intl__" => self.intl_call(receiver, &method_name, &args)?,
                    // (0025) `Proxy.revocable`'s `revoke`.
                    // (0026) Strict mode's `arguments.callee`.
                    "__thrower__" => return Err(ZapcodeError::TypeError("'caller', 'callee', and 'arguments' properties may not be accessed on strict mode functions or the arguments objects for calls to them".to_string())),
                    "__revoke__" => {
                        if let Some(Value::Object(p)) = &receiver {
                            if let Some(value::Ext::Proxy { handler, .. }) = p.borrow_mut().ext_mut() {
                                *handler = None;
                            }
                        }
                        Some(Value::Undefined)
                    }
                    // (0032) node's own inspection of its `URL`, `URLSearchParams`,
                    // `TextEncoder`, `TextDecoder` (their prototypes'
                    // `[util.inspect.custom]`): of `this`, at the depth given.
                    "__ext__" if method_name.as_ref() == "@@inspect" => {
                        let value = receiver.clone().unwrap_or_default();
                        let depth = args.first().cloned().filter(|d| matches!(d, Value::Int(_) | Value::Float(_) | Value::Null));
                        let req = show::Req::Inspect { value, depth, opts: args.get(1).cloned().unwrap_or_default() };
                        match self.render(&req, &[]) {
                            Ok(t) => Some(Value::String(Arc::from(crate::utf16::display(&t).as_ref()))),
                            Err(_) => Some(Value::String(Arc::from(""))),
                        }
                    }
                    "__ext__" => match self.ext_call(receiver, &method_name, args)? {
                        ext::Called::Value(v) => Some(v),
                        ext::Called::Existing(v) => {
                            self.push(v)?;
                            return Ok(None);
                        }
                        ext::Called::Started => return Ok(None),
                    },
                    // (0025) The newer kinds' and namespaces' statics.
                    name if self.has_ext_static(name, &method_name) => match self.ext_static(name, &method_name, args)? {
                        Some(v) => Some(v),
                        None => return Ok(None),
                    },
                    // (0023) `Array.fromAsync`: the program's function for it.
                    "Array" if method_name.as_ref() == "fromAsync" => return self.array_from_async(args),
                    // (subnet patch) `Array.from` of a script's iterable or a
                    // generator iterates it (each `next()` a call of the loop).
                    // (0024) An `[Symbol.iterator]` that is there but no function.
                    "Array" if method_name.as_ref() == "from" && matches!(args.first(), Some(Value::Object(o)) if !o.borrow().is_iterator() && matches!(lookup_symbol(o, builtins::ITERATOR), Some(f) if !matches!(f, Value::Undefined | Value::Null) && !is_callable(&f) && !matches!(f, Value::BuiltinMethod { .. }))) => {
                        return Err(ZapcodeError::TypeError("%Array%.from requires that the property of the first argument, items[Symbol.iterator], when exists, be a function".to_string()));
                    }
                    // (0022) An async generator is not iterable: an array-like
                    // without a length, so `[]`.
                    "Array" if method_name.as_ref() == "from" && args.first().is_some_and(|v| matches!(v, Value::Generator(g) if !self.is_async_gen(g)) || tasks::script_iterator_fn(v).is_some()) => {
                        let mut args = args.into_iter();
                        let source = args.next().unwrap_or(Value::Undefined);
                        let f = args.next().filter(is_callable);
                        // (0026) Of a subclass: an instance of it.
                        let after = match species_static.clone() {
                            Some(c) => tasks::After::ArrayFromOf(f, c),
                            None => tasks::After::ArrayFrom(f),
                        };
                        self.drive_task(Task::collecting(source, None, after), None)?;
                        return Ok(None);
                    }
                    // (0025) A typed array's or URLSearchParams' items.
                    // (0032) Not of a detached buffer.
                    "Array" if method_name.as_ref() == "from" && args.first().is_some_and(binary::view_detached) => {
                        return Err(binary::detached_error("%TypedArray%.prototype.values"));
                    }
                    "Array" if method_name.as_ref() == "from" && args.first().is_some_and(Value::iterable_items_cheap) => {
                        let items = args[0].iterable_items().unwrap_or_default();
                        let mut rest = args;
                        rest[0] = Value::array(items);
                        if rest.get(1).is_some_and(is_callable) {
                            match self.array_from_mapped(rest)? {
                                Some(v) => Some(v),
                                None => return Ok(None),
                            }
                        } else {
                            Some(rest.swap_remove(0))
                        }
                    }
                    // (subnet patch) `Array.from(xs, f)` maps.
                    "Array" if method_name.as_ref() == "from" && matches!(args.get(1), Some(Value::Function(_))) => {
                        match self.array_from_mapped(args)? {
                            Some(v) => Some(v),
                            None => return Ok(None),
                        }
                    }
                    // (subnet patch) A symbol's `toString()`, `valueOf()`.
                    "__string_static__" if method_name.as_ref() == "raw" => Some(self.string_raw(&args)?),
                    "__string_static__" => Some(builtins::string_from_codes(&method_name, &args)?),
                    // (0025) `BigInt.asIntN`, `BigInt.asUintN`; a BigInt's methods.
                    "__bigint__" => Some(bigint::as_n(method_name.as_ref() == "asIntN", args.first().unwrap_or(&Value::Undefined), args.get(1).unwrap_or(&Value::Undefined))?),
                    "__bigintproto__" => match &receiver {
                        Some(Value::BigInt(b)) => Some(match method_name.as_ref() {
                            "valueOf" => Value::BigInt(b.clone()),
                            "toLocaleString" => Value::String(Arc::from(self.bigint_locale(b, &args)?.as_str())),
                            _ => {
                                let radix = match args.first() {
                                    None | Some(Value::Undefined) => 10.0,
                                    Some(v) => v.to_number().trunc(),
                                };
                                if !(2.0..=36.0).contains(&radix) {
                                    return Err(ZapcodeError::RangeError("toString() radix must be between 2 and 36".to_string()));
                                }
                                Value::String(Arc::from(bigint::to_radix(b, radix as u32).as_str()))
                            }
                        }),
                        _ => None,
                    },
                    // (0025) Through `Intl`.
                    "__numproto__" if method_name.as_ref() == "toLocaleString" && matches!(&receiver, Some(Value::Int(_) | Value::Float(_))) => {
                        let x = receiver.as_ref().map_or(f64::NAN, Value::to_number);
                        Some(Value::String(Arc::from(self.number_locale(x, &args)?.as_str())))
                    }
                    // (0034) `Boolean.prototype`'s own, of booleans only.
                    "__numproto__" if object_name.ends_with("@Boolean.prototype") && !matches!(&receiver, Some(Value::Bool(_))) => {
                        return Err(ZapcodeError::TypeError(format!("Boolean.prototype.{method_name} requires that 'this' be a Boolean")));
                    }
                    "__numproto__" => match &receiver {
                        Some(r) => builtins::call_number_method(r, &method_name, &args)?,
                        None => None,
                    },
                    "__symbol__" => match receiver {
                        Some(Value::Symbol(s)) if matches!(method_name.as_ref(), "valueOf" | "@@toPrimitive") => Some(Value::Symbol(s)),
                        Some(sym @ Value::Symbol(_)) => Some(Value::String(Arc::from(sym.to_js_string().as_str()))),
                        _ => None,
                    },
                    // (subnet patch) A `new Promise` executor's `resolve`/`reject`.
                    "__settle__" => {
                        let p = receiver.unwrap_or_default();
                        self.settle_call(&p, method_name.as_ref() == "reject", args)?;
                        Some(Value::Undefined)
                    }
                    // (subnet patch) Rejected promises are kept track of.
                    "Promise" => self.promise_static(&method_name, args)?,
                    "__promise__" => {
                        if let Some(promise) = receiver {
                            match self.execute_promise_method(promise, &method_name, args)? {
                                Some(v) => Some(v),
                                // (subnet patch) A task, which pushes it.
                                None => return Ok(None),
                            }
                        } else {
                            None
                        }
                    }
                    // (subnet patch) What lists an object's own
                    // properties runs their getters.
                    // (subnet patch) As tasks: their getters (and
                    // setters) are calls of the loop.
                    // (0025) `Object.groupBy`, `Map.groupBy`: the callback on
                    // each item, as calls of the loop.
                    "Object" | "Map" if method_name.as_ref() == "groupBy" => {
                        self.group_by(args, object_name.as_ref() == "Map")?;
                        return Ok(None);
                    }
                    "JSON" if method_name.as_ref() == "stringify" => {
                        self.json_stringify(args)?;
                        return Ok(None);
                    }
                    // (0025) A reviver, called on each value (as calls of the loop).
                    "JSON" if method_name.as_ref() == "parse" && args.get(1).is_some_and(is_callable) => {
                        let parsed = builtins::call_global_method("JSON", "parse", &args[..1], &mut self.stdout, &self.tracker, &self.limits)?.unwrap_or_default();
                        self.drive_task(tasks::Revive::task(parsed, args[1].clone()), None)?;
                        return Ok(None);
                    }
                    // (0027) `Object.fromEntries` of a generator or a script's iterable.
                    "Object" if method_name.as_ref() == "fromEntries" && args.first().is_some_and(|v| matches!(v, Value::Generator(_)) || tasks::script_iterator_fn(v).is_some()) => {
                        let src = args.into_iter().next().unwrap_or_default();
                        self.drive_task(Task::collecting(src, None, tasks::After::FromEntries), None)?;
                        return Ok(None);
                    }
                    "Object" if matches!(method_name.as_ref(), "values" | "entries" | "assign") => {
                        self.object_listing(&method_name, args)?;
                        return Ok(None);
                    }
                    // (0027) `Iterator.prototype`'s methods, a helper's, `Iterator.from`.
                    "__iterproto__" => {
                        self.iterator_method(receiver, &method_name, args)?;
                        return Ok(None);
                    }
                    "performance" | "crypto" | "crypto.subtle" | "__webapi__" => {
                        self.web_api(&object_name, &method_name, args)?;
                        return Ok(None);
                    }
                    "__iterhelper__" => {
                        self.helper_method(receiver, &method_name)?;
                        return Ok(None);
                    }
                    // (0036) A `Segments` object's `containing(i)` and iterator.
                    "__segments__" => {
                        let items = match &receiver {
                            Some(Value::Object(o)) => o.borrow().symbol(builtins::SEGMENTS).cloned(),
                            _ => None,
                        };
                        let Some(Value::Array(items)) = items else {
                            return Err(ZapcodeError::TypeError(format!("Method %Segments.prototype%.{} called on incompatible receiver {}", if method_name.as_ref() == "containing" { "containing" } else { "@@iterator" }, receiver.as_ref().map(|r| r.to_js_string()).unwrap_or_else(|| "undefined".to_string()))));
                        };
                        let out = if method_name.as_ref() == "containing" {
                            let n = args.first().cloned().unwrap_or_default().to_number();
                            let i = if n.is_nan() { 0.0 } else { n.trunc() };
                            items.to_vec().into_iter().find(|seg| {
                                let Value::Object(s) = seg else { return false };
                                let s = s.borrow();
                                let at = s.get("index").map_or(0.0, |v| v.to_number());
                                let len = s.get("segment").map_or(0, |v| crate::utf16::len(&v.to_js_string())) as f64;
                                i >= at && i < at + len
                            }).unwrap_or_default()
                        } else {
                            Value::iterator_tagged(Value::Array(items), "Segmenter String Iterator")
                        };
                        self.push_new(out)?;
                        return Ok(None);
                    }
                    "Iterator" if method_name.as_ref() == "from" => {
                        self.iterator_from(args.into_iter().next().unwrap_or_default())?;
                        return Ok(None);
                    }
                    // (subnet patch) An iterator is its own iterable.
                    "__iterator__" if matches!(method_name.as_ref(), "@@iterator" | "@@asyncIterator") => match receiver {
                        Some(it) => {
                            self.push(it)?;
                            return Ok(None);
                        }
                        None => None,
                    },
                    // (subnet patch) `Object.prototype`'s methods, and an error's `toString`.
                    // (0024) A function's tag says what kind it is; a
                    // `[Symbol.toStringTag]` getter runs (as a call of the loop).
                    "Object.prototype" if method_name.as_ref() == "toString" && matches!(&receiver, Some(Value::Function(_))) => {
                        let Some(Value::Function(c)) = &receiver else { unreachable!() };
                        let f = &self.program.functions[c.func_id().0];
                        Some(Value::String(Arc::from(match (f.is_async, f.is_generator) {
                            (true, true) => "[object AsyncGeneratorFunction]",
                            (false, true) => "[object GeneratorFunction]",
                            (true, false) => "[object AsyncFunction]",
                            _ => "[object Function]",
                        })))
                    }
                    "Object.prototype" if method_name.as_ref() == "toString" && matches!(&receiver, Some(Value::Object(o)) if tag_getter(o).is_some()) => {
                        let v = receiver.clone().unwrap_or_default();
                        return self.drive_task(Task::tag(v), None).map(|_| None);
                    }
                    // (0030) The legacy accessors' methods.
                    "Object.prototype" if matches!(method_name.as_ref(), "__defineGetter__" | "__defineSetter__") => {
                        let key = args.first().map(|k| k.to_js_string()).unwrap_or_else(|| "undefined".to_string());
                        let f = args.get(1).cloned().unwrap_or_default();
                        if !is_callable(&f) {
                            return Err(ZapcodeError::TypeError(format!("Object.prototype.{method_name}: Expecting function")));
                        }
                        match &receiver {
                            Some(Value::Object(o)) if o.builtin_identity().is_none() => {
                                if o.borrow().level() > 0 && !o.borrow().has_own(&key) {
                                    return Err(ZapcodeError::TypeError(format!("Cannot define property {key}, object is not extensible")));
                                }
                                o.borrow_mut().define_accessor(Arc::from(key.as_str()), f, method_name.as_ref() == "__defineSetter__");
                            }
                            Some(Value::Object(o)) => return Err(ZapcodeError::TypeError(format!("Cannot define property {key}, object is not extensible{}", if o.builtin_identity().is_some() { "" } else { "" }))),
                            _ => {}
                        }
                        Some(Value::Undefined)
                    }
                    "Object.prototype" if matches!(method_name.as_ref(), "__lookupGetter__" | "__lookupSetter__") => {
                        let key = args.first().map(|k| k.to_js_string()).unwrap_or_else(|| "undefined".to_string());
                        Some(match &receiver {
                            Some(Value::Object(o)) => match lookup(o, &key) {
                                Found::Accessor(a) => (if method_name.as_ref() == "__lookupGetter__" { a.get } else { a.set }).unwrap_or_default(),
                                _ => Value::Undefined,
                            },
                            _ => Value::Undefined,
                        })
                    }
                    "Object.prototype" => builtins::object_proto_method(receiver.as_ref(), &method_name, &args),
                    // (0030) Its `name` or `message` a getter: called.
                    "Error.prototype" if matches!(&receiver, Some(Value::Object(o)) if o.error_text_calls()) => {
                        let err = receiver.clone().unwrap_or_default();
                        return self.drive_task(Task::ErrText { err, parts: Vec::new(), stack: false }, None).map(|_| None);
                    }
                    "Error.prototype" => Some(Value::String(Arc::from(match &receiver {
                        Some(Value::Object(o)) => o.error_text(),
                        _ => "Error".to_string(),
                    }.as_str()))),
                    // (subnet patch) The built-in global functions as values.
                    "__global__" if matches!(method_name.as_ref(), "String" | "Number") && args.first().is_some_and(needs_prim) => {
                        let hint = if method_name.as_ref() == "String" { tasks::Hint::String } else { tasks::Hint::Number };
                        self.drive_task(Task::prim(args[..1].to_vec(), hint, tasks::PrimOp::Global(method_name.clone())), None)?;
                        return Ok(None);
                    }
                    // (0025) As node's console: values shown as `util.inspect`
                    // shows them; a `%s` of an object with its own `toString`
                    // runs it first (as calls of the loop).
                    "console" if !console_converts(&args).is_empty() => {
                        let at = console_converts(&args);
                        let values = at.iter().map(|&i| args[i].clone()).collect();
                        self.drive_task(Task::prim(values, tasks::Hint::String, tasks::PrimOp::ConsoleSome(method_name.clone(), args, at)), None)?;
                        return Ok(None);
                    }
                    // (0029) Their own inspections are calls of the loop.
                    "console" if matches!(method_name.as_ref(), "log" | "info" | "debug" | "warn" | "error" | "trace") => {
                        let req = show::Req::Format(args);
                        match self.render(&req, &[]) {
                            Ok(t) => {
                                self.console_text(&method_name, &t);
                                Some(Value::Undefined)
                            }
                            Err(_) => {
                                self.drive_task(Task::Inspect { req, results: Vec::new(), waiting: false, console: Some(method_name.clone()) }, None)?;
                                return Ok(None);
                            }
                        }
                    }
                    "console" => {
                        self.console(&method_name, &args)?;
                        Some(Value::Undefined)
                    }
                    // (0025) What `console.log(...args)` would write, and
                    // `util.inspect(v, { depth })`: for a host's own console
                    // (the prelude's).
                    "__global__" if method_name.as_ref() == "structuredClone" => {
                        if !matches!(args.get(1), None | Some(Value::Undefined | Value::Null | Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_))) {
                            return Err(ZapcodeError::TypeError("Failed to execute 'structuredClone': Options cannot be converted to a dictionary".to_string()));
                        }
                        // (0032) `{ transfer: [buffer, …] }`: each moved into the copy, left detached.
                        let transfer = match args.get(1) {
                            Some(Value::Object(o)) => o.borrow().get("transfer").cloned().and_then(|t| t.iterable_items()),
                            _ => None,
                        };
                        let v = args.into_iter().next().unwrap_or_default();
                        let mut task = clone::CloneTask::new(v);
                        for b in transfer.unwrap_or_default() {
                            if binary::is_detached(&b) {
                                return Err(clone::dom_exception("DataCloneError", "Cannot transfer object of unsupported type.", 25));
                            }
                            let Some(bytes) = binary::buffer_bytes(&b) else { return Err(clone::dom_exception("DataCloneError", "Value not transferable", 25)) };
                            if task.transferred(&b) {
                                return Err(clone::dom_exception("DataCloneError", "ArrayBuffer at index 1 is a duplicate of an earlier ArrayBuffer. Duplicate ArrayBuffers in the transfer list are not allowed.", 25));
                            }
                            self.tracker.check_alloc_request(bytes.len(), &self.limits)?;
                            task.transfer(b.clone(), binary::buffer(bytes));
                            binary::detach(&b);
                        }
                        self.drive_task(Task::Clone(Box::new(task)), None)?;
                        return Ok(None);
                    }
                    "__global__" if method_name.as_ref() == "__dateLocale" => Some(self.date_locale(&args)?),
                    // (0026) Timers.
                    "__global__" if timers::FUNCTIONS.contains(&method_name.as_ref()) => match self.timer_call(&method_name, args)? {
                        Some(v) => Some(v),
                        None => return Ok(None),
                    },
                    // (0025) A microtask: as a resolved promise's `then`.
                    "__global__" if method_name.as_ref() == "queueMicrotask" => {
                        let f = args.into_iter().next().unwrap_or_default();
                        if !is_callable(&f) {
                            return Err(ZapcodeError::TypeError(format!("The \"callback\" argument must be of type function. Received {}", f.to_js_string())));
                        }
                        let p = self.promise_of(Value::Undefined)?;
                        let wrapped = ext::bound_call(f, Value::Undefined, Vec::new());
                        // (0031) Marked: its frame has node's below it.
                        if let Value::Object(w) = &wrapped {
                            w.borrow_mut().set_symbol(Arc::from(value::MICROTASK_MARK), Value::Bool(true));
                        }
                        match self.execute_promise_method(p, "then", vec![wrapped])? {
                            Some(_) | None => {}
                        }
                        Some(Value::Undefined)
                    }
                    // (0029) `__format(...args)` (what `console.log` writes),
                    // `__inspect(v, depth, options)` and `util.inspect(v,
                    // options)` (what a custom inspection is given):
                    // their own inspections made as calls of the loop.
                    "__global__" | "__inspect__" if matches!(method_name.as_ref(), "__format" | "__formatWith" | "__inspect" | "inspect") => {
                        let mut a = args.into_iter();
                        let req = match method_name.as_ref() {
                            // (0029) A `%s` of an object with a `toString` of its own: run first.
                            "__format" if !console_converts(&a.as_slice().to_vec()).is_empty() => {
                                let args: Vec<Value> = a.collect();
                                let at = console_converts(&args);
                                let values = at.iter().map(|&i| args[i].clone()).collect();
                                self.drive_task(Task::prim(values, tasks::Hint::String, tasks::PrimOp::ConsoleSome(Arc::from(FORMAT_MARK), args, at)), None)?;
                                return Ok(None);
                            }
                            "__format" => show::Req::Format(a.collect()),
                            // (0032) The options, marked, before the arguments.
                            "__formatWith" => {
                                let opts = a.next().unwrap_or_default();
                                let mut m = ObjectData::from(IndexMap::new());
                                m.set_symbol(Arc::from(show::FORMAT_OPTS), opts);
                                let mut all = vec![Value::Object(ObjectRef::new(m))];
                                all.extend(a);
                                show::Req::Format(all)
                            }
                            "__inspect" => {
                                let value = a.next().unwrap_or_default();
                                let depth = a.next().unwrap_or(Value::Int(2));
                                // (0031) A depth below 0: an object as node cuts it
                                // there (`[EventEmitter]`): (0036) the build's (`Build::below`).
                                show::Req::Inspect { value, depth: Some(depth), opts: a.next().unwrap_or_default() }
                            }
                            _ => {
                                let value = a.next().unwrap_or_default();
                                show::Req::Inspect { value, depth: None, opts: a.next().unwrap_or_default() }
                            }
                        };
                        match self.render(&req, &[]) {
                            Ok(t) => Some(Value::String(Arc::from(crate::utf16::display(&t).as_ref()))),
                            Err(_) => {
                                self.drive_task(Task::Inspect { req, results: Vec::new(), waiting: false, console: None }, None)?;
                                return Ok(None);
                            }
                        }
                    }
                    // (0029) A host's object's view (what its inspection and
                    // `String(e)` show of it), kept where no listing sees it.
                    "__global__" if method_name.as_ref() == "__hostView" => match (args.first(), args.len()) {
                        // Its view (`undefined` if it has none).
                        (Some(Value::Object(o)), 1) => Some(o.borrow().symbol(show::HOST_VIEW).cloned().unwrap_or_default()),
                        (Some(Value::Object(o)), _) => {
                            o.borrow_mut().set_symbol(Arc::from(show::HOST_VIEW), args.get(1).cloned().unwrap_or_default());
                            Some(Value::Undefined)
                        }
                        _ => Some(Value::Undefined),
                    },
                    // (0029) `Error.captureStackTrace(o, f)`.
                    "__errorstatic__" if method_name.as_ref() == "captureStackTrace" => {
                        let Some(Value::Object(o)) = args.first().cloned() else {
                            return Err(ZapcodeError::TypeError("invalid_argument".to_string()));
                        };
                        let above = match args.get(1) {
                            Some(Value::Function(f)) => Some(f.func_id().0),
                            Some(Value::Object(c)) => match c.borrow().class().map(|cd| cd.constructor.clone()) {
                                Some(Value::Function(f)) => Some(f.func_id().0),
                                _ => None,
                            },
                            _ => None,
                        };
                        self.capture_stack(&o, above)?;
                        Some(Value::Undefined)
                    }
                    "__errorstatic__" => Some(match args.first() {
                        Some(Value::Object(o)) => o.stack_value(),
                        _ => Value::Undefined,
                    }),
                    // (0029) Errors' `stack` accessor.
                    // (0030) Its first line made now, its `name` or `message` a getter.
                    "__stackget__" if matches!(receiver.as_ref(), Some(Value::Object(o)) if o.stack_pending() && o.error_text_calls()) => {
                        let err = receiver.clone().unwrap_or_default();
                        return self.drive_task(Task::ErrText { err, parts: Vec::new(), stack: true }, None).map(|_| None);
                    }
                    "__stackget__" => Some(match receiver.as_ref() {
                        Some(Value::Object(o)) => o.stack_value(),
                        _ => Value::Undefined,
                    }),
                    "__stackset__" => {
                        if let Some(Value::Object(o)) = receiver.as_ref() {
                            o.borrow_mut().set_symbol(Arc::from(crate::value::ERR_STACK), args.into_iter().next().unwrap_or_default());
                        }
                        Some(Value::Undefined)
                    }
                    // (0030) A built-in's accessor, as its descriptor gives it
                    // (`get size`): the property of its receiver.
                    "__builtinget__" | "__builtinset__" => {
                        let key = method_name.split_once(' ').map_or("", |(_, k)| k).to_string();
                        let key = match key.strip_prefix('[').and_then(|k| k.strip_suffix(']')) {
                            Some(sym) => Value::Symbol(Arc::from(sym)),
                            // A registered symbol's (`setTimeout`'s promisified one).
                            None if key.is_empty() => Value::Symbol(Arc::from(PROMISIFY)),
                            None => Value::String(Arc::from(key.as_str())),
                        };
                        let Some(r) = receiver.clone() else {
                            return Err(ZapcodeError::TypeError(format!("Method {method_name} called on incompatible receiver undefined")));
                        };
                        if object_name.as_ref() == "__builtinset__" {
                            self.push(r)?;
                            self.push(key)?;
                            self.push(args.into_iter().next().unwrap_or_default())?;
                            self.op_set_index()?;
                            self.pop()?;
                            Some(Value::Undefined)
                        } else {
                            self.push(r)?;
                            self.push(key)?;
                            self.op_get_index()?;
                            return Ok(None);
                        }
                    }
                    // (0029) The global object's accessors (`get performance`).
                    "__globalget__" => self.global_get(object_name.split_once('@').map_or(method_name.trim_start_matches("get "), |(_, k)| k)),
                    // (0033) A lazy global assigned: now a data property.
                    "__lazyset__" => {
                        self.lazy_settle(&method_name, args.into_iter().next().unwrap_or_default());
                        Some(Value::Undefined)
                    }
                    "__globalset__" => {
                        self.globals.insert(object_name.split_once('@').map_or(method_name.trim_start_matches("set "), |(_, k)| k).to_string(), args.into_iter().next().unwrap_or_default());
                        Some(Value::Undefined)
                    }
                    "__inspect__" => Some(match args.into_iter().next() {
                        Some(v @ Value::String(_)) => v,
                        Some(v) => Value::String(Arc::from(v.to_js_string().as_str())),
                        None => Value::String(Arc::from("undefined")),
                    }),
                    "__global__" => {
                        symbol_to_number(&method_name, &args)?;
                        check_uri(&method_name, &args)?;
                        builtins::call_global(&method_name, &args)?
                    }
                    "__number__" => builtins::call_number_static(&method_name, &args),
                    // (subnet patch) `f.call(this, ...args)`, `f.apply(this, args)`,
                    // `f.bind(this, ...args)`.
                    // (0031) `Function.prototype[Symbol.hasInstance]`: `instanceof`
                    // without the receiver's own `[Symbol.hasInstance]`.
                    "__fn__" if method_name.as_ref() == "@@hasInstance" => {
                        let target = receiver.unwrap_or_default();
                        if !is_callable(&target) && !matches!(&target, Value::Object(o) if o.borrow().class().is_some() || builtins::builtin_name(&Value::Object(o.clone())).is_some()) {
                            Some(Value::Bool(false))
                        } else {
                            let left = args.into_iter().next().unwrap_or_default();
                            Some(Value::Bool(ordinary_instance_of(&ext::unwrap_proxy(&left), &target)))
                        }
                    }
                    "__fn__" => {
                        let Some(target) = receiver else {
                            return Err(ZapcodeError::TypeError(format!("Function.prototype.{method_name} called on undefined")));
                        };
                        // (0025) Its source (a built-in's as V8 writes it).
                        if method_name.as_ref() == "toString" {
                            self.push_new(Value::String(Arc::from(target.to_js_string().as_str())))?;
                            return Ok(None);
                        }
                        let mut args = args.into_iter();
                        let this = args.next().unwrap_or(Value::Undefined);
                        if method_name.as_ref() == "bind" {
                            if !is_callable(&target) && !matches!(&target, Value::BuiltinMethod { .. }) && !matches!(&target, Value::Object(o) if o.borrow().class().is_some()) {
                                return Err(ZapcodeError::TypeError("Bind must be called on a function".to_string()));
                            }
                            let bound = value::Bound::new(target, this, args.collect());
                            self.tracker.track_allocation(&self.limits)?;
                            self.push_new(Value::Object(ObjectRef::new(ObjectData::with_kind(IndexMap::new(), ObjectKind::Bound(Box::new(bound))))))?;
                            return Ok(None);
                        }
                        let rest: Vec<Value> = match method_name.as_ref() {
                            "apply" => match args.next() {
                                Some(Value::Array(a)) => a.to_vec(),
                                None | Some(Value::Undefined | Value::Null) => Vec::new(),
                                // (0026) An array-like (`arguments`) by its `length`.
                                Some(other @ (Value::Object(_) | Value::Function(_))) => array_like(&other),
                                Some(other) => other.iterable_items().ok_or_else(|| ZapcodeError::TypeError("CreateListFromArrayLike called on non-object".to_string()))?,
                            },
                            _ => args.collect(),
                        };
                        self.last_receiver = (!matches!(this, Value::Undefined)).then_some(this);
                        self.last_receiver_source = None;
                        return self.call_value(target, rest);
                    }
                    // (subnet patch) An iterator's `next()`.
                    // (0032) `%ArrayIteratorPrototype%.next` & co.: on an
                    // iterator of their kind only.
                    kind if builtins::ITERATOR_PROTOS[..7].contains(&kind) && method_name.as_ref() == "next" => match &receiver {
                        Some(Value::Object(o)) if o.borrow().iterator().is_some_and(|it| format!("{}.prototype", it.tag_name()) == kind) => {
                            let item = o.borrow_mut().iterator_mut().and_then(IterState::next_item);
                            let done = item.is_none();
                            Some(self.make_iterator_result(item.unwrap_or(Value::Undefined), done))
                        }
                        other => {
                            let shown = match other {
                                // (0032) An iterator by its tag, as V8 shows one.
                                Some(Value::Object(o)) if o.borrow().iterator().is_some_and(|it| it.tag_name() != "Object") => format!("[object {}]", o.borrow().iterator().map(|it| it.tag_name()).unwrap_or_default()),
                                Some(Value::Object(o)) => self.object_tag(o),
                                Some(v) => v.to_js_string(),
                                None => "undefined".to_string(),
                            };
                            return Err(ZapcodeError::TypeError(format!("Method {kind}.next called on incompatible receiver {shown}")));
                        }
                    },
                    "__iterator__" if method_name.as_ref() == "next" => match &receiver {
                        Some(Value::Object(o)) if o.borrow().is_iterator() => {
                            let item = o.borrow_mut().iterator_mut().and_then(IterState::next_item);
                            let done = item.is_none();
                            Some(self.make_iterator_result(item.unwrap_or(Value::Undefined), done))
                        }
                        _ => None,
                    },
                    global_name => builtins::call_global_method(
                        global_name,
                        &method_name,
                        &args,
                        &mut self.stdout,
                        &self.tracker,
                        &self.limits,
                    )?,
                };
                // console.* appended to `stdout`: charge it now that
                // the call is done, and audit if the quarter-limit
                // has accumulated.
                self.from_species = None;
                let appended = self.stdout.len().saturating_sub(stdout_before);
                if appended > 0 && self.tracker.charge_bytes(appended, &self.limits) {
                    self.audit_memory()?;
                }
                let result = match (result, species, species_static) {
                    (Some(v), Some(subclass::Species::Proto(p)), _) => {
                        subclass::set_proto_of(&v, &p);
                        Some(v)
                    }
                    // A species with a constructor of its own: `new`ed, given the items.
                    (Some(Value::Array(a)), Some(subclass::Species::Construct(c)), _) => {
                        let n = if method_name.as_ref() == "concat" || method_name.as_ref() == "flat" { 0 } else { a.len() };
                        let items = a.take_items();
                        self.drive_task(Task::Fill { call: Some(Box::new(tasks::Pending::construct(c, vec![Value::Int(n as i64)]))), items }, None)?;
                        return Ok(None);
                    }
                    (Some(v), _, Some(c)) => match self.species_static(&c, &object_name, &method_name, v)? {
                        Some(v) => Some(v),
                        // A constructor runs: what it makes is pushed.
                        None => return Ok(None),
                    },
                    (r, _, _) => r,
                };
                match result {
                    Some(val) => self.push_new(val)?,
                    None => {
                        return Err(ZapcodeError::TypeError(match (text, receiver_error(&object_name, &method_name, receiver_seen.as_ref())) {
                            // (0028) A built-in method on what it can't take, as V8 words it.
                            (_, Some(m)) => m,
                            (Some(t), None) => format!("{t} is not a function"),
                            (None, None) => format!("{}.{} is not a function", object_name, method_name),
                        }));
                    }
                }
            }
            // (subnet patch) A built-in error class called without `new`
            // makes one all the same, as in JavaScript.
            Value::Object(c) if matches!(c.borrow().class().map(|c| &c.constructor), Some(Value::BuiltinMethod { object_name, .. }) if object_name.as_ref() == "__error__") => {
                self.last_receiver = None;
                let proto = c.borrow().class().map(|c| c.prototype.clone());
                let o = ObjectRef::new(ObjectData::new(IndexMap::new(), proto));
                builtins::init_error(&o, &args);
                self.set_stack(&o)?;
                self.tracker.track_allocation(&self.limits)?;
                self.push_new(Value::Object(o))?;
            }
            // (subnet patch) `Symbol(description)`: a new symbol, unique.
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("Symbol") => {
                self.last_receiver = None;
                let description = match args.first() {
                    None | Some(Value::Undefined) => None,
                    Some(v) => Some(v.to_js_string()),
                };
                let key = value::new_symbol_key(self.next_symbol_id, description.as_deref());
                self.next_symbol_id += 1;
                self.tracker.track_allocation(&self.limits)?;
                self.push(Value::Symbol(key))?;
            }
            // (0031) `%TypedArray%` is called by no one.
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("TypedArray") => {
                return Err(ZapcodeError::TypeError("Abstract class TypedArray not directly constructable".to_string()));
            }
            // (0025) `RegExp(…)` makes one; the others need `new`.
            Value::Object(_) if builtins::builtin_name(&callee).is_some_and(|n| is_ext_constructor(&n)) => {
                self.last_receiver = None;
                let name = builtins::builtin_name(&callee).unwrap_or_default();
                if matches!(name.as_ref(), "RegExp" | "Intl.NumberFormat" | "Intl.DateTimeFormat" | "Intl.Collator" | "Intl.PluralRules") {
                    if let Some(v) = self.construct_ext(&name, args)? {
                        self.push_new(v)?;
                    }
                    return Ok(None);
                }
                return Err(ZapcodeError::TypeError(format!("Constructor {} requires 'new'", name.rsplit('.').next().unwrap_or(&name))));
            }
            // (subnet patch) `Function(source)` would be eval.
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("Function") => return Err(function_constructor()),
            // (0035) `Function.prototype()`: V8's does nothing, gives `undefined`.
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("Function.prototype") => {
                self.last_receiver = None;
                self.last_receiver_source = None;
                self.push(Value::Undefined)?;
            }
            // (0024) `Array(n)`, `Array(a, b)`: as `new Array(…)`.
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("Array") => {
                self.last_receiver = None;
                let a = self.new_array(args)?;
                self.push_new(a)?;
            }
            // (0024) `Object(v)`: an object (`v` itself if it is one).
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("Object") => {
                self.last_receiver = None;
                match args.into_iter().next() {
                    Some(o @ (Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_))) => self.push(o)?,
                    // (0027) A primitive's wrapper.
                    Some(p @ (Value::String(_) | Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::BigInt(_) | Value::Symbol(_))) => self.push_new(builtins::boxed(p, None))?,
                    _ => self.push_new(Value::object(IndexMap::new()))?,
                }
            }
            // (0025) A proxy: its `apply` trap, or its target called.
            Value::Object(_) if ext::proxy_of(&callee).is_some() => {
                let (target, handler) = ext::proxy_of(&callee).expect("a proxy");
                let handler = handler.ok_or_else(|| ext::revoked("apply"))?;
                let this = self.last_receiver.take().unwrap_or_default();
                self.last_receiver_source = None;
                return match ext::trap(&handler, "apply") {
                    Some(t) => {
                        self.last_receiver = Some(handler);
                        self.call_value(t, vec![target, this, Value::array(args)])
                    }
                    None => {
                        self.last_receiver = (!matches!(this, Value::Undefined)).then_some(this);
                        self.call_value(target, args)
                    }
                };
            }
            // (subnet patch) A bound function: its target, called with its
            // `this` and its arguments first.
            Value::Object(o) if o.borrow().bound().is_some() => {
                let (target, this, args) = o.borrow().bound().expect("bound").call(args);
                self.last_receiver = (!matches!(this, Value::Undefined)).then_some(this);
                self.last_receiver_source = None;
                return self.call_value(target, args);
            }
            // (subnet patch) A class is called with `new` only.
            // (0030) A host's class standing in for a native function (`Date`)
            // called without `new`: what its host view gives (`Date()`, text).
            Value::Object(c) if c.borrow().class().is_some_and(|cd| cd.span == (0, 0)) && matches!(c.borrow().symbol(show::HOST_VIEW), Some(Value::Function(_))) => {
                let f = c.borrow().symbol(show::HOST_VIEW).cloned().unwrap_or_default();
                self.last_receiver = None;
                self.last_receiver_source = None;
                return self.call_value(f, args);
            }
            Value::Object(c) if c.borrow().class().is_some() => {
                let name = c.borrow().class().map(|c| c.name.clone()).unwrap_or_default();
                return Err(ZapcodeError::TypeError(format!("Class constructor {name} cannot be invoked without 'new'")));
            }
            _ => {
                return Err(ZapcodeError::TypeError(format!(
                    "{} is not a function",
                    text.map_or_else(|| callee.to_js_string(), |t| t.to_string())
                )));
            }
        }
        Ok(None)
    }

    /// (subnet patch) A binary operator on two values (primitives, or
    /// objects without conversions of their own).
    fn binary_value(&mut self, instr: &Instruction, left: Value, right: Value) -> Result<Value> {
        // (0025) An integer past 2^53 is no exact number: a float, as
        // JavaScript has it.
        let int_or = |r: Option<i64>, f: f64| r.filter(|n| n.unsigned_abs() <= 1 << 53).map_or(Value::Float(f), Value::Int);
        // (0024) `==`, `!=` (symbols are compared, not converted).
        match instr {
            Instruction::Eq => return Ok(Value::Bool(loose_eq(&left, &right))),
            Instruction::Neq => return Ok(Value::Bool(!loose_eq(&left, &right))),
            _ => {}
        }
        // (0027) A wrapper (with no conversions of a script's) as its value.
        let unbox = |v: Value| if needs_prim(&v) { v } else { builtins::unboxed(&v).unwrap_or(v) };
        let (left, right) = (unbox(left), unbox(right));
        // (subnet patch) A symbol is not converted implicitly: (0023) to a
        // string by a `+` with a string, else to a number.
        if matches!(left, Value::Symbol(_)) || matches!(right, Value::Symbol(_)) {
            let to = if matches!(instr, Instruction::Add) && (matches!(left, Value::String(_)) || matches!(right, Value::String(_))) { "string" } else { "number" };
            return Err(ZapcodeError::TypeError(format!("Cannot convert a Symbol value to a {to}")));
        }
        // (0025) A BigInt: with a BigInt (or concatenated, or compared).
        if matches!(left, Value::BigInt(_)) || matches!(right, Value::BigInt(_)) {
            let concat = matches!(instr, Instruction::Add) && (matches!(left, Value::String(_)) || matches!(right, Value::String(_)));
            if let (false, Instruction::Lt | Instruction::Lte | Instruction::Gt | Instruction::Gte) = (concat, instr) {
                let o = bigint::compare(&left, &right);
                return Ok(Value::Bool(match (instr, o) {
                    (_, None) => false,
                    (Instruction::Lt, Some(o)) => o.is_lt(),
                    (Instruction::Lte, Some(o)) => o.is_le(),
                    (Instruction::Gt, Some(o)) => o.is_gt(),
                    (_, Some(o)) => o.is_ge(),
                }));
            }
            if !concat {
                if let Some(v) = bigint::binary(instr, &left, &right)? {
                    return Ok(v);
                }
            }
        }
        Ok(match instr {
            Instruction::Add => match (&left, &right) {
                (Value::Int(a), Value::Int(b)) => int_or(a.checked_add(*b), *a as f64 + *b as f64),
                (Value::Float(a), Value::Float(b)) => Value::Float(a + b),
                (Value::Int(a), Value::Float(b)) => Value::Float(*a as f64 + b),
                (Value::Float(a), Value::Int(b)) => Value::Float(a + *b as f64),
                (Value::String(a), _) => {
                    let rhs = right.to_js_string();
                    let new_len = a.len().saturating_add(rhs.len());
                    if new_len > MAX_STRING_BYTES {
                        return Err(ZapcodeError::AllocationLimitExceeded);
                    }
                    let mut s = a.to_string();
                    crate::utf16::push(&mut s, &rhs);
                    self.tracker.track_allocation(&self.limits)?;
                    Value::String(Arc::from(s.as_str()))
                }
                (_, Value::String(b)) => {
                    let lhs = left.to_js_string();
                    let new_len = lhs.len().saturating_add(b.len());
                    if new_len > MAX_STRING_BYTES {
                        return Err(ZapcodeError::AllocationLimitExceeded);
                    }
                    let mut s = lhs;
                    crate::utf16::push(&mut s, b);
                    self.tracker.track_allocation(&self.limits)?;
                    Value::String(Arc::from(s.as_str()))
                }
                // (0025) An object (an array, a Map, a function) is its
                // string: `[] + []` is `""`.
                (l, r) if [l, r].iter().any(|v| matches!(v, Value::Array(_) | Value::Object(_) | Value::Map(_) | Value::Function(_) | Value::BuiltinMethod { .. } | Value::Generator(_))) => {
                    let mut s = l.to_js_string();
                    crate::utf16::push(&mut s, &r.to_js_string());
                    if s.len() > MAX_STRING_BYTES {
                        return Err(ZapcodeError::AllocationLimitExceeded);
                    }
                    self.tracker.track_allocation(&self.limits)?;
                    Value::String(Arc::from(s.as_str()))
                }
                _ => Value::Float(left.to_number() + right.to_number()),
            },
            Instruction::Sub => match (&left, &right) {
                (Value::Int(a), Value::Int(b)) => int_or(a.checked_sub(*b), *a as f64 - *b as f64),
                _ => Value::Float(left.to_number() - right.to_number()),
            },
            Instruction::Mul => match (&left, &right) {
                // (0025) `-5 * 0` is `-0`.
                (Value::Int(a), Value::Int(b)) if (*a == 0 || *b == 0) && (*a < 0 || *b < 0) => Value::Float(-0.0),
                (Value::Int(a), Value::Int(b)) => int_or(a.checked_mul(*b), *a as f64 * *b as f64),
                _ => Value::Float(left.to_number() * right.to_number()),
            },
            Instruction::Div => Value::Float(left.to_number() / right.to_number()),
            Instruction::Rem => match (&left, &right) {
                (Value::Int(a), Value::Int(b)) if *b != 0 && *a < 0 && a.checked_rem(*b) == Some(0) => Value::Float(-0.0),
                (Value::Int(a), Value::Int(b)) if *b != 0 => int_or(a.checked_rem(*b), *a as f64 % *b as f64),
                _ => Value::Float(left.to_number() % right.to_number()),
            },
            Instruction::Pow => Value::Float(left.to_number().powf(right.to_number())),
            // (0024) Operands wrap to 32 bits (`2 ** 31 | 0` is negative), not saturate.
            Instruction::BitAnd => Value::Int((to_int32(&left) & to_int32(&right)) as i64),
            Instruction::BitOr => Value::Int((to_int32(&left) | to_int32(&right)) as i64),
            Instruction::BitXor => Value::Int((to_int32(&left) ^ to_int32(&right)) as i64),
            Instruction::Shl => Value::Int(to_int32(&left).wrapping_shl(to_uint32(&right) & 0x1f) as i64),
            Instruction::Shr => Value::Int((to_int32(&left) >> (to_uint32(&right) & 0x1f)) as i64),
            Instruction::Ushr => Value::Int((to_uint32(&left) >> (to_uint32(&right) & 0x1f)) as i64),
            // (0024) Two strings compare as strings (by their UTF-16 code
            // units), not as numbers.
            Instruction::Lt | Instruction::Lte | Instruction::Gt | Instruction::Gte if matches!((&left, &right), (Value::String(_), Value::String(_))) => {
                let (Value::String(a), Value::String(b)) = (&left, &right) else { unreachable!() };
                let o = crate::utf16::cmp(a, b);
                Value::Bool(match instr {
                    Instruction::Lt => o.is_lt(),
                    Instruction::Lte => o.is_le(),
                    Instruction::Gt => o.is_gt(),
                    _ => o.is_ge(),
                })
            }
            Instruction::Lt => Value::Bool(left.to_number() < right.to_number()),
            Instruction::Lte => Value::Bool(left.to_number() <= right.to_number()),
            Instruction::Gt => Value::Bool(left.to_number() > right.to_number()),
            Instruction::Gte => Value::Bool(left.to_number() >= right.to_number()),
            other => return Err(ZapcodeError::RuntimeError(format!("not a binary operator: {other:?}"))),
        })
    }

    /// (subnet patch) `-x`, `~x`; (0022) `++`, `--` and `x` as a number.
    fn unary_value(&self, instr: &Instruction, val: Value) -> Result<Value> {
        // (0023) A symbol is no number.
        if matches!(val, Value::Symbol(_)) {
            return Err(ZapcodeError::TypeError("Cannot convert a Symbol value to a number".to_string()));
        }
        // (0025) A BigInt stays one (`+x` of one is a `TypeError`).
        if let Value::BigInt(b) = &val {
            if matches!(instr, Instruction::Plus) {
                return Err(ZapcodeError::TypeError("Cannot convert a BigInt value to a number".to_string()));
            }
            if let Some(v) = bigint::unary(instr, b)? {
                return Ok(v);
            }
        }
        Ok(match (instr, &val) {
            (Instruction::Plus, Value::Int(_) | Value::Float(_)) => val,
            (Instruction::Plus, _) => builtins::narrow_number(val.to_number()),
            (Instruction::BitNot, _) => Value::Int(!to_int32(&val) as i64),
            (Instruction::Increment, Value::Int(n)) => n.checked_add(1).map_or(Value::Float(*n as f64 + 1.0), Value::Int),
            (Instruction::Increment, _) => Value::Float(val.to_number() + 1.0),
            (Instruction::Decrement, Value::Int(n)) => n.checked_sub(1).map_or(Value::Float(*n as f64 - 1.0), Value::Int),
            (Instruction::Decrement, _) => Value::Float(val.to_number() - 1.0),
            // (0022) What `x++` gives: `x` as a number.
            (Instruction::ToNumber, Value::Int(_) | Value::Float(_)) => val,
            (Instruction::ToNumber, _) => Value::Float(val.to_number()),
            // (0024) `-0` is a number of its own (`Object.is`, `1 / -0`).
            (_, Value::Int(0)) => Value::Float(-0.0),
            (_, Value::Int(n)) => n.checked_neg().map_or(Value::Float(-(*n as f64)), Value::Int),
            _ => Value::Float(-val.to_number()),
        })
    }

    /// (subnet patch) A template literal's parts, written and joined.
    fn concat_value(&mut self, parts: &[Value]) -> Result<Value> {
        // (subnet patch) A symbol is not converted implicitly.
        if parts.iter().any(|v| matches!(v, Value::Symbol(_))) {
            return Err(ZapcodeError::TypeError("Cannot convert a Symbol value to a string".to_string()));
        }
        let rendered: Vec<String> = parts.iter().map(|v| v.to_js_string()).collect();
        // Size the result *before* building it. `s = `${s}${s}`` doubles
        // a string every iteration; without this the join happens first
        // and the limit is only noticed once gigabytes are already
        // resident. `Add` has capped single concatenations all along —
        // template literals were the hole.
        let total: usize = rendered.iter().map(|s| s.len()).fold(0, usize::saturating_add);
        if total > MAX_STRING_BYTES {
            return Err(ZapcodeError::AllocationLimitExceeded);
        }
        self.tracker.check_alloc_request(total, &self.limits)?;
        let mut out = String::with_capacity(total);
        for r in &rendered {
            crate::utf16::push(&mut out, r);
        }
        Ok(Value::String(Arc::from(out.as_str())))
    }

    /// (subnet patch) What converted values (see `tasks::Prim`) were for.
    pub(super) fn finish_prim(&mut self, op: &tasks::PrimOp, values: Vec<Value>) -> Result<tasks::Step> {
        let mut values = values.into_iter();
        let mut next = || values.next().unwrap_or(Value::Undefined);
        Ok(match op {
            tasks::PrimOp::Binary(instr) => {
                let (l, r) = (next(), next());
                tasks::Step::New(self.binary_value(instr, l, r)?)
            }
            tasks::PrimOp::Unary(instr) => tasks::Step::New(self.unary_value(instr, next())?),
            tasks::PrimOp::Tag => tasks::Step::New(next()),
            tasks::PrimOp::Join(sep) | tasks::PrimOp::JoinIn(sep, _) => {
                let parts: Vec<String> = values.by_ref().map(|v| if matches!(v, Value::Undefined | Value::Null | Value::Hole) { String::new() } else { v.to_js_string() }).collect();
                tasks::Step::New(Value::String(Arc::from(parts.join(sep).as_str())))
            }
            tasks::PrimOp::Key => match next() {
                sym @ Value::Symbol(_) => tasks::Step::Done(vec![sym]),
                v => tasks::Step::New(Value::String(Arc::from(v.to_js_string().as_str()))),
            },
            tasks::PrimOp::Concat => {
                let parts: Vec<Value> = values.collect();
                tasks::Step::New(self.concat_value(&parts)?)
            }
            tasks::PrimOp::Global(name) => tasks::Step::New(builtins::call_global(name, &[next()])?.unwrap_or(Value::Undefined)),
            tasks::PrimOp::Boxed(name, this) => {
                let v = builtins::call_global(name, &[next()])?.unwrap_or(Value::Undefined);
                self.tracker.track_allocation(&self.limits)?;
                match this {
                    Some(this @ Value::Object(o)) => {
                        subclass::box_into(o, v);
                        tasks::Step::New(this.clone())
                    }
                    _ => tasks::Step::New(builtins::boxed(v, None)),
                }
            }
            tasks::PrimOp::Builtin(object, method) => {
                let args: Vec<Value> = values.collect();
                tasks::Step::New(builtins::call_global_method(object, method, &args, &mut self.stdout, &self.tracker, &self.limits)?.unwrap_or_default())
            }
            tasks::PrimOp::ConsoleSome(method, all, at) => {
                let mut args = all.clone();
                for (i, v) in at.iter().zip(values) {
                    args[*i] = v;
                }
                // (0029) `__format`'s (`method` its mark) and `console.log`
                // & co.'s with their own inspections (calls of the loop).
                let format = method.as_ref() == FORMAT_MARK;
                if format || matches!(method.as_ref(), "log" | "info" | "debug" | "warn" | "error" | "trace") {
                    let req = show::Req::Format(args);
                    return Ok(match self.render(&req, &[]) {
                        Ok(t) if format => tasks::Step::New(Value::String(Arc::from(crate::utf16::display(&t).as_ref()))),
                        Ok(t) => {
                            self.console_text(method, &t);
                            tasks::Step::Done(vec![Value::Undefined])
                        }
                        Err(_) => {
                            self.drive_task(Task::Inspect { req, results: Vec::new(), waiting: false, console: (!format).then(|| method.clone()) }, None)?;
                            tasks::Step::Done(Vec::new())
                        }
                    });
                }
                self.console(method, &args)?;
                tasks::Step::Done(vec![Value::Undefined])
            }
            tasks::PrimOp::Console(method) => {
                let args: Vec<Value> = values.collect();
                let before = self.stdout.len();
                self.console(method, &args)?;
                let appended = self.stdout.len().saturating_sub(before);
                if appended > 0 && self.tracker.charge_bytes(appended, &self.limits) {
                    self.audit_memory()?;
                }
                tasks::Step::Done(vec![Value::Undefined])
            }
        })
    }

    /// (subnet patch) An object literal: `count` entries, each a key and a
    /// value or a `Value::Spread` of a source; `tags` (in source order) say
    /// which, and which keys get a getter or setter, or are `__proto__`.
    /// Made by a task, as spreading a source runs its getters.
    #[inline(never)]
    fn op_create_object(&mut self, count: usize, tags: Option<&[PropTag]>) -> Result<()> {
        // Each entry is either a normal property — [key, value] with value on
        // top — or a single `Value::Spread(source)`.
        let mut entries = Vec::with_capacity(count);
        for i in (0..count).rev() {
            let tag = tags.and_then(|t| t.get(i).copied());
            match self.pop()? {
                Value::Spread(inner) if tag.is_none_or(|t| t == PropTag::Spread) => entries.push(tasks::LitEntry::Spread(*inner)),
                val => {
                    let key = self.pop()?;
                    entries.push(tasks::LitEntry::Kv(key, val, tag.unwrap_or(PropTag::Init)));
                }
            }
        }
        entries.reverse();
        self.drive_task(Task::literal(entries), None)
    }

    /// (subnet patch) `o.name`: a method found is called on `o`; a getter
    /// runs as a call whose result lands where the value would.
    #[inline(never)]
    fn op_get_property(&mut self, name: &str) -> Result<()> {
        let obj = self.pop()?;
        let obj_slot = self.stack.len();
        let inherited_source = self.take_load_source(obj_slot);
        let result = match self.get_property(&obj, name)? {
            Got::Value(v) => v,
            Got::Getter(g) => return self.call_getter(g, obj),
        };
        if matches!(result, Value::BuiltinMethod { .. } | Value::Function(_)) {
            // A method: `obj` is the receiver, so mutations to it go
            // back wherever `obj` itself lives.
            self.last_receiver = Some(obj);
            self.last_receiver_source = inherited_source;
            self.push(result)
        } else {
            self.last_receiver_source = None;
            self.push(result)?;
            // Stepping *through* a property: what is now on the stack
            // lives at `<source of obj>.name`. Recording that path is
            // what stops `o.a.r()` writing `o.a` back over `o`.
            if let Some(base) = inherited_source {
                self.record_load_source(
                    obj_slot,
                    ReceiverSource::Property {
                        base: Box::new(base),
                        key: name.to_string(),
                    },
                );
            }
            Ok(())
        }
    }

    /// (subnet patch) `o[k]`: as `o.k` (a method found is called on `o`,
    /// a getter runs), arrays and strings indexed by number.
    #[inline(never)]
    fn op_get_index(&mut self) -> Result<()> {
        let index = self.pop()?;
        let obj = self.pop()?;
        // (0025) A proxy: its `get` trap, or its target's.
        if let Some((target, handler)) = ext::proxy_of(&obj) {
            let handler = handler.ok_or_else(|| ext::revoked("get"))?;
            return match ext::trap(&handler, "get") {
                Some(t) => {
                    let key = if matches!(index, Value::Symbol(_)) { index } else { Value::String(Arc::from(index.to_js_string().as_str())) };
                    self.call_getter(ext::bound_call(builtin_method("__proxy__", "get"), handler, vec![t, target, key, obj.clone()]), obj)
                }
                None => {
                    self.push(target)?;
                    self.push(index)?;
                    self.op_get_index()
                }
            };
        }
        let obj_slot = self.stack.len();
        let inherited_source = self.take_load_source(obj_slot);
        let got = match (&obj, &index) {
            (Value::Array(arr), Value::Int(i)) if *i >= 0 => Got::Value(arr.get(*i as usize).unwrap_or(Value::Undefined)),
            (Value::Array(arr), Value::Float(f)) if *f >= 0.0 && f.fract() == 0.0 => Got::Value(arr.get(*f as usize).unwrap_or(Value::Undefined)),
            // (0025) By UTF-16 units.
            (Value::String(s), Value::Int(i)) => Got::Value(if *i >= 0 && (*i as usize) < crate::utf16::len(s) {
                Value::String(Arc::from(crate::utf16::slice(s, *i as usize, *i as usize + 1).as_str()))
            } else {
                Value::Undefined
            }),
            // (0024) A private name's brand: the object must have it.
            (_, Value::Symbol(sym)) if value::is_private_name(sym) && !has_private(&obj, sym) => {
                return Err(ZapcodeError::TypeError(value::private_missing(sym, false)));
            }
            // (0024) V8's words for `null[Symbol.iterator]`.
            (Value::Null | Value::Undefined, Value::Symbol(sym)) if sym.as_ref() == builtins::ITERATOR => {
                let what = if matches!(obj, Value::Null) { "object null" } else { "undefined" };
                return Err(ZapcodeError::TypeError(format!("{what} is not iterable (cannot read property Symbol(Symbol.iterator))")));
            }
            // (0023) As a named property's: a TypeError.
            (Value::Null | Value::Undefined, _) => {
                return Err(ZapcodeError::TypeError(format!("Cannot read properties of {} (reading '{}')", obj.to_js_string(), index.to_js_string())));
            }
            // (0024) A symbol-keyed getter runs.
            (Value::Object(o), Value::Symbol(sym)) if matches!(lookup_symbol_found(o, sym), Found::Accessor(_)) => match lookup_symbol_found(o, sym) {
                Found::Accessor(Accessor { get: Some(g), .. }) => Got::Getter(g),
                _ if value::is_private_name(sym) => return Err(ZapcodeError::TypeError(format!("'{}' was defined without a getter", value::private_name_text(sym)))),
                _ => Got::Value(Value::Undefined),
            },
            // (0032) A function's own symbol-keyed property (a getter runs).
            (Value::Function(f), Value::Symbol(sym)) if f.props().is_some_and(|p| p.borrow().symbol(sym).is_some()) => {
                let p = f.props().expect("its own object");
                let b = p.borrow();
                match b.symbol_accessor(sym) {
                    Some(Accessor { get: Some(g), .. }) => Got::Getter(g.clone()),
                    Some(_) => Got::Value(Value::Undefined),
                    None => Got::Value(b.symbol(sym).cloned().unwrap_or_default()),
                }
            }
            // (0026) A subclass's array, Set or Map: its own, its class's.
            (Value::Array(_) | Value::Map(_), Value::Symbol(sym)) if !matches!(subclass::symbol_found(&obj, sym), Found::Missing) => match subclass::symbol_found(&obj, sym) {
                Found::Data(v) => Got::Value(v),
                Found::Accessor(Accessor { get: Some(g), .. }) => Got::Getter(g),
                _ if value::is_private_name(sym) => return Err(ZapcodeError::TypeError(format!("'{}' was defined without a getter", value::private_name_text(sym)))),
                _ => Got::Value(Value::Undefined),
            },
            // (subnet patch) A symbol key (`o[Symbol.iterator]`).
            // (0022) An async generator has `[Symbol.asyncIterator]`, not `[Symbol.iterator]`.
            (Value::Generator(g), Value::Symbol(sym)) if self.is_async_gen(g) => Got::Value(match sym.as_ref() {
                builtins::ASYNC_ITERATOR => builtin_method("__generator__", "@@asyncIterator"),
                _ => Value::Undefined,
            }),
            // (0030) `setTimeout[util.promisify.custom]` (and `setImmediate`'s):
            // node's `timers/promises` one, the host's (`__promisified_setTimeout`).
            (Value::BuiltinMethod { method_name, .. }, Value::Symbol(sym)) if sym.as_ref() == PROMISIFY && promisified(&obj) => Got::Value(self.host_global(&format!("__promisified_{method_name}")).unwrap_or_default()),
            (_, Value::Symbol(sym)) => Got::Value(symbol_property(&obj, sym)),
            (_, Value::String(k)) => self.get_property(&obj, k)?,
            _ => self.get_property(&obj, &index.to_js_string())?,
        };
        let result = match got {
            Got::Value(v) => v,
            Got::Getter(g) => return self.call_getter(g, obj),
        };
        if matches!(result, Value::BuiltinMethod { .. } | Value::Function(_)) {
            // (subnet patch) `o[k]()` is a method call too.
            self.last_receiver = Some(obj);
            self.last_receiver_source = inherited_source;
            return self.push(result);
        }
        // As `GetProperty`: an element reached by index is one hop
        // from wherever the container lives.
        let key = match (&obj, &index) {
            (Value::Array(_), Value::Int(i)) if *i >= 0 => Some(i.to_string()),
            (Value::Object(_), Value::String(k)) => Some(k.to_string()),
            (Value::Object(_), _) => Some(index.to_js_string()),
            _ => None,
        };
        self.push(result)?;
        if let (Some(key), Some(base)) = (key, inherited_source) {
            self.record_load_source(
                obj_slot,
                ReceiverSource::Property {
                    base: Box::new(base),
                    key,
                },
            );
        }
        Ok(())
    }

    /// (0023) An object as V8 names it in a message: `#<Name>`, by its
    /// constructor (`#<Object>` for a plain one).
    fn object_tag(&self, o: &ObjectRef) -> String {
        // (0028) A wrapper as V8 writes one (`[object String]`).
        if let Some(value::Ext::Boxed(v)) = o.borrow().ext() {
            return format!("[object {}]", builtins::boxed_kind(v));
        }
        let name = match lookup(o, "constructor") {
            Found::Data(Value::Object(c)) => c.borrow().class().map(|c| c.name.to_string()),
            Found::Data(Value::Function(f)) => self.program.functions.get(f.func_id().0).and_then(|f| f.name.clone()),
            _ => None,
        };
        format!("#<{}>", name.filter(|n| !n.is_empty()).unwrap_or_else(|| "Object".to_string()))
    }

    /// (subnet patch) Run a getter on `this` as a call: its result is left
    /// on the stack, as the property's value would be (and it may suspend).
    pub(crate) fn call_getter(&mut self, getter: Value, this: Value) -> Result<()> {
        self.last_receiver = None;
        self.last_receiver_source = None;
        match getter {
            // (0026) What it gives, a function, is a method of `this`
            // (`o.f()` with a getter `f`, a proxy's `get` trap).
            g @ (Value::Function(_) | Value::Object(_) | Value::BuiltinMethod { .. }) if is_callable(&g) || matches!(g, Value::BuiltinMethod { .. }) => {
                self.drive_task(Task::Getter { call: Some(Box::new(Pending::new(g, this.clone(), Vec::new()))), this }, None)
            }
            _ => self.push(Value::Undefined),
        }
    }

    /// (subnet patch) A property's value at once, a getter run nested.
    pub(crate) fn read_property(&mut self, obj: &Value, name: &str) -> Result<Value> {
        match self.get_property(obj, name)? {
            Got::Value(v) => Ok(v),
            Got::Getter(g) => self.call_method_internal(&g, Some(obj.clone()), Vec::new()),
        }
    }

    /// (subnet patch) Assign `o[key]`: through a setter if `o` has or
    /// inherits one — returned, to be called on `o` with the value (a
    /// getter alone makes the property read-only). `__proto__`, unless an
    /// object on the chain has it as data, sets the prototype.
    fn assign(&mut self, obj: &ObjectRef, key: Arc<str>, value: Value) -> Result<Option<Pending>> {
        if frozen(obj) {
            return Err(frozen_error(obj, &key));
        }
        // (0025) A property that is not writable, an object that is not
        // extensible: a `TypeError` (strict mode).
        {
            let o = obj.borrow();
            if o.has_own(&key) {
                if !o.is_writable(&key, false) {
                    drop(o);
                    return Err(ZapcodeError::TypeError(format!("Cannot assign to read only property '{key}' of object '{}'", self.object_tag(obj))));
                }
            } else if o.level() >= 1 && !matches!(lookup(obj, &key), Found::Accessor(_)) {
                return Err(ZapcodeError::TypeError(format!("Cannot add property {key}, object is not extensible")));
            }
        }
        match lookup(obj, &key) {
            Found::Accessor(a) => {
                return match a.set {
                    Some(setter) => Ok(Some(Pending::new(setter, Value::Object(obj.clone()), vec![value]))),
                    None => Err(ZapcodeError::TypeError(format!("Cannot set property {key} of {} which has only a getter", self.object_tag(obj)))),
                };
            }
            Found::Missing if key.as_ref() == "__proto__" => {
                builtins::set_proto(obj, &value)?;
                return Ok(None);
            }
            _ => {}
        }
        // (subnet patch) In place: only the new value is admitted.
        self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
        let old = obj.insert(key, value);
        drop(old);
        Ok(None)
    }

    /// (subnet patch) Assign `o[key]`, then push `then`: a setter runs as a
    /// call of the loop (so it may suspend).
    fn assign_then(&mut self, obj: &ObjectRef, key: Arc<str>, value: Value, then: Value) -> Result<()> {
        match self.assign(obj, key, value)? {
            None => self.push(then),
            Some(call) => self.drive_task(Task::call(call, vec![then]), None),
        }
    }

    /// (0032) Assign a function's own property `key` (a string or a
    /// symbol) as an object's is: through a setter (returned, to be called
    /// on the function), a `TypeError` for one that is read-only (its
    /// `length` and `name`) or a function that is not extensible.
    pub(crate) fn assign_fn(&mut self, f: &FunctionRef, key: Value, value: Value) -> Result<Option<Pending>> {
        let this = Value::Function(f.clone());
        let tag = || format!("function '{}'", value::function_source(f.func_id().0));
        let (k, sym) = match &key {
            Value::Symbol(s) => (s.clone(), true),
            other => (Arc::from(other.to_js_string().as_str()), false),
        };
        if !sym {
            let own = f.has_own(&k);
            let mine = f.props().is_some_and(|p| p.borrow().symbol(objects::FN_OWN).is_some());
            if !own && !mine && matches!(k.as_ref(), "length" | "name") {
                return Err(ZapcodeError::TypeError(format!("Cannot assign to read only property '{k}' of {}", tag())));
            }
            if !own && !mine && k.as_ref() == "prototype" {
                let func = &self.program.functions[f.func_id().0];
                if !(func.is_arrow || (func.is_method && !func.is_generator) || (func.is_async && !func.is_generator)) {
                    self.function_prototype(f)?;
                }
            }
        }
        let p = f.props_mut();
        {
            let b = p.borrow();
            let accessor = if sym { b.symbol_accessor(&k).cloned() } else { b.accessor(&k).cloned() };
            if let Some(a) = accessor {
                drop(b);
                return match a.set {
                    Some(setter) => Ok(Some(Pending::new(setter, this, vec![value]))),
                    None => Err(ZapcodeError::TypeError(format!("Cannot set property {} of {} which has only a getter", key.to_js_string(), value::function_source(f.func_id().0)))),
                };
            }
            let exists = if sym { b.symbol(&k).is_some() } else { b.has_own(&k) };
            if exists && !b.is_writable(&k, sym) {
                drop(b);
                return Err(ZapcodeError::TypeError(format!("Cannot assign to read only property '{}' of {}", key.to_js_string(), tag())));
            }
            if !exists && b.level() >= 1 {
                drop(b);
                return Err(ZapcodeError::TypeError(format!("Cannot add property {}, object is not extensible", key.to_js_string())));
            }
        }
        self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
        let old = if sym { p.borrow_mut().set_symbol(k, value) } else { p.borrow_mut().insert(k, value) };
        drop(old);
        Ok(None)
    }

    /// (0032) A function's `length`, `name` and `prototype` made its own
    /// object's, with their attributes, so they are redefined, deleted,
    /// sealed and frozen as any property is (the VM's are then no more).
    pub(crate) fn fn_own_intrinsics(&mut self, f: &FunctionRef) -> Result<()> {
        if f.props().is_some_and(|p| p.borrow().symbol(objects::FN_OWN).is_some()) {
            return Ok(());
        }
        let own = self.intrinsics(&Value::Function(f.clone()))?.unwrap_or_default();
        let p = f.props_mut();
        let mut b = p.borrow_mut();
        for (k, v, w, c) in own.into_iter().rev() {
            let old = b.remove(&k);
            drop(old);
            b.insert_first(k.clone(), v);
            b.hide(k.clone());
            b.set_attributes(&k, false, w, c);
        }
        b.set_symbol(Arc::from(objects::FN_OWN), Value::Bool(true));
        Ok(())
    }

    /// (0032) Before `Object.defineProperty` & co. touch a function's own
    /// `length`, `name` or `prototype`, or seal or freeze it: those made its
    /// own object's.
    fn fn_prepare(&mut self, object: &str, method: &str, args: &[Value]) -> Result<()> {
        let Some(Value::Function(f)) = args.first() else { return Ok(()) };
        let intrinsic = |k: Option<&Value>| matches!(k, Some(Value::String(s)) if matches!(s.as_ref(), "length" | "name" | "prototype"));
        let needed = match (object, method) {
            ("Object" | "Reflect", "defineProperty" | "deleteProperty") => intrinsic(args.get(1)),
            ("Object", "defineProperties" | "freeze" | "seal") => true,
            _ => false,
        };
        if needed {
            let f = f.clone();
            self.fn_own_intrinsics(&f)?;
        }
        Ok(())
    }

    #[inline(never)]
    fn op_set_property(&mut self, name: &str) -> Result<()> {
        // Stack: [value_to_store, object] with object on top
        // (compile_store pushes object after the value)
        let obj_val = self.pop()?;
        let value = self.pop()?;
        // (0025) A proxy: its `set` trap, or its target's.
        if let Some((target, handler)) = ext::proxy_of(&obj_val) {
            let handler = handler.ok_or_else(|| ext::revoked("set"))?;
            return self.proxy_set(obj_val, target, handler, Value::String(Arc::from(name)), value);
        }
        if self.subclass_set(&obj_val, name, &value)? {
            return Ok(());
        }
        match obj_val {
            // (subnet patch) A class's `prototype` is not writable
            // (and `C.prototype.m = …` stores it back: a no-op).
            Value::Object(obj) if name == "prototype" && obj.borrow().class().is_some() => {
                drop(value);
                self.push(Value::Object(obj))
            }
            // (0025) A URL's properties; a typed array's elements; globals.
            Value::Object(obj) if matches!(obj.borrow().ext(), Some(value::Ext::Url { .. })) && web::url_set(&obj, name, &value.to_js_string())? => self.push(Value::Object(obj)),
            Value::Object(obj) if matches!(obj.borrow().ext(), Some(value::Ext::View { .. })) && value::is_index_key(name) => {
                binary::set_elem(&Value::Object(obj.clone()), name.parse().unwrap_or(usize::MAX), &value)?;
                self.push(Value::Object(obj))
            }
            Value::Object(obj) if global::is_global(&Value::Object(obj.clone())) => {
                self.global_set(&obj, name, value)?;
                self.push(Value::Object(obj))
            }
            Value::Object(obj) => {
                // Push the object back so compile_store can store it
                // (the same reference: a no-op for the parent).
                let then = Value::Object(obj.clone());
                self.assign_then(&obj, Arc::from(name), value, then)
            }
            // (0025) An array's `length` or other property.
            Value::Array(arr) => {
                self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
                let a = arr.clone();
                self.array_set(&a, &Value::String(Arc::from(name)), value, Value::Array(arr))
            }
            // Functions are objects: own properties (incl. `prototype`).
            // (subnet patch) A function is a reference: in place.
            // (0032) As an object's: setters, attributes, extensibility.
            Value::Function(f) => {
                let then = Value::Function(f.clone());
                match self.assign_fn(&f, Value::String(Arc::from(name)), value)? {
                    None => self.push(then),
                    Some(call) => self.drive_task(Task::call(call, vec![then]), None),
                }
            }
            // (0033) An async generator's own property.
            Value::Generator(g) if g.props().is_some() => {
                let p = g.props().cloned().expect("its object");
                let old = p.borrow_mut().insert(Arc::from(name), value);
                drop(old);
                self.push(Value::Generator(g))
            }
            other => Err(set_on_primitive(&other, name)),
        }
    }

    #[inline(never)]
    fn op_set_index(&mut self) -> Result<()> {
        let index = self.pop()?;
        let obj = self.pop()?;
        let value = self.pop()?;
        // (0025) A proxy: its `set` trap, or its target's.
        if let Some((target, handler)) = ext::proxy_of(&obj) {
            let handler = handler.ok_or_else(|| ext::revoked("set"))?;
            let key = if matches!(index, Value::Symbol(_)) { index.clone() } else { Value::String(Arc::from(index.to_js_string().as_str())) };
            return self.proxy_set(obj, target, handler, key, value);
        }
        if !matches!(index, Value::Symbol(_)) && self.subclass_set(&obj, &index.to_js_string(), &value)? {
            return Ok(());
        }
        match &obj {
            // (0025) An index (growing it with holes), `length`, or another
            // property (its own object of them).
            Value::Array(arr) => {
                self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
                let arr = arr.clone();
                return self.array_set(&arr, &index, value, obj);
            }
            // (0024) A private name's brand: the object must have it.
            _ if matches!(&index, Value::Symbol(sym) if value::is_private_name(sym) && !has_private(&obj, sym)) => {
                let Value::Symbol(sym) = &index else { unreachable!() };
                return Err(ZapcodeError::TypeError(value::private_missing(sym, true)));
            }
            // (0024) A private method can't be assigned.
            _ if matches!(&index, Value::Symbol(sym) if value::is_private_name(sym) && value::private_info(sym).kind == 'm') => {
                let Value::Symbol(sym) = &index else { unreachable!() };
                return Err(ZapcodeError::TypeError(format!("Private method '{}' is not writable", value::private_name_text(sym))));
            }
            // (0025) A typed array's element (converted; out of range: nothing).
            Value::Object(map) if matches!(map.borrow().ext(), Some(value::Ext::View { kind, .. }) if kind.as_ref() != "DataView") && !matches!(index, Value::Symbol(_)) && {
                let k = index.to_js_string();
                value::is_index_key(&k) || k.parse::<f64>().is_ok()
            } => {
                let k = index.to_js_string();
                if let Ok(i) = k.parse::<usize>() {
                    binary::set_elem(&obj, i, &value)?;
                }
                return self.push(obj);
            }
            // (0025) A URL's properties set.
            Value::Object(map) if matches!(map.borrow().ext(), Some(value::Ext::Url { .. })) && !matches!(index, Value::Symbol(_)) && web::url_set(map, &index.to_js_string(), &value.to_js_string())? => {
                return self.push(obj);
            }
            Value::Object(map) if global::is_global(&obj) && !matches!(index, Value::Symbol(_)) => {
                self.global_set(map, &index.to_js_string(), value)?;
                return self.push(obj);
            }
            // (0026) A symbol key of an array or a Set or Map (a subclass's
            // private name, say): in its own object of them.
            Value::Map(_) if matches!(index, Value::Symbol(_)) => {
                let Value::Symbol(sym) = &index else { unreachable!() };
                if let Found::Accessor(a) = subclass::symbol_found(&obj, sym) {
                    return match a.set {
                        Some(f) => self.drive_task(Task::call(tasks::Pending::new(f, obj.clone(), vec![value]), vec![obj.clone()]), None),
                        None => Err(ZapcodeError::TypeError(format!("'{}' was defined without a setter", value::private_name_text(sym)))),
                    };
                }
                self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
                if let Some(h) = subclass::holder(&obj, true) {
                    let old = h.borrow_mut().set_symbol(sym.clone(), value);
                    drop(old);
                }
                return self.push(obj);
            }
            // (subnet patch) A symbol key: kept apart from the string keys.
            Value::Object(map) if matches!(index, Value::Symbol(_)) => {
                let Value::Symbol(sym) = &index else { unreachable!() };
                if frozen(map) {
                    return Err(frozen_error(map, &index.to_js_string()));
                }
                // (0024) A symbol-keyed setter runs (one with only a getter
                // can't be assigned).
                if let Found::Accessor(a) = lookup_symbol_found(map, sym) {
                    return match a.set {
                        Some(f) => self.drive_task(Task::call(tasks::Pending::new(f, obj.clone(), vec![value]), vec![obj.clone()]), None),
                        None if value::is_private_name(sym) => Err(ZapcodeError::TypeError(format!("'{}' was defined without a setter", value::private_name_text(sym)))),
                        None => Err(ZapcodeError::TypeError(format!("Cannot set property {} of {} which has only a getter", index.to_js_string(), self.object_tag(map)))),
                    };
                }
                self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
                let old = map.borrow_mut().set_symbol(sym.clone(), value);
                drop(old);
            }
            Value::Object(map) => {
                let key: Arc<str> = match &index {
                    Value::String(k) => k.clone(),
                    other => Arc::from(other.to_js_string().as_str()),
                };
                if !(key.as_ref() == "prototype" && map.borrow().class().is_some()) {
                    return self.assign_then(map, key, value, obj.clone());
                }
            }
            // (0032) As an object's: symbol keys, setters, attributes.
            Value::Function(f) => {
                let key = match &index {
                    Value::Symbol(_) | Value::String(_) => index.clone(),
                    other => Value::String(Arc::from(other.to_js_string().as_str())),
                };
                if let Some(call) = self.assign_fn(f, key, value)? {
                    return self.drive_task(Task::call(call, vec![obj.clone()]), None);
                }
            }
            // (0023) As a named property's: a TypeError.
            Value::Null | Value::Undefined | Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Symbol(_) => {
                return Err(set_on_primitive(&obj, &index.to_js_string()));
            }
            _ => {}
        }
        // Push the object back so compile_store can store it to the
        // variable (the same reference).
        self.push(obj)
    }

    /// (subnet patch) `super.name` / `super[key]`: looked up from the
    /// running method's home object's prototype, read (a getter run, a
    /// method called) with the current `this`.
    #[inline(never)]
    fn op_get_super(&mut self, name: Option<String>) -> Result<()> {
        let key = match name {
            Some(n) => n,
            None => self.pop()?.to_js_string(),
        };
        let this = self.current_frame().this_value.clone().unwrap_or(Value::Undefined);
        let found = match &self.current_frame().home {
            Some(Value::Object(home)) => lookup_from(home.proto().as_ref(), &key),
            _ => Found::Missing,
        };
        match found {
            Found::Accessor(Accessor { get: Some(g), .. }) => self.call_getter(g, this),
            Found::Data(v) => {
                if matches!(v, Value::Function(_) | Value::BuiltinMethod { .. }) {
                    self.last_receiver = Some(this);
                    self.last_receiver_source = None;
                }
                self.push(v)
            }
            _ => self.push(Value::Undefined),
        }
    }

    /// (subnet patch) `super.name = v` / `super[key] = v`: a setter found
    /// from the running method's home object's prototype runs with the
    /// current `this`; otherwise `this` gets the property (as JavaScript
    /// does for a data property).
    #[inline(never)]
    fn op_set_super(&mut self, name: Option<String>) -> Result<()> {
        let key: Arc<str> = match name {
            Some(n) => Arc::from(n.as_str()),
            None => Arc::from(self.pop()?.to_js_string().as_str()),
        };
        let value = self.pop()?;
        let this = self.current_frame().this_value.clone().unwrap_or(Value::Undefined);
        let start = match &self.current_frame().home {
            Some(Value::Object(home)) => home.proto(),
            _ => None,
        };
        let found = match &start {
            Some(Value::Object(p)) => lookup(p, &key),
            _ => Found::Missing,
        };
        match found {
            Found::Accessor(Accessor { set: Some(setter), .. }) => self.drive_task(Task::call(Pending::new(setter, this, vec![value]), Vec::new()), None),
            Found::Accessor(_) => Err(ZapcodeError::TypeError(format!(
                "Cannot set property {key} of {} which has only a getter",
                match &this {
                    Value::Object(o) => self.object_tag(o),
                    _ => "#<Object>".to_string(),
                }
            ))),
            _ => match this {
                Value::Object(o) => {
                    self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
                    let old = o.insert(key, value);
                    drop(old);
                    Ok(())
                }
                Value::Function(f) => match self.assign_fn(&f, Value::String(key), value)? {
                    None => Ok(()),
                    Some(call) => self.drive_task(Task::call(call, Vec::new()), None),
                },
                other => Err(set_on_primitive(&other, &key)),
            },
        }
    }

    /// (subnet patch) A `ReferenceError` for the frame's local `slot`, read
    /// or assigned in its temporal dead zone.
    #[inline(never)]
    fn tdz_local(&self, slot: usize) -> ZapcodeError {
        let names = match self.current_frame().func_index {
            Some(i) => &self.program.functions[i].local_names,
            None => &self.program.local_names,
        };
        tdz_error(names.get(slot).map_or("?", String::as_str))
    }

    /// (subnet patch) As `tdz_local`, for the closure's captured variable `i`.
    #[inline(never)]
    fn tdz_upvalue(&self, i: usize) -> ZapcodeError {
        let name = self
            .current_frame()
            .func_index
            .and_then(|f| self.program.functions[f].capture_names.get(i))
            .map_or("?", String::as_str);
        tdz_error(name)
    }

    /// (subnet patch) A function's `prototype` object, made (and kept) the
    /// first time it is needed, so it is the same object every time.
    /// (0028) The own properties a function (or class) has of itself, in
    /// V8's order: `length`, `name`, and `prototype` if it has one, with
    /// their attributes (writable, configurable); a class's statics and a
    /// function's assigned properties come after.
    fn intrinsics(&mut self, v: &Value) -> Result<Option<Vec<(Arc<str>, Value, bool, bool)>>> {
        let s = |x: &str| Arc::from(x);
        Ok(Some(match v {
            // (0032) None once its own object has them.
            Value::Function(c) if c.props().is_some_and(|p| p.borrow().symbol(objects::FN_OWN).is_some()) => Vec::new(),
            Value::Function(c) => {
                let func = &self.program.functions[c.func_id().0];
                // (0035) A generator method has one too (its generators' prototype).
                let has_proto = !(func.is_arrow || (func.is_method && !func.is_generator) || (func.is_async && !func.is_generator));
                let len = match self.get_property(v, "length")? {
                    Got::Value(x) => x,
                    _ => Value::Int(0),
                };
                let name = match self.get_property(v, "name")? {
                    Got::Value(x) => x,
                    _ => Value::String(s("")),
                };
                let mut out = vec![(s("length"), len, false, true), (s("name"), name, false, true)];
                // (0035) A host's stand-in for one of node's sloppy or native
                // functions (`__native`): its own `arguments` and `caller`
                // where V8 lists them (a script's own are listed after).
                if let Some(p) = c.props().filter(|_| c.borrow().native.is_some()) {
                    let b = p.borrow();
                    for k in ["arguments", "caller"] {
                        if b.has_own(k) && b.accessor(k).is_none() && !b.is_enumerable(k) {
                            out.push((s(k), b.get(k).cloned().unwrap_or_default(), b.is_writable(k, false), b.is_configurable(k, false)));
                        }
                    }
                }
                if has_proto {
                    let p = self.function_prototype(c)?;
                    out.push((s("prototype"), p, true, false));
                }
                out
            }
            Value::Object(o) if o.borrow().class().is_some() || o.borrow().bound().is_some() => {
                let class = o.borrow().class().is_some();
                let mut out = Vec::new();
                for (k, w, c) in [("length", false, true), ("name", false, true), ("arguments", false, false), ("caller", false, false), ("prototype", false, false)] {
                    // (0035) Its own `arguments` and `caller` (a host's class
                    // standing in for one of node's sloppy functions) only.
                    if matches!(k, "arguments" | "caller") && !(o.borrow().has_own(k) && o.borrow().accessor(k).is_none() && o.borrow().class().is_some_and(|cd| cd.span == (0, 0))) {
                        continue;
                    }
                    if k == "prototype" && !class {
                        continue;
                    }
                    // (0034) One of its own (`Object.defineProperty(C, "name", …)`)
                    // where V8 lists it, as it is.
                    if o.borrow().has_own(k) {
                        if o.borrow().accessor(k).is_some() || o.borrow().is_enumerable(k) {
                            continue;
                        }
                        let b = o.borrow();
                        out.push((s(k), b.get(k).cloned().unwrap_or_default(), b.is_writable(k, false), b.is_configurable(k, false)));
                        continue;
                    }
                    let x = match self.get_property(v, k)? {
                        Got::Value(x) => x,
                        _ => Value::Undefined,
                    };
                    out.push((s(k), x, w, c));
                }
                out
            }
            _ => return Ok(None),
        }))
    }

    /// (0028) `Object.getOwnPropertyNames`, `Reflect.ownKeys`, the
    /// descriptors and `hasOwn` of a function or class, its own `length`,
    /// `name` and `prototype` first.
    fn function_reflect(&mut self, object: &str, method: &str, receiver: Option<&Value>, args: &[Value]) -> Result<Option<Value>> {
        let subject = if object == "Object.prototype" { receiver.cloned().unwrap_or_default() } else { args.first().cloned().unwrap_or_default() };
        let wanted = matches!(
            (object, method),
            ("Object", "getOwnPropertyNames" | "getOwnPropertyDescriptor" | "getOwnPropertyDescriptors" | "hasOwn") | ("Reflect", "ownKeys" | "getOwnPropertyDescriptor") | ("Object.prototype", "hasOwnProperty")
        );
        if !wanted || !matches!(subject, Value::Function(_) | Value::Object(_)) {
            return Ok(None);
        }
        let Some(own) = self.intrinsics(&subject)? else { return Ok(None) };
        let key_arg = if object == "Object.prototype" { args.first() } else { args.get(1) };
        let key = key_arg.map(|k| k.to_js_string());
        let desc = |x: &Value, w: bool, c: bool| {
            let mut m: IndexMap<Arc<str>, Value> = IndexMap::new();
            m.insert(Arc::from("value"), x.clone());
            m.insert(Arc::from("writable"), Value::Bool(w));
            m.insert(Arc::from("enumerable"), Value::Bool(false));
            m.insert(Arc::from("configurable"), Value::Bool(c));
            Value::object(m)
        };
        let rest = || -> Vec<Value> {
            match &subject {
                // (0032) Its own object's (not those listed first).
                Value::Function(f) => f.props().map(|p| p.borrow().iter().map(|(k, _)| k.clone()).filter(|k| !own.iter().any(|(n, ..)| n == k) && (own.is_empty() || !matches!(k.as_ref(), "prototype" | "length" | "name"))).map(Value::String).collect()).unwrap_or_default(),
                Value::Object(o) => o.borrow().iter().map(|(k, _)| Value::String(k.clone())).filter(|k| !own.iter().any(|(n, ..)| Value::String(n.clone()).strict_eq(k))).collect(),
                _ => Vec::new(),
            }
        };
        let symbols = || -> Vec<Value> {
            match &subject {
                Value::Object(o) => o.borrow().own_symbols().into_iter().map(Value::Symbol).collect(),
                Value::Function(f) => f.props().map(|p| p.borrow().own_symbols().into_iter().map(Value::Symbol).collect()).unwrap_or_default(),
                _ => Vec::new(),
            }
        };
        self.tracker.track_allocation(&self.limits)?;
        Ok(match method {
            "getOwnPropertyNames" | "ownKeys" => {
                let mut keys: Vec<Value> = own.iter().map(|(k, ..)| Value::String(k.clone())).collect();
                keys.extend(rest());
                if method == "ownKeys" {
                    keys.extend(symbols());
                }
                Some(Value::array(keys))
            }
            "getOwnPropertyDescriptor" if !matches!(key_arg, Some(Value::Symbol(_))) => match own.iter().find(|(k, ..)| Some(k.as_ref()) == key.as_deref()) {
                Some((_, x, w, c)) => Some(desc(x, *w, *c)),
                None => match &subject {
                    // (0032) Its own object's.
                    Value::Function(_) => Some(objects::descriptor(&subject, key_arg.unwrap_or(&Value::Undefined))),
                    _ => None,
                },
            },
            "getOwnPropertyDescriptors" => {
                let d = objects::descriptors(&subject);
                let mut all: IndexMap<Arc<str>, Value> = IndexMap::new();
                for (k, x, w, c) in &own {
                    all.insert(k.clone(), desc(x, *w, *c));
                }
                let out = ObjectRef::from(IndexMap::new());
                if let Value::Object(m) = &d {
                    let b = m.borrow();
                    for (k, v) in b.iter() {
                        if !all.contains_key(k) {
                            all.insert(k.clone(), v.clone());
                        }
                    }
                    for (sym, v) in b.symbol_entries() {
                        out.borrow_mut().set_symbol(sym, v);
                    }
                }
                for (k, v) in all {
                    out.insert(k, v);
                }
                Some(Value::Object(out))
            }
            "hasOwn" | "hasOwnProperty" if !matches!(key_arg, Some(Value::Symbol(_))) => {
                if own.iter().any(|(k, ..)| Some(k.as_ref()) == key.as_deref()) {
                    Some(Value::Bool(true))
                } else {
                    None
                }
            }
            _ => None,
        })
    }

    fn function_prototype(&mut self, f: &FunctionRef) -> Result<Value> {
        if let Some(p @ Value::Object(_)) = f.get("prototype") {
            return Ok(p);
        }
        self.tracker.track_allocation(&self.limits)?;
        // (subnet patch) Its `constructor` is the function, not enumerable.
        // (0028) A generator function's has none, and inherits from
        // `Generator.prototype` (`[object Generator]`).
        let mut data = ObjectData::from(IndexMap::new());
        let func = &self.program.functions[f.func_id().0];
        if func.is_generator {
            data.proto = Some(builtins::builtin_proto(if func.is_async { "AsyncGenerator.prototype" } else { "Generator.prototype" }));
        } else {
            data.insert(Arc::from("constructor"), Value::Function(f.clone()));
            data.hide(Arc::from("constructor"));
        }
        let proto = Value::Object(ObjectRef::new(data));
        if !f.has_own("prototype") {
            // (0032) Not enumerable, writable, not configurable.
            let p = f.props_mut();
            let mut b = p.borrow_mut();
            let k: Arc<str> = Arc::from("prototype");
            b.insert(k.clone(), proto.clone());
            b.hide(k.clone());
            b.set_attributes(&k, false, true, false);
        }
        Ok(proto)
    }

    /// (subnet patch) A class: its methods, getters and setters on its
    /// prototype (which inherits from the parent's), its statics on the
    /// class (which inherits from the parent class), none of them
    /// enumerable; each method knows where it lives, for `super`. (0024)
    /// Defined in source order (their keys were evaluated so), with its
    /// instance fields' initializer and computed field keys.
    #[inline(never)]
    fn op_create_class(&mut self, name: &str, slots: &[ClassSlot], has_super: bool, span: (u32, u32)) -> Result<()> {
        // Stack layout (top to bottom): the fields' initializer (or
        // undefined), the constructor closure (or undefined), then what
        // each slot pushed (in source order: last on top), then the super
        // class if `has_super`.
        let fields = self.pop()?;
        let constructor = self.pop()?;
        let mut pushed: Vec<(ClassSlot, Value, Value)> = Vec::with_capacity(slots.len());
        for slot in slots.iter().rev() {
            match slot {
                ClassSlot::Method { .. } => {
                    let f = self.pop()?;
                    let n = self.pop()?;
                    pushed.push((*slot, n, f));
                }
                ClassSlot::FieldKey => {
                    let k = self.pop()?;
                    pushed.push((*slot, k, Value::Undefined));
                }
            }
        }
        pushed.reverse();
        let super_class = if has_super { Some(self.pop()?) } else { None };
        // (0027) `extends String` (`Number`, `Boolean`): the built-in as a class's parent.
        let super_class = match super_class {
            Some(Value::BuiltinMethod { object_name, method_name }) if object_name.as_ref() == "__global__" && matches!(method_name.as_ref(), "String" | "Number" | "Boolean") => Some(builtins::builtin_object(&method_name)),
            s => s,
        };

        let parent_proto = match &super_class {
            None => None,
            Some(Value::Object(sc)) if sc.borrow().class().is_some() => sc.borrow().class().map(|c| c.prototype.clone()),
            Some(Value::Function(f)) => Some(self.function_prototype(f)?),
            // (0026) A built-in: its prototype (`Array.prototype`, …).
            Some(b @ Value::Object(_)) if builtins::builtin_name(b).is_some_and(|n| subclass::subclassable(&n)) => {
                Some(builtins::builtin_proto(&format!("{}.prototype", builtins::builtin_name(b).unwrap_or_default())))
            }
            Some(other) => {
                let shown = match other {
                    Value::Object(o) if o.builtin_identity().is_none() => self.object_tag(o),
                    other => other.to_js_string(),
                };
                return Err(ZapcodeError::TypeError(format!("Class extends value {shown} is not a constructor or null")))
            }
        };
        let prototype = ObjectRef::new(ObjectData::new(IndexMap::new(), parent_proto));
        let field_keys: Vec<Value> = pushed.iter().filter(|(s, _, _)| *s == ClassSlot::FieldKey).map(|(_, k, _)| k.clone()).collect();
        if let Value::Function(c) = &fields {
            c.borrow_mut().home = Some(Value::Object(prototype.clone()));
        }
        let class_obj = ObjectRef::new(ObjectData::with_kind(
            IndexMap::new(),
            ObjectKind::Class(Box::new(ClassData {
                name: Arc::from(name),
                constructor: constructor.clone(),
                prototype: Value::Object(prototype.clone()),
                parent: super_class.clone(),
                fields: matches!(fields, Value::Function(_)).then_some(fields),
                field_keys,
                span,
            })),
        ));
        // The class inherits the parent's statics.
        if let Some(sc @ Value::Object(_)) = &super_class {
            class_obj.borrow_mut().proto = Some(sc.clone());
        }
        if let Value::Function(c) = &constructor {
            c.borrow_mut().home = Some(Value::Object(prototype.clone()));
        }
        // (subnet patch) `C.prototype.constructor` is the class (so an
        // instance's `constructor` is), not enumerable.
        {
            let mut p = prototype.borrow_mut();
            p.insert(Arc::from("constructor"), Value::Object(class_obj.clone()));
            p.hide(Arc::from("constructor"));
        }
        for (slot, n, f) in pushed {
            if let ClassSlot::Method { kind, is_static } = slot {
                define_member(if is_static { &class_obj } else { &prototype }, n, f, kind);
            }
        }
        self.tracker.track_allocation(&self.limits)?;
        self.push_new(Value::Object(class_obj))
    }

    /// (0024) Define a field: an own data property of `obj` (enumerable;
    /// a private name's is never listed), whatever its chain has.
    fn define_field(&mut self, obj: &Value, key: Value, value: Value) -> Result<()> {
        self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
        match (obj, key) {
            (Value::Object(o), Value::Symbol(sym)) => {
                let old = o.borrow_mut().set_symbol(sym, value);
                drop(old);
            }
            (Value::Object(o), key) => {
                let k: Arc<str> = match key {
                    Value::String(k) => k,
                    other => Arc::from(other.to_js_string().as_str()),
                };
                let old = o.borrow_mut().insert(k, value);
                drop(old);
            }
            (Value::Function(f), key) => {
                let old = f.insert(Arc::from(key.to_js_string().as_str()), value);
                drop(old);
            }
            // (0026) A subclass's array, Set or Map: an index is an
            // element, any other key its own property.
            (Value::Array(a), key) if !matches!(key, Value::Symbol(_)) && value::is_index_key(&key.to_js_string()) => {
                let i: usize = key.to_js_string().parse().unwrap_or(0);
                let mut d = a.borrow_mut();
                while d.items.len() <= i {
                    d.items.push(Value::Hole);
                }
                d.items[i] = value;
            }
            (v @ (Value::Array(_) | Value::Map(_)), key) => {
                if let Some(h) = subclass::holder(v, true) {
                    let old = match key {
                        Value::Symbol(sym) => h.borrow_mut().set_symbol(sym, value),
                        k => h.borrow_mut().insert(Arc::from(k.to_js_string().as_str()), value),
                    };
                    drop(old);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// (0024) The instance fields of the class whose constructor runs,
    /// defined on its `this` by their initializer (a call of the loop, so
    /// it may suspend); pushes what it returns (`undefined` without one).
    fn op_init_fields(&mut self) -> Result<()> {
        let class = self.frames.iter().rev().find_map(|f| f.home_class.as_deref().cloned());
        let init = class.as_ref().and_then(|c| match c {
            Value::Object(c) => c.borrow().class().and_then(|c| c.fields.clone()),
            _ => None,
        });
        let this = self.current_frame().this_value.clone().unwrap_or(Value::Undefined);
        match init {
            Some(Value::Function(closure)) => {
                self.last_receiver = None;
                self.last_receiver_source = None;
                self.push_call_frame(&closure, &[], Some(this))?;
                if let Some(f) = self.frames.last_mut() {
                    f.home_class = class.map(Box::new);
                }
                Ok(())
            }
            _ => self.push(Value::Undefined),
        }
    }

    #[inline(never)]
    fn op_construct(&mut self, arg_count: usize, text: Option<Arc<str>>) -> Result<()> {
        let args = self.pop_args(arg_count)?;
        let callee = self.pop()?;
        // (subnet patch) `new` of a bound function: of its target, with its
        // arguments first (its `this` is not used).
        let (callee, args) = match &callee {
            Value::Object(o) if o.borrow().bound().is_some() => {
                let (target, _, args) = o.borrow().bound().expect("bound").call(args);
                (target, args)
            }
            _ => (callee, args),
        };
        // (0025) A proxy: its `construct` trap, or its target made.
        if let Some((target, handler)) = ext::proxy_of(&callee) {
            let handler = handler.ok_or_else(|| ext::revoked("construct"))?;
            return match ext::trap(&handler, "construct") {
                Some(t) => {
                    self.last_receiver = Some(handler);
                    self.call_value(t, vec![target, Value::array(args), callee.clone()]).map(|_| ())
                }
                None => {
                    let n = args.len();
                    self.push(target)?;
                    for a in args {
                        self.push(a)?;
                    }
                    self.op_construct(n, text)
                }
            };
        }
        let class_proto = match &callee {
            Value::Object(c) => c.borrow().class().map(|c| c.prototype.clone()),
            _ => None,
        };
        match &callee {
            Value::Object(class_obj) if class_proto.is_some() => {
                // (subnet patch) A new instance: its own fields
                // only, its methods found through its prototype.
                // (0026) A subclass of a built-in: one of its kind.
                let base = subclass::builtin_base(class_obj);
                let instance_val = match &base {
                    Some(b) => self.subclass_instance(b, class_proto.as_ref().expect("a prototype"))?,
                    None => Value::Object(ObjectRef::new(ObjectData::new(IndexMap::new(), class_proto))),
                };
                if let (Some(b), (None, _)) = (&base, own_or_inherited_constructor(class_obj)) {
                    // No constructor of its own: the built-in's makes it.
                    self.last_receiver = None;
                    return self.init_builtin(b, instance_val, args);
                }

                // Call the constructor with `this` bound to the instance.
                // (subnet patch) A class without one runs its nearest
                // ancestor's, as an implicit constructor would.
                match own_or_inherited_constructor(class_obj) {
                    // (subnet patch) A built-in error class (or one extending
                    // it without a constructor of its own).
                    (Some(Value::BuiltinMethod { .. }), _) => {
                        if let Value::Object(o) = &instance_val {
                            builtins::init_error(o, &args);
                            self.set_stack(o)?;
                        }
                        self.last_receiver = None;
                        self.push_new(instance_val)
                    }
                    (Some(Value::Function(closure)), owner) => {
                        // Clear receiver source — constructors should not
                        // write back to a receiver variable.
                        self.last_receiver_source = None;
                        self.push_call_frame(&closure, &args, Some(instance_val))?;
                        if let Some(f) = self.frames.last_mut() {
                            f.home_class = owner.map(Box::new);
                            f.construct = Construct::New;
                        }
                        self.last_receiver = None;
                        Ok(())
                    }
                    // No constructor, just return the instance
                    _ => self.push_new(instance_val),
                }
            }
            // (0027) `Iterator` is abstract.
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("Iterator") => Err(ZapcodeError::TypeError("Abstract class Iterator not directly constructable".to_string())),
            // (subnet patch) `new Function(source)` would be eval; `Symbol` makes no objects.
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("Function") => Err(function_constructor()),
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("Symbol") => Err(ZapcodeError::TypeError("Symbol is not a constructor".to_string())),
            // (0024) `new Array(n)` (`n` empty slots), `new Array(a, b)`.
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("Array") => {
                let a = self.new_array(args)?;
                self.push_new(a)
            }
            // (0023) `new Object()`: a new object (`new Object(o)` is `o`).
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("Object") => match args.into_iter().next() {
                Some(o @ (Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_))) => self.push(o),
                Some(p @ (Value::String(_) | Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::BigInt(_) | Value::Symbol(_))) => self.push_new(builtins::boxed(p, None)),
                _ => self.push_new(Value::object(IndexMap::new())),
            },
            // (subnet patch) `new Promise((resolve, reject) => …)`.
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("Promise") => self.construct_promise(args),
            // (0031) `%TypedArray%` makes none.
            Value::Object(_) if builtins::builtin_name(&callee).as_deref() == Some("TypedArray") => Err(ZapcodeError::TypeError("Abstract class TypedArray not directly constructable".to_string())),
            // (0025) The newer kinds.
            Value::Object(_) if builtins::builtin_name(&callee).is_some_and(|n| is_ext_constructor(&n)) => {
                let name = builtins::builtin_name(&callee).unwrap_or_default();
                match self.construct_ext(&name, args)? {
                    Some(v) => self.push_new(v),
                    None => Ok(()),
                }
            }
            // (subnet patch) `new Set(…)`, `new Map(…)`.
            Value::Object(_) if matches!(builtins::builtin_name(&callee).as_deref(), Some("Set" | "Map")) => {
                let is_set = builtins::builtin_name(&callee).as_deref() == Some("Set");
                // (subnet patch) A script's iterable, or a generator, is iterated.
                if let Some(source) = args.first().filter(|v| matches!(v, Value::Generator(_)) || tasks::script_iterator_fn(v).is_some()) {
                    return self.drive_task(Task::collecting(source.clone(), None, tasks::After::Collection(is_set)), None);
                }
                let made = construct_collection(is_set, args.first())?;
                self.push_new(made)
            }
            // (0024) Methods, `async` functions and generators are no constructors either.
            // (0027) `new String(s)`, `new Number(n)`, `new Boolean(b)`: wrappers.
            Value::BuiltinMethod { object_name, method_name } if object_name.as_ref() == "__global__" && matches!(method_name.as_ref(), "String" | "Number" | "Boolean") => {
                // (0028) An object's own conversions run first (calls of the loop).
                if method_name.as_ref() != "Boolean" && args.first().is_some_and(needs_prim) {
                    let hint = if method_name.as_ref() == "String" { tasks::Hint::String } else { tasks::Hint::Number };
                    return self.drive_task(Task::prim(args[..1].to_vec(), hint, tasks::PrimOp::Boxed(method_name.clone(), None)), None);
                }
                let v = if args.is_empty() && method_name.as_ref() != "Boolean" {
                    if method_name.as_ref() == "String" { Value::String(Arc::from("")) } else { Value::Int(0) }
                } else {
                    builtins::call_global_function(method_name, &args).unwrap_or_default()
                };
                self.tracker.track_allocation(&self.limits)?;
                self.push_new(builtins::boxed(v, None))
            }
            Value::Function(closure) if { let f = &self.program.functions[closure.func_id().0]; f.is_arrow || f.is_method || f.is_async || f.is_generator } => Err(ZapcodeError::TypeError(format!(
                "{} is not a constructor",
                text.as_deref().or(self.program.functions[closure.func_id().0].name.as_deref()).unwrap_or("an arrow function")
            ))),
            Value::Function(closure) => {
                // `new` on a plain function: create `this`, (subnet patch)
                // inheriting from the function's `prototype`, and run the
                // body with `this` bound.
                let proto = self.function_prototype(closure)?;
                let instance = Value::Object(ObjectRef::new(ObjectData::new(IndexMap::new(), Some(proto))));
                self.last_receiver_source = None;
                self.push_call_frame(closure, &args, Some(instance))?;
                if let Some(f) = self.frames.last_mut() {
                    f.construct = Construct::New;
                }
                self.last_receiver = None;
                Ok(())
            }
            _ => Err(ZapcodeError::TypeError(format!(
                "{} is not a constructor",
                text.map_or_else(|| callee.to_js_string(), |t| t.to_string())
            ))),
        }
    }

    /// `key in obj` (popped: the object on top), its result pushed.
    #[inline(never)]
    pub(super) fn op_in(&mut self) -> Result<()> {
        let right = self.pop()?;
        let left = self.pop()?;
        // (0025) A proxy: its `has` trap, or its target's.
        if let Some((target, handler)) = ext::proxy_of(&right) {
            let handler = handler.ok_or_else(|| ext::revoked("has"))?;
            return match ext::trap(&handler, "has") {
                Some(t) => {
                    let key = if matches!(left, Value::Symbol(_)) { left } else { Value::String(Arc::from(left.to_js_string().as_str())) };
                    self.drive_task(proxy::Checked::task(Pending::new(t, handler, vec![target.clone(), key.clone()]), proxy::Trapped::Has, target, key, Value::Undefined, None), None)
                }
                None => {
                    self.push(left)?;
                    self.push(target)?;
                    self.op_in()
                }
            };
        }
            let result = match (&right, &left) {
                (Value::Object(map), Value::Symbol(sym)) => lookup_symbol(map, sym).is_some(),
                // (0025) The built-in iterables'.
                (Value::Array(_) | Value::Map(_), Value::Symbol(sym)) => sym.as_ref() == builtins::ITERATOR,
                (Value::Generator(_), Value::Symbol(sym)) => sym.as_ref() == builtins::ITERATOR || sym.as_ref() == builtins::ASYNC_ITERATOR,
                _ => match &right {
                Value::Object(_) if global::is_global(&right) && self.global_has(&left.to_js_string()) => true,
                // (0036) A typed array's elements are its own; another
                // index is none (not its prototype's).
                Value::Object(_) if binary::typed_count(&right).is_some() && value::is_index_key(&left.to_js_string()) => binary::typed_has(&right, &left.to_js_string()),
                Value::Object(map) => {
                    let key = left.to_js_string();
                    // (subnet patch) Own or inherited, data or accessor
                    // (`__proto__` is always there).
                    key == "__proto__" || !matches!(lookup(map, &key), Found::Missing)
                        // (0030) A built-in's member the VM finds by name.
                        || (map.builtin_identity().is_some() && !matches!(self.get_property(&right, &key)?, Got::Value(Value::Undefined)))
                }
                // (0030) A built-in function's (`'fromCharCode' in String`).
                Value::BuiltinMethod { .. } => {
                    let key = left.to_js_string();
                    matches!(key.as_str(), "name" | "length" | "call" | "apply" | "bind" | "toString" | "constructor") || !matches!(self.get_property(&right, &key)?, Got::Value(Value::Undefined))
                }
                // (0025) Own (no hole), or `Array.prototype`'s.
                Value::Array(arr) => {
                    let key = left.to_js_string();
                    arr.has_own(&key) || is_array_method(&key) || key == "constructor" || !matches!(lookup_default(&key), Found::Missing)
                }
                // (0025) A Set's or Map's prototype's (`size` too).
                Value::Map(m) => {
                    let key = left.to_js_string();
                    (key == "size" && !m.borrow().weak) || key == "constructor" || (is_collection_method(&key, m.borrow().is_set) && (!m.borrow().weak || matches!(key.as_str(), "has" | "delete" | "get" | "set" | "add"))) || !matches!(lookup_default(&key), Found::Missing)
                }
                // (0032) Its own (a symbol key too), or `Function.prototype`'s.
                Value::Function(f) if matches!(left, Value::Symbol(_)) => {
                    let Value::Symbol(sym) = &left else { unreachable!() };
                    f.props().is_some_and(|p| p.borrow().symbol(sym).is_some()) || sym.as_ref() == "Symbol.hasInstance"
                }
                Value::Function(f) => {
                    let key = left.to_js_string();
                    f.has_own(&key) || matches!(key.as_str(), "name" | "length" | "call" | "apply" | "bind" | "toString" | "constructor") || !matches!(lookup_default(&key), Found::Missing)
                }
                // (0024) Not an object: a TypeError, as in JavaScript.
                Value::Null | Value::Undefined | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::String(_) | Value::Symbol(_) => return Err(in_error(&left, &right)),
                _ => false,
                },
            };
            self.push(Value::Bool(result))?;
                Ok(())
    }

    /// (0024) `a == b`, `a != b`.
    #[inline(never)]
    fn op_loose_eq(&mut self, instr: Instruction) -> Result<()> {
        let right = self.pop()?;
        let left = self.pop()?;
        let primitive = |v: &Value| !matches!(v, Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_) | Value::Generator(_));
        if (needs_prim(&left) && primitive(&right) && !matches!(right, Value::Null | Value::Undefined))
            || (needs_prim(&right) && primitive(&left) && !matches!(left, Value::Null | Value::Undefined))
        {
            return self.drive_task(Task::prim(vec![left, right], tasks::Hint::Default, tasks::PrimOp::Binary(instr)), None);
        }
        let result = self.binary_value(&instr, left, right)?;
        self.push(result)
    }

    /// (0024) `delete`, `for … in`'s keys, classes' private names, fields
    /// and static blocks.
    #[inline(never)]
    fn op_0024(&mut self, instr: Instruction) -> Result<()> {
        match instr {
            // (0024) `delete o[k]`.
            Instruction::DeleteProperty => {
                let key = self.pop()?;
                let obj = self.pop()?;
                // (0025) A proxy: its `deleteProperty` trap, or its target's.
                if let Some((target, handler)) = ext::proxy_of(&obj) {
                    let handler = handler.ok_or_else(|| ext::revoked("deleteProperty"))?;
                    return match ext::trap(&handler, "deleteProperty") {
                        // (0026) What it gives must be truthy (strict mode).
                        Some(t) => {
                            let k = if matches!(key, Value::Symbol(_)) { key } else { Value::String(Arc::from(key.to_js_string().as_str())) };
                            self.drive_task(proxy::Checked::task(Pending::new(t, handler, vec![target.clone(), k.clone()]), proxy::Trapped::Delete { strict: true }, target, k, Value::Undefined, None), None)
                        }
                        None => {
                            self.push(target)?;
                            self.push(key)?;
                            self.op_0024(Instruction::DeleteProperty)
                        }
                    };
                }
                match (&obj, &key) {
                    (Value::Null | Value::Undefined, _) => {
                        return Err(ZapcodeError::TypeError("Cannot convert undefined or null to object".to_string()));
                    }
                    (Value::Object(o), _) if frozen(o) => return Err(frozen_error(o, &key.to_js_string())),
                    // (0026) `delete globalThis.x`.
                    (Value::Object(o), _) if global::is_global(&obj) && !matches!(key, Value::Symbol(_)) => {
                        let gone = self.global_delete(o, &key.to_js_string());
                        return self.push(Value::Bool(gone));
                    }
                    (Value::Object(o), Value::Symbol(sym)) => {
                        let old = o.borrow_mut().remove_symbol(sym);
                        drop(old);
                    }
                    (Value::Object(o), _) => {
                        let k = key.to_js_string();
                        if o.borrow().has_own(&k) && !o.borrow().is_configurable(&k, false) {
                            return Err(ZapcodeError::TypeError(format!("Cannot delete property '{k}' of {}", self.object_tag(o))));
                        }
                        let old = o.borrow_mut().remove(&k);
                        drop(old);
                    }
                    // An array keeps its length: (0025) the element becomes a hole.
                    (Value::Array(a), _) => self.array_delete(a, &key)?,
                    // (0032) As an object's own (its `length`, `name` and
                    // `prototype` made its own object's first).
                    (Value::Function(f), _) => {
                        let f = f.clone();
                        if matches!(&key, Value::String(k) if matches!(k.as_ref(), "length" | "name" | "prototype")) {
                            self.fn_own_intrinsics(&f)?;
                        }
                        if let Some(p) = f.props() {
                            let mut b = p.borrow_mut();
                            match &key {
                                Value::Symbol(sym) => {
                                    if b.symbol(sym).is_some() && !b.is_configurable(sym, true) {
                                        drop(b);
                                        return Err(ZapcodeError::TypeError(format!("Cannot delete property '{}' of {}", key.to_js_string(), value::function_source(f.func_id().0))));
                                    }
                                    let old = b.remove_symbol(sym);
                                    drop(old);
                                }
                                _ => {
                                    let k = key.to_js_string();
                                    if b.has_own(&k) && !b.is_configurable(&k, false) {
                                        drop(b);
                                        return Err(ZapcodeError::TypeError(format!("Cannot delete property '{k}' of {}", value::function_source(f.func_id().0))));
                                    }
                                    let old = b.remove(&k);
                                    drop(old);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                self.push(Value::Bool(true))?;
            }
            Instruction::ForInKeys => {
                let v = self.pop()?;
                // (0026) A proxy's `ownKeys` and descriptors.
                if self.proxy_listing(&v, proxy::Op::Keys(proxy::Keys::ForIn))? {
                    return Ok(());
                }
                let keys = for_in_keys(&v);
                self.tracker.check_alloc_request(keys.len().saturating_mul(std::mem::size_of::<Value>()), &self.limits)?;
                self.push_new(Value::array(keys))?;
            }
            Instruction::PushSymbol(key) => self.push(Value::Symbol(Arc::from(key.as_str())))?,
            Instruction::DefineField => {
                let value = self.pop()?;
                let key = self.pop()?;
                let obj = self.pop()?;
                self.define_field(&obj, key, value)?;
            }
            Instruction::FieldKey(i) => {
                let key = self.current_frame().home_class.as_deref().and_then(|c| match c {
                    Value::Object(c) => c.borrow().class().and_then(|c| c.field_keys.get(i).cloned()),
                    _ => None,
                });
                self.push(key.unwrap_or(Value::Undefined))?;
            }
            Instruction::InitFields => self.op_init_fields()?,
            Instruction::RunStaticInit => {
                let f = self.pop()?;
                let class = self.pop()?;
                match f {
                    Value::Function(closure) => {
                        closure.borrow_mut().home = Some(class.clone());
                        self.last_receiver = None;
                        self.last_receiver_source = None;
                        self.push_call_frame(&closure, &[], Some(class.clone()))?;
                        if let Some(fr) = self.frames.last_mut() {
                            fr.home_class = Some(Box::new(class));
                        }
                    }
                    _ => self.push(Value::Undefined)?,
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// (0024) A built-in global object's function called as a callback
    /// (`xs.flatMap(Object.keys)`, `xs.map(Math.abs)`): at once (`None`: it
    /// is not one of those).
    pub(super) fn native_builtin(&mut self, object: &str, method: &str, args: &[Value]) -> Result<Option<Value>> {
        Ok(match object {
            "Object" if matches!(method, "values" | "entries") => Some(match args.first() {
                // (0036) A typed array's elements first.
                Some(v @ Value::Object(_)) if binary::typed_count(v).is_some() => Value::array(builtins::own_data_entries(v).into_iter().map(|(k, x)| if method == "values" { x } else { Value::array(vec![Value::String(k), x]) }).collect()),
                Some(Value::Object(o)) => {
                    let o = o.borrow();
                    Value::array(o.enumerable().map(|(k, v)| if method == "values" { v.clone() } else { Value::array(vec![Value::String(k.clone()), v.clone()]) }).collect())
                }
                _ => Value::array(Vec::new()),
            }),
            "Object" | "Math" | "JSON" | "Array" => builtins::call_global_method(object, method, args, &mut self.stdout, &self.tracker, &self.limits)?,
            "__number__" => builtins::call_number_static(method, args),
            "__string_static__" => Some(builtins::string_from_codes(method, args)?),
            _ => None,
        })
    }

    /// (0024) `new Array(…)`: one number is a length (its slots
    /// `undefined`), else the items.
    fn new_array(&mut self, args: Vec<Value>) -> Result<Value> {
        if let [n @ (Value::Int(_) | Value::Float(_))] = args.as_slice() {
            let len = n.to_number();
            if len < 0.0 || len.fract() != 0.0 || len > u32::MAX as f64 {
                return Err(ZapcodeError::RangeError("Invalid array length".to_string()));
            }
            let len = len as usize;
            self.tracker.check_alloc_request(len.saturating_mul(std::mem::size_of::<Value>()), &self.limits)?;
            return Ok(Value::array(vec![Value::Hole; len]));
        }
        Ok(Value::array(args))
    }

    /// (subnet patch) `JSON.stringify(v)`: own enumerable properties, their
    /// getters run (as calls of the loop: a task).
    #[inline(never)]
    fn json_stringify(&mut self, args: Vec<Value>) -> Result<()> {
        let mut args = args.into_iter();
        let val = args.next().unwrap_or(Value::Undefined);
        // (0024) Its third argument: spaces (up to 10), or a string's first
        // ten characters, for each level.
        // (0025) A function replacer, or an array of the keys to keep.
        let (replacer, allow) = match args.next() {
            Some(f) if is_callable(&f) => (Some(f), None),
            Some(Value::Array(a)) => {
                let mut keys: Vec<Arc<str>> = Vec::new();
                for v in a.to_vec() {
                    let k: Option<Arc<str>> = match v {
                        Value::String(s) => Some(s),
                        Value::Int(_) | Value::Float(_) => Some(Arc::from(v.to_js_string().as_str())),
                        _ => None,
                    };
                    if let Some(k) = k {
                        if !keys.contains(&k) {
                            keys.push(k);
                        }
                    }
                }
                (None, Some(keys))
            }
            _ => (None, None),
        };
        let indent = match args.next() {
            Some(Value::Int(n)) => " ".repeat(n.clamp(0, 10) as usize),
            Some(Value::Float(f)) if f >= 1.0 => " ".repeat(f.min(10.0) as usize),
            Some(Value::String(s)) => s.chars().take(10).collect(),
            _ => String::new(),
        };
        let cap = MAX_STRING_BYTES.min(self.limits.memory_limit_bytes);
        self.drive_task(Task::json_with(val, cap, indent, replacer, allow), None)
    }

    /// (subnet patch) `Object.values`, `Object.entries`, `Object.assign`:
    /// own enumerable properties, getters run (and setters, assigning), as a
    /// task.
    #[inline(never)]
    fn object_listing(&mut self, method: &str, args: Vec<Value>) -> Result<()> {
        // (0028) A proxy with traps: its keys, descriptors and values
        // through them, in JavaScript's order (the `get` trap checked).
        if method != "assign" && args.first().is_some_and(proxy::listed_by_traps) {
            let op = proxy::Op::View(if method == "values" { proxy::View::Values } else { proxy::View::Entries });
            if self.proxy_listing(&args[0], op)? {
                return Ok(());
            }
        }
        // (0025) A proxy's values through its `get` trap.
        if method != "assign" && args.first().is_some_and(|a| ext::proxy_of(a).is_some()) {
            if let Some(own) = tasks::Own::of_value(&args[0]) {
                return self.drive_task(Task::list_own(own, if method == "values" { tasks::Listed::Values } else { tasks::Listed::Entries }), None);
            }
        }
        // (0028) `Object.assign`'s sources that are proxies with traps are
        // read through them (the target is unwrapped).
        let args: Vec<Value> = args
            .iter()
            .enumerate()
            .map(|(i, a)| match a {
                a if i > 0 && proxy::listed_by_traps(a) => a.clone(),
                // (0028) A string's, an array's, a function's own properties too.
                Value::String(_) if i > 0 => builtins::boxed(a.clone(), None),
                Value::Array(_) | Value::Function(_) if i > 0 && method == "assign" => Value::object(builtins::own_data_entries(a).into_iter().collect()),
                // (0036) A typed array's elements as its own properties.
                Value::Object(_) if (i > 0 || method != "assign") && binary::typed_count(a).is_some() => Value::object(builtins::own_data_entries(a).into_iter().collect()),
                a => ext::unwrap_proxy(a),
            })
            .collect();
        let task = match method {
            "assign" => {
                let mut args = args.into_iter();
                // Into the target itself, which is returned.
                let target = match args.next() {
                    Some(Value::Object(map)) => map,
                    // (0025) A function or an array: its own properties.
                    Some(t @ (Value::Function(_) | Value::Array(_))) => {
                        for src in args {
                            for (k, v) in builtins::own_data_entries(&src) {
                                match &t {
                                    Value::Function(f) => drop(f.insert(k, v)),
                                    Value::Array(a) => {
                                        let a = a.clone();
                                        self.array_set(&a, &Value::String(k), v, Value::Undefined)?;
                                        self.pop()?;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        return self.push(t);
                    }
                    Some(Value::Null | Value::Undefined) | None => return Err(ZapcodeError::TypeError("Cannot convert undefined or null to object".to_string())),
                    _ => ObjectRef::from(IndexMap::new()),
                };
                Task::assign(target, args.collect())
            }
            _ => match args.first() {
                Some(Value::Object(map)) => Task::list(map.clone(), Vec::new(), if method == "values" { tasks::Listed::Values } else { tasks::Listed::Entries }),
                // (0025) An array's or a string's elements.
                Some(v @ (Value::Array(_) | Value::String(_) | Value::Function(_))) => {
                    let entries = builtins::own_data_entries(v);
                    let out = entries.into_iter().map(|(k, x)| if method == "values" { x } else { Value::array(vec![Value::String(k), x]) }).collect();
                    return self.push_new(Value::array(out));
                }
                Some(Value::Null | Value::Undefined) | None => return Err(ZapcodeError::TypeError("Cannot convert undefined or null to object".to_string())),
                _ => return self.push_new(Value::array(Vec::new())),
            },
        };
        self.drive_task(task, None)
    }

    /// (subnet patch) `{ a, ...rest } = v`: v's own enumerable properties
    /// but `keys` (their getters run; not those of `keys`).
    #[inline(never)]
    fn object_rest(&mut self, v: &Value, keys: Vec<String>, symbols: Vec<Arc<str>>) -> Result<()> {
        // (0028) A proxy: through its traps, or as its target.
        if ext::proxy_of(v).is_some() {
            let except: Vec<Value> = keys.iter().map(|k| Value::String(Arc::from(k.as_str()))).chain(symbols.iter().map(|s| Value::Symbol(s.clone()))).collect();
            if self.proxy_rest(v, except)? {
                return Ok(());
            }
            let t = ext::unwrap_proxy(v);
            if ext::proxy_of(&t).is_none() {
                return self.object_rest(&t, keys, symbols);
            }
        }
        let mut out = IndexMap::new();
        match v {
            Value::Object(o) => return self.drive_task(Task::rest(o.clone(), keys, symbols), None),
            Value::Array(a) => {
                for (i, val) in a.borrow().iter().enumerate() {
                    let k = i.to_string();
                    if !keys.contains(&k) {
                        out.insert(Arc::from(k.as_str()), val.clone());
                    }
                }
            }
            _ => {}
        }
        self.push_new(Value::object(out))
    }

    /// (subnet patch) Pop a call's `n` arguments, spreading `...xs` among
    /// them into their items.
    #[inline(never)]
    fn pop_args(&mut self, n: usize) -> Result<Vec<Value>> {
        if n > self.stack.len() {
            return Err(ZapcodeError::RuntimeError("stack underflow".to_string()));
        }
        let args = self.stack.split_off(self.stack.len() - n);
        if !args.iter().any(|a| matches!(a, Value::Spread(_))) {
            return Ok(args);
        }
        let len = args
            .iter()
            .map(|a| match a {
                Value::Spread(inner) => inner.iterable_len().unwrap_or(1),
                _ => 1,
            })
            .fold(0usize, usize::saturating_add);
        self.tracker
            .check_alloc_request(len.saturating_mul(std::mem::size_of::<Value>()), &self.limits)?;
        let mut out = Vec::with_capacity(len);
        for a in args {
            match a {
                Value::Spread(inner) => match inner.iterable_items() {
                    Some(items) => out.extend(items),
                    None => {
                        return Err(ZapcodeError::TypeError(format!(
                            "{} is not iterable (cannot spread into arguments)",
                            inner.to_js_string()
                        )))
                    }
                },
                a => out.push(a),
            }
        }
        Ok(out)
    }

    /// (subnet patch) A method of a Set or Map, on the container itself.
    #[inline(never)]
    fn call_collection_method(&mut self, m: MapRef, method: &str, args: Vec<Value>) -> Result<Collected> {
        let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Undefined);
        let is_set = m.borrow().is_set;
        // (0025) A WeakMap's or WeakSet's keys are objects.
        if m.borrow().weak && matches!(method, "add" | "set") {
            ext::weak_key(&arg(0), is_set)?;
        }
        Ok(match method {
            "add" | "set" => {
                let (k, v) = if is_set { (arg(0), Value::Undefined) } else { (arg(0), arg(1)) };
                self.admit_inserted(&[k.clone(), v.clone()], "set", 0)?;
                let old = m.borrow_mut().insert(k, v);
                drop(old);
                Collected::Existing(Value::Map(m))
            }
            "get" => Collected::Existing(m.borrow().get(&arg(0)).unwrap_or(Value::Undefined)),
            "has" => Collected::Existing(Value::Bool(m.borrow().has(&arg(0)))),
            "delete" => {
                let old = m.borrow_mut().remove(&arg(0));
                Collected::Existing(Value::Bool(old.is_some()))
            }
            "clear" => {
                let old = m.borrow_mut().clear();
                drop(old);
                Collected::Existing(Value::Undefined)
            }
            "forEach" => {
                let callback = arg(0);
                if self.is_async_callback(&callback) {
                    return Err(ZapcodeError::RuntimeError(
                        ".forEach() on a Set or Map does not support async callbacks — use a for-of loop instead"
                            .to_string(),
                    ));
                }
                if !is_callable(&callback) {
                    return Err(ZapcodeError::TypeError(not_callable(&callback)));
                }
                // (subnet patch) As a task: the callback may suspend.
                let (keys, items): (Vec<Value>, Vec<Value>) = m.borrow().entries().map(|(k, v)| (k.clone(), if is_set { k.clone() } else { v.clone() })).unzip();
                let each = tasks::Each {
                    kind: tasks::EachKind::Entries,
                    callback,
                    this: arg(1),
                    items,
                    keys,
                    source: Value::Map(m.clone()),
                    target: None,
                    i: 0,
                    j: 0,
                    acc: None,
                    out: Vec::new(),
                    waiting: false,
                    reversed: false,
                    merge: None,
                    typed: None,
                    species: None,
                    made: None,
                    constructing: false,
                    typed_proto: None,
                };
                self.drive_task(Task::each(each), None)?;
                Collected::Started
            }
            // (0025) With another Set (or a Map's keys).
            "union" | "intersection" | "difference" | "symmetricDifference" | "isSubsetOf" | "isSupersetOf" | "isDisjointFrom" => {
                let other = match arg(0) {
                    Value::Map(o) => o,
                    v => {
                        return Err(ZapcodeError::TypeError(match v {
                            Value::Object(_) | Value::Array(_) => "The .size property is NaN".to_string(),
                            _ => format!("Set.prototype.{method} argument must be an object"),
                        }))
                    }
                };
                let mine: Vec<Value> = m.borrow().entries().map(|(k, _)| k.clone()).collect();
                let theirs: Vec<Value> = other.borrow().entries().map(|(k, _)| k.clone()).collect();
                let has_mine = |v: &Value| m.borrow().has(v);
                let has_theirs = |v: &Value| other.borrow().has(v);
                let set_of = |items: Vec<Value>| -> Value {
                    let s = Value::new_map(true);
                    if let Value::Map(sm) = &s {
                        for v in items {
                            sm.borrow_mut().insert(v, Value::Undefined);
                        }
                    }
                    s
                };
                Collected::New(match method {
                    "union" => set_of(mine.iter().cloned().chain(theirs.iter().cloned()).collect()),
                    "intersection" => set_of(mine.iter().filter(|v| has_theirs(v)).cloned().collect()),
                    "difference" => set_of(mine.iter().filter(|v| !has_theirs(v)).cloned().collect()),
                    "symmetricDifference" => set_of(mine.iter().filter(|v| !has_theirs(v)).chain(theirs.iter().filter(|v| !has_mine(v))).cloned().collect()),
                    "isSubsetOf" => Value::Bool(mine.iter().all(|v| has_theirs(v))),
                    "isSupersetOf" => Value::Bool(theirs.iter().all(|v| has_mine(v))),
                    _ => Value::Bool(!mine.iter().any(|v| has_theirs(v))),
                })
            }
            "@@iterator" => Collected::New(Value::iterator(Value::Map(m), if is_set { IterKind::Values } else { IterKind::Entries })),
            // (subnet patch) Iterators, live.
            "keys" => Collected::New(Value::iterator(Value::Map(m), IterKind::Keys)),
            "values" => Collected::New(Value::iterator(Value::Map(m), IterKind::Values)),
            "entries" => Collected::New(Value::iterator(Value::Map(m), IterKind::Entries)),
            _ => Collected::Unknown,
        })
    }

    /// (0023) `Array.fromAsync(items, mapfn, thisArg)`: a call of the
    /// program's `async` function for it (see `compiler::FROM_ASYNC`),
    /// told whether `items` is iterable (an async iterable, or a sync one)
    /// or array-like, and what to reject with, as JavaScript checks it.
    #[inline(never)]
    fn array_from_async(&mut self, args: Vec<Value>) -> Result<Option<VmState>> {
        let Some(idx) = self.program.functions.iter().position(|f| f.name.as_deref() == Some(crate::compiler::FROM_ASYNC)) else {
            return Err(ZapcodeError::RuntimeError("Array.fromAsync is missing from the program".to_string()));
        };
        let mut args = args.into_iter();
        let items = args.next().unwrap_or_default();
        let mapfn = args.next().unwrap_or_default();
        let this = args.next().unwrap_or_default();
        let error = if !matches!(mapfn, Value::Undefined) && !is_callable(&mapfn) && !matches!(mapfn, Value::BuiltinMethod { .. }) {
            builtins::make_error("TypeError", &format!("{} is not a function", mapfn.to_js_string()))
        } else if matches!(items, Value::Null | Value::Undefined) {
            builtins::make_error("TypeError", &format!("Cannot read properties of {} (reading 'Symbol(Symbol.asyncIterator)')", items.to_js_string()))
        } else {
            Value::Undefined
        };
        let iterable = match &items {
            Value::Array(_) | Value::String(_) | Value::Map(_) | Value::Generator(_) => true,
            Value::Object(o) => o.borrow().is_iterator() || items.iterable_items_cheap() || tasks::script_iterator_fn(&items).is_some() || tasks::script_async_iterator_fn(&items).is_some(),
            _ => false,
        };
        self.last_receiver = None;
        self.last_receiver_source = None;
        let f = Value::function(Closure::new(FunctionId(idx), Vec::new()));
        self.call_value(f, vec![items, mapfn, this, Value::Bool(iterable), error])
    }

    /// (0028) A generic array method (`compiler::ARRAY_GENERIC`) on `this`
    /// (made an object first): a call of the program's function for it.
    #[inline(never)]
    fn array_generic(&mut self, method: &str, this: Value, args: Vec<Value>) -> Result<Option<VmState>> {
        let this = match this {
            p @ (Value::String(_) | Value::Int(_) | Value::Float(_) | Value::Bool(_)) => {
                self.tracker.track_allocation(&self.limits)?;
                builtins::boxed(p, None)
            }
            v => v,
        };
        self.tracker.track_allocations(&self.limits, 2)?;
        let mut helpers = IndexMap::new();
        helpers.insert(Arc::from("TypeError"), builtins::builtin_constructor("TypeError"));
        helpers.insert(Arc::from("Array"), builtins::builtin_constructor("Array"));
        helpers.insert(Arc::from("species"), Value::Symbol(Arc::from("Symbol.species")));
        self.call_generic(method, this, args, helpers)
    }

    /// (0028) The program's function `name` of `compiler::ARRAY_GENERIC`,
    /// called with `this`, the arguments and the helpers.
    pub(crate) fn call_generic(&mut self, name: &str, this: Value, args: Vec<Value>, helpers: IndexMap<Arc<str>, Value>) -> Result<Option<VmState>> {
        let full = format!("{}{name}", crate::compiler::ARRAY_GENERIC_PREFIX);
        let Some(idx) = self.program.functions.iter().position(|f| f.name.as_deref() == Some(full.as_str())) else {
            return Err(ZapcodeError::RuntimeError(format!("{name} is missing from the program")));
        };
        self.last_receiver = None;
        self.last_receiver_source = None;
        let f = Value::function(Closure::new(FunctionId(idx), Vec::new()));
        self.call_value(f, vec![this, Value::array(args), Value::object(helpers)])
    }

    /// (0028) A typed array's `map`/`filter`/`slice`/`subarray` on an
    /// instance of a script's subclass, or `from`/`of` of one (`this` the
    /// class), as the specification has them: the subclass's own
    /// constructor makes what they give (a call of the loop).
    pub(crate) fn typed_generic(&mut self, method: &str, kind: &str, this: Value, args: Vec<Value>) -> Result<Option<VmState>> {
        self.tracker.track_allocations(&self.limits, 2)?;
        let mut helpers = IndexMap::new();
        helpers.insert(Arc::from("TypeError"), builtins::builtin_constructor("TypeError"));
        helpers.insert(Arc::from("default"), builtins::builtin_constructor(kind));
        helpers.insert(Arc::from("species"), Value::Symbol(Arc::from("Symbol.species")));
        helpers.insert(Arc::from("iterator"), Value::Symbol(Arc::from(builtins::ITERATOR)));
        helpers.insert(Arc::from("check"), builtin_method("__typedcheck__", method));
        let name = format!("typed{}{}", method[..1].to_uppercase(), &method[1..]);
        self.call_generic(&name, this, args, helpers)
    }

    /// (subnet patch) `Array.from(xs, f)`: the items, mapped by `f(item, i)`.
    /// `None`: an async `f` runs as a continuation.
    #[inline(never)]
    fn array_from_mapped(&mut self, args: Vec<Value>) -> Result<Option<Value>> {
        let items = match builtins::call_global_method(
            "Array",
            "from",
            &args[..1],
            &mut self.stdout,
            &self.tracker,
            &self.limits,
        )? {
            Some(Value::Array(a)) => a.take_items(),
            _ => Vec::new(),
        };
        self.execute_array_callback_method(items, None, "map", vec![args[1].clone()])
    }

    /// A property of `obj`: its value, or (subnet patch) the getter to run
    /// for it (on `obj`).
    fn get_property(&mut self, obj: &Value, name: &str) -> Result<Got> {
        // (0025) A proxy: its `get` trap, or its target's.
        if let Some((target, handler)) = ext::proxy_of(obj) {
            let handler = handler.ok_or_else(|| ext::revoked("get"))?;
            return match ext::trap(&handler, "get") {
                // (0027) Its result checked against the target.
                Some(t) => Ok(Got::Getter(ext::bound_call(builtin_method("__proxy__", "get"), handler, vec![t, target, Value::String(Arc::from(name)), obj.clone()]))),
                None => self.get_property(&target, name),
            };
        }
        // Property access on null/undefined throws TypeError (like JS)
        if matches!(obj, Value::Null | Value::Undefined) {
            return Err(ZapcodeError::TypeError(format!(
                "Cannot read properties of {} (reading '{}')",
                obj.to_js_string(),
                name
            )));
        }
        // (0026) A subclass's instance (an array, a Set or Map): its class's
        // members first.
        // (0035) A `length` or `size` its class defines a getter of
        // (node's `NodeEnvironmentFlagsSet`'s `size`) too.
        if let Some(p) = subclass::custom_proto(obj) {
            if !value::is_index_key(name) {
                let own_kind = matches!(name, "length" | "size");
                match lookup(&p, name) {
                    Found::Data(v) if !own_kind => return Ok(Got::Value(v)),
                    Found::Accessor(a) if !own_kind || matches!(a.get, Some(Value::Function(_))) => return Ok(a.get.map_or(Got::Value(Value::Undefined), Got::Getter)),
                    _ => {}
                }
            }
        }
        // (0026) `globalThis.x`: the global (else what objects inherit).
        if global::is_global(obj) && name != "__proto__" {
            if let Some(v) = self.global_get(name) {
                return Ok(Got::Value(v));
            }
            if let Value::Object(o) = obj {
                match lookup(o, name) {
                    Found::Data(v) => return Ok(Got::Value(v)),
                    Found::Accessor(a) => return Ok(a.get.map_or(Got::Value(Value::Undefined), Got::Getter)),
                    Found::Missing => {}
                }
            }
            return Ok(match lookup_default(name) {
                Found::Data(v) => Got::Value(v),
                _ => Got::Value(Value::Undefined),
            });
        }
        let value = match obj {
            Value::Object(map) => {
                // (subnet patch) `__proto__`: an own or inherited data
                // property of that name (parsed, say), or the prototype.
                if name == "__proto__" {
                    return Ok(match lookup(map, name) {
                        Found::Data(v) => Got::Value(v),
                        Found::Accessor(Accessor { get: Some(g), .. }) => Got::Getter(g),
                        Found::Accessor(_) => Got::Value(Value::Undefined),
                        Found::Missing => Got::Value(builtins::proto_value(obj)),
                    });
                }
                // (subnet patch) A bound function's, a class's `bind` (and
                // `call`, `apply`); what they have as `constructor`: no
                // `Function` here.
                let (bound, class, builtin_fn) = {
                    let o = map.borrow();
                    let builtin_fn = matches!(o.kind(), ObjectKind::Builtin(n) if value::is_builtin_function(n));
                    (o.bound().map(|b| b.target.clone()), o.class().is_some(), builtin_fn)
                };
                if bound.is_some() || class || builtin_fn {
                    match name {
                        "bind" if !builtin_fn => return Ok(Got::Value(builtin_method("__fn__", name))),
                        "toString" if !map.borrow().has_own(name) => return Ok(Got::Value(builtin_method("__fn__", name))),
                        "call" | "apply" if bound.is_some() => return Ok(Got::Value(builtin_method("__fn__", name))),
                        // (subnet patch 0019) A function's is `Function`.
                        "constructor" if !map.borrow().has_own(name) => return Ok(Got::Value(builtins::builtin_constructor("Function"))),
                        _ => {}
                    }
                }
                if let Some(target) = bound {
                    match name {
                        "name" => {
                            let n = self.get_property(&target, "name")?;
                            let n = match n {
                                Got::Value(Value::String(n)) => n.to_string(),
                                _ => String::new(),
                            };
                            return Ok(Got::Value(Value::String(Arc::from(format!("bound {n}").as_str()))));
                        }
                        "length" => {
                            let len = match self.get_property(&target, "length")? {
                                Got::Value(Value::Int(n)) => n,
                                _ => 0,
                            };
                            let bound_args = map.borrow().bound().map_or(0, |b| b.args.len()) as i64;
                            return Ok(Got::Value(Value::Int((len - bound_args).max(0))));
                        }
                        _ => {}
                    }
                }
                // (subnet patch) A promise's `constructor` is `Promise`.
                if name == "constructor" && builtins::is_promise(obj) && !map.borrow().has_own(name) && subclass::species_proto(obj).is_none() {
                    return Ok(Got::Value(builtins::builtin_constructor("Promise")));
                }
                // (0025) The newer kinds' accessors and methods (their own
                // properties first).
                // (0026) A subclass's members (`class R extends RegExp { test() {…} }`) first.
                let sub_member = matches!(map.borrow().proto_of(), value::Proto::Object(p) if p.builtin_identity().is_none()) && class_member(map, name);
                if map.borrow().ext().is_some() && !map.borrow().has_own(name) && !sub_member {
                    if let Some(got) = self.ext_get(map, name)? {
                        return Ok(got);
                    }
                }
                // (0028) A class's own `prototype` and `name` before its chain's.
                if matches!(name, "prototype" | "name") && !map.borrow().has_own(name) {
                    if let Some(c) = map.borrow().class() {
                        return Ok(Got::Value(if name == "name" { Value::String(c.name.clone()) } else { c.prototype.clone() }));
                    }
                }
                // (subnet patch) Own or along the prototype chain, data or
                // accessor.
                match lookup(map, name) {
                    Found::Data(v) if !matches!(v, Value::Undefined) => return Ok(Got::Value(v)),
                    Found::Accessor(a) => {
                        return Ok(match a.get {
                            Some(g) => Got::Getter(g),
                            None => Got::Value(Value::Undefined),
                        })
                    }
                    _ => {}
                }
                // (subnet patch) A class's `prototype` and `name`.
                if let Some(c) = map.borrow().class() {
                    match name {
                        "prototype" => return Ok(Got::Value(c.prototype.clone())),
                        "name" => return Ok(Got::Value(Value::String(c.name.clone()))),
                        // (0025) Its constructor's parameters.
                        "length" => {
                            return Ok(Got::Value(Value::Int(match &c.constructor {
                                Value::Function(f) => self.program.functions[f.func_id().0].params.iter().take_while(|p| matches!(p, ParamPattern::Ident(_) | ParamPattern::ObjectDestructure(_) | ParamPattern::ArrayDestructure(_))).count() as i64,
                                // (0034) A built-in error class's, node's.
                                Value::BuiltinMethod { object_name, method_name } if object_name.as_ref() == "__error__" && method_name.as_ref() == c.name.as_ref() => builtin_length("__global__", method_name),
                                _ => 0,
                            })))
                        }
                        _ => {}
                    }
                }
                // (0026) A subclass of a built-in: the built-in's statics.
                if let Some(base) = map.borrow().class().is_some().then(|| subclass::builtin_base(map)).flatten() {
                    if let Some(b) = self.globals.get(base.as_ref()).cloned().filter(|b| builtins::builtin_name(b).as_deref() == Some(base.as_ref())) {
                        return self.get_property(&b, name);
                    }
                }
                // (0027) `Iterator.prototype`'s methods.
                if map.borrow().is_iterator() && iterhelp::METHODS.contains(&name) {
                    return Ok(Got::Value(builtin_method("__iterproto__", name)));
                }
                // (subnet patch) An iterator's `next`. (0032) A built-in
                // one's, its kind's prototype's.
                if name == "next" && map.borrow().is_iterator() {
                    let kind = map.borrow().iterator().map(|it| it.tag_name()).filter(|t| *t != "Object");
                    return Ok(Got::Value(match kind {
                        Some(k) => builtin_method(&format!("{k}.prototype"), "next"),
                        None => builtin_method("__iterator__", name),
                    }));
                }
                // Check if this is a promise instance — expose .then/.catch/.finally
                if builtins::is_promise(obj) && is_promise_method(name) {
                    return Ok(Got::Value(Value::BuiltinMethod {
                        object_name: Arc::from("__promise__"),
                        method_name: Arc::from(name),
                    }));
                }
                // (subnet patch) `Object.prototype`, `Array.prototype`.
                if let Some(global_name) = builtins::builtin_name(obj) {
                    // (0036) `Proxy` has none (V8's).
                    if name == "prototype" && (value::is_builtin_function(&global_name) || builtins::ERRORS.contains(&global_name.as_ref())) && !builtins::ERRORS.contains(&global_name.as_ref()) && global_name.as_ref() != "Proxy" {
                        return Ok(Got::Value(builtins::builtin_proto(&format!("{global_name}.prototype"))));
                    }
                    // A built-in prototype has what `lookup` found.
                    if global_name.ends_with(".prototype") {
                        return Ok(Got::Value(Value::Undefined));
                    }
                    // (0034) Its `length` and `name` as any constructor's.
                    if global_name.as_ref() == "Symbol" && !matches!(name, "length" | "name") {
                        // (0025) `Symbol.for`, `Symbol.keyFor`, the other
                        // well-known symbols.
                        return Ok(Got::Value(match name {
                            "for" | "keyFor" => builtin_method("__symbolstatic__", name),
                            "hasInstance" | "isConcatSpreadable" | "match" | "matchAll" | "replace" | "search" | "species" | "split" | "unscopables" => Value::Symbol(Arc::from(format!("Symbol.{name}").as_str())),
                            // (0031) node 22's: `Symbol.for("nodejs.dispose")`.
                            "dispose" | "asyncDispose" => Value::Symbol(Arc::from(format!("\u{1}for\u{1}nodejs.{name}").as_str())),
                            _ => Value::Undefined,
                        }));
                    }
                }
                // (0025) A built-in constructor's `name` and `length`.
                if let Some(n) = builtins::builtin_name(obj).filter(|n| value::is_builtin_function(n) || builtins::ERRORS.contains(&n.as_ref())) {
                    match name {
                        "name" => return Ok(Got::Value(Value::String(Arc::from(n.rsplit('.').next().unwrap_or(&n))))),
                        // (0034) node's.
                        "length" => return Ok(Got::Value(Value::Int(node_fn(&n, "").map_or(0, |x| x.0)))),
                        _ => {}
                    }
                }
                // (0031) A typed array constructor's element size.
                if let Some(n) = builtins::builtin_name(obj).filter(|n| binary::is_typed(n)) {
                    if name == "BYTES_PER_ELEMENT" {
                        return Ok(Got::Value(Value::Int(binary::elem_size(&n) as i64)));
                    }
                }
                // (0027) `performance`'s and `crypto`'s members.
                match builtins::builtin_name(obj).as_deref() {
                    Some("performance") => return Ok(webapi::performance_member(name).unwrap_or(Got::Value(Value::Undefined))),
                    // (0033) A host's `crypto.subtle` (`__subtle()`, its getter).
                    // (0034) Once it has a prototype of its own (node's
                    // `Crypto.prototype`), its members are that's.
                    // (0035) And what it hasn't is nothing (`crypto.foo`).
                    Some("crypto") if map.borrow().proto.is_some() => return Ok(Got::Value(Value::Undefined)),
                    Some("crypto") if name == "subtle" && self.hook("__subtle").is_some() => return Ok(Got::Getter(self.hook("__subtle").expect("the hook"))),
                    Some(o @ ("crypto" | "crypto.subtle")) => return Ok(webapi::crypto_member(o, name).unwrap_or(Got::Value(Value::Undefined))),
                    _ => {}
                }
                // A built-in global object: a built-in method handle.
                // (subnet patch) Known by the object's own mark, not by the
                // name last loaded: a script's own `console` is its own.
                if let Some(global_name) = builtins::builtin_name(obj) {
                    // (0030) Only what node's has (`JSON.foo` is `undefined`).
                    if reflect::has_member(&global_name, name) == Some(false) {
                        return Ok(Got::Value(Value::Undefined));
                    }
                    return Ok(Got::Value(Value::BuiltinMethod {
                        object_name: global_name,
                        method_name: Arc::from(name),
                    }));
                }
                // (0035) A class extending a function inherits its statics.
                let parent = map.borrow().class().and_then(|c| c.parent.clone()).filter(|p| matches!(p, Value::Function(_)));
                if let Some(parent) = parent {
                    return self.get_property(&parent, name);
                }
                Value::Undefined
            }
            // (0025) Its other properties first (`index` of a match, …).
            Value::Array(arr) if arr.props().is_some_and(|p| p.borrow().has_own(name)) => {
                let p = arr.props().expect("props");
                return Ok(match lookup(&p, name) {
                    Found::Data(v) => Got::Value(v),
                    Found::Accessor(Accessor { get: Some(g), .. }) => Got::Getter(g),
                    _ => Got::Value(Value::Undefined),
                });
            }
            Value::Array(arr) => match name {
                "length" => Value::Int(arr.len() as i64),
                // (subnet patch) Its prototype's `constructor`.
                "constructor" => builtins::builtin_constructor("Array"),
                _ if is_array_method(name) => Value::BuiltinMethod {
                    object_name: Arc::from("__array__"),
                    method_name: Arc::from(name),
                },
                _ => match name.parse::<usize>() {
                    Ok(idx) => arr.get(idx).unwrap_or(Value::Undefined),
                    // (subnet patch) Then `Object.prototype`'s.
                    Err(_) => inherited(name),
                },
            },
            Value::String(s) => match name {
                "length" => Value::Int(crate::utf16::len(s) as i64),
                "constructor" => builtins::builtin_constructor("String"),
                _ if is_string_method(name) => builtin_method("__string__", name),
                _ => match name.parse::<usize>() {
                    Ok(i) if value::is_index_key(name) && i < crate::utf16::len(s) => Value::String(Arc::from(crate::utf16::slice(s, i, i + 1).as_str())),
                    Ok(_) if value::is_index_key(name) => Value::Undefined,
                    _ => inherited(name),
                },
            },
            // (subnet patch) Set and Map.
            // (0025) A WeakMap's or WeakSet's few methods.
            Value::Map(m) if m.borrow().weak => {
                let is_set = m.borrow().is_set;
                match name {
                    "constructor" => builtins::builtin_constructor(if is_set { "WeakSet" } else { "WeakMap" }),
                    "has" | "delete" => builtin_method(coll_object(is_set, true), name),
                    "add" if is_set => builtin_method(coll_object(is_set, true), name),
                    "get" | "set" if !is_set => builtin_method(coll_object(is_set, true), name),
                    _ => inherited(name),
                }
            }
            // (0026) Its own properties (a subclass's fields).
            Value::Map(m) if m.borrow().props.as_ref().is_some_and(|p| p.borrow().has_own(name)) => m.borrow().props.as_ref().and_then(|p| p.get(name)).unwrap_or_default(),
            Value::Map(m) => match name {
                "size" => Value::Int(m.borrow().len() as i64),
                "constructor" => builtins::builtin_constructor(if m.borrow().is_set { "Set" } else { "Map" }),
                _ if is_collection_method(name, m.borrow().is_set) => builtin_method(coll_object(m.borrow().is_set, false), name),
                _ => inherited(name),
            },
            // (0033) An async generator's own property.
            Value::Generator(g) if g.props().is_some_and(|p| p.borrow().has_own(name)) => g.props().and_then(|p| p.borrow().get(name).cloned()).unwrap_or_default(),
            Value::Generator(g) => match name {
                "next" | "return" | "throw" => Value::BuiltinMethod {
                    object_name: Arc::from("__generator__"),
                    method_name: Arc::from(name),
                },
                // (0027) `Iterator.prototype`'s.
                _ if !g.is_async && iterhelp::METHODS.contains(&name) => builtin_method("__iterproto__", name),
                _ => inherited(name),
            },
            // (subnet patch) `f.call`, `f.apply` of a built-in method;
            // `Number`'s statics.
            Value::BuiltinMethod { object_name, method_name } => match name {
                "call" | "apply" | "bind" | "toString" => builtin_method("__fn__", name),
                // (0025) Its `name`.
                "name" => Value::String(Arc::from(value::builtin_shown_name(object_name, method_name))),
                // (0028) As V8 has it.
                "length" => Value::Int(builtin_length(object_name, method_name)),
                "constructor" => builtins::builtin_constructor("Function"),
                // (0025) `String.prototype` and the like.
                "prototype" if object_name.as_ref() == "__global__" && matches!(method_name.as_ref(), "String" | "Number" | "Boolean" | "BigInt") => builtins::builtin_proto(&format!("{method_name}.prototype")),
                // (0030) node's functions written in JavaScript have one (`setTimeout.prototype`).
                "prototype" if object_name.as_ref() == "__global__" && matches!(method_name.as_ref(), "setTimeout" | "setInterval" | "setImmediate" | "clearTimeout" | "clearInterval" | "clearImmediate" | "queueMicrotask" | "structuredClone" | "atob" | "btoa") => builtins::builtin_proto(&format!("{method_name}.prototype")),
                // (0036) node's timers' classes.
                "prototype" if object_name.as_ref() == "__global__" && matches!(method_name.as_ref(), "Timeout" | "Immediate") => builtins::builtin_proto(&format!("{method_name}.prototype")),
                // (0035) And a built-in's static function node writes so (`URL.createObjectURL`).
                "prototype" if STATIC_FN_PROTOS.contains(&(object_name.as_ref(), method_name.as_ref())) => builtins::builtin_proto(&format!("{}.{method_name}.prototype", static_owner(object_name))),
                _ if object_name.as_ref() == "__global__" && method_name.as_ref() == "Number" => builtins::number_static(name),
                "asIntN" | "asUintN" if object_name.as_ref() == "__global__" && method_name.as_ref() == "BigInt" => builtin_method("__bigint__", name),
                // (0024) `String.fromCharCode`, `String.fromCodePoint`.
                "fromCharCode" | "fromCodePoint" | "raw" if object_name.as_ref() == "__global__" && method_name.as_ref() == "String" => builtin_method("__string_static__", name),
                _ => Value::Undefined,
            },
            // (subnet patch) A symbol's `description`, `toString()`, `valueOf()`.
            Value::Symbol(s) => match name {
                "description" => value::symbol_description(s).map_or(Value::Undefined, |d| Value::String(Arc::from(d))),
                "toString" | "valueOf" => builtin_method("__symbol__", name),
                "constructor" => builtins::builtin_constructor("Symbol"),
                _ => inherited(name),
            },
            Value::Int(_) | Value::Float(_) if name == "constructor" => builtins::builtin_constructor("Number"),
            // (0025) A BigInt's methods.
            Value::BigInt(_) => match name {
                "constructor" => builtins::builtin_constructor("BigInt"),
                "toString" | "toLocaleString" | "valueOf" => builtin_method("__bigintproto__", name),
                _ => inherited(name),
            },
            Value::Bool(_) if name == "constructor" => builtins::builtin_constructor("Boolean"),
            // (0024) `Number.prototype`'s methods, a boolean's `toString`/`valueOf`.
            Value::Int(_) | Value::Float(_) if matches!(name, "toFixed" | "toPrecision" | "toExponential" | "toString" | "toLocaleString" | "valueOf") => builtin_method("__numproto__", name),
            Value::Bool(_) if matches!(name, "toString" | "valueOf") => builtin_method("__numproto__@Boolean.prototype", name),
            Value::Function(closure) => {
                // (0032) Its own object's, data or accessor; once its
                // `length`, `name` and `prototype` are that object's, what
                // it lacks of them is `Function.prototype`'s.
                if let Some(p) = closure.props() {
                    let b = p.borrow();
                    if let Some(a) = b.accessor(name) {
                        return Ok(a.get.clone().map_or(Got::Value(Value::Undefined), Got::Getter));
                    }
                    if b.has_own(name) {
                        return Ok(Got::Value(b.get(name).cloned().unwrap_or_default()));
                    }
                    if b.symbol(objects::FN_OWN).is_some() {
                        match name {
                            "length" => return Ok(Got::Value(Value::Int(0))),
                            "name" => return Ok(Got::Value(Value::String(Arc::from("")))),
                            "prototype" => return Ok(Got::Value(Value::Undefined)),
                            _ => {}
                        }
                    }
                }
                let func = &self.program.functions[closure.func_id().0];
                match name {
                    // (subnet patch) `f.call(this, …)`, `f.apply(this, args)`,
                    // `f.bind(this, …)`.
                    "call" | "apply" | "bind" | "toString" => builtin_method("__fn__", name),
                    // (subnet patch) `Function`; (0025) an `async` one's or a
                    // generator's own kind.
                    "constructor" => builtins::builtin_constructor(match (func.is_async, func.is_generator) {
                        (true, true) => "AsyncGeneratorFunction",
                        (false, true) => "GeneratorFunction",
                        (true, false) => "AsyncFunction",
                        _ => "Function",
                    }),
                    // (subnet patch) `prototype` is made the first time it
                    // is read, and kept: the same object every time. An
                    // arrow has none.
                    "prototype" if func.is_arrow || (func.is_method && !func.is_generator) || (func.is_async && !func.is_generator) => Value::Undefined,
                    "prototype" => self.function_prototype(closure)?,
                    "name" => match closure.borrow().name.clone() {
                        Some(n) => Value::String(n),
                        None => Value::String(Arc::from(func.name.clone().unwrap_or_default().as_str())),
                    },
                    // (0025) Up to the first default or rest.
                    "length" => Value::Int(func.params.iter().take_while(|p| matches!(p, ParamPattern::Ident(_) | ParamPattern::ObjectDestructure(_) | ParamPattern::ArrayDestructure(_))).count() as i64),
                    // (0033) What its prototype set has (a function's statics).
                    _ if closure.props().is_some_and(|p| matches!(p.borrow().symbol(value::FN_PROTO), Some(Value::Function(_) | Value::Object(_)))) => {
                        let parent = closure.props().and_then(|p| p.borrow().symbol(value::FN_PROTO).cloned()).unwrap_or_default();
                        return self.get_property(&parent, name);
                    }
                    _ => inherited(name),
                }
            }
            _ => Value::Undefined,
        };
        Ok(Got::Value(value))
    }
}

/// (0025) Whether `console.log(fmt, …)` converts arguments first: a `%s`
/// in its format string taking an object with its own conversion.
fn console_converts(args: &[Value]) -> Vec<usize> {
    let mut out = Vec::new();
    let Some(Value::String(f)) = args.first() else { return out };
    if !f.contains('%') {
        return out;
    }
    let b = f.as_bytes();
    let (mut i, mut a) = (0, 1);
    while i + 1 < b.len() {
        if b[i] == b'%' {
            match b[i + 1] {
                b's' => {
                    if args.get(a).is_some_and(needs_prim) {
                        out.push(a);
                    }
                    a += 1;
                }
                b'%' => {}
                b'd' | b'i' | b'f' | b'j' | b'o' | b'O' | b'c' => a += 1,
                _ => {}
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

/// (0025) The elements of an array-like (`length` and indices) or a string.
fn array_like(v: &Value) -> Vec<Value> {
    match v {
        Value::String(s) => (0..crate::utf16::len(s)).map(|i| Value::String(Arc::from(crate::utf16::slice(s, i, i + 1).as_str()))).collect(),
        Value::Object(o) => {
            if let Some(items) = v.iterable_items().filter(|_| o.borrow().ext().is_some()) {
                return items;
            }
            let b = o.borrow();
            let n = b.get("length").map_or(0.0, Value::to_number);
            let n = if n.is_nan() || n < 0.0 { 0 } else { (n as usize).min(1 << 24) };
            (0..n).map(|i| b.get(i.to_string().as_str()).cloned().unwrap_or(Value::Hole)).collect()
        }
        _ => Vec::new(),
    }
}

/// (0025) An error's `stack` once its constructor is done: without the
/// frames of the constructors. (0029) Its first line is made when it is
/// first read.
fn refresh_stack(o: &ObjectRef) {
    let Some(Value::String(st)) = o.borrow().symbol(crate::value::ERR_FRAMES).cloned() else { return };
    if o.borrow().symbol(crate::value::ERR_STACK).is_some() {
        return;
    }
    let mut frames: Vec<&str> = st.split("\n    at ").skip(1).collect();
    while frames.first() == Some(&"constructor") {
        frames.remove(0);
    }
    let mut out = String::new();
    for f in frames {
        out.push_str("\n    at ");
        out.push_str(f);
    }
    o.borrow_mut().set_symbol(Arc::from(crate::value::ERR_FRAMES), Value::String(Arc::from(out.as_str())));
}

/// (0025) The program's source and functions, for `String(f)`.
/// (0026) A proxy of an array as what iterating it (or an array method on
/// it) reads: its target (its traps aren't called for the items).
fn proxied_array(v: Value) -> Value {
    // (0027) One with a `get` or `has` trap is read through them.
    if proxy::trapped_array(&v) {
        return v;
    }
    match ext::proxy_of(&v) {
        Some((t @ Value::Array(_), Some(_))) => t,
        _ => v,
    }
}

/// (0026) A function's `arguments`, as strict mode has it (unmapped): an
/// object with the arguments by index, a `length` and `[Symbol.iterator]`
/// (neither enumerable), `[object Arguments]`; not an array.
pub(crate) fn arguments_object(args: &[Value]) -> Value {
    let mut props: IndexMap<Arc<str>, Value> = args.iter().enumerate().map(|(i, v)| (Arc::from(i.to_string().as_str()), v.clone())).collect();
    props.insert(Arc::from("length"), Value::Int(args.len() as i64));
    let mut data = ObjectData::with_kind(props, ObjectKind::Ext(Box::new(value::Ext::Arguments)));
    data.hide(Arc::from("length"));
    // Strict mode's `callee`: an accessor that throws.
    let thrower = builtin_method("__thrower__", "callee");
    data.define_accessor(Arc::from("callee"), thrower.clone(), false);
    data.define_accessor(Arc::from("callee"), thrower, true);
    data.hide(Arc::from("callee"));
    // (0036) Not configurable (V8's).
    data.set_attributes(&Arc::from("callee"), false, false, false);
    data.set_symbol(Arc::from(builtins::ITERATOR), builtin_method("__array__", "values"));
    data.hide_symbol(Arc::from(builtins::ITERATOR));
    Value::Object(ObjectRef::new(data))
}

pub(crate) fn publish_text(program: &CompiledProgram) {
    value::set_program_text(Arc::new(value::ProgramText {
        source: program.source.clone(),
        spans: program.functions.iter().map(|f| f.span).collect(),
        names: program.functions.iter().map(|f| f.name.clone().unwrap_or_default()).collect(),
        kinds: program.functions.iter().map(|f| u8::from(f.is_async) | (u8::from(f.is_generator) << 1)).collect(),
    }));
}

/// (subnet patch) What JavaScript throws for a binding used in its temporal
/// dead zone: a `ReferenceError` (as an object with its `name` and
/// `message`, so `catch` reads it as it would one).
/// (subnet patch) `Function(source)`, `new Function(source)`: making a
/// function from a string is eval, which the sandbox has not.
fn function_constructor() -> ZapcodeError {
    ZapcodeError::SandboxViolation("the Function constructor is forbidden in the sandbox: making a function from a string is eval".to_string())
}

/// (subnet patch) What a rejection's reason is raised as: thrown, or the
/// VM's own error it was (a `TypeError` of the VM's, say), again.
fn rejection_error(reason: Value, vm_error: bool) -> ZapcodeError {
    match &reason {
        Value::Object(o) if vm_error => {
            let text = |k: &str| o.lookup_data(k).map(|v| v.to_js_string()).unwrap_or_default();
            ZapcodeError::from_js_error(&text("name"), text("message"))
        }
        _ => ZapcodeError::Thrown(reason),
    }
}

fn tdz_error(name: &str) -> ZapcodeError {
    ZapcodeError::Thrown(builtins::make_error("ReferenceError", &format!("Cannot access '{name}' before initialization")))
}

/// (subnet patch) What a value that is not an object inherits as `name`
/// (`hasOwnProperty`, `toString`, …): `Object.prototype`'s.
fn inherited(name: &str) -> Value {
    match lookup_default(name) {
        Found::Data(v) => v,
        _ => Value::Undefined,
    }
}

/// (subnet patch) A built-in object that cannot be changed: a built-in
/// prototype or error class (made afresh where they are needed, so a change
/// would not be seen everywhere).
fn frozen(obj: &ObjectRef) -> bool {
    let o = obj.borrow();
    o.builtin_proto().is_some() || matches!(o.class().map(|c| &c.constructor), Some(Value::BuiltinMethod { object_name, .. }) if object_name.as_ref() == "__error__")
}

fn frozen_error(obj: &ObjectRef, key: &str) -> ZapcodeError {
    let name = obj.builtin_identity().unwrap_or_default();
    ZapcodeError::TypeError(format!("Cannot assign to '{key}' of {}: built-in prototypes and error classes cannot be changed here", name.trim_start_matches("class ")))
}

/// (subnet patch) What reading a property gives: a value, or a getter to
/// run for it.
enum Got {
    Value(Value),
    Getter(Value),
}

/// (subnet patch) Where a key is found on an object or along its
/// prototype chain.
enum Found {
    Data(Value),
    Accessor(Accessor),
    Missing,
}

/// (subnet patch) Look `key` up on `obj`, then along its prototype chain
/// (bounded, so a long chain is cut off rather than walked for ever), which
/// ends at `Object.prototype` unless an object on it has none. What the
/// built-in prototypes have is found by their name (`intrinsic`).
fn lookup(obj: &ObjectRef, key: &str) -> Found {
    let mut cur = obj.clone();
    for _ in 0..=MAX_VALUE_DEPTH {
        let next = {
            let data = cur.borrow();
            if let Some(a) = data.accessor(key) {
                return Found::Accessor(a.clone());
            }
            if let Some(v) = data.get(key) {
                return Found::Data(v.clone());
            }
            if let Some(v) = data.builtin_proto().and_then(|p| intrinsic(p, key)) {
                return Found::Data(v);
            }
            match data.proto_of() {
                value::Proto::Object(p) => p,
                value::Proto::Default => return lookup_default(key),
                value::Proto::Null => return Found::Missing,
            }
        };
        cur = next;
    }
    Found::Missing
}

/// (0027) JavaScript's SameValue.
pub(crate) fn same_value(a: &Value, b: &Value) -> bool {
    let num = |v: &Value| match v {
        Value::Int(n) => Some(*n as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    };
    match (num(a), num(b)) {
        (Some(x), Some(y)) => (x.is_nan() && y.is_nan()) || (x == y && x.is_sign_negative() == y.is_sign_negative()),
        _ => a.strict_eq(b),
    }
}

/// (0027) Whether `key` is found on the prototypes of `obj`'s chain that
/// a script made (a subclass's), before the built-in ones it ends in.
fn class_member(obj: &ObjectRef, key: &str) -> bool {
    let mut cur = match obj.borrow().proto_of() {
        value::Proto::Object(p) => p,
        _ => return false,
    };
    for _ in 0..crate::sandbox::MAX_VALUE_DEPTH {
        if cur.builtin_identity().is_some() {
            return false;
        }
        if cur.borrow().has_own(key) {
            return true;
        }
        let next = match cur.borrow().proto_of() {
            value::Proto::Object(p) => p,
            _ => return false,
        };
        cur = next;
    }
    false
}

/// (subnet patch) Look `key` up from a prototype as an object holds it (for
/// `super.x`, which starts one step up).
fn lookup_from(proto: Option<&Value>, key: &str) -> Found {
    match proto {
        None => lookup_default(key),
        Some(Value::Object(p)) => lookup(p, key),
        Some(_) => Found::Missing,
    }
}

/// (subnet patch) What `Object.prototype` has.
fn lookup_default(key: &str) -> Found {
    match intrinsic("Object.prototype", key) {
        Some(v) => Found::Data(v),
        None => Found::Missing,
    }
}

/// (subnet patch) The symbol-keyed property `sym` of `obj`, own or along
/// its chain (the built-in prototypes' by name). (0024) An accessor's value
/// is not run: `undefined` (see `lookup_symbol_found`).
fn lookup_symbol(obj: &ObjectRef, sym: &str) -> Option<Value> {
    match lookup_symbol_found(obj, sym) {
        Found::Data(v) => Some(v),
        Found::Accessor(_) => Some(Value::Undefined),
        Found::Missing => None,
    }
}

/// (0024) As `lookup_symbol`, an accessor found as one.
fn lookup_symbol_found(obj: &ObjectRef, sym: &str) -> Found {
    match lookup_symbol_data(obj, sym) {
        Some(Ok(v)) => Found::Data(v),
        Some(Err(a)) => Found::Accessor(a),
        None => Found::Missing,
    }
}

fn lookup_symbol_data(obj: &ObjectRef, sym: &str) -> Option<std::result::Result<Value, Accessor>> {
    let mut cur = obj.clone();
    for _ in 0..=MAX_VALUE_DEPTH {
        let next = {
            let data = cur.borrow();
            if let Some(a) = data.symbol_accessor(sym) {
                return Some(Err(a.clone()));
            }
            if let Some(v) = data.symbol(sym) {
                return Some(Ok(v.clone()));
            }
            if let Some(v) = data.builtin_proto().and_then(|p| intrinsic_symbol(p, sym)) {
                return Some(Ok(v));
            }
            if data.is_iterator() && sym == builtins::ITERATOR {
                return Some(Ok(builtin_method("__iterator__", "@@iterator")));
            }
            // (0029) A `Timeout`'s number as its primitive: its prototype's
            // in node, not its own.
            if sym == builtins::TO_PRIMITIVE && matches!(data.ext(), Some(value::Ext::Timer { kind, .. }) if *kind != timers::Kind::Immediate) {
                return Some(Ok(builtin_method("__ext__@Timeout.prototype", "@@toPrimitive")));
            }
            // (0036) A built-in kind's instance: its kind's prototype's (a timer's dispose).
            if matches!(data.proto_of(), value::Proto::Default) {
                if let Some(v) = builtins::kind_proto(&cur).and_then(|p| intrinsic_symbol(&p, sym)) {
                    return Some(Ok(v));
                }
            }
            match data.proto_of() {
                value::Proto::Object(p) => p,
                _ => return None,
            }
        };
        cur = next;
    }
    None
}

/// (0024) The keys `for (k in v)` visits: the enumerable string keys of
/// `v` and its prototype chain, each once (an own one, enumerable or not,
/// hides the chain's).
fn for_in_keys(v: &Value) -> Vec<Value> {
    let key = |k: &str| Value::String(Arc::from(k));
    let v = &ext::unwrap_proxy(v);
    match v {
        Value::Array(a) => a.own_keys().into_iter().map(Value::String).collect(),
        Value::String(s) => (0..crate::utf16::len(s)).map(|i| key(&i.to_string())).collect(),
        // (0032) Its own enumerable ones.
        Value::Function(f) => f.props().map(|p| p.borrow().enumerable().map(|(k, _)| Value::String(k.clone())).collect()).unwrap_or_default(),
        Value::Object(o) => {
            let mut out = Vec::new();
            let mut seen: HashSet<Arc<str>> = HashSet::new();
            // (0031) A typed array's elements first, by index.
            if let Some((kind, _, _, len)) = binary::view_of(v) {
                if kind.as_ref() != "DataView" {
                    out.extend((0..len).map(|i| key(&i.to_string())));
                }
            }
            let mut cur = o.clone();
            for _ in 0..=MAX_VALUE_DEPTH {
                let next = {
                    let data = cur.borrow();
                    if data.builtin_proto().is_some() {
                        break;
                    }
                    for (k, _) in data.iter() {
                        if seen.insert(k.clone()) && data.is_enumerable(k) {
                            out.push(Value::String(k.clone()));
                        }
                    }
                    match data.proto_of() {
                        value::Proto::Object(p) => p,
                        _ => break,
                    }
                };
                cur = next;
            }
            out
        }
        _ => Vec::new(),
    }
}

/// (0024) `key in v` of a primitive `v`.
#[cold]
fn in_error(key: &Value, v: &Value) -> ZapcodeError {
    let key = match key {
        Value::Symbol(s) if value::is_private_name(s) => value::private_name_text(s).to_string(),
        other => other.to_js_string(),
    };
    let what = match v {
        Value::String(s) => s.to_string(),
        other => other.to_js_string(),
    };
    ZapcodeError::TypeError(format!("Cannot use 'in' operator to search for '{key}' in {what}"))
}

/// (0024) A malformed URI given to `decodeURI(Component)`: a `URIError`.
fn check_uri(name: &str, args: &[Value]) -> Result<()> {
    if matches!(name, "decodeURIComponent" | "decodeURI") && builtins::uri_decode(&args.first().map_or_else(|| "undefined".to_string(), |v| v.to_js_string()), false).is_none() {
        return Err(ZapcodeError::Thrown(builtins::make_error("URIError", "URI malformed")));
    }
    if matches!(name, "encodeURIComponent" | "encodeURI") && args.first().is_some_and(|v| matches!(v, Value::String(s) if crate::utf16::has_lone(s))) {
        return Err(ZapcodeError::Thrown(builtins::make_error("URIError", "URI malformed")));
    }
    Ok(())
}

/// (0024) JavaScript's `==` (objects without conversions of their own
/// compared with a primitive as the VM writes them).
fn loose_eq(a: &Value, b: &Value) -> bool {
    let object = |v: &Value| matches!(v, Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_) | Value::Generator(_));
    match (a, b) {
        (Value::Null | Value::Undefined, Value::Null | Value::Undefined) => true,
        (Value::Null | Value::Undefined, _) | (_, Value::Null | Value::Undefined) => false,
        _ if object(a) && object(b) => a.strict_eq(b),
        // (0027) A wrapper as its value.
        _ if object(a) && builtins::unboxed(a).is_some() => loose_eq(&builtins::unboxed(a).unwrap_or_default(), b),
        _ if object(b) && builtins::unboxed(b).is_some() => loose_eq(a, &builtins::unboxed(b).unwrap_or_default()),
        (Value::Symbol(_), _) | (_, Value::Symbol(_)) => a.strict_eq(b),
        (Value::String(x), Value::String(y)) => x == y,
        // (0025) A BigInt with a number, string or boolean: by value.
        (Value::BigInt(_), _) | (_, Value::BigInt(_)) if !object(a) && !object(b) => bigint::loose_eq(a, b).unwrap_or(false),
        _ if object(a) => loose_eq(&Value::String(Arc::from(a.to_js_string().as_str())), b),
        _ if object(b) => loose_eq(a, &Value::String(Arc::from(b.to_js_string().as_str()))),
        // Numbers, strings and booleans: as numbers.
        _ => a.to_number() == b.to_number(),
    }
}

/// (0024) JavaScript's `ToUint32`: the number modulo 2^32 (`NaN` and
/// infinities 0).
fn to_uint32(v: &Value) -> u32 {
    let n = v.to_number();
    if !n.is_finite() {
        return 0;
    }
    n.trunc().rem_euclid(4294967296.0) as u32
}

/// (0024) JavaScript's `ToInt32`.
fn to_int32(v: &Value) -> i32 {
    to_uint32(v) as i32
}

/// (0024) The getter of `o`'s `[Symbol.toStringTag]`, own or inherited, if
/// it is one.
fn tag_getter(o: &ObjectRef) -> Option<Value> {
    match lookup_symbol_found(o, value::TO_STRING_TAG) {
        Found::Accessor(Accessor { get: Some(g), .. }) => Some(g),
        _ => None,
    }
}

/// (0024) Whether `v` has the private name `sym` (a field, or a method or
/// accessor of its class: on its chain).
fn has_private(v: &Value, sym: &str) -> bool {
    match v {
        Value::Object(o) => !matches!(lookup_symbol_found(o, sym), Found::Missing),
        // (0026) A subclass's array, Set or Map.
        Value::Array(_) | Value::Map(_) => !matches!(subclass::symbol_found(v, sym), Found::Missing),
        _ => false,
    }
}

fn builtin_method(object: &str, method: &str) -> Value {
    // (0034) What node has as one function under two keys is one here too
    // (`Array.prototype[Symbol.iterator]` is `values`, `Set.prototype.keys`
    // is `values`).
    let (object, method) = match (object, method) {
        ("__array__", "@@iterator") | ("__setcoll__", "keys" | "@@iterator") => (object, "values"),
        ("__collection__", "@@iterator") => (object, "entries"),
        ("__string__", "trimLeft") => (object, "trimStart"),
        ("__string__", "trimRight") => (object, "trimEnd"),
        // (`%TypedArray%.prototype.toString` is `Array.prototype.toString`.)
        ("__ext__@TypedArray.prototype", "toString") => ("__array__", "toString"),
        _ => (object, method),
    };
    Value::BuiltinMethod { object_name: Arc::from(object), method_name: Arc::from(method) }
}

/// (0035) The built-ins' static functions that node writes with `function`
/// (so they have a `prototype`): their handles' object and method.
pub(crate) const STATIC_FN_PROTOS: [(&str, &str); 3] = [("URL", "createObjectURL"), ("URL", "revokeObjectURL"), ("__errorstatic__", "ErrorPrepareStackTrace")];

/// (0035) The built-in a static function's handle is of (`__errorstatic__`: `Error`'s).
pub(crate) fn static_owner(object: &str) -> &str {
    if object == "__errorstatic__" { "Error" } else { object }
}

/// (subnet patch) What the built-in prototype `proto` has as `key`.
fn intrinsic(proto: &str, key: &str) -> Option<Value> {
    match proto {
        // (0032) The generators' and generator functions' prototypes link
        // each other (`GeneratorFunction.prototype.prototype`).
        "Generator.prototype" if key == "constructor" => Some(builtins::builtin_proto("GeneratorFunction.prototype")),
        "AsyncGenerator.prototype" if key == "constructor" => Some(builtins::builtin_proto("AsyncGeneratorFunction.prototype")),
        "GeneratorFunction.prototype" if key == "prototype" => Some(builtins::builtin_proto("Generator.prototype")),
        "AsyncGeneratorFunction.prototype" if key == "prototype" => Some(builtins::builtin_proto("AsyncGenerator.prototype")),
        "GeneratorFunction.prototype" | "AsyncGeneratorFunction.prototype" | "AsyncFunction.prototype" if key == "constructor" => Some(builtins::builtin_constructor(&proto[..proto.len() - ".prototype".len()])),
        "Generator.prototype" | "AsyncGenerator.prototype" if matches!(key, "next" | "return" | "throw") => Some(builtin_method("__generator__", key)),
        // (0032) A built-in iterator's `next`, its kind's.
        p if builtins::ITERATOR_PROTOS[..7].contains(&p) && key == "next" => Some(builtin_method(p, key)),
        // (0036) node's timers' prototypes' methods.
        "Timeout.prototype" if matches!(key, "refresh" | "unref" | "ref" | "hasRef" | "close") => Some(builtin_method("__ext__@Timeout.prototype", key)),
        "Immediate.prototype" if matches!(key, "ref" | "unref" | "hasRef") => Some(builtin_method("__ext__@Immediate.prototype", key)),
        // (0036) `%SegmentsPrototype%`: `containing` (no `constructor`).
        "Segments.prototype" if key == "containing" => Some(builtin_method("__segments__", key)),
        "Segments.prototype" if key == "constructor" => None,
        // (0036) The helpers' and `Iterator.from`'s wrappers'.
        "Iterator Helper.prototype" | builtins::WRAP_PROTO if matches!(key, "next" | "return") => Some(builtin_method("__iterhelper__", key)),
        // (0035) The global object's prototype's is `Object`.
        builtins::GLOBAL_PROTO if key == "constructor" => Some(builtins::builtin_constructor("Object")),
        // (0035) A prototype of a built-in's static function's (`URL.createObjectURL.prototype`).
        p if key == "constructor" && STATIC_FN_PROTOS.iter().any(|(o, m)| p.strip_suffix(".prototype") == Some(&format!("{}.{m}", static_owner(o)))) => {
            STATIC_FN_PROTOS.iter().find(|(o, m)| p.strip_suffix(".prototype") == Some(&format!("{}.{m}", static_owner(o)))).map(|(o, m)| builtin_method(o, m))
        }
        // (subnet patch) `Object.prototype.constructor` is `Object`, and so on.
        _ if key == "constructor" => proto.strip_suffix(".prototype").map(builtins::builtin_constructor),
        "Object.prototype" if matches!(key, "hasOwnProperty" | "isPrototypeOf" | "propertyIsEnumerable" | "toString" | "toLocaleString" | "valueOf" | "__defineGetter__" | "__defineSetter__" | "__lookupGetter__" | "__lookupSetter__") => {
            Some(builtin_method("Object.prototype", key))
        }
        "Array.prototype" if is_array_method(key) => Some(builtin_method("__array__", key)),
        "Error.prototype" if key == "toString" => Some(builtin_method("Error.prototype", key)),
        // (subnet patch) `Function.prototype.call`, `apply`, `bind`.
        "Function.prototype" if matches!(key, "call" | "apply" | "bind" | "toString") => Some(builtin_method("__fn__", key)),
        // (0028) It is a function of no name and no parameters.
        "Function.prototype" if key == "name" => Some(Value::String(Arc::from(""))),
        "Function.prototype" if key == "length" => Some(Value::Int(0)),
        // (0025) The other built-in prototypes' methods (for `.call`).
        "Map.prototype" if is_collection_method(key, false) || matches!(key, "has" | "get" | "set") => Some(builtin_method("__collection__", key)),
        "Set.prototype" if is_collection_method(key, true) => Some(builtin_method("__setcoll__", key)),
        "WeakMap.prototype" if matches!(key, "get" | "set" | "has" | "delete") => Some(builtin_method("__weakmap__", key)),
        "WeakSet.prototype" if matches!(key, "add" | "has" | "delete") => Some(builtin_method("__weakset__", key)),
        "String.prototype" if is_string_method(key) => Some(builtin_method("__string__", key)),
        "Number.prototype" if matches!(key, "toFixed" | "toPrecision" | "toExponential" | "toString" | "toLocaleString" | "valueOf") => Some(builtin_method("__numproto__", key)),
        // (0034) Theirs, not `Object.prototype`'s.
        "Boolean.prototype" if matches!(key, "toString" | "valueOf") => Some(builtin_method("__numproto__@Boolean.prototype", key)),
        "Symbol.prototype" if matches!(key, "toString" | "valueOf") => Some(builtin_method("__symbol__", key)),
        "Promise.prototype" if is_promise_method(key) => Some(builtin_method("__promise__", key)),
        "RegExp.prototype" if matches!(key, "exec" | "test" | "toString" | "compile") => Some(builtin_method("__regexp__", key)),
        // (0031) A typed array's element size, on its prototype too.
        p if key == "BYTES_PER_ELEMENT" && p.strip_suffix(".prototype").is_some_and(binary::is_typed) => Some(Value::Int(binary::elem_size(p.strip_suffix(".prototype").unwrap_or_default()) as i64)),
        // (0031) The newer kinds' prototypes: the methods node lists for
        // them, as their instances have them (for `.call`); a typed array's
        // `%TypedArray%.prototype`'s.
        // (0034) Each qualified by its owner (its own function, of node's `length`).
        p if p.starts_with("Intl.") && reflect::member_function(p, key) => Some(builtin_method(&format!("__intl__@{p}"), key)),
        p if p.strip_suffix(".prototype").is_some_and(|c| ext::is_ext_constructor(c) && c != "Proxy") && reflect::member_function(p, key) => Some(builtin_method(&format!("__ext__@{p}"), key)),
        "TypedArray.prototype" if reflect::member_function("TypedArray.prototype", key) => Some(builtin_method("__ext__@TypedArray.prototype", key)),
        "BigInt.prototype" if matches!(key, "toString" | "toLocaleString" | "valueOf") => Some(builtin_method("__bigintproto__", key)),
        // (0027)
        "Iterator.prototype" if iterhelp::METHODS.contains(&key) => Some(builtin_method("__iterproto__", key)),
        _ => None,
    }
}

/// (0031) `instanceof` without a `[Symbol.hasInstance]` (and without a
/// proxy's trap): whether `right`'s prototype is on `left`'s chain.
fn ordinary_instance_of(left: &Value, right: &Value) -> bool {
    let right = match right {
        Value::Object(o) if o.borrow().bound().is_some() => o.borrow().bound().map(|b| b.target.clone()).unwrap_or_default(),
        r => r.clone(),
    };
    let class_proto = match &right {
        Value::Object(c) => c.borrow().class().map(|c| c.prototype.clone()),
        _ => None,
    };
    match (left, &right) {
        (_, Value::Object(_)) if class_proto.is_some() => match class_proto {
            Some(Value::Object(proto)) => inherits_from(left, &proto),
            _ => false,
        },
        (_, Value::Function(f)) => match f.get("prototype") {
            Some(Value::Object(proto)) => inherits_from(left, &proto),
            _ => false,
        },
        (_, Value::Object(_)) => match builtins::builtin_name(&right) {
            Some(name) => builtin_instanceof(left, &name) || (matches!(left, Value::Object(_)) && value::is_builtin_function(&name) && matches!(builtins::builtin_proto(&format!("{name}.prototype")), Value::Object(p) if inherits_from(left, &p))),
            None => false,
        },
        (_, Value::BuiltinMethod { object_name, method_name }) if object_name.as_ref() == "__global__" => builtin_instanceof(left, method_name),
        _ => false,
    }
}

/// (0031) A string method's argument that is a pattern of the script's
/// (an object, not a regexp) with the symbol method it is called through
/// (`split` → `[Symbol.split]`, `replaceAll` → `[Symbol.replace]`): the
/// pattern and that method.
fn string_symbol_method(method: &str, arg: Option<&Value>) -> Option<(Value, Value)> {
    let sym = match method {
        "match" => "Symbol.match",
        "matchAll" => "Symbol.matchAll",
        "replace" | "replaceAll" => "Symbol.replace",
        "search" => "Symbol.search",
        "split" => "Symbol.split",
        _ => return None,
    };
    let a = arg?;
    if !matches!(a, Value::Object(_)) || re::regexp_of(a).is_some() {
        return None;
    }
    let f = symbol_property(a, sym);
    is_callable(&f).then(|| (a.clone(), f))
}

/// (subnet patch) What the built-in prototype `proto` has keyed by `sym`.
fn intrinsic_symbol(proto: &str, sym: &str) -> Option<Value> {
    match proto {
        // (0031) The regexps' methods the string methods call.
        "RegExp.prototype" if matches!(sym, "Symbol.match" | "Symbol.matchAll" | "Symbol.replace" | "Symbol.search" | "Symbol.split") => Some(builtin_method("__regexp__", &format!("@@{}", &sym[7..]))),
        "String.prototype" if sym == builtins::ITERATOR => Some(builtin_method("__string__", "@@iterator")),
        // (0036) node's timers': primitive (its id) and dispose.
        "Timeout.prototype" if sym == builtins::TO_PRIMITIVE => Some(builtin_method("__ext__@Timeout.prototype", "@@toPrimitive")),
        "Timeout.prototype" if sym == "\u{1}for\u{1}nodejs.util.inspect.custom" => Some(builtin_method("__ext__@Timeout.prototype", "@@inspect")),
        "Timeout.prototype" | "Immediate.prototype" if sym == "\u{1}for\u{1}nodejs.dispose" => Some(builtin_method(&format!("__ext__@{proto}"), "@@dispose")),
        // (0036) A `Segments` object's iterator.
        "Segments.prototype" if sym == builtins::ITERATOR => Some(builtin_method("__segments__", "@@iterator")),
        "TypedArray.prototype" if sym == builtins::ITERATOR => Some(builtin_method("__ext__@TypedArray.prototype", "values")),
        "URLSearchParams.prototype" if sym == builtins::ITERATOR => Some(builtin_method("__ext__@URLSearchParams.prototype", "entries")),
        // (0031) `Function.prototype[Symbol.hasInstance]`: `instanceof`'s own.
        "Function.prototype" if sym == "Symbol.hasInstance" => Some(builtin_method("__fn__", "@@hasInstance")),
        // (0031) `Symbol.prototype[Symbol.toPrimitive]`: the symbol.
        "Symbol.prototype" if sym == "Symbol.toPrimitive" => Some(builtin_method("__symbol__", "@@toPrimitive")),
        "Array.prototype" if sym == builtins::ITERATOR => Some(builtin_method("__array__", "@@iterator")),
        // (0027) An iterator is its own iterable.
        "Iterator.prototype" if sym == builtins::ITERATOR => Some(builtin_method("__iterator__", "@@iterator")),
        // (0032) A prototype's own tag (`Array Iterator`, `Generator`).
        p if sym == value::TO_STRING_TAG && (builtins::ITERATOR_PROTOS.contains(&p) || matches!(p, "Generator.prototype" | "AsyncGenerator.prototype" | "GeneratorFunction.prototype" | "AsyncGeneratorFunction.prototype" | "AsyncFunction.prototype")) => Some(Value::String(Arc::from(&p[..p.len() - ".prototype".len()]))),
        // (0032) node's own inspections of these (theirs, written in JavaScript).
        "URL.prototype" | "URLSearchParams.prototype" | "TextEncoder.prototype" | "TextDecoder.prototype" if sym == "\u{1}for\u{1}nodejs.util.inspect.custom" => Some(builtin_method(&format!("__ext__@{proto}"), "@@inspect")),
        // (0032) An async iterator, its own async iterable.
        "AsyncIterator.prototype" if sym == builtins::ASYNC_ITERATOR => Some(builtin_method("__iterator__", "@@asyncIterator")),
        "Iterator.prototype" if sym == value::TO_STRING_TAG => Some(Value::String(Arc::from("Iterator"))),
        // (0029) A Map's and a Set's (for `.call`).
        "Map.prototype" if sym == builtins::ITERATOR => Some(builtin_method("__collection__", "@@iterator")),
        "Set.prototype" if sym == builtins::ITERATOR => Some(builtin_method("__setcoll__", "@@iterator")),
        _ => None,
    }
}

/// (0032) node 22's frames below an ES module's top level in its first
/// turn (`node script.mjs`).
const MODULE_LOADER: [&str; 3] = [
    "ModuleJob.run (node:internal/modules/esm/module_job:343:25)",
    "async onImport.tracePromise.__proto__ (node:internal/modules/esm/loader:681:26)",
    "async asyncRunEntryPointWithESMLoader (node:internal/modules/run_main:117:5)",
];

/// (0030) `Symbol.for('nodejs.util.promisify.custom')`.
pub(crate) const PROMISIFY: &str = "\u{1}for\u{1}nodejs.util.promisify.custom";

/// (0030) `setTimeout` or `setImmediate`, which have node's promisified one.
pub(crate) fn promisified(v: &Value) -> bool {
    matches!(v, Value::BuiltinMethod { object_name, method_name } if object_name.as_ref() == "__global__" && matches!(method_name.as_ref(), "setTimeout" | "setImmediate"))
}

/// (0030) Where a receiver (or its chain) has the function `func` (V8's
/// method name), and that function's own name: a bounded search.
/// (0032) As V8's `GetMethodName`: the function's own name (less `get `/
/// `set `) if the receiver has it there (as data, or an accessor's getter or
/// setter); else the one enumerable key along the chain that holds it (as
/// data or accessor; none if two do).
fn method_key(r: &Value, func: usize, own: Option<&str>) -> Option<(String, Option<String>, bool)> {
    let hit = |v: &Value| match v {
        Value::Function(c) if c.func_id().0 == func => Some(c.borrow().name.as_ref().map(|n| n.to_string())),
        _ => None,
    };
    let holds = |d: &value::ObjectData, k: &str| -> Option<(Option<String>, bool)> {
        if let Some(a) = d.accessor(k) {
            return a.get.as_ref().and_then(hit).or_else(|| a.set.as_ref().and_then(hit)).map(|n| (n, true));
        }
        d.get(k).and_then(hit).map(|n| (n, false))
    };
    let start = match r {
        Value::Object(o) => Some(o.clone()),
        Value::Array(a) => a.props(),
        Value::Function(f) => f.props(),
        _ => None,
    };
    if let Some(name) = own.map(|n| n.strip_prefix("get ").or_else(|| n.strip_prefix("set ")).unwrap_or(n)).filter(|n| !n.is_empty()) {
        let mut cur = start.clone();
        for _ in 0..16 {
            let Some(o) = cur else { break };
            let next = {
                let d = o.borrow();
                if d.has_own(name) {
                    if let Some((n, acc)) = holds(&d, name) {
                        return Some((name.to_string(), n, acc));
                    }
                    break;
                }
                match d.proto_of() {
                    value::Proto::Object(p) => Some(p),
                    _ => None,
                }
            };
            cur = next;
        }
    }
    let mut found: Option<(String, Option<String>, bool)> = None;
    let mut cur = start;
    for _ in 0..16 {
        let Some(o) = cur else { break };
        let next = {
            let d = o.borrow();
            for (k, _) in d.enumerable().take(1000) {
                // (An index is no method's name.)
                if k.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                if let Some((n, acc)) = holds(&d, k) {
                    if found.is_some() {
                        return None;
                    }
                    found = Some((k.to_string(), n, acc));
                }
            }
            match d.proto_of() {
                value::Proto::Object(p) => Some(p),
                _ => None,
            }
        };
        cur = next;
    }
    if found.is_some() {
        return found;
    }
    // (0033) A method no enumerable key holds: a class's (its keys not
    // enumerable), one under a symbol (named `[s]`, `get [s]` by its
    // closure, as V8 names it).
    let mut cur = match r {
        Value::Object(o) => Some(o.clone()),
        Value::Array(a) => a.props(),
        Value::Function(f) => f.props(),
        _ => None,
    };
    for _ in 0..16 {
        let Some(o) = cur else { break };
        let next = {
            let d = o.borrow();
            let keys: Vec<Arc<str>> = d.keys().take(1000).cloned().collect();
            for k in keys.iter().filter(|k| !k.bytes().all(|b| b.is_ascii_digit())) {
                if let Some((n, acc)) = holds(&d, k) {
                    return Some((k.to_string(), n, acc));
                }
            }
            for sym in d.own_symbols() {
                let hit_sym = match d.symbol_accessor(&sym) {
                    Some(a) => a.get.as_ref().and_then(hit).or_else(|| a.set.as_ref().and_then(hit)).map(|n| (n, true)),
                    None => d.symbol(&sym).and_then(hit).map(|n| (n, false)),
                };
                if let Some((Some(n), acc)) = hit_sym {
                    return Some((n.clone(), Some(n), acc));
                }
            }
            match d.proto_of() {
                value::Proto::Object(p) => Some(p),
                _ => None,
            }
        };
        cur = next;
    }
    None
}

/// (0032) The running function's own name (its closure's, else its
/// declaration's).
fn frame_function_name(frame: &CallFrame, f: &crate::compiler::CompiledFunction) -> Option<String> {
    let _ = frame;
    f.name.clone()
}

/// (0030) A receiver's type as V8 names it in a frame: its constructor's
/// name (a class's own for a static), `Object`, `Array`, `Number`, ….
fn type_name(r: &Value) -> String {
    match r {
        Value::Object(o) => {
            if let Some(c) = o.borrow().class().filter(|c| !c.name.is_empty()) {
                return c.name.to_string();
            }
            match lookup(o, "constructor") {
                Found::Data(Value::Object(c)) => c.borrow().class().map(|c| c.name.to_string()).filter(|n| !n.is_empty()).or_else(|| builtins::builtin_name(&Value::Object(c.clone())).map(|n| n.to_string())).unwrap_or_else(|| "Object".to_string()),
                Found::Data(Value::Function(f)) => f.get("name").map(|n| n.to_js_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Object".to_string()),
                Found::Data(Value::BuiltinMethod { method_name, .. }) => method_name.to_string(),
                _ => "Object".to_string(),
            }
        }
        Value::Array(_) => subclass::custom_proto(r).and_then(|p| match lookup(&p, "constructor") {
            Found::Data(Value::Object(c)) => c.borrow().class().map(|c| c.name.to_string()),
            _ => None,
        }).unwrap_or_else(|| "Array".to_string()),
        Value::Map(m) => (if m.borrow().is_set { if m.borrow().weak { "WeakSet" } else { "Set" } } else if m.borrow().weak { "WeakMap" } else { "Map" }).to_string(),
        Value::Function(_) | Value::BuiltinMethod { .. } => "Function".to_string(),
        Value::Int(_) | Value::Float(_) => "Number".to_string(),
        Value::String(_) => "String".to_string(),
        Value::Bool(_) => "Boolean".to_string(),
        Value::BigInt(_) => "BigInt".to_string(),
        Value::Symbol(_) => "Symbol".to_string(),
        _ => "Object".to_string(),
    }
}

/// (subnet patch) `v[sym]`.
fn symbol_property(v: &Value, sym: &str) -> Value {
    let iterator = sym == builtins::ITERATOR;
    match v {
        // (0028) `Symbol.species` of the built-ins that have it (and of
        // classes extending them): the constructor itself.
        Value::Object(o) if sym == "Symbol.species" && lookup_symbol(o, sym).is_none() => {
            let has = |n: &str| matches!(n, "Array" | "Map" | "Set" | "Promise" | "RegExp" | "ArrayBuffer") || binary::is_typed(n);
            let base = if o.borrow().class().is_some() { subclass::builtin_base(o) } else { builtins::builtin_name(v) };
            if base.as_deref().is_some_and(has) {
                v.clone()
            } else {
                Value::Undefined
            }
        }
        // (0031) A regexp's `[Symbol.split]` & co. (the string methods' own).
        Value::Object(o) if matches!(sym, "Symbol.match" | "Symbol.matchAll" | "Symbol.replace" | "Symbol.search" | "Symbol.split") && re::regexp_of(v).is_some() => {
            lookup_symbol(o, sym).unwrap_or_else(|| builtin_method("__regexp__", &format!("@@{}", &sym[7..])))
        }
        Value::Object(o) => lookup_symbol(o, sym).unwrap_or(Value::Undefined),
        // (0032) A function's own (an accessor's value is not run).
        Value::Function(f) if f.props().is_some_and(|p| p.borrow().symbol(sym).is_some()) => {
            let p = f.props().expect("its own object");
            let b = p.borrow();
            if b.symbol_accessor(sym).is_some() { Value::Undefined } else { b.symbol(sym).cloned().unwrap_or_default() }
        }
        // (0025) An array's own symbol-keyed properties.
        Value::Array(a) if a.props().is_some_and(|p| p.borrow().symbol(sym).is_some()) => a.props().and_then(|p| p.borrow().symbol(sym).cloned()).unwrap_or_default(),
        Value::Array(_) if iterator => builtin_method("__array__", "@@iterator"),
        Value::Map(m) if iterator => builtin_method(coll_object(m.borrow().is_set, false), "@@iterator"),
        Value::String(_) if iterator => builtin_method("__string__", "@@iterator"),
        Value::Generator(_) if iterator => builtin_method("__generator__", "@@iterator"),
        _ => Value::Undefined,
    }
}

/// (0023) `Number(s)` (and the other global functions converting to a
/// number) of a symbol: a `TypeError`.
fn symbol_to_number(name: &str, args: &[Value]) -> Result<()> {
    if matches!(name, "Number" | "isNaN" | "isFinite") && matches!(args.first(), Some(Value::Symbol(_))) {
        return Err(ZapcodeError::TypeError("Cannot convert a Symbol value to a number".to_string()));
    }
    Ok(())
}

/// (0024) A value as V8 names it where it can't print the source:
/// `undefined`, `object null`, `number 5`, `string "s"`, `object`.
fn v8_value_name(v: &Value) -> String {
    match v {
        Value::Undefined => "undefined".to_string(),
        Value::Null => "object null".to_string(),
        Value::Bool(_) | Value::Int(_) | Value::Float(_) => format!("{} {}", v.type_name(), v.to_js_string()),
        Value::String(s) => format!("string \"{s}\""),
        other => other.type_name().to_string(),
    }
}

/// (0023) What is not iterable: `msg` (the source as V8 writes it), or
/// V8's message naming the value. (0024) A `msg` of two parts (split by a
/// NUL) has the second for `null` and `undefined`, `{}` in it the value.
fn not_iterable(v: &Value, msg: Option<String>) -> ZapcodeError {
    let msg = match msg {
        Some(m) if m.contains('\0') => {
            let (other, nullish) = m.split_once('\0').unwrap_or((&m, ""));
            Some(if matches!(v, Value::Null | Value::Undefined) { nullish.replace("{}", &v.to_js_string()) } else { other.to_string() })
        }
        m => m,
    };
    ZapcodeError::TypeError(msg.unwrap_or_else(|| {
        let what = match v {
            Value::Undefined => "undefined".to_string(),
            Value::Null => "object null".to_string(),
            Value::Bool(_) | Value::Int(_) | Value::Float(_) => format!("{} {}", v.type_name(), v.to_js_string()),
            other => other.type_name().to_string(),
        };
        format!("{what} is not iterable (cannot read property Symbol(Symbol.iterator))")
    }))
}

/// (0023) Assigning `key` on a primitive, as JavaScript (strict) words it.
fn set_on_primitive(v: &Value, key: &str) -> ZapcodeError {
    ZapcodeError::TypeError(match v {
        Value::Null | Value::Undefined => format!("Cannot set properties of {} (setting '{key}')", v.to_js_string()),
        Value::String(s) => format!("Cannot create property '{key}' on string '{s}'"),
        Value::Symbol(_) => format!("Cannot create property '{key}' on symbol"),
        other => format!("Cannot create property '{key}' on {} '{}'", other.type_name(), other.to_js_string()),
    })
}

/// (subnet patch) A class member on `target` (a class's prototype, or the
/// class itself for a static): not enumerable, and knowing its home.
fn define_member(target: &ObjectRef, name: Value, f: Value, kind: MethodKind) {
    // (0028) Named by its key (`get x` for a getter), as JavaScript names it.
    if let Value::Function(c) = &f {
        let base = value::key_function_name(&name);
        let n = match kind {
            MethodKind::Get => format!("get {base}"),
            MethodKind::Set => format!("set {base}"),
            MethodKind::Method => base,
        };
        c.borrow_mut().name = Some(Arc::from(n.as_str()));
    }
    // A symbol-keyed method (`[Symbol.iterator]() {}`, `*[Symbol.iterator]() {}`).
    if let Value::Symbol(sym) = &name {
        if let Value::Function(c) = &f {
            c.borrow_mut().home = Some(Value::Object(target.clone()));
        }
        // (0024) Getters and setters too, none of them enumerable.
        let mut t = target.borrow_mut();
        match kind {
            MethodKind::Method => {
                t.set_symbol(sym.clone(), f);
            }
            MethodKind::Get => t.define_symbol_accessor(sym.clone(), f, false),
            MethodKind::Set => t.define_symbol_accessor(sym.clone(), f, true),
        }
        t.hide_symbol(sym.clone());
        return;
    }
    let name = match name {
        Value::String(n) => Value::String(n),
        other => Value::String(Arc::from(other.to_js_string().as_str())),
    };
    let Value::String(n) = name else { return };
    if let Value::Function(c) = &f {
        c.borrow_mut().home = Some(Value::Object(target.clone()));
    }
    let mut t = target.borrow_mut();
    match kind {
        MethodKind::Method => {
            t.insert(n.clone(), f);
        }
        MethodKind::Get => t.define_accessor(n.clone(), f, false),
        MethodKind::Set => t.define_accessor(n.clone(), f, true),
    }
    t.hide(n);
}

// Re-export for the ParamPattern type used in function calls
use crate::parser::ir::ParamPattern;

fn is_array_method(name: &str) -> bool {
    matches!(
        name,
        "push"
            | "pop"
            | "shift"
            | "unshift"
            | "splice"
            | "slice"
            | "concat"
            | "join"
            | "reverse"
            | "sort"
            | "indexOf"
            | "lastIndexOf"
            | "includes"
            | "find"
            | "findIndex"
            | "map"
            | "filter"
            | "reduce"
            | "forEach"
            | "every"
            | "some"
            | "flat"
            | "flatMap"
            | "fill"
            | "copyWithin"
            | "at"
            | "entries"
            | "keys"
            | "values"
            | "toString"
            // (0034)
            | "toLocaleString"
            // (0024)
            | "findLast"
            | "findLastIndex"
            | "reduceRight"
            | "toSorted"
            | "toReversed"
            | "toSpliced"
            | "with"
    )
}

fn is_string_method(name: &str) -> bool {
    matches!(
        name,
        "charAt"
            | "charCodeAt"
            | "indexOf"
            | "lastIndexOf"
            | "includes"
            | "startsWith"
            | "endsWith"
            | "slice"
            | "substring"
            | "substr"
            | "toUpperCase"
            | "toLowerCase"
            | "trim"
            | "trimStart"
            | "trimEnd"
            | "trimLeft"
            | "trimRight"
            | "padStart"
            | "padEnd"
            | "repeat"
            | "replace"
            | "replaceAll"
            | "split"
            | "concat"
            | "at"
            | "match"
            | "search"
            | "normalize"
            // (0024)
            | "localeCompare"
            | "codePointAt"
            // (0025)
            | "matchAll"
            | "isWellFormed"
            | "toWellFormed"
            | "toLocaleUpperCase"
            | "toLocaleLowerCase"
            | "toString"
            | "valueOf"
            // (0031) Annex B's.
            | "anchor"
            | "big"
            | "blink"
            | "bold"
            | "fixed"
            | "fontcolor"
            | "fontsize"
            | "italics"
            | "link"
            | "small"
            | "strike"
            | "sub"
            | "sup"
    )
}

fn is_promise_method(name: &str) -> bool {
    matches!(name, "then" | "catch" | "finally")
}

/// (subnet patch) What a Set or Map method call gives: a value that exists
/// already (the container itself, an element), pushed as it is, or a new
/// one, which is admitted.
enum Collected {
    Existing(Value),
    New(Value),
    /// (subnet patch) A task, which pushes the result.
    Started,
    Unknown,
}

/// (subnet patch) Whether converting `v` to a primitive runs a script's
/// code: it is an object with a `[Symbol.toPrimitive]`, `valueOf` or
/// `toString` of a script's own (or inherited from a class).
fn needs_prim(v: &Value) -> bool {
    // (0026) A subclass's array, Set or Map with conversions of its class's.
    if let Some(p) = subclass::custom_proto(v) {
        return lookup_symbol(&p, builtins::TO_PRIMITIVE).is_some_and(|f| is_callable(&f)) || ["valueOf", "toString"].iter().any(|k| matches!(lookup(&p, k), Found::Data(Value::Function(_))));
    }
    // (0029) An array whose items (or theirs) convert by methods of their
    // own: its `join` makes them.
    if let Value::Array(_) = v {
        return array_needs_prim(v, &mut std::collections::HashSet::new());
    }
    // (0035) A function with conversions of its own (node's `os.freemem`
    // and its `Symbol.toPrimitive`).
    if let Value::Function(f) = v {
        return f.props().is_some_and(|p| p.borrow().symbol(builtins::TO_PRIMITIVE).is_some_and(is_callable) || ["valueOf", "toString"].iter().any(|k| matches!(p.borrow().get(*k), Some(Value::Function(_)))));
    }
    let Value::Object(o) = v else { return false };
    if lookup_symbol(o, builtins::TO_PRIMITIVE).is_some_and(|f| is_callable(&f)) {
        return true;
    }
    // (0024) A `[Symbol.toStringTag]` getter is a call too.
    if tag_getter(o).is_some() {
        return true;
    }
    // (0030) An error whose `name` or `message` is a getter.
    if o.is_error() && o.error_text_calls() {
        return true;
    }
    ["valueOf", "toString"].iter().any(|k| matches!(lookup(o, k), Found::Data(f) if is_callable(&f)))
}

/// (0029) Whether an array's items (or their items) convert by methods of
/// their own: each array looked at once (a cycle or a shared one too), at
/// most `ARRAY_PRIM_BUDGET` items in all (past it, as if none did: the
/// VM's own writing, which its limits stop).
fn array_needs_prim(v: &Value, seen: &mut std::collections::HashSet<usize>) -> bool {
    let mut stack = vec![v.clone()];
    let mut budget = ARRAY_PRIM_BUDGET;
    while let Some(x) = stack.pop() {
        let Value::Array(a) = &x else { continue };
        if !seen.insert(a.addr()) {
            continue;
        }
        let items: Vec<Value> = a.borrow().iter().take(budget + 1).cloned().collect();
        for it in items {
            if budget == 0 {
                return false;
            }
            budget -= 1;
            match &it {
                Value::Array(_) if subclass::custom_proto(&it).is_none() => stack.push(it),
                _ if needs_prim(&it) => return true,
                _ => {}
            }
        }
    }
    false
}

/// (0029) See `array_needs_prim`.
const ARRAY_PRIM_BUDGET: usize = 10_000;

/// (subnet patch) What an array method takes as its callback.
fn is_callable(v: &Value) -> bool {
    match v {
        Value::Function(_) => true,
        // (0024) And the built-in globals' functions (`xs.flatMap(Object.keys)`,
        // `xs.map(Math.abs)`), which need no `this`.
        Value::BuiltinMethod { object_name, .. } => matches!(builtin_base(object_name), "__global__" | "Object" | "Math" | "JSON" | "Array" | "Number" | "__number__" | "__string_static__" | "__inspect__" | "__ext__"),
        // (0035) And `Function.prototype`, which does nothing.
        Value::Object(o) => o.borrow().bound().is_some() || matches!(o.borrow().kind(), ObjectKind::Builtin(n) if n.as_ref() == "Function.prototype"),
        _ => false,
    }
}

fn is_collection_method(name: &str, is_set: bool) -> bool {
    match name {
        "has" | "delete" | "clear" | "forEach" | "keys" | "values" | "entries" | "@@iterator" => true,
        // (0025) A Set's set operations.
        "union" | "intersection" | "difference" | "symmetricDifference" | "isSubsetOf" | "isSupersetOf" | "isDisjointFrom" => is_set,
        "add" => is_set,
        "get" | "set" => !is_set,
        _ => false,
    }
}

/// (subnet patch) `new Set(iterable)`, `new Map(entries)`.
fn construct_collection(is_set: bool, source: Option<&Value>) -> Result<Value> {
    let items = match source {
        None | Some(Value::Undefined) | Some(Value::Null) => Vec::new(),
        Some(v) => v
            .iterable_items()
            .ok_or_else(|| not_iterable(v, None))?,
    };
    let made = Value::new_map(is_set);
    if let Value::Map(m) = &made {
        let mut data = m.borrow_mut();
        for item in items {
            if is_set {
                data.insert(item, Value::Undefined);
                continue;
            }
            match &item {
                Value::Array(pair) => {
                    data.insert(pair.get(0).unwrap_or(Value::Undefined), pair.get(1).unwrap_or(Value::Undefined));
                }
                other => {
                    return Err(ZapcodeError::TypeError(format!(
                        "Iterator value {} is not an entry object",
                        other.to_js_string()
                    )))
                }
            }
        }
    }
    Ok(made)
}

/// (subnet patch) Whether `proto` is on `v`'s prototype chain (the same
/// object, or the same built-in prototype).
fn inherits_from(v: &Value, proto: &ObjectRef) -> bool {
    // (0026) A subclass's instance: from its class's prototype on.
    if let Some(p) = subclass::custom_proto(v) {
        return p.same(proto) || inherits_from(&Value::Object(p), proto);
    }
    // (0032) A generator: from its function's `prototype` on.
    if let Value::Generator(g) = v {
        if let Some(Value::Object(p)) = g.proto() {
            return p.same(proto) || inherits_from(&Value::Object(p.clone()), proto);
        }
    }
    let Value::Object(o) = v else {
        return match v {
            Value::Array(_) => matches!(proto.borrow().builtin_proto(), Some("Array.prototype" | "Object.prototype")),
            Value::Map(_) | Value::Function(_) => proto.borrow().builtin_proto() == Some("Object.prototype"),
            _ => false,
        };
    };
    let object_proto = proto.borrow().builtin_proto() == Some("Object.prototype");
    let mut cur = o.proto_of();
    for _ in 0..=MAX_VALUE_DEPTH {
        match cur {
            value::Proto::Object(p) if p.same(proto) => return true,
            value::Proto::Object(p) => cur = p.proto_of(),
            value::Proto::Default => return object_proto,
            value::Proto::Null => return false,
        }
    }
    false
}

/// (subnet patch) `x instanceof Set` (`Map`, `Array`, `Object`).
fn builtin_instanceof(v: &Value, name: &str) -> bool {
    // (0035) A Set or Map given a prototype off its kind's chain (node's
    // `SafeMap`'s) is none of its kind's.
    if let (Value::Map(_), Some(p)) = (v, subclass::custom_proto(v)) {
        let kind = format!("{name}.prototype");
        let mut at = Value::Object(p);
        for _ in 0..crate::sandbox::MAX_VALUE_DEPTH {
            match &at {
                Value::Object(o) if o.borrow().builtin_proto() == Some(kind.as_str()) => break,
                Value::Object(_) => at = builtins::proto_value(&at),
                _ => return false,
            }
        }
    }
    match (name, v) {
        // (0036) node's timers' classes.
        ("Timeout", Value::Object(o)) => matches!(o.borrow().ext(), Some(value::Ext::Timer { kind, .. }) if *kind != timers::Kind::Immediate),
        ("Immediate", Value::Object(o)) => matches!(o.borrow().ext(), Some(value::Ext::Timer { kind, .. }) if *kind == timers::Kind::Immediate),
        ("Set", Value::Map(m)) => m.borrow().is_set && !m.borrow().weak,
        ("Map", Value::Map(m)) => !m.borrow().is_set && !m.borrow().weak,
        ("WeakSet", Value::Map(m)) => m.borrow().is_set && m.borrow().weak,
        ("WeakMap", Value::Map(m)) => !m.borrow().is_set && m.borrow().weak,
        // (0025) The newer kinds.
        (n, Value::Object(o)) if (is_ext_constructor(n) || n == "TypedArray") && o.borrow().ext().is_some() => {
            let b = o.borrow();
            match (n, b.ext()) {
                ("RegExp", Some(value::Ext::RegExp(_))) => true,
                ("WeakRef", Some(value::Ext::WeakRef(_))) => true,
                ("FinalizationRegistry", Some(value::Ext::Registry(_))) => true,
                // (0032) A `SharedArrayBuffer` is no `ArrayBuffer`.
                ("ArrayBuffer", Some(value::Ext::Buffer(_))) => b.symbol(value::SHARED).is_none(),
                ("SharedArrayBuffer", Some(value::Ext::Buffer(_))) => b.symbol(value::SHARED).is_some(),
                ("TypedArray", Some(value::Ext::View { kind, .. })) => kind.as_ref() != "DataView",
                (k, Some(value::Ext::View { kind, .. })) => kind.as_ref() == k,
                ("TextEncoder", Some(value::Ext::Encoder)) => true,
                ("TextDecoder", Some(value::Ext::Decoder { .. })) => true,
                ("URL", Some(value::Ext::Url { .. })) => true,
                ("URLSearchParams", Some(value::Ext::Params { .. })) => true,
                (k, Some(value::Ext::Intl(x))) => k.strip_prefix("Intl.") == Some(x.kind_name()),
                _ => false,
            }
        }
        ("Array", Value::Array(_)) => true,
        // (0027)
        ("Iterator", _) => iterhelp::is_iterator_instance(v),
        // (0027) Wrappers.
        ("String" | "Number" | "Boolean" | "BigInt" | "Symbol", Value::Object(_)) => builtins::unboxed(v).is_some_and(|p| builtins::boxed_kind(&p) == name),
        ("Promise", _) => builtins::is_promise(v),
        ("Function", Value::Function(_) | Value::BuiltinMethod { .. }) => true,
        ("Function", Value::Object(o)) => {
            let o = o.borrow();
            o.class().is_some() || o.bound().is_some() || matches!(o.kind(), ObjectKind::Builtin(n) if value::is_builtin_function(n))
        }
        ("Object", Value::Array(_) | Value::Map(_) | Value::Function(_)) => true,
        // Unless its chain ends without `Object.prototype` (`Object.create(null)`).
        ("Object", Value::Object(_)) => match builtins::builtin_proto("Object.prototype") {
            Value::Object(p) => inherits_from(v, &p),
            _ => false,
        },
        _ => false,
    }
}

/// Main entry point: compile and run TypeScript code.
pub struct ZapcodeRun {
    source: String,
    #[allow(dead_code)]
    inputs: Vec<String>,
    external_functions: Vec<String>,
    limits: ResourceLimits,
    /// (0026) See `with_origin`.
    origin: Option<(String, u32, u32)>,
    /// (0030) See `with_report`.
    report: Option<String>,
}

impl ZapcodeRun {
    pub fn new(
        source: String,
        inputs: Vec<String>,
        external_functions: Vec<String>,
        limits: ResourceLimits,
    ) -> Result<Self> {
        Ok(Self {
            source,
            inputs,
            external_functions,
            limits,
            origin: None,
            report: None,
        })
    }

    /// (0030) A failure is reported as node prints it (an uncaught error's
    /// inspection, a rejection nothing handled as node words it), with the
    /// console so far: the strings of the array global `console` holds
    /// (`ZapcodeError::Uncaught`).
    pub fn with_report(mut self, console: &str) -> Self {
        self.report = Some(console.to_string());
        self
    }

    /// (0026) An error's `stack` calls the source `name`, its lines counted
    /// from `first_line` to `last_line` (the others are a host's: (0028) its
    /// frames there are left out, and a function of the host's running these
    /// lines shows unnamed, as a module's top level).
    pub fn with_origin(mut self, name: &str, first_line: u32, last_line: u32) -> Self {
        self.origin = Some((name.to_string(), first_line.max(1), last_line));
        self
    }

    pub fn run(&self, input_values: Vec<(String, Value)>) -> Result<RunResult> {
        let mut root_span = SpanBuilder::new("zapcode.run");

        // Parse
        let parse_span = SpanBuilder::new("parse");
        let program = match crate::parser::parse(&self.source) {
            Ok(p) => {
                root_span.add_child(parse_span.finish_ok());
                p
            }
            Err(e) => {
                root_span.add_child(parse_span.finish_error(&e.to_string()));
                let _trace = ExecutionTrace {
                    root: root_span.finish(TraceStatus::Error),
                };
                return Err(e);
            }
        };

        // Compile
        let compile_span = SpanBuilder::new("compile");
        let ext_set: HashSet<String> = self.external_functions.iter().cloned().collect();
        let compiled = match crate::compiler::compile_with_externals(&program, ext_set.clone()).map(|mut c| {
            c.origin = self.origin.clone();
            c.report = self.report.clone();
            c
        }) {
            Ok(c) => {
                root_span.add_child(compile_span.finish_ok());
                c
            }
            Err(e) => {
                root_span.add_child(compile_span.finish_error(&e.to_string()));
                let _trace = ExecutionTrace {
                    root: root_span.finish(TraceStatus::Error),
                };
                return Err(e);
            }
        };

        // Execute
        let execute_span = SpanBuilder::new("execute");
        // (subnet patch) Containers the host cannot reach afterwards are
        // emptied when the run stops, so cycles among them are freed.
        let collector = Collector::start();
        let mut vm = Vm::new(compiled, self.limits.clone(), ext_set);

        let host_inputs: Vec<Value> = input_values.iter().map(|(_, v)| v.clone()).collect();
        for (name, mut value) in input_values {
            crate::value::map_strings(&mut value, &inward_text);
            vm.globals.insert(name, value);
        }

        let state = vm.run();
        let state = finish_segment(collector, state, &host_inputs);
        let state = match state {
            Ok(s) => {
                let status = match &s {
                    VmState::Complete(_) => TraceStatus::Ok,
                    VmState::Suspended {
                        function_name,
                        args,
                        ..
                    } => {
                        let mut span = execute_span;
                        span.set_attr("zapcode.suspended_on", function_name);
                        span.set_attr("zapcode.args_count", args.len());
                        root_span.add_child(span.finish(TraceStatus::Ok));
                        let trace = ExecutionTrace {
                            root: root_span.finish_ok(),
                        };
                        return Ok(RunResult {
                            state: s,
                            stdout: vm.stdout,
                            trace,
                        });
                    }
                };
                root_span.add_child(execute_span.finish(status));
                s
            }
            Err(e) => {
                root_span.add_child(execute_span.finish_error(&e.to_string()));
                let _trace = ExecutionTrace {
                    root: root_span.finish(TraceStatus::Error),
                };
                return Err(e);
            }
        };

        let trace = ExecutionTrace {
            root: root_span.finish_ok(),
        };

        Ok(RunResult {
            state,
            stdout: vm.stdout,
            trace,
        })
    }

    /// Start execution. Like `run()`, but returns the raw `VmState` directly
    /// instead of wrapping it in a `RunResult`. This is the primary entry point
    /// for code that needs to handle suspension / snapshot / resume.
    pub fn start(&self, input_values: Vec<(String, Value)>) -> Result<VmState> {
        let result = self.run(input_values)?;
        Ok(result.state)
    }

    pub fn run_simple(&self) -> Result<Value> {
        let result = self.run(Vec::new())?;
        match result.state {
            VmState::Complete(v) => Ok(v),
            VmState::Suspended { function_name, .. } => Err(ZapcodeError::RuntimeError(format!(
                "execution suspended on external function '{}' — use run() instead",
                function_name
            ))),
        }
    }
}

/// (0027) Text from the host as the VM keeps it.
pub(crate) fn inward_text(s: &str) -> Option<String> {
    match crate::utf16::inward(s) {
        std::borrow::Cow::Owned(o) => Some(o),
        std::borrow::Cow::Borrowed(_) => None,
    }
}

/// (subnet patch) Whether `v` is one of the built-in global objects.
pub(crate) fn is_builtin_global(v: &Value) -> bool {
    // (subnet patch) The built-in error classes and global functions too.
    match v {
        Value::Object(o) => o.builtin_identity().is_some(),
        Value::BuiltinMethod { object_name, .. } => object_name.as_ref() == "__global__",
        _ => false,
    }
}

/// (subnet patch) The end of a run (to a result, an error or a suspension):
/// empty the containers it made that the host cannot reach.
pub(crate) fn finish_segment<'a>(
    collector: Collector,
    state: Result<VmState>,
    host_roots: impl IntoIterator<Item = &'a Value>,
) -> Result<VmState> {
    {
        let mut roots: Vec<&Value> = host_roots.into_iter().collect();
        match &state {
            Ok(VmState::Complete(v)) => roots.push(v),
            Ok(VmState::Suspended { args, .. }) => roots.extend(args.iter()),
            Err(ZapcodeError::Thrown(v)) => roots.push(v),
            // (0027) A thrown value an interval's note wraps.
            Err(ZapcodeError::IntervalPending(e)) => {
                if let ZapcodeError::Thrown(v) = &**e {
                    roots.push(v);
                }
            }
            Err(_) => {}
        }
        collector.finish(roots);
    }
    state
}

/// Result of running a Zapcode program.
pub struct RunResult {
    pub state: VmState,
    pub stdout: String,
    /// Execution trace covering parse → compile → execute.
    pub trace: ExecutionTrace,
}

/// Quick helper to evaluate a TypeScript expression.
pub fn eval_ts(source: &str) -> Result<Value> {
    let runner = ZapcodeRun::new(
        source.to_string(),
        Vec::new(),
        Vec::new(),
        ResourceLimits::default(),
    )?;
    runner.run_simple()
}

/// Evaluate TypeScript and return both the value and stdout output.
pub fn eval_ts_with_output(source: &str) -> Result<(Value, String)> {
    let runner = ZapcodeRun::new(
        source.to_string(),
        Vec::new(),
        Vec::new(),
        ResourceLimits::default(),
    )?;
    let result = runner.run(Vec::new())?;
    match result.state {
        VmState::Complete(v) => Ok((v, result.stdout)),
        VmState::Suspended { function_name, .. } => Err(ZapcodeError::RuntimeError(format!(
            "execution suspended on external function '{}'",
            function_name
        ))),
    }
}

/// (subnet patch) A class's constructor, or its nearest ancestor's, and the
/// class it belongs to.
fn own_or_inherited_constructor(class_obj: &ObjectRef) -> (Option<Value>, Option<Value>) {
    let mut cur = class_obj.clone();
    // Bounded, as every walk up a chain is.
    for _ in 0..=crate::sandbox::MAX_VALUE_DEPTH {
        let (ctor, parent) = match cur.borrow().class() {
            Some(c) => (c.constructor.clone(), c.parent.clone()),
            None => return (None, None),
        };
        // (subnet patch) A built-in error class's is the VM's.
        if let c @ (Value::Function(_) | Value::BuiltinMethod { .. }) = ctor {
            return (Some(c), Some(Value::Object(cur)));
        }
        match parent {
            Some(Value::Object(p)) => cur = p,
            // (subnet patch) `class B extends F`, F a function.
            Some(f @ Value::Function(_)) => return (Some(f), None),
            _ => return (None, None),
        }
    }
    (None, None)
}

/// (0034) node's own `length` and `name` of its built-in functions
/// (`js/lengths.txt`, made by `js/lengths.js` in node 22): by owner (a node
/// path, `Map.prototype`) and key (`""` the owner itself, `@@iterator`,
/// `get:size`), the length and the name where it is not the key's (an
/// alias's: `Set.prototype.keys` is `values`).
const LENGTHS: &str = include_str!("js/lengths.txt");

pub(crate) fn node_fn(owner: &str, key: &str) -> Option<(i64, Option<&'static str>)> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    type Table = HashMap<(&'static str, &'static str), (i64, Option<&'static str>)>;
    static TABLE: OnceLock<Table> = OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = HashMap::new();
        for line in LENGTHS.lines() {
            let Some((o, rows)) = line.split_once('|') else { continue };
            for r in rows.split(' ') {
                let Some((k, v)) = r.split_once('=') else { continue };
                let (n, name) = match v.split_once('/') {
                    Some((n, name)) => (n, Some(name)),
                    None => (v, None),
                };
                if let Ok(n) = n.parse() {
                    t.insert((o, k), (n, name));
                }
            }
        }
        t
    });
    t.get(&(owner, key)).copied()
}

/// (0034) A built-in method's kind without the owner it is qualified by
/// (`__ext__@URLSearchParams.prototype` is an `__ext__` method).
pub(crate) fn builtin_base(object: &str) -> &str {
    object.split_once('@').map_or(object, |(b, _)| b)
}

/// (0034) The node path of what has the VM's built-in method of `object`.
fn node_owner(object: &str) -> Option<&str> {
    if let Some((_, owner)) = object.split_once('@') {
        return Some(owner);
    }
    Some(match object {
        "__global__" => "globalThis",
        "__array__" => "Array.prototype",
        "__string__" => "String.prototype",
        "__number__" => "Number",
        "__promise__" => "Promise.prototype",
        "__numproto__" => "Number.prototype",
        "__fn__" => "Function.prototype",
        "__regexp__" => "RegExp.prototype",
        "__iterproto__" => "Iterator.prototype",
        "__string_static__" => "String",
        "__collection__" => "Map.prototype",
        "__setcoll__" => "Set.prototype",
        "__weakmap__" => "WeakMap.prototype",
        "__weakset__" => "WeakSet.prototype",
        "__symbolstatic__" => "Symbol",
        "__symbol__" => "Symbol.prototype",
        "__bigint__" => "BigInt",
        "__bigintproto__" => "BigInt.prototype",
        "__generator__" => "Generator.prototype",
        "__errorstatic__" => "Error",
        o => o,
    })
}

/// (0034) node's `length` of the VM's built-in method `object.method`.
fn node_length(object: &str, method: &str) -> Option<i64> {
    let key = match method {
        "@@inspect" => "@@for:nodejs.util.inspect.custom",
        // (0036) node's timers'.
        "@@dispose" => "@@for:nodejs.dispose",
        m => m,
    };
    node_fn(node_owner(object)?, key).map(|x| x.0)
}

/// (0028) The `length` V8 gives a built-in function (its declared
/// parameters), by where the VM keeps it; (0034) node's own, where its
/// table has it.
fn builtin_length(object: &str, method: &str) -> i64 {
    if let Some(n) = node_length(object, method) {
        return n;
    }
    match builtin_base(object) {
        "__builtinget__" => 0,
        "__builtinset__" | "__globalset__" => 1,
        "__array__" => match method { "at" => 1, "concat" => 1, "copyWithin" => 2, "fill" => 1, "find" => 1, "findIndex" => 1, "findLast" => 1, "findLastIndex" => 1, "lastIndexOf" => 1, "push" => 1, "unshift" => 1, "slice" => 2, "sort" => 1, "splice" => 2, "includes" => 1, "indexOf" => 1, "join" => 1, "forEach" => 1, "filter" => 1, "flatMap" => 1, "map" => 1, "every" => 1, "some" => 1, "reduce" => 1, "reduceRight" => 1, "toSorted" => 1, "toSpliced" => 2, "with" => 2, _ => 0 },
        "__string__" => match method { "anchor" => 1, "at" => 1, "charAt" => 1, "charCodeAt" => 1, "codePointAt" => 1, "concat" => 1, "endsWith" => 1, "fontcolor" => 1, "fontsize" => 1, "includes" => 1, "indexOf" => 1, "lastIndexOf" => 1, "link" => 1, "localeCompare" => 1, "match" => 1, "matchAll" => 1, "padEnd" => 1, "padStart" => 1, "repeat" => 1, "replace" => 2, "replaceAll" => 2, "search" => 1, "slice" => 2, "split" => 2, "substr" => 2, "substring" => 2, "startsWith" => 1, _ => 0 },
        "Math" => match method { "abs" => 1, "acos" => 1, "acosh" => 1, "asin" => 1, "asinh" => 1, "atan" => 1, "atanh" => 1, "atan2" => 2, "ceil" => 1, "cbrt" => 1, "expm1" => 1, "clz32" => 1, "cos" => 1, "cosh" => 1, "exp" => 1, "floor" => 1, "fround" => 1, "hypot" => 2, "imul" => 2, "log" => 1, "log1p" => 1, "log2" => 1, "log10" => 1, "max" => 2, "min" => 2, "pow" => 2, "round" => 1, "sign" => 1, "sin" => 1, "sinh" => 1, "sqrt" => 1, "tan" => 1, "tanh" => 1, "trunc" => 1, _ => 0 },
        "JSON" => match method { "parse" => 2, "stringify" => 3, "rawJSON" => 1, "isRawJSON" => 1, _ => 0 },
        "Object" => match method { "assign" => 2, "getOwnPropertyDescriptor" => 2, "getOwnPropertyDescriptors" => 1, "getOwnPropertyNames" => 1, "getOwnPropertySymbols" => 1, "hasOwn" => 2, "is" => 2, "preventExtensions" => 1, "seal" => 1, "create" => 2, "defineProperties" => 2, "defineProperty" => 3, "freeze" => 1, "getPrototypeOf" => 1, "setPrototypeOf" => 2, "isExtensible" => 1, "isFrozen" => 1, "isSealed" => 1, "keys" => 1, "entries" => 1, "fromEntries" => 1, "values" => 1, "groupBy" => 2, _ => 0 },
        "Array" => match method { "isArray" => 1, "from" => 1, "fromAsync" => 1, _ => 0 },
        "Promise" => match method { "all" => 1, "allSettled" => 1, "any" => 1, "race" => 1, "resolve" => 1, "reject" => 1, _ => 0 },
        "Reflect" => match method { "defineProperty" => 3, "deleteProperty" => 2, "apply" => 3, "construct" => 2, "get" => 2, "getOwnPropertyDescriptor" => 2, "getPrototypeOf" => 1, "has" => 2, "isExtensible" => 1, "ownKeys" => 1, "preventExtensions" => 1, "set" => 3, "setPrototypeOf" => 2, _ => 0 },
        "Number" => match method { "isFinite" => 1, "isInteger" => 1, "isNaN" => 1, "isSafeInteger" => 1, "parseFloat" => 1, "parseInt" => 2, _ => 0 },
        "__number__" => match method { "isFinite" => 1, "isInteger" => 1, "isNaN" => 1, "isSafeInteger" => 1, "parseFloat" => 1, "parseInt" => 2, _ => 0 },
        "__global__" => match method { "Timeout" => 5, "Immediate" => 2, "Object" => 1, "Function" => 1, "Array" => 1, "Number" => 1, "parseFloat" => 1, "parseInt" => 2, "Boolean" => 1, "String" => 1, "Date" => 7, "Promise" => 1, "RegExp" => 2, "Error" => 1, "AggregateError" => 2, "EvalError" => 1, "RangeError" => 1, "ReferenceError" => 1, "SyntaxError" => 1, "TypeError" => 1, "URIError" => 1, "ArrayBuffer" => 1, "Uint8Array" => 3, "Int8Array" => 3, "Uint16Array" => 3, "Int16Array" => 3, "Uint32Array" => 3, "Int32Array" => 3, "Float32Array" => 3, "Float64Array" => 3, "Uint8ClampedArray" => 3, "BigUint64Array" => 3, "BigInt64Array" => 3, "DataView" => 1, "BigInt" => 1, "Proxy" => 2, "FinalizationRegistry" => 1, "WeakRef" => 1, "decodeURI" => 1, "decodeURIComponent" => 1, "encodeURI" => 1, "encodeURIComponent" => 1, "escape" => 1, "unescape" => 1, "eval" => 1, "isFinite" => 1, "isNaN" => 1, "clearImmediate" => 1, "setImmediate" => 1, "URL" => 1, "Event" => 1, "WritableStreamDefaultWriter" => 1, "ReadableStreamDefaultReader" => 1, "ReadableStreamBYOBReader" => 1, "ByteLengthQueuingStrategy" => 1, "CountQueuingStrategy" => 1, "CompressionStream" => 1, "DecompressionStream" => 1, "clearInterval" => 1, "clearTimeout" => 1, "setInterval" => 2, "setTimeout" => 2, "queueMicrotask" => 1, "structuredClone" => 2, "atob" => 1, "btoa" => 1, "BroadcastChannel" => 1, "File" => 2, "PerformanceMark" => 1, "PerformanceObserver" => 1, "fetch" => 1, "FormData" => 1, "Request" => 1, "MessageEvent" => 1, "WebSocket" => 1, "SharedArrayBuffer" => 1, "CustomEvent" => 1, "require" => 1, _ => 0 },
        "__promise__" => match method { "then" => 2, "catch" => 1, "finally" => 1, _ => 0 },
        "__numproto__" => match method { "toExponential" => 1, "toFixed" => 1, "toPrecision" => 1, "toString" => 1, _ => 0 },
        "__fn__" => match method { "apply" => 2, "bind" => 1, "call" => 1, _ => 0 },
        "__regexp__" => match method { "exec" => 1, "compile" => 2, "test" => 1, _ => 0 },
        "__stackset__" => 1,
        "__errorstatic__" => 2,
        // (0036) `Segments.prototype.containing`.
        "__segments__" => i64::from(method == "containing"),
        "__iterproto__" => match method { "reduce" => 1, "forEach" => 1, "some" => 1, "every" => 1, "find" => 1, "map" => 1, "filter" => 1, "take" => 1, "drop" => 1, "flatMap" => 1, _ => 0 },
        "__string_static__" => match method { "fromCharCode" => 1, "fromCodePoint" => 1, "raw" => 1, _ => 0 },
        "Object.prototype" => match method { "__defineGetter__" => 2, "__defineSetter__" => 2, "hasOwnProperty" => 1, "__lookupGetter__" => 1, "__lookupSetter__" => 1, "isPrototypeOf" => 1, "propertyIsEnumerable" => 1, _ => 0 },
        "Date" => match method { "parse" => 1, "UTC" => 7, _ => 0 },
        // (0033) The newer kinds' methods (`ArrayBuffer`'s, `%TypedArray%`'s,
        // `DataView`'s, `URLSearchParams`'s, …), as V8 declares them.
        "__ext__" => match method {
            "slice" | "subarray" | "copyWithin" | "with" | "append" | "register" | "encodeInto" => 2,
            m if m.starts_with("set") && m.len() > 3 => 2,
            "resize" | "grow" | "at" | "every" | "fill" | "filter" | "find" | "findIndex" | "findLast" | "findLastIndex" | "forEach" | "includes" | "indexOf" | "join" | "lastIndexOf" | "map" | "reduce" | "reduceRight" | "set" | "some" | "sort" | "toSorted" | "get" | "getAll" | "has" | "delete" | "unregister" => 1,
            m if m.starts_with("get") && m.len() > 3 => 1,
            _ => 0,
        },
        // (0033)
        "Atomics" => match method { "add" | "and" | "exchange" | "notify" | "or" | "store" | "sub" | "xor" => 3, "compareExchange" | "wait" | "waitAsync" => 4, "isLockFree" => 1, "load" => 2, _ => 0 },
        "Symbol" => match method { "for" => 1, "keyFor" => 1, _ => 0 },
        "BigInt" => match method { "asUintN" => 2, "asIntN" => 2, _ => 0 },
        "Intl" => match method { "getCanonicalLocales" => 1, "supportedValuesOf" => 1, "Locale" => 1, "DisplayNames" => 2, _ => 0 },
        "__collection__" | "__setcoll__" | "__weakmap__" | "__weakset__" => match method { "get" => 1, "set" => 2, "has" => 1, "delete" => 1, "forEach" => 1, "add" => 1, "union" => 1, "intersection" => 1, "difference" => 1, "symmetricDifference" => 1, "isSubsetOf" => 1, "isSupersetOf" => 1, "isDisjointFrom" => 1, _ => 0 },
        _ => 0,
    }
}

/// (0033) The setter of a global made when first used (`__lazyGlobal`):
/// assigning it makes it a data property of that value.
pub(crate) const LAZY_SET: &str = "__lazyset__";

/// (0029) `__format`'s conversions' mark (as a console's method).
const FORMAT_MARK: &str = "\u{1}format";

/// (0029) V8's words for a callback that is no function (`number 1 is
/// not a function`).
pub(crate) fn not_callable(v: &Value) -> String {
    let what = match v {
        Value::Undefined => "undefined".to_string(),
        Value::Null => "object null".to_string(),
        Value::Bool(b) => format!("boolean {b}"),
        Value::Int(_) | Value::Float(_) => format!("number {}", v.to_js_string()),
        Value::String(s) => format!("string \"{}\"", crate::utf16::display(s)),
        Value::Symbol(_) => "symbol".to_string(),
        Value::BigInt(_) => "bigint".to_string(),
        _ => "object".to_string(),
    };
    format!("{what} is not a function")
}

/// (0029) The built-in methods' object a collection's kind has.
fn coll_object(is_set: bool, weak: bool) -> &'static str {
    match (is_set, weak) {
        (false, false) => "__collection__",
        (true, false) => "__setcoll__",
        (false, true) => "__weakmap__",
        (true, true) => "__weakset__",
    }
}

/// (0028) V8's `TypeError` for a built-in method called on a receiver it
/// can't take (`Array.prototype.map.call(null)`), if this is one.
fn receiver_error(object: &str, method: &str, receiver: Option<&Value>) -> Option<String> {
    let nullish = matches!(receiver, None | Some(Value::Null | Value::Undefined));
    let shown = |v: Option<&Value>| match v {
        Some(Value::Array(_)) => "[object Array]".to_string(),
        // (0029) A collection by its class (a subclass's name).
        Some(m @ Value::Map(md)) => {
            let kind = match (md.borrow().is_set, md.borrow().weak) {
                (false, false) => "Map",
                (true, false) => "Set",
                (false, true) => "WeakMap",
                (true, true) => "WeakSet",
            };
            let sub = subclass::custom_proto(m).and_then(|p| match lookup(&p, "constructor") {
                Found::Data(Value::Object(c)) => c.borrow().class().map(|c| c.name.to_string()),
                _ => None,
            });
            format!("#<{}>", sub.unwrap_or_else(|| kind.to_string()))
        }
        Some(Value::Object(o)) => {
            let name = match lookup(o, "constructor") {
                Found::Data(Value::Object(c)) => c.borrow().class().map(|c| c.name.to_string()).or_else(|| builtins::builtin_name(&Value::Object(c.clone())).map(|n| n.to_string())),
                _ => None,
            };
            format!("#<{}>", name.unwrap_or_else(|| "Object".to_string()))
        }
        Some(v) => v.to_js_string(),
        None => "undefined".to_string(),
    };
    Some(match object {
        "__array__" if nullish => {
            if matches!(method, "concat" | "find" | "findIndex" | "findLast" | "findLastIndex" | "indexOf" | "forEach" | "filter" | "map" | "every" | "some" | "reduce" | "reduceRight") {
                format!("Array.prototype.{method} called on null or undefined")
            } else {
                "Cannot convert undefined or null to object".to_string()
            }
        }
        "__string__" if nullish => format!("String.prototype.{method} called on null or undefined"),
        "__collection__" | "__setcoll__" | "__weakmap__" | "__weakset__" if !matches!(receiver, Some(Value::Map(m)) if coll_object(m.borrow().is_set, m.borrow().weak) == object) => {
            // (0029) By the kind the method is of (a Set's `keys` and
            // iterator are its `values`, a Map's iterator its `entries`).
            let kind = match object {
                "__setcoll__" => "Set",
                "__weakmap__" => "WeakMap",
                "__weakset__" => "WeakSet",
                _ => "Map",
            };
            let method = match (kind, method) {
                ("Set", "keys" | "@@iterator") => "values",
                ("Map", "@@iterator") => "entries",
                (_, "size") => return Some(format!("Method get {kind}.prototype.size called on incompatible receiver {}", shown(receiver))),
                (_, m) => m,
            };
            format!("Method {kind}.prototype.{method} called on incompatible receiver {}", shown(receiver))
        }
        _ => return None,
    })
}
