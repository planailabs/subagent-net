use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::compiler::CompiledProgram;
use crate::error::{Result, ZapcodeError};
use crate::sandbox::ResourceLimits;
use crate::value::{Collector, Value};
use crate::vm::{AsyncRequest, CallFrame, Continuation, Idle, Job, Reaction, ReceiverSource, SuspendedTryHandler, TryInfo, Vm, VmState};

/// Internal serializable representation of VM state at a suspension point.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct VmSnapshot {
    /// (0031) Not in a run's snapshot (it shares the run's, `ZapcodeSnapshot::program`).
    #[serde(default)]
    program: Option<CompiledProgram>,
    stack: Vec<Value>,
    frames: Vec<CallFrame>,
    /// User-defined globals only — builtins are re-registered on resume.
    globals: Vec<(String, Value)>,
    try_stack: Vec<TryInfo>,
    continuations: Vec<Continuation>,
    stdout: String,
    limits: ResourceLimits,
    external_functions: Vec<String>,
    /// The pending method receiver, if the run suspended between resolving a
    /// method and calling it — `xs.concat(await f())` does exactly that.
    /// Without it the call resumes with no `this` and quietly misbehaves.
    #[serde(default)]
    last_receiver: Option<Value>,
    #[serde(default)]
    last_receiver_source: Option<ReceiverSource>,
    /// (subnet patch) Receivers of method calls whose arguments are running.
    #[serde(default)]
    receivers: Vec<(Option<Value>, Option<ReceiverSource>)>,
    /// (subnet patch) Generators survive a suspension: the next id, and the
    /// `try` handlers of those that yielded inside one.
    #[serde(default)]
    next_generator_id: u64,
    #[serde(default)]
    generator_try_handlers: Vec<(u64, Vec<SuspendedTryHandler>)>,
    /// (subnet patch) Rejected promises not handled yet, and the next
    /// `Symbol()`'s number (symbols keep their identity).
    #[serde(default)]
    unhandled: Vec<Value>,
    #[serde(default)]
    next_symbol_id: u64,
    /// (0032) See `Vm::top_awaited`.
    #[serde(default)]
    top_awaited: bool,
    /// (subnet patch) The microtask queue, what waits for pending promises
    /// (`async` functions' frames among them), and whether the top level
    /// waits or has ended.
    #[serde(default)]
    jobs: Vec<Job>,
    #[serde(default)]
    reactions: Vec<(Value, Reaction)>,
    #[serde(default)]
    idle: Option<Idle>,
    /// (subnet patch) The `async` generators that are busy, and the
    /// requests queued for them.
    #[serde(default)]
    async_gens: Vec<(u64, Vec<AsyncRequest>)>,
    /// (0025) Tagged templates' strings arrays, by site.
    #[serde(default)]
    templates: Vec<(usize, Value)>,
    /// (0025) `console.group`'s indentation, `console.count`'s counts.
    #[serde(default)]
    console: (usize, Vec<(String, u64)>),
    /// (0026) The timers.
    #[serde(default)]
    timers: crate::vm::timers::Timers,
    /// (0029) The global object (what was defined on it: its properties'
    /// attributes, a host's hidden globals).
    #[serde(default)]
    global_this: Option<Value>,
}

/// A snapshot of VM state at a suspension point.
/// Can be serialized to bytes and resumed later in any process.
#[derive(Debug, Clone)]
pub struct ZapcodeSnapshot {
    data: Vec<u8>,
    /// (0031) The run's program, shared: encoded only when the snapshot is
    /// (`dump`), so a suspension costs what the run's state does, not its
    /// (host's) program's size.
    program: std::sync::Arc<CompiledProgram>,
}

/// (0031) A snapshot as bytes: its state, and its program without the
/// functions every program has.
#[derive(Serialize, Deserialize)]
struct Stored {
    data: Vec<u8>,
    program: Vec<u8>,
}

/// The payload decodes. What it built is freed again, cycles included.
fn decoded_ok(snapshot: &ZapcodeSnapshot) -> Result<()> {
    let collector = Collector::start();
    let r = snapshot.decode_payload().map(drop);
    collector.finish(std::iter::empty());
    r
}

