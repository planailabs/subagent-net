pub mod instruction;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::error::{Result, ZapcodeError};
use crate::parser::ir::*;
use crate::sandbox::MAX_SYNTAX_DEPTH;
use instruction::*;

/// Compiled program ready for VM execution.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CompiledProgram {
    pub instructions: Vec<Instruction>,
    pub functions: Vec<CompiledFunction>,
    pub local_names: Vec<String>,
    /// (0025) Its source (`String(f)` is a slice of it).
    #[serde(default)]
    pub source: std::sync::Arc<str>,
    /// (0026) The top level's `var` and function names: `globalThis`'s
    /// properties (its `let`/`const`/classes are not).
    #[serde(default)]
    pub var_names: Vec<String>,
    /// (0026) Its top-level `let`, `const` and class names (globals, but
    /// not `globalThis`'s properties).
    #[serde(default)]
    pub lexical_names: Vec<String>,
    /// (0026) Where its top level's calls are (see `CompiledFunction`).
    #[serde(default)]
    pub positions: Vec<(u32, u32)>,
    /// (0026) What an error's `stack` calls the source, and the lines the
    /// script proper is on, first and last (the others are the host's).
    #[serde(default)]
    pub origin: Option<(String, u32, u32)>,
    /// (0030) `ZapcodeRun::with_report`: the global holding the console's
    /// lines, which a failure reports with node's account of it.
    #[serde(default)]
    pub report: Option<String>,
    /// (0032) The host's modules loaded into it (`__loadModule`), by name:
    /// their wrappers' indices.
    #[serde(default)]
    pub host_modules: Vec<(String, usize)>,
    /// (0032) The source's parts that are files of their own (a host
    /// module's, `node:path`): from, to (offsets), and the file's name; an
    /// error's `stack` gives their lines from their start.
    #[serde(default)]
    pub files: Vec<(u32, u32, String)>,
    /// (0032) Its top level's own bindings and their slots: a host
    /// module's code sees them as a function written there would.
    #[serde(default)]
    pub top_slots: Vec<(String, usize)>,
    /// (0036) `Program::script_span`: its own code, which the host's names
    /// (`__…`) of its top level are none of (see `Vm::host_private`).
    #[serde(default)]
    pub script_span: Option<(u32, u32)>,
    /// (0036) The host's names (`Vm::host_private`), found when first asked.
    #[serde(skip)]
    pub host_names: std::sync::OnceLock<HashSet<String>>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CompiledFunction {
    pub name: Option<String>,
    pub params: Vec<ParamPattern>,
    pub instructions: Vec<Instruction>,
    pub local_count: usize,
    pub local_names: Vec<String>,
    pub is_async: bool,
    pub is_generator: bool,
    /// (subnet patch) Where each variable a closure of this function
    /// captures comes from, by the index `LoadUpvalue`/`StoreUpvalue` use.
    #[serde(default)]
    pub captures: Vec<Capture>,
    /// (subnet patch) An arrow function: its `this` is the one where it was
    /// made, kept in a cell after its captures, not its caller's receiver.
    #[serde(default)]
    pub is_arrow: bool,
    /// (subnet patch) The names of the variables it captures, by index (for
    /// the temporal dead zone's errors).
    #[serde(default)]
    pub capture_names: Vec<String>,
    /// (0024) A method, getter or setter: no constructor (as arrows,
    /// `async` functions and generators are not).
    #[serde(default)]
    pub is_method: bool,
    /// (0025) Where it is in the program's source (`(0, 0)`: built in).
    #[serde(default)]
    pub span: (u32, u32),
    /// (0025) Its `arguments` is a local after its parameters.
    #[serde(default)]
    pub uses_arguments: bool,
    /// (0026) Where its calls are: (instruction, source offset), by instruction.
    #[serde(default)]
    pub positions: Vec<(u32, u32)>,
    /// (0028) See `FunctionDef::computed_prefix`.
    #[serde(default)]
    pub computed_prefix: Option<String>,
    /// (0030) See `FunctionDef::guessed_name`.
    #[serde(default)]
    pub guessed_name: Option<String>,
}

/// (subnet patch) Where a captured variable is found when a closure is made:
/// a local of the function making it, or one of that function's own captures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Capture {
    Local(usize),
    Upvalue(usize),
}

struct Compiler {
    /// (0032) Compiling a host's module: its free names are the global
    /// object's (see `Instruction::LoadGlobalObject`).
    host_globals: bool,
    instructions: Vec<Instruction>,
    locals: Vec<String>,
    local_indices: HashMap<String, usize>,
    /// (subnet patch) One table for the whole program, shared by the
    /// compilers of nested function bodies: a method compiled inside a
    /// function gets an index that's valid for the program.
    functions: Rc<RefCell<Vec<CompiledFunction>>>,
    /// (subnet patch) The parser's functions, by index: each is compiled
    /// where it is made, inside the compiler of the function around it.
    defs: Rc<Vec<FunctionDef>>,
    /// (subnet patch) The compiler of the function this one's is inside
    /// (none for the program): where names that aren't local are looked up.
    parent: Option<Box<Compiler>>,
    /// (subnet patch) The variables this function captures, and their names.
    captures: Vec<Capture>,
    capture_names: HashMap<String, usize>,
    /// (subnet patch) The blocks open around the code being compiled,
    /// innermost last: the `let`/`const`/class names each declares, and
    /// their slots. A function's (or the program's) own top level is
    /// `local_indices`.
    scopes: Vec<HashMap<String, usize>>,
    /// (subnet patch) The `const` names of each of `scopes` (and of the
    /// function's own top level): assigning them is a `TypeError`.
    scope_consts: Vec<HashSet<String>>,
    top_consts: HashSet<String>,
    /// (subnet patch) The function compiled is an `async` generator: its
    /// `yield`, `yield*`'s steps and `return` await.
    async_gen: bool,
    loop_stack: Vec<LoopInfo>,
    /// (subnet patch) What leaving the code being compiled early (`return`,
    /// `break`, `continue`) has to do on the way out, innermost last: end a
    /// `try` handler, run a `finally` block, close a `for … of` iterator.
    exits: Vec<Exit>,
    /// (subnet patch) The labels of the statement about to be compiled
    /// (`a: b: for …`), which the loop (or `switch`) takes as its own.
    pending_labels: Vec<String>,
    external_functions: HashSet<String>,
    /// (0023) The source of the pattern about to be compiled, for the
    /// messages of its `TypeError`s (taken by its outermost array or object
    /// pattern: nested ones have none).
    pattern_src: Option<PatSrc>,
    /// (0024) The jumps of the `?.`s of the optional chain being compiled
    /// (to its end, where the nullish value becomes `undefined`).
    chain_skips: Option<Vec<usize>>,
    /// (0024) A derived class's constructor (or an arrow in it) whose class
    /// has instance fields: `super(…)` defines them after it returns.
    field_init: bool,
    /// Recursion depth of `compile_statement` / `compile_expr`. The IR reaching
    /// the compiler is already depth-bounded by the parser, but this is the
    /// backstop that holds if IR is ever built by another route.
    depth: usize,
    /// (0026) The program's top-level `var` and function names.
    var_names: Vec<String>,
    /// (0026) Where its calls are: (instruction, source offset).
    positions: Vec<(u32, u32)>,
    /// (0036) The program's own code (`Program::script_span`), and whether
    /// the code being compiled is in it: there the host's names (`__…`)
    /// of the program's top level are none of its (see `script_hides`).
    script_span: Option<(u32, u32)>,
    in_script: bool,
}

/// (0023) What a pattern's `TypeError`s say of the value destructured.
#[derive(Default)]
struct PatSrc {
    /// When it is not iterable (none: V8's message naming the value).
    not_iterable: Option<String>,
    /// The source as written, when it is `null` or `undefined`.
    text: Option<String>,
    /// (0024) The source as written for an array pattern that is a
    /// property's (without a default) of the outermost object pattern
    /// (without a rest): V8 names that in its messages.
    nested: Option<String>,
}

/// (0024) The message of an array pattern nested in the outermost object
/// pattern of `src` (see `PatSrc::nested`): when it is not iterable, and
/// (after a NUL) when it is `null` or `undefined`.
fn nested_not_iterable(src: &str) -> String {
    format!("{src} is not iterable (cannot read property Symbol(Symbol.iterator))\0Cannot destructure property 'Symbol(Symbol.iterator)' of '{src}' as it is {{}}.")
}

/// (0025) The hidden binding holding the brand of the class whose body
/// has the private name `key`.
fn brand_name(key: &str) -> Option<String> {
    let site = key.split(crate::value::PRIVATE_MARK).nth(1)?;
    Some(format!("%brand{site}"))
}

/// (0036) Where a statement is in the source.
fn statement_span(s: &Statement) -> Option<Span> {
    match s {
        Statement::VariableDecl { span, .. } | Statement::Expression { span, .. } | Statement::Return { span, .. } | Statement::If { span, .. } | Statement::While { span, .. } | Statement::ForOf { span, .. } | Statement::For { span, .. } | Statement::Block { span, .. } | Statement::Throw { span, .. } | Statement::TryCatch { span, .. } | Statement::Break { span, .. } | Statement::Continue { span, .. } | Statement::Labeled { span, .. } | Statement::FunctionDecl { span, .. } | Statement::Switch { span, .. } | Statement::DoWhile { span, .. } | Statement::ClassDecl { span, .. } => Some(*span),
    }
}

/// Global functions dispatched via `Instruction::CallBuiltin`. Kept in sync with
/// `builtins::call_global_function`.
fn is_global_builtin_fn(name: &str) -> bool {
    matches!(
        name,
        "parseInt" | "parseFloat" | "isNaN" | "isFinite" | "String" | "Number" | "Boolean" | "encodeURIComponent" | "encodeURI" | "decodeURIComponent" | "decodeURI"
    )
}

struct LoopInfo {
    break_patches: Vec<usize>,
    continue_patches: Vec<usize>,
    // A `switch` participates in `break` targeting (break exits the switch) but
    // NOT `continue` — a `continue` inside a switch targets the enclosing loop.
    is_switch: bool,
    /// (subnet patch) A labelled statement that is no loop (`l: { … }`):
    /// only `break l` leaves it.
    is_block: bool,
    /// (subnet patch) Its labels: `break l`/`continue l` go to it.
    labels: Vec<String>,
    /// (subnet patch) How many `exits` are open outside the loop (`break`
    /// runs those above), and outside its body (`continue` runs those).
    break_exits: usize,
    continue_exits: usize,
}

impl LoopInfo {
    fn new(labels: Vec<String>, break_exits: usize, continue_exits: usize) -> Self {
        LoopInfo { break_patches: Vec::new(), continue_patches: Vec::new(), is_switch: false, is_block: false, labels, break_exits, continue_exits }
    }
}

/// (subnet patch) Something an early exit passes on its way out.
#[derive(Clone)]
enum Exit {
    /// A `try` handler, ended (`EndTry`).
    Handler,
    /// A `finally` block, run.
    Finally(Vec<Statement>),
    /// A `for … of` loop's iterator (in this local), closed: its
    /// `return()` called.
    Iter(usize),
    /// (subnet patch) A `for await` loop's: its `return()` awaited.
    AsyncIter(usize),
    /// A value the statement keeps on the stack (a `switch`'s discriminant,
    /// a `for … of` loop's iterator), popped: a `break` or `continue` to a
    /// statement outside leaves nothing behind. (`return` drops the frame's
    /// stack anyway, its value on top.)
    Pop,
}

impl Compiler {
    fn new(external_functions: HashSet<String>) -> Self {
        Self {
            script_span: None,
            in_script: false,
            host_globals: false,
            instructions: Vec::new(),
            locals: Vec::new(),
            local_indices: HashMap::new(),
            functions: Rc::new(RefCell::new(Vec::new())),
            defs: Rc::new(Vec::new()),
            parent: None,
            captures: Vec::new(),
            capture_names: HashMap::new(),
            scopes: Vec::new(),
            scope_consts: Vec::new(),
            top_consts: HashSet::new(),
            async_gen: false,
            loop_stack: Vec::new(),
            exits: Vec::new(),
            pending_labels: Vec::new(),
            external_functions,
            pattern_src: None,
            chain_skips: None,
            field_init: false,
            depth: 0,
            var_names: Vec::new(),
            positions: Vec::new(),
        }
    }

    fn emit(&mut self, instr: Instruction) -> usize {
        let idx = self.instructions.len();
        self.instructions.push(instr);
        idx
    }

    fn current_offset(&self) -> usize {
        self.instructions.len()
    }

    fn patch_jump(&mut self, instr_idx: usize, target: usize) {
        match &mut self.instructions[instr_idx] {
            Instruction::Jump(t)
            | Instruction::JumpIfFalse(t)
            | Instruction::JumpIfTrue(t)
            | Instruction::JumpIfNullish(t) => {
                *t = target;
            }
            Instruction::DelegateResult(t) => {
                *t = target;
            }
            Instruction::SetupTry(catch_target, _) | Instruction::SetupFinally(catch_target) => {
                *catch_target = target;
            }
            _ => {}
        }
    }

    /// The slot `name` is stored to by a declaration of it: the binding in
    /// scope (a block's, declared when the block opened), or a new one of
    /// the function.
    fn declare_local(&mut self, name: &str) -> usize {
        if let Some(idx) = self.resolve_local(name) {
            return idx;
        }
        let idx = self.locals.len();
        self.locals.push(name.to_string());
        self.local_indices.insert(name.to_string(), idx);
        idx
    }

    fn resolve_local(&self, name: &str) -> Option<usize> {
        for scope in self.scopes.iter().rev() {
            if let Some(&idx) = scope.get(name) {
                return Some(idx);
            }
        }
        self.local_indices.get(name).copied()
    }

    /// (subnet patch) Open a block's scope: its `let`/`const`/class names
    /// get slots of their own (shadowing any outer binding of the name),
    /// new bindings each time the block is entered, so closures made in
    /// one pass keep theirs. Returns the slots.
    fn open_scope(&mut self, names: Vec<String>) -> Vec<usize> {
        self.open_scope_with(names, HashSet::new())
    }

    /// (subnet patch) As `open_scope`, `consts` among the names `const`.
    fn open_scope_with(&mut self, names: Vec<String>, consts: HashSet<String>) -> Vec<usize> {
        let mut scope = HashMap::new();
        let mut slots = Vec::new();
        for n in names {
            if scope.contains_key(&n) {
                continue;
            }
            let idx = self.locals.len();
            self.locals.push(n.clone());
            scope.insert(n, idx);
            slots.push(idx);
        }
        self.scopes.push(scope);
        self.scope_consts.push(consts);
        // (subnet patch) Uninitialized until their declarations run.
        for &slot in &slots {
            self.emit(Instruction::Uninit(slot));
        }
        slots
    }

    /// (subnet patch) A declaration's store of the value on top into `name`.
    fn emit_init(&mut self, name: &str) {
        let idx = self.declare_local(name);
        self.emit(Instruction::InitLocal(idx));
    }

    /// (subnet patch) A body's own `let`/`const`/class bindings start
    /// uninitialized (before its functions are made, which capture them).
    fn uninit_lexicals(&mut self, body: &[Statement]) {
        let mut names = Vec::new();
        for s in body {
            lexical_names(s, &mut names);
        }
        for n in names {
            if let Some(slot) = self.resolve_local(&n) {
                self.emit(Instruction::Uninit(slot));
            }
        }
    }

    fn close_scope(&mut self) {
        self.scopes.pop();
        self.scope_consts.pop();
    }

    /// (subnet patch) Whether `name`, where it is used, is a `const` (or a
    /// class's or a named function expression's own name, which are too):
    /// the binding it resolves to, here or in a function around.
    fn is_const(&self, name: &str) -> bool {
        for (i, scope) in self.scopes.iter().enumerate().rev() {
            if scope.contains_key(name) {
                return self.scope_consts.get(i).is_some_and(|c| c.contains(name));
            }
        }
        if self.local_indices.contains_key(name) {
            return self.top_consts.contains(name);
        }
        self.parent.as_deref().is_some_and(|p| p.is_const(name))
    }

