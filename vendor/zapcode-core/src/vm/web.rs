//! (0025) `URL` and `URLSearchParams`, as WHATWG specifies them (the `url`
//! crate parses): a `URL`'s `searchParams` is live (changing either changes
//! the other).

use std::sync::Arc;

use indexmap::IndexMap;

use crate::error::{Result, ZapcodeError};
use crate::value::{Ext, ObjectData, ObjectKind, ObjectRef, Value};

fn invalid_url(input: &str) -> ZapcodeError {
    let e = super::builtins::make_error("TypeError", "Invalid URL");
    if let Value::Object(o) = &e {
        let mut b = o.borrow_mut();
        b.insert(Arc::from("code"), Value::String(Arc::from("ERR_INVALID_URL")));
        b.insert(Arc::from("input"), Value::String(Arc::from(input)));
        // (0031) node's frame.
        b.set_symbol(Arc::from(crate::value::NODE_ABOVE), Value::String(Arc::from("new URL (node:internal/url:818:25)")));
    }
    ZapcodeError::Thrown(e)
}

pub(crate) fn parse(input: &str, base: Option<&str>) -> Option<url::Url> {
    match base {
        Some(b) => url::Url::parse(b).ok()?.join(input).ok(),
        None => url::Url::parse(input).ok(),
    }
}

fn s(v: impl AsRef<str>) -> Value {
    Value::String(Arc::from(v.as_ref()))
}

/// `new URL(input, base)`.
pub(crate) fn construct_url(args: &[Value]) -> Result<Value> {
    let input = args.first().map_or("undefined".to_string(), |v| v.to_js_string());
    let base = match args.get(1) {
        None | Some(Value::Undefined) => None,
        Some(b) => Some(url_href(b).unwrap_or_else(|| b.to_js_string())),
    };
    let u = parse(&input, base.as_deref()).ok_or_else(|| invalid_url(&input))?;
    Ok(Value::Object(ObjectRef::new(ObjectData::with_kind(IndexMap::new(), ObjectKind::Ext(Box::new(Ext::Url { href: u.to_string(), params: None }))))))
}

