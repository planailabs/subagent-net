//! `Intl.NumberFormat` (and the digit options shared with `Intl.PluralRules`): ECMA-402 option
//! processing and rounding on exact decimals, formatted the way ICU's number formatter does it
//! (CLDR 48.2 patterns, symbols, compact/currency/unit data; see `data/num_locales.txt`).

use super::locale::{build_locale, is_type_sequence, negotiate, supported_locales, Service, NUMBERING_SYSTEMS, UNITS};
use super::*;

mod data;
pub(crate) mod decimal;
mod plurals;
pub(crate) use plurals::{categories as plural_categories, category as plural_category, Ops};

pub(crate) use data::{plural_range, Loc};
use decimal::{parse_bigint, parse_str, raw_fixed, raw_precision, Dec, Mode, Rounded, Val};

/// A number to format.
#[derive(Clone, Debug, PartialEq)]
pub enum NumArg {
    /// A JS Number.
    Num(f64),
    /// A JS BigInt as decimal digits (maybe with a leading '-').
    BigInt(String),
    /// A JS String: its exact decimal value (ECMA-402 StringToIntlMathematicalValue).
    Str(String),
}

impl NumArg {
    pub(crate) fn val(&self) -> Val {
        match self {
            NumArg::Num(x) if x.is_nan() => Val::NaN,
            NumArg::Num(x) if x.is_infinite() => Val::Inf(*x < 0.0),
            NumArg::Num(x) => Val::Fin(Dec::from_f64(*x)),
            NumArg::BigInt(s) => parse_bigint(s),
            NumArg::Str(s) => parse_str(s),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Digit options (SetNumberFormatDigitOptions), shared with PluralRules.

/// ECMA-402 [[RoundingType]].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum RType {
    Fraction,
    Significant,
    More,
    Less,
}

/// Resolved digit options.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Digits {
    pub min_int: u32,
    pub min_frac: Option<u32>,
    pub max_frac: Option<u32>,
    pub min_sig: Option<u32>,
    pub max_sig: Option<u32>,
    pub rtype: RType,
    pub increment: u32,
    pub mode: Mode,
    pub priority: String,
    pub strip_if_integer: bool,
}

const INCREMENTS: &[u32] = &[1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000];
const MODES: &[&str] =
    &["ceil", "floor", "expand", "trunc", "halfCeil", "halfFloor", "halfExpand", "halfTrunc", "halfEven"];

impl Digits {
    /// ECMA-402 SetNumberFormatDigitOptions.
    pub fn read(get: Get, mnfd_default: u32, mxfd_default: u32, compact: bool, caller: &str) -> Result<Digits> {
        let min_int = get_number_opt(get, "minimumIntegerDigits", 1.0, 21.0)?.unwrap_or(1.0) as u32;
        let mnfd = get("minimumFractionDigits");
        let mxfd = get("maximumFractionDigits");
        let mnsd = get("minimumSignificantDigits");
        let mxsd = get("maximumSignificantDigits");
        let increment = get_number_opt(get, "roundingIncrement", 1.0, 5000.0)?.unwrap_or(1.0) as u32;
        if !INCREMENTS.contains(&increment) {
            return Err(IntlError::range("roundingIncrement value is out of range."));
        }
        let mode = get_string_opt(get, "roundingMode", MODES, caller)?.unwrap_or("halfExpand".into());
        let priority = get_string_opt(get, "roundingPriority", &["auto", "morePrecision", "lessPrecision"], caller)?
            .unwrap_or("auto".into());
        let tzd =
            get_string_opt(get, "trailingZeroDisplay", &["auto", "stripIfInteger"], caller)?.unwrap_or("auto".into());
        let mxfd_default = if increment != 1 { mnfd_default } else { mxfd_default };
        let has_sd = mnsd != OptVal::Undefined || mxsd != OptVal::Undefined;
        let has_fd = mnfd != OptVal::Undefined || mxfd != OptVal::Undefined;
        let (mut need_sd, mut need_fd) = (true, true);
        if priority == "auto" {
            need_sd = has_sd;
            if need_sd || (!has_fd && compact) {
                need_fd = false;
            }
        }
        let mut d = Digits {
            min_int,
            min_frac: None,
            max_frac: None,
            min_sig: None,
            max_sig: None,
            rtype: RType::Fraction,
            increment,
            mode: Mode::parse(&mode),
            priority: priority.clone(),
            strip_if_integer: tzd == "stripIfInteger",
        };
        if need_sd {
            if has_sd {
                let mn = default_number_opt(&mnsd, "minimumSignificantDigits", 1.0, 21.0)?.unwrap_or(1.0);
                let mx = default_number_opt(&mxsd, "maximumSignificantDigits", mn, 21.0)?.unwrap_or(21.0);
                d.min_sig = Some(mn as u32);
                d.max_sig = Some(mx as u32);
            } else {
                d.min_sig = Some(1);
                d.max_sig = Some(21);
            }
        }
        if need_fd {
            if has_fd {
                let mn = default_number_opt(&mnfd, "minimumFractionDigits", 0.0, 100.0)?;
                let mx = default_number_opt(&mxfd, "maximumFractionDigits", 0.0, 100.0)?;
                let (mn, mx) = match (mn, mx) {
                    (None, Some(mx)) => ((mnfd_default as f64).min(mx), mx),
                    (Some(mn), None) => (mn, (mxfd_default as f64).max(mn)),
                    (Some(mn), Some(mx)) => {
                        if mn > mx {
                            return Err(IntlError::range("maximumFractionDigits value is out of range."));
                        }
                        (mn, mx)
                    }
                    (None, None) => unreachable!(),
                };
                d.min_frac = Some(mn as u32);
                d.max_frac = Some(mx as u32);
            } else {
                d.min_frac = Some(mnfd_default);
                d.max_frac = Some(mxfd_default);
            }
        }
        if !need_sd && !need_fd {
            d.min_frac = Some(0);
            d.max_frac = Some(0);
            d.min_sig = Some(1);
            d.max_sig = Some(2);
            d.rtype = RType::More;
        } else if priority == "auto" {
            d.rtype = if need_sd { RType::Significant } else { RType::Fraction };
        } else {
            d.rtype = if priority == "morePrecision" { RType::More } else { RType::Less };
        }
        if increment != 1 {
            if d.rtype != RType::Fraction {
                return Err(IntlError::type_err("RoundingType is not fractionDigits"));
            }
            if d.max_frac != d.min_frac {
                return Err(IntlError::range("maximumFractionDigits value is out of range."));
            }
        }
        Ok(d)
    }

