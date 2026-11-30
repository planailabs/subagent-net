use indexmap::IndexMap;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError, Weak};

use crate::sandbox::{MAX_STRING_BYTES, MAX_VALUE_DEPTH};

/// An object's own properties, in insertion order.
pub type ObjectMap = IndexMap<Arc<str>, Value>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub enum Value {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Arc<str>),
    /// (subnet patch) A reference to an array: cloning the `Value` shares the
    /// array, as JavaScript does. Copies are made explicitly (spread, `slice`, …).
    Array(ArrayRef),
    /// (subnet patch) A reference to an object, shared like `Array`.
    Object(ObjectRef),
    /// Internal, transient marker produced by the `Spread` instruction and
    /// consumed by `CreateArray`/`CreateObject`. Never surfaces to user code.
    /// Serializable because it can be live on the operand stack across a
    /// suspension (e.g. `[...a, await f()]`).
    Spread(Box<Value>),
    /// (subnet patch) A reference to a function, shared like `Array`: `===`
    /// is identity, and its own properties are seen through every alias.
    Function(FunctionRef),
    /// Internal: a bound method on a built-in object (e.g., console.log, Math.floor).
    /// Not visible to user code — used to dispatch builtin calls.
    ///
    /// Serializable because it can be live on the operand stack across a
    /// suspension: `Math.max(await f(), 2)` evaluates the method value first,
    /// then suspends while evaluating an argument. Skipping it made every such
    /// run impossible to snapshot.
    BuiltinMethod {
        object_name: Arc<str>,
        method_name: Arc<str>,
    },
    /// (subnet patch) A reference to a `Set` or a `Map`, shared like `Array`.
    Map(MapRef),
    /// (subnet patch) What a `let`, `const` or class binding holds before
    /// its declaration has run (the temporal dead zone): reading or
    /// assigning it is a `ReferenceError`. Only ever in a variable, never on
    /// the operand stack.
    Uninit,
    /// (subnet patch) A well-known symbol, by its description
    /// (`Symbol.iterator`): a property key of its own kind, kept apart from
    /// string keys, so no string a script or a tool's data uses can be it.
    Symbol(Arc<str>),
    /// A generator object — calling function* creates one of these.
    /// (subnet patch) Serialized like any other value, so a generator (a
    /// `for … of` over one, say) survives a suspension; (0018) its body runs
    /// as a frame of the VM's loop, so it may make a tool call too.
    ///
    /// Keep skipped variants last: `serde` derives serialization tags over
    /// every variant but deserialization tags over the live ones only, so a
    /// skipped variant in front of a live one shifts the tag and makes the
    /// value serialize cleanly and then fail to load.
    Generator(GeneratorObject),
    /// (0025) A BigInt.
    BigInt(Arc<num_bigint::BigInt>),
    /// (0025) A hole in an array (an element never set, or deleted): it
    /// reads as `undefined`, and what skips holes (`forEach`, `in`,
    /// `Object.keys`) skips it. Only ever among an array's items.
    Hole,
}

/// (0025) `String(x)` of the newer kinds.
fn ext_text(x: &Ext) -> String {
    match x {
        Ext::RegExp(r) => format!("/{}/{}", r.source(), r.flags()),
        Ext::Url { href, .. } => href.clone(),
        Ext::Params { pairs, .. } => crate::vm::params_text(pairs),
        Ext::Boxed(v) => v.to_js_string(),
        Ext::View { kind, .. } if kind.as_ref() != "DataView" => {
            let _ = kind;
            crate::vm::typed_items(&Value::Object(Shared::new(ObjectData::with_kind(ObjectMap::new(), ObjectKind::Ext(Box::new(x.clone())))))).unwrap_or_default().iter().map(Value::to_js_string).collect::<Vec<_>>().join(",")
        }
        Ext::View { .. } => "[object DataView]".to_string(),
        Ext::Buffer(_) => "[object ArrayBuffer]".to_string(),
        Ext::WeakRef(_) => "[object WeakRef]".to_string(),
        Ext::Registry(_) => "[object FinalizationRegistry]".to_string(),
        Ext::Encoder => "[object TextEncoder]".to_string(),
        Ext::Decoder { .. } => "[object TextDecoder]".to_string(),
        Ext::Proxy { target, .. } => target.to_js_string(),
        Ext::Intl(_) | Ext::Timer { .. } => "[object Object]".to_string(),
        Ext::Helper(h) if h.op == HelperOp::Wrap => "[object Iterator]".to_string(),
        Ext::Helper(_) => "[object Iterator Helper]".to_string(),
        Ext::Arguments => "[object Arguments]".to_string(),
    }
}

/// (subnet patch) The built-in globals that are functions (constructors):
/// `typeof` gives `"function"`, their `constructor` is `Function`.
pub fn is_builtin_function(name: &str) -> bool {
    matches!(name, "Object" | "Array" | "Promise" | "Set" | "Map" | "Symbol" | "Function" | "AsyncFunction" | "GeneratorFunction" | "AsyncGeneratorFunction" | "Iterator" | "TypedArray") || crate::vm::is_ext_constructor(name)
}

/// (0025) The name a built-in method handle shows (`function max() …`).
pub fn builtin_shown_name<'a>(object: &'a str, method: &'a str) -> &'a str {
    // (0036) node's timers' functions of no name (assigned ones).
    if matches!((object, method), ("__ext__@Timeout.prototype", "close" | "@@dispose" | "@@toPrimitive") | ("__ext__@Immediate.prototype", "@@dispose")) {
        return "";
    }
    // (0031) `@@x` is `[Symbol.x]`.
    match method.strip_prefix("@@") {
        None => method,
        Some("asyncIterator") => "[Symbol.asyncIterator]",
        Some("inspect") => "[nodejs.util.inspect.custom]",
        Some("toPrimitive") => "[Symbol.toPrimitive]",
        Some("hasInstance") => "[Symbol.hasInstance]",
        Some("match") => "[Symbol.match]",
        Some("matchAll") => "[Symbol.matchAll]",
        Some("replace") => "[Symbol.replace]",
        Some("search") => "[Symbol.search]",
        Some("split") => "[Symbol.split]",
        Some(_) => "[Symbol.iterator]",
    }
}

/// (subnet patch) What marks a symbol `Symbol(…)` made (its key starts with
/// it); a well-known symbol's key is its description (`Symbol.iterator`).
const SYMBOL_MARK: char = '\u{1}';

/// (subnet patch) The key of the `id`th symbol `Symbol(description)` made:
/// unique by its number, so two symbols with one description differ, and
/// the same after a snapshot (the key is what is kept).
pub fn new_symbol_key(id: u64, description: Option<&str>) -> Arc<str> {
    match description {
        Some(d) => Arc::from(format!("{SYMBOL_MARK}{id}{SYMBOL_MARK}{d}").as_str()),
        None => Arc::from(format!("{SYMBOL_MARK}{id}").as_str()),
    }
}

/// (0029) Where a host's object keeps what its inspection shows (a
/// `DOMException`'s name and message): a private name no class has, so no
/// listing of keys shows it.
pub const HOST_VIEW: &str = "\u{2}0\u{2}host\u{2}#view";

/// (0029) An error's frames (`\n    at …`, captured when it was made) and
/// the `stack` its accessor gives once asked for (or was assigned): kept
/// where no listing sees them.
pub const ERR_FRAMES: &str = "\u{2}0\u{2}host\u{2}#frames";
pub const ERR_STACK: &str = "\u{2}0\u{2}host\u{2}#stack";

/// (0029) An error the VM made that is a `DOMException` in node
/// (`DataCloneError`, …): made one when it is thrown, if the host has the
/// class.
pub const DOM_MARK: &str = "\u{2}0\u{2}host\u{2}#dom";
/// (0031) node's own frames above the script's in a host error's stack
/// (`atob (node:buffer:1306:13)`, one per line), and the first line node
/// writes of it (`RangeError [ERR_X]: …`), kept where no listing sees them.
pub const NODE_ABOVE: &str = "\u{2}0\u{2}host\u{2}#above";
pub const NODE_HEADER: &str = "\u{2}0\u{2}host\u{2}#header";
/// (0032) `Symbol.for("kIsNodeError")`: an error that has it (its class's
/// prototype's getter, as node's) gets node's first line in its `stack`.
pub const NODE_ERROR: &str = "\u{1}for\u{1}kIsNodeError";
/// (0032) An `ArrayBuffer` that was transferred (`transfer()`, a
/// `structuredClone`'s `transfer`): detached, its views of nothing.
pub const DETACHED: &str = "\u{2}0\u{2}host\u{2}#detached";
/// (0032) A `SharedArrayBuffer` (its `maxByteLength` when growable).
pub const SHARED: &str = "\u{2}0\u{2}host\u{2}#shared";
/// (0033) A function's prototype set (`Object.setPrototypeOf(f, g)`): what
/// it inherits from (another function, an object, `null`), in its own
/// object.
pub const FN_PROTO: &str = "\u{2}0\u{2}host\u{2}#fnproto";
/// (0033) A resizable `ArrayBuffer`: its `maxByteLength`.
pub const RESIZABLE: &str = "\u{2}0\u{2}host\u{2}#resizable";
/// (0031) A `queueMicrotask` callback's wrapper (node's frames below it).
pub const MICROTASK_MARK: &str = "\u{2}0\u{2}host\u{2}#microtask";

/// (0024) What marks a class's private name (`#x`): a symbol key of its
/// own, which no listing of keys shows.
pub const PRIVATE_MARK: char = '\u{2}';

/// (0024) The key of the private name `#name` of the class body `site` (a
/// number unique in the program), which says what it names (for V8's
/// messages): `tag` is `f` (a field), `m` (a method) or `a` (an accessor),
/// then `S`/`I` (static or not), then `G`/`-` and `T`/`-` (an accessor's
/// getter, setter); `class` is the class's name (`anonymous`).
pub fn private_name_key(site: usize, tag: &str, class: &str, name: &str) -> String {
    format!("{PRIVATE_MARK}{site}{PRIVATE_MARK}{tag}{class}{PRIVATE_MARK}#{name}")
}

/// (0025) A private name's key for one evaluation of its class (`brand`):
/// the site becomes `site.brand`.
pub fn branded(key: &str, brand: &str) -> Arc<str> {
    let mut parts = key.splitn(3, PRIVATE_MARK);
    let (_, site, rest) = (parts.next(), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    Arc::from(format!("{PRIVATE_MARK}{site}.{brand}{PRIVATE_MARK}{rest}").as_str())
}

/// (0024) What a private name names (see `private_name_key`).
pub struct PrivateInfo<'a> {
    pub kind: char,
    pub is_static: bool,
    pub getter: bool,
    pub setter: bool,
    pub class: &'a str,
}

pub fn private_info(key: &str) -> PrivateInfo<'_> {
    let mid = key.split(PRIVATE_MARK).nth(2).unwrap_or("");
    let b = mid.as_bytes();
    let at = |i: usize| b.get(i).copied().unwrap_or(b'-');
    PrivateInfo { kind: char::from(at(0)), is_static: at(1) == b'S', getter: at(2) == b'G', setter: at(3) == b'T', class: mid.get(4..).unwrap_or("") }
}

/// (0024) V8's `TypeError` for an object without the private name `key`.
pub fn private_missing(key: &str, writing: bool) -> String {
    let info = private_info(key);
    let name = private_name_text(key);
    match info.kind {
        'f' if writing => format!("Cannot write private member {name} to an object whose class did not declare it"),
        'f' => format!("Cannot read private member {name} from an object whose class did not declare it"),
        _ if info.is_static => format!("Receiver must be class {}", info.class),
        _ => format!("Receiver must be an instance of class {}", info.class),
    }
}

/// (0024) Whether a symbol key is a private name.
pub fn is_private_name(key: &str) -> bool {
    key.starts_with(PRIVATE_MARK)
}

/// (0024) A private name as written (`#x`).
pub fn private_name_text(key: &str) -> &str {
    key.rsplit(PRIVATE_MARK).next().unwrap_or(key)
}

/// (subnet patch) A symbol's `description` (`None`: `undefined`).
pub fn symbol_description(key: &str) -> Option<&str> {
    match key.strip_prefix(SYMBOL_MARK) {
        Some(rest) => rest.split_once(SYMBOL_MARK).map(|(_, d)| d),
        None => Some(key),
    }
}

/// (0024) A string as a number, as JavaScript reads it: whitespace around
/// it ignored, empty as `0`, `0x`/`0o`/`0b` integers, `Infinity`, else a
/// decimal literal (or `NaN`).
pub fn string_to_number(s: &str) -> f64 {
    let t = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');
    if t.is_empty() {
        return 0.0;
    }
    let radix = |digits: &str, r: u32| -> f64 {
        if digits.is_empty() {
            return f64::NAN;
        }
        digits.chars().try_fold(0.0f64, |acc, c| c.to_digit(r).map(|d| acc * f64::from(r) + f64::from(d))).unwrap_or(f64::NAN)
    };
    match t.get(..2) {
        Some("0x" | "0X") => return radix(&t[2..], 16),
        Some("0o" | "0O") => return radix(&t[2..], 8),
        Some("0b" | "0B") => return radix(&t[2..], 2),
        _ => {}
    }
    match t {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    // Only a decimal literal: Rust would take `inf`, `nan` too.
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-')) || !body.as_bytes()[0].is_ascii_digit() && body.as_bytes()[0] != b'.' {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// (0024) A number as JavaScript's `Number::toString` writes it: the
/// shortest digits that read back as it, in plain notation from 1e-7 up to
/// 1e21 (exclusive), else as `1.5e+21`/`1e-7`; `-0` is `"0"`.
pub fn js_number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".to_string();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if n == 0.0 {
        return "0".to_string();
    }
    let sign = if n < 0.0 { "-" } else { "" };
    // Rust's `{:e}` gives the shortest round-trip digits.
    let sci = format!("{:e}", n.abs());
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i64;
    let e: i64 = exp.parse().unwrap_or(0);
    let pos = e + 1; // the decimal point's position after the first digit
    let body = if k <= pos && pos <= 21 {
        format!("{digits}{}", "0".repeat((pos - k) as usize))
    } else if 0 < pos && pos <= 21 {
        format!("{}.{}", &digits[..pos as usize], &digits[pos as usize..])
    } else if -6 < pos && pos <= 0 {
        format!("0.{}{digits}", "0".repeat((-pos) as usize))
    } else {
        let exp = if e >= 0 { format!("+{e}") } else { e.to_string() };
        if k == 1 {
            format!("{digits}e{exp}")
        } else {
            format!("{}.{}e{exp}", &digits[..1], &digits[1..])
        }
    };
    format!("{sign}{body}")
}

/// (0023) The well-known symbol `Symbol.toStringTag`, by its description.
pub(crate) const TO_STRING_TAG: &str = "Symbol.toStringTag";

/// (0023) An object's `[Symbol.toStringTag]`, own or inherited, if it is a
/// string held as data (a getter's is not run).
pub(crate) fn to_string_tag(o: &ObjectRef) -> Option<Arc<str>> {
    let tag = tag_of(o);
    // (0030) The prelude's `Date`: its time value held where no listing sees it.
    if tag.is_none() && date_value(o).is_some() {
        return Some(Arc::from("Date"));
    }
    tag
}

/// (0030) A host's `Date`'s time value (its `HOST_VIEW`, a number).
pub fn date_value(o: &ObjectRef) -> Option<f64> {
    match o.borrow().symbol(HOST_VIEW) {
        Some(v @ (Value::Int(_) | Value::Float(_))) => Some(v.to_number()),
        _ => None,
    }
}

fn tag_of(o: &ObjectRef) -> Option<Arc<str>> {
    let mut cur = o.clone();
    for _ in 0..=MAX_VALUE_DEPTH {
        let next = {
            let data = cur.borrow();
            if let Some(v) = data.symbol(TO_STRING_TAG) {
                return match v {
                    Value::String(s) => Some(s.clone()),
                    _ => None,
                };
            }
            // (0028) The generators' prototypes' tags.
            if let ObjectKind::Builtin(n) = data.kind() {
                if let Some(t) = n.strip_suffix(".prototype").filter(|t| matches!(*t, "Generator" | "AsyncGenerator")) {
                    return Some(Arc::from(t));
                }
            }
            match data.proto_of() {
                Proto::Object(p) => p,
                _ => return None,
            }
        };
        cur = next;
    }
    None
}

