//! (0025) `RegExp` objects (literals, `new RegExp`), their `exec`, `test`,
//! `lastIndex` and flags, and the string methods taking one (`match`,
//! `matchAll`, `replace`, `replaceAll`, `split`, `search`). The matching is
//! `crate::regexp`'s (ECMAScript's semantics, on UTF-16 units); a
//! replacement function runs as calls of the loop (a task).

use std::sync::Arc;

use indexmap::IndexMap;

use super::tasks::{Pending, Step, Task};
use super::Vm;
use crate::error::{Result, ZapcodeError};
use crate::regexp::{self, Match, RegExp};
use crate::utf16::{from_units, units};
use crate::value::{ArrayRef, Ext, ObjectData, ObjectKind, ObjectRef, Value};

fn text(u: &[u16]) -> Value {
    Value::String(Arc::from(from_units(u).as_str()))
}

/// The regexp an object is, if it is one.
pub(crate) fn regexp_of(v: &Value) -> Option<(ObjectRef, RegExp)> {
    match v {
        Value::Object(o) => match o.borrow().ext() {
            Some(Ext::RegExp(r)) => Some((o.clone(), r.clone())),
            _ => None,
        },
        _ => None,
    }
}

/// ToLength of a value.
fn to_length(v: &Value) -> usize {
    let n = v.to_number();
    if n.is_nan() || n <= 0.0 {
        0
    } else {
        n.min(9007199254740991.0) as usize
    }
}

fn last_index(o: &ObjectRef) -> usize {
    to_length(&o.borrow().get("lastIndex").cloned().unwrap_or(Value::Int(0)))
}

fn set_last_index(o: &ObjectRef, i: usize) -> Result<()> {
    if !o.borrow().is_writable("lastIndex", false) {
        return Err(ZapcodeError::TypeError(format!("Cannot assign to read only property 'lastIndex' of object '{}'", "[object RegExp]")));
    }
    let old = o.borrow_mut().insert(Arc::from("lastIndex"), Value::Int(i as i64));
    drop(old);
    Ok(())
}

/// A match as `exec` gives it: an array of the match and its groups, with
/// `index`, `input`, `groups` (and `indices` with the `d` flag).
fn match_array(re: &RegExp, input: &Arc<str>, u: &[u16], m: &Match) -> Value {
    let n = re.capture_count() + 1;
    let items: Vec<Value> = (0..n).map(|i| m.group(i).map_or(Value::Undefined, |(a, b)| text(&u[a..b]))).collect();
    let arr = ArrayRef::from(items);
    let names = re.group_names();
    let groups = |f: &dyn Fn(usize) -> Value| -> Value {
        if names.is_empty() {
            return Value::Undefined;
        }
        let o = ObjectRef::new(ObjectData::new(IndexMap::new(), Some(Value::Null)));
        for (name, i) in &names {
            let old = o.insert(Arc::from(name.as_str()), f(*i));
            drop(old);
        }
        Value::Object(o)
    };
    let props = arr.borrow_mut().props_mut();
    {
        let mut p = props.borrow_mut();
        p.insert(Arc::from("index"), Value::Int(m.start as i64));
        p.insert(Arc::from("input"), Value::String(input.clone()));
        p.insert(Arc::from("groups"), groups(&|i| m.group(i).map_or(Value::Undefined, |(a, b)| text(&u[a..b]))));
    }
    if re.has('d') {
        let pair = |g: Option<(usize, usize)>| g.map_or(Value::Undefined, |(a, b)| Value::array(vec![Value::Int(a as i64), Value::Int(b as i64)]));
        let ind = ArrayRef::from((0..n).map(|i| pair(m.group(i))).collect::<Vec<_>>());
        let ip = ind.borrow_mut().props_mut();
        ip.insert(Arc::from("groups"), groups(&|i| pair(m.group(i))));
        props.insert(Arc::from("indices"), Value::Array(ind));
    }
    Value::Array(arr)
}

