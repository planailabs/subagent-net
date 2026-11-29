//! `Intl.DateTimeFormat` (and the `Date.prototype.toLocale*String` family), following V8 12.4's
//! JSDateTimeFormat on ports of ICU4C 78's DateTimePatternGenerator, SimpleDateFormat and
//! DateIntervalFormat over CLDR 48.2 data; time zone offsets from jiff's bundled tzdb 2026a.

use super::locale::{build_locale, negotiate, supported_locales, Service, CALENDARS};
use super::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

mod chinese;
mod data;
mod dtpg;
pub(crate) mod fmt;
mod interval;
mod tz;

use data::Loc;
use dtpg::{Dtpg, DtpgSpec};

/// ToDateTimeOptions `required`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DtRequired {
    /// "date"
    Date,
    /// "time"
    Time,
    /// "any"
    Any,
}

/// ToDateTimeOptions `defaults`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DtDefaults {
    /// "date"
    Date,
    /// "time"
    Time,
    /// "all"
    All,
}

/// A resolved `Intl.DateTimeFormat`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DateTimeFormat {
    locale: String,
    data_locale: String,
    calendar: String,
    numbering_system: String,
    /// ICU zone ID ("Etc/UTC", "America/New_York", "GMT+05:30")
    time_zone: String,
    hour_cycle: Option<String>,
    /// -u-hc- of the ICU locale (affects the pattern generator)
    hc_ext: Option<String>,
    date_style: Option<String>,
    time_style: Option<String>,
    pattern: String,
    numbers: String,
}

const STYLES: [&str; 4] = ["full", "long", "medium", "short"];

/// Language and region (likely subtags when absent) of an available locale.
fn lang_region(locale: &str) -> (String, String) {
    use std::sync::OnceLock;
    static EXP: OnceLock<icu::locale::LocaleExpander> = OnceLock::new();
    let mut id: icu::locale::LanguageIdentifier = locale.parse().unwrap_or(icu::locale::LanguageIdentifier::UNKNOWN);
    let lang = id.language.to_string();
    if id.region.is_none() || lang == "und" {
        EXP.get_or_init(icu::locale::LocaleExpander::new_extended).maximize(&mut id);
    }
    let region = id.region.map(|r| r.to_string()).unwrap_or_else(|| "001".into());
    let lang = if lang == "und" { id.language.to_string() } else { lang };
    (lang, region)
}

fn default_calendar(region: &str) -> String {
    let pref = &data::sup().cal_pref;
    let c = pref.get(region).or_else(|| pref.get("001")).and_then(|v| v.first()).copied().unwrap_or("gregorian");
    match c {
        "gregorian" => "gregory".into(),
        "ethiopic-amete-alem" => "ethioaa".into(),
        other => other.into(),
    }
}

fn canon_calendar(c: &str) -> Option<&'static str> {
    let c = match c {
        "islamicc" => "islamic-civil",
        "ethiopic-amete-alem" => "ethioaa",
        "gregorian" => "gregory",
        other => other,
    };
    CALENDARS.iter().find(|x| **x == c).copied()
}

thread_local! {
    static GENS: RefCell<HashMap<String, Rc<Dtpg>>> = RefCell::new(HashMap::new());
    static INFOS: RefCell<HashMap<String, Rc<interval::Info>>> = RefCell::new(HashMap::new());
}

/// The (cached) pattern generator for an available locale, calendar and -u-hc-.
fn generator(data_locale: &str, cal: &str, hc: Option<&str>) -> Rc<Dtpg> {
    generator_ex(data_locale, cal, hc, false)
}

fn generator_ex(data_locale: &str, cal: &str, hc: Option<&str>, no_std: bool) -> Rc<Dtpg> {
    let key = format!("{data_locale}|{cal}|{hc:?}|{no_std}");
    GENS.with(|g| {
        g.borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                let (lang, region) = lang_region(data_locale);
                let spec = DtpgSpec { loc: Loc::for_locale(data_locale), cal: fmt::cldr_cal(cal), lang: &lang, region: &region, hc, no_std };
                Rc::new(Dtpg::new(&spec))
            })
            .clone()
    })
}

