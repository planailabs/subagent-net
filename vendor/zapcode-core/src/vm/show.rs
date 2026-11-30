//! (0025) Values as node's `util.inspect` shows them: the VM's values made
//! into `crate::inspect`'s tree (getters are not run, as node does not run
//! them), for `console.log` and `__format`.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::builtins::{promise_state, PromiseState};
use super::tasks::Pending;
use super::{lookup, Found, Vm};
use crate::inspect::{self, Key, Kind, Node, Obj, Prop, PropValue};
use crate::parser::ir::ParamPattern;
use crate::value::{self, ObjectKind, ObjectRef, Proto, Value};

struct Build {
    depth: usize,
    max: usize,
    ids: HashMap<usize, usize>,
    path: Vec<usize>,
    /// (0026) `showHidden` (`%o`): keys that are not enumerable too.
    hidden: bool,
    /// (0029) `customInspect`: an object's `[nodejs.util.inspect.custom]`
    /// is called (as node calls it, before its depth or a cycle is looked
    /// at). The calls are the loop's: each build takes what the calls made
    /// so far gave, in the order the walk meets them, and stops at the
    /// first not made yet (`need`), which an inspect task makes before it
    /// builds again.
    custom: bool,
    /// (0029) Whether calls may be made at all (not by the sync fallback).
    calls: bool,
    results: Vec<Value>,
    next: usize,
    need: Option<Pending>,
    /// (0029) The options it was asked for (what a custom function gets).
    opts: inspect::Options,
    user: Value,
    /// (0029) Objects built so far: past `MAX_NODES` (a shared graph shown
    /// without a depth cut) the rest are cut, as at the depth.
    count: usize,
    /// (0036) `showHidden`: the built-ins' own members found so far (by
    /// `member_key`; `None`: no built-in's), and those the walk met that
    /// aren't yet (which a build with `&mut` finds before it builds again).
    members: Rc<HashMap<String, Option<Vec<Member>>>>,
    missing: Vec<(String, Value)>,
    /// (0036) A negative `depth` (node's `-1`, what a custom inspection
    /// gives on at its last level): even the value itself is past it.
    below: bool,
}

/// (0036) A built-in's own member, as `showHidden` shows it: its key (a
/// string or a symbol), whether it is enumerable, and its value or which
/// of an accessor's functions it has.
#[derive(Clone)]
pub(crate) struct Member {
    key: Value,
    enumerable: bool,
    value: Value,
    get: bool,
    set: bool,
}

/// What a value is, as a cycle of them is found. (0036) A built-in is the
/// one of its name, however it was reached
/// (`Array.prototype.constructor.prototype`).
fn ident(v: &Value) -> usize {
    let named = |n: &str| {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        n.hash(&mut h);
        (h.finish() as usize) | 1
    };
    match v {
        Value::Array(a) => a.addr(),
        Value::Object(o) => match o.builtin_identity() {
            Some(n) => named(&n),
            None => o.addr(),
        },
        Value::Function(f) => f.addr(),
        Value::Map(m) => m.addr(),
        Value::Generator(g) => g.id as usize ^ 0x5a5a_0000_0000,
        Value::BuiltinMethod { object_name, method_name } => named(&format!("{object_name}\u{0}{method_name}")),
        _ => 0,
    }
}

/// (0036) A URL's `URLContext` as node's `showHidden` shows it: ada's
/// offsets into its `href` (`u32::MAX` for none), its scheme's type, the
/// context's getters.
fn url_context(u: &inspect::UrlParts) -> Node {
    let units = |s: &str| crate::utf16::len(s);
    let none = u32::MAX as f64;
    let href = &u.href;
    let protocol_end = units(&u.protocol);
    let rest = crate::utf16::slice(href, protocol_end, units(href));
    let (username_end, host_start, host_end, pathname_start) = if rest.starts_with("//") {
        let after = protocol_end + 2;
        let (username_end, host_start) = if !u.username.is_empty() || !u.password.is_empty() {
            let ue = after + units(&u.username);
            (ue, ue + if u.password.is_empty() { 0 } else { 1 + units(&u.password) })
        } else {
            (after, after)
        };
        let host_begin = if host_start > after || !u.username.is_empty() || !u.password.is_empty() { host_start + 1 } else { host_start };
        let host_end = host_begin + units(&u.hostname);
        let pathname_start = host_end + if u.port.is_empty() { 0 } else { 1 + units(&u.port) };
        (username_end, host_start, host_end, pathname_start)
    } else {
        (protocol_end, protocol_end, protocol_end, protocol_end)
    };
    let tail = crate::utf16::slice(href, pathname_start, units(href));
    let at = |c: char| tail.find(c).map(|i| (pathname_start + units(&tail[..i])) as f64);
    let hash_start = at('#');
    let search_start = at('?').filter(|q| hash_start.is_none_or(|h| *q < h));
    let scheme = match u.protocol.as_str() {
        "http:" => 0,
        "https:" => 2,
        "ws:" => 3,
        "ftp:" => 4,
        "wss:" => 5,
        "file:" => 6,
        _ => 1,
    };
    let num = |k: &str, x: f64| Prop { key: Key::Str(k.into()), value: PropValue::Value(Node::Number(x)) };
    let props = vec![
        Prop { key: Key::Str("href".into()), value: PropValue::Value(Node::String(href.clone())) },
        num("protocol_end", protocol_end as f64),
        num("username_end", username_end as f64),
        num("host_start", host_start as f64),
        num("host_end", host_end as f64),
        num("pathname_start", pathname_start as f64),
        num("search_start", search_start.unwrap_or(none)),
        num("hash_start", hash_start.unwrap_or(none)),
        num("port", u.port.parse::<f64>().unwrap_or(none)),
        num("scheme_type", scheme as f64),
        Prop { key: Key::Hidden("hasPort".into()), value: PropValue::Getter },
        Prop { key: Key::Hidden("hasSearch".into()), value: PropValue::Getter },
        Prop { key: Key::Hidden("hasHash".into()), value: PropValue::Getter },
    ];
    Node::Object(Box::new(Obj { id: usize::MAX - 2, ctor: Some("URLContext".to_string()), tag: None, kind: Kind::Plain, props }))
}

/// (0036) node's `wellKnownPrototypes` (`getConstructorName` stops at them).
const WELL_KNOWN: [&str; 20] = [
    "Array", "ArrayBuffer", "Function", "Map", "Set", "Object", "TypedArray", "RegExp", "Date", "DataView", "Error", "AggregateError", "RangeError", "TypeError", "Boolean", "Number", "String", "Promise", "WeakMap", "WeakSet",
];

/// (0036) node's `builtInObjects`: the global object's names of
/// constructors (`/^[A-Z][a-zA-Z0-9]+$/`) when `util.inspect` is loaded,
/// V8's own (none of node's: `EventTarget`, `Blob`, …).
fn builtin_object(name: &str) -> bool {
    // (Not `SharedArrayBuffer`, which node's bootstrap adds later.)
    const V8: [&str; 48] = [
        "Object", "Function", "Array", "Number", "Infinity", "NaN", "Boolean", "String", "Symbol", "Date", "Promise", "RegExp", "Error", "AggregateError", "EvalError", "RangeError", "ReferenceError", "SyntaxError", "TypeError", "URIError", "JSON", "Math", "Intl", "ArrayBuffer", "Atomics",
        "Uint8Array", "Int8Array", "Uint16Array", "Int16Array", "Uint32Array", "Int32Array", "Float32Array", "Float64Array", "Uint8ClampedArray", "BigUint64Array", "BigInt64Array", "DataView", "Map", "BigInt", "Set", "WeakMap", "WeakSet", "Proxy", "Reflect", "FinalizationRegistry", "WeakRef", "Iterator", "WebAssembly",
    ];
    V8.contains(&name)
}

/// (0036) What a built-in's members are kept by (see `Build::members`);
/// a function's and a class's too (their own keys in V8's order).
fn member_key(v: &Value) -> Option<String> {
    match v {
        Value::Function(f) => return Some(format!("F{}", f.addr())),
        Value::Object(o) if o.builtin_identity().is_none() && (o.borrow().class().is_some() || o.borrow().bound().is_some()) => return Some(format!("o{}", o.addr())),
        _ => {}
    }
    super::reflect::builtin_subject(v)?;
    match v {
        // (By its name: a built-in's copies are one.)
        Value::Object(o) => Some(format!("o{}", o.builtin_identity().map_or_else(|| o.addr().to_string(), |n| n.to_string()))),
        Value::BuiltinMethod { object_name, method_name } => Some(format!("f{object_name}\u{0}{method_name}")),
        _ => None,
    }
}

/// (0029) See `Build::count`.
const MAX_NODES: usize = 200_000;

impl Build {
    fn id(&mut self, addr: usize) -> usize {
        let n = self.ids.len() + 1;
        *self.ids.entry(addr).or_insert(n)
    }
}

/// The ISO text of a time value (`None` if it is no valid one).
pub(crate) fn iso(t: f64) -> Option<String> {
    if !t.is_finite() || t.abs() > 8.64e15 {
        return None;
    }
    let ms = t as i64;
    let days = ms.div_euclid(86_400_000);
    let rest = ms.rem_euclid(86_400_000);
    let (y, m, d) = civil(days);
    let year = if (0..=9999).contains(&y) { format!("{y:04}") } else if y < 0 { format!("-{:06}", -y) } else { format!("+{y:06}") };
    Some(format!("{year}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60, rest % 1000))
}

/// Days since 1970-01-01 as (year, month, day).
pub(crate) fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// (0029) `Symbol.for('nodejs.util.inspect.custom')`, as the VM keys it.
pub(crate) const INSPECT_CUSTOM: &str = "\u{1}for\u{1}nodejs.util.inspect.custom";

pub(crate) use crate::value::HOST_VIEW;

/// (0029) What is inspected: `console.log`'s arguments, or one value as
/// `util.inspect(value, options)` has it (`__inspect`'s depth apart).
/// (0032) What marks `__formatWith`'s first argument: the options.
pub(crate) const FORMAT_OPTS: &str = "\u{2}0\u{2}host\u{2}#formatOpts";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) enum Req {
    Format(Vec<Value>),
    Inspect { value: Value, depth: Option<Value>, opts: Value },
}

impl Req {
    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        match self {
            Req::Format(args) => out.extend(args.iter().cloned()),
            Req::Inspect { value, depth, opts } => out.extend([value.clone(), depth.clone().unwrap_or_default(), opts.clone()]),
        }
    }
}