    /// ECMA-402 FormatNumericToString rounding.
    pub fn round(&self, x: &Dec) -> Rounded {
        let sig = || raw_precision(x, self.min_sig.unwrap(), self.max_sig.unwrap(), self.mode);
        let fix = || raw_fixed(x, self.min_frac.unwrap(), self.max_frac.unwrap(), self.increment, self.mode);
        let mut r = match self.rtype {
            RType::Significant => sig(),
            RType::Fraction => fix(),
            RType::More | RType::Less => {
                let (s, f) = (sig(), fix());
                let s_first = s.mag <= f.mag;
                if (self.rtype == RType::More) == s_first {
                    s
                } else {
                    f
                }
            }
        };
        if self.strip_if_integer && r.dec.is_integer() {
            r.min_frac = 0;
        }
        r
    }

    /// The digit part of resolvedOptions (minimumIntegerDigits ... maximumSignificantDigits).
    pub fn resolved_digits(&self, out: &mut Vec<(String, OptVal)>) {
        out.push(("minimumIntegerDigits".into(), OptVal::Num(self.min_int as f64)));
        if let (Some(a), Some(b)) = (self.min_frac, self.max_frac) {
            out.push(("minimumFractionDigits".into(), OptVal::Num(a as f64)));
            out.push(("maximumFractionDigits".into(), OptVal::Num(b as f64)));
        }
        if let (Some(a), Some(b)) = (self.min_sig, self.max_sig) {
            out.push(("minimumSignificantDigits".into(), OptVal::Num(a as f64)));
            out.push(("maximumSignificantDigits".into(), OptVal::Num(b as f64)));
        }
    }

    /// The rounding part of resolvedOptions (roundingIncrement ... trailingZeroDisplay).
    pub fn resolved_rounding(&self, out: &mut Vec<(String, OptVal)>) {
        out.push(("roundingIncrement".into(), OptVal::Num(self.increment as f64)));
        out.push(("roundingMode".into(), s(self.mode.name())));
        let p = match self.rtype {
            RType::More => "morePrecision",
            RType::Less => "lessPrecision",
            _ => "auto",
        };
        out.push(("roundingPriority".into(), s(p)));
        out.push(("trailingZeroDisplay".into(), s(if self.strip_if_integer { "stripIfInteger" } else { "auto" })));
    }
}

// ---------------------------------------------------------------------------------------------
// Plural rules.

/// Plural operands of a rounded value as displayed (`c` = compact exponent).
pub(crate) fn operands(r: &Rounded, c: usize) -> Ops {
    let (int, frac) = r.dec.to_strings(r.min_frac);
    let tail = |s: &str| -> u64 {
        let s = if s.len() > 18 { &s[s.len() - 18..] } else { s };
        s.parse().unwrap_or(0)
    };
    let i = tail(&int);
    let fr = if frac.len() > 18 { &frac[..18] } else { &frac[..] };
    let t = fr.trim_end_matches('0');
    Ops { i, v: fr.len(), w: t.len(), f: fr.parse().unwrap_or(0), t: t.parse().unwrap_or(0), c }
}

// ---------------------------------------------------------------------------------------------
// Patterns

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Lit(String),
    Minus,
    Plus,
    Percent,
    PerMille,
    Currency,
    Approx,
}

#[derive(Clone, Debug)]
struct Pat {
    pre: Vec<Tok>,
    suf: Vec<Tok>,
    neg: Option<(Vec<Tok>, Vec<Tok>)>,
    g1: usize,
    g2: usize,
    zeros: usize,
    has_num: bool,
}

fn parse_affix(s: &str) -> Vec<Tok> {
    let mut out: Vec<Tok> = vec![];
    let mut lit = String::new();
    let mut q = false;
    let mut chars = s.chars().peekable();
    let flush = |lit: &mut String, out: &mut Vec<Tok>| {
        if !lit.is_empty() {
            out.push(Tok::Lit(std::mem::take(lit)));
        }
    };
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.peek() == Some(&'\'') {
                chars.next();
                lit.push('\'');
            } else {
                q = !q;
            }
            continue;
        }
        if q {
            lit.push(c);
            continue;
        }
        let t = match c {
            '-' => Tok::Minus,
            '+' => Tok::Plus,
            '%' => Tok::Percent,
            '‰' => Tok::PerMille,
            '¤' => {
                while chars.peek() == Some(&'¤') {
                    chars.next();
                }
                Tok::Currency
            }
            _ => {
                lit.push(c);
                continue;
            }
        };
        flush(&mut lit, &mut out);
        out.push(t);
    }
    flush(&mut lit, &mut out);
    out
}

fn split_sub(p: &str) -> (String, String, String) {
    // prefix, number, suffix (number = run of #0,.@E and digits)
    let mut q = false;
    let chars: Vec<char> = p.chars().collect();
    let mut start = None;
    let mut end = chars.len();
    for (i, &c) in chars.iter().enumerate() {
        if c == '\'' {
            q = !q;
            continue;
        }
        let num = !q
            && (c == '#'
                || c == '0'
                || c == ','
                || c == '.'
                || c == '@'
                || c.is_ascii_digit()
                || (c == 'E' && start.is_some()));
        if num && start.is_none() {
            start = Some(i);
        } else if !num && start.is_some() && i < end && end == chars.len() {
            end = i;
        }
    }
    let st = start.unwrap_or(chars.len());
    let end = end.max(st);
    (chars[..st].iter().collect(), chars[st..end].iter().collect(), chars[end..].iter().collect())
}