fn interval_info(data_locale: &str, cal: &str) -> Rc<interval::Info> {
    let key = format!("{data_locale}|{cal}");
    INFOS.with(|g| {
        g.borrow_mut()
            .entry(key)
            .or_insert_with(|| Rc::new(interval::Info::new(Loc::for_locale(data_locale), fmt::cldr_cal(cal))))
            .clone()
    })
}

fn hc_char(hc: &str) -> char {
    match hc {
        "h11" => 'K',
        "h12" => 'h',
        "h23" => 'H',
        _ => 'k',
    }
}

fn hc_of_char(c: char) -> &'static str {
    match c {
        'K' => "h11",
        'h' => "h12",
        'H' => "h23",
        _ => "h24",
    }
}

/// V8's ReplaceHourCycleInPattern.
fn replace_hour_cycle(p: &str, hc: Option<&str>) -> String {
    let Some(hc) = hc else { return p.to_string() };
    let r = hc_char(hc);
    let mut out = String::new();
    let mut replace = true;
    let mut last = '\0';
    for c in p.chars() {
        match c {
            '\'' => {
                replace = !replace;
                out.push(c);
            }
            'H' | 'h' | 'K' | 'k' => {
                if replace && last == 'd' {
                    out.push(' ');
                }
                out.push(if replace { r } else { c });
            }
            _ => out.push(c),
        }
        last = c;
    }
    out
}

fn hour_cycle_from_pattern(p: &str) -> Option<&'static str> {
    let mut inq = false;
    for c in p.chars() {
        match c {
            '\'' => inq = !inq,
            'K' | 'h' | 'H' | 'k' if !inq => return Some(hc_of_char(c)),
            _ => {}
        }
    }
    None
}

/// V8's ReplaceSkeleton.
fn replace_skeleton(s: &str, hc: &str) -> String {
    let to = hc_char(hc);
    s.chars()
        .filter(|c| !matches!(c, 'a' | 'b' | 'B'))
        .map(|c| if matches!(c, 'h' | 'H' | 'K' | 'k') { to } else { c })
        .collect()
}

/// Formatted text with field spans (byte ranges and the pattern char of the field).
#[derive(Default)]
struct Out {
    text: String,
    fields: Vec<(usize, usize, char)>,
}

impl DateTimeFormat {
    /// `new Intl.DateTimeFormat(locales, options)` (required "any", defaults "date").
    pub fn new_intl(locales: &[String], get: Get) -> Result<Self> {
        Self::new(locales, get, DtRequired::Any, DtDefaults::Date, "Intl.DateTimeFormat")
    }