impl Vm {
    /// A new `RegExp` object.
    pub(crate) fn make_regexp(&mut self, re: RegExp) -> Result<Value> {
        self.tracker.track_allocation(&self.limits)?;
        let mut d = ObjectData::with_kind(IndexMap::new(), ObjectKind::Ext(Box::new(Ext::RegExp(re))));
        let k: Arc<str> = Arc::from("lastIndex");
        d.insert(k.clone(), Value::Int(0));
        d.hide(k.clone());
        d.set_attributes(&k, false, true, false);
        Ok(Value::Object(ObjectRef::new(d)))
    }

    /// `RegExp(pattern, flags)` / `new RegExp(…)`.
    pub(crate) fn construct_regexp(&mut self, args: &[Value]) -> Result<Value> {
        let flags_arg = args.get(1).cloned().unwrap_or_default();
        let (pattern, flags) = match (args.first(), &flags_arg) {
            (Some(v), Value::Undefined) if regexp_of(v).is_some() => {
                let (_, r) = regexp_of(v).expect("a regexp");
                (r.pattern().to_string(), r.flags())
            }
            (Some(v), f) if regexp_of(v).is_some() => (regexp_of(v).expect("a regexp").1.pattern().to_string(), f.to_js_string()),
            (None | Some(Value::Undefined), f) => (String::new(), if matches!(f, Value::Undefined) { String::new() } else { f.to_js_string() }),
            (Some(p), f) => (p.to_js_string(), if matches!(f, Value::Undefined) { String::new() } else { f.to_js_string() }),
        };
        let re = RegExp::new(&pattern, &flags).map_err(ZapcodeError::SyntaxError)?;
        self.make_regexp(re)
    }

    /// A regexp's own accessors (`source`, `flags`, `global`, …).
    pub(crate) fn regexp_prop(re: &RegExp, name: &str) -> Option<Value> {
        Some(match name {
            "source" => Value::String(Arc::from(re.source().as_str())),
            "flags" => Value::String(Arc::from(re.flags().as_str())),
            "global" => Value::Bool(re.has('g')),
            "ignoreCase" => Value::Bool(re.has('i')),
            "multiline" => Value::Bool(re.has('m')),
            "dotAll" => Value::Bool(re.has('s')),
            "unicode" => Value::Bool(re.has('u')),
            "unicodeSets" => Value::Bool(re.has('v')),
            "sticky" => Value::Bool(re.has('y')),
            "hasIndices" => Value::Bool(re.has('d')),
            _ => return None,
        })
    }

    /// `re.exec(s)`, `re.test(s)`, `re.toString()`.
    pub(crate) fn regexp_method(&mut self, this: Option<Value>, method: &str, args: &[Value]) -> Result<Option<Value>> {
        let Some((o, re)) = this.as_ref().and_then(regexp_of) else {
            return Err(ZapcodeError::TypeError(format!("Method RegExp.prototype.{method} called on incompatible receiver {}", this.map_or("undefined".to_string(), |t| t.to_js_string()))));
        };
        Ok(Some(match method {
            "toString" => Value::String(Arc::from(format!("/{}/{}", re.source(), re.flags()).as_str())),
            "exec" | "test" => {
                let input: Arc<str> = Arc::from(args.first().map_or("undefined".to_string(), |v| v.to_js_string()).as_str());
                let u = units(&input);
                let e = regexp::exec(&re, &u, last_index(&o));
                if let Some(li) = e.last_index {
                    set_last_index(&o, li)?;
                }
                match (method, e.m) {
                    ("test", m) => Value::Bool(m.is_some()),
                    (_, None) => Value::Null,
                    (_, Some(m)) => {
                        self.tracker.track_allocation(&self.limits)?;
                        match_array(&re, &input, &u, &m)
                    }
                }
            }
            "compile" => o.borrow().get("lastIndex").map(|_| Value::Object(o.clone())).unwrap_or_default(),
            _ => return Ok(None),
        }))
    }

