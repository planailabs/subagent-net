//! A port of ICU4C 78's DateIntervalFormat (dtitvfmt.cpp / dtitvinf.cpp).

use super::data::Loc;
use super::dtpg::{simple_format, Dtpg};

/// Calendar fields in ICU's interval-pattern index order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CalField {
    Era = 0,
    Year = 1,
    Month = 2,
    Date = 3,
    AmPm = 4,
    Hour = 5,
    Minute = 6,
    Second = 7,
    Millisecond = 8,
}

fn field_letter(f: CalField) -> char {
    match f {
        CalField::Era => 'G',
        CalField::Year => 'y',
        CalField::Month => 'M',
        CalField::Date => 'd',
        CalField::AmPm => 'a',
        CalField::Hour => 'h',
        CalField::Minute => 'm',
        CalField::Second => 's',
        CalField::Millisecond => 'S',
    }
}

fn field_level(f: CalField) -> i32 {
    match f {
        CalField::Era => 0,
        CalField::Year => 10,
        CalField::Month => 20,
        CalField::Date => 30,
        CalField::AmPm => 40,
        CalField::Hour => 50,
        CalField::Minute => 60,
        CalField::Second => 70,
        CalField::Millisecond => 80,
    }
}

fn char_level(c: char) -> i32 {
    // SimpleDateFormat::getLevelFromChar
    match c {
        'A' | 'a' => 40,
        'D' | 'L' | 'M' | 'Q' | 'q' | 'w' => 20,
        'E' | 'F' | 'W' | 'c' | 'd' | 'e' => 30,
        'G' | 'O' | 'V' | 'X' | 'Z' | 'g' | 'l' | 'v' | 'x' | 'z' => 0,
        'H' | 'K' | 'h' | 'k' => 50,
        'S' => 80,
        'U' | 'Y' | 'r' | 'u' | 'y' => 10,
        'm' => 60,
        's' => 70,
        _ => -1,
    }
}

/// SimpleDateFormat::isFieldUnitIgnored.
pub(crate) fn field_unit_ignored(pattern: &str, f: CalField) -> bool {
    let fl = field_level(f);
    let ch: Vec<char> = pattern.chars().collect();
    let mut inq = false;
    let mut prev = '\0';
    let mut count = 0;
    let mut i = 0;
    while i < ch.len() {
        let c = ch[i];
        if c != prev && count > 0 {
            if fl <= char_level(prev) {
                return false;
            }
            count = 0;
        }
        if c == '\'' {
            if i + 1 < ch.len() && ch[i + 1] == '\'' {
                i += 1;
            } else {
                inq = !inq;
            }
        } else if !inq && c.is_ascii_alphabetic() {
            prev = c;
            count += 1;
        }
        i += 1;
    }
    !(count > 0 && fl <= char_level(prev))
}

/// The interval data of one locale/calendar.
pub(crate) struct Info {
    /// skeleton → patterns per CalField (in data order of skeletons)
    skeletons: Vec<(String, [Option<String>; 9])>,
    fallback: String,
    later_first: bool,
}

impl Info {
    pub fn new(loc: Loc, cal: &str) -> Info {
        let mut skeletons: Vec<(String, [Option<String>; 9])> = Vec::new();
        let mut fallback = "{0} – {1}".to_string();
        for item in loc.list(cal, "IF") {
            if let Some(f) = item.strip_prefix('=') {
                fallback = f.to_string();
                continue;
            }
            let Some((sf, p)) = item.split_once('=') else { continue };
            let Some((sk, f)) = sf.split_once('/') else { continue };
            let field = match f {
                "G" => CalField::Era,
                "y" => CalField::Year,
                "M" => CalField::Month,
                "d" => CalField::Date,
                "a" | "B" => CalField::AmPm,
                "h" | "H" => CalField::Hour,
                "m" => CalField::Minute,
                _ => continue,
            };
            let idx = match skeletons.iter().position(|(s, _)| s == sk) {
                Some(i) => i,
                None => {
                    skeletons.push((sk.to_string(), Default::default()));
                    skeletons.len() - 1
                }
            };
            let slot = &mut skeletons[idx].1[field as usize];
            if slot.is_none() {
                *slot = Some(p.to_string());
            }
        }
        let later_first = match (fallback.find("{0}"), fallback.find("{1}")) {
            (Some(a), Some(b)) => a > b,
            _ => false,
        };
        Info { skeletons, fallback, later_first }
    }

