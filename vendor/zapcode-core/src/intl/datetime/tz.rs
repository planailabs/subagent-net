//! Time zones: V8's ID canonicalisation, offsets from jiff's bundled tzdb (2026a), and ICU's
//! time zone display names (specific, generic, localized GMT) from CLDR data.

use super::data::{sup, Loc, SEP};
use std::cell::RefCell;
use std::collections::HashMap;

/// V8's `CanonicalizeTimeZoneID` + validity check. Returns the ICU zone ID (custom "GMT+05:30"
/// for offsets) or None when invalid.
pub(crate) fn resolve_time_zone(input: &str) -> Option<String> {
    if let Some(off) = offset_zone(input) {
        return Some(off);
    }
    let c = canonicalize_case(input)?;
    let s = sup();
    s.tz_ids.get(c.as_str()).map(|v| v.to_string())
}

/// The ID resolvedOptions().timeZone reports.
pub(crate) fn display_id(id: &str) -> String {
    match id.strip_prefix("GMT") {
        Some(rest) if !rest.is_empty() => rest.to_string(),
        _ => id.to_string(),
    }
}

fn offset_zone(input: &str) -> Option<String> {
    let ch: Vec<char> = input.chars().collect();
    if ch.len() < 3 {
        return None;
    }
    let sign = match ch[0] {
        '+' => '+',
        '-' | '\u{2212}' => '-',
        _ => return None,
    };
    let (h0, h1) = (ch[1], ch[2]);
    if !((('0'..='1').contains(&h0) && h1.is_ascii_digit()) || (h0 == '2' && ('0'..='3').contains(&h1))) {
        return None;
    }
    let hh: i32 = format!("{h0}{h1}").parse().ok()?;
    let mut mm = 0;
    if ch.len() > 3 {
        let mut p = 3;
        if ch[p] == ':' {
            p += 1;
        }
        if ch.len() - p != 2 {
            return None;
        }
        let (m0, m1) = (ch[p], ch[p + 1]);
        if !(('0'..='5').contains(&m0) && m1.is_ascii_digit()) {
            return None;
        }
        mm = format!("{m0}{m1}").parse().ok()?;
    }
    let sign = if hh == 0 && mm == 0 { '+' } else { sign };
    Some(format!("GMT{sign}{hh:02}:{mm:02}"))
}

fn title_case(input: &str) -> Option<String> {
    let mut out = String::new();
    let mut wl = 0;
    for ch in input.chars() {
        if ch.is_ascii_alphabetic() {
            out.push(if wl == 0 { ch.to_ascii_uppercase() } else { ch.to_ascii_lowercase() });
            wl += 1;
        } else if ch == '_' || ch == '-' || ch == '/' {
            if wl == 2 {
                let n = out.len();
                let sub = &out[n - 2..];
                if sub == "Of" || sub == "Es" || sub == "Au" {
                    let lower = sub.to_ascii_lowercase();
                    out.replace_range(n - 2..n - 1, &lower[..1]);
                }
            }
            out.push(ch);
            wl = 0;
        } else {
            return None;
        }
    }
    Some(out)
}

fn canonicalize_case(input: &str) -> Option<String> {
    let upper = input.to_ascii_uppercase();
    let b = upper.as_bytes();
    if upper.len() == 3 {
        if upper == "GMT" {
            return Some("UTC".into());
        }
        return Some(upper);
    } else if upper.len() == 7 && b[3].is_ascii_digit() {
        return Some(upper);
    } else if upper.len() > 3 {
        if upper.starts_with("ETC") {
            if upper == "ETC/UTC" || upper == "ETC/GMT" || upper == "ETC/UCT" {
                return Some("UTC".into());
            }
            if upper.starts_with("ETC/GMT") {
                let c: Vec<char> = input.chars().collect();
                let r = match c.len() {
                    8 if c[7] == '0' => Some("Etc/GMT0".to_string()),
                    9 if (c[7] == '+' || c[7] == '-') && c[8].is_ascii_digit() => Some(format!("Etc/GMT{}{}", c[7], c[8])),
                    10 if (c[7] == '+' || c[7] == '-') && c[8] == '1' && ('0'..='4').contains(&c[9]) => {
                        Some(format!("Etc/GMT{}{}{}", c[7], c[8], c[9]))
                    }
                    _ => None,
                };
                return r;
            }
        } else if upper.starts_with("GMT") {
            if upper == "GMT0" || upper == "GMT+0" || upper == "GMT-0" {
                return Some("UTC".into());
            }
        } else if upper.starts_with("US/") {
            let mut t = title_case(input)?;
            if t.len() >= 2 {
                t.replace_range(1..2, "S");
            }
            return Some(t);
        } else if upper.starts_with("SYSTEMV/") {
            return Some(format!("SystemV/{}", &upper[8..]));
        }
    }
    const SPECIAL: &[&str] = &[
        "America/Argentina/ComodRivadavia", "America/Knox_IN", "Antarctica/DumontDUrville", "Antarctica/McMurdo",
        "Australia/ACT", "Australia/LHI", "Australia/NSW", "Brazil/DeNoronha", "Chile/EasterIsland", "GB", "GB-Eire",
        "Mexico/BajaNorte", "Mexico/BajaSur", "NZ", "NZ-CHAT", "W-SU",
    ];
    if let Some(s) = SPECIAL.iter().find(|s| s.to_ascii_uppercase() == upper) {
        return Some(s.to_string());
    }
    title_case(input)
}