    /// (subnet patch) `f` compiled with a binding of its own for `name` (a
    /// class's, a named function expression's): what `f` leaves on top
    /// initializes it, so the functions made in `f` see that, and can't
    /// assign it.
    /// (0025) A class's private names are its evaluation's: its body is
    /// compiled with a hidden `const` holding a fresh brand (made where the
    /// class is evaluated), which each private name's key is made with.
    fn with_brand(&mut self, members: &[ClassMember], f: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let key = members.iter().find_map(|m| match &m.kind {
            ClassMemberKind::Method(cm) => cm.private.clone(),
            ClassMemberKind::Field { key: ClassKey::Private(k), .. } => Some(k.clone()),
            _ => None,
        });
        let Some(name) = key.as_deref().and_then(brand_name) else {
            return f(self);
        };
        let slots = self.open_scope_with(vec![name.clone()], HashSet::from([name]));
        self.emit(Instruction::NewBrand);
        self.emit(Instruction::InitLocal(slots[0]));
        let r = f(self);
        self.close_scope();
        r
    }

    /// (0025) A private name's key for this evaluation of its class.
    fn emit_private(&mut self, key: &str) {
        match brand_name(key) {
            Some(b) if self.binds(&b) => {
                self.emit_load(&b);
                self.emit(Instruction::PrivateKey(key.to_string()));
            }
            _ => {
                self.emit(Instruction::PushSymbol(key.to_string()));
            }
        }
    }

    fn with_own_name(&mut self, name: Option<&str>, f: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        self.with_own_name_then(name, f, |_| Ok(()))
    }

    /// (0024) As `with_own_name`, then `then` compiled with the binding
    /// initialized (a class's static fields and blocks, which may use it).
    fn with_own_name_then(&mut self, name: Option<&str>, f: impl FnOnce(&mut Self) -> Result<()>, then: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        let Some(name) = name else {
            f(self)?;
            return then(self);
        };
        let slots = self.open_scope_with(vec![name.to_string()], HashSet::from([name.to_string()]));
        let mut r = f(self);
        if r.is_ok() {
            self.emit(Instruction::Dup);
            self.emit(Instruction::InitLocal(slots[0]));
            r = then(self);
        }
        self.close_scope();
        r
    }

    /// (subnet patch) Open a block for `stmts`: its scope, and its function
    /// declarations made (hoisted to the top of the block). As in strict-mode
    /// JavaScript, a function declared in a block is the block's: after it,
    /// its name is undefined or means an outer binding again.
    fn open_block(&mut self, stmts: &[&Statement]) -> Result<()> {
        let mut names = Vec::new();
        let mut consts = Vec::new();
        for s in stmts {
            lexical_names(s, &mut names);
            const_names(s, &mut consts);
            if let Statement::FunctionDecl { func_index, .. } = s {
                if let Some(name) = self.defs.get(*func_index).and_then(|f| f.name.clone()) {
                    names.push(name);
                }
            }
        }
        self.open_scope_with(names, consts.into_iter().collect());
        for s in stmts {
            if let Statement::FunctionDecl { func_index, .. } = s {
                self.compile_function_decl(*func_index)?;
            }
        }
        Ok(())
    }

    /// (subnet patch) A block: its own scope, its statements.
    fn compile_block(&mut self, stmts: &[Statement]) -> Result<()> {
        let refs: Vec<&Statement> = stmts.iter().collect();
        self.open_block(&refs)?;
        for s in stmts {
            if !matches!(s, Statement::FunctionDecl { .. }) {
                self.compile_statement(s)?;
            }
        }
        self.close_scope();
        Ok(())
    }

    /// (subnet patch) A variable of a function around this one: the index
    /// of this function's capture of it (made on first use, in every
    /// function in between too).
    fn resolve_upvalue(&mut self, name: &str) -> Option<usize> {
        if let Some(&i) = self.capture_names.get(name) {
            return Some(i);
        }
        let parent = self.parent.as_deref_mut()?;
        let capture = match parent.resolve_local(name) {
            Some(slot) => Capture::Local(slot),
            None => Capture::Upvalue(parent.resolve_upvalue(name)?),
        };
        let i = self.captures.len();
        self.captures.push(capture);
        self.capture_names.insert(name.to_string(), i);
        Some(i)
    }

    /// (subnet patch) Whether the script binds `name` itself (here or in a
    /// function around): then it means that, not a global or a built-in.
    fn binds(&mut self, name: &str) -> bool {
        self.resolve_local(name).is_some() || self.resolve_upvalue(name).is_some()
    }

    /// (0036) Whether `name`, in the program's own code, is the host's: a
    /// `__…` name the code doesn't bind itself (here, in a function around
    /// or in its module's scope), which the program's top level (the
    /// host's prelude) may bind. It is then the global object's property
    /// as the script sees it (`LoadGlobalObject`): none of the host's, so
    /// node's `ReferenceError` (or what the script put there itself).
    fn script_hides(&self, name: &str) -> bool {
        if !self.in_script || self.script_span.is_none() || !name.starts_with("__") {
            return false;
        }
        let mut c = self;
        loop {
            if c.scopes.iter().any(|s| s.contains_key(name)) {
                return false;
            }
            match c.parent.as_deref() {
                // The program's top level: the prelude's.
                None => return true,
                Some(p) => {
                    if c.local_indices.contains_key(name) {
                        return false;
                    }
                    c = p;
                }
            }
        }
    }

    /// (0036) Whether a statement at `span` is the program's own code.
    fn script_at(&self, start: u32) -> bool {
        self.script_span.is_some_and(|(a, b)| start >= a && start < b)
    }

    fn emit_load(&mut self, name: &str) {
        // (0036) A name the parser wrote for the host: the host's.
        if let Some(n) = name.strip_prefix(crate::parser::HOST_NAME) {
            let was = std::mem::replace(&mut self.in_script, false);
            self.emit_load(n);
            self.in_script = was;
            return;
        }
        if self.script_hides(name) {
            self.emit(Instruction::LoadGlobalObject(name.to_string()));
            return;
        }
        if let Some(idx) = self.resolve_local(name) {
            self.emit(Instruction::LoadLocal(idx));
        } else if let Some(i) = self.resolve_upvalue(name) {
            self.emit(Instruction::LoadUpvalue(i));
        } else if self.host_globals && !name.starts_with("__") {
            // (0036) A host module's `__…` names are the host's own globals.
            self.emit(Instruction::LoadGlobalObject(name.to_string()));
        } else {
            self.emit(Instruction::LoadGlobal(name.to_string()));
        }
    }

    fn emit_store(&mut self, name: &str) {
        // (0036) The global object's, as the script sees it.
        if self.script_hides(name) {
            self.emit(Instruction::StoreGlobalObject(name.to_string()));
            return;
        }
        // (subnet patch) A `const`: a `TypeError` when the assignment runs
        // (after a read of it, so its temporal dead zone comes first).
        if self.is_const(name) {
            self.emit(Instruction::Pop);
            self.emit_load(name);
            self.emit(Instruction::Pop);
            self.emit(Instruction::ConstAssign);
            return;
        }
        if let Some(idx) = self.resolve_local(name) {
            self.emit(Instruction::StoreLocal(idx));
        } else if let Some(i) = self.resolve_upvalue(name) {
            self.emit(Instruction::StoreUpvalue(i));
        } else {
            self.emit(Instruction::StoreGlobal(name.to_string()));
        }
    }

    /// (subnet patch) Declare every name the statements declare (not inside
    /// functions they make) before compiling them, as JavaScript hoists
    /// them: a function made earlier can then capture a variable declared
    /// later, and refer to a function declared after it.
    fn predeclare(&mut self, stmts: &[Statement]) {
        let mut names = Vec::new();
        let mut consts = Vec::new();
        for s in stmts {
            function_scope_names(s, &self.defs, true, &mut names);
            const_names(s, &mut consts);
        }
        for n in names {
            self.declare_local(&n);
        }
        self.top_consts.extend(consts);
    }

    fn emit_fresh(&mut self, slots: &[usize]) {
        for &slot in slots {
            self.emit(Instruction::FreshLocal(slot));
        }
    }

    /// (subnet patch) The function declarations among a body's statements,
    /// made before its other statements run (hoisted, as in JavaScript).
    fn hoist_functions(&mut self, body: &[Statement]) -> Result<()> {
        for s in body {
            if let Statement::FunctionDecl { func_index, .. } = s {
                self.compile_function_decl(*func_index)?;
            }
        }
        Ok(())
    }

    /// (subnet patch) Compile the parser's function `func_index` here, where
    /// it is made, and make it.
    fn compile_closure(&mut self, func_index: usize) -> Result<()> {
        let defs = Rc::clone(&self.defs);
        let def = defs
            .get(func_index)
            .ok_or_else(|| ZapcodeError::CompileError(format!("no function {func_index}")))?;
        let compiled = self.compile_function_def(def)?;
        self.functions.borrow_mut()[func_index] = compiled;
        self.emit(Instruction::CreateClosure(func_index));
        Ok(())
    }

    fn compile_function_decl(&mut self, func_index: usize) -> Result<()> {
        self.compile_closure(func_index)?;
        match self.defs.get(func_index).and_then(|f| f.name.clone()) {
            Some(name) => self.emit_init(&name),
            None => {
                self.emit(Instruction::Pop);
            }
        }
        Ok(())
    }

    /// A call's arguments. (0022) A spread one that is not iterable is a
    /// `TypeError` as JavaScript words it.
    fn compile_args(&mut self, args: &[Expr]) -> Result<()> {
        self.compile_args_of(args, None)
    }

    /// (0024) As `compile_args`, for a call of `callee`: V8 names it when a
    /// spread's iterator has a `next` that is no function.
    fn compile_args_of(&mut self, args: &[Expr], callee: Option<&Expr>) -> Result<()> {
        for arg in args {
            match arg {
                Expr::Spread(inner) => {
                    self.compile_expr(inner)?;
                    let mut msg = "Spread syntax requires ...iterable[Symbol.iterator] to be a function".to_string();
                    if let Some(c) = callee {
                        msg.push('\u{1}');
                        msg.push_str(&format!("{} is not a function", v8_callee(c)));
                    }
                    self.emit(Instruction::SpreadIter(Some(msg)));
                }
                other => self.compile_expr(other)?,
            }
        }
        Ok(())
    }

    /// (0023) A computed key: an object becomes its string (or symbol), by
    /// its `toString`/`[Symbol.toPrimitive]` (a literal needs nothing).
    fn compile_key(&mut self, e: &Expr) -> Result<()> {
        self.compile_expr(e)?;
        if !matches!(e, Expr::NumberLit(_) | Expr::StringLit(_) | Expr::TemplateLit { .. } | Expr::BoolLit(_) | Expr::NullLit | Expr::UndefinedLit | Expr::PrivateName(_)) {
            self.emit(Instruction::ToPropertyKey);
        }
        Ok(())
    }

    /// (subnet patch) If the value on top is `undefined`, replace it with `default`.
    fn emit_default(&mut self, default: &Expr) -> Result<()> {
        self.emit(Instruction::Dup);
        self.emit(Instruction::Push(Constant::Undefined));
        self.emit(Instruction::StrictEq);
        let skip = self.emit(Instruction::JumpIfFalse(0));
        self.emit(Instruction::Pop);
        self.compile_expr(default)?;
        let after = self.current_offset();
        self.patch_jump(skip, after);
        Ok(())
    }

    /// (subnet patch) Bind the value on top (consuming it) to a binding
    /// pattern: `for (const [k, v] of …)`, `for (const { a, b } of …)`.
    fn compile_pattern_store(&mut self, pat: &ParamPattern) -> Result<()> {
        match pat {
            ParamPattern::Ident(name) | ParamPattern::Rest(name) => self.emit_init(name),
            ParamPattern::DefaultValue { pattern, default } => {
                self.emit_default(default)?;
                self.compile_pattern_store(pattern)?;
            }
            ParamPattern::ObjectDestructure(fields) => {
                self.compile_fields_store(fields)?;
            }
            // (0022) With defaults or nested patterns, in JavaScript's order:
            // the iterator stepped one item at a time, each item's default
            // and pattern done before the next item is taken, and closed if
            // it is not done (also when something in the pattern throws).
            ParamPattern::ArrayDestructure(elems) if !elems.iter().all(|e| matches!(e, None | Some(ParamPattern::Ident(_) | ParamPattern::Rest(_)))) => {
                let msg = self.pattern_src.take().and_then(|p| p.not_iterable);
                self.emit(Instruction::PatternIter(msg));
                let slot = self.declare_local(&format!("%pat{}", self.locals.len()));
                self.emit(Instruction::InitLocal(slot));
                let setup = self.emit(Instruction::SetupFinally(0));
                for elem in elems {
                    match elem {
                        Some(ParamPattern::Rest(name)) => {
                            self.emit(Instruction::IterRest(slot));
                            self.emit_init(name);
                        }
                        Some(p) => {
                            self.emit(Instruction::IterStep(slot));
                            self.compile_pattern_store(p)?;
                        }
                        None => {
                            self.emit(Instruction::IterStep(slot));
                            self.emit(Instruction::Pop);
                        }
                    }
                }
                self.emit_pattern_close(slot, setup);
            }
            ParamPattern::ArrayDestructure(elems) => {
                // (subnet patch) An iterable that is not an array is iterated.
                // (0022) Names only: taking the items first is the same as
                // stepping for each.
                let rest = elems.iter().any(|e| matches!(e, Some(ParamPattern::Rest(_))));
                let msg = self.pattern_src.take().and_then(|p| p.not_iterable);
                self.emit(Instruction::ToArray((!rest).then_some(elems.len()), msg));
                for (i, elem) in elems.iter().enumerate() {
                    match elem {
                        Some(ParamPattern::Rest(name)) => {
                            self.emit_rest_of(i);
                            self.emit_init(name);
                        }
                        Some(p) => {
                            self.emit(Instruction::Dup);
                            self.emit(Instruction::Push(Constant::Int(i as i64)));
                            self.emit(Instruction::GetIndex);
                            self.compile_pattern_store(p)?;
                        }
                        None => {}
                    }
                }
                self.emit(Instruction::Pop);
            }
        }
        Ok(())
    }

    /// (subnet patch) The end of an array pattern stepping the iterator in
    /// `slot` under the handler `setup`: it is closed (if not done), also
    /// when a throw (or a generator's `return()`) leaves the pattern.
    fn emit_pattern_close(&mut self, slot: usize, setup: usize) {
        self.emit(Instruction::EndTry);
        self.emit(Instruction::LoadLocal(slot));
        self.emit(Instruction::IterCloseChecked);
        let jump_after = self.emit(Instruction::Jump(0));
        let on_throw = self.current_offset();
        self.patch_jump(setup, on_throw);
        self.emit(Instruction::LoadLocal(slot));
        self.emit(Instruction::IterClose);
        self.emit(Instruction::EndFinally);
        let after = self.current_offset();
        self.patch_jump(jump_after, after);
    }

    /// The rest of an object pattern of the value on top (consumed): without
    /// the `taken` keys and (0022) the computed ones kept in `computed`.
    fn emit_object_rest(&mut self, taken: &[String], computed: &[usize]) {
        if computed.is_empty() {
            self.emit(Instruction::ObjectRest(taken.to_vec()));
            return;
        }
        for &slot in computed {
            self.emit(Instruction::LoadLocal(slot));
        }
        self.emit(Instruction::ObjectRestExcept(taken.to_vec(), computed.len()));
    }

    /// `xs.slice(i)` of the value on top, keeping it.
    fn emit_rest_of(&mut self, i: usize) {
        self.emit(Instruction::Dup);
        self.emit(Instruction::GetProperty("slice".to_string()));
        self.emit(Instruction::SaveReceiver);
        self.emit(Instruction::Push(Constant::Int(i as i64)));
        self.emit(Instruction::RestoreReceiver);
        self.emit(Instruction::Call(1));
    }