/// (0025) The running program's source and its functions' places in it,
/// for `String(f)` (which `to_js_string` gives without the VM at hand).
#[derive(Debug, Default)]
pub struct ProgramText {
    pub source: Arc<str>,
    pub spans: Vec<(u32, u32)>,
    pub names: Vec<String>,
    /// (0032) Each function's kind: 1 `async`, 2 a generator.
    pub kinds: Vec<u8>,
}

/// (0032) What the program's `id`th function is: `async` (1), a generator
/// (2), both (3).
pub fn function_kind(id: usize) -> u8 {
    PROGRAM_TEXT.with(|p| p.borrow().as_ref().and_then(|t| t.kinds.get(id).copied()).unwrap_or(0))
}

thread_local! {
    static PROGRAM_TEXT: RefCell<Option<Arc<ProgramText>>> = const { RefCell::new(None) };
}

/// (0025) The program whose functions `String(f)` writes.
pub fn set_program_text(t: Arc<ProgramText>) {
    PROGRAM_TEXT.with(|p| *p.borrow_mut() = Some(t));
}

/// (0025) A built-in function as V8 writes it.
pub fn native_source(name: &str) -> String {
    format!("function {name}() {{ [native code] }}")
}

/// (0025) A source slice, if it is one.
pub fn source_slice(span: (u32, u32)) -> Option<String> {
    if span.1 <= span.0 {
        return None;
    }
    PROGRAM_TEXT.with(|p| p.borrow().as_ref().and_then(|t| t.source.get(span.0 as usize..span.1 as usize).map(str::to_string)))
}

/// (0025) `String(f)` of the program's `id`th function: its source.
pub fn function_source(id: usize) -> String {
    let found = PROGRAM_TEXT.with(|p| p.borrow().as_ref().map(|t| (t.spans.get(id).copied(), t.names.get(id).cloned())));
    match found {
        Some((Some(span), name)) => source_slice(span).unwrap_or_else(|| native_source(name.as_deref().unwrap_or(""))),
        Some((None, name)) => native_source(name.as_deref().unwrap_or("")),
        None => native_source(""),
    }
}

/// Identifies a function in the compiled program.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FunctionId(pub usize);

/// A closure captures the enclosing scopes' variables.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Closure {
    pub func_id: FunctionId,
    /// (subnet patch) The variables it uses from the functions around it,
    /// in the order its function's `captures` lists them: each a cell shared
    /// with the frame that declared the variable (and with every other
    /// closure of it), so an assignment on either side is seen by both.
    /// Globals are not captured: a closure reads them live.
    pub captured: Vec<CellRef>,
    /// Own properties assigned to the function object (e.g. `F.prototype`,
    /// `f.meta = …`). (subnet patch) The function is a reference, so they
    /// are changed in place. (0032) An object of its own, made when first
    /// needed (its prototype `null`): accessors, symbol keys and attributes
    /// as any object's; `length`, `name` and `prototype` the VM's until one
    /// is defined there.
    #[serde(default)]
    pub props: Option<ObjectRef>,
    /// (subnet patch) The object a method was defined on (a class's
    /// prototype, or the class itself for a static), where `super.x` starts
    /// looking one step up. An arrow has the one of where it was made.
    #[serde(default)]
    pub home: Option<Value>,
    /// (0028) The name it got where it was defined (a computed key's, a
    /// class's getter's `get x`), over its function's.
    #[serde(default)]
    pub name: Option<Arc<str>>,
    /// (0030) A host's stand-in for a built-in (`__native(f)`): `String(f)`
    /// writes it as V8 writes a native function, with this name.
    #[serde(default)]
    pub native: Option<Arc<str>>,
}

impl Closure {
    /// A closure of `func_id` over `captured`, with no properties.
    pub fn new(func_id: FunctionId, captured: Vec<CellRef>) -> Self {
        Closure { func_id, captured, props: None, home: None, name: None, native: None }
    }
}

/// (0028) What a function defined at the key `k` is named (a symbol's
/// description in brackets).
pub fn key_function_name(k: &Value) -> String {
    match k {
        Value::Symbol(s) => match symbol_description(s) {
            Some(d) => format!("[{d}]"),
            None => String::new(),
        },
        other => other.to_js_string(),
    }
}

/// The state of a generator object.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeneratorObject {
    /// Unique ID for this generator instance (used as key in VM generator registry).
    pub id: u64,
    /// The function this generator was created from.
    pub func_id: FunctionId,
    /// (subnet patch) The generator function's captured variables.
    pub captured: Vec<CellRef>,
    /// (subnet patch) The arguments it was called with, bound on the first `next()`.
    pub args: Vec<Value>,
    /// (subnet patch) The `this` it was called with (a generator method's
    /// object). (0032) With its function's `prototype` (what it inherits
    /// from), boxed so a `Value` is no bigger.
    #[serde(default)]
    pub this: Option<Box<GenLinks>>,
    /// Suspended execution state. None = not yet started.
    pub suspended: Option<SuspendedFrame>,
    /// Whether the generator has completed.
    pub done: bool,
    /// (0023) Made by an `async` generator function (`[object AsyncGenerator]`).
    #[serde(default)]
    pub is_async: bool,
}

/// (0032) A generator's `this` and its function's `prototype`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GenLinks {
    pub this: Option<Value>,
    pub proto: Option<Value>,
    /// (0033) An async generator's own properties (`iter.stream = s`, as
    /// node's streams set): one object every copy of it shares.
    #[serde(default)]
    pub props: Option<ObjectRef>,
}

impl GeneratorObject {
    /// (0032) What it inherits from (its function's `prototype`).
    pub fn proto(&self) -> Option<&Value> {
        self.this.as_ref().and_then(|l| l.proto.as_ref())
    }
    /// (0033) Its own properties' object (an async generator's).
    pub fn props(&self) -> Option<&ObjectRef> {
        self.this.as_ref().and_then(|l| l.props.as_ref())
    }
    /// The `this` it was called with.
    pub fn this_value(&self) -> Option<Value> {
        self.this.as_ref().and_then(|l| l.this.clone())
    }
}

/// Saved execution state of a suspended generator.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuspendedFrame {
    pub ip: usize,
    pub locals: Vec<Value>,
    /// (subnet patch) The frame's locals that closures captured.
    pub cells: Vec<Option<CellRef>>,
    pub stack: Vec<Value>,
}

// ── Shared containers ────────────────────────────────────────────────────
//
// (subnet patch) Arrays and objects are references. A `Shared<T>` is an
// `Arc<RwLock<T>>`: the VM is single-threaded, but values cross threads
// (hosts run it on worker threads), so `Value` stays `Send + Sync`. Borrows
// never block: a conflicting borrow is a VM bug and panics, as a `RefCell`
// would.
//
// Sharing makes the value graph a DAG, and mutation can close cycles
// (`a.push(a)`). Everything that walks values copes with both: walks are
// iterative or depth-capped and remember what they have seen, dropping is
// iterative, snapshots number the containers, and what leaves the VM is
// checked to be a tree of bounded depth and size (`check_escaping`).

/// What a shared container holds.
pub trait Contents: Default + Serialize + DeserializeOwned + Send + Sync + 'static {
    #[doc(hidden)]
    fn drain_values(&mut self, out: &mut Vec<Value>);
    #[doc(hidden)]
    fn wrap(shared: Shared<Self>) -> Container;
    #[doc(hidden)]
    fn unwrap(container: &Container) -> Option<Shared<Self>>;
    #[doc(hidden)]
    fn wrap_weak(weak: Weak<Slot<Self>>) -> WeakContainer;
}

/// (0025) What an array holds: its items (holes among them), and its other
/// properties (`index`, `input`, `groups` of a match, `raw` of a template's
/// strings, any a script sets), in an object of their own; how far it is
/// frozen.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArrayData {
    pub items: Vec<Value>,
    #[serde(default)]
    pub props: Option<ObjectRef>,
    /// 0: as made; 1: not extensible; 2: sealed; 3: frozen.
    #[serde(default)]
    pub level: u8,
    /// (0026) A subclass's prototype (`class X extends Array`), else
    /// `Array.prototype`.
    #[serde(default)]
    pub proto: Option<Value>,
}

impl From<Vec<Value>> for ArrayData {
    fn from(items: Vec<Value>) -> Self {
        ArrayData { items, props: None, level: 0, proto: None }
    }
}

impl std::ops::Deref for ArrayData {
    type Target = Vec<Value>;
    fn deref(&self) -> &Vec<Value> {
        &self.items
    }
}

impl std::ops::DerefMut for ArrayData {
    fn deref_mut(&mut self) -> &mut Vec<Value> {
        &mut self.items
    }
}

impl PartialEq<Vec<Value>> for ArrayData {
    fn eq(&self, other: &Vec<Value>) -> bool {
        self.items == *other
    }
}

impl ArrayData {
    /// Its other properties' object, made when first needed.
    pub fn props_mut(&mut self) -> ObjectRef {
        self.props.get_or_insert_with(|| Shared::new(ObjectData::new(ObjectMap::new(), Some(Value::Null)))).clone()
    }
    /// Whether it has holes.
    pub fn has_holes(&self) -> bool {
        self.items.iter().any(|v| matches!(v, Value::Hole))
    }
}

impl Contents for ArrayData {
    fn drain_values(&mut self, out: &mut Vec<Value>) {
        out.append(&mut self.items);
        if let Some(p) = self.props.take() {
            out.push(Value::Object(p));
        }
        out.extend(self.proto.take());
    }
    fn wrap(shared: Shared<Self>) -> Container {
        Container::Array(shared)
    }
    fn unwrap(container: &Container) -> Option<Shared<Self>> {
        match container {
            Container::Array(a) => Some(a.clone()),
            _ => None,
        }
    }
    fn wrap_weak(weak: Weak<Slot<Self>>) -> WeakContainer {
        WeakContainer::Array(weak)
    }
}

/// (subnet patch) What an object holds: its own properties, and — outside
/// them, so no key a script or a tool's data uses can reach them — its
/// prototype and the VM's own links. Every string key, `__proto__`
/// included, is an ordinary property.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ObjectData {
    props: ObjectMap,
    /// The object a property this one lacks is looked up on next.
    pub proto: Option<Value>,
    /// Non-enumerable keys, accessors, and what kind of object it is:
    /// boxed, as most objects have none of them.
    extra: Option<Box<Extra>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Extra {
    /// Own keys that `Object.keys`, `JSON.stringify`, spread and the like
    /// skip: methods on a class's prototype, statics on the class.
    hidden: Vec<Arc<str>>,
    /// Own accessor properties, by key. The key is in `props` too (holding
    /// `undefined`), keeping its place among the others.
    accessors: IndexMap<Arc<str>, Accessor>,
    kind: ObjectKind,
    /// (subnet patch) Symbol-keyed properties (by the symbol's
    /// description): never enumerable, never listed with the string keys.
    #[serde(default)]
    symbols: IndexMap<Arc<str>, Value>,
    /// (0024) Symbol-keyed accessors (the key is in `symbols` too, holding
    /// `undefined`), and the symbol keys that are not enumerable (class
    /// members).
    #[serde(default)]
    symbol_accessors: IndexMap<Arc<str>, Accessor>,
    #[serde(default)]
    hidden_symbols: Vec<Arc<str>>,
    /// (0025) Own keys that are not writable, not configurable (string
    /// keys, then symbol keys), and how far the object is closed: 0 open,
    /// 1 not extensible, 2 sealed, 3 frozen.
    #[serde(default)]
    readonly: Vec<Arc<str>>,
    #[serde(default)]
    fixed: Vec<Arc<str>>,
    #[serde(default)]
    readonly_symbols: Vec<Arc<str>>,
    #[serde(default)]
    fixed_symbols: Vec<Arc<str>>,
    #[serde(default)]
    level: u8,
}

/// (subnet patch) An accessor property's functions (either may be missing).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Accessor {
    pub get: Option<Value>,
    pub set: Option<Value>,
}

/// (subnet patch) An object's prototype. `ObjectData::proto` holds it as
/// `None` for the default, `Object.prototype` (what every object gets: the
/// built-in prototypes are not values the VM keeps, so no snapshot need
/// carry them), `Some(null)` for none, or the object.
#[derive(Debug, Clone)]
pub enum Proto {
    Default,
    Null,
    Object(ObjectRef),
}

/// (subnet patch) What the VM made an object as.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub enum ObjectKind {
    #[default]
    Plain,
    /// One of the built-in globals (`Math`, `JSON`, …), by name.
    Builtin(Arc<str>),
    /// A class.
    Class(Box<ClassData>),
    /// A promise the VM made (`status`, `value`, `reason` are its keys).
    Promise,
    /// (subnet patch) An iterator over a Set's, a Map's or an array's
    /// entries (`keys()`, `values()`, `entries()`), with a `next()`.
    Iterator(Box<IterState>),
    /// (subnet patch) A bound function (`f.bind(this, ...args)`).
    Bound(Box<Bound>),
    /// (0025) One of the newer built-in kinds (`RegExp`, typed arrays,
    /// `URL`, `Proxy`, `Intl`'s, …).
    Ext(Box<Ext>),
}

/// (0025) What an object of one of the newer built-in kinds holds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Ext {
    /// A regular expression (its `lastIndex` an own property).
    RegExp(crate::regexp::RegExp),
    /// `new WeakRef(target)` (held strongly: nothing is collected while a
    /// run lives).
    WeakRef(Value),
    /// `new FinalizationRegistry(f)`: its callback never runs.
    Registry(Value),
    /// An `ArrayBuffer`'s bytes.
    Buffer(Vec<u8>),
    /// A typed array (or, `kind` "DataView", a `DataView`): a view of
    /// `len` elements of a buffer object from `offset` bytes on.
    View { kind: Arc<str>, buffer: Value, offset: usize, len: usize },
    /// `new TextEncoder()`.
    Encoder,
    /// `new TextDecoder(label, { fatal, ignoreBOM })`.
    Decoder { fatal: bool, ignore_bom: bool },
    /// A `URL`: its serialization, and its `searchParams` object once made.
    Url { href: String, params: Option<Value> },
    /// `URLSearchParams`: its pairs, and the `URL` it belongs to.
    Params { pairs: Vec<(String, String)>, url: Option<Value> },
    /// A `Proxy` of `target` with `handler` (`None` once revoked).
    Proxy { target: Value, handler: Option<Value> },
    /// An `Intl` object.
    Intl(Box<crate::intl_object::IntlObject>),
    /// A boxed primitive (`new Number(1)`, `Object('s')`).
    Boxed(Value),
    /// (0026) A `Timeout` or `Immediate` (`setTimeout` & co. give one): the
    /// timer's number.
    Timer { id: u64, kind: crate::vm::timers::Kind },
    /// (0026) A function's `arguments` (its items are its own properties).
    Arguments,
    /// (0027) An iterator helper (`it.map(f)`, …) or `Iterator.from`'s wrapper.
    Helper(Box<Helper>),
}

/// (0027) What an iterator helper does to its iterator's items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HelperOp {
    Map,
    Filter,
    Take,
    Drop,
    FlatMap,
    /// `Iterator.from`'s wrapper of an iterator that isn't one of `Iterator`'s.
    Wrap,
}

/// (0027) An iterator helper: the iterator it reads (and its `next`), its
/// callback, and how far it got.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Helper {
    pub op: HelperOp,
    pub src: Value,
    pub next: Value,
    pub f: Value,
    pub counter: u64,
    /// `take`'s and `drop`'s count left.
    pub remaining: f64,
    /// `flatMap`'s inner iterator and its `next`.
    pub inner: Option<(Value, Value)>,
    pub done: bool,
}

/// (subnet patch) What `f.bind(this, ...args)` makes: `f` called with that
/// `this` and those arguments first (`new` ignores the `this`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bound {
    pub target: Value,
    pub this: Value,
    pub args: Vec<Value>,
}

