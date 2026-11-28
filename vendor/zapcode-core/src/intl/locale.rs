//! Locale canonicalisation, negotiation (ECMA-402 ResolveLocale with V8's available-locale sets),
//! `Intl.Locale`, `Intl.getCanonicalLocales` and `Intl.supportedValuesOf`.

use super::*;
use icu::locale::{Locale as IcuLocale, LocaleCanonicalizer, LocaleExpander};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// The default locale (never read from the host).
pub fn default_locale() -> String {
    "en-US".into()
}

/// An Intl service, selecting the set of locales V8 reports as available for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Service {
    NumberFormat,
    DateTimeFormat,
    Collator,
    PluralRules,
    RelativeTimeFormat,
    ListFormat,
    DisplayNames,
    Segmenter,
}

fn available(s: Service) -> &'static HashSet<&'static str> {
    static SETS: OnceLock<HashMap<&'static str, HashSet<&'static str>>> = OnceLock::new();
    let sets = SETS.get_or_init(|| {
        include_str!("data/avail.txt")
            .lines()
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k, v.split(' ').collect()))
            .collect()
    });
    &sets[format!("{s:?}").as_str()]
}

fn is_alpha(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphabetic())
}
fn is_alnum(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Which error V8 raises for a malformed tag: "Invalid language tag: x" (ICU rejected a tag
/// that passed V8's own pre-check) or "Incorrect locale information provided".
fn tag_error(tag: &str, for_locale_ctor: bool) -> IntlError {
    let incorrect = IntlError::range("Incorrect locale information provided");
    if for_locale_ctor || !tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return incorrect;
    }
    let lower = tag.to_ascii_lowercase();
    let sub: Vec<&str> = lower.split('-').collect();
    // language
    let l = sub[0];
    if !(is_alpha(l) && (2..=3).contains(&l.len()) || is_alpha(l) && (5..=8).contains(&l.len())) {
        return incorrect;
    }
    let mut i = 1;
    if i < sub.len() && sub[i].len() == 4 && is_alpha(sub[i]) {
        i += 1;
    }
    if i < sub.len() && (sub[i].len() == 2 && is_alpha(sub[i]) || sub[i].len() == 3 && sub[i].bytes().all(|b| b.is_ascii_digit())) {
        i += 1;
    }
    let mut variants = HashSet::new();
    let mut dup = false;
    while i < sub.len() && is_variant(sub[i]) {
        dup |= !variants.insert(sub[i]);
        i += 1;
    }
    if i == sub.len() {
        return if dup { IntlError::range(format!("Invalid language tag: {lower}")) } else { incorrect };
    }
    // the rest must be extensions / private use, or an empty trailing subtag
    if sub[i].is_empty() && i == sub.len() - 1 || sub[i].len() == 1 || dup {
        return IntlError::range(format!("Invalid language tag: {lower}"));
    }
    incorrect
}

fn is_variant(s: &str) -> bool {
    is_alnum(s) && ((5..=8).contains(&s.len()) || s.len() == 4 && s.as_bytes()[0].is_ascii_digit())
}

fn canonicalizer() -> &'static LocaleCanonicalizer {
    static C: OnceLock<LocaleCanonicalizer> = OnceLock::new();
    C.get_or_init(LocaleCanonicalizer::new_extended)
}
fn expander() -> &'static LocaleExpander {
    static E: OnceLock<LocaleExpander> = OnceLock::new();
    E.get_or_init(LocaleExpander::new_extended)
}

/// Unicode extension value aliases (CLDR bcp47 data) V8 applies when canonicalising.
fn canon_ext_value(key: &str, v: &str) -> String {
    let v = v.to_ascii_lowercase();
    let r = match (key, v.as_str()) {
        ("ca", "islamicc") => "islamic-civil",
        ("ca", "ethiopic-amete-alem") => "ethioaa",
        ("ks", "primary") => "level1",
        ("ks", "tertiary") => "level3",
        ("ms", "imperial") => "uksystem",
        ("kb" | "kc" | "kh" | "kk" | "kn", "yes" | "true") => "",
        ("tz", t) => tz_alias(t),
        (_, "true") => "",
        _ => return v,
    };
    r.into()
}

