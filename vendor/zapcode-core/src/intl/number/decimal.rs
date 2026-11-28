//! Exact decimal values and ECMA-402 rounding (ToRawPrecision / ToRawFixed, rounding modes and increments).

use serde::{Deserialize, Serialize};

/// A finite decimal: `(-1)^neg × int(digits) × 10^exp`; `digits` has no leading or trailing zeros
/// (empty = zero).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Dec {
    pub neg: bool,
    pub digits: Vec<u8>,
    pub exp: i32,
}

/// A mathematical value as ECMA-402 sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Val {
    NaN,
    Inf(bool),
    Fin(Dec),
}

/// ECMA-402 rounding modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Mode {
    Ceil,
    Floor,
    Expand,
    Trunc,
    HalfCeil,
    HalfFloor,
    HalfExpand,
    HalfTrunc,
    HalfEven,
}

impl Mode {
    pub fn parse(s: &str) -> Mode {
        match s {
            "ceil" => Mode::Ceil,
            "floor" => Mode::Floor,
            "expand" => Mode::Expand,
            "trunc" => Mode::Trunc,
            "halfCeil" => Mode::HalfCeil,
            "halfFloor" => Mode::HalfFloor,
            "halfTrunc" => Mode::HalfTrunc,
            "halfEven" => Mode::HalfEven,
            _ => Mode::HalfExpand,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Mode::Ceil => "ceil",
            Mode::Floor => "floor",
            Mode::Expand => "expand",
            Mode::Trunc => "trunc",
            Mode::HalfCeil => "halfCeil",
            Mode::HalfFloor => "halfFloor",
            Mode::HalfExpand => "halfExpand",
            Mode::HalfTrunc => "halfTrunc",
            Mode::HalfEven => "halfEven",
        }
    }
}

impl Dec {
    pub fn zero(neg: bool) -> Dec {
        Dec { neg, digits: vec![], exp: 0 }
    }
    pub fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }
    fn normalize(mut self) -> Dec {
        while self.digits.first() == Some(&0) {
            self.digits.remove(0);
        }
        while self.digits.last() == Some(&0) {
            self.digits.pop();
            self.exp += 1;
        }
        if self.digits.is_empty() {
            self.exp = 0;
        }
        self
    }
    pub fn new(neg: bool, digits: Vec<u8>, exp: i32) -> Dec {
        Dec { neg, digits, exp }.normalize()
    }
    /// Exponent of the most significant digit (0 for zero).
    pub fn msd(&self) -> i32 {
        if self.is_zero() {
            0
        } else {
            self.exp + self.digits.len() as i32 - 1
        }
    }
    /// Multiplies by 10^k.
    pub fn shift(&self, k: i32) -> Dec {
        let mut d = self.clone();
        if !d.is_zero() {
            d.exp += k;
        }
        d
    }
    /// The digit at position 10^p.
    pub fn digit(&self, p: i32) -> u8 {
        let i = p - self.exp;
        if i < 0 || i >= self.digits.len() as i32 {
            0
        } else {
            self.digits[self.digits.len() - 1 - i as usize]
        }
    }
    /// Is this an integer?
    pub fn is_integer(&self) -> bool {
        self.exp >= 0 || self.is_zero()
    }
    /// From a finite double: its shortest round-trip decimal (as ICU's DecimalQuantity does).
    pub fn from_f64(x: f64) -> Dec {
        if x == 0.0 {
            return Dec::zero(x.is_sign_negative());
        }
        let (d, n) = crate::intl::shortest_digits(x);
        let digits: Vec<u8> = d.bytes().map(|b| b - b'0').collect();
        let len = digits.len() as i32;
        Dec::new(x < 0.0, digits, n - len)
    }

    /// Rounds to a multiple of `incr × 10^mag` with rounding mode `mode`.
    pub fn round(&self, mag: i32, incr: u32, mode: Mode) -> Dec {
        if self.is_zero() {
            return self.clone();
        }
        if incr == 1 && self.exp >= mag {
            return self.clone();
        }
        // integer part N0 = digits at positions >= mag, fraction f = rest
        let (int_digits, frac): (Vec<u8>, Vec<u8>) = if self.exp >= mag {
            let mut v = self.digits.clone();
            v.extend(std::iter::repeat(0).take((self.exp - mag) as usize));
            (v, vec![])
        } else {
            let cut = (mag - self.exp) as usize;
            if cut >= self.digits.len() {
                let mut f = vec![0u8; cut - self.digits.len()];
                f.extend(&self.digits);
                (vec![], f)
            } else {
                let k = self.digits.len() - cut;
                (self.digits[..k].to_vec(), self.digits[k..].to_vec())
            }
        };
        // f compared with 0.5: -1 less, 0 equal, 1 greater; fz: f == 0
        let fz = frac.iter().all(|&d| d == 0);
        let fcmp = if fz {
            -1
        } else if frac[0] > 5 {
            1
        } else if frac[0] < 5 {
            -1
        } else if frac[1..].iter().any(|&d| d != 0) {
            1
        } else {
            0
        };
        // divide N0 by incr
        let (q, rem) = divmod_small(&int_digits, incr);
        if rem == 0 && fz {
            return self.clone();
        }
        // compare (rem + f)/incr with 1/2 : 2rem + 2f vs incr
        let a = 2 * rem as i64 - incr as i64; // compare 2f with -a
        let half = if -a < 0 {
            1
        } else if -a > 2 {
            -1
        } else if -a == 0 {
            if fz {
                0
            } else {
                1
            }
        } else if -a == 1 {
            fcmp
        } else {
            -1
        };
        let q_odd = q.last().map(|d| d % 2 == 1).unwrap_or(false);
        let up = match mode {
            Mode::Ceil => !self.neg,
            Mode::Floor => self.neg,
            Mode::Expand => true,
            Mode::Trunc => false,
            _ => match half {
                1 => true,
                -1 => false,
                _ => match mode {
                    Mode::HalfCeil => !self.neg,
                    Mode::HalfFloor => self.neg,
                    Mode::HalfExpand => true,
                    Mode::HalfTrunc => false,
                    _ => q_odd,
                },
            },
        };
        let q = if up { add_one(&q) } else { q };
        let r = mul_small(&q, incr);
        Dec::new(self.neg, r, mag)
    }

    /// Integer digits (at least "0") and fraction digits (exactly `frac_len`, zero padded/truncated).
    pub fn to_strings(&self, min_frac: usize) -> (String, String) {
        let msd = self.msd().max(0);
        let mut int = String::new();
        for p in (0..=msd).rev() {
            int.push((b'0' + self.digit(p)) as char);
        }
        let lowest = if self.is_zero() { 0 } else { self.exp.min(0) };
        let nfrac = ((-lowest) as usize).max(min_frac);
        let mut frac = String::new();
        for i in 1..=nfrac as i32 {
            frac.push((b'0' + self.digit(-i)) as char);
        }
        (int, frac)
    }
}

