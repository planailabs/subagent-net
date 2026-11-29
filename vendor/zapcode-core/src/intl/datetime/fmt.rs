//! Calendar fields and ICU SimpleDateFormat-style pattern formatting.

use super::data::{sup, Loc};
use super::tz::TzCtx;
use icu::calendar::{AnyCalendar, AnyCalendarKind, Date};

/// Days since 1970-01-01 of a proleptic Gregorian date.
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Proleptic Gregorian (year, month 1-12, day) of days since 1970-01-01.
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ---- ICU4C's astronomical Islamic calendar ("islamic", "islamic-rgsa"): islamcal.cpp + astro.cpp

const PI: f64 = std::f64::consts::PI;
const SYNODIC_MONTH: f64 = 29.530588853;
const HIJRA_MILLIS: f64 = -42521587200000.0;
const CIVIL_EPOC: i64 = 1948440;

fn normalize(v: f64, range: f64) -> f64 {
    v - range * (v / range).floor()
}
fn norm2pi(a: f64) -> f64 {
    normalize(a, PI * 2.0)
}

fn true_anomaly(mean: f64, ecc: f64) -> f64 {
    let mut e = mean;
    loop {
        let delta = e - ecc * e.sin() - mean;
        e -= delta / (1.0 - ecc * e.cos());
        if delta.abs() <= 1e-5 {
            break;
        }
    }
    2.0 * ((e / 2.0).tan() * ((1.0 + ecc) / (1.0 - ecc)).sqrt()).atan()
}

/// CalendarAstronomer::getMoonAge in degrees, normalized to (-180, 180].
fn moon_age(time: f64) -> f64 {
    let jd = (time - -210866760000000.0) / 86_400_000.0;
    let day = jd - 2447891.5;
    let epoch_angle = norm2pi(PI * 2.0 / 365.242191 * day);
    let sun_eta = 279.403303 * PI / 180.0;
    let sun_omega = 282.768422 * PI / 180.0;
    let mean_anomaly_sun = norm2pi(epoch_angle + sun_eta - sun_omega);
    let sun_long = norm2pi(true_anomaly(mean_anomaly_sun, 0.016713) + sun_omega);
    let mean_long = norm2pi(13.1763966 * PI / 180.0 * day + 318.351648 * PI / 180.0);
    let mut mean_anom = norm2pi(mean_long - 0.1114041 * PI / 180.0 * day - 36.340410 * PI / 180.0);
    let evection = 1.2739 * PI / 180.0 * (2.0 * (mean_long - sun_long) - mean_anom).sin();
    let annual = 0.1858 * PI / 180.0 * mean_anomaly_sun.sin();
    let a3 = 0.3700 * PI / 180.0 * mean_anomaly_sun.sin();
    mean_anom += evection - annual - a3;
    let center = 6.2886 * PI / 180.0 * mean_anom.sin();
    let a4 = 0.2140 * PI / 180.0 * (2.0 * mean_anom).sin();
    let mut moon_long = mean_long + evection + center - annual + a4;
    let variation = 0.6583 * PI / 180.0 * (2.0 * (moon_long - sun_long)).sin();
    moon_long += variation;
    let mut node = norm2pi(318.510107 * PI / 180.0 - 0.0529539 * PI / 180.0 * day);
    node -= 0.16 * PI / 180.0 * mean_anomaly_sun.sin();
    let y = (moon_long - node).sin();
    let x = (moon_long - node).cos();
    let moon_ecl = (y * (5.145366 * PI / 180.0).cos()).atan2(x) + node;
    let age = norm2pi(moon_ecl - sun_long) * 180.0 / PI;
    if age > 180.0 {
        age - 360.0
    } else {
        age
    }
}

fn true_month_start(month: i64) -> i64 {
    thread_local! {
        static CACHE: std::cell::RefCell<std::collections::HashMap<i64, i64>> = Default::default();
    }
    if let Some(v) = CACHE.with(|c| c.borrow().get(&month).copied()) {
        return v;
    }
    let mut origin = HIJRA_MILLIS + (month as f64 * SYNODIC_MONTH).floor() * 86_400_000.0;
    let mut age = moon_age(origin);
    if age >= 0.0 {
        loop {
            origin -= 86_400_000.0;
            age = moon_age(origin);
            if age < 0.0 {
                break;
            }
        }
    } else {
        loop {
            origin += 86_400_000.0;
            age = moon_age(origin);
            if age >= 0.0 {
                break;
            }
        }
    }
    let start = ((origin as i64) - HIJRA_MILLIS as i64).div_euclid(86_400_000) + 1;
    CACHE.with(|c| c.borrow_mut().insert(month, start));
    start
}