    /// `{ a, b: c, d = 1, e: { f }, ...g }` of the value on top, consuming it.
    fn compile_fields_store(&mut self, fields: &[DestructureField]) -> Result<()> {
        // (0023) The outermost pattern's value is checked, as V8 words it.
        let mut nested = None;
        if let Some(src) = self.pattern_src.take() {
            let first = fields.first().filter(|f| !f.rest && f.key_expr.is_none()).map(|f| f.key.clone());
            self.emit(Instruction::CheckDestructure(src.text, first));
            nested = src.nested;
        }
        let mut taken = Vec::new();
        let mut computed = Vec::new();
        let has_rest = fields.iter().any(|f| f.rest);
        for field in fields {
            self.emit(Instruction::Dup);
            if field.rest {
                // (subnet patch) The properties the others did not take.
                self.emit_object_rest(&taken, &computed);
                self.emit_init(&field.key);
                continue;
            }
            match &field.key_expr {
                // (0022) A computed key, evaluated in its turn (and kept for a rest).
                Some(key) => {
                    self.compile_key(key)?;
                    if has_rest {
                        let slot = self.declare_local(&format!("%pat{}", self.locals.len()));
                        self.emit(Instruction::Dup);
                        self.emit(Instruction::InitLocal(slot));
                        computed.push(slot);
                    }
                    self.emit(Instruction::GetIndex);
                }
                None => {
                    taken.push(field.key.clone());
                    self.emit(Instruction::GetProperty(field.key.clone()));
                }
            }
            if let Some(default) = &field.default {
                self.emit_default(default)?;
            }
            // (subnet patch) Or destructured further.
            if let Some(pattern) = &field.pattern {
                // (0024) An array pattern here, as V8 words it.
                if let (Some(src), None, None, ParamPattern::ArrayDestructure(_)) = (&nested, &field.default, &field.key_expr, pattern.as_ref()) {
                    self.pattern_src = Some(PatSrc { not_iterable: Some(nested_not_iterable(src)), text: None, nested: None });
                }
                self.compile_pattern_store(pattern)?;
                self.pattern_src = None;
                continue;
            }
            let name = field.alias.as_ref().unwrap_or(&field.key).clone();
            self.emit_init(&name);
        }
        self.emit(Instruction::Pop);
        Ok(())
    }

    /// (subnet patch) Assign the value on top (consuming it) to an
    /// assignment pattern. (0021) In JavaScript's order: an array pattern
    /// steps its iterable's iterator one element at a time, each target's
    /// object (and key) evaluated before its item is taken, and closes it
    /// if it is not done (also when something in the pattern throws); an
    /// object pattern evaluates each key, then the target's object (and
    /// key), then reads the property (getters run) and assigns it.
    fn compile_assign_pattern(&mut self, pat: &AssignPattern) -> Result<()> {
        match pat {
            AssignPattern::Target(target) => self.compile_store(target)?,
            AssignPattern::Default { target, default } => {
                self.emit_default(default)?;
                self.compile_assign_pattern(target)?;
            }
            AssignPattern::Array { elems, rest } => {
                let msg = self.pattern_src.take().and_then(|p| p.not_iterable);
                self.emit(Instruction::PatternIter(msg));
                let slot = self.declare_local(&format!("%pat{}", self.locals.len()));
                self.emit(Instruction::InitLocal(slot));
                let setup = self.emit(Instruction::SetupFinally(0));
                for elem in elems {
                    match elem {
                        Some(p) => self.compile_assign_element(p, &mut |c| {
                            c.emit(Instruction::IterStep(slot));
                            Ok(())
                        })?,
                        None => {
                            self.emit(Instruction::IterStep(slot));
                            self.emit(Instruction::Pop);
                        }
                    }
                }
                if let Some(rest) = rest {
                    self.compile_assign_element(rest, &mut |c| {
                        c.emit(Instruction::IterRest(slot));
                        Ok(())
                    })?;
                }
                self.emit_pattern_close(slot, setup);
            }
            AssignPattern::Object { props, rest } => {
                // (0023) Checked, as V8 words it.
                let mut nested = None;
                if let Some(src) = self.pattern_src.take() {
                    let first = match props.first() {
                        Some((AssignKey::Static(k), _)) => Some(k.clone()),
                        _ => None,
                    };
                    self.emit(Instruction::CheckDestructure(src.text, first));
                    nested = src.nested;
                }
                let source = self.declare_local(&format!("%pat{}", self.locals.len()));
                self.emit(Instruction::InitLocal(source));
                let mut taken = Vec::new();
                let mut computed = Vec::new();
                for (key, p) in props {
                    // (0024) An array pattern here, as V8 words it.
                    if let (Some(src), AssignPattern::Array { .. }, AssignKey::Static(_)) = (&nested, p, key) {
                        self.pattern_src = Some(PatSrc { not_iterable: Some(nested_not_iterable(src)), text: None, nested: None });
                    }
                    match key {
                        AssignKey::Static(k) => {
                            taken.push(k.clone());
                            let k = k.clone();
                            self.compile_assign_element(p, &mut |c| {
                                c.emit(Instruction::LoadLocal(source));
                                c.emit(Instruction::GetProperty(k.clone()));
                                Ok(())
                            })?;
                        }
                        AssignKey::Computed(e) => {
                            self.compile_key(e)?;
                            let key = self.declare_local(&format!("%pat{}", self.locals.len()));
                            self.emit(Instruction::InitLocal(key));
                            computed.push(key);
                            self.compile_assign_element(p, &mut |c| {
                                c.emit(Instruction::LoadLocal(source));
                                c.emit(Instruction::LoadLocal(key));
                                c.emit(Instruction::GetIndex);
                                Ok(())
                            })?;
                        }
                    }
                }
                if let Some(rest) = rest {
                    self.compile_assign_element(rest, &mut |c| {
                        c.emit(Instruction::LoadLocal(source));
                        c.emit_object_rest(&taken, &computed);
                        Ok(())
                    })?;
                }
            }
        }
        Ok(())
    }

    /// (subnet patch) An element of an assignment pattern: a target's
    /// reference evaluated, then its value fetched (`fetch` pushes it), its
    /// default applied, and assigned; a nested pattern destructures it.
    fn compile_assign_element(&mut self, p: &AssignPattern, fetch: &mut dyn FnMut(&mut Self) -> Result<()>) -> Result<()> {
        let (target, default) = match p {
            AssignPattern::Default { target, default } => (target.as_ref(), Some(default)),
            other => (other, None),
        };
        let r = match target {
            AssignPattern::Target(e) => Some(self.compile_ref(e)?),
            _ => None,
        };
        fetch(self)?;
        if let Some(d) = default {
            self.emit_default(d)?;
        }
        match r {
            Some(r) => self.compile_put(r),
            None => self.compile_assign_pattern(target),
        }
    }

    /// (subnet patch) As `compile_pattern_store`, for a declaration's pattern.
    fn compile_target_store(&mut self, target: &AssignTarget) -> Result<()> {
        match target {
            AssignTarget::Ident(name) | AssignTarget::Rest(name) => self.emit_init(name),
            AssignTarget::ObjectDestructure(fields) => self.compile_fields_store(fields)?,
            AssignTarget::Pattern(p) => self.compile_pattern_store(p)?,
            AssignTarget::ArrayDestructure(elems) => {
                let rest = elems.iter().any(|e| matches!(e, Some(AssignTarget::Rest(_))));
                let msg = self.pattern_src.take().and_then(|p| p.not_iterable);
                self.emit(Instruction::ToArray((!rest).then_some(elems.len()), msg));
                for (i, elem) in elems.iter().enumerate() {
                    if let Some(AssignTarget::Rest(name)) = elem {
                        self.emit_rest_of(i);
                        self.emit_init(name);
                    } else if let Some(t) = elem {
                        self.emit(Instruction::Dup);
                        self.emit(Instruction::Push(Constant::Int(i as i64)));
                        self.emit(Instruction::GetIndex);
                        self.compile_target_store(t)?;
                    }
                }
                self.emit(Instruction::Pop);
            }
        }
        Ok(())
    }

    fn compile_program(&mut self, program: &Program) -> Result<()> {
        // The table of functions, each in the slot its index names (methods
        // of classes go after these).
        // (subnet patch) Each is compiled where it is made (see
        // `compile_closure`), so it knows the variables around it.
        self.defs = Rc::new(program.functions.clone());
        self.functions.borrow_mut().extend(program.functions.iter().map(|f| CompiledFunction {
            name: f.name.clone().or_else(|| f.inferred_name.clone()),
            params: vec![],
            instructions: vec![],
            local_count: 0,
            local_names: vec![],
            is_async: false,
            is_generator: false,
            captures: vec![],
            is_arrow: false,
            capture_names: vec![],
            is_method: false,
            span: (f.span.start, f.span.end),
            uses_arguments: f.uses_arguments && !f.is_arrow,
            positions: Vec::new(),
            computed_prefix: f.computed_prefix.clone(),
            guessed_name: f.guessed_name.clone(),
        }));
        // (0032) The program's own code after a host's prelude (from
        // `script_from`) is a module of its own: its declarations (`var`s
        // and functions too) in a scope of their own, so an `import`'s or a
        // declaration's name is not the prelude's of the same name (which
        // the prelude's own code, made before, still sees).
        let split = if program.script_from > 0 && program.script_from < program.body.len() { program.script_from } else { program.body.len() };
        let (prelude, module) = program.body.split_at(split);
        for s in prelude {
            function_scope_names(s, &self.defs, true, &mut self.var_names);
        }
        let mut lexical = Vec::new();
        for s in prelude {
            lexical_names(s, &mut lexical);
        }
        self.var_names.retain(|n| !lexical.contains(n));
        self.predeclare(prelude);
        self.uninit_lexicals(prelude);
        self.hoist_functions(prelude)?;

        // Second pass: compile body
        // For the last statement, if it's an expression, keep the value on the stack
        let len = program.body.len();
        for (i, stmt) in program.body.iter().enumerate() {
            if i == split && !module.is_empty() {
                // Its `var`s first (undefined until assigned), then its
                // lexical names and functions, as a block's.
                let mut vars = Vec::new();
                for s in module {
                    function_scope_names(s, &self.defs, true, &mut vars);
                }
                let refs: Vec<&Statement> = module.iter().collect();
                let mut own = Vec::new();
                for s in module {
                    lexical_names(s, &mut own);
                    if let Statement::FunctionDecl { func_index, .. } = s {
                        if let Some(n) = self.defs.get(*func_index).and_then(|f| f.name.clone()) {
                            own.push(n);
                        }
                    }
                }
                vars.retain(|n| !own.contains(n));
                vars.dedup();
                let slots = self.open_scope_with(vars, HashSet::new());
                for slot in slots {
                    self.emit(Instruction::Push(Constant::Undefined));
                    self.emit(Instruction::InitLocal(slot));
                }
                self.open_block(&refs)?;
            }
            if matches!(stmt, Statement::FunctionDecl { .. }) {
                continue; // hoisted
            }
            let is_last = i == len - 1;
            if is_last {
                if let Statement::Expression { expr, .. } = stmt {
                    self.compile_expr(expr)?;
                    // Don't pop — leave value on stack as program result
                } else {
                    self.compile_statement(stmt)?;
                }
            } else {
                self.compile_statement(stmt)?;
            }
        }

        Ok(())
    }

    fn compile_function_def(&mut self, func: &FunctionDef) -> Result<CompiledFunction> {
        self.compile_function_def_with(func, &mut |_| Ok(()), false)
    }

    /// (0024) As `compile_function_def`, `prologue` compiled first in its
    /// body; `field_init`: its `super(…)` calls (an arrow's in it too) run
    /// the class's field initializer after.
    fn compile_function_def_with(&mut self, func: &FunctionDef, prologue: &mut dyn FnMut(&mut Self) -> Result<()>, field_init: bool) -> Result<CompiledFunction> {
        // (subnet patch) The function's compiler takes this one's place, with
        // this one as its parent, so names it doesn't declare resolve to the
        // variables of the functions around it.
        let mut child = Compiler::new(self.external_functions.clone());
        child.host_globals = self.host_globals;
        child.script_span = self.script_span;
        child.in_script = self.script_at(func.span.start) || (self.in_script && func.span.start == 0 && func.span.end == 0);
        child.functions = self.functions.clone();
        child.defs = self.defs.clone();
        child.depth = self.depth;
        child.async_gen = func.is_async && func.is_generator;
        child.field_init = field_init || (func.is_arrow && self.field_init);
        let parent = std::mem::replace(self, child);
        self.parent = Some(Box::new(parent));
        let body = prologue(self).and_then(|_| self.compile_function_body(func));
        let parent = self.parent.take().expect("the parent compiler");
        let func_compiler = std::mem::replace(self, *parent);
        body?;
        let mut capture_names = vec![String::new(); func_compiler.captures.len()];
        for (name, &i) in &func_compiler.capture_names {
            if let Some(slot) = capture_names.get_mut(i) {
                *slot = name.clone();
            }
        }

        Ok(CompiledFunction {
            name: func.name.clone().or_else(|| func.inferred_name.clone()),
            params: func.params.clone(),
            instructions: func_compiler.instructions,
            local_count: func_compiler.locals.len(),
            local_names: func_compiler.locals,
            is_async: func.is_async,
            is_generator: func.is_generator,
            captures: func_compiler.captures,
            is_arrow: func.is_arrow,
            capture_names,
            is_method: func.is_method,
            span: (func.span.start, func.span.end),
            uses_arguments: func.uses_arguments && !func.is_arrow,
            positions: sorted_positions(func_compiler.positions),
            computed_prefix: func.computed_prefix.clone(),
            guessed_name: func.guessed_name.clone(),
        })
    }

    fn compile_function_body(&mut self, func: &FunctionDef) -> Result<()> {
        let func_compiler = self;
        // Parameters are the first locals, one each, as `bind_params` binds
        // the arguments. (subnet patch) A pattern's own names, and every
        // default, are bound by code at the top of the body, so they nest
        // and take defaults as declarations do.
        let mut prologue: Vec<(usize, &ParamPattern)> = Vec::new();
        for (i, param) in func.params.iter().enumerate() {
            match param {
                ParamPattern::Ident(name) | ParamPattern::Rest(name) => {
                    func_compiler.declare_local(name);
                }
                ParamPattern::DefaultValue { pattern, .. } if matches!(pattern.as_ref(), ParamPattern::Ident(_)) => {
                    if let ParamPattern::Ident(name) = pattern.as_ref() {
                        let slot = func_compiler.declare_local(name);
                        prologue.push((slot, param));
                    }
                }
                _ => {
                    // A slot no name can refer to.
                    let slot = func_compiler.declare_local(&format!("#param{i}"));
                    prologue.push((slot, param));
                }
            }
        }
        // (0025) `arguments`: the local after the parameters.
        if func.uses_arguments && !func.is_arrow {
            func_compiler.declare_local("arguments");
        }
        for (slot, param) in prologue {
            func_compiler.emit(Instruction::LoadLocal(slot));
            func_compiler.pattern_src = Some(PatSrc::default());
            func_compiler.compile_pattern_store(param)?;
            func_compiler.pattern_src = None;
        }

        func_compiler.predeclare(&func.body);
        func_compiler.uninit_lexicals(&func.body);
        func_compiler.hoist_functions(&func.body)?;
        for stmt in &func.body {
            if matches!(stmt, Statement::FunctionDecl { .. }) {
                continue; // hoisted
            }
            func_compiler.compile_statement(stmt)?;
        }

        // Implicit return undefined
        func_compiler.emit(Instruction::Push(Constant::Undefined));
        func_compiler.emit(Instruction::Return);
        Ok(())
    }

    fn enter_level(&mut self) -> Result<()> {
        self.depth += 1;
        if self.depth > MAX_SYNTAX_DEPTH {
            self.depth -= 1;
            return Err(ZapcodeError::NestingLimitExceeded(MAX_SYNTAX_DEPTH));
        }
        Ok(())
    }

    fn exit_level(&mut self) {
        self.depth -= 1;
    }

    /// (subnet patch) An early exit's way out, past the `exits` above
    /// `down_to`, innermost first: their handlers ended, their `finally`
    /// blocks run (each compiled where it is left, with only the exits
    /// outside it open), their iterators closed.
    fn emit_exits(&mut self, down_to: usize, returning: bool) -> Result<()> {
        for i in (down_to..self.exits.len()).rev() {
            match self.exits[i].clone() {
                Exit::Handler => {
                    self.emit(Instruction::EndTry);
                }
                Exit::Pop if returning => {}
                Exit::Pop => {
                    self.emit(Instruction::Pop);
                }
                // (0023) Left normally: what `return()` gives is checked.
                Exit::Iter(slot) => {
                    self.emit(Instruction::LoadLocal(slot));
                    self.emit(Instruction::IterCloseChecked);
                }
                Exit::AsyncIter(slot) => {
                    self.emit(Instruction::LoadLocal(slot));
                    self.emit(Instruction::AsyncIterClose);
                    self.emit(Instruction::Await);
                    self.emit(Instruction::CheckIterResult);
                }
                Exit::Finally(body) => {
                    let inner = self.exits.split_off(i);
                    let r = self.compile_block(&body);
                    self.exits.extend(inner);
                    r?;
                }
            }
        }
        Ok(())
    }

    fn compile_statement(&mut self, stmt: &Statement) -> Result<()> {
        self.enter_level()?;
        // (0036) Whether it is the program's own code.
        let was = self.in_script;
        if self.script_span.is_some() {
            if let Some(span) = statement_span(stmt) {
                self.in_script = self.script_at(span.start);
            }
        }
        let out = self.compile_statement_inner(stmt);
        self.in_script = was;
        self.exit_level();
        out
    }