/// `Intl.supportedValuesOf("timeZone")`.
pub(crate) fn supported() -> Vec<String> {
    sup().tz_supported.iter().map(|s| s.to_string()).collect()
}

// ---------------------------------------------------------------------------------------------
// Offsets

thread_local! {
    static ZONES: RefCell<HashMap<String, Option<jiff::tz::TimeZone>>> = RefCell::new(HashMap::new());
}

fn jiff_zone(id: &str) -> Option<jiff::tz::TimeZone> {
    ZONES.with(|z| {
        z.borrow_mut()
            .entry(id.to_string())
            .or_insert_with(|| {
                let name = match id {
                    "UTC" => "Etc/UTC",
                    other => other,
                };
                jiff::tz::db().get(name).ok()
            })
            .clone()
    })
}

fn clamp_ts(t_ms: f64) -> jiff::Timestamp {
    let min = jiff::Timestamp::MIN.as_millisecond() + 86_400_000;
    let max = jiff::Timestamp::MAX.as_millisecond() - 86_400_000;
    let t = (t_ms as i64).clamp(min, max);
    jiff::Timestamp::from_millisecond(t).unwrap()
}

/// Offset information of a zone at an instant: (raw offset ms, dst savings ms).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OffsetInfo {
    pub raw: i64,
    pub dst: i64,
}

impl OffsetInfo {
    pub fn total(self) -> i64 {
        self.raw + self.dst
    }
}

fn info_at(z: &jiff::tz::TimeZone, _id: &str, ts: jiff::Timestamp) -> OffsetInfo {
    let oi = z.to_offset_info(ts);
    let total = oi.offset().seconds() as i64 * 1000;
    let is_dst = oi.dst().is_dst();
    if is_dst {
        OffsetInfo { raw: total - 3_600_000, dst: 3_600_000 }
    } else {
        OffsetInfo { raw: total, dst: 0 }
    }
}

/// The offset of zone `id` at epoch ms `t`.
pub(crate) fn offset_at(id: &str, t: f64) -> OffsetInfo {
    if let Some(rest) = id.strip_prefix("GMT") {
        if rest.len() == 6 {
            let sign = if rest.starts_with('-') { -1 } else { 1 };
            let h: i64 = rest[1..3].parse().unwrap_or(0);
            let m: i64 = rest[4..6].parse().unwrap_or(0);
            return OffsetInfo { raw: sign * (h * 3_600_000 + m * 60_000), dst: 0 };
        }
    }
    match jiff_zone(id) {
        Some(z) => info_at(&z, id, clamp_ts(t)),
        None => OffsetInfo { raw: 0, dst: 0 },
    }
}

