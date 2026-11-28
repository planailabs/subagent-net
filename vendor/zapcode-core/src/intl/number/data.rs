//! Access to the CLDR 48.2 number/currency/unit/relative-time tables in `data/num_locales.txt`
//! (one section per CLDR locale holding only the differences from its CLDR parent).

use std::collections::HashMap;
use std::sync::OnceLock;

struct Section {
    parent: Option<&'static str>,
    map: HashMap<&'static str, &'static str>,
}

struct Tables {
    alias: HashMap<&'static str, &'static str>,
    secs: HashMap<&'static str, Section>,
    frac: HashMap<&'static str, u32>,
    ranges: HashMap<&'static str, Vec<(&'static str, &'static str, &'static str)>>,
    region_cur: HashMap<&'static str, &'static str>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let mut alias = HashMap::new();
        let mut secs: HashMap<&'static str, Section> = HashMap::new();
        let mut cur: Option<&'static str> = None;
        for l in include_str!("../data/num_locales.txt").lines() {
            if let Some(r) = l.strip_prefix('=') {
                let (a, b) = r.split_once('\t').unwrap();
                alias.insert(a, b);
            } else if let Some(r) = l.strip_prefix('@') {
                let (a, b) = r.split_once('\t').unwrap();
                secs.insert(a, Section { parent: if b.is_empty() { None } else { Some(b) }, map: HashMap::new() });
                cur = Some(a);
            } else if let Some((k, v)) = l.split_once('\t') {
                secs.get_mut(cur.unwrap()).unwrap().map.insert(k, v);
            }
        }
        let mut frac = HashMap::new();
        let mut ranges = HashMap::new();
        let mut region_cur = HashMap::new();
        for l in include_str!("../data/num_supp.txt").lines() {
            let p: Vec<&str> = l.split(' ').collect();
            if p.len() == 3 && p[0] == "frac" {
                frac.insert(p[1], p[2].parse().unwrap());
            }
            if p.len() == 3 && p[0] == "rc" {
                region_cur.insert(p[1], p[2]);
            }
            if p.len() >= 2 && p[0] == "pr" {
                let v = p[2..]
                    .iter()
                    .filter_map(|t| {
                        let (k, r) = t.split_once('=')?;
                        let (a, b) = k.split_once('-')?;
                        Some((a, b, r))
                    })
                    .collect();
                ranges.insert(p[1], v);
            }
        }
        Tables { alias, secs, frac, ranges, region_cur }
    })
}

/// The CLDR inheritance chain for a data locale.
#[derive(Clone, Debug)]
pub(crate) struct Loc {
    chain: Vec<&'static str>,
}

impl Loc {
    /// The chain for an available (node) locale, e.g. "zh-TW" → zh-Hant → zh → und.
    pub fn new(data_locale: &str) -> Loc {
        let t = tables();
        let mut start: Option<&'static str> = t.alias.get(data_locale).copied();
        if start.is_none() {
            let mut c = data_locale.to_string();
            loop {
                if let Some((k, _)) = t.secs.get_key_value(c.as_str()) {
                    start = Some(k);
                    break;
                }
                match c.rfind('-') {
                    Some(p) => c.truncate(p),
                    None => break,
                }
            }
        }
        let mut chain = vec![];
        let mut cur = start.or(Some("und"));
        while let Some(c) = cur {
            chain.push(c);
            cur = t.secs.get(c).and_then(|s| s.parent);
        }
        if chain.last() != Some(&"und") {
            chain.push("und");
        }
        Loc { chain }
    }
    /// Looks a key up through the chain.
    pub fn get(&self, key: &str) -> Option<&'static str> {
        let t = tables();
        self.chain.iter().find_map(|c| t.secs.get(c).and_then(|s| s.map.get(key).copied()))
    }
    /// A numbering-system specific key `<pre>.<ns><post>`, falling back to latn.
    pub fn ns(&self, pre: &str, ns: &str, post: &str) -> Option<&'static str> {
        self.get(&format!("{pre}.{ns}{post}")).or_else(|| self.get(&format!("{pre}.latn{post}")))
    }
    /// A symbol of numbering system `ns`.
    pub fn sym(&self, ns: &str, name: &str) -> &'static str {
        self.ns("sym", ns, &format!(".{name}")).unwrap_or(match name {
            "decimal" => ".",
            "group" => ",",
            "percentSign" => "%",
            "plusSign" => "+",
            "minusSign" => "-",
            "approximatelySign" => "~",
            "exponential" => "E",
            "infinity" => "∞",
            _ => "NaN",
        })
    }
}

/// ISO 4217 default fraction digits (CLDR currencyData, non-cash).
pub(crate) fn currency_digits(code: &str) -> u32 {
    tables().frac.get(code).copied().unwrap_or(2)
}

/// CLDR plural ranges (as ICU resolves them: OTHER when the pair is not listed).
pub(crate) fn plural_range(data_locale: &str, start: &str, end: &str) -> &'static str {
    let t = tables();
    let mut c = data_locale.to_string();
    let v = loop {
        if let Some(v) = t.ranges.get(c.as_str()) {
            break Some(v);
        }
        match c.rfind('-') {
            Some(p) => c.truncate(p),
            None => break None,
        }
    };
    v.and_then(|v| v.iter().find(|(a, b, _)| *a == start && *b == end).map(|x| x.2)).unwrap_or("other")
}

/// The current currency of a region (ICU's ucurr_forLocale for an explicit region).
pub(crate) fn region_currency(region: &str) -> Option<&'static str> {
    tables().region_cur.get(region).copied()
}