    fn compile_statement_inner(&mut self, stmt: &Statement) -> Result<()> {
        match stmt {
            Statement::VariableDecl { declarations, .. } => {
                for decl in declarations {
                    self.compile_var_declarator(decl)?;
                }
            }
            Statement::Expression { expr, .. } => {
                self.compile_expr(expr)?;
                self.emit(Instruction::Pop);
            }
            Statement::Return { value, .. } => {
                match value {
                    // (subnet patch) An async generator's `return v` awaits `v`.
                    Some(expr) if self.async_gen => {
                        self.compile_expr(expr)?;
                        self.emit(Instruction::Await);
                    }
                    Some(expr) => self.compile_expr(expr)?,
                    None => {
                        self.emit(Instruction::Push(Constant::Undefined));
                    }
                }
                // (subnet patch) On the way out: `finally` blocks run,
                // `for … of` iterators closed.
                self.emit_exits(0, true)?;
                self.emit(Instruction::Return);
            }
            Statement::If {
                test,
                consequent,
                alternate,
                ..
            } => {
                self.compile_expr(test)?;
                let jump_else = self.emit(Instruction::JumpIfFalse(0));

                self.compile_block(consequent)?;

                if let Some(alt) = alternate {
                    let jump_end = self.emit(Instruction::Jump(0));
                    let else_target = self.current_offset();
                    self.patch_jump(jump_else, else_target);

                    self.compile_block(alt)?;
                    let end_target = self.current_offset();
                    self.patch_jump(jump_end, end_target);
                } else {
                    let else_target = self.current_offset();
                    self.patch_jump(jump_else, else_target);
                }
            }
            Statement::While { test, body, .. } => {
                let labels = std::mem::take(&mut self.pending_labels);
                let loop_start = self.current_offset();
                self.loop_stack.push(LoopInfo::new(labels, self.exits.len(), self.exits.len()));

                self.compile_expr(test)?;
                let exit_jump = self.emit(Instruction::JumpIfFalse(0));

                self.compile_block(body)?;

                self.emit(Instruction::Jump(loop_start));
                let loop_end = self.current_offset();
                self.patch_jump(exit_jump, loop_end);

                let loop_info = self.loop_stack.pop().unwrap();
                for patch in loop_info.break_patches {
                    self.patch_jump(patch, loop_end);
                }
                for patch in loop_info.continue_patches {
                    self.patch_jump(patch, loop_start);
                }
            }
            Statement::DoWhile { body, test, .. } => {
                let labels = std::mem::take(&mut self.pending_labels);
                let loop_start = self.current_offset();
                self.loop_stack.push(LoopInfo::new(labels, self.exits.len(), self.exits.len()));

                self.compile_block(body)?;

                let continue_target = self.current_offset();
                self.compile_expr(test)?;
                self.emit(Instruction::JumpIfTrue(loop_start));

                let loop_end = self.current_offset();
                let loop_info = self.loop_stack.pop().unwrap();
                for patch in loop_info.break_patches {
                    self.patch_jump(patch, loop_end);
                }
                for patch in loop_info.continue_patches {
                    self.patch_jump(patch, continue_target);
                }
            }
            Statement::For {
                init,
                test,
                update,
                body,
                ..
            } => {
                // (subnet patch) `for (let i …)`: the loop's own `i`, and
                // each iteration has its own, its value carried over before
                // the update runs.
                let labels = std::mem::take(&mut self.pending_labels);
                let mut names = Vec::new();
                let mut consts = Vec::new();
                if let Some(init) = init {
                    lexical_names(init, &mut names);
                    const_names(init, &mut consts);
                }
                let header = self.open_scope_with(names, consts.into_iter().collect());
                if let Some(init) = init {
                    self.compile_statement(init)?;
                }

                let loop_start = self.current_offset();
                self.loop_stack.push(LoopInfo::new(labels, self.exits.len(), self.exits.len()));

                let exit_jump = if let Some(test) = test {
                    self.compile_expr(test)?;
                    Some(self.emit(Instruction::JumpIfFalse(0)))
                } else {
                    None
                };

                self.compile_block(body)?;

                let continue_target = self.current_offset();
                self.emit_fresh(&header);
                if let Some(update) = update {
                    self.compile_expr(update)?;
                    self.emit(Instruction::Pop);
                }

                self.emit(Instruction::Jump(loop_start));
                let loop_end = self.current_offset();

                if let Some(exit) = exit_jump {
                    self.patch_jump(exit, loop_end);
                }

                let loop_info = self.loop_stack.pop().unwrap();
                for patch in loop_info.break_patches {
                    self.patch_jump(patch, loop_end);
                }
                for patch in loop_info.continue_patches {
                    self.patch_jump(patch, continue_target);
                }
                self.close_scope();
            }
            Statement::ForOf {
                binding,
                iterable,
                body,
                is_var,
                is_const,
                is_await,
                ..
            } => {
                let labels = std::mem::take(&mut self.pending_labels);
                self.compile_expr(iterable)?;
                // (subnet patch) `for await`: an async generator as it is.
                // (0023) What is not iterable named as V8 names it.
                // (0024) Nor an object literal with a computed key.
                let unprintable = match iterable {
                    Expr::Conditional { .. } => true,
                    Expr::Object(props) => props.iter().any(|p| p.key_expr.is_some()),
                    _ => false,
                };
                let msg = (!unprintable).then(|| not_iterable_msg(iterable));
                self.emit(if *is_await { Instruction::GetAsyncIterator(msg.map(|m| m.replace(" is not iterable", " is not async iterable"))) } else { Instruction::GetIterator(msg) });
                // (subnet patch) The iterator is kept in a local too, so
                // leaving the loop early closes it (calls its `return()`):
                // `break` and `return` on their way out, a throw through a
                // handler around the loop.
                let slot = self.declare_local(&format!("%iter{}", self.locals.len()));
                self.emit(Instruction::Dup);
                self.emit(Instruction::InitLocal(slot));
                // (subnet patch) The iterator on the stack: a `break` or
                // `continue` to a loop outside pops it.
                let outside = self.exits.len();
                self.exits.push(Exit::Pop);
                let break_exits = self.exits.len();
                self.exits.push(if *is_await { Exit::AsyncIter(slot) } else { Exit::Iter(slot) });
                let setup = self.emit(Instruction::SetupFinally(0));
                self.exits.push(Exit::Handler);

                let loop_start = self.current_offset();
                self.loop_stack.push(LoopInfo::new(labels, break_exits, self.exits.len()));

                let mut exit_jumps = Vec::new();
                let mut to_bind = None;
                // (subnet patch) `for await`: an async iterator's `next()`
                // gives a promise of its result, awaited; a sync iterator's
                // values are awaited (twice: the turns JavaScript's async
                // wrapper of a sync iterator takes).
                if *is_await {
                    self.emit(Instruction::IsAsyncIter);
                    let sync = self.emit(Instruction::JumpIfFalse(0));
                    self.emit(Instruction::Dup);
                    self.emit(Instruction::AsyncIterNext);
                    self.emit(Instruction::Await);
                    self.emit(Instruction::IterResultDone);
                    exit_jumps.push(self.emit(Instruction::JumpIfTrue(0)));
                    to_bind = Some(self.emit(Instruction::Jump(0)));
                    let here = self.current_offset();
                    self.patch_jump(sync, here);
                }
                self.emit(Instruction::Dup);
                self.emit(Instruction::IteratorNext);
                self.emit(Instruction::IteratorDone);
                if *is_await {
                    // (0023) Done takes the wrapper's turns too.
                    let more = self.emit(Instruction::JumpIfFalse(0));
                    self.emit(Instruction::Push(Constant::Undefined));
                    self.emit(Instruction::Await);
                    self.emit(Instruction::Await);
                    self.emit(Instruction::Pop);
                    exit_jumps.push(self.emit(Instruction::Jump(0)));
                    let here = self.current_offset();
                    self.patch_jump(more, here);
                } else {
                    exit_jumps.push(self.emit(Instruction::JumpIfTrue(0)));
                }
                if *is_await {
                    self.emit(Instruction::Await);
                    self.emit(Instruction::Await);
                    let here = self.current_offset();
                    if let Some(j) = to_bind {
                        self.patch_jump(j, here);
                    }
                }

                // Bind the value: (subnet patch) a new binding each iteration,
                // destructured if it is a pattern.
                // (subnet patch) The binding is the loop's own scope.
                match binding {
                    // (subnet patch) Bindings that exist: assigned.
                    ForBinding::Assign(p) => {
                        self.open_scope(Vec::new());
                        self.compile_assign_pattern(p)?;
                    }
                    _ => {
                        let pattern = match binding {
                            ForBinding::Ident(name) => ParamPattern::Ident(name.clone()),
                            ForBinding::Destructure(p) => p.clone(),
                            ForBinding::Assign(_) => unreachable!(),
                        };
                        let mut names = Vec::new();
                        if !is_var {
                            param_pattern_names(&pattern, &mut names);
                        }
                        let consts = if *is_const { names.iter().cloned().collect() } else { HashSet::new() };
                        self.open_scope_with(names, consts);
                        // (0024) V8 calls what a `for … of` binding
                        // destructures `.for`.
                        self.pattern_src = Some(PatSrc { not_iterable: Some(".for is not iterable".to_string()), text: Some(".for".to_string()), nested: Some(".for".to_string()) });
                        self.compile_pattern_store(&pattern)?;
                        self.pattern_src = None;
                    }
                }

                self.compile_block(body)?;
                self.close_scope();

                self.emit(Instruction::Jump(loop_start));
                // Done: the handler ends (a `break` ended it and closed the
                // iterator on its way).
                let loop_end = self.current_offset();
                for j in exit_jumps {
                    self.patch_jump(j, loop_end);
                }
                self.emit(Instruction::EndTry);
                let after_break = self.current_offset();
                self.emit(Instruction::Pop); // pop iterator
                let jump_after = self.emit(Instruction::Jump(0));
                // A throw out of the loop closes the iterator, then goes on.
                let on_throw = self.current_offset();
                self.patch_jump(setup, on_throw);
                self.emit(Instruction::LoadLocal(slot));
                if *is_await {
                    self.emit(Instruction::AsyncIterClose);
                    self.emit(Instruction::Await);
                    self.emit(Instruction::Pop);
                } else {
                    self.emit(Instruction::IterClose);
                }
                self.emit(Instruction::EndFinally);
                let after = self.current_offset();
                self.patch_jump(jump_after, after);
                self.exits.truncate(outside);

                let loop_info = self.loop_stack.pop().unwrap();
                for patch in loop_info.break_patches {
                    self.patch_jump(patch, after_break);
                }
                for patch in loop_info.continue_patches {
                    self.patch_jump(patch, loop_start);
                }
            }
            Statement::Block { body, .. } => self.compile_block(body)?,
            Statement::Throw { value, .. } => {
                self.compile_expr(value)?;
                self.emit(Instruction::Throw);
            }
            Statement::TryCatch {
                try_body,
                catch_param,
                catch_body,
                finally_body,
                has_catch,
                ..
            } => {
                // (subnet patch) A `finally` block runs however the `try`
                // (and the `catch`) is left: falling out of it, a throw (the
                // block runs, then the throw goes on: before, a `try` without
                // `catch` swallowed it), `return`, `break`, `continue`, and a
                // generator's `return()` while it waits at a `yield` inside.
                // A handler (`SetupFinally`) around both runs it for a throw;
                // the early exits run it on their way out (`emit_exits`).
                let has_catch = *has_catch || finally_body.is_none();
                let finally_setup = match finally_body {
                    Some(f) => {
                        self.exits.push(Exit::Finally(f.clone()));
                        let setup = self.emit(Instruction::SetupFinally(0));
                        self.exits.push(Exit::Handler);
                        Some(setup)
                    }
                    None => None,
                };
                if has_catch {
                    let setup = self.emit(Instruction::SetupTry(0, None));
                    self.exits.push(Exit::Handler);
                    self.compile_block(try_body)?;
                    self.exits.pop();
                    self.emit(Instruction::EndTry);
                    let jump_past_catch = self.emit(Instruction::Jump(0));

                    // Catch block
                    let catch_start = self.current_offset();
                    self.patch_jump(setup, catch_start);

                    // (subnet patch) The parameter is the catch block's.
                    self.open_scope(catch_param.iter().cloned().collect());
                    if let Some(param) = catch_param {
                        self.emit_init(param);
                    } else {
                        self.emit(Instruction::Pop); // discard error
                    }
                    self.compile_block(catch_body)?;
                    self.close_scope();

                    let after_catch = self.current_offset();
                    self.patch_jump(jump_past_catch, after_catch);
                } else {
                    self.compile_block(try_body)?;
                }

                if let (Some(finally), Some(setup)) = (finally_body, finally_setup) {
                    self.exits.pop();
                    self.emit(Instruction::EndTry);
                    self.exits.pop();
                    self.compile_block(finally)?;
                    let jump_end = self.emit(Instruction::Jump(0));
                    // A throw (or a generator's `return()`): the block runs,
                    // then it goes on.
                    let on_throw = self.current_offset();
                    self.patch_jump(setup, on_throw);
                    self.compile_block(finally)?;
                    self.emit(Instruction::EndFinally);
                    let end = self.current_offset();
                    self.patch_jump(jump_end, end);
                }
            }
            Statement::Break { label, .. } => {
                // `break` exits the nearest loop OR switch, leaving the try
                // blocks it's inside first (subnet patch: running their
                // `finally` blocks, closing the iterators of the `for … of`
                // loops it leaves). (subnet patch) `break l`: the statement
                // labelled `l`, however far out.
                let found = match label {
                    Some(l) => self.loop_stack.iter().rposition(|info| info.labels.contains(l)).ok_or_else(|| {
                        ZapcodeError::CompileError(format!("undefined label '{l}'"))
                    })?,
                    None => self.loop_stack.iter().rposition(|info| !info.is_block).ok_or_else(|| {
                        ZapcodeError::CompileError("illegal break statement (not inside a loop or switch)".to_string())
                    })?,
                };
                self.emit_exits(self.loop_stack[found].break_exits, false)?;
                let idx = self.emit(Instruction::Jump(0));
                self.loop_stack[found].break_patches.push(idx);
            }
            Statement::Continue { label, .. } => {
                // `continue` targets the nearest enclosing *loop*, skipping any
                // switch frames in between (a switch is break-only).
                // (subnet patch) `continue l`: the loop labelled `l`.
                let found = match label {
                    Some(l) => {
                        let at = self.loop_stack.iter().rposition(|info| info.labels.contains(l)).ok_or_else(|| {
                            ZapcodeError::CompileError(format!("undefined label '{l}'"))
                        })?;
                        if self.loop_stack[at].is_switch || self.loop_stack[at].is_block {
                            return Err(ZapcodeError::CompileError(format!(
                                "illegal continue statement: '{l}' does not denote an iteration statement"
                            )));
                        }
                        at
                    }
                    None => self.loop_stack.iter().rposition(|l| !l.is_switch && !l.is_block).ok_or_else(|| {
                        ZapcodeError::CompileError("illegal continue statement (not inside a loop)".to_string())
                    })?,
                };
                self.emit_exits(self.loop_stack[found].continue_exits, false)?;
                let idx = self.emit(Instruction::Jump(0));
                self.loop_stack[found].continue_patches.push(idx);
            }
            // (subnet patch) `l: stmt`. A loop (or `switch`) takes the
            // labels as its own; anything else is a statement `break l`
            // leaves.
            Statement::Labeled { label, body, .. } => {
                if self.loop_stack.iter().any(|info| info.labels.contains(label)) || self.pending_labels.contains(label) {
                    return Err(ZapcodeError::CompileError(format!("label '{label}' has already been declared")));
                }
                self.pending_labels.push(label.clone());
                match body.as_ref() {
                    Statement::Labeled { .. }
                    | Statement::While { .. }
                    | Statement::DoWhile { .. }
                    | Statement::For { .. }
                    | Statement::ForOf { .. }
                    | Statement::Switch { .. } => self.compile_statement(body)?,
                    other => {
                        let labels = std::mem::take(&mut self.pending_labels);
                        let mut info = LoopInfo::new(labels, self.exits.len(), self.exits.len());
                        info.is_block = true;
                        self.loop_stack.push(info);
                        self.compile_statement(other)?;
                        let end = self.current_offset();
                        let info = self.loop_stack.pop().expect("the label's frame");
                        for patch in info.break_patches {
                            self.patch_jump(patch, end);
                        }
                    }
                }
            }
            Statement::FunctionDecl { func_index, .. } => {
                // (subnet patch) A local, which the functions that use it
                // capture (itself included, for recursion); no global.
                self.compile_function_decl(*func_index)?;
            }
            Statement::ClassDecl {
                name,
                super_class,
                constructor,
                members,
                span,
            } => {
                // (subnet patch) Inside the class its name is a binding of
                // its own, a `const` (outside it can be assigned). (0024)
                // Its static fields and blocks run once it is.
                self.with_brand(members, |c| {
                    c.with_own_name_then(
                        Some(name),
                        |c| c.compile_class(Some(name), super_class.as_deref(), constructor.as_deref(), members, (span.start, span.end)),
                        |c| c.compile_class_statics(members),
                    )
                })?;
                // (subnet patch) A local, captured where it is used.
                self.emit_init(name);
            }
            Statement::Switch {
                discriminant,
                cases,
                ..
            } => {
                let labels = std::mem::take(&mut self.pending_labels);
                self.compile_expr(discriminant)?;
                // (subnet patch) The discriminant on the stack: a `break`
                // or `continue` to a statement outside pops it.
                let outside = self.exits.len();
                self.exits.push(Exit::Pop);
                // (subnet patch) The cases share one block.
                let all: Vec<&Statement> = cases.iter().flat_map(|c| c.consequent.iter()).collect();
                self.open_block(&all)?;
                let mut case_jumps = Vec::new();
                let mut default_jump = None;

                // Compile test expressions and jumps
                for case in cases {
                    if let Some(test) = &case.test {
                        self.emit(Instruction::Dup);
                        self.compile_expr(test)?;
                        self.emit(Instruction::StrictEq);
                        let jump = self.emit(Instruction::JumpIfTrue(0));
                        case_jumps.push(jump);
                    } else {
                        default_jump = Some(case_jumps.len());
                        case_jumps.push(0); // placeholder
                    }
                }

                let jump_end = self.emit(Instruction::Jump(0));

                // A `break` inside a case must exit the switch. Register a
                // switch frame so `break` jumps here (and `continue` skips it).
                let mut info = LoopInfo::new(labels, self.exits.len(), self.exits.len());
                info.is_switch = true;
                self.loop_stack.push(info);

                // Compile case bodies
                let mut body_starts = Vec::new();
                for case in cases {
                    body_starts.push(self.current_offset());
                    for s in &case.consequent {
                        if !matches!(s, Statement::FunctionDecl { .. }) {
                            self.compile_statement(s)?;
                        }
                    }
                }
                self.close_scope();

                let end = self.current_offset();
                self.emit(Instruction::Pop); // pop discriminant

                // `break` targets the Pop, so it also cleans up the discriminant.
                let switch_frame = self.loop_stack.pop().expect("switch frame present");
                self.exits.truncate(outside);
                for patch in switch_frame.break_patches {
                    self.patch_jump(patch, end);
                }

                // Patch jumps
                for (i, &jump) in case_jumps.iter().enumerate() {
                    if jump != 0 {
                        self.patch_jump(jump, body_starts[i]);
                    }
                }
                if let Some(default_idx) = default_jump {
                    // Jump to default case
                    self.patch_jump(jump_end, body_starts[default_idx]);
                } else {
                    self.patch_jump(jump_end, end);
                }
            }
        }
        Ok(())
    }

