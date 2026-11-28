//! `Intl.PluralRules` on ICU4X plural rules (CLDR 48.2), with ECMA-402 digit options.

use super::locale::{negotiate, supported_locales, Service};
use super::number::decimal::Dec;
use super::number::{operands, plural_categories, plural_category, plural_range, Digits};
use super::*;

/// `Intl.PluralRules` with resolved options.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluralRules {
    locale: String,
    ordinal: bool,
    digits: Digits,
}

impl PluralRules {
    /// `new Intl.PluralRules(locales, options)`.
    pub fn new(locales: &[String], get: Get) -> Result<Self> {
        let c = "Intl.PluralRules";
        let neg = negotiate(Service::PluralRules, locales)?;
        get_string_opt(get, "localeMatcher", &["lookup", "best fit"], c)?;
        let ty = get_string_opt(get, "type", &["cardinal", "ordinal"], c)?.unwrap_or("cardinal".into());
        let digits = Digits::read(get, 0, 3, false, c)?;
        Ok(PluralRules { locale: neg.data_locale, ordinal: ty == "ordinal", digits })
    }

    /// `Intl.PluralRules.supportedLocalesOf(locales)`.
    pub fn supported_locales_of(locales: &[String]) -> Result<Vec<String>> {
        supported_locales(Service::PluralRules, locales)
    }

    fn ops(&self, n: f64) -> Option<super::number::Ops> {
        if !n.is_finite() {
            return None;
        }
        let mut d = Dec::from_f64(n);
        d.neg = false;
        Some(operands(&self.digits.round(&d), 0))
    }

    /// `select(n)`.
    pub fn select(&self, n: f64) -> String {
        match self.ops(n) {
            None => "other".into(),
            Some(o) => plural_category(&self.locale, self.ordinal, &o).into(),
        }
    }

    /// `selectRange(x, y)`.
    pub fn select_range(&self, x: f64, y: f64) -> Result<String> {
        if x.is_nan() {
            return Err(IntlError::range("Invalid startRange : NaN"));
        }
        if y.is_nan() {
            return Err(IntlError::range("Invalid endRange : NaN"));
        }
        match (self.ops(x), self.ops(y)) {
            (Some(a), Some(b)) => Ok(plural_range(
                &self.locale,
                plural_category(&self.locale, self.ordinal, &a),
                plural_category(&self.locale, self.ordinal, &b),
            )
            .into()),
            _ => Ok("other".into()),
        }
    }

    /// The plural categories in V8's order (alphabetical, "other" last).
    pub fn plural_categories(&self) -> Vec<String> {
        let mut v: Vec<String> = plural_categories(&self.locale, self.ordinal)
            .into_iter()
            .filter(|c| *c != "other")
            .map(String::from)
            .collect();
        v.sort();
        v.push("other".into());
        v
    }

    /// `resolvedOptions()` in V8's property order.
    pub fn resolved_options(&self) -> Vec<(String, OptVal)> {
        let mut o = vec![
            ("locale".to_string(), s(&self.locale)),
            ("type".into(), s(if self.ordinal { "ordinal" } else { "cardinal" })),
        ];
        self.digits.resolved_digits(&mut o);
        o.push(("pluralCategories".into(), OptVal::List(self.plural_categories())));
        self.digits.resolved_rounding(&mut o);
        o
    }
}
