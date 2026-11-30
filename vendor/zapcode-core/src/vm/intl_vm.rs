//! (0025) `Intl` in the VM: its objects made and used (the formatting is
//! `crate::intl`'s), `Number`/`BigInt`/`Date`'s `toLocaleString` and
//! `String.prototype.localeCompare` through it. The default locale is always
//! `en-US`, the default time zone `UTC`: nothing of the machine shows.

use std::sync::Arc;

use indexmap::IndexMap;

use super::Vm;
use crate::error::{Result, ZapcodeError};
use crate::intl::{self, IntlError, OptVal};
use crate::intl_object::IntlObject;
use crate::value::{Ext, ObjectData, ObjectKind, ObjectRef, Value};

/// `Intl`'s constructors.
pub(crate) fn is_intl_constructor(name: &str) -> bool {
    matches!(name, "Intl.NumberFormat" | "Intl.DateTimeFormat" | "Intl.PluralRules" | "Intl.RelativeTimeFormat" | "Intl.ListFormat" | "Intl.Collator" | "Intl.DisplayNames" | "Intl.Segmenter" | "Intl.Locale")
}

fn err(e: IntlError) -> ZapcodeError {
    match e.kind {
        intl::ErrKind::Range => ZapcodeError::RangeError(e.message),
        intl::ErrKind::Type => ZapcodeError::TypeError(e.message),
    }
}

fn s(v: impl AsRef<str>) -> Value {
    Value::String(Arc::from(v.as_ref()))
}

/// A JS value as an option.
fn opt(v: &Value) -> OptVal {
    match v {
        Value::Undefined | Value::Hole => OptVal::Undefined,
        Value::Bool(b) => OptVal::Bool(*b),
        Value::Int(n) => OptVal::Num(*n as f64),
        Value::Float(f) => OptVal::Num(*f),
        Value::String(t) => OptVal::Str(t.to_string()),
        Value::Array(a) => OptVal::List(a.to_vec().iter().map(|x| x.to_js_string()).collect()),
        other => OptVal::Str(other.to_js_string()),
    }
}

/// What an options argument reads (its own or inherited data properties).
fn reader(options: &Value) -> Result<impl FnMut(&str) -> OptVal + '_> {
    if matches!(options, Value::Null) {
        return Err(ZapcodeError::TypeError("Cannot convert undefined or null to object".to_string()));
    }
    Ok(move |k: &str| match options {
        Value::Object(o) => o.lookup_data(k).as_ref().map_or(OptVal::Undefined, opt),
        _ => OptVal::Undefined,
    })
}

/// A locales argument as a list of tags.
fn locales(v: &Value) -> Result<Vec<String>> {
    Ok(match v {
        Value::Undefined => Vec::new(),
        Value::String(t) => vec![t.to_string()],
        Value::Array(a) => a.to_vec().iter().map(locale_tag).collect::<Result<_>>()?,
        Value::Object(_) => match intl_of(v) {
            Some(IntlObject::Locale(l)) => vec![l.to_string()],
            _ => Vec::new(),
        },
        Value::Null => return Err(ZapcodeError::TypeError("Cannot convert undefined or null to object".to_string())),
        other => vec![other.to_js_string()],
    })
}

fn locale_tag(v: &Value) -> Result<String> {
    match v {
        Value::String(t) => Ok(t.to_string()),
        Value::Object(_) => match intl_of(v) {
            Some(IntlObject::Locale(l)) => Ok(l.to_string()),
            _ => Ok(v.to_js_string()),
        },
        _ => Err(ZapcodeError::TypeError(format!("Language ID should be string or object."))),
    }
}

/// The `Intl` object `v` is, if it is one.
pub(crate) fn intl_of(v: &Value) -> Option<IntlObject> {
    match v {
        Value::Object(o) => match o.borrow().ext() {
            Some(Ext::Intl(x)) => Some((**x).clone()),
            _ => None,
        },
        _ => None,
    }
}

fn made(x: IntlObject) -> Value {
    Value::Object(ObjectRef::new(ObjectData::with_kind(IndexMap::new(), ObjectKind::Ext(Box::new(Ext::Intl(Box::new(x)))))))
}