    fn pattern(&self, skel: &str, f: CalField) -> Option<&str> {
        self.skeletons.iter().find(|(s, _)| s == skel).and_then(|(_, p)| p[f as usize].as_deref())
    }

    /// DateIntervalInfo::getBestSkeleton → (skeleton, differenceInfo).
    fn best_skeleton(&self, skeleton: &str) -> Option<(String, i8)> {
        let mut input = skeleton.to_string();
        let mut replaced = false;
        if input.contains(['z', 'k', 'K', 'a', 'b']) {
            input = input.replace('z', "v").replace('k', "H").replace('K', "h").replace('a', "").replace('b', "");
            replaced = true;
        }
        let iw = widths(&input);
        let mut best_d = i32::MAX;
        let mut best: Option<&str> = None;
        let mut info: i8 = 0;
        for (s, _) in &self.skeletons {
            let w = widths(s);
            let mut d = 0;
            let mut diff: i8 = 1;
            for i in 0..58 {
                let (a, b) = (iw[i], w[i]);
                if a == b {
                    continue;
                }
                if a == 0 || b == 0 {
                    diff = -1;
                    d += 0x1000;
                } else if i + 0x41 == 'M' as usize && ((a <= 2 && b > 2) || (a > 2 && b <= 2)) {
                    d += 0x100;
                } else {
                    d += (a - b).abs();
                }
            }
            if d < best_d {
                best = Some(s);
                best_d = d;
                info = diff;
            }
            if d == 0 {
                info = 0;
                break;
            }
        }
        if replaced && info != -1 {
            info = 2;
        }
        best.map(|b| (b.to_string(), info))
    }
}

fn widths(s: &str) -> [i32; 58] {
    let mut w = [0; 58];
    for c in s.chars() {
        let i = c as usize;
        if (0x41..0x41 + 58).contains(&i) {
            w[i - 0x41] += 1;
        }
    }
    w
}

fn find_replace(target: &str, from: &str, to: &str) -> String {
    // replaces outside quoted text only
    let mut out = String::new();
    let mut seg = String::new();
    let mut inq = false;
    for c in target.chars() {
        if c == '\'' {
            if !inq {
                out.push_str(&seg.replace(from, to));
                seg.clear();
                out.push(c);
            } else {
                out.push(c);
            }
            inq = !inq;
            continue;
        }
        if inq {
            out.push(c);
        } else {
            seg.push(c);
        }
    }
    out.push_str(&seg.replace(from, to));
    out
}

