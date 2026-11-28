//! (0025) BigInt: literals, `BigInt(x)`, the operators (both operands
//! BigInts, or a `TypeError` as V8 words it), comparisons and `==` with
//! numbers and strings, `toString(radix)`, `BigInt.asIntN`/`asUintN`.

use std::cmp::Ordering;
use std::sync::Arc;

use num_bigint::{BigInt, Sign};
use num_integer::Integer;
use num_traits::{FromPrimitive, One, Signed, ToPrimitive, Zero};

use crate::compiler::instruction::Instruction;
use crate::error::{Result, ZapcodeError};
use crate::value::Value;

/// The most bits a BigInt may have here (V8's limit is about a billion; a
/// sandbox has less memory).
const MAX_BITS: u64 = 1 << 24;

pub(crate) fn big(b: BigInt) -> Result<Value> {
    if b.bits() > MAX_BITS {
        return Err(ZapcodeError::RangeError("Maximum BigInt size exceeded".to_string()));
    }
    Ok(Value::BigInt(Arc::new(b)))
}

/// A literal's digits (base 10, as oxc gives them).
pub(crate) fn literal(digits: &str) -> Value {
    Value::BigInt(Arc::new(digits.parse::<BigInt>().unwrap_or_default()))
}

/// StringToBigInt: `None` if the text is no BigInt.
pub(crate) fn parse_str(s: &str) -> Option<BigInt> {
    let t = s.trim_matches(crate::utf16::is_js_space);
    if t.is_empty() {
        return Some(BigInt::zero());
    }
    let (radix, digits) = match t.get(..2) {
        Some("0x" | "0X") => (16, &t[2..]),
        Some("0o" | "0O") => (8, &t[2..]),
        Some("0b" | "0B") => (2, &t[2..]),
        _ => (10, t),
    };
    let (neg, digits) = if radix == 10 {
        match digits.as_bytes()[0] {
            b'-' => (true, &digits[1..]),
            b'+' => (false, &digits[1..]),
            _ => (false, digits),
        }
    } else {
        (false, digits)
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    let n = BigInt::parse_bytes(digits.as_bytes(), radix)?;
    Some(if neg { -n } else { n })
}

/// `BigInt(v)` (also ToBigInt where a conversion is asked for).
pub(crate) fn to_bigint(v: &Value, constructor: bool) -> Result<BigInt> {
    match v {
        Value::BigInt(b) => Ok((**b).clone()),
        Value::Bool(b) => Ok(BigInt::from(*b as u8)),
        Value::Int(n) if constructor => Ok(BigInt::from(*n)),
        Value::Float(f) if constructor => {
            if f.is_finite() && f.fract() == 0.0 {
                Ok(BigInt::from_f64(*f).unwrap_or_default())
            } else {
                Err(ZapcodeError::RangeError(format!("The number {} cannot be converted to a BigInt because it is not an integer", v.to_js_string())))
            }
        }
        Value::String(s) => parse_str(s).ok_or_else(|| ZapcodeError::SyntaxError(format!("Cannot convert {s} to a BigInt"))),
        Value::Undefined | Value::Null => Err(ZapcodeError::TypeError(format!("Cannot convert {} to a BigInt", v.to_js_string()))),
        Value::Symbol(_) => Err(ZapcodeError::TypeError("Cannot convert Symbol() to a BigInt".to_string())),
        Value::Int(_) | Value::Float(_) => Err(ZapcodeError::TypeError(format!("Cannot convert {} to a BigInt", v.to_js_string()))),
        other => {
            let s = other.to_js_string();
            parse_str(&s).ok_or_else(|| ZapcodeError::SyntaxError(format!("Cannot convert {s} to a BigInt")))
        }
    }
}

fn mix() -> ZapcodeError {
    ZapcodeError::TypeError("Cannot mix BigInt and other types, use explicit conversions".to_string())
}

/// A bigint compared with a number (exactly).
fn cmp_num(b: &BigInt, f: f64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    if f.is_infinite() {
        return Some(if f > 0.0 { Ordering::Less } else { Ordering::Greater });
    }
    let fl = f.floor();
    let whole = BigInt::from_f64(fl)?;
    match b.cmp(&whole) {
        Ordering::Equal if f > fl => Some(Ordering::Less),
        o => Some(o),
    }
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Int(n) => Some(*n as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

/// `a < b` and the like when either is a BigInt (primitives only): `None`
/// is undefined (false).
pub(crate) fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::BigInt(x), Value::BigInt(y)) => Some(x.cmp(y)),
        (Value::BigInt(x), Value::String(s)) => parse_str(s).map(|y| (**x).cmp(&y)),
        (Value::String(s), Value::BigInt(y)) => parse_str(s).map(|x| x.cmp(y)),
        (Value::BigInt(x), other) => cmp_num(x, num(other).unwrap_or_else(|| other.to_number())),
        (other, Value::BigInt(y)) => cmp_num(y, num(other).unwrap_or_else(|| other.to_number())).map(Ordering::reverse),
        _ => None,
    }
}