/// A time value: a number, or the prelude's `Date` (its `t`).
/// (0026) `format()`/`formatToParts()` of a `DateTimeFormat` without a
/// date: it formats now (read from the script's clock first).
pub(super) fn needs_clock(this: Option<&Value>, method: &str, args: &[Value]) -> bool {
    matches!(method, "format" | "formatToParts") && matches!(args.first(), None | Some(Value::Undefined)) && matches!(this.and_then(intl_of), Some(IntlObject::DateTimeFormat(_)))
}

fn time_of(v: &Value) -> f64 {
    match v {
        Value::Object(o) => crate::value::date_value(o).unwrap_or(f64::NAN),
        other => other.to_number(),
    }
}

fn num_arg(v: &Value) -> intl::NumArg {
    match v {
        Value::BigInt(b) => intl::NumArg::BigInt(b.to_string()),
        Value::String(t) => intl::NumArg::Str(t.to_string()),
        other => intl::NumArg::Num(other.to_number()),
    }
}

fn parts(ps: Vec<intl::Part>) -> Value {
    Value::array(
        ps.into_iter()
            .map(|p| {
                let mut m = IndexMap::new();
                m.insert(Arc::from("type"), s(&p.typ));
                m.insert(Arc::from("value"), s(&p.value));
                if let Some((k, v)) = p.extra {
                    m.insert(Arc::from(k.as_str()), s(&v));
                }
                Value::object(m)
            })
            .collect(),
    )
}

fn resolved(r: Vec<(String, OptVal)>) -> Value {
    let mut m = IndexMap::new();
    for (k, v) in r {
        m.insert(
            Arc::from(k.as_str()),
            match v {
                OptVal::Undefined => Value::Undefined,
                OptVal::Bool(b) => Value::Bool(b),
                OptVal::Num(n) => super::builtins::narrow_number(n),
                OptVal::Str(t) => s(t),
                OptVal::List(l) => Value::array(l.into_iter().map(s).collect()),
            },
        );
    }
    Value::object(m)
}

fn strings(v: Value) -> Vec<Value> {
    Value::array(Vec::new());
    v.iterable_items().unwrap_or_default()
}