fn adjust_field_width(input: &str, best: &str, pattern: &str, diff: i8, suppress_dp: bool) -> String {
    let mut adjusted = pattern.to_string();
    let iw = widths(input);
    let mut bw = widths(best);
    if suppress_dp {
        for s in ["\u{a0}a", "\u{202f}a", "a\u{a0}", "a\u{202f}", "a"] {
            adjusted = find_replace(&adjusted, s, "");
        }
        adjusted = find_replace(&adjusted, "  ", " ");
        adjusted = adjusted.trim().to_string();
    }
    if diff == 2 {
        if input.contains('z') {
            adjusted = find_replace(&adjusted, "v", "z");
        }
        if input.contains('K') {
            adjusted = find_replace(&adjusted, "h", "K");
        }
        if input.contains('k') {
            adjusted = find_replace(&adjusted, "H", "k");
        }
        if input.contains('b') {
            adjusted = find_replace(&adjusted, "a", "b");
        }
    }
    let ai = 'a' as usize - 0x41;
    let bi = 'b' as usize - 0x41;
    if adjusted.contains('a') && bw[ai] == 0 {
        bw[ai] = 1;
    }
    if adjusted.contains('b') && bw[bi] == 0 {
        bw[bi] = 1;
    }
    let mut ch: Vec<char> = adjusted.chars().collect();
    let mut inq = false;
    let mut prev = '\0';
    let mut count: i32 = 0;
    let mut i = 0;
    let check = |prev: char, count: i32| -> i32 {
        let sc = if prev == 'L' { 'M' } else { prev };
        let idx = sc as usize - 0x41;
        let fc = bw.get(idx).copied().unwrap_or(0);
        let ic = iw.get(idx).copied().unwrap_or(0);
        if fc == count && ic > fc {
            ic - fc
        } else {
            0
        }
    };
    while i < ch.len() {
        let c = ch[i];
        if c != prev && count > 0 {
            let add = check(prev, count);
            for _ in 0..add {
                ch.insert(i, prev);
            }
            i += add as usize;
            count = 0;
        }
        let c = ch[i];
        if c == '\'' {
            if i + 1 < ch.len() && ch[i + 1] == '\'' {
                i += 1;
            } else {
                inq = !inq;
            }
        } else if !inq && c.is_ascii_alphabetic() {
            prev = c;
            count += 1;
        }
        i += 1;
    }
    if count > 0 {
        let add = check(prev, count);
        for _ in 0..add {
            ch.push(prev);
        }
    }
    ch.into_iter().collect()
}

/// splitPatternInto2Part.
fn split_point(p: &str) -> usize {
    let ch: Vec<char> = p.chars().collect();
    let mut seen = [false; 58];
    let mut inq = false;
    let mut prev = '\0';
    let mut count = 0usize;
    let mut found = false;
    let mut i = 0;
    while i < ch.len() {
        let c = ch[i];
        if c != prev && count > 0 {
            let idx = prev as usize - 0x41;
            if !seen[idx] {
                seen[idx] = true;
            } else {
                found = true;
                break;
            }
            count = 0;
        }
        if c == '\'' {
            if i + 1 < ch.len() && ch[i + 1] == '\'' {
                i += 1;
            } else {
                inq = !inq;
            }
        } else if !inq && c.is_ascii_alphabetic() {
            prev = c;
            count += 1;
        }
        i += 1;
    }
    if count > 0 && !found && !seen[prev as usize - 0x41] {
        count = 0;
    }
    i - count
}

/// One interval pattern: (first part, second part, later date first).
#[derive(Clone, Debug, Default)]
pub(crate) struct PatternInfo {
    pub first: String,
    pub second: String,
    pub later_first: bool,
}

/// An initialised DateIntervalFormat.
pub(crate) struct IntervalFormat {
    /// fDateFormat's pattern
    pub date_format: String,
    pub patterns: [PatternInfo; 9],
    pub date_pattern: Option<String>,
    pub time_pattern: Option<String>,
    pub date_time_format: Option<String>,
    pub fallback: String,
}

