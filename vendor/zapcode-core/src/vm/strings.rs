//! (0025) String methods by UTF-16 code units, as JavaScript counts:
//! indices, lengths and cuts are units (an emoji is two), a lone surrogate
//! is a unit of its own (see `crate::utf16`).

use std::sync::Arc;

use crate::error::{Result, ZapcodeError};
use crate::sandbox::{ResourceLimits, ResourceTracker, MAX_STRING_BYTES};
use crate::utf16::{self, from_units, units};
use crate::value::Value;

fn s(v: String) -> Value {
    Value::String(Arc::from(v.as_str()))
}

/// ToIntegerOrInfinity of argument `i` (`dflt` if missing or undefined).
fn int_arg(args: &[Value], i: usize, dflt: f64) -> f64 {
    match args.get(i) {
        None | Some(Value::Undefined) => dflt,
        Some(v) => {
            let n = v.to_number();
            if n.is_nan() {
                0.0
            } else {
                n.trunc()
            }
        }
    }
}

/// Argument `i` as a string (`"undefined"` if missing, as JavaScript).
fn str_arg(args: &[Value], i: usize) -> String {
    args.get(i).map_or_else(|| "undefined".to_string(), |v| v.to_js_string())
}

fn rel(n: f64, len: usize) -> usize {
    let l = len as f64;
    (if n < 0.0 { (l + n).max(0.0) } else { n.min(l) }) as usize
}

fn clamp(n: f64, len: usize) -> usize {
    n.clamp(0.0, len as f64) as usize
}

fn find(hay: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if needle.is_empty() {
        return (from <= hay.len()).then_some(from);
    }
    if needle.len() > hay.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == *needle)
}

