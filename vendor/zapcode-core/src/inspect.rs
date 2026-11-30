//! (0025) A port of node v22's `util.inspect` and `console.log` formatting
//! (`lib/internal/util/inspect.js`), without colours.
//!
//! The interpreter turns its values into a plain [`Node`] tree and calls
//! [`inspect`] or [`format_log`]. The tree needs to reach one level past
//! `Options::depth` (see [`Node`]); everything else (depth cut-off, circular
//! markers, line breaking, grouping of array items) happens here, as node does
//! it.

use std::fmt::Write as _;

/// A JS value as the formatter sees it.
///
/// ## How deep the tree must go
///
/// Count the top-level value as level 0, its properties / items / entries /
/// promise result as level 1, and so on. With `depth = d`:
///
/// * objects at levels `0..=d` are built in full;
/// * objects at level `d + 1` may be *shallow*: their own data (`ctor`, `tag`,
///   the scalar parts of `kind`: lengths, sizes, function name, error
///   stack/name/message, date, regexp source, boxed value, URL fields) must be
///   there, and `props` must list the keys (values can be `Undefined`), but
///   their children (array items, map/set entries, typed array items, buffer
///   bytes, promise result, DataView buffer: pass empty vectors /
///   `Undefined`; an error's `cause` must stay `Some(..)` when present, but
///   `Some(Node::Undefined)` will do) may be left out. Node prints most of
///   them as `[Object]`, `[Array]`, `[Foo]`, but empty ones as `{}`, `[]`,
///   `Map(0) {}`, and functions, dates, regexps, errors, boxed primitives
///   without properties in full, which is why their own data is needed;
/// * nothing below level `d + 1` is looked at.
///
/// A reference back to an object that is an *ancestor* on the current path is
/// `Circular(id)` (also at level `d + 1`). The same object reached again in a
/// sibling branch is built again (node prints it again), with the same `id`.
///
/// `console.log` inspects with `depth = 2`; a `%o` in its format string uses
/// `depth = 4` (so build 5 levels when the first argument is a string that
/// contains `%o`), `%s` uses `depth = 0`.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    /// Decimal digits, with a leading `-` when negative.
    BigInt(String),
    String(String),
    /// The description; `None` for `Symbol()`.
    Symbol(Option<String>),
    Object(Box<Obj>),
    /// A reference to the ancestor `Obj` with this id.
    Circular(usize),
    /// An object whose children were not built (past the depth cut). Printed
    /// exactly like `Object`; the variant only documents that it is shallow.
    Truncated(Box<Obj>),
    /// (0027) Text shown as it is (a timer's `[TimersList]`, which node
    /// shows at depth 0).
    Raw(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Obj {
    /// Identity, for `<ref *n>` / `[Circular *n]`.
    pub id: usize,
    /// Constructor name as node's `getConstructorName` finds it: the `name` of
    /// the first `constructor` on the prototype chain that the object is an
    /// instance of ("Object", "Array", "Foo", "Function", "AsyncFunction",
    /// "GeneratorFunction", "AsyncGeneratorFunction", "Map", "Error",
    /// "TypeError", ...). `None` for a null prototype.
    pub ctor: Option<String>,
    /// `obj[Symbol.toStringTag]` when it is a non-empty string and *not* an own
    /// enumerable property ("Map", "Promise", "Uint8Array", "Generator",
    /// "Array Iterator", "Math", a class's `get [Symbol.toStringTag]()`). It
    /// may also be left out when it equals the constructor name; it changes
    /// nothing then.
    pub tag: Option<String>,
    pub kind: Kind,
    /// Own enumerable properties: string keys in `Object.keys` order, then
    /// enumerable symbol keys. For arrays and typed arrays only the non-index
    /// keys, for boxed strings without the index keys.
    pub props: Vec<Prop>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Any ordinary object: `{}`, class instances, `Object [Generator] {}`,
    /// `WeakRef {}`, `Object [Math] {}`, ...
    Plain,
    /// An `arguments` object (its index keys are ordinary `props`).
    Arguments,
    /// `items` are the present elements as `(index, value)`, ascending. Pass
    /// the first `max_array_length + 1 + props.len()` present elements (or
    /// all); holes are the indices missing below `len`.
    Array { items: Vec<(usize, Node)>, len: usize },
    Function {
        /// The `name` property ("" for anonymous).
        name: String,
        /// The source text starts with `class`.
        class: bool,
        /// For classes: the `name` of the prototype (the superclass) when it is
        /// a non-empty string.
        extends: Option<String>,
        is_async: bool,
        generator: bool,
    },
    /// The first `max_array_length` entries (or all), and the real size.
    /// (0036) `length`: node's `value.size` (a subclass's getter), how many
    /// it shows (`size` is the header's, the collection's own).
    Map { entries: Vec<(Node, Node)>, size: usize, length: usize },
    Set { items: Vec<Node>, size: usize, length: usize },
    /// (0036) With its entries when `showHidden` previews them (node's
    /// `previewEntries`).
    WeakMap(Option<Vec<(Node, Node)>>),
    WeakSet(Option<Vec<Node>>),
    Error {
        /// `err.stack` ("" when it is missing or not a string).
        stack: String,
        /// `err.name` ("Error" when undefined).
        name: String,
        /// `err.message`.
        message: String,
        /// The own `cause` property, enumerable or not (when enumerable it is
        /// also in `props`).
        cause: Option<Node>,
        /// The own `errors` property of an AggregateError, when it is an array.
        errors: Option<Node>,
    },
    /// (0036) An object node's `formatError` gives as `Object.prototype.toString`
    /// does (on `Error.prototype`'s chain, its `name` a getter that throws:
    /// `DOMException.prototype`'s): that text, then its keys.
    Based(String),
    /// `toISOString()`, `None` for an invalid date.
    Date(Option<String>),
    /// `RegExp.prototype.toString()`, e.g. `/a/g`.
    RegExp(String),
    /// A boxed primitive; the inner node is the primitive.
    Boxed(Box<Node>),
    Promise(PromiseState),
    /// `name` is the typed array type ("Uint8Array"); `items` are numbers (or
    /// bigints for `BigInt64Array`...): the first `max_array_length + 1 +
    /// props.len()` (or all); `len` is the real length.
    TypedArray { name: String, items: Vec<Node>, len: usize },
    /// The first `max_array_length` bytes (or all), and `byteLength`.
    ArrayBuffer { bytes: Vec<u8>, len: usize, shared: bool, detached: bool },
    /// `buffer` is the ArrayBuffer object.
    DataView { byte_length: usize, byte_offset: Option<usize>, buffer: Node },
    /// A Map or Set iterator. `items` is what V8's `previewEntries` gives: the
    /// remaining values, or for `entries()` iterators `[k0, v0, k1, v1, ...]`
    /// (`entries = true`). Pass the first `max_array_length` values / pairs;
    /// `total` is the number of remaining values / pairs.
    Iterator { map: bool, entries: bool, items: Vec<Node>, total: usize },
    Url(Box<UrlParts>),
    /// The name/value pairs of a URLSearchParams.
    UrlSearchParams(Vec<(String, String)>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PromiseState {
    Pending,
    Fulfilled(Node),
    Rejected(Node),
}

#[derive(Clone, Debug, PartialEq)]
pub struct UrlParts {
    pub href: String,
    pub origin: String,
    pub protocol: String,
    pub username: String,
    pub password: String,
    pub host: String,
    pub hostname: String,
    pub port: String,
    pub pathname: String,
    pub search: String,
    pub search_params: Vec<(String, String)>,
    /// (0036) `showHidden`: node's `[Symbol(context)]` (its `URLContext`).
    pub context: Option<Node>,
    pub hash: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Prop {
    pub key: Key,
    pub value: PropValue,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Str(String),
    /// (0026) A key that is not enumerable, shown as `%o` (`showHidden`)
    /// shows one: `[length]`.
    Hidden(String),
    /// A symbol key; the description (`None` for `Symbol()`).
    Symbol(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PropValue {
    Value(Node),
    Getter,
    Setter,
    GetterSetter,
    /// (0032) `getters: true`: an accessor's label (`Getter`,
    /// `Getter/Setter`) and what its getter gave.
    Got(&'static str, Node),
}

/// (0032) A `sorted` comparator's results so far, in the order the
/// formatting asks for them, and the first comparison it still needs.
#[derive(Debug, Default)]
pub struct Comparisons {
    pub results: Vec<f64>,
    next: std::sync::Mutex<usize>,
    pub missing: std::sync::Mutex<Option<(String, String)>>,
}

impl Comparisons {
    pub fn new(results: Vec<f64>) -> Self {
        Comparisons { results, next: std::sync::Mutex::new(0), missing: std::sync::Mutex::new(None) }
    }
    /// The next comparison's result (0 while it is still to be made: the
    /// formatting is then made again).
    fn compare(&self, a: &str, b: &str) -> std::cmp::Ordering {
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        let i = *next;
        *next += 1;
        match self.results.get(i) {
            Some(r) if *r < 0.0 => std::cmp::Ordering::Less,
            Some(r) if *r > 0.0 => std::cmp::Ordering::Greater,
            Some(_) => std::cmp::Ordering::Equal,
            None => {
                let mut m = self.missing.lock().unwrap_or_else(|e| e.into_inner());
                if m.is_none() {
                    *m = Some((a.to_string(), b.to_string()));
                }
                std::cmp::Ordering::Equal
            }
        }
    }
}

impl PartialEq for Comparisons {
    fn eq(&self, o: &Self) -> bool {
        self.results == o.results
    }
}

/// The subset of `util.inspect` options that matter without colours.
/// (0032) And colours, `compact: true`, numeric separators, a comparator.
#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    /// `usize::MAX` for `depth: null` / `Infinity`.
    pub depth: usize,
    /// `usize::MAX` for `Infinity`.
    pub break_length: usize,
    /// The numeric `compact` mode (`compact: true` is not supported).
    pub compact: usize,
    pub max_array_length: usize,
    pub max_string_length: usize,
    pub sorted: bool,
    /// (0032) `compact: true`: node's older layout (each entry on a line
    /// of its own after the first, the brace closing the last).
    pub compact_true: bool,
    /// (0032) `colors`: each style's ANSI codes (`util.inspect.styles` with
    /// `util.inspect.colors`): style, open, close.
    pub styles: Option<std::sync::Arc<Vec<(String, String, String)>>>,
    /// (0032) `numericSeparator`.
    pub numeric_separator: bool,
    /// (0032) `sorted` a comparator: its results.
    pub comparator: Option<std::sync::Arc<Comparisons>>,
    /// (0036) `showHidden`: an error's `name`, `message` and `stack` keys
    /// are kept (node's `formatError`).
    pub show_hidden: bool,
    /// (0036) A negative `depth`: even the value itself is past it.
    pub below: bool,
}

impl Default for Options {
    /// node's defaults, which `console.log` uses as well.
    fn default() -> Self {
        Options {
            depth: 2,
            break_length: 80,
            compact: 3,
            max_array_length: 100,
            max_string_length: 10000,
            sorted: false,
            compact_true: false,
            styles: None,
            numeric_separator: false,
            comparator: None,
            show_hidden: false,
            below: false,
        }
    }
}

/// `util.inspect(value, options)`.
pub fn inspect(n: &Node, o: &Options) -> String {
    Ctx::new(o).format_value(n, 0, false)
}

/// What `format_log_with` asks the host for: conversions that may run user
/// code, which only the interpreter can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coerce {
    /// `%s` on an object or function: return `Some(String(value))` when the
    /// object does *not* have a built-in `toString` (node's
    /// `hasBuiltInToString` is false: an own or user-class `toString` or
    /// `Symbol.toPrimitive`), and for functions (whose `String()` is their
    /// source text). `None` makes it `inspect(value, { depth: 0 })`.
    StringIfCustom,
    /// `String(value)` of an object, for `%i` / `%f` (`parseInt` / `parseFloat`).
    String,
    /// `Number(value)` of an object, for `%d`.
    Number,
    /// `JSON.stringify(value)` for `%j`: a `Node::String` with the JSON, or
    /// `Node::Undefined` when it gives `undefined`.
    Json,
}

/// The text `console.log(...args)` writes, without the trailing newline.
///
/// User-defined `toString` / `valueOf` / `toJSON` are not called; see
/// [`format_log_with`].
pub fn format_log(args: &[Node]) -> String {
    format_log_with(args, &Options::default(), &mut |_, _| None)
}

/// `util.formatWithOptions(options, ...args)`. `host(i, what)` is asked for
/// conversions of `args[i]` that may need user code; `None` falls back to the
/// built-in behaviour (`[object Object]`, `NaN`, a `JSON.stringify` of the
/// tree).
pub fn format_log_with(
    args: &[Node],
    o: &Options,
    host: &mut dyn FnMut(usize, Coerce) -> Option<Node>,
) -> String {
    let mut a = 0usize;
    let mut out = String::new();
    let mut join = "";
    if let Some(Node::String(first)) = args.first() {
        if args.len() == 1 {
            return first.clone();
        }
        let f: Vec<u16> = crate::utf16::units(first);
        let slice = |from: usize, to: usize| crate::utf16::from_units(&f[from..to]);
        let mut last_pos = 0usize;
        let mut i = 0usize;
        while i + 1 < f.len() {
            if f[i] == b'%' as u16 {
                i += 1;
                let next = f[i];
                if a + 1 != args.len() {
                    let temp: String;
                    match next {
                        0x73 => {
                            // 's'
                            a += 1;
                            temp = match &args[a] {
                                Node::Number(x) => format_number(*x),
                                Node::BigInt(b) => format!("{}n", b),
                                Node::Object(ob) | Node::Truncated(ob) => {
                                    let custom = matches!(ob.kind, Kind::Function { .. });
                                    match host(a, Coerce::StringIfCustom) {
                                        Some(n) => to_js_string(&n),
                                        None if custom => {
                                            // Without the source text the best we have.
                                            inspect(&args[a], &Options { depth: 0, styles: None, ..o.clone() })
                                        }
                                        None => inspect(
                                            &args[a],
                                            &Options { depth: 0, compact: 3, compact_true: false, styles: None, ..o.clone() },
                                        ),
                                    }
                                }
                                n => to_js_string(n),
                            };
                        }
                        0x6a => {
                            // 'j'
                            a += 1;
                            temp = match host(a, Coerce::Json) {
                                Some(Node::String(s)) => s,
                                Some(_) => "undefined".to_string(),
                                None => json_stringify(&args[a]).unwrap_or_else(|| "undefined".into()),
                            };
                        }
                        0x64 => {
                            // 'd'
                            a += 1;
                            temp = match &args[a] {
                                Node::BigInt(b) => format!("{}n", b),
                                Node::Symbol(_) => "NaN".to_string(),
                                n @ (Node::Object(_) | Node::Truncated(_)) => {
                                    let p = host(a, Coerce::Number);
                                    match p {
                                        Some(Node::BigInt(b)) => format!("{}n", b),
                                        Some(p) => format_number(to_js_number(&p)),
                                        None => format_number(to_js_number(n)),
                                    }
                                }
                                n => format_number(to_js_number(n)),
                            };
                        }
                        0x4f => {
                            // 'O'
                            a += 1;
                            temp = inspect(&args[a], o);
                        }
                        0x6f => {
                            // 'o': node adds showHidden (the host built the node so) and depth 4.
                            a += 1;
                            temp = inspect(&args[a], &Options { depth: 4, ..o.clone() });
                        }
                        0x69 | 0x66 => {
                            // 'i', 'f'
                            a += 1;
                            temp = match &args[a] {
                                Node::BigInt(b) if next == 0x69 => format!("{}n", b),
                                Node::Symbol(_) => "NaN".to_string(),
                                n => {
                                    let s = match n {
                                        Node::Object(_) | Node::Truncated(_) => match host(a, Coerce::String) {
                                            Some(p) => to_js_string(&p),
                                            None => to_js_string(n),
                                        },
                                        n => to_js_string(n),
                                    };
                                    format_number(if next == 0x69 { parse_int(&s) } else { parse_float(&s) })
                                }
                            };
                        }
                        0x63 => {
                            // 'c'
                            a += 1;
                            temp = String::new();
                        }
                        0x25 => {
                            // '%'
                            out += &slice(last_pos, i);
                            last_pos = i + 1;
                            i += 1;
                            continue;
                        }
                        _ => {
                            i += 1;
                            continue;
                        }
                    }
                    if last_pos != i - 1 {
                        out += &slice(last_pos, i - 1);
                    }
                    out += &temp;
                    last_pos = i + 1;
                } else if next == 0x25 {
                    out += &slice(last_pos, i);
                    last_pos = i + 1;
                }
            }
            i += 1;
        }
        if last_pos != 0 {
            a += 1;
            join = " ";
            if last_pos < f.len() {
                out += &slice(last_pos, f.len());
            }
        }
    }
    while a < args.len() {
        out += join;
        match &args[a] {
            Node::String(s) => out += s,
            n => out += &inspect(n, o),
        }
        join = " ";
        a += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// The formatter.

const K_OBJECT: u8 = 0;
const K_ARRAY: u8 = 1;
const K_ARRAY_EXTRAS: u8 = 2;

struct Ctx<'o> {
    o: &'o Options,
    indent: usize,
    seen: Vec<usize>,
    current_depth: usize,
    circular: Vec<(usize, usize)>,
}

/// A key to print after the formatter's output.
enum KeyRef<'a> {
    Own(&'a Prop),
    /// A non-enumerable own property node shows anyway (`[cause]`, `[errors]`).
    Hidden(&'static str, &'a Node),
}

impl<'a> KeyRef<'a> {
    fn is_str(&self, k: &str) -> bool {
        match self {
            KeyRef::Own(p) => matches!(&p.key, Key::Str(s) if s == k),
            KeyRef::Hidden(h, _) => *h == k,
        }
    }
}

type Formatter = u8;
const F_EMPTY: Formatter = 0;
const F_ARRAY: Formatter = 1;
const F_SET: Formatter = 2;
const F_MAP: Formatter = 3;
const F_TYPED: Formatter = 4;
const F_ITER: Formatter = 5;
const F_BUFFER: Formatter = 6;
const F_PROMISE: Formatter = 7;
const F_WEAK: Formatter = 8;

impl<'o> Ctx<'o> {
    fn new(o: &'o Options) -> Self {
        Ctx { o, indent: 0, seen: Vec::new(), current_depth: 0, circular: Vec::new() }
    }

    fn beyond(&self, rt: usize) -> bool {
        rt > self.o.depth || self.o.below
    }

    /// (0032) node's `stylizeWithColor` (without colours, `s` itself).
    fn stylize(&self, s: &str, style: &str) -> String {
        match &self.o.styles {
            Some(st) => match st.iter().find(|(k, _, _)| k == style) {
                Some((_, open, close)) => format!("{open}{s}{close}"),
                None => s.to_string(),
            },
            None => s.to_string(),
        }
    }

    /// (0032) A length as node measures it: without colours' codes.
    fn width(&self, s: &str) -> usize {
        if self.o.styles.is_some() {
            ulen(&strip_ansi(s))
        } else {
            ulen(s)
        }
    }

    /// (0032) `formatNumber`.
    fn number(&self, x: f64) -> String {
        if !self.o.numeric_separator {
            return self.stylize(&format_number(x), "number");
        }
        let integer = x.trunc();
        let string = js_number_to_string(integer);
        if integer == x {
            if !x.is_finite() || string.contains('e') {
                return self.stylize(&string, "number");
            }
            return self.stylize(&add_numeric_separator(&string), "number");
        }
        if x.is_nan() {
            return self.stylize(&string, "number");
        }
        let all = js_number_to_string(x);
        let frac = all.get(string.len() + 1..).unwrap_or("");
        self.stylize(&format!("{}.{}", add_numeric_separator(&string), add_numeric_separator_end(frac)), "number")
    }

    /// (0032) `formatBigInt`.
    fn bigint(&self, b: &str) -> String {
        if !self.o.numeric_separator {
            return self.stylize(&format!("{b}n"), "bigint");
        }
        self.stylize(&format!("{}n", add_numeric_separator(b)), "bigint")
    }

    fn circular_index(&mut self, id: usize) -> usize {
        if let Some(&(_, i)) = self.circular.iter().find(|(c, _)| *c == id) {
            return i;
        }
        let i = self.circular.len() + 1;
        self.circular.push((id, i));
        i
    }

    fn format_value(&mut self, n: &Node, rt: usize, typed_array: bool) -> String {
        let ob = match n {
            Node::Object(ob) | Node::Truncated(ob) => ob,
            Node::Circular(id) => {
                let i = self.circular_index(*id);
                return self.stylize(&format!("[Circular *{i}]"), "special");
            }
            // (0029) Also what a custom inspection gave, re-indented as
            // node does.
            Node::Raw(s) => return self.reindent(s),
            Node::Null => return self.stylize("null", "null"),
            p => return self.format_primitive(p),
        };
        // Custom inspect functions of URL and URLSearchParams run before the
        // circular check, as in node.
        match &ob.kind {
            Kind::Url(u) if !self.beyond(rt) => return self.format_url(ob, u),
            Kind::UrlSearchParams(list) => {
                if self.beyond(rt) {
                    return self.stylize("[Object]", "special");
                }
                let s = self.format_search_params(ob, list);
                return self.reindent(&s);
            }
            _ => {}
        }
        if self.seen.contains(&ob.id) {
            let i = self.circular_index(ob.id);
            return self.stylize(&format!("[Circular *{i}]"), "special");
        }
        self.format_raw(ob, rt, typed_array)
    }

    fn reindent(&self, s: &str) -> String {
        if self.indent == 0 {
            return s.to_string();
        }
        s.replace('\n', &format!("\n{}", " ".repeat(self.indent)))
    }

    fn format_url(&mut self, ob: &Obj, u: &UrlParts) -> String {
        let s = |k: &str, v: &str| Prop { key: Key::Str(k.into()), value: PropValue::Value(Node::String(v.into())) };
        let sp_obj = Obj {
            id: usize::MAX,
            ctor: Some("URLSearchParams".into()),
            tag: Some("URLSearchParams".into()),
            kind: Kind::UrlSearchParams(u.search_params.clone()),
            props: vec![],
        };
        let props = vec![
            s("href", &u.href),
            s("origin", &u.origin),
            s("protocol", &u.protocol),
            s("username", &u.username),
            s("password", &u.password),
            s("host", &u.host),
            s("hostname", &u.hostname),
            s("port", &u.port),
            s("pathname", &u.pathname),
            s("search", &u.search),
            Prop { key: Key::Str("searchParams".into()), value: PropValue::Value(Node::Object(Box::new(sp_obj))) },
            s("hash", &u.hash),
        ];
        let mut props = props;
        if let Some(c) = &u.context {
            props.push(Prop { key: Key::Symbol(Some("context".into())), value: PropValue::Value(c.clone()) });
        }
        let obj = Node::Object(Box::new(Obj {
            id: usize::MAX - 1,
            ctor: Some("Object".into()),
            tag: None,
            kind: Kind::Plain,
            props,
        }));
        let inner = inspect(&obj, self.o);
        let ctor = ob.ctor.as_deref().unwrap_or("URL");
        self.reindent(&format!("{} {}", ctor, inner))
    }

    fn format_search_params(&mut self, ob: &Obj, list: &[(String, String)]) -> String {
        let ctor = ob.ctor.as_deref().unwrap_or("URLSearchParams");
        let output: Vec<String> = list
            .iter()
            .map(|(k, v)| {
                format!(
                    "{} => {}",
                    inspect(&Node::String(k.clone()), self.o),
                    inspect(&Node::String(v.clone()), self.o)
                )
            })
            .collect();
        let mut length: i64 = -2;
        for s in &output {
            length += ulen(s) as i64 + 2;
        }
        if length > self.o.break_length as i64 {
            format!("{} {{\n  {} }}", ctor, output.join(",\n  "))
        } else if !output.is_empty() {
            format!("{} {{ {} }}", ctor, output.join(", "))
        } else {
            format!("{} {{}}", ctor)
        }
    }

    fn format_primitive(&self, n: &Node) -> String {
        match n {
            Node::String(s) => self.format_string(s),
            Node::Number(x) => self.number(*x),
            Node::BigInt(b) => self.bigint(&b.to_string()),
            Node::Bool(b) => self.stylize(&b.to_string(), "boolean"),
            Node::Undefined => self.stylize("undefined", "undefined"),
            Node::Symbol(d) => self.stylize(&symbol_to_string(d), "symbol"),
            Node::Null => self.stylize("null", "null"),
            _ => unreachable!(),
        }
    }

    fn format_string(&self, s: &str) -> String {
        let mut u: Vec<u16> = crate::utf16::units(s);
        let mut trailer = String::new();
        if u.len() > self.o.max_string_length {
            let remaining = u.len() - self.o.max_string_length;
            u.truncate(self.o.max_string_length);
            trailer = format!("... {} more character{}", remaining, if remaining > 1 { "s" } else { "" });
        }
        if !self.o.compact_true && u.len() > 16 && (u.len() as i64) > self.o.break_length as i64 - self.indent as i64 - 4 {
            let mut pieces: Vec<String> = Vec::new();
            let mut start = 0;
            for (i, &c) in u.iter().enumerate() {
                if c == 10 && i + 1 < u.len() {
                    pieces.push(self.stylize(&str_escape(&u[start..=i]), "string"));
                    start = i + 1;
                }
            }
            pieces.push(self.stylize(&str_escape(&u[start..]), "string"));
            let sep = format!(" +\n{}", " ".repeat(self.indent + 2));
            return pieces.join(&sep) + &trailer;
        }
        self.stylize(&str_escape(&u), "string") + &trailer
    }

    fn format_raw<'a>(&mut self, ob: &'a Obj, mut rt: usize, typed_array: bool) -> String {
        let ctor = ob.ctor.as_deref();
        let tag = ob.tag.as_deref().unwrap_or("");
        let mut keys: Vec<KeyRef<'a>> = ob.props.iter().map(KeyRef::Own).collect();
        let mut base = String::new();
        let mut formatter = F_EMPTY;
        let mut braces: [String; 2] = ["{".into(), "}".into()];
        let mut extras = K_OBJECT;
        let mut extra_keys: &[&str] = &[];

        match &ob.kind {
            Kind::Array { len, .. } => {
                let prefix = if ctor != Some("Array") || !tag.is_empty() {
                    get_prefix(ctor, tag, "Array", &format!("({})", len))
                } else {
                    String::new()
                };
                braces = [format!("{}[", prefix), "]".into()];
                if *len == 0 && keys.is_empty() {
                    return format!("{}]", braces[0]);
                }
                extras = K_ARRAY_EXTRAS;
                formatter = F_ARRAY;
            }
            Kind::Set { size, .. } | Kind::Map { size, .. } => {
                let fallback = if matches!(ob.kind, Kind::Set { .. }) { "Set" } else { "Map" };
                let prefix = get_prefix(ctor, tag, fallback, &format!("({})", size));
                formatter = if fallback == "Set" { F_SET } else { F_MAP };
                if *size == 0 && keys.is_empty() {
                    return format!("{}{{}}", prefix);
                }
                braces = [format!("{}{{", prefix), "}".into()];
            }
            Kind::TypedArray { name, len, .. } => {
                let fallback = if ctor.is_none() { name.as_str() } else { "" };
                let prefix = get_prefix(ctor, tag, fallback, &format!("({})", len));
                braces = [format!("{}[", prefix), "]".into()];
                if *len == 0 && keys.is_empty() {
                    return format!("{}]", braces[0]);
                }
                formatter = F_TYPED;
                extras = K_ARRAY_EXTRAS;
            }
            // (0032) node's own inspection of its `URLSearchParams Iterator`.
            Kind::Iterator { .. } if tag == "URLSearchParams Iterator" => {
                braces = ["URLSearchParams Iterator {".into(), "}".into()];
                formatter = F_ITER;
            }
            Kind::Iterator { map, entries, .. } => {
                let ty = if *map { "Map" } else { "Set" };
                let it = format!("{} Iterator", ty);
                let mut t = tag.to_string();
                if t != it {
                    if !t.is_empty() {
                        t += "] [";
                    }
                    t += &it;
                }
                let mut b = format!("[{}] {{", t);
                if *entries && b.ends_with(" Iterator] {") {
                    b.truncate(b.len() - " Iterator] {".len());
                    b += " Entries] {";
                }
                braces = [b, "}".into()];
                formatter = F_ITER;
            }
            Kind::Function { .. } => {
                base = function_base(ob, ctor, tag);
                if keys.is_empty() {
                    return self.stylize(&base, "special");
                }
            }
            _ if ctor == Some("Object") => {
                if matches!(ob.kind, Kind::Arguments) {
                    braces[0] = "[Arguments] {".into();
                } else if !tag.is_empty() {
                    braces[0] = format!("{}{{", get_prefix(ctor, tag, "Object", ""));
                }
                if keys.is_empty() {
                    return format!("{}}}", braces[0]);
                }
            }
            Kind::RegExp(src) => {
                base = src.clone();
                let prefix = get_prefix(ctor, tag, "RegExp", "");
                if prefix != "RegExp " {
                    base = format!("{}{}", prefix, base);
                }
                if keys.is_empty() || self.beyond(rt) {
                    return self.stylize(&base, "regexp");
                }
            }
            Kind::Date(iso) => {
                base = iso.clone().unwrap_or_else(|| "Invalid Date".into());
                let prefix = get_prefix(ctor, tag, "Date", "");
                if prefix != "Date " {
                    base = format!("{}{}", prefix, base);
                }
                if keys.is_empty() {
                    return self.stylize(&base, "date");
                }
            }
            Kind::Error { .. } => {
                base = self.format_error(ob, ctor, tag, &mut keys);
                if keys.is_empty() {
                    return base;
                }
            }
            Kind::Based(text) => {
                base = text.clone();
                if keys.is_empty() {
                    return self.reindent(&base);
                }
            }
            Kind::ArrayBuffer { len, shared, .. } => {
                let ty = if *shared { "SharedArrayBuffer" } else { "ArrayBuffer" };
                let prefix = get_prefix(ctor, tag, ty, "");
                if !typed_array {
                    formatter = F_BUFFER;
                } else if keys.is_empty() {
                    return format!("{}{{ [byteLength]: {} }}", prefix, self.number(*len as f64));
                }
                braces[0] = format!("{}{{", prefix);
                extra_keys = &["byteLength"];
            }
            Kind::DataView { .. } => {
                braces[0] = format!("{}{{", get_prefix(ctor, tag, "DataView", ""));
                extra_keys = &["byteLength", "byteOffset", "buffer"];
            }
            Kind::Promise(_) => {
                braces[0] = format!("{}{{", get_prefix(ctor, tag, "Promise", ""));
                formatter = F_PROMISE;
            }
            Kind::WeakSet(_) => {
                braces[0] = format!("{}{{", get_prefix(ctor, tag, "WeakSet", ""));
                formatter = F_WEAK;
            }
            Kind::WeakMap(_) => {
                braces[0] = format!("{}{{", get_prefix(ctor, tag, "WeakMap", ""));
                formatter = F_WEAK;
            }
            Kind::Boxed(v) => {
                base = self.boxed_base(v, ctor, tag);
                if keys.is_empty() {
                    let ty = match v.as_ref() {
                        Node::Number(_) => "number",
                        Node::String(_) => "string",
                        Node::Bool(_) => "boolean",
                        Node::BigInt(_) => "bigint",
                        _ => "symbol",
                    };
                    return self.stylize(&base, ty);
                }
            }
            _ => {
                if keys.is_empty() {
                    return format!("{}{{}}", ctx_style(ob, ctor, tag));
                }
                braces[0] = format!("{}{{", ctx_style(ob, ctor, tag));
            }
        }

        if self.beyond(rt) {
            let s = ctx_style(ob, ctor, tag);
            let name = &s[..s.len() - 1];
            return self.stylize(&if ctor.is_some() { format!("[{}]", name) } else { name.to_string() }, "special");
        }
        rt += 1;
        self.seen.push(ob.id);
        self.current_depth = rt;

        let mut output: Vec<String> = match formatter {
            F_ARRAY => self.format_array(ob, rt),
            F_SET => self.format_set(ob, rt),
            F_MAP => self.format_map(ob, rt),
            F_TYPED => self.format_typed(ob),
            F_ITER => self.format_iterator(ob, rt),
            F_BUFFER => vec![self.format_array_buffer(ob)],
            F_PROMISE => self.format_promise(ob, rt),
            F_WEAK => self.format_weak(ob, rt),
            _ => Vec::new(),
        };
        for k in extra_keys {
            let s = self.format_extra(ob, k, rt);
            output.push(s);
        }
        for k in &keys {
            let s = self.format_property(k, rt, extras);
            output.push(s);
        }
        let mut braces = braces;
        if let Some(&(_, index)) = self.circular.iter().find(|(c, _)| *c == ob.id) {
            let reference = self.stylize(&format!("<ref *{}>", index), "special");
            if self.o.compact_true {
                braces[0] = format!("{} {}", reference, braces[0]);
            } else {
                base = if base.is_empty() { reference } else { format!("{} {}", reference, base) };
            }
        }
        self.seen.pop();

        if self.o.sorted {
            if extras == K_OBJECT {
                self.sort_entries(&mut output);
            } else if keys.len() > 1 {
                let from = output.len() - keys.len();
                let mut tail = output.split_off(from);
                self.sort_entries(&mut tail);
                output.extend(tail);
            }
        }

        let value = match &ob.kind {
            Kind::Array { .. } | Kind::TypedArray { .. } => Some(ob),
            _ => None,
        };
        self.reduce_to_single_string(output, &base, &braces, extras, rt, value)
    }

    /// (0032) `output.sort(comparator)`: by UTF-16 units, or by the
    /// comparator's results (a stable merge).
    fn sort_entries(&self, v: &mut Vec<String>) {
        let Some(c) = self.o.comparator.clone() else {
            v.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            return;
        };
        fn merge(v: Vec<String>, c: &Comparisons) -> Vec<String> {
            if v.len() <= 1 {
                return v;
            }
            let mut v = v;
            let right = v.split_off(v.len() / 2);
            let (l, r) = (merge(v, c), merge(right, c));
            let mut out = Vec::with_capacity(l.len() + r.len());
            let (mut l, mut r) = (l.into_iter().peekable(), r.into_iter().peekable());
            while let (Some(a), Some(b)) = (l.peek(), r.peek()) {
                if c.compare(a, b) == std::cmp::Ordering::Greater {
                    out.push(r.next().unwrap_or_default());
                } else {
                    out.push(l.next().unwrap_or_default());
                }
            }
            out.extend(l);
            out.extend(r);
            out
        }
        let taken = std::mem::take(v);
        *v = merge(taken, &c);
    }

    fn boxed_base(&self, v: &Node, ctor: Option<&str>, tag: &str) -> String {
        let ty = match v {
            Node::Number(_) => "Number",
            Node::String(_) => "String",
            Node::Bool(_) => "Boolean",
            Node::BigInt(_) => "BigInt",
            _ => "Symbol",
        };
        let mut base = format!("[{}", ty);
        if Some(ty) != ctor {
            match ctor {
                None => base += " (null prototype)",
                Some(c) => {
                    let _ = write!(base, " ({})", c);
                }
            }
        }
        let _ = write!(base, ": {}]", self.format_primitive(v));
        if !tag.is_empty() && Some(tag) != ctor {
            let _ = write!(base, " [{}]", tag);
        }
        base
    }

    fn format_error<'a>(&mut self, ob: &'a Obj, ctor: Option<&str>, tag: &str, keys: &mut Vec<KeyRef<'a>>) -> String {
        let Kind::Error { name, message, cause, errors, .. } = &ob.kind else { unreachable!() };
        let mut stack = stack_string(ob);
        if !keys.is_empty() && !self.o.show_hidden {
            if let Some(i) = keys.iter().position(|k| k.is_str("stack")) {
                keys.remove(i);
            }
            if let Some(i) = keys.iter().position(|k| k.is_str("message")) {
                if stack.contains(message.as_str()) {
                    keys.remove(i);
                }
            }
            if let Some(i) = keys.iter().position(|k| k.is_str("name")) {
                if stack.contains(name.as_str()) {
                    keys.remove(i);
                }
            }
        }
        // (0036) Listed already (`showHidden`: as a hidden key) is listed.
        let listed = |keys: &Vec<KeyRef>, n: &str| keys.iter().any(|k| k.is_str(n) || matches!(k, KeyRef::Own(p) if matches!(&p.key, Key::Hidden(h) if h == n)));
        if let Some(c) = cause {
            if keys.is_empty() || !listed(keys, "cause") {
                keys.push(KeyRef::Hidden("cause", c));
            }
        }
        if let Some(e) = errors {
            let is_array = matches!(e, Node::Object(o) | Node::Truncated(o) if matches!(o.kind, Kind::Array { .. }));
            if is_array && (keys.is_empty() || !listed(keys, "errors")) {
                keys.push(KeyRef::Hidden("errors", e));
            }
        }

        stack = improve_stack(&stack, ctor, name, tag);

        // Ignore the error message if it's contained in the stack.
        let su: Vec<u16> = crate::utf16::units(&stack);
        let mu: Vec<u16> = crate::utf16::units(message);
        let mut pos: i64 = if mu.is_empty() {
            -1
        } else {
            match find_u16(&su, &mu, 0) {
                Some(0) | None => -1,
                Some(p) => p as i64,
            }
        };
        if pos != -1 {
            pos += mu.len() as i64;
        }
        let at: Vec<u16> = "\n    at".encode_utf16().collect();
        let stack_start = find_u16(&su, &at, pos.max(0) as usize);
        let mut stack = match stack_start {
            None => format!("[{}]", stack),
            Some(ss) => {
                let mut new_stack = crate::utf16::from_units(&su[..ss]);
                let frame_part = crate::utf16::from_units(&su[ss + 1..]);
                let mut lines = self.stack_frames(cause.as_ref(), &frame_part);
                // (0032) With colours, node's own frames grey.
                if self.o.styles.is_some() {
                    for l in &mut lines {
                        let rest = l.strip_prefix("    at ").unwrap_or("");
                        let core = rest.strip_prefix("node:").or_else(|| rest.split_once(" (node:").map(|(_, r)| r)).is_some_and(|r| r.matches(':').count() >= 2);
                        if core {
                            *l = self.stylize(l, "undefined");
                        }
                    }
                }
                new_stack.push('\n');
                new_stack += &lines.join("\n");
                new_stack
            }
        };
        if self.indent != 0 {
            stack = stack.replace('\n', &format!("\n{}", " ".repeat(self.indent)));
        }
        stack
    }

    fn stack_frames(&mut self, cause: Option<&Node>, stack: &str) -> Vec<String> {
        let mut frames: Vec<String> = stack.split('\n').map(String::from).collect();
        if let Some(Node::Object(c) | Node::Truncated(c)) = cause {
            if matches!(c.kind, Kind::Error { .. }) {
                let cause_stack = stack_string(c);
                if let Some(start) = cause_stack.find("\n    at") {
                    let cause_frames: Vec<&str> = cause_stack[start + 1..].split('\n').collect();
                    let (len, offset) = identical_sequence_range(&frames, &cause_frames);
                    if len > 0 {
                        let skipped = len - 2;
                        let msg = format!("    ... {} lines matching cause stack trace ...", skipped);
                        frames.splice(offset + 1..offset + 1 + skipped, std::iter::once(msg));
                    }
                }
            }
        }
        if frames.len() > 10 {
            let ranges = duplicate_frame_ranges(&frames);
            let mut i = ranges.len() as i64 - 3;
            while i >= 0 {
                let offset = ranges[i as usize];
                let length = ranges[i as usize + 1];
                let dup = ranges[i as usize + 2];
                let msg = format!(
                    "    ... collapsed {} duplicate lines matching above {}",
                    length * dup,
                    if dup > 1 { format!("{} lines {} times...", length, dup) } else { "lines ...".into() }
                );
                frames.splice(offset..offset + length * dup, std::iter::once(msg));
                i -= 3;
            }
        }
        frames
    }

    fn format_property(&mut self, k: &KeyRef, rt: usize, ty: u8) -> String {
        let (value, hidden_name) = match k {
            KeyRef::Own(p) => (&p.value, None),
            KeyRef::Hidden(n, _) => (&PropValue::Getter, Some(*n)),
        };
        let s = match (k, value) {
            (KeyRef::Hidden(_, node), _) => {
                self.indent += 2;
                let s = self.format_value(node, rt, false);
                self.indent -= 2;
                s
            }
            (_, PropValue::Value(node)) => {
                self.indent += 2;
                let s = self.format_value(node, rt, false);
                self.indent -= 2;
                s
            }
            (_, PropValue::Getter) => self.stylize("[Getter]", "special"),
            (_, PropValue::Setter) => self.stylize("[Setter]", "special"),
            (_, PropValue::GetterSetter) => self.stylize("[Getter/Setter]", "special"),
            // (0032) node's `getters: true`.
            (_, PropValue::Got(label, node)) => {
                self.indent += 2;
                let s = match node {
                    Node::Null => format!("{} {}{}", self.stylize(&format!("[{label}:"), "special"), self.stylize("null", "null"), self.stylize("]", "special")),
                    Node::Object(_) | Node::Truncated(_) | Node::Circular(_) | Node::Raw(_) => format!("{} {}", self.stylize(&format!("[{label}]"), "special"), self.format_value(node, rt, false)),
                    p => format!("{} {}{}", self.stylize(&format!("[{label}:"), "special"), self.format_primitive(p), self.stylize("]", "special")),
                };
                self.indent -= 2;
                s
            }
        };
        if ty == K_ARRAY {
            return s;
        }
        let name = match (k, hidden_name) {
            (_, Some(h)) => format!("[{}]", escape_all(h)),
            (KeyRef::Own(p), _) => match &p.key {
                Key::Symbol(d) => format!("[{}]", self.stylize(&escape_all(&symbol_to_string(d)), "symbol")),
                Key::Str(s) if s == "__proto__" => "['__proto__']".into(),
                Key::Str(s) if is_identifier(s) => self.stylize(s, "name"),
                Key::Str(s) => self.stylize(&str_escape(&crate::utf16::units(s)), "string"),
                // (0036) As node's: `__proto__` quoted, the others as they
                // are (escaped), not styled.
                Key::Hidden(s) if s == "__proto__" => "['__proto__']".into(),
                Key::Hidden(s) => format!("[{}]", escape_all(s)),
            },
            _ => unreachable!(),
        };
        format!("{}: {}", name, s)
    }

    fn format_element(&mut self, n: &Node, rt: usize) -> String {
        self.indent += 2;
        let s = self.format_value(n, rt, false);
        self.indent -= 2;
        s
    }

    fn format_array(&mut self, ob: &Obj, rt: usize) -> Vec<String> {
        let Kind::Array { items, len } = &ob.kind else { unreachable!() };
        let val_len = *len;
        let max = self.o.max_array_length.min(val_len);
        let remaining = val_len - max;
        let mut output = Vec::new();
        for i in 0..max {
            if i < items.len() && items[i].0 == i {
                let s = self.format_element(&items[i].1, rt);
                output.push(s);
            } else {
                return self.format_special_array(items, val_len, max, output, i, rt);
            }
        }
        if remaining > 0 {
            output.push(remaining_text(remaining));
        }
        output
    }

    fn format_special_array(
        &mut self,
        items: &[(usize, Node)],
        len: usize,
        max_len: usize,
        mut output: Vec<String>,
        start: usize,
        rt: usize,
    ) -> Vec<String> {
        let mut index = start;
        let mut k = start;
        while k < items.len() && output.len() < max_len {
            let key = items[k].0;
            if key != index {
                let empty = key - index;
                output.push(self.stylize(&format!("<{} empty item{}>", empty, if empty > 1 { "s" } else { "" }), "undefined"));
                index = key;
                if output.len() == max_len {
                    break;
                }
            }
            let s = self.format_element(&items[k].1, rt);
            output.push(s);
            index += 1;
            k += 1;
        }
        let remaining = len - index;
        if output.len() != max_len {
            if remaining > 0 {
                output.push(self.stylize(&format!("<{} empty item{}>", remaining, if remaining > 1 { "s" } else { "" }), "undefined"));
            }
        } else if remaining > 0 {
            output.push(remaining_text(remaining));
        }
        output
    }

    fn format_typed(&mut self, ob: &Obj) -> Vec<String> {
        let Kind::TypedArray { items, len, .. } = &ob.kind else { unreachable!() };
        let max = self.o.max_array_length.min(*len);
        let remaining = len - max;
        let mut output: Vec<String> = items.iter().take(max).map(|n| self.format_primitive(n)).collect();
        while output.len() < max {
            output.push(self.number(0.0));
        }
        if remaining > 0 {
            output.push(remaining_text(remaining));
        }
        output
    }

    fn format_set(&mut self, ob: &Obj, rt: usize) -> Vec<String> {
        let Kind::Set { items, length, .. } = &ob.kind else { unreachable!() };
        let max = self.o.max_array_length.min(*length);
        let remaining = length - max;
        let mut output = Vec::new();
        self.indent += 2;
        for v in items.iter().take(max) {
            let s = self.format_value(v, rt, false);
            output.push(s);
        }
        if remaining > 0 {
            output.push(remaining_text(remaining));
        }
        self.indent -= 2;
        output
    }

    fn format_map(&mut self, ob: &Obj, rt: usize) -> Vec<String> {
        let Kind::Map { entries, length, .. } = &ob.kind else { unreachable!() };
        let max = self.o.max_array_length.min(*length);
        let remaining = length - max;
        let mut output = Vec::new();
        self.indent += 2;
        for (k, v) in entries.iter().take(max) {
            let ks = self.format_value(k, rt, false);
            let vs = self.format_value(v, rt, false);
            output.push(format!("{} => {}", ks, vs));
        }
        if remaining > 0 {
            output.push(remaining_text(remaining));
        }
        self.indent -= 2;
        output
    }

    /// (0036) A weak collection's entries (`showHidden`), sorted as node's,
    /// or `<items unknown>`.
    fn format_weak(&mut self, ob: &Obj, rt: usize) -> Vec<String> {
        let entries: Vec<(Node, Option<Node>)> = match &ob.kind {
            Kind::WeakMap(Some(e)) => e.iter().map(|(k, v)| (k.clone(), Some(v.clone()))).collect(),
            Kind::WeakSet(Some(e)) => e.iter().map(|k| (k.clone(), None)).collect(),
            _ => return vec![self.stylize("<items unknown>", "special")],
        };
        let max = self.o.max_array_length.min(entries.len());
        self.indent += 2;
        let mut output: Vec<String> = entries
            .iter()
            .take(max)
            .map(|(k, v)| {
                let ks = self.format_value(k, rt, false);
                match v {
                    Some(v) => format!("{} => {}", ks, self.format_value(v, rt, false)),
                    None => ks,
                }
            })
            .collect();
        self.indent -= 2;
        if !self.o.sorted {
            output.sort_by(|a, b| crate::utf16::units(a).cmp(&crate::utf16::units(b)));
        }
        if entries.len() > max {
            output.push(remaining_text(entries.len() - max));
        }
        output
    }

    fn format_iterator(&mut self, ob: &Obj, rt: usize) -> Vec<String> {
        let Kind::Iterator { entries, items, total, .. } = &ob.kind else { unreachable!() };
        let max_len = self.o.max_array_length;
        let mut output = Vec::new();
        if *entries {
            let max = max_len.min(*total);
            self.indent += 2;
            for i in 0..max {
                let k = items.get(2 * i).cloned().unwrap_or(Node::Undefined);
                let v = items.get(2 * i + 1).cloned().unwrap_or(Node::Undefined);
                let res = vec![self.format_value(&k, rt, false), self.format_value(&v, rt, false)];
                let s = self.reduce_to_single_string(
                    res,
                    "",
                    &["[".to_string(), "]".to_string()],
                    K_ARRAY_EXTRAS,
                    rt,
                    None,
                );
                output.push(s);
            }
            self.indent -= 2;
            if *total > max_len {
                output.push(remaining_text(*total - max_len));
            }
        } else {
            let max = max_len.min(*total);
            self.indent += 2;
            for v in items.iter().take(max) {
                let s = self.format_value(v, rt, false);
                output.push(s);
            }
            self.indent -= 2;
            if *total > max {
                output.push(remaining_text(*total - max));
            }
        }
        output
    }

    fn format_array_buffer(&mut self, ob: &Obj) -> String {
        let Kind::ArrayBuffer { bytes, len, detached, .. } = &ob.kind else { unreachable!() };
        // (0032) node's when it can't view it.
        if *detached {
            return "(detached)".to_string();
        }
        let n = self.o.max_array_length.min(*len);
        let mut s = String::new();
        for (i, b) in bytes.iter().take(n).enumerate() {
            if i > 0 {
                s.push(' ');
            }
            let _ = write!(s, "{:02x}", b);
        }
        if *len > self.o.max_array_length {
            let remaining = len - self.o.max_array_length;
            let _ = write!(s, " ... {} more byte{}", remaining, if remaining > 1 { "s" } else { "" });
        }
        format!("{}: <{}>", self.stylize("[Uint8Contents]", "special"), s)
    }

    fn format_promise(&mut self, ob: &Obj, rt: usize) -> Vec<String> {
        let Kind::Promise(state) = &ob.kind else { unreachable!() };
        match state {
            PromiseState::Pending => vec![self.stylize("<pending>", "special")],
            PromiseState::Fulfilled(v) | PromiseState::Rejected(v) => {
                self.indent += 2;
                let s = self.format_value(v, rt, false);
                self.indent -= 2;
                if matches!(state, PromiseState::Rejected(_)) {
                    vec![format!("{} {}", self.stylize("<rejected>", "special"), s)]
                } else {
                    vec![s]
                }
            }
        }
    }

    fn format_extra(&mut self, ob: &Obj, key: &str, rt: usize) -> String {
        let v = match (&ob.kind, key) {
            (Kind::ArrayBuffer { len, .. }, _) => Node::Number(*len as f64),
            (Kind::DataView { byte_length, .. }, "byteLength") => Node::Number(*byte_length as f64),
            (Kind::DataView { byte_offset: Some(o), .. }, "byteOffset") => Node::Number(*o as f64),
            (Kind::DataView { byte_offset: None, .. }, "byteOffset") => {
                // (0032) node's own throw here leaves its indentation on.
                self.indent += 4;
                Node::Undefined
            }
            (Kind::DataView { buffer, .. }, _) => buffer.clone(),
            _ => Node::Undefined,
        };
        self.indent += 2;
        let s = self.format_value(&v, rt, false);
        self.indent -= 2;
        format!("[{}]: {}", key, s)
    }

    fn reduce_to_single_string(
        &mut self,
        mut output: Vec<String>,
        base: &str,
        braces: &[String; 2],
        extras: u8,
        rt: usize,
        value: Option<&Obj>,
    ) -> String {
        let base_sp = if base.is_empty() { String::new() } else { format!("{} ", base) };
        // (0032) `compact: true`: node's older layout.
        if self.o.compact_true {
            if self.is_below_break_length(&output, 0, base) {
                return format!("{}{} {} {}", braces[0], if base.is_empty() { String::new() } else { format!(" {base}") }, output.join(", "), braces[1]);
            }
            let indentation = " ".repeat(self.indent);
            let ln = if base.is_empty() && ulen(&braces[0]) == 1 { " ".to_string() } else { format!("{}\n{}  ", if base.is_empty() { String::new() } else { format!(" {base}") }, indentation) };
            return format!("{}{}{} {}", braces[0], ln, output.join(&format!(",\n{}  ", indentation)), braces[1]);
        }
        if self.o.compact >= 1 {
            let entries = output.len();
            if extras == K_ARRAY_EXTRAS && entries > 6 {
                output = self.group_array_elements(output, value);
            }
            if (self.current_depth as i64 - rt as i64) < self.o.compact as i64 && entries == output.len() {
                let start = output.len() + self.indent + ulen(&braces[0]) + ulen(base) + 10;
                if self.is_below_break_length(&output, start, base) {
                    let joined = output.join(", ");
                    if !joined.contains('\n') {
                        return format!("{}{} {} {}", base_sp, braces[0], joined, braces[1]);
                    }
                }
            }
        }
        let indentation = format!("\n{}", " ".repeat(self.indent));
        format!(
            "{}{}{}  {}{}{}",
            base_sp,
            braces[0],
            indentation,
            output.join(&format!(",{}  ", indentation)),
            indentation,
            braces[1]
        )
    }

    fn is_below_break_length(&self, output: &[String], start: usize, base: &str) -> bool {
        let bl = self.o.break_length;
        let mut total = output.len() + start;
        if total + output.len() > bl {
            return false;
        }
        for s in output {
            total += self.width(s);
            if total > bl {
                return false;
            }
        }
        base.is_empty() || !base.contains('\n')
    }

    fn group_array_elements(&self, output: Vec<String>, value: Option<&Obj>) -> Vec<String> {
        let mut total_length = 0usize;
        let mut max_length = 0usize;
        let mut output_length = output.len();
        if self.o.max_array_length < output.len() {
            // This makes sure the "... n more items" part is not taken into account.
            output_length -= 1;
        }
        let separator_space = 2;
        let mut data_len = Vec::with_capacity(output_length);
        for s in output.iter().take(output_length) {
            let len = if self.o.styles.is_some() { string_width(&strip_ansi(s)) } else { string_width(s) };
            data_len.push(len);
            total_length += len + separator_space;
            if max_length < len {
                max_length = len;
            }
        }
        let actual_max = max_length + separator_space;
        let bl = self.o.break_length as f64;
        let indent = self.indent as f64;
        if (actual_max * 3) as f64 + indent < bl
            && ((total_length as f64 / actual_max as f64) > 5.0 || max_length <= 6)
        {
            let approx_char_heights = 2.5;
            let average_bias = (actual_max as f64 - total_length as f64 / output.len() as f64).sqrt();
            let biased_max = (actual_max as f64 - 3.0 - average_bias).max(1.0);
            let columns = js_round((approx_char_heights * biased_max * output_length as f64).sqrt() / biased_max)
                .min(((bl - indent) / actual_max as f64).floor())
                .min(self.o.compact as f64 * 4.0)
                .min(15.0);
            if columns <= 1.0 || columns.is_nan() {
                return output;
            }
            let columns = columns as usize;
            let mut tmp = Vec::new();
            let mut max_line_length = Vec::with_capacity(columns);
            for i in 0..columns {
                let mut line_max = 0;
                let mut j = i;
                while j < output.len() {
                    if j < data_len.len() && data_len[j] > line_max {
                        line_max = data_len[j];
                    }
                    j += columns;
                }
                max_line_length.push(line_max + separator_space);
            }
            let mut pad_start = true;
            if let Some(v) = value {
                for i in 0..output.len() {
                    if !value_is_numeric(v, i) {
                        pad_start = false;
                        break;
                    }
                }
            }
            let mut i = 0;
            while i < output_length {
                let max = (i + columns).min(output_length);
                let mut s = String::new();
                let mut j = i;
                while j < max - 1 {
                    let padding = max_line_length[j - i] + ulen(&output[j]) - data_len[j];
                    let cell = format!("{}, ", output[j]);
                    if pad_start {
                        s += &pad(&cell, padding, true);
                    } else {
                        s += &pad(&cell, padding, false);
                    }
                    j += 1;
                }
                if pad_start {
                    let padding = (max_line_length[j - i] + ulen(&output[j])) as i64
                        - data_len[j] as i64
                        - separator_space as i64;
                    s += &pad(&output[j], padding.max(0) as usize, true);
                } else {
                    s += &output[j];
                }
                tmp.push(s);
                i += columns;
            }
            if self.o.max_array_length < output.len() {
                tmp.push(output[output_length].clone());
            }
            return tmp;
        }
        output
    }
}

/// `typeof value[i] === 'number' || 'bigint'` for the grouping of arrays.
fn value_is_numeric(v: &Obj, i: usize) -> bool {
    match &v.kind {
        Kind::Array { items, .. } => match items.binary_search_by_key(&i, |(k, _)| *k) {
            Ok(p) => matches!(items[p].1, Node::Number(_) | Node::BigInt(_)),
            Err(_) => false,
        },
        Kind::TypedArray { len, .. } => i < *len,
        _ => false,
    }
}

fn pad(s: &str, target: usize, start: bool) -> String {
    let l = ulen(s);
    if l >= target {
        return s.to_string();
    }
    let fill = " ".repeat(target - l);
    if start {
        fill + s
    } else {
        s.to_string() + &fill
    }
}

fn js_round(x: f64) -> f64 {
    (x + 0.5).floor()
}

fn remaining_text(remaining: usize) -> String {
    format!("... {} more item{}", remaining, if remaining > 1 { "s" } else { "" })
}

fn symbol_to_string(d: &Option<String>) -> String {
    format!("Symbol({})", d.as_deref().unwrap_or(""))
}

fn stack_string(ob: &Obj) -> String {
    let Kind::Error { stack, name, message, .. } = &ob.kind else { unreachable!() };
    if !stack.is_empty() {
        return stack.clone();
    }
    error_to_string(name, message)
}

fn error_to_string(name: &str, message: &str) -> String {
    if name.is_empty() {
        message.to_string()
    } else if message.is_empty() {
        name.to_string()
    } else {
        format!("{}: {}", name, message)
    }
}

fn find_u16(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return Some(from.min(hay.len()));
    }
    if hay.len() < needle.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&i| &hay[i..i + needle.len()] == needle)
}

fn improve_stack(stack: &str, ctor: Option<&str>, name: &str, tag: &str) -> String {
    let su: Vec<u16> = crate::utf16::units(stack);
    let mut len = ulen(name);
    let starts = stack.starts_with(name)
        && (su.len() == len || su[len] == b':' as u16 || su[len] == b'\n' as u16);
    if ctor.is_none() || (name.ends_with("Error") && starts) {
        let mut fallback = "Error".to_string();
        if ctor.is_none() {
            let found = null_proto_error_name(stack);
            fallback = found.unwrap_or_default();
            len = ulen(&fallback);
            if fallback.is_empty() {
                fallback = "Error".into();
            }
        }
        let p = get_prefix(ctor, tag, &fallback, "");
        let prefix = &p[..p.len() - 1];
        if name != prefix {
            let rest = crate::utf16::from_units(&su[len.min(su.len())..]);
            if prefix.contains(name) {
                if len == 0 {
                    return format!("{}: {}", prefix, stack);
                }
                return format!("{}{}", prefix, rest);
            }
            return format!("{} [{}]{}", prefix, name, rest);
        }
    }
    stack.to_string()
}

/// `/^([A-Z][a-z_ A-Z0-9[\]()-]+)(?::|\n {4}at)/` or `/^([a-z_A-Z0-9-]*Error)$/`.
fn null_proto_error_name(stack: &str) -> Option<String> {
    let b = stack.as_bytes();
    if !b.is_empty() && b[0].is_ascii_uppercase() {
        let ok = |c: u8| c.is_ascii_alphanumeric() || b"_ []()-".contains(&c);
        let mut e = 1;
        while e < b.len() && ok(b[e]) {
            e += 1;
        }
        if e >= 2 && (stack[e..].starts_with(':') || stack[e..].starts_with("\n    at")) {
            return Some(stack[..e].to_string());
        }
    }
    if stack.ends_with("Error") && stack.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-') {
        return Some(stack.to_string());
    }
    None
}

fn identical_sequence_range(a: &[String], b: &[&str]) -> (usize, usize) {
    if a.len() > 3 {
        for i in 0..a.len() - 3 {
            if let Some(pos) = b.iter().position(|x| *x == a[i]) {
                let rest = b.len() - pos;
                if rest > 3 {
                    let mut len = 1;
                    let max_len = (a.len() - i).min(rest);
                    while max_len > len && a[i + len] == b[pos + len] {
                        len += 1;
                    }
                    if len > 3 {
                        return (len, i);
                    }
                }
            }
        }
    }
    (0, 0)
}

fn duplicate_frame_ranges(frames: &[String]) -> Vec<usize> {
    let mut result = Vec::new();
    let mut positions_of: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
    for (i, f) in frames.iter().enumerate() {
        positions_of.entry(f.as_str()).or_default().push(i);
    }
    let min_dup = 3usize;
    if frames.len() - positions_of.len() <= min_dup {
        return result;
    }
    let mut i = 0usize;
    while i + min_dup < frames.len() {
        let positions = &positions_of[frames[i].as_str()];
        if positions.len() == 1 || *positions.last().unwrap() == i {
            i += 1;
            continue;
        }
        let current = positions.iter().position(|&p| p == i).unwrap() + 1;
        if current == positions.len() {
            i += 1;
            continue;
        }
        let mut range = positions[positions.len() - 1] - i;
        if range < min_dup {
            i += 1;
            continue;
        }
        let mut extra_steps: Option<Vec<usize>> = None;
        if current + 1 < positions.len() {
            let mut extra: Vec<usize> = Vec::new();
            let mut gcd_range = 0usize;
            for &p in &positions[current..] {
                let mut distance = p - i;
                while distance != 0 {
                    let remainder = gcd_range % distance;
                    if gcd_range != 0 && !extra.contains(&gcd_range) {
                        extra.push(gcd_range);
                    }
                    gcd_range = distance;
                    distance = remainder;
                }
                if gcd_range == 1 {
                    break;
                }
            }
            range = gcd_range;
            if !extra.is_empty() {
                extra.retain(|&x| x != range);
                extra_steps = Some(extra);
            }
        }
        let mut max_range = range;
        let mut max_duplicates = 0usize;
        let mut duplicate_ranges = 0usize;
        let mut next_start = i + range;
        loop {
            let mut equal = 0;
            for j in 0..range {
                if frames.get(i + j) != frames.get(next_start + j) {
                    break;
                }
                equal += 1;
            }
            if equal != range {
                match &mut extra_steps {
                    Some(steps) if !steps.is_empty() => {
                        if duplicate_ranges != 0 && max_range * max_duplicates < range * duplicate_ranges {
                            max_range = range;
                            max_duplicates = duplicate_ranges;
                        }
                        range = steps.pop().unwrap();
                        next_start = i + range;
                        duplicate_ranges = 0;
                        continue;
                    }
                    _ => break,
                }
            }
            duplicate_ranges += 1;
            next_start += range;
        }
        if max_duplicates != 0 && max_range * max_duplicates >= range * duplicate_ranges {
            range = max_range;
            duplicate_ranges = max_duplicates;
        }
        if duplicate_ranges * range >= 3 {
            result.push(i + range);
            result.push(range);
            result.push(duplicate_ranges);
            i += range * (duplicate_ranges + 1) - 1;
        }
        i += 1;
    }
    result
}

fn function_base(ob: &Obj, ctor: Option<&str>, tag: &str) -> String {
    let Kind::Function { name, class, extends, is_async, generator } = &ob.kind else { unreachable!() };
    if *class {
        let n = if name.is_empty() { "(anonymous)" } else { name.as_str() };
        let mut base = format!("class {}", n);
        if ctor != Some("Function") && ctor.is_some() {
            let _ = write!(base, " [{}]", ctor.unwrap());
        }
        if !tag.is_empty() && ctor != Some(tag) {
            let _ = write!(base, " [{}]", tag);
        }
        if ctor.is_some() {
            if let Some(s) = extends.as_deref().filter(|s| !s.is_empty()) {
                let _ = write!(base, " extends {}", s);
            }
        } else {
            base += " extends [null prototype]";
        }
        return format!("[{}]", base);
    }
    let mut ty = "Function".to_string();
    if *generator {
        ty = format!("Generator{}", ty);
    }
    if *is_async {
        ty = format!("Async{}", ty);
    }
    let mut base = format!("[{}", ty);
    if ctor.is_none() {
        base += " (null prototype)";
    }
    if name.is_empty() {
        base += " (anonymous)";
    } else {
        let _ = write!(base, ": {}", name);
    }
    base += "]";
    if ctor != Some(ty.as_str()) && ctor.is_some() {
        let _ = write!(base, " {}", ctor.unwrap());
    }
    if !tag.is_empty() && ctor != Some(tag) {
        let _ = write!(base, " [{}]", tag);
    }
    base
}

fn get_prefix(ctor: Option<&str>, tag: &str, fallback: &str, size: &str) -> String {
    let Some(c) = ctor else {
        // (0031) A module's namespace (null-prototype, tagged `Module`), as
        // node's `isModuleNamespaceObject` shows it.
        if tag == "Module" && fallback == "Object" {
            return format!("[Module{size}: null prototype] ");
        }
        if !tag.is_empty() && fallback != tag {
            return format!("[{}{}: null prototype] [{}] ", fallback, size, tag);
        }
        return format!("[{}{}: null prototype] ", fallback, size);
    };
    let mut result = format!("{}{} ", c, size);
    if !tag.is_empty() {
        let cu: Vec<u16> = crate::utf16::units(c);
        let tu: Vec<u16> = crate::utf16::units(tag);
        match find_u16(&cu, &tu, 0) {
            None => {
                let _ = write!(result, "[{}] ", tag);
            }
            Some(position) => {
                let end = position + tu.len();
                if end != cu.len() {
                    let ch = cu[end];
                    let lower = match char::from_u32(ch as u32) {
                        Some(chr) => {
                            let l: Vec<u16> = chr.to_lowercase().collect::<String>().encode_utf16().collect();
                            l.len() == 1 && l[0] == ch
                        }
                        None => true,
                    };
                    if lower {
                        let _ = write!(result, "[{}] ", tag);
                    }
                }
            }
        }
    }
    result
}

/// The name V8 gives the object's class (`internalGetConstructorName`), used
/// for null-prototype objects.
fn internal_class_name(ob: &Obj) -> &str {
    match &ob.kind {
        Kind::Plain | Kind::Arguments | Kind::Iterator { .. } => "Object",
        Kind::Array { .. } => "Array",
        Kind::Function { .. } => "Function",
        Kind::Map { .. } => "Map",
        Kind::Set { .. } => "Set",
        Kind::WeakMap(_) => "WeakMap",
        Kind::WeakSet(_) => "WeakSet",
        Kind::Error { .. } => "Error",
        Kind::Based(_) => "Object",
        Kind::Date(_) => "Date",
        Kind::RegExp(_) => "RegExp",
        Kind::Boxed(b) => match **b {
            Node::Number(_) => "Number",
            Node::String(_) => "String",
            Node::Bool(_) => "Boolean",
            Node::BigInt(_) => "BigInt",
            _ => "Symbol",
        },
        Kind::Promise(_) => "Promise",
        Kind::TypedArray { name, .. } => name,
        Kind::ArrayBuffer { shared: false, .. } => "ArrayBuffer",
        Kind::ArrayBuffer { shared: true, .. } => "SharedArrayBuffer",
        Kind::DataView { .. } => "DataView",
        Kind::Url(_) => "URL",
        Kind::UrlSearchParams(_) => "URLSearchParams",
    }
}

fn ctx_style(ob: &Obj, ctor: Option<&str>, tag: &str) -> String {
    let mut fallback = "";
    if ctor.is_none() {
        fallback = internal_class_name(ob);
        if fallback == tag {
            fallback = "Object";
        }
    }
    get_prefix(ctor, tag, fallback, "")
}

fn is_identifier(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

// ---------------------------------------------------------------------------
// Strings.

/// Length in UTF-16 code units, as JS `.length`.
fn ulen(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        crate::utf16::len(s)
    }
}

fn meta(c: u16) -> Option<&'static str> {
    const LOW: [&str; 32] = [
        "\\x00", "\\x01", "\\x02", "\\x03", "\\x04", "\\x05", "\\x06", "\\x07", "\\b", "\\t", "\\n", "\\x0B", "\\f",
        "\\r", "\\x0E", "\\x0F", "\\x10", "\\x11", "\\x12", "\\x13", "\\x14", "\\x15", "\\x16", "\\x17", "\\x18",
        "\\x19", "\\x1A", "\\x1B", "\\x1C", "\\x1D", "\\x1E", "\\x1F",
    ];
    const HIGH: [&str; 33] = [
        "\\x7F", "\\x80", "\\x81", "\\x82", "\\x83", "\\x84", "\\x85", "\\x86", "\\x87", "\\x88", "\\x89", "\\x8A",
        "\\x8B", "\\x8C", "\\x8D", "\\x8E", "\\x8F", "\\x90", "\\x91", "\\x92", "\\x93", "\\x94", "\\x95", "\\x96",
        "\\x97", "\\x98", "\\x99", "\\x9A", "\\x9B", "\\x9C", "\\x9D", "\\x9E", "\\x9F",
    ];
    match c {
        0..=31 => Some(LOW[c as usize]),
        39 => Some("\\'"),
        92 => Some("\\\\"),
        127..=159 => Some(HIGH[(c - 127) as usize]),
        _ => None,
    }
}

