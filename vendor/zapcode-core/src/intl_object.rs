//! (0025) What an `Intl` object holds: its resolved options (the
//! formatters are made from them when used).

use crate::intl;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum IntlObject {
    NumberFormat(intl::NumberFormat),
    DateTimeFormat(intl::DateTimeFormat),
    PluralRules(intl::PluralRules),
    RelativeTimeFormat(intl::RelativeTimeFormat),
    ListFormat(intl::ListFormat),
    Collator(intl::Collator),
    DisplayNames(intl::DisplayNames),
    Segmenter(intl::Segmenter),
    Locale(intl::Locale),
}

impl IntlObject {
    /// Its constructor's name (`NumberFormat`).
    pub fn kind_name(&self) -> &'static str {
        match self {
            IntlObject::NumberFormat(_) => "NumberFormat",
            IntlObject::DateTimeFormat(_) => "DateTimeFormat",
            IntlObject::PluralRules(_) => "PluralRules",
            IntlObject::RelativeTimeFormat(_) => "RelativeTimeFormat",
            IntlObject::ListFormat(_) => "ListFormat",
            IntlObject::Collator(_) => "Collator",
            IntlObject::DisplayNames(_) => "DisplayNames",
            IntlObject::Segmenter(_) => "Segmenter",
            IntlObject::Locale(_) => "Locale",
        }
    }
}
