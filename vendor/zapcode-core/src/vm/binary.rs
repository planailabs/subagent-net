//! (0025) Binary data: `ArrayBuffer`, the typed arrays (`Uint8Array`, …,
//! `Float64Array`, `BigInt64Array`), `DataView`, `TextEncoder`,
//! `TextDecoder`, `atob`, `btoa`. A typed array is a view of a buffer
//! object (views of one buffer share its bytes), little-endian as V8 is.

use std::sync::Arc;

use indexmap::IndexMap;
use num_bigint::BigInt;
use num_traits::ToPrimitive;

use crate::error::{Result, ZapcodeError};
use crate::value::{Ext, ObjectData, ObjectKind, ObjectRef, Value};

/// The typed array kinds, with their element sizes.
pub(crate) const TYPED: [(&str, usize); 11] = [
    ("Int8Array", 1),
    ("Uint8Array", 1),
    ("Uint8ClampedArray", 1),
    ("Int16Array", 2),
    ("Uint16Array", 2),
    ("Int32Array", 4),
    ("Uint32Array", 4),
    ("Float32Array", 4),
    ("Float64Array", 8),
    ("BigInt64Array", 8),
    ("BigUint64Array", 8),
];

pub(crate) fn elem_size(kind: &str) -> usize {
    TYPED.iter().find(|(k, _)| *k == kind).map_or(1, |(_, n)| *n)
}

pub(crate) fn is_typed(kind: &str) -> bool {
    TYPED.iter().any(|(k, _)| *k == kind)
}

fn is_big(kind: &str) -> bool {
    kind.starts_with("Big")
}

/// A new buffer object holding `bytes`.
pub(crate) fn buffer(bytes: Vec<u8>) -> Value {
    Value::Object(ObjectRef::new(ObjectData::with_kind(IndexMap::new(), ObjectKind::Ext(Box::new(Ext::Buffer(bytes))))))
}

/// A new view (typed array, or `DataView`) of `buffer`.
pub(crate) fn view(kind: &str, buffer: Value, offset: usize, len: usize) -> Value {
    Value::Object(ObjectRef::new(ObjectData::with_kind(IndexMap::new(), ObjectKind::Ext(Box::new(Ext::View { kind: Arc::from(kind), buffer, offset, len })))))
}

/// A new typed array of `kind` holding `items` (converted).
pub(crate) fn typed_of(kind: &str, items: &[Value]) -> Result<Value> {
    let n = elem_size(kind);
    let mut bytes = vec![0u8; items.len() * n];
    for (i, v) in items.iter().enumerate() {
        encode(kind, v, &mut bytes[i * n..(i + 1) * n])?;
    }
    Ok(view(kind, buffer(bytes), 0, items.len()))
}