    fn compile_var_declarator(&mut self, decl: &VarDeclarator) -> Result<()> {
        match &decl.init {
            Some(expr) => self.compile_expr(expr)?,
            None => {
                self.emit(Instruction::Push(Constant::Undefined));
            }
        }
        // (subnet patch) Patterns nest and take defaults.
        // (0023) V8 names a name, a literal or a call it does not find
        // iterable, and any source it cannot destructure.
        // (0024) And an object literal, a function, a conditional, a unary
        // operator, `this`.
        self.pattern_src = decl.init.as_ref().map(|e| PatSrc {
            not_iterable: matches!(e, Expr::Ident(_) | Expr::NullLit | Expr::UndefinedLit | Expr::BoolLit(_) | Expr::NumberLit(_) | Expr::StringLit(_) | Expr::Call { .. } | Expr::New { .. } | Expr::Object(_) | Expr::ArrowFunction { .. } | Expr::FunctionExpr { .. } | Expr::Conditional { .. } | Expr::Unary { .. })
                .then(|| not_iterable_msg(e)),
            text: Some(v8_text(e)),
            nested: Some(v8_text(e)),
        });
        let r = self.compile_target_store(&decl.pattern);
        self.pattern_src = None;
        r
    }

    fn compile_expr(&mut self, expr: &Expr) -> Result<()> {
        self.enter_level()?;
        let out = self.compile_expr_inner(expr);
        self.exit_level();
        // (0026) Where a call or `new` is, for an error's `stack`.
        // (0028) And a property read (where a `TypeError` of one is).
        if let Expr::Call { pos, .. } | Expr::New { pos, .. } | Expr::Member { pos, .. } | Expr::ComputedMember { pos, .. } = expr {
            if *pos > 0 && !self.instructions.is_empty() {
                self.positions.push((self.instructions.len() as u32 - 1, *pos));
            }
        }
        out
    }