    /// A string method given a regexp (or `match`/`matchAll`/`search` a
    /// pattern to make one of), or a replacement function: `None` if it is
    /// not such a call. `Some(None)`: a task was started.
    pub(crate) fn string_regexp(&mut self, s: &Arc<str>, method: &str, args: &[Value]) -> Result<Option<Option<Value>>> {
        let arg0 = args.first().cloned().unwrap_or_default();
        let is_re = regexp_of(&arg0).is_some();
        match method {
            "includes" | "startsWith" | "endsWith" if is_re => {
                return Err(ZapcodeError::TypeError(format!("First argument to String.prototype.{method} must not be a regular expression")));
            }
            "match" | "matchAll" | "search" => {}
            "replace" | "replaceAll" if is_re || args.get(1).is_some_and(super::is_callable) => {}
            "split" if is_re => {}
            _ => return Ok(None),
        }
        let u = units(s);
        let (o, re) = match regexp_of(&arg0) {
            Some(x) => x,
            None if matches!(method, "replace" | "replaceAll") => {
                // A string pattern with a function.
                let search = units(&arg0.to_js_string());
                let found = super::strings::plain_positions(&u, &search, method == "replaceAll");
                let matches = found.into_iter().map(|p| Match { start: p, end: p + search.len(), groups: vec![Some((p, p + search.len()))] }).collect();
                let f = args[1].clone();
                self.drive_task(Task::Replace(Box::new(Replace::new(s.clone(), matches, f, Vec::new()))), None)?;
                return Ok(Some(None));
            }
            None => {
                let pattern = match &arg0 {
                    Value::Undefined => String::new(),
                    v => v.to_js_string(),
                };
                let re = RegExp::new(&pattern, if method == "matchAll" { "g" } else { "" }).map_err(ZapcodeError::SyntaxError)?;
                let v = self.make_regexp(re)?;
                regexp_of(&v).expect("made")
            }
        };
        let input = s.clone();
        Ok(Some(Some(match method {
            "search" => Value::Int(regexp::search(&re, &u).map_or(-1, |i| i as i64)),
            "match" if !re.global() => {
                let e = regexp::exec(&re, &u, last_index(&o));
                if let Some(li) = e.last_index {
                    set_last_index(&o, li)?;
                }
                match e.m {
                    Some(m) => match_array(&re, &input, &u, &m),
                    None => Value::Null,
                }
            }
            "match" => {
                let all: Vec<Value> = regexp::MatchIter::new(&re, &u, 0).map(|m| text(&u[m.start..m.end])).collect();
                set_last_index(&o, 0)?;
                self.tracker.check_alloc_request(all.len().saturating_mul(std::mem::size_of::<Value>()), &self.limits)?;
                if all.is_empty() { Value::Null } else { Value::array(all) }
            }
            "matchAll" => {
                if !re.global() {
                    return Err(ZapcodeError::TypeError("String.prototype.matchAll called with a non-global RegExp argument".to_string()));
                }
                let all: Vec<Value> = regexp::MatchIter::new(&re, &u, last_index(&o)).map(|m| match_array(&re, &input, &u, &m)).collect();
                self.tracker.check_alloc_request(all.len().saturating_mul(std::mem::size_of::<Value>()), &self.limits)?;
                Value::iterator_tagged(Value::array(all), "RegExp String Iterator")
            }
            "split" => {
                let limit = match args.get(1) {
                    None | Some(Value::Undefined) => None,
                    Some(v) => Some((v.to_number().trunc().rem_euclid(4294967296.0)) as u32),
                };
                let parts: Vec<Value> = regexp::split(&re, &u, limit).into_iter().map(|p| p.map_or(Value::Undefined, |x| text(&x))).collect();
                Value::array(parts)
            }
            "replace" | "replaceAll" => {
                if method == "replaceAll" && !re.global() {
                    return Err(ZapcodeError::TypeError("String.prototype.replaceAll called with a non-global RegExp argument".to_string()));
                }
                let repl = args.get(1).cloned().unwrap_or_default();
                if super::is_callable(&repl) {
                    let matches: Vec<Match> = if re.global() {
                        let m = regexp::MatchIter::new(&re, &u, 0).collect();
                        set_last_index(&o, 0)?;
                        m
                    } else {
                        let e = regexp::exec(&re, &u, last_index(&o));
                        if let Some(li) = e.last_index {
                            set_last_index(&o, li)?;
                        }
                        e.m.into_iter().collect()
                    };
                    let names = re.group_names();
                    self.drive_task(Task::Replace(Box::new(Replace::new(input, matches, repl, names))), None)?;
                    return Ok(Some(None));
                }
                let template = units(&repl.to_js_string());
                let (out, li) = regexp::replace(&re, &u, &template, last_index(&o));
                if let Some(li) = li {
                    set_last_index(&o, li)?;
                }
                if out.len() > crate::sandbox::MAX_STRING_BYTES {
                    return Err(ZapcodeError::AllocationLimitExceeded);
                }
                text(&out)
            }
            _ => return Ok(None),
        })))
    }
}