    /// CreateDateTimeFormat with ToDateTimeOptions' `required`/`defaults`; `caller` names the
    /// API in error messages ("Intl.DateTimeFormat", "Date.prototype.toLocaleString", ...).
    pub fn new(locales: &[String], get: Get, required: DtRequired, defaults: DtDefaults, caller: &str) -> Result<Self> {
        let neg = negotiate(Service::DateTimeFormat, locales)?;
        let _ = get_string_opt(get, "localeMatcher", &["lookup", "best fit"], caller)?;
        let cal_opt = get_string_opt(get, "calendar", &[], caller)?;
        if let Some(c) = &cal_opt {
            if !super::locale::is_type_sequence(c) {
                return Err(IntlError::range(format!("Invalid calendar : {c}")));
            }
        }
        let nu_opt = get_string_opt(get, "numberingSystem", &[], caller)?;
        if let Some(n) = &nu_opt {
            if !super::locale::is_type_sequence(n) {
                return Err(IntlError::range(format!("Invalid numberingSystem : {n}")));
            }
        }
        let hour12 = get_bool_opt(get, "hour12");
        let mut hour_cycle = get_string_opt(get, "hourCycle", &["h11", "h12", "h23", "h24"], caller)?;
        let hour_cycle_given = hour_cycle.is_some();
        if hour12.is_some() {
            hour_cycle = None;
        }
        // r.extensions: supported -u- keywords of the request
        let mut ext_ca = neg.kw("ca").and_then(|c| canon_calendar(&c)).map(|s| s.to_string());
        let mut ext_nu = neg.kw("nu").filter(|n| nu_digits(n).is_some());
        let ext_hc = neg.kw("hc").filter(|h| matches!(h.as_str(), "h11" | "h12" | "h23" | "h24"));
        let mut res_ca = ext_ca.clone();
        let mut res_nu = ext_nu.clone();
        if let Some(c) = &cal_opt {
            if ext_ca.as_deref() != Some(c.as_str()) && ext_ca.is_some() {
                ext_ca = None;
                res_ca = None;
            }
        }
        if let Some(n) = &nu_opt {
            if ext_nu.as_deref() != Some(n.as_str()) && ext_nu.is_some() {
                ext_nu = None;
                res_nu = None;
            }
        }
        // icu_locale keywords
        let mut icu_ca = ext_ca.clone();
        let mut icu_nu = ext_nu.clone();
        if let Some(c) = cal_opt.as_deref().and_then(canon_calendar) {
            icu_ca = Some(c.to_string());
        }
        if let Some(n) = nu_opt.as_deref().filter(|n| nu_digits(n).is_some()) {
            icu_nu = Some(n.to_string());
        }
        let data_locale = neg.data_locale.clone();
        let (lang, region) = lang_region(&data_locale);
        let calendar = icu_ca.clone().unwrap_or_else(|| default_calendar(&region));
        let numbering_system = icu_nu.clone().unwrap_or_else(|| default_nu(&data_locale).to_string());
        let gen = generator(&data_locale, &calendar, ext_hc.as_deref());
        let hc_default = hc_of_char(gen.default_hour_char);
        let mut hc: Option<String> = if hour_cycle.is_none() { ext_hc.clone() } else { hour_cycle.clone() };
        if let Some(h12) = hour12 {
            hc = Some(if h12 {
                if hc_default == "h11" || hc_default == "h12" {
                    hc_default.to_string()
                } else if region_of(&data_locale).as_deref() == Some("JP") {
                    "h11".into()
                } else {
                    "h12".into()
                }
            } else if hc_default == "h23" || hc_default == "h24" {
                hc_default.to_string()
            } else {
                "h23".into()
            });
        } else if hc.is_none() {
            hc = Some(hc_default.to_string());
        }
        let hc = hc.unwrap();
        // time zone
        let tz_val = get("timeZone");
        let time_zone = match &tz_val {
            OptVal::Undefined => "Etc/UTC".to_string(),
            v => {
                let s = opt_to_string(v);
                match tz::resolve_time_zone(&s) {
                    Some(z) if z == "UTC" => "Etc/UTC".into(),
                    Some(z) => z,
                    None => return Err(IntlError::range(format!("Invalid time zone specified: {s}"))),
                }
            }
        };
        // components
        let (h2, h1) = match hc.as_str() {
            "h11" => ("KK", "K"),
            "h12" => ("hh", "h"),
            "h23" => ("HH", "H"),
            _ => ("kk", "k"),
        };
        let mut skeleton = String::new();
        let mut explicit = 0u32;
        let mut has_hour = false;
        let nls: &[&str] = &["narrow", "long", "short"];
        let tdn: &[&str] = &["2-digit", "numeric"];
        let all5: &[&str] = &["narrow", "long", "short", "2-digit", "numeric"];
        let items: [(&str, &[&str], u32); 9] = [
            ("weekday", nls, 1),
            ("era", nls, 2),
            ("year", tdn, 4),
            ("month", all5, 8),
            ("day", tdn, 16),
            ("dayPeriod", nls, 32),
            ("hour", tdn, 64),
            ("minute", tdn, 128),
            ("second", tdn, 256),
        ];
        for (prop, allowed, bit) in items {
            if let Some(v) = get_string_opt(get, prop, allowed, caller)? {
                let sk = match (prop, v.as_str()) {
                    ("weekday", "narrow") => "EEEEE",
                    ("weekday", "long") => "EEEE",
                    ("weekday", _) => "EEE",
                    ("era", "narrow") => "GGGGG",
                    ("era", "long") => "GGGG",
                    ("era", _) => "GGG",
                    ("year", "2-digit") => "yy",
                    ("year", _) => "y",
                    ("month", "narrow") => "MMMMM",
                    ("month", "long") => "MMMM",
                    ("month", "short") => "MMM",
                    ("month", "2-digit") => "MM",
                    ("month", _) => "M",
                    ("day", "2-digit") => "dd",
                    ("day", _) => "d",
                    ("dayPeriod", "narrow") => "BBBBB",
                    ("dayPeriod", "long") => "BBBB",
                    ("dayPeriod", _) => "B",
                    ("hour", "2-digit") => h2,
                    ("hour", _) => h1,
                    ("minute", "2-digit") => "mm",
                    ("minute", _) => "m",
                    ("second", "2-digit") => "ss",
                    _ => "s",
                };
                if prop == "hour" {
                    has_hour = true;
                }
                skeleton.push_str(sk);
                explicit |= bit;
            }
        }
        let fsd = get_number_opt(get, "fractionalSecondDigits", 1.0, 3.0)?.unwrap_or(0.0) as usize;
        if fsd > 0 {
            explicit |= 512;
        }
        for _ in 0..fsd {
            skeleton.push('S');
        }
        let tzn = ["long", "short", "longOffset", "shortOffset", "longGeneric", "shortGeneric"];
        if let Some(v) = get_string_opt(get, "timeZoneName", &tzn, caller)? {
            skeleton.push_str(match v.as_str() {
                "long" => "zzzz",
                "short" => "z",
                "longOffset" => "OOOO",
                "shortOffset" => "O",
                "longGeneric" => "vvvv",
                _ => "v",
            });
            explicit |= 1024;
        }
        let _ = get_string_opt(get, "formatMatcher", &["basic", "best fit"], caller)?;
        let date_style = get_string_opt(get, "dateStyle", &STYLES, caller)?;
        let time_style = get_string_opt(get, "timeStyle", &STYLES, caller)?;
        let loc = Loc::for_locale(&data_locale);
        let ccal = fmt::cldr_cal(&calendar);
        let mut numbers = String::new();
        let mut dtf_hc: Option<String> = None;
        let pattern;
        if date_style.is_some() || time_style.is_some() {
            if explicit != 0 {
                return Err(IntlError::type_err("Invalid option : option"));
            }
            if required == DtRequired::Date && time_style.is_some() {
                return Err(IntlError::type_err("Invalid option : timeStyle"));
            }
            if required == DtRequired::Time && date_style.is_some() {
                return Err(IntlError::type_err("Invalid option : dateStyle"));
            }
            if time_style.is_some() {
                dtf_hc = Some(hc.clone());
            }
            let di = date_style.as_deref().map(|s| STYLES.iter().position(|x| *x == s).unwrap());
            let ti = time_style.as_deref().map(|s| STYLES.iter().position(|x| *x == s).unwrap());
            let df = loc.list(ccal, "DF");
            let dfn = loc.list(ccal, "DFN");
            let use_dtpg = ext_hc.is_some() || valid_locale_differs(&data_locale);
            let gen_nostd = generator_ex(&data_locale, &calendar, ext_hc.as_deref(), true);
            let time_pattern = |i: usize| -> String {
                if use_dtpg {
                    let sk = ["jmmsszzzz", "jmmssz", "jmmss", "jmm"][i];
                    gen_nostd.best_pattern(sk, false)
                } else {
                    loc.list(ccal, "TF").get(i).map(|s| s.to_string()).unwrap_or_default()
                }
            };
            let p = match (di, ti) {
                (Some(d), None) => {
                    numbers = dfn.get(d).map(|s| s.to_string()).unwrap_or_default();
                    df.get(d).map(|s| s.to_string()).unwrap_or_default()
                }
                (None, Some(t)) => time_pattern(t),
                (Some(d), Some(t)) => {
                    numbers = dfn.get(d).map(|s| s.to_string()).unwrap_or_default();
                    let glue = dtpg::date_time_formats(loc, ccal)[d].clone();
                    dtpg::simple_format(&glue, &time_pattern(t), df.get(d).copied().unwrap_or(""))
                }
                _ => unreachable!(),
            };
            if ti.is_some() && hour_cycle_from_pattern(&p) != dtf_hc.as_deref() {
                let sk = replace_skeleton(&dtpg::static_skeleton(&p), dtf_hc.as_deref().unwrap());
                pattern = replace_hour_cycle(&gen.best_pattern(&sk, true), dtf_hc.as_deref());
                numbers.clear();
            } else {
                pattern = p;
            }
        } else {
            let mut need = true;
            if required == DtRequired::Date || required == DtRequired::Any {
                need &= explicit & (1 | 4 | 8 | 16) == 0;
            }
            if required == DtRequired::Time || required == DtRequired::Any {
                need &= explicit & (32 | 64 | 128 | 256 | 512) == 0;
            }
            if need && (defaults == DtDefaults::Date || defaults == DtDefaults::All) {
                skeleton.push_str("yMd");
            }
            if need && (defaults == DtDefaults::Time || defaults == DtDefaults::All) {
                skeleton.push_str(match hc.as_str() {
                    "h12" => "hms",
                    "h11" => "Kms",
                    "h24" => "kms",
                    _ => "Hms",
                });
            }
            dtf_hc = if has_hour { Some(hc.clone()) } else { None };
            pattern = replace_hour_cycle(&gen.best_pattern(&skeleton, true), dtf_hc.as_deref());
        }
        if lang == "ja" && calendar == "japanese" && pattern.contains('年') && numbers.is_empty() {
            numbers = "y=jpanyear".into();
        }
        // resolved locale string
        let mut kept: Vec<(&str, String)> = Vec::new();
        if let Some(c) = &res_ca {
            kept.push(("ca", c.clone()));
        }
        if let Some(n) = &res_nu {
            kept.push(("nu", n.clone()));
        }
        if let Some(h) = &ext_hc {
            let drop = (hour12.is_some() || hour_cycle_given) && dtf_hc.as_deref() != Some(h.as_str());
            if !drop {
                kept.push(("hc", h.clone()));
            }
        }
        let locale = build_locale(&data_locale, &kept);
        Ok(DateTimeFormat {
            locale,
            data_locale,
            calendar,
            numbering_system,
            time_zone,
            hour_cycle: dtf_hc,
            hc_ext: ext_hc,
            date_style,
            time_style,
            pattern,
            numbers,
        })
    }

