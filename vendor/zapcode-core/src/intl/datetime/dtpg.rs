//! A port of ICU4C 78's DateTimePatternGenerator (dtptngen.cpp) over CLDR data.

use super::data::Loc;

const NUMERIC: i32 = 0x100;
const NARROW: i32 = -0x101;
const SHORTER: i32 = -0x102;
const SHORT: i32 = -0x103;
const LONG: i32 = -0x104;
const DELTA: i32 = 0x10;
const EXTRA_FIELD: i32 = 0x10000;
const MISSING_FIELD: i32 = 0x1000;

pub(crate) const YEAR: usize = 1;
pub(crate) const MONTH: usize = 3;
pub(crate) const WEEKDAY: usize = 6;
pub(crate) const DAYPERIOD: usize = 10;
pub(crate) const HOUR: usize = 11;
pub(crate) const MINUTE: usize = 12;
pub(crate) const SECOND: usize = 13;
pub(crate) const FRACTIONAL: usize = 14;
pub(crate) const ZONE: usize = 15;
const FIELD_COUNT: usize = 16;

/// (patternChar, field, type, minLen)
const TYPES: &[(char, usize, i32, usize)] = &[
    ('G', 0, SHORT, 1),
    ('G', 0, LONG, 4),
    ('G', 0, NARROW, 5),
    ('y', 1, NUMERIC, 1),
    ('Y', 1, NUMERIC + DELTA, 1),
    ('u', 1, NUMERIC + 2 * DELTA, 1),
    ('r', 1, NUMERIC + 3 * DELTA, 1),
    ('U', 1, SHORT, 1),
    ('U', 1, LONG, 4),
    ('U', 1, NARROW, 5),
    ('Q', 2, NUMERIC, 1),
    ('Q', 2, SHORT, 3),
    ('Q', 2, LONG, 4),
    ('Q', 2, NARROW, 5),
    ('q', 2, NUMERIC + DELTA, 1),
    ('q', 2, SHORT - DELTA, 3),
    ('q', 2, LONG - DELTA, 4),
    ('q', 2, NARROW - DELTA, 5),
    ('M', 3, NUMERIC, 1),
    ('M', 3, SHORT, 3),
    ('M', 3, LONG, 4),
    ('M', 3, NARROW, 5),
    ('L', 3, NUMERIC + DELTA, 1),
    ('L', 3, SHORT - DELTA, 3),
    ('L', 3, LONG - DELTA, 4),
    ('L', 3, NARROW - DELTA, 5),
    ('l', 3, NUMERIC + DELTA, 1),
    ('w', 4, NUMERIC, 1),
    ('W', 5, NUMERIC, 1),
    ('E', 6, SHORT, 1),
    ('E', 6, LONG, 4),
    ('E', 6, NARROW, 5),
    ('E', 6, SHORTER, 6),
    ('c', 6, NUMERIC + 2 * DELTA, 1),
    ('c', 6, SHORT - 2 * DELTA, 3),
    ('c', 6, LONG - 2 * DELTA, 4),
    ('c', 6, NARROW - 2 * DELTA, 5),
    ('c', 6, SHORTER - 2 * DELTA, 6),
    ('e', 6, NUMERIC + DELTA, 1),
    ('e', 6, SHORT - DELTA, 3),
    ('e', 6, LONG - DELTA, 4),
    ('e', 6, NARROW - DELTA, 5),
    ('e', 6, SHORTER - DELTA, 6),
    ('d', 9, NUMERIC, 1),
    ('g', 9, NUMERIC + DELTA, 1),
    ('D', 7, NUMERIC, 1),
    ('F', 8, NUMERIC, 1),
    ('a', 10, SHORT, 1),
    ('a', 10, LONG, 4),
    ('a', 10, NARROW, 5),
    ('b', 10, SHORT - DELTA, 1),
    ('b', 10, LONG - DELTA, 4),
    ('b', 10, NARROW - DELTA, 5),
    ('B', 10, SHORT - 3 * DELTA, 1),
    ('B', 10, LONG - 3 * DELTA, 4),
    ('B', 10, NARROW - 3 * DELTA, 5),
    ('H', 11, NUMERIC + 10 * DELTA, 1),
    ('k', 11, NUMERIC + 11 * DELTA, 1),
    ('h', 11, NUMERIC, 1),
    ('K', 11, NUMERIC + DELTA, 1),
    ('J', 11, NUMERIC + 5 * DELTA, 1),
    ('j', 11, NUMERIC + 6 * DELTA, 1),
    ('C', 11, NUMERIC + 7 * DELTA, 1),
    ('m', 12, NUMERIC, 1),
    ('s', 13, NUMERIC, 1),
    ('A', 13, NUMERIC + DELTA, 1),
    ('S', 14, NUMERIC, 1),
    ('v', 15, SHORT - 2 * DELTA, 1),
    ('v', 15, LONG - 2 * DELTA, 4),
    ('z', 15, SHORT, 1),
    ('z', 15, LONG, 4),
    ('Z', 15, NARROW - DELTA, 1),
    ('Z', 15, LONG - DELTA, 4),
    ('Z', 15, SHORT - DELTA, 5),
    ('O', 15, SHORT - DELTA, 1),
    ('O', 15, LONG - DELTA, 4),
    ('V', 15, SHORT - DELTA, 1),
    ('V', 15, LONG - DELTA, 2),
    ('V', 15, LONG - 1 - DELTA, 3),
    ('V', 15, LONG - 2 - DELTA, 4),
    ('X', 15, NARROW - DELTA, 1),
    ('X', 15, SHORT - DELTA, 2),
    ('X', 15, LONG - DELTA, 4),
    ('x', 15, NARROW - DELTA, 1),
    ('x', 15, SHORT - DELTA, 2),
    ('x', 15, LONG - DELTA, 4),
];