/// Escapes as node's `strEscape` and adds the quotes.
fn str_escape(u: &[u16]) -> String {
    let mut quote: u16 = b'\'' as u16;
    let mut escape_single = true;
    if u.contains(&39) {
        if !u.contains(&34) {
            quote = b'"' as u16;
        } else if !u.contains(&96) && !u.windows(2).any(|w| w == [36, 123]) {
            quote = b'`' as u16;
        }
        if quote != 39 {
            escape_single = false;
        }
    }
    let mut out: Vec<u16> = Vec::with_capacity(u.len() + 2);
    out.push(quote);
    escape_into(u, escape_single, &mut out);
    out.push(quote);
    crate::utf16::from_units(&out)
}

fn escape_into(u: &[u16], escape_single: bool, out: &mut Vec<u16>) {
    let mut i = 0;
    while i < u.len() {
        let c = u[i];
        if c == 39 && !escape_single {
            out.push(c);
        } else if let Some(m) = meta(c) {
            out.extend(m.encode_utf16());
        } else if (0xd800..=0xdfff).contains(&c) {
            if c <= 0xdbff && i + 1 < u.len() && (0xdc00..=0xdfff).contains(&u[i + 1]) {
                out.push(c);
                out.push(u[i + 1]);
                i += 2;
                continue;
            }
            out.extend(format!("\\u{:x}", c).encode_utf16());
        } else {
            out.push(c);
        }
        i += 1;
    }
}

