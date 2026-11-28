//! `Intl.RelativeTimeFormat` from CLDR 48.2 relative-time fields, numbers via [`NumberFormat`].

use super::locale::{build_locale, is_type_sequence, negotiate, supported_locales, Service};
use super::number::{resolve_nu, Loc, NumberFormat};
use super::*;

/// `Intl.RelativeTimeFormat` with resolved options.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RelativeTimeFormat {
    locale: String,
    data_locale: String,
    nu: String,
    style: String,
    numeric: String,
}

const UNITS: &[&str] = &["second", "minute", "hour", "day", "week", "month", "quarter", "year"];

impl RelativeTimeFormat {
    /// `new Intl.RelativeTimeFormat(locales, options)`.
    pub fn new(locales: &[String], get: Get) -> Result<Self> {
        let c = "Intl.RelativeTimeFormat";
        let neg = negotiate(Service::RelativeTimeFormat, locales)?;
        get_string_opt(get, "localeMatcher", &["lookup", "best fit"], c)?;
        let nu_opt = get_string_opt(get, "numberingSystem", &[], c)?;
        if let Some(n) = &nu_opt {
            if !is_type_sequence(n) {
                return Err(IntlError::range(format!("Invalid numberingSystem : {n}")));
            }
        }
        let (nu, keep) = resolve_nu(&neg, nu_opt.as_deref());
        let locale = build_locale(&neg.data_locale, &keep.iter().map(|v| ("nu", v.clone())).collect::<Vec<_>>());
        let style = get_string_opt(get, "style", &["long", "short", "narrow"], c)?.unwrap_or("long".into());
        let numeric = get_string_opt(get, "numeric", &["always", "auto"], c)?.unwrap_or("always".into());
        Ok(RelativeTimeFormat { locale, data_locale: neg.data_locale, nu, style, numeric })
    }

    /// `Intl.RelativeTimeFormat.supportedLocalesOf(locales)`.
    pub fn supported_locales_of(locales: &[String]) -> Result<Vec<String>> {
        supported_locales(Service::RelativeTimeFormat, locales)
    }

    /// `resolvedOptions()` in V8's property order.
    pub fn resolved_options(&self) -> Vec<(String, OptVal)> {
        vec![
            ("locale".into(), s(&self.locale)),
            ("style".into(), s(&self.style)),
            ("numeric".into(), s(&self.numeric)),
            ("numberingSystem".into(), s(&self.nu)),
        ]
    }

    /// `format(value, unit)`.
    pub fn format(&self, value: f64, unit: &str) -> Result<String> {
        Ok(join_parts(&self.parts(value, unit, "format")?))
    }

    /// `formatToParts(value, unit)`; numeric parts carry ("unit", <singular unit>).
    pub fn format_to_parts(&self, value: f64, unit: &str) -> Result<Vec<Part>> {
        self.parts(value, unit, "formatToParts")
    }

    fn parts(&self, value: f64, unit: &str, method: &str) -> Result<Vec<Part>> {
        let u = unit.strip_suffix('s').unwrap_or(unit);
        if !UNITS.contains(&u) {
            return Err(IntlError::range(format!(
                "Invalid unit argument for Intl.RelativeTimeFormat.prototype.{method}() '{unit}'"
            )));
        }
        if !value.is_finite() {
            return Err(IntlError::range(format!(
                "Value need to be finite number for Intl.RelativeTimeFormat.prototype.{method}()"
            )));
        }
        let loc = Loc::new(&self.data_locale);
        let ws: &[&str] = match self.style.as_str() {
            "narrow" => &["n", "s", "l"],
            "short" => &["s", "l"],
            _ => &["l"],
        };
        let get = |k: &str| ws.iter().find_map(|w| loc.get(&format!("rt.{w}.{u}.{k}")));
        if self.numeric == "auto" && value.fract() == 0.0 && value.abs() < 1e9 {
            let k = format!("{}", value as i64);
            if let Some(t) = get(&k) {
                return Ok(vec![Part::new("literal", t)]);
            }
        }
        let past = value < 0.0 || (value == 0.0 && value.is_sign_negative());
        let nf_loc = vec![self.locale.clone()];
        let mut nu = |k: &str| if k == "numberingSystem" { OptVal::Str(self.nu.clone()) } else { OptVal::Undefined };
        let nf = NumberFormat::new(&nf_loc, &mut nu)?;
        let num = nf.format_to_parts(&NumArg::Num(value.abs()))?;
        let cat = nf.plural_of(value.abs());
        let dir = if past { "p" } else { "f" };
        let pat = get(&format!("{dir}.{cat}")).or_else(|| get(&format!("{dir}.other"))).unwrap_or("{0}");
        if !pat.contains("{0}") {
            return Ok(vec![Part::new("literal", pat)]);
        }
        let (a, b) = pat.split_once("{0}").unwrap_or((pat, ""));
        let mut out = vec![];
        if !a.is_empty() {
            out.push(Part::new("literal", a));
        }
        for p in num {
            out.push(Part::with(p.typ, p.value, "unit", u));
        }
        if !b.is_empty() {
            out.push(Part::new("literal", b));
        }
        Ok(out)
    }
}