fn canonical_index(ch: char, len: usize) -> Option<usize> {
    let mut best = None;
    let mut i = 0;
    while i < TYPES.len() {
        if TYPES[i].0 != ch {
            i += 1;
            continue;
        }
        best = Some(i);
        if i + 1 >= TYPES.len() || TYPES[i + 1].0 != ch {
            return Some(i);
        }
        if TYPES[i + 1].3 <= len {
            i += 1;
            continue;
        }
        return Some(i);
    }
    best
}

/// A token of FormatParser: run of one letter, or one other char.
fn tokens(p: &str) -> Vec<String> {
    let ch: Vec<char> = p.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < ch.len() {
        let c = ch[i];
        if c.is_ascii_alphabetic() {
            let mut n = 1;
            while i + n < ch.len() && ch[i + n] == c {
                n += 1;
            }
            out.push(ch[i..i + n].iter().collect());
            i += n;
        } else {
            out.push(c.to_string());
            i += 1;
        }
    }
    out
}

/// Concatenates a quoted literal starting at token `i`, returns (literal, last index).
fn quote_literal(items: &[String], mut i: usize) -> (String, usize) {
    let mut q = String::new();
    if items[i].starts_with('\'') {
        q.push_str(&items[i]);
        i += 1;
    }
    while i < items.len() {
        if items[i].starts_with('\'') {
            if i + 1 < items.len() && items[i + 1].starts_with('\'') {
                q.push_str(&items[i]);
                q.push_str(&items[i + 1]);
                i += 2;
                continue;
            } else {
                q.push_str(&items[i]);
                break;
            }
        } else {
            q.push_str(&items[i]);
        }
        i += 1;
    }
    (q, i)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Fields16 {
    pub chars: [char; FIELD_COUNT],
    pub lens: [usize; FIELD_COUNT],
}

impl Fields16 {
    fn empty() -> Self {
        Fields16 { chars: ['\0'; FIELD_COUNT], lens: [0; FIELD_COUNT] }
    }
    fn to_string(&self) -> String {
        let mut s = String::new();
        for i in 0..FIELD_COUNT {
            for _ in 0..self.lens[i] {
                s.push(self.chars[i]);
            }
        }
        s
    }
    fn first_char(&self) -> char {
        (0..FIELD_COUNT).find(|&i| self.lens[i] != 0).map(|i| self.chars[i]).unwrap_or('\0')
    }
}

/// PtnSkeleton.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Skeleton {
    pub types: [i32; FIELD_COUNT],
    pub original: Fields16,
    pub base: Fields16,
    pub added_default_dp: bool,
}

