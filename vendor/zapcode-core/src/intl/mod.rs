//! ECMA-402 (`Intl`) for a sandboxed JS interpreter, built on ICU4X 2.2 (CLDR 48.2) and
//! jiff's bundled tzdb, aiming at byte-for-byte equality with node v22 (ICU 78.3 / CLDR 48 / tzdata 2026a).
//!
//! # Determinism
//! Nothing here depends on the host: the default locale is always `"en-US"`, the default time
//! zone is always `"UTC"`, and no environment variable (`LANG`, `TZ`, ...), system file
//! (`/usr/share/zoneinfo`, ...) or clock is ever read. All locale data is compiled into the binary
//! (ICU4X `compiled_data`, jiff `tzdb-bundle-always`, and the tables under `data/`).
//!
//! # Shape
//! Constructors take the canonicalised list of requested locales (`&[String]`, empty = default)
//! and a [`Get`] callback that reads one option property at a time (the VM converts the JS value to
//! an [`OptVal`]); ECMA-402's `GetOption` coercions are applied here. Formatter structs hold only
//! resolved options, are `Clone + Debug + Serialize + Deserialize`, and build ICU objects on demand.

use serde::{Deserialize, Serialize};

pub mod collator;
pub mod datetime;
pub mod displaynames;
pub mod list;
pub mod locale;
pub mod number;
pub mod plural;
pub mod relative;
pub mod segmenter;

pub use collator::Collator;
pub use datetime::{DateTimeFormat, DtDefaults, DtRequired};
pub use displaynames::DisplayNames;
pub use list::ListFormat;
pub use locale::{default_locale, get_canonical_locales, supported_values_of, Locale};
pub use number::{bigint_to_locale_string, number_to_locale_string, NumArg, NumberFormat};
pub use collator::locale_compare;
pub use plural::PluralRules;
pub use relative::RelativeTimeFormat;
pub use segmenter::{Segment, Segmenter};

/// An option property value as read from the JS options object (already converted by the VM).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum OptVal {
    /// Missing or `undefined`.
    Undefined,
    /// A boolean.
    Bool(bool),
    /// A number.
    Num(f64),
    /// A string.
    Str(String),
    /// An array of strings (e.g. resolvedOptions().pluralCategories); as input, an array (ToString joins with ",").
    List(Vec<String>),
}

/// The JS error constructor to throw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrKind {
    /// RangeError
    Range,
    /// TypeError
    Type,
}

/// An error to be thrown as `new RangeError(message)` / `new TypeError(message)`; worded as V8's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntlError {
    /// Which error constructor.
    pub kind: ErrKind,
    /// The message, exactly as V8 words it.
    pub message: String,
}

impl IntlError {
    /// A RangeError.
    pub fn range(m: impl Into<String>) -> Self {
        IntlError { kind: ErrKind::Range, message: m.into() }
    }
    /// A TypeError.
    pub fn type_err(m: impl Into<String>) -> Self {
        IntlError { kind: ErrKind::Type, message: m.into() }
    }
}

impl std::fmt::Display for IntlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let k = match self.kind {
            ErrKind::Range => "RangeError",
            ErrKind::Type => "TypeError",
        };
        write!(f, "{k}: {}", self.message)
    }
}

impl std::error::Error for IntlError {}

/// Result type of this module.
pub type Result<T> = std::result::Result<T, IntlError>;

/// Reads one option property (`get("style")`); missing properties are `OptVal::Undefined`.
pub type Get<'a> = &'a mut dyn FnMut(&str) -> OptVal;

/// A getter for an absent options object (every property undefined).
pub fn no_options(_: &str) -> OptVal {
    OptVal::Undefined
}

/// One element of a `formatToParts` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// The `type` property.
    pub typ: String,
    /// The `value` property.
    pub value: String,
    /// An extra property, e.g. `("source", "startRange")` or `("unit", "day")`.
    pub extra: Option<(String, String)>,
}

