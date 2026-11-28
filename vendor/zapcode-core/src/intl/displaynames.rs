//! `Intl.DisplayNames`: language/region/script names from ICU4X data composed as ICU4C's
//! LocaleDisplayNames does; currency names from ICU4X; calendar and date-field names and the
//! locale display pattern from CLDR 48.2 (data/dn.txt).

use super::locale::{negotiate, supported_locales, Service};
use super::*;
use icu::locale::{LanguageIdentifier, Locale as IcuLocale, LocaleCanonicalizer};
use icu_experimental::dimension::provider::currency::displayname::CurrencyDisplaynameV1;
use icu_experimental::displaynames::provider::{
    LanguageDisplayNamesV1, LocaleDisplayNamesV1, RegionDisplayNamesV1, ScriptDisplayNamesV1, VariantDisplayNamesV1,
};
use icu_experimental::provider::Baked;
use icu_provider::prelude::*;
use std::collections::HashMap;

/// `Intl.DisplayNames` with its resolved options.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayNames {
    locale: String,
    style: String,
    typ: String,
    fallback: String,
    language_display: Option<String>,
}

fn dn_table() -> &'static HashMap<&'static str, HashMap<&'static str, &'static str>> {
    static T: std::sync::OnceLock<HashMap<&'static str, HashMap<&'static str, &'static str>>> =
        std::sync::OnceLock::new();
    T.get_or_init(|| {
        include_str!("data/dn.txt")
            .lines()
            .filter_map(|l| {
                let mut it = l.split('|');
                let loc = it.next()?;
                Some((loc, it.filter_map(|kv| kv.split_once('=')).collect()))
            })
            .collect()
    })
}

/// CLDR parent locales that are not plain truncations (subset relevant to the data).
fn parent_locale(l: &str) -> Option<String> {
    static P: std::sync::OnceLock<HashMap<&'static str, &'static str>> = std::sync::OnceLock::new();
    let p = P.get_or_init(|| include_str!("data/parents.txt").lines().filter_map(|l| l.split_once(' ')).collect());
    if let Some(x) = p.get(l) {
        return Some(x.to_string());
    }
    if l == "root" {
        return None;
    }
    Some(match l.rfind('-') {
        Some(i) => l[..i].to_string(),
        None => "root".to_string(),
    })
}

/// The CLDR locale an ICU alias locale resolves to (zh-TW → zh-Hant-TW, sr-ME → sr-Latn-ME).
fn cldr_locale(locale: &str) -> String {
    let Ok(mut id) = locale.parse::<LanguageIdentifier>() else { return locale.into() };
    if id.script.is_some() || id.region.is_none() {
        return locale.into();
    }
    let e = icu::locale::LocaleExpander::new_extended();
    let mut full = id.clone();
    e.maximize(&mut full);
    let mut lang_only = LanguageIdentifier::from((id.language, None, None));
    e.maximize(&mut lang_only);
    if full.script != lang_only.script {
        id.script = full.script;
        return id.to_string();
    }
    locale.into()
}

/// Looks up a CLDR value (data/dn.txt) for a locale, walking the parent chain.
pub(crate) fn dn_lookup(locale: &str, key: &str) -> Option<&'static str> {
    let t = dn_table();
    let mut l = Some(cldr_locale(locale));
    while let Some(cur) = l {
        if let Some(v) = t.get(cur.as_str()).and_then(|m| m.get(key)) {
            return Some(v);
        }
        l = parent_locale(&cur);
    }
    None
}

fn load<M: DataMarker>(locale: &str, attrs: Option<&str>) -> Option<DataPayload<M>>
where
    Baked: DataProvider<M>,
{
    let loc = IcuLocale::try_from_str(locale).ok()?;
    let dl = DataLocale::from(&loc);
    let attr;
    let id = match attrs {
        Some(a) => {
            attr = DataMarkerAttributes::try_from_str(a).ok()?;
            DataIdentifierBorrowed::for_marker_attributes_and_locale(attr, &dl)
        }
        None => DataIdentifierBorrowed::for_locale(&dl),
    };
    Baked.load(DataRequest { id, ..Default::default() }).ok().map(|r| r.payload)
}

fn invalid() -> IntlError {
    IntlError::range("invalid_argument")
}

impl DisplayNames {
    /// `new Intl.DisplayNames(locales, options)`.
    pub fn new(locales: &[String], get: Get) -> Result<DisplayNames> {
        let c = "Intl.DisplayNames";
        let req = locale::canonicalize_list(locales)?;
        get_string_opt(get, "localeMatcher", &["lookup", "best fit"], c)?;
        let style = get_string_opt(get, "style", &["narrow", "short", "long"], c)?.unwrap_or_else(|| "long".into());
        let typ = get_string_opt(get, "type", &["language", "region", "script", "currency", "calendar", "dateTimeField"], c)?;
        let fallback = get_string_opt(get, "fallback", &["code", "none"], c)?.unwrap_or_else(|| "code".into());
        let ld = get_string_opt(get, "languageDisplay", &["dialect", "standard"], c)?;
        let typ = typ.ok_or_else(|| IntlError::type_err("invalid_argument"))?;
        let neg = negotiate(Service::DisplayNames, &req)?;
        let language_display = (typ == "language").then(|| ld.unwrap_or_else(|| "dialect".into()));
        Ok(DisplayNames { locale: neg.data_locale, style, typ, fallback, language_display })
    }