fn tz_alias(t: &str) -> &str {
    match t {
        "aqams" => "aqmcm",
        "cnckg" | "cnhrb" | "cnkhg" => "cnsha",
        "cnkhg2" => "cnurc",
        "mxstis" => "mxtij",
        "usnavajo" => "usden",
        "est5edt" => "usnyc",
        "cst6cdt" => "uschi",
        "mst7mdt" => "usden",
        "pst8pdt" => "uslax",
        "utcw01" | "utcw02" => t,
        _ => t,
    }
}

/// Parses and canonicalises one language tag (ECMA-402 CanonicalizeUnicodeLocaleId).
pub(crate) fn canonicalize_tag(tag: &str) -> Result<IcuLocale> {
    canonicalize_tag_for(tag, false)
}

fn canonicalize_tag_for(tag: &str, locale_ctor: bool) -> Result<IcuLocale> {
    if tag.is_empty() || tag.contains('_') || !tag.is_ascii() {
        return Err(IntlError::range("Incorrect locale information provided"));
    }
    let mut loc = IcuLocale::try_from_str(tag).map_err(|_| tag_error(tag, locale_ctor))?;
    // ECMA-402: no duplicate variants, language must not be the bare "root"; privateuse-only rejected by parser.
    {
        let vs: Vec<_> = loc.id.variants.iter().collect();
        let set: HashSet<_> = vs.iter().collect();
        if set.len() != vs.len() {
            return Err(if locale_ctor {
                IntlError::range("Incorrect locale information provided")
            } else {
                IntlError::range(format!("Invalid language tag: {}", tag.to_ascii_lowercase()))
            });
        }
        let first = tag.split('-').next().unwrap_or("");
        if first.len() == 4 || first.eq_ignore_ascii_case("root") {
            return Err(IntlError::range("Incorrect locale information provided"));
        }
    }
    let keep_tw = loc.id.language.as_str() == "tw";
    // UTS 35: the "posix" variant becomes -u-va-posix.
    if loc.id.variants.iter().any(|v| v.as_str() == "posix") {
        let vs: Vec<_> = loc.id.variants.iter().filter(|v| v.as_str() != "posix").cloned().collect();
        loc.id.variants = icu::locale::subtags::Variants::from_vec_unchecked(vs);
        loc.extensions.unicode.keywords.set("va".parse().unwrap(), "posix".parse().unwrap());
    }
    canonicalizer().canonicalize(&mut loc);
    if keep_tw {
        // ICU 78 does not alias "tw" to "ak".
        loc.id.language = "tw".parse().unwrap();
    }
    // Unicode extension value aliases.
    let kws: Vec<(String, String)> =
        loc.extensions.unicode.keywords.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    for (k, v) in kws {
        let nv = canon_ext_value(&k, &v);
        if nv != v {
            let key: icu::locale::extensions::unicode::Key = k.parse().unwrap();
            let val: icu::locale::extensions::unicode::Value = nv.parse().unwrap_or_default();
            loc.extensions.unicode.keywords.set(key, val);
        }
    }
    Ok(loc)
}

/// ECMA-402 CanonicalizeLocaleList (duplicates removed, order kept).
pub(crate) fn canonicalize_list(locales: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for t in locales {
        let c = canonicalize_tag(t)?.to_string();
        if !out.contains(&c) {
            out.push(c);
        }
    }
    Ok(out)
}

/// `Intl.getCanonicalLocales(locales)`.
pub fn get_canonical_locales(locales: &[String]) -> Result<Vec<String>> {
    canonicalize_list(locales)
}

/// Removes the Unicode (`-u-`) extension sequence from a canonical tag.
pub(crate) fn strip_u_ext(tag: &str) -> String {
    let parts: Vec<&str> = tag.split('-').collect();
    let mut out: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        if parts[i] == "x" {
            out.extend(&parts[i..]);
            break;
        }
        if parts[i] == "u" && i > 0 {
            i += 1;
            while i < parts.len() && parts[i].len() > 1 {
                i += 1;
            }
            continue;
        }
        out.push(parts[i]);
        i += 1;
    }
    out.join("-")
}

