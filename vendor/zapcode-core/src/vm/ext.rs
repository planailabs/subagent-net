//! (0025) The VM's newer built-ins: helpers of `impl Vm` that the dispatch
//! in `mod.rs` calls.

use std::sync::Arc;

use num_bigint::BigInt;

use super::Vm;
use crate::error::{Result, ZapcodeError};
use crate::value::{is_index_key, ArrayRef, Ext, ObjectData, ObjectRef, Value};
use indexmap::IndexMap;

impl Vm {
    /// `x.toLocaleString(locales, options)` of a BigInt.
    pub(super) fn bigint_locale(&mut self, b: &BigInt, args: &[Value]) -> Result<String> {
        super::intl_vm::bigint_locale(&b.to_string(), args)
    }
}

#[allow(dead_code)]
fn _unused(_: Arc<str>) {}

impl Vm {
    /// `arr[key] = value` (then `then` pushed): an index grows it with
    /// holes, `length` cuts or grows it, any other key is a property of its
    /// own (a setter there runs as a call of the loop).
    pub(super) fn array_set(&mut self, arr: &ArrayRef, key: &Value, value: Value, then: Value) -> Result<()> {
        let level = arr.borrow().level;
        let index = match key {
            Value::Int(i) if *i >= 0 && *i < u32::MAX as i64 => Some(*i as usize),
            Value::Float(f) if *f >= 0.0 && f.fract() == 0.0 && *f < u32::MAX as f64 => Some(*f as usize),
            Value::String(s) if is_index_key(s) => s.parse().ok(),
            _ => None,
        };
        if let Some(i) = index {
            let len = arr.len();
            if level >= 3 {
                return Err(ZapcodeError::TypeError(format!("Cannot assign to read only property '{i}' of object '[object Array]'")));
            }
            if i >= len && level >= 1 {
                return Err(ZapcodeError::TypeError(format!("Cannot add property {i}, object is not extensible")));
            }
            if i >= len {
                self.tracker.check_alloc_request((i + 1 - len).saturating_mul(std::mem::size_of::<Value>()), &self.limits)?;
            }
            let mut items = arr.borrow_mut();
            while items.len() <= i {
                items.push(Value::Hole);
            }
            let old = std::mem::replace(&mut items[i], value);
            drop(items);
            drop(old);
            return self.push(then);
        }
        let k: Arc<str> = match key {
            Value::Symbol(s) => {
                if level >= 1 {
                    return Err(ZapcodeError::TypeError(format!("Cannot add property {}, object is not extensible", key.to_js_string())));
                }
                let props = arr.borrow_mut().props_mut();
                let old = props.borrow_mut().set_symbol(s.clone(), value);
                drop(old);
                return self.push(then);
            }
            other => Arc::from(other.to_js_string().as_str()),
        };
        if k.as_ref() == "length" {
            let n = value.to_number();
            if !(n >= 0.0 && n.fract() == 0.0 && n <= u32::MAX as f64) {
                return Err(ZapcodeError::RangeError("Invalid array length".to_string()));
            }
            let n = n as usize;
            let len = arr.len();
            if n != len && level >= 3 {
                return Err(ZapcodeError::TypeError("Cannot assign to read only property 'length' of object '[object Array]'".to_string()));
            }
            if n < len && level >= 2 {
                return Err(ZapcodeError::TypeError(format!("Cannot delete property '{}' of [object Array]", len - 1)));
            }
            if n > len {
                self.tracker.check_alloc_request((n - len).saturating_mul(std::mem::size_of::<Value>()), &self.limits)?;
            }
            let old: Vec<Value> = {
                let mut items = arr.borrow_mut();
                if n < items.len() {
                    items.split_off(n)
                } else {
                    items.resize(n, Value::Hole);
                    Vec::new()
                }
            };
            drop(old);
            return self.push(then);
        }
        let exists = arr.borrow().props.as_ref().is_some_and(|p| p.borrow().has_own(&k));
        if !exists && level >= 1 {
            return Err(ZapcodeError::TypeError(format!("Cannot add property {k}, object is not extensible")));
        }
        if exists && level >= 3 {
            return Err(ZapcodeError::TypeError(format!("Cannot assign to read only property '{k}' of object '[object Array]'")));
        }
        let props = arr.borrow_mut().props_mut();
        self.assign_then(&props, k, value, then)
    }

    /// `delete arr[key]`: an element becomes a hole.
    pub(super) fn array_delete(&mut self, arr: &ArrayRef, key: &Value) -> Result<()> {
        let k = key.to_js_string();
        let level = arr.borrow().level;
        if is_index_key(&k) {
            let i: usize = k.parse().unwrap_or(usize::MAX);
            if i < arr.len() {
                if level >= 2 {
                    return Err(ZapcodeError::TypeError(format!("Cannot delete property '{k}' of [object Array]")));
                }
                let old = std::mem::replace(&mut arr.borrow_mut()[i], Value::Hole);
                drop(old);
            }
            return Ok(());
        }
        if k == "length" {
            return Err(ZapcodeError::TypeError("Cannot delete property 'length' of [object Array]".to_string()));
        }
        if let Some(p) = arr.props() {
            if level >= 2 && p.borrow().has_own(&k) {
                return Err(ZapcodeError::TypeError(format!("Cannot delete property '{k}' of [object Array]")));
            }
            let old = p.borrow_mut().remove(&k);
            drop(old);
        }
        Ok(())
    }
}

impl Vm {
    /// A tagged template's strings: a frozen array (`undefined` for an
    /// invalid escape) with a frozen `raw` array, the same one each time.
    pub(super) fn template_object(&mut self, site: usize, cooked: Vec<Option<String>>, raw: Vec<String>) -> Result<Value> {
        if let Some((_, v)) = self.templates.iter().find(|(s, _)| *s == site) {
            return Ok(v.clone());
        }
        let text = |s: &str| Value::String(Arc::from(s));
        let raw_arr = ArrayRef::from(raw.iter().map(|r| text(r)).collect::<Vec<_>>());
        raw_arr.borrow_mut().level = 3;
        let arr = ArrayRef::from(cooked.iter().map(|c| c.as_deref().map_or(Value::Undefined, text)).collect::<Vec<_>>());
        {
            let props = arr.borrow_mut().props_mut();
            let mut p = props.borrow_mut();
            let key: Arc<str> = Arc::from("raw");
            p.insert(key.clone(), Value::Array(raw_arr));
            p.hide(key.clone());
            p.set_attributes(&key, false, false, false);
        }
        arr.borrow_mut().level = 3;
        self.tracker.track_allocations(&self.limits, 2)?;
        let v = Value::Array(arr);
        self.templates.push((site, v.clone()));
        Ok(v)
    }
}

impl Vm {
    /// `String.raw(strings, ...subs)`: `strings.raw`'s parts with the
    /// substitutions between them.
    pub(super) fn string_raw(&mut self, args: &[Value]) -> Result<Value> {
        let strings = args.first().cloned().unwrap_or_default();
        if matches!(strings, Value::Undefined | Value::Null) {
            return Err(ZapcodeError::TypeError(format!("Cannot convert {} to object", strings.to_js_string())));
        }
        let raw = match &strings {
            Value::Array(a) => a.props().and_then(|p| p.borrow().get("raw").cloned()),
            Value::Object(o) => o.borrow().get("raw").cloned(),
            _ => None,
        };
        let parts: Vec<String> = match raw {
            Some(Value::Array(r)) => r.to_vec().iter().map(|v| v.to_js_string()).collect(),
            Some(Value::Object(o)) => {
                let n = o.borrow().get("length").map_or(0.0, |v| v.to_number()) as usize;
                (0..n).map(|i| o.borrow().get(i.to_string().as_str()).map_or("undefined".to_string(), |v| v.to_js_string())).collect()
            }
            Some(Value::String(s)) => crate::utf16::units(&s).iter().map(|u| crate::utf16::from_units(&[*u])).collect(),
            _ => return Err(ZapcodeError::TypeError("Cannot convert undefined or null to object".to_string())),
        };
        let mut out = String::new();
        for (i, p) in parts.iter().enumerate() {
            crate::utf16::push(&mut out, p);
            if i + 1 < parts.len() {
                if let Some(sub) = args.get(i + 1) {
                    crate::utf16::push(&mut out, &sub.to_js_string());
                }
            }
        }
        Ok(Value::String(Arc::from(out.as_str())))
    }
}