impl Bound {
    /// `target.bind(this, ...args)`. A bound function bound again keeps its
    /// target and `this`, and adds the arguments: no chain to walk.
    pub fn new(target: Value, this: Value, args: Vec<Value>) -> Bound {
        if let Value::Object(o) = &target {
            if let Some(b) = o.borrow().bound() {
                let mut all = b.args.clone();
                all.extend(args);
                return Bound { target: b.target.clone(), this: b.this.clone(), args: all };
            }
        }
        Bound { target, this, args }
    }

    /// (the function, its `this`, the arguments) of a call with `args`.
    pub fn call(&self, args: Vec<Value>) -> (Value, Value, Vec<Value>) {
        let mut all = self.args.clone();
        all.extend(args);
        (self.target.clone(), self.this.clone(), all)
    }
}

/// (subnet patch) Where an iterator is: what it iterates, what it gives, and
/// how far it got.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IterState {
    /// What it iterates (`undefined` once it is done: it lets go of it).
    pub source: Value,
    pub kind: IterKind,
    /// What it was made over (for `String(it)`).
    of: IterOf,
    /// (subnet patch) An iterator a script made (an object with `next()`,
    /// from a `[Symbol.iterator]()`): its `next`, called on `source`.
    #[serde(default)]
    pub next: Option<Value>,
    /// An array's next index; for a Set or Map, the stamp (see `MapData`)
    /// the next entry has at least, so entries added during the iteration
    /// are visited and removed ones skipped, as in JavaScript.
    pub cursor: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
enum IterOf {
    Set,
    Map,
    Array,
    Custom,
    /// (0025) `matchAll`'s.
    RegExp,
    /// (0022) A script's async iterator (from `[Symbol.asyncIterator]()`),
    /// stepped by `for await` and `yield*` in an async generator: its
    /// `next()` gives a promise of the result.
    AsyncCustom,
    /// (0028) A string's (over its characters).
    String,
    /// (0036) An `Intl.Segmenter`'s `Segments`' (its segments).
    Segmenter,
    /// (0032) A `URLSearchParams`'s (`keys()`, `values()`, `entries()`).
    #[serde(other)]
    Params,
}

/// (subnet patch) What an iterator gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IterKind {
    Keys,
    Values,
    Entries,
}

impl IterState {
    pub fn new(source: Value, kind: IterKind) -> Self {
        let of = match &source {
            Value::Map(m) if m.borrow().is_set => IterOf::Set,
            Value::Map(_) => IterOf::Map,
            _ => IterOf::Array,
        };
        IterState { source, kind, of, cursor: 0, next: None }
    }

    /// (subnet patch) A script's iterator `source`, stepped by calling `next` on it.
    pub fn custom(source: Value, next: Value) -> Self {
        IterState { source, kind: IterKind::Values, of: IterOf::Custom, cursor: 0, next: Some(next) }
    }

    /// (subnet patch) Whether it steps a script's iterator (its `next()` a call).
    pub fn is_custom(&self) -> bool {
        matches!(self.of, IterOf::Custom | IterOf::AsyncCustom)
    }

    /// (0022) A script's async iterator `source`, stepped by calling `next` on it.
    pub fn custom_async(source: Value, next: Value) -> Self {
        IterState { source, kind: IterKind::Values, of: IterOf::AsyncCustom, cursor: 0, next: Some(next) }
    }

    /// (0022) Whether it steps a script's async iterator.
    pub fn is_async(&self) -> bool {
        matches!(self.of, IterOf::AsyncCustom)
    }

    /// The next item, or `None` (for good: it is done).
    pub fn next_item(&mut self) -> Option<Value> {
        // (subnet patch) A script's iterator is stepped by the VM (a call).
        if self.is_custom() {
            return None;
        }
        let kind = self.kind;
        let item = match &self.source {
            Value::Map(m) => {
                let m = m.borrow();
                let is_set = m.is_set;
                m.entry_from(self.cursor).map(|(k, v, stamp)| {
                    self.cursor = stamp + 1;
                    let v = if is_set { k.clone() } else { v.clone() };
                    match kind {
                        IterKind::Keys => k.clone(),
                        IterKind::Values => v,
                        IterKind::Entries => Value::array(vec![k.clone(), v]),
                    }
                })
            }
            Value::Array(a) => {
                let i = self.cursor as usize;
                a.get(i).map(|v| {
                    self.cursor += 1;
                    match kind {
                        IterKind::Keys => Value::Int(i as i64),
                        IterKind::Values => v,
                        IterKind::Entries => Value::array(vec![Value::Int(i as i64), v]),
                    }
                })
            }
            _ => None,
        };
        if item.is_none() {
            self.source = Value::Undefined;
        }
        item
    }

    /// How many items are left, cheaply.
    pub fn remaining(&self) -> usize {
        match &self.source {
            Value::Map(m) => {
                let m = m.borrow();
                m.len() - m.position_from(self.cursor)
            }
            Value::Array(a) => a.len().saturating_sub(self.cursor as usize),
            _ => 0,
        }
    }

    /// What `String(it)` says.
    /// (0025) What `Symbol.toStringTag` it has (`Map Iterator`).
    pub fn tag_name(&self) -> &'static str {
        let t = self.tag();
        &t[8..t.len() - 1]
    }

    fn tag(&self) -> &'static str {
        match self.of {
            IterOf::Set => "[object Set Iterator]",
            IterOf::Map => "[object Map Iterator]",
            IterOf::Array => "[object Array Iterator]",
            IterOf::RegExp => "[object RegExp String Iterator]",
            IterOf::String => "[object String Iterator]",
            IterOf::Params => "[object URLSearchParams Iterator]",
            IterOf::Segmenter => "[object Segmenter String Iterator]",
            IterOf::Custom | IterOf::AsyncCustom => "[object Object]",
        }
    }
}

/// (subnet patch) A class's own links.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClassData {
    pub name: Arc<str>,
    /// Its constructor function, or `undefined`.
    pub constructor: Value,
    /// The object its instances inherit from.
    pub prototype: Value,
    /// The class (or function) it extends.
    pub parent: Option<Value>,
    /// (0024) The function defining its instance fields, if it has any.
    #[serde(default)]
    pub fields: Option<Value>,
    /// (0024) Its computed field keys, evaluated with the class.
    #[serde(default)]
    pub field_keys: Vec<Value>,
    /// (0025) Where it is in the program's source.
    #[serde(default)]
    pub span: (u32, u32),
}

impl std::ops::Deref for ObjectData {
    type Target = ObjectMap;
    /// The own properties (enumerable or not, accessors as `undefined`).
    fn deref(&self) -> &ObjectMap {
        &self.props
    }
}

impl From<ObjectMap> for ObjectData {
    fn from(props: ObjectMap) -> Self {
        ObjectData { props: index_keys_first(props), proto: None, extra: None }
    }
}

/// (0024) Whether `key` is an array index (`"0"`, `"17"`, not `"01"` or
/// `"-1"`): JavaScript lists such keys first, in ascending order.
pub fn is_index_key(key: &str) -> bool {
    let b = key.as_bytes();
    !b.is_empty() && b.len() <= 10 && b.iter().all(u8::is_ascii_digit) && (b.len() == 1 || b[0] != b'0') && key.parse::<u64>().is_ok_and(|n| n < u32::MAX as u64)
}

fn index_of(key: &str) -> u64 {
    key.parse().unwrap_or(u64::MAX)
}

/// (0024) `props` with its array-index keys first, ascending (the others
/// keep their order), as JavaScript orders an object's keys.
fn index_keys_first(props: ObjectMap) -> ObjectMap {
    let n = props.keys().take_while(|k| is_index_key(k)).count();
    let sorted = props.keys().take(n).map(|k| index_of(k)).collect::<Vec<_>>().windows(2).all(|w| w[0] < w[1]);
    if sorted && !props.keys().skip(n).any(|k| is_index_key(k)) {
        return props;
    }
    let (mut idx, rest): (Vec<_>, Vec<_>) = props.into_iter().partition(|(k, _)| is_index_key(k));
    idx.sort_by_key(|(k, _)| index_of(k));
    idx.into_iter().chain(rest).collect()
}

impl ObjectData {
    pub fn new(props: ObjectMap, proto: Option<Value>) -> Self {
        ObjectData { props: index_keys_first(props), proto, extra: None }
    }

    pub fn with_kind(props: ObjectMap, kind: ObjectKind) -> Self {
        let mut o = ObjectData::from(props);
        o.extra_mut().kind = kind;
        o
    }

    fn extra_mut(&mut self) -> &mut Extra {
        self.extra.get_or_insert_with(Default::default)
    }

    pub fn kind(&self) -> &ObjectKind {
        static PLAIN: ObjectKind = ObjectKind::Plain;
        self.extra.as_ref().map_or(&PLAIN, |e| &e.kind)
    }

    /// (0030) Its class's data, to change (a host's class made native).
    pub fn class_mut(&mut self) -> Option<&mut ClassData> {
        match self.extra.as_mut().map(|e| &mut e.kind) {
            Some(ObjectKind::Class(c)) => Some(c),
            _ => None,
        }
    }

    pub fn class(&self) -> Option<&ClassData> {
        match self.kind() {
            ObjectKind::Class(c) => Some(c),
            _ => None,
        }
    }

    /// (subnet patch) An iterator's state, if the object is one.
    /// (0032) Its iteration's state, if it is an iterator.
    pub fn iterator(&self) -> Option<&IterState> {
        match &self.extra.as_ref()?.kind {
            ObjectKind::Iterator(it) => Some(it),
            _ => None,
        }
    }
    pub fn iterator_mut(&mut self) -> Option<&mut IterState> {
        match self.extra.as_mut().map(|e| &mut e.kind) {
            Some(ObjectKind::Iterator(it)) => Some(it),
            _ => None,
        }
    }

    pub fn is_iterator(&self) -> bool {
        matches!(self.kind(), ObjectKind::Iterator(_))
    }

    /// (0025) Its newer kind's data, if it is one.
    pub fn ext(&self) -> Option<&Ext> {
        match self.kind() {
            ObjectKind::Ext(x) => Some(x),
            _ => None,
        }
    }

    /// (0025) The same, to change.
    pub fn ext_mut(&mut self) -> Option<&mut Ext> {
        match self.extra.as_mut().map(|e| &mut e.kind) {
            Some(ObjectKind::Ext(x)) => Some(x),
            _ => None,
        }
    }

    /// (subnet patch) A bound function's binding, if the object is one.
    pub fn bound(&self) -> Option<&Bound> {
        match self.kind() {
            ObjectKind::Bound(b) => Some(b),
            _ => None,
        }
    }

    /// (subnet patch) Whether `key` is an own property (data or accessor).
    pub fn has_own(&self, key: &str) -> bool {
        self.props.contains_key(key)
    }

    /// (0034) The own keys ranked by `rank` (those it ranks first, in its
    /// order; the others after them, in their own), unless they already are.
    pub fn rank_keys(&mut self, rank: impl Fn(&str) -> Option<usize>) {
        let r = |k: &str| rank(k).unwrap_or(usize::MAX);
        if self.props.keys().zip(self.props.keys().skip(1)).all(|(a, b)| r(a) <= r(b)) {
            return;
        }
        self.props.sort_by(|a, _, b, _| r(a).cmp(&r(b)));
    }

    /// Set (or add) a data property. A data property replaces an accessor
    /// of that key (as `Object.defineProperty` would).
    pub fn insert(&mut self, key: Arc<str>, v: Value) -> Option<Value> {
        if let Some(e) = self.extra.as_mut() {
            e.accessors.shift_remove(&key);
        }
        self.put(key, v)
    }

    /// (0028) Set the string key `key` first among the string keys (after
    /// the index keys), if it is new (an error's `stack`, as V8 has it).
    pub fn insert_first(&mut self, key: Arc<str>, v: Value) -> Option<Value> {
        if self.props.contains_key(&key) || is_index_key(&key) {
            return self.insert(key, v);
        }
        if let Some(e) = self.extra.as_mut() {
            e.accessors.shift_remove(&key);
        }
        let at = self.props.keys().take_while(|k| is_index_key(k)).count();
        self.props.shift_insert(at, key, v);
        None
    }