impl Vm {
    /// `new Intl.X(locales, options)`.
    pub(super) fn construct_intl(&mut self, name: &str, args: Vec<Value>) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        let options = arg(1);
        let mut get = reader(&options)?;
        let get: intl::Get = &mut get;
        if name == "Intl.Locale" {
            let tag = match arg(0) {
                Value::String(t) => t.to_string(),
                v @ Value::Object(_) => locale_tag(&v)?,
                _ => return Err(ZapcodeError::TypeError("First argument to Intl.Locale constructor can't be empty or missing".to_string())),
            };
            return Ok(Some(made(IntlObject::Locale(intl::Locale::new(&tag, get).map_err(err)?))));
        }
        let ls = locales(&arg(0))?;
        let x = match name {
            "Intl.NumberFormat" => IntlObject::NumberFormat(intl::NumberFormat::new(&ls, get).map_err(err)?),
            "Intl.DateTimeFormat" => IntlObject::DateTimeFormat(intl::DateTimeFormat::new_intl(&ls, get).map_err(err)?),
            "Intl.PluralRules" => IntlObject::PluralRules(intl::PluralRules::new(&ls, get).map_err(err)?),
            "Intl.RelativeTimeFormat" => IntlObject::RelativeTimeFormat(intl::RelativeTimeFormat::new(&ls, get).map_err(err)?),
            "Intl.ListFormat" => IntlObject::ListFormat(intl::ListFormat::new(&ls, get).map_err(err)?),
            "Intl.Collator" => IntlObject::Collator(intl::Collator::new(&ls, get).map_err(err)?),
            "Intl.DisplayNames" => IntlObject::DisplayNames(intl::DisplayNames::new(&ls, get).map_err(err)?),
            "Intl.Segmenter" => IntlObject::Segmenter(intl::Segmenter::new(&ls, get).map_err(err)?),
            other => return Err(ZapcodeError::TypeError(format!("{other} is not a constructor"))),
        };
        Ok(Some(made(x)))
    }

    /// `Intl.getCanonicalLocales`, `Intl.supportedValuesOf`,
    /// `Intl.X.supportedLocalesOf`.
    pub(super) fn intl_static(&mut self, object: &str, method: &str, args: Vec<Value>) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        let list = |v: Vec<String>| Value::array(v.into_iter().map(s).collect());
        Ok(Some(match (object, method) {
            ("Intl", "getCanonicalLocales") => list(intl::get_canonical_locales(&locales(&arg(0))?).map_err(err)?),
            ("Intl", "supportedValuesOf") => list(intl::supported_values_of(&arg(0).to_js_string()).map_err(err)?),
            (o, "supportedLocalesOf") => {
                let ls = locales(&arg(0))?;
                list(match o {
                    "Intl.NumberFormat" => intl::NumberFormat::supported_locales_of(&ls),
                    "Intl.DateTimeFormat" => intl::DateTimeFormat::supported_locales_of(&ls),
                    "Intl.PluralRules" => intl::PluralRules::supported_locales_of(&ls),
                    "Intl.RelativeTimeFormat" => intl::RelativeTimeFormat::supported_locales_of(&ls),
                    "Intl.ListFormat" => intl::ListFormat::supported_locales_of(&ls),
                    "Intl.Collator" => intl::Collator::supported_locales_of(&ls),
                    "Intl.DisplayNames" => intl::DisplayNames::supported_locales_of(&ls),
                    "Intl.Segmenter" => intl::Segmenter::supported_locales_of(&ls),
                    _ => Ok(Vec::new()),
                }
                .map_err(err)?)
            }
            (o, m) => return Err(ZapcodeError::TypeError(format!("{o}.{m} is not a function"))),
        }))
    }

    /// A property of an `Intl` object (`format` and `compare` are bound).
    pub(super) fn intl_get(&mut self, o: &ObjectRef, x: &IntlObject, name: &str) -> Option<Value> {
        let method = |n: &str| Value::Object(ObjectRef::new(ObjectData::with_kind(IndexMap::new(), ObjectKind::Bound(Box::new(crate::value::Bound::new(super::builtin_method("__intl__", n), Value::Object(o.clone()), Vec::new()))))));
        // (0034) Its kind's prototype's own.
        let owner = format!("__intl__@Intl.{}.prototype", x.kind_name());
        let plain = |n: &str| super::builtin_method(&owner, n);
        Some(match (x, name) {
            (_, "resolvedOptions") => plain(name),
            (_, "constructor") => super::builtins::builtin_constructor(&format!("Intl.{}", x.kind_name())),
            (IntlObject::NumberFormat(_) | IntlObject::DateTimeFormat(_), "format") | (IntlObject::Collator(_), "compare") => method(name),
            (IntlObject::NumberFormat(_) | IntlObject::DateTimeFormat(_), "formatToParts" | "formatRange" | "formatRangeToParts") => plain(name),
            (IntlObject::PluralRules(_), "select" | "selectRange") => plain(name),
            (IntlObject::RelativeTimeFormat(_) | IntlObject::ListFormat(_), "format" | "formatToParts") => plain(name),
            (IntlObject::DisplayNames(_), "of") => plain(name),
            (IntlObject::Segmenter(_), "segment") => plain(name),
            (IntlObject::Locale(_), "toString" | "maximize" | "minimize" | "toJSON" | "getCalendars" | "getCollations" | "getHourCycles" | "getNumberingSystems" | "getTimeZones" | "getWeekInfo" | "getTextInfo") => plain(name),
            (IntlObject::Locale(l), _) => match name {
                "baseName" => s(l.base_name()),
                "language" => l.language().map_or(Value::Undefined, s),
                "script" => l.script().map_or(Value::Undefined, s),
                "region" => l.region().map_or(Value::Undefined, s),
                "calendar" => l.calendar().map_or(Value::Undefined, s),
                "collation" => l.collation().map_or(Value::Undefined, s),
                "hourCycle" => l.hour_cycle().map_or(Value::Undefined, s),
                "caseFirst" => l.case_first().map_or(Value::Undefined, s),
                "numeric" => Value::Bool(l.numeric()),
                "numberingSystem" => l.numbering_system().map_or(Value::Undefined, s),
                _ => return None,
            },
            _ => return None,
        })
    }

    /// An `Intl` object's method.
    pub(super) fn intl_call(&mut self, this: Option<Value>, method: &str, args: &[Value]) -> Result<Option<Value>> {
        let arg = |i: usize| args.get(i).cloned().unwrap_or_default();
        let Some(x) = this.as_ref().and_then(intl_of) else {
            return Err(ZapcodeError::TypeError(format!("Method Intl.prototype.{method} called on incompatible receiver {}", this.map_or("undefined".to_string(), |t| t.to_js_string()))));
        };
        let list = |v: Vec<String>| Value::array(v.into_iter().map(s).collect());
        Ok(Some(match (&x, method) {
            (IntlObject::NumberFormat(f), "resolvedOptions") => resolved(f.resolved_options()),
            (IntlObject::DateTimeFormat(f), "resolvedOptions") => resolved(f.resolved_options()),
            (IntlObject::PluralRules(f), "resolvedOptions") => resolved(f.resolved_options()),
            (IntlObject::RelativeTimeFormat(f), "resolvedOptions") => resolved(f.resolved_options()),
            (IntlObject::ListFormat(f), "resolvedOptions") => resolved(f.resolved_options()),
            (IntlObject::Collator(f), "resolvedOptions") => resolved(f.resolved_options()),
            (IntlObject::DisplayNames(f), "resolvedOptions") => resolved(f.resolved_options()),
            (IntlObject::Segmenter(f), "resolvedOptions") => resolved(f.resolved_options()),
            (IntlObject::NumberFormat(f), "format") => s(f.format(&num_arg(&arg(0))).map_err(err)?),
            (IntlObject::NumberFormat(f), "formatToParts") => parts(f.format_to_parts(&num_arg(&arg(0))).map_err(err)?),
            (IntlObject::NumberFormat(f), "formatRange") => s(f.format_range(&num_arg(&arg(0)), &num_arg(&arg(1))).map_err(err)?),
            (IntlObject::NumberFormat(f), "formatRangeToParts") => parts(f.format_range_to_parts(&num_arg(&arg(0)), &num_arg(&arg(1))).map_err(err)?),
            (IntlObject::DateTimeFormat(f), "format") => s(f.format(time_of(&arg(0))).map_err(err)?),
            (IntlObject::DateTimeFormat(f), "formatToParts") => parts(f.format_to_parts(time_of(&arg(0))).map_err(err)?),
            (IntlObject::DateTimeFormat(f), "formatRange") => s(f.format_range(time_of(&arg(0)), time_of(&arg(1))).map_err(err)?),
            (IntlObject::DateTimeFormat(f), "formatRangeToParts") => parts(f.format_range_to_parts(time_of(&arg(0)), time_of(&arg(1))).map_err(err)?),
            (IntlObject::PluralRules(f), "select") => s(f.select(arg(0).to_number())),
            (IntlObject::PluralRules(f), "selectRange") => s(f.select_range(arg(0).to_number(), arg(1).to_number()).map_err(err)?),
            (IntlObject::RelativeTimeFormat(f), "format") => s(f.format(arg(0).to_number(), &arg(1).to_js_string()).map_err(err)?),
            (IntlObject::RelativeTimeFormat(f), "formatToParts") => parts(f.format_to_parts(arg(0).to_number(), &arg(1).to_js_string()).map_err(err)?),
            (IntlObject::ListFormat(f), "format") => s(f.format(&strings(arg(0)).iter().map(|v| v.to_js_string()).collect::<Vec<_>>())),
            (IntlObject::ListFormat(f), "formatToParts") => parts(f.format_to_parts(&strings(arg(0)).iter().map(|v| v.to_js_string()).collect::<Vec<_>>())),
            (IntlObject::Collator(f), "compare") => Value::Int(i64::from(f.compare(&arg(0).to_js_string(), &arg(1).to_js_string()))),
            (IntlObject::DisplayNames(f), "of") => f.of(&arg(0).to_js_string()).map_err(err)?.map_or(Value::Undefined, s),
            (IntlObject::Segmenter(f), "segment") => {
                let text: Arc<str> = Arc::from(arg(0).to_js_string().as_str());
                let segs = f.segment(&text);
                let items = segs
                    .into_iter()
                    .map(|g| {
                        let mut m = IndexMap::new();
                        m.insert(Arc::from("segment"), s(&g.segment));
                        m.insert(Arc::from("index"), Value::Int(g.index as i64));
                        m.insert(Arc::from("input"), Value::String(text.clone()));
                        if let Some(w) = g.is_word_like {
                            m.insert(Arc::from("isWordLike"), Value::Bool(w));
                        }
                        Value::object(m)
                    })
                    .collect();
                // (0036) A `Segments` object (iterable, with `containing`), not its iterator.
                super::builtins::segments(Value::array(items))
            }
            (IntlObject::Locale(l), "toString" | "toJSON") => s(l.to_string()),
            (IntlObject::Locale(l), "maximize") => made(IntlObject::Locale(l.maximize())),
            (IntlObject::Locale(l), "minimize") => made(IntlObject::Locale(l.minimize())),
            (IntlObject::Locale(l), "getCalendars") => list(l.calendars()),
            (IntlObject::Locale(l), "getCollations") => list(l.collations()),
            (IntlObject::Locale(l), "getHourCycles") => list(l.hour_cycles()),
            (IntlObject::Locale(l), "getNumberingSystems") => list(l.numbering_systems()),
            (IntlObject::Locale(l), "getTimeZones") => l.time_zones().map_or(Value::Undefined, list),
            (IntlObject::Locale(l), "getTextInfo") => {
                let mut m = IndexMap::new();
                m.insert(Arc::from("direction"), s(l.text_direction()));
                Value::object(m)
            }
            (IntlObject::Locale(l), "getWeekInfo") => {
                let (first, weekend, minimal) = l.week_info();
                let mut m = IndexMap::new();
                m.insert(Arc::from("firstDay"), Value::Int(i64::from(first)));
                m.insert(Arc::from("weekend"), Value::array(weekend.into_iter().map(|d| Value::Int(i64::from(d))).collect()));
                m.insert(Arc::from("minimalDays"), Value::Int(i64::from(minimal)));
                Value::object(m)
            }
            _ => return Ok(None),
        }))
    }

    /// `x.toLocaleString(locales, options)` of a number.
    pub(super) fn number_locale(&mut self, x: f64, args: &[Value]) -> Result<String> {
        let options = args.get(1).cloned().unwrap_or_default();
        let ls = locales(args.first().unwrap_or(&Value::Undefined))?;
        let mut get = reader(&options)?;
        intl::number_to_locale_string(x, &ls, &mut get).map_err(err)
    }

    /// `s.localeCompare(that, locales, options)`.
    pub(super) fn locale_compare(&mut self, a: &str, args: &[Value]) -> Result<i32> {
        let that = args.first().map_or("undefined".to_string(), |v| v.to_js_string());
        let options = args.get(2).cloned().unwrap_or_default();
        let ls = locales(args.get(1).unwrap_or(&Value::Undefined))?;
        let mut get = reader(&options)?;
        intl::locale_compare(a, &that, &ls, &mut get).map_err(err)
    }

    /// The prelude's `Date`'s `toLocaleString` (`any`), `toLocaleDateString`
    /// (`date`), `toLocaleTimeString` (`time`): `__dateLocale(t, kind,
    /// locales, options)`.
    pub(super) fn date_locale(&mut self, args: &[Value]) -> Result<Value> {
        let t = args.first().map_or(f64::NAN, Value::to_number);
        let kind = args.get(1).map_or("any".to_string(), |v| v.to_js_string());
        let options = args.get(3).cloned().unwrap_or_default();
        let ls = locales(args.get(2).unwrap_or(&Value::Undefined))?;
        if t.is_nan() {
            return Ok(s("Invalid Date"));
        }
        let mut get = reader(&options)?;
        let (req, def, caller) = match kind.as_str() {
            "date" => (intl::DtRequired::Date, intl::DtDefaults::Date, "Date.prototype.toLocaleDateString"),
            "time" => (intl::DtRequired::Time, intl::DtDefaults::Time, "Date.prototype.toLocaleTimeString"),
            _ => (intl::DtRequired::Any, intl::DtDefaults::All, "Date.prototype.toLocaleString"),
        };
        let f = intl::DateTimeFormat::new(&ls, &mut get, req, def, caller).map_err(err)?;
        Ok(s(f.format(t).map_err(err)?))
    }
}

/// The tag of an array's `toLocaleString`'s parts.
#[allow(dead_code)]
pub(crate) fn bigint_locale(digits: &str, args: &[Value]) -> Result<String> {
    let options = args.get(1).cloned().unwrap_or_default();
    let ls = locales(args.first().unwrap_or(&Value::Undefined))?;
    let mut get = reader(&options)?;
    intl::bigint_to_locale_string(digits, &ls, &mut get).map_err(err)
}