impl Vm {
    /// An array method changing `arr` in place, if it is closed: V8's
    /// `TypeError` for what it would do first.
    pub(super) fn check_mutation(&self, arr: &ArrayRef, method: &str, args: &[Value]) -> Result<()> {
        let level = arr.borrow().level;
        if level == 0 {
            return Ok(());
        }
        let len = arr.len();
        let grows = match method {
            "push" | "unshift" => !args.is_empty(),
            "splice" => args.len() > 2,
            _ => false,
        };
        let shrinks = match method {
            "pop" | "shift" => len > 0,
            "splice" => len > 0 && args.len() < 3 && !args.is_empty(),
            _ => false,
        };
        if grows && method == "push" {
            return Err(ZapcodeError::TypeError(format!("Cannot add property {len}, object is not extensible")));
        }
        if level >= 3 && len > 0 && matches!(method, "push" | "pop" | "shift" | "unshift" | "splice" | "sort" | "reverse" | "fill" | "copyWithin") {
            let what = if matches!(method, "pop") { format!("Cannot delete property '{}' of [object Array]", len - 1) } else { "Cannot assign to read only property '0' of object '[object Array]'".to_string() };
            return Err(ZapcodeError::TypeError(what));
        }
        if grows {
            return Err(ZapcodeError::TypeError(format!("Cannot add property {len}, object is not extensible")));
        }
        if shrinks && level >= 2 {
            return Err(ZapcodeError::TypeError(format!("Cannot delete property '{}' of [object Array]", len - 1)));
        }
        Ok(())
    }
}

impl Vm {
    /// `console.*`: a line as node writes it, indented by `group`s.
    pub(super) fn console(&mut self, method: &str, args: &[Value]) -> Result<()> {
        let line = match method {
            "log" | "info" | "debug" | "warn" | "error" | "trace" => {
                let t = self.format_args(args);
                if method == "trace" { format!("Trace: {t}") } else { t }
            }
            "dir" => {
                let depth = match args.get(1) {
                    Some(Value::Object(o)) => match o.borrow().get("depth") {
                        Some(Value::Null) => usize::MAX,
                        Some(v @ (Value::Int(_) | Value::Float(_))) => if v.to_number().is_infinite() { usize::MAX } else { v.to_number().max(0.0) as usize },
                        _ => 2,
                    },
                    _ => 2,
                };
                let n = self.to_node(args.first().unwrap_or(&Value::Undefined), depth);
                crate::inspect::inspect(&n, &crate::inspect::Options { depth, ..Default::default() })
            }
            "assert" => {
                if args.first().is_some_and(Value::is_truthy) {
                    return Ok(());
                }
                let rest = &args[args.len().min(1)..];
                if rest.is_empty() {
                    "Assertion failed".to_string()
                } else {
                    match &rest[0] {
                        Value::String(s) => {
                            let mut a = vec![Value::String(Arc::from(format!("Assertion failed: {s}").as_str()))];
                            a.extend_from_slice(&rest[1..]);
                            self.format_args(&a)
                        }
                        _ => {
                            let mut a = vec![Value::String(Arc::from("Assertion failed:"))];
                            a.extend_from_slice(rest);
                            self.format_args(&a)
                        }
                    }
                }
            }
            "group" | "groupCollapsed" => {
                let t = if args.is_empty() { None } else { Some(self.format_args(args)) };
                if let Some(t) = t {
                    self.console_line(&t);
                }
                self.console_indent += 2;
                return Ok(());
            }
            "groupEnd" => {
                self.console_indent = self.console_indent.saturating_sub(2);
                return Ok(());
            }
            "count" | "countReset" => {
                let label = match args.first() {
                    None | Some(Value::Undefined) => "default".to_string(),
                    Some(v) => v.to_js_string(),
                };
                let pos = self.console_counts.iter().position(|(l, _)| *l == label);
                if method == "countReset" {
                    if let Some(p) = pos {
                        self.console_counts[p].1 = 0;
                    }
                    return Ok(());
                }
                let n = match pos {
                    Some(p) => {
                        self.console_counts[p].1 += 1;
                        self.console_counts[p].1
                    }
                    None => {
                        self.console_counts.push((label.clone(), 1));
                        1
                    }
                };
                format!("{label}: {n}")
            }
            "table" => self.format_args(&args[..args.len().min(1)]),
            _ => return Ok(()),
        };
        self.console_line(&line);
        Ok(())
    }

    /// (0029) A line of `console.log` & co. (the text its arguments made).
    pub(crate) fn console_text(&mut self, method: &str, text: &str) {
        if method == "trace" {
            self.console_line(&format!("Trace: {text}"));
        } else {
            self.console_line(text);
        }
    }

    fn console_line(&mut self, line: &str) {
        let line = crate::utf16::display(line);
        if self.console_indent == 0 {
            self.stdout.push_str(&line);
        } else {
            let pad = " ".repeat(self.console_indent);
            for (i, l) in line.split('\n').enumerate() {
                if i > 0 {
                    self.stdout.push('\n');
                }
                self.stdout.push_str(&pad);
                self.stdout.push_str(l);
            }
        }
        self.stdout.push('\n');
    }
}

impl Vm {
    /// `Object.groupBy(items, f)` / `Map.groupBy(items, f)`.
    pub(super) fn group_by(&mut self, args: Vec<Value>, map: bool) -> Result<()> {
        let mut args = args.into_iter();
        let source = args.next().unwrap_or_default();
        let callback = args.next().unwrap_or_default();
        if matches!(source, Value::Undefined | Value::Null) {
            return Err(ZapcodeError::TypeError(format!("{}.groupBy called on null or undefined", if map { "Map" } else { "Object" })));
        }
        if !super::is_callable(&callback) {
            return Err(ZapcodeError::TypeError(format!("{} is not a function", callback.to_js_string())));
        }
        let items = match &source {
            Value::Generator(_) | Value::Object(_) if super::tasks::script_iterator_fn(&source).is_some() || matches!(source, Value::Generator(_)) => {
                // A script's iterable: collected first (each `next()` a call).
                return self.drive_task(super::Task::collecting(source, None, super::tasks::After::Group(callback, map)), None);
            }
            other => other.iterable_items().ok_or_else(|| super::not_iterable(other, None))?,
        };
        self.start_group(items, callback, map)
    }

    pub(super) fn start_group(&mut self, items: Vec<Value>, callback: Value, map: bool) -> Result<()> {
        let acc = if map { Value::new_map(false) } else { Value::Object(ObjectRef::new(ObjectData::new(IndexMap::new(), Some(Value::Null)))) };
        self.tracker.track_allocation(&self.limits)?;
        let each = super::tasks::Each {
            kind: if map { super::tasks::EachKind::GroupMap } else { super::tasks::EachKind::GroupObj },
            callback,
            this: Value::Undefined,
            items,
            keys: Vec::new(),
            source: Value::Undefined,
            target: None,
            i: 0,
            j: 0,
            acc: Some(acc),
            out: Vec::new(),
            waiting: false,
            reversed: false,
            merge: None,
            typed: None,
            species: None,
            made: None,
            constructing: false,
            typed_proto: None,
        };
        self.drive_task(super::Task::each(each), None)
    }
}