/// ECMA-402 BestAvailableLocale.
pub(crate) fn best_available(s: Service, locale: &str) -> Option<String> {
    let set = available(s);
    let mut cand = locale.to_string();
    loop {
        if set.contains(cand.as_str()) {
            return Some(cand);
        }
        let pos = cand.rfind('-')?;
        let mut p = pos;
        if p >= 2 && cand.as_bytes()[p - 2] == b'-' {
            p -= 2;
        }
        cand.truncate(p);
    }
}

/// The result of locale negotiation: the matched available locale and the Unicode extension
/// keywords of the requested locale it came from (canonical values, "" for `true`).
#[derive(Clone, Debug)]
pub(crate) struct Negotiated {
    /// The available locale (no extensions), e.g. "de-AT"; "en-US" when nothing matched.
    pub data_locale: String,
    /// `-u-` keywords of the matched request, e.g. [("nu","arab")].
    pub keywords: Vec<(String, String)>,
}

impl Negotiated {
    /// The keyword value for a key, if present ("true" for an empty value).
    pub fn kw(&self, k: &str) -> Option<String> {
        self.keywords
            .iter()
            .find(|(kk, _)| kk == k)
            .map(|(_, v)| if v.is_empty() { "true".to_string() } else { v.clone() })
    }
}

/// Lookup locale negotiation over canonicalised `requested` (ECMA-402 LookupMatcher; V8 uses the
/// same result for "best fit").
pub(crate) fn negotiate(s: Service, requested: &[String]) -> Result<Negotiated> {
    let req = canonicalize_list(requested)?;
    for r in &req {
        let base = strip_u_ext(r);
        if let Some(found) = best_available(s, &base) {
            let loc = IcuLocale::try_from_str(r).unwrap();
            let keywords =
                loc.extensions.unicode.keywords.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            return Ok(Negotiated { data_locale: found, keywords });
        }
    }
    // V8 uses the default locale verbatim even where the service has only its parent ("en").
    Ok(Negotiated { data_locale: default_locale(), keywords: vec![] })
}

/// Builds the resolved locale string: data locale plus kept keywords, sorted by key ("true" → bare key).
pub(crate) fn build_locale(data_locale: &str, kept: &[(&str, String)]) -> String {
    let mut kept: Vec<_> = kept.to_vec();
    kept.sort_by(|a, b| a.0.cmp(b.0));
    let mut t = data_locale.to_string();
    if !kept.is_empty() {
        t.push_str("-u");
        for (k, v) in kept {
            t.push('-');
            t.push_str(k);
            if !v.is_empty() && v != "true" {
                t.push('-');
                t.push_str(&v);
            }
        }
    }
    t
}

/// ECMA-402 SupportedLocales (lookup and best fit behave the same in V8 here).
pub(crate) fn supported_locales(s: Service, locales: &[String]) -> Result<Vec<String>> {
    let req = canonicalize_list(locales)?;
    Ok(req.into_iter().filter(|r| best_available(s, &strip_u_ext(r)).is_some()).collect())
}

/// Numbering systems with simple decimal digits (Intl.supportedValuesOf("numberingSystem")).
pub(crate) const NUMBERING_SYSTEMS: &[&str] = &[
    "adlm", "ahom", "arab", "arabext", "bali", "beng", "bhks", "brah", "cakm", "cham", "deva", "diak", "fullwide",
    "gara", "gong", "gonm", "gujr", "gukh", "guru", "hanidec", "hmng", "hmnp", "java", "kali", "kawi", "khmr", "knda",
    "krai", "lana", "lanatham", "laoo", "latn", "lepc", "limb", "mathbold", "mathdbl", "mathmono", "mathsanb",
    "mathsans", "mlym", "modi", "mong", "mroo", "mtei", "mymr", "mymrepka", "mymrpao", "mymrshan", "mymrtlng", "nagm",
    "newa", "nkoo", "olck", "onao", "orya", "osma", "outlined", "rohg", "saur", "segment", "shrd", "sind", "sinh",
    "sora", "sund", "sunu", "takr", "talu", "tamldec", "telu", "thai", "tibt", "tirh", "tnsa", "tols", "vaii", "wara",
    "wcho",
];