    fn compile_expr_inner(&mut self, expr: &Expr) -> Result<()> {
        match expr {
            Expr::NumberLit(n) => {
                if *n == (*n as i64) as f64 && !n.is_nan() && n.is_finite() {
                    self.emit(Instruction::Push(Constant::Int(*n as i64)));
                } else {
                    self.emit(Instruction::Push(Constant::Float(*n)));
                }
            }
            Expr::StringLit(s) => {
                self.emit(Instruction::Push(Constant::String(s.clone())));
            }
            Expr::BigIntLit(s) => {
                self.emit(Instruction::Push(Constant::BigInt(s.clone())));
            }
            Expr::TemplateObject { site, cooked, raw } => {
                self.emit(Instruction::TemplateObject { site: *site, cooked: cooked.clone(), raw: raw.clone() });
            }
            Expr::BoolLit(b) => {
                self.emit(Instruction::Push(Constant::Bool(*b)));
            }
            Expr::NullLit => {
                self.emit(Instruction::Push(Constant::Null));
            }
            Expr::UndefinedLit => {
                self.emit(Instruction::Push(Constant::Undefined));
            }
            Expr::TemplateLit { quasis, exprs } => {
                let mut parts = 0;
                for (i, quasi) in quasis.iter().enumerate() {
                    if !quasi.is_empty() {
                        self.emit(Instruction::Push(Constant::String(quasi.clone())));
                        parts += 1;
                    }
                    if i < exprs.len() {
                        self.compile_expr(&exprs[i])?;
                        parts += 1;
                    }
                }
                if parts == 0 {
                    self.emit(Instruction::Push(Constant::String(String::new())));
                } else if parts > 1 || !exprs.is_empty() {
                    // (subnet patch) `${x}` alone is a string too.
                    self.emit(Instruction::ConcatStrings(parts));
                }
            }
            Expr::RegExpLit { pattern, flags } => {
                self.emit(Instruction::NewRegExp { pattern: pattern.clone(), flags: flags.clone() });
            }
            Expr::Ident(name) => {
                if name == "this" {
                    self.emit(Instruction::LoadThis);
                } else {
                    self.emit_load(name);
                }
            }
            Expr::Array(elements) => {
                let mut count = 0;
                for elem in elements {
                    match elem {
                        Some(e) => {
                            self.compile_expr(e)?;
                            count += 1;
                        }
                        None => {
                            self.emit(Instruction::Push(Constant::Hole));
                            count += 1;
                        }
                    }
                }
                self.emit(Instruction::CreateArray(count));
            }
            Expr::Object(props) => {
                let mut tags = Vec::with_capacity(props.len());
                for prop in props {
                    match prop.kind {
                        PropKind::Spread => {
                            self.compile_expr(&prop.value)?;
                            self.emit(Instruction::Spread);
                            tags.push(PropTag::Spread);
                        }
                        // (subnet patch) `__proto__: v` sets the prototype.
                        PropKind::Init if prop.key_expr.is_none() && prop.key == "__proto__" => {
                            self.emit(Instruction::Push(Constant::String(prop.key.clone())));
                            self.compile_expr(&prop.value)?;
                            tags.push(PropTag::Proto);
                        }
                        kind => {
                            // (subnet patch) A computed key is evaluated.
                            match &prop.key_expr {
                                Some(k) => self.compile_key(k)?,
                                None => {
                                    self.emit(Instruction::Push(Constant::String(prop.key.clone())));
                                }
                            }
                            self.compile_expr(&prop.value)?;
                            tags.push(match kind {
                                PropKind::Get => PropTag::Get,
                                PropKind::Set => PropTag::Set,
                                _ => PropTag::Init,
                            });
                        }
                    }
                }
                // (subnet patch) With getters or setters, say which entries are.
                if tags.iter().any(|t| matches!(t, PropTag::Get | PropTag::Set | PropTag::Proto)) {
                    self.emit(Instruction::CreateObjectWith(tags));
                } else {
                    self.emit(Instruction::CreateObject(tags.len()));
                }
            }
            Expr::Spread(expr) => {
                self.compile_expr(expr)?;
                // (0022) Its source named, as JavaScript does when it is not
                // iterable; (0023) as V8 writes it.
                let msg = Some(not_iterable_msg(expr));
                self.emit(Instruction::SpreadIter(msg));
            }
            Expr::Binary { op, left, right } => {
                // (0023) `k in o`: `k` a key.
                if matches!(op, BinOp::In) {
                    self.compile_key(left)?;
                } else {
                    self.compile_expr(left)?;
                }
                self.compile_expr(right)?;
                let instr = match op {
                    BinOp::Add => Instruction::Add,
                    BinOp::Sub => Instruction::Sub,
                    BinOp::Mul => Instruction::Mul,
                    BinOp::Div => Instruction::Div,
                    BinOp::Rem => Instruction::Rem,
                    BinOp::Pow => Instruction::Pow,
                    BinOp::Eq => Instruction::Eq,
                    BinOp::Neq => Instruction::Neq,
                    BinOp::StrictEq => Instruction::StrictEq,
                    BinOp::StrictNeq => Instruction::StrictNeq,
                    BinOp::Lt => Instruction::Lt,
                    BinOp::Lte => Instruction::Lte,
                    BinOp::Gt => Instruction::Gt,
                    BinOp::Gte => Instruction::Gte,
                    BinOp::BitAnd => Instruction::BitAnd,
                    BinOp::BitOr => Instruction::BitOr,
                    BinOp::BitXor => Instruction::BitXor,
                    BinOp::Shl => Instruction::Shl,
                    BinOp::Shr => Instruction::Shr,
                    BinOp::Ushr => Instruction::Ushr,
                    BinOp::In => Instruction::In,
                    BinOp::InstanceOf => Instruction::InstanceOf,
                };
                self.emit(instr);
            }
            Expr::Unary { op, operand } => {
                self.compile_expr(operand)?;
                match op {
                    UnaryOp::Neg => {
                        self.emit(Instruction::Neg);
                    }
                    UnaryOp::Not => {
                        self.emit(Instruction::Not);
                    }
                    UnaryOp::BitNot => {
                        self.emit(Instruction::BitNot);
                    }
                    UnaryOp::Void => {
                        self.emit(Instruction::Void);
                    }
                    UnaryOp::Plus => {
                        self.emit(Instruction::Plus);
                    }
                }
            }
            Expr::Update {
                op,
                prefix,
                operand,
            } => {
                // (subnet patch) The operand's object (and key) evaluated
                // once, before it is read. (0024) Its key converted twice.
                let r = self.compile_ref_with(operand, true)?;
                self.compile_get_ref(&r)?;
                if !prefix {
                    // (0022) The old value, as a number.
                    self.emit(Instruction::ToNumber);
                    self.emit(Instruction::Dup); // keep pre-value
                }
                match op {
                    UpdateOp::Increment => {
                        self.emit(Instruction::Increment);
                    }
                    UpdateOp::Decrement => {
                        self.emit(Instruction::Decrement);
                    }
                }
                if *prefix {
                    self.compile_put_keep(r)?;
                } else {
                    self.compile_put_under(r)?;
                }
            }
            Expr::Logical { op, left, right } => match op {
                LogicalOp::And => {
                    self.compile_expr(left)?;
                    self.emit(Instruction::Dup);
                    let skip = self.emit(Instruction::JumpIfFalse(0));
                    self.emit(Instruction::Pop);
                    self.compile_expr(right)?;
                    let end = self.current_offset();
                    self.patch_jump(skip, end);
                }
                LogicalOp::Or => {
                    self.compile_expr(left)?;
                    self.emit(Instruction::Dup);
                    let skip = self.emit(Instruction::JumpIfTrue(0));
                    self.emit(Instruction::Pop);
                    self.compile_expr(right)?;
                    let end = self.current_offset();
                    self.patch_jump(skip, end);
                }
                LogicalOp::NullishCoalescing => {
                    // JumpIfNullish peeks: the left value stays for the end,
                    // or is popped for the right one. (subnet patch: no Dup.)
                    self.compile_expr(left)?;
                    let skip = self.emit(Instruction::JumpIfNullish(0));
                    let jump_end = self.emit(Instruction::Jump(0));
                    let nullish_target = self.current_offset();
                    self.patch_jump(skip, nullish_target);
                    self.emit(Instruction::Pop);
                    self.compile_expr(right)?;
                    let end = self.current_offset();
                    self.patch_jump(jump_end, end);
                }
            },
            Expr::Conditional {
                test,
                consequent,
                alternate,
            } => {
                self.compile_expr(test)?;
                let jump_else = self.emit(Instruction::JumpIfFalse(0));
                self.compile_expr(consequent)?;
                let jump_end = self.emit(Instruction::Jump(0));
                let else_target = self.current_offset();
                self.patch_jump(jump_else, else_target);
                self.compile_expr(alternate)?;
                let end = self.current_offset();
                self.patch_jump(jump_end, end);
            }
            // (subnet patch) The target's object (and key) evaluated first,
            // once, as JavaScript does (`a[i()] = j()` calls `i` first).
            Expr::Assignment { op, target, value } => {
                // (0024) A compound one converts a computed key twice (when
                // it reads it, and when it assigns it), as V8 does.
                let twice = !matches!(op, AssignOp::Assign);
                let r = self.compile_ref_with(target, twice)?;
                match op {
                    AssignOp::Assign => {
                        self.compile_expr(value)?;
                        self.compile_put_keep(r)?;
                    }
                    // (subnet patch) `a &&= b`, `a ||= b`, `a ??= b`: `b`
                    // evaluated and assigned only when `a` says so.
                    AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign => {
                        self.compile_get_ref(&r)?;
                        let short = match op {
                            AssignOp::AndAssign => {
                                self.emit(Instruction::Dup);
                                self.emit(Instruction::JumpIfFalse(0))
                            }
                            AssignOp::OrAssign => {
                                self.emit(Instruction::Dup);
                                self.emit(Instruction::JumpIfTrue(0))
                            }
                            _ => {
                                let nullish = self.emit(Instruction::JumpIfNullish(0));
                                let short = self.emit(Instruction::Jump(0));
                                let here = self.current_offset();
                                self.patch_jump(nullish, here);
                                short
                            }
                        };
                        self.emit(Instruction::Pop);
                        self.compile_expr(value)?;
                        let dropped = match &r {
                            Ref::Prop(_) => Ref::Prop(String::new()),
                            Ref::Index => Ref::Index,
                            Ref::IndexTwice => Ref::IndexTwice,
                            _ => Ref::Name(String::new()),
                        };
                        self.compile_put_keep(r)?;
                        let end = self.emit(Instruction::Jump(0));
                        let here = self.current_offset();
                        self.patch_jump(short, here);
                        self.drop_ref(&dropped);
                        let after = self.current_offset();
                        self.patch_jump(end, after);
                    }
                    _ => {
                        // Compound assignment: load, operate, store
                        self.compile_get_ref(&r)?;
                        self.compile_expr(value)?;
                        let instr = match op {
                            AssignOp::AddAssign => Instruction::Add,
                            AssignOp::SubAssign => Instruction::Sub,
                            AssignOp::MulAssign => Instruction::Mul,
                            AssignOp::DivAssign => Instruction::Div,
                            AssignOp::RemAssign => Instruction::Rem,
                            AssignOp::PowAssign => Instruction::Pow,
                            AssignOp::BitAndAssign => Instruction::BitAnd,
                            AssignOp::BitOrAssign => Instruction::BitOr,
                            AssignOp::BitXorAssign => Instruction::BitXor,
                            AssignOp::ShlAssign => Instruction::Shl,
                            AssignOp::ShrAssign => Instruction::Shr,
                            AssignOp::UshrAssign => Instruction::Ushr,
                            _ => Instruction::Nop,
                        };
                        self.emit(instr);
                        self.compile_put_keep(r)?;
                    }
                }
            }
            // (subnet patch) Destructuring assignment: the value stays.
            Expr::DestructureAssign { pattern, value } => {
                self.compile_expr(value)?;
                self.emit(Instruction::Dup);
                // (0023) V8 names the value of an object pattern only.
                self.pattern_src = Some(PatSrc { not_iterable: None, text: Some(v8_text(value)), nested: Some(v8_text(value)) });
                self.compile_assign_pattern(pattern)?;
                self.pattern_src = None;
            }
            Expr::Sequence(exprs) => {
                for (i, e) in exprs.iter().enumerate() {
                    self.compile_expr(e)?;
                    if i < exprs.len() - 1 {
                        self.emit(Instruction::Pop);
                    }
                }
            }
            // (subnet patch) `super.x`: from the home object's prototype.
            Expr::Member { object, property, .. } if is_super(object) => {
                self.emit(Instruction::GetSuper(Some(property.clone())));
            }
            Expr::ComputedMember { object, property, .. } if is_super(object) => {
                self.compile_key(property)?;
                self.emit(Instruction::GetSuper(None));
            }
            Expr::Member {
                object,
                property,
                optional,
                ..
            } => {
                self.compile_expr(object)?;
                // (0024) In a chain, to its end.
                if *optional && self.chain_skips.is_some() {
                    let skip = self.emit(Instruction::JumpIfNullish(0));
                    self.chain_skips.as_mut().expect("a chain").push(skip);
                    self.emit(Instruction::GetProperty(property.clone()));
                } else if *optional {
                    // (subnet patch) `JumpIfNullish` peeks (0011): no `Dup`,
                    // which left the object under the property's value.
                    let skip = self.emit(Instruction::JumpIfNullish(0));
                    self.emit(Instruction::GetProperty(property.clone()));
                    let end = self.emit(Instruction::Jump(0));
                    let nullish = self.current_offset();
                    self.patch_jump(skip, nullish);
                    self.emit(Instruction::Pop);
                    self.emit(Instruction::Push(Constant::Undefined));
                    let after = self.current_offset();
                    self.patch_jump(end, after);
                } else {
                    self.emit(Instruction::GetProperty(property.clone()));
                }
            }
            Expr::ComputedMember {
                object,
                property,
                optional,
                ..
            } => {
                self.compile_expr(object)?;
                if *optional && self.chain_skips.is_some() {
                    let skip = self.emit(Instruction::JumpIfNullish(0));
                    self.chain_skips.as_mut().expect("a chain").push(skip);
                    self.compile_key(property)?;
                    self.emit(Instruction::GetIndex);
                } else if *optional {
                    // (subnet patch) `JumpIfNullish` peeks (0011): no `Dup`,
                    // which left the object under the property's value.
                    let skip = self.emit(Instruction::JumpIfNullish(0));
                    self.compile_key(property)?;
                    self.emit(Instruction::GetIndex);
                    let end = self.emit(Instruction::Jump(0));
                    let nullish = self.current_offset();
                    self.patch_jump(skip, nullish);
                    self.emit(Instruction::Pop);
                    self.emit(Instruction::Push(Constant::Undefined));
                    let after = self.current_offset();
                    self.patch_jump(end, after);
                } else {
                    self.compile_key(property)?;
                    self.emit(Instruction::GetIndex);
                }
            }
            Expr::Call { callee, args, optional, .. } => {
                // Check if this is a super() call
                if let Expr::Ident(name) = callee.as_ref() {
                    if name == "super" {
                        self.compile_args(args)?;
                        self.emit(Instruction::CallSuper(args.len()));
                        // (0024) Then the class's instance fields.
                        if self.field_init {
                            self.emit(Instruction::InitFields);
                            self.emit(Instruction::Pop);
                        }
                        return Ok(());
                    }
                }
                // Check if this is a direct call to an external function
                // (subnet patch) Unless the script binds the name itself.
                if let Expr::Ident(name) = callee.as_ref() {
                    if self.external_functions.contains(name) && !self.binds(name) && !self.script_hides(name) {
                        // Emit args then CallExternal (no callee push needed)
                        self.compile_args(args)?;
                        self.emit(Instruction::CallExternal(name.clone(), args.len()));
                        return Ok(());
                    }
                }
                // Direct call to a global builtin function (parseInt, Number, …),
                // unless shadowed by a local of the same name.
                if let Expr::Ident(name) = callee.as_ref() {
                    if is_global_builtin_fn(name) && !self.binds(name) {
                        self.compile_args(args)?;
                        self.emit(Instruction::CallBuiltin(name.clone(), args.len()));
                        return Ok(());
                    }
                }
                // A method call: its receiver waits on a stack of its own while
                // the arguments run (they may resolve methods themselves).
                let method = matches!(callee.as_ref(), Expr::Member { .. } | Expr::ComputedMember { .. });
                // (subnet patch) `o?.m()`, `o?.[k]()`: when `o` is nullish
                // the call is skipped (and so are its arguments); `f?.()`
                // likewise when `f` is.
                let mut skips = Vec::new();
                match callee.as_ref() {
                    Expr::Member { object, property, optional: true, .. } if !is_super(object) => {
                        self.compile_expr(object)?;
                        let j = self.emit(Instruction::JumpIfNullish(0));
                        self.optional_skip(j, &mut skips);
                        self.emit(Instruction::GetProperty(property.clone()));
                    }
                    Expr::ComputedMember { object, property, optional: true, .. } if !is_super(object) => {
                        self.compile_expr(object)?;
                        let j = self.emit(Instruction::JumpIfNullish(0));
                        self.optional_skip(j, &mut skips);
                        self.compile_key(property)?;
                        self.emit(Instruction::GetIndex);
                    }
                    _ => self.compile_expr(callee)?,
                }
                if *optional {
                    let j = self.emit(Instruction::JumpIfNullish(0));
                    self.optional_skip(j, &mut skips);
                }
                if method {
                    self.emit(Instruction::SaveReceiver);
                }
                self.compile_args_of(args, Some(callee))?;
                if method {
                    self.emit(Instruction::RestoreReceiver);
                } else {
                    // (subnet patch) A plain call has no `this`, whatever
                    // property was read last (`const f = o.m; f()`).
                    self.emit(Instruction::ClearReceiver);
                }
                // (0023) Named as V8 names it, when it is not a function.
                self.emit(Instruction::CallNamed(args.len(), std::sync::Arc::from(v8_callee(callee).as_str())));
                if !skips.is_empty() {
                    let end = self.emit(Instruction::Jump(0));
                    let nullish = self.current_offset();
                    for j in skips {
                        self.patch_jump(j, nullish);
                    }
                    // The nullish value (`JumpIfNullish` peeks) becomes `undefined`.
                    self.emit(Instruction::Pop);
                    self.emit(Instruction::Push(Constant::Undefined));
                    let after = self.current_offset();
                    self.patch_jump(end, after);
                }
            }
            Expr::New { callee, args, .. } => {
                self.compile_expr(callee)?;
                self.compile_args(args)?;
                self.emit(Instruction::ConstructNamed(args.len(), std::sync::Arc::from(v8_text(callee).as_str())));
            }
            Expr::ArrowFunction { func_index } => {
                self.compile_closure(*func_index)?;
            }
            // (subnet patch) A named function expression's name is its own
            // (`const`) binding inside it.
            Expr::FunctionExpr { func_index } => {
                let name = self.defs.get(*func_index).and_then(|f| f.name.clone());
                self.with_own_name(name.as_deref(), |c| c.compile_closure(*func_index))?;
            }
            Expr::Await(expr, pos) => {
                self.compile_expr(expr)?;
                // Emit Await instruction to unwrap Promise objects.
                // External call suspension is already handled by CallExternal
                // before this point — Await only handles internal promise values.
                self.emit(Instruction::Await);
                // (0027) Where it waits, for an error's `stack`.
                if *pos > 0 {
                    self.positions.push((self.instructions.len() as u32 - 1, *pos));
                }
            }
            // (subnet patch) `yield* it`: each of the iterable's values
            // yielded in turn (it was a plain `yield` of the iterable).
            // (0019) As in JavaScript: what the outer generator is resumed
            // with goes to the inner iterator, a `next(v)` as its `next(v)`,
            // a `throw(e)` (caught by a handler around the `yield`) as its
            // `throw(e)`, a `return(v)` as its `return(v)`; the value of
            // `yield*` is what the inner one returned.
            Expr::Yield { value: Some(expr), delegate: true } => {
                self.compile_expr(expr)?;
                // (subnet patch) An async generator delegates to an async
                // generator as it is (its `next()` gives promises).
                self.emit(if self.async_gen { Instruction::GetAsyncIterator(None) } else { Instruction::DelegateIter });
                self.emit(Instruction::Push(Constant::Undefined));
                self.emit(Instruction::Push(Constant::Int(-1)));
                let loop_start = self.current_offset();
                self.emit(Instruction::DelegateCall);
                // (subnet patch) An async generator awaits each result of
                // the inner (async) iterator.
                if self.async_gen {
                    self.emit(Instruction::Await);
                }
                let result = self.emit(Instruction::DelegateResult(0));
                // (subnet patch) A sync iterator's values awaited, as
                // JavaScript's async wrapper of it does.
                if self.async_gen {
                    self.emit(Instruction::AwaitUnlessAsync);
                }
                let setup = self.emit(Instruction::SetupFinally(0));
                self.emit(Instruction::Yield);
                self.emit(Instruction::EndTry);
                self.emit(Instruction::Push(Constant::Int(-1)));
                self.emit(Instruction::Jump(loop_start));
                // A `throw()` or `return()` at the `yield`: the value, and how.
                let handler = self.current_offset();
                self.patch_jump(setup, handler);
                self.emit(Instruction::Jump(loop_start));
                let end = self.current_offset();
                self.patch_jump(result, end);
            }
            Expr::Yield { value, delegate: _ } => {
                // Compile the yielded value (or undefined if none)
                match value {
                    Some(expr) => self.compile_expr(expr)?,
                    None => {
                        self.emit(Instruction::Push(Constant::Undefined));
                    }
                }
                // (subnet patch) An async generator awaits what it yields.
                if self.async_gen {
                    self.emit(Instruction::Await);
                }
                // Yield instruction: suspends the generator, pops value, pushes received value on resume
                self.emit(Instruction::Yield);
            }
            // (0036) The host's name in the program's own code: what the
            // global object has of it (`undefined` if nothing).
            Expr::TypeOf(operand) if matches!(operand.as_ref(), Expr::Ident(n) if self.script_hides(n)) => {
                let Expr::Ident(n) = operand.as_ref() else { unreachable!() };
                self.emit(Instruction::LoadGlobalObjectIfAny(n.clone()));
                self.emit(Instruction::TypeOf);
            }
            // (subnet patch) A name declared nowhere is `"undefined"`, not an error.
            Expr::TypeOf(operand) if matches!(operand.as_ref(), Expr::Ident(n) if n != "this" && self.resolve_local(n).is_none() && self.resolve_upvalue(n).is_none()) => {
                let Expr::Ident(n) = operand.as_ref() else { unreachable!() };
                self.emit(Instruction::TypeOfGlobal(n.clone()));
            }
            Expr::TypeOf(operand) => {
                self.compile_expr(operand)?;
                self.emit(Instruction::TypeOf);
            }
            Expr::ClassExpr {
                name,
                super_class,
                constructor,
                members,
                inferred,
                span,
            } => {
                // (subnet patch) Its name is its own (`const`) binding inside.
                // (0025) An anonymous one is named by where it stands.
                self.with_brand(members, |c| {
                    c.with_own_name_then(
                        name.as_deref(),
                        |c| c.compile_class(name.as_deref().or(inferred.as_deref()), super_class.as_deref(), constructor.as_deref(), members, (span.start, span.end)),
                        |c| c.compile_class_statics(members),
                    )
                })?;
            }
            Expr::InitFields => {
                self.emit(Instruction::InitFields);
            }
            // (0024) An optional chain: its `?.`s jump to its end.
            Expr::Chain(inner) => {
                let outer = self.chain_skips.replace(Vec::new());
                let r = self.compile_expr(inner);
                let skips = std::mem::replace(&mut self.chain_skips, outer).unwrap_or_default();
                r?;
                if !skips.is_empty() {
                    let end = self.emit(Instruction::Jump(0));
                    let nullish = self.current_offset();
                    for j in skips {
                        self.patch_jump(j, nullish);
                    }
                    // The nullish value (`JumpIfNullish` peeks) becomes `undefined`.
                    self.emit(Instruction::Pop);
                    self.emit(Instruction::Push(Constant::Undefined));
                    let after = self.current_offset();
                    self.patch_jump(end, after);
                }
            }
            // (0024) `delete o.k`, `delete o[k]`.
            Expr::Delete(target) => match target.as_ref() {
                Expr::Member { object, property, .. } => {
                    self.compile_expr(object)?;
                    self.emit(Instruction::Push(Constant::String(property.clone())));
                    self.emit(Instruction::DeleteProperty);
                }
                Expr::ComputedMember { object, property, .. } => {
                    self.compile_expr(object)?;
                    self.compile_key(property)?;
                    self.emit(Instruction::DeleteProperty);
                }
                other => {
                    self.compile_expr(other)?;
                    self.emit(Instruction::Pop);
                    self.emit(Instruction::Push(Constant::Bool(true)));
                }
            },
            // (0024) What `for (k in o)` visits.
            Expr::ForInKeys(object) => {
                self.compile_expr(object)?;
                self.emit(Instruction::ForInKeys);
            }
            // (0024) A private name: its symbol.
            Expr::PrivateName(key) => self.emit_private(key),
            Expr::NewTarget => {
                self.emit(Instruction::NewTarget);
            }
        }
        Ok(())
    }

    /// (0024) A class: its members' keys and methods pushed in source order
    /// (each computed key evaluated in its turn, a computed field's kept
    /// for its initializer), its constructor (running the instance fields'
    /// initializer first, or after `super(…)` in a derived class) and that
    /// initializer; `CreateClass` makes it of them.
    fn compile_class(
        &mut self,
        name: Option<&str>,
        super_class: Option<&Expr>,
        constructor: Option<&FunctionDef>,
        members: &[ClassMember],
        span: (u32, u32),
    ) -> Result<()> {
        let class_name = name.unwrap_or("").to_string();

        // Push super class if present
        if let Some(sc) = super_class {
            self.compile_expr(sc)?;
        }

        let mut slots = Vec::new();
        for m in members {
            match &m.kind {
                ClassMemberKind::Method(cm) => {
                    match (&cm.private, &cm.key_expr) {
                        (Some(k), _) => self.emit_private(k),
                        (None, Some(k)) => self.compile_key(k)?,
                        (None, None) => {
                            self.emit(Instruction::Push(Constant::String(cm.name.clone())));
                        }
                    }
                    let compiled = self.compile_function_def(&cm.func)?;
                    let func_idx = {
                        let mut t = self.functions.borrow_mut();
                        t.push(compiled);
                        t.len() - 1
                    };
                    self.emit(Instruction::CreateClosure(func_idx));
                    slots.push(ClassSlot::Method { kind: cm.kind, is_static: m.is_static });
                }
                ClassMemberKind::Field { key: ClassKey::Computed(k), .. } => {
                    self.compile_key(k)?;
                    slots.push(ClassSlot::FieldKey);
                }
                _ => {}
            }
        }

        // (0024) Where the constructor defines them: first (after `super(…)`
        // in a derived class), or where it says (TypeScript's parameter
        // properties come first).
        let has_fields = members.iter().any(|m| !m.is_static && matches!(m.kind, ClassMemberKind::Field { .. }))
            && !constructor.is_some_and(|c| c.body.iter().any(|s| matches!(s, Statement::Expression { expr: Expr::InitFields, .. })));
        let has_instance_fields = members.iter().any(|m| !m.is_static && matches!(m.kind, ClassMemberKind::Field { .. }));
        let derived = super_class.is_some();
        // Push constructor closure (or undefined if none)
        if let Some(ctor) = constructor {
            let compiled = self.compile_function_def_with(
                ctor,
                &mut |c| {
                    if has_fields && !derived {
                        c.emit(Instruction::InitFields);
                        c.emit(Instruction::Pop);
                    }
                    Ok(())
                },
                has_fields && derived,
            )?;
            let func_idx = {
                let mut t = self.functions.borrow_mut();
                t.push(compiled);
                t.len() - 1
            };
            self.emit(Instruction::CreateClosure(func_idx));
        } else {
            self.emit(Instruction::Push(Constant::Undefined));
        }

        // (0024) The instance fields' initializer.
        if has_instance_fields {
            self.compile_initializer(members, false)?;
        } else {
            self.emit(Instruction::Push(Constant::Undefined));
        }

        self.emit(Instruction::CreateClass {
            name: class_name,
            slots,
            has_super: super_class.is_some(),
            span,
        });

        Ok(())
    }

