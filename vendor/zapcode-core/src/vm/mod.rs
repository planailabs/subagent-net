use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use indexmap::IndexMap;

use crate::compiler::instruction::{Constant, Instruction, MethodKind, PropTag};
use crate::compiler::{Capture, CompiledProgram};
use crate::error::{Result, ZapcodeError};
use crate::sandbox::{
    ResourceLimits, ResourceTracker, MAX_NATIVE_CALL_DEPTH, MAX_STRING_BYTES, MAX_VALUE_DEPTH,
};
use crate::snapshot::ZapcodeSnapshot;
use crate::trace::{ExecutionTrace, SpanBuilder, TraceStatus};
use crate::value::{self, Accessor, ArrayRef, CellRef, ClassData, Closure, Collector, FunctionId, FunctionRef, GeneratorObject, IterKind, IterState, MapRef, ObjectData, ObjectKind, ObjectRef, SuspendedFrame, Value};

mod builtins;
mod tasks;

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
}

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
    pub(crate) program: CompiledProgram,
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
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct TryInfo {
    pub(crate) catch_ip: usize,
    pub(crate) frame_depth: usize,
    pub(crate) stack_depth: usize,
    /// (subnet patch) Receivers parked when the try began.
    #[serde(default)]
    pub(crate) receivers_depth: usize,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct SuspendedTryHandler {
    catch_ip: usize,
    stack_offset: usize,
}

impl Vm {
    fn new(
        program: CompiledProgram,
        limits: ResourceLimits,
        external_functions: HashSet<String>,
    ) -> Self {
        let mut globals = HashMap::new();

        // Register built-in globals
        builtins::register_globals(&mut globals);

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
            last_receiver_source: None,
            last_load_sources: [None, None],
            next_generator_id: 0,
            native_call_depth: 0,
            generator_try_handlers: HashMap::new(),
            receivers: Vec::new(),
        }
    }

    /// Names of all builtin globals registered by `register_globals`.
    pub(crate) const BUILTIN_GLOBAL_NAMES: &'static [&'static str] =
        &["console", "JSON", "Object", "Array", "Math", "Promise", "Set", "Map", "Symbol", "Error", "TypeError", "ReferenceError", "SyntaxError", "RangeError",
          "parseInt", "parseFloat", "isNaN", "isFinite", "String", "Number", "Boolean"];

    /// Restore a VM from snapshot state and continue execution.
    /// Builtins are re-registered after restoring user globals.
    /// The return_value is pushed onto the stack (result of the external call).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_snapshot(
        program: CompiledProgram,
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
            last_receiver_source: None,
            last_load_sources: [None, None],
            next_generator_id: 0,
            native_call_depth: 0,
            generator_try_handlers: HashMap::new(),
            receivers: Vec::new(),
        }
    }

    /// Resume execution after a snapshot restore. The return value from
    /// the external function should already be pushed onto the stack.
    pub(crate) fn resume_execution(&mut self) -> Result<VmState> {
        self.tracker.start();
        let state = self.execute();
        self.check_escaping(state)
    }

    /// (subnet patch) What the host gets — the result, or a call's arguments —
    /// must be a tree it can walk: no cycles, no deeper than
    /// `MAX_VALUE_DEPTH`, and no bigger than the memory limit once shared
    /// parts are written out (a DAG of 30 levels expands a billion-fold).
    /// Inside the VM sharing and cycles are fine; this is the one place
    /// values leave it.
    fn check_escaping(&self, state: Result<VmState>) -> Result<VmState> {
        let state = state?;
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
            // (subnet patch) What tasks hold.
            let mut held = Vec::new();
            for cont in &self.continuations {
                if let Continuation::Task { task, .. } = cont {
                    task.collect(&mut held);
                }
            }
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
        if err.is_limit() {
            return Ok(false);
        }

        let Some(try_info) = self.take_try_handler(min_frame_depth) else {
            return Ok(false);
        };

        self.continuations.retain(|continuation| continuation.frames().0 < try_info.frame_depth);
        self.receivers.truncate(try_info.receivers_depth);
        while self.frames.len() > try_info.frame_depth {
            self.pop_call_frame();
        }
        self.stack.truncate(try_info.stack_depth);
        // What `catch` binds: the thrown value itself, or (subnet patch) the
        // VM's own error as the built-in error JavaScript would throw (a
        // `TypeError`, a `ReferenceError`, …, with its `message`).
        let caught = match err {
            ZapcodeError::Thrown(v) => v.clone(),
            e => {
                let (name, message) = e.js_error();
                self.tracker.track_allocation(&self.limits)?;
                builtins::make_error(name, &message)
            }
        };
        self.push(caught)?;
        let frame = self
            .frames
            .last_mut()
            .ok_or_else(|| ZapcodeError::RuntimeError("no active call frame".to_string()))?;
        frame.ip = try_info.catch_ip;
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
        let locals = Self::bind_params(&func.params, args, func.local_count);

        // (subnet patch) An arrow's `this` is the one it was made with,
        // whatever it is called on.
        let this_value = if func.is_arrow {
            self.last_receiver_source = None;
            closure.captured.get(func.captures.len()).map(CellRef::get)
        } else {
            this_value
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
        // (subnet patch) Its captured variables, shared, not copied.
        frame.upvalues = closure.captured.clone();
        frame.home = closure.home.clone();
        drop(closure);
        self.frames.push(frame);
        Ok(())
    }

    fn run(&mut self) -> Result<VmState> {
        self.tracker.start();

        // Set up top-level frame
        self.frames.push(CallFrame::new(None, 0, Vec::new(), 0, None));

        let state = self.execute();
        self.check_escaping(state)
    }

    fn execute(&mut self) -> Result<VmState> {
        loop {
            // Resource checks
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
                // End of function/program
                if self.frames.len() <= 1 {
                    // Top-level: return last value on stack or undefined
                    let result = if self.stack.is_empty() {
                        Value::Undefined
                    } else {
                        self.stack.pop().unwrap_or(Value::Undefined)
                    };
                    return Ok(VmState::Complete(result));
                } else {
                    // Return from function
                    let frame = self.pop_call_frame().unwrap();
                    // If this was a constructor, return `this`
                    self.stack.truncate(frame.stack_base);
                    match frame.this_value {
                        Some(this_val) if frame.construct != Construct::No => self.push(this_val)?,
                        _ => self.push(Value::Undefined)?,
                    }
                    // Check if a continuation callback just completed
                    // (subnet patch: what it raises may be caught).
                    if let Err(err) = self.process_continuation() {
                        if !self.try_handle_error(&err, 0)? {
                            return Err(err);
                        }
                    }
                    continue;
                }
            }

            let instr = instructions[frame.ip].clone();
            // After dispatch, check if a continuation callback returned
            // (via Return instruction or ip overflow).
            let result = match self.dispatch(instr) {
                Ok(None) => self.process_continuation().map(|_| None),
                r => r,
            };

            match result {
                Ok(Some(state)) => return Ok(state),
                Ok(None) => {}
                Err(err) => {
                    if !self.try_handle_error(&err, 0)? {
                        return Err(err);
                    }
                }
            }
        }
    }

    /// Process the top continuation if the current frame depth indicates a callback
    /// has returned. Returns `true` if a continuation was processed (caller should
    /// `continue` the execute loop).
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

        // Unwrap internal promise values: async callbacks return
        // {status: "resolved", value: X} or {status: "rejected", ...}.
        // Only unwrap the VM's own promises (subnet patch: marked as such
        // outside their keys) to avoid mangling user objects.
        let callback_result = if let Value::Object(map) = callback_result.clone() {
            if !builtins::is_promise(&callback_result) {
                // Not an internal promise — leave untouched
                callback_result
            } else {
                match map.get("status") {
                    Some(Value::String(s)) if s.as_ref() == "resolved" => {
                        map.get("value").unwrap_or(Value::Undefined)
                    }
                    Some(Value::String(s)) if s.as_ref() == "rejected" => {
                        let reason = map.get("reason").unwrap_or(Value::Undefined);
                        // Clean up the continuation before returning error
                        self.continuations.pop();
                        return Err(ZapcodeError::RuntimeError(format!(
                            "Unhandled promise rejection: {}",
                            reason.to_js_string()
                        )));
                    }
                    _ => callback_result,
                }
            }
        } else {
            callback_result
        };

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
    /// stack once per level: a callback that calls another array method lands
    /// back here one frame deeper. `max_stack_depth` counts VM frames and is
    /// far too coarse to bound that — 512 nested loops overflow a 1 MB thread
    /// stack, and a native overflow is an uncatchable abort — so nesting here
    /// carries its own, much smaller budget.
    fn call_function_internal(&mut self, callee: &Value, args: Vec<Value>) -> Result<Value> {
        self.call_method_internal(callee, None, args)
    }

    /// (subnet patch) As `call_function_internal`, with a `this`: a getter
    /// or setter run where a value is needed at once.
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
                    self.pop_call_frame();
                    self.push(Value::Undefined)?;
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
                // (subnet patch) Array methods' callbacks, getters and
                // setters run as calls of the loop, and may suspend; what
                // still runs here (a promise's `.then`/`.catch`/`.finally`
                // callback) may not.
                Ok(Some(VmState::Suspended { .. })) => {
                    return Err(ZapcodeError::RuntimeError(
                        "cannot suspend inside a promise callback (.then/.catch/.finally): use await".to_string(),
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
        let callback = all_args.first().cloned().unwrap_or(Value::Undefined);
        if self.is_async_callback(&callback) {
            return match method {
                "map" => self.start_continuation_map(callback, arr),
                "forEach" => self.start_continuation_foreach(callback, arr),
                _ => Err(ZapcodeError::RuntimeError(format!(
                    ".{}() does not support async callbacks — use .map() or a for-of loop instead",
                    method
                ))),
            };
        }
        let Some(kind) = tasks::EachKind::of(method) else {
            return Err(ZapcodeError::TypeError(format!("Unknown array callback method: {}", method)));
        };
        if kind == tasks::EachKind::Sort && !matches!(callback, Value::Function(_)) {
            let mut result = arr;
            result.sort_by_key(|a| a.to_js_string());
            return Ok(Some(Value::array(result)));
        }
        if !is_callable(&callback) {
            return Err(ZapcodeError::TypeError(format!("{} is not a function", callback.to_js_string())));
        }
        let mut acc = None;
        let mut start = 0;
        if kind == tasks::EachKind::Reduce {
            match all_args.get(1).cloned() {
                Some(init) => acc = Some(init),
                None if !arr.is_empty() => {
                    acc = Some(arr[0].clone());
                    start = 1;
                }
                None => return Err(ZapcodeError::TypeError("Reduce of empty array with no initial value".to_string())),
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
        };
        self.drive_task(Task::each(each), None)?;
        Ok(None)
    }

    /// Execute .then(), .catch(), or .finally() on a resolved/rejected promise.
    /// Synchronously invokes the callback and returns a new promise wrapping the result.
    fn execute_promise_method(
        &mut self,
        promise: Value,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Option<Value>> {
        let (status, value, reason) = if let Value::Object(ref map) = promise {
            let status = match map.get("status") {
                Some(Value::String(s)) => s.to_string(),
                _ => "pending".to_string(),
            };
            let value = map.get("value").unwrap_or(Value::Undefined);
            let reason = map.get("reason").unwrap_or(Value::Undefined);
            (status, value, reason)
        } else {
            return Ok(None);
        };

        let on_fulfilled = args.first().cloned().unwrap_or(Value::Undefined);
        let on_rejected = args.get(1).cloned().unwrap_or(Value::Undefined);

        match method {
            "then" => {
                if status == "resolved" {
                    if matches!(on_fulfilled, Value::Function(_)) {
                        let result = self.call_function_internal(&on_fulfilled, vec![value])?;
                        Ok(Some(builtins::make_resolved_promise(result)))
                    } else {
                        // No callback — pass through the promise
                        Ok(Some(promise))
                    }
                } else if status == "rejected" {
                    if matches!(on_rejected, Value::Function(_)) {
                        let result = self.call_function_internal(&on_rejected, vec![reason])?;
                        Ok(Some(builtins::make_resolved_promise(result)))
                    } else {
                        // No onRejected — pass through the rejection
                        Ok(Some(promise))
                    }
                } else {
                    Ok(Some(promise))
                }
            }
            "catch" => {
                if status == "rejected" {
                    let handler = args.first().cloned().unwrap_or(Value::Undefined);
                    if matches!(handler, Value::Function(_)) {
                        let result = self.call_function_internal(&handler, vec![reason])?;
                        Ok(Some(builtins::make_resolved_promise(result)))
                    } else {
                        Ok(Some(promise))
                    }
                } else {
                    // Resolved — pass through
                    Ok(Some(promise))
                }
            }
            "finally" => {
                let handler = args.first().cloned().unwrap_or(Value::Undefined);
                if matches!(handler, Value::Function(_)) {
                    // finally callback receives no arguments
                    self.call_function_internal(&handler, vec![])?;
                }
                // finally always passes through the original promise
                Ok(Some(promise))
            }
            _ => Ok(None),
        }
    }

    fn alloc_generator_id(&mut self) -> u64 {
        let id = self.next_generator_id;
        self.next_generator_id += 1;
        id
    }

    /// Resume a generator and run it to its next yield or return.
    ///
    /// This drives a *nested* dispatch loop, so like `call_function_internal`
    /// it recurses on the native stack once per level: a generator body that
    /// calls another generator's `.next()` lands back here one frame deeper.
    /// `max_stack_depth` counts VM frames and is far too coarse to bound that,
    /// so it shares the same small budget as nested array callbacks.
    fn generator_next(&mut self, gen_obj: GeneratorObject, arg: Value) -> Result<Value> {
        self.native_call_depth += 1;
        if self.native_call_depth > MAX_NATIVE_CALL_DEPTH {
            self.native_call_depth -= 1;
            return Err(ZapcodeError::StackOverflow(self.native_call_depth));
        }
        let result = self.generator_next_inner(gen_obj, arg);
        self.native_call_depth -= 1;
        result
    }

    fn generator_next_inner(&mut self, mut gen_obj: GeneratorObject, arg: Value) -> Result<Value> {
        if gen_obj.done {
            return Ok(self.make_iterator_result(Value::Undefined, true));
        }
        let func_idx = gen_obj.func_id.0;
        match gen_obj.suspended.take() {
            None => {
                let func = &self.program.functions[func_idx];
                self.tracker.push_frame();
                self.tracker.check_stack(&self.limits)?;
                // (subnet patch) Its arguments bound as a call's are.
                let locals = Self::bind_params(&func.params, &gen_obj.args, func.local_count);
                let stack_base = self.stack.len();
                let mut frame = CallFrame::new(Some(func_idx), 0, locals, stack_base, gen_obj.this.as_deref().cloned());
                frame.upvalues = gen_obj.captured.clone();
                self.frames.push(frame);
                self.run_generator_until_yield_or_return(gen_obj)
            }
            Some(suspended) => {
                let handler_count = self
                    .generator_try_handlers
                    .get(&gen_obj.id)
                    .map_or(0, Vec::len);
                self.tracker
                    .track_allocations(&self.limits, handler_count)?;
                self.tracker.push_frame();
                self.tracker.check_stack(&self.limits)?;
                let stack_base = self.stack.len();
                for val in &suspended.stack {
                    self.push(val.clone())?;
                }
                self.push(arg)?;
                let mut frame = CallFrame::new(Some(func_idx), suspended.ip, suspended.locals, stack_base, gen_obj.this.as_deref().cloned());
                frame.cells = suspended.cells;
                frame.upvalues = gen_obj.captured.clone();
                self.frames.push(frame);
                let frame_depth = self.frames.len();
                if let Some(handlers) = self.generator_try_handlers.remove(&gen_obj.id) {
                    self.try_stack
                        .extend(handlers.into_iter().map(|handler| TryInfo {
                            catch_ip: handler.catch_ip,
                            frame_depth,
                            stack_depth: stack_base + handler.stack_offset,
                            receivers_depth: self.receivers.len(),
                        }));
                }
                self.run_generator_until_yield_or_return(gen_obj)
            }
        }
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

    fn run_generator_until_yield_or_return(
        &mut self,
        mut gen_obj: GeneratorObject,
    ) -> Result<Value> {
        let target_frame_depth = self.frames.len() - 1;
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
                if self.frames.len() > target_frame_depth + 1 {
                    let frame = self.pop_call_frame().unwrap();
                    self.stack.truncate(frame.stack_base);
                    match frame.this_value {
                        Some(this_val) if frame.construct != Construct::No => self.push(this_val)?,
                        _ => self.push(Value::Undefined)?,
                    }
                    continue;
                }
                let frame = self.pop_call_frame().unwrap();
                self.stack.truncate(frame.stack_base);
                let result = self.finish_generator(gen_obj, Value::Undefined)?;
                return Ok(result);
            }
            let instr = instructions[frame.ip].clone();
            if matches!(instr, Instruction::Yield) {
                let frame_depth = self.frames.len();
                let frame_stack_base = self.current_frame().stack_base;
                let handler_count = self
                    .try_stack
                    .iter()
                    .filter(|try_info| try_info.frame_depth == frame_depth)
                    .count();
                let frame_stack_len = self.stack.len().saturating_sub(frame_stack_base + 1);
                let map_entry_count = usize::from(handler_count > 0);
                self.tracker.track_allocations(
                    &self.limits,
                    handler_count
                        .saturating_add(frame_stack_len)
                        .saturating_add(map_entry_count),
                )?;
                self.current_frame_mut().ip += 1;
                let yielded_value = self.pop()?;
                let frame_depth = self.frames.len();
                let frame_stack_base = self.current_frame().stack_base;
                let try_handlers: Vec<SuspendedTryHandler> = self
                    .try_stack
                    .iter()
                    .filter(|try_info| try_info.frame_depth == frame_depth)
                    .map(|try_info| SuspendedTryHandler {
                        catch_ip: try_info.catch_ip,
                        stack_offset: try_info.stack_depth.saturating_sub(frame_stack_base),
                    })
                    .collect();
                let frame = self.pop_call_frame().unwrap();
                let frame_stack: Vec<Value> = self.stack.drain(frame.stack_base..).collect();
                if try_handlers.is_empty() {
                    self.generator_try_handlers.remove(&gen_obj.id);
                } else {
                    self.generator_try_handlers.insert(gen_obj.id, try_handlers);
                }
                gen_obj.suspended = Some(SuspendedFrame {
                    ip: frame.ip,
                    locals: frame.locals,
                    cells: frame.cells,
                    stack: frame_stack,
                });
                gen_obj.done = false;
                self.store_generator(gen_obj)?;
                return Ok(self.make_iterator_result(yielded_value, false));
            }
            if matches!(instr, Instruction::Return) {
                self.current_frame_mut().ip += 1;
                let return_val = self.pop().unwrap_or(Value::Undefined);
                if self.frames.len() > target_frame_depth + 1 {
                    let frame = self.pop_call_frame().unwrap();
                    self.stack.truncate(frame.stack_base);
                    self.push(return_val)?;
                    // (subnet patch) A task's call may have returned.
                    if let Err(err) = self.continue_above(target_frame_depth) {
                        if !self.try_handle_error(&err, target_frame_depth)? {
                            return Err(err);
                        }
                    }
                    continue;
                }
                let frame = self.pop_call_frame().unwrap();
                self.stack.truncate(frame.stack_base);
                let result = self.finish_generator(gen_obj, return_val)?;
                return Ok(result);
            }
            let result = match self.dispatch(instr) {
                Ok(None) => self.continue_above(target_frame_depth).map(|_| None),
                r => r,
            };
            match result {
                Ok(Some(VmState::Complete(val))) => return Ok(val),
                Ok(Some(VmState::Suspended { .. })) => {
                    return Err(ZapcodeError::RuntimeError(
                        "cannot suspend inside a generator".to_string(),
                    ));
                }
                Ok(None) => {
                    if self.frames.len() == target_frame_depth {
                        let return_val = self.pop().unwrap_or(Value::Undefined);
                        let result = self.finish_generator(gen_obj, return_val)?;
                        return Ok(result);
                    }
                }
                Err(err) => {
                    if !self.try_handle_error(&err, target_frame_depth)? {
                        return Err(err);
                    }
                }
            }
        }
    }

    /// A generator object for a call of the generator function `closure`
    /// (registered, so it is found by its id).
    pub(crate) fn make_generator(&mut self, closure: &FunctionRef, args: Vec<Value>, this: Option<Value>) -> Value {
        let gen_id = self.alloc_generator_id();
        let gen_obj = GeneratorObject {
            id: gen_id,
            func_id: closure.func_id(),
            captured: closure.borrow().captured.clone(),
            args,
            this: this.map(Box::new),
            suspended: None,
            done: false,
        };
        // Store in globals registry so we can look it up by ID later
        self.globals.insert(format!("__gen_{}", gen_id), Value::Generator(gen_obj.clone()));
        Value::Generator(gen_obj)
    }

    /// (subnet patch) What `for … of` steps for an iterator: a generator as
    /// the VM's marker for it, anything else as it is.
    pub(crate) fn loop_iterator(&mut self, it: Value) -> Result<Value> {
        Ok(match it {
            Value::Generator(gen_obj) => Value::array(vec![
                Value::String(Arc::from("__gen__")),
                Value::Int(gen_obj.id as i64),
                Value::Bool(false),
            ]),
            other => other,
        })
    }

    /// (subnet patch) A generator's next value, or `None` once it is done.
    pub(crate) fn generator_step(&mut self, g: &GeneratorObject) -> Result<Option<Value>> {
        let gen_key = format!("__gen_{}", g.id);
        let Some(Value::Generator(g)) = self.globals.remove(&gen_key) else {
            return Ok(None);
        };
        let result = self.generator_next(g, Value::Undefined)?;
        match &result {
            Value::Object(o) if !o.get("done").is_some_and(|d| d.is_truthy()) => Ok(Some(o.get("value").unwrap_or(Value::Undefined))),
            _ => Ok(None),
        }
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
                    None => return Err(ZapcodeError::ReferenceError(name)),
                };
                // Only track receiver source for user-defined globals — builtins
                // (console, Math, JSON, etc.) contain non-serializable BuiltinMethod
                // values that would break snapshot serialization if written back.
                let builtin = Self::BUILTIN_GLOBAL_NAMES.contains(&name.as_str());
                self.push(val)?;
                if !builtin {
                    self.record_load_source(self.stack.len() - 1, ReceiverSource::Global(name));
                }
            }
            Instruction::StoreGlobal(name) => {
                let val = self.pop()?;
                self.globals.insert(name, val);
            }
            Instruction::DeclareLocal(_) => {
                let frame = self.current_frame_mut();
                frame.locals.push(Value::Undefined);
            }

            // Arithmetic
            Instruction::Add => {
                let right = self.pop()?;
                let left = self.pop()?;
                let result = match (&left, &right) {
                    (Value::Int(a), Value::Int(b)) => match a.checked_add(*b) {
                        Some(r) => Value::Int(r),
                        None => Value::Float(*a as f64 + *b as f64),
                    },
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
                        s.push_str(&rhs);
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
                        s.push_str(b);
                        self.tracker.track_allocation(&self.limits)?;
                        Value::String(Arc::from(s.as_str()))
                    }
                    _ => Value::Float(left.to_number() + right.to_number()),
                };
                self.push(result)?;
            }
            Instruction::Sub => {
                let right = self.pop()?;
                let left = self.pop()?;
                let result = match (&left, &right) {
                    (Value::Int(a), Value::Int(b)) => match a.checked_sub(*b) {
                        Some(r) => Value::Int(r),
                        None => Value::Float(*a as f64 - *b as f64),
                    },
                    _ => Value::Float(left.to_number() - right.to_number()),
                };
                self.push(result)?;
            }
            Instruction::Mul => {
                let right = self.pop()?;
                let left = self.pop()?;
                let result = match (&left, &right) {
                    (Value::Int(a), Value::Int(b)) => match a.checked_mul(*b) {
                        Some(r) => Value::Int(r),
                        None => Value::Float(*a as f64 * *b as f64),
                    },
                    _ => Value::Float(left.to_number() * right.to_number()),
                };
                self.push(result)?;
            }
            Instruction::Div => {
                let right = self.pop()?;
                let left = self.pop()?;
                let result = Value::Float(left.to_number() / right.to_number());
                self.push(result)?;
            }
            Instruction::Rem => {
                let right = self.pop()?;
                let left = self.pop()?;
                let result = match (&left, &right) {
                    (Value::Int(a), Value::Int(b)) if *b != 0 => Value::Int(a % b),
                    _ => Value::Float(left.to_number() % right.to_number()),
                };
                self.push(result)?;
            }
            Instruction::Pow => {
                let right = self.pop()?;
                let left = self.pop()?;
                let result = Value::Float(left.to_number().powf(right.to_number()));
                self.push(result)?;
            }
            Instruction::Neg => {
                let val = self.pop()?;
                let result = match val {
                    Value::Int(n) => Value::Int(-n),
                    _ => Value::Float(-val.to_number()),
                };
                self.push(result)?;
            }
            Instruction::BitNot => {
                let val = self.pop()?;
                let n = val.to_number() as i32;
                self.push(Value::Int(!n as i64))?;
            }
            Instruction::BitAnd => {
                let right = self.pop()?;
                let left = self.pop()?;
                let result = (left.to_number() as i32) & (right.to_number() as i32);
                self.push(Value::Int(result as i64))?;
            }
            Instruction::BitOr => {
                let right = self.pop()?;
                let left = self.pop()?;
                let result = (left.to_number() as i32) | (right.to_number() as i32);
                self.push(Value::Int(result as i64))?;
            }
            Instruction::BitXor => {
                let right = self.pop()?;
                let left = self.pop()?;
                let result = (left.to_number() as i32) ^ (right.to_number() as i32);
                self.push(Value::Int(result as i64))?;
            }
            Instruction::Shl => {
                let right = self.pop()?;
                let left = self.pop()?;
                let shift = (right.to_number() as u32) & 0x1f;
                let result = (left.to_number() as i32) << shift;
                self.push(Value::Int(result as i64))?;
            }
            Instruction::Shr => {
                let right = self.pop()?;
                let left = self.pop()?;
                let shift = (right.to_number() as u32) & 0x1f;
                let result = (left.to_number() as i32) >> shift;
                self.push(Value::Int(result as i64))?;
            }
            Instruction::Ushr => {
                let right = self.pop()?;
                let left = self.pop()?;
                let shift = (right.to_number() as u32) & 0x1f;
                let result = (left.to_number() as u32) >> shift;
                self.push(Value::Int(result as i64))?;
            }

            // Comparison
            Instruction::Eq | Instruction::StrictEq => {
                let right = self.pop()?;
                let left = self.pop()?;
                self.push(Value::Bool(left.strict_eq(&right)))?;
            }
            Instruction::Neq | Instruction::StrictNeq => {
                let right = self.pop()?;
                let left = self.pop()?;
                self.push(Value::Bool(!left.strict_eq(&right)))?;
            }
            Instruction::Lt => {
                let right = self.pop()?;
                let left = self.pop()?;
                self.push(Value::Bool(left.to_number() < right.to_number()))?;
            }
            Instruction::Lte => {
                let right = self.pop()?;
                let left = self.pop()?;
                self.push(Value::Bool(left.to_number() <= right.to_number()))?;
            }
            Instruction::Gt => {
                let right = self.pop()?;
                let left = self.pop()?;
                self.push(Value::Bool(left.to_number() > right.to_number()))?;
            }
            Instruction::Gte => {
                let right = self.pop()?;
                let left = self.pop()?;
                self.push(Value::Bool(left.to_number() >= right.to_number()))?;
            }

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
            Instruction::SpreadIter => {
                let v = self.pop()?;
                if matches!(v, Value::Generator(_)) || tasks::script_iterator_fn(&v).is_some() {
                    return self.drive_task(Task::collecting(v, None, tasks::After::Spread), None).map(|_| None);
                }
                self.push_new(Value::Spread(Box::new(v)))?;
            }
            // (subnet patch) An array pattern takes an iterable's items.
            Instruction::ToArray(limit) => {
                let v = self.pop()?;
                let iterate = match &v {
                    Value::Map(_) | Value::Generator(_) => true,
                    Value::Object(o) => o.borrow().is_iterator() || tasks::script_iterator_fn(&v).is_some(),
                    _ => false,
                };
                if iterate {
                    return self.drive_task(Task::collecting(v, limit, tasks::After::Array), None).map(|_| None);
                }
                self.push(v)?;
            }
            Instruction::In => {
                let right = self.pop()?;
                let left = self.pop()?;
                let result = match (&right, &left) {
                    (Value::Object(map), Value::Symbol(sym)) => lookup_symbol(map, sym).is_some(),
                    _ => match &right {
                    Value::Object(map) => {
                        let key = left.to_js_string();
                        // (subnet patch) Own or inherited, data or accessor
                        // (`__proto__` is always there).
                        key == "__proto__" || !matches!(lookup(map, &key), Found::Missing)
                    }
                    Value::Array(arr) => {
                        if let Value::Int(i) = left {
                            (i as usize) < arr.len()
                        } else {
                            false
                        }
                    }
                    Value::Function(f) => f.get(&left.to_js_string()).is_some(),
                    _ => false,
                    },
                };
                self.push(Value::Bool(result))?;
            }
            Instruction::InstanceOf => {
                let right = self.pop()?;
                let left = self.pop()?;
                // (subnet patch) Whether the class's (or function's)
                // prototype is on the instance's prototype chain.
                let class_proto = match &right {
                    Value::Object(c) => c.borrow().class().map(|c| c.prototype.clone()),
                    _ => None,
                };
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
                        Some(name) => builtin_instanceof(&left, &name),
                        None => false,
                    },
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
            Instruction::Return => {
                let return_val = self.pop().unwrap_or(Value::Undefined);

                if self.frames.len() <= 1 {
                    return Ok(Some(VmState::Complete(return_val)));
                }

                let frame = self.pop_call_frame().unwrap();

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
                        result
                    }
                    _ => return_val,
                };

                self.stack.truncate(frame.stack_base);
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
                match builtins::call_global_function(&name, &args) {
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
            Instruction::GetIterator => {
                let val = self.pop()?;
                match val {
                    Value::Array(arr) => {
                        // Push an iterator object: [array, index]. It holds
                        // the array by reference and deepens nothing the
                        // guest can reach, so it is not re-measured.
                        let iter_obj = Value::array(vec![Value::Array(arr), Value::Int(0)]);
                        self.push(iter_obj)?;
                    }
                    Value::String(s) => {
                        let chars: Vec<Value> = s
                            .chars()
                            .map(|c| Value::String(Arc::from(c.to_string().as_str())))
                            .collect();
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
                    Value::Generator(_) => {
                        let iter_obj = self.loop_iterator(val)?;
                        self.push_new(iter_obj)?;
                    }
                    // (subnet patch) A script's iterable: `[Symbol.iterator]()`,
                    // a call of the loop.
                    Value::Object(_) if tasks::script_iterator_fn(&val).is_some() => self.drive_task(Task::iter_get(val), None)?,
                    _ => {
                        return Err(ZapcodeError::TypeError(format!(
                            "{} is not iterable",
                            val.type_name()
                        )));
                    }
                }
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
                // Check for generator iterator (3-element sentinel)
                if let Some(ref items) = iter_items {
                    if items.len() == 3 {
                        if let Value::String(ref s) = items[0] {
                            if s.as_ref() == "__gen__" {
                                let gen_id = match &items[1] {
                                    Value::Int(id) => *id as u64,
                                    _ => {
                                        return Err(ZapcodeError::RuntimeError(
                                            "bad gen iter".into(),
                                        ))
                                    }
                                };
                                let gen_key = format!("__gen_{}", gen_id);
                                let gen_obj = if let Some(Value::Generator(g)) =
                                    self.globals.remove(&gen_key)
                                {
                                    g
                                } else {
                                    self.push(Value::array(vec![
                                        Value::String(Arc::from("__gen__")),
                                        Value::Int(gen_id as i64),
                                        Value::Bool(true),
                                    ]))?;
                                    self.push(Value::Undefined)?;
                                    return Ok(None);
                                };
                                let result = self.generator_next(gen_obj, Value::Undefined)?;
                                if let Value::Object(ref obj) = result {
                                    let done = obj
                                        .get("done")
                                        .is_some_and(|v| matches!(v, Value::Bool(true)));
                                    let value = obj.get("value").unwrap_or(Value::Undefined);
                                    self.push(Value::array(vec![
                                        Value::String(Arc::from("__gen__")),
                                        Value::Int(gen_id as i64),
                                        Value::Bool(done),
                                    ]))?;
                                    self.push(value)?;
                                } else {
                                    self.push(iter)?;
                                    self.push(Value::Undefined)?;
                                }
                                return Ok(None);
                            }
                        }
                    }
                }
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
                // Check for generator iterator first
                if let Some(items) = &iter_items {
                    if items.len() == 3 {
                        if let Value::String(ref s) = items[0] {
                            if s.as_ref() == "__gen__" {
                                let done = matches!(&items[2], Value::Bool(true));
                                if !done {
                                    self.push(value)?;
                                }
                                self.push(Value::Bool(done))?;
                                return Ok(None);
                            }
                        }
                    }
                }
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
                });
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
                let t = self.globals.get(&name).map_or("undefined", Value::type_name);
                self.push(Value::String(Arc::from(t)))?;
            }
            // Typeof
            Instruction::TypeOf => {
                let val = self.pop()?;
                let type_str = val.type_name();
                self.push(Value::String(Arc::from(type_str)))?;
            }

            // Void
            Instruction::Void => {
                self.pop()?;
                self.push(Value::Undefined)?;
            }

            // Update
            Instruction::Increment => {
                let val = self.pop()?;
                let result = match val {
                    Value::Int(n) => Value::Int(n + 1),
                    _ => Value::Float(val.to_number() + 1.0),
                };
                self.push(result)?;
            }
            Instruction::Decrement => {
                let val = self.pop()?;
                let result = match val {
                    Value::Int(n) => Value::Int(n - 1),
                    _ => Value::Float(val.to_number() - 1.0),
                };
                self.push(result)?;
            }

            // Template literals
            Instruction::ConcatStrings(count) => {
                let mut parts = Vec::with_capacity(count);
                for _ in 0..count {
                    parts.push(self.pop()?);
                }
                parts.reverse();
                let rendered: Vec<String> = parts.iter().map(|v| v.to_js_string()).collect();
                // Size the result *before* building it. `s = `${s}${s}`` doubles
                // a string every iteration; without this the join happens first
                // and the limit is only noticed once gigabytes are already
                // resident. `Add` has capped single concatenations all along —
                // template literals were the hole.
                let total: usize = rendered
                    .iter()
                    .map(|s| s.len())
                    .fold(0, usize::saturating_add);
                if total > MAX_STRING_BYTES {
                    return Err(ZapcodeError::AllocationLimitExceeded);
                }
                self.tracker.check_alloc_request(total, &self.limits)?;
                let result: String = rendered.concat();
                self.push_new(Value::String(Arc::from(result.as_str())))?;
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
                self.object_rest(&obj, keys)?;
            }

            // Generators
            Instruction::CreateGenerator(_func_idx) => {
                // Generator creation is handled at Call time via is_generator check.
            }
            Instruction::Yield => {
                // Yield is handled in run_generator_until_yield_or_return.
                // Reaching here means yield outside a generator function.
                return Err(ZapcodeError::RuntimeError(
                    "yield can only be used inside a generator function".to_string(),
                ));
            }

            Instruction::Await => {
                // Check if the value on the stack is a Promise object.
                // If resolved, unwrap its value. If rejected, throw its reason.
                // If it's a regular (non-promise) value, leave it as-is.
                let val = self.pop()?;
                if builtins::is_promise(&val) {
                    if let Value::Object(map) = &val {
                        let status = map.get("status").unwrap_or(Value::Undefined);
                        match status {
                            Value::String(s) if s.as_ref() == "resolved" => {
                                let inner = map.get("value").unwrap_or(Value::Undefined);
                                self.push(inner)?;
                            }
                            Value::String(s) if s.as_ref() == "rejected" => {
                                let reason = map.get("reason").unwrap_or(Value::Undefined);
                                return Err(ZapcodeError::RuntimeError(format!(
                                    "Unhandled promise rejection: {}",
                                    reason.to_js_string()
                                )));
                            }
                            _ => {
                                // Unknown status — pass through
                                self.push(val)?;
                            }
                        }
                    } else {
                        self.push(val)?;
                    }
                } else {
                    // Not a promise — pass through (await on non-promise returns the value)
                    self.push(val)?;
                }
            }

            // Classes
            Instruction::CreateClass {
                name,
                method_kinds,
                static_kinds,
                has_super,
                ..
            } => self.op_create_class(&name, &method_kinds, &static_kinds, has_super)?,

            Instruction::Construct(arg_count) => self.op_construct(arg_count)?,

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

                // (subnet patch) `super(message)` of a built-in error class.
                if let Some(Value::BuiltinMethod { .. }) = super_ctor {
                    if let Value::Object(o) = &this_val {
                        builtins::init_error(o, &args);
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
                // console.* appends to `stdout`, which is live memory
                // (returned to the host): charge the append so audits
                // get scheduled, exactly as for value construction.
                let stdout_before = self.stdout.len();
                let result = match object_name.as_ref() {
                    "__array__" if builtins::is_mutating_array_method(&method_name) => {
                        // (subnet patch) In place: the array is a
                        // reference, so every alias sees the change.
                        if let Some(Value::Array(arr)) = receiver {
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
                    "__array__" => {
                        if let Some(Value::Array(arr)) = &receiver {
                            // Check if this is a callback method first
                            match method_name.as_ref() {
                                // (subnet patch) Iterators over the array itself.
                                "keys" => Some(Value::iterator(Value::Array(arr.clone()), IterKind::Keys)),
                                "values" | "@@iterator" => Some(Value::iterator(Value::Array(arr.clone()), IterKind::Values)),
                                "entries" => Some(Value::iterator(Value::Array(arr.clone()), IterKind::Entries)),
                                "map" | "filter" | "forEach" | "find" | "findIndex"
                                | "every" | "some" | "reduce" | "sort" | "flatMap" => {
                                    match self.execute_array_callback_method(
                                        arr.to_vec(),
                                        Some(arr.clone()),
                                        &method_name,
                                        args,
                                    )? {
                                        // (subnet patch) `sort` sorts the
                                        // array itself and returns it.
                                        Some(Value::Array(sorted)) if method_name.as_ref() == "sort" => {
                                            let old = arr.replace(sorted.take());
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
                                    &Value::array(arr.to_vec()),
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
                        Some(v @ Value::String(_)) => Some(Value::iterator(Value::array(v.iterable_items().unwrap_or_default()), IterKind::Values)),
                        _ => None,
                    },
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
                            match method_name.as_ref() {
                                // (subnet patch) A generator is its own iterator.
                                "@@iterator" => {
                                    self.push(Value::Generator(gen_obj))?;
                                    return Ok(None);
                                }
                                "next" => {
                                    let arg =
                                        args.into_iter().next().unwrap_or(Value::Undefined);
                                    // Get the latest generator state from registry.
                                    // If the key is missing, the generator has finished
                                    // and was cleaned up — return done immediately.
                                    let gen_key = format!("__gen_{}", gen_obj.id);
                                    if let Some(Value::Generator(g)) =
                                        self.globals.remove(&gen_key)
                                    {
                                        let result = self.generator_next(g, arg)?;
                                        Some(result)
                                    } else {
                                        Some(
                                            self.make_iterator_result(
                                                Value::Undefined,
                                                true,
                                            ),
                                        )
                                    }
                                }
                                "return" => {
                                    let val =
                                        args.into_iter().next().unwrap_or(Value::Undefined);
                                    let gen_key = format!("__gen_{}", gen_obj.id);
                                    if let Some(Value::Generator(g)) =
                                        self.globals.remove(&gen_key)
                                    {
                                        let result = self.finish_generator(g, val)?;
                                        Some(result)
                                    } else {
                                        Some(self.make_iterator_result(val, true))
                                    }
                                }
                                _ => None,
                            }
                        } else {
                            None
                        }
                    }
                    // (subnet patch) Set and Map methods.
                    "__collection__" => match receiver {
                        Some(Value::Map(m)) => match self.call_collection_method(m, &method_name, args)? {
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
                    // (subnet patch) `Array.from` of a script's iterable or a
                    // generator iterates it (each `next()` a call of the loop).
                    "Array" if method_name.as_ref() == "from" && args.first().is_some_and(|v| matches!(v, Value::Generator(_)) || tasks::script_iterator_fn(v).is_some()) => {
                        let mut args = args.into_iter();
                        let source = args.next().unwrap_or(Value::Undefined);
                        let f = args.next().filter(is_callable);
                        self.drive_task(Task::collecting(source, None, tasks::After::ArrayFrom(f)), None)?;
                        return Ok(None);
                    }
                    // (subnet patch) `Array.from(xs, f)` maps.
                    "Array" if method_name.as_ref() == "from" && matches!(args.get(1), Some(Value::Function(_))) => {
                        match self.array_from_mapped(args)? {
                            Some(v) => Some(v),
                            None => return Ok(None),
                        }
                    }
                    "__promise__" => {
                        if let Some(promise) = receiver {
                            self.execute_promise_method(promise, &method_name, args)?
                        } else {
                            None
                        }
                    }
                    // (subnet patch) What lists an object's own
                    // properties runs their getters.
                    // (subnet patch) As tasks: their getters (and
                    // setters) are calls of the loop.
                    "JSON" if method_name.as_ref() == "stringify" => {
                        self.json_stringify(args)?;
                        return Ok(None);
                    }
                    "Object" if matches!(method_name.as_ref(), "values" | "entries" | "assign") => {
                        self.object_listing(&method_name, args)?;
                        return Ok(None);
                    }
                    // (subnet patch) An iterator is its own iterable.
                    "__iterator__" if method_name.as_ref() == "@@iterator" => match receiver {
                        Some(it) => {
                            self.push(it)?;
                            return Ok(None);
                        }
                        None => None,
                    },
                    // (subnet patch) `Object.prototype`'s methods, and an error's `toString`.
                    "Object.prototype" => builtins::object_proto_method(receiver.as_ref(), &method_name, &args),
                    "Error.prototype" => Some(Value::String(Arc::from(match &receiver {
                        Some(Value::Object(o)) => o.error_text(),
                        _ => "Error".to_string(),
                    }.as_str()))),
                    // (subnet patch) The built-in global functions as values.
                    "__global__" => builtins::call_global_function(&method_name, &args),
                    "__number__" => builtins::call_number_static(&method_name, &args),
                    // (subnet patch) `f.call(this, ...args)`, `f.apply(this, args)`.
                    "__fn__" => {
                        let Some(target) = receiver else {
                            return Err(ZapcodeError::TypeError(format!("Function.prototype.{method_name} called on undefined")));
                        };
                        let mut args = args.into_iter();
                        let this = args.next().unwrap_or(Value::Undefined);
                        let rest: Vec<Value> = match method_name.as_ref() {
                            "apply" => match args.next() {
                                Some(Value::Array(a)) => a.to_vec(),
                                None | Some(Value::Undefined | Value::Null) => Vec::new(),
                                Some(other) => other.iterable_items().ok_or_else(|| ZapcodeError::TypeError("CreateListFromArrayLike called on non-object".to_string()))?,
                            },
                            _ => args.collect(),
                        };
                        self.last_receiver = (!matches!(this, Value::Undefined)).then_some(this);
                        self.last_receiver_source = None;
                        return self.call_value(target, rest);
                    }
                    // (subnet patch) An iterator's `next()`.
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
                let appended = self.stdout.len().saturating_sub(stdout_before);
                if appended > 0 && self.tracker.charge_bytes(appended, &self.limits) {
                    self.audit_memory()?;
                }
                match result {
                    Some(val) => self.push_new(val)?,
                    None => {
                        return Err(ZapcodeError::TypeError(format!(
                            "{}.{} is not a function",
                            object_name, method_name
                        )));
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
                self.tracker.track_allocation(&self.limits)?;
                self.push_new(Value::Object(o))?;
            }
            // (subnet patch) A class is called with `new` only.
            Value::Object(c) if c.borrow().class().is_some() => {
                let name = c.borrow().class().map(|c| c.name.clone()).unwrap_or_default();
                return Err(ZapcodeError::TypeError(format!("Class constructor {name} cannot be invoked without 'new'")));
            }
            _ => {
                return Err(ZapcodeError::TypeError(format!(
                    "{} is not a function",
                    callee.to_js_string()
                )));
            }
        }
        Ok(None)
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
        let obj_slot = self.stack.len();
        let inherited_source = self.take_load_source(obj_slot);
        let got = match (&obj, &index) {
            (Value::Array(arr), Value::Int(i)) if *i >= 0 => Got::Value(arr.get(*i as usize).unwrap_or(Value::Undefined)),
            (Value::Array(arr), Value::Float(f)) if *f >= 0.0 => Got::Value(arr.get(*f as usize).unwrap_or(Value::Undefined)),
            (Value::String(s), Value::Int(i)) => Got::Value(
                s.chars()
                    .nth(*i as usize)
                    .map(|c| Value::String(Arc::from(c.to_string().as_str())))
                    .unwrap_or(Value::Undefined),
            ),
            (Value::Null | Value::Undefined, _) => Got::Value(Value::Undefined),
            // (subnet patch) A symbol key (`o[Symbol.iterator]`).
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

    /// (subnet patch) Run a getter on `this` as a call: its result is left
    /// on the stack, as the property's value would be (and it may suspend).
    fn call_getter(&mut self, getter: Value, this: Value) -> Result<()> {
        self.last_receiver = None;
        self.last_receiver_source = None;
        match getter {
            Value::Function(f) => self.push_call_frame(&f, &[], Some(this)),
            _ => self.push(Value::Undefined),
        }
    }

    /// (subnet patch) A property's value at once, a getter run nested.
    fn read_property(&mut self, obj: &Value, name: &str) -> Result<Value> {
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
        match lookup(obj, &key) {
            Found::Accessor(a) => {
                return match a.set {
                    Some(setter) => Ok(Some(Pending::new(setter, Value::Object(obj.clone()), vec![value]))),
                    None => Err(ZapcodeError::TypeError(format!(
                        "Cannot set property {key} of an object which has only a getter"
                    ))),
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

    #[inline(never)]
    fn op_set_property(&mut self, name: &str) -> Result<()> {
        // Stack: [value_to_store, object] with object on top
        // (compile_store pushes object after the value)
        let obj_val = self.pop()?;
        let value = self.pop()?;
        match obj_val {
            // (subnet patch) A class's `prototype` is not writable
            // (and `C.prototype.m = …` stores it back: a no-op).
            Value::Object(obj) if name == "prototype" && obj.borrow().class().is_some() => {
                drop(value);
                self.push(Value::Object(obj))
            }
            Value::Object(obj) => {
                // Push the object back so compile_store can store it
                // (the same reference: a no-op for the parent).
                let then = Value::Object(obj.clone());
                self.assign_then(&obj, Arc::from(name), value, then)
            }
            // Functions are objects: own properties (incl. `prototype`).
            // (subnet patch) A function is a reference: in place.
            Value::Function(f) => {
                self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
                let old = f.insert(Arc::from(name), value);
                drop(old);
                self.push(Value::Function(f))
            }
            _ => Err(ZapcodeError::TypeError(format!(
                "cannot set property '{}' on {}",
                name,
                obj_val.type_name()
            ))),
        }
    }

    #[inline(never)]
    fn op_set_index(&mut self) -> Result<()> {
        let index = self.pop()?;
        let obj = self.pop()?;
        let value = self.pop()?;
        match &obj {
            Value::Array(arr) => {
                // (subnet patch) In place: only the new value is admitted.
                self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
                let idx = match &index {
                    Value::Int(i) if *i >= 0 => *i as usize,
                    Value::Float(f) if *f >= 0.0 && *f == (*f as usize as f64) => *f as usize,
                    _ => {
                        // Negative or non-numeric index: treat as no-op (like JS)
                        return self.push(obj);
                    }
                };
                let mut items = arr.borrow_mut();
                // Cap maximum sparse array growth to prevent memory exhaustion
                if idx > items.len() + 1024 {
                    return Err(ZapcodeError::RuntimeError(format!(
                        "array index {} too far beyond length {}",
                        idx,
                        items.len()
                    )));
                }
                while items.len() <= idx {
                    items.push(Value::Undefined);
                }
                let old = std::mem::replace(&mut items[idx], value);
                drop(items);
                drop(old);
            }
            // (subnet patch) A symbol key: kept apart from the string keys.
            Value::Object(map) if matches!(index, Value::Symbol(_)) => {
                let Value::Symbol(sym) = &index else { unreachable!() };
                if frozen(map) {
                    return Err(frozen_error(map, &index.to_js_string()));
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
            Value::Function(f) => {
                self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
                let old = f.insert(Arc::from(index.to_js_string().as_str()), value);
                drop(old);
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
            Found::Accessor(_) => Err(ZapcodeError::TypeError(format!("Cannot set property {key} of an object which has only a getter"))),
            _ => match this {
                Value::Object(o) => {
                    self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
                    let old = o.insert(key, value);
                    drop(old);
                    Ok(())
                }
                Value::Function(f) => {
                    self.admit_inserted(std::slice::from_ref(&value), "set", 0)?;
                    let old = f.insert(key, value);
                    drop(old);
                    Ok(())
                }
                other => Err(ZapcodeError::TypeError(format!("cannot set property '{key}' on {}", other.type_name()))),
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
    fn function_prototype(&mut self, f: &FunctionRef) -> Result<Value> {
        if let Some(p @ Value::Object(_)) = f.get("prototype") {
            return Ok(p);
        }
        self.tracker.track_allocation(&self.limits)?;
        let proto = Value::object(IndexMap::new());
        if f.get("prototype").is_none() {
            f.insert(Arc::from("prototype"), proto.clone());
        }
        Ok(proto)
    }

    /// (subnet patch) A class: its methods, getters and setters on its
    /// prototype (which inherits from the parent's), its statics on the
    /// class (which inherits from the parent class), none of them
    /// enumerable; each method knows where it lives, for `super`.
    #[inline(never)]
    fn op_create_class(&mut self, name: &str, method_kinds: &[MethodKind], static_kinds: &[MethodKind], has_super: bool) -> Result<()> {
        // Stack layout (top to bottom):
        // constructor closure (or undefined)
        // n_methods * (closure, method_name_string) pairs
        // n_statics * (closure, method_name_string) pairs
        // [optional super class if has_super]
        let constructor = self.pop()?;
        let mut methods = Vec::with_capacity(method_kinds.len());
        for _ in 0..method_kinds.len() {
            let f = self.pop()?;
            let n = self.pop()?;
            methods.push((n, f));
        }
        methods.reverse();
        let mut statics = Vec::with_capacity(static_kinds.len());
        for _ in 0..static_kinds.len() {
            let f = self.pop()?;
            let n = self.pop()?;
            statics.push((n, f));
        }
        statics.reverse();
        let super_class = if has_super { Some(self.pop()?) } else { None };

        let parent_proto = match &super_class {
            None => None,
            Some(Value::Object(sc)) if sc.borrow().class().is_some() => sc.borrow().class().map(|c| c.prototype.clone()),
            Some(Value::Function(f)) => Some(self.function_prototype(f)?),
            Some(other) => {
                return Err(ZapcodeError::TypeError(format!(
                    "Class extends value {} is not a constructor",
                    other.to_js_string()
                )))
            }
        };
        let prototype = ObjectRef::new(ObjectData::new(IndexMap::new(), parent_proto));
        let class_obj = ObjectRef::new(ObjectData::with_kind(
            IndexMap::new(),
            ObjectKind::Class(Box::new(ClassData {
                name: Arc::from(name),
                constructor: constructor.clone(),
                prototype: Value::Object(prototype.clone()),
                parent: super_class.clone(),
            })),
        ));
        // The class inherits the parent's statics.
        if let Some(sc @ Value::Object(_)) = &super_class {
            class_obj.borrow_mut().proto = Some(sc.clone());
        }
        if let Value::Function(c) = &constructor {
            c.borrow_mut().home = Some(Value::Object(prototype.clone()));
        }
        for ((n, f), kind) in methods.into_iter().zip(method_kinds) {
            define_member(&prototype, n, f, *kind);
        }
        for ((n, f), kind) in statics.into_iter().zip(static_kinds) {
            define_member(&class_obj, n, f, *kind);
        }
        self.tracker.track_allocation(&self.limits)?;
        self.push_new(Value::Object(class_obj))
    }

    #[inline(never)]
    fn op_construct(&mut self, arg_count: usize) -> Result<()> {
        let args = self.pop_args(arg_count)?;
        let callee = self.pop()?;
        let class_proto = match &callee {
            Value::Object(c) => c.borrow().class().map(|c| c.prototype.clone()),
            _ => None,
        };
        match &callee {
            Value::Object(class_obj) if class_proto.is_some() => {
                // (subnet patch) A new instance: its own fields
                // only, its methods found through its prototype.
                let instance_val = Value::Object(ObjectRef::new(ObjectData::new(IndexMap::new(), class_proto)));

                // Call the constructor with `this` bound to the instance.
                // (subnet patch) A class without one runs its nearest
                // ancestor's, as an implicit constructor would.
                match own_or_inherited_constructor(class_obj) {
                    // (subnet patch) A built-in error class (or one extending
                    // it without a constructor of its own).
                    (Some(Value::BuiltinMethod { .. }), _) => {
                        if let Value::Object(o) = &instance_val {
                            builtins::init_error(o, &args);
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
            Value::Function(closure) if self.program.functions[closure.func_id().0].is_arrow => Err(ZapcodeError::TypeError(format!(
                "{} is not a constructor",
                self.program.functions[closure.func_id().0].name.as_deref().unwrap_or("an arrow function")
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
                callee.to_js_string()
            ))),
        }
    }

    /// (subnet patch) `JSON.stringify(v)`: own enumerable properties, their
    /// getters run (as calls of the loop: a task).
    #[inline(never)]
    fn json_stringify(&mut self, args: Vec<Value>) -> Result<()> {
        let val = args.into_iter().next().unwrap_or(Value::Undefined);
        let cap = MAX_STRING_BYTES.min(self.limits.memory_limit_bytes);
        self.drive_task(Task::json(val, cap), None)
    }

    /// (subnet patch) `Object.values`, `Object.entries`, `Object.assign`:
    /// own enumerable properties, getters run (and setters, assigning), as a
    /// task.
    #[inline(never)]
    fn object_listing(&mut self, method: &str, args: Vec<Value>) -> Result<()> {
        let task = match method {
            "assign" => {
                let mut args = args.into_iter();
                // Into the target itself, which is returned.
                let target = match args.next() {
                    Some(Value::Object(map)) => map,
                    _ => ObjectRef::from(IndexMap::new()),
                };
                Task::assign(target, args.collect())
            }
            _ => match args.first() {
                Some(Value::Object(map)) => Task::list(map.clone(), Vec::new(), if method == "values" { tasks::Listed::Values } else { tasks::Listed::Entries }),
                _ => return self.push_new(Value::array(Vec::new())),
            },
        };
        self.drive_task(task, None)
    }

    /// (subnet patch) `{ a, ...rest } = v`: v's own enumerable properties
    /// but `keys` (their getters run; not those of `keys`).
    #[inline(never)]
    fn object_rest(&mut self, v: &Value, keys: Vec<String>) -> Result<()> {
        let mut out = IndexMap::new();
        match v {
            Value::Object(o) => return self.drive_task(Task::list(o.clone(), keys, tasks::Listed::Rest), None),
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
                    return Err(ZapcodeError::TypeError(format!("{} is not a function", callback.to_js_string())));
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
                };
                self.drive_task(Task::each(each), None)?;
                Collected::Started
            }
            "@@iterator" => Collected::New(Value::iterator(Value::Map(m), if is_set { IterKind::Values } else { IterKind::Entries })),
            // (subnet patch) Iterators, live.
            "keys" => Collected::New(Value::iterator(Value::Map(m), IterKind::Keys)),
            "values" => Collected::New(Value::iterator(Value::Map(m), IterKind::Values)),
            "entries" => Collected::New(Value::iterator(Value::Map(m), IterKind::Entries)),
            _ => Collected::Unknown,
        })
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
            Some(Value::Array(a)) => a.take(),
            _ => Vec::new(),
        };
        self.execute_array_callback_method(items, None, "map", vec![args[1].clone()])
    }

    /// A property of `obj`: its value, or (subnet patch) the getter to run
    /// for it (on `obj`).
    fn get_property(&mut self, obj: &Value, name: &str) -> Result<Got> {
        // Property access on null/undefined throws TypeError (like JS)
        if matches!(obj, Value::Null | Value::Undefined) {
            return Err(ZapcodeError::TypeError(format!(
                "Cannot read properties of {} (reading '{}')",
                obj.to_js_string(),
                name
            )));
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
                        _ => {}
                    }
                }
                // (subnet patch) An iterator's `next`.
                if name == "next" && map.borrow().is_iterator() {
                    return Ok(Got::Value(Value::BuiltinMethod {
                        object_name: Arc::from("__iterator__"),
                        method_name: Arc::from(name),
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
                    if name == "prototype" && matches!(global_name.as_ref(), "Object" | "Array") {
                        return Ok(Got::Value(builtins::builtin_proto(&format!("{global_name}.prototype"))));
                    }
                    // A built-in prototype has what `lookup` found.
                    if global_name.ends_with(".prototype") {
                        return Ok(Got::Value(Value::Undefined));
                    }
                    if global_name.as_ref() == "Symbol" {
                        return Ok(Got::Value(Value::Undefined));
                    }
                }
                // A built-in global object: a built-in method handle.
                // (subnet patch) Known by the object's own mark, not by the
                // name last loaded: a script's own `console` is its own.
                if let Some(global_name) = builtins::builtin_name(obj) {
                    return Ok(Got::Value(Value::BuiltinMethod {
                        object_name: global_name,
                        method_name: Arc::from(name),
                    }));
                }
                Value::Undefined
            }
            Value::Array(arr) => match name {
                "length" => Value::Int(arr.len() as i64),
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
                "length" => Value::Int(s.chars().count() as i64),
                _ if is_string_method(name) => Value::BuiltinMethod {
                    object_name: Arc::from("__string__"),
                    method_name: Arc::from(name),
                },
                _ => match name.parse::<usize>() {
                    Ok(i) => s
                        .chars()
                        .nth(i)
                        .map(|c| Value::String(Arc::from(c.to_string().as_str())))
                        .unwrap_or(Value::Undefined),
                    Err(_) => inherited(name),
                },
            },
            // (subnet patch) Set and Map.
            Value::Map(m) => match name {
                "size" => Value::Int(m.borrow().len() as i64),
                _ if is_collection_method(name, m.borrow().is_set) => Value::BuiltinMethod {
                    object_name: Arc::from("__collection__"),
                    method_name: Arc::from(name),
                },
                _ => inherited(name),
            },
            Value::Generator(_) => match name {
                "next" | "return" | "throw" => Value::BuiltinMethod {
                    object_name: Arc::from("__generator__"),
                    method_name: Arc::from(name),
                },
                _ => inherited(name),
            },
            // (subnet patch) `f.call`, `f.apply` of a built-in method;
            // `Number`'s statics.
            Value::BuiltinMethod { object_name, method_name } => match name {
                "call" | "apply" => builtin_method("__fn__", name),
                _ if object_name.as_ref() == "__global__" && method_name.as_ref() == "Number" => builtins::number_static(name),
                _ => Value::Undefined,
            },
            Value::Symbol(s) if name == "description" => Value::String(s.clone()),
            Value::Function(closure) => {
                if let Some(val) = closure.get(name) {
                    return Ok(Got::Value(val));
                }
                let func = &self.program.functions[closure.func_id().0];
                match name {
                    // (subnet patch) `f.call(this, …)`, `f.apply(this, args)`.
                    "call" | "apply" => builtin_method("__fn__", name),
                    // (subnet patch) `prototype` is made the first time it
                    // is read, and kept: the same object every time. An
                    // arrow has none.
                    "prototype" if func.is_arrow => Value::Undefined,
                    "prototype" => self.function_prototype(closure)?,
                    "name" => Value::String(Arc::from(func.name.clone().unwrap_or_default().as_str())),
                    "length" => Value::Int(func.params.len() as i64),
                    _ => inherited(name),
                }
            }
            _ => Value::Undefined,
        };
        Ok(Got::Value(value))
    }
}

/// (subnet patch) What JavaScript throws for a binding used in its temporal
/// dead zone: a `ReferenceError` (as an object with its `name` and
/// `message`, so `catch` reads it as it would one).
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
/// its chain (the built-in prototypes' by name).
fn lookup_symbol(obj: &ObjectRef, sym: &str) -> Option<Value> {
    let mut cur = obj.clone();
    for _ in 0..=MAX_VALUE_DEPTH {
        let next = {
            let data = cur.borrow();
            if let Some(v) = data.symbol(sym) {
                return Some(v.clone());
            }
            if let Some(v) = data.builtin_proto().and_then(|p| intrinsic_symbol(p, sym)) {
                return Some(v);
            }
            if data.is_iterator() && sym == builtins::ITERATOR {
                return Some(builtin_method("__iterator__", "@@iterator"));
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

fn builtin_method(object: &str, method: &str) -> Value {
    Value::BuiltinMethod { object_name: Arc::from(object), method_name: Arc::from(method) }
}

/// (subnet patch) What the built-in prototype `proto` has as `key`.
fn intrinsic(proto: &str, key: &str) -> Option<Value> {
    match proto {
        "Object.prototype" if matches!(key, "hasOwnProperty" | "isPrototypeOf" | "propertyIsEnumerable" | "toString" | "toLocaleString" | "valueOf") => {
            Some(builtin_method("Object.prototype", key))
        }
        "Array.prototype" if is_array_method(key) => Some(builtin_method("__array__", key)),
        "Error.prototype" if key == "toString" => Some(builtin_method("Error.prototype", key)),
        _ => None,
    }
}

/// (subnet patch) What the built-in prototype `proto` has keyed by `sym`.
fn intrinsic_symbol(proto: &str, sym: &str) -> Option<Value> {
    match proto {
        "Array.prototype" if sym == builtins::ITERATOR => Some(builtin_method("__array__", "@@iterator")),
        _ => None,
    }
}

/// (subnet patch) `v[sym]`.
fn symbol_property(v: &Value, sym: &str) -> Value {
    let iterator = sym == builtins::ITERATOR;
    match v {
        Value::Object(o) => lookup_symbol(o, sym).unwrap_or(Value::Undefined),
        Value::Array(_) if iterator => builtin_method("__array__", "@@iterator"),
        Value::Map(_) if iterator => builtin_method("__collection__", "@@iterator"),
        Value::String(_) if iterator => builtin_method("__string__", "@@iterator"),
        Value::Generator(_) if iterator => builtin_method("__generator__", "@@iterator"),
        _ => Value::Undefined,
    }
}

/// (subnet patch) A class member on `target` (a class's prototype, or the
/// class itself for a static): not enumerable, and knowing its home.
fn define_member(target: &ObjectRef, name: Value, f: Value, kind: MethodKind) {
    // A symbol-keyed method (`[Symbol.iterator]() {}`, `*[Symbol.iterator]() {}`).
    if let Value::Symbol(sym) = &name {
        if let Value::Function(c) = &f {
            c.borrow_mut().home = Some(Value::Object(target.clone()));
        }
        target.borrow_mut().set_symbol(sym.clone(), f);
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
            | "at"
            | "entries"
            | "keys"
            | "values"
            | "toString"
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

/// (subnet patch) What an array method takes as its callback.
fn is_callable(v: &Value) -> bool {
    match v {
        Value::Function(_) => true,
        Value::BuiltinMethod { object_name, .. } => object_name.as_ref() == "__global__",
        _ => false,
    }
}

fn is_collection_method(name: &str, is_set: bool) -> bool {
    match name {
        "has" | "delete" | "clear" | "forEach" | "keys" | "values" | "entries" | "@@iterator" => true,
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
            .ok_or_else(|| ZapcodeError::TypeError(format!("{} is not iterable", v.to_js_string())))?,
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
    match (name, v) {
        ("Set", Value::Map(m)) => m.borrow().is_set,
        ("Map", Value::Map(m)) => !m.borrow().is_set,
        ("Array", Value::Array(_)) => true,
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
        })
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
        let compiled = match crate::compiler::compile_with_externals(&program, ext_set.clone()) {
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
        for (name, value) in input_values {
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