fn parse_pattern(p: &str) -> Pat {
    let mut subs = vec![];
    let mut q = false;
    let mut cur = String::new();
    for c in p.chars() {
        if c == '\'' {
            q = !q;
        }
        if c == ';' && !q {
            subs.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    subs.push(cur);
    let (a, num, b) = split_sub(&subs[0]);
    let int = num.split(['.', 'E']).next().unwrap_or("");
    let groups: Vec<&str> = int.split(',').collect();
    let (g1, g2) = if groups.len() >= 2 {
        let g1 = groups[groups.len() - 1].len();
        let g2 = if groups.len() >= 3 { groups[groups.len() - 2].len() } else { g1 };
        (g1, g2)
    } else {
        (0, 0)
    };
    let neg = subs.get(1).map(|n| {
        let (a, _, b) = split_sub(n);
        (parse_affix(&a), parse_affix(&b))
    });
    Pat {
        pre: parse_affix(&a),
        suf: parse_affix(&b),
        neg,
        g1,
        g2,
        zeros: num.chars().filter(|c| *c == '0').count(),
        has_num: !num.is_empty(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sign {
    None,
    Minus,
    Plus,
    Approx,
    ApproxMinus,
    ApproxPlus,
}

impl Pat {
    fn affixes(&self, sign: Sign) -> (Vec<Tok>, Vec<Tok>) {
        match sign {
            Sign::None => (self.pre.clone(), self.suf.clone()),
            Sign::Minus => match &self.neg {
                Some((a, b)) => (a.clone(), b.clone()),
                None => {
                    let mut p = vec![Tok::Minus];
                    p.extend(self.pre.iter().cloned());
                    (p, self.suf.clone())
                }
            },
            Sign::ApproxMinus | Sign::ApproxPlus => {
                let (base, t0) =
                    if sign == Sign::ApproxMinus { (Sign::Minus, Tok::Minus) } else { (Sign::Plus, Tok::Plus) };
                let (a, b) = self.affixes(base);
                let f = |v: Vec<Tok>| {
                    v.into_iter().flat_map(|t| if t == t0 { vec![Tok::Approx, t] } else { vec![t] }).collect()
                };
                (f(a), f(b))
            }
            Sign::Plus | Sign::Approx => {
                let tok = if sign == Sign::Plus { Tok::Plus } else { Tok::Approx };
                match &self.neg {
                    Some((a, b)) if a.contains(&Tok::Minus) || b.contains(&Tok::Minus) => {
                        let f = |v: &Vec<Tok>| {
                            v.iter().map(|t| if *t == Tok::Minus { tok.clone() } else { t.clone() }).collect()
                        };
                        (f(a), f(b))
                    }
                    _ => {
                        let mut p = vec![tok];
                        p.extend(self.pre.iter().cloned());
                        (p, self.suf.clone())
                    }
                }
            }
        }
    }
}

fn is_bidi_mark(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}')
}

/// Pushes a symbol part, splitting off bidi marks as literals (as V8 reports them).
fn push_sym(out: &mut Vec<Part>, typ: &str, v: &str) {
    let mut cur = String::new();
    let mut cur_mark = None;
    for c in v.chars() {
        let m = is_bidi_mark(c);
        if cur_mark.is_some() && cur_mark != Some(m) {
            out.push(Part::new(if cur_mark == Some(true) { "literal" } else { typ }, std::mem::take(&mut cur)));
        }
        cur_mark = Some(m);
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(Part::new(if cur_mark == Some(true) { "literal" } else { typ }, cur));
    }
}

/// Pushes text as leading whitespace (literal), core (`typ`), trailing whitespace (literal).
fn push_trimmed(out: &mut Vec<Part>, typ: &str, v: &str) {
    let ws = |c: char| c.is_whitespace() || c == '\u{a0}' || c == '\u{202f}' || is_bidi_mark(c);
    let core = v.trim_matches(ws);
    if core.is_empty() {
        out.push(Part::new("literal", v));
        return;
    }
    let st = v.find(core).unwrap();
    out.push(Part::new("literal", &v[..st]));
    out.push(Part::new(typ, core));
    out.push(Part::new("literal", &v[st + core.len()..]));
}

fn merge(parts: Vec<Part>) -> Vec<Part> {
    let mut out: Vec<Part> = vec![];
    for p in parts {
        if p.value.is_empty() {
            continue;
        }
        if let Some(l) = out.last_mut() {
            if l.typ == p.typ
                && (p.typ == "literal" || p.typ == "unit" || p.typ == "compact" || p.typ == "currency")
                && l.extra == p.extra
            {
                l.value.push_str(&p.value);
                continue;
            }
        }
        out.push(p);
    }
    out
}

fn is_sym_or_sep(c: char) -> bool {
    use icu::properties::props::{GeneralCategory, GeneralCategoryGroup};
    use icu::properties::CodePointMapData;
    let gc = CodePointMapData::<GeneralCategory>::new().get(c);
    GeneralCategoryGroup::Symbol.contains(gc) || GeneralCategoryGroup::Separator.contains(gc)
}

// ---------------------------------------------------------------------------------------------
// NumberFormat

/// Grouping strategy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Grouping {
    Always,
    Auto,
    Min2,
    Off,
}

/// `Intl.NumberFormat` with resolved options.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NumberFormat {
    locale: String,
    data_locale: String,
    nu: String,
    style: String,
    currency: Option<String>,
    currency_display: String,
    currency_sign: String,
    unit: Option<String>,
    unit_display: String,
    digits: Digits,
    grouping: Grouping,
    notation: String,
    compact_display: String,
    sign_display: String,
}

/// A formatted number split as ICU's modifiers (for range collapsing).
#[derive(Clone, Debug, Default)]
struct Fmt {
    outer_pre: Vec<Part>,
    mid_pre: Vec<Part>,
    core: Vec<Part>,
    inner: Vec<Part>,
    mid_suf: Vec<Part>,
    outer_suf: Vec<Part>,
    /// The plural category used for the outer (unit / currency name) pattern.
    plural: &'static str,
    /// Operands for plural-range resolution.
    ops: Option<Ops>,
    /// The rounded value.
    rounded: Option<Rounded>,
    /// Characters of currency spacing inserted at the end of `mid_pre`.
    spacing: usize,
}

impl Fmt {
    fn flatten(&self) -> Vec<Part> {
        let mut v = vec![];
        for p in [&self.outer_pre, &self.mid_pre, &self.core, &self.inner, &self.mid_suf, &self.outer_suf] {
            v.extend(p.iter().cloned());
        }
        merge(v)
    }
}

/// Is `u` a well-formed (sanctioned simple or "-per-" compound) unit identifier?
fn well_formed_unit(u: &str) -> bool {
    if UNITS.contains(&u) {
        return true;
    }
    match u.split_once("-per-") {
        Some((a, b)) => UNITS.contains(&a) && UNITS.contains(&b),
        None => false,
    }
}

impl NumberFormat {
    /// `new Intl.NumberFormat(locales, options)`.
    pub fn new(locales: &[String], get: Get) -> Result<Self> {
        Self::new_for(locales, get, "Intl.NumberFormat")
    }

    /// As `new`, with V8's error wording for `caller` (e.g. "Number.prototype.toLocaleString").
    pub fn new_for(locales: &[String], get: Get, caller: &str) -> Result<Self> {
        let neg = negotiate(Service::NumberFormat, locales)?;
        get_string_opt(get, "localeMatcher", &["lookup", "best fit"], caller)?;
        let nu_opt = get_string_opt(get, "numberingSystem", &[], caller)?;
        if let Some(n) = &nu_opt {
            if !is_type_sequence(n) {
                return Err(IntlError::range(format!("Invalid numberingSystem : {n}")));
            }
        }
        let (nu, keep_nu) = resolve_nu(&neg, nu_opt.as_deref());
        let locale = build_locale(&neg.data_locale, &keep_nu.iter().map(|v| ("nu", v.clone())).collect::<Vec<_>>());
        // SetNumberFormatUnitOptions
        let style = get_string_opt(get, "style", &["decimal", "percent", "currency", "unit"], caller)?
            .unwrap_or("decimal".into());
        let currency = get_string_opt(get, "currency", &[], caller)?;
        if let Some(c) = &currency {
            if !(c.len() == 3 && c.bytes().all(|b| b.is_ascii_alphabetic())) {
                return Err(IntlError::range(format!("Invalid currency code : {c}")));
            }
        }
        let currency_display =
            get_string_opt(get, "currencyDisplay", &["code", "symbol", "narrowSymbol", "name"], caller)?
                .unwrap_or("symbol".into());
        let currency_sign =
            get_string_opt(get, "currencySign", &["standard", "accounting"], caller)?.unwrap_or("standard".into());
        let unit = get_string_opt(get, "unit", &[], caller)?;
        let ucaller =
            if caller == "Intl.NumberFormat" { "Intl.NumberFormat()".to_string() } else { format!("{caller}()") };
        if let Some(u) = &unit {
            if !well_formed_unit(u) {
                return Err(IntlError::range(format!("Invalid unit argument for {ucaller} '{u}'")));
            }
        }
        let unit_display =
            get_string_opt(get, "unitDisplay", &["short", "narrow", "long"], caller)?.unwrap_or("short".into());
        if style == "currency" && currency.is_none() {
            return Err(IntlError::type_err("Currency code is required with currency style."));
        }
        if style == "unit" && unit.is_none() {
            return Err(IntlError::type_err(format!("Invalid unit argument for {ucaller} ''")));
        }
        let currency = currency.map(|c| c.to_ascii_uppercase());
        let notation = get_string_opt(get, "notation", &["standard", "scientific", "engineering", "compact"], caller)?
            .unwrap_or("standard".into());
        let (mnfd, mxfd) = if style == "currency" && notation == "standard" {
            let d = data::currency_digits(currency.as_deref().unwrap());
            (d, d)
        } else {
            (0, if style == "percent" { 0 } else { 3 })
        };
        let digits = Digits::read(get, mnfd, mxfd, notation == "compact", caller)?;
        let compact_display =
            get_string_opt(get, "compactDisplay", &["short", "long"], caller)?.unwrap_or("short".into());
        let default_grouping = if notation == "compact" { Grouping::Min2 } else { Grouping::Auto };
        let grouping = match get("useGrouping") {
            OptVal::Undefined => default_grouping,
            OptVal::Bool(true) => Grouping::Always,
            v if !opt_to_bool(&v) => Grouping::Off,
            v => match opt_to_string(&v).as_str() {
                "true" | "false" => default_grouping,
                "min2" => Grouping::Min2,
                "auto" => Grouping::Auto,
                "always" => Grouping::Always,
                o => {
                    return Err(IntlError::range(format!(
                        "Value {o} out of range for {caller} options property useGrouping"
                    )))
                }
            },
        };
        let sign_display =
            get_string_opt(get, "signDisplay", &["auto", "never", "always", "exceptZero", "negative"], caller)?
                .unwrap_or("auto".into());
        Ok(NumberFormat {
            locale,
            data_locale: neg.data_locale,
            nu,
            style,
            currency,
            currency_display,
            currency_sign,
            unit,
            unit_display,
            digits,
            grouping,
            notation,
            compact_display,
            sign_display,
        })
    }

    /// `Intl.NumberFormat.supportedLocalesOf(locales)`.
    pub fn supported_locales_of(locales: &[String]) -> Result<Vec<String>> {
        supported_locales(Service::NumberFormat, locales)
    }

    /// `resolvedOptions()` in V8's property order.
    pub fn resolved_options(&self) -> Vec<(String, OptVal)> {
        let mut o = vec![("locale".to_string(), s(&self.locale)), ("numberingSystem".into(), s(&self.nu))];
        o.push(("style".into(), s(&self.style)));
        if self.style == "currency" {
            o.push(("currency".into(), s(self.currency.clone().unwrap())));
            o.push(("currencyDisplay".into(), s(&self.currency_display)));
            o.push(("currencySign".into(), s(&self.currency_sign)));
        }
        if self.style == "unit" {
            o.push(("unit".into(), s(self.unit.clone().unwrap())));
            o.push(("unitDisplay".into(), s(&self.unit_display)));
        }
        self.digits.resolved_digits(&mut o);
        o.push((
            "useGrouping".into(),
            match self.grouping {
                Grouping::Always => s("always"),
                Grouping::Auto => s("auto"),
                Grouping::Min2 => s("min2"),
                Grouping::Off => OptVal::Bool(false),
            },
        ));
        o.push(("notation".into(), s(&self.notation)));
        if self.notation == "compact" {
            o.push(("compactDisplay".into(), s(&self.compact_display)));
        }
        o.push(("signDisplay".into(), s(&self.sign_display)));
        self.digits.resolved_rounding(&mut o);
        o
    }

    /// `format(x)`.
    pub fn format(&self, x: &NumArg) -> Result<String> {
        Ok(join_parts(&self.format_to_parts(x)?))
    }

    /// `formatToParts(x)`.
    pub fn format_to_parts(&self, x: &NumArg) -> Result<Vec<Part>> {
        let v = x.val();
        self.check_icu_limits(&v)?;
        Ok(self.fmt(&v).flatten())
    }

    /// Hook for ICU's internal limits (none emulated; see the module docs).
    fn check_icu_limits(&self, _v: &Val) -> Result<()> {
        Ok(())
    }

    /// The cardinal plural category of `x` as this formatter rounds it.
    pub(crate) fn plural_of(&self, x: f64) -> &'static str {
        match NumArg::Num(x).val() {
            Val::Fin(d) => plural_category(&self.data_locale, false, &operands(&self.digits.round(&d), 0)),
            _ => "other",
        }
    }

    // -- internals -------------------------------------------------------------------------

    /// unit "percent" in short/narrow width behaves as percent style without scaling.
    fn percent_unit(&self) -> bool {
        self.style == "unit"
            && self.unit.as_deref() == Some("percent")
            && self.unit_display != "long"
            && self.notation != "compact"
    }

    /// The unit whose long/short name wraps the number: the unit style's unit, or "percent" for
    /// compact percent formatting (ICU then uses the percent unit's pattern).
    fn outer_unit(&self) -> Option<String> {
        if self.style == "unit" && !self.percent_unit() {
            self.unit.clone()
        } else if self.style == "percent" && self.notation == "compact" {
            Some("percent".into())
        } else {
            None
        }
    }

    fn loc(&self) -> Loc {
        Loc::new(&self.data_locale)
    }

    fn sign_of(&self, neg: bool, zero: bool, nan: bool) -> Sign {
        if nan {
            return if self.sign_display == "always" { Sign::Plus } else { Sign::None };
        }
        match self.sign_display.as_str() {
            "auto" => {
                if neg {
                    Sign::Minus
                } else {
                    Sign::None
                }
            }
            "always" => {
                if neg {
                    Sign::Minus
                } else {
                    Sign::Plus
                }
            }
            "exceptZero" => {
                if zero {
                    Sign::None
                } else if neg {
                    Sign::Minus
                } else {
                    Sign::Plus
                }
            }
            "negative" => {
                if neg && !zero {
                    Sign::Minus
                } else {
                    Sign::None
                }
            }
            _ => Sign::None,
        }
    }

    /// Integer/group/decimal/fraction parts of a rounded value (ASCII digits transliterated).
    fn digit_parts(&self, loc: &Loc, r: &Rounded, pat: &Pat, grouping: bool, currency: bool) -> Vec<Part> {
        let (mut int, frac) = r.dec.to_strings(r.min_frac);
        while int.len() < self.digits.min_int as usize {
            int.insert(0, '0');
        }
        let ns = &self.nu;
        let rcf = if currency { self.region_currency_format(loc) } else { None };
        let (dsym, gsym) = if let Some((_, d, g)) = rcf {
            (d, g)
        } else if currency {
            (
                loc.ns("sym", ns, ".currencyDecimal").unwrap_or(loc.sym(ns, "decimal")),
                loc.ns("sym", ns, ".currencyGroup").unwrap_or(loc.sym(ns, "group")),
            )
        } else {
            (loc.sym(ns, "decimal"), loc.sym(ns, "group"))
        };
        let mgd: usize = loc.get("mgd").and_then(|v| v.parse().ok()).unwrap_or(1);
        let mgd = match self.grouping {
            Grouping::Always => 1,
            Grouping::Auto => mgd,
            Grouping::Min2 => mgd.max(2),
            Grouping::Off => usize::MAX,
        };
        let mut out = vec![];
        let n = int.len();
        if grouping && pat.g1 > 0 && self.grouping != Grouping::Off && n >= pat.g1 + mgd {
            // group boundaries from the right: g1, then g2...
            let mut cuts = vec![n - pat.g1];
            while let Some(&c) = cuts.last() {
                if c > pat.g2 {
                    cuts.push(c - pat.g2);
                } else {
                    break;
                }
            }
            cuts.reverse();
            let mut prev = 0;
            for c in cuts {
                out.push(Part::new("integer", translit_digits(&int[prev..c], ns)));
                out.push(Part::new("group", gsym));
                prev = c;
            }
            out.push(Part::new("integer", translit_digits(&int[prev..], ns)));
        } else {
            out.push(Part::new("integer", translit_digits(&int, ns)));
        }
        if !frac.is_empty() {
            out.push(Part::new("decimal", dsym));
            out.push(Part::new("fraction", translit_digits(&frac, ns)));
        }
        out
    }

    fn currency_symbol(&self, loc: &Loc) -> String {
        let c = self.currency.as_deref().unwrap();
        match self.currency_display.as_str() {
            "code" => c.to_string(),
            "narrowSymbol" => {
                loc.get(&format!("c.{c}.ns")).or_else(|| loc.get(&format!("c.{c}.s"))).unwrap_or(c).to_string()
            }
            _ => loc.get(&format!("c.{c}.s")).unwrap_or(c).to_string(),
        }
    }

    /// Renders affix tokens into parts.
    fn affix_parts(&self, loc: &Loc, toks: &[Tok], cur_sym: &str, compact: bool) -> Vec<Part> {
        let mut out = vec![];
        for t in toks {
            match t {
                Tok::Lit(l) if compact => push_trimmed(&mut out, "compact", l),
                Tok::Lit(l) => out.push(Part::new("literal", l)),
                Tok::Minus => push_sym(&mut out, "minusSign", loc.sym(&self.nu, "minusSign")),
                Tok::Plus => push_sym(&mut out, "plusSign", loc.sym(&self.nu, "plusSign")),
                Tok::Percent => push_sym(
                    &mut out,
                    if self.style == "unit" { "unit" } else { "percentSign" },
                    loc.sym(&self.nu, "percentSign"),
                ),
                Tok::PerMille => push_sym(&mut out, "percentSign", "‰"),
                Tok::Currency => out.push(Part::new("currency", cur_sym)),
                Tok::Approx => out.push(Part::new("approximatelySign", loc.sym(&self.nu, "approximatelySign"))),
            }
        }
        // literal text inside affixes stays literal except for compact affixes
        out
    }

    /// A currency-specific format (pattern, monetary decimal, monetary group): ICU uses the
    /// formatted currency's own entry, else that of the locale region's currency
    /// (DecimalFormatSymbols::setCurrency).
    fn region_currency_format(&self, loc: &Loc) -> Option<(&'static str, &'static str, &'static str)> {
        let get = |code: &str| -> Option<(&'static str, &'static str, &'static str)> {
            Some((
                loc.get(&format!("c.{code}.pat"))?,
                loc.get(&format!("c.{code}.dec"))?,
                loc.get(&format!("c.{code}.grp"))?,
            ))
        };
        if let Some(f) = self.currency.as_deref().and_then(get) {
            return Some(f);
        }
        let region = self.data_locale.split('-').skip(1).find(|s| {
            s.len() == 2 && s.bytes().all(|b| b.is_ascii_uppercase())
                || s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit())
        })?;
        get(data::region_currency(region)?)
    }

    fn base_pattern(&self, loc: &Loc) -> &'static str {
        let ns = &self.nu;
        if self.style == "currency" {
            if let Some((p, _, _)) = self.region_currency_format(loc) {
                return p;
            }
        }
        let p = match self.style.as_str() {
            "percent" if self.notation == "compact" => loc.ns("dec", ns, ""),
            "percent" => loc.ns("pct", ns, ""),
            "currency" if self.currency_display == "name" => loc.ns("dec", ns, ""),
            "unit" if self.percent_unit() => loc.ns("pct", ns, ""),
            "currency" if self.currency_sign == "accounting" => loc.ns("acc", ns, ""),
            "currency" => loc.ns("cur", ns, ""),
            _ => loc.ns("dec", ns, ""),
        };
        p.unwrap_or("#,##0.###")
    }

    /// Formats a value into modifier groups.
    fn fmt(&self, v: &Val) -> Fmt {
        self.fmt_with(v, None, false)
    }

    fn fmt_with(&self, v: &Val, force_plural: Option<&'static str>, approx: bool) -> Fmt {
        let loc = self.loc();
        let ns = self.nu.clone();
        let is_cur = self.style == "currency";
        let cur_name = is_cur && self.currency_display == "name";
        let base = parse_pattern(self.base_pattern(&loc));
        let mut f = Fmt { plural: "other", ..Default::default() };
        let mut pat = base.clone();
        let mut compact_affix = false;
        let mut compact_exp = 0usize;
        let sign;
        match v {
            Val::NaN => {
                f.core = vec![Part::new("nan", loc.sym(&ns, "nan"))];
                sign = self.sign_of(false, false, true);
            }
            Val::Inf(neg) => {
                f.core = vec![Part::new("infinity", loc.sym(&ns, "infinity"))];
                sign = self.sign_of(*neg, false, false);
            }
            Val::Fin(d) => {
                let x = if self.style == "percent" { d.shift(2) } else { d.clone() };
                let r: Rounded;
                match self.notation.as_str() {
                    "scientific" | "engineering" => {
                        let step = if self.notation == "engineering" { 3 } else { 1 };
                        let mut e = if x.is_zero() { 0 } else { x.msd().div_euclid(step) * step };
                        let mut rr = self.digits.round(&x.shift(-e));
                        if !rr.dec.is_zero() && rr.dec.msd() >= step {
                            e += step;
                            rr = self.digits.round(&x.shift(-e));
                        }
                        r = rr;
                        f.core = self.digit_parts(&loc, &r, &pat, false, is_cur);
                        f.inner.push(Part::new("exponentSeparator", loc.sym(&ns, "exponential")));
                        if e < 0 {
                            push_sym(&mut f.inner, "exponentMinusSign", loc.sym(&ns, "minusSign"));
                        }
                        f.inner.push(Part::new("exponentInteger", translit_digits(&e.abs().to_string(), &ns)));
                    }
                    "compact" => {
                        let (rr, cp, cexp) = self.compact(&loc, &x, force_plural);
                        r = rr;
                        if let Some(cp) = cp {
                            pat = cp;
                            compact_affix = true;
                            pat.g1 = base.g1;
                            pat.g2 = base.g2;
                            compact_exp = cexp;
                        }
                        f.core = self.digit_parts(&loc, &r, &pat, true, is_cur);
                    }
                    _ => {
                        r = self.digits.round(&x);
                        f.core = self.digit_parts(&loc, &r, &pat, true, is_cur);
                    }
                }
                sign = self.sign_of(r.dec.neg, r.dec.is_zero(), false);
                let ops = if compact_exp > 0 {
                    let full = Rounded {
                        dec: r.dec.shift(compact_exp as i32),
                        min_frac: r.min_frac.saturating_sub(compact_exp),
                        mag: r.mag,
                    };
                    operands(&full, compact_exp)
                } else {
                    operands(&r, 0)
                };
                f.plural = plural_category(&self.data_locale, false, &ops);
                f.ops = Some(ops);
                f.rounded = Some(r);
            }
        }
        if let Some(p) = force_plural {
            f.plural = p;
        }
        let sign = match (approx, sign) {
            (false, s) => s,
            (true, Sign::Minus) => Sign::ApproxMinus,
            (true, Sign::Plus) => Sign::ApproxPlus,
            (true, _) => Sign::Approx,
        };
        if !pat.has_num {
            f.core.clear();
        }
        // middle modifier: pattern affixes
        let cur_sym = if is_cur { self.currency_symbol(&loc) } else { String::new() };
        let (mut pre, mut suf) = pat.affixes(sign);
        if compact_affix && is_cur && !cur_name && !pre.contains(&Tok::Currency) && !suf.contains(&Tok::Currency) {
            // compact decimal pattern used for currency: wrap with the currency pattern's affixes
            let (bp, bs) = base.affixes(Sign::None);
            pre = [bp, pre].concat();
            suf = [suf, bs].concat();
        }
        let compact_lit = compact_affix;
        // compact affixes: literal text is "compact" (except whitespace); others normal
        f.mid_pre = self.affix_parts(&loc, &pre, &cur_sym, compact_lit);
        f.mid_suf = self.affix_parts(&loc, &suf, &cur_sym, compact_lit);
        if compact_affix {
            // percent / currency literal text in a compact pattern is not compact text
            for p in f.mid_pre.iter_mut().chain(f.mid_suf.iter_mut()) {
                if p.typ == "compact" && p.value.chars().all(|c| c == '%') {
                    p.typ = "percentSign".into();
                }
            }
        }
        // currency spacing
        if is_cur && !cur_name {
            let insert = loc.ns("csp", &ns, ".beforeCurrency").and_then(|v| v.split('\x1f').nth(2)).unwrap_or("\u{a0}");
            let is_digit = |c: Option<char>| {
                use icu::properties::props::GeneralCategory;
                c.map(|c| {
                    icu::properties::CodePointMapData::<GeneralCategory>::new().get(c) == GeneralCategory::DecimalNumber
                })
                .unwrap_or(false)
            };
            let first_digit = is_digit(f.core.first().and_then(|p| p.value.chars().next()));
            let last_digit = is_digit(f.core.last().and_then(|p| p.value.chars().last())) && f.inner.is_empty();
            if let Some(l) = f.mid_pre.last() {
                if l.typ == "currency" && first_digit {
                    if let Some(c) = l.value.chars().last() {
                        if !is_sym_or_sep(c) {
                            f.mid_pre.push(Part::new("literal", insert));
                            f.spacing = insert.chars().count();
                        }
                    }
                }
            }
            if let Some(l) = f.mid_suf.first() {
                if l.typ == "currency" && last_digit {
                    if let Some(c) = l.value.chars().next() {
                        if !is_sym_or_sep(c) {
                            f.mid_suf.insert(0, Part::new("literal", insert));
                        }
                    }
                }
            }
        }
        // outer modifier
        if cur_name {
            let c = self.currency.as_deref().unwrap();
            let name = loc
                .get(&format!("c.{c}.{}", f.plural))
                .or_else(|| loc.get(&format!("c.{c}.other")))
                .or_else(|| loc.get(&format!("c.{c}.n")))
                .unwrap_or(c);
            let p = loc
                .ns("cup", &ns, &format!(".{}", f.plural))
                .or_else(|| loc.ns("cup", &ns, ".other"))
                .unwrap_or("{0} {1}");
            self.outer(&mut f, p, Some(name), "currency");
        } else if self.outer_unit().is_some() {
            self.unit_outer(&loc, &mut f);
        }
        f
    }

    /// Applies an outer pattern "{0} {1}" around the middle/core parts.
    fn outer(&self, f: &mut Fmt, pat: &str, one: Option<&str>, typ: &str) {
        if !pat.contains("{0}") {
            // e.g. Arabic singular/dual unit names: the number is not shown
            f.mid_pre.clear();
            f.core.clear();
            f.inner.clear();
            f.mid_suf.clear();
        }
        let (a, b) = pat.split_once("{0}").unwrap_or((pat, ""));
        let render = |s: &str, out: &mut Vec<Part>| {
            if let Some(n) = one {
                let mut rest = s;
                while let Some(i) = rest.find("{1}") {
                    out.push(Part::new("literal", &rest[..i]));
                    out.push(Part::new(typ, n));
                    rest = &rest[i + 3..];
                }
                out.push(Part::new("literal", rest));
            } else {
                push_trimmed(out, typ, s);
            }
        };
        let mut pre = vec![];
        render(a, &mut pre);
        let mut suf = vec![];
        render(b, &mut suf);
        f.outer_pre = pre;
        f.outer_suf = suf;
    }

    fn unit_pattern(&self, loc: &Loc, unit: &str, count: &str) -> Option<&'static str> {
        let ws: &[&str] = match self.unit_display.as_str() {
            "long" => &["l", "s"],
            "narrow" => &["n", "s", "l"],
            _ => &["s", "l"],
        };
        for w in ws {
            if let Some(p) =
                loc.get(&format!("u.{w}.{unit}.{count}")).or_else(|| loc.get(&format!("u.{w}.{unit}.other")))
            {
                return Some(p);
            }
        }
        None
    }

    fn unit_key(&self, loc: &Loc, unit: &str, key: &str) -> Option<&'static str> {
        let ws: &[&str] = match self.unit_display.as_str() {
            "long" => &["l", "s"],
            "narrow" => &["n", "s", "l"],
            _ => &["s", "l"],
        };
        ws.iter().find_map(|w| loc.get(&format!("u.{w}.{unit}.{key}")))
    }

    fn unit_outer(&self, loc: &Loc, f: &mut Fmt) {
        let unit = self.outer_unit().unwrap();
        let count = f.plural;
        if let Some(p) = self.unit_pattern(loc, &unit, count) {
            self.outer(f, p, None, "unit");
            return;
        }
        if let Some((a, b)) = unit.split_once("-per-") {
            let num = self.unit_pattern(loc, a, count).unwrap_or("{0}");
            let full = if let Some(pp) = self.unit_key(loc, b, "per") {
                pp.replace("{0}", num)
            } else {
                let den = self.unit_pattern(loc, b, "one").unwrap_or("{0}");
                let den = den.replace("{0}", "");
                let den = den.trim_matches(|c: char| c.is_whitespace() || c == '\u{a0}' || c == '\u{202f}');
                let w = match self.unit_display.as_str() {
                    "long" => "l",
                    "narrow" => "n",
                    _ => "s",
                };
                let per = loc.get(&format!("u.{w}.per")).or_else(|| loc.get("u.s.per"));
                per.unwrap_or("{0}/{1}").replace("{0}", num).replace("{1}", den)
            };
            self.outer(f, &full, None, "unit");
        }
    }

    /// Compact rounding: (rounded scaled value, compact pattern, exponent).
    fn compact(&self, loc: &Loc, x: &Dec, _force: Option<&str>) -> (Rounded, Option<Pat>, usize) {
        let ns = &self.nu;
        let is_cur = self.style == "currency" && self.currency_display != "name";
        let key = if is_cur {
            "cc"
        } else if self.compact_display == "long" {
            "cdl"
        } else {
            "cds"
        };
        let maxmag = (3..=30).rev().find(|m| loc.ns(key, ns, &format!(".{m}.other")).is_some()).unwrap_or(14);
        let lookup = |mag: i32, count: &str| -> Option<&'static str> {
            let m = mag.min(maxmag);
            let k = |key: &str| {
                loc.ns(key, ns, &format!(".{m}.{count}")).or_else(|| loc.ns(key, ns, &format!(".{m}.other")))
            };
            let r = k(key);
            if r.is_none() && key == "cdl" {
                return k("cds");
            }
            r
        };
        let mut mag = if x.is_zero() { 0 } else { x.msd() };
        for _ in 0..2 {
            let probe = lookup(mag, "other");
            let zeros = probe.filter(|p| *p != "0").map(|p| parse_pattern(p).zeros).unwrap_or(0);
            let div = if probe.is_none() || zeros == 0 { 0 } else { mag.min(maxmag) - (zeros as i32 - 1) };
            let r = self.digits.round(&x.shift(-div));
            let newmag = if r.dec.is_zero() { 0 } else { r.dec.msd() + div };
            if newmag != mag && newmag > mag {
                mag = newmag;
                continue;
            }
            if div == 0 {
                return (r, None, 0);
            }
            let ops = operands(&r, 0);
            let cat = plural_category(&self.data_locale, false, &ops);
            let exact_one = r.dec.digits == [1] && r.dec.exp == 0 && r.min_frac == 0;
            let p = exact_one
                .then(|| lookup(mag, "1").filter(|p| !p.contains('0')))
                .flatten()
                .unwrap_or_else(|| lookup(mag, cat).unwrap());
            return (r, Some(parse_pattern(p)), div as usize);
        }
        (self.digits.round(x), None, 0)
    }

    // -- ranges ----------------------------------------------------------------------------

    /// `formatRange(x, y)`.
    pub fn format_range(&self, x: &NumArg, y: &NumArg) -> Result<String> {
        Ok(join_parts(&self.format_range_to_parts(x, y)?))
    }

    /// `formatRangeToParts(x, y)` (parts carry ("source", "startRange"|"endRange"|"shared")).
    pub fn format_range_to_parts(&self, x: &NumArg, y: &NumArg) -> Result<Vec<Part>> {
        let (a, b) = (x.val(), y.val());
        self.check_icu_limits(&a)?;
        self.check_icu_limits(&b)?;
        if a == Val::NaN {
            return Err(IntlError::range(format!("Invalid start : {}", arg_str(x))));
        }
        if b == Val::NaN {
            return Err(IntlError::range(format!("Invalid end : {}", arg_str(y))));
        }
        let loc = self.loc();
        let f1 = self.fmt(&a);
        let f2 = self.fmt(&b);
        let shared = |v: &[Part]| -> Vec<Part> { v.iter().map(|p| src(p, "shared")).collect() };
        if f1.flatten() == f2.flatten() {
            let ff = self.fmt_with(&a, None, true);
            return Ok(ff.flatten().iter().map(|p| src(p, "shared")).collect());
        }
        let collapse_outer = (self.outer_unit().is_some()
            || (self.style == "currency" && self.currency_display == "name"))
            && f1.outer_pre.is_empty() == f2.outer_pre.is_empty();
        let (f1, f2) = if collapse_outer {
            // re-render with the plural of the range
            let cat = match (&f1.ops, &f2.ops) {
                (Some(o1), Some(o2)) => data::plural_range(
                    &self.data_locale,
                    plural_category(&self.data_locale, false, o1),
                    plural_category(&self.data_locale, false, o2),
                ),
                _ => "other",
            };
            (self.fmt_with(&a, Some(cat), false), self.fmt_with(&b, Some(cat), false))
        } else {
            (f1, f2)
        };
        let collapse_outer = collapse_outer && f1.outer_pre == f2.outer_pre && f1.outer_suf == f2.outer_suf;
        if collapse_outer && f1.core.is_empty() && f2.core.is_empty() {
            // the range's plural form has no number placeholder (e.g. Danish "mil pr. gallon")
            let v: Vec<Part> = f1.outer_pre.iter().chain(f1.outer_suf.iter()).cloned().collect();
            return Ok(merge(v).iter().map(|p| src(p, "shared")).collect());
        }
        let mid_eq = f1.mid_pre == f2.mid_pre && f1.mid_suf == f2.mid_suf;
        let cp = |v: &[Part]| v.iter().map(|p| p.value.chars().count()).sum::<usize>();
        let has_outer = self.outer_unit().is_some() || self.style == "currency" && self.currency_display == "name";
        let collapse_mid = collapse_outer || !has_outer;
        let collapse_mid = collapse_mid && mid_eq && cp(&f1.mid_pre) + cp(&f1.mid_suf) > 1;
        let repeat_inner = cp(&f1.inner) > 0;
        let repeat_mid = !collapse_mid && cp(&f1.mid_pre) + cp(&f1.mid_suf) > 0;
        let repeat_outer = !collapse_outer && cp(&f1.outer_pre) + cp(&f1.outer_suf) > 0;
        let range = loc.ns("range", &self.nu, "").unwrap_or("{0}–{1}");
        let (r0, rest) = range.split_once("{0}").unwrap_or(("", "–{1}"));
        let (sep, r1) = rest.split_once("{1}").unwrap_or((rest, ""));
        let mut sep = sep.to_string();
        if repeat_inner || repeat_mid || repeat_outer {
            // ICU's PatternProps white space (no-break spaces do not count)
            let ws =
                |c: char| matches!(c, '\t'..='\r' | ' ' | '\u{85}' | '\u{200e}' | '\u{200f}' | '\u{2028}' | '\u{2029}');
            if !sep.starts_with(ws) {
                sep.insert(0, ' ');
            }
            if !sep.ends_with(ws) {
                sep.push(' ');
            }
        }
        let mut out: Vec<Part> = vec![];
        let side = |f: &Fmt, mid: bool, outer: bool, s: &str, out: &mut Vec<Part>| {
            let mut v = vec![];
            if outer {
                v.extend(f.outer_pre.iter().cloned());
            }
            if mid {
                v.extend(f.mid_pre.iter().cloned());
            }
            v.extend(f.core.iter().cloned());
            v.extend(f.inner.iter().cloned());
            if mid {
                v.extend(f.mid_suf.iter().cloned());
            }
            if outer {
                v.extend(f.outer_suf.iter().cloned());
            }
            out.extend(merge(v).iter().map(|p| src(p, s)));
        };
        // collapsed modifiers: middle prefix before the outer prefix, suffixes in natural order (as ICU)
        if collapse_mid {
            out.extend(shared(&f1.mid_pre));
        }
        if collapse_outer {
            out.extend(shared(&f1.outer_pre));
        }
        if !r0.is_empty() {
            out.push(Part::with("literal", r0, "source", "shared"));
        }
        side(&f1, !collapse_mid, !collapse_outer, "startRange", &mut out);
        out.push(Part::with("literal", sep, "source", "shared"));
        side(&f2, !collapse_mid, !collapse_outer, "endRange", &mut out);
        if !r1.is_empty() {
            out.push(Part::with("literal", r1, "source", "shared"));
        }
        if collapse_mid {
            out.extend(shared(&f1.mid_suf));
        }
        if collapse_outer {
            out.extend(shared(&f1.outer_suf));
        }
        // V8 derives each part's source from ICU's span positions; those ignore the currency
        // spacing inserted into a collapsed prefix, and literal runs are merged first.
        let shift = if collapse_mid { f1.spacing } else { 0 };
        let mut pos = 0usize;
        let (mut s0, mut s1, mut e0, mut e1) = (usize::MAX, 0, usize::MAX, 0);
        for p in &out {
            let n = p.value.chars().count();
            match p.extra.as_ref().map(|x| x.1.as_str()) {
                Some("startRange") => {
                    s0 = s0.min(pos);
                    s1 = pos + n;
                }
                Some("endRange") => {
                    e0 = e0.min(pos);
                    e1 = pos + n;
                }
                _ => {}
            }
            pos += n;
        }
        let (s0, s1, e0, e1) =
            (s0.saturating_sub(shift), s1.saturating_sub(shift), e0.saturating_sub(shift), e1.saturating_sub(shift));
        let mut flat: Vec<Part> = vec![];
        for p in out {
            if p.value.is_empty() {
                continue;
            }
            match flat.last_mut() {
                Some(l) if l.typ == "literal" && p.typ == "literal" => l.value.push_str(&p.value),
                _ => flat.push(Part::new(p.typ, p.value)),
            }
        }
        let mut pos = 0usize;
        let mut res = vec![];
        for p in flat {
            let n = p.value.chars().count();
            let src = if pos >= s0 && pos + n <= s1 {
                "startRange"
            } else if pos >= e0 && pos + n <= e1 {
                "endRange"
            } else {
                "shared"
            };
            pos += n;
            res.push(Part::with(p.typ, p.value, "source", src));
        }
        Ok(res)
    }
}