    /// `resolvedOptions()` in V8's order.
    pub fn resolved_options(&self) -> Vec<(String, OptVal)> {
        let mut v = vec![
            ("locale".into(), s(&self.locale)),
            ("style".into(), s(&self.style)),
            ("type".into(), s(&self.typ)),
            ("fallback".into(), s(&self.fallback)),
        ];
        if let Some(ld) = &self.language_display {
            v.push(("languageDisplay".into(), s(ld)));
        }
        v
    }

    /// `Intl.DisplayNames.supportedLocalesOf(locales)`.
    pub fn supported_locales_of(locales: &[String]) -> Result<Vec<String>> {
        supported_locales(Service::DisplayNames, locales)
    }

    /// `of(code)`: Ok(None) is `undefined`.
    pub fn of(&self, code: &str) -> Result<Option<String>> {
        let found = match self.typ.as_str() {
            "language" => return self.language(code),
            "region" => {
                let ok = code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic())
                    || code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit());
                if !ok {
                    return Err(invalid());
                }
                self.region_name(code)
            }
            "script" => {
                if !(code.len() == 4 && code.bytes().all(|b| b.is_ascii_alphabetic())) {
                    return Err(invalid());
                }
                self.script_name(code)
            }
            "currency" => {
                if !(code.len() == 3 && code.bytes().all(|b| b.is_ascii_alphabetic())) {
                    return Err(invalid());
                }
                let up = code.to_ascii_uppercase();
                return Ok(load::<CurrencyDisplaynameV1>(&self.locale, Some(&up))
                    .map(|p| p.get().display_name.to_string())
                    .or_else(|| (self.fallback == "code").then_some(up)));
            }
            "calendar" => {
                if !locale::is_type_sequence(code) {
                    return Err(invalid());
                }
                let key = match code {
                    "gregory" => "gregorian".to_string(),
                    "ethioaa" => "ethiopic-amete-alem".to_string(),
                    c => c.to_string(),
                };
                dn_lookup(&self.locale, &format!("c:{key}")).map(|s| s.to_string())
            }
            _ => {
                let f = match code {
                    "era" => "era",
                    "year" => "year",
                    "quarter" => "quarter",
                    "month" => "month",
                    "weekOfYear" => "week",
                    "weekday" => "weekday",
                    "day" => "day",
                    "dayPeriod" => "dayperiod",
                    "hour" => "hour",
                    "minute" => "minute",
                    "second" => "second",
                    "timeZoneName" => "zone",
                    _ => return Err(invalid()),
                };
                let sfx = match self.style.as_str() {
                    "short" => "-short",
                    "narrow" => "-narrow",
                    _ => "",
                };
                dn_lookup(&self.locale, &format!("f:{f}{sfx}"))
                    .or_else(|| dn_lookup(&self.locale, &format!("f:{f}")))
                    .map(|s| s.to_string())
            }
        };
        Ok(found.or_else(|| (self.fallback == "code").then(|| code.to_string())))
    }

    fn short(&self) -> bool {
        self.style != "long"
    }

    fn region_name(&self, code: &str) -> Option<String> {
        let p = load::<RegionDisplayNamesV1>(&self.locale, None)?;
        let d = p.get();
        let key = code.parse::<icu::locale::subtags::Region>().ok()?.to_tinystr().to_unvalidated();
        if code.bytes().any(|b| b.is_ascii_lowercase()) {
            return None;
        }
        if self.short() && dn_lookup(&self.locale, &format!("eq:r:{code}-alt-short")).is_some() {
            return Some(code.into());
        }
        let found = (if self.short() { d.short_names.get(&key) } else { None }).or_else(|| d.names.get(&key));
        if found.is_none() && dn_lookup(&self.locale, &format!("eq:r:{code}")).is_some() {
            return Some(code.into());
        }
        found
            .or_else(|| d.names.get(&key))
            .map(|s| s.to_string())
    }

    fn script_name(&self, code: &str) -> Option<String> {
        let sc = code.parse::<icu::locale::subtags::Script>().ok()?;
        if sc.as_str() != code {
            return None;
        }
        let p = load::<ScriptDisplayNamesV1>(&self.locale, None)?;
        let d = p.get();
        let key = sc.to_tinystr().to_unvalidated();
        let found = (if self.short() { d.short_names.get(&key) } else { None }).or_else(|| d.names.get(&key));
        if found.is_none() && dn_lookup(&self.locale, &format!("eq:sc:{code}")).is_some() {
            return Some(code.into());
        }
        found.map(|s| s.to_string())
    }

    fn language(&self, code: &str) -> Result<Option<String>> {
        if code.contains('_') || code.is_empty() {
            return Err(invalid());
        }
        let id = LanguageIdentifier::try_from_str(code).map_err(|_| invalid())?;
        let first = code.split('-').next().unwrap_or("");
        if first.len() == 4 || first.eq_ignore_ascii_case("root") {
            return Err(invalid());
        }
        let mut loc = IcuLocale::from(id);
        LocaleCanonicalizer::new_extended().canonicalize(&mut loc);
        let id = loc.id;
        let lang_p = load::<LanguageDisplayNamesV1>(&self.locale, None);
        let loc_p = load::<LocaleDisplayNamesV1>(&self.locale, None);
        let short = self.short();
        let dialect = self.language_display.as_deref() == Some("dialect");
        let lookup_locale = |key: &str| -> Option<String> {
            let d = loc_p.as_ref()?.get();
            let k = potential_utf::PotentialUtf8::from_str(key);
            (if short { d.short_names.get(k) } else { None }).or_else(|| d.names.get(k)).map(|s| s.to_string())
        };
        let mut has_script = id.script.is_some();
        let mut has_region = id.region.is_some();
        // ICU treats "und" as the root locale, which has no display name: its code is "root".
        let is_und = id.language.as_str() == "und";
        let lang = if is_und { "root" } else { id.language.as_str() };
        let mut name: Option<String> = None;
        if dialect && !is_und {
            if let (Some(sc), Some(r)) = (id.script, id.region) {
                if let Some(n) = lookup_locale(&format!("{lang}-{sc}-{r}")) {
                    name = Some(n);
                    has_script = false;
                    has_region = false;
                }
            }
            if name.is_none() && id.region.is_none() {
                if let Some(sc) = id.script {
                    if let Some(n) = lookup_locale(&format!("{lang}-{sc}")) {
                        name = Some(n);
                        has_script = false;
                    }
                }
            }
            if name.is_none() && id.script.is_none() {
                if let Some(r) = id.region {
                    if let Some(n) = lookup_locale(&format!("{lang}-{r}")) {
                        name = Some(n);
                        has_region = false;
                    }
                }
            }
        }
        let name = match name {
            Some(n) => n,
            None => {
                let found = lang_p.as_ref().filter(|_| !is_und).and_then(|p| {
                    let d = p.get();
                    let key = id.language.to_tinystr().to_unvalidated();
                    (if short { d.short_names.get(&key) } else { None }).or_else(|| d.names.get(&key)).map(|s| s.to_string())
                });
                match found {
                    Some(n) => n,
                    None if dn_lookup(&self.locale, &format!("eq:l:{lang}")).is_some() => lang.to_string(),
                    None if self.fallback == "code" => lang.to_string(),
                    None => return Ok(None),
                }
            }
        };
        let pattern = dn_lookup(&self.locale, "p").unwrap_or("{0} ({1})");
        let sep = dn_lookup(&self.locale, "s").unwrap_or("{0}, {1}");
        let (open, close, ropen, rclose) =
            if pattern.contains('（') { ('（', '）', '［', '］') } else { ('(', ')', '[', ']') };
        let adjust = |s: String| s.replace(open, &ropen.to_string()).replace(close, &rclose.to_string());
        let mut quals: Vec<String> = Vec::new();
        let code_fb = self.fallback == "code";
        if has_script {
            let sc = id.script.unwrap();
            match self.script_name(sc.as_str()) {
                Some(n) => quals.push(adjust(n)),
                None if code_fb => quals.push(sc.to_string()),
                None => return Ok(None),
            }
        }
        if has_region {
            let r = id.region.unwrap();
            match self.region_name(r.as_str()) {
                Some(n) => quals.push(adjust(n)),
                None if code_fb => quals.push(r.to_string()),
                None => return Ok(None),
            }
        }
        if !id.variants.is_empty() {
            let vp = load::<VariantDisplayNamesV1>(&self.locale, None);
            for v in id.variants.iter() {
                let n = vp.as_ref().and_then(|p| p.get().names.get(&v.to_tinystr().to_unvalidated()).map(|s| s.to_string()));
                match n {
                    Some(n) => quals.push(adjust(n)),
                    None if code_fb => quals.push(v.to_string().to_ascii_uppercase()),
                    None => return Ok(None),
                }
            }
        }
        if quals.is_empty() {
            return Ok(Some(name));
        }
        let mut q = quals[0].clone();
        for x in &quals[1..] {
            q = sep.replace("{0}", &q).replace("{1}", x);
        }
        Ok(Some(pattern.replace("{0}", &name).replace("{1}", &q)))
    }
}