    /// (0024) A function (made where the class is) defining the instance
    /// fields (`statics`: the static fields, and running the static
    /// blocks) in source order on its `this`.
    fn compile_initializer(&mut self, members: &[ClassMember], statics: bool) -> Result<()> {
        let def = FunctionDef {
            name: Some(if statics { "<static_initializer>" } else { "<instance_members_initializer>" }.to_string()),
            params: Vec::new(),
            body: Vec::new(),
            is_async: false,
            is_generator: false,
            is_arrow: false,
            span: Span { start: 0, end: 0 },
            is_method: true,
            inferred_name: None,
            uses_arguments: false,
            computed_prefix: None,
            guessed_name: None,
        };
        let compiled = self.compile_function_def_with(
            &def,
            &mut |c| {
                let mut computed = 0;
                for m in members {
                    match &m.kind {
                        ClassMemberKind::Field { key, value } => {
                            let i = computed;
                            if matches!(key, ClassKey::Computed(_)) {
                                computed += 1;
                            }
                            if m.is_static != statics {
                                continue;
                            }
                            c.emit(Instruction::LoadThis);
                            match key {
                                ClassKey::Name(n) => {
                                    c.emit(Instruction::Push(Constant::String(n.clone())));
                                }
                                ClassKey::Private(k) => c.emit_private(k),
                                ClassKey::Computed(_) => {
                                    c.emit(Instruction::FieldKey(i));
                                }
                            }
                            match value {
                                Some(v) => c.compile_expr(v)?,
                                None => {
                                    c.emit(Instruction::Push(Constant::Undefined));
                                }
                            }
                            c.emit(Instruction::DefineField);
                        }
                        ClassMemberKind::StaticBlock(body) if statics => c.compile_block(body)?,
                        _ => {}
                    }
                }
                Ok(())
            },
            false,
        )?;
        let func_idx = {
            let mut t = self.functions.borrow_mut();
            t.push(compiled);
            t.len() - 1
        };
        self.emit(Instruction::CreateClosure(func_idx));
        Ok(())
    }

    /// (0024) The class on top's static fields and blocks, run in source
    /// order with the class as `this` (it stays on top).
    fn compile_class_statics(&mut self, members: &[ClassMember]) -> Result<()> {
        if !members.iter().any(|m| m.is_static && matches!(m.kind, ClassMemberKind::Field { .. } | ClassMemberKind::StaticBlock(_))) {
            return Ok(());
        }
        self.emit(Instruction::Dup);
        self.compile_initializer(members, true)?;
        self.emit(Instruction::RunStaticInit);
        self.emit(Instruction::Pop);
        Ok(())
    }

    /// (0024) A `?.`'s jump `j`: to the end of the chain being compiled,
    /// else to the end of the call (`local`).
    fn optional_skip(&mut self, j: usize, local: &mut Vec<usize>) {
        match self.chain_skips.as_mut() {
            Some(c) => c.push(j),
            None => local.push(j),
        }
    }

    /// (subnet patch) A member assignment's object, which `SetProperty`
    /// and `SetIndex` push back. (0021) Dropped: it was stored back where it
    /// came from (`o.a.b = 1` assigned `o.a` again, running a setter, or
    /// failing for a getter, or a `const`); arrays, objects and functions
    /// are references, changed in place.
    fn compile_store_parent(&mut self, _object: &Expr) -> Result<()> {
        self.emit(Instruction::Pop);
        Ok(())
    }

    /// (subnet patch) Evaluate what an assignment's target refers to before
    /// its value is: a member's object (and key) pushed.
    fn compile_ref(&mut self, target: &Expr) -> Result<Ref> {
        self.compile_ref_with(target, false)
    }

    /// (0024) As `compile_ref`; `twice`: a computed key converted when it
    /// is read and again when it is assigned, not before (as V8 does for
    /// `o[k] += v` and `o[k]++`).
    fn compile_ref_with(&mut self, target: &Expr, twice: bool) -> Result<Ref> {
        Ok(match target {
            Expr::ComputedMember { object, property, .. } if twice && !is_super(object) => {
                self.compile_expr(object)?;
                self.compile_expr(property)?;
                Ref::IndexTwice
            }
            Expr::Ident(name) if name != "this" => Ref::Name(name.clone()),
            Expr::Member { object, property, .. } if !is_super(object) => {
                self.compile_expr(object)?;
                Ref::Prop(property.clone())
            }
            Expr::ComputedMember { object, property, .. } if !is_super(object) => {
                self.compile_expr(object)?;
                self.compile_key(property)?;
                Ref::Index
            }
            other => Ref::Other(other.clone()),
        })
    }

    /// (subnet patch) The current value of the reference (kept under it).
    fn compile_get_ref(&mut self, r: &Ref) -> Result<()> {
        match r {
            Ref::Name(n) => self.emit_load(n),
            Ref::Prop(p) => {
                self.emit(Instruction::Dup);
                self.emit(Instruction::GetProperty(p.clone()));
            }
            Ref::Index => {
                self.emit(Instruction::Dup2);
                self.emit(Instruction::GetIndex);
            }
            Ref::IndexTwice => {
                self.emit(Instruction::Dup2);
                self.emit(Instruction::ToPropertyKey);
                self.emit(Instruction::GetIndex);
            }
            Ref::Other(e) => self.compile_expr(e)?,
        }
        Ok(())
    }

    /// (subnet patch) Assign the value on top to the reference under it
    /// (consuming both).
    fn compile_put(&mut self, r: Ref) -> Result<()> {
        match r {
            Ref::Name(n) => self.emit_store(&n),
            Ref::Prop(p) => {
                self.emit(Instruction::Rotate(2));
                self.emit(Instruction::SetProperty(p));
                self.emit(Instruction::Pop);
            }
            Ref::Index => {
                self.emit(Instruction::Rotate(3));
                self.emit(Instruction::SetIndex);
                self.emit(Instruction::Pop);
            }
            Ref::IndexTwice => {
                self.emit(Instruction::Rotate(3));
                self.emit(Instruction::ToPropertyKey);
                self.emit(Instruction::SetIndex);
                self.emit(Instruction::Pop);
            }
            Ref::Other(e) => self.compile_store(&e)?,
        }
        Ok(())
    }

    /// (subnet patch) As `compile_put`, the value staying on top.
    fn compile_put_keep(&mut self, r: Ref) -> Result<()> {
        self.emit(Instruction::Dup);
        match r {
            Ref::Prop(_) => {
                self.emit(Instruction::Rotate(3));
            }
            Ref::Index | Ref::IndexTwice => {
                self.emit(Instruction::Rotate(4));
            }
            _ => {}
        }
        self.compile_put(r)
    }

    /// (subnet patch) As `compile_put`, for the value on top, with one
    /// between it and the reference staying (a postfix update's old value).
    fn compile_put_under(&mut self, r: Ref) -> Result<()> {
        match r {
            Ref::Prop(_) => {
                self.emit(Instruction::Rotate(3));
                self.emit(Instruction::Rotate(3));
            }
            Ref::Index | Ref::IndexTwice => {
                self.emit(Instruction::Rotate(4));
                self.emit(Instruction::Rotate(4));
            }
            _ => {}
        }
        match r {
            Ref::Prop(p) => {
                self.emit(Instruction::SetProperty(p));
                self.emit(Instruction::Pop);
            }
            Ref::Index => {
                self.emit(Instruction::SetIndex);
                self.emit(Instruction::Pop);
            }
            Ref::IndexTwice => {
                self.emit(Instruction::ToPropertyKey);
                self.emit(Instruction::SetIndex);
                self.emit(Instruction::Pop);
            }
            Ref::Name(n) => self.emit_store(&n),
            Ref::Other(e) => self.compile_store(&e)?,
        }
        Ok(())
    }

    /// (subnet patch) Drop the reference under the value on top.
    fn drop_ref(&mut self, r: &Ref) {
        let n = match r {
            Ref::Prop(_) => 1,
            Ref::Index | Ref::IndexTwice => 2,
            _ => 0,
        };
        if n > 0 {
            self.emit(Instruction::Rotate(n + 1));
        }
        for _ in 0..n {
            self.emit(Instruction::Pop);
        }
    }