/// `s.replace(pattern, f)`: `f` called on each match (a call of the loop),
/// what it returns put in its place.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Replace {
    input: Arc<str>,
    /// The matches: start, end, and each group's range.
    matches: Vec<(usize, usize, Vec<Option<(usize, usize)>>)>,
    names: Vec<(String, usize)>,
    f: Value,
    next: usize,
    /// Where the text not yet copied starts, and what is made so far.
    copied: usize,
    out: Vec<u16>,
    waiting: bool,
}

impl Replace {
    fn new(input: Arc<str>, matches: Vec<Match>, f: Value, names: Vec<(String, usize)>) -> Replace {
        Replace { input, matches: matches.into_iter().map(|m| (m.start, m.end, m.groups)).collect(), names, f, next: 0, copied: 0, out: Vec::new(), waiting: false }
    }

    pub(crate) fn collect(&self, out: &mut Vec<Value>) {
        out.push(self.f.clone());
    }

    pub(crate) fn step(&mut self, input: Option<Value>) -> Result<Step> {
        let u = units(&self.input);
        if std::mem::take(&mut self.waiting) {
            let (start, end, _) = &self.matches[self.next];
            let r = input.unwrap_or_default().to_js_string();
            if *start >= self.copied {
                self.out.extend_from_slice(&u[self.copied..*start]);
                self.out.extend(units(&r));
                self.copied = *end;
            }
            self.next += 1;
            if self.out.len() > crate::sandbox::MAX_STRING_BYTES {
                return Err(ZapcodeError::AllocationLimitExceeded);
            }
        }
        if let Some((start, end, groups)) = self.matches.get(self.next) {
            let mut args = vec![text(&u[*start..*end])];
            for g in groups.iter().skip(1) {
                args.push(g.map_or(Value::Undefined, |(a, b)| text(&u[a..b])));
            }
            args.push(Value::Int(*start as i64));
            args.push(Value::String(self.input.clone()));
            if !self.names.is_empty() {
                let o = ObjectRef::new(ObjectData::new(IndexMap::new(), Some(Value::Null)));
                for (name, i) in &self.names {
                    let v = groups.get(*i).copied().flatten().map_or(Value::Undefined, |(a, b)| text(&u[a..b]));
                    let old = o.insert(Arc::from(name.as_str()), v);
                    drop(old);
                }
                args.push(Value::Object(o));
            }
            self.waiting = true;
            return Ok(Step::Call(Pending::new(self.f.clone(), Value::Undefined, args)));
        }
        let mut out = std::mem::take(&mut self.out);
        out.extend_from_slice(&u[self.copied.min(u.len())..]);
        Ok(Step::New(text(&out)))
    }
}