/// A number option (`null` and `Infinity` as no limit).
fn limit(v: Option<Value>, d: usize) -> usize {
    match v {
        Some(Value::Null) => usize::MAX,
        Some(v @ (Value::Int(_) | Value::Float(_))) => {
            let n = v.to_number();
            if n.is_infinite() && n > 0.0 {
                usize::MAX
            } else if n.is_nan() {
                d
            } else {
                n.max(0.0) as usize
            }
        }
        _ => d,
    }
}

impl Build {
    fn new(depth: usize, hidden: bool, custom: bool, opts: inspect::Options, user: Value, results: Vec<Value>, next: usize) -> Self {
        Build { depth, max: opts.max_array_length, ids: HashMap::new(), path: Vec::new(), hidden, custom, calls: custom, results, next, need: None, opts: inspect::Options { depth, ..opts }, user, count: 0, members: Rc::new(HashMap::new()), missing: Vec::new(), below: false }
    }

    /// (0029) What the next custom call gave, or `None` (it is `need`).
    fn take(&mut self, call: Pending) -> Option<Value> {
        if self.need.is_some() {
            return None;
        }
        match self.results.get(self.next) {
            Some(v) => {
                self.next += 1;
                Some(v.clone())
            }
            None => {
                self.need = Some(call);
                None
            }
        }
    }
}

/// (0032) `util.inspect`'s options as the formatting has them: `compact`
/// (`true`, `false`, a number), `sorted` (`true`, a comparator: its
/// results are the caller's), `colors` (the styles the
/// prelude resolved, `__styles`), `numericSeparator`.
pub(crate) fn options_of(opts: &Value, depth: usize) -> inspect::Options {
    let get = |k: &str| match opts {
        Value::Object(o) => o.borrow().get(k).cloned(),
        _ => None,
    };
    let d = inspect::Options::default();
    let compact = match get("compact") {
        Some(Value::Bool(false)) => 0,
        Some(v @ (Value::Int(_) | Value::Float(_))) => v.to_number().max(0.0) as usize,
        _ => d.compact,
    };
    let styles = match (get("colors"), get("__styles")) {
        (Some(c), Some(Value::Object(st))) if c.is_truthy() => {
            let st = st.borrow();
            Some(std::sync::Arc::new(st.iter().filter_map(|(k, v)| match v {
                Value::Array(a) => Some((k.to_string(), a.get(0).map(|x| x.to_js_string()).unwrap_or_default(), a.get(1).map(|x| x.to_js_string()).unwrap_or_default())),
                _ => None,
            }).collect::<Vec<_>>()))
        }
        _ => None,
    };
    let sorted = get("sorted");
    inspect::Options {
        depth,
        break_length: limit(get("breakLength"), d.break_length),
        compact,
        max_array_length: limit(get("maxArrayLength"), d.max_array_length),
        max_string_length: limit(get("maxStringLength"), d.max_string_length),
        sorted: sorted.is_some_and(|v| v.is_truthy()),
        compact_true: matches!(get("compact"), Some(Value::Bool(true))),
        styles,
        numeric_separator: get("numericSeparator").is_some_and(|v| v.is_truthy()),
        comparator: None,
        show_hidden: get("showHidden").is_some_and(|v| v.is_truthy()),
        below: false,
    }
}

impl Vm {
    /// `v` as inspect's tree, cut past `depth`.
    pub(crate) fn to_node(&self, v: &Value, depth: usize) -> Node {
        let mut b = Build::new(depth, false, false, inspect::Options { max_array_length: 100, ..inspect::Options::default() }, Value::Undefined, Vec::new(), 0);
        self.node(v, 0, &mut b)
    }

    /// What `console.log(...args)` writes (without the newline), custom
    /// inspections left out where one would have to be made.
    pub(crate) fn format_args(&mut self, args: &[Value]) -> String {
        match self.render(&Req::Format(args.to_vec()), &[]) {
            Ok(t) => t,
            Err(_) => self.render_found(&Req::Format(args.to_vec()), &[], false).unwrap_or_default(),
        }
    }

    /// (0029) The text of `req`, with what the custom inspections made so
    /// far gave (`Err`: the next one to make). (0036) The built-ins'
    /// members `showHidden` shows found as the walk meets them (each round
    /// those of one more level).
    pub(crate) fn render(&mut self, req: &Req, results: &[Value]) -> std::result::Result<String, Pending> {
        self.render_found(req, results, true)
    }

    fn render_found(&mut self, req: &Req, results: &[Value], custom: bool) -> std::result::Result<String, Pending> {
        let mut members: Rc<HashMap<String, Option<Vec<Member>>>> = Rc::new(HashMap::new());
        for _ in 0..64 {
            let mut missing = Vec::new();
            let r = self.render_with(req, results, custom, &members, &mut missing);
            if missing.is_empty() {
                return r;
            }
            let mut found = Rc::try_unwrap(members).unwrap_or_else(|m| (*m).clone());
            for (k, v) in missing {
                if found.contains_key(&k) {
                    continue;
                }
                let m = self.show_members(&v);
                found.insert(k, m);
            }
            members = Rc::new(found);
        }
        self.render_with(req, results, custom, &members, &mut Vec::new())
    }

    /// (0036) `v`'s own members as `Reflect.ownKeys` and the descriptors
    /// have them, strings first (a built-in's, a function's, a class's).
    fn show_members(&mut self, v: &Value) -> Option<Vec<Member>> {
        let mut out: Vec<Member> = match self.builtin_members(v) {
            Ok(Some(own)) => own.into_iter().map(|o| Member { get: o.get.is_some(), set: o.set.is_some(), key: o.key, enumerable: o.enumerable, value: o.value }).collect(),
            Ok(None) => {
                let own = self.intrinsics(v).ok().flatten()?;
                let mut out: Vec<Member> = own.into_iter().map(|(k, x, _, _)| Member { key: Value::String(k), enumerable: false, value: x, get: false, set: false }).collect();
                let props = match v {
                    Value::Function(f) => f.props(),
                    Value::Object(o) => Some(o.clone()),
                    _ => None,
                };
                if let Some(p) = props {
                    for m in Self::data_members(&p) {
                        let dup = out.iter().any(|x| matches!((&x.key, &m.key), (Value::String(a), Value::String(z)) if a == z));
                        if !dup {
                            out.push(m);
                        }
                    }
                }
                out
            }
            Err(_) => return None,
        };
        let symbols: Vec<Member> = out.iter().filter(|m| matches!(m.key, Value::Symbol(_))).cloned().collect();
        out.retain(|m| !matches!(m.key, Value::Symbol(_)));
        out.extend(symbols);
        Some(out)
    }