fn divmod_small(d: &[u8], k: u32) -> (Vec<u8>, u32) {
    let mut q = Vec::with_capacity(d.len());
    let mut r: u64 = 0;
    for &x in d {
        r = r * 10 + x as u64;
        q.push((r / k as u64) as u8);
        r %= k as u64;
    }
    (q, r as u32)
}

fn mul_small(d: &[u8], k: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len() + 5);
    let mut carry: u64 = 0;
    for &x in d.iter().rev() {
        let v = x as u64 * k as u64 + carry;
        out.push((v % 10) as u8);
        carry = v / 10;
    }
    while carry > 0 {
        out.push((carry % 10) as u8);
        carry /= 10;
    }
    out.reverse();
    out
}

fn add_one(d: &[u8]) -> Vec<u8> {
    let mut v = d.to_vec();
    let mut i = v.len();
    loop {
        if i == 0 {
            v.insert(0, 1);
            break;
        }
        i -= 1;
        if v[i] == 9 {
            v[i] = 0;
        } else {
            v[i] += 1;
            break;
        }
    }
    v
}

/// Result of rounding: the value and the minimum number of fraction digits to display.
#[derive(Clone, Debug)]
pub(crate) struct Rounded {
    pub dec: Dec,
    pub min_frac: usize,
    /// Rounding magnitude (ECMA-402 [[RoundingMagnitude]]).
    pub mag: i32,
}

/// ECMA-402 ToRawPrecision.
pub(crate) fn raw_precision(x: &Dec, min_p: u32, max_p: u32, mode: Mode) -> Rounded {
    if x.is_zero() {
        return Rounded { dec: x.clone(), min_frac: (min_p - 1) as usize, mag: 1 - max_p as i32 };
    }
    let e = x.msd();
    let mag = e - max_p as i32 + 1;
    let r = x.round(mag, 1, mode);
    let e2 = r.msd();
    let mag = if e2 > e { mag + 1 } else { mag };
    let min_frac = (min_p as i32 - 1 - e2).max(0) as usize;
    Rounded { dec: r, min_frac, mag }
}

/// ECMA-402 ToRawFixed.
pub(crate) fn raw_fixed(x: &Dec, min_f: u32, max_f: u32, incr: u32, mode: Mode) -> Rounded {
    let r = x.round(-(max_f as i32), incr, mode);
    Rounded { dec: r, min_frac: min_f as usize, mag: -(max_f as i32) }
}