    /// `Intl.DateTimeFormat.supportedLocalesOf(locales)`.
    pub fn supported_locales_of(locales: &[String]) -> Result<Vec<String>> {
        supported_locales(Service::DateTimeFormat, locales)
    }

    /// The ICU pattern in use (for debugging).
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    fn with_ctx<R>(&self, numbers: &str, f: impl FnOnce(&fmt::Ctx) -> R) -> R {
        let loc = Loc::for_locale(&self.data_locale);
        let (_, region) = lang_region(&self.data_locale);
        let digits = nu_digits(&self.numbering_system).unwrap_or(['0', '1', '2', '3', '4', '5', '6', '7', '8', '9']);
        let dp_locale = self.data_locale.replace('-', "_");
        let ctx = fmt::Ctx {
            loc,
            cal: fmt::cldr_cal(&self.calendar),
            bcp_cal: &self.calendar,
            digits,
            tz: tz::TzCtx { id: &self.time_zone, loc, region: &region, digits },
            dp_locale: &dp_locale,
            numbers,
        };
        f(&ctx)
    }

    fn render(ctx: &fmt::Ctx, pattern: &str, t: f64, out: &mut Out) {
        for p in ctx.format(pattern, t) {
            let start = out.text.len();
            out.text.push_str(&p.text);
            if p.typ.is_some() {
                out.fields.push((start, out.text.len(), p.ch));
            }
        }
    }

