//! `Intl.Collator` and `String.prototype.localeCompare` on ICU4X's collator.

use super::locale::{build_locale, negotiate, supported_locales, Service};
use super::*;
use icu::collator::options::{AlternateHandling, CaseLevel, CollatorOptions, Strength};
use icu::collator::preferences::{CollationCaseFirst, CollationNumericOrdering};
use icu::collator::{Collator as IcuCollator, CollatorBorrowed, CollatorPreferences};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;

/// Per-locale collation facts recorded from node: default caseFirst, default ignorePunctuation,
/// accepted `-u-co-` types and whether each is reported as "default".
struct CollInfo {
    case_first: &'static str,
    ignore_punct: bool,
    types: Vec<(&'static str, bool)>,
}

fn coll_info(loc: &str) -> &'static CollInfo {
    static T: std::sync::OnceLock<HashMap<&'static str, CollInfo>> = std::sync::OnceLock::new();
    let t = T.get_or_init(|| {
        include_str!("data/coll.txt")
            .lines()
            .filter_map(|l| {
                let mut it = l.split(' ');
                let loc = it.next()?;
                let case_first = it.next()?;
                let ignore_punct = it.next()? == "true";
                let types = it
                    .next()
                    .unwrap_or("")
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(|t| match t.strip_suffix("=default") {
                        Some(t) => (t, true),
                        None => (t, false),
                    })
                    .collect();
                Some((loc, CollInfo { case_first, ignore_punct, types }))
            })
            .collect()
    });
    &t[loc]
}

/// `Intl.Collator` with its resolved options.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collator {
    locale: String,
    data_locale: String,
    usage: String,
    sensitivity: String,
    ignore_punctuation: bool,
    /// The collation type in use ("" for the locale default) and the reported value.
    co: String,
    collation: String,
    numeric: bool,
    /// "upper" / "lower" / "false"; `case_first_set` says whether it was requested (else locale default).
    case_first: String,
    case_first_set: bool,
}

thread_local! {
    static CACHE: RefCell<HashMap<String, CollatorBorrowed<'static>>> = RefCell::new(HashMap::new());
}

impl Collator {
    /// `new Intl.Collator(locales, options)`.
    pub fn new(locales: &[String], get: Get) -> Result<Collator> {
        Self::new_for(locales, get, "Intl.Collator")
    }

    /// Constructor with V8's caller name for error messages ("String.prototype.localeCompare").
    pub fn new_for(locales: &[String], get: Get, caller: &str) -> Result<Collator> {
        let req = locale::canonicalize_list(locales)?;
        let usage = get_string_opt(get, "usage", &["sort", "search"], caller)?.unwrap_or_else(|| "sort".into());
        get_string_opt(get, "localeMatcher", &["lookup", "best fit"], caller)?;
        let co_opt = get_string_opt(get, "collation", &[], caller)?;
        if let Some(c) = &co_opt {
            if !locale::is_type_sequence(c) {
                return Err(IntlError::range(format!("Invalid collation : {c}")));
            }
        }
        let numeric_opt = get_bool_opt(get, "numeric");
        let case_first_opt = get_string_opt(get, "caseFirst", &["upper", "lower", "false"], caller)?;
        let neg = negotiate(Service::Collator, &req)?;
        let info = coll_info(&neg.data_locale);
        let valid = |t: &str| info.types.iter().find(|(x, _)| *x == t).map(|(_, d)| *d);
        let mut kept: Vec<(&str, String)> = Vec::new();
        // collation
        let (mut co, mut collation) = (String::new(), "default".to_string());
        if usage == "sort" {
            let ext = neg.kw("co");
            if let Some(c) = co_opt.as_deref().filter(|c| valid(c).is_some()) {
                co = c.into();
                kept.push(("co", c.into()));
            } else if let Some(c) = ext.as_deref().filter(|c| valid(c).is_some()) {
                co = c.into();
                kept.push(("co", c.into()));
            }
            if !co.is_empty() && valid(&co) == Some(false) {
                collation = co.clone();
            }
        }
        // numeric / caseFirst: V8 keeps the extension keywords in the locale even when options override.
        let mut numeric = false;
        if let Some(v) = neg.kw("kn") {
            if v == "true" || v == "false" {
                numeric = v == "true";
                kept.push(("kn", v));
            }
        }
        if let Some(n) = numeric_opt {
            numeric = n;
        }
        let mut case_first = info.case_first.to_string();
        let mut case_first_set = false;
        if let Some(v) = neg.kw("kf") {
            if ["upper", "lower", "false"].contains(&v.as_str()) {
                case_first = v.clone();
                case_first_set = true;
                kept.push(("kf", v));
            }
        }
        if let Some(v) = case_first_opt {
            case_first = v;
            case_first_set = true;
        }
        let sensitivity = get_string_opt(get, "sensitivity", &["base", "accent", "case", "variant"], caller)?
            .unwrap_or_else(|| "variant".into());
        let ignore_punctuation = get_bool_opt(get, "ignorePunctuation").unwrap_or(info.ignore_punct);
        Ok(Collator {
            locale: build_locale(&neg.data_locale, &kept),
            data_locale: neg.data_locale,
            usage,
            sensitivity,
            ignore_punctuation,
            co,
            collation,
            numeric,
            case_first,
            case_first_set,
        })
    }