/// Whether DST was in effect within 184 days around `t` (ICU's kDstCheckRange rule).
fn dst_nearby(id: &str, t: f64) -> bool {
    const RANGE: i64 = 184 * 86_400_000;
    let Some(z) = jiff_zone(id) else { return false };
    let ts = clamp_ts(t);
    let tm = ts.as_millisecond();
    if let Some(tr) = z.preceding(ts).next() {
        let at = tr.timestamp().as_millisecond();
        if tm - at < RANGE {
            let before = info_at(&z, id, jiff::Timestamp::from_millisecond(at - 1).unwrap_or(ts));
            if before.dst != 0 {
                return true;
            }
        }
    }
    if let Some(tr) = z.following(ts).next() {
        let at = tr.timestamp().as_millisecond();
        if at - tm < RANGE {
            let after = info_at(&z, id, tr.timestamp());
            if after.dst != 0 {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------------------------
// Names

/// Name slots in "ZN|"/"MZ|" values.
#[derive(Clone, Copy)]
pub(crate) enum NameType {
    LongGeneric = 0,
    LongStandard = 1,
    LongDaylight = 2,
    ShortGeneric = 3,
    ShortStandard = 4,
    ShortDaylight = 5,
}

fn slot(v: Option<&'static str>, t: NameType) -> Option<&'static str> {
    let s = v?.split(SEP).nth(t as usize)?;
    (!s.is_empty()).then_some(s)
}

fn metazone_at(id: &str, t: f64) -> Option<&'static str> {
    let us = sup().mz_usage.get(id)?;
    let tm = t as i64;
    us.iter().find(|(_, f, to)| tm >= *f && tm < *to).map(|(m, _, _)| *m)
}

/// TimeZoneNames::getDisplayName (zone-specific name first, then the metazone's).
fn display_name(loc: Loc, id: &str, t: NameType, at: f64) -> Option<&'static str> {
    if let Some(n) = slot(loc.zone("ZN", id), t) {
        return Some(n);
    }
    let mz = metazone_at(id, at)?;
    slot(loc.metazone(mz), t)
}

fn exemplar_city(loc: Loc, id: &str) -> Option<String> {
    if let Some(c) = loc.zone("ZC", id) {
        return Some(c.to_string());
    }
    if id.starts_with("Etc/") || id.starts_with("SystemV/") || !id.contains('/') {
        return None;
    }
    let last = id.rsplit('/').next()?;
    Some(last.replace('_', " "))
}

fn region_name(loc: Loc, r: &str) -> Option<&'static str> {
    loc.get(&format!("T|{r}"))
}

fn region_format(loc: Loc, x: &str) -> String {
    loc.get("Z|regionFormat").unwrap_or("{0}").replace("{0}", x)
}

/// The locale's region for golden-zone lookups ("001" when unknown).
fn golden(mz: &str, region: &str) -> Option<&'static str> {
    let s = sup();
    s.map_zone.get(&(mz, region)).or_else(|| s.map_zone.get(&(mz, "001"))).copied()
}

fn generic_location(loc: Loc, id: &str) -> Option<String> {
    let s = sup();
    let country = s.zone_region.get(id)?;
    let primary = s.region_zone_count.get(country).copied().unwrap_or(0) == 1
        || s.primary_zones.get(country).map(|z| *z == id).unwrap_or(false);
    if primary {
        let n = region_name(loc, country)?;
        Some(region_format(loc, n))
    } else {
        let c = exemplar_city(loc, id)?;
        Some(region_format(loc, &c))
    }
}

fn partial_location(loc: Loc, id: &str, mz: &str, mz_name: &str) -> String {
    let s = sup();
    let location = match s.zone_region.get(id) {
        Some(country) => {
            if s.map_zone.get(&(mz, *country)).map(|z| *z == id).unwrap_or(false) {
                region_name(loc, country).map(|x| x.to_string()).unwrap_or_default()
            } else {
                exemplar_city(loc, id).unwrap_or_default()
            }
        }
        None => exemplar_city(loc, id).unwrap_or_else(|| id.to_string()),
    };
    loc.get("Z|fallbackFormat").unwrap_or("{1} ({0})").replace("{0}", &location).replace("{1}", mz_name)
}

fn generic_non_location(loc: Loc, id: &str, long: bool, at: f64, region: &str) -> Option<String> {
    let gt = if long { NameType::LongGeneric } else { NameType::ShortGeneric };
    if let Some(n) = slot(loc.zone("ZN", id), gt) {
        return Some(n.to_string());
    }
    let mz = metazone_at(id, at)?;
    let off = offset_at(id, at);
    let mut name: Option<String> = None;
    if off.dst == 0 && !dst_nearby(id, at) {
        let st = if long { NameType::LongStandard } else { NameType::ShortStandard };
        if let Some(std) = display_name(loc, id, st, at) {
            let gen = slot(loc.metazone(mz), gt);
            if gen.map(|g| g.to_lowercase() != std.to_lowercase()).unwrap_or(true) {
                name = Some(std.to_string());
            }
        }
    }
    if name.is_none() {
        if let Some(mz_name) = slot(loc.metazone(mz), gt) {
            match golden(mz, region) {
                Some(g) if g != id => {
                    let local = at + off.total() as f64;
                    let go = offset_at(g, local);
                    // wall time check as ICU does (approximation of getOffset(local=true))
                    let go = if go.total() != offset_at(g, at).total() { offset_at(g, local - go.total() as f64) } else { go };
                    if go.raw != off.raw || go.dst != off.dst {
                        name = Some(partial_location(loc, id, mz, mz_name));
                    } else {
                        name = Some(mz_name.to_string());
                    }
                }
                _ => name = Some(mz_name.to_string()),
            }
        }
    }
    name
}

/// Localized GMT format ("GMT+5:30" short, "GMT+05:30" long), digits of `digits`.
pub(crate) fn localized_gmt(loc: Loc, offset_ms: i64, short: bool, digits: &[char; 10]) -> String {
    let gmt = loc.get("Z|gmtFormat").unwrap_or("GMT{0}");
    let hf = loc.get("Z|hourFormat").unwrap_or("+HH:mm;-HH:mm");
    let (pos, neg) = hf.split_once(';').unwrap_or((hf, hf));
    let negative = offset_ms < 0;
    let o = offset_ms.abs();
    let h = o / 3_600_000;
    let m = (o % 3_600_000) / 60_000;
    let s = (o % 60_000) / 1000;
    let pat = if negative { neg } else { pos };
    let dig = |n: i64, w: usize| -> String {
        let t = format!("{n:0w$}");
        t.chars().map(|c| digits[(c as u8 - b'0') as usize]).collect()
    };
    // pattern items: text, H/HH, mm (seconds appended after minutes when needed)
    let mut out = String::new();
    let chars: Vec<char> = pat.chars().collect();
    let mut i = 0;
    let with_minutes = s != 0 || m != 0 || !short;
    while i < chars.len() {
        let c = chars[i];
        if c == 'H' {
            while i < chars.len() && chars[i] == 'H' {
                i += 1;
            }
            out.push_str(&dig(h, if short { 1 } else { 2 }));
            continue;
        }
        if c == 'm' {
            while i < chars.len() && chars[i] == 'm' {
                i += 1;
            }
            if with_minutes {
                out.push_str(&dig(m, 2));
                if s != 0 {
                    // ICU expands "+HH:mm" to "+HH:mm:ss" with the same separator
                    let sep = pat.chars().skip_while(|c| *c != 'H').skip_while(|c| *c == 'H').next().unwrap_or(':');
                    out.push(sep);
                    out.push_str(&dig(s, 2));
                }
            }
            continue;
        }
        // separator before minutes is dropped when minutes are not shown
        if !with_minutes && chars.get(i + 1) == Some(&'m') {
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    gmt.replace("{0}", &out)
}

/// The time zone context of a formatter.
pub(crate) struct TzCtx<'a> {
    pub id: &'a str,
    pub loc: Loc,
    pub region: &'a str,
    pub digits: [char; 10],
}

impl TzCtx<'_> {
    /// Formats a zone field ('z', 'O', 'v', ...) of `count` letters at instant `t`.
    pub fn format(&self, ch: char, count: usize, t: f64) -> String {
        let off = offset_at(self.id, t);
        let custom = self.id.starts_with("GMT");
        let canonical = if custom { None } else { Some(self.id) };
        let name: Option<String> = match (ch, count) {
            ('z', 1..=3) => canonical.and_then(|id| {
                display_name(self.loc, id, if off.dst != 0 { NameType::ShortDaylight } else { NameType::ShortStandard }, t)
                    .map(|s| s.to_string())
            }),
            ('z', _) => canonical.and_then(|id| {
                display_name(self.loc, id, if off.dst != 0 { NameType::LongDaylight } else { NameType::LongStandard }, t)
                    .map(|s| s.to_string())
            }),
            ('v', 1) => canonical.and_then(|id| {
                generic_non_location(self.loc, id, false, t, self.region).or_else(|| generic_location(self.loc, id))
            }),
            ('v', 4) => canonical.and_then(|id| {
                generic_non_location(self.loc, id, true, t, self.region).or_else(|| generic_location(self.loc, id))
            }),
            ('V', 4) => canonical.and_then(|id| generic_location(self.loc, id)),
            _ => None,
        };
        if let Some(n) = name {
            return n;
        }
        let short = matches!((ch, count), ('z', 1..=3) | ('v', 1) | ('O', 1));
        localized_gmt(self.loc, off.total(), short, &self.digits)
    }
}