    fn time_clip(t: f64) -> Result<f64> {
        if !t.is_finite() || t.abs() > 8.64e15 {
            return Err(IntlError::range("Invalid time value"));
        }
        Ok(t.trunc() + 0.0)
    }

    /// `format(date)` for an epoch-ms time value.
    pub fn format(&self, t: f64) -> Result<String> {
        let t = Self::time_clip(t)?;
        let mut out = Out::default();
        self.with_ctx(&self.numbers, |ctx| Self::render(ctx, &self.pattern, t, &mut out));
        // V8 reverts ICU 72's U+202F before AM/PM in format() (crbug.com/1414292), not in parts
        Ok(out.text.replace('\u{202f}', " "))
    }

    /// `formatToParts(date)`.
    pub fn format_to_parts(&self, t: f64) -> Result<Vec<Part>> {
        let t = Self::time_clip(t)?;
        let mut out = Out::default();
        self.with_ctx(&self.numbers, |ctx| Self::render(ctx, &self.pattern, t, &mut out));
        Ok(to_parts(&out, None))
    }

    fn range_impl(&self, a: f64, b: f64) -> Result<Option<(Out, [(usize, usize); 2])>> {
        let a = Self::time_clip(a)?;
        let b = Self::time_clip(b)?;
        let hc = self.hour_cycle.as_deref().or(self.hc_ext.as_deref());
        let gen = generator(&self.data_locale, &self.calendar, hc);
        let info = interval_info(&self.data_locale, &self.calendar);
        let loc = Loc::for_locale(&self.data_locale);
        let glue = loc.list("gregorian", "DTF").get(2).map(|s| s.to_string()).unwrap_or_default();
        let skeleton = dtpg::static_skeleton(&self.pattern);
        let itv = interval::IntervalFormat::new(&skeleton, &gen, &info, &glue);
        let numbers = if self.numbers == "y=jpanyear" { "y=jpanyear" } else { "" };
        let _ = &numbers;
        self.with_ctx(numbers, |ctx| {
            let fa = fmt::fields(&self.calendar, a + tz::offset_at(&self.time_zone, a).total() as f64, a);
            let fb = fmt::fields(&self.calendar, b + tz::offset_at(&self.time_zone, b).total() as f64, b);
            let Some(field) = interval::largest_diff(&fa, &fb) else { return Ok(None) };
            let same_day = matches!(
                field,
                interval::CalField::AmPm | interval::CalField::Hour | interval::CalField::Minute | interval::CalField::Second | interval::CalField::Millisecond
            );
            let pi = itv.patterns[field as usize].clone();
            let mut out = Out::default();
            let first_index: usize;
            if pi.first.is_empty() && pi.second.is_empty() {
                if interval::field_unit_ignored(&itv.date_format, field) {
                    return Ok(None);
                }
                first_index = fallback(ctx, &itv, &itv.date_format, same_day, a, b, &mut out);
            } else if pi.first.is_empty() {
                first_index = fallback(ctx, &itv, &pi.second, same_day, a, b, &mut out);
            } else {
                let (c1, c2, fi) = if pi.later_first { (b, a, 1) } else { (a, b, 0) };
                Self::render(ctx, &pi.first, c1, &mut out);
                if !pi.second.is_empty() {
                    Self::render(ctx, &pi.second, c2, &mut out);
                }
                first_index = fi;
            }
            // addOverlapSpans
            let (mut s1a, mut s1b, mut s2a, mut s2b) = (usize::MAX, 0, usize::MAX, 0);
            let fs = &out.fields;
            for i in 0..fs.len() {
                for j in i + 1..fs.len() {
                    if fs[i].2 != fs[j].2 {
                        continue;
                    }
                    s1a = s1a.min(fs[i].0);
                    s1b = s1b.max(fs[i].1);
                    s2a = s2a.min(fs[j].0);
                    s2b = s2b.max(fs[j].1);
                    break;
                }
            }
            if s1a == usize::MAX {
                return Ok(None);
            }
            let mut spans = [(0, 0); 2];
            spans[first_index] = (s1a, s1b);
            spans[1 - first_index] = (s2a, s2b);
            Ok(Some((out, spans)))
        })
    }