/// The bytes of a buffer object (a copy).
pub(crate) fn buffer_bytes(b: &Value) -> Option<Vec<u8>> {
    match b {
        Value::Object(o) => match o.borrow().ext() {
            Some(Ext::Buffer(bytes)) => Some(bytes.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// A view's (kind, buffer, byte offset, length), if `v` is one.
pub(crate) fn view_of(v: &Value) -> Option<(Arc<str>, Value, usize, usize)> {
    match v {
        Value::Object(o) => match o.borrow().ext() {
            Some(Ext::View { kind, buffer, offset, len }) => Some((kind.clone(), buffer.clone(), *offset, *len)),
            _ => None,
        },
        _ => None,
    }
}

/// The bytes a view sees (a copy).
pub(crate) fn view_bytes(v: &Value) -> Option<Vec<u8>> {
    let (kind, b, off, len) = view_of(v)?;
    let n = if kind.as_ref() == "DataView" { 1 } else { elem_size(&kind) };
    let bytes = buffer_bytes(&b)?;
    Some(bytes.get(off..off + len * n).map(<[u8]>::to_vec).unwrap_or_default())
}

/// A typed array's elements.
pub(crate) fn typed_items(v: &Value) -> Option<Vec<Value>> {
    let (kind, _, _, _) = view_of(v)?;
    if kind.as_ref() == "DataView" {
        return None;
    }
    let n = elem_size(&kind);
    let bytes = view_bytes(v)?;
    Some(bytes.chunks(n).map(|c| decode(&kind, c)).collect())
}

/// One element read from its bytes.
pub(crate) fn decode(kind: &str, b: &[u8]) -> Value {
    let int = |x: i64| Value::Int(x);
    match kind {
        "Int8Array" => int(b[0] as i8 as i64),
        "Uint8Array" | "Uint8ClampedArray" => int(b[0] as i64),
        "Int16Array" => int(i16::from_le_bytes([b[0], b[1]]) as i64),
        "Uint16Array" => int(u16::from_le_bytes([b[0], b[1]]) as i64),
        "Int32Array" => int(i32::from_le_bytes(b[..4].try_into().unwrap_or_default()) as i64),
        "Uint32Array" => int(u32::from_le_bytes(b[..4].try_into().unwrap_or_default()) as i64),
        "Float32Array" => {
            let f = f32::from_le_bytes(b[..4].try_into().unwrap_or_default()) as f64;
            super::builtins::narrow_number(f)
        }
        "Float64Array" => {
            let f = f64::from_le_bytes(b[..8].try_into().unwrap_or_default());
            if f == 0.0 && f.is_sign_negative() { Value::Float(f) } else { super::builtins::narrow_number(f) }
        }
        "BigInt64Array" => Value::BigInt(Arc::new(BigInt::from(i64::from_le_bytes(b[..8].try_into().unwrap_or_default())))),
        "BigUint64Array" => Value::BigInt(Arc::new(BigInt::from(u64::from_le_bytes(b[..8].try_into().unwrap_or_default())))),
        _ => Value::Undefined,
    }
}

/// ToInt32-like modular conversion to `bits` bits.
fn modular(n: f64, bits: u32) -> i64 {
    if !n.is_finite() {
        return 0;
    }
    let m = 2f64.powi(bits as i32);
    let r = n.trunc().rem_euclid(m);
    r as i64
}

/// One element written as bytes.
pub(crate) fn encode(kind: &str, v: &Value, out: &mut [u8]) -> Result<()> {
    if is_big(kind) {
        let b = match v {
            Value::BigInt(b) => (**b).clone(),
            other => super::bigint::to_bigint(other, false)?,
        };
        let m: BigInt = BigInt::from(1u8) << 64usize;
        let r = ((b % &m) + &m) % &m;
        let u = r.to_u64().unwrap_or(0);
        out.copy_from_slice(&u.to_le_bytes());
        return Ok(());
    }
    if matches!(v, Value::BigInt(_)) {
        return Err(ZapcodeError::TypeError("Cannot convert a BigInt value to a number".to_string()));
    }
    let n = v.to_number();
    match kind {
        "Int8Array" | "Uint8Array" => out[0] = modular(n, 8) as u8,
        "Uint8ClampedArray" => {
            out[0] = if n.is_nan() {
                0
            } else {
                let c = n.clamp(0.0, 255.0);
                // Round half to even.
                let f = c.floor();
                let d = c - f;
                (if d > 0.5 || (d == 0.5 && (f as u8) % 2 == 1) { f + 1.0 } else { f }) as u8
            }
        }
        "Int16Array" | "Uint16Array" => out.copy_from_slice(&(modular(n, 16) as u16).to_le_bytes()),
        "Int32Array" | "Uint32Array" => out.copy_from_slice(&(modular(n, 32) as u32).to_le_bytes()),
        "Float32Array" => out.copy_from_slice(&(n as f32).to_le_bytes()),
        "Float64Array" => out.copy_from_slice(&n.to_le_bytes()),
        _ => {}
    }
    Ok(())
}

/// Write element `i` of a view (out of range: nothing, as JavaScript).
pub(crate) fn set_elem(v: &Value, i: usize, x: &Value) -> Result<()> {
    let Some((kind, b, off, len)) = view_of(v) else { return Ok(()) };
    let n = elem_size(&kind);
    let mut tmp = vec![0u8; n];
    encode(&kind, x, &mut tmp)?;
    if i >= len {
        return Ok(());
    }
    if let Value::Object(bo) = &b {
        if let Some(Ext::Buffer(bytes)) = bo.borrow_mut().ext_mut() {
            let at = off + i * n;
            if at + n <= bytes.len() {
                bytes[at..at + n].copy_from_slice(&tmp);
            }
        }
    }
    Ok(())
}

/// (0027) The bytes a typed array views, overwritten with `src`.
pub(crate) fn write_bytes(v: &Value, src: &[u8]) -> Result<()> {
    let Some((kind, b, off, len)) = view_of(v) else { return Ok(()) };
    let n = (elem_size(&kind) * len).min(src.len());
    if let Value::Object(bo) = &b {
        if let Some(Ext::Buffer(bytes)) = bo.borrow_mut().ext_mut() {
            if off + n <= bytes.len() {
                bytes[off..off + n].copy_from_slice(&src[..n]);
            }
        }
    }
    Ok(())
}

/// Element `i` of a typed array.
pub(crate) fn get_elem(v: &Value, i: usize) -> Option<Value> {
    let (kind, b, off, len) = view_of(v)?;
    if i >= len || kind.as_ref() == "DataView" {
        return None;
    }
    let n = elem_size(&kind);
    let Value::Object(bo) = &b else { return None };
    let d = bo.borrow();
    let Some(Ext::Buffer(bytes)) = d.ext() else { return None };
    bytes.get(off + i * n..off + (i + 1) * n).map(|c| decode(&kind, c))
}

/// `new Uint8Array(…)` and the others: a length, an array-like or
/// iterable's items, another typed array's, or a buffer (with offset and
/// length).
pub(crate) fn construct_typed(kind: &str, args: &[Value]) -> Result<Value> {
    let n = elem_size(kind);
    match args.first() {
        None | Some(Value::Undefined | Value::Null) => Ok(view(kind, buffer(Vec::new()), 0, 0)),
        Some(v @ (Value::Int(_) | Value::Float(_))) => {
            let len = v.to_number();
            if !(len >= 0.0 && len.fract() == 0.0 && len <= 1e9) {
                return Err(ZapcodeError::RangeError(format!("Invalid typed array length: {}", v.to_js_string())));
            }
            Ok(view(kind, buffer(vec![0; len as usize * n]), 0, len as usize))
        }
        Some(b) if buffer_bytes(b).is_some() => {
            let total = buffer_bytes(b).map_or(0, |x| x.len());
            let off = args.get(1).map_or(0.0, |v| if matches!(v, Value::Undefined) { 0.0 } else { v.to_number() });
            if off.fract() != 0.0 || off < 0.0 || (off as usize) % n != 0 {
                return Err(ZapcodeError::RangeError(format!("start offset of {kind} should be a multiple of {n}")));
            }
            let off = off as usize;
            let len = match args.get(2) {
                None | Some(Value::Undefined) => {
                    if (total.saturating_sub(off)) % n != 0 {
                        return Err(ZapcodeError::RangeError(format!("byte length of {kind} should be a multiple of {n}")));
                    }
                    if off > total {
                        return Err(ZapcodeError::RangeError(format!("Start offset {off} is outside the bounds of the buffer")));
                    }
                    (total - off) / n
                }
                Some(l) => l.to_number() as usize,
            };
            if off + len * n > total {
                return Err(ZapcodeError::RangeError(format!("Invalid typed array length: {len}")));
            }
            Ok(view(kind, b.clone(), off, len))
        }
        Some(v) => {
            let items = match typed_items(v) {
                Some(items) => items,
                None => match v {
                    Value::Object(o) if o.borrow().get("length").is_some() => {
                        let len = o.borrow().get("length").map_or(0.0, Value::to_number) as usize;
                        (0..len).map(|i| o.borrow().get(i.to_string().as_str()).cloned().unwrap_or_default()).collect()
                    }
                    other => other.iterable_items().unwrap_or_default(),
                },
            };
            typed_of(kind, &items)
        }
    }
}

/// `new ArrayBuffer(n)`.
pub(crate) fn construct_buffer(args: &[Value]) -> Result<Value> {
    let n = args.first().map_or(0.0, |v| if matches!(v, Value::Undefined) { 0.0 } else { v.to_number() });
    if !(n >= 0.0 && n <= 1e9) || n.is_nan() {
        return Err(ZapcodeError::RangeError("Invalid array buffer length".to_string()));
    }
    Ok(buffer(vec![0; n as usize]))
}

/// `new DataView(buffer, offset, length)`.
pub(crate) fn construct_dataview(args: &[Value]) -> Result<Value> {
    let b = args.first().cloned().unwrap_or_default();
    let Some(bytes) = buffer_bytes(&b) else {
        return Err(ZapcodeError::TypeError("First argument to DataView constructor must be an ArrayBuffer".to_string()));
    };
    let off = args.get(1).map_or(0, |v| v.to_number().max(0.0) as usize);
    if off > bytes.len() {
        return Err(ZapcodeError::RangeError(format!("Start offset {off} is outside the bounds of the buffer")));
    }
    let len = match args.get(2) {
        None | Some(Value::Undefined) => bytes.len() - off,
        Some(l) => l.to_number().max(0.0) as usize,
    };
    if off + len > bytes.len() {
        return Err(ZapcodeError::RangeError(format!("Invalid DataView length {len}")));
    }
    Ok(view("DataView", b, off, len))
}

/// A `DataView`'s `getInt8(o)`, `setFloat64(o, v, le)` and the others.
pub(crate) fn dataview_call(v: &Value, method: &str, args: &[Value]) -> Result<Option<Value>> {
    let Some((_, b, off, len)) = view_of(v) else { return Ok(None) };
    let (get, ty) = match (method.strip_prefix("get"), method.strip_prefix("set")) {
        (Some(t), _) => (true, t),
        (_, Some(t)) => (false, t),
        _ => return Ok(None),
    };
    let kind = format!("{ty}Array");
    if !is_typed(&kind) || kind == "Uint8ClampedArray" {
        return Ok(None);
    }
    let n = elem_size(&kind);
    let at = args.first().map_or(0.0, Value::to_number);
    if !(at >= 0.0) || at as usize + n > len {
        return Err(ZapcodeError::RangeError("Offset is outside the bounds of the DataView".to_string()));
    }
    let at = off + at as usize;
    let little = args.get(if get { 1 } else { 2 }).is_some_and(Value::is_truthy);
    let Value::Object(bo) = &b else { return Ok(None) };
    if get {
        let d = bo.borrow();
        let Some(Ext::Buffer(bytes)) = d.ext() else { return Ok(None) };
        let mut c = bytes[at..at + n].to_vec();
        if !little {
            c.reverse();
        }
        Ok(Some(decode(&kind, &c)))
    } else {
        let mut c = vec![0u8; n];
        encode(&kind, args.get(1).unwrap_or(&Value::Undefined), &mut c)?;
        if !little {
            c.reverse();
        }
        if let Some(Ext::Buffer(bytes)) = bo.borrow_mut().ext_mut() {
            bytes[at..at + n].copy_from_slice(&c);
        }
        Ok(Some(Value::Undefined))
    }
}

/// `TextEncoder.prototype.encode(s)`: UTF-8 (a lone surrogate as U+FFFD).
pub(crate) fn encode_utf8(s: &str) -> Value {
    let bytes = crate::utf16::display(s).as_bytes().to_vec();
    let n = bytes.len();
    view("Uint8Array", buffer(bytes), 0, n)
}

/// (0031) A string's bytes in one of node's encodings, as `Buffer.from`
/// makes them: UTF-8 (a lone surrogate as U+FFFD), Latin-1 and ASCII (each
/// unit's low byte), UTF-16LE, hex (up to the first pair that isn't),
/// base64 and base64url (forgiving: other characters skipped, up to the
/// first `=`).
pub(crate) fn bytes_of(s: &str, enc: &str) -> Option<Vec<u8>> {
    Some(match enc {
        "utf8" => crate::utf16::display(s).as_bytes().to_vec(),
        "latin1" | "ascii" => crate::utf16::units(s).into_iter().map(|u| u as u8).collect(),
        "utf16le" => crate::utf16::units(s).into_iter().flat_map(|u| u.to_le_bytes()).collect(),
        "hex" => {
            let b = s.as_bytes();
            let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
            let mut out = Vec::with_capacity(b.len() / 2);
            for p in b.chunks_exact(2) {
                match (digit(p[0]), digit(p[1])) {
                    (Some(h), Some(l)) => out.push(h << 4 | l),
                    _ => break,
                }
            }
            out
        }
        "base64" | "base64url" => {
            let mut sextets = Vec::with_capacity(s.len());
            for c in s.bytes() {
                let v = match c {
                    b'A'..=b'Z' => c - b'A',
                    b'a'..=b'z' => c - b'a' + 26,
                    b'0'..=b'9' => c - b'0' + 52,
                    b'+' | b'-' => 62,
                    b'/' | b'_' => 63,
                    b'=' => break,
                    _ => continue,
                };
                sextets.push(v);
            }
            if sextets.len() % 4 == 1 {
                sextets.pop();
            }
            let mut out = Vec::with_capacity(sextets.len() * 3 / 4);
            for q in sextets.chunks(4) {
                let n = q.iter().enumerate().fold(0u32, |n, (i, &v)| n | (u32::from(v) << (18 - 6 * i)));
                let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
                out.extend_from_slice(&bytes[..q.len() - 1]);
            }
            out
        }
        _ => return None,
    })
}

/// (0031) Bytes as a string in one of node's encodings, as a `Buffer`'s
/// `toString(enc)`: UTF-8 (malformed sequences as U+FFFD, a BOM kept),
/// Latin-1, ASCII (each byte's low 7 bits), UTF-16LE (an odd last byte
/// left out), lowercase hex, base64 (padded) and base64url (not).
pub(crate) fn text_of(b: &[u8], enc: &str) -> Option<String> {
    Some(match enc {
        "utf8" => crate::utf16::inward(&String::from_utf8_lossy(b)).into_owned(),
        "latin1" => crate::utf16::from_units(&b.iter().map(|&x| u16::from(x)).collect::<Vec<_>>()),
        "ascii" => crate::utf16::from_units(&b.iter().map(|&x| u16::from(x & 0x7f)).collect::<Vec<_>>()),
        "utf16le" => crate::utf16::from_units(&b.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect::<Vec<_>>()),
        "hex" => {
            let mut out = String::with_capacity(b.len() * 2);
            for x in b {
                out.push_str(&format!("{x:02x}"));
            }
            out
        }
        "base64" | "base64url" => {
            let url = enc == "base64url";
            let alphabet: &[u8; 64] = if url { b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_" } else { B64 };
            let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
            for c in b.chunks(3) {
                let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
                for i in 0..4 {
                    if i <= c.len() {
                        out.push(char::from(alphabet[((n >> (18 - 6 * i)) & 63) as usize]));
                    } else if !url {
                        out.push('=');
                    }
                }
            }
            out
        }
        _ => return None,
    })
}

/// `TextDecoder.prototype.decode(bytes)`.
pub(crate) fn decode_utf8(v: &Value, fatal: bool, ignore_bom: bool) -> Result<String> {
    let bytes = match v {
        Value::Undefined => Vec::new(),
        v => view_bytes(v).or_else(|| buffer_bytes(v)).ok_or_else(|| {
            ZapcodeError::TypeError("The \"list\" argument must be an instance of SharedArrayBuffer, ArrayBuffer or ArrayBufferView.".to_string())
        })?,
    };
    let b: &[u8] = if !ignore_bom && bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { &bytes[3..] } else { &bytes };
    if fatal {
        return std::str::from_utf8(b).map(|s| crate::utf16::inward(s).into_owned()).map_err(|_| ZapcodeError::TypeError("The encoded data was not valid for encoding utf-8".to_string()));
    }
    Ok(crate::utf16::inward(&String::from_utf8_lossy(b)).into_owned())
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// `btoa(s)`: each unit a byte (a unit past 255 is an error).
pub(crate) fn btoa(s: &str) -> Result<String> {
    let u = crate::utf16::units(s);
    if u.iter().any(|&c| c > 255) {
        return Err(super::clone::invalid_character());
    }
    let bytes: Vec<u8> = u.iter().map(|&c| c as u8).collect();
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(char::from(B64[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    Ok(out)
}

/// `atob(s)`: forgiving base64 (white space ignored), each byte a unit.
pub(crate) fn atob(s: &str) -> Result<String> {
    let mut clean: Vec<u8> = s.bytes().filter(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\x0C' | b'\r')).collect();
    if clean.len() % 4 == 0 && clean.ends_with(b"==") {
        clean.truncate(clean.len() - 2);
    } else if clean.len() % 4 == 0 && clean.ends_with(b"=") {
        clean.truncate(clean.len() - 1);
    }
    if clean.len() % 4 == 1 || clean.iter().any(|b| !B64.contains(b)) {
        return Err(super::clone::invalid_character());
    }
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for b in clean {
        let v = B64.iter().position(|&x| x == b).unwrap_or(0) as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u16);
        }
    }
    Ok(crate::utf16::from_units(&out))
}