/// Normalized date and time skeletons (getDateTimeSkeleton).
fn date_time_skeleton(sk: &str) -> (String, String, String, String) {
    let (mut date, mut ndate, mut time, mut ntime) = (String::new(), String::new(), String::new(), String::new());
    let (mut e, mut d, mut mm, mut y, mut m, mut v, mut z) = (0, 0, 0, 0, 0, 0, 0);
    let mut hour = '\0';
    for c in sk.chars() {
        match c {
            'E' => {
                date.push(c);
                e += 1
            }
            'd' => {
                date.push(c);
                d += 1
            }
            'M' => {
                date.push(c);
                mm += 1
            }
            'y' => {
                date.push(c);
                y += 1
            }
            'G' | 'Y' | 'u' | 'Q' | 'q' | 'L' | 'l' | 'W' | 'w' | 'D' | 'F' | 'g' | 'e' | 'c' | 'U' | 'r' => {
                ndate.push(c);
                date.push(c);
            }
            'h' | 'H' | 'k' | 'K' => {
                time.push(c);
                if hour == '\0' {
                    hour = c;
                }
            }
            'm' => {
                time.push(c);
                m += 1
            }
            'z' => {
                z += 1;
                time.push(c)
            }
            'v' => {
                v += 1;
                time.push(c)
            }
            'a' | 'V' | 'Z' | 'j' | 's' | 'S' | 'A' | 'b' | 'B' => {
                time.push(c);
                ntime.push(c);
            }
            _ => {}
        }
    }
    for _ in 0..y {
        ndate.push('y');
    }
    if mm > 0 {
        if mm < 3 {
            ndate.push('M');
        } else {
            for _ in 0..mm.min(5) {
                ndate.push('M');
            }
        }
    }
    if e > 0 {
        if e <= 3 {
            ndate.push('E');
        } else {
            for _ in 0..e.min(5) {
                ndate.push('E');
            }
        }
    }
    if d > 0 {
        ndate.push('d');
    }
    if hour != '\0' {
        ntime.push(hour);
    }
    if m > 0 {
        ntime.push('m');
    }
    if z > 0 {
        ntime.push('z');
    }
    if v > 0 {
        ntime.push('v');
    }
    (date, ndate, time, ntime)
}

impl IntervalFormat {
    /// DateIntervalFormat::createInstance(skeleton, locale). `gen` is the DTPG of the locale
    /// (with the format's hour cycle), `dt_glue` the DateTimePatterns[kDateTime] glue pattern.
    pub fn new(skeleton: &str, gen: &Dtpg, info: &Info, dt_glue: &str) -> IntervalFormat {
        let best = |s: &str| gen.best_pattern(s, false);
        let mut f = IntervalFormat {
            date_format: best(skeleton),
            patterns: Default::default(),
            date_pattern: None,
            time_pattern: None,
            date_time_format: None,
            fallback: info.fallback.clone(),
        };
        for p in f.patterns.iter_mut() {
            p.later_first = info.later_first;
        }
        let converted = normalize_hour_metachars(skeleton, gen);
        let (date_sk, ndate, mut time_sk, ntime) = date_time_skeleton(&converted);
        if !time_sk.is_empty() && !date_sk.is_empty() && dt_glue.chars().count() >= 3 {
            f.date_time_format = Some(dt_glue.to_string());
        }
        let found = f.set_separate(&ndate, &ntime, gen, info, skeleton);
        let lf = info.later_first;
        if !found {
            if !time_sk.is_empty() && date_sk.is_empty() {
                time_sk.insert_str(0, "yMd");
                let p = best(&time_sk);
                for fld in [CalField::Date, CalField::Month, CalField::Year] {
                    f.set_info(fld, None, Some(&p), lf);
                }
                time_sk.insert(0, 'G');
                let p = best(&time_sk);
                f.set_info(CalField::Era, None, Some(&p), lf);
            }
            return f;
        }
        if time_sk.is_empty() {
        } else if date_sk.is_empty() {
            time_sk.insert_str(0, "yMd");
            let p = best(&time_sk);
            for fld in [CalField::Date, CalField::Month, CalField::Year] {
                f.set_info(fld, None, Some(&p), lf);
            }
            time_sk.insert(0, 'G');
            let p = best(&time_sk);
            f.set_info(CalField::Era, None, Some(&p), lf);
        } else {
            let mut sk = skeleton.to_string();
            for (fld, c) in [(CalField::Date, 'd'), (CalField::Month, 'M'), (CalField::Year, 'y'), (CalField::Era, 'G')] {
                if !date_sk.contains(c) {
                    sk.insert(0, c);
                    let p = best(&sk);
                    f.set_info(fld, None, Some(&p), lf);
                }
            }
            let Some(glue) = f.date_time_format.clone() else { return f };
            let date_pattern = best(&date_sk);
            for fld in [CalField::AmPm, CalField::Hour, CalField::Minute] {
                let pi = &f.patterns[fld as usize];
                if !pi.first.is_empty() {
                    let tip = format!("{}{}", pi.first, pi.second);
                    let lf2 = pi.later_first;
                    let combined = simple_format(&glue, &tip, &date_pattern);
                    f.set_pattern(fld, &combined, lf2);
                }
            }
        }
        f
    }