    /// `formatRange(start, end)`.
    pub fn format_range(&self, a: f64, b: f64) -> Result<String> {
        match self.range_impl(a, b)? {
            Some((out, _)) => Ok(out.text),
            None => self.format(a),
        }
    }

    /// `formatRangeToParts(start, end)` (parts carry `source`).
    pub fn format_range_to_parts(&self, a: f64, b: f64) -> Result<Vec<Part>> {
        match self.range_impl(a, b)? {
            Some((out, spans)) => Ok(to_parts(&out, Some(spans))),
            None => {
                let t = Self::time_clip(a)?;
                let mut out = Out::default();
                self.with_ctx(&self.numbers, |ctx| Self::render(ctx, &self.pattern, t, &mut out));
                Ok(to_parts(&out, Some([(usize::MAX, 0), (usize::MAX, 0)])))
            }
        }
    }

    /// `resolvedOptions()` in V8's property order.
    pub fn resolved_options(&self) -> Vec<(String, OptVal)> {
        let mut r: Vec<(String, OptVal)> = vec![
            ("locale".into(), s(&self.locale)),
            ("calendar".into(), s(&self.calendar)),
            ("numberingSystem".into(), s(&self.numbering_system)),
            ("timeZone".into(), s(tz_display(&self.time_zone))),
        ];
        if let Some(hc) = &self.hour_cycle {
            r.push(("hourCycle".into(), s(hc)));
            r.push(("hour12".into(), OptVal::Bool(hc == "h11" || hc == "h12")));
        }
        if self.date_style.is_none() && self.time_style.is_none() {
            let p = &self.pattern;
            let items: &[(&str, &[(&str, &str)])] = &[
                ("weekday", &[("EEEEE", "narrow"), ("EEEE", "long"), ("EEE", "short"), ("ccccc", "narrow"), ("cccc", "long"), ("ccc", "short")]),
                ("era", &[("GGGGG", "narrow"), ("GGGG", "long"), ("GGG", "short")]),
                ("year", &[("yy", "2-digit"), ("y", "numeric")]),
                (
                    "month",
                    &[
                        ("MMMMM", "narrow"),
                        ("MMMM", "long"),
                        ("MMM", "short"),
                        ("MM", "2-digit"),
                        ("M", "numeric"),
                        ("LLLLL", "narrow"),
                        ("LLLL", "long"),
                        ("LLL", "short"),
                        ("LL", "2-digit"),
                        ("L", "numeric"),
                    ],
                ),
                ("day", &[("dd", "2-digit"), ("d", "numeric")]),
                ("dayPeriod", &[("BBBBB", "narrow"), ("bbbbb", "narrow"), ("BBBB", "long"), ("bbbb", "long"), ("B", "short"), ("b", "short")]),
                ("hour", &[("HH", "2-digit"), ("H", "numeric"), ("hh", "2-digit"), ("h", "numeric"), ("kk", "2-digit"), ("k", "numeric"), ("KK", "2-digit"), ("K", "numeric")]),
                ("minute", &[("mm", "2-digit"), ("m", "numeric")]),
                ("second", &[("ss", "2-digit"), ("s", "numeric")]),
                ("timeZoneName", &[("zzzz", "long"), ("z", "short"), ("OOOO", "longOffset"), ("O", "shortOffset"), ("vvvv", "longGeneric"), ("v", "shortGeneric")]),
            ];
            for (prop, pairs) in items {
                if *prop == "timeZoneName" {
                    let n = p.chars().filter(|c| *c == 'S').count().min(3);
                    if n > 0 {
                        r.push(("fractionalSecondDigits".into(), OptVal::Num(n as f64)));
                    }
                }
                if let Some((_, v)) = pairs.iter().find(|(k, _)| p.contains(k)) {
                    r.push((prop.to_string(), s(*v)));
                }
            }
        }
        if let Some(d) = &self.date_style {
            r.push(("dateStyle".into(), s(d)));
        }
        if let Some(t) = &self.time_style {
            r.push(("timeStyle".into(), s(t)));
        }
        r
    }
}