/// Calendars V8 supports (Intl.supportedValuesOf("calendar")).
pub(crate) const CALENDARS: &[&str] = &[
    "buddhist", "chinese", "coptic", "dangi", "ethioaa", "ethiopic", "gregory", "hebrew", "indian", "islamic",
    "islamic-civil", "islamic-rgsa", "islamic-tbla", "islamic-umalqura", "iso8601", "japanese", "persian", "roc",
];

/// Collation types (Intl.supportedValuesOf("collation")).
pub(crate) const COLLATIONS: &[&str] =
    &["compat", "dict", "emoji", "eor", "phonebk", "phonetic", "pinyin", "searchjl", "stroke", "trad", "unihan", "zhuyin"];

/// Sanctioned simple units (Intl.supportedValuesOf("unit")).
pub(crate) const UNITS: &[&str] = &[
    "acre", "bit", "byte", "celsius", "centimeter", "day", "degree", "fahrenheit", "fluid-ounce", "foot", "gallon",
    "gigabit", "gigabyte", "gram", "hectare", "hour", "inch", "kilobit", "kilobyte", "kilogram", "kilometer", "liter",
    "megabit", "megabyte", "meter", "microsecond", "mile", "mile-scandinavian", "milliliter", "millimeter",
    "millisecond", "minute", "month", "nanosecond", "ounce", "percent", "petabyte", "pound", "second", "stone",
    "terabit", "terabyte", "week", "yard", "year",
];

/// `Intl.supportedValuesOf(key)`.
pub fn supported_values_of(key: &str) -> Result<Vec<String>> {
    let v: Vec<String> = match key {
        "calendar" => CALENDARS.iter().map(|s| s.to_string()).collect(),
        "collation" => COLLATIONS.iter().map(|s| s.to_string()).collect(),
        "currency" => number::supported_currencies(),
        "numberingSystem" => NUMBERING_SYSTEMS.iter().map(|s| s.to_string()).collect(),
        "timeZone" => datetime::supported_time_zones(),
        "unit" => UNITS.iter().map(|s| s.to_string()).collect(),
        _ => return Err(IntlError::range(format!("Invalid key : {key}"))),
    };
    Ok(v)
}

/// UTS 35 `type` sequence: (3*8alphanum) *("-" (3*8alphanum)).
pub(crate) fn is_type_sequence(s: &str) -> bool {
    !s.is_empty() && s.split('-').all(|p| (3..=8).contains(&p.len()) && is_alnum(p))
}

// ---------------------------------------------------------------------------------------------
// Intl.Locale

fn kind_key(k: &str) -> &'static str {
    match k {
        "C" => "C",
        "H" => "H",
        "W" => "W",
        _ => "R",
    }
}

/// data/locinfo.txt: ("R", region) → [calendars, firstDay, weekend, minimalDays, hourCycles, zones];
/// ("H"|"W"|"C", locale) → per-locale exceptions.
fn locinfo() -> &'static HashMap<(&'static str, String), Vec<&'static str>> {
    static T: OnceLock<HashMap<(&'static str, String), Vec<&'static str>>> = OnceLock::new();
    T.get_or_init(|| {
        include_str!("data/locinfo.txt")
            .lines()
            .filter_map(|l| {
                let mut it = l.split(' ');
                let k = kind_key(it.next()?);
                let key = it.next()?.to_string();
                Some(((k, key), it.collect()))
            })
            .collect()
    })
}

/// `Intl.Locale`: a canonicalised tag with getters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Locale {
    tag: String,
}