impl Vm {
    /// `structuredClone` of the VM's own kinds of objects (none yet that
    /// need more than their properties).
    pub(super) fn clone_special(&mut self, o: &ObjectRef) -> Result<Option<Value>> {
        // (0026) A regexp (its `lastIndex` 0), an `ArrayBuffer` (its bytes
        // copied), a typed array or `DataView` (of a copy of its buffer).
        let ext = o.borrow().ext().cloned();
        Ok(match ext {
            Some(Ext::RegExp(_)) => Some(self.construct_regexp(&[Value::Object(o.clone())])?),
            Some(Ext::Buffer(b)) => {
                // (0033) A resizable one's clone is resizable as it is.
                let out = super::binary::buffer(b);
                if let (Some(m), Value::Object(r)) = (o.borrow().symbol(crate::value::RESIZABLE).cloned(), &out) {
                    r.borrow_mut().set_symbol(Arc::from(crate::value::RESIZABLE), m);
                }
                Some(out)
            }
            Some(Ext::View { kind, buffer, offset, len }) => {
                let bytes = match &buffer {
                    Value::Object(b) => match b.borrow().ext() {
                        Some(Ext::Buffer(bytes)) => bytes.clone(),
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                Some(super::binary::view(&kind, super::binary::buffer(bytes), offset, len))
            }
            _ => None,
        })
    }
}

/// (0025) The newer built-in constructors (and namespaces' members).
pub(crate) fn is_ext_constructor(name: &str) -> bool {
    matches!(
        name,
        "RegExp" | "WeakMap" | "WeakSet" | "WeakRef" | "FinalizationRegistry" | "ArrayBuffer" | "SharedArrayBuffer" | "DataView" | "TextEncoder" | "TextDecoder" | "URL" | "URLSearchParams" | "Proxy"
    ) || super::binary::is_typed(name)
        || super::intl_vm::is_intl_constructor(name)
}

/// What a newer kind's method did.
pub(crate) enum Called {
    /// A new value.
    Value(Value),
    /// A value that exists already (pushed as it is).
    Existing(Value),
    /// A task (or a frame) was started: it pushes the result.
    Started,
}

/// (0034) A method of `owner`'s (a node path: `URLSearchParams.prototype`).
/// (0036) A `TextDecoder`'s streaming state (a host's private name), and
/// two of node's own symbols of it that streaming changes.
const DECODER_STATE: &str = "\u{2}0\u{2}host\u{2}#decoderState";
const DECODER_FAST: &str = "\u{1}host-td-utf8\u{1}kUTF8FastPath";
const DECODER_HANDLE: &str = "\u{1}host-td-handle\u{1}handle";

fn ext_method(owner: &str, name: &str) -> super::Got {
    super::Got::Value(super::builtin_method(&format!("__ext__@{owner}"), name))
}

fn s(v: impl AsRef<str>) -> Value {
    Value::String(Arc::from(v.as_ref()))
}

impl Vm {
    /// A property of an object of a newer kind (`None`: look further).
    pub(super) fn ext_get(&mut self, o: &ObjectRef, name: &str) -> Result<Option<super::Got>> {
        let ext = match o.borrow().ext() {
            Some(x) => x.clone(),
            None => return Ok(None),
        };
        let ctor = |n: &str| Ok(Some(super::Got::Value(super::builtins::builtin_constructor(n))));
        match &ext {
            Ext::RegExp(re) => {
                if let Some(v) = Vm::regexp_prop(re, name) {
                    return Ok(Some(super::Got::Value(v)));
                }
                match name {
                    "exec" | "test" | "toString" | "compile" => Ok(Some(super::Got::Value(super::builtin_method("__regexp__", name)))),
                    "constructor" => ctor("RegExp"),
                    _ => Ok(None),
                }
            }
            Ext::WeakRef(_) => match name {
                "deref" => Ok(Some(ext_method("WeakRef.prototype", name))),
                "constructor" => ctor("WeakRef"),
                _ => Ok(None),
            },
            Ext::Registry(_) => match name {
                "register" | "unregister" => Ok(Some(ext_method("FinalizationRegistry.prototype", name))),
                "constructor" => ctor("FinalizationRegistry"),
                _ => Ok(None),
            },
            // (0032) A `SharedArrayBuffer`'s (growable up to its `maxByteLength`).
            Ext::Buffer(b) if o.borrow().symbol(crate::value::SHARED).is_some() => {
                let max = o.borrow().symbol(crate::value::SHARED).cloned().unwrap_or_default();
                match name {
                    "byteLength" => Ok(Some(super::Got::Value(Value::Int(b.len() as i64)))),
                    "maxByteLength" => Ok(Some(super::Got::Value(if matches!(max, Value::Int(_)) { max } else { Value::Int(b.len() as i64) }))),
                    "growable" => Ok(Some(super::Got::Value(Value::Bool(matches!(max, Value::Int(_)))))),
                    "slice" | "grow" => Ok(Some(ext_method("SharedArrayBuffer.prototype", name))),
                    "constructor" => ctor("SharedArrayBuffer"),
                    _ => Ok(None),
                }
            }
            Ext::Buffer(b) => match name {
                "byteLength" => Ok(Some(super::Got::Value(Value::Int(b.len() as i64)))),
                // (0033) A resizable one's.
                "maxByteLength" => Ok(Some(super::Got::Value(Value::Int(match o.borrow().symbol(crate::value::RESIZABLE) {
                    Some(Value::Int(m)) if o.borrow().symbol(crate::value::DETACHED).is_none() => *m,
                    _ => b.len() as i64,
                })))),
                "resizable" => Ok(Some(super::Got::Value(Value::Bool(o.borrow().symbol(crate::value::RESIZABLE).is_some())))),
                // (0032) Whether it was transferred.
                "detached" => Ok(Some(super::Got::Value(Value::Bool(o.borrow().symbol(crate::value::DETACHED).is_some())))),
                "slice" | "resize" | "transfer" | "transferToFixedLength" => Ok(Some(ext_method("ArrayBuffer.prototype", name))),
                "constructor" => ctor("ArrayBuffer"),
                _ => Ok(None),
            },
            Ext::View { kind, buffer, .. } => {
                let dv = kind.as_ref() == "DataView";
                let n = if dv { 1 } else { super::binary::elem_size(kind) };
                // (0032) Of a detached buffer: of nothing (a `DataView`'s
                // sizes V8's `TypeError`s). (0033) Out of its (resized)
                // buffer's bounds too; a length-tracking one's what it has.
                let me = Value::Object(o.clone());
                let gone = super::binary::view_out_of_bounds(&me);
                if gone && dv && matches!(name, "byteLength" | "byteOffset") {
                    return Err(super::binary::detached_error(&format!("get DataView.prototype.{name}")));
                }
                let (offset, len) = match super::binary::view_of(&me) {
                    Some((_, _, off, len)) if !gone => (off, len),
                    _ => (0, 0),
                };
                let (offset, len) = (&offset, &len);
                match name {
                    "length" if !dv => Ok(Some(super::Got::Value(Value::Int(*len as i64)))),
                    "byteLength" => Ok(Some(super::Got::Value(Value::Int((*len * n) as i64)))),
                    "byteOffset" => Ok(Some(super::Got::Value(Value::Int(*offset as i64)))),
                    "buffer" => Ok(Some(super::Got::Value(buffer.clone()))),
                    "BYTES_PER_ELEMENT" if !dv => Ok(Some(super::Got::Value(Value::Int(n as i64)))),
                    "constructor" => ctor(kind),
                    _ if !dv && is_index_key(name) => Ok(Some(super::Got::Value(super::binary::get_elem(&Value::Object(o.clone()), name.parse().unwrap_or(usize::MAX)).unwrap_or_default()))),
                    _ if dv && (name.starts_with("get") || name.starts_with("set")) => Ok(Some(ext_method("DataView.prototype", name))),
                    _ if !dv && (super::is_array_method(name) || matches!(name, "set" | "subarray" | "toLocaleString")) => Ok(Some(ext_method("TypedArray.prototype", name))),
                    _ => Ok(None),
                }
            }
            Ext::Encoder => match name {
                "encoding" => Ok(Some(super::Got::Value(s("utf-8")))),
                "encode" | "encodeInto" => Ok(Some(ext_method("TextEncoder.prototype", name))),
                "constructor" => ctor("TextEncoder"),
                _ => Ok(None),
            },
            Ext::Decoder { fatal, ignore_bom } => match name {
                "encoding" => Ok(Some(super::Got::Value(s("utf-8")))),
                "fatal" => Ok(Some(super::Got::Value(Value::Bool(*fatal)))),
                "ignoreBOM" => Ok(Some(super::Got::Value(Value::Bool(*ignore_bom)))),
                "decode" => Ok(Some(ext_method("TextDecoder.prototype", name))),
                "constructor" => ctor("TextDecoder"),
                _ => Ok(None),
            },
            Ext::Url { .. } => match name {
                "searchParams" => Ok(Some(super::Got::Value(super::web::url_params(o)))),
                "toString" | "toJSON" => Ok(Some(ext_method("URL.prototype", name))),
                "constructor" => ctor("URL"),
                _ => Ok(super::web::url_get(o, name).map(super::Got::Value)),
            },
            Ext::Params { pairs, .. } => match name {
                "size" => Ok(Some(super::Got::Value(Value::Int(pairs.len() as i64)))),
                "get" | "getAll" | "has" | "append" | "set" | "delete" | "sort" | "toString" | "keys" | "values" | "entries" | "forEach" => Ok(Some(ext_method("URLSearchParams.prototype", name))),
                "constructor" => ctor("URLSearchParams"),
                _ => Ok(None),
            },
            // (0027) A wrapper (`new String(s)`): its value's properties
            // and methods (called with the value as `this`), its string's
            // characters by index.
            Ext::Boxed(v) => match name {
                "valueOf" => Ok(Some(ext_method("Boxed", name))),
                "toString" if !matches!(v, Value::Int(_) | Value::Float(_)) => Ok(Some(ext_method("Boxed", name))),
                "length" if matches!(v, Value::String(_)) => Ok(Some(super::Got::Value(Value::Int(crate::utf16::len(&v.to_js_string()) as i64)))),
                "constructor" => ctor(super::builtins::boxed_kind(v)),
                k if matches!(v, Value::String(_)) && crate::value::is_index_key(k) => {
                    let Value::String(t) = v else { unreachable!() };
                    let i: usize = k.parse().unwrap_or(usize::MAX);
                    Ok(Some(super::Got::Value(if i < crate::utf16::len(t) { s(crate::utf16::slice(t, i, i + 1)) } else { Value::Undefined })))
                }
                _ => match self.get_property(v, name)? {
                    super::Got::Value(Value::Undefined) => Ok(None),
                    got => Ok(Some(got)),
                },
            },
            Ext::Intl(x) => Ok(self.intl_get(o, x, name).map(super::Got::Value)),
            Ext::Proxy { .. } => Ok(None),
            Ext::Arguments => Ok(None),
            // (0027) `Iterator.prototype`'s methods.
            Ext::Helper(_) => match name {
                n if super::iterhelp::METHODS.contains(&n) => Ok(Some(super::Got::Value(super::builtin_method("__iterproto__", n)))),
                "constructor" => ctor("Iterator"),
                _ => Ok(None),
            },
            // (0026) A timer's methods.
            Ext::Timer { kind, .. } => match name {
                "ref" | "unref" | "hasRef" => Ok(Some(ext_method("Timeout.prototype", name))),
                "refresh" | "close" if *kind != super::timers::Kind::Immediate => Ok(Some(ext_method("Timeout.prototype", name))),
                _ => Ok(None),
            },
        }
    }

    /// A newer kind's method on `this`.
    pub(super) fn ext_call(&mut self, this: Option<Value>, method: &str, args: Vec<Value>) -> Result<Called> {
        let this = this.unwrap_or_default();
        let Value::Object(o) = &this else {
            return Err(ZapcodeError::TypeError(format!("Method {method} called on incompatible receiver {}", this.to_js_string())));
        };
        let ext = match o.borrow().ext() {
            Some(x) => x.clone(),
            None => return Err(ZapcodeError::TypeError(format!("Method {method} called on incompatible receiver {}", self.object_tag(o)))),
        };
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        Ok(match ext {
            Ext::Arguments => return Err(ZapcodeError::TypeError(format!("arguments.{method} is not a function"))),
            // (0026) A timer's methods.
            Ext::Timer { id, kind } => match self.timer_method(&this, id, kind, method)? {
                Some(v) => Called::Existing(v),
                None => Called::Started,
            },
            Ext::WeakRef(t) => Called::Existing(t),
            Ext::Registry(_) => Called::Value(Value::Undefined),
            // (0033) A resizable one's `resize(n)`.
            Ext::Buffer(_) if method == "resize" && o.borrow().symbol(crate::value::RESIZABLE).is_some() => {
                if super::binary::is_detached(&this) {
                    return Err(super::binary::detached_error("ArrayBuffer.prototype.resize"));
                }
                self.tracker.check_alloc_request(arg(0).to_number().max(0.0) as usize, &self.limits)?;
                super::binary::resize(&this, &arg(0))?;
                Called::Value(Value::Undefined)
            }
            // (0031) A buffer that can't grow (no `maxByteLength` here).
            Ext::Buffer(_) if method == "resize" => return Err(ZapcodeError::TypeError("Method ArrayBuffer.prototype.resize called on incompatible receiver #<ArrayBuffer>".to_string())),
            // (0031) `transfer(n)`: its bytes (cut or padded to `n`) in a new
            // buffer, this one left empty.
            // (0032) A `SharedArrayBuffer`'s `grow(n)` (not past its
            // `maxByteLength`, not smaller) and `slice`.
            Ext::Buffer(b) if o.borrow().symbol(crate::value::SHARED).is_some() && method == "grow" => {
                let max = match o.borrow().symbol(crate::value::SHARED).cloned() {
                    Some(Value::Int(m)) => m as usize,
                    _ => return Err(ZapcodeError::TypeError(format!("Method SharedArrayBuffer.prototype.grow called on incompatible receiver {}", self.object_tag(o)))),
                };
                let n = arg(0).to_number();
                if !(n >= 0.0) || n as usize > max || (n as usize) < b.len() {
                    return Err(ZapcodeError::RangeError("Invalid length parameter".to_string()));
                }
                self.tracker.check_alloc_request(n as usize, &self.limits)?;
                if let Some(Ext::Buffer(bytes)) = o.borrow_mut().ext_mut() {
                    bytes.resize(n as usize, 0);
                }
                Called::Value(Value::Undefined)
            }
            Ext::Buffer(b) if o.borrow().symbol(crate::value::SHARED).is_some() && method == "slice" => {
                let len = b.len();
                let rel = |v: Value, d: usize| -> usize {
                    if matches!(v, Value::Undefined) {
                        return d;
                    }
                    let n = v.to_number().trunc();
                    let n = if n.is_nan() { 0.0 } else { n };
                    (if n < 0.0 { (len as f64 + n).max(0.0) } else { n.min(len as f64) }) as usize
                };
                let (a, z) = (rel(arg(0), 0), rel(arg(1), len));
                Called::Value(super::binary::shared(b.get(a..z.max(a)).map(<[u8]>::to_vec).unwrap_or_default(), None))
            }
            // (0032) A detached one's methods are V8's `TypeError`s.
            Ext::Buffer(_) if super::binary::is_detached(&this) => return Err(super::binary::detached_error(&format!("ArrayBuffer.prototype.{method}"))),
            Ext::Buffer(mut b) if matches!(method, "transfer" | "transferToFixedLength") => {
                let n = match arg(0) {
                    Value::Undefined => b.len(),
                    v => {
                        let n = v.to_number();
                        if !(n >= 0.0 && n <= 9007199254740991.0) {
                            return Err(ZapcodeError::RangeError("Invalid array buffer length".to_string()));
                        }
                        n as usize
                    }
                };
                // (0033) A resizable one's `transfer` is resizable as it was.
                let max = match o.borrow().symbol(crate::value::RESIZABLE) {
                    Some(Value::Int(m)) if method == "transfer" => Some(*m),
                    _ => None,
                };
                if max.is_some_and(|m| n as i64 > m) {
                    return Err(ZapcodeError::RangeError("Invalid array buffer length".to_string()));
                }
                self.tracker.check_alloc_request(n, &self.limits)?;
                b.resize(n, 0);
                // (0032) This one detached.
                super::binary::detach(&this);
                let out = super::binary::buffer(b);
                if let (Some(m), Value::Object(r)) = (max, &out) {
                    r.borrow_mut().set_symbol(Arc::from(crate::value::RESIZABLE), Value::Int(m));
                }
                Called::Value(out)
            }
            Ext::Buffer(b) => {
                let len = b.len();
                let rel = |v: Value, d: usize| -> usize {
                    if matches!(v, Value::Undefined) {
                        return d;
                    }
                    let n = v.to_number().trunc();
                    let n = if n.is_nan() { 0.0 } else { n };
                    (if n < 0.0 { (len as f64 + n).max(0.0) } else { n.min(len as f64) }) as usize
                };
                let (a, z) = (rel(arg(0), 0), rel(arg(1), len));
                Called::Value(super::binary::buffer(b.get(a..z.max(a)).map(<[u8]>::to_vec).unwrap_or_default()))
            }
            Ext::View { kind, .. } if kind.as_ref() == "DataView" => Called::Value(super::binary::dataview_call(&this, method, &args)?.unwrap_or_default()),
            // (0032) A typed array of a detached buffer: V8's `TypeError`.
            // (0033) Or one out of its resized buffer's bounds.
            Ext::View { .. } if super::binary::view_out_of_bounds(&this) => {
                // (0033) A comparator that is no function first, as V8's.
                if matches!(method, "sort" | "toSorted") && !matches!(arg(0), Value::Undefined) && !super::is_callable(&arg(0)) {
                    return Err(ZapcodeError::TypeError(format!("The comparison function must be either a function or undefined: {}", arg(0).to_js_string())));
                }
                return Err(super::binary::detached_error(&match method {
                    "subarray" => "Construct".to_string(),
                    "toString" => "%TypedArray%.prototype.join".to_string(),
                    "@@iterator" => "%TypedArray%.prototype.values".to_string(),
                    m => format!("%TypedArray%.prototype.{m}"),
                }))
            }
            Ext::View { kind, buffer, .. } => {
                // (0033) As long as it is now (a length-tracking one's).
                let (offset, len) = super::binary::view_of(&this).map_or((0, 0), |v| (v.2, v.3));
                return self.typed_call(&this, &kind, &buffer, offset, len, method, args);
            }
            Ext::Encoder => match method {
                "encode" => Called::Value(super::binary::encode_utf8(&match arg(0) {
                    Value::Undefined => String::new(),
                    v => v.to_js_string(),
                })),
                _ => {
                    // `encodeInto(s, bytes)`: as much as fits.
                    let src = arg(0).to_js_string();
                    let dst = arg(1);
                    // (0031) Into a `Uint8Array` only, as node's.
                    if !matches!(super::binary::view_of(&dst), Some((k, ..)) if k.as_ref() == "Uint8Array") {
                        return Err(super::builtins::host_error("TypeError", &format!("The \"dest\" argument must be an instance of Uint8Array. Received {}", super::builtins::specific_type(&dst)), Some("ERR_INVALID_ARG_TYPE"), true, &["TextEncoder.encodeInto (node:internal/encoding:360:13)"]));
                    }
                    let cap = super::binary::view_of(&dst).map_or(0, |v| v.3);
                    let mut read = 0;
                    let mut written = 0;
                    for c in crate::utf16::display(&src).chars() {
                        let mut buf = [0u8; 4];
                        let enc = c.encode_utf8(&mut buf);
                        if written + enc.len() > cap {
                            break;
                        }
                        for b in enc.bytes() {
                            super::binary::set_elem(&dst, written, &Value::Int(b as i64))?;
                            written += 1;
                        }
                        read += c.len_utf16();
                    }
                    let mut m = IndexMap::new();
                    m.insert(Arc::from("read"), Value::Int(read as i64));
                    m.insert(Arc::from("written"), Value::Int(written as i64));
                    Called::Value(Value::object(m))
                }
            },
            // (0031) Its errors as node's (code, frame).
            // (0036) Streaming (`{ stream: true }`): an incomplete sequence at
            // the end waits for the next call's bytes, the BOM is the stream's
            // first only (the WHATWG decoder's state, kept on it).
            Ext::Decoder { fatal, ignore_bom } => {
                let node_err = |e: ZapcodeError| match e {
                    ZapcodeError::TypeError(m) => super::builtins::host_error("TypeError", &m, Some(if m.starts_with("The encoded") { "ERR_ENCODING_INVALID_ENCODED_DATA" } else { "ERR_INVALID_ARG_TYPE" }), false, &["TextDecoder.decode (node:internal/encoding:449:16)"]),
                    e => e,
                };
                let input = super::binary::decode_input(&arg(0)).map_err(node_err)?;
                let stream = matches!(arg(1), Value::Object(opts) if opts.borrow().get("stream").is_some_and(Value::is_truthy));
                let state = o.borrow().symbol(DECODER_STATE).cloned();
                let (mut pending, mut bom_seen, streaming) = match &state {
                    Some(Value::Array(a)) => (
                        match a.get(0) {
                            Some(Value::Array(p)) => p.to_vec().iter().map(|x| x.to_number() as u8).collect::<Vec<u8>>(),
                            _ => Vec::new(),
                        },
                        a.get(1).is_some_and(|x| x.is_truthy()),
                        a.get(2).is_some_and(|x| x.is_truthy()),
                    ),
                    _ => (Vec::new(), false, false),
                };
                if !streaming {
                    pending.clear();
                    bom_seen = false;
                }
                pending.extend(input);
                let cut = if stream { super::binary::utf8_complete(&pending) } else { pending.len() };
                let rest = pending.split_off(cut);
                let mut text = super::binary::decode_utf8_bytes(&pending, fatal).map_err(node_err)?;
                if !text.is_empty() {
                    if !ignore_bom && !bom_seen && text.starts_with('\u{FEFF}') {
                        text = text['\u{FEFF}'.len_utf8()..].to_string();
                    }
                    bom_seen = true;
                }
                let kept = Value::array(vec![Value::array(rest.iter().map(|&x| Value::Int(i64::from(x))).collect()), Value::Bool(bom_seen), Value::Bool(stream)]);
                let mut b = o.borrow_mut();
                b.set_symbol(Arc::from(DECODER_STATE), kept);
                // node's own: its fast path gone once it streams, a converter made.
                if stream && matches!(b.symbol(DECODER_FAST), Some(Value::Bool(true))) {
                    b.set_symbol(Arc::from(DECODER_FAST), Value::Bool(false));
                    b.set_symbol(Arc::from(DECODER_HANDLE), Value::Object(ObjectRef::new(crate::value::ObjectData::new(IndexMap::new(), Some(super::builtins::builtin_proto("Converter.prototype"))))));
                }
                drop(b);
                Called::Value(s(text))
            }
            Ext::Url { href, .. } => Called::Value(s(href)),
            Ext::Params { pairs, .. } if method == "forEach" => {
                let f = arg(0);
                if !super::is_callable(&f) {
                    return Err(ZapcodeError::TypeError(format!("{} is not a function", f.to_js_string())));
                }
                let each = super::tasks::Each {
                    kind: super::tasks::EachKind::Entries,
                    callback: f,
                    this: arg(1),
                    items: pairs.iter().map(|(_, v)| s(v)).collect(),
                    keys: pairs.iter().map(|(k, _)| s(k)).collect(),
                    source: this.clone(),
                    target: None,
                    i: 0,
                    j: 0,
                    acc: None,
                    out: Vec::new(),
                    waiting: false,
                    reversed: false,
                    merge: None,
                    typed: None,
                    species: None,
                    made: None,
                    constructing: false,
                    typed_proto: None,
                };
                self.drive_task(super::Task::each(each), None)?;
                Called::Started
            }
            Ext::Params { .. } => Called::Value(super::web::params_call(o, method, &args).unwrap_or_default()),
            Ext::Boxed(v) => Called::Existing(if method == "toString" { s(v.to_js_string()) } else { v }),

            Ext::RegExp(_) => Called::Value(self.regexp_method(Some(this.clone()), method, &args)?.unwrap_or_default()),
            Ext::Proxy { .. } | Ext::Intl(_) | Ext::Helper(_) => return Err(ZapcodeError::TypeError(format!("{method} is not a function"))),
        })
    }

    /// A typed array's method.
    #[allow(clippy::too_many_arguments)]
    fn typed_call(&mut self, this: &Value, kind: &Arc<str>, buffer: &Value, offset: usize, len: usize, method: &str, args: Vec<Value>) -> Result<Called> {
        // (0027) What `map`, `filter`, `slice` and `subarray` make is of the
        // subclass `this` is an instance of (`TypedArraySpeciesCreate`).
        let species = if matches!(method, "map" | "filter" | "slice" | "subarray") { super::subclass::typed_species(this) } else { None };
        // (0028) Of a script's subclass: as the specification has it, its
        // own constructor (or species) making the result.
        if species.is_some() {
            self.typed_generic(method, kind, this.clone(), args)?;
            return Ok(Called::Started);
        }
        if species.is_some() && matches!(method, "map" | "filter") {
            self.pending_typed_proto = species.clone();
        }
        let r = self.typed_call_inner(this, kind, buffer, offset, len, method, args);
        self.pending_typed_proto = None;
        match (r?, species) {
            (Called::Value(v), Some(p)) => {
                super::subclass::set_typed_proto(&v, &p);
                Ok(Called::Value(v))
            }
            (r, _) => Ok(r),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn typed_call_inner(&mut self, this: &Value, kind: &Arc<str>, buffer: &Value, offset: usize, len: usize, method: &str, args: Vec<Value>) -> Result<Called> {
        let items = super::binary::typed_items(this).unwrap_or_default();
        let n = super::binary::elem_size(kind);
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        let rel = |v: Value, d: usize| -> usize {
            if matches!(v, Value::Undefined) {
                return d;
            }
            let x = v.to_number().trunc();
            let x = if x.is_nan() { 0.0 } else { x };
            (if x < 0.0 { (len as f64 + x).max(0.0) } else { x.min(len as f64) }) as usize
        };
        let write_all = |vals: &[Value]| -> Result<()> {
            for (i, v) in vals.iter().enumerate() {
                super::binary::set_elem(this, i, v)?;
            }
            Ok(())
        };
        Ok(match method {
            "subarray" => {
                let (a, z) = (rel(arg(0), 0), rel(arg(1), len));
                // (0033) Of a length-tracking one to its end: tracking too.
                let count = if super::binary::view_tracks(this) && matches!(arg(1), Value::Undefined) { super::binary::TRACK } else { z.saturating_sub(a) };
                Called::Value(super::binary::view(kind, buffer.clone(), offset + a * n, count))
            }
            "slice" => {
                let (a, z) = (rel(arg(0), 0), rel(arg(1), len));
                Called::Value(super::binary::typed_of(kind, items.get(a..z.max(a)).unwrap_or(&[]))?)
            }
            "set" => {
                let src = super::binary::typed_items(&arg(0)).or_else(|| arg(0).iterable_items()).unwrap_or_default();
                let at = arg(1).to_number();
                let at = if at.is_nan() { 0 } else { at as usize };
                if at + src.len() > len {
                    return Err(ZapcodeError::RangeError("offset is out of bounds".to_string()));
                }
                for (i, v) in src.iter().enumerate() {
                    super::binary::set_elem(this, at + i, v)?;
                }
                Called::Value(Value::Undefined)
            }
            "fill" => {
                let (a, z) = (rel(arg(1), 0), rel(arg(2), len));
                for i in a..z {
                    super::binary::set_elem(this, i, &arg(0))?;
                }
                Called::Existing(this.clone())
            }
            "reverse" => {
                let mut r = items;
                r.reverse();
                write_all(&r)?;
                Called::Existing(this.clone())
            }
            "toReversed" => {
                let mut r = items;
                r.reverse();
                Called::Value(super::binary::typed_of(kind, &r)?)
            }
            "sort" | "toSorted" if matches!(arg(0), Value::Undefined) => {
                let mut r = items;
                r.sort_by(|a, b| match (a, b) {
                    (Value::BigInt(x), Value::BigInt(y)) => x.cmp(y),
                    _ => {
                        let (x, y) = (a.to_number(), b.to_number());
                        match (x.is_nan(), y.is_nan()) {
                            (true, true) => std::cmp::Ordering::Equal,
                            (true, false) => std::cmp::Ordering::Greater,
                            (false, true) => std::cmp::Ordering::Less,
                            _ if x == 0.0 && y == 0.0 => (y.is_sign_negative()).cmp(&x.is_sign_negative()),
                            _ => x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal),
                        }
                    }
                });
                if method == "sort" {
                    write_all(&r)?;
                    Called::Existing(this.clone())
                } else {
                    Called::Value(super::binary::typed_of(kind, &r)?)
                }
            }
            "with" => {
                let i = arg(0).to_number().trunc();
                let i = if i < 0.0 { len as f64 + i } else { i };
                if !(0.0..len as f64).contains(&i) {
                    return Err(ZapcodeError::RangeError("Invalid typed array index".to_string()));
                }
                let mut r = items;
                r[i as usize] = arg(1);
                Called::Value(super::binary::typed_of(kind, &r)?)
            }
            "copyWithin" => {
                let (t, a, z) = (rel(arg(0), 0), rel(arg(1), 0), rel(arg(2), len));
                let chunk: Vec<Value> = items.get(a..z.max(a)).unwrap_or(&[]).to_vec();
                for (k, v) in chunk.iter().enumerate() {
                    if t + k < len {
                        super::binary::set_elem(this, t + k, v)?;
                    }
                }
                Called::Existing(this.clone())
            }
            "join" | "indexOf" | "lastIndexOf" | "includes" | "at" | "toString" | "toLocaleString" | "keys" | "values" | "entries" | "@@iterator" => {
                let m = match method {
                    "toLocaleString" => "join",
                    "@@iterator" => "values",
                    m => m,
                };
                match m {
                    "keys" => Called::Value(Value::iterator(Value::array(items), crate::value::IterKind::Keys)),
                    "values" => Called::Value(Value::iterator(Value::array(items), crate::value::IterKind::Values)),
                    "entries" => Called::Value(Value::iterator(Value::array(items), crate::value::IterKind::Entries)),
                    _ => Called::Value(super::builtins::call_builtin(&Value::array(items), m, &args, &mut self.stdout, &self.tracker, &self.limits)?.unwrap_or_default()),
                }
            }
            // The callback methods: as an array's, the result made a typed
            // array (`map`, `filter`), or written back (`sort`).
            "forEach" | "map" | "filter" | "reduce" | "reduceRight" | "find" | "findIndex" | "findLast" | "findLastIndex" | "some" | "every" | "sort" | "toSorted" => {
                let back = match method {
                    "map" | "filter" | "toSorted" => Some((kind.clone(), None)),
                    "sort" => Some((kind.clone(), Some(this.clone()))),
                    _ => None,
                };
                self.pending_typed = back;
                let r = self.execute_array_callback_method(items, None, method, args);
                let back = self.pending_typed.take();
                match r? {
                    Some(v) => match (back, v) {
                        (Some((k, None)), Value::Array(a)) => Called::Value(super::binary::typed_of(&k, &a.to_vec())?),
                        (Some((_, Some(t))), Value::Array(a)) => {
                            write_all(&a.to_vec())?;
                            Called::Existing(t)
                        }
                        (_, v) => Called::Value(v),
                    },
                    None => Called::Started,
                }
            }
            _ => return Err(ZapcodeError::TypeError(format!("{kind}.prototype.{method} is not a function"))),
        })
    }

    /// `new X(…)` of a newer kind (`None`: it started a task).
    pub(super) fn construct_ext(&mut self, name: &str, args: Vec<Value>) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        let made = |x: Ext| Value::Object(ObjectRef::new(ObjectData::with_kind(IndexMap::new(), crate::value::ObjectKind::Ext(Box::new(x)))));
        self.tracker.track_allocation(&self.limits)?;
        Ok(Some(match name {
            "RegExp" => self.construct_regexp(&args)?,
            "WeakMap" | "WeakSet" => {
                let is_set = name == "WeakSet";
                let m = Value::new_map(is_set);
                let Value::Map(mr) = &m else { unreachable!() };
                mr.borrow_mut().weak = true;
                for item in match arg(0) {
                    Value::Undefined | Value::Null => Vec::new(),
                    v => v.iterable_items().ok_or_else(|| super::not_iterable(&v, None))?,
                } {
                    let (k, v) = if is_set {
                        (item, Value::Undefined)
                    } else {
                        let kv = item.iterable_items().unwrap_or_default();
                        (kv.first().cloned().unwrap_or_default(), kv.get(1).cloned().unwrap_or_default())
                    };
                    weak_key(&k, is_set)?;
                    let old = mr.borrow_mut().insert(k, v);
                    drop(old);
                }
                m
            }
            "WeakRef" => {
                let t = arg(0);
                if !matches!(t, Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_)) {
                    return Err(ZapcodeError::TypeError("WeakRef: invalid target".to_string()));
                }
                made(Ext::WeakRef(t))
            }
            "FinalizationRegistry" => {
                if !super::is_callable(&arg(0)) {
                    return Err(ZapcodeError::TypeError("FinalizationRegistry: cleanup must be callable".to_string()));
                }
                made(Ext::Registry(arg(0)))
            }
            "ArrayBuffer" => super::binary::construct_buffer(&args)?,
            "SharedArrayBuffer" => super::binary::construct_shared(&args)?,
            "DataView" => super::binary::construct_dataview(&args)?,
            k if super::binary::is_typed(k) => super::binary::construct_typed(k, &args)?,
            // (0036) With node's own `Symbol(encoder)` (`this[kEncoder] = true`).
            "TextEncoder" => {
                let v = made(Ext::Encoder);
                if let Value::Object(o) = &v {
                    let old = o.borrow_mut().set_symbol(Arc::from("\u{1}host-encoder\u{1}encoder"), Value::Bool(true));
                    drop(old);
                }
                v
            }
            "TextDecoder" => {
                let label = match arg(0) {
                    Value::Undefined => "utf-8".to_string(),
                    v => v.to_js_string().to_ascii_lowercase(),
                };
                if !matches!(label.trim(), "utf-8" | "utf8" | "unicode-1-1-utf-8") {
                    return Err(super::builtins::host_error("RangeError", &format!("The \"{label}\" encoding is not supported"), Some("ERR_ENCODING_NOT_SUPPORTED"), true, &["new TextDecoder (node:internal/encoding:409:15)"]));
                }
                let opt = |k: &str| match arg(1) {
                    Value::Object(o) => o.borrow().get(k).is_some_and(Value::is_truthy),
                    _ => false,
                };
                // (0036) With node's own symbols, as its constructor sets them.
                let v = made(Ext::Decoder { fatal: opt("fatal"), ignore_bom: opt("ignoreBOM") });
                if let Value::Object(o) = &v {
                    let mut b = o.borrow_mut();
                    let flags = (if opt("fatal") { 2 } else { 0 }) | (if opt("ignoreBOM") { 4 } else { 0 });
                    for (k, x) in [
                        ("\u{1}host-td-decoder\u{1}decoder", Value::Bool(true)),
                        ("\u{1}host-td-flags\u{1}flags", Value::Int(flags)),
                        ("\u{1}host-td-encoding\u{1}encoding", s("utf-8")),
                        ("\u{1}host-td-ignorebom\u{1}kIgnoreBOM", Value::Bool(opt("ignoreBOM"))),
                        ("\u{1}host-td-fatal\u{1}kFatal", Value::Bool(opt("fatal"))),
                        (DECODER_FAST, Value::Bool(true)),
                        ("\u{1}host-td-1252\u{1}kWindows1252FastPath", Value::Bool(false)),
                        (DECODER_HANDLE, Value::Undefined),
                    ] {
                        let old = b.set_symbol(Arc::from(k), x);
                        drop(old);
                    }
                }
                v
            }
            "URL" => super::web::construct_url(&args)?,
            "URLSearchParams" => super::web::construct_params(&args)?,
            "Proxy" => {
                let (t, h) = (arg(0), arg(1));
                if !matches!(t, Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_)) || !matches!(h, Value::Object(_)) {
                    return Err(ZapcodeError::TypeError("Cannot create proxy with a non-object as target or handler".to_string()));
                }
                made(Ext::Proxy { target: t, handler: Some(h) })
            }
            n if super::intl_vm::is_intl_constructor(n) => return self.construct_intl(n, args),
            other => return Err(ZapcodeError::TypeError(format!("{other} is not a constructor"))),
        }))
    }
}