/// `strEscapeSequencesReplacer` with `escapeFn`, without quotes (symbol and
/// hidden keys).
fn escape_all(s: &str) -> String {
    let u: Vec<u16> = crate::utf16::units(s);
    let mut out = Vec::new();
    escape_into(&u, true, &mut out);
    crate::utf16::from_units(&out)
}

fn string_width(s: &str) -> usize {
    let mut w = 0;
    for ch in s.chars() {
        let c = ch as u32;
        if c < 127 {
            w += (c >= 32) as usize;
            continue;
        }
        w += match WIDTHS.binary_search_by(|&(a, b, _)| {
            if b < c {
                std::cmp::Ordering::Less
            } else if a > c {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        }) {
            Ok(i) => WIDTHS[i].2 as usize,
            Err(_) => 1,
        };
    }
    w
}

// ---------------------------------------------------------------------------
// Numbers and conversions.

/// (0032) node's `addNumericSeparator`: `_` between each three digits
/// from the right (after a sign).
fn add_numeric_separator(s: &str) -> String {
    let start = usize::from(s.starts_with('-'));
    let mut result = String::new();
    let mut i = s.len();
    while i >= start + 4 {
        result = format!("_{}{}", &s[i - 3..i], result);
        i -= 3;
    }
    if i == s.len() {
        s.to_string()
    } else {
        format!("{}{}", &s[..i], result)
    }
}

/// (0032) node's `addNumericSeparatorEnd`: from the left.
fn add_numeric_separator_end(s: &str) -> String {
    let mut result = String::new();
    let mut i = 0;
    while i + 3 < s.len() {
        result += &s[i..i + 3];
        result.push('_');
        i += 3;
    }
    if i == 0 {
        s.to_string()
    } else {
        format!("{}{}", result, &s[i..])
    }
}

/// (0032) A string without its ANSI escape sequences (node's `removeColors`).
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' && it.peek() == Some(&'[') {
            it.next();
            while let Some(&d) = it.peek() {
                it.next();
                if d.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// `formatNumber` without numeric separators: `-0` stays `-0`.
fn format_number(x: f64) -> String {
    if x == 0.0 && x.is_sign_negative() {
        return "-0".into();
    }
    js_number_to_string(x)
}

/// JS `Number.prototype.toString()`.
pub fn js_number_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x == 0.0 {
        return "0".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    let sign = if x < 0.0 { "-" } else { "" };
    let e = format!("{:e}", x.abs());
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    let n = exp + 1;
    let body = if k <= n && n <= 21 {
        format!("{}{}", digits, "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{}", "0".repeat((-n) as usize), digits)
    } else {
        let e = n - 1;
        let es = if e >= 0 { format!("+{}", e) } else { e.to_string() };
        if k == 1 {
            format!("{}e{}", digits, es)
        } else {
            format!("{}.{}e{}", &digits[..1], &digits[1..], es)
        }
    };
    format!("{}{}", sign, body)
}

fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}'
            | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// The length of the longest prefix of `s` that is a StrDecimalLiteral
/// (without sign), not counting `Infinity`.
fn decimal_prefix(s: &str) -> usize {
    let b = s.as_bytes();
    let mut i = 0;
    let mut digits = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
        digits += 1;
    }
    if i < b.len() && b[i] == b'.' {
        let mut j = i + 1;
        let mut frac = 0;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
            frac += 1;
        }
        if digits + frac > 0 {
            i = j;
            digits += frac;
        }
    }
    if digits == 0 {
        return 0;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        let st = j;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        if j > st {
            i = j;
        }
    }
    i
}