    /// (0024) Set `key` in `props`; a new array-index key goes where
    /// JavaScript lists it (among the index keys first, ascending).
    fn put(&mut self, key: Arc<str>, v: Value) -> Option<Value> {
        if self.props.contains_key(&key) || !is_index_key(&key) {
            return self.props.insert(key, v);
        }
        // The index keys are a sorted prefix: find where it ends, then
        // where this one goes in it.
        let (mut lo, mut hi) = (0, self.props.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.props.get_index(mid).is_some_and(|(k, _)| is_index_key(k)) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let n = index_of(&key);
        let (mut a, mut b) = (0, lo);
        while a < b {
            let mid = (a + b) / 2;
            if self.props.get_index(mid).is_some_and(|(k, _)| index_of(k) < n) {
                a = mid + 1;
            } else {
                b = mid;
            }
        }
        self.props.shift_insert(a, key, v);
        None
    }

    /// Define the getter (or the setter) of an accessor property, keeping
    /// its other half if it has one.
    pub fn define_accessor(&mut self, key: Arc<str>, f: Value, is_setter: bool) {
        if !self.props.contains_key(&key) {
            self.put(key.clone(), Value::Undefined);
        }
        let e = self.extra_mut();
        let acc = e.accessors.entry(key).or_default();
        if is_setter {
            acc.set = Some(f);
        } else {
            acc.get = Some(f);
        }
    }

    /// The own accessor of `key`, if it is one.
    pub fn accessor(&self, key: &str) -> Option<&Accessor> {
        self.extra.as_ref().and_then(|e| e.accessors.get(key))
    }

    /// (subnet patch) The own property keyed by the symbol `sym`.
    pub fn symbol(&self, sym: &str) -> Option<&Value> {
        self.extra.as_ref().and_then(|e| e.symbols.get(sym))
    }

    /// (0023) Its own enumerable symbol-keyed properties, in the order they
    /// were made. (0024) Not class members (not enumerable) nor private names.
    pub fn symbol_entries(&self) -> Vec<(Arc<str>, Value)> {
        self.extra
            .as_ref()
            .map(|e| e.symbols.iter().filter(|(k, _)| !is_private_name(k) && !e.hidden_symbols.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }

    /// (0024) Its own symbol keys, enumerable or not (no private names).
    pub fn own_symbols(&self) -> Vec<Arc<str>> {
        self.extra.as_ref().map(|e| e.symbols.keys().filter(|k| !is_private_name(k)).cloned().collect()).unwrap_or_default()
    }

    /// (0024) Whether the own symbol-keyed property `sym` is enumerable.
    pub fn is_symbol_enumerable(&self, sym: &str) -> bool {
        self.extra.as_ref().is_some_and(|e| e.symbols.contains_key(sym) && !is_private_name(sym) && !e.hidden_symbols.iter().any(|k| k.as_ref() == sym))
    }

    /// (subnet patch) Set the own property keyed by the symbol `sym`.
    /// (0024) A data property replaces an accessor.
    pub fn set_symbol(&mut self, sym: Arc<str>, v: Value) -> Option<Value> {
        let e = self.extra_mut();
        e.symbol_accessors.shift_remove(&sym);
        e.symbols.insert(sym, v)
    }

    /// (0024) Define the getter (or setter) of a symbol-keyed accessor.
    pub fn define_symbol_accessor(&mut self, sym: Arc<str>, f: Value, is_setter: bool) {
        let e = self.extra_mut();
        if !e.symbols.contains_key(&sym) {
            e.symbols.insert(sym.clone(), Value::Undefined);
        }
        let acc = e.symbol_accessors.entry(sym).or_default();
        if is_setter {
            acc.set = Some(f);
        } else {
            acc.get = Some(f);
        }
    }

    /// (0024) The own accessor keyed by the symbol `sym`, if it is one.
    pub fn symbol_accessor(&self, sym: &str) -> Option<&Accessor> {
        self.extra.as_ref().and_then(|e| e.symbol_accessors.get(sym))
    }

    /// (0024) Remove the own property `key` (data or accessor).
    /// (0033) An accessor made a data property of `v` where it is (its
    /// place among the keys kept), writable.
    pub fn settle_accessor(&mut self, key: &str, v: Value) {
        if let Some(e) = self.extra.as_mut() {
            e.accessors.shift_remove(key);
            e.readonly.retain(|k| k.as_ref() != key);
        }
        if let Some(slot) = self.props.get_mut(key) {
            let old = std::mem::replace(slot, v);
            drop(old);
        }
    }

    pub fn remove(&mut self, key: &str) -> Option<Value> {
        if let Some(e) = self.extra.as_mut() {
            e.accessors.shift_remove(key);
            e.hidden.retain(|k| k.as_ref() != key);
            e.readonly.retain(|k| k.as_ref() != key);
            e.fixed.retain(|k| k.as_ref() != key);
        }
        self.props.shift_remove(key)
    }

    /// (0024) Remove the own property keyed by the symbol `sym`.
    pub fn remove_symbol(&mut self, sym: &str) -> Option<Value> {
        let e = self.extra.as_mut()?;
        e.symbol_accessors.shift_remove(sym);
        e.hidden_symbols.retain(|k| k.as_ref() != sym);
        e.symbols.shift_remove(sym)
    }

    /// (0024) Make the symbol key `sym` non-enumerable.
    pub fn hide_symbol(&mut self, sym: Arc<str>) {
        let e = self.extra_mut();
        if !e.hidden_symbols.contains(&sym) {
            e.hidden_symbols.push(sym);
        }
    }

    /// (subnet patch) Its prototype: the default (`Object.prototype`),
    /// none (`null`), or an object.
    pub fn proto_of(&self) -> Proto {
        match &self.proto {
            None => Proto::Default,
            Some(Value::Object(p)) => Proto::Object(p.clone()),
            Some(_) => Proto::Null,
        }
    }

    /// (subnet patch) The built-in prototype this object is (`Object.prototype`,
    /// `Array.prototype`, `Error.prototype`, …), by name.
    pub fn builtin_proto(&self) -> Option<&str> {
        match self.kind() {
            ObjectKind::Builtin(n) if n.ends_with(".prototype") => Some(n),
            _ => None,
        }
    }

    /// Whether the object has any accessor of its own.
    pub fn has_accessors(&self) -> bool {
        self.extra.as_ref().is_some_and(|e| !e.accessors.is_empty())
    }

    /// (0025) How far it is closed (0 open, 1 not extensible, 2 sealed,
    /// 3 frozen).
    pub fn level(&self) -> u8 {
        self.extra.as_ref().map_or(0, |e| e.level)
    }

    /// (0025) Close it further (`preventExtensions`, `seal`, `freeze`).
    pub fn close(&mut self, level: u8) {
        let e = self.extra_mut();
        e.level = e.level.max(level);
    }

    /// (0025) Whether the own property `key` (a symbol's if `symbol`) may be
    /// assigned.
    pub fn is_writable(&self, key: &str, symbol: bool) -> bool {
        let Some(e) = &self.extra else { return true };
        let accessor = if symbol { e.symbol_accessors.contains_key(key) } else { e.accessors.contains_key(key) };
        if accessor {
            return true;
        }
        let list = if symbol { &e.readonly_symbols } else { &e.readonly };
        !(e.level >= 3 || list.iter().any(|k| k.as_ref() == key))
    }

    /// (0025) Whether the own property `key` may be deleted or redefined.
    pub fn is_configurable(&self, key: &str, symbol: bool) -> bool {
        let Some(e) = &self.extra else { return true };
        let list = if symbol { &e.fixed_symbols } else { &e.fixed };
        !(e.level >= 2 || list.iter().any(|k| k.as_ref() == key))
    }

    /// (0025) Set the attributes of the own property `key`.
    pub fn set_attributes(&mut self, key: &Arc<str>, symbol: bool, writable: bool, configurable: bool) {
        let e = self.extra_mut();
        let (ro, fx) = if symbol { (&mut e.readonly_symbols, &mut e.fixed_symbols) } else { (&mut e.readonly, &mut e.fixed) };
        ro.retain(|k| k != key);
        fx.retain(|k| k != key);
        if !writable {
            ro.push(key.clone());
        }
        if !configurable {
            fx.push(key.clone());
        }
    }

    /// (0028) Make these own string keys read-only and fixed at once.
    pub fn fix_all(&mut self, keys: &[Arc<str>]) {
        let e = self.extra_mut();
        e.readonly.extend(keys.iter().cloned());
        e.fixed.extend(keys.iter().cloned());
    }

    /// (0025) Make the symbol key `sym` enumerable again (or not).
    pub fn show_symbol(&mut self, sym: &str) {
        if let Some(e) = self.extra.as_mut() {
            e.hidden_symbols.retain(|k| k.as_ref() != sym);
        }
    }

    /// (0025) Make `key` enumerable again.
    pub fn show(&mut self, key: &str) {
        if let Some(e) = self.extra.as_mut() {
            e.hidden.retain(|k| k.as_ref() != key);
        }
    }

    /// Make `key` non-enumerable.
    pub fn hide(&mut self, key: Arc<str>) {
        let e = self.extra_mut();
        if !e.hidden.contains(&key) {
            e.hidden.push(key);
        }
    }

    pub fn is_enumerable(&self, key: &str) -> bool {
        self.extra.as_ref().is_none_or(|e| !e.hidden.iter().any(|k| k.as_ref() == key))
    }

    /// The own enumerable properties, in order (accessors as `undefined`).
    pub fn enumerable(&self) -> impl Iterator<Item = (&Arc<str>, &Value)> {
        let hidden: &[Arc<str>] = self.extra.as_ref().map_or(&[], |e| &e.hidden);
        self.props.iter().filter(move |(k, _)| !hidden.contains(k))
    }

    /// The values held outside the properties: the prototype, accessors'
    /// functions, a class's links.
    fn links(&self) -> Vec<Value> {
        let mut out: Vec<Value> = self.proto.iter().cloned().collect();
        if let Some(e) = &self.extra {
            for a in e.accessors.values() {
                out.extend(a.get.iter().cloned());
                out.extend(a.set.iter().cloned());
            }
            out.extend(e.symbols.values().cloned());
            for a in e.symbol_accessors.values() {
                out.extend(a.get.iter().cloned());
                out.extend(a.set.iter().cloned());
            }
            match &e.kind {
                ObjectKind::Class(c) => {
                    out.push(c.constructor.clone());
                    out.push(c.prototype.clone());
                    out.extend(c.parent.iter().cloned());
                    out.extend(c.fields.iter().cloned());
                    out.extend(c.field_keys.iter().cloned());
                }
                ObjectKind::Iterator(it) => {
                    out.push(it.source.clone());
                    out.extend(it.next.iter().cloned());
                }
                ObjectKind::Bound(b) => {
                    out.push(b.target.clone());
                    out.push(b.this.clone());
                    out.extend(b.args.iter().cloned());
                }
                ObjectKind::Ext(x) => match &**x {
                    Ext::WeakRef(v) | Ext::Registry(v) | Ext::Boxed(v) => out.push(v.clone()),
                    Ext::Helper(h) => {
                        out.extend([h.src.clone(), h.next.clone(), h.f.clone()]);
                        if let Some((a, b)) = &h.inner {
                            out.extend([a.clone(), b.clone()]);
                        }
                    }
                    Ext::View { buffer, .. } => out.push(buffer.clone()),
                    Ext::Url { params: Some(p), .. } => out.push(p.clone()),
                    Ext::Params { url: Some(u), .. } => out.push(u.clone()),
                    Ext::Proxy { target, handler } => {
                        out.push(target.clone());
                        out.extend(handler.iter().cloned());
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        out
    }

    /// The `i`th value a walk steps into: the properties' values, then
    /// (`links`) the values outside them.
    fn child(&self, i: usize, links: bool) -> Option<Value> {
        if let Some((_, v)) = self.props.get_index(i) {
            return Some(v.clone());
        }
        if !links {
            return None;
        }
        self.links().into_iter().nth(i - self.props.len())
    }
}

impl Contents for ObjectData {
    fn drain_values(&mut self, out: &mut Vec<Value>) {
        out.extend(self.links());
        out.extend(self.props.drain(..).map(|(_, v)| v));
        self.proto = None;
        self.extra = None;
    }
    fn wrap(shared: Shared<Self>) -> Container {
        Container::Object(shared)
    }
    fn unwrap(container: &Container) -> Option<Shared<Self>> {
        match container {
            Container::Object(o) => Some(o.clone()),
            _ => None,
        }
    }
    fn wrap_weak(weak: Weak<Slot<Self>>) -> WeakContainer {
        WeakContainer::Object(weak)
    }
}

impl Contents for Closure {
    fn drain_values(&mut self, out: &mut Vec<Value>) {
        std::mem::take(&mut self.captured).into_iter().for_each(|cell| unwrap_cell(cell, out));
        out.extend(self.props.take().map(Value::Object));
        out.extend(self.home.take());
    }
    fn wrap(shared: Shared<Self>) -> Container {
        Container::Function(shared)
    }
    fn unwrap(container: &Container) -> Option<Shared<Self>> {
        match container {
            Container::Function(f) => Some(f.clone()),
            _ => None,
        }
    }
    fn wrap_weak(weak: Weak<Slot<Self>>) -> WeakContainer {
        WeakContainer::Function(weak)
    }
}

/// (subnet patch) What a cell holds: one variable's value.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CellData(pub Value);

impl Default for CellData {
    fn default() -> Self {
        CellData(Value::Undefined)
    }
}

impl Contents for CellData {
    fn drain_values(&mut self, out: &mut Vec<Value>) {
        out.push(std::mem::replace(&mut self.0, Value::Undefined));
    }
    fn wrap(shared: Shared<Self>) -> Container {
        Container::Cell(shared)
    }
    fn unwrap(container: &Container) -> Option<Shared<Self>> {
        match container {
            Container::Cell(c) => Some(c.clone()),
            _ => None,
        }
    }
    fn wrap_weak(weak: Weak<Slot<Self>>) -> WeakContainer {
        WeakContainer::Cell(weak)
    }
}

/// (subnet patch) What a `Set` or `Map` holds: its entries in insertion
/// order, found by their key's SameValueZero identity (`MapKey`). A set's
/// entries have `undefined` for their value.
///
/// (subnet patch) Each entry has a stamp, larger than any before it, kept
/// while the key stays: iterators go by them (see `IterState`).
#[derive(Debug, Clone, Default)]
pub struct MapData {
    pub is_set: bool,
    /// (0025) A `WeakMap` or `WeakSet`: object keys only, not iterable,
    /// no `size` (nothing is collected while a run lives).
    pub weak: bool,
    entries: IndexMap<MapKey, (Value, Value)>,
    /// The entries' stamps, in their order (so ascending).
    stamps: Vec<u64>,
    next_stamp: u64,
    /// (0026) A subclass's prototype (`class X extends Map`).
    pub proto: Option<Value>,
    /// (0026) Its other properties (a subclass's fields), in an object of
    /// their own.
    pub props: Option<ObjectRef>,
}

/// (subnet patch) A key as SameValueZero compares it: numbers by value
/// (`1` and `1.0` alike, `NaN` equal to itself, `-0` as `0`), strings by
/// content, containers by identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MapKey {
    Undefined,
    Null,
    Bool(bool),
    Int(i64),
    Num(u64),
    Str(Arc<str>),
    Ref(usize),
    Builtin(Arc<str>, Arc<str>),
    Other(u64),
}

impl MapKey {
    pub fn of(v: &Value) -> MapKey {
        match v {
            Value::Undefined => MapKey::Undefined,
            Value::Null => MapKey::Null,
            Value::Bool(b) => MapKey::Bool(*b),
            Value::Int(n) => MapKey::Int(*n),
            Value::Float(f) => {
                if f.is_nan() {
                    MapKey::Num(f64::NAN.to_bits())
                } else if f.fract() == 0.0 && f.abs() < 9.0e15 {
                    MapKey::Int(*f as i64)
                } else {
                    MapKey::Num(f.to_bits())
                }
            }
            Value::String(s) => MapKey::Str(s.clone()),
            Value::Array(a) => MapKey::Ref(a.addr()),
            Value::Object(o) => match o.builtin_identity() {
                Some(n) => MapKey::Builtin(Arc::from("#builtin"), n),
                None => MapKey::Ref(o.addr()),
            },
            Value::Symbol(s) => MapKey::Builtin(Arc::from("#symbol"), s.clone()),
            Value::Map(m) => MapKey::Ref(m.addr()),
            Value::Function(f) => MapKey::Ref(f.addr()),
            Value::BuiltinMethod { object_name, method_name } => MapKey::Builtin(object_name.clone(), method_name.clone()),
            Value::Generator(g) => MapKey::Other(g.id),
            Value::Uninit | Value::Hole => MapKey::Undefined,
            Value::Spread(_) => MapKey::Other(u64::MAX),
            Value::BigInt(b) => MapKey::Builtin(Arc::from("#bigint"), Arc::from(b.to_string().as_str())),
        }
    }
}

impl MapData {
    pub fn new(is_set: bool) -> Self {
        MapData { is_set, ..MapData::default() }
    }

    /// The position of the first entry stamped `cursor` or later.
    fn position_from(&self, cursor: u64) -> usize {
        self.stamps.partition_point(|s| *s < cursor)
    }

    /// The first entry stamped `cursor` or later, with its stamp.
    pub fn entry_from(&self, cursor: u64) -> Option<(&Value, &Value, u64)> {
        let p = self.position_from(cursor);
        self.entries.get_index(p).map(|(_, (k, v))| (k, v, self.stamps[p]))
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn get(&self, key: &Value) -> Option<Value> {
        self.entries.get(&MapKey::of(key)).map(|(_, v)| v.clone())
    }
    pub fn has(&self, key: &Value) -> bool {
        self.entries.contains_key(&MapKey::of(key))
    }
    /// Set `key` to `value`, keeping its place if it is there already.
    /// Returns what it replaced, to be dropped by the caller.
    pub fn insert(&mut self, key: Value, value: Value) -> Option<(Value, Value)> {
        // `-0` is stored as `0`, as JavaScript does.
        let key = match key {
            Value::Float(0.0) => Value::Int(0),
            k => k,
        };
        let k = MapKey::of(&key);
        match self.entries.get_mut(&k) {
            Some(slot) => Some((std::mem::replace(&mut slot.0, key), std::mem::replace(&mut slot.1, value))),
            None => {
                self.entries.insert(k, (key, value));
                self.stamps.push(self.next_stamp);
                self.next_stamp += 1;
                None
            }
        }
    }
    /// Remove `key`, keeping the others' order. Returns the entry removed.
    pub fn remove(&mut self, key: &Value) -> Option<(Value, Value)> {
        let (i, _, e) = self.entries.shift_remove_full(&MapKey::of(key))?;
        self.stamps.remove(i);
        Some(e)
    }
    pub fn clear(&mut self) -> Vec<(Value, Value)> {
        self.stamps.clear();
        self.entries.drain(..).map(|(_, e)| e).collect()
    }
    /// The entries, in order: (key, value), a set's value being `undefined`.
    pub fn entries(&self) -> impl Iterator<Item = &(Value, Value)> {
        self.entries.values()
    }
    /// What `for … of` gives: a set's values, a map's `[key, value]` pairs.
    pub fn items(&self) -> Vec<Value> {
        if self.is_set {
            self.entries.values().map(|(k, _)| k.clone()).collect()
        } else {
            self.entries.values().map(|(k, v)| Value::array(vec![k.clone(), v.clone()])).collect()
        }
    }
    fn child(&self, i: usize) -> Option<Value> {
        if self.is_set {
            self.entries.get_index(i).map(|(_, (k, _))| k.clone())
        } else {
            self.entries.get_index(i / 2).map(|(_, (k, v))| if i.is_multiple_of(2) { k.clone() } else { v.clone() })
        }
    }
}

impl Serialize for MapData {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let entries: Vec<&(Value, Value)> = self.entries.values().collect();
        (self.is_set, entries, &self.stamps, self.next_stamp, self.weak, &self.proto, &self.props).serialize(s)
    }
}

impl<'de> Deserialize<'de> for MapData {
    /// The keys are made again from the entries: a container key is known by
    /// its identity, which is new in a new process.
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let (is_set, entries, stamps, next_stamp, weak, proto, props): (bool, Vec<(Value, Value)>, Vec<u64>, u64, bool, Option<Value>, Option<ObjectRef>) = Deserialize::deserialize(d)?;
        let mut m = MapData::new(is_set);
        m.weak = weak;
        m.proto = proto;
        m.props = props;
        for (k, v) in entries {
            m.insert(k, v);
        }
        // (subnet patch) The stamps as they were, so iterators go on where
        // they were.
        if stamps.len() != m.stamps.len() || stamps.windows(2).any(|w| w[0] >= w[1]) || stamps.last().is_some_and(|s| *s >= next_stamp) {
            return Err(serde::de::Error::custom("a Set's or Map's stamps are inconsistent"));
        }
        m.stamps = stamps;
        m.next_stamp = next_stamp;
        Ok(m)
    }
}

impl Contents for MapData {
    fn drain_values(&mut self, out: &mut Vec<Value>) {
        for (k, v) in self.clear() {
            out.push(k);
            out.push(v);
        }
        out.extend(self.proto.take());
        out.extend(self.props.take().map(Value::Object));
    }
    fn wrap(shared: Shared<Self>) -> Container {
        Container::Map(shared)
    }
    fn unwrap(container: &Container) -> Option<Shared<Self>> {
        match container {
            Container::Map(m) => Some(m.clone()),
            _ => None,
        }
    }
    fn wrap_weak(weak: Weak<Slot<Self>>) -> WeakContainer {
        WeakContainer::Map(weak)
    }
}

#[doc(hidden)]
pub struct Slot<T: Contents> {
    data: RwLock<T>,
}

impl<T: Contents> Drop for Slot<T> {
    /// Iterative, so dropping a long chain (`cur.next = n; cur = n` a million
    /// times) cannot overflow the native stack.
    fn drop(&mut self) {
        let data = self.data.get_mut().unwrap_or_else(PoisonError::into_inner);
        let mut pending = Vec::new();
        data.drain_values(&mut pending);
        drop_values(pending);
    }
}

fn drop_values(mut pending: Vec<Value>) {
    while let Some(v) = pending.pop() {
        match v {
            // The last reference: empty it here, so its own drop has nothing
            // to recurse into. (`try_unwrap`, not `get_mut`: the collector's
            // weak references must not make this recursive.)
            Value::Array(a) => {
                if let Ok(mut slot) = Arc::try_unwrap(a.0) {
                    slot.data
                        .get_mut()
                        .unwrap_or_else(PoisonError::into_inner)
                        .drain_values(&mut pending);
                }
            }
            Value::Object(o) => {
                if let Ok(mut slot) = Arc::try_unwrap(o.0) {
                    slot.data
                        .get_mut()
                        .unwrap_or_else(PoisonError::into_inner)
                        .drain_values(&mut pending);
                }
            }
            Value::Map(m) => {
                if let Ok(mut slot) = Arc::try_unwrap(m.0) {
                    slot.data
                        .get_mut()
                        .unwrap_or_else(PoisonError::into_inner)
                        .drain_values(&mut pending);
                }
            }
            Value::Spread(inner) => pending.push(*inner),
            Value::Function(f) => {
                if let Ok(mut slot) = Arc::try_unwrap(f.0) {
                    slot.data
                        .get_mut()
                        .unwrap_or_else(PoisonError::into_inner)
                        .drain_values(&mut pending);
                }
            }
            Value::Generator(g) => {
                g.captured.into_iter().for_each(|cell| unwrap_cell(cell, &mut pending));
                pending.extend(g.args);
                if let Some(l) = g.this {
                    pending.extend(l.this);
                    pending.extend(l.proto);
                }
                if let Some(frame) = g.suspended {
                    pending.extend(frame.locals);
                    frame.cells.into_iter().flatten().for_each(|cell| unwrap_cell(cell, &mut pending));
                    pending.extend(frame.stack);
                }
            }
            _ => {}
        }
    }
}

/// The last reference to a cell: its value joins `pending` (see `drop_values`).
fn unwrap_cell(cell: CellRef, pending: &mut Vec<Value>) {
    if let Ok(mut slot) = Arc::try_unwrap(cell.0) {
        slot.data
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .drain_values(pending);
    }
}

/// A reference to a shared array, object or cell.
pub struct Shared<T: Contents>(Arc<Slot<T>>);

/// A reference to an array.
pub type ArrayRef = Shared<ArrayData>;
/// A reference to an object.
pub type ObjectRef = Shared<ObjectData>;
/// (subnet patch) A reference to a function.
pub type FunctionRef = Shared<Closure>;
/// (subnet patch) A captured variable: a reference to its value, shared by
/// the frame that declared it and the closures that use it.
pub type CellRef = Shared<CellData>;
/// (subnet patch) A reference to a `Set` or `Map`.
pub type MapRef = Shared<MapData>;

impl<T: Contents> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Shared(self.0.clone())
    }
}

impl<T: Contents> Default for Shared<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T: Contents> Shared<T> {
    pub fn new(data: T) -> Self {
        let shared = Shared(Arc::new(Slot {
            data: RwLock::new(data),
        }));
        register(&shared);
        shared
    }

    /// Read the contents. Panics if they are being changed at the same time,
    /// which would be a bug in the VM.
    pub fn borrow(&self) -> RwLockReadGuard<'_, T> {
        match self.0.data.try_read() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => panic!("zapcode: a container was read while being changed"),
        }
    }

    /// Change the contents. Panics if they are borrowed at the same time.
    pub fn borrow_mut(&self) -> RwLockWriteGuard<'_, T> {
        match self.0.data.try_write() {
            Ok(g) => g,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => panic!("zapcode: a container was changed while borrowed"),
        }
    }

