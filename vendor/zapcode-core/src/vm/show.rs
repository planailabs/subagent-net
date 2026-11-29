//! (0025) Values as node's `util.inspect` shows them: the VM's values made
//! into `crate::inspect`'s tree (getters are not run, as node does not run
//! them), for `console.log` and `__format`.

use std::collections::HashMap;
use std::sync::Arc;

use super::builtins::{promise_state, PromiseState};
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
        let mut b = Build { depth, max: 100, ids: HashMap::new(), path: Vec::new(), hidden: false };
        self.node(v, 0, &mut b)
    }

    /// (0026) `v` as `%o` shows it: `showHidden`, depth 4.
    fn to_node_hidden(&self, v: &Value) -> Node {
        let mut b = Build { depth: 4, max: 100, ids: HashMap::new(), path: Vec::new(), hidden: true };
        self.node(v, 0, &mut b)
    }

    /// What `console.log(...args)` writes (without the newline).
    pub(crate) fn format_args(&self, args: &[Value]) -> String {
        // (0026) The arguments a `%o` takes (by their place).
        let mut with_o = Vec::new();
        if let Some(Value::String(f)) = args.first() {
            let f = f.as_bytes();
            let (mut i, mut a) = (0, 0);
            while i + 1 < f.len() {
                if f[i] == b'%' {
                    match f[i + 1] {
                        b's' | b'd' | b'i' | b'f' | b'j' | b'O' | b'c' => a += 1,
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
        let nodes: Vec<Node> = args.iter().enumerate().map(|(i, a)| if with_o.contains(&i) { self.to_node_hidden(a) } else { self.to_node(a, 2) }).collect();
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
                let (ctor, tag) = match sub {
                    Some(n) => (n, Some(kind_name.to_string())),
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
                let props: Vec<(Arc<str>, Value)> = f.borrow().properties.iter().filter(|(k, _)| k.as_ref() != "prototype").map(|(k, v)| (k.clone(), v.clone())).collect();
                let mut props: Vec<Prop> = props.into_iter().map(|(k, x)| Prop { key: Key::Str(k.to_string()), value: PropValue::Value(self.child(&x, level, shallow, b)) }).collect();
                // (0026) `%o`: its `length` and `name` (and a plain
                // function's `prototype`, its `constructor` the function).
                if b.hidden {
                    let func = func.cloned();
                    let length = func.as_ref().map_or(0, |f| f.params.iter().take_while(|p| matches!(p, ParamPattern::Ident(_) | ParamPattern::ObjectDestructure(_) | ParamPattern::ArrayDestructure(_))).count());
                    props.insert(0, Prop { key: Key::Hidden("length".into()), value: PropValue::Value(Node::Number(length as f64)) });
                    props.insert(1, Prop { key: Key::Hidden("name".into()), value: PropValue::Value(Node::String(name.clone())) });
                    let tag_key = || Key::Symbol(Some("Symbol.toStringTag".into()));
                    if func.as_ref().is_some_and(|f| !f.is_arrow && !f.is_method && !f.is_async || f.is_generator) && !shallow {
                        let proto = match f.borrow().properties.get("prototype").cloned() {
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
                    return mk(None, Some(tag.to_string()), Kind::Iterator { map: !is_set, entries, items, total }, Vec::new());
                }
                mk(Some("Object".to_string()), Some(tag.to_string()), Kind::Plain, Vec::new())
            }
            _ if o.is_error() => {
                // (0028) A host's error's name and message may be its view's.
                let view = match o.borrow().symbol(INSPECT_VIEW) {
                    Some(Value::Object(v)) => Some(v.clone()),
                    _ => None,
                };
                let text = |k: &str| match view.as_ref().and_then(|v| v.borrow().get(k).cloned()).or_else(|| o.lookup_data(k)) {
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
                // (0028) A timers' list, as node's own inspection has it.
                if ctor.as_deref() == Some("TimersList") && matches!(lookup(o, "constructor"), Found::Data(Value::Object(c)) if matches!(c.borrow().kind(), ObjectKind::Builtin(_))) {
                    let props = self.depth_zero(o, level, b);
                    return mk(ctor, None, Kind::Plain, props);
                }
                let tag = value::to_string_tag(o).map(|t| t.to_string()).filter(|t| !t.is_empty() && !o.borrow().is_symbol_enumerable(value::TO_STRING_TAG));
                // The prelude's `Date` (a class named `Date` holding its time
                // value in `t`).
                if ctor.as_deref() == Some("Date") && matches!(o.borrow().get("t"), Some(Value::Int(_) | Value::Float(_))) {
                    if let Some(t) = o.borrow().get("t").map(Value::to_number) {
                        return mk(Some("Date".to_string()), None, Kind::Date(iso(t)), Vec::new());
                    }
                }
                // (0027) A host's object shown as node shows it (`AbortSignal {
                // aborted: false }`): its hidden `Symbol.for('zapcode.inspect')`
                // holds what to show.
                let view = match o.borrow().symbol(INSPECT_VIEW) {
                    Some(Value::Object(v)) => Some(v.clone()),
                    _ => None,
                };
                // (0028) Shown by its view, as a host's custom inspection
                // shows it: by its constructor's name alone (no tag).
                let (props, tag) = match view {
                    Some(v) => (self.props_of(&v, level, shallow, b, &[]), None),
                    None => (self.props_of(o, level, shallow, b, &[]), tag),
                };
                mk(ctor, tag, Kind::Plain, props)
            }
        }
    }
}

impl Vm {
    /// (0028) An object's own enumerable fields as node's `inspect` with
    /// `depth: 0` has them (what `Timeout`s and `TimersList`s show).
    fn depth_zero(&self, o: &ObjectRef, level: usize, b: &mut Build) -> Vec<Prop> {
        let fields: Vec<(Arc<str>, Value)> = o.borrow().enumerable().map(|(k, v)| (k.clone(), v.clone())).collect();
        fields
            .into_iter()
            .map(|(k, x)| {
                let node = match &x {
                    Value::Function(_) | Value::BuiltinMethod { .. } => self.node(&x, level + 1, b),
                    Value::Array(_) => Node::Raw("[Array]".to_string()),
                    Value::Object(c) if !matches!(c.borrow().kind(), ObjectKind::Class(_) | ObjectKind::Bound(_)) => {
                        let name = match c.borrow().ext() {
                            Some(value::Ext::Timer { kind, .. }) => Some(if *kind == super::timers::Kind::Immediate { "Immediate" } else { "Timeout" }.to_string()),
                            _ => None,
                        };
                        Node::Raw(format!("[{}]", name.or_else(|| self.ctor_of(c)).unwrap_or_else(|| "Object".to_string())))
                    }
                    Value::Map(m) => Node::Raw(if m.borrow().is_set { "[Set]".to_string() } else { "[Map]".to_string() }),
                    _ => self.node(&x, level + 1, b),
                };
                Prop { key: Key::Str(k.to_string()), value: PropValue::Value(node) }
            })
            .collect()
    }
}

/// (0027) `Symbol.for('zapcode.inspect')`, as the VM keys it.
const INSPECT_VIEW: &str = "\u{1}for\u{1}zapcode.inspect";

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
            // (0027) Every field node shows (at depth 0, as a `Timeout`'s own
            // inspection has it), their values from the run's timers.
            Ext::Timer { id: tid, kind } => {
                // (0028) Its own fields (what the timers keep up to date, and
                // any a script added), at depth 0 as a `Timeout`'s own
                // inspection has them; then node's symbols.
                let sym = |k: &str, v: Node| Prop { key: Key::Symbol(Some(k.into())), value: PropValue::Value(v) };
                let pending = self.timers.find(*tid).cloned();
                let gone = self.timers.find_gone(*tid).cloned();
                let (aid, trig, refed, prim) = match (&pending, &gone) {
                    (Some(t), _) => (t.async_id, t.trigger, t.refed, t.primitive),
                    (None, Some(g)) => (g.async_id, g.trigger, g.refed, false),
                    _ => (0, 0, true, false),
                };
                // (An `Immediate` has no inspection of its own.)
                let mut v = if *kind == super::timers::Kind::Immediate {
                    props.into_iter().filter(|p| matches!(p.key, Key::Str(_))).collect()
                } else {
                    self.depth_zero(o, level, b)
                };
                let ids = [sym("asyncId", Node::Number(aid as f64)), sym("triggerId", Node::Number(trig as f64)), sym("kAsyncContextFrame", Node::Undefined)];
                v.push(sym("refed", Node::Bool(refed)));
                if *kind == super::timers::Kind::Immediate {
                    v.extend(ids);
                    mk("Immediate", None, Kind::Plain, v)
                } else {
                    v.push(sym("kHasPrimitive", Node::Bool(prim || self.timers.had_primitive(*tid))));
                    v.extend(ids);
                    mk("Timeout", None, Kind::Plain, v)
                }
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