fn parse_decimal(s: &str) -> f64 {
    s.parse::<f64>().unwrap_or(f64::NAN)
}

/// `Number(string)`.
pub fn string_to_number(s: &str) -> f64 {
    let t = s.trim_matches(is_js_space);
    if t.is_empty() {
        return 0.0;
    }
    let lower = t.get(..2).map(|p| p.to_ascii_lowercase());
    let radix = match lower.as_deref() {
        Some("0x") => 16,
        Some("0o") => 8,
        Some("0b") => 2,
        _ => 0,
    };
    if radix != 0 {
        let d = &t[2..];
        if d.is_empty() || !d.chars().all(|c| c.is_digit(radix)) {
            return f64::NAN;
        }
        return d.chars().fold(0.0, |acc, c| acc * radix as f64 + c.to_digit(radix).unwrap() as f64);
    }
    let (sign, body) = match t.as_bytes()[0] {
        b'+' => (1.0, &t[1..]),
        b'-' => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body == "Infinity" {
        return sign * f64::INFINITY;
    }
    if decimal_prefix(body) != body.len() || body.is_empty() {
        return f64::NAN;
    }
    sign * parse_decimal(body)
}

/// `parseFloat(string)`.
pub fn parse_float(s: &str) -> f64 {
    let t = s.trim_start_matches(is_js_space);
    let (sign, body) = match t.as_bytes().first() {
        Some(b'+') => (1.0, &t[1..]),
        Some(b'-') => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body.starts_with("Infinity") {
        return sign * f64::INFINITY;
    }
    let n = decimal_prefix(body);
    if n == 0 {
        return f64::NAN;
    }
    sign * parse_decimal(&body[..n])
}

/// `parseInt(string)` (radix 10, or 16 with a `0x` prefix).
pub fn parse_int(s: &str) -> f64 {
    let t = s.trim_start_matches(is_js_space);
    let (sign, mut body) = match t.as_bytes().first() {
        Some(b'+') => (1.0, &t[1..]),
        Some(b'-') => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    let mut radix = 10;
    if body.len() >= 2 && (body.starts_with("0x") || body.starts_with("0X")) {
        radix = 16;
        body = &body[2..];
    }
    let end = body.find(|c: char| !c.is_digit(radix)).unwrap_or(body.len());
    let d = &body[..end];
    if d.is_empty() {
        return f64::NAN;
    }
    let v = if radix == 10 {
        parse_decimal(d)
    } else {
        d.chars().fold(0.0, |acc, c| acc * 16.0 + c.to_digit(16).unwrap() as f64)
    };
    sign * v
}

/// `String(value)` for values whose conversion runs no user code.
fn to_js_string(n: &Node) -> String {
    match n {
        Node::Undefined => "undefined".into(),
        Node::Null => "null".into(),
        Node::Bool(b) => b.to_string(),
        Node::Number(x) => js_number_to_string(*x),
        Node::BigInt(b) => b.clone(),
        Node::String(s) => s.clone(),
        Node::Symbol(d) => symbol_to_string(d),
        Node::Circular(_) => String::new(),
        Node::Raw(s) => s.clone(),
        Node::Object(o) | Node::Truncated(o) => match &o.kind {
            Kind::Array { items, len } => {
                let mut parts = vec![String::new(); *len.min(&100_000)];
                for (i, v) in items {
                    if *i < parts.len() {
                        parts[*i] = match v {
                            Node::Undefined | Node::Null => String::new(),
                            v => to_js_string(v),
                        };
                    }
                }
                parts.join(",")
            }
            Kind::Error { name, message, .. } => error_to_string(name, message),
            Kind::Based(t) => t.clone(),
            Kind::RegExp(s) => s.clone(),
            Kind::Boxed(b) => to_js_string(b),
            Kind::Url(u) => u.href.clone(),
            Kind::Date(None) => "Invalid Date".into(),
            Kind::Function { name, class, .. } => {
                if *class {
                    format!("class {} {{ }}", name)
                } else {
                    format!("function {}() {{ [native code] }}", name)
                }
            }
            _ => format!("[object {}]", o.tag.as_deref().unwrap_or("Object")),
        },
    }
}

/// `Number(value)` for values whose conversion runs no user code.
fn to_js_number(n: &Node) -> f64 {
    match n {
        Node::Undefined => f64::NAN,
        Node::Null => 0.0,
        Node::Bool(b) => *b as u8 as f64,
        Node::Number(x) => *x,
        Node::BigInt(b) => b.parse().unwrap_or(f64::NAN),
        Node::String(s) => string_to_number(s),
        Node::Symbol(_) | Node::Circular(_) | Node::Raw(_) => f64::NAN,
        Node::Object(o) | Node::Truncated(o) => match &o.kind {
            Kind::Boxed(b) => to_js_number(b),
            Kind::Date(Some(iso)) => iso_to_ms(iso).unwrap_or(f64::NAN),
            Kind::Date(None) => f64::NAN,
            _ => string_to_number(&to_js_string(n)),
        },
    }
}

/// Milliseconds since the epoch of a `toISOString()` result.
fn iso_to_ms(iso: &str) -> Option<f64> {
    // [+-YY]YYYY-MM-DDTHH:MM:SS.sssZ
    let (sign, rest) = match iso.as_bytes().first()? {
        b'+' => (1i64, &iso[1..]),
        b'-' => (-1i64, &iso[1..]),
        _ => (1i64, iso),
    };
    let (date, time) = rest.split_once('T')?;
    let mut dp = date.split('-');
    let y: i64 = sign * dp.next()?.parse::<i64>().ok()?;
    let m: i64 = dp.next()?.parse().ok()?;
    let d: i64 = dp.next()?.parse().ok()?;
    let time = time.strip_suffix('Z')?;
    let (hms, ms) = time.split_once('.')?;
    let mut tp = hms.split(':');
    let hh: i64 = tp.next()?.parse().ok()?;
    let mi: i64 = tp.next()?.parse().ok()?;
    let ss: i64 = tp.next()?.parse().ok()?;
    let ms: i64 = ms.parse().ok()?;
    // days from civil (Howard Hinnant)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some((((days * 24 + hh) * 60 + mi) * 60 + ss) as f64 * 1000.0 + ms as f64)
}

/// `JSON.stringify(value)` of the tree (`None` for `undefined`); a circular
/// structure gives `[Circular]`, as `%j` does.
fn json_stringify(n: &Node) -> Option<String> {
    struct Circ;
    fn quote(s: &str, out: &mut String) {
        out.push('"');
        let u: Vec<u16> = crate::utf16::units(s);
        let mut i = 0;
        while i < u.len() {
            let c = u[i];
            match c {
                0x22 => out.push_str("\\\""),
                0x5c => out.push_str("\\\\"),
                0x08 => out.push_str("\\b"),
                0x0c => out.push_str("\\f"),
                0x0a => out.push_str("\\n"),
                0x0d => out.push_str("\\r"),
                0x09 => out.push_str("\\t"),
                0..=0x1f => {
                    let _ = write!(out, "\\u{:04x}", c);
                }
                0xd800..=0xdbff if i + 1 < u.len() && (0xdc00..=0xdfff).contains(&u[i + 1]) => {
                    out.push_str(&crate::utf16::from_units(&u[i..i + 2]));
                    i += 1;
                }
                0xd800..=0xdfff => {
                    let _ = write!(out, "\\u{:04x}", c);
                }
                _ => out.push_str(&crate::utf16::from_units(&u[i..i + 1])),
            }
            i += 1;
        }
        out.push('"');
    }
    fn go(n: &Node, stack: &mut Vec<usize>, out: &mut String) -> Result<bool, Circ> {
        match n {
            Node::Undefined | Node::Symbol(_) => return Ok(false),
            Node::Null => out.push_str("null"),
            Node::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Node::Number(x) => {
                if x.is_finite() {
                    out.push_str(&js_number_to_string(*x))
                } else {
                    out.push_str("null")
                }
            }
            Node::BigInt(_) => return Ok(false),
            Node::String(s) => quote(s, out),
            Node::Circular(_) => return Err(Circ),
            Node::Raw(_) => return Ok(false),
            Node::Object(o) | Node::Truncated(o) => {
                if stack.contains(&o.id) {
                    return Err(Circ);
                }
                match &o.kind {
                    Kind::Function { .. } => return Ok(false),
                    Kind::Date(d) => {
                        match d {
                            Some(s) => quote(s, out),
                            None => out.push_str("null"),
                        }
                        return Ok(true);
                    }
                    Kind::Boxed(b) => return go(b, stack, out),
                    Kind::Url(u) => {
                        quote(&u.href, out);
                        return Ok(true);
                    }
                    _ => {}
                }
                stack.push(o.id);
                if let Kind::Array { items, len } = &o.kind {
                    out.push('[');
                    let mut it = items.iter().peekable();
                    for i in 0..*len {
                        if i > 0 {
                            out.push(',');
                        }
                        let mut wrote = false;
                        if let Some((k, v)) = it.peek() {
                            if *k == i {
                                wrote = go(v, stack, out)?;
                                it.next();
                            }
                        }
                        if !wrote {
                            out.push_str("null");
                        }
                    }
                    out.push(']');
                } else {
                    out.push('{');
                    let mut first = true;
                    for p in &o.props {
                        let (Key::Str(k), PropValue::Value(v)) = (&p.key, &p.value) else { continue };
                        let mark = out.len();
                        if !first {
                            out.push(',');
                        }
                        quote(k, out);
                        out.push(':');
                        if go(v, stack, out)? {
                            first = false;
                        } else {
                            out.truncate(mark);
                        }
                    }
                    out.push('}');
                }
                stack.pop();
            }
        }
        Ok(true)
    }
    let mut out = String::new();
    match go(n, &mut Vec::new(), &mut out) {
        Ok(true) => Some(out),
        Ok(false) => None,
        Err(Circ) => Some("[Circular]".into()),
    }
}

/// `(first, last, width)` for the code points whose column width is not 1, as node 22 (ICU) computes it.
static WIDTHS: &[(u32, u32, u8)] = &[
    (0x0, 0x1f, 0), (0x7f, 0x9f, 0), (0x300, 0x36f, 0), (0x483, 0x489, 0),
    (0x591, 0x5bd, 0), (0x5bf, 0x5bf, 0), (0x5c1, 0x5c2, 0), (0x5c4, 0x5c5, 0),
    (0x5c7, 0x5c7, 0), (0x600, 0x605, 0), (0x610, 0x61a, 0), (0x61c, 0x61c, 0),
    (0x64b, 0x65f, 0), (0x670, 0x670, 0), (0x6d6, 0x6dd, 0), (0x6df, 0x6e4, 0),
    (0x6e7, 0x6e8, 0), (0x6ea, 0x6ed, 0), (0x70f, 0x70f, 0), (0x711, 0x711, 0),
    (0x730, 0x74a, 0), (0x7a6, 0x7b0, 0), (0x7eb, 0x7f3, 0), (0x7fd, 0x7fd, 0),
    (0x816, 0x819, 0), (0x81b, 0x823, 0), (0x825, 0x827, 0), (0x829, 0x82d, 0),
    (0x859, 0x85b, 0), (0x890, 0x891, 0), (0x897, 0x89f, 0), (0x8ca, 0x902, 0),
    (0x93a, 0x93a, 0), (0x93c, 0x93c, 0), (0x941, 0x948, 0), (0x94d, 0x94d, 0),
    (0x951, 0x957, 0), (0x962, 0x963, 0), (0x981, 0x981, 0), (0x9bc, 0x9bc, 0),
    (0x9c1, 0x9c4, 0), (0x9cd, 0x9cd, 0), (0x9e2, 0x9e3, 0), (0x9fe, 0x9fe, 0),
    (0xa01, 0xa02, 0), (0xa3c, 0xa3c, 0), (0xa41, 0xa42, 0), (0xa47, 0xa48, 0),
    (0xa4b, 0xa4d, 0), (0xa51, 0xa51, 0), (0xa70, 0xa71, 0), (0xa75, 0xa75, 0),
    (0xa81, 0xa82, 0), (0xabc, 0xabc, 0), (0xac1, 0xac5, 0), (0xac7, 0xac8, 0),
    (0xacd, 0xacd, 0), (0xae2, 0xae3, 0), (0xafa, 0xaff, 0), (0xb01, 0xb01, 0),
    (0xb3c, 0xb3c, 0), (0xb3f, 0xb3f, 0), (0xb41, 0xb44, 0), (0xb4d, 0xb4d, 0),
    (0xb55, 0xb56, 0), (0xb62, 0xb63, 0), (0xb82, 0xb82, 0), (0xbc0, 0xbc0, 0),
    (0xbcd, 0xbcd, 0), (0xc00, 0xc00, 0), (0xc04, 0xc04, 0), (0xc3c, 0xc3c, 0),
    (0xc3e, 0xc40, 0), (0xc46, 0xc48, 0), (0xc4a, 0xc4d, 0), (0xc55, 0xc56, 0),
    (0xc62, 0xc63, 0), (0xc81, 0xc81, 0), (0xcbc, 0xcbc, 0), (0xcbf, 0xcbf, 0),
    (0xcc6, 0xcc6, 0), (0xccc, 0xccd, 0), (0xce2, 0xce3, 0), (0xd00, 0xd01, 0),
    (0xd3b, 0xd3c, 0), (0xd41, 0xd44, 0), (0xd4d, 0xd4d, 0), (0xd62, 0xd63, 0),
    (0xd81, 0xd81, 0), (0xdca, 0xdca, 0), (0xdd2, 0xdd4, 0), (0xdd6, 0xdd6, 0),
    (0xe31, 0xe31, 0), (0xe34, 0xe3a, 0), (0xe47, 0xe4e, 0), (0xeb1, 0xeb1, 0),
    (0xeb4, 0xebc, 0), (0xec8, 0xece, 0), (0xf18, 0xf19, 0), (0xf35, 0xf35, 0),
    (0xf37, 0xf37, 0), (0xf39, 0xf39, 0), (0xf71, 0xf7e, 0), (0xf80, 0xf84, 0),
    (0xf86, 0xf87, 0), (0xf8d, 0xf97, 0), (0xf99, 0xfbc, 0), (0xfc6, 0xfc6, 0),
    (0x102d, 0x1030, 0), (0x1032, 0x1037, 0), (0x1039, 0x103a, 0), (0x103d, 0x103e, 0),
    (0x1058, 0x1059, 0), (0x105e, 0x1060, 0), (0x1071, 0x1074, 0), (0x1082, 0x1082, 0),
    (0x1085, 0x1086, 0), (0x108d, 0x108d, 0), (0x109d, 0x109d, 0), (0x1100, 0x115f, 2),
    (0x135d, 0x135f, 0), (0x1712, 0x1714, 0), (0x1732, 0x1733, 0), (0x1752, 0x1753, 0),
    (0x1772, 0x1773, 0), (0x17b4, 0x17b5, 0), (0x17b7, 0x17bd, 0), (0x17c6, 0x17c6, 0),
    (0x17c9, 0x17d3, 0), (0x17dd, 0x17dd, 0), (0x180b, 0x180f, 0), (0x1885, 0x1886, 0),
    (0x18a9, 0x18a9, 0), (0x1920, 0x1922, 0), (0x1927, 0x1928, 0), (0x1932, 0x1932, 0),
    (0x1939, 0x193b, 0), (0x1a17, 0x1a18, 0), (0x1a1b, 0x1a1b, 0), (0x1a56, 0x1a56, 0),
    (0x1a58, 0x1a5e, 0), (0x1a60, 0x1a60, 0), (0x1a62, 0x1a62, 0), (0x1a65, 0x1a6c, 0),
    (0x1a73, 0x1a7c, 0), (0x1a7f, 0x1a7f, 0), (0x1ab0, 0x1add, 0), (0x1ae0, 0x1aeb, 0),
    (0x1b00, 0x1b03, 0), (0x1b34, 0x1b34, 0), (0x1b36, 0x1b3a, 0), (0x1b3c, 0x1b3c, 0),
    (0x1b42, 0x1b42, 0), (0x1b6b, 0x1b73, 0), (0x1b80, 0x1b81, 0), (0x1ba2, 0x1ba5, 0),
    (0x1ba8, 0x1ba9, 0), (0x1bab, 0x1bad, 0), (0x1be6, 0x1be6, 0), (0x1be8, 0x1be9, 0),
    (0x1bed, 0x1bed, 0), (0x1bef, 0x1bf1, 0), (0x1c2c, 0x1c33, 0), (0x1c36, 0x1c37, 0),
    (0x1cd0, 0x1cd2, 0), (0x1cd4, 0x1ce0, 0), (0x1ce2, 0x1ce8, 0), (0x1ced, 0x1ced, 0),
    (0x1cf4, 0x1cf4, 0), (0x1cf8, 0x1cf9, 0), (0x1dc0, 0x1dff, 0), (0x200b, 0x200f, 0),
    (0x202a, 0x202e, 0), (0x2060, 0x2064, 0), (0x2066, 0x206f, 0), (0x20d0, 0x20f0, 0),
    (0x231a, 0x231b, 2), (0x2329, 0x232a, 2), (0x23e9, 0x23ec, 2), (0x23f0, 0x23f0, 2),
    (0x23f3, 0x23f3, 2), (0x25fd, 0x25fe, 2), (0x2614, 0x2615, 2), (0x2630, 0x2637, 2),
    (0x2648, 0x2653, 2), (0x267f, 0x267f, 2), (0x268a, 0x268f, 2), (0x2693, 0x2693, 2),
    (0x26a1, 0x26a1, 2), (0x26aa, 0x26ab, 2), (0x26bd, 0x26be, 2), (0x26c4, 0x26c5, 2),
    (0x26ce, 0x26ce, 2), (0x26d4, 0x26d4, 2), (0x26ea, 0x26ea, 2), (0x26f2, 0x26f3, 2),
    (0x26f5, 0x26f5, 2), (0x26fa, 0x26fa, 2), (0x26fd, 0x26fd, 2), (0x2705, 0x2705, 2),
    (0x270a, 0x270b, 2), (0x2728, 0x2728, 2), (0x274c, 0x274c, 2), (0x274e, 0x274e, 2),
    (0x2753, 0x2755, 2), (0x2757, 0x2757, 2), (0x2795, 0x2797, 2), (0x27b0, 0x27b0, 2),
    (0x27bf, 0x27bf, 2), (0x2b1b, 0x2b1c, 2), (0x2b50, 0x2b50, 2), (0x2b55, 0x2b55, 2),
    (0x2cef, 0x2cf1, 0), (0x2d7f, 0x2d7f, 0), (0x2de0, 0x2dff, 0), (0x2e80, 0x2e99, 2),
    (0x2e9b, 0x2ef3, 2), (0x2f00, 0x2fd5, 2), (0x2ff0, 0x303e, 2), (0x3041, 0x3096, 2),
    (0x3099, 0x30ff, 2), (0x3105, 0x312f, 2), (0x3131, 0x318e, 2), (0x3190, 0x31e5, 2),
    (0x31ef, 0x321e, 2), (0x3220, 0x3247, 2), (0x3250, 0xa48c, 2), (0xa490, 0xa4c6, 2),
    (0xa66f, 0xa672, 0), (0xa674, 0xa67d, 0), (0xa69e, 0xa69f, 0), (0xa6f0, 0xa6f1, 0),
    (0xa802, 0xa802, 0), (0xa806, 0xa806, 0), (0xa80b, 0xa80b, 0), (0xa825, 0xa826, 0),
    (0xa82c, 0xa82c, 0), (0xa8c4, 0xa8c5, 0), (0xa8e0, 0xa8f1, 0), (0xa8ff, 0xa8ff, 0),
    (0xa926, 0xa92d, 0), (0xa947, 0xa951, 0), (0xa960, 0xa97c, 2), (0xa980, 0xa982, 0),
    (0xa9b3, 0xa9b3, 0), (0xa9b6, 0xa9b9, 0), (0xa9bc, 0xa9bd, 0), (0xa9e5, 0xa9e5, 0),
    (0xaa29, 0xaa2e, 0), (0xaa31, 0xaa32, 0), (0xaa35, 0xaa36, 0), (0xaa43, 0xaa43, 0),
    (0xaa4c, 0xaa4c, 0), (0xaa7c, 0xaa7c, 0), (0xaab0, 0xaab0, 0), (0xaab2, 0xaab4, 0),
    (0xaab7, 0xaab8, 0), (0xaabe, 0xaabf, 0), (0xaac1, 0xaac1, 0), (0xaaec, 0xaaed, 0),
    (0xaaf6, 0xaaf6, 0), (0xabe5, 0xabe5, 0), (0xabe8, 0xabe8, 0), (0xabed, 0xabed, 0),
    (0xac00, 0xd7a3, 2), (0xf900, 0xfaff, 2), (0xfb1e, 0xfb1e, 0), (0xfe00, 0xfe0f, 0),
    (0xfe10, 0xfe19, 2), (0xfe20, 0xfe2f, 0), (0xfe30, 0xfe52, 2), (0xfe54, 0xfe66, 2),
    (0xfe68, 0xfe6b, 2), (0xfeff, 0xfeff, 0), (0xff01, 0xff60, 2), (0xffe0, 0xffe6, 2),
    (0xfff9, 0xfffb, 0), (0x101fd, 0x101fd, 0), (0x102e0, 0x102e0, 0), (0x10376, 0x1037a, 0),
    (0x10a01, 0x10a03, 0), (0x10a05, 0x10a06, 0), (0x10a0c, 0x10a0f, 0), (0x10a38, 0x10a3a, 0),
    (0x10a3f, 0x10a3f, 0), (0x10ae5, 0x10ae6, 0), (0x10d24, 0x10d27, 0), (0x10d69, 0x10d6d, 0),
    (0x10eab, 0x10eac, 0), (0x10efa, 0x10eff, 0), (0x10f46, 0x10f50, 0), (0x10f82, 0x10f85, 0),
    (0x11001, 0x11001, 0), (0x11038, 0x11046, 0), (0x11070, 0x11070, 0), (0x11073, 0x11074, 0),
    (0x1107f, 0x11081, 0), (0x110b3, 0x110b6, 0), (0x110b9, 0x110ba, 0), (0x110bd, 0x110bd, 0),
    (0x110c2, 0x110c2, 0), (0x110cd, 0x110cd, 0), (0x11100, 0x11102, 0), (0x11127, 0x1112b, 0),
    (0x1112d, 0x11134, 0), (0x11173, 0x11173, 0), (0x11180, 0x11181, 0), (0x111b6, 0x111be, 0),
    (0x111c9, 0x111cc, 0), (0x111cf, 0x111cf, 0), (0x1122f, 0x11231, 0), (0x11234, 0x11234, 0),
    (0x11236, 0x11237, 0), (0x1123e, 0x1123e, 0), (0x11241, 0x11241, 0), (0x112df, 0x112df, 0),
    (0x112e3, 0x112ea, 0), (0x11300, 0x11301, 0), (0x1133b, 0x1133c, 0), (0x11340, 0x11340, 0),
    (0x11366, 0x1136c, 0), (0x11370, 0x11374, 0), (0x113bb, 0x113c0, 0), (0x113ce, 0x113ce, 0),
    (0x113d0, 0x113d0, 0), (0x113d2, 0x113d2, 0), (0x113e1, 0x113e2, 0), (0x11438, 0x1143f, 0),
    (0x11442, 0x11444, 0), (0x11446, 0x11446, 0), (0x1145e, 0x1145e, 0), (0x114b3, 0x114b8, 0),
    (0x114ba, 0x114ba, 0), (0x114bf, 0x114c0, 0), (0x114c2, 0x114c3, 0), (0x115b2, 0x115b5, 0),
    (0x115bc, 0x115bd, 0), (0x115bf, 0x115c0, 0), (0x115dc, 0x115dd, 0), (0x11633, 0x1163a, 0),
    (0x1163d, 0x1163d, 0), (0x1163f, 0x11640, 0), (0x116ab, 0x116ab, 0), (0x116ad, 0x116ad, 0),
    (0x116b0, 0x116b5, 0), (0x116b7, 0x116b7, 0), (0x1171d, 0x1171d, 0), (0x1171f, 0x1171f, 0),
    (0x11722, 0x11725, 0), (0x11727, 0x1172b, 0), (0x1182f, 0x11837, 0), (0x11839, 0x1183a, 0),
    (0x1193b, 0x1193c, 0), (0x1193e, 0x1193e, 0), (0x11943, 0x11943, 0), (0x119d4, 0x119d7, 0),
    (0x119da, 0x119db, 0), (0x119e0, 0x119e0, 0), (0x11a01, 0x11a0a, 0), (0x11a33, 0x11a38, 0),
    (0x11a3b, 0x11a3e, 0), (0x11a47, 0x11a47, 0), (0x11a51, 0x11a56, 0), (0x11a59, 0x11a5b, 0),
    (0x11a8a, 0x11a96, 0), (0x11a98, 0x11a99, 0), (0x11b60, 0x11b60, 0), (0x11b62, 0x11b64, 0),
    (0x11b66, 0x11b66, 0), (0x11c30, 0x11c36, 0), (0x11c38, 0x11c3d, 0), (0x11c3f, 0x11c3f, 0),
    (0x11c92, 0x11ca7, 0), (0x11caa, 0x11cb0, 0), (0x11cb2, 0x11cb3, 0), (0x11cb5, 0x11cb6, 0),
    (0x11d31, 0x11d36, 0), (0x11d3a, 0x11d3a, 0), (0x11d3c, 0x11d3d, 0), (0x11d3f, 0x11d45, 0),
    (0x11d47, 0x11d47, 0), (0x11d90, 0x11d91, 0), (0x11d95, 0x11d95, 0), (0x11d97, 0x11d97, 0),
    (0x11ef3, 0x11ef4, 0), (0x11f00, 0x11f01, 0), (0x11f36, 0x11f3a, 0), (0x11f40, 0x11f40, 0),
    (0x11f42, 0x11f42, 0), (0x11f5a, 0x11f5a, 0), (0x13430, 0x13440, 0), (0x13447, 0x13455, 0),
    (0x1611e, 0x16129, 0), (0x1612d, 0x1612f, 0), (0x16af0, 0x16af4, 0), (0x16b30, 0x16b36, 0),
    (0x16f4f, 0x16f4f, 0), (0x16f8f, 0x16f92, 0), (0x16fe0, 0x16fe4, 2), (0x16ff0, 0x16ff6, 2),
    (0x17000, 0x18cd5, 2), (0x18cff, 0x18d1e, 2), (0x18d80, 0x18df2, 2), (0x1aff0, 0x1aff3, 2),
    (0x1aff5, 0x1affb, 2), (0x1affd, 0x1affe, 2), (0x1b000, 0x1b122, 2), (0x1b132, 0x1b132, 2),
    (0x1b150, 0x1b152, 2), (0x1b155, 0x1b155, 2), (0x1b164, 0x1b167, 2), (0x1b170, 0x1b2fb, 2),
    (0x1bc9d, 0x1bc9e, 0), (0x1bca0, 0x1bca3, 0), (0x1cf00, 0x1cf2d, 0), (0x1cf30, 0x1cf46, 0),
    (0x1d15e, 0x1d15f, 2), (0x1d160, 0x1d164, 3), (0x1d167, 0x1d169, 0), (0x1d173, 0x1d182, 0),
    (0x1d185, 0x1d18b, 0), (0x1d1aa, 0x1d1ad, 0), (0x1d1bb, 0x1d1bc, 2), (0x1d1bd, 0x1d1c0, 3),
    (0x1d242, 0x1d244, 0), (0x1d300, 0x1d356, 2), (0x1d360, 0x1d376, 2), (0x1da00, 0x1da36, 0),
    (0x1da3b, 0x1da6c, 0), (0x1da75, 0x1da75, 0), (0x1da84, 0x1da84, 0), (0x1da9b, 0x1da9f, 0),
    (0x1daa1, 0x1daaf, 0), (0x1e000, 0x1e006, 0), (0x1e008, 0x1e018, 0), (0x1e01b, 0x1e021, 0),
    (0x1e023, 0x1e024, 0), (0x1e026, 0x1e02a, 0), (0x1e08f, 0x1e08f, 0), (0x1e130, 0x1e136, 0),
    (0x1e2ae, 0x1e2ae, 0), (0x1e2ec, 0x1e2ef, 0), (0x1e4ec, 0x1e4ef, 0), (0x1e5ee, 0x1e5ef, 0),
    (0x1e6e3, 0x1e6e3, 0), (0x1e6e6, 0x1e6e6, 0), (0x1e6ee, 0x1e6ef, 0), (0x1e6f5, 0x1e6f5, 0),
    (0x1e8d0, 0x1e8d6, 0), (0x1e944, 0x1e94a, 0), (0x1f004, 0x1f004, 2), (0x1f0cf, 0x1f0cf, 2),
    (0x1f18e, 0x1f18e, 2), (0x1f191, 0x1f19a, 2), (0x1f1e6, 0x1f202, 2), (0x1f210, 0x1f23b, 2),
    (0x1f240, 0x1f248, 2), (0x1f250, 0x1f251, 2), (0x1f260, 0x1f265, 2), (0x1f300, 0x1f320, 2),
    (0x1f32d, 0x1f335, 2), (0x1f337, 0x1f37c, 2), (0x1f37e, 0x1f393, 2), (0x1f3a0, 0x1f3ca, 2),
    (0x1f3cf, 0x1f3d3, 2), (0x1f3e0, 0x1f3f0, 2), (0x1f3f4, 0x1f3f4, 2), (0x1f3f8, 0x1f43e, 2),
    (0x1f440, 0x1f440, 2), (0x1f442, 0x1f4fc, 2), (0x1f4ff, 0x1f53d, 2), (0x1f54b, 0x1f54e, 2),
    (0x1f550, 0x1f567, 2), (0x1f57a, 0x1f57a, 2), (0x1f595, 0x1f596, 2), (0x1f5a4, 0x1f5a4, 2),
    (0x1f5fb, 0x1f64f, 2), (0x1f680, 0x1f6c5, 2), (0x1f6cc, 0x1f6cc, 2), (0x1f6d0, 0x1f6d2, 2),
    (0x1f6d5, 0x1f6d8, 2), (0x1f6dc, 0x1f6df, 2), (0x1f6eb, 0x1f6ec, 2), (0x1f6f4, 0x1f6fc, 2),
    (0x1f7e0, 0x1f7eb, 2), (0x1f7f0, 0x1f7f0, 2), (0x1f90c, 0x1f93a, 2), (0x1f93c, 0x1f945, 2),
    (0x1f947, 0x1f9ff, 2), (0x1fa70, 0x1fa7c, 2), (0x1fa80, 0x1fa8a, 2), (0x1fa8e, 0x1fac6, 2),
    (0x1fac8, 0x1fac8, 2), (0x1facd, 0x1fadc, 2), (0x1fadf, 0x1faea, 2), (0x1faef, 0x1faf8, 2),
    (0x20000, 0x2fffd, 2), (0x30000, 0x3fffd, 2), (0xe0001, 0xe0001, 0), (0xe0020, 0xe007f, 0),
    (0xe0100, 0xe01ef, 0),
];