    /// The same container (JavaScript identity).
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The container's identity as a number.
    pub fn addr(&self) -> usize {
        Arc::as_ptr(&self.0) as *const u8 as usize
    }

    /// How many references to this container exist.
    pub fn references(&self) -> usize {
        Arc::strong_count(&self.0)
    }

    /// Take the contents out, leaving it empty.
    pub fn take(&self) -> T {
        std::mem::take(&mut *self.borrow_mut())
    }

    /// Replace the contents, returning the old ones.
    pub fn replace(&self, data: T) -> T {
        std::mem::replace(&mut *self.borrow_mut(), data)
    }
}

impl ArrayRef {
    pub fn len(&self) -> usize {
        self.borrow().len()
    }
    pub fn is_empty(&self) -> bool {
        self.borrow().is_empty()
    }
    /// The element at `i` (a reference to it, if it is a container); a
    /// hole reads as `undefined`.
    pub fn get(&self, i: usize) -> Option<Value> {
        self.borrow().get(i).map(|v| if matches!(v, Value::Hole) { Value::Undefined } else { v.clone() })
    }
    /// A shallow copy of the elements (holes as `undefined`).
    pub fn to_vec(&self) -> Vec<Value> {
        self.borrow().iter().map(|v| if matches!(v, Value::Hole) { Value::Undefined } else { v.clone() }).collect()
    }
    /// (0025) A shallow copy of the elements, holes kept.
    pub fn raw_vec(&self) -> Vec<Value> {
        self.borrow().items.clone()
    }
    /// (0025) Replace the items (its other properties kept), giving back the old.
    pub fn set_items(&self, items: Vec<Value>) -> Vec<Value> {
        std::mem::replace(&mut self.borrow_mut().items, items)
    }
    /// (0025) Take the items out.
    pub fn take_items(&self) -> Vec<Value> {
        std::mem::take(&mut self.borrow_mut().items)
    }
    /// (0025) Its own enumerable string keys: the indices that are no
    /// holes, then its other properties'.
    pub fn own_keys(&self) -> Vec<Arc<str>> {
        let d = self.borrow();
        let mut out: Vec<Arc<str>> = d.items.iter().enumerate().filter(|(_, v)| !matches!(v, Value::Hole)).map(|(i, _)| Arc::from(i.to_string().as_str())).collect();
        if let Some(p) = &d.props {
            out.extend(p.borrow().enumerable().map(|(k, _)| k.clone()));
        }
        out
    }
    /// (0025) Whether it has the own property `key` (an index that is no
    /// hole, `length`, or one of its other properties).
    pub fn has_own(&self, key: &str) -> bool {
        if key == "length" {
            return true;
        }
        let d = self.borrow();
        if is_index_key(key) {
            return key.parse::<usize>().ok().and_then(|i| d.items.get(i)).is_some_and(|v| !matches!(v, Value::Hole));
        }
        d.props.as_ref().is_some_and(|p| p.borrow().has_own(key))
    }
    /// (0025) Its other properties, if it has any.
    pub fn props(&self) -> Option<ObjectRef> {
        self.borrow().props.clone()
    }
    pub fn push(&self, v: Value) {
        self.borrow_mut().push(v);
    }
}

impl ObjectRef {
    pub fn len(&self) -> usize {
        self.borrow().len()
    }
    pub fn is_empty(&self) -> bool {
        self.borrow().is_empty()
    }
    pub fn get(&self, key: &str) -> Option<Value> {
        self.borrow().get(key).cloned()
    }
    pub fn contains_key(&self, key: &str) -> bool {
        self.borrow().contains_key(key)
    }
    pub fn insert(&self, key: Arc<str>, v: Value) -> Option<Value> {
        self.borrow_mut().insert(key, v)
    }
    /// A shallow copy of the own properties (enumerable or not).
    pub fn to_map(&self) -> ObjectMap {
        self.borrow().props.clone()
    }
    /// (subnet patch) Its prototype, as it is held (see `Proto`).
    pub fn proto(&self) -> Option<Value> {
        self.borrow().proto.clone()
    }

    /// (subnet patch) Its prototype: the default, none, or an object.
    pub fn proto_of(&self) -> Proto {
        self.borrow().proto_of()
    }