/// (year, month 0-based, day) of the astronomical Islamic calendar.
fn islamic_astronomical(days_1970: i64, utc_ms: f64) -> (i64, u32, u32) {
    let jd = days_1970 + 2440588;
    let days = jd - CIVIL_EPOC;
    let mut month = (days as f64 / SYNODIC_MONTH).floor() as i64;
    let start_date = (month as f64 * SYNODIC_MONTH).floor() as i64;
    let age = moon_age(utc_ms);
    if days - start_date >= 25 && age > 0.0 {
        month += 1;
    }
    while true_month_start(month) > days {
        month -= 1;
    }
    let year = if month >= 0 { month / 12 + 1 } else { (month + 1) / 12 };
    let m = month.rem_euclid(12);
    let ms = true_month_start(12 * (year - 1) + m);
    ((year), m as u32, (days - ms + 1) as u32)
}

/// Proleptic Julian (year, month, day) of days since 1970-01-01.
fn julian_from_days(days: i64) -> (i64, u32, u32) {
    // JDN of 1970-01-01 is 2440588
    let j = days + 2440588;
    let c = j + 32082;
    let d = (4 * c + 3).div_euclid(1461);
    let e = c - (1461 * d).div_euclid(4);
    let m = (5 * e + 2).div_euclid(153);
    let day = (e - (153 * m + 2).div_euclid(5) + 1) as u32;
    let month = (m + 3 - 12 * (m / 10)) as u32;
    let year = d - 4800 + m / 10;
    (year, month, day)
}

/// Calendar fields of a local time (ICU Calendar.get semantics).
#[derive(Clone, Debug, Default)]
pub(crate) struct Fields {
    pub era: i64,
    /// UCAL_YEAR (era year; cycle year for chinese/dangi)
    pub year: i64,
    pub related_year: i64,
    /// UCAL_MONTH, 0-based (Hebrew: fixed 13-month indices)
    pub month: u32,
    pub leap_month: bool,
    pub hebrew_leap_year: bool,
    pub day: u32,
    /// 1 = Sunday
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub millis: u32,
}

/// CLDR calendar name for a BCP 47 calendar.
pub(crate) fn cldr_cal(bcp: &str) -> &str {
    match bcp {
        "gregory" => "gregorian",
        "ethioaa" => "ethiopic-amete-alem",
        other => other,
    }
}

fn icu_kind(cal: &str) -> Option<AnyCalendarKind> {
    Some(match cal {
        "buddhist" => AnyCalendarKind::Buddhist,
        "chinese" => AnyCalendarKind::Chinese,
        "coptic" => AnyCalendarKind::Coptic,
        "dangi" => AnyCalendarKind::Dangi,
        "ethiopic" => AnyCalendarKind::Ethiopian,
        "ethioaa" => AnyCalendarKind::EthiopianAmeteAlem,
        "hebrew" => AnyCalendarKind::Hebrew,
        "indian" => AnyCalendarKind::Indian,
        "islamic" | "islamic-rgsa" => AnyCalendarKind::HijriSimulatedMecca,
        "islamic-civil" => AnyCalendarKind::HijriTabularTypeIIFriday,
        "islamic-tbla" => AnyCalendarKind::HijriTabularTypeIIThursday,
        "islamic-umalqura" => AnyCalendarKind::HijriUmmAlQura,
        "japanese" => AnyCalendarKind::Japanese,
        "persian" => AnyCalendarKind::Persian,
        "roc" => AnyCalendarKind::Roc,
        _ => return None,
    })
}

