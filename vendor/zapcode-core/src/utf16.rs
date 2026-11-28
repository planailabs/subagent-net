//! (0025) Strings as JavaScript has them: sequences of UTF-16 code units.
//!
//! The VM keeps strings as Rust `str` (UTF-8), which cannot hold a lone
//! surrogate. A JavaScript string may (`'😀'[0]`, `String.fromCharCode(0xD83D)`),
//! so a lone surrogate unit `u` is kept as the code point
//! `U+10F800 + (u - 0xD800)` (the last 2048 code points of the last private
//! use plane): `D800..=DFFF` map to `U+10F800..=U+10FFFF`. A high one followed
//! by a low one is always joined into the character they make, so a string
//! reads, counts and compares as its units would. What leaves the VM as text
//! has them as U+FFFD (as node writes a lone surrogate); `JSON.stringify`
//! escapes them (`"\ud83d"`). A real character in that range coming from
//! outside reads as a lone surrogate: the one place this differs.

use std::cmp::Ordering;

const ESC_BASE: u32 = 0x10F800;

/// The escape code point of a lone surrogate unit.
pub fn escape(unit: u16) -> char {
    char::from_u32(ESC_BASE + (unit as u32 - 0xD800)).expect("in range")
}

/// The lone surrogate unit a character stands for, if it is an escape.
#[inline]
pub fn unescape(c: char) -> Option<u16> {
    let n = c as u32;
    (n >= ESC_BASE).then(|| (n - ESC_BASE + 0xD800) as u16)
}

/// How many UTF-16 units a character is.
#[inline]
fn width(c: char) -> usize {
    let n = c as u32;
    if (0x10000..ESC_BASE).contains(&n) {
        2
    } else {
        1
    }
}

/// The length in UTF-16 units.
pub fn len(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    s.chars().map(width).sum()
}

/// The UTF-16 units of a string.
pub fn units(s: &str) -> Vec<u16> {
    if s.is_ascii() {
        return s.bytes().map(u16::from).collect();
    }
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        push_char_units(&mut out, c);
    }
    out
}

fn push_char_units(out: &mut Vec<u16>, c: char) {
    if let Some(u) = unescape(c) {
        out.push(u);
    } else {
        let mut buf = [0u16; 2];
        out.extend_from_slice(c.encode_utf16(&mut buf));
    }
}

/// A string of UTF-16 units: pairs become their character, lone surrogates
/// their escapes.
pub fn from_units(u: &[u16]) -> String {
    let mut out = String::with_capacity(u.len());
    let mut i = 0;
    while i < u.len() {
        let a = u[i];
        if (0xD800..0xDC00).contains(&a) && i + 1 < u.len() && (0xDC00..0xE000).contains(&u[i + 1]) {
            let c = 0x10000 + (((a as u32) - 0xD800) << 10) + ((u[i + 1] as u32) - 0xDC00);
            out.push(char::from_u32(c).expect("valid pair"));
            i += 2;
        } else if (0xD800..0xE000).contains(&a) {
            out.push(escape(a));
            i += 1;
        } else {
            out.push(char::from_u32(a as u32).expect("bmp"));
            i += 1;
        }
    }
    out
}

/// The unit at `i`, if there is one.
pub fn unit_at(s: &str, i: usize) -> Option<u16> {
    if s.is_ascii() {
        return s.as_bytes().get(i).map(|b| u16::from(*b));
    }
    let mut pos = 0;
    for c in s.chars() {
        let w = width(c);
        if i < pos + w {
            let mut v = Vec::with_capacity(2);
            push_char_units(&mut v, c);
            return Some(v[i - pos]);
        }
        pos += w;
    }
    None
}

/// The units `a..b` as a string (`a <= b <= len`).
pub fn slice(s: &str, a: usize, b: usize) -> String {
    if a >= b {
        return String::new();
    }
    if s.is_ascii() {
        return s[a.min(s.len())..b.min(s.len())].to_string();
    }
    // By byte offsets when both cuts fall between characters.
    let (mut ba, mut bb) = (None, None);
    let mut pos = 0;
    for (bi, c) in s.char_indices() {
        if pos == a {
            ba = Some(bi);
        }
        if pos == b {
            bb = Some(bi);
            break;
        }
        let w = width(c);
        if (pos < a && a < pos + w) || (pos < b && b < pos + w) {
            let u = units(s);
            return from_units(&u[a.min(u.len())..b.min(u.len())]);
        }
        pos += w;
    }
    if pos == a && ba.is_none() {
        ba = Some(s.len());
    }
    match ba {
        Some(x) => s[x..bb.unwrap_or(s.len())].to_string(),
        None => String::new(),
    }
}