/// What a `WeakMap`/`WeakSet` takes as a key: an object.
pub(super) fn weak_key(k: &Value, is_set: bool) -> Result<()> {
    if matches!(k, Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_) | Value::Generator(_)) {
        return Ok(());
    }
    Err(ZapcodeError::TypeError(format!("Invalid value used {}", if is_set { "in weak set" } else { "as weak map key" })))
}

impl Vm {
    /// Whether `object.method` is a static of a newer kind or namespace.
    pub(super) fn has_ext_static(&self, object: &str, method: &str) -> bool {
        match object {
            "Reflect" => true,
            "Proxy" => method == "revocable",
            "URL" => matches!(method, "canParse" | "parse"),
            "ArrayBuffer" => method == "isView",
            // (0032) `Atomics`' functions.
            "Atomics" => true,
            "Intl" => true,
            "globalThis" => false,
            o if super::binary::is_typed(o) => matches!(method, "from" | "of"),
            o if super::intl_vm::is_intl_constructor(o) => method == "supportedLocalesOf",
            _ => false,
        }
    }

    /// A static of a newer kind or namespace (`None`: it pushed its result,
    /// or started what will).
    pub(super) fn ext_static(&mut self, object: &str, method: &str, args: Vec<Value>) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        let need_object = |v: &Value, m: &str| -> Result<()> {
            if matches!(v, Value::Object(_) | Value::Array(_) | Value::Function(_) | Value::Map(_) | Value::Generator(_)) {
                Ok(())
            } else {
                Err(ZapcodeError::TypeError(format!("Reflect.{m} called on non-object")))
            }
        };
        Ok(Some(match (object, method) {
            ("Reflect", "get") => {
                need_object(&arg(0), method)?;
                // (0028) A receiver: a getter's `this`, a `get` trap's receiver.
                if let Some(r) = args.get(2).filter(|r| !r.strict_eq(&arg(0))) {
                    let key = if matches!(arg(1), Value::Symbol(_)) { arg(1) } else { Value::String(Arc::from(arg(1).to_js_string().as_str())) };
                    if let Some((target, handler)) = proxy_of(&arg(0)) {
                        let handler = handler.ok_or_else(|| revoked("get"))?;
                        if let Some(t) = trap(&handler, "get") {
                            self.call_getter(bound_call(super::builtin_method("__proxy__", "get"), handler, vec![t, target, key, r.clone()]), r.clone())?;
                            return Ok(None);
                        }
                    } else if let Value::Object(o) = arg(0) {
                        let found = match &key {
                            Value::Symbol(sym) => super::lookup_symbol_found(&o, sym),
                            k => super::lookup(&o, &k.to_js_string()),
                        };
                        if let super::Found::Accessor(a) = found {
                            match a.get {
                                Some(g) => self.call_getter(g, r.clone())?,
                                None => self.push(Value::Undefined)?,
                            }
                            return Ok(None);
                        }
                        // (0033) A built-in prototype's getter (`buffer`,
                        // `byteLength`, `size`, …): the receiver's.
                        if let (Some(name), Value::String(k)) = (super::builtins::builtin_name(&arg(0)).filter(|n| n.ends_with(".prototype")), &key) {
                            let typed = super::binary::is_typed(name.trim_end_matches(".prototype"));
                            if (super::reflect::member_getter(&name, k) || (typed && super::reflect::member_getter("TypedArray.prototype", k))) && matches!(r, Value::Object(_) | Value::Map(_) | Value::Array(_)) {
                                self.push(r.clone())?;
                                self.push(key.clone())?;
                                self.op_get_index()?;
                                return Ok(None);
                            }
                        }
                    }
                }
                self.push(arg(0))?;
                self.push(arg(1))?;
                self.op_get_index()?;
                return Ok(None);
            }
            // (0026) A proxy's trap: what it says (no error for `false`).
            ("Reflect", "deleteProperty" | "set") if matches!(proxy_of(&arg(0)), Some((_, Some(h))) if trap(&h, method).is_some()) => {
                let Some((target, Some(h))) = proxy_of(&arg(0)) else { unreachable!() };
                let f = trap(&h, method).unwrap_or_default();
                let key = if matches!(arg(1), Value::Symbol(_)) { arg(1) } else { Value::String(Arc::from(arg(1).to_js_string().as_str())) };
                let call_args = if method == "set" { vec![target.clone(), key.clone(), arg(2), args.get(3).cloned().unwrap_or_else(|| arg(0))] } else { vec![target.clone(), key.clone()] };
                let trapped = if method == "set" { super::proxy::Trapped::Set { strict: false } } else { super::proxy::Trapped::Delete { strict: false } };
                self.drive_task(super::proxy::Checked::task(super::tasks::Pending::new(f, h, call_args), trapped, target, key, arg(2), Some(Value::Bool(true))), None)?;
                return Ok(None);
            }
            ("Reflect", "set") => {
                need_object(&arg(0), method)?;
                // (0028) A proxy receiver: its own property through its traps.
                if let Some(r) = args.get(3) {
                    let key = if matches!(arg(1), Value::Symbol(_)) { arg(1) } else { Value::String(Arc::from(arg(1).to_js_string().as_str())) };
                    if self.reflect_set_on_receiver(&arg(0), key, arg(2), r)? {
                        return Ok(None);
                    }
                }
                match arg(0) {
                    Value::Object(o) => {
                        let k = match arg(1) {
                            Value::Symbol(sym) => {
                                let old = o.borrow_mut().set_symbol(sym, arg(2));
                                drop(old);
                                return Ok(Some(Value::Bool(true)));
                            }
                            k => Arc::from(k.to_js_string().as_str()),
                        };
                        match self.assign(&o, k, arg(2)) {
                            Ok(None) => Value::Bool(true),
                            Ok(Some(call)) => {
                                self.drive_task(super::Task::call(call, vec![Value::Bool(true)]), None)?;
                                return Ok(None);
                            }
                            Err(ZapcodeError::TypeError(_)) => Value::Bool(false),
                            Err(e) => return Err(e),
                        }
                    }
                    Value::Array(a) => {
                        self.array_set(&a, &arg(1), arg(2), Value::Bool(true))?;
                        return Ok(None);
                    }
                    // (0032) As an object's (a setter is called).
                    Value::Function(f) => match self.assign_fn(&f, arg(1), arg(2)) {
                        Ok(None) => Value::Bool(true),
                        Ok(Some(call)) => return self.drive_task(super::Task::call(call, vec![Value::Bool(true)]), None).map(|_| None),
                        Err(ZapcodeError::TypeError(_)) => Value::Bool(false),
                        Err(e) => return Err(e),
                    },
                    _ => Value::Bool(false),
                }
            }
            ("Reflect", "has") => {
                need_object(&arg(0), method)?;
                self.push(arg(1))?;
                self.push(arg(0))?;
                self.op_in()?;
                return Ok(None);
            }
            ("Reflect", "deleteProperty") => {
                need_object(&arg(0), method)?;
                self.push(arg(0))?;
                self.push(arg(1))?;
                self.op_0024(super::Instruction::DeleteProperty)?;
                return Ok(None);
            }
            ("Reflect", "ownKeys") => {
                need_object(&arg(0), method)?;
                let mut keys: Vec<Value> = match arg(0) {
                    Value::Object(o) => {
                        // (0036) A typed array's indices first.
                        let mut k: Vec<Value> = super::binary::typed_keys(&arg(0));
                        let b = o.borrow();
                        k.extend(b.iter().map(|(k, _)| Value::String(k.clone())));
                        k.extend(b.own_symbols().into_iter().map(Value::Symbol));
                        k
                    }
                    v => {
                        let mut k = match super::builtins::call_global_method("Object", "getOwnPropertyNames", &[v.clone()], &mut self.stdout, &self.tracker, &self.limits)? {
                            Some(Value::Array(a)) => a.to_vec(),
                            _ => Vec::new(),
                        };
                        // (0035) An array's, a Set's or Map's own symbols too.
                        if matches!(v, Value::Map(_) | Value::Array(_)) {
                            if let Some(h) = super::subclass::holder(&v, false) {
                                k.extend(h.borrow().own_symbols().into_iter().map(Value::Symbol));
                            }
                        }
                        k
                    }
                };
                keys.dedup_by(|a, b| a.strict_eq(b));
                Value::array(keys)
            }
            ("Reflect", "getOwnPropertyDescriptor") => {
                need_object(&arg(0), method)?;
                super::objects::descriptor(&arg(0), &arg(1))
            }
            ("Reflect", "defineProperty") => {
                need_object(&arg(0), method)?;
                match super::objects::define_property(&arg(0), &arg(1), &arg(2)) {
                    Ok(()) => Value::Bool(true),
                    Err(ZapcodeError::TypeError(m)) if m.starts_with("Cannot") => Value::Bool(false),
                    Err(e) => return Err(e),
                }
            }
            ("Reflect", "getPrototypeOf") => {
                need_object(&arg(0), method)?;
                super::builtins::proto_value(&arg(0))
            }
            ("Reflect", "setPrototypeOf") => {
                need_object(&arg(0), method)?;
                match arg(0) {
                    Value::Object(o) => Value::Bool(super::builtins::set_proto(&o, &arg(1)).is_ok()),
                    _ => Value::Bool(false),
                }
            }
            ("Reflect", "isExtensible") => Value::Bool(!super::objects::is_closed(&arg(0), 1)),
            ("Reflect", "preventExtensions") => {
                super::objects::close(&arg(0), 1);
                Value::Bool(true)
            }
            ("Reflect", "apply") => {
                let f = arg(0);
                let list = match arg(2) {
                    Value::Array(a) => a.to_vec(),
                    v @ (Value::Object(_) | Value::Function(_)) => super::array_like(&v),
                    v => v.iterable_items().ok_or_else(|| ZapcodeError::TypeError("CreateListFromArrayLike called on non-object".to_string()))?,
                };
                let this = arg(1);
                self.last_receiver = (!matches!(this, Value::Undefined)).then_some(this);
                self.last_receiver_source = None;
                self.call_value(f, list)?;
                return Ok(None);
            }
            ("Reflect", "construct") => {
                let list = match arg(1) {
                    Value::Array(a) => a.to_vec(),
                    v @ (Value::Object(_) | Value::Function(_)) => super::array_like(&v),
                    v => v.iterable_items().ok_or_else(|| ZapcodeError::TypeError("CreateListFromArrayLike called on non-object".to_string()))?,
                };
                // (0033) A `newTarget` other than a plain function target:
                // an object of its `prototype`, the function called on it
                // (what it gives unless that is an object of its own).
                let nt = arg(2);
                if let (Value::Function(f), true) = (arg(0), args.len() > 2 && !nt.strict_eq(&arg(0)) && matches!(nt, Value::Function(_) | Value::Object(_))) {
                    let func = &self.program.functions[f.func_id().0];
                    if !func.is_arrow && !func.is_method && !func.is_async && !func.is_generator {
                        let proto = self.read_property(&nt, "prototype")?;
                        let obj = ObjectRef::from(IndexMap::new());
                        if matches!(proto, Value::Object(_) | Value::Null) {
                            super::builtins::set_proto(&obj, &proto)?;
                        }
                        let this = Value::Object(obj);
                        self.drive_task(super::Task::call(super::tasks::Pending::new(arg(0), this.clone(), list), vec![this]), None)?;
                        return Ok(None);
                    }
                }
                let n = list.len();
                self.push(arg(0))?;
                for v in list {
                    self.push(v)?;
                }
                self.op_construct(n, None)?;
                return Ok(None);
            }
            ("Reflect", m) => return Err(ZapcodeError::TypeError(format!("Reflect.{m} is not a function"))),
            ("Proxy", "revocable") => {
                let p = self.construct_ext("Proxy", args)?.unwrap_or_default();
                let revoke = Value::Object(ObjectRef::new(ObjectData::with_kind(
                    IndexMap::new(),
                    crate::value::ObjectKind::Bound(Box::new(crate::value::Bound::new(super::builtin_method("__revoke__", "revoke"), p.clone(), Vec::new()))),
                )));
                let mut m = IndexMap::new();
                m.insert(Arc::from("proxy"), p);
                m.insert(Arc::from("revoke"), revoke);
                Value::object(m)
            }
            ("URL", "canParse") => {
                let base = match arg(1) {
                    Value::Undefined => None,
                    b => Some(b.to_js_string()),
                };
                Value::Bool(super::web::parse(&arg(0).to_js_string(), base.as_deref()).is_some())
            }
            ("URL", "parse") => match super::web::construct_url(&args) {
                Ok(v) => v,
                Err(_) => Value::Null,
            },
            ("ArrayBuffer", "isView") => Value::Bool(super::binary::view_of(&arg(0)).is_some()),
            // (0033) The run's own waiters.
            ("Atomics", m @ ("wait" | "waitAsync" | "notify")) => match self.atomics_wait(m, &args)? {
                Some(v) => v,
                None => return Ok(None),
            },
            ("Atomics", m) => super::binary::atomics(m, &args)?,
            (k, "of") => super::binary::typed_of(k, &args)?,
            (k, "from") if super::binary::is_typed(k) => {
                let items = super::binary::typed_items(&arg(0)).or_else(|| arg(0).iterable_items()).unwrap_or_default();
                if super::is_callable(&arg(1)) {
                    // Mapped: as `Array.from(items, f)`, then made typed.
                    self.pending_typed = Some((Arc::from(k), None));
                    let r = self.execute_array_callback_method(items, None, "map", vec![arg(1)]);
                    let back = self.pending_typed.take();
                    return match r? {
                        Some(Value::Array(a)) if back.is_some() => Ok(Some(super::binary::typed_of(k, &a.to_vec())?)),
                        Some(v) => Ok(Some(v)),
                        None => Ok(None),
                    };
                }
                super::binary::typed_of(k, &items)?
            }
            (o, m) => return self.intl_static(o, m, args),
        }))
    }
}