fn src(p: &Part, s: &str) -> Part {
    Part::with(p.typ.clone(), p.value.clone(), "source", s)
}

fn arg_str(x: &NumArg) -> String {
    match x {
        NumArg::Num(n) => js_number_to_string(*n),
        NumArg::BigInt(b) => b.clone(),
        NumArg::Str(s) => s.clone(),
    }
}

/// Resolves the numbering system: (value, keyword to keep in the locale).
pub(crate) fn resolve_nu(neg: &locale::Negotiated, opt: Option<&str>) -> (String, Option<String>) {
    let ok = |n: &str| NUMBERING_SYSTEMS.contains(&n);
    let ext = neg.kw("nu").filter(|n| ok(n));
    match opt {
        Some(o) if ok(o) => {
            let keep = ext.filter(|e| e == o);
            (o.to_string(), keep)
        }
        _ => match ext {
            Some(e) => (e.clone(), Some(e)),
            None => (default_nu(&neg.data_locale).to_string(), None),
        },
    }
}

/// `Intl.supportedValuesOf("currency")`.
pub(crate) fn supported_currencies() -> Vec<String> {
    include_str!("data/num_supp.txt")
        .lines()
        .find_map(|l| l.strip_prefix("cur "))
        .map(|l| l.split(' ').map(String::from).collect())
        .unwrap_or_default()
}

/// `Number.prototype.toLocaleString(locales, options)`.
pub fn number_to_locale_string(x: f64, locales: &[String], get: Get) -> Result<String> {
    NumberFormat::new_for(locales, get, "Number.prototype.toLocaleString")?.format(&NumArg::Num(x))
}

/// `BigInt.prototype.toLocaleString(locales, options)` (`digits`: decimal, maybe with '-').
pub fn bigint_to_locale_string(digits: &str, locales: &[String], get: Get) -> Result<String> {
    NumberFormat::new_for(locales, get, "BigInt.prototype.toLocaleString")?.format(&NumArg::BigInt(digits.into()))
}
