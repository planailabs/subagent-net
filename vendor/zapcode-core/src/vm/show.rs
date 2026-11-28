//! (0025) Values as node's `util.inspect` shows them: the VM's values made
//! into `crate::inspect`'s tree (getters are not run, as node does not run
//! them), for `console.log` and `__format`.

use std::collections::HashMap;
use std::sync::Arc;

use super::builtins::{promise_state, PromiseState};
use super::{lookup, Found, Vm};
use crate::inspect::{self, Key, Kind, Node, Obj, Prop, PropValue};
use crate::value::{self, ObjectKind, ObjectRef, Proto, Value};

struct Build {
    depth: usize,
    max: usize,
    ids: HashMap<usize, usize>,
    path: Vec<usize>,
}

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

impl Vm {
    /// `v` as inspect's tree, cut past `depth`.
    pub(crate) fn to_node(&self, v: &Value, depth: usize) -> Node {
        let mut b = Build { depth, max: 100, ids: HashMap::new(), path: Vec::new() };
        self.node(v, 0, &mut b)
    }

    /// What `console.log(...args)` writes (without the newline).
    pub(crate) fn format_args(&self, args: &[Value]) -> String {
        let depth = match args.first() {
            Some(Value::String(s)) if s.contains("%o") => 4,
            _ => 2,
        };
        let nodes: Vec<Node> = args.iter().map(|a| self.to_node(a, depth)).collect();
        let text = inspect::format_log_with(&nodes, &inspect::Options::default(), &mut |i, how| match (how, args.get(i)) {
            // A function's `String()` is its source.
            (inspect::Coerce::StringIfCustom, Some(f @ (Value::Function(_) | Value::BuiltinMethod { .. }))) => Some(Node::String(f.to_js_string())),
            (inspect::Coerce::StringIfCustom, Some(Value::Object(o))) if o.borrow().class().is_some() => Some(Node::String(args[i].to_js_string())),
            (inspect::Coerce::Json, Some(v)) => Some(match super::builtins::json_plain(v) {
                Some(s) => Node::String(s),
                None => Node::Undefined,
            }),
            _ => None,
        });
        text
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
                if b.path.contains(&addr) {
                    return Node::Circular(b.id(addr));
                }
                let id = b.id(addr);
                b.path.push(addr);
                let shallow = level > b.depth;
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
            let strings: Vec<(Arc<str>, Option<value::Accessor>, Value)> = d
                .enumerable()
                .filter(|(k, _)| !skip.contains(&k.as_ref()))
                .map(|(k, v)| (k.clone(), d.accessor(k).cloned(), v.clone()))
                .collect();
            let symbols: Vec<(Arc<str>, Option<value::Accessor>, Value)> = d.symbol_entries().into_iter().map(|(k, v)| (k.clone(), d.symbol_accessor(&k).cloned(), v)).collect();
            (strings, symbols)
        };
        let mut out = Vec::new();
        for (k, acc, v) in strings.into_iter().map(|(k, a, v)| (Key::Str(k.to_string()), a, v)).chain(symbols.into_iter().map(|(k, a, v)| (Key::Symbol(value::symbol_description(&k).map(str::to_string)), a, v))) {
            let value = match acc {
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

    /// The name of the constructor an object's chain has (node's
    /// `getConstructorName`).
    fn ctor_of(&self, o: &ObjectRef) -> Option<String> {
        if matches!(o.borrow().proto_of(), Proto::Null) {
            return None;
        }
        match lookup(o, "constructor") {
            Found::Data(Value::Object(c)) => match c.borrow().kind() {
                ObjectKind::Class(cd) => Some(cd.name.to_string()),
                ObjectKind::Builtin(n) => Some(n.to_string()),
                _ => Some("Object".to_string()),
            },
            Found::Data(Value::Function(f)) => self.program.functions.get(f.func_id().0).and_then(|f| f.name.clone()).filter(|n| !n.is_empty()).or(Some("Object".to_string())),
            Found::Data(Value::BuiltinMethod { method_name, .. }) => Some(method_name.to_string()),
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
                    let want = b.max + 1 + props.len();
                    a.borrow().iter().enumerate().filter(|(_, x)| !matches!(x, Value::Hole)).take(want).map(|(i, x)| (i, x.clone())).collect()
                };
                let items = items.into_iter().map(|(i, x)| (i, self.node(&x, level + 1, b))).collect();
                plain(Some("Array".to_string()), None, Kind::Array { items, len: a.len() }, props)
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
                if is_set {
                    let items = entries.iter().map(|(k, _)| self.node(k, level + 1, b)).collect();
                    plain(Some("Set".to_string()), None, Kind::Set { items, size }, Vec::new())
                } else {
                    let entries = entries.iter().map(|(k, x)| (self.node(k, level + 1, b), self.node(x, level + 1, b))).collect();
                    plain(Some("Map".to_string()), None, Kind::Map { entries, size }, Vec::new())
                }
            }
            Value::Function(f) => {
                let func = self.program.functions.get(f.func_id().0);
                let name = func.and_then(|f| f.name.clone()).unwrap_or_default();
                let (is_async, generator) = func.map_or((false, false), |f| (f.is_async, f.is_generator));
                let ctor = match (is_async, generator) {
                    (true, true) => "AsyncGeneratorFunction",
                    (false, true) => "GeneratorFunction",
                    (true, false) => "AsyncFunction",
                    _ => "Function",
                };
                let props: Vec<(Arc<str>, Value)> = f.borrow().properties.iter().filter(|(k, _)| k.as_ref() != "prototype").map(|(k, v)| (k.clone(), v.clone())).collect();
                let props = props.into_iter().map(|(k, x)| Prop { key: Key::Str(k.to_string()), value: PropValue::Value(self.child(&x, level, shallow, b)) }).collect();
                plain(Some(ctor.to_string()), None, Kind::Function { name, class: false, extends: None, is_async, generator }, props)
            }
            Value::BuiltinMethod { object_name, method_name } => plain(
                Some("Function".to_string()),
                None,
                Kind::Function { name: value::builtin_shown_name(object_name, method_name).to_string(), class: false, extends: None, is_async: false, generator: false },
                Vec::new(),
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
                let props = self.props_of(o, level, shallow, b, &[]);
                let native = c.span.1 <= c.span.0;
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
                mk(Some("Function".to_string()), None, Kind::Function { name: n.to_string(), class: false, extends: None, is_async: false, generator: false }, Vec::new())
            }
            ObjectKind::Builtin(n) => mk(Some("Object".to_string()), Some(n.trim_end_matches(".prototype").to_string()), Kind::Plain, self.props_of(o, level, shallow, b, &[])),
            ObjectKind::Promise => {
                let state = match promise_state(&Value::Object(o.clone())) {
                    Some(PromiseState::Resolved(v)) => inspect::PromiseState::Fulfilled(self.child(&v, level, shallow, b)),
                    Some(PromiseState::Rejected(v, _)) => inspect::PromiseState::Rejected(self.child(&v, level, shallow, b)),
                    _ => inspect::PromiseState::Pending,
                };
                mk(Some("Promise".to_string()), None, Kind::Promise(state), Vec::new())
            }
            ObjectKind::Ext(x) => self.ext_obj(o, &x, id, level, shallow, b),
            ObjectKind::Iterator(it) => {
                let tag = it_tag(&it);
                mk(Some("Object".to_string()), Some(tag.to_string()), Kind::Plain, Vec::new())
            }
            _ if o.is_error() => {
                let text = |k: &str| match o.lookup_data(k) {
                    Some(Value::String(s)) => Some(s.to_string()),
                    _ => None,
                };
                let stack = text("stack").unwrap_or_default();
                let name = text("name").unwrap_or_else(|| "Error".to_string());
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
                let tag = value::to_string_tag(o).map(|t| t.to_string()).filter(|t| !t.is_empty() && !o.borrow().is_symbol_enumerable(value::TO_STRING_TAG));
                // The prelude's `Date` (a class named `Date` holding its time
                // value in `t`).
                if ctor.as_deref() == Some("Date") && matches!(o.borrow().get("t"), Some(Value::Int(_) | Value::Float(_))) {
                    if let Some(t) = o.borrow().get("t").map(Value::to_number) {
                        return mk(Some("Date".to_string()), None, Kind::Date(iso(t)), Vec::new());
                    }
                }
                let props = self.props_of(o, level, shallow, b, &[]);
                mk(ctor, tag.filter(|t| Some(t.as_str()) != None::<&str>), Kind::Plain, props)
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
            Ext::Buffer(bytes) => mk("ArrayBuffer", Some("ArrayBuffer"), Kind::ArrayBuffer { bytes: bytes.iter().take(b.max).copied().collect(), len: bytes.len(), shared: false }, props),
            Ext::View { kind, buffer, offset, len } if kind.as_ref() == "DataView" => {
                let buf = self.child(buffer, level, shallow, b);
                mk("DataView", Some("DataView"), Kind::DataView { byte_length: *len, byte_offset: *offset, buffer: buf }, props)
            }
            Ext::View { kind, len, .. } => {
                let items = if shallow { Vec::new() } else { super::binary::typed_items(&Value::Object(o.clone())).unwrap_or_default().iter().take(b.max + 1 + props.len()).map(|v| self.node(v, level + 1, b)).collect() };
                mk(kind, Some(kind), Kind::TypedArray { name: kind.to_string(), items, len: *len }, props)
            }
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
                let ctor = match v {
                    Value::String(_) => "String",
                    Value::Bool(_) => "Boolean",
                    Value::BigInt(_) => "BigInt",
                    Value::Symbol(_) => "Symbol",
                    _ => "Number",
                };
                mk(ctor, None, Kind::Boxed(Box::new(self.node(v, level, b))), props)
            }
            Ext::Intl(i) => mk(&format!("{}", i.kind_name()), Some(&format!("Intl.{}", i.kind_name())), Kind::Plain, Vec::new()),
        }
    }
}

fn it_tag(it: &value::IterState) -> &'static str {
    let t = it.tag_name();
    t
}