impl Skeleton {
    /// DateTimeMatcher::set.
    pub fn from_pattern(p: &str) -> Skeleton {
        let mut s = Skeleton { types: [0; FIELD_COUNT], original: Fields16::empty(), base: Fields16::empty(), added_default_dp: false };
        let items = tokens(p);
        let mut i = 0;
        while i < items.len() {
            let v = &items[i];
            if v.starts_with('\'') {
                let (_, j) = quote_literal(&items, i);
                i = j + 1;
                continue;
            }
            let c = v.chars().next().unwrap();
            if let Some(ci) = canonical_index(c, v.chars().count()).filter(|_| c.is_ascii_alphabetic()) {
                let (pc, field, ty, min) = TYPES[ci];
                s.original.chars[field] = c;
                s.original.lens[field] = v.chars().count();
                s.base.chars[field] = pc;
                s.base.lens[field] = min;
                s.types[field] = if ty > 0 { ty + v.chars().count() as i32 } else { ty };
            }
            i += 1;
        }
        if s.original.lens[MINUTE] != 0 && s.original.lens[FRACTIONAL] != 0 && s.original.lens[SECOND] == 0 {
            s.original.chars[SECOND] = 's';
            s.original.lens[SECOND] = 1;
            s.base.chars[SECOND] = 's';
            s.base.lens[SECOND] = 1;
            s.types[SECOND] = NUMERIC + 1;
        }
        if s.original.lens[HOUR] != 0 {
            let hc = s.original.chars[HOUR];
            if hc == 'h' || hc == 'K' {
                if s.original.lens[DAYPERIOD] == 0 {
                    s.original.chars[DAYPERIOD] = 'a';
                    s.original.lens[DAYPERIOD] = 1;
                    s.base.chars[DAYPERIOD] = 'a';
                    s.base.lens[DAYPERIOD] = 1;
                    s.types[DAYPERIOD] = SHORT;
                    s.added_default_dp = true;
                }
            } else {
                s.original.chars[DAYPERIOD] = '\0';
                s.original.lens[DAYPERIOD] = 0;
                s.base.chars[DAYPERIOD] = '\0';
                s.base.lens[DAYPERIOD] = 0;
                s.types[DAYPERIOD] = 0;
            }
        }
        s
    }

    /// PtnSkeleton::getSkeleton (staticGetSkeleton of a pattern).
    pub fn skeleton_string(&self) -> String {
        let mut r = self.original.to_string();
        if self.added_default_dp {
            if let Some(p) = r.find('a') {
                r.remove(p);
            }
        }
        r
    }

    fn field_mask(&self) -> u32 {
        (0..FIELD_COUNT).filter(|&i| self.types[i] != 0).fold(0, |m, i| m | (1 << i))
    }
}

/// DateTimePatternGenerator::staticGetSkeleton.
pub(crate) fn static_skeleton(pattern: &str) -> String {
    Skeleton::from_pattern(pattern).skeleton_string()
}

#[derive(Clone, Copy, Default)]
struct Distance {
    missing: u32,
    extra: u32,
}

fn distance(req: &Skeleton, other: &Skeleton, include: u32, info: &mut Distance) -> i32 {
    let mut r = 0;
    *info = Distance::default();
    for i in 0..FIELD_COUNT {
        let my = if include & (1 << i) == 0 { 0 } else { req.types[i] };
        let ot = other.types[i];
        if my == ot {
            continue;
        }
        if my == 0 {
            r += EXTRA_FIELD;
            info.extra |= 1 << i;
        } else if ot == 0 {
            r += MISSING_FIELD;
            info.missing |= 1 << i;
        } else {
            r += (my - ot).abs();
        }
    }
    r
}

