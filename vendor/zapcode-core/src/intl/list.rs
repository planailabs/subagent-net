//! `Intl.ListFormat` on ICU4X's list formatter.

use super::locale::{negotiate, supported_locales, Service};
use super::*;
use icu::list::options::{ListFormatterOptions, ListLength};
use icu::list::{ListFormatter, ListFormatterPreferences};
use std::fmt;
use writeable::{PartsWrite, Writeable};

/// `Intl.ListFormat` with its resolved options.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListFormat {
    locale: String,
    typ: String,
    style: String,
}

/// Collects (is_element, text) runs from a list formatter's parts.
struct Sink {
    out: Vec<(bool, String)>,
    depth: usize,
}

impl fmt::Write for Sink {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        match self.out.last_mut() {
            Some((true, t)) if self.depth > 0 => t.push_str(s),
            Some((false, t)) if self.depth == 0 => t.push_str(s),
            _ => self.out.push((self.depth > 0, s.to_string())),
        }
        Ok(())
    }
}

impl PartsWrite for Sink {
    type SubPartsWrite = Sink;
    fn with_part(&mut self, part: writeable::Part, mut f: impl FnMut(&mut Sink) -> fmt::Result) -> fmt::Result {
        if part == icu::list::parts::ELEMENT {
            self.out.push((true, String::new()));
            self.depth += 1;
            let r = f(self);
            self.depth -= 1;
            r
        } else {
            f(self)
        }
    }
}

impl ListFormat {
    /// `new Intl.ListFormat(locales, options)`.
    pub fn new(locales: &[String], get: Get) -> Result<ListFormat> {
        let c = "Intl.ListFormat";
        let req = locale::canonicalize_list(locales)?;
        get_string_opt(get, "localeMatcher", &["lookup", "best fit"], c)?;
        let neg = negotiate(Service::ListFormat, &req)?;
        let typ = get_string_opt(get, "type", &["conjunction", "disjunction", "unit"], c)?
            .unwrap_or_else(|| "conjunction".into());
        let style = get_string_opt(get, "style", &["long", "short", "narrow"], c)?.unwrap_or_else(|| "long".into());
        Ok(ListFormat { locale: neg.data_locale, typ, style })
    }

    fn formatter(&self) -> ListFormatter {
        let loc = icu::locale::Locale::try_from_str(&self.locale).unwrap();
        let prefs = ListFormatterPreferences::from(&loc);
        let len = match self.style.as_str() {
            "short" => ListLength::Short,
            "narrow" => ListLength::Narrow,
            _ => ListLength::Wide,
        };
        let o = ListFormatterOptions::default().with_length(len);
        match self.typ.as_str() {
            "disjunction" => ListFormatter::try_new_or(prefs, o),
            "unit" => ListFormatter::try_new_unit(prefs, o),
            _ => ListFormatter::try_new_and(prefs, o),
        }
        .expect("list data")
    }

    /// `format(list)`.
    pub fn format(&self, list: &[String]) -> String {
        join_parts(&self.format_to_parts(list))
    }

    /// `formatToParts(list)`: "element" and "literal" parts.
    pub fn format_to_parts(&self, list: &[String]) -> Vec<Part> {
        let f = self.formatter();
        let mut sink = Sink { out: vec![], depth: 0 };
        let _ = f.format(list.iter()).write_to_parts(&mut sink);
        sink.out
            .into_iter()
            .filter(|(_, t)| !t.is_empty())
            .map(|(e, t)| {
                // CLDR 48.2 (ICU4X) has "ו‑" (U+2011) in Hebrew where ICU 78.3 has "ו-".
                let t = if !e && self.locale.starts_with("he") { t.replace('\u{2011}', "-") } else { t };
                Part::new(if e { "element" } else { "literal" }, t)
            })
            .collect()
    }

    /// `resolvedOptions()`.
    pub fn resolved_options(&self) -> Vec<(String, OptVal)> {
        vec![("locale".into(), s(&self.locale)), ("type".into(), s(&self.typ)), ("style".into(), s(&self.style))]
    }

    /// `Intl.ListFormat.supportedLocalesOf(locales)`.
    pub fn supported_locales_of(locales: &[String]) -> Result<Vec<String>> {
        supported_locales(Service::ListFormat, locales)
    }
}