    /// (subnet patch) What makes a built-in object the one it is, whichever
    /// copy of it this is: a built-in global or prototype by its name, a
    /// built-in error class by its. The VM makes them afresh (in each run,
    /// after each resume, for each error), so they are told apart by this,
    /// not by address, and they cannot be changed.
    pub fn builtin_identity(&self) -> Option<Arc<str>> {
        let o = self.borrow();
        match o.kind() {
            ObjectKind::Builtin(n) => Some(n.clone()),
            ObjectKind::Class(c) => match &c.constructor {
                Value::BuiltinMethod { object_name, method_name } if object_name.as_ref() == "__error__" => {
                    Some(Arc::from(format!("class {method_name}").as_str()))
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// (subnet patch) The same object: by address, or the same built-in.
    pub fn same(&self, other: &ObjectRef) -> bool {
        if self.ptr_eq(other) {
            return true;
        }
        match (self.builtin_identity(), other.builtin_identity()) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    /// (subnet patch) A data property, own or inherited (getters are not
    /// run: an accessor reads as missing).
    /// (0030) Whether `key`, found along its chain, is a getter.
    pub fn lookup_getter(&self, key: &str) -> bool {
        let mut cur = self.clone();
        for _ in 0..=MAX_VALUE_DEPTH {
            let next = {
                let data = cur.borrow();
                if let Some(a) = data.accessor(key) {
                    return a.get.is_some();
                }
                if data.get(key).is_some() {
                    return false;
                }
                match data.proto_of() {
                    Proto::Object(p) => p,
                    _ => return false,
                }
            };
            cur = next;
        }
        false
    }

    pub fn lookup_data(&self, key: &str) -> Option<Value> {
        let mut cur = self.clone();
        for _ in 0..=MAX_VALUE_DEPTH {
            let next = {
                let data = cur.borrow();
                if data.accessor(key).is_some() {
                    return None;
                }
                if let Some(v) = data.get(key) {
                    return Some(v.clone());
                }
                match data.proto_of() {
                    Proto::Object(p) => p,
                    _ => return None,
                }
            };
            cur = next;
        }
        None
    }

    /// (subnet patch) Whether it is an error: `Error.prototype` is on its chain.
    pub fn is_error(&self) -> bool {
        let mut cur = self.clone();
        for _ in 0..=MAX_VALUE_DEPTH {
            let next = {
                let data = cur.borrow();
                if data.builtin_proto() == Some("Error.prototype") {
                    return true;
                }
                match data.proto_of() {
                    Proto::Object(p) => p,
                    _ => return false,
                }
            };
            cur = next;
        }
        false
    }

    /// (0029) Its `stack` as V8's accessor gives it: what was assigned, or
    /// the frames captured when it was made under `name: message` as they
    /// are when first asked for (then kept), on it or its chain.
    pub fn stack_value(&self) -> Value {
        let mut cur = self.clone();
        for _ in 0..=crate::sandbox::MAX_VALUE_DEPTH {
            let next = {
                let d = cur.borrow();
                if let Some(v) = d.symbol(ERR_STACK) {
                    return v.clone();
                }
                if let Some(Value::String(frames)) = d.symbol(ERR_FRAMES).cloned() {
                    drop(d);
                    let v = Value::String(Arc::from(format!("{}{frames}", cur.stack_header()).as_str()));
                    cur.borrow_mut().set_symbol(Arc::from(ERR_STACK), v.clone());
                    return v;
                }
                match d.proto_of() {
                    Proto::Object(p) => p,
                    _ => return Value::Undefined,
                }
            };
            cur = next;
        }
        Value::Undefined
    }

    /// (0030) Its `stack` made with this first line (its `name` or
    /// `message` a getter, called for it), if it is still to be made.
    pub fn stack_with_header(&self, header: &str) -> Value {
        let mut cur = self.clone();
        for _ in 0..=crate::sandbox::MAX_VALUE_DEPTH {
            let next = {
                let d = cur.borrow();
                if let Some(v) = d.symbol(ERR_STACK) {
                    return v.clone();
                }
                if let Some(Value::String(frames)) = d.symbol(ERR_FRAMES).cloned() {
                    drop(d);
                    let v = Value::String(Arc::from(format!("{header}{frames}").as_str()));
                    cur.borrow_mut().set_symbol(Arc::from(ERR_STACK), v.clone());
                    return v;
                }
                match d.proto_of() {
                    Proto::Object(p) => p,
                    _ => return Value::Undefined,
                }
            };
            cur = next;
        }
        Value::Undefined
    }

    /// (0030) Whether its `stack`'s first line is still to be made.
    pub fn stack_pending(&self) -> bool {
        let mut cur = self.clone();
        for _ in 0..=crate::sandbox::MAX_VALUE_DEPTH {
            let next = {
                let d = cur.borrow();
                if d.symbol(ERR_STACK).is_some() {
                    return false;
                }
                if d.symbol(ERR_FRAMES).is_some() {
                    return true;
                }
                match d.proto_of() {
                    Proto::Object(p) => p,
                    _ => return false,
                }
            };
            cur = next;
        }
        false
    }

    /// (0030) Whether its `name` or `message` is a getter (with no host
    /// view of it): what makes its text a call of the loop.
    pub fn error_text_calls(&self) -> bool {
        if self.borrow().symbol(HOST_VIEW).is_some() {
            return false;
        }
        ["name", "message"].iter().any(|k| self.lookup_getter(k))
    }

    /// (0029) Its own `stack`: V8's accessor (the one getter and setter all
    /// errors share), its first own property; what it gives is kept apart.
    pub fn define_stack(&self, frames: Option<Value>, stack: Option<Value>) {
        let mut d = self.borrow_mut();
        let k: Arc<str> = Arc::from("stack");
        if d.accessor("stack").is_none() || !d.has_own("stack") {
            d.remove("stack");
            d.insert_first(k.clone(), Value::Undefined);
            d.define_accessor(k.clone(), Value::BuiltinMethod { object_name: Arc::from("__stackget__"), method_name: Arc::from("") }, false);
            d.define_accessor(k.clone(), Value::BuiltinMethod { object_name: Arc::from("__stackset__"), method_name: Arc::from("") }, true);
            d.hide(k);
        }
        d.remove_symbol(ERR_STACK);
        d.remove_symbol(ERR_FRAMES);
        if let Some(f) = frames {
            d.set_symbol(Arc::from(ERR_FRAMES), f);
        }
        if let Some(v) = stack {
            d.set_symbol(Arc::from(ERR_STACK), v);
        }
    }

    /// (0032) Its `stack`'s first line: `name: message`, or as node's
    /// `prepareStackTrace` makes it for one of its own errors (one that has
    /// `Symbol.for("kIsNodeError")`, on its chain): `name [code]: message`.
    pub fn stack_header(&self) -> String {
        let mut cur = self.clone();
        let mut node = false;
        for _ in 0..=MAX_VALUE_DEPTH {
            let next = {
                let d = cur.borrow();
                if d.symbol(NODE_ERROR).is_some() || d.symbol_accessor(NODE_ERROR).is_some() {
                    node = true;
                    break;
                }
                match d.proto_of() {
                    Proto::Object(p) => p,
                    _ => break,
                }
            };
            cur = next;
        }
        if !node {
            return self.error_text();
        }
        let text = |k: &str, default: &str| match self.lookup_data(k) {
            None => default.to_string(),
            Some(v) => v.to_js_string(),
        };
        format!("{} [{}]: {}", text("name", "Error"), text("code", "undefined"), text("message", ""))
    }

    /// (subnet patch) What `Error.prototype.toString` gives: `name: message`
    /// (either alone if the other is empty).
    pub fn error_text(&self) -> String {
        // (0028) A host's error whose name and message are its view's
        // (`HOST_VIEW`, as the prelude's `DOMException`'s).
        let view = match self.borrow().symbol(HOST_VIEW) {
            Some(Value::Object(v)) => Some(v.clone()),
            _ => None,
        };
        let text = |k: &str, default: &str| match view.as_ref().and_then(|v| v.borrow().get(k).cloned()).or_else(|| self.lookup_data(k)) {
            None | Some(Value::Undefined) => default.to_string(),
            Some(v) => v.to_js_string(),
        };
        let (name, message) = (text("name", "Error"), text("message", ""));
        match (name.is_empty(), message.is_empty()) {
            (true, _) => message,
            (_, true) => name,
            _ => format!("{name}: {message}"),
        }
    }
}

impl FunctionRef {
    pub fn func_id(&self) -> FunctionId {
        self.borrow().func_id
    }
    /// An own data property of the function (not an accessor's).
    pub fn get(&self, key: &str) -> Option<Value> {
        let p = self.borrow().props.clone()?;
        let b = p.borrow();
        if b.accessor(key).is_some() {
            return None;
        }
        b.get(key).cloned()
    }
    /// (0032) Whether it has an own property `key` (data or accessor) in
    /// its own object.
    pub fn has_own(&self, key: &str) -> bool {
        self.borrow().props.as_ref().is_some_and(|p| p.borrow().has_own(key))
    }
    pub fn insert(&self, key: Arc<str>, v: Value) -> Option<Value> {
        self.props_mut().borrow_mut().insert(key, v)
    }
    /// (0032) Its own properties' object, if it has one.
    pub fn props(&self) -> Option<ObjectRef> {
        self.borrow().props.clone()
    }
    /// (0032) Its own properties' object, made when first needed.
    pub fn props_mut(&self) -> ObjectRef {
        self.borrow_mut().props.get_or_insert_with(|| Shared::new(ObjectData::new(ObjectMap::new(), Some(Value::Null)))).clone()
    }
}

impl CellRef {
    pub fn cell(v: Value) -> Self {
        Shared::new(CellData(v))
    }
    pub fn get(&self) -> Value {
        self.borrow().0.clone()
    }
    pub fn set(&self, v: Value) {
        let old = std::mem::replace(&mut self.borrow_mut().0, v);
        drop(old);
    }
}

impl From<Vec<Value>> for ArrayRef {
    fn from(v: Vec<Value>) -> Self {
        Shared::new(ArrayData::from(v))
    }
}

impl FromIterator<Value> for ArrayRef {
    fn from_iter<I: IntoIterator<Item = Value>>(iter: I) -> Self {
        Shared::new(ArrayData::from(iter.into_iter().collect::<Vec<_>>()))
    }
}

impl FromIterator<(Arc<str>, Value)> for ObjectRef {
    fn from_iter<I: IntoIterator<Item = (Arc<str>, Value)>>(iter: I) -> Self {
        Shared::new(ObjectData::from(iter.into_iter().collect::<ObjectMap>()))
    }
}

impl From<ObjectMap> for ObjectRef {
    fn from(m: ObjectMap) -> Self {
        Shared::new(ObjectData::from(m))
    }
}

#[doc(hidden)]
#[derive(Clone)]
pub enum Container {
    Array(ArrayRef),
    Object(ObjectRef),
    Cell(CellRef),
    Map(MapRef),
    Function(FunctionRef),
}

impl Container {
    fn addr(&self) -> usize {
        match self {
            Container::Array(a) => a.addr(),
            Container::Object(o) => o.addr(),
            Container::Cell(c) => c.addr(),
            Container::Map(m) => m.addr(),
            Container::Function(f) => f.addr(),
        }
    }
    fn clear(&self) {
        // Take the contents out first and drop them after the borrow ends:
        // dropping can cascade into other containers.
        match self {
            Container::Array(a) => drop(a.take()),
            Container::Object(o) => drop(o.take()),
            Container::Cell(c) => drop(c.take()),
            Container::Map(m) => {
                let old = m.borrow_mut().clear();
                drop(old);
            }
            Container::Function(f) => drop(f.take()),
        }
    }
}

// ── Debug: bounded, cycle-safe ───────────────────────────────────────────

/// How many containers one `{:?}` prints before eliding the rest: a shared
/// DAG expands exponentially when printed as a tree.
const DEBUG_BUDGET: usize = 10_000;

thread_local! {
    static DEBUG_STATE: RefCell<(Vec<usize>, usize)> = const { RefCell::new((Vec::new(), 0)) };
}

fn debug_container(
    addr: usize,
    f: &mut fmt::Formatter<'_>,
    body: impl FnOnce(&mut fmt::Formatter<'_>) -> fmt::Result,
) -> fmt::Result {
    let verdict = DEBUG_STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.0.is_empty() {
            s.1 = 0;
        }
        s.1 += 1;
        if s.0.contains(&addr) {
            Some("[Circular]")
        } else if s.0.len() >= MAX_VALUE_DEPTH || s.1 > DEBUG_BUDGET {
            Some("[…]")
        } else {
            s.0.push(addr);
            None
        }
    });
    if let Some(text) = verdict {
        return f.write_str(text);
    }
    let r = body(f);
    DEBUG_STATE.with(|s| s.borrow_mut().0.pop());
    r
}

impl fmt::Debug for ArrayRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug_container(self.addr(), f, |f| f.debug_list().entries(self.borrow().iter()).finish())
    }
}

impl fmt::Debug for ObjectRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug_container(self.addr(), f, |f| f.debug_map().entries(self.borrow().iter()).finish())
    }
}

impl fmt::Debug for FunctionRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug_container(self.addr(), f, |f| {
            let c = self.borrow();
            f.debug_struct("Closure")
                .field("func_id", &c.func_id)
                .field("captured", &c.captured)
                .field("props", &c.props)
                .finish()
        })
    }
}

impl fmt::Debug for MapRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug_container(self.addr(), f, |f| {
            let m = self.borrow();
            f.write_str(if m.is_set { "Set" } else { "Map" })?;
            if m.is_set {
                f.debug_set().entries(m.entries().map(|(k, _)| k)).finish()
            } else {
                f.debug_map().entries(m.entries().map(|(k, v)| (k, v))).finish()
            }
        })
    }
}

impl fmt::Debug for CellRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        debug_container(self.addr(), f, |f| f.debug_tuple("Cell").field(&self.borrow().0).finish())
    }
}

// ── Serialisation: containers by id inside a snapshot ────────────────────
//
// Inside `encode_graph`/`decode_graph` a container serialises as its number;
// each container's contents are written once, separately. That keeps sharing
// (two references stay one array) and cycles, and no walk recurses through
// containers. Outside them (a host serialising a `Value` itself) contents are
// written in place, which fails cleanly past `MAX_VALUE_DEPTH` (or on a cycle).

enum GraphCtx {
    Encode {
        ids: HashMap<usize, u32>,
        queue: Vec<Container>,
    },
    Decode {
        table: Vec<Container>,
    },
}

thread_local! {
    static GRAPH: RefCell<Option<GraphCtx>> = const { RefCell::new(None) };
    static INLINE_DEPTH: RefCell<usize> = const { RefCell::new(0) };
}

struct GraphGuard;

impl GraphGuard {
    fn set(ctx: GraphCtx) -> Self {
        GRAPH.with(|g| *g.borrow_mut() = Some(ctx));
        GraphGuard
    }
}

impl Drop for GraphGuard {
    fn drop(&mut self) {
        let ctx = GRAPH.with(|g| g.borrow_mut().take());
        drop(ctx);
    }
}

struct InlineGuard;

impl InlineGuard {
    fn enter() -> Option<Self> {
        INLINE_DEPTH.with(|d| {
            let mut d = d.borrow_mut();
            if *d >= MAX_VALUE_DEPTH {
                None
            } else {
                *d += 1;
                Some(InlineGuard)
            }
        })
    }
}

impl Drop for InlineGuard {
    fn drop(&mut self) {
        INLINE_DEPTH.with(|d| *d.borrow_mut() -= 1);
    }
}

impl<T: Contents> Serialize for Shared<T> {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        let id = GRAPH.with(|g| match g.borrow_mut().as_mut() {
            Some(GraphCtx::Encode { ids, queue }) => Some(*ids.entry(self.addr()).or_insert_with(|| {
                queue.push(T::wrap(self.clone()));
                (queue.len() - 1) as u32
            })),
            _ => None,
        });
        match id {
            Some(id) => s.serialize_u32(id),
            None => {
                let Some(_guard) = InlineGuard::enter() else {
                    return Err(serde::ser::Error::custom(format!(
                        "value nests deeper than {MAX_VALUE_DEPTH} levels (or is circular)"
                    )));
                };
                self.borrow().serialize(s)
            }
        }
    }
}

impl<'de, T: Contents> Deserialize<'de> for Shared<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let decoding = GRAPH.with(|g| matches!(*g.borrow(), Some(GraphCtx::Decode { .. })));
        if decoding {
            let id = u32::deserialize(d)?;
            GRAPH
                .with(|g| match g.borrow().as_ref() {
                    Some(GraphCtx::Decode { table }) => table.get(id as usize).and_then(T::unwrap),
                    _ => None,
                })
                .ok_or_else(|| serde::de::Error::custom(format!("no container {id} of that kind")))
        } else {
            let Some(_guard) = InlineGuard::enter() else {
                return Err(serde::de::Error::custom(format!("value nests deeper than {MAX_VALUE_DEPTH} levels")));
            };
            Ok(Shared::new(T::deserialize(d)?))
        }
    }
}

#[derive(Serialize, Deserialize)]
struct GraphBytes {
    /// 0 = array, 1 = object, 2 = cell, 3 = set or map, 4 = function, per
    /// container id.
    kinds: Vec<u8>,
    /// Each container's contents, by id.
    entries: Vec<Vec<u8>>,
    body: Vec<u8>,
}

/// Serialise `body` with every array and object written once, by id.
pub(crate) fn encode_graph<B: Serialize>(body: &B) -> std::result::Result<Vec<u8>, String> {
    let _guard = GraphGuard::set(GraphCtx::Encode {
        ids: HashMap::new(),
        queue: Vec::new(),
    });
    let body = postcard::to_allocvec(body).map_err(|e| e.to_string())?;
    let mut kinds = Vec::new();
    let mut entries = Vec::new();
    loop {
        let next = GRAPH.with(|g| match g.borrow().as_ref() {
            Some(GraphCtx::Encode { queue, .. }) => queue.get(kinds.len()).cloned(),
            _ => None,
        });
        let Some(c) = next else { break };
        let bytes = match &c {
            Container::Array(a) => {
                kinds.push(0);
                postcard::to_allocvec(&*a.borrow())
            }
            Container::Object(o) => {
                kinds.push(1);
                postcard::to_allocvec(&*o.borrow())
            }
            Container::Cell(c) => {
                kinds.push(2);
                postcard::to_allocvec(&*c.borrow())
            }
            Container::Map(m) => {
                kinds.push(3);
                postcard::to_allocvec(&*m.borrow())
            }
            Container::Function(f) => {
                kinds.push(4);
                postcard::to_allocvec(&*f.borrow())
            }
        }
        .map_err(|e| e.to_string())?;
        entries.push(bytes);
    }
    postcard::to_allocvec(&GraphBytes { kinds, entries, body }).map_err(|e| e.to_string())
}

/// The inverse of `encode_graph`: containers are made first (empty), so
/// references between them, cycles included, resolve to the same container.
pub(crate) fn decode_graph<B: DeserializeOwned>(bytes: &[u8]) -> std::result::Result<B, String> {
    let g: GraphBytes = postcard::from_bytes(bytes).map_err(|e| e.to_string())?;
    if g.kinds.len() != g.entries.len() {
        return Err("container table is inconsistent".into());
    }
    let mut table = Vec::with_capacity(g.kinds.len());
    for k in &g.kinds {
        table.push(match k {
            0 => Container::Array(Shared::default()),
            1 => Container::Object(Shared::default()),
            2 => Container::Cell(Shared::default()),
            3 => Container::Map(Shared::default()),
            4 => Container::Function(Shared::default()),
            _ => return Err(format!("unknown container kind {k}")),
        });
    }
    let result = {
        let _guard = GraphGuard::set(GraphCtx::Decode { table: table.clone() });
        (|| {
            for (c, bytes) in table.iter().zip(&g.entries) {
                match c {
                    Container::Array(a) => {
                        let v: ArrayData = postcard::from_bytes(bytes).map_err(|e| e.to_string())?;
                        a.replace(v);
                    }
                    Container::Object(o) => {
                        let m: ObjectData = postcard::from_bytes(bytes).map_err(|e| e.to_string())?;
                        o.replace(m);
                    }
                    Container::Cell(c) => {
                        let v: CellData = postcard::from_bytes(bytes).map_err(|e| e.to_string())?;
                        c.replace(v);
                    }
                    Container::Map(m) => {
                        let v: MapData = postcard::from_bytes(bytes).map_err(|e| e.to_string())?;
                        m.replace(v);
                    }
                    Container::Function(f) => {
                        let v: Closure = postcard::from_bytes(bytes).map_err(|e| e.to_string())?;
                        f.replace(v);
                    }
                }
            }
            postcard::from_bytes::<B>(&g.body).map_err(|e| e.to_string())
        })()
    };
    if result.is_err() {
        // A half-built graph can hold cycles: break them so nothing leaks.
        for c in &table {
            c.clear();
        }
    }
    result
}

// ── Cycle collection at the end of a run ─────────────────────────────────
//
// Reference counting cannot free a cycle. Every container made while a VM
// runs is noted (weakly); when the run stops, the ones the host cannot reach
// (through the result, the call's arguments, a thrown value or its own
// inputs) are emptied, which frees any cycles among them. The VM's own state
// is in the snapshot's bytes by then.

#[doc(hidden)]
pub enum WeakContainer {
    Array(Weak<Slot<ArrayData>>),
    Object(Weak<Slot<ObjectData>>),
    Cell(Weak<Slot<CellData>>),
    Map(Weak<Slot<MapData>>),
    Function(Weak<Slot<Closure>>),
}