/// A URL object's `href`, if `v` is one.
pub(crate) fn url_href(v: &Value) -> Option<String> {
    match v {
        Value::Object(o) => match o.borrow().ext() {
            Some(Ext::Url { href, .. }) => Some(href.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// The pairs of a query (`a=1&b=2`).
pub(crate) fn query_pairs(q: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(q.trim_start_matches('?').as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect()
}

/// Pairs as `application/x-www-form-urlencoded`.
pub(crate) fn params_text(pairs: &[(String, String)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

/// A URL's property.
pub(crate) fn url_get(o: &ObjectRef, name: &str) -> Option<Value> {
    let href = match o.borrow().ext() {
        Some(Ext::Url { href, .. }) => href.clone(),
        _ => return None,
    };
    let u = url::Url::parse(&href).ok()?;
    Some(match name {
        "href" => s(u.as_str()),
        "origin" => s(u.origin().ascii_serialization()),
        "protocol" => s(format!("{}:", u.scheme())),
        "username" => s(u.username()),
        "password" => s(u.password().unwrap_or("")),
        "host" => s(match (u.host_str(), u.port()) {
            (Some(h), Some(p)) => format!("{h}:{p}"),
            (Some(h), None) => h.to_string(),
            _ => String::new(),
        }),
        "hostname" => s(u.host_str().unwrap_or("")),
        "port" => s(u.port().map_or(String::new(), |p| p.to_string())),
        "pathname" => s(u.path()),
        "search" => s(match u.query() {
            Some(q) if !q.is_empty() => format!("?{q}"),
            _ => String::new(),
        }),
        "hash" => s(match u.fragment() {
            Some(f) if !f.is_empty() => format!("#{f}"),
            _ => String::new(),
        }),
        _ => return None,
    })
}

/// Set a URL's property (`false` if it has no such one).
pub(crate) fn url_set(o: &ObjectRef, name: &str, v: &str) -> Result<bool> {
    let (href, params) = match o.borrow().ext() {
        Some(Ext::Url { href, params }) => (href.clone(), params.clone()),
        _ => return Ok(false),
    };
    let Ok(mut u) = url::Url::parse(&href) else { return Ok(false) };
    match name {
        "href" => u = url::Url::parse(v).map_err(|_| invalid_url(v))?,
        "protocol" => drop(u.set_scheme(v.trim_end_matches(':'))),
        "username" => drop(u.set_username(v)),
        "password" => drop(u.set_password(Some(v))),
        "host" => drop(u.set_host(Some(v.split(':').next().unwrap_or(v))).map(|_| {
            if let Some(p) = v.split(':').nth(1) {
                let _ = u.set_port(p.parse().ok());
            }
        })),
        "hostname" => drop(u.set_host(Some(v))),
        "port" => drop(u.set_port(if v.is_empty() { None } else { v.parse().ok() })),
        "pathname" => u.set_path(v),
        "search" => u.set_query(match v.trim_start_matches('?') {
            "" => None,
            q => Some(q),
        }),
        "hash" => u.set_fragment(match v.trim_start_matches('#') {
            "" => None,
            f => Some(f),
        }),
        _ => return Ok(false),
    }
    let href = u.to_string();
    if let Some(Ext::Url { href: h, .. }) = o.borrow_mut().ext_mut() {
        *h = href.clone();
    }
    // The live `searchParams` follows.
    if let Some(Value::Object(p)) = params {
        if let Some(Ext::Params { pairs, .. }) = p.borrow_mut().ext_mut() {
            *pairs = query_pairs(u.query().unwrap_or(""));
        }
    }
    Ok(true)
}

/// A URL's `searchParams` (the same object each time).
pub(crate) fn url_params(o: &ObjectRef) -> Value {
    if let Some(Ext::Url { params: Some(p), .. }) = o.borrow().ext() {
        return p.clone();
    }
    let href = match o.borrow().ext() {
        Some(Ext::Url { href, .. }) => href.clone(),
        _ => String::new(),
    };
    let pairs = url::Url::parse(&href).ok().map(|u| query_pairs(u.query().unwrap_or(""))).unwrap_or_default();
    let p = Value::Object(ObjectRef::new(ObjectData::with_kind(IndexMap::new(), ObjectKind::Ext(Box::new(Ext::Params { pairs, url: Some(Value::Object(o.clone())) })))));
    if let Some(Ext::Url { params, .. }) = o.borrow_mut().ext_mut() {
        *params = Some(p.clone());
    }
    p
}

/// `new URLSearchParams(init)`.
pub(crate) fn construct_params(args: &[Value]) -> Result<Value> {
    let pairs = match args.first() {
        None | Some(Value::Undefined | Value::Null) => Vec::new(),
        Some(Value::String(q)) => query_pairs(q),
        Some(v @ Value::Object(o)) => match o.borrow().ext() {
            Some(Ext::Params { pairs, .. }) => pairs.clone(),
            _ if v.iterable_items().is_some() => pairs_of(v.iterable_items().unwrap_or_default())?,
            _ => o.borrow().enumerable().map(|(k, x)| (k.to_string(), x.to_js_string())).collect(),
        },
        Some(v @ (Value::Array(_) | Value::Map(_))) => pairs_of(v.iterable_items().unwrap_or_default())?,
        Some(other) => query_pairs(&other.to_js_string()),
    };
    Ok(Value::Object(ObjectRef::new(ObjectData::with_kind(IndexMap::new(), ObjectKind::Ext(Box::new(Ext::Params { pairs, url: None }))))))
}

fn pairs_of(items: Vec<Value>) -> Result<Vec<(String, String)>> {
    items
        .into_iter()
        .map(|p| match p.iterable_items() {
            Some(kv) if kv.len() == 2 => Ok((kv[0].to_js_string(), kv[1].to_js_string())),
            _ => Err(ZapcodeError::TypeError("Each query pair must be an iterable [name, value] tuple".to_string())),
        })
        .collect()
}

/// A URLSearchParams method (`None`: not one).
pub(crate) fn params_call(o: &ObjectRef, method: &str, args: &[Value]) -> Option<Value> {
    let arg = |i: usize| args.get(i).map_or("undefined".to_string(), |v| v.to_js_string());
    let (mut pairs, url) = match o.borrow().ext() {
        Some(Ext::Params { pairs, url }) => (pairs.clone(), url.clone()),
        _ => return None,
    };
    let mut changed = false;
    let out = match method {
        "get" => pairs.iter().find(|(k, _)| *k == arg(0)).map_or(Value::Null, |(_, v)| s(v)),
        "getAll" => Value::array(pairs.iter().filter(|(k, _)| *k == arg(0)).map(|(_, v)| s(v)).collect()),
        "has" => Value::Bool(pairs.iter().any(|(k, v)| *k == arg(0) && (matches!(args.get(1), None | Some(Value::Undefined)) || *v == arg(1)))),
        "append" => {
            pairs.push((arg(0), arg(1)));
            changed = true;
            Value::Undefined
        }
        "set" => {
            let (k, v) = (arg(0), arg(1));
            match pairs.iter().position(|(x, _)| *x == k) {
                Some(i) => {
                    pairs[i].1 = v;
                    let mut seen = false;
                    pairs.retain(|(x, _)| {
                        if *x != k {
                            return true;
                        }
                        let keep = !seen;
                        seen = true;
                        keep
                    });
                }
                None => pairs.push((k, v)),
            }
            changed = true;
            Value::Undefined
        }
        "delete" => {
            let k = arg(0);
            let only = (!matches!(args.get(1), None | Some(Value::Undefined))).then(|| arg(1));
            pairs.retain(|(x, v)| !(*x == k && only.as_ref().is_none_or(|o| o == v)));
            changed = true;
            Value::Undefined
        }
        "sort" => {
            pairs.sort_by(|a, b| crate::utf16::cmp(&a.0, &b.0));
            changed = true;
            Value::Undefined
        }
        "toString" => s(params_text(&pairs)),
        // (0032) node's own kind of iterator (`URLSearchParams Iterator`).
        "keys" => Value::iterator_tagged(Value::array(pairs.iter().map(|(k, _)| s(k)).collect()), "URLSearchParams Iterator"),
        "values" => Value::iterator_tagged(Value::array(pairs.iter().map(|(_, v)| s(v)).collect()), "URLSearchParams Iterator"),
        "entries" | "@@iterator" => Value::iterator_tagged(Value::array(pairs.iter().map(|(k, v)| Value::array(vec![s(k), s(v)])).collect()), "URLSearchParams Iterator"),
        _ => return None,
    };
    if changed {
        if let Some(Ext::Params { pairs: p, .. }) = o.borrow_mut().ext_mut() {
            *p = pairs.clone();
        }
        if let Some(Value::Object(u)) = url {
            let q = params_text(&pairs);
            let _ = url_set(&u, "search", &q);
            // `url_set` refreshed these from the URL: keep the pairs as made.
            if let Some(Ext::Params { pairs: p, .. }) = o.borrow_mut().ext_mut() {
                *p = pairs;
            }
        }
    }
    Some(out)
}