impl Part {
    /// A part without extra property.
    pub fn new(typ: impl Into<String>, value: impl Into<String>) -> Self {
        Part { typ: typ.into(), value: value.into(), extra: None }
    }
    /// A part with an extra property.
    pub fn with(typ: impl Into<String>, value: impl Into<String>, k: &str, v: impl Into<String>) -> Self {
        Part { typ: typ.into(), value: value.into(), extra: Some((k.into(), v.into())) }
    }
}

/// Concatenates the values of parts.
pub fn join_parts(parts: &[Part]) -> String {
    parts.iter().map(|p| p.value.as_str()).collect()
}

// ---------------------------------------------------------------------------------------------
// Number helpers shared by all modules.

/// Shortest round-trip decimal digits of a finite, non-zero |x| and the exponent `n` such that
/// |x| = 0.d1d2d3... × 10^n (ECMA-262 Number::toString's `s` and `n`).
pub(crate) fn shortest_digits(x: f64) -> (String, i32) {
    let s = format!("{:e}", x.abs());
    let (mant, exp) = s.split_once('e').unwrap();
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let e: i32 = exp.parse().unwrap();
    (digits, e + 1)
}

/// ECMA-262 Number::toString(x) (radix 10).
pub fn js_number_to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x == 0.0 {
        return "0".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    let sign = if x < 0.0 { "-" } else { "" };
    let (d, n) = shortest_digits(x);
    let k = d.len() as i32;
    let body = if k <= n && n <= 21 {
        format!("{d}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &d[..n as usize], &d[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{d}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let es = if e >= 0 { format!("+{e}") } else { format!("{e}") };
        if k == 1 {
            format!("{d}e{es}")
        } else {
            format!("{}.{}e{es}", &d[..1], &d[1..])
        }
    };
    format!("{sign}{body}")
}

/// ECMA-262 ToString of an option value.
pub(crate) fn opt_to_string(v: &OptVal) -> String {
    match v {
        OptVal::Undefined => "undefined".into(),
        OptVal::Bool(b) => b.to_string(),
        OptVal::Num(n) => js_number_to_string(*n),
        OptVal::Str(s) => s.clone(),
        OptVal::List(l) => l.join(","),
    }
}

/// ECMA-262 ToNumber of an option value.
pub(crate) fn opt_to_number(v: &OptVal) -> f64 {
    match v {
        OptVal::Undefined => f64::NAN,
        OptVal::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        OptVal::Num(n) => *n,
        OptVal::Str(s) => str_to_number(s),
        OptVal::List(l) => match l.len() {
            0 => 0.0,
            1 => str_to_number(&l[0]),
            _ => f64::NAN,
        },
    }
}

/// ECMA-262 StringToNumber (decimal, hex/octal/binary literals, Infinity, whitespace).
pub(crate) fn str_to_number(s: &str) -> f64 {
    let t = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if t.is_empty() {
        return 0.0;
    }
    for (p, r) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(rest) = t.strip_prefix(p) {
            if rest.is_empty() {
                return f64::NAN;
            }
            let mut v = 0f64;
            for c in rest.chars() {
                match c.to_digit(r) {
                    Some(d) => v = v * r as f64 + d as f64,
                    None => return f64::NAN,
                }
            }
            return v;
        }
    }
    let (neg, u) = match t.as_bytes()[0] {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    let v = if u == "Infinity" {
        f64::INFINITY
    } else if u.is_empty()
        || !u.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'e' || b == b'E' || b == b'+' || b == b'-')
        || u.starts_with(['e', 'E'])
        || u == "."
    {
        return f64::NAN;
    } else {
        match u.parse::<f64>() {
            Ok(v) => v,
            Err(_) => return f64::NAN,
        }
    };
    if neg {
        -v
    } else {
        v
    }
}

/// ECMA-262 ToBoolean of an option value.
pub(crate) fn opt_to_bool(v: &OptVal) -> bool {
    match v {
        OptVal::Undefined => false,
        OptVal::Bool(b) => *b,
        OptVal::Num(n) => !(*n == 0.0 || n.is_nan()),
        OptVal::Str(s) => !s.is_empty(),
        OptVal::List(_) => true,
    }
}

