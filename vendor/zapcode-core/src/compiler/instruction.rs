use serde::{Deserialize, Serialize};

pub use crate::parser::ir::MethodKind;

/// Bytecode instructions for the Zapcode VM.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Instruction {
    // Stack
    Push(Constant),
    Pop,
    Dup,

    // Variables
    LoadLocal(usize),
    StoreLocal(usize),
    LoadGlobal(String),
    StoreGlobal(String),
    /// (0032) A host module's free name: the global object's property (a
    /// module's own bindings of the same name are not it). (0036) And the
    /// host's name (`__…`) in the program's own code: what the global
    /// object has of it as the script sees it (none of the host's).
    LoadGlobalObject(String),
    DeclareLocal(String),
    /// (subnet patch) Read the closure's captured variable `n` (an index
    /// into its function's `captures`).
    LoadUpvalue(usize),
    /// (subnet patch) Assign the closure's captured variable `n`.
    StoreUpvalue(usize),
    /// (subnet patch) A new binding for a local, holding its current value:
    /// closures made before keep the old one. Each loop iteration's
    /// `let`/`const` are new bindings in JavaScript.
    FreshLocal(usize),
    /// (subnet patch) A declaration's store into its local: unlike
    /// `StoreLocal` (an assignment), it may find the binding uninitialized.
    InitLocal(usize),
    /// (subnet patch) A new binding for a `let`/`const`/class local, not yet
    /// initialized (its temporal dead zone): closures made before keep the
    /// old one.
    Uninit(usize),

    // Arithmetic
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Pow,
    Neg,
    BitNot,
    /// (0025) `+x`.
    Plus,
    /// (0025) A regular expression literal: a new `RegExp` each time.
    NewRegExp { pattern: String, flags: String },
    /// (0025) A fresh brand (a number) for a class's private names.
    NewBrand,
    /// (0025) Pops a brand, pushes the private name's key for it.
    PrivateKey(String),
    /// (0025) A tagged template's strings array (made once per site).
    TemplateObject { site: usize, cooked: Vec<Option<String>>, raw: Vec<String> },
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Ushr,

    // Comparison
    Eq,
    Neq,
    StrictEq,
    StrictNeq,
    Lt,
    Lte,
    Gt,
    Gte,

    // Logical
    Not,

    // Objects & Arrays
    CreateArray(usize),
    CreateObject(usize),
    GetProperty(String),
    SetProperty(String),
    GetIndex,
    SetIndex,
    Spread,
    In,
    InstanceOf,

    // Functions
    CreateClosure(usize),
    Call(usize),
    /// (subnet patch) Park the receiver a member callee just resolved, so
    /// the call's arguments may access properties (and suspend) freely.
    SaveReceiver,
    /// (subnet patch) Take the parked receiver back right before `Call`.
    RestoreReceiver,
    Return,
    CallExternal(String, usize),
    /// Call a global builtin function by name (e.g. parseInt, isNaN, Number).
    CallBuiltin(String, usize),

    // Control flow
    Jump(usize),
    JumpIfFalse(usize),
    JumpIfTrue(usize),
    JumpIfNullish(usize),

    // Loops
    SetupLoop,
    Break,
    Continue,

    // Iterators
    /// (0023) What is not iterable is a `TypeError`: this message (as
    /// JavaScript words it for the loop's source), or one naming the value.
    GetIterator(Option<String>),
    IteratorNext,
    IteratorDone,

    // Error handling
    SetupTry(usize, Option<usize>),
    Throw,
    EndTry,

    // Typeof
    TypeOf,

    // Void
    Void,

    // Update
    Increment,
    Decrement,

    // Template literals
    ConcatStrings(usize),

    // Destructuring
    DestructureObject(Vec<String>),
    DestructureArray(usize),

    // Classes
    /// Create a class. (0024) Pops the instance fields' initializer (or
    /// undefined), the constructor closure (or undefined), then what
    /// `slots` says was pushed in source order: a method's key and closure,
    /// a computed field's key; then the super class if `has_super`.
    /// Pushes the class object (subnet patch: an object whose constructor,
    /// prototype and parent are kept outside its properties).
    CreateClass {
        name: String,
        slots: Vec<ClassSlot>,
        has_super: bool,
        /// (0025) Where it is in the source (`String(C)`).
        #[serde(default)]
        span: (u32, u32),
    },
    /// (0024) `delete o[k]`: pops the key and the object, pushes `true`.
    DeleteProperty,
    /// (0024) Pops an object, pushes an array of the keys `for … in` visits.
    ForInKeys,
    /// (0024) Push the symbol keyed `key` (a class's private name).
    PushSymbol(String),
    /// (0024) Define an own data property: pops value, key, object (no
    /// setter runs; an accessor or a private name's absence doesn't matter).
    DefineField,
    /// (0024) The `i`th computed field key of the running initializer's class.
    FieldKey(usize),
    /// (0024) Run the instance fields' initializer of the running
    /// constructor's class on `this` (a call); pushes what it returns.
    InitFields,
    /// (0024) Pop a function and a class; run the function (the static
    /// fields and blocks) with the class as `this`; pushes what it returns.
    RunStaticInit,
    /// Construct: pops class object + args, creates instance, calls constructor, pushes instance.
    Construct(usize),
    /// Load `this` from the current call frame.
    LoadThis,
    /// Store a value as the current `this` (used for this.prop = val).
    StoreThis,
    /// Call super constructor with n args. Pops args, finds the running
    /// constructor's class's parent's constructor, calls it with current `this`.
    CallSuper(usize),

    // Generators
    /// Create a generator object from a function index (like CreateClosure but for generators).
    CreateGenerator(usize),
    /// Yield a value from a generator. Pops the value, suspends execution.
    Yield,

    /// Await: if the top-of-stack is a resolved Promise object, unwrap its value.
    /// If it's a regular value, leave it as-is. External call suspension is handled
    /// by CallExternal before Await is reached.
    Await,

    // Misc
    Nop,

    /// (subnet patch) `{ a, ...rest }`: pops an object, pushes a copy of its
    /// own properties without these keys.
    ObjectRest(Vec<String>),
    /// (0022) As `ObjectRest`, without the `n` computed keys popped first
    /// (above the object) too.
    ObjectRestExcept(Vec<String>, usize),

    /// (subnet patch) `super.name` (`None`: `super[key]`, the key popped):
    /// the property of the running method's home object's prototype, read
    /// with the current `this` (which a method found there is called on).
    GetSuper(Option<String>),
    /// (subnet patch) `super.name = v` (`None`: `super[key] = v`, the key
    /// popped, then the value): a setter found from the home object's
    /// prototype runs with the current `this`; otherwise `this` gets the
    /// property.
    SetSuper(Option<String>),
    /// (subnet patch) Forget the last receiver: a call that is not a method
    /// call has no `this`.
    ClearReceiver,
    /// (subnet patch) As `CreateObject`, with what each entry is (in source
    /// order): an object literal with getters or setters.
    CreateObjectWith(Vec<PropTag>),
    /// (subnet patch) `typeof name` where `name` is no variable in scope: the
    /// global's type, or `"undefined"` if there is none (not an error).
    TypeOfGlobal(String),
    /// (subnet patch) `...v` in an array or a call's arguments: as `Spread`,
    /// an iterable a script made (`[Symbol.iterator]()`) or a generator
    /// iterated first, into an array. (0022) What is not iterable is a
    /// `TypeError`: this message (as JavaScript words it for the spread's
    /// source), or one naming the value.
    SpreadIter(Option<String>),
    /// (0022) `x` as a number (`x++` gives it): an object's
    /// `[Symbol.toPrimitive]`/`valueOf`/`toString` called (a call of the loop).
    ToNumber,
    /// (subnet patch) Before an array pattern: the value on top, if it is an
    /// iterable that is not an array, iterated into one (`Some(n)`: at most
    /// `n` items are taken). (0023) What is not iterable is a `TypeError`:
    /// this message, or one naming the value.
    ToArray(Option<usize>, Option<String>),
    /// (subnet patch) Close the iterator on top (popped): a script's
    /// iterator's `return()` called (if it has one), a generator returned
    /// (its `finally` blocks run). A `for … of` left early does it.
    IterClose,
    /// (subnet patch) As `SetupTry`, for a `finally` block (or a `for … of`
    /// loop's closing of its iterator): what it catches is pushed with what
    /// it was (a throw, a generator's `return()`), for `EndFinally` to go on
    /// with; a generator's `return()` passes the handlers of `SetupTry`.
    SetupFinally(usize),
    /// (subnet patch) The end of what a `SetupFinally` handler runs: the
    /// throw (or the generator's return) it caught goes on.
    EndFinally,
    /// (subnet patch) `yield* v`: the iterator of `v` (an array's and a
    /// string's an iterator object with `next()`), pushed.
    DelegateIter,
    /// (subnet patch) `yield*`: pops how (`-1` next, `0` throw, `1` return:
    /// what a `SetupFinally` handler gives as what it caught) and the value
    /// the outer generator was resumed with, and calls the inner iterator's
    /// `next(v)`, `throw(v)` or `return(v)` (under them on the stack), how
    /// kept: pushes how and its result.
    DelegateCall,
    /// (subnet patch) `yield*`: pops the inner iterator's result and how it
    /// was resumed. Done: the iterator is popped too, and its value is
    /// `yield*`'s (jumping here), or returned, if it was a `return()`; not
    /// done: its value is pushed, to be yielded.
    DelegateResult(usize),
    /// (subnet patch) An assignment to a `const` (or to a class's or a named
    /// function expression's own name): a `TypeError`.
    ConstAssign,
    /// (subnet patch) Move the value on top down under the `n - 1` below it.
    Rotate(usize),
    /// (subnet patch) Push the two values on top again (in their order).
    Dup2,
    /// (subnet patch) Before an array assignment pattern: the iterable on
    /// top (popped), its iterator pushed (an object the pattern steps).
    /// (0023) What is not iterable: as `ToArray`.
    PatternIter(Option<String>),
    /// (subnet patch) The next item of the pattern's iterator in this local
    /// (`undefined` once it is done), pushed: its `next()` a call of the loop.
    IterStep(usize),
    /// (subnet patch) What is left of the pattern's iterator in this local,
    /// as an array, pushed.
    IterRest(usize),
    /// (subnet patch) `for await`: an async generator kept as it is, any
    /// other iterable's iterator, pushed (as `GetIterator`).
    /// (0023) What is not async iterable: this message, as V8 words it.
    GetAsyncIterator(Option<String>),
    /// (subnet patch) Whether the iterator on top (kept) is an async one.
    IsAsyncIter,
    /// (subnet patch) The async iterator on top (popped): its `next()` (a
    /// promise of its result) pushed.
    AsyncIterNext,
    /// (subnet patch) An iterator result on top (popped): its value (if
    /// not done) and whether it is done, pushed (as `IteratorDone` does).
    IterResultDone,
    /// (subnet patch) Close the iterator on top (popped) as `IterClose`
    /// does, pushing what to await: an async generator's `return()`'s
    /// promise (`undefined` for any other).
    AsyncIterClose,
    /// (subnet patch) An async generator's `yield*` of a sync iterator
    /// (under the value on top): the value awaited.
    AwaitUnlessAsync,
    /// (0023) As `Call`, the callee written as in the source (V8 has it so
    /// in its message, when it is not a function).
    CallNamed(usize, std::sync::Arc<str>),
    /// (0023) As `Construct`, likewise.
    ConstructNamed(usize, std::sync::Arc<str>),
    /// (0023) Before an object pattern: the value on top (kept) is no
    /// `null` or `undefined`, else a `TypeError` (as V8 words it: the
    /// source as written, if known, and the first key, if one is static).
    CheckDestructure(Option<String>, Option<String>),
    /// (0023) A computed key (on top): an object converted to a string or a
    /// symbol (`[Symbol.toPrimitive]("string")`, `toString`, `valueOf`: a
    /// call of the loop).
    ToPropertyKey,
    /// (0023) As `IterClose`, leaving the loop or pattern normally (not by
    /// a throw): what `return()` gives must be an object.
    IterCloseChecked,
    /// (0023) Pop what a `for await` loop's `return()` gave (awaited): it
    /// must be an object.
    CheckIterResult,
    /// (0028) `new.target`: the constructor `new` was called on (the
    /// class of the instance a constructor makes), else `undefined`.
    NewTarget,
    /// (0036) `name = v` of the host's name in the program's own code: the
    /// global object's property, as the script sees it (strict mode's
    /// `ReferenceError` if it has none).
    StoreGlobalObject(String),
    /// (0036) As `LoadGlobalObject`, `undefined` if it has none (`typeof`).
    LoadGlobalObjectIfAny(String),
}

/// (0024) What a class definition pushed for one of its members.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ClassSlot {
    /// A method's (getter's, setter's) key and closure.
    Method { kind: MethodKind, is_static: bool },
    /// A computed field's key.
    FieldKey,
}

/// (subnet patch) An entry of `CreateObjectWith`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PropTag {
    /// A key and a value.
    Init,
    /// A key and a getter.
    Get,
    /// A key and a setter.
    Set,
    /// A `Value::Spread` of a source.
    Spread,
    /// (subnet patch) `__proto__: v` (not computed, not shorthand): the
    /// object's prototype, if `v` is an object or `null`.
    Proto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Constant {
    Undefined,
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    /// (0025) A BigInt, by its decimal digits.
    BigInt(String),
    /// (0025) An array literal's hole (`[1, , 3]`).
    Hole,
}
