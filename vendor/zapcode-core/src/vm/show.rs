//! (0025) Values as node's `util.inspect` shows them: the VM's values made
//! into `crate::inspect`'s tree (getters are not run, as node does not run
//! them), for `console.log` and `__format`.

use std::collections::HashMap;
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
        Build { depth, max: opts.max_array_length, ids: HashMap::new(), path: Vec::new(), hidden, custom, calls: custom, results, next, need: None, opts: inspect::Options { depth, ..opts }, user, count: 0 }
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
    pub(crate) fn format_args(&self, args: &[Value]) -> String {
        match self.render(&Req::Format(args.to_vec()), &[]) {
            Ok(t) => t,
            Err(_) => self.render_with(&Req::Format(args.to_vec()), &[], false).unwrap_or_default(),
        }
    }

    /// (0029) The text of `req`, with what the custom inspections made so
    /// far gave (`Err`: the next one to make).
    pub(crate) fn render(&self, req: &Req, results: &[Value]) -> std::result::Result<String, Pending> {
        self.render_with(req, results, true)
    }

    fn render_with(&self, req: &Req, results: &[Value], custom: bool) -> std::result::Result<String, Pending> {
        match req {
            Req::Inspect { value, depth, opts } => {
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
                let n = self.node(value, 0, &mut b);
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
                    nodes.push(self.node(a, 0, &mut b));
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
            let n = self.node(v, 0, &mut sub);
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
        let depth = if b.depth == usize::MAX { Value::Null } else { Value::Int(b.depth as i64 - level as i64) };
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
        put("depth", if b.depth == usize::MAX { Value::Null } else { Value::Int(b.depth as i64) });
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
                let addr = match v {
                    Value::Array(a) => a.addr(),
                    Value::Object(o) => o.addr(),
                    Value::Function(f) => f.addr(),
                    Value::Map(m) => m.addr(),
                    Value::Generator(g) => g.id as usize ^ 0x5a5a_0000_0000,
                    Value::BuiltinMethod { object_name, method_name } => Arc::as_ptr(object_name) as *const u8 as usize ^ Arc::as_ptr(method_name) as *const u8 as usize,
                    _ => 0,
                };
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
                let shallow = level > b.depth || b.count > MAX_NODES;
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
            let symbols: Vec<(Arc<str>, Option<value::Accessor>, Value)> = d.symbol_entries().into_iter().map(|(k, v)| (k.clone(), d.symbol_accessor(&k).cloned(), v)).collect();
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
        if cur.builtin_identity().as_deref() == Some("Iterator.prototype") {
            return Some("Object".to_string());
        }
        match lookup(&cur, "constructor") {
            // (0032) A built-in prototype is no constructor (`Generator.prototype`'s
            // `constructor`): the chain's next one.
            Found::Data(Value::Object(c)) if matches!(c.borrow().kind(), ObjectKind::Builtin(n) if n.ends_with(".prototype")) => match cur.proto_of() {
                Proto::Object(p) => self.ctor_found(&p),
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
                    return plain(Some(if set { "WeakSet" } else { "WeakMap" }.to_string()), None, if set { Kind::WeakSet } else { Kind::WeakMap }, Vec::new());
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
                if is_set {
                    let items = entries.iter().map(|(k, _)| self.node(k, level + 1, b)).collect();
                    plain(Some(ctor), tag, Kind::Set { items, size }, props)
                } else {
                    let entries = entries.iter().map(|(k, x)| (self.node(k, level + 1, b), self.node(x, level + 1, b))).collect();
                    plain(Some(ctor), tag, Kind::Map { entries, size }, props)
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
                let extends = c.parent.as_ref().and_then(|p| match p {
                    Value::Object(po) => po.borrow().class().map(|pc| pc.name.to_string()).or_else(|| super::builtins::builtin_name(p).map(|n| n.to_string())),
                    Value::Function(f) => self.program.functions.get(f.func_id().0).and_then(|f| f.name.clone()),
                    _ => None,
                });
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
                    return mk(Some("Function".to_string()), None, Kind::Function { name: c.name.to_string(), class: false, extends: None, is_async: false, generator: false }, props);
                }
                mk(Some("Function".to_string()), None, Kind::Function { name: c.name.to_string(), class: true, extends: extends.filter(|e| !e.is_empty()), is_async: false, generator: false }, props)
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
                // (0029) `Intl.DateTimeFormat` by its own name (`DateTimeFormat`).
                mk(Some("Function".to_string()), None, Kind::Function { name: n.trim_start_matches("Intl.").to_string(), class: false, extends: None, is_async: false, generator: false }, Vec::new())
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
            ObjectKind::Builtin(n) => {
                let ctor = if matches!(n.as_ref(), "GeneratorFunction.prototype" | "AsyncGeneratorFunction.prototype" | "AsyncFunction.prototype") { "Function" } else { "Object" };
                // (0035) A function's prototype of none of node's tables
                // (`setTimeout.prototype`, the global object's) has none.
                let plain = super::reflect::has_member(&n, "@@toStringTag").is_none() && (n.as_ref() == super::builtins::GLOBAL_PROTO || n.strip_suffix(".prototype").is_some_and(|f| super::reflect::has_member(f, "prototype").is_some() || super::STATIC_FN_PROTOS.iter().any(|(o, m)| f == format!("{}.{m}", super::static_owner(o)))));
                let tag = (!plain && super::reflect::has_member(&n, "@@toStringTag") != Some(false)).then(|| n.trim_end_matches(".prototype").to_string());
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
                    // (0032) `showHidden`: its prototype's tag, as node lists it.
                    let props = if b.hidden { vec![Prop { key: Key::Symbol(Some("Symbol.toStringTag".into())), value: PropValue::Value(Node::String(tag.to_string())) }] } else { Vec::new() };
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
            _ => {
                let ctor = self.ctor_of(o);
                let mut tag = value::to_string_tag(o).map(|t| t.to_string()).filter(|t| !t.is_empty() && !o.borrow().is_symbol_enumerable(value::TO_STRING_TAG));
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
                mk(&ctor, Some(kind), Kind::TypedArray { name: kind.to_string(), items, len: *len }, props)
            }
            Ext::Arguments => mk("Object", None, Kind::Arguments, props),
            // (0027) `Object [Iterator Helper] {}`.
            Ext::Helper(h) => mk("Object", Some(if h.op == value::HelperOp::Wrap { "Iterator" } else { "Iterator Helper" }), Kind::Plain, props),
            // (0029) Its own fields and node's symbols (a `Timeout`'s own
            // inspection, at depth 0, is `custom_node`'s).
            Ext::Timer { kind, .. } => mk(if *kind == super::timers::Kind::Immediate { "Immediate" } else { "Timeout" }, None, Kind::Plain, props),
            Ext::Encoder => mk("TextEncoder", None, Kind::Plain, vec![Prop { key: Key::Str("encoding".into()), value: PropValue::Value(Node::String("utf-8".into())) }]),
            Ext::Decoder { fatal, ignore_bom } => mk(
                "TextDecoder",
                None,
                Kind::Plain,
                vec![
                    Prop { key: Key::Str("encoding".into()), value: PropValue::Value(Node::String("utf-8".into())) },
                    Prop { key: Key::Str("fatal".into()), value: PropValue::Value(Node::Bool(*fatal)) },
                    Prop { key: Key::Str("ignoreBOM".into()), value: PropValue::Value(Node::Bool(*ignore_bom)) },
                ],
            ),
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
                };
                mk("URL", None, Kind::Url(Box::new(parts)), Vec::new())
            }
            Ext::Params { pairs, .. } => mk("URLSearchParams", Some("URLSearchParams"), Kind::UrlSearchParams(pairs.clone()), Vec::new()),
            Ext::Proxy { target, .. } => match self.node(target, level, b) {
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