impl ZapcodeSnapshot {
    /// Capture the current VM state as a snapshot.
    pub(crate) fn capture(vm: &Vm) -> Result<Self> {
        // Filter out builtin globals — they'll be re-registered on resume.
        // (subnet patch) Unless the script replaced one with its own.
        let builtin_names: HashSet<&str> = Vm::BUILTIN_GLOBAL_NAMES.iter().copied().collect();
        let user_globals: Vec<(String, Value)> = vm
            .globals
            .iter()
            // (0034) `crypto` with node's `Crypto.prototype` (a host's) is kept.
            .filter(|(k, v)| !(builtin_names.contains(k.as_str()) && crate::vm::is_builtin_global(v)) || matches!(v, Value::Object(o) if o.builtin_identity().as_deref() == Some("crypto") && o.borrow().proto.is_some()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();

        let snapshot = VmSnapshot {
            program: None,
            stack: vm.stack.clone(),
            frames: vm.frames.clone(),
            globals: user_globals,
            try_stack: vm.try_stack.clone(),
            continuations: vm.continuations.clone(),
            stdout: vm.stdout.clone(),
            limits: vm.limits.clone(),
            external_functions: vm.external_functions.iter().cloned().collect(),
            last_receiver: vm.last_receiver.clone(),
            last_receiver_source: vm.last_receiver_source.clone(),
            receivers: vm.receivers.clone(),
            next_generator_id: vm.next_generator_id,
            generator_try_handlers: vm.generator_try_handlers.iter().map(|(k, v)| (*k, v.clone())).collect(),
            unhandled: vm.unhandled.clone(),
            next_symbol_id: vm.next_symbol_id,
            top_awaited: vm.top_awaited,
            jobs: vm.jobs.iter().cloned().collect(),
            reactions: vm.reactions.clone(),
            idle: vm.idle.clone(),
            async_gens: vm.async_gens.iter().map(|(k, q)| (*k, q.iter().cloned().collect())).collect(),
            templates: vm.templates.clone(),
            console: (vm.console_indent, vm.console_counts.clone()),
            timers: vm.timers.clone(),
            global_this: vm.globals.get("globalThis").cloned(),
        };

        // (subnet patch) Arrays and objects are written once each, by id, so
        // two references to one array are still one array after a resume.
        let data = crate::value::encode_graph(&snapshot)
            .map_err(|e| ZapcodeError::SnapshotError(format!("capture failed: {}", e)))?;

        Ok(Self { data, program: vm.program.clone() })
    }

    /// Serialize the snapshot to bytes for storage / transport.
    pub fn dump(&self) -> Result<Vec<u8>> {
        let program = crate::value::encode_graph(&crate::compiler::without_builtin_functions(&self.program))
            .map_err(|e| ZapcodeError::SnapshotError(format!("dump failed: {}", e)))?;
        postcard::to_allocvec(&Stored { data: self.data.clone(), program })
            .map_err(|e| ZapcodeError::SnapshotError(format!("dump failed: {}", e)))
    }

    /// Deserialize a snapshot from bytes.
    ///
    /// The payload is decoded as part of loading, not deferred to `resume`.
    /// postcard is not self-describing, so the outer wrapper alone accepts
    /// almost any byte string — including an empty one — and a caller that got
    /// `Ok` back would reasonably believe it held a resumable snapshot.
    pub fn load(bytes: &[u8]) -> Result<Self> {
        let stored: Stored = postcard::from_bytes(bytes)
            .map_err(|e| ZapcodeError::SnapshotError(format!("load failed: {}", e)))?;
        let collector = Collector::start();
        let program: Result<CompiledProgram> = crate::value::decode_graph(&stored.program).map_err(|e| ZapcodeError::SnapshotError(format!("load failed: {}", e)));
        collector.finish(std::iter::empty());
        let program = crate::compiler::with_builtin_functions(program?)?;
        let snapshot = Self { data: stored.data, program: std::sync::Arc::new(program) };
        decoded_ok(&snapshot)?;
        Ok(snapshot)
    }

    fn decode_payload(&self) -> Result<VmSnapshot> {
        crate::value::decode_graph(&self.data)
            .map_err(|e| ZapcodeError::SnapshotError(format!("load failed: {}", e)))
    }

    /// Resume execution with a return value from the external function.
    /// Returns a `VmState` which may be `Complete` or another `Suspended`.
    pub fn resume(self, return_value: Value) -> Result<VmState> {
        // (subnet patch) Containers the host cannot reach afterwards are
        // emptied when the run stops, so cycles among them are freed.
        let collector = Collector::start();
        let state = self.resume_inner(return_value.clone());
        crate::vm::finish_segment(collector, state, [&return_value])
    }

    fn resume_inner(self, return_value: Value) -> Result<VmState> {
        let vm_snap: VmSnapshot = self.decode_payload()?;

        let user_globals: HashMap<String, Value> = vm_snap.globals.into_iter().collect();
        let ext_set: HashSet<String> = vm_snap.external_functions.into_iter().collect();

        let program = match vm_snap.program {
            Some(p) => std::sync::Arc::new(crate::compiler::with_builtin_functions(p)?),
            None => self.program.clone(),
        };
        let mut vm = Vm::from_snapshot(
            program,
            vm_snap.stack,
            vm_snap.frames,
            user_globals,
            vm_snap.try_stack,
            vm_snap.continuations,
            vm_snap.stdout,
            vm_snap.limits,
            ext_set,
        );
        vm.last_receiver = vm_snap.last_receiver;
        vm.last_receiver_source = vm_snap.last_receiver_source;
        vm.receivers = vm_snap.receivers;
        vm.next_generator_id = vm_snap.next_generator_id;
        vm.generator_try_handlers = vm_snap.generator_try_handlers.into_iter().collect();
        vm.unhandled = vm_snap.unhandled;
        vm.next_symbol_id = vm_snap.next_symbol_id;
        vm.top_awaited = vm_snap.top_awaited;
        vm.jobs = vm_snap.jobs.into_iter().collect();
        vm.reactions = vm_snap.reactions;
        vm.idle = vm_snap.idle;
        vm.async_gens = vm_snap.async_gens.into_iter().map(|(k, q)| (k, q.into_iter().collect())).collect();
        vm.templates = vm_snap.templates;
        (vm.console_indent, vm.console_counts) = vm_snap.console;
        vm.timers = vm_snap.timers;
        if let Some(g) = vm_snap.global_this {
            vm.globals.insert("globalThis".to_string(), g.clone());
            vm.globals.insert("global".to_string(), g);
        }

        // Push the return value onto the stack — this is the result the
        // `CallExternal` instruction was waiting for.
        let mut return_value = return_value;
        crate::value::map_strings(&mut return_value, &crate::vm::inward_text);
        vm.stack.push(return_value);

        vm.resume_execution()
    }
}