#[derive(Clone, Debug)]
struct Elem {
    base: String,
    skel: Skeleton,
    pattern: String,
    specified: bool,
}

/// A pattern generator for one locale + calendar + hour cycle preference.
#[derive(Clone, Debug)]
pub(crate) struct Dtpg {
    boot: Vec<Vec<Elem>>,
    append_items: Vec<String>,
    field_names: Vec<String>,
    dt_formats: Vec<String>,
    pub default_hour_char: char,
    pub allowed: Vec<String>,
    decimal: String,
}

fn boot_index(c: char) -> Option<usize> {
    if c.is_ascii_uppercase() {
        Some(c as usize - 'A' as usize)
    } else if c.is_ascii_lowercase() {
        Some(26 + c as usize - 'a' as usize)
    } else {
        None
    }
}

const APPEND_KEYS: [&str; 16] = [
    "Era", "Year", "Quarter", "Month", "Week", "*", "Day-Of-Week", "*", "*", "Day", "*", "Hour", "Minute", "Second", "*", "Timezone",
];

/// Inputs to build a generator.
pub(crate) struct DtpgSpec<'a> {
    pub loc: Loc,
    pub cal: &'a str,
    pub lang: &'a str,
    pub region: &'a str,
    /// -u-hc- keyword of the locale, if any
    pub hc: Option<&'a str>,
    /// createInstanceNoStdPat: skip the date/time style patterns
    pub no_std: bool,
}

impl Dtpg {
    pub fn new(spec: &DtpgSpec) -> Dtpg {
        let loc = spec.loc;
        let cal = spec.cal;
        let mut g = Dtpg {
            boot: vec![Vec::new(); 52],
            append_items: vec![String::new(); FIELD_COUNT],
            field_names: vec![String::new(); FIELD_COUNT],
            dt_formats: vec![String::new(); 4],
            default_hour_char: 'H',
            allowed: vec![],
            decimal: loc.get("dec").unwrap_or(".").to_string(),
        };
        // addCanonicalItems
        for c in "GyQMwWEDFdaHmsSv".chars() {
            g.add(&c.to_string(), None, false);
        }
        // addICUPatterns: time full..short, date full..short
        let tf = loc.list(cal, "TF");
        let df = loc.list(cal, "DF");
        for p in tf.iter().chain(df.iter()) {
            if !p.is_empty() && !spec.no_std {
                g.add(p, None, false);
            }
        }
        // appendItems + field display names
        for (k, v) in loc.kv(cal, "AI") {
            if let Some(i) = APPEND_KEYS.iter().position(|x| *x == k) {
                if g.append_items[i].is_empty() && !v.is_empty() {
                    g.append_items[i] = v.to_string();
                }
            }
        }
        for i in 0..FIELD_COUNT {
            if g.append_items[i].is_empty() {
                g.append_items[i] = "{0} \u{251C}{2}: {1}\u{2524}".into();
            }
        }
        let names = loc.get("F").map(|v| v.split(super::data::SEP).collect::<Vec<_>>()).unwrap_or_default();
        for i in 0..FIELD_COUNT {
            let n = names.get(i).copied().unwrap_or("");
            g.field_names[i] = if n.is_empty() { format!("F{i}") } else { n.to_string() };
        }
        // availableFormats
        for (k, v) in loc.kv(cal, "AF") {
            g.add(v, Some(k), true);
        }
        // dateTimeFormats (atTime variant preferred)
        let dt = date_time_formats(loc, cal);
        g.dt_formats = dt;
        g.set_hour_formats(spec);
        g
    }