impl Locale {
    /// `new Intl.Locale(tag, options)`.
    pub fn new(tag: &str, get: Get) -> Result<Locale> {
        if tag.is_empty() {
            return Err(IntlError::range("First argument to Intl.Locale constructor can't be empty or missing"));
        }
        let bad = || IntlError::range("Incorrect locale information provided");
        let mut loc = canonicalize_tag_for(tag, true)?;
        let c = "locale";
        // ApplyOptionsToTag
        if let Some(l) = get_string_opt(get, "language", &[], c)? {
            let ok = is_alpha(&l) && ((2..=3).contains(&l.len()) || (5..=8).contains(&l.len()));
            loc.id.language = if ok { l.parse().map_err(|_| bad())? } else { return Err(bad()) };
        }
        if let Some(sc) = get_string_opt(get, "script", &[], c)? {
            if !(sc.len() == 4 && is_alpha(&sc)) {
                return Err(bad());
            }
            loc.id.script = Some(sc.parse().map_err(|_| bad())?);
        }
        if let Some(r) = get_string_opt(get, "region", &[], c)? {
            let ok = r.len() == 2 && is_alpha(&r) || r.len() == 3 && r.bytes().all(|b| b.is_ascii_digit());
            if !ok {
                return Err(bad());
            }
            loc.id.region = Some(r.parse().map_err(|_| bad())?);
        }
        let mut kw: Vec<(&str, Option<String>)> = Vec::new();
        let cal = get_string_opt(get, "calendar", &[], c)?;
        if let Some(v) = &cal {
            if !is_type_sequence(v) {
                return Err(bad());
            }
        }
        kw.push(("ca", cal));
        let col = get_string_opt(get, "collation", &[], c)?;
        if let Some(v) = &col {
            if !is_type_sequence(v) {
                return Err(bad());
            }
        }
        kw.push(("co", col));
        kw.push(("hc", get_string_opt(get, "hourCycle", &["h11", "h12", "h23", "h24"], c)?));
        kw.push(("kf", get_string_opt(get, "caseFirst", &["upper", "lower", "false"], c)?));
        let num = get_bool_opt(get, "numeric").map(|b| b.to_string());
        kw.push(("kn", num));
        let nu = get_string_opt(get, "numberingSystem", &[], c)?;
        if let Some(v) = &nu {
            if !is_type_sequence(v) {
                return Err(bad());
            }
        }
        kw.push(("nu", nu));
        for (k, v) in kw {
            if let Some(v) = v {
                let v = canon_ext_value(k, &v);
                let key: icu::locale::extensions::unicode::Key = k.parse().unwrap();
                let val: icu::locale::extensions::unicode::Value = v.parse().map_err(|_| bad())?;
                loc.extensions.unicode.keywords.set(key, val);
            }
        }
        canonicalizer().canonicalize(&mut loc);
        Ok(Locale { tag: loc.to_string() })
    }

    fn icu(&self) -> IcuLocale {
        IcuLocale::try_from_str(&self.tag).unwrap()
    }

    fn kw(&self, k: &str) -> Option<String> {
        let l = self.icu();
        let key: icu::locale::extensions::unicode::Key = k.parse().ok()?;
        l.extensions.unicode.keywords.get(&key).map(|v| v.to_string())
    }

    /// `toString()`.
    pub fn to_string(&self) -> String {
        self.tag.clone()
    }
    /// `baseName`.
    pub fn base_name(&self) -> String {
        self.icu().id.to_string()
    }
    /// `language` (V8 returns undefined for "und").
    pub fn language(&self) -> Option<String> {
        let l = self.icu().id.language;
        (l.as_str() != "und").then(|| l.to_string())
    }
    /// `script` (None = undefined).
    pub fn script(&self) -> Option<String> {
        self.icu().id.script.map(|s| s.to_string())
    }
    /// `region` (None = undefined).
    pub fn region(&self) -> Option<String> {
        self.icu().id.region.map(|s| s.to_string())
    }
    /// `calendar`.
    pub fn calendar(&self) -> Option<String> {
        self.kw("ca")
    }
    /// `collation`.
    pub fn collation(&self) -> Option<String> {
        self.kw("co")
    }
    /// `hourCycle`.
    pub fn hour_cycle(&self) -> Option<String> {
        self.kw("hc")
    }
    /// `caseFirst` ("" when the keyword has no value).
    pub fn case_first(&self) -> Option<String> {
        self.kw("kf")
    }
    /// `numeric`.
    pub fn numeric(&self) -> bool {
        matches!(self.kw("kn").as_deref(), Some("") | Some("true"))
    }
    /// `numberingSystem`.
    pub fn numbering_system(&self) -> Option<String> {
        self.kw("nu")
    }
    /// `maximize()`.
    pub fn maximize(&self) -> Locale {
        let mut l = self.icu();
        expander().maximize(&mut l.id);
        Locale { tag: l.to_string() }
    }
    /// `minimize()`.
    pub fn minimize(&self) -> Locale {
        let mut l = self.icu();
        expander().minimize(&mut l.id);
        Locale { tag: l.to_string() }
    }
    fn max_region(&self) -> String {
        let mut l = self.icu();
        expander().maximize(&mut l.id);
        l.id.region.map(|r| r.to_string()).unwrap_or_else(|| "001".into())
    }