/// Fields of local time `local_ms` (epoch ms shifted by the zone offset) in calendar `cal` (BCP 47).
pub(crate) fn fields(cal: &str, local_ms: f64, utc_ms: f64) -> Fields {
    let ms = local_ms as i64;
    let days = ms.div_euclid(86_400_000);
    let tod = ms.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    let mut f = Fields {
        hour: (tod / 3_600_000) as u32,
        minute: ((tod / 60_000) % 60) as u32,
        second: ((tod / 1000) % 60) as u32,
        millis: (tod % 1000) as u32,
        weekday: ((days + 4).rem_euclid(7) + 1) as u32,
        ..Default::default()
    };
    let greg = |f: &mut Fields| {
        f.era = if y > 0 { 1 } else { 0 };
        f.year = if y > 0 { y } else { 1 - y };
        f.related_year = y;
        f.month = m - 1;
        f.day = d;
    };
    let Some(kind) = icu_kind(cal) else {
        greg(&mut f);
        return f;
    };
    // ICU's Buddhist/ROC/Japanese calendars keep the Julian calendar before 1582-10-15
    // (V8 only makes GregorianCalendar proleptic)
    let (y, m, d) = if matches!(cal, "buddhist" | "roc" | "japanese") && days < -141427 { julian_from_days(days) } else { (y, m, d) };
    if matches!(cal, "islamic" | "islamic-rgsa") {
        let (yy, mm, dd) = islamic_astronomical(days, utc_ms);
        f.era = 0;
        f.year = yy;
        f.related_year = y;
        f.month = mm;
        f.day = dd;
        return f;
    }
    if cal == "japanese" {
        let eras = &sup().japanese_eras;
        let key = (y, m, d);
        let e = eras.iter().rev().find(|(_, ey, em, ed)| (*ey, *em, *ed) <= key).copied().unwrap_or(eras[0]);
        f.era = e.0;
        f.year = y - e.1 + 1;
        f.related_year = y;
        f.month = m - 1;
        f.day = d;
        return f;
    }
    if matches!(cal, "buddhist" | "roc") {
        let (era, year) = match cal {
            "buddhist" => (0, y + 543),
            _ => if y > 1911 { (1, y - 1911) } else { (0, 1912 - y) },
        };
        f.era = era;
        f.year = year;
        f.related_year = y;
        f.month = m - 1;
        f.day = d;
        return f;
    }
    // (0027) As ICU4C computes them (ICU4X's astronomy differs).
    if matches!(cal, "chinese" | "dangi") {
        let l = super::chinese::lunar_date(cal == "dangi", days, y, m);
        f.year = l.year_of_cycle;
        f.related_year = l.related_year;
        let ext = l.related_year + if cal == "dangi" { 2333 } else { 2637 };
        f.era = (ext - 1).div_euclid(60) + 1;
        f.month = l.month;
        f.leap_month = l.leap;
        f.day = l.day;
        return f;
    }
    let Ok(iso) = Date::try_new_iso(y as i32, m as u8, d as u8) else {
        greg(&mut f);
        return f;
    };
    let date = iso.to_calendar(AnyCalendar::new(kind));
    let mi = date.month();
    f.day = date.day_of_month().0 as u32;
    #[allow(deprecated)]
    let code = mi.standard_code.0;
    let num: u32 = code.as_str()[1..3].parse().unwrap_or(1);
    let is_leap = code.as_str().ends_with('L');
    f.related_year = y;
    match date.year() {
        icu::calendar::types::YearInfo::Era(e) => {
            f.year = e.year as i64;
            f.era = e.era_index.unwrap_or(0) as i64;
            f.related_year = e.extended_year as i64;
            match cal {
                "islamic-civil" | "islamic-tbla" | "islamic-umalqura" => {
                    f.era = 0;
                    f.year = e.extended_year as i64;
                }
                "coptic" => {
                    let ext = e.extended_year as i64;
                    f.era = if ext > 0 { 1 } else { 0 };
                    f.year = if ext > 0 { ext } else { 1 - ext };
                }
                _ => {}
            }
        }
        icu::calendar::types::YearInfo::Cyclic(c) => {
            f.year = c.year as i64;
            f.related_year = c.related_iso as i64;
            // the 60-year cycle number (ICU era for chinese: cycles since -2636)
            let ext = c.related_iso as i64 + if cal == "dangi" { 2333 } else { 2637 };
            f.era = (ext - 1).div_euclid(60) + 1;
        }
        _ => {}
    }
    if cal == "hebrew" {
        let leap_year = date.months_in_year() == 13;
        f.hebrew_leap_year = leap_year;
        // ICU: Tishri=0 .. Adar I=5, Adar/Adar II=6, Nisan=7 .. Elul=12
        f.month = if is_leap { 5 } else if num <= 5 { num - 1 } else { num };
    } else {
        f.month = num - 1;
        f.leap_month = is_leap;
    }
    f
}

/// One formatted piece: a field (type and pattern char) or literal text (typ None).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Piece {
    pub typ: Option<&'static str>,
    /// the pattern character of a field ('\0' for literals)
    pub ch: char,
    pub text: String,
}