fn tz_display(id: &str) -> String {
    if id == "Etc/UTC" || id == "Etc/GMT" {
        return "UTC".into();
    }
    tz::display_id(id)
}

/// SimpleDateFormat's check whether ICU's data locale for `locale` lacks its region/language
/// (then time styles are synthesised by the pattern generator).
fn valid_locale_differs(locale: &str) -> bool {
    let set = &data::sup().icu_locales;
    let base = locale.replace('-', "_");
    let mut cand = base.clone();
    let valid = loop {
        if set.contains(cand.as_str()) {
            break cand;
        }
        match cand.rfind('_') {
            Some(p) => cand.truncate(p),
            None => break "root".to_string(),
        }
    };
    if valid == base {
        return false;
    }
    let parse = |s: &str| -> (String, String) {
        let id: Option<icu::locale::LanguageIdentifier> = s.replace('_', "-").parse().ok();
        match id {
            Some(id) => (id.language.to_string(), id.region.map(|r| r.to_string()).unwrap_or_default()),
            None => (String::new(), String::new()),
        }
    };
    let (bl, br) = parse(&base);
    let (vl, vr) = parse(&valid);
    (!br.is_empty() && br != vr) || bl != vl
}

fn region_of(locale: &str) -> Option<String> {
    let id: icu::locale::LanguageIdentifier = locale.parse().ok()?;
    id.region.map(|r| r.to_string())
}