/// Parses an ECMA-402 StringNumericLiteral exactly (Intl mathematical value of a string).
pub(crate) fn parse_str(s: &str) -> Val {
    let t = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if t.is_empty() {
        return Val::Fin(Dec::zero(false));
    }
    for (p, r) in [("0x", 16u32), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(rest) = t.strip_prefix(p) {
            if rest.is_empty() {
                return Val::NaN;
            }
            let mut digits: Vec<u8> = vec![];
            for c in rest.chars() {
                let Some(d) = c.to_digit(r) else { return Val::NaN };
                digits = mul_small(&digits, r);
                // add d
                let mut carry = d as u8;
                let mut i = digits.len();
                while carry > 0 {
                    if i == 0 {
                        digits.insert(0, carry);
                        break;
                    }
                    i -= 1;
                    let v = digits[i] + carry;
                    digits[i] = v % 10;
                    carry = v / 10;
                }
            }
            return Val::Fin(Dec::new(false, digits, 0));
        }
    }
    let (neg, u) = match t.as_bytes()[0] {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    if u == "Infinity" {
        return Val::Inf(neg);
    }
    let (mant, ex) = match u.find(['e', 'E']) {
        Some(i) => (&u[..i], Some(&u[i + 1..])),
        None => (u, None),
    };
    let (ip, fp) = match mant.find('.') {
        Some(i) => (&mant[..i], &mant[i + 1..]),
        None => (mant, ""),
    };
    if ip.is_empty() && fp.is_empty()
        || !ip.bytes().all(|b| b.is_ascii_digit())
        || !fp.bytes().all(|b| b.is_ascii_digit())
    {
        return Val::NaN;
    }
    let e: i64 = match ex {
        None => 0,
        Some(x) => {
            let (en, xd) = match x.as_bytes().first() {
                Some(b'-') => (true, &x[1..]),
                Some(b'+') => (false, &x[1..]),
                _ => (false, x),
            };
            if xd.is_empty() || !xd.bytes().all(|b| b.is_ascii_digit()) {
                return Val::NaN;
            }
            let v: i64 = xd.parse().unwrap_or(i64::MAX / 4).min(i64::MAX / 4);
            if en {
                -v
            } else {
                v
            }
        }
    };
    let digits: Vec<u8> = ip.bytes().chain(fp.bytes()).map(|b| b - b'0').collect();
    let d = Dec::new(neg, digits, 0);
    if d.is_zero() {
        return Val::Fin(Dec::zero(neg));
    }
    let exp = e - fp.len() as i64 + d.exp as i64;
    let msd = exp + d.digits.len() as i64 - 1;
    // V8 converts values outside the double range to ±Infinity / ±0.
    if msd > 308 {
        return Val::Inf(neg);
    }
    if msd < -400 {
        return Val::Fin(Dec::zero(neg));
    }
    Val::Fin(Dec { neg, digits: d.digits, exp: exp as i32 })
}

/// Parses a BigInt decimal string (optionally with a leading '-').
pub(crate) fn parse_bigint(s: &str) -> Val {
    let (neg, u) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let digits: Vec<u8> = u.bytes().filter(|b| b.is_ascii_digit()).map(|b| b - b'0').collect();
    let d = Dec::new(neg, digits, 0);
    if d.is_zero() {
        Val::Fin(Dec::zero(false))
    } else {
        Val::Fin(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn s(d: &Rounded) -> String {
        let (i, f) = d.dec.to_strings(d.min_frac);
        if f.is_empty() {
            i
        } else {
            format!("{i}.{f}")
        }
    }
    #[test]
    fn rounding() {
        let x = Dec::from_f64(1.005);
        assert_eq!(s(&raw_fixed(&x, 0, 2, 1, Mode::HalfExpand)), "1.01");
        assert_eq!(s(&raw_fixed(&Dec::from_f64(0.125), 0, 2, 1, Mode::HalfEven)), "0.12");
        assert_eq!(s(&raw_fixed(&Dec::from_f64(1.23), 2, 2, 5, Mode::HalfExpand)), "1.25");
        assert_eq!(s(&raw_fixed(&Dec::from_f64(9.99), 0, 1, 1, Mode::HalfExpand)), "10");
        assert_eq!(s(&raw_precision(&Dec::from_f64(9.99), 3, 2, Mode::HalfExpand)), "10.0");
        assert_eq!(s(&raw_precision(&Dec::from_f64(0.0), 3, 5, Mode::HalfExpand)), "0.00");
        assert_eq!(s(&raw_fixed(&Dec::from_f64(123456.0), 0, 0, 1, Mode::HalfExpand)), "123456");
        assert_eq!(s(&raw_fixed(&Dec::from_f64(-1.5), 0, 0, 1, Mode::Floor)), "2");
    }
}