/// Append `b` to `a`, joining a lone high surrogate at the end of `a` with
/// a lone low one at the start of `b`.
pub fn push(a: &mut String, b: &str) {
    // An escape is four bytes, starting F4 8F: anything else needs no look.
    if a.len() < 4 || b.len() < 4 || a.as_bytes()[a.len() - 4] != 0xF4 || b.as_bytes()[0] != 0xF4 {
        a.push_str(b);
        return;
    }
    if let (Some(h), Some(l)) = (a.chars().next_back().and_then(unescape), b.chars().next().and_then(unescape)) {
        if (0xD800..0xDC00).contains(&h) && (0xDC00..0xE000).contains(&l) {
            a.pop();
            let c = 0x10000 + (((h as u32) - 0xD800) << 10) + ((l as u32) - 0xDC00);
            a.push(char::from_u32(c).expect("pair"));
            a.push_str(&b[4..]);
            return;
        }
    }
    a.push_str(b);
}

/// `a + b`.
pub fn concat(a: &str, b: &str) -> String {
    let mut s = String::with_capacity(a.len() + b.len());
    s.push_str(a);
    push(&mut s, b);
    s
}

/// Whether the string holds a lone surrogate.
pub fn has_lone(s: &str) -> bool {
    !s.is_ascii() && s.chars().any(|c| unescape(c).is_some())
}

/// The string as text for outside the VM: lone surrogates as U+FFFD.
pub fn display(s: &str) -> std::borrow::Cow<'_, str> {
    if has_lone(s) {
        std::borrow::Cow::Owned(s.chars().map(|c| if unescape(c).is_some() { '\u{FFFD}' } else { c }).collect())
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

/// JavaScript's string order: by UTF-16 units.
pub fn cmp(a: &str, b: &str) -> Ordering {
    if a.is_ascii() || b.is_ascii() {
        // Units of ASCII are bytes; for the other side its first non-ASCII
        // character is greater than any ASCII byte either way.
        if a.is_ascii() && b.is_ascii() {
            return a.cmp(b);
        }
    }
    let mut x = a.chars();
    let mut y = b.chars();
    loop {
        match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c == d => continue,
            (Some(c), Some(d)) => {
                let mut cu = Vec::with_capacity(2);
                let mut du = Vec::with_capacity(2);
                push_char_units(&mut cu, c);
                push_char_units(&mut du, d);
                return cu.cmp(&du);
            }
        }
    }
}

/// The code points of a string as JavaScript iterates it: each character,
/// a lone surrogate on its own.
pub fn code_points(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars()
}

/// The unit index of each character's start (and the length at the end).
pub fn char_starts(s: &str) -> Vec<usize> {
    let mut out = Vec::with_capacity(s.len() + 1);
    let mut pos = 0;
    for c in s.chars() {
        out.push(pos);
        pos += width(c);
    }
    out.push(pos);
    out
}

/// JavaScript's white space and line terminators (`trim`, `Number(s)`):
/// not U+0085, and U+FEFF.
pub fn is_js_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{B}' | '\u{C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surrogates_round_trip() {
        let s = "a😀b";
        let u = units(s);
        assert_eq!(u.len(), 4);
        assert_eq!(len(s), 4);
        assert_eq!(from_units(&u), s);
        let hi = from_units(&u[1..2]);
        let lo = from_units(&u[2..3]);
        assert_eq!(len(&hi), 1);
        assert_eq!(concat(&hi, &lo), "😀");
        assert_eq!(slice(s, 1, 3), "😀");
        assert_eq!(slice(s, 1, 2), hi);
        assert_eq!(unit_at(s, 2), Some(0xDE00));
        assert_eq!(cmp("\u{FF5E}", "😀"), Ordering::Greater);
    }
}
