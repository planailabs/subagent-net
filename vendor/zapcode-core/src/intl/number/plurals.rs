//! CLDR 48.2 plural rules (cardinal and ordinal) evaluated directly from the rule text, so that
//! every locale ICU 78 knows has its rules (ICU4X's compiled data lacks some, e.g. "an", "ce").

use std::collections::HashMap;
use std::sync::OnceLock;

/// CLDR plural operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Ops {
    pub i: u64,
    pub v: usize,
    pub w: usize,
    pub f: u64,
    pub t: u64,
    pub c: usize,
}

#[derive(Debug)]
struct Rel {
    operand: u8,
    modulus: Option<u64>,
    neg: bool,
    ranges: Vec<(u64, u64)>,
}

type Rule = (&'static str, Vec<Vec<Rel>>);

fn parse_rule(cond: &str) -> Vec<Vec<Rel>> {
    cond.split(" or ")
        .filter(|s| !s.trim().is_empty())
        .map(|and| {
            and.split(" and ")
                .map(|rel| {
                    let (lhs, neg, rhs) = if let Some((a, b)) = rel.split_once("!=") {
                        (a, true, b)
                    } else {
                        let (a, b) = rel.split_once('=').unwrap();
                        (a, false, b)
                    };
                    let mut l = lhs.split_whitespace();
                    let operand = l.next().unwrap().as_bytes()[0];
                    let modulus = match l.next() {
                        Some("%") | Some("mod") => l.next().and_then(|m| m.parse().ok()),
                        _ => None,
                    };
                    let ranges = rhs
                        .split(',')
                        .map(|r| {
                            let r = r.trim();
                            match r.split_once("..") {
                                Some((a, b)) => (a.parse().unwrap(), b.parse().unwrap()),
                                None => (r.parse().unwrap(), r.parse().unwrap()),
                            }
                        })
                        .collect();
                    Rel { operand, modulus, neg, ranges }
                })
                .collect()
        })
        .collect()
}

fn rules() -> &'static [HashMap<&'static str, Vec<Rule>>; 2] {
    static T: OnceLock<[HashMap<&'static str, Vec<Rule>>; 2]> = OnceLock::new();
    T.get_or_init(|| {
        let mut m: [HashMap<&'static str, Vec<Rule>>; 2] = [HashMap::new(), HashMap::new()];
        for l in include_str!("../data/num_supp.txt").lines() {
            let ord = match l.get(..4) {
                Some("plc ") => false,
                Some("plo ") => true,
                _ => continue,
            };
            let mut p = l[4..].splitn(3, ' ');
            let (loc, cat, cond) = (p.next().unwrap(), p.next().unwrap(), p.next().unwrap_or(""));
            m[ord as usize].entry(loc).or_default().push((cat, parse_rule(cond)));
        }
        m
    })
}

fn rules_for(locale: &str, ordinal: bool) -> &'static [Rule] {
    let t = &rules()[ordinal as usize];
    // ICU only has plural data for the locales it lists for Intl.PluralRules; others use root.
    let mut c = crate::intl::locale::best_available(crate::intl::locale::Service::PluralRules, locale)
        .unwrap_or_else(|| "root".to_string());
    loop {
        if let Some(r) = t.get(c.as_str()) {
            return r.as_slice();
        }
        match c.rfind('-') {
            Some(p) => c.truncate(p),
            None => return t.get("root").map(|v| v.as_slice()).unwrap_or(&[]),
        }
    }
}

fn matches(rel: &Rel, o: &Ops) -> bool {
    // ICU evaluates operands as doubles (so huge integers round as doubles do).
    let fr = if o.v > 0 { o.f as f64 / 10f64.powi(o.v as i32) } else { 0.0 };
    let x: f64 = match rel.operand {
        b'n' => o.i as f64 + fr,
        b'i' => o.i as f64,
        b'v' => o.v as f64,
        b'w' => o.w as f64,
        b'f' => o.f as f64,
        b't' => o.t as f64,
        b'c' | b'e' => o.c as f64,
        _ => 0.0,
    };
    let val = match rel.modulus {
        Some(m) => x % m as f64,
        None => x,
    };
    let hit = rel.ranges.iter().any(|&(a, b)| val >= a as f64 && val <= b as f64 && val.fract() == 0.0);
    hit != rel.neg
}

/// The plural category of operands `o` in `locale`.
pub(crate) fn category(locale: &str, ordinal: bool, o: &Ops) -> &'static str {
    for (cat, ors) in rules_for(locale, ordinal) {
        if !ors.is_empty() && ors.iter().any(|and| and.iter().all(|r| matches(r, o))) {
            return cat;
        }
    }
    "other"
}

/// The categories of `locale` (data order).
pub(crate) fn categories(locale: &str, ordinal: bool) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = rules_for(locale, ordinal).iter().map(|r| r.0).collect();
    if !v.contains(&"other") {
        v.push("other");
    }
    v
}