    fn set_info(&mut self, fld: CalField, first: Option<&str>, second: Option<&str>, lf: bool) {
        let p = &mut self.patterns[fld as usize];
        if let Some(a) = first {
            p.first = a.to_string();
        }
        if let Some(b) = second {
            p.second = b.to_string();
        }
        p.later_first = lf;
    }

    fn set_pattern(&mut self, fld: CalField, pattern: &str, lf: bool) {
        let mut order = lf;
        let mut pat = pattern;
        if let Some(r) = pattern.strip_prefix("latestFirst:") {
            order = true;
            pat = r;
        } else if let Some(r) = pattern.strip_prefix("earliestFirst:") {
            order = false;
            pat = r;
        }
        let sp = split_point(pat);
        let first: String = pat.chars().take(sp).collect();
        let second: String = pat.chars().skip(sp).collect();
        self.set_info(fld, Some(&first), Some(&second), order);
    }

    fn set_separate(&mut self, ndate: &str, ntime: &str, gen: &Dtpg, info: &Info, full_skeleton: &str) -> bool {
        let skeleton = if !ntime.is_empty() { ntime } else { ndate };
        let Some((best, diff)) = info.best_skeleton(skeleton) else { return false };
        if !ndate.is_empty() {
            self.date_pattern = Some(gen.best_pattern(ndate, false));
        }
        if !ntime.is_empty() {
            self.time_pattern = Some(gen.best_pattern(ntime, false));
        }
        if diff == -1 {
            return false;
        }
        let suppress = full_skeleton.contains('J');
        if ntime.is_empty() {
            let mut sk = skeleton.to_string();
            let mut bs = best.clone();
            let mut ext = (String::new(), String::new());
            self.set_interval(CalField::Date, &sk, &bs, diff, Some(&mut ext), info, suppress);
            let extended = self.set_interval(CalField::Month, &sk, &bs, diff, Some(&mut ext), info, suppress);
            if extended {
                sk = ext.0.clone();
                bs = ext.1.clone();
            }
            self.set_interval(CalField::Year, &sk, &bs, diff, Some(&mut ext), info, suppress);
            self.set_interval(CalField::Era, &sk, &bs, diff, Some(&mut ext), info, suppress);
        } else {
            for fld in [CalField::Minute, CalField::Hour, CalField::AmPm] {
                self.set_interval(fld, skeleton, &best, diff, None, info, suppress);
            }
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn set_interval(
        &mut self,
        fld: CalField,
        skeleton: &str,
        best: &str,
        mut diff: i8,
        ext: Option<&mut (String, String)>,
        info: &Info,
        suppress: bool,
    ) -> bool {
        let mut best = best.to_string();
        let mut pattern = info.pattern(&best, fld).map(|s| s.to_string());
        let has_ext = ext.is_some();
        let mut ext_out: Option<&mut (String, String)> = ext;
        if pattern.is_none() {
            if field_unit_ignored(&best, fld) {
                return false;
            }
            if fld == CalField::AmPm {
                if let Some(p) = info.pattern(&best, CalField::Hour) {
                    let adj = adjust_field_width(skeleton, &best, p, diff, suppress);
                    let lf = info.later_first;
                    self.set_pattern(fld, &adj, lf);
                }
                return false;
            }
            let letter = field_letter(fld);
            if let Some(e) = ext_out.as_deref_mut() {
                e.0 = format!("{letter}{skeleton}");
                e.1 = format!("{letter}{best}");
                pattern = info.pattern(&e.1, fld).map(|s| s.to_string());
                if pattern.is_none() && diff == 0 {
                    if let Some((tb, d2)) = info.best_skeleton(&e.1) {
                        diff = d2;
                        if d2 != -1 {
                            pattern = info.pattern(&tb, fld).map(|s| s.to_string());
                            best = tb;
                        }
                    }
                }
            }
        }
        if let Some(p) = pattern {
            let lf = info.later_first;
            if diff != 0 || suppress {
                let adj = adjust_field_width(skeleton, &best, &p, diff, suppress);
                self.set_pattern(fld, &adj, lf);
            } else {
                self.set_pattern(fld, &p, lf);
            }
            if has_ext && ext_out.map(|e| !e.0.is_empty()).unwrap_or(false) {
                return true;
            }
        }
        false
    }
}

fn normalize_hour_metachars(skeleton: &str, gen: &Dtpg) -> String {
    let mut result: Vec<char> = skeleton.chars().collect();
    let mut hour_meta = '\0';
    let mut dp_char = '\0';
    let (mut hs, mut hl, mut ds, mut dl) = (0usize, 0usize, 0usize, 0usize);
    for (i, &c) in result.iter().enumerate() {
        if matches!(c, 'j' | 'J' | 'C' | 'h' | 'H' | 'k' | 'K') {
            if hour_meta == '\0' {
                hour_meta = c;
                hs = i;
            }
            hl += 1;
        } else if matches!(c, 'a' | 'b' | 'B') {
            if dp_char == '\0' {
                dp_char = c;
                ds = i;
            }
            dl += 1;
        } else if hour_meta != '\0' && dp_char != '\0' {
            break;
        }
    }
    if hour_meta == '\0' {
        return skeleton.to_string();
    }
    let mut hour_char = 'H';
    let conv = gen.best_pattern(&hour_meta.to_string(), false);
    // strip quoted text
    let mut cp = String::new();
    let mut inq = false;
    for c in conv.chars() {
        if c == '\'' {
            inq = !inq;
            continue;
        }
        if !inq {
            cp.push(c);
        }
    }
    if cp.contains('h') {
        hour_char = 'h';
    } else if cp.contains('K') {
        hour_char = 'K';
    } else if cp.contains('k') {
        hour_char = 'k';
    }
    if cp.contains('b') {
        dp_char = 'b';
    } else if cp.contains('B') {
        dp_char = 'B';
    } else if dp_char == '\0' {
        dp_char = 'a';
    }
    let mut hd: Vec<char> = vec![hour_char];
    if hour_char != 'H' && hour_char != 'k' {
        let n = if dl >= 5 || hl >= 5 {
            5
        } else if dl >= 3 || hl >= 3 {
            3
        } else {
            1
        };
        for _ in 0..n {
            hd.push(dp_char);
        }
    }
    let hdl = hd.len();
    result.splice(hs..hs + hl, hd);
    let mut ds2 = ds;
    if dl > 0 && ds > hs {
        ds2 = ds + hdl - hl;
    }
    if dl > 0 {
        result.drain(ds2..ds2 + dl);
    }
    result.into_iter().collect()
}

/// Which interval rule applies to two dates: the largest differing field.
pub(crate) fn largest_diff(a: &super::fmt::Fields, b: &super::fmt::Fields) -> Option<CalField> {
    if a.era != b.era {
        Some(CalField::Era)
    } else if a.year != b.year {
        Some(CalField::Year)
    } else if a.month != b.month || a.leap_month != b.leap_month {
        Some(CalField::Month)
    } else if a.day != b.day {
        Some(CalField::Date)
    } else if (a.hour >= 12) != (b.hour >= 12) {
        Some(CalField::AmPm)
    } else if a.hour % 12 != b.hour % 12 {
        Some(CalField::Hour)
    } else if a.minute != b.minute {
        Some(CalField::Minute)
    } else if a.second != b.second {
        Some(CalField::Second)
    } else if a.millis != b.millis {
        Some(CalField::Millisecond)
    } else {
        None
    }
}

#[allow(dead_code)]
fn unused(_: Loc) {}