    fn render_with(&self, req: &Req, results: &[Value], custom: bool, members: &Rc<HashMap<String, Option<Vec<Member>>>>, missing: &mut Vec<(String, Value)>) -> std::result::Result<String, Pending> {
        match req {
            Req::Inspect { value, depth, opts } => {
                let depth_value = depth.as_ref();
                let get = |k: &str| match opts {
                    Value::Object(o) => o.borrow().get(k).cloned(),
                    _ => None,
                };
                let depth = match depth {
                    Some(v) => limit(Some(v.clone()), 2),
                    None => limit(get("depth"), 2),
                };
                let mut o = options_of(opts, depth);
                let hidden = get("showHidden").is_some_and(|v| v.is_truthy());
                let calls = custom;
                let custom = custom && get("customInspect").is_none_or(|v| v.is_truthy());
                let mut b = Build::new(depth, hidden, custom, o.clone(), opts.clone(), results.to_vec(), 0);
                b.calls = calls;
                // (0036) A negative depth: the value itself past it (`[Object]`).
                let asked = match depth_value {
                    Some(v) => Some(v.clone()),
                    None => get("depth"),
                };
                b.below = matches!(&asked, Some(v @ (Value::Int(_) | Value::Float(_))) if v.to_number() < 0.0);
                o.below = b.below;
                b.members = members.clone();
                let n = self.node(value, 0, &mut b);
                missing.append(&mut b.missing);
                if let Some(p) = b.need {
                    return Err(p);
                }
                // (0032) A `sorted` comparator: its calls after the custom
                // inspections' (each a call of the loop; made again with
                // what they gave).
                let comparator = get("sorted").filter(|f| super::is_callable(f) && calls);
                if comparator.is_some() {
                    o.comparator = Some(std::sync::Arc::new(inspect::Comparisons::new(results.iter().skip(b.next).map(Value::to_number).collect())));
                }
                let text = inspect::inspect(&n, &o);
                if let (Some(f), Some(c)) = (comparator, o.comparator.as_ref()) {
                    let missing = c.missing.lock().map(|m| m.clone()).unwrap_or(None);
                    if let Some((a, z)) = missing {
                        return Err(Pending::new(f, Value::Undefined, vec![Value::String(Arc::from(a.as_str())), Value::String(Arc::from(z.as_str()))]));
                    }
                }
                Ok(text)
            }
            Req::Format(all) => {
                // (0032) Options first, marked so (`__formatWith`).
                let (user_opts, args) = match all.first() {
                    Some(Value::Object(m)) if m.borrow().symbol(FORMAT_OPTS).is_some() => (m.borrow().symbol(FORMAT_OPTS).cloned(), &all[1..]),
                    _ => (None, &all[..]),
                };
                let args: Vec<Value> = args.to_vec();
                let args = &args;
                // (0026) The arguments a `%o` takes (by their place), and
                // (0029) those a `%s` takes (inspected at depth 0).
                let mut with_o = Vec::new();
                let mut with_s = Vec::new();
                if let Some(Value::String(f)) = args.first() {
                    let f = f.as_bytes();
                    let (mut i, mut a) = (0, 0);
                    while i + 1 < f.len() {
                        if f[i] == b'%' {
                            match f[i + 1] {
                                b'd' | b'i' | b'f' | b'j' | b'O' | b'c' => a += 1,
                                b's' => {
                                    a += 1;
                                    with_s.push(a);
                                }
                                b'o' => {
                                    a += 1;
                                    with_o.push(a);
                                }
                                _ => {}
                            }
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                }
                let mut next = 0;
                let mut nodes = Vec::new();
                // (0032) `util.formatWithOptions`'s options (or
                // `util.inspect.defaultOptions`, `console.log`'s), from the
                // prelude's `__formatWith`.
                let o = match &user_opts {
                    Some(u) => {
                        let get = |k: &str| match u {
                            Value::Object(x) => x.borrow().get(k).cloned(),
                            _ => None,
                        };
                        options_of(u, limit(get("depth"), 2))
                    }
                    None => inspect::Options::default(),
                };
                let user = user_opts.clone().unwrap_or_default();
                for (i, a) in args.iter().enumerate() {
                    let hidden_default = matches!(&user, Value::Object(x) if x.borrow().get("showHidden").is_some_and(|v| v.is_truthy()));
                    let (depth, hidden) = if with_o.contains(&i) { (4, true) } else if with_s.contains(&i) { (0, false) } else { (o.depth, hidden_default) };
                    let mut b = Build::new(depth, hidden, custom, o.clone(), user.clone(), results.to_vec(), next);
                    b.members = members.clone();
                    nodes.push(self.node(a, 0, &mut b));
                    missing.append(&mut b.missing);
                    if let Some(p) = b.need {
                        return Err(p);
                    }
                    next = b.next;
                }
                Ok(inspect::format_log_with(&nodes, &o, &mut |i, how| match (how, args.get(i)) {
                    // A function's `String()` is its source.
                    (inspect::Coerce::StringIfCustom, Some(f @ (Value::Function(_) | Value::BuiltinMethod { .. }))) => Some(Node::String(f.to_js_string())),
                    (inspect::Coerce::StringIfCustom, Some(Value::Object(o))) if o.borrow().class().is_some() => Some(Node::String(args[i].to_js_string())),
                    (inspect::Coerce::Json, Some(v)) => Some(match super::builtins::json_plain(v) {
                        Some(s) => Node::String(s),
                        None => Node::Undefined,
                    }),
                    _ => None,
                }))
            }
        }
    }

    /// (0029) An object's own inspection, as node's `formatValue` calls it
    /// (`None`: it has none, or it gave the object itself back).
    fn custom_node(&self, o: &ObjectRef, v: &Value, level: usize, b: &mut Build) -> Option<Node> {
        // A `Timeout`'s and a `TimersList`'s: `inspect(this, { ...options,
        // depth: 0, customInspect: false })`.
        let timer = matches!(o.borrow().ext(), Some(value::Ext::Timer { kind, .. }) if *kind != super::timers::Kind::Immediate);
        if timer || self.is_timers_list(o) {
            let opts = inspect::Options { depth: 0, ..b.opts.clone() };
            let mut sub = Build::new(0, b.hidden, false, opts.clone(), Value::Undefined, Vec::new(), 0);
            sub.members = b.members.clone();
            let n = self.node(v, 0, &mut sub);
            b.missing.append(&mut sub.missing);
            return Some(Node::Raw(inspect::inspect(&n, &opts)));
        }
        // A proxy's target has it (no trap is run), called on the proxy.
        let target = match o.borrow().ext() {
            Some(value::Ext::Proxy { target, .. }) => target.clone(),
            _ => v.clone(),
        };
        let Value::Object(t) = &target else { return None };
        let f = match super::lookup_symbol_found(t, INSPECT_CUSTOM) {
            Found::Data(f) => f,
            Found::Accessor(a) => match &a.get {
                Some(g) => match b.take(Pending::new(g.clone(), v.clone(), Vec::new())) {
                    Some(f) => f,
                    None => return Some(Node::Undefined),
                },
                None => return None,
            },
            Found::Missing => return None,
        };
        if !(super::is_callable(&f) || matches!(&f, Value::Object(c) if c.borrow().class().is_some())) || matches!(&f, Value::BuiltinMethod { object_name, method_name } if (object_name.as_ref() == "__inspect__" && method_name.as_ref() == "inspect") || (super::builtin_base(object_name) == "__ext__" && method_name.as_ref() == "@@inspect")) {
            return None;
        }
        // Not a prototype's own (`value.constructor.prototype === value`).
        if let Found::Data(c) = lookup(t, "constructor") {
            let proto = match &c {
                Value::Object(co) => co.borrow().class().map(|cd| cd.prototype.clone()),
                Value::Function(fr) => fr.get("prototype"),
                _ => None,
            };
            if matches!(proto, Some(Value::Object(p)) if p.addr() == t.addr()) {
                return None;
            }
        }
        let depth = if b.depth == usize::MAX { Value::Null } else { Value::Int(b.depth as i64 - level as i64 - i64::from(b.below)) };
        let call = Pending::new(f, v.clone(), vec![depth, self.inspect_options(b), super::builtin_method("__inspect__", "inspect")]);
        let r = match b.take(call) {
            Some(r) => r,
            None => return Some(Node::Undefined),
        };
        match &r {
            Value::Object(x) if matches!(v, Value::Object(y) if x.addr() == y.addr()) => None,
            Value::String(s) => Some(Node::Raw(s.to_string())),
            _ => Some(self.node(&r, level, b)),
        }
    }

    /// (0029) The options a custom inspection is given: node's (its
    /// context's), then the ones it was asked for.
    fn inspect_options(&self, b: &Build) -> Value {
        let n = |x: usize| if x == usize::MAX { Value::Float(f64::INFINITY) } else { Value::Int(x as i64) };
        let mut m = indexmap::IndexMap::new();
        let mut put = |k: &str, v: Value| {
            m.insert(Arc::from(k), v);
        };
        put("stylize", super::builtin_method("__inspect__", "stylizeNoColor"));
        put("showHidden", Value::Bool(b.hidden));
        put("depth", if b.depth == usize::MAX { Value::Null } else if b.below { Value::Int(-1) } else { Value::Int(b.depth as i64) });
        put("colors", Value::Bool(false));
        put("customInspect", Value::Bool(true));
        put("showProxy", Value::Bool(false));
        put("maxArrayLength", n(b.opts.max_array_length));
        put("maxStringLength", n(b.opts.max_string_length));
        put("breakLength", n(b.opts.break_length));
        put("compact", Value::Int(b.opts.compact as i64));
        put("sorted", Value::Bool(b.opts.sorted));
        put("getters", Value::Bool(false));
        put("numericSeparator", Value::Bool(false));
        if let Value::Object(u) = &b.user {
            let own: Vec<(Arc<str>, Value)> = u.borrow().enumerable().map(|(k, v)| (k.clone(), v.clone())).collect();
            for (k, v) in own {
                m.insert(k, v);
            }
        }
        Value::object(m)
    }

    /// (0028) A timers' list (the VM's), as its `constructor` says.
    fn is_timers_list(&self, o: &ObjectRef) -> bool {
        self.ctor_of(o).as_deref() == Some("TimersList") && matches!(lookup(o, "constructor"), Found::Data(Value::Object(c)) if matches!(c.borrow().kind(), ObjectKind::Builtin(_)))
    }

    fn node(&self, v: &Value, level: usize, b: &mut Build) -> Node {
        match v {
            Value::Undefined | Value::Hole | Value::Uninit => Node::Undefined,
            Value::Null => Node::Null,
            Value::Bool(x) => Node::Bool(*x),
            Value::Int(n) => Node::Number(*n as f64),
            Value::Float(f) => Node::Number(*f),
            Value::BigInt(n) => Node::BigInt(n.to_string()),
            Value::String(s) => Node::String(s.to_string()),
            Value::Symbol(s) => Node::Symbol(value::symbol_description(s).map(str::to_string)),
            Value::Spread(inner) => self.node(inner, level, b),
            _ => {
                let addr = ident(v);
                if b.need.is_some() {
                    return Node::Undefined;
                }
                if b.custom {
                    if let Value::Object(o) = v {
                        if let Some(n) = self.custom_node(o, v, level, b) {
                            return n;
                        }
                    }
                }
                if b.path.contains(&addr) {
                    return Node::Circular(b.id(addr));
                }
                let id = b.id(addr);
                b.path.push(addr);
                b.count += 1;
                let shallow = level > b.depth || b.below || b.count > MAX_NODES;
                let obj = self.obj(v, id, level, shallow, b);
                b.path.pop();
                if shallow {
                    Node::Truncated(Box::new(obj))
                } else {
                    Node::Object(Box::new(obj))
                }
            }
        }
    }

    fn child(&self, v: &Value, level: usize, shallow: bool, b: &mut Build) -> Node {
        if shallow {
            Node::Undefined
        } else {
            self.node(v, level + 1, b)
        }
    }

    /// An object's own enumerable properties (getters as such).
    fn props_of(&self, o: &ObjectRef, level: usize, shallow: bool, b: &mut Build, skip: &[&str]) -> Vec<Prop> {
        let (strings, symbols) = {
            let d = o.borrow();
            let strings: Vec<(Arc<str>, Option<value::Accessor>, Value)> = if b.hidden {
                d.keys().filter(|k| !skip.contains(&k.as_ref())).map(|k| (k.clone(), d.accessor(k).cloned(), d.get(k).cloned().unwrap_or_default())).collect()
            } else {
                d.enumerable().filter(|(k, _)| !skip.contains(&k.as_ref())).map(|(k, v)| (k.clone(), d.accessor(k).cloned(), v.clone())).collect()
            };
            let enumerable: Vec<Arc<str>> = d.enumerable().map(|(k, _)| k.clone()).collect();
            // (0036) `showHidden`: those that are not enumerable too.
            let symbols: Vec<(Arc<str>, Option<value::Accessor>, Value)> = if b.hidden {
                d.own_symbols().into_iter().map(|k| (k.clone(), d.symbol_accessor(&k).cloned(), d.symbol(&k).cloned().unwrap_or_default())).collect()
            } else {
                d.symbol_entries().into_iter().map(|(k, v)| (k.clone(), d.symbol_accessor(&k).cloned(), v)).collect()
            };
            (strings.into_iter().map(|(k, a, v)| (if enumerable.contains(&k) { Key::Str(k.to_string()) } else { Key::Hidden(k.to_string()) }, a, v)).collect::<Vec<_>>(), symbols)
        };
        let mut out = Vec::new();
        for (k, acc, v) in strings.into_iter().chain(symbols.into_iter().map(|(k, a, v)| (Key::Symbol(value::symbol_description(&k).map(str::to_string)), a, v))) {
            // (0032) `getters`: `true`, `"get"` (a getter alone), `"set"`
            // (a getter with a setter): the getter's value (a call of the loop).
            let getters = match &b.user {
                Value::Object(u) => u.borrow().get("getters").cloned().unwrap_or_default(),
                _ => Value::Undefined,
            };
            let value = match acc {
                Some(a) if a.get.is_some() && b.calls && (matches!(getters, Value::Bool(true)) || matches!(&getters, Value::String(g) if (g.as_ref() == "get" && a.set.is_none()) || (g.as_ref() == "set" && a.set.is_some()))) => {
                    let label = if a.set.is_some() { "Getter/Setter" } else { "Getter" };
                    match b.take(Pending::new(a.get.clone().unwrap_or_default(), Value::Object(o.clone()), Vec::new())) {
                        Some(x) => PropValue::Got(label, self.child(&x, level, shallow, b)),
                        None => PropValue::Getter,
                    }
                }
                Some(a) => match (a.get.is_some(), a.set.is_some()) {
                    (true, true) => PropValue::GetterSetter,
                    (true, false) => PropValue::Getter,
                    (false, true) => PropValue::Setter,
                    _ => PropValue::Value(Node::Undefined),
                },
                None => PropValue::Value(self.child(&v, level, shallow, b)),
            };
            out.push(Prop { key: k, value });
        }
        out
    }

    /// (0026) The name of the class whose prototype `p` is.
    fn ctor_of_proto(&self, p: &ObjectRef) -> Option<String> {
        match lookup(p, "constructor") {
            Found::Data(Value::Object(c)) => c.borrow().class().map(|c| c.name.to_string()),
            _ => None,
        }
    }

    /// The name of the constructor an object's chain has (node's
    /// `getConstructorName`).
    fn ctor_of(&self, o: &ObjectRef) -> Option<String> {
        if matches!(o.borrow().proto_of(), Proto::Null) {
            return None;
        }
        // (0029) A prototype's own `constructor` is not its (it is no
        // instance of it): its prototype's is, as node's
        // `getConstructorName` has it (`A.prototype` is `{}`).
        if let Some(c) = o.borrow().get("constructor").cloned().filter(|_| o.borrow().accessor("constructor").is_none()) {
            let proto = match &c {
                Value::Object(co) => co.borrow().class().map(|cd| cd.prototype.clone()),
                Value::Function(fr) => fr.get("prototype"),
                _ => None,
            };
            if matches!(proto, Some(Value::Object(p)) if p.addr() == o.addr()) {
                return match o.proto_of() {
                    Proto::Object(p) => self.ctor_found(&p),
                    Proto::Null => None,
                    _ => Some("Object".to_string()),
                };
            }
        }
        self.ctor_found(o)
    }

    /// The name of the first `constructor` along `o`'s chain.
    fn ctor_found(&self, o: &ObjectRef) -> Option<String> {
        if matches!(o.borrow().proto_of(), Proto::Null) && !o.borrow().has_own("constructor") {
            return None;
        }
        // (0032) As node's `getConstructorName`: past an accessor (node's
        // errors' `constructor` getter) to the chain's next one.
        let mut cur = o.clone();
        for _ in 0..crate::sandbox::MAX_VALUE_DEPTH {
            let next = {
                let d = cur.borrow();
                if d.has_own("constructor") || d.builtin_proto().is_some() {
                    break;
                }
                match d.proto_of() {
                    Proto::Object(p) => p,
                    _ => break,
                }
            };
            cur = next;
        }
        // (0032) `Iterator.prototype`'s `constructor` is an accessor: past it.
        // (0036) `AsyncIterator.prototype` has none (node's `Object`).
        if matches!(cur.builtin_identity().as_deref(), Some("Iterator.prototype" | "AsyncIterator.prototype")) {
            return Some("Object".to_string());
        }
        match lookup(&cur, "constructor") {
            // (0032) A built-in prototype is no constructor (`Generator.prototype`'s
            // `constructor`): the chain's next one.
            Found::Data(Value::Object(c)) if matches!(c.borrow().kind(), ObjectKind::Builtin(n) if n.ends_with(".prototype")) => match cur.proto_of() {
                Proto::Object(p) => self.ctor_found(&p),
                _ => Some("Object".to_string()),
            },
            // (0036) One of no name is none (node's `getConstructorName`
            // goes on along the chain).
            Found::Data(Value::Object(c)) if matches!(c.borrow().kind(), ObjectKind::Class(cd) if cd.name.is_empty()) => match cur.proto_of() {
                Proto::Object(p) => self.ctor_found(&p),
                Proto::Null => None,
                _ => Some("Object".to_string()),
            },
            Found::Data(Value::Object(c)) => match c.borrow().kind() {
                ObjectKind::Class(cd) => Some(cd.name.to_string()),
                ObjectKind::Builtin(n) => Some(n.to_string()),
                _ => Some("Object".to_string()),
            },
            Found::Data(Value::Function(f)) => self.program.functions.get(f.func_id().0).and_then(|f| f.name.clone()).filter(|n| !n.is_empty()).or(Some("Object".to_string())),
            Found::Data(Value::BuiltinMethod { method_name, .. }) => Some(method_name.to_string()),
            Found::Accessor(_) => match cur.proto_of() {
                Proto::Object(p) => self.ctor_found(&p),
                _ => Some("Object".to_string()),
            },
            _ => Some("Object".to_string()),
        }
    }

    fn obj(&self, v: &Value, id: usize, level: usize, shallow: bool, b: &mut Build) -> Obj {
        let mut o = self.obj_of(v, id, level, shallow, b);
        // (0036) `showHidden`: a built-in's own members, as reflected.
        if b.hidden {
            if let Some(k) = member_key(v) {
                let members = b.members.clone();
                match members.get(&k) {
                    Some(Some(ms)) => o.props = self.member_props(ms, level, shallow, b),
                    Some(None) => {}
                    None => b.missing.push((k, v.clone())),
                }
            }
            // (0036) node's prototype properties (`protoProps`): what the
            // chain has up to the constructor's (or a built-in's) that is no
            // function, as its own.
            // (Not of those node's own inspection shows as an object of its
            // own: a `URL`, `URLSearchParams`, `TextEncoder`, `TextDecoder`.)
            let native = matches!(v, Value::Object(x) if matches!(x.borrow().ext(), Some(value::Ext::Url { .. } | value::Ext::Params { .. } | value::Ext::Encoder | value::Ext::Decoder { .. })));
            if !shallow && !native {
                let extra = self.proto_props(v, level, b);
                o.props.extend(extra);
            }
        }
        o
    }

    /// (0036) The own `constructor` of `obj` (a function's: its name and
    /// prototype), as node's `getConstructorName` looks for it.
    fn own_ctor(&self, obj: &Value) -> Option<(String, Value)> {
        let Value::Object(o) = obj else { return None };
        if let Some(n) = o.builtin_identity() {
            if let Some(c) = n.strip_suffix(".prototype") {
                return Some((c.rsplit('.').next().unwrap_or(c).to_string(), obj.clone()));
            }
        }
        if o.borrow().accessor("constructor").is_some() {
            return None;
        }
        let c = o.borrow().get("constructor").cloned()?;
        match &c {
            Value::Object(co) => {
                if let Some(cd) = co.borrow().class() {
                    return Some((cd.name.to_string(), cd.prototype.clone()));
                }
                let n = co.builtin_identity()?;
                Some((n.to_string(), super::builtins::builtin_proto(&format!("{n}.prototype"))))
            }
            Value::Function(f) => {
                let name = f.borrow().name.as_deref().map(str::to_string).or_else(|| self.program.functions.get(f.func_id().0).and_then(|d| d.name.clone())).unwrap_or_default();
                Some((name, f.get("prototype").unwrap_or_default()))
            }
            Value::BuiltinMethod { object_name, method_name } => {
                let name = value::builtin_shown_name(object_name, method_name).to_string();
                Some((name.clone(), super::builtins::builtin_proto(&format!("{name}.prototype"))))
            }
            _ => None,
        }
    }

    /// (0036) Whether `o` is its own `constructor`'s `prototype`.
    fn is_own_prototype(&self, o: &ObjectRef) -> bool {
        if o.borrow().accessor("constructor").is_some() {
            return false;
        }
        let Some(c) = o.borrow().get("constructor").cloned() else { return false };
        let proto = match &c {
            Value::Object(co) => co.borrow().class().map(|cd| cd.prototype.clone()),
            Value::Function(fr) => fr.get("prototype"),
            _ => None,
        };
        matches!(proto, Some(Value::Object(p)) if p.addr() == o.addr())
    }

    /// (0036) Whether a plain object has `Error.prototype` on its chain
    /// (node's `isError`; not `Error.prototype` itself).
    fn error_like(&self, o: &ObjectRef) -> bool {
        let Some(Value::Object(e)) = self.globals.get("Error") else { return false };
        let Some(proto) = e.borrow().class().map(|c| c.prototype.clone()) else { return false };
        self.on_chain(&Value::Object(o.clone()), &proto)
    }

    /// (0036) Whether `target` is on `v`'s prototype chain (not `v`).
    fn on_chain(&self, v: &Value, target: &Value) -> bool {
        let t = ident(target);
        let mut p = super::builtins::proto_value(v);
        for _ in 0..crate::sandbox::MAX_VALUE_DEPTH {
            if matches!(p, Value::Null | Value::Undefined) {
                return false;
            }
            if ident(&p) == t {
                return true;
            }
            p = super::builtins::proto_value(&p);
        }
        false
    }

    /// (0036) node's `protoProps` of `v` (`getConstructorName`'s walk).
    fn proto_props(&self, v: &Value, level: usize, b: &mut Build) -> Vec<Prop> {
        let mut obj = v.clone();
        let mut first: Option<Value> = None;
        for _ in 0..crate::sandbox::MAX_VALUE_DEPTH {
            if let Value::Object(o) = &obj {
                if let Some(n) = o.builtin_identity() {
                    if n.strip_suffix(".prototype").is_some_and(|c| WELL_KNOWN.contains(&c)) && ident(&obj) != ident(v) {
                        return match &first {
                            Some(f) if ident(f) != ident(&obj) => self.add_proto_props(v, &f.clone(), level, b),
                            _ => Vec::new(),
                        };
                    }
                }
            }
            if let Some((name, proto)) = self.own_ctor(&obj) {
                if !name.is_empty() && self.on_chain(v, &proto) {
                    let differs = first.as_ref().is_none_or(|f| ident(f) != ident(&obj));
                    if differs || !builtin_object(&name) {
                        let from = first.clone().unwrap_or_else(|| v.clone());
                        return self.add_proto_props(v, &from, level, b);
                    }
                    return Vec::new();
                }
            }
            let p = super::builtins::proto_value(&obj);
            if matches!(p, Value::Null | Value::Undefined) {
                return Vec::new();
            }
            obj = p;
            if first.is_none() {
                first = Some(obj.clone());
            }
        }
        Vec::new()
    }

    /// (0036) node's `addPrototypeProperties`: up to three layers of the
    /// chain from `obj`, their own members that `main` hasn't and that are
    /// no functions.
    fn add_proto_props(&self, main: &Value, obj: &Value, level: usize, b: &mut Build) -> Vec<Prop> {
        let mut out = Vec::new();
        let mut obj = obj.clone();
        let mut seen: Vec<Value> = Vec::new();
        let mut prev: Vec<Value> = Vec::new();
        let Some(own_main) = self.own_members(main, b) else { return out };
        let same_key = |a: &Value, z: &Value| match (a, z) {
            (Value::Symbol(x), Value::Symbol(y)) => x == y,
            (Value::String(x), Value::String(y)) => x == y,
            _ => false,
        };
        for depth in 0..3 {
            if depth != 0 || ident(main) == ident(&obj) {
                obj = super::builtins::proto_value(&obj);
                if matches!(obj, Value::Null | Value::Undefined) {
                    return out;
                }
                if self.own_ctor(&obj).is_some_and(|(n, _)| builtin_object(&n)) {
                    return out;
                }
            }
            if depth != 0 {
                seen.append(&mut prev);
            }
            let Some(members) = self.own_members(&obj, b) else { return out };
            for m in &members {
                prev.push(m.key.clone());
                if matches!(&m.key, Value::String(k) if k.as_ref() == "constructor") || own_main.iter().any(|x| same_key(&x.key, &m.key)) || (depth != 0 && seen.iter().any(|k| same_key(k, &m.key))) {
                    continue;
                }
                if !m.get && !m.set && m.value.type_name() == "function" {
                    continue;
                }
                out.extend(self.member_props(std::slice::from_ref(m), level, false, b));
            }
        }
        out
    }

    /// (0036) `v`'s own members, as `Reflect.ownKeys` and the descriptors
    /// have them (`None`: a built-in's not found yet, see `Build::missing`).
    fn own_members(&self, v: &Value, b: &mut Build) -> Option<Vec<Member>> {
        if let Some(k) = member_key(v) {
            let members = b.members.clone();
            return match members.get(&k) {
                Some(Some(ms)) => Some(ms.clone()),
                Some(None) => Some(Vec::new()),
                None => {
                    b.missing.push((k, v.clone()));
                    None
                }
            };
        }
        let o = match v {
            Value::Object(o) => o.clone(),
            Value::Function(f) => {
                let mut out: Vec<Member> = ["length", "name"].iter().map(|k| Member { key: Value::String(Arc::from(*k)), enumerable: false, value: Value::Undefined, get: false, set: false }).collect();
                if f.get("prototype").is_some() {
                    out.push(Member { key: Value::String(Arc::from("prototype")), enumerable: false, value: Value::Undefined, get: false, set: false });
                }
                if let Some(p) = f.props() {
                    out.extend(Self::data_members(&p));
                }
                return Some(out);
            }
            _ => return Some(Vec::new()),
        };
        let mut out = Vec::new();
        if o.borrow().class().is_some() {
            for k in ["length", "name", "prototype"] {
                out.push(Member { key: Value::String(Arc::from(k)), enumerable: false, value: Value::Undefined, get: false, set: false });
            }
        }
        out.extend(Self::data_members(&o));
        Some(out)
    }

    /// (0036) An object's own properties as members (strings, then symbols).
    fn data_members(o: &ObjectRef) -> Vec<Member> {
        let d = o.borrow();
        let mut out = Vec::new();
        for k in d.keys() {
            let acc = d.accessor(k).cloned();
            out.push(Member {
                key: Value::String(k.clone()),
                enumerable: d.is_enumerable(k),
                value: d.get(k).cloned().unwrap_or_default(),
                get: acc.as_ref().is_some_and(|a| a.get.is_some()),
                set: acc.as_ref().is_some_and(|a| a.set.is_some()),
            });
        }
        for k in d.own_symbols() {
            let acc = d.symbol_accessor(&k).cloned();
            out.push(Member {
                enumerable: d.is_symbol_enumerable(&k),
                value: d.symbol(&k).cloned().unwrap_or_default(),
                get: acc.as_ref().is_some_and(|a| a.get.is_some()),
                set: acc.as_ref().is_some_and(|a| a.set.is_some()),
                key: Value::Symbol(k),
            });
        }
        out
    }

    /// (0036) A built-in's members as properties.
    fn member_props(&self, ms: &[Member], level: usize, shallow: bool, b: &mut Build) -> Vec<Prop> {
        let mut out = Vec::new();
        for m in ms {
            let key = match &m.key {
                Value::Symbol(s) => Key::Symbol(value::symbol_description(s).map(str::to_string)),
                k if m.enumerable => Key::Str(k.to_js_string()),
                k => Key::Hidden(k.to_js_string()),
            };
            let value = match (m.get, m.set) {
                (true, true) => PropValue::GetterSetter,
                (true, false) => PropValue::Getter,
                (false, true) => PropValue::Setter,
                _ => PropValue::Value(self.child(&m.value, level, shallow, b)),
            };
            out.push(Prop { key, value });
        }
        out
    }

    fn obj_of(&self, v: &Value, id: usize, level: usize, shallow: bool, b: &mut Build) -> Obj {
        let plain = |ctor: Option<String>, tag: Option<String>, kind: Kind, props: Vec<Prop>| Obj { id, ctor, tag, kind, props };
        match v {
            Value::Array(a) => {
                let props = a.props().map(|p| self.props_of(&p, level, shallow, b, &[])).unwrap_or_default();
                let items: Vec<(usize, Value)> = if shallow {
                    Vec::new()
                } else {
                    let want = b.max.saturating_add(1).saturating_add(props.len());
                    a.borrow().iter().enumerate().filter(|(_, x)| !matches!(x, Value::Hole)).take(want).map(|(i, x)| (i, x.clone())).collect()
                };
                let items = items.into_iter().map(|(i, x)| (i, self.node(&x, level + 1, b))).collect();
                let mut props = props;
                if b.hidden {
                    props.push(Prop { key: Key::Hidden("length".into()), value: PropValue::Value(Node::Number(a.len() as f64)) });
                }
                // (0026) A subclass's: its name (`Stack(2) [ … ]`).
                let ctor = super::subclass::custom_proto(v).and_then(|p| self.ctor_of_proto(&p)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Array".to_string());
                plain(Some(ctor), None, Kind::Array { items, len: a.len() }, props)
            }
            Value::Map(m) => {
                if m.borrow().weak {
                    let set = m.borrow().is_set;
                    // (0036) `showHidden`: its entries (node's preview).
                    let entries: Option<Vec<(Value, Value)>> = (b.hidden && !shallow).then(|| m.borrow().entries().map(|(k, v)| (k.clone(), v.clone())).collect());
                    let kind = match (set, entries) {
                        (true, e) => Kind::WeakSet(e.map(|e| e.iter().map(|(k, _)| self.node(k, level + 1, b)).collect())),
                        (false, e) => Kind::WeakMap(e.map(|e| e.iter().map(|(k, x)| (self.node(k, level + 1, b), self.node(x, level + 1, b))).collect())),
                    };
                    return plain(Some(if set { "WeakSet" } else { "WeakMap" }.to_string()), None, kind, Vec::new());
                }
                let (is_set, size, entries): (bool, usize, Vec<(Value, Value)>) = {
                    let d = m.borrow();
                    (d.is_set, d.len(), if shallow { Vec::new() } else { d.entries().take(b.max).map(|(k, v)| (k.clone(), v.clone())).collect() })
                };
                // (0026) A subclass's: its name, and its own properties.
                let kind_name = if is_set { "Set" } else { "Map" };
                let sub = super::subclass::custom_proto(v).and_then(|p| self.ctor_of_proto(&p)).filter(|n| n != kind_name && !n.is_empty());
                let props = m.borrow().props.clone().map(|p| self.props_of(&p, level, shallow, b, &[])).unwrap_or_default();
                // (0029) One off `Map.prototype`'s chain (node's own
                // `SafeMap`s, whose prototype has none) without the tag.
                let off_chain = super::subclass::custom_proto(v).is_some_and(|p| matches!(p.proto_of(), Proto::Null));
                let (ctor, tag) = match sub {
                    Some(n) => (n, (!off_chain).then(|| kind_name.to_string())),
                    None => (kind_name.to_string(), None),
                };
                // (0036) node's `for … of`: a subclass's own iterator's items
                // (`Array.from`, a call of the loop), as many as its `size`
                // (a getter of its class's) says.
                let mut entries = entries;
                let mut length = size;
                if !shallow && b.calls && super::tasks::script_iterator_fn(v).is_some() {
                    if let Some(Value::Object(p)) = super::subclass::custom_proto(v).map(Value::Object) {
                        if let Found::Accessor(value::Accessor { get: Some(g), .. }) = lookup(&p, "size") {
                            if let Some(n) = b.take(Pending::new(g, v.clone(), Vec::new())) {
                                length = n.to_number().max(0.0) as usize;
                            }
                        }
                    }
                    if let Some(Value::Array(all)) = b.take(Pending::new(super::builtin_method("Array", "from"), Value::Undefined, vec![v.clone()])) {
                        let all = all.to_vec();
                        entries = all
                            .into_iter()
                            .take(b.max.min(length))
                            .map(|x| match (is_set, &x) {
                                (false, Value::Array(pair)) => (pair.get(0).unwrap_or_default(), pair.get(1).unwrap_or_default()),
                                _ => (x.clone(), Value::Undefined),
                            })
                            .collect();
                    }
                }
                if is_set {
                    let items = entries.iter().map(|(k, _)| self.node(k, level + 1, b)).collect();
                    plain(Some(ctor), tag, Kind::Set { items, size, length }, props)
                } else {
                    let entries = entries.iter().map(|(k, x)| (self.node(k, level + 1, b), self.node(x, level + 1, b))).collect();
                    plain(Some(ctor), tag, Kind::Map { entries, size, length }, props)
                }
            }
            Value::Function(f) => {
                let func = self.program.functions.get(f.func_id().0);
                let name = f.borrow().name.as_deref().map(str::to_string).or_else(|| func.and_then(|f| f.name.clone())).unwrap_or_default();
                let (is_async, generator) = func.map_or((false, false), |f| (f.is_async, f.is_generator));
                let ctor = match (is_async, generator) {
                    (true, true) => "AsyncGeneratorFunction",
                    (false, true) => "GeneratorFunction",
                    (true, false) => "AsyncFunction",
                    _ => "Function",
                };
                // (0032) Its own object's (accessors, symbol keys).
                let mut props: Vec<Prop> = match f.props() {
                    Some(p) => self.props_of(&p, level, shallow, b, &["prototype", "length", "name"]),
                    None => Vec::new(),
                };
                // (0026) `%o`: its `length` and `name` (and a plain
                // function's `prototype`, its `constructor` the function).
                if b.hidden {
                    let func = func.cloned();
                    let length = func.as_ref().map_or(0, |f| f.params.iter().take_while(|p| matches!(p, ParamPattern::Ident(_) | ParamPattern::ObjectDestructure(_) | ParamPattern::ArrayDestructure(_))).count());
                    props.insert(0, Prop { key: Key::Hidden("length".into()), value: PropValue::Value(Node::Number(length as f64)) });
                    props.insert(1, Prop { key: Key::Hidden("name".into()), value: PropValue::Value(Node::String(name.clone())) });
                    let tag_key = || Key::Symbol(Some("Symbol.toStringTag".into()));
                    if func.as_ref().is_some_and(|f| !f.is_arrow && !f.is_method && !f.is_async || f.is_generator) && !shallow {
                        let proto = match f.get("prototype") {
                            Some(p) => self.child(&p, level, shallow, b),
                            None if generator => {
                                let t = if is_async { "AsyncGenerator" } else { "Generator" };
                                let props = vec![Prop { key: tag_key(), value: PropValue::Value(Node::String(t.into())) }];
                                Node::Object(Box::new(Obj { id: usize::MAX - id, ctor: Some("Object".to_string()), tag: Some(t.to_string()), kind: Kind::Plain, props }))
                            }
                            None => {
                                let ctor = Prop { key: Key::Hidden("constructor".into()), value: PropValue::Value(Node::Circular(id)) };
                                Node::Object(Box::new(Obj { id: usize::MAX - id, ctor: Some("Object".to_string()), tag: None, kind: Kind::Plain, props: vec![ctor] }))
                            }
                        };
                        props.push(Prop { key: Key::Hidden("prototype".into()), value: PropValue::Value(proto) });
                    }
                    if is_async || generator {
                        props.push(Prop { key: tag_key(), value: PropValue::Value(Node::String(ctor.into())) });
                    }
                }
                plain(Some(ctor.to_string()), None, Kind::Function { name, class: false, extends: None, is_async, generator }, props)
            }
            Value::BuiltinMethod { object_name, method_name } => plain(
                Some("Function".to_string()),
                None,
                Kind::Function { name: value::builtin_shown_name(object_name, method_name).to_string(), class: false, extends: None, is_async: false, generator: false },
                // (0030) node's promisified timers, a getter of `setTimeout` and `setImmediate`.
                if super::promisified(v) { vec![Prop { key: Key::Symbol(Some("nodejs.util.promisify.custom".into())), value: PropValue::Getter }] } else { Vec::new() },
            ),
            Value::Generator(g) => plain(Some("Object".to_string()), Some(if g.is_async { "AsyncGenerator" } else { "Generator" }.to_string()), Kind::Plain, Vec::new()),
            Value::Object(o) => self.object_obj(o, id, level, shallow, b),
            _ => plain(None, None, Kind::Plain, Vec::new()),
        }
    }

    fn object_obj(&self, o: &ObjectRef, id: usize, level: usize, shallow: bool, b: &mut Build) -> Obj {
        let kind = o.borrow().kind().clone();
        let mk = |ctor: Option<String>, tag: Option<String>, kind: Kind, props: Vec<Prop>| Obj { id, ctor, tag, kind, props };
        match kind {
            ObjectKind::Class(c) => {
                // (0036) As node's `getClassBase`: what it inherits now
                // (`Object.getPrototypeOf`), by its name.
                let extends = match super::builtins::proto_value(&Value::Object(o.clone())) {
                    p @ Value::Object(_) if matches!(&p, Value::Object(po) if po.builtin_identity().as_deref() == Some("Function.prototype")) => None,
                    Value::Object(po) => po.borrow().class().map(|pc| match po.borrow().get("name") {
                        Some(Value::String(s)) if po.borrow().accessor("name").is_none() => s.to_string(),
                        _ => pc.name.to_string(),
                    }).or_else(|| super::builtins::builtin_name(&Value::Object(po.clone())).map(|n| n.rsplit('.').next().unwrap_or(&n).to_string())),
                    Value::Function(f) => f.borrow().name.as_deref().map(str::to_string).or_else(|| self.program.functions.get(f.func_id().0).and_then(|f| f.name.clone())),
                    Value::BuiltinMethod { object_name, method_name } => Some(value::builtin_shown_name(&object_name, &method_name).to_string()),
                    _ => None,
                };
                // (0036) Its own `name` (node's), else its class's.
                let shown = match o.borrow().get("name") {
                    Some(Value::String(s)) if o.borrow().accessor("name").is_none() => s.to_string(),
                    _ => c.name.to_string(),
                };
                let mut props = self.props_of(o, level, shallow, b, &[]);
                // (0026) `%o`: its `length`, `name` and `prototype` (its
                // `constructor` the class, its methods) before its statics.
                if b.hidden && !shallow {
                    let length = match &c.constructor {
                        Value::Function(f) => self.program.functions[f.func_id().0].params.iter().take_while(|p| matches!(p, ParamPattern::Ident(_) | ParamPattern::ObjectDestructure(_) | ParamPattern::ArrayDestructure(_))).count(),
                        _ => 0,
                    };
                    let mut head = vec![
                        Prop { key: Key::Hidden("length".into()), value: PropValue::Value(Node::Number(length as f64)) },
                        Prop { key: Key::Hidden("name".into()), value: PropValue::Value(Node::String(c.name.to_string())) },
                    ];
                    if let Value::Object(p) = &c.prototype {
                        let pid = b.id(p.addr());
                        b.path.push(p.addr());
                        let mut pprops = vec![Prop { key: Key::Hidden("constructor".into()), value: PropValue::Value(Node::Circular(id)) }];
                        pprops.extend(self.props_of(p, level + 1, level + 1 > b.depth, b, &["constructor"]));
                        b.path.pop();
                        let ctor = extends.clone().filter(|e| !e.is_empty()).unwrap_or_else(|| "Object".to_string());
                        head.push(Prop { key: Key::Hidden("prototype".into()), value: PropValue::Value(Node::Object(Box::new(Obj { id: pid, ctor: Some(ctor), tag: None, kind: Kind::Plain, props: pprops }))) });
                    }
                    head.append(&mut props);
                    props = head;
                }
                // (0030) A host's class standing in for a native function
                // (`__native(C, "function")`) is one; its others stay classes.
                let native = c.span == (0, 0);
                if native {
                    return mk(Some("Function".to_string()), None, Kind::Function { name: shown.clone(), class: false, extends: None, is_async: false, generator: false }, props);
                }
                mk(Some("Function".to_string()), None, Kind::Function { name: shown, class: true, extends: extends.filter(|e| !e.is_empty()), is_async: false, generator: false }, props)
            }
            ObjectKind::Bound(bd) => {
                let inner = match &bd.target {
                    Value::Function(f) => self.program.functions.get(f.func_id().0).and_then(|f| f.name.clone()).unwrap_or_default(),
                    Value::Object(t) => t.borrow().class().map(|c| c.name.to_string()).unwrap_or_default(),
                    Value::BuiltinMethod { method_name, .. } => method_name.to_string(),
                    _ => String::new(),
                };
                mk(Some("Function".to_string()), None, Kind::Function { name: format!("bound {inner}"), class: false, extends: None, is_async: false, generator: false }, Vec::new())
            }
            ObjectKind::Builtin(n) if value::is_builtin_function(&n) || super::builtins::ERRORS.contains(&n.as_ref()) => {
                // (0036) node's own classes (`[class URL]`), and the enumerable
                // statics node has (`URL.parse`).
                let class = matches!(n.as_ref(), "URL" | "URLSearchParams" | "TextEncoder" | "TextDecoder");
                let mut props = Vec::new();
                if !shallow {
                    for (k, acc) in super::reflect::enumerable_members(&n) {
                        let value = match acc {
                            Some((true, true)) => PropValue::GetterSetter,
                            Some((true, false)) => PropValue::Getter,
                            Some((false, _)) => PropValue::Setter,
                            None => PropValue::Value(match super::reflect::member_function(&n, &k) {
                                true => self.child(&super::builtin_method(&n, &k), level, shallow, b),
                                false => Node::Undefined,
                            }),
                        };
                        props.push(Prop { key: Key::Str(k), value });
                    }
                }
                // (0029) `Intl.DateTimeFormat` by its own name (`DateTimeFormat`).
                mk(Some("Function".to_string()), None, Kind::Function { name: n.trim_start_matches("Intl.").to_string(), class, extends: None, is_async: false, generator: false }, props)
            }
            // (0035) `Function.prototype`, an unnamed function whose prototype is `Object.prototype`.
            ObjectKind::Builtin(n) if n.as_ref() == "Function.prototype" => mk(Some("Object".to_string()), None, Kind::Function { name: String::new(), class: false, extends: None, is_async: false, generator: false }, Vec::new()),
            // (0029) The global object, as node shows it.
            ObjectKind::Builtin(n) if n.as_ref() == "globalThis" => mk(Some("Object".to_string()), Some("global".to_string()), Kind::Plain, self.props_of(o, level, shallow, b, &[])),
            // (0034) `crypto`, a `Crypto` (its own members none).
            ObjectKind::Builtin(n) if n.as_ref() == "crypto" => mk(Some("Crypto".to_string()), None, Kind::Plain, self.props_of(o, level, shallow, b, &[])),
            // (0032) As node shows one: its constructor's name (a generator
            // or async function's prototype is a `Function`'s), its tag if it
            // has one, its enumerable members (`URL.prototype`'s).
            // (0036) `Object.prototype`: of no prototype.
            ObjectKind::Builtin(n) if n.as_ref() == "Object.prototype" => mk(None, None, Kind::Plain, self.props_of(o, level, shallow, b, &[])),
            // (0036) An error class's prototype (`TypeError.prototype`) is an
            // error to node (`[Error [TypeError]]`), of `Error`.
            ObjectKind::Builtin(n) if n.strip_suffix(".prototype").is_some_and(|e| e != "Error" && super::builtins::ERRORS.contains(&e)) => {
                let e = n.trim_end_matches(".prototype").to_string();
                mk(Some("Error".to_string()), None, Kind::Error { stack: String::new(), name: e, message: String::new(), cause: None, errors: None }, self.props_of(o, level, shallow, b, &[]))
            }
            ObjectKind::Builtin(n) => {
                // (0036) A typed array's prototype is a `TypedArray`'s (node's).
                let typed = n.strip_suffix(".prototype").is_some_and(super::binary::is_typed);
                let ctor = if matches!(n.as_ref(), "GeneratorFunction.prototype" | "AsyncGeneratorFunction.prototype" | "AsyncFunction.prototype") { "Function" } else if typed { "TypedArray" } else { "Object" };
                // (0035) A function's prototype of none of node's tables
                // (`setTimeout.prototype`, the global object's) has none.
                let plain = super::reflect::has_member(&n, "@@toStringTag").is_none() && (n.as_ref() == super::builtins::GLOBAL_PROTO || n.strip_suffix(".prototype").is_some_and(|f| super::reflect::has_member(f, "prototype").is_some() || super::STATIC_FN_PROTOS.iter().any(|(o, m)| f == format!("{}.{m}", super::static_owner(o)))));
                // (0036) `showHidden`: an own tag is a member, not shown before it.
                let tag = (!plain && super::reflect::has_member(&n, "@@toStringTag") != Some(false) && !(b.hidden && super::reflect::has_member(&n, "@@toStringTag") == Some(true))).then(|| n.trim_end_matches(".prototype").to_string());
                // (0036) `Array.prototype` is an array (node's `Object(0) []`).
                if n.as_ref() == "Array.prototype" {
                    return mk(Some(ctor.to_string()), None, Kind::Array { items: Vec::new(), len: 0 }, self.props_of(o, level, shallow, b, &[]));
                }
                let mut props = self.props_of(o, level, shallow, b, &[]);
                if !shallow {
                    for (k, acc) in super::reflect::enumerable_members(&n) {
                        let value = match acc {
                            Some((true, true)) => PropValue::GetterSetter,
                            Some((true, false)) => PropValue::Getter,
                            Some((false, _)) => PropValue::Setter,
                            None => PropValue::Value(self.child(&super::builtin_method(&n, &k), level, shallow, b)),
                        };
                        props.push(Prop { key: Key::Str(k), value });
                    }
                }
                mk(Some(ctor.to_string()), tag, Kind::Plain, props)
            }
            ObjectKind::Promise => {
                let state = match promise_state(&Value::Object(o.clone())) {
                    Some(PromiseState::Resolved(v)) => inspect::PromiseState::Fulfilled(self.child(&v, level, shallow, b)),
                    Some(PromiseState::Rejected(v, _)) => inspect::PromiseState::Rejected(self.child(&v, level, shallow, b)),
                    _ => inspect::PromiseState::Pending,
                };
                // (0026) A subclass's: `P [Promise] { 1 }`.
                let ctor = super::subclass::species_proto(&Value::Object(o.clone())).and_then(|p| self.ctor_of_proto(&p)).filter(|n| n != "Promise" && !n.is_empty());
                let props = self.props_of(o, level, shallow, b, &[]);
                match ctor {
                    Some(n) => mk(Some(n), Some("Promise".to_string()), Kind::Promise(state), props),
                    None => mk(Some("Promise".to_string()), None, Kind::Promise(state), props),
                }
            }
            ObjectKind::Ext(x) => self.ext_obj(o, &x, id, level, shallow, b),
            ObjectKind::Iterator(it) => {
                let tag = it_tag(&it);
                // (0028) A Set's or Map's: what it has left, as node previews it.
                if let Value::Map(m) = &it.source {
                    let is_set = m.borrow().is_set;
                    let entries = it.kind == value::IterKind::Entries;
                    let total = it.remaining();
                    let mut copy = (*it).clone();
                    let mut items = Vec::new();
                    while items.len() < b.max * if entries { 2 } else { 1 } {
                        let Some(v) = copy.next_item() else { break };
                        match (entries, &v) {
                            (true, Value::Array(pair)) => {
                                items.push(self.node(&pair.get(0).unwrap_or_default(), level + 1, b));
                                items.push(self.node(&pair.get(1).unwrap_or_default(), level + 1, b));
                            }
                            _ => items.push(self.node(&v, level + 1, b)),
                        }
                    }
                    // (0036) `showHidden`: its prototype's tag is node's prototype property (`proto_props`).
                    let props = Vec::new();
                    return mk(None, Some(tag.to_string()), Kind::Iterator { map: !is_set, entries, items, total }, props);
                }
                // (0032) A `URLSearchParams`'s: what it has left.
                if tag == "URLSearchParams Iterator" {
                    let total = it.remaining();
                    let mut copy = (*it).clone();
                    let mut items = Vec::new();
                    while items.len() < b.max {
                        let Some(v) = copy.next_item() else { break };
                        items.push(self.node(&v, level + 1, b));
                    }
                    return mk(None, Some(tag.to_string()), Kind::Iterator { map: false, entries: false, items, total }, Vec::new());
                }
                mk(Some("Object".to_string()), Some(tag.to_string()), Kind::Plain, Vec::new())
            }
            // (0036) A prototype whose `name` is a getter of its instances'
            // (`DOMException.prototype`): node's `formatError` meets its throw
            // and shows `Object.prototype.toString`'s text.
            _ if (o.is_error() || self.error_like(o)) && self.is_own_prototype(o) && matches!(lookup(o, "name"), Found::Accessor(_)) => {
                let props = self.props_of(o, level, shallow, b, &[]);
                mk(self.ctor_of(o), None, Kind::Based(format!("[object {}]", value::to_string_tag(o).map(|t| t.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Object".to_string()))), props)
            }
            _ if o.is_error() => {
                // (0028) A host's error's name and message may be its view's.
                let view = match o.borrow().symbol(HOST_VIEW) {
                    Some(Value::Object(v)) => Some(v.clone()),
                    _ => None,
                };
                let text = |k: &str| match view.as_ref().and_then(|v| v.borrow().get(k).cloned()).or_else(|| o.lookup_data(k)) {
                    Some(Value::String(s)) => Some(s.to_string()),
                    _ => None,
                };
                // (0029) A `name` getter's (node reads it): a call.
                let getter = match (&view, lookup(o, "name")) {
                    (None, Found::Accessor(value::Accessor { get: Some(g), .. })) if b.calls => Some(g),
                    _ => None,
                };
                let named_by_getter = getter.is_some();
                let got = |r: Option<Value>| match r {
                    Some(Value::String(n)) => n.to_string(),
                    Some(Value::Undefined | Value::Null) | None => "Error".to_string(),
                    Some(v) => v.to_js_string(),
                };
                let name = match &getter {
                    Some(g) => got(b.take(Pending::new(g.clone(), Value::Object(o.clone()), Vec::new()))),
                    None => text("name").unwrap_or_else(|| "Error".to_string()),
                };                // (0029) Its `stack` accessor's (or what replaced it).
                let ours = |a: &value::Accessor| matches!(&a.get, Some(Value::BuiltinMethod { object_name, .. }) if object_name.as_ref() == "__stackget__");
                let acc = o.borrow().accessor("stack").cloned();
                // (0029) Its first line not made yet and its `name` a getter's:
                // made with what that gave (as V8 makes it when first read).
                let fresh = o.borrow().symbol(value::ERR_STACK).is_none() && o.borrow().symbol(value::ERR_FRAMES).is_some();
                // (0031) node reads `name` itself, then the `stack` accessor,
                // whose first line V8 makes with the getter called again.
                let header_name = match &getter {
                    Some(g) if fresh && acc.as_ref().is_some_and(|a| ours(a)) => got(b.take(Pending::new(g.clone(), Value::Object(o.clone()), Vec::new()))),
                    _ => name.clone(),
                };
                if fresh && named_by_getter && acc.as_ref().is_some_and(|a| ours(a)) && b.need.is_none() {
                    let name = header_name.clone();
                    let message = text("message").unwrap_or_default();
                    let head = match (name.is_empty(), message.is_empty()) {
                        (true, _) => message.clone(),
                        (_, true) => name.clone(),
                        _ => format!("{name}: {message}"),
                    };
                    let frames = o.borrow().symbol(value::ERR_FRAMES).cloned().map(|f| f.to_js_string()).unwrap_or_default();
                    o.borrow_mut().set_symbol(Arc::from(value::ERR_STACK), Value::String(Arc::from(format!("{head}{frames}").as_str())));
                }
                let stack = match acc {
                    // (Not read while a call is to be made first: that reading makes it.)
                    Some(a) if ours(&a) && b.need.is_some() => Value::Undefined,
                    Some(a) if ours(&a) => o.stack_value(),
                    Some(_) => Value::Undefined,
                    None if o.borrow().has_own("stack") => o.borrow().get("stack").cloned().unwrap_or_default(),
                    None => o.stack_value(),
                };
                let stack = match stack {
                    Value::String(s) => s.to_string(),
                    _ => String::new(),
                };

                let message = text("message").unwrap_or_default();
                let cause = o.borrow().get("cause").cloned().map(|c| self.child(&c, level, shallow, b));
                let errors = match o.borrow().get("errors").cloned() {
                    Some(e @ Value::Array(_)) => Some(e),
                    _ => None,
                };
                let errors = errors.map(|e| self.child(&e, level, shallow, b));
                let props = self.props_of(o, level, shallow, b, &[]);
                mk(self.ctor_of(o), None, Kind::Error { stack, name, message, cause, errors }, props)
            }
            // (0036) What has `Error.prototype` on its chain is an error to
            // node (`isError`: `TypeError.prototype`, `[Error [TypeError]]`):
            // its `stack`, or its name and message.
            _ if self.error_like(o) => {
                let props = self.props_of(o, level, shallow, b, &[]);
                let data = |k: &str| match lookup(o, k) {
                    Found::Data(Value::String(s)) => Ok(Some(s.to_string())),
                    Found::Data(_) | Found::Missing => Ok(None),
                    Found::Accessor(_) => Err(()),
                };
                match (data("name"), data("message"), data("stack")) {
                    (Ok(name), Ok(message), Ok(stack)) => mk(self.ctor_of(o), None, Kind::Error { stack: stack.unwrap_or_default(), name: name.unwrap_or_else(|| "Error".to_string()), message: message.unwrap_or_default(), cause: None, errors: None }, props),
                    // A getter (node's throw: `DOMException.prototype`'s).
                    _ => mk(self.ctor_of(o), None, Kind::Based(format!("[object {}]", value::to_string_tag(o).map(|t| t.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Object".to_string()))), props),
                }
            }
            _ => {
                let ctor = self.ctor_of(o);
                // (0036) Not an own one's (`showHidden`: enumerable or not), as node's.
                let own_tag = b.hidden && (o.borrow().symbol(value::TO_STRING_TAG).is_some() || o.borrow().symbol_accessor(value::TO_STRING_TAG).is_some());
                let mut tag = value::to_string_tag(o).map(|t| t.to_string()).filter(|t| !t.is_empty() && !o.borrow().is_symbol_enumerable(value::TO_STRING_TAG) && !own_tag);
                // (0029) A `[Symbol.toStringTag]` getter's (node reads it): a call.
                if tag.is_none() && b.calls {
                    if let Some(g) = super::tag_getter(o) {
                        match b.take(Pending::new(g, Value::Object(o.clone()), Vec::new())) {
                            Some(Value::String(t)) if !t.is_empty() => tag = Some(t.to_string()),
                            _ => {}
                        }
                    }
                }
                // The prelude's `Date` (a class named `Date` holding its time
                // value where no listing sees it: (0030) its host view).
                if let Some(t) = crate::value::date_value(o) {
                    let props = self.props_of(o, level, shallow, b, &[]);
                    return mk(ctor.or(Some("Date".to_string())), None, Kind::Date(iso(t)), props);
                }
                let props = self.props_of(o, level, shallow, b, &[]);
                mk(ctor, tag, Kind::Plain, props)
            }
        }
    }
}


impl Vm {
    fn ext_obj(&self, o: &ObjectRef, x: &value::Ext, id: usize, level: usize, shallow: bool, b: &mut Build) -> Obj {
        use value::Ext;
        let mk = |ctor: &str, tag: Option<&str>, kind: Kind, props: Vec<Prop>| Obj { id, ctor: Some(ctor.to_string()), tag: tag.map(str::to_string), kind, props };
        let props = self.props_of(o, level, shallow, b, &[]);
        match x {
            Ext::RegExp(r) => mk("RegExp", None, Kind::RegExp(format!("/{}/{}", r.source(), r.flags())), props),
            Ext::WeakRef(t) => {
                let inner = self.child(t, level, shallow, b);
                let _ = inner;
                mk("WeakRef", Some("WeakRef"), Kind::Plain, props)
            }
            Ext::Registry(_) => mk("FinalizationRegistry", Some("FinalizationRegistry"), Kind::Plain, props),
            Ext::Buffer(bytes) => {
                let shared = o.borrow().symbol(value::SHARED).is_some();
                let name = if shared { "SharedArrayBuffer" } else { "ArrayBuffer" };
                mk(name, Some(name), Kind::ArrayBuffer { bytes: bytes.iter().take(b.max).copied().collect(), len: bytes.len(), shared, detached: o.borrow().symbol(value::DETACHED).is_some() }, props)
            }
            Ext::View { kind, buffer, offset, len } if kind.as_ref() == "DataView" => {
                let buf = self.child(buffer, level, shallow, b);
                // (0032) Of a detached buffer: as node shows one (its
                // `byteOffset` getter's throw leaving the rest indented on).
                let detached = super::binary::view_out_of_bounds(&Value::Object(o.clone()));
                let _ = (len, offset);
                let (off, n) = super::binary::view_of(&Value::Object(o.clone())).map_or((0, 0), |v| (v.2, v.3));
                let (len, offset) = if detached { (&0, None) } else { (&n, Some(off)) };
                mk("DataView", Some("DataView"), Kind::DataView { byte_length: *len, byte_offset: offset, buffer: buf }, props)
            }
            Ext::View { kind, .. } => {
                let len = &super::binary::view_of(&Value::Object(o.clone())).map_or(0, |v| v.3);
                let items = if shallow { Vec::new() } else { super::binary::typed_items(&Value::Object(o.clone())).unwrap_or_default().iter().take(b.max.saturating_add(1).saturating_add(props.len())).map(|v| self.node(v, level + 1, b)).collect() };
                // (0027) A subclass's instance by its class (`Bytes(4) [Uint8Array] […]`).
                let ctor = match o.proto_of() {
                    Proto::Object(p) if p.builtin_identity().is_none() => self.ctor_of_proto(&p).unwrap_or_else(|| kind.to_string()),
                    _ => kind.to_string(),
                };
                // (0036) `showHidden`: node's `[BYTES_PER_ELEMENT]`, `[length]`,
                // `[byteLength]`, `[byteOffset]` and `[buffer]` (shown as a
                // typed array's: its length only) first.
                let mut props = props;
                if b.hidden && !shallow {
                    let (_, buffer, offset, n) = super::binary::view_of(&Value::Object(o.clone())).unwrap_or((kind.clone(), Value::Undefined, 0, 0));
                    let size = super::binary::elem_size(kind);
                    let shared = matches!(&buffer, Value::Object(bo) if bo.borrow().symbol(value::SHARED).is_some());
                    let total = super::binary::buffer_len(&buffer).unwrap_or(0);
                    let num = |x: usize| PropValue::Value(Node::Number(x as f64));
                    let extra = vec![
                        Prop { key: Key::Hidden("BYTES_PER_ELEMENT".into()), value: num(size) },
                        Prop { key: Key::Hidden("length".into()), value: num(n) },
                        Prop { key: Key::Hidden("byteLength".into()), value: num(n * size) },
                        Prop { key: Key::Hidden("byteOffset".into()), value: num(offset) },
                        Prop { key: Key::Hidden("buffer".into()), value: PropValue::Value(Node::Raw(format!("{} {{ [byteLength]: {} }}", if shared { "SharedArrayBuffer" } else { "ArrayBuffer" }, total))) },
                    ];
                    props.splice(0..0, extra);
                }
                mk(&ctor, Some(kind), Kind::TypedArray { name: kind.to_string(), items, len: *len }, props)
            }
            Ext::Arguments => mk("Object", None, Kind::Arguments, props),
            // (0027) `Object [Iterator Helper] {}`.
            Ext::Helper(h) => mk("Object", Some(if h.op == value::HelperOp::Wrap { "Iterator" } else { "Iterator Helper" }), Kind::Plain, props),
            // (0029) Its own fields and node's symbols (a `Timeout`'s own
            // inspection, at depth 0, is `custom_node`'s).
            Ext::Timer { kind, .. } => mk(if *kind == super::timers::Kind::Immediate { "Immediate" } else { "Timeout" }, None, Kind::Plain, props),
            // (0036) node's own inspection: an object of no class of its own (`{ encoding: 'utf-8' }`).
            Ext::Encoder => mk("Object", None, Kind::Plain, vec![Prop { key: Key::Str("encoding".into()), value: PropValue::Value(Node::String("utf-8".into())) }]),
            Ext::Decoder { fatal, ignore_bom } => {
                let props: Vec<Prop> = vec![
                    Prop { key: Key::Str("encoding".into()), value: PropValue::Value(Node::String("utf-8".into())) },
                    Prop { key: Key::Str("fatal".into()), value: PropValue::Value(Node::Bool(*fatal)) },
                    Prop { key: Key::Str("ignoreBOM".into()), value: PropValue::Value(Node::Bool(*ignore_bom)) },
                ]
                .into_iter()
                // (0036) `showHidden`: node's flags (fatal 2, ignoreBOM 4) and handle (none: its fast path).
                .chain(b.hidden.then(|| {
                    [
                        Prop { key: Key::Symbol(Some("flags".into())), value: PropValue::Value(Node::Number((if *fatal { 2 } else { 0 } | if *ignore_bom { 4 } else { 0 }) as f64)) },
                        Prop { key: Key::Symbol(Some("handle".into())), value: PropValue::Value(match o.borrow().symbol("\u{1}host-td-handle\u{1}handle").cloned() {
                            Some(h @ Value::Object(_)) => self.child(&h, level, shallow, b),
                            _ => Node::Undefined,
                        }) },
                    ]
                }).into_iter().flatten())
                .collect();
                // (0036) node's own inspection: `TextDecoder ${inspect(obj)}`,
                // of node's default options (not the ones asked for).
                if shallow {
                    mk("TextDecoder", None, Kind::Plain, props)
                } else {
                    let inner = Node::Object(Box::new(Obj { id: usize::MAX - 3, ctor: Some("Object".to_string()), tag: None, kind: Kind::Plain, props }));
                    mk("TextDecoder", None, Kind::Based(format!("TextDecoder {}", inspect::inspect(&inner, &inspect::Options::default()))), Vec::new())
                }
            }
            Ext::Url { .. } => {
                let g = |k: &str| super::web::url_get(o, k).map(|v| v.to_js_string()).unwrap_or_default();
                let params = match super::web::url_params(o) {
                    Value::Object(p) => match p.borrow().ext() {
                        Some(Ext::Params { pairs, .. }) => pairs.clone(),
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                let parts = inspect::UrlParts {
                    href: g("href"),
                    origin: g("origin"),
                    protocol: g("protocol"),
                    username: g("username"),
                    password: g("password"),
                    host: g("host"),
                    hostname: g("hostname"),
                    port: g("port"),
                    pathname: g("pathname"),
                    search: g("search"),
                    search_params: params,
                    hash: g("hash"),
                    context: None,
                };
                // (0036) `showHidden`: node's `[Symbol(context)]`, ada's offsets.
                let parts = if b.hidden && !shallow { inspect::UrlParts { context: Some(url_context(&parts)), ..parts } } else { parts };
                mk("URL", None, Kind::Url(Box::new(parts)), Vec::new())
            }
            Ext::Params { pairs, .. } => mk("URLSearchParams", Some("URLSearchParams"), Kind::UrlSearchParams(pairs.clone()), Vec::new()),
            // (0036) A host's stand-in filled when first used (its view: what
            // fills it, a call of the loop): shown filled.
            Ext::Proxy { target, .. } => match self.node(&match o.borrow().symbol(HOST_VIEW).cloned() {
                Some(fill @ Value::Function(_)) if b.calls => b.take(Pending::new(fill, Value::Undefined, Vec::new())).unwrap_or_else(|| target.clone()),
                _ => target.clone(),
            }, level, b) {
                Node::Object(ob) | Node::Truncated(ob) => *ob,
                _ => mk("Object", None, Kind::Plain, Vec::new()),
            },
            Ext::Boxed(v) => {
                let kind = super::builtins::boxed_kind(v);
                // (0027) A subclass's by its class (`[String (Name): 'x']`).
                let ctor = match o.proto_of() {
                    Proto::Object(p) if p.builtin_identity().is_none() => self.ctor_of_proto(&p).unwrap_or_else(|| kind.to_string()),
                    _ => kind.to_string(),
                };
                // (0028) A string's own characters aren't shown (its `length`
                // is, as `[length]`, with the hidden properties).
                let props = match v {
                    Value::String(t) => {
                        let n = crate::utf16::len(t);
                        props.into_iter().filter(|p| !matches!(&p.key, Key::Str(k) if crate::value::is_index_key(k) && k.parse::<usize>().is_ok_and(|i| i < n))).collect()
                    }
                    _ => props,
                };
                mk(&ctor, None, Kind::Boxed(Box::new(self.node(v, level, b))), props)
            }
            Ext::Intl(i) => mk(&format!("{}", i.kind_name()), Some(&format!("Intl.{}", i.kind_name())), Kind::Plain, Vec::new()),
        }
    }
}

fn it_tag(it: &value::IterState) -> &'static str {
    let t = it.tag_name();
    t
}