    fn info(&self, kind: &str) -> Option<Vec<&'static str>> {
        let base = self.base_name();
        if let Some(v) = locinfo().get(&(kind_key(kind), base.clone())) {
            return Some(v.clone());
        }
        locinfo().get(&("R", self.max_region())).cloned()
    }

    /// `calendars` (Intl.Locale.prototype.calendars).
    pub fn calendars(&self) -> Vec<String> {
        if let Some(c) = self.calendar() {
            return vec![c];
        }
        // C exceptions and R rows both start with the calendar list.
        let v = self.info("C").unwrap_or_default();
        v.first().copied().unwrap_or("gregory").split(',').map(String::from).collect()
    }

    /// `collations`.
    pub fn collations(&self) -> Vec<String> {
        if let Some(c) = self.collation() {
            return vec![c];
        }
        collator::collation_types(&self.base_name())
    }

    /// `hourCycles`.
    pub fn hour_cycles(&self) -> Vec<String> {
        if let Some(h) = self.hour_cycle() {
            return vec![h];
        }
        let base = self.base_name();
        let v = match locinfo().get(&("H", base)) {
            Some(v) => v[0],
            // No likely region at all: CLDR timeData "001" (h23).
            None if {
                let mut l = self.icu();
                expander().maximize(&mut l.id);
                l.id.region.is_none()
            } =>
            {
                "h23"
            }
            None => locinfo().get(&("R", self.max_region())).map(|v| v[4]).unwrap_or("h12"),
        };
        v.split(',').map(String::from).collect()
    }

    /// `numberingSystems`.
    pub fn numbering_systems(&self) -> Vec<String> {
        if let Some(n) = self.numbering_system() {
            return vec![n];
        }
        let dl = best_available(Service::NumberFormat, &self.base_name()).unwrap_or_else(|| "en".into());
        vec![default_nu(&dl).to_string()]
    }

    /// `timeZones` (None = undefined when the locale has no region).
    pub fn time_zones(&self) -> Option<Vec<String>> {
        let r = self.region()?;
        let v = locinfo().get(&("R", r))?;
        Some(if v[5] == "-" { vec![] } else { v[5].split(',').map(String::from).collect() })
    }

    /// `weekInfo`: (firstDay, weekend, minimalDays), days 1 = Monday ... 7 = Sunday.
    pub fn week_info(&self) -> (u8, Vec<u8>, u8) {
        let (fd, we, md) = match locinfo().get(&("W", self.base_name())) {
            Some(v) => (v[0], v[1], v[2]),
            None => match locinfo().get(&("R", self.max_region())) {
                Some(v) => (v[1], v[2], v[3]),
                None => ("7", "6,7", "1"),
            },
        };
        (fd.parse().unwrap_or(7), we.split(',').filter_map(|x| x.parse().ok()).collect(), md.parse().unwrap_or(1))
    }

    /// `textInfo.direction`: "rtl" or "ltr".
    pub fn text_direction(&self) -> String {
        let mut l = self.icu();
        expander().maximize(&mut l.id);
        let rtl = ["Arab", "Hebr", "Thaa", "Syrc", "Nkoo", "Adlm", "Rohg", "Mand", "Samr", "Mend", "Yezi"];
        match l.id.script {
            Some(s) if rtl.contains(&s.as_str()) => "rtl".into(),
            _ => "ltr".into(),
        }
    }
}