/// A proxy's target and handler (`None`: revoked), if `v` is one.
pub(crate) fn proxy_of(v: &Value) -> Option<(Value, Option<Value>)> {
    match v {
        Value::Object(o) => match o.borrow().ext() {
            Some(Ext::Proxy { target, handler }) => Some((target.clone(), handler.clone())),
            _ => None,
        },
        _ => None,
    }
}

/// A revoked proxy's `TypeError`.
pub(crate) fn revoked(what: &str) -> ZapcodeError {
    ZapcodeError::TypeError(format!("Cannot perform '{what}' on a proxy that has been revoked"))
}

/// A handler's trap, if it has one.
pub(crate) fn trap(handler: &Value, name: &str) -> Option<Value> {
    match handler {
        Value::Object(h) => match super::lookup(h, name) {
            super::Found::Data(f) if super::is_callable(&f) => Some(f),
            _ => None,
        },
        _ => None,
    }
}

/// `f` bound to `this` and `args` (a getter-like call of a trap).
pub(crate) fn bound_call(f: Value, this: Value, args: Vec<Value>) -> Value {
    Value::Object(ObjectRef::new(ObjectData::with_kind(IndexMap::new(), crate::value::ObjectKind::Bound(Box::new(crate::value::Bound::new(f, this, args))))))
}

