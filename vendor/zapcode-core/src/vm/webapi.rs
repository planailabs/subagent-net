//! (0027) `performance` and `crypto`, never the machine's clock or RNG.
//!
//! `performance.now()` is the run's clock (the script's logged `__now()`,
//! as timers read it, else the VM's own) less its first reading, which is
//! `performance.timeOrigin`. `crypto.randomUUID()` and
//! `crypto.getRandomValues()` read the script's `__random()` once per use
//! (the host's logged randomness): each reading is mixed into a SHA-256
//! state the bytes are drawn from, so a run replays to the same bytes;
//! without the hook the VM's own sequence is used. `crypto.subtle.digest`
//! (SHA-1, SHA-256, SHA-384, SHA-512) is pure.

use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};

use super::tasks::Pending;
use super::{binary, builtin_method, builtins, Vm};
use crate::error::{Result, ZapcodeError};
use crate::value::Value;

/// The names `performance` has.
pub(crate) fn performance_member(name: &str) -> Option<super::Got> {
    Some(match name {
        "now" | "toJSON" => super::Got::Value(builtin_method("performance", name)),
        "timeOrigin" => super::Got::Getter(builtin_method("performance", "@timeOrigin")),
        _ => return None,
    })
}

/// The names `crypto` (and `crypto.subtle`) have.
pub(crate) fn crypto_member(object: &str, name: &str) -> Option<super::Got> {
    Some(super::Got::Value(match (object, name) {
        ("crypto", "randomUUID" | "getRandomValues") => builtin_method("crypto", name),
        ("crypto", "subtle") => builtins::builtin_object("crypto.subtle"),
        ("crypto.subtle", "digest") => builtin_method("crypto.subtle", name),
        _ => return None,
    }))
}

fn number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        Value::Int(n as i64)
    } else {
        Value::Float(n)
    }
}

impl Vm {
    /// `performance.*`, `crypto.*`, `crypto.subtle.*` and their second
    /// halves (once the clock or randomness was read): what one gives is
    /// pushed, or a task started that pushes it.
    pub(crate) fn web_api(&mut self, object: &str, method: &str, args: Vec<Value>) -> Result<()> {
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        match (object, method) {
            ("performance", "now") => self.with_clock(Pending::new(builtin_method("__webapi__", "since"), Value::Undefined, Vec::new())),
            ("performance", "@timeOrigin") => self.with_clock(Pending::new(builtin_method("__webapi__", "origin"), Value::Undefined, Vec::new())),
            ("performance", "toJSON") => self.with_clock(Pending::new(builtin_method("__webapi__", "json"), Value::Undefined, Vec::new())),
            ("__webapi__", "since" | "origin" | "json") => {
                let t = arg(0).to_number();
                let origin = self.timers.origin.unwrap_or(t);
                let v = match method {
                    "since" => number(t - origin),
                    "origin" => number(origin),
                    _ => {
                        let mut m = indexmap::IndexMap::new();
                        m.insert(std::sync::Arc::from("timeOrigin"), number(origin));
                        Value::object(m)
                    }
                };
                self.push_new(v)
            }
            ("crypto", "randomUUID") => self.with_random(Pending::new(builtin_method("__webapi__", "uuid"), Value::Undefined, Vec::new())),
            ("crypto", "getRandomValues") => {
                let ta = arg(0);
                let kind = match binary::view_of(&ta) {
                    Some((k, ..)) if k.as_ref() != "DataView" && !k.starts_with("Float") => k,
                    Some(_) => return Err(builtins::with_above(ZapcodeError::Thrown(named_error("TypeMismatchError", "The data argument must be an integer-type TypedArray")), &["Crypto.getRandomValues (node:internal/crypto/random:325:11)", "Crypto.getRandomValues (node:internal/crypto/webcrypto:981:10)"])),
                    None => {
                        return Err(ZapcodeError::TypeError(format!(
                            "The \"typedArray\" argument must be an instance of Int8Array, Int16Array, Int32Array, Uint8Array, Uint16Array, Uint32Array, Uint8ClampedArray, BigInt64Array, or BigUint64Array. Received {}",
                            match &ta {
                                Value::Undefined => "undefined".to_string(),
                                Value::Null => "null".to_string(),
                                v => format!("an instance of {}", builtins::builtin_name(v).map_or("Object".to_string(), |n| n.to_string())),
                            }
                        )))
                    }
                };
                let bytes = binary::view_bytes(&ta).map_or(0, |b| b.len());
                if bytes > 65536 {
                    let e = named_error("QuotaExceededError", "The requested length exceeds 65,536 bytes");
                    return Err(builtins::with_above(ZapcodeError::Thrown(e), &["Crypto.getRandomValues (node:internal/crypto/random:330:11)", "Crypto.getRandomValues (node:internal/crypto/webcrypto:981:10)"]));
                }
                let _ = kind;
                self.with_random(Pending::new(builtin_method("__webapi__", "fill"), Value::Undefined, vec![ta]))
            }
            ("__webapi__", "uuid") => {
                self.mix(arg(0).to_number());
                let mut b = self.draw(16);
                b[6] = (b[6] & 0x0f) | 0x40;
                b[8] = (b[8] & 0x3f) | 0x80;
                let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
                let s = format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]);
                self.push_new(Value::String(std::sync::Arc::from(s.as_str())))
            }
            ("__webapi__", "fill") => {
                let ta = arg(0);
                self.mix(arg(1).to_number());
                let n = binary::view_bytes(&ta).map_or(0, |b| b.len());
                let bytes = self.draw(n);
                binary::write_bytes(&ta, &bytes)?;
                self.push(ta)
            }
            ("crypto.subtle", "digest") => {
                let p = match digest(&arg(0), &arg(1)) {
                    Ok(bytes) => builtins::make_resolved_promise(binary::buffer(bytes)),
                    Err(e) => builtins::rejected_promise(e, false),
                };
                self.tracker.track_allocation(&self.limits)?;
                self.push_new(p)
            }
            _ => Err(ZapcodeError::TypeError(format!("{object}.{method} is not a function"))),
        }
    }

    /// The randomness read: mixed into the state.
    fn mix(&mut self, r: f64) {
        let mut h = Sha256::new();
        h.update(&self.timers.entropy);
        h.update(r.to_bits().to_le_bytes());
        self.timers.entropy = h.finalize().to_vec();
        self.timers.drawn = 0;
    }

    /// `n` bytes drawn from the state.
    fn draw(&mut self, n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(n + 32);
        while out.len() < n {
            let mut h = Sha256::new();
            h.update(&self.timers.entropy);
            h.update(self.timers.drawn.to_le_bytes());
            self.timers.drawn += 1;
            out.extend_from_slice(&h.finalize());
        }
        out.truncate(n);
        out
    }
}