impl WeakContainer {
    fn upgrade(&self) -> Option<Container> {
        match self {
            WeakContainer::Array(w) => w.upgrade().map(|s| Container::Array(Shared(s))),
            WeakContainer::Object(w) => w.upgrade().map(|s| Container::Object(Shared(s))),
            WeakContainer::Cell(w) => w.upgrade().map(|s| Container::Cell(Shared(s))),
            WeakContainer::Map(w) => w.upgrade().map(|s| Container::Map(Shared(s))),
            WeakContainer::Function(w) => w.upgrade().map(|s| Container::Function(Shared(s))),
        }
    }
    fn alive(&self) -> bool {
        match self {
            WeakContainer::Array(w) => w.strong_count() > 0,
            WeakContainer::Object(w) => w.strong_count() > 0,
            WeakContainer::Cell(w) => w.strong_count() > 0,
            WeakContainer::Map(w) => w.strong_count() > 0,
            WeakContainer::Function(w) => w.strong_count() > 0,
        }
    }
}

thread_local! {
    static REGISTRY: RefCell<Option<Vec<WeakContainer>>> = const { RefCell::new(None) };
}

fn register<T: Contents>(shared: &Shared<T>) {
    REGISTRY.with(|r| {
        if let Ok(mut r) = r.try_borrow_mut() {
            if let Some(list) = r.as_mut() {
                list.push(T::wrap_weak(Arc::downgrade(&shared.0)));
            }
        }
    });
}

/// Notes the containers made from now until `finish`.
pub(crate) struct Collector {
    outer: Option<Vec<WeakContainer>>,
}

impl Collector {
    pub(crate) fn start() -> Self {
        let outer = REGISTRY.with(|r| r.borrow_mut().replace(Vec::new()));
        Collector { outer }
    }

    /// Forget the containers that are gone already (keeps the list small).
    pub(crate) fn prune() {
        REGISTRY.with(|r| {
            if let Some(list) = r.borrow_mut().as_mut() {
                list.retain(WeakContainer::alive);
            }
        });
    }

    /// Empty every container made since `start` that `roots` cannot reach.
    pub(crate) fn finish<'a>(mut self, roots: impl IntoIterator<Item = &'a Value>) {
        let list = self.take_list();
        let reachable = reachable_containers(roots);
        let doomed: Vec<Container> = list
            .iter()
            .filter_map(WeakContainer::upgrade)
            .filter(|c| !reachable.contains(&c.addr()))
            .collect();
        drop(list);
        for c in &doomed {
            c.clear();
        }
    }

    fn take_list(&mut self) -> Vec<WeakContainer> {
        let outer = self.outer.take();
        REGISTRY.with(|r| std::mem::replace(&mut *r.borrow_mut(), outer)).unwrap_or_default()
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        // Not finished (a panic): just stop noting.
        let outer = self.outer.take();
        REGISTRY.with(|r| {
            if let Ok(mut r) = r.try_borrow_mut() {
                *r = outer;
            }
        });
    }
}

/// Every container reachable from `roots`, by address.
fn reachable_containers<'a>(roots: impl IntoIterator<Item = &'a Value>) -> HashSet<usize> {
    let mut seen = HashSet::new();
    let mut stack: Vec<Value> = roots.into_iter().cloned().collect();
    while let Some(v) = stack.pop() {
        match &v {
            Value::Array(a) => {
                if seen.insert(a.addr()) {
                    let d = a.borrow();
                    stack.extend(d.iter().cloned());
                    stack.extend(d.props.iter().map(|p| Value::Object(p.clone())));
                }
            }
            Value::Object(o) => {
                if seen.insert(o.addr()) {
                    let data = o.borrow();
                    stack.extend(data.values().cloned());
                    stack.extend(data.links());
                }
            }
            Value::Function(f) => {
                if seen.insert(f.addr()) {
                    let c = f.borrow();
                    stack.extend(c.props.iter().map(|p| Value::Object(p.clone())));
                    stack.extend(c.home.iter().cloned());
                    for cell in &c.captured {
                        if seen.insert(cell.addr()) {
                            stack.push(cell.get());
                        }
                    }
                }
            }
            Value::Map(m) => {
                if seen.insert(m.addr()) {
                    for (k, v) in m.borrow().entries() {
                        stack.push(k.clone());
                        stack.push(v.clone());
                    }
                }
            }
            _ => {
                inline_children(&v, &mut |c| stack.push(c.clone()));
                for cell in cells_of(&v) {
                    if seen.insert(cell.addr()) {
                        stack.push(cell.get());
                    }
                }
            }
        }
    }
    seen
}

/// (subnet patch) The cells a generator holds.
fn cells_of(v: &Value) -> Vec<CellRef> {
    match v {
        Value::Generator(g) => {
            let mut cells = g.captured.clone();
            if let Some(frame) = &g.suspended {
                cells.extend(frame.cells.iter().flatten().cloned());
            }
            cells
        }
        _ => Vec::new(),
    }
}

/// The values held directly by a non-container composite (not through its
/// cells: see `cells_of`).
fn inline_children(v: &Value, f: &mut dyn FnMut(&Value)) {
    match v {
        Value::Spread(inner) => f(inner),
        Value::Generator(g) => {
            g.args.iter().for_each(|v| f(v));
            if let Some(l) = &g.this {
                l.this.iter().chain(l.proto.iter()).for_each(|v| f(v));
            }
            if let Some(frame) = &g.suspended {
                frame.locals.iter().for_each(|v| f(v));
                frame.stack.iter().for_each(|v| f(v));
            }
        }
        _ => {}
    }
}

// ── Measuring ────────────────────────────────────────────────────────────

/// What a walk over a value graph found.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Measure {
    /// Retained bytes, counting each container and string once.
    pub size: usize,
    /// Value slots in the graph written out as a tree (shared parts repeated).
    pub expanded: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalkError {
    TooDeep,
    Circular,
    Aborted,
}

enum Node {
    Array(ArrayRef),
    /// (subnet patch) With its prototype and links, or not.
    Object(ObjectRef, bool),
    /// (subnet patch) A captured variable, walked only by `measure(.., cells: true)`.
    Cell(CellRef),
    /// (subnet patch) A set's keys, or a map's keys and values.
    Map(MapRef),
    Inline(Vec<Item>),
}

/// What a walk steps into: a value, or (subnet patch) a cell it holds.
enum Item {
    V(Value),
    C(CellRef),
}

struct Frame {
    node: Node,
    addr: Option<usize>,
    next: usize,
    level: usize,
    height: usize,
    expanded: usize,
}

impl Frame {
    fn child(&self, i: usize) -> Option<Item> {
        match &self.node {
            Node::Array(a) => {
                let d = a.borrow();
                d.get(i).cloned().or_else(|| (i == d.len()).then(|| d.props.clone().map(Value::Object)).flatten()).map(Item::V)
            }
            Node::Object(o, links) => o.borrow().child(i, *links).map(Item::V),
            Node::Cell(c) => (i == 0).then(|| Item::V(c.get())),
            Node::Map(m) => m.borrow().child(i).map(Item::V),
            Node::Inline(v) => v.get(i).map(|item| match item {
                Item::V(v) => Item::V(v.clone()),
                Item::C(c) => Item::C(c.clone()),
            }),
        }
    }
}

struct Walker<'f> {
    seen_strings: Option<HashSet<usize>>,
    memo: HashMap<usize, (usize, usize)>,
    active: HashSet<usize>,
    size: usize,
    nodes: usize,
    stack: Vec<Frame>,
    max_depth: usize,
    reject_cycles: bool,
    /// (subnet patch) Whether to walk into closures' captured variables (and
    /// a method's home), and into objects' prototypes and links.
    cells: bool,
    should_continue: &'f dyn Fn() -> bool,
}

impl Walker<'_> {
    /// Enter `item` at `level`: `Some((height, expanded))` if it is done at
    /// once, `None` if a frame was pushed for it.
    fn enter(&mut self, item: &Item, level: usize) -> std::result::Result<Option<(usize, usize)>, WalkError> {
        self.nodes += 1;
        if self.nodes.is_multiple_of(65_536) && !(self.should_continue)() {
            return Err(WalkError::Aborted);
        }
        let vsize = std::mem::size_of::<Value>();
        self.size = self.size.saturating_add(vsize);
        let v = match item {
            Item::V(v) => v,
            Item::C(c) => {
                let addr = c.addr();
                if let Some(m) = self.memo.get(&addr) {
                    return Ok(Some(*m));
                }
                if self.active.contains(&addr) {
                    return if self.reject_cycles { Err(WalkError::Circular) } else { Ok(Some((0, 1))) };
                }
                return self.push_frame(Node::Cell(c.clone()), Some(addr), level);
            }
        };
        let (node, addr) = match v {
            Value::String(s) => {
                if first_sight(&mut self.seen_strings, s) {
                    self.size = self.size.saturating_add(s.len());
                }
                return Ok(Some((0, 1)));
            }
            Value::Array(a) => {
                let addr = a.addr();
                if let Some(m) = self.memo.get(&addr) {
                    return Ok(Some(*m));
                }
                if self.active.contains(&addr) {
                    return if self.reject_cycles { Err(WalkError::Circular) } else { Ok(Some((0, 1))) };
                }
                let items = a.borrow();
                self.size = self.size.saturating_add(items.capacity().saturating_mul(vsize));
                let empty = items.is_empty();
                drop(items);
                if empty {
                    self.memo.insert(addr, (0, 1));
                    return Ok(Some((0, 1)));
                }
                (Node::Array(a.clone()), Some(addr))
            }
            Value::Object(o) => {
                let addr = o.addr();
                if let Some(m) = self.memo.get(&addr) {
                    return Ok(Some(*m));
                }
                if self.active.contains(&addr) {
                    return if self.reject_cycles { Err(WalkError::Circular) } else { Ok(Some((0, 1))) };
                }
                let map = o.borrow();
                self.size = self
                    .size
                    .saturating_add(map.len().saturating_mul(vsize + std::mem::size_of::<Arc<str>>()));
                for k in map.keys() {
                    if first_sight(&mut self.seen_strings, k) {
                        self.size = self.size.saturating_add(k.len());
                    }
                }
                let empty = map.is_empty() && !(self.cells && (map.proto.is_some() || map.extra.is_some()));
                drop(map);
                if empty {
                    self.memo.insert(addr, (0, 1));
                    return Ok(Some((0, 1)));
                }
                (Node::Object(o.clone(), self.cells), Some(addr))
            }
            Value::Function(f) => {
                let addr = f.addr();
                if let Some(m) = self.memo.get(&addr) {
                    return Ok(Some(*m));
                }
                if self.active.contains(&addr) {
                    return if self.reject_cycles { Err(WalkError::Circular) } else { Ok(Some((0, 1))) };
                }
                let c = f.borrow();
                self.size = self.size.saturating_add(c.captured.len().saturating_mul(std::mem::size_of::<CellRef>()));
                let mut children: Vec<Item> = c.props.iter().map(|p| Item::V(Value::Object(p.clone()))).collect();
                if self.cells {
                    children.extend(c.captured.iter().cloned().map(Item::C));
                    children.extend(c.home.iter().cloned().map(Item::V));
                }
                drop(c);
                if children.is_empty() {
                    self.memo.insert(addr, (0, 1));
                    return Ok(Some((0, 1)));
                }
                (Node::Inline(children), Some(addr))
            }
            Value::Map(m) => {
                let addr = m.addr();
                if let Some(memo) = self.memo.get(&addr) {
                    return Ok(Some(*memo));
                }
                if self.active.contains(&addr) {
                    return if self.reject_cycles { Err(WalkError::Circular) } else { Ok(Some((0, 1))) };
                }
                let data = m.borrow();
                // Each entry: its key and value, and the key it is found by.
                let entry = 2 * vsize + std::mem::size_of::<MapKey>();
                self.size = self.size.saturating_add(data.len().saturating_mul(entry));
                let empty = data.is_empty();
                drop(data);
                if empty {
                    self.memo.insert(addr, (0, 1));
                    return Ok(Some((0, 1)));
                }
                (Node::Map(m.clone()), Some(addr))
            }
            Value::Spread(_) | Value::Generator(_) => {
                let cells = cells_of(v);
                self.size = self.size.saturating_add(cells.len().saturating_mul(std::mem::size_of::<CellRef>()));
                let mut children = Vec::new();
                inline_children(v, &mut |c| children.push(Item::V(c.clone())));
                if self.cells {
                    children.extend(cells.into_iter().map(Item::C));
                }
                if children.is_empty() {
                    return Ok(Some((0, 1)));
                }
                (Node::Inline(children), None)
            }
            _ => return Ok(Some((0, 1))),
        };
        self.push_frame(node, addr, level)
    }

    fn push_frame(&mut self, node: Node, addr: Option<usize>, level: usize) -> std::result::Result<Option<(usize, usize)>, WalkError> {
        if level >= self.max_depth {
            return Err(WalkError::TooDeep);
        }
        if let Some(addr) = addr {
            self.active.insert(addr);
        }
        self.stack.push(Frame {
            node,
            addr,
            next: 0,
            level,
            height: 0,
            expanded: 0,
        });
        Ok(None)
    }

    /// Add a finished child's height and expansion to the frame on top.
    fn add_to_top(&mut self, h: usize, e: usize) -> std::result::Result<(), WalkError> {
        let top = self.stack.last_mut().expect("frame");
        if top.level.saturating_add(1).saturating_add(h) > self.max_depth {
            return Err(WalkError::TooDeep);
        }
        top.height = top.height.max(h + 1);
        top.expanded = top.expanded.saturating_add(e);
        Ok(())
    }
}

/// Walk everything reachable from `roots`, iteratively.
///
/// Depth is the height of the walk's tree: a back edge (a cycle) adds
/// nothing, unless `reject_cycles`, when it fails the walk. A container
/// reached again is not walked again, so a DAG costs its size, not its
/// expansion; `expanded` is computed from the memo.
///
/// (subnet patch) `cells`: whether closures' captured variables are part of
/// the walk. Only the live-memory audit wants them: a closure does not nest
/// what it captured (nothing walks a value through a closure but these walks
/// and serialisation, which is bounded), and walking them would make making
/// a closure cost the size of everything it can reach.
pub(crate) fn measure<'a>(
    roots: impl IntoIterator<Item = &'a Value>,
    max_depth: usize,
    reject_cycles: bool,
    cells: bool,
    should_continue: &dyn Fn() -> bool,
) -> std::result::Result<Measure, WalkError> {
    let mut w = Walker {
        seen_strings: None,
        memo: HashMap::new(),
        active: HashSet::new(),
        size: 0,
        nodes: 0,
        stack: Vec::new(),
        max_depth,
        reject_cycles,
        cells,
        should_continue,
    };
    let mut expanded_total: usize = 0;

    for root in roots {
        if let Some((h, e)) = w.enter(&Item::V(root.clone()), 0)? {
            if h > max_depth {
                return Err(WalkError::TooDeep);
            }
            expanded_total = expanded_total.saturating_add(e);
            continue;
        }
        while let Some(top) = w.stack.last_mut() {
            let i = top.next;
            top.next += 1;
            let level = top.level + 1;
            match top.child(i) {
                Some(child) => {
                    if let Some((h, e)) = w.enter(&child, level)? {
                        w.add_to_top(h, e)?;
                    }
                }
                None => {
                    let f = w.stack.pop().expect("frame");
                    let (h, e) = (f.height, f.expanded.saturating_add(1));
                    if let Some(addr) = f.addr {
                        w.active.remove(&addr);
                        w.memo.insert(addr, (h, e));
                    }
                    if w.stack.is_empty() {
                        expanded_total = expanded_total.saturating_add(e);
                    } else {
                        w.add_to_top(h, e)?;
                    }
                }
            }
        }
    }

    Ok(Measure {
        size: w.size,
        expanded: expanded_total,
    })
}

impl Value {
    /// (subnet patch) A new array holding `items`.
    pub fn array(items: Vec<Value>) -> Value {
        Value::Array(Shared::new(ArrayData::from(items)))
    }

    /// (subnet patch) A new, empty `Set` (or `Map`).
    pub fn new_map(is_set: bool) -> Value {
        Value::Map(Shared::new(MapData::new(is_set)))
    }