    fn set_hour_formats(&mut self, spec: &DtpgSpec) {
        let td = &super::data::sup().time_data;
        let key = format!("{}-{}", spec.lang, spec.region);
        let entry = td.get(key.as_str()).or_else(|| td.get(spec.region));
        let mut dhc = match spec.hc {
            Some("h24") => Some('k'),
            Some("h23") => Some('H'),
            Some("h12") => Some('h'),
            Some("h11") => Some('K'),
            _ => None,
        };
        match entry {
            Some((pref, allowed)) => {
                if dhc.is_none() {
                    dhc = Some(match *pref {
                        "h" => 'h',
                        "H" => 'H',
                        "K" => 'K',
                        "k" => 'k',
                        _ => 'H',
                    });
                }
                self.allowed = allowed.iter().map(|s| s.to_string()).collect();
            }
            None => {
                self.allowed = vec!["H".into()];
            }
        }
        self.default_hour_char = dhc.unwrap_or('H');
    }

    fn find_base(&self, base: &str) -> Option<&Elem> {
        let bi = boot_index(base.chars().next()?)?;
        self.boot[bi].iter().find(|e| e.base == base)
    }

    fn find_skel(&self, s: &Skeleton) -> Option<&Elem> {
        let bi = boot_index(s.original.first_char())?;
        self.boot[bi].iter().find(|e| e.skel.original == s.original)
    }

    /// addPatternWithOptionalSkeleton.
    fn add(&mut self, pattern: &str, skeleton: Option<&str>, overr: bool) {
        let skel = Skeleton::from_pattern(skeleton.unwrap_or(pattern));
        let base = skel.base.to_string();
        if let Some(d) = self.find_base(&base) {
            if (!d.specified || (skeleton.is_some() && !overr)) && !overr {
                return;
            }
        }
        if let Some(d) = self.find_skel(&skel) {
            if !overr || (skeleton.is_some() && d.specified) {
                return;
            }
        }
        let Some(bi) = boot_index(base.chars().next().unwrap_or('\0')) else { return };
        let chain = &mut self.boot[bi];
        if let Some(e) = chain.iter_mut().find(|e| e.base == base && e.skel.types == skel.types) {
            e.pattern = pattern.to_string();
            e.specified = skeleton.is_some();
        } else {
            chain.push(Elem { base, skel, pattern: pattern.to_string(), specified: skeleton.is_some() });
        }
    }