/// (0031) The hash `alg` of `bytes` (`__digest`).
pub(crate) fn hash(alg: &str, bytes: &[u8]) -> Option<Vec<u8>> {
    Some(match alg {
        "md5" => md5::Md5::digest(bytes).to_vec(),
        "sha1" => Sha1::digest(bytes).to_vec(),
        "sha224" => sha2::Sha224::digest(bytes).to_vec(),
        "sha256" => Sha256::digest(bytes).to_vec(),
        "sha384" => Sha384::digest(bytes).to_vec(),
        "sha512" => Sha512::digest(bytes).to_vec(),
        "sha512_224" => sha2::Sha512_224::digest(bytes).to_vec(),
        "sha512_256" => sha2::Sha512_256::digest(bytes).to_vec(),
        _ => return None,
    })
}

/// `crypto.subtle.digest(algorithm, data)`'s bytes, or the error it rejects with.
fn digest(alg: &Value, data: &Value) -> std::result::Result<Vec<u8>, Value> {
    let name = match alg {
        Value::Object(o) => o.borrow().get("name").map(|v| v.to_js_string()),
        Value::String(s) => Some(s.to_string()),
        _ => None,
    };
    let Some(name) = name else {
        return Err(builtins::make_error("TypeError", "Algorithm: Unrecognized name"));
    };
    let bytes = binary::view_bytes(data).or_else(|| binary::buffer_bytes(data));
    let Some(bytes) = bytes else {
        return Err(builtins::make_error("TypeError", "Failed to execute 'digest' on 'SubtleCrypto': 2nd argument is not instance of ArrayBuffer, Buffer, TypedArray, or DataView."));
    };
    Ok(match name.to_ascii_uppercase().as_str() {
        "SHA-1" => Sha1::digest(&bytes).to_vec(),
        "SHA-256" => Sha256::digest(&bytes).to_vec(),
        "SHA-384" => Sha384::digest(&bytes).to_vec(),
        "SHA-512" => Sha512::digest(&bytes).to_vec(),
        _ => return Err(named_error("NotSupportedError", "Unrecognized algorithm name")),
    })
}

/// An error named as a `DOMException` of that name is.
fn named_error(name: &str, message: &str) -> Value {
    let e = builtins::make_error("Error", message);
    if let Value::Object(o) = &e {
        let mut d = o.borrow_mut();
        d.insert(std::sync::Arc::from("name"), Value::String(std::sync::Arc::from(name)));
        d.hide(std::sync::Arc::from("name"));
        // (0031) Its legacy code, as a `DOMException`'s.
        let code = match name {
            "NotSupportedError" => 9,
            "TypeMismatchError" => 17,
            "QuotaExceededError" => 22,
            _ => 0,
        };
        d.insert(std::sync::Arc::from("code"), Value::Int(code));
        d.hide(std::sync::Arc::from("code"));
        d.set_symbol(std::sync::Arc::from(crate::value::DOM_MARK), Value::Bool(true));
    }
    e
}