/// fallbackFormat: either "{date}, {time range}" (same day with date+time) or "{0} – {1}".
fn fallback(ctx: &fmt::Ctx, itv: &interval::IntervalFormat, pattern: &str, same_day: bool, a: f64, b: f64, out: &mut Out) -> usize {
    let range = |p: &str, out: &mut Out| -> usize {
        let fb = &itv.fallback;
        let i0 = fb.find("{0}").unwrap_or(0);
        let i1 = fb.find("{1}").unwrap_or(fb.len());
        let (first, second, fi) = if i0 < i1 { (a, b, 0) } else { (b, a, 1) };
        let (lo, hi) = (i0.min(i1), i0.max(i1));
        out.text.push_str(&fb[..lo]);
        DateTimeFormat::render(ctx, p, first, out);
        out.text.push_str(&fb[lo + 3..hi]);
        DateTimeFormat::render(ctx, p, second, out);
        out.text.push_str(&fb[hi + 3..]);
        fi
    };
    match (&itv.date_pattern, &itv.time_pattern, &itv.date_time_format) {
        (Some(dp), Some(tp), Some(glue)) if same_day => {
            let i0 = glue.find("{0}").unwrap_or(0);
            let i1 = glue.find("{1}").unwrap_or(glue.len());
            let fi;
            if i0 < i1 {
                out.text.push_str(&glue[..i0]);
                fi = range(tp, out);
                out.text.push_str(&glue[i0 + 3..i1]);
                DateTimeFormat::render(ctx, dp, a, out);
                out.text.push_str(&glue[i1 + 3..]);
            } else {
                out.text.push_str(&glue[..i1]);
                DateTimeFormat::render(ctx, dp, a, out);
                out.text.push_str(&glue[i1 + 3..i0]);
                fi = range(tp, out);
                out.text.push_str(&glue[i0 + 3..]);
            }
            fi
        }
        _ => range(pattern, out),
    }
}

/// V8's FieldPositionIteratorToArray / FormattedDateIntervalToJSArray.
fn to_parts(out: &Out, spans: Option<[(usize, usize); 2]>) -> Vec<Part> {
    let mut parts = Vec::new();
    let source = |a: usize, b: usize| -> &'static str {
        match spans {
            Some(sp) => {
                if a >= sp[0].0 && b <= sp[0].1 {
                    "startRange"
                } else if a >= sp[1].0 && b <= sp[1].1 {
                    "endRange"
                } else {
                    "shared"
                }
            }
            None => "",
        }
    };
    let mut push = |typ: &str, a: usize, b: usize| {
        let v = &out.text[a..b];
        if spans.is_some() {
            parts.push(Part::with(typ, v, "source", source(a, b)));
        } else {
            parts.push(Part::new(typ, v));
        }
    };
    let mut prev = 0;
    for &(a, b, c) in &out.fields {
        if a > prev {
            push("literal", prev, a);
        }
        push(fmt::part_type(c).unwrap_or("literal"), a, b);
        prev = b;
    }
    if out.text.len() > prev {
        push("literal", prev, out.text.len());
    }
    parts
}

/// `Intl.supportedValuesOf("timeZone")`.
pub(crate) fn supported_time_zones() -> Vec<String> {
    tz::supported()
}