/// The JS part type of a pattern character.
pub(crate) fn part_type(ch: char) -> Option<&'static str> {
    Some(match ch {
        'G' => "era",
        'y' | 'Y' | 'u' => "year",
        'U' => "yearName",
        'r' => "relatedYear",
        'M' | 'L' => "month",
        'd' => "day",
        'E' | 'c' | 'e' => "weekday",
        'a' | 'b' | 'B' => "dayPeriod",
        'h' | 'H' | 'k' | 'K' => "hour",
        'm' => "minute",
        's' => "second",
        'S' => "fractionalSecond",
        'z' | 'Z' | 'O' | 'v' | 'V' | 'X' | 'x' => "timeZoneName",
        _ => return None,
    })
}

/// Tokenized pattern item.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Item {
    Field(char, usize),
    Lit(String),
}

/// Splits an ICU date pattern into fields and literal text (quotes resolved).
pub(crate) fn tokenize(p: &str) -> Vec<Item> {
    let ch: Vec<char> = p.chars().collect();
    let mut out: Vec<Item> = Vec::new();
    let mut lit = String::new();
    let mut i = 0;
    let mut inq = false;
    while i < ch.len() {
        let c = ch[i];
        if c == '\'' {
            if i + 1 < ch.len() && ch[i + 1] == '\'' {
                lit.push('\'');
                i += 2;
                continue;
            }
            inq = !inq;
            i += 1;
            continue;
        }
        if !inq && c.is_ascii_alphabetic() {
            let mut n = 1;
            while i + n < ch.len() && ch[i + n] == c {
                n += 1;
            }
            if !lit.is_empty() {
                out.push(Item::Lit(std::mem::take(&mut lit)));
            }
            out.push(Item::Field(c, n));
            i += n;
            continue;
        }
        lit.push(c);
        i += 1;
    }
    if !lit.is_empty() {
        out.push(Item::Lit(lit));
    }
    out
}

/// Everything needed to format a pattern.
pub(crate) struct Ctx<'a> {
    pub loc: Loc,
    /// CLDR calendar name
    pub cal: &'a str,
    /// BCP 47 calendar
    pub bcp_cal: &'a str,
    pub digits: [char; 10],
    pub tz: TzCtx<'a>,
    /// Locale for day period rules, e.g. "en_GB"
    pub dp_locale: &'a str,
    /// Numbering override of style patterns ("hebr", "d=hanidays", "y=jpanyear")
    pub numbers: &'a str,
}