/// `a == b` when either is a BigInt and the other a primitive.
pub(crate) fn loose_eq(a: &Value, b: &Value) -> Option<bool> {
    let (x, other) = match (a, b) {
        (Value::BigInt(x), Value::BigInt(y)) => return Some(x == y),
        (Value::BigInt(x), o) | (o, Value::BigInt(x)) => (x, o),
        _ => return None,
    };
    Some(match other {
        Value::String(s) => parse_str(s).is_some_and(|y| **x == y),
        Value::Int(_) | Value::Float(_) => cmp_num(x, num(other).unwrap_or(f64::NAN)) == Some(Ordering::Equal),
        Value::Bool(t) => **x == BigInt::from(*t as u8),
        _ => false,
    })
}

/// A shift count: a BigInt that fits.
fn shift_of(b: &BigInt) -> Result<i64> {
    b.to_i64().filter(|n| n.unsigned_abs() <= MAX_BITS).ok_or_else(|| ZapcodeError::RangeError("Maximum BigInt size exceeded".to_string()))
}

/// A binary operator with a BigInt operand (both primitives, the
/// string-concatenating `+` and comparisons handled before): `None` if
/// neither is one.
pub(crate) fn binary(instr: &Instruction, a: &Value, b: &Value) -> Result<Option<Value>> {
    let (x, y) = match (a, b) {
        (Value::BigInt(x), Value::BigInt(y)) => (x, y),
        (Value::BigInt(_), _) | (_, Value::BigInt(_)) => {
            return match instr {
                Instruction::Ushr if matches!((a, b), (Value::BigInt(_), Value::BigInt(_))) => Err(ushr()),
                _ => Err(mix()),
            }
        }
        _ => return Ok(None),
    };
    let (x, y): (&BigInt, &BigInt) = (x, y);
    let r = match instr {
        Instruction::Add => x + y,
        Instruction::Sub => x - y,
        Instruction::Mul => {
            if x.bits() + y.bits() > MAX_BITS {
                return Err(ZapcodeError::RangeError("Maximum BigInt size exceeded".to_string()));
            }
            x * y
        }
        Instruction::Div => {
            if y.is_zero() {
                return Err(ZapcodeError::RangeError("Division by zero".to_string()));
            }
            x / y
        }
        Instruction::Rem => {
            if y.is_zero() {
                return Err(ZapcodeError::RangeError("Division by zero".to_string()));
            }
            x % y
        }
        Instruction::Pow => {
            if y.is_negative() {
                return Err(ZapcodeError::RangeError("undefined must be positive".to_string()));
            }
            if x.is_zero() || x.is_one() {
                if y.is_zero() { BigInt::one() } else { x.clone() }
            } else if x == &BigInt::from(-1) {
                if y.is_even() { BigInt::one() } else { x.clone() }
            } else {
                let e = y.to_u64().filter(|e| e.saturating_mul(x.bits()) <= MAX_BITS).ok_or_else(|| ZapcodeError::RangeError("Maximum BigInt size exceeded".to_string()))?;
                num_traits::pow::Pow::pow(x, e)
            }
        }
        Instruction::BitAnd => x & y,
        Instruction::BitOr => x | y,
        Instruction::BitXor => x ^ y,
        Instruction::Shl => {
            let n = shift_of(y)?;
            if n >= 0 { x << (n as usize) } else { x >> ((-n) as usize) }
        }
        Instruction::Shr => {
            let n = shift_of(y)?;
            if n >= 0 { x >> (n as usize) } else { x << ((-n) as usize) }
        }
        Instruction::Ushr => return Err(ushr()),
        _ => return Ok(None),
    };
    big(r).map(Some)
}

fn ushr() -> ZapcodeError {
    ZapcodeError::TypeError("BigInts have no unsigned right shift, use >> instead".to_string())
}

/// `-x`, `~x`, `++`, `--` of a BigInt.
pub(crate) fn unary(instr: &Instruction, x: &BigInt) -> Result<Option<Value>> {
    Ok(Some(match instr {
        Instruction::BitNot => Value::BigInt(Arc::new(-x - 1)),
        Instruction::Increment => big(x + 1)?,
        Instruction::Decrement => big(x - 1)?,
        Instruction::ToNumber => Value::BigInt(Arc::new(x.clone())),
        Instruction::Neg => Value::BigInt(Arc::new(-x)),
        _ => return Ok(None),
    }))
}

/// `x.toString(radix)`.
pub(crate) fn to_radix(x: &BigInt, radix: u32) -> String {
    x.to_str_radix(radix)
}

/// `BigInt.asIntN(bits, x)` / `BigInt.asUintN(bits, x)`.
pub(crate) fn as_n(signed: bool, bits: &Value, x: &Value) -> Result<Value> {
    let n = bits.to_number();
    let n = if n.is_nan() { 0.0 } else { n.trunc() };
    if !(0.0..=9007199254740991.0).contains(&n) {
        return Err(ZapcodeError::RangeError("Invalid value: not (convertible to) a safe integer".to_string()));
    }
    let x = to_bigint(x, false)?;
    let n = n as u64;
    if n > MAX_BITS {
        return big(x);
    }
    let m = BigInt::one() << (n as usize);
    let mut r = x.mod_floor(&m);
    if signed && n > 0 && r >= (BigInt::one() << ((n - 1) as usize)) {
        r -= m;
    }
    if n == 0 {
        r = BigInt::zero();
    }
    big(r)
}

/// The sign as a number (for `Number(x)`).
pub(crate) fn to_f64(x: &BigInt) -> f64 {
    x.to_f64().unwrap_or(if x.sign() == Sign::Minus { f64::NEG_INFINITY } else { f64::INFINITY })
}