    fn key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            self.data_locale, self.co, self.sensitivity, self.ignore_punctuation, self.numeric, self.case_first, self.case_first_set, self.usage
        )
    }

    fn with<R>(&self, f: impl FnOnce(&CollatorBorrowed<'static>) -> R) -> R {
        CACHE.with(|c| {
            let mut c = c.borrow_mut();
            let k = self.key();
            if !c.contains_key(&k) {
                let mut tag = self.data_locale.clone();
                if !self.co.is_empty() {
                    tag.push_str("-u-co-");
                    tag.push_str(&self.co);
                }
                let loc = icu::locale::Locale::try_from_str(&tag).unwrap();
                let mut prefs = CollatorPreferences::from(&loc);
                prefs.numeric_ordering =
                    Some(if self.numeric { CollationNumericOrdering::True } else { CollationNumericOrdering::False });
                if self.case_first_set {
                    prefs.case_first = Some(match self.case_first.as_str() {
                        "upper" => CollationCaseFirst::Upper,
                        "lower" => CollationCaseFirst::Lower,
                        _ => CollationCaseFirst::False,
                    });
                }
                let mut o = CollatorOptions::default();
                let (st, cl) = match self.sensitivity.as_str() {
                    "base" => (Strength::Primary, CaseLevel::Off),
                    "accent" => (Strength::Secondary, CaseLevel::Off),
                    "case" => (Strength::Primary, CaseLevel::On),
                    _ => (Strength::Tertiary, CaseLevel::Off),
                };
                o.strength = Some(st);
                o.case_level = Some(cl);
                o.alternate_handling =
                    Some(if self.ignore_punctuation { AlternateHandling::Shifted } else { AlternateHandling::NonIgnorable });
                // (0027) `usage: "search"`: the locale's search collation
                // (ICU's `-u-co-search`), from the data that has it.
                let col = if self.usage == "search" {
                    let mut p = prefs;
                    p.collation_type = Some(icu::collator::preferences::CollationType::Search);
                    match IcuCollator::try_new_unstable(&search::SearchData, p, o) {
                        // Kept for the run's life, as the compiled data is (one per
                        // locale and options: the cache bounds them).
                        Ok(owned) => Box::leak(Box::new(owned)).as_borrowed(),
                        Err(_) => IcuCollator::try_new(prefs, o).expect("collation data"),
                    }
                } else {
                    IcuCollator::try_new(prefs, o).expect("collation data")
                };
                c.insert(k.clone(), col);
            }
            f(&c[&k])
        })
    }

    /// `compare(a, b)`: -1, 0 or 1.
    pub fn compare(&self, a: &str, b: &str) -> i32 {
        ord(self.with(|c| c.compare(a, b)))
    }

    /// `compare` on UTF-16 strings (lone surrogates allowed).
    pub fn compare_utf16(&self, a: &[u16], b: &[u16]) -> i32 {
        ord(self.with(|c| c.compare_utf16(a, b)))
    }

    /// `resolvedOptions()` in V8's property order.
    pub fn resolved_options(&self) -> Vec<(String, OptVal)> {
        vec![
            ("locale".into(), s(&self.locale)),
            ("usage".into(), s(&self.usage)),
            ("sensitivity".into(), s(&self.sensitivity)),
            ("ignorePunctuation".into(), OptVal::Bool(self.ignore_punctuation)),
            ("collation".into(), s(&self.collation)),
            ("numeric".into(), OptVal::Bool(self.numeric)),
            ("caseFirst".into(), s(&self.case_first)),
        ]
    }

    /// `Intl.Collator.supportedLocalesOf(locales)`.
    pub fn supported_locales_of(locales: &[String]) -> Result<Vec<String>> {
        supported_locales(Service::Collator, locales)
    }
}

fn ord(o: Ordering) -> i32 {
    match o {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

/// `String.prototype.localeCompare(that, locales, options)`.
pub fn locale_compare(a: &str, b: &str, locales: &[String], get: Get) -> Result<i32> {
    Ok(Collator::new_for(locales, get, "String.prototype.localeCompare")?.compare(a, b))
}

/// Collation types available for a locale, sorted (Intl.Locale.prototype.collations).
pub(crate) fn collation_types(base: &str) -> Vec<String> {
    // ICU's yue collation data aliases zh-Hant.
    let base = if base == "yue" || base.starts_with("yue-") { "zh-Hant" } else { base };
    let dl = locale::best_available(Service::Collator, base).unwrap_or_else(|| "en".into());
    let mut v: Vec<String> = coll_info(&dl).types.iter().map(|(t, _)| t.to_string()).collect();
    v.sort();
    v
}

/// (0027) The collation data with ICU's search collations (which ICU4X's
/// compiled data leaves out): its tailorings, metadata, diacritics and
/// reorderings (`search` ones too), the rest the compiled data's.
#[allow(unused_unsafe, clippy::all)]
mod search {
    use icu::collator::provider::*;
    use icu::normalizer::provider::{NormalizerNfdDataV1, NormalizerNfdTablesV1};
    use icu_provider::prelude::*;

    #[derive(Debug)]
    pub(crate) struct SearchData;

    impl SearchData {
        #[allow(dead_code)]
        pub(crate) const MUST_USE_MAKE_PROVIDER_MACRO: () = ();
    }

    include!("data/collation_search.rs.data");
    __impl_collation_tailoring_search_v1!(SearchData);
    __impl_collation_metadata_search_v1!(SearchData);
    __impl_collation_diacritics_search_v1!(SearchData);
    __impl_collation_reordering_search_v1!(SearchData);

    macro_rules! compiled {
        ($p:path, $($m:ty),*) => {$(
            impl DataProvider<$m> for SearchData {
                fn load(&self, req: DataRequest) -> Result<DataResponse<$m>, DataError> {
                    DataProvider::<$m>::load(&$p, req)
                }
            }
        )*};
    }
    compiled!(icu::collator::provider::Baked, CollationRootV1, CollationJamoV1, CollationSpecialPrimariesV1);
    compiled!(icu::normalizer::provider::Baked, NormalizerNfdDataV1, NormalizerNfdTablesV1);
}