/// GetSubstitution for a string pattern: `$$`, `$&`, `` $` ``, `$'`.
pub(crate) fn substitute_plain(template: &[u16], text: &[u16], pos: usize, matched: usize) -> Vec<u16> {
    let mut out = Vec::with_capacity(template.len());
    let mut i = 0;
    while i < template.len() {
        let c = template[i];
        if c == u16::from(b'$') && i + 1 < template.len() {
            match template[i + 1] {
                x if x == u16::from(b'$') => {
                    out.push(x);
                    i += 2;
                    continue;
                }
                x if x == u16::from(b'&') => {
                    out.extend_from_slice(&text[pos..pos + matched]);
                    i += 2;
                    continue;
                }
                x if x == u16::from(b'`') => {
                    out.extend_from_slice(&text[..pos]);
                    i += 2;
                    continue;
                }
                x if x == u16::from(b'\'') => {
                    out.extend_from_slice(&text[(pos + matched).min(text.len())..]);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Where `search` is found in `text`: the first time, or every time
/// (`replaceAll`; an empty one at each position).
pub(crate) fn plain_positions(text: &[u16], search: &[u16], all: bool) -> Vec<usize> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(p) = find(text, search, from) {
        out.push(p);
        if !all {
            break;
        }
        from = p + search.len().max(1);
        if from > text.len() {
            break;
        }
    }
    out
}

fn check_len(n: usize) -> Result<()> {
    if n > MAX_STRING_BYTES {
        return Err(ZapcodeError::AllocationLimitExceeded);
    }
    Ok(())
}

/// A string method of `s` (receiver), if it is one this module has.
pub(crate) fn method(st: &Arc<str>, method: &str, args: &[Value], tracker: &ResourceTracker, limits: &ResourceLimits) -> Result<Option<Value>> {
    let text: &str = st;
    Ok(Some(match method {
        "toString" | "valueOf" => Value::String(st.clone()),
        // (0031) Annex B's HTML methods: `"x".bold()` is `<b>x</b>`, an
        // attribute's value with its `"` as `&quot;`.
        "anchor" | "big" | "blink" | "bold" | "fixed" | "fontcolor" | "fontsize" | "italics" | "link" | "small" | "strike" | "sub" | "sup" => {
            let (tag, attr) = match method {
                "anchor" => ("a", Some("name")),
                "big" => ("big", None),
                "blink" => ("blink", None),
                "bold" => ("b", None),
                "fixed" => ("tt", None),
                "fontcolor" => ("font", Some("color")),
                "fontsize" => ("font", Some("size")),
                "italics" => ("i", None),
                "link" => ("a", Some("href")),
                "small" => ("small", None),
                "strike" => ("strike", None),
                "sub" => ("sub", None),
                _ => ("sup", None),
            };
            let open = match attr {
                Some(a) => format!("<{tag} {a}=\"{}\">", args.first().map_or_else(|| "undefined".to_string(), |v| v.to_js_string()).replace('"', "&quot;")),
                None => format!("<{tag}>"),
            };
            tracker.check_alloc_request(open.len() + text.len() + tag.len() + 3, limits)?;
            s(format!("{open}{text}</{tag}>"))
        }
        "at" => {
            let len = utf16::len(text);
            let i = int_arg(args, 0, 0.0);
            let i = if i < 0.0 { len as f64 + i } else { i };
            if i < 0.0 || i >= len as f64 {
                Value::Undefined
            } else {
                s(utf16::slice(text, i as usize, i as usize + 1))
            }
        }
        "charAt" => {
            let len = utf16::len(text);
            let i = int_arg(args, 0, 0.0);
            if i < 0.0 || i >= len as f64 {
                s(String::new())
            } else {
                s(utf16::slice(text, i as usize, i as usize + 1))
            }
        }
        "charCodeAt" => {
            let i = int_arg(args, 0, 0.0);
            match (i >= 0.0).then(|| utf16::unit_at(text, i as usize)).flatten() {
                Some(u) => Value::Int(i64::from(u)),
                None => Value::Float(f64::NAN),
            }
        }
        "codePointAt" => {
            let i = int_arg(args, 0, 0.0);
            let u = units(text);
            if i < 0.0 || i as usize >= u.len() {
                Value::Undefined
            } else {
                let i = i as usize;
                let a = u[i];
                if (0xD800..0xDC00).contains(&a) && i + 1 < u.len() && (0xDC00..0xE000).contains(&u[i + 1]) {
                    Value::Int(0x10000 + ((i64::from(a) - 0xD800) << 10) + (i64::from(u[i + 1]) - 0xDC00))
                } else {
                    Value::Int(i64::from(a))
                }
            }
        }
        "indexOf" => {
            let u = units(text);
            let n = units(&str_arg(args, 0));
            let from = clamp(int_arg(args, 1, 0.0), u.len());
            Value::Int(find(&u, &n, from).map_or(-1, |i| i as i64))
        }
        "lastIndexOf" => {
            let u = units(text);
            let n = units(&str_arg(args, 0));
            let from = match args.get(1) {
                None | Some(Value::Undefined) => u.len() as f64,
                Some(v) => {
                    let x = v.to_number();
                    if x.is_nan() { u.len() as f64 } else { x.trunc() }
                }
            };
            let from = clamp(from, u.len());
            let last = u.len().checked_sub(n.len()).map(|m| m.min(from));
            Value::Int(last.and_then(|m| (0..=m).rev().find(|&i| u[i..i + n.len()] == *n)).map_or(-1, |i| i as i64))
        }
        "includes" => {
            let u = units(text);
            let n = units(&str_arg(args, 0));
            let from = clamp(int_arg(args, 1, 0.0), u.len());
            Value::Bool(find(&u, &n, from).is_some())
        }
        "startsWith" => {
            let u = units(text);
            let n = units(&str_arg(args, 0));
            let from = clamp(int_arg(args, 1, 0.0), u.len());
            Value::Bool(from + n.len() <= u.len() && u[from..from + n.len()] == *n)
        }
        "endsWith" => {
            let u = units(text);
            let n = units(&str_arg(args, 0));
            let end = clamp(int_arg(args, 1, u.len() as f64), u.len());
            Value::Bool(n.len() <= end && u[end - n.len()..end] == *n)
        }
        "slice" => {
            let len = utf16::len(text);
            let a = rel(int_arg(args, 0, 0.0), len);
            let b = rel(int_arg(args, 1, len as f64), len);
            s(utf16::slice(text, a, b))
        }
        "substring" => {
            let len = utf16::len(text);
            let a = clamp(int_arg(args, 0, 0.0), len);
            let b = clamp(int_arg(args, 1, len as f64), len);
            let (a, b) = if a > b { (b, a) } else { (a, b) };
            s(utf16::slice(text, a, b))
        }
        "substr" => {
            let len = utf16::len(text);
            let a = rel(int_arg(args, 0, 0.0), len);
            let n = int_arg(args, 1, len as f64).clamp(0.0, (len - a) as f64) as usize;
            s(utf16::slice(text, a, a + n))
        }
        "padStart" | "padEnd" => {
            let len = utf16::len(text);
            let target = int_arg(args, 0, 0.0);
            let pad: Vec<u16> = match args.get(1) {
                None | Some(Value::Undefined) => vec![u16::from(b' ')],
                Some(v) => units(&v.to_js_string()),
            };
            if target <= len as f64 || pad.is_empty() {
                Value::String(st.clone())
            } else {
                check_len(target as usize)?;
                let fill: Vec<u16> = pad.iter().cycle().take(target as usize - len).copied().collect();
                let fill = from_units(&fill);
                s(if method == "padStart" { utf16::concat(&fill, text) } else { utf16::concat(text, &fill) })
            }
        }
        "repeat" => {
            let n = int_arg(args, 0, 0.0);
            if n < 0.0 || n.is_infinite() {
                return Err(ZapcodeError::RangeError(format!("Invalid count value: {}", args.first().map_or("undefined".to_string(), |v| v.to_js_string()))));
            }
            let n = n as usize;
            check_len(text.len().saturating_mul(n))?;
            if !text.ends_with(|c: char| utf16::unescape(c).is_some()) {
                s(text.repeat(n))
            } else {
                let mut out = String::with_capacity(text.len() * n);
                for _ in 0..n {
                    utf16::push(&mut out, text);
                }
                s(out)
            }
        }
        "concat" => {
            let mut out = text.to_string();
            for a in args {
                let t = a.to_js_string();
                check_len(out.len() + t.len())?;
                utf16::push(&mut out, &t);
            }
            s(out)
        }
        "trim" => s(text.trim_matches(utf16::is_js_space).to_string()),
        "trimStart" | "trimLeft" => s(text.trim_start_matches(utf16::is_js_space).to_string()),
        "trimEnd" | "trimRight" => s(text.trim_end_matches(utf16::is_js_space).to_string()),
        "toUpperCase" | "toLocaleUpperCase" => s(text.to_uppercase()),
        "toLowerCase" | "toLocaleLowerCase" => s(text.to_lowercase()),
        "isWellFormed" => Value::Bool(!utf16::has_lone(text)),
        "toWellFormed" => s(utf16::display(text).into_owned()),
        "normalize" => {
            let form = match args.first() {
                None | Some(Value::Undefined) => "NFC".to_string(),
                Some(v) => v.to_js_string(),
            };
            s(match form.as_str() {
                "NFC" => icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(text).into_owned(),
                "NFD" => icu_normalizer::DecomposingNormalizerBorrowed::new_nfd().normalize(text).into_owned(),
                "NFKC" => icu_normalizer::ComposingNormalizerBorrowed::new_nfkc().normalize(text).into_owned(),
                "NFKD" => icu_normalizer::DecomposingNormalizerBorrowed::new_nfkd().normalize(text).into_owned(),
                _ => return Err(ZapcodeError::RangeError("The normalization form should be one of NFC, NFD, NFKC, NFKD.".to_string())),
            })
        }
        "split" => {
            let limit = match args.get(1) {
                None | Some(Value::Undefined) => u32::MAX as usize,
                Some(v) => {
                    let n = v.to_number();
                    if n.is_nan() { 0 } else { (n.trunc().rem_euclid(4294967296.0)) as usize }
                }
            };
            let parts: Vec<Value> = match args.first() {
                None | Some(Value::Undefined) => {
                    if limit == 0 { vec![] } else { vec![Value::String(st.clone())] }
                }
                Some(sep) => {
                    let sep = units(&sep.to_js_string());
                    let u = units(text);
                    let count = if sep.is_empty() { u.len() } else { plain_positions(&u, &sep, true).len() + 1 };
                    let estimate = count.min(limit).saturating_mul(2 * std::mem::size_of::<Value>()).saturating_add(text.len());
                    tracker.check_alloc_request(estimate, limits)?;
                    if limit == 0 {
                        vec![]
                    } else if sep.is_empty() {
                        u.iter().take(limit).map(|c| s(from_units(std::slice::from_ref(c)))).collect()
                    } else if u.is_empty() {
                        vec![s(String::new())]
                    } else {
                        let mut out = Vec::new();
                        let mut start = 0;
                        for p in plain_positions(&u, &sep, true) {
                            if out.len() >= limit {
                                break;
                            }
                            out.push(s(from_units(&u[start..p])));
                            start = p + sep.len();
                        }
                        if out.len() < limit {
                            out.push(s(from_units(&u[start..])));
                        }
                        out
                    }
                }
            };
            Value::array(parts)
        }
        // A string pattern with a string replacement (`$&` and the like);
        // a function replacement or a regular expression is the VM's.
        "replace" | "replaceAll" => {
            let u = units(text);
            let search = units(&str_arg(args, 0));
            let template = units(&str_arg(args, 1));
            let mut out = Vec::with_capacity(u.len());
            let mut last = 0;
            for p in plain_positions(&u, &search, method == "replaceAll") {
                out.extend_from_slice(&u[last..p]);
                out.extend(substitute_plain(&template, &u, p, search.len()));
                last = p + search.len();
                check_len(out.len())?;
            }
            out.extend_from_slice(&u[last.min(u.len())..]);
            s(from_units(&out))
        }
        _ => return Ok(None),
    }))
}