    /// (subnet patch) What iterating the value gives (`for … of`, spread,
    /// `Array.from`, the `Set`/`Map` constructors), if it is iterable: a copy,
    /// taken when the iteration starts.
    pub fn iterable_items(&self) -> Option<Vec<Value>> {
        match self {
            Value::Array(a) => Some(a.to_vec()),
            Value::String(s) => Some(crate::utf16::point_strs(s).into_iter().map(|c| Value::String(Arc::from(c))).collect()),
            // (0027) A string's wrapper.
            Value::Object(o) if matches!(o.borrow().ext(), Some(Ext::Boxed(Value::String(_)))) => match o.borrow().ext() {
                Some(Ext::Boxed(s)) => s.iterable_items(),
                _ => None,
            },
            Value::Map(m) if m.borrow().weak => None,
            Value::Map(m) => Some(m.borrow().items()),
            // (0025) A typed array's elements, URLSearchParams' pairs.
            Value::Object(o) if matches!(o.borrow().ext(), Some(Ext::View { kind, .. }) if kind.as_ref() != "DataView") => crate::vm::typed_items(self),
            Value::Object(o) if matches!(o.borrow().ext(), Some(Ext::Params { .. })) => match o.borrow().ext() {
                Some(Ext::Params { pairs, .. }) => Some(pairs.iter().map(|(k, v)| Value::array(vec![Value::String(Arc::from(k.as_str())), Value::String(Arc::from(v.as_str()))])).collect()),
                _ => None,
            },
            // (subnet patch) An iterator: what it has left (it is used up).
            Value::Object(o) if o.borrow().is_iterator() && !matches!(o.borrow().kind(), ObjectKind::Iterator(it) if it.is_custom()) => {
                let mut items = Vec::new();
                loop {
                    let next = o.borrow_mut().iterator_mut().and_then(IterState::next_item);
                    match next {
                        Some(v) => items.push(v),
                        None => break,
                    }
                }
                Some(items)
            }
            _ => None,
        }
    }

    /// (0025) Whether it is an object of a built-in kind that is iterable
    /// (a typed array, URLSearchParams).
    pub fn iterable_items_cheap(&self) -> bool {
        match self {
            Value::Object(o) => matches!(o.borrow().ext(), Some(Ext::View { kind, .. }) if kind.as_ref() != "DataView") || matches!(o.borrow().ext(), Some(Ext::Params { .. }) | Some(Ext::Boxed(Value::String(_)))),
            _ => false,
        }
    }

    /// (subnet patch) How many items `iterable_items` would give, cheaply.
    pub fn iterable_len(&self) -> Option<usize> {
        match self {
            Value::Array(a) => Some(a.len()),
            Value::String(s) => Some(crate::utf16::point_strs(s).len()),
            Value::Map(m) => Some(m.borrow().len()),
            Value::Object(o) => match o.borrow().kind() {
                ObjectKind::Iterator(it) if !it.is_custom() => Some(it.remaining()),
                _ => None,
            },
            _ => None,
        }
    }

    /// (0025) A new iterator over the array `source`, tagged as `tag` says
    /// (`RegExp String Iterator`).
    pub fn iterator_tagged(source: Value, tag: &str) -> Value {
        let mut st = IterState::new(source, IterKind::Values);
        if tag == "RegExp String Iterator" {
            st.of = IterOf::RegExp;
        }
        if tag == "URLSearchParams Iterator" {
            st.of = IterOf::Params;
        }
        if tag == "Segmenter String Iterator" {
            st.of = IterOf::Segmenter;
        }
        Value::Object(Shared::new(ObjectData::with_kind(ObjectMap::new(), ObjectKind::Iterator(Box::new(st)))))
    }

    /// (subnet patch) A new iterator over `source`.
    pub fn iterator(source: Value, kind: IterKind) -> Value {
        Value::Object(Shared::new(ObjectData::with_kind(ObjectMap::new(), ObjectKind::Iterator(Box::new(IterState::new(source, kind))))))
    }

    /// (0028) A string's iterator, over its characters.
    pub fn string_iterator(s: &str) -> Value {
        let mut st = IterState::new(Value::array(crate::utf16::point_strs(s).into_iter().map(|c| Value::String(Arc::from(c))).collect()), IterKind::Values);
        st.of = IterOf::String;
        Value::Object(Shared::new(ObjectData::with_kind(ObjectMap::new(), ObjectKind::Iterator(Box::new(st)))))
    }

    /// (subnet patch) A new object holding `map`.
    pub fn object(map: ObjectMap) -> Value {
        Value::Object(Shared::new(ObjectData::from(map)))
    }

    /// (subnet patch) A new function.
    pub fn function(closure: Closure) -> Value {
        Value::Function(Shared::new(closure))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Undefined => "undefined",
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Int(_) | Value::Float(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "object",
            // (subnet patch) A class is a function, and so are the built-in
            // constructors.
            Value::Object(o) => match o.borrow().kind() {
                ObjectKind::Class(_) | ObjectKind::Bound(_) => "function",
                // (0025) A proxy is of its target's type.
                ObjectKind::Ext(x) => match &**x {
                    Ext::Proxy { target, .. } => target.type_name(),
                    _ => "object",
                },
                ObjectKind::Builtin(n) if is_builtin_function(n) => "function",
                // (0035) `Function.prototype` is a function, as V8's.
                ObjectKind::Builtin(n) if n.as_ref() == "Function.prototype" => "function",
                _ => "object",
            },
            Value::Map(_) => "object",
            Value::Symbol(_) => "symbol",
            Value::Function(_) | Value::BuiltinMethod { .. } => "function",
            Value::Generator(_) => "object",
            Value::Spread(_) => "object",
            Value::Uninit | Value::Hole => "undefined",
            Value::BigInt(_) => "bigint",
        }
    }

    pub fn is_truthy(&self) -> bool {
        match self {
            Value::Undefined | Value::Null | Value::Uninit | Value::Hole => false,
            Value::BigInt(b) => !num_traits::Zero::is_zero(&**b),
            Value::Bool(b) => *b,
            Value::Int(n) => *n != 0,
            Value::Float(n) => *n != 0.0 && !n.is_nan(),
            Value::String(s) => !s.is_empty(),
            Value::Array(_)
            | Value::Object(_)
            | Value::Map(_)
            | Value::Function(_)
            | Value::BuiltinMethod { .. }
            | Value::Generator(_)
            | Value::Symbol(_)
            | Value::Spread(_) => true,
        }
    }

    pub fn to_number(&self) -> f64 {
        match self {
            Value::Undefined => f64::NAN,
            Value::Null => 0.0,
            Value::Bool(true) => 1.0,
            Value::Bool(false) => 0.0,
            Value::Int(n) => *n as f64,
            Value::Float(n) => *n,
            Value::String(s) => string_to_number(s),
            Value::BigInt(b) => num_traits::ToPrimitive::to_f64(&**b).unwrap_or(f64::NAN),
            // (0025) An array as its `join()` reads (`Number([5])` is 5).
            Value::Array(_) => string_to_number(&self.to_js_string()),
            // (0027) A wrapper as its value.
            Value::Object(o) => match o.borrow().ext() {
                Some(Ext::Boxed(v)) => v.to_number(),
                _ => f64::NAN,
            },
            _ => f64::NAN,
        }
    }

    /// The value as JavaScript's `String(v)` has it.
    ///
    /// (subnet patch) Bounded: an array that contains itself writes the inner
    /// occurrence as `""` (as JavaScript does), nesting past `MAX_VALUE_DEPTH`
    /// is cut off, and output stops a little past `MAX_STRING_BYTES` (a shared
    /// DAG expands exponentially) — callers that build strings check that
    /// length and fail.
    pub fn to_js_string(&self) -> String {
        let mut out = String::new();
        self.write_js(&mut out, &mut Vec::new());
        out
    }

    fn write_js(&self, out: &mut String, active: &mut Vec<usize>) {
        if out.len() > MAX_STRING_BYTES {
            return;
        }
        match self {
            Value::Undefined => out.push_str("undefined"),
            Value::Null => out.push_str("null"),
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Int(n) => out.push_str(&n.to_string()),
            Value::Float(n) => {
                if n.is_infinite() {
                    out.push_str(if *n > 0.0 { "Infinity" } else { "-Infinity" })
                } else if n.is_nan() {
                    out.push_str("NaN")
                } else {
                    // (0024) As JavaScript's `Number::toString`.
                    out.push_str(&js_number(*n))
                }
            }
            Value::String(s) => out.push_str(s),
            Value::Array(arr) => {
                if active.contains(&arr.addr()) || active.len() >= MAX_VALUE_DEPTH {
                    return;
                }
                active.push(arr.addr());
                let items = arr.borrow();
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    // (subnet patch) `String([null, undefined])` is `","`.
                    if !matches!(v, Value::Null | Value::Undefined | Value::Hole) {
                        v.write_js(out, active);
                    }
                    if out.len() > MAX_STRING_BYTES {
                        break;
                    }
                }
                drop(items);
                active.pop();
            }
            Value::Object(o) => match o.borrow().kind() {
                ObjectKind::Iterator(it) => out.push_str(it.tag()),
                ObjectKind::Bound(_) => out.push_str(&native_source("")),
                // (0025) A class's source; a built-in constructor's.
                ObjectKind::Class(c) => out.push_str(&source_slice(c.span).unwrap_or_else(|| native_source(&c.name))),
                ObjectKind::Builtin(n) if is_builtin_function(n) => out.push_str(&native_source(n.rsplit('.').next().unwrap_or(n))),
                // (0035) `Function.prototype`, an unnamed native function.
                ObjectKind::Builtin(n) if n.as_ref() == "Function.prototype" => out.push_str(&native_source("")),
                // (0025) The newer kinds as `String(x)` writes them.
                ObjectKind::Ext(x) => out.push_str(&ext_text(x)),
                // (subnet patch) An error reads as `Name: message`.
                _ if o.is_error() => out.push_str(&o.error_text()),
                // (0023) A promise, a built-in global (`Math`, `JSON`), or
                // what its `[Symbol.toStringTag]` (data) says.
                ObjectKind::Promise => out.push_str("[object Promise]"),
                ObjectKind::Builtin(n) if matches!(n.as_ref(), "Math" | "JSON") => {
                    out.push_str("[object ");
                    out.push_str(n);
                    out.push(']');
                }
                _ => match to_string_tag(o) {
                    Some(tag) => {
                        out.push_str("[object ");
                        out.push_str(&tag);
                        out.push(']');
                    }
                    None => out.push_str("[object Object]"),
                },
            },
            Value::Symbol(s) => {
                out.push_str("Symbol(");
                out.push_str(symbol_description(s).unwrap_or(""));
                out.push(')');
            }
            Value::Uninit | Value::Hole => out.push_str("undefined"),
            Value::BigInt(b) => out.push_str(&b.to_string()),
            Value::Map(m) => out.push_str(match (m.borrow().is_set, m.borrow().weak) {
                (true, false) => "[object Set]",
                (false, false) => "[object Map]",
                (true, true) => "[object WeakSet]",
                (false, true) => "[object WeakMap]",
            }),
            // (0025) A function's source, a built-in's as V8 writes it.
            Value::Function(f) => match f.borrow().native.clone() {
                Some(n) => out.push_str(&native_source(&n)),
                None => out.push_str(&function_source(f.func_id().0)),
            },
            Value::BuiltinMethod { object_name, method_name } => out.push_str(&native_source(builtin_shown_name(object_name, method_name))),
            Value::Generator(g) => out.push_str(if g.is_async { "[object AsyncGenerator]" } else { "[object Generator]" }),
            Value::Spread(_) => out.push_str("[object Spread]"),
        }
    }

    /// True if this value nests deeper than `max` levels.
    pub fn exceeds_depth(&self, max: usize) -> bool {
        self.depth_checked_size(max).is_none()
    }

    /// Measure this value's retained bytes while checking its nesting depth,
    /// returning `None` if it nests deeper than `max`.
    ///
    /// (subnet patch) Iterative, and each container is walked once however
    /// often it is shared. A cycle does not count as depth.
    pub fn depth_checked_size(&self, max: usize) -> Option<usize> {
        measure(std::iter::once(self), max, false, false, &|| true).ok().map(|m| m.size)
    }

    /// Strict equality (===): identity for arrays and objects.
    pub fn strict_eq(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Undefined | Value::Hole, Value::Undefined | Value::Hole) | (Value::Null, Value::Null) => true,
            (Value::BigInt(a), Value::BigInt(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Int(a), Value::Float(b)) => (*a as f64) == *b,
            (Value::Float(a), Value::Int(b)) => *a == (*b as f64),
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => a.ptr_eq(b),
            (Value::Object(a), Value::Object(b)) => a.same(b),
            (Value::Map(a), Value::Map(b)) => a.ptr_eq(b),
            (Value::Function(a), Value::Function(b)) => a.ptr_eq(b),
            // (0022) A generator is itself (`g[Symbol.iterator]() === g`).
            (Value::Generator(a), Value::Generator(b)) => a.id == b.id,
            (Value::Symbol(a), Value::Symbol(b)) => a == b,
            (
                Value::BuiltinMethod { object_name: o1, method_name: m1 },
                Value::BuiltinMethod { object_name: o2, method_name: m2 },
            ) => o1 == o2 && m1 == m2,
            _ => false,
        }
    }

}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_js_string())
    }
}

impl PartialEq for Value {
    /// JavaScript's `===`: arrays and objects are equal only to themselves.
    fn eq(&self, other: &Self) -> bool {
        self.strict_eq(other)
    }
}

/// Measures how many bytes of heap the given values retain between them.
///
/// Deduplicates strings by `Arc` identity and (subnet patch) arrays and
/// objects by reference: a container shared a thousand times, or part of a
/// cycle, is counted once.
///
/// The result is an estimate — it counts the payload of every live container
/// and string, not allocator overhead.
///
/// `should_continue` is polled every 65,536 nodes so a walk over a very large
/// live set still honours the wall-clock limit; returning `false` aborts the
/// walk with `None`.
pub fn retained_size<'a, I>(roots: I, should_continue: &dyn Fn() -> bool) -> Option<usize>
where
    I: IntoIterator<Item = &'a Value>,
{
    measure(roots, usize::MAX, false, true, should_continue).ok().map(|m| m.size)
}

/// True the first time this exact `Arc<str>` buffer is seen. The set is only
/// allocated once a value actually contains a string, so the common case of
/// measuring a small numeric value allocates nothing.
fn first_sight(seen: &mut Option<HashSet<usize>>, s: &Arc<str>) -> bool {
    seen.get_or_insert_with(Default::default)
        .insert(Arc::as_ptr(s) as *const u8 as usize)
}

/// (0027) Every string in `v` (its elements' and properties', deeply, each
/// container once) replaced by `f` of it where that gives one: text
/// crossing between the VM and its host ([`crate::utf16::inward`],
/// [`crate::utf16::outward`]).
pub(crate) fn map_strings(v: &mut Value, f: &dyn Fn(&str) -> Option<String>) {
    fn walk(v: &mut Value, f: &dyn Fn(&str) -> Option<String>, seen: &mut std::collections::HashSet<usize>, depth: usize) {
        if depth > crate::sandbox::MAX_VALUE_DEPTH {
            return;
        }
        match v {
            Value::String(s) => {
                if let Some(n) = f(s) {
                    *s = Arc::from(n.as_str());
                }
            }
            Value::Array(a) => {
                if !seen.insert(a.addr()) {
                    return;
                }
                let n = a.len();
                for i in 0..n {
                    let Some(mut x) = a.get(i) else { continue };
                    if matches!(x, Value::String(_) | Value::Array(_) | Value::Object(_)) {
                        walk(&mut x, f, seen, depth + 1);
                        if let Some(slot) = a.borrow_mut().items.get_mut(i) {
                            *slot = x;
                        }
                    }
                }
            }
            Value::Object(o) => {
                if !seen.insert(o.addr()) {
                    return;
                }
                let keys: Vec<Arc<str>> = o.borrow().props.keys().cloned().collect();
                for k in keys {
                    let Some(mut x) = o.borrow().props.get(&k).cloned() else { continue };
                    if matches!(x, Value::String(_) | Value::Array(_) | Value::Object(_)) {
                        walk(&mut x, f, seen, depth + 1);
                        if let Some(slot) = o.borrow_mut().props.get_mut(&k) {
                            *slot = x;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    walk(v, f, &mut std::collections::HashSet::new(), 0);
}