/// ECMA-402 GetOption for a string option: `allowed` empty = any value; error worded as V8's
/// ("Value x out of range for <caller> options property <prop>").
pub(crate) fn get_string_opt(
    get: &mut dyn FnMut(&str) -> OptVal,
    prop: &str,
    allowed: &[&str],
    caller: &str,
) -> Result<Option<String>> {
    let v = get(prop);
    if v == OptVal::Undefined {
        return Ok(None);
    }
    let s = opt_to_string(&v);
    if !allowed.is_empty() && !allowed.contains(&s.as_str()) {
        return Err(IntlError::range(format!("Value {s} out of range for {caller} options property {prop}")));
    }
    Ok(Some(s))
}

/// ECMA-402 GetOption for a boolean option.
pub(crate) fn get_bool_opt(get: &mut dyn FnMut(&str) -> OptVal, prop: &str) -> Option<bool> {
    let v = get(prop);
    if v == OptVal::Undefined {
        None
    } else {
        Some(opt_to_bool(&v))
    }
}

/// ECMA-402 GetNumberOption / DefaultNumberOption: integer in [min, max] (floored), V8's error text.
pub(crate) fn get_number_opt(
    get: &mut dyn FnMut(&str) -> OptVal,
    prop: &str,
    min: f64,
    max: f64,
) -> Result<Option<f64>> {
    let v = get(prop);
    default_number_opt(&v, prop, min, max)
}

/// ECMA-402 DefaultNumberOption on an already-read value.
pub(crate) fn default_number_opt(v: &OptVal, prop: &str, min: f64, max: f64) -> Result<Option<f64>> {
    if *v == OptVal::Undefined {
        return Ok(None);
    }
    let n = opt_to_number(v);
    if n.is_nan() || n < min || n > max {
        return Err(IntlError::range(format!("{prop} value is out of range.")));
    }
    Ok(Some(n.floor()))
}

/// Shorthand for an `OptVal::Str`.
pub(crate) fn s(v: impl Into<String>) -> OptVal {
    OptVal::Str(v.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn number_to_string() {
        for (x, e) in [
            (1.0, "1"),
            (-1.5, "-1.5"),
            (1e21, "1e+21"),
            (1e20, "100000000000000000000"),
            (1.5e-7, "1.5e-7"),
            (0.000001, "0.000001"),
            (123.456, "123.456"),
            (0.1 + 0.2, "0.30000000000000004"),
        ] {
            assert_eq!(js_number_to_string(x), e);
        }
        assert_eq!(str_to_number(" 0x1f "), 31.0);
        assert_eq!(str_to_number("1e3"), 1000.0);
        assert!(str_to_number("abc").is_nan());
    }
}

// ---------------------------------------------------------------------------------------------
// Numbering systems shared by number and date formatting.

fn numsys_table() -> &'static std::collections::HashMap<&'static str, [char; 10]> {
    static T: std::sync::OnceLock<std::collections::HashMap<&'static str, [char; 10]>> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        include_str!("data/numsys.txt")
            .lines()
            .filter_map(|l| {
                let (k, d) = l.split_once(' ')?;
                let v: Vec<char> = d.chars().collect();
                Some((k, v.try_into().ok()?))
            })
            .collect()
    })
}

/// The ten digits of a numeric numbering system ("latn", "arab", ...), None if unknown/algorithmic.
pub(crate) fn nu_digits(nu: &str) -> Option<[char; 10]> {
    numsys_table().get(nu).copied()
}

/// The default numbering system of an available (data) locale, as node resolves it.
pub(crate) fn default_nu(data_locale: &str) -> &'static str {
    static T: std::sync::OnceLock<std::collections::HashMap<&'static str, &'static str>> = std::sync::OnceLock::new();
    T.get_or_init(|| include_str!("data/defnu.txt").lines().filter_map(|l| l.split_once(' ')).collect())
        .get(data_locale)
        .copied()
        .unwrap_or("latn")
}

/// Replaces ASCII digits by those of numbering system `nu`.
pub(crate) fn translit_digits(s: &str, nu: &str) -> String {
    match nu_digits(nu) {
        Some(d) if nu != "latn" => {
            s.chars().map(|c| if c.is_ascii_digit() { d[(c as u8 - b'0') as usize] } else { c }).collect()
        }
        _ => s.to_string(),
    }
}