    fn best_raw(&self, req: &Skeleton, include: u32, info: &mut Distance) -> (String, Option<Skeleton>) {
        let mut best_d = i32::MAX;
        let mut best_missing: i64 = -1;
        let mut best: Option<&Elem> = None;
        let mut tmp = Distance::default();
        'outer: for chain in &self.boot {
            for e in chain {
                let d = distance(req, &e.skel, include, &mut tmp);
                if d < best_d || (d == best_d && best_missing < tmp.missing as i64) {
                    best_d = d;
                    best_missing = tmp.missing as i64;
                    best = Some(e);
                    *info = tmp;
                    if d == 0 {
                        break 'outer;
                    }
                }
            }
        }
        match best {
            Some(e) => (e.pattern.clone(), e.specified.then(|| e.skel.clone())),
            None => (String::new(), None),
        }
    }

    fn map_metachars(&self, form: &str, uses_cap_j: &mut bool) -> String {
        let ch: Vec<char> = form.chars().collect();
        let mut out = String::new();
        let mut inq = false;
        let mut i = 0;
        while i < ch.len() {
            let c = ch[i];
            if c == '\'' {
                inq = !inq;
            } else if !inq {
                if c == 'j' || c == 'C' {
                    let mut extra = 0;
                    while i + 1 < ch.len() && ch[i + 1] == c {
                        extra += 1;
                        i += 1;
                    }
                    let mut hour_len = 1 + (extra & 1);
                    let mut dp_len = if extra < 2 { 1 } else { 3 + (extra >> 1) };
                    let hour_char;
                    let mut dp_char = 'a';
                    if c == 'j' {
                        hour_char = self.default_hour_char;
                    } else {
                        let best = self.allowed.first().map(|s| s.as_str()).unwrap_or("H");
                        hour_char = match best {
                            "H" | "HB" | "Hb" => 'H',
                            "K" | "KB" | "Kb" => 'K',
                            "k" => 'k',
                            _ => 'h',
                        };
                        if matches!(best, "HB" | "hB" | "KB") {
                            dp_char = 'B';
                        } else if matches!(best, "Hb" | "hb" | "Kb") {
                            dp_char = 'b';
                        }
                    }
                    if hour_char == 'H' || hour_char == 'k' {
                        dp_len = 0;
                    }
                    while dp_len > 0 {
                        out.push(dp_char);
                        dp_len -= 1;
                    }
                    while hour_len > 0 {
                        out.push(hour_char);
                        hour_len -= 1;
                    }
                } else if c == 'J' {
                    out.push('H');
                    *uses_cap_j = true;
                } else {
                    out.push(c);
                }
            }
            i += 1;
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn adjust(&self, pattern: &str, specified: Option<&Skeleton>, req: &Skeleton, cap_j: bool, fix_fraction: bool, match_hour: bool) -> String {
        let items = tokens(pattern);
        let mut out = String::new();
        let mut i = 0;
        while i < items.len() {
            let field = &items[i];
            if field.starts_with('\'') {
                let (q, j) = quote_literal(&items, i);
                out.push_str(&q);
                i = j + 1;
                continue;
            }
            let c0 = field.chars().next().unwrap();
            let flen = field.chars().count();
            let ci = if c0.is_ascii_alphabetic() { canonical_index(c0, flen) } else { None };
            let Some(ci) = ci else {
                out.push_str(field);
                i += 1;
                continue;
            };
            let row = TYPES[ci];
            let tv = row.1;
            if fix_fraction && tv == SECOND {
                out.push_str(field);
                out.push_str(&self.decimal);
                for _ in 0..req.original.lens[FRACTIONAL] {
                    out.push(req.original.chars[FRACTIONAL]);
                }
            } else if req.types[tv] != 0 {
                let req_char = req.original.chars[tv];
                let mut req_len = req.original.lens[tv];
                if req_char == 'E' && req_len < 3 {
                    req_len = 3;
                }
                let mut adj_len = req_len;
                if (tv == HOUR && !match_hour) || tv == MINUTE || tv == SECOND {
                    adj_len = flen;
                } else if let Some(sk) = specified.filter(|_| req_char != 'c' && req_char != 'e') {
                    let skel_len = sk.original.lens[tv];
                    let pat_num = row.2 > 0;
                    let req_num = req.types[tv] > 0;
                    if skel_len == req_len || (pat_num && !req_num) || (req_num && !pat_num) {
                        adj_len = flen;
                    }
                }
                let mut c = if tv != HOUR && tv != MONTH && tv != WEEKDAY && (tv != YEAR || req_char == 'Y') { req_char } else { c0 };
                if c == 'E' && adj_len < 3 {
                    c = 'e';
                }
                if tv == HOUR {
                    let d = self.default_hour_char;
                    if cap_j || req_char == d {
                        c = d;
                    } else if req_char == 'h' && d == 'K' {
                        c = 'K';
                    } else if req_char == 'H' && d == 'k' {
                        c = 'k';
                    } else if req_char == 'k' && d == 'H' {
                        c = 'H';
                    } else if req_char == 'K' && d == 'h' {
                        c = 'h';
                    }
                }
                for _ in 0..adj_len {
                    out.push(c);
                }
            } else {
                out.push_str(field);
            }
            i += 1;
        }
        out
    }

    fn best_appending(&self, req: &Skeleton, missing_fields: u32, cap_j: bool, match_hour: bool) -> String {
        if missing_fields == 0 {
            return String::new();
        }
        let mut info = Distance::default();
        let (tmp, spec) = self.best_raw(req, missing_fields, &mut info);
        let mut result = self.adjust(&tmp, spec.as_ref(), req, cap_j, false, match_hour);
        if info.missing == 0 {
            return result;
        }
        let mut last_missing = 0;
        let sec_frac: u32 = (1 << SECOND) | (1 << FRACTIONAL);
        let mut spec_cur = spec;
        while info.missing != 0 {
            if last_missing == info.missing {
                break;
            }
            if (info.missing & sec_frac) == (1 << FRACTIONAL) && (missing_fields & sec_frac) == sec_frac {
                result = self.adjust(&result, spec_cur.as_ref(), req, cap_j, true, match_hour);
                info.missing &= !(1 << FRACTIONAL);
                continue;
            }
            let starting = info.missing;
            let (tmp, spec2) = self.best_raw(req, info.missing, &mut info);
            let tmp = self.adjust(&tmp, spec2.as_ref(), req, cap_j, false, match_hour);
            spec_cur = spec2;
            let found = starting & !info.missing;
            let top = top_bit(found);
            let fmt = &self.append_items[top];
            if !fmt.is_empty() {
                let name = format!("'{}'", self.field_names[top]);
                result = fmt.replace("{0}", &result).replace("{1}", &tmp).replace("{2}", &name);
            }
            last_missing = info.missing;
        }
        result
    }

    /// getBestPattern(skeleton, options); `match_hour` = UDATPG_MATCH_HOUR_FIELD_LENGTH.
    pub fn best_pattern(&self, form: &str, match_hour: bool) -> String {
        let mut cap_j = false;
        let mapped = self.map_metachars(form, &mut cap_j);
        let req = Skeleton::from_pattern(&mapped);
        let mut info = Distance::default();
        let (best, spec) = self.best_raw(&req, u32::MAX, &mut info);
        if info.missing == 0 && info.extra == 0 {
            return self.adjust(&best, spec.as_ref(), &req, cap_j, false, match_hour);
        }
        let needed = req.field_mask();
        let date_mask: u32 = (1 << DAYPERIOD) - 1;
        let time_mask: u32 = (1 << FIELD_COUNT) - 1 - date_mask;
        let date = self.best_appending(&req, needed & date_mask, cap_j, match_hour);
        let time = self.best_appending(&req, needed & time_mask, cap_j, match_hour);
        if date.is_empty() {
            return time;
        }
        if time.is_empty() {
            return date;
        }
        let mlen = req.base.lens[MONTH];
        let style = if mlen == 4 {
            if req.base.lens[WEEKDAY] > 0 {
                0
            } else {
                1
            }
        } else if mlen == 3 {
            2
        } else {
            3
        };
        simple_format(&self.dt_formats[style], &time, &date)
    }
}

/// The %atTime combining patterns of a calendar (non-explicit entries from Gregorian), else the
/// plain dateTimeFormats.
pub(crate) fn date_time_formats(loc: Loc, cal: &str) -> Vec<String> {
    let own = loc.list(cal, "DTA");
    let greg = loc.list("gregorian", "DTA");
    let plain = loc.list(cal, "DTF");
    (0..4)
        .map(|i| {
            let pick = [own.get(i), greg.get(i), plain.get(i)].into_iter().flatten().find(|s| !s.is_empty());
            pick.map(|s| s.to_string()).unwrap_or_else(|| "{1} {0}".into())
        })
        .collect()
}

fn top_bit(mask: u32) -> usize {
    if mask == 0 {
        return 0;
    }
    let i = 32 - mask.leading_zeros() as usize;
    (i - 1).min(ZONE)
}

/// SimpleFormatter with {0} and {1} (single pass, so substituted text is not re-scanned).
pub(crate) fn simple_format(pattern: &str, a0: &str, a1: &str) -> String {
    let mut out = String::new();
    let mut rest = pattern;
    while let Some(p) = rest.find('{') {
        out.push_str(&rest[..p]);
        let r = &rest[p..];
        if r.starts_with("{0}") {
            out.push_str(a0);
            rest = &r[3..];
        } else if r.starts_with("{1}") {
            out.push_str(a1);
            rest = &r[3..];
        } else {
            out.push('{');
            rest = &r[1..];
        }
    }
    out.push_str(rest);
    out
}