/// `v` with its proxies unwrapped (their targets: what lists keys sees).
pub(crate) fn unwrap_proxy(v: &Value) -> Value {
    let mut cur = v.clone();
    for _ in 0..64 {
        match proxy_of(&cur) {
            Some((t, _)) => cur = t,
            None => break,
        }
    }
    cur
}

impl Vm {
    /// `proxy[key] = value`: the `set` trap, or the target's assignment;
    /// then the proxy pushed.
    pub(super) fn proxy_set(&mut self, proxy: Value, target: Value, handler: Value, key: Value, value: Value) -> Result<()> {
        match trap(&handler, "set") {
            // (0026) What it gives must be truthy (strict mode).
            Some(t) => self.drive_task(
                super::proxy::Checked::task(super::tasks::Pending::new(t, handler, vec![target.clone(), key.clone(), value.clone(), proxy.clone()]), super::proxy::Trapped::Set { strict: true }, target, key, value, Some(proxy)),
                None,
            ),
            // (0026) No `set` trap but a `defineProperty` one: that defines it.
            None if self.proxy_assign(&proxy, key.clone(), value.clone())? => Ok(()),
            None => match &target {
                Value::Object(o) => match key {
                    Value::Symbol(sym) => {
                        let old = o.borrow_mut().set_symbol(sym, value);
                        drop(old);
                        self.push(proxy)
                    }
                    k => {
                        let k = Arc::from(k.to_js_string().as_str());
                        let o = o.clone();
                        self.assign_then(&o, k, value, proxy)
                    }
                },
                Value::Array(a) => {
                    let a = a.clone();
                    self.array_set(&a, &key, value, proxy)
                }
                Value::Function(f) => match self.assign_fn(&f, key.clone(), value)? {
                    None => self.push(proxy),
                    Some(call) => self.drive_task(super::Task::call(call, vec![proxy]), None),
                },
                _ => self.push(proxy),
            },
        }
    }
}