    fn compile_store(&mut self, target: &Expr) -> Result<()> {
        match target {
            Expr::Ident(name) if name == "this" => {
                self.emit(Instruction::StoreThis);
            }
            Expr::Ident(name) => {
                self.emit_store(name);
            }
            // (subnet patch) `super.x = v`: on `this` (or a setter up the chain).
            Expr::Member { object, property, .. } if is_super(object) => {
                self.emit(Instruction::SetSuper(Some(property.clone())));
            }
            Expr::ComputedMember { object, property, .. } if is_super(object) => {
                self.compile_key(property)?;
                self.emit(Instruction::SetSuper(None));
            }
            Expr::Member {
                object, property, ..
            } => {
                self.compile_expr(object)?;
                self.emit(Instruction::SetProperty(property.clone()));
                // SetProperty pushes the modified object back — store it to the parent
                self.compile_store_parent(object)?;
            }
            Expr::ComputedMember {
                object, property, ..
            } => {
                self.compile_expr(object)?;
                self.compile_key(property)?;
                self.emit(Instruction::SetIndex);
                // SetIndex pushes the modified object back — store it to the parent
                self.compile_store_parent(object)?;
            }
            _ => {
                return Err(ZapcodeError::CompileError(
                    "invalid assignment target".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// (subnet patch) What an assignment's target refers to, its object (and
/// key) evaluated onto the stack first, as JavaScript evaluates them.
enum Ref {
    Name(String),
    Prop(String),
    Index,
    /// (0024) Its key converted when read and again when assigned.
    IndexTwice,
    /// `this`, `super.x`: assigned as before (`compile_store`).
    Other(Expr),
}

/// (0023) An expression as V8 writes it in an error's message (its
/// "call printer"): names, literals, members, calls (`f(...)`), operators
/// in parentheses, literals of arrays and objects; what it does not write
/// is `(intermediate value)`.
fn v8_text(e: &Expr) -> String {
    const IV: &str = "(intermediate value)";
    match e {
        Expr::Ident(n) => n.clone(),
        Expr::UndefinedLit => "undefined".to_string(),
        Expr::NullLit => "null".to_string(),
        Expr::BoolLit(b) => b.to_string(),
        Expr::NumberLit(n) => crate::value::Value::Float(*n).to_js_string(),
        Expr::StringLit(s) => format!("\"{s}\""),
        Expr::TemplateLit { quasis, exprs } if exprs.is_empty() => format!("\"{}\"", quasis.concat()),
        // (0024) V8 writes a template literal as its substitutions only.
        Expr::TemplateLit { exprs, .. } => exprs.iter().map(v8_text).collect(),
        Expr::Array(items) => {
            let items: Vec<String> = items
                .iter()
                .map(|i| match i {
                    None => IV.to_string(),
                    Some(Expr::Spread(x)) => format!("(...{})", v8_text(x)),
                    Some(x) => v8_text(x),
                })
                .collect();
            format!("[{}]", items.join(","))
        }
        Expr::Object(props) => format!("{{{}}}", IV.repeat(props.len())),
        // Numbers' arithmetic V8 has folded.
        Expr::Binary { op: op @ (BinOp::Add | BinOp::Sub | BinOp::Mul), left, right } if matches!((left.as_ref(), right.as_ref()), (Expr::NumberLit(_), Expr::NumberLit(_))) => {
            let (Expr::NumberLit(a), Expr::NumberLit(b)) = (left.as_ref(), right.as_ref()) else { unreachable!() };
            let n = match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                _ => a * b,
            };
            crate::value::Value::Float(n).to_js_string()
        }
        Expr::Binary { op, left, right } => format!("({} {} {})", v8_text(left), bin_op_text(*op), v8_text(right)),
        Expr::Logical { op, left, right } => {
            let op = match op {
                LogicalOp::And => "&&",
                LogicalOp::Or => "||",
                LogicalOp::NullishCoalescing => "??",
            };
            format!("({} {op} {})", v8_text(left), v8_text(right))
        }
        Expr::Sequence(xs) => format!("({})", xs.iter().map(v8_text).collect::<Vec<_>>().join(" , ")),
        Expr::Unary { op: UnaryOp::Neg, operand } if matches!(operand.as_ref(), Expr::NumberLit(_)) => format!("-{}", v8_text(operand)),
        Expr::Unary { op, operand } => {
            let op = match op {
                UnaryOp::Neg => "-",
                UnaryOp::Not => "!",
                UnaryOp::BitNot => "~",
                UnaryOp::Void => "void ",
                UnaryOp::Plus => "+",
            };
            format!("({op}{})", v8_text(operand))
        }
        Expr::TypeOf(x) => format!("(typeof {})", v8_text(x)),
        Expr::Conditional { .. } => IV.repeat(3),
        Expr::Chain(e) => v8_text(e),
        Expr::Member { optional: true, .. } | Expr::ComputedMember { optional: true, .. } => IV.to_string(),
        Expr::Member { object, property, .. } => format!("{}.{property}", v8_text(object)),
        Expr::ComputedMember { object, property, .. } => match property.as_ref() {
            Expr::StringLit(k) => format!("{}.{k}", v8_text(object)),
            Expr::TemplateLit { quasis, exprs } if exprs.is_empty() => format!("{}.{}", v8_text(object), quasis.concat()),
            p => format!("{}[{}]", v8_text(object), v8_text(p)),
        },
        Expr::Call { callee, .. } => format!("{}(...)", v8_callee(callee)),
        _ => IV.to_string(),
    }
}

/// (0023) A call's callee as V8 writes it (`o?.m` too).
fn v8_callee(e: &Expr) -> String {
    match e {
        Expr::Member { object, property, optional: true, .. } => format!("{}?.{property}", v8_text(object)),
        other => v8_text(other),
    }
}

/// (0023) V8's message for iterating `e` when it is not iterable.
fn not_iterable_msg(e: &Expr) -> String {
    match e {
        Expr::Call { callee, .. } => format!("{} is not a function or its return value is not iterable", v8_callee(callee)),
        Expr::New { callee, .. } => format!("{} is not a function or its return value is not iterable", v8_text(callee)),
        other => format!("{} is not iterable", v8_text(other)),
    }
}

fn bin_op_text(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::Pow => "**",
        BinOp::Eq => "==",
        BinOp::Neq => "!=",
        BinOp::StrictEq => "===",
        BinOp::StrictNeq => "!==",
        BinOp::Lt => "<",
        BinOp::Lte => "<=",
        BinOp::Gt => ">",
        BinOp::Gte => ">=",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
        BinOp::Ushr => ">>>",
        BinOp::In => "in",
        BinOp::InstanceOf => "instanceof",
    }
}

/// (subnet patch) `super`, as the object of a member expression.
fn is_super(e: &Expr) -> bool {
    matches!(e, Expr::Ident(n) if n == "super")
}

/// (subnet patch) The names `stmt` puts in the scope of the function (or
/// program) it is in, not looking inside the functions it makes: at the top
/// (`top`) every declaration; in blocks, `var`s and function declarations
/// (`let`, `const` and classes there are the block's).
fn function_scope_names(stmt: &Statement, defs: &[FunctionDef], top: bool, out: &mut Vec<String>) {
    let nested = |stmts: &[Statement], out: &mut Vec<String>| {
        for s in stmts {
            function_scope_names(s, defs, false, out);
        }
    };
    match stmt {
        Statement::VariableDecl { kind, declarations, .. } => {
            if top || matches!(kind, VarKind::Var) {
                for d in declarations {
                    assign_target_names(&d.pattern, out);
                }
            }
        }
        // (subnet patch) A function declared in a block is the block's.
        Statement::FunctionDecl { func_index, .. } => {
            if top {
                if let Some(name) = defs.get(*func_index).and_then(|f| f.name.clone()) {
                    out.push(name);
                }
            }
        }
        Statement::ClassDecl { name, .. } => {
            if top {
                out.push(name.clone())
            }
        }
        Statement::If { consequent, alternate, .. } => {
            nested(consequent, out);
            if let Some(alt) = alternate {
                nested(alt, out);
            }
        }
        Statement::While { body, .. } | Statement::DoWhile { body, .. } | Statement::Block { body, .. } => {
            nested(body, out)
        }
        Statement::Labeled { body, .. } => function_scope_names(body, defs, false, out),
        Statement::For { init, body, .. } => {
            if let Some(init) = init {
                function_scope_names(init, defs, false, out);
            }
            nested(body, out);
        }
        Statement::ForOf { binding, body, is_var, .. } => {
            if *is_var {
                match binding {
                    ForBinding::Ident(name) => out.push(name.clone()),
                    ForBinding::Destructure(p) => param_pattern_names(p, out),
                    ForBinding::Assign(_) => {}
                }
            }
            nested(body, out)
        }
        Statement::TryCatch { try_body, catch_body, finally_body, .. } => {
            nested(try_body, out);
            nested(catch_body, out);
            if let Some(f) = finally_body {
                nested(f, out);
            }
        }
        Statement::Switch { cases, .. } => {
            for c in cases {
                nested(&c.consequent, out);
            }
        }
        Statement::Expression { .. }
        | Statement::Return { .. }
        | Statement::Throw { .. }
        | Statement::Break { .. }
        | Statement::Continue { .. } => {}
    }
}

/// (subnet patch) The block-scoped names a statement directly in a block
/// declares: `let`, `const`, classes.
fn lexical_names(stmt: &Statement, out: &mut Vec<String>) {
    match stmt {
        Statement::VariableDecl { kind, declarations, .. } if !matches!(kind, VarKind::Var) => {
            for d in declarations {
                assign_target_names(&d.pattern, out);
            }
        }
        Statement::ClassDecl { name, .. } => out.push(name.clone()),
        _ => {}
    }
}

/// (subnet patch) The names a `const` declaration (directly in a block)
/// declares.
fn const_names(stmt: &Statement, out: &mut Vec<String>) {
    if let Statement::VariableDecl { kind: VarKind::Const, declarations, .. } = stmt {
        for d in declarations {
            assign_target_names(&d.pattern, out);
        }
    }
}

fn assign_target_names(t: &AssignTarget, out: &mut Vec<String>) {
    match t {
        AssignTarget::Ident(name) | AssignTarget::Rest(name) => out.push(name.clone()),
        AssignTarget::ObjectDestructure(fields) => field_names(fields, out),
        AssignTarget::Pattern(p) => param_pattern_names(p, out),
        AssignTarget::ArrayDestructure(elems) => elems.iter().flatten().for_each(|e| assign_target_names(e, out)),
    }
}

fn param_pattern_names(p: &ParamPattern, out: &mut Vec<String>) {
    match p {
        ParamPattern::Ident(name) | ParamPattern::Rest(name) => out.push(name.clone()),
        ParamPattern::ObjectDestructure(fields) => field_names(fields, out),
        ParamPattern::ArrayDestructure(elems) => elems.iter().flatten().for_each(|e| param_pattern_names(e, out)),
        ParamPattern::DefaultValue { pattern, .. } => param_pattern_names(pattern, out),
    }
}

fn field_names(fields: &[DestructureField], out: &mut Vec<String>) {
    for f in fields {
        match &f.pattern {
            Some(p) => param_pattern_names(p, out),
            None => out.push(f.alias.clone().unwrap_or_else(|| f.key.clone())),
        }
    }
}

pub fn compile(program: &Program) -> Result<CompiledProgram> {
    compile_with_externals(program, HashSet::new())
}

pub fn compile_with_externals(
    program: &Program,
    external_functions: HashSet<String>,
) -> Result<CompiledProgram> {
    let mut out = compile_alone(program, external_functions)?;
    // (0023) `Array.fromAsync`'s body, (0024) in every program: it may be
    // reached by a computed name (`Array['from' + 'Async']`) too.
    out.functions.push(from_async_function()?);
    // (0028) The generic array methods (for proxies of arrays).
    out.functions.extend(array_generic_functions()?);
    Ok(out)
}

/// (0032) A host's module compiled alone, once per text (every run of a
/// process has the same): `(function (params) {` its source `\n})`, its
/// functions (indices from 0, offsets in `text`), which of them is the
/// wrapper, and where the source starts in `text`.
pub struct HostCompiled {
    pub text: std::sync::Arc<str>,
    pub functions: Vec<CompiledFunction>,
    pub wrapper: usize,
    pub body: u32,
}

/// (0032) `HostCompiled` of a module's source, the wrapper taking `params`
/// (`a, b`), for a program whose top level has `top` (what the module's
/// code names of it, it captures as a function written there would).
pub fn compile_host_module(params: &str, source: &str, top: &[(String, usize)]) -> Result<std::sync::Arc<HostCompiled>> {
    use std::sync::{Arc, Mutex, OnceLock};
    type Key = (String, String, Vec<(String, usize)>);
    static CACHE: OnceLock<Mutex<HashMap<Key, Arc<HostCompiled>>>> = OnceLock::new();
    let key = (params.to_string(), source.to_string(), top.to_vec());
    if let Some(c) = CACHE.get_or_init(Default::default).lock().ok().and_then(|m| m.get(&key).cloned()) {
        return Ok(c);
    }
    let head = format!("(function ({params}) {{");
    let text = format!("{head}{source}\n}})");
    // (0033) On a thread of its own, with room for node's deepest
    // expressions (a debug build's lowering takes kilobytes a level): once
    // per process.
    let compiled = std::thread::scope(|s| {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn_scoped(s, || -> Result<CompiledProgram> {
                let program = crate::parser::parse_host_module(&text)?;
                compile_within(&program, HashSet::new(), top)
            })
            .map_err(|e| ZapcodeError::CompileError(format!("a host's module: {e}")))?
            .join()
            .map_err(|_| ZapcodeError::CompileError("a host's module failed to compile".to_string()))?
    });
    let mut compiled = compiled?;
    // node's own code has no guessed names in its frames (its builtins'
    // snapshot keeps none): a function there is named by its `name` alone.
    for f in &mut compiled.functions {
        f.guessed_name = None;
    }
    let wrapper = compiled
        .instructions
        .iter()
        .find_map(|i| match i {
            Instruction::CreateClosure(k) => Some(*k),
            _ => None,
        })
        .ok_or_else(|| ZapcodeError::CompileError("a host's module made no function".to_string()))?;
    let made = Arc::new(HostCompiled { text: Arc::from(text.as_str()), functions: compiled.functions, wrapper, body: head.len() as u32 });
    if let Ok(mut m) = CACHE.get_or_init(Default::default).lock() {
        m.insert(key, made.clone());
    }
    Ok(made)
}

/// (0032) A host module's function moved into a program whose table has
/// `functions` entries before it and whose source has `offset` bytes
/// before its text.
pub fn relocate(mut f: CompiledFunction, functions: usize, offset: u32) -> CompiledFunction {
    if f.span != (0, 0) {
        f.span = (f.span.0 + offset, f.span.1 + offset);
    }
    for p in &mut f.positions {
        p.1 += offset;
    }
    for i in &mut f.instructions {
        match i {
            Instruction::CreateClosure(k) | Instruction::CreateGenerator(k) => *k += functions,
            Instruction::CreateClass { span, .. } if *span != (0, 0) => *span = (span.0 + offset, span.1 + offset),
            // A tagged template's site: unique in the program.
            Instruction::TemplateObject { site, .. } => *site += offset as usize,
            _ => {}
        }
    }
    f
}

/// (0028) What the generic array methods' functions are named among a
/// program's (no script's function can have such a name): `push` is
/// `"\u{1}push"`, typed arrays' `map` `"\u{1}typedMap"`.
pub const ARRAY_GENERIC_PREFIX: &str = "\u{1}";

/// (0028) The functions `src/vm/js/array_generic.js` has, in its order.
pub const ARRAY_GENERIC: &[&str] = &[
    "push", "pop", "shift", "unshift", "splice", "reverse", "fill", "copyWithin", "sort", "forEach", "map", "filter", "some", "every", "find", "findIndex", "findLast", "findLastIndex", "reduce", "reduceRight", "indexOf", "lastIndexOf", "includes", "at", "join", "typedMap", "typedFilter", "typedSlice",
    "typedSubarray", "typedFrom", "typedOf", "toLocaleString", "sortCompareDefault",
];
/// (0028) The array methods among them that only read: used for proxies
/// alone (the VM reads other objects on a copy, which no trap tells apart).
pub const ARRAY_GENERIC_READERS: &[&str] = &["forEach", "map", "filter", "some", "every", "find", "findIndex", "findLast", "findLastIndex", "reduce", "reduceRight", "indexOf", "lastIndexOf", "includes", "at", "join"];

/// (0028) Whether `method` is an array method of `ARRAY_GENERIC`.
pub fn is_array_generic(method: &str) -> bool {
    ARRAY_GENERIC.contains(&method) && !method.starts_with("typed") && method != "sortCompareDefault"
}

/// (0028) A program as a snapshot keeps it: without the generic array
/// methods' functions (the last in its table, the same in every program).
pub(crate) fn without_builtin_functions(p: &CompiledProgram) -> CompiledProgram {
    let n = p.functions.len();
    let k = ARRAY_GENERIC.len();
    let generic = |f: &CompiledFunction| f.name.as_deref().is_some_and(|m| m.starts_with(ARRAY_GENERIC_PREFIX));
    let tail = n >= k && p.functions[n - k..].iter().all(generic);
    let mut q = p.clone();
    if tail {
        q.functions.truncate(n - k);
        return q;
    }
    // (0032) Host modules loaded after them: each left as its name alone,
    // where it is.
    for f in q.functions.iter_mut().filter(|f| generic(f)) {
        f.instructions = Vec::new();
        f.params = Vec::new();
        f.local_names = Vec::new();
    }
    q
}

/// (0028) A program from a snapshot, its generic array methods again.
pub(crate) fn with_builtin_functions(mut p: CompiledProgram) -> Result<CompiledProgram> {
    let generic = |f: &CompiledFunction| f.name.as_deref().is_some_and(|m| m.starts_with(ARRAY_GENERIC_PREFIX));
    if !p.functions.iter().any(generic) {
        p.functions.extend(array_generic_functions()?);
        return Ok(p);
    }
    // (0032) Those left as their names (see `without_builtin_functions`).
    if p.functions.iter().any(|f| generic(f) && f.instructions.is_empty()) {
        let all = array_generic_functions()?;
        for f in p.functions.iter_mut().filter(|f| generic(f) && f.instructions.is_empty()) {
            if let Some(g) = all.iter().find(|g| g.name == f.name) {
                *f = g.clone();
            }
        }
    }
    Ok(p)
}

fn array_generic_functions() -> Result<Vec<CompiledFunction>> {
    static COMPILED: std::sync::OnceLock<Vec<CompiledFunction>> = std::sync::OnceLock::new();
    if let Some(f) = COMPILED.get() {
        return Ok(f.clone());
    }
    let program = crate::parser::parse(include_str!("../vm/js/array_generic.js"))?;
    let mut fs = compile_alone(&program, HashSet::new())?.functions;
    for f in &mut fs {
        if !f.captures.is_empty() {
            return Err(ZapcodeError::CompileError("a generic array method makes a closure".to_string()));
        }
        f.name = f.name.as_ref().map(|n| format!("{ARRAY_GENERIC_PREFIX}{n}"));
        f.span = (0, 0);
        f.positions = Vec::new();
    }
    if fs.len() != ARRAY_GENERIC.len() {
        return Err(ZapcodeError::CompileError("the generic array methods did not compile alone".to_string()));
    }
    Ok(COMPILED.get_or_init(|| fs).clone())
}

/// The program's own functions only.
fn compile_alone(program: &Program, external_functions: HashSet<String>) -> Result<CompiledProgram> {
    compile_within(program, external_functions, &[])
}

/// (0032) As `compile_alone`, its top level having `top`'s bindings at
/// their slots already (a host module's, compiled for a program's top level).
fn compile_within(program: &Program, external_functions: HashSet<String>, top: &[(String, usize)]) -> Result<CompiledProgram> {
    let mut compiler = Compiler::new(external_functions);
    compiler.host_globals = !top.is_empty();
    compiler.script_span = program.script_span;
    for (n, slot) in top {
        while compiler.locals.len() <= *slot {
            compiler.locals.push(String::new());
        }
        compiler.locals[*slot] = n.clone();
        compiler.local_indices.insert(n.clone(), *slot);
    }
    compiler.compile_program(program)?;
    // (0032) A host module sees the prelude's top level, not the module the
    // program's own code is (whose names may be the same: an `import`'s).
    let mut own: Vec<String> = Vec::new();
    if program.script_from > 0 {
        for st in &program.body[program.script_from.min(program.body.len())..] {
            lexical_names(st, &mut own);
            function_scope_names(st, &program.functions, true, &mut own);
        }
    }
    let mut top_slots: Vec<(String, usize)> = compiler.local_indices.iter().filter(|(n, _)| !own.contains(n)).map(|(n, i)| (n.clone(), *i)).collect();
    top_slots.sort_by_key(|(_, i)| *i);
    let functions = compiler.functions.take();
    Ok(CompiledProgram {
        instructions: compiler.instructions,
        functions,
        local_names: compiler.locals,
        source: std::sync::Arc::from(program.source.as_str()),
        var_names: compiler.var_names,
        // (0032) The prelude's (the program's own module's are not globals).
        lexical_names: program.body[..if program.script_from > 0 { program.script_from.min(program.body.len()) } else { program.body.len() }].iter().fold(Vec::new(), |mut v, s| {
            lexical_names(s, &mut v);
            v
        }),
        positions: sorted_positions(compiler.positions),
        origin: None,
        report: None,
        host_modules: Vec::new(),
        files: Vec::new(),
        top_slots,
        script_span: program.script_span,
        host_names: std::sync::OnceLock::new(),
    })
}

/// (0026) Positions by instruction.
fn sorted_positions(mut p: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    p.sort_by_key(|(ip, _)| *ip);
    p
}

/// (0023) The name `Array.fromAsync`'s body has among a program's
/// functions (no script's function can have it).
pub const FROM_ASYNC: &str = "Array.fromAsync";

/// (0023) `Array.fromAsync(items, mapfn, thisArg)` as an `async` function
/// of the program, so it awaits (and its `next()`s and `mapfn` may make
/// tool calls) as a script's would, in JavaScript's order: an async or sync
/// iterable stepped by `for await`, an array-like item by item, each item
/// (sync ones and array-likes') and each `mapfn` result awaited. The VM
/// decides `iterable`, and the `error` to reject with (a `mapfn` that is no
/// function, `items` that is `null` or `undefined`); `mapfn` is a function
/// or `undefined`. It names nothing
/// global, so a script's own bindings cannot change it, and makes no
/// closures, so it is one function, appended to the table. (The `0;` keeps
/// the parser from taking its body for a trailing object literal.)
const FROM_ASYNC_SOURCE: &str = r#"
async function fromAsync(items, mapfn, thisArg, iterable, error) {
  if (error) throw error;
  const out = [];
  let i = 0;
  if (iterable) {
    for await (const v of items) {
      out.push(mapfn ? await mapfn.call(thisArg, v, i) : v);
      i++;
    }
  } else {
    const len = items.length;
    for (; i < len; i++) {
      const v = await items[i];
      out.push(mapfn ? await mapfn.call(thisArg, v, i) : v);
    }
  }
  return out;
}
0;
"#;

fn from_async_function() -> Result<CompiledFunction> {
    static COMPILED: std::sync::OnceLock<CompiledFunction> = std::sync::OnceLock::new();
    if let Some(f) = COMPILED.get() {
        return Ok(f.clone());
    }
    let program = crate::parser::parse(FROM_ASYNC_SOURCE)?;
    let mut f = compile_alone(&program, HashSet::new())?
        .functions
        .into_iter()
        .next()
        .ok_or_else(|| ZapcodeError::CompileError("Array.fromAsync did not compile".to_string()))?;
    f.name = Some(FROM_ASYNC.to_string());
    f.span = (0, 0);
    Ok(COMPILED.get_or_init(|| f).clone())
}