fn hebrew_numeral(mut n: i64) -> String {
    const ONES: [&str; 10] = ["", "א", "ב", "ג", "ד", "ה", "ו", "ז", "ח", "ט"];
    const TENS: [&str; 10] = ["", "י", "כ", "ל", "מ", "נ", "ס", "ע", "פ", "צ"];
    const HUNDREDS: [&str; 5] = ["", "ק", "ר", "ש", "ת"];
    let mut s = String::new();
    n %= 1000;
    let mut h = n / 100;
    while h > 4 {
        s.push_str("ת");
        h -= 4;
    }
    s.push_str(HUNDREDS[h as usize]);
    let rest = n % 100;
    if rest == 15 {
        s.push_str("טו");
    } else if rest == 16 {
        s.push_str("טז");
    } else {
        s.push_str(TENS[(rest / 10) as usize]);
        s.push_str(ONES[(rest % 10) as usize]);
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() == 1 {
        format!("{s}\u{5f3}")
    } else {
        let mut t: String = chars[..chars.len() - 1].iter().collect();
        t.push('\u{5f4}');
        t.push(chars[chars.len() - 1]);
        t
    }
}

fn hanidays(n: i64) -> String {
    const D: [&str; 11] = ["〇", "一", "二", "三", "四", "五", "六", "七", "八", "九", "十"];
    match n {
        1..=10 => format!("初{}", D[n as usize]),
        11..=19 => format!("十{}", D[(n - 10) as usize]),
        20 => "二十".into(),
        21..=29 => format!("廿{}", D[(n - 20) as usize]),
        30 => "三十".into(),
        _ => n.to_string(),
    }
}

impl Ctx<'_> {
    fn num(&self, v: i64, min: usize, field: char) -> String {
        let ov = self.numbers;
        if !ov.is_empty() {
            let applies = |sys: &str| ov == sys || ov.split(';').any(|p| p == format!("{field}={sys}"));
            if applies("hebr") {
                return hebrew_numeral(v);
            }
            if field == 'd' && applies("hanidays") {
                return hanidays(v);
            }
            if field == 'y' && applies("jpanyear") && v == 1 {
                return "元".into();
            }
            for p in ov.split(';') {
                let (fc, sys) = match p.split_once('=') {
                    Some((f, s)) => (f.chars().next(), s),
                    None => (None, p),
                };
                if fc.is_none_or(|c| c == field) {
                    if let Some(d) = crate::intl::nu_digits(sys) {
                        let s = format!("{:0min$}", v.unsigned_abs(), min = min);
                        return s.chars().map(|c| d[(c as u8 - b'0') as usize]).collect();
                    }
                }
            }
        }
        let s = format!("{:0min$}", v.unsigned_abs(), min = min);
        let s: String = s.chars().map(|c| self.digits[(c as u8 - b'0') as usize]).collect();
        if v < 0 {
            format!("{}{s}", self.loc.get("minus").unwrap_or("-"))
        } else {
            s
        }
    }

    fn names(&self, key: &str) -> Vec<&'static str> {
        self.loc.list(self.cal, key)
    }

    fn day_period_name(&self, ctx: &str, width: &str, name: &str) -> Option<&'static str> {
        self.loc.kv(self.cal, &format!("P:{ctx}:{width}")).into_iter().find(|(k, _)| *k == name).map(|(_, v)| v)
    }

    fn day_period_rules(&self) -> Option<&'static Vec<super::data::DayPeriodRule>> {
        let dp = &sup().day_periods;
        let mut name = self.dp_locale.to_string();
        loop {
            if let Some(r) = dp.get(name.as_str()) {
                return Some(r);
            }
            match name.rfind('_') {
                Some(p) => name.truncate(p),
                None => return dp.get("root"),
            }
        }
    }

    /// Formats one field.
    pub fn field(&self, ch: char, count: usize, f: &Fields, t: f64, has_m: bool, has_s: bool) -> String {
        let width3 = |c: usize| match c {
            4 => "wide",
            5 => "narrow",
            _ => "abbreviated",
        };
        match ch {
            'G' => {
                if self.bcp_cal == "chinese" || self.bcp_cal == "dangi" {
                    return self.num(f.era, 1, 'G');
                }
                let key = match count {
                    4 => "E:w",
                    5 => "E:n",
                    _ => "E:a",
                };
                let era = f.era.to_string();
                self.loc.kv(self.cal, key).into_iter().find(|(k, _)| *k == era).map(|(_, v)| v.to_string()).unwrap_or_default()
            }
            'U' => {
                let names = self.loc.list(self.cal, "CY:years:format:abbreviated");
                match names.get((f.year - 1) as usize) {
                    Some(n) if !n.is_empty() => n.to_string(),
                    _ => self.num(f.year, count, 'y'),
                }
            }
            'y' | 'Y' => {
                let mut v = f.year;
                if self.numbers == "hebr" && v > 5000 && v < 6000 {
                    v -= 5000;
                }
                if count == 2 {
                    let s = self.num(v.rem_euclid(100), 2, 'y');
                    if self.numbers.is_empty() { s } else { s }
                } else {
                    self.num(v, count, 'y')
                }
            }
            'u' => self.num(f.related_year, count, 'u'),
            'r' => self.num(f.related_year, count, 'r'),
            'M' | 'L' => {
                let mut value = f.month as i64;
                if self.bcp_cal == "hebrew" {
                    if f.hebrew_leap_year && value == 6 && count >= 3 {
                        value = 13;
                    }
                    if !f.hebrew_leap_year && value >= 6 && count < 3 {
                        value -= 1;
                    }
                }
                let ctx = if ch == 'M' { "f" } else { "s" };
                let s = if count >= 3 {
                    let names = self.names(&format!("M:{ctx}:{}", width3(count)));
                    names.get(value as usize).map(|s| s.to_string()).unwrap_or_default()
                } else {
                    self.num(value + 1, count, 'M')
                };
                if f.leap_month {
                    let w = if count >= 3 { width3(count) } else { "all" };
                    let mctx = if count >= 3 { if ch == 'M' { "format" } else { "stand-alone" } } else { "numeric" };
                    let pat = self
                        .loc
                        .kv(self.cal, "MP")
                        .into_iter()
                        .find(|(k, _)| *k == format!("{mctx}:{w}"))
                        .map(|(_, v)| v)
                        .unwrap_or("{0}");
                    return pat.replace("{0}", &s);
                }
                s
            }
            'd' => self.num(f.day as i64, count, 'd'),
            'E' | 'c' | 'e' => {
                if (ch == 'c' || ch == 'e') && count < 3 {
                    return self.num(f.weekday as i64, 1, ch);
                }
                let ctx = if ch == 'c' { "s" } else { "f" };
                let w = match count {
                    4 => "wide",
                    5 => "narrow",
                    6 => "short",
                    _ => "abbreviated",
                };
                self.names(&format!("D:{ctx}:{w}")).get(f.weekday as usize - 1).map(|s| s.to_string()).unwrap_or_default()
            }
            'a' => {
                let name = if f.hour < 12 { "am" } else { "pm" };
                self.day_period_name("f", width3(count), name).unwrap_or(name).to_string()
            }
            'b' => {
                if f.hour == 12 && (!has_m || f.minute == 0) && (!has_s || f.second == 0) {
                    if let Some(n) = self.day_period_name("f", width3(count), "noon") {
                        return n.to_string();
                    }
                }
                self.field('a', count, f, t, has_m, has_s)
            }
            'B' => {
                let Some(rules) = self.day_period_rules() else {
                    return self.field('a', count, f, t, has_m, has_s);
                };
                let minute = if has_m { f.minute } else { 0 };
                let second = if has_s { f.second } else { 0 };
                let at_rule = |n: &str| rules.iter().any(|r| r.name == n);
                let for_hour = |h: u32| -> &'static str {
                    let m = h * 60;
                    for r in rules.iter() {
                        if r.at.is_some() {
                            continue;
                        }
                        let inside = if r.from <= r.before {
                            m >= r.from && m < r.before
                        } else {
                            m >= r.from || m < r.before
                        };
                        if inside {
                            return r.name;
                        }
                    }
                    "am"
                };
                let mut period: &str = if f.hour == 0 && minute == 0 && second == 0 && at_rule("midnight") {
                    "midnight"
                } else if f.hour == 12 && minute == 0 && second == 0 && at_rule("noon") {
                    "noon"
                } else {
                    for_hour(f.hour)
                };
                let w = width3(count);
                let mut name = None;
                if period != "am" && period != "pm" && period != "midnight" {
                    name = self.day_period_name("f", w, period);
                }
                if name.is_none() && (period == "midnight" || period == "noon") {
                    period = for_hour(f.hour);
                    name = self.day_period_name("f", w, period);
                }
                if period == "am" || period == "pm" || name.is_none() {
                    return self.field('a', count, f, t, has_m, has_s);
                }
                name.unwrap().to_string()
            }
            'h' => self.num(if f.hour % 12 == 0 { 12 } else { (f.hour % 12) as i64 }, count, 'h'),
            'H' => self.num(f.hour as i64, count, 'H'),
            'K' => self.num((f.hour % 12) as i64, count, 'K'),
            'k' => self.num(if f.hour == 0 { 24 } else { f.hour as i64 }, count, 'k'),
            'm' => self.num(f.minute as i64, count, 'm'),
            's' => self.num(f.second as i64, count, 's'),
            'S' => {
                let mut v = f.millis as i64;
                if count == 1 {
                    v /= 100;
                } else if count == 2 {
                    v /= 10;
                }
                let mut s = self.num(v, count.min(3), 'S');
                if count > 3 {
                    s.push_str(&self.num(0, count - 3, 'S'));
                }
                s
            }
            'z' | 'O' | 'v' | 'V' => self.tz.format(ch, count, t),
            'Q' | 'q' => self.num((f.month / 3 + 1) as i64, count, 'Q'),
            _ => String::new(),
        }
    }

    /// Formats a whole pattern at instant `t` (epoch ms) into pieces.
    pub fn format(&self, pattern: &str, t: f64) -> Vec<Piece> {
        let off = super::tz::offset_at(self.tz.id, t);
        let f = fields(self.bcp_cal, t + off.total() as f64, t);
        let items = tokenize(pattern);
        let has_m = items.iter().any(|i| matches!(i, Item::Field('m', _)));
        let has_s = items.iter().any(|i| matches!(i, Item::Field('s', _)));
        let mut out = Vec::new();
        for it in items {
            match it {
                Item::Lit(s) => out.push(Piece { typ: None, ch: '\0', text: s }),
                Item::Field(c, n) => match part_type(c) {
                    Some(t2) => out.push(Piece { typ: Some(t2), ch: c, text: self.field(c, n, &f, t, has_m, has_s) }),
                    None if c == 'l' => {}
                    None => out.push(Piece { typ: None, ch: '\0', text: String::new() }),
                },
            }
        }
        out
    }
}

