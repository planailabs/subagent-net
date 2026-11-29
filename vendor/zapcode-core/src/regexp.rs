//! JavaScript `RegExp` as node v22 (V8 12.4) behaves, on top of the `regress` engine.
//!
//! * [`RegExp::new`] parses the pattern with a re-implementation of V8's regexp parser
//!   (same grammar, same Annex B leniencies without `u`/`v`, same error messages in the
//!   same order) and translates it into a normalised pattern that `regress` compiles:
//!   every literal is spelled out, octal/identity escapes are resolved, named groups
//!   become plain groups (the names are kept here), named back-references become numbered
//!   ones. `regress` then provides the matching (backtracking, lookbehind, Unicode case
//!   folding and properties). Where regress and V8 differ the translation compensates:
//!   case-insensitive matching without `u` uses V8's Canonicalize (computed here, literals
//!   and classes are expanded inside a `(?-i:…)`), `\w`/`\W` inside `/iu` classes, string
//!   properties and `\q{}` with `v`, sticky matching, V8's unit-by-unit search with `u`
//!   (empty matches between the halves of a surrogate pair), and its step back into a pair.
//! * Strings are UTF-16 code units throughout ([`to_units`], [`from_units`]); every index
//!   taken or returned is a UTF-16 index, as in JS.
//! * The algorithms of `exec`, `@@split`, `@@replace` with a template (also `replaceAll`),
//!   `@@search`, global `match`/`matchAll` and `GetSubstitution` are here too ([`exec`],
//!   [`split`], [`replace`], [`search`], [`MatchIter`], [`substitute`], [`replace_str`]).
//!   They are pure: the caller owns `lastIndex` (each function says what to read and write
//!   back), throws the TypeErrors (`matchAll`/`replaceAll` without `g`), does ToLength /
//!   ToUint32, and builds the result objects (`index`, `input`, `groups` in
//!   [`RegExp::group_names`] order, `indices` from [`Match::groups`] with `d`). A replace
//!   callback is the caller's loop over [`MatchIter`] (or [`exec`] when not global).
//!
//! Needs `regress` with the `utf16` feature and `prohibit-unsafe` (regress otherwise uses
//! `unreachable_unchecked` on states it believes impossible): (0026) it is vendored in
//! `crate::regress`, its features resolved so, and changed in three places: a match stops
//! at the sandbox's time limit (`regress::interrupt`), back-references without u/v compare
//! by this module's Canonicalize, and groups nest 1,000 deep.
//!
//! # Known differences from node
//!
//! Everything else was compared with node 22.23.3 (see tests/node.rs and tests/fuzz.rs:
//! ~1,000 hand-picked cases, every BMP unit for the main classes, 4,000 case pairs, and
//! 6,000 random patterns; 150,000 more random patterns were run during development).
//!
//! 1. (0026: back-references with `i` but without `u`/`v` compare by Canonicalize, as
//!    V8's: `/(ſ)\1/i.test("ſs")` is `false`.)
//! 2. **`v` + `i` complements and set operations** (0027): each operand is case-folded
//!    before `[^…]`, `\P{…}`, `--` and `&&` (the vendored regress does it), and V8's own
//!    deviations are kept: a first operand that is a single character is not folded
//!    (`/[a--b]/iv.test("A")` and `/[a&&a]/iv.test("A")` are `false`), nor is the result
//!    of an operation folded again where it is an operand (`/[[a--b]x]/iv.test("A")` is
//!    `false`), and (0028) the one-character strings of `\q{…}` are folded but not
//!    closed under case (`/[\q{a}]/iv.test("A")` is `false`, `/[\q{A}]/iv.test("a")` `true`).
//! 3. **Limits**: regress rejects more than 1,000 nested groups/classes ("Regular
//!    expression is too deeply nested"; V8 fails on stack exhaustion, at about ten
//!    thousand) and more than 65,535 groups (V8: 65,536). The error text of such a
//!    regress-only rejection is regress's, prefixed like a V8 SyntaxError. V8's "Regular
//!    expression too large" is not reproduced.
//! 4. (0026: a catastrophic pattern takes exponential time here as in V8, but the
//!    sandbox's time limit ends it.)
//! 5. **Unicode data** comes from regress's tables (Unicode 17, like node 22.23's ICU 78)
//!    for properties and `u` case folding, and from Rust's `char::to_uppercase` for the
//!    non-`u` Canonicalize; a node built with a different ICU may differ on new characters.
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

// ---------------------------------------------------------------------------------------
// Strings
// ---------------------------------------------------------------------------------------

/// First code point used to store a lone surrogate in a Rust string: unit `u` (0xD800..=0xDFFF)
/// is stored as `LONE_SURROGATE_BASE + (u - 0xD800)`.
pub const LONE_SURROGATE_BASE: u32 = 0x10F800;

/// UTF-16 code units of a JS string held as UTF-8 (lone surrogates escaped as
/// U+10F800 + (unit − 0xD800)).
pub fn to_units(s: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(s.len());
    for c in s.chars() {
        let cp = c as u32;
        if cp >= LONE_SURROGATE_BASE {
            out.push((cp - LONE_SURROGATE_BASE + 0xD800) as u16);
        } else {
            let mut b = [0u16; 2];
            out.extend_from_slice(c.encode_utf16(&mut b));
        }
    }
    out
}

/// Inverse of [`to_units`]: pairs become chars, lone surrogates become the escape code points.
pub fn from_units(u: &[u16]) -> String {
    char::decode_utf16(u.iter().copied())
        .map(|r| match r {
            Ok(c) => c,
            Err(e) => char::from_u32(LONE_SURROGATE_BASE + (e.unpaired_surrogate() as u32 - 0xD800))
                .unwrap(),
        })
        .collect()
}

fn is_lead(u: u32) -> bool {
    (0xD800..=0xDBFF).contains(&u)
}
fn is_trail(u: u32) -> bool {
    (0xDC00..=0xDFFF).contains(&u)
}

/// AdvanceStringIndex(S, index, unicode).
pub fn advance_string_index(text: &[u16], index: usize, unicode: bool) -> usize {
    if !unicode || index + 1 >= text.len() {
        return index + 1;
    }
    if is_lead(text[index] as u32) && is_trail(text[index + 1] as u32) {
        index + 2
    } else {
        index + 1
    }
}

// ---------------------------------------------------------------------------------------
// Flags
// ---------------------------------------------------------------------------------------

const FLAG_ORDER: &str = "dgimsuvy";

fn flag_bit(c: char) -> Option<u8> {
    FLAG_ORDER.find(c).map(|i| 1u8 << i)
}

/// Parses a flags string; `None` when V8 would throw (unknown/repeated flag, or both `u` and `v`).
fn parse_flags(flags: &str) -> Option<u8> {
    let mut bits = 0u8;
    for c in flags.chars() {
        let b = flag_bit(c)?;
        if bits & b != 0 {
            return None;
        }
        bits |= b;
    }
    let u = flag_bit('u').unwrap();
    let v = flag_bit('v').unwrap();
    if bits & u != 0 && bits & v != 0 {
        return None;
    }
    Some(bits)
}

fn flags_string(bits: u8) -> String {
    FLAG_ORDER
        .chars()
        .enumerate()
        .filter(|(i, _)| bits & (1 << i) != 0)
        .map(|(_, c)| c)
        .collect()
}

// ---------------------------------------------------------------------------------------
// RegExp
// ---------------------------------------------------------------------------------------

/// A compiled JS regular expression. Serialises as its pattern and flags only; the
/// `regress` program is rebuilt (through a per-thread cache) when first used after
/// deserialisation.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RegExp {
    /// The pattern exactly as given to the constructor (not escaped; see [`RegExp::source`]).
    pattern: String,
    /// Canonical flags ("dgimsuvy" order).
    flags: String,
    #[serde(skip)]
    compiled: OnceLock<Arc<Compiled>>,
}

/// One match: UTF-16 ranges. `groups[0]` is the whole match, `groups[n]` capture `n`
/// (`None` when it did not participate).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    pub groups: Vec<Option<(usize, usize)>>,
}

impl Match {
    pub fn group(&self, i: usize) -> Option<(usize, usize)> {
        self.groups.get(i).copied().flatten()
    }
}

#[derive(Debug)]
struct Compiled {
    regex: crate::regress::Regex,
    /// `(?:P)()|[\s\S]`: tried at one position only, see [`RegExp::match_at`]. `None` if
    /// regress rejects the wrapper (nesting limit): then the plain search is used.
    sticky: OnceLock<Option<crate::regress::Regex>>,
    regress_pattern: Vec<u32>,
    regress_flags: crate::regress::Flags,
    capture_count: usize,
    names: Vec<(String, usize)>,
    unicode: bool,
    /// The pattern is one literal astral code point (u/v, no i): V8 compiles it to a plain
    /// string search that does not step back into a surrogate pair (see `match_impl`).
    astral_atom: bool,
    /// The pattern may match the empty string (see `match_impl`).
    may_be_empty: bool,
    /// See [`Parser::finish`]; compiled on first use.
    mid_pair_pattern: Option<Vec<u32>>,
    /// Whether the pattern matches empty between the halves of a surrogate pair, and the
    /// captures (all empty or unset) it then has.
    mid_pair: OnceLock<Option<Vec<bool>>>,
}

thread_local! {
    static CACHE: RefCell<HashMap<(String, String), Arc<Compiled>>> = RefCell::new(HashMap::new());
}

const CACHE_LIMIT: usize = 512;

fn compile_cached(pattern: &str, bits: u8) -> Result<Arc<Compiled>, String> {
    let key = (pattern.to_string(), flags_string(bits));
    if let Some(c) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Ok(c);
    }
    let c = Arc::new(compile(pattern, bits)?);
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, c.clone());
    });
    Ok(c)
}

fn syntax_error(pattern: &str, bits: u8, msg: &str) -> String {
    format!("Invalid regular expression: /{}/{}: {}", pattern, flags_string(bits), msg)
}

fn compile(pattern: &str, bits: u8) -> Result<Compiled, String> {
    let has = |c: char| bits & flag_bit(c).unwrap() != 0;
    let units = to_units(pattern);
    let mut p = Parser::new(&units, has('u') || has('v'), has('v'), has('i'));
    if let Err(msg) = p.parse() {
        return Err(syntax_error(pattern, bits, msg));
    }
    let regress_flags = crate::regress::Flags {
        icase: has('i'),
        multiline: has('m'),
        dot_all: has('s'),
        no_opt: false,
        unicode: has('u') || has('v'),
        unicode_sets: has('v'),
    };
    let out = p.finish(false).map_err(|msg| syntax_error(pattern, bits, msg))?;
    let mid_pair_pattern = if regress_flags.unicode && p.min_width == 0 { p.finish(true).ok() } else { None };
    let regex = crate::regress::Regex::from_unicode(out.iter().copied(), regress_flags)
        .map_err(|e| syntax_error(pattern, bits, &e.text))?;
    let mut names = p.names.clone();
    names.sort_by_key(|n| n.1);
    let astral_atom = !has('i') && (has('u') || has('v')) && out.len() == 1 && out[0] > 0xFFFF;
    Ok(Compiled {
        regex,
        sticky: OnceLock::new(),
        regress_pattern: out,
        regress_flags,
        capture_count: p.captures_started,
        names,
        unicode: has('u') || has('v'),
        astral_atom,
        may_be_empty: p.min_width == 0,
        mid_pair_pattern,
        mid_pair: OnceLock::new(),
    })
}

impl RegExp {
    /// `new RegExp(pattern, flags)`. `Err` is the message of the `SyntaxError` V8 throws.
    pub fn new(pattern: &str, flags: &str) -> Result<RegExp, String> {
        let bits = parse_flags(flags)
            .ok_or_else(|| format!("Invalid flags supplied to RegExp constructor '{}'", flags))?;
        Self::with_bits(pattern, bits)
    }

    /// A regular expression literal `/pattern/flags` (V8 words a bad flag differently).
    pub fn new_literal(pattern: &str, flags: &str) -> Result<RegExp, String> {
        let bits = parse_flags(flags).ok_or_else(|| "Invalid regular expression flags".to_string())?;
        Self::with_bits(pattern, bits)
    }

    fn with_bits(pattern: &str, bits: u8) -> Result<RegExp, String> {
        let compiled = compile_cached(pattern, bits)?;
        let cell = OnceLock::new();
        let _ = cell.set(compiled);
        Ok(RegExp { pattern: pattern.to_string(), flags: flags_string(bits), compiled: cell })
    }

    fn compiled(&self) -> &Compiled {
        self.compiled.get_or_init(|| {
            let bits = parse_flags(&self.flags).expect("valid flags");
            compile_cached(&self.pattern, bits).expect("pattern was valid when constructed")
        })
    }

    /// The pattern as given (what V8 keeps internally; `source` is derived from it).
    pub fn pattern(&self) -> &str {
        &self.pattern
    }

    /// `RegExp.prototype.source`: "(?:)" for the empty pattern, `/` outside classes escaped,
    /// line terminators escaped (EscapeRegExpSource as V8 does it).
    pub fn source(&self) -> String {
        from_units(&escape_source(&to_units(&self.pattern)))
    }

    /// `RegExp.prototype.flags`, canonical order "dgimsuvy".
    pub fn flags(&self) -> String {
        self.flags.clone()
    }

    pub fn has(&self, flag: char) -> bool {
        self.flags.contains(flag)
    }

    pub fn global(&self) -> bool {
        self.has('g')
    }
    pub fn sticky(&self) -> bool {
        self.has('y')
    }
    /// `u` or `v`: code point semantics (AdvanceStringIndex by code point, etc).
    pub fn unicode_mode(&self) -> bool {
        self.has('u') || self.has('v')
    }

    /// Named groups `(name, capture index)` in source order.
    pub fn group_names(&self) -> Vec<(String, usize)> {
        self.compiled().names.clone()
    }

    pub fn has_named_groups(&self) -> bool {
        !self.compiled().names.is_empty()
    }

    /// Number of capturing groups (not counting the whole match).
    pub fn capture_count(&self) -> usize {
        self.compiled().capture_count
    }

    /// The matcher of RegExpBuiltinExec at UTF-16 index `start`: the first match starting at
    /// or after `start`, or with the `y` flag only one starting exactly at `start`.
    /// `start > text.len()` gives `None`. With `u`/`v`, a `start` between the halves of a
    /// surrogate pair is moved back to the pair (as V8 does), so `m.start` may be `start - 1`
    /// (except, as in V8, for a non-sticky pattern that is a single astral literal).
    pub fn match_at(&self, text: &[u16], start: usize) -> Option<Match> {
        self.match_impl(text, start, self.sticky(), true)
    }

    /// `v8_search`: reproduce V8's unit-by-unit search (empty matches between the halves of
    /// a pair); off for the split of a sticky regexp, which tries code point positions only.
    fn match_impl(&self, text: &[u16], start: usize, sticky: bool, v8_search: bool) -> Option<Match> {
        let c = self.compiled();
        if start > text.len() {
            return None;
        }
        let mid_pair =
            |p: usize| p > 0 && p < text.len() && is_trail(text[p] as u32) && is_lead(text[p - 1] as u32);
        let orig = start;
        let mut start = start;
        // V8 steps back into the pair only for global or sticky regexps.
        if c.unicode && (sticky || self.global()) && !(c.astral_atom && !sticky) && mid_pair(start) {
            start -= 1;
        }
        let m = Self::attempt(c, text, start, sticky);
        // V8 searches unit by unit even with u/v, so an empty match can be found between the
        // halves of a surrogate pair (nothing that consumes input can start there).
        if v8_search && c.unicode && c.may_be_empty && !c.astral_atom {
            if sticky {
                if m.is_none() && start != orig {
                    return Self::zero_width_at(c, text, orig);
                }
            } else {
                let limit = m.as_ref().map_or(text.len(), |m| m.start);
                for p in start..limit {
                    if mid_pair(p) {
                        if let Some(z) = Self::zero_width_at(c, text, p) {
                            return Some(z);
                        }
                    }
                }
            }
        }
        m
    }

    /// The empty match V8 would find at `p`, between the halves of a surrogate pair.
    /// (regress must not be started there: its loops assume code point boundaries.)
    fn zero_width_at(c: &Compiled, _text: &[u16], p: usize) -> Option<Match> {
        let groups = c.mid_pair.get_or_init(|| {
            let pat = c.mid_pair_pattern.as_ref()?;
            let re = crate::regress::Regex::from_unicode(pat.iter().copied(), c.regress_flags).ok()?;
            let m = re.find_from_utf16(&[], 0).next()?;
            Some((1..=c.capture_count).map(|i| m.group(i).is_some()).collect())
        });
        let groups = groups.as_ref()?;
        let mut g = vec![Some((p, p))];
        g.extend(groups.iter().map(|&set| set.then_some((p, p))));
        Some(Match { start: p, end: p, groups: g })
    }

    fn attempt(c: &Compiled, text: &[u16], start: usize, sticky: bool) -> Option<Match> {
        let ncap = c.capture_count;
        let m = if sticky {
            let re = c.sticky.get_or_init(|| {
                let mut pat: Vec<u32> = "(?:".chars().map(|c| c as u32).collect();
                pat.extend_from_slice(&c.regress_pattern);
                pat.extend(r")()|[\s\S]".chars().map(|c| c as u32));
                crate::regress::Regex::from_unicode(pat.into_iter(), c.regress_flags).ok()
            });
            match re {
                Some(re) => {
                    let m = find(re, text, start, c.unicode)?;
                    if m.start() != start || m.group(ncap + 1).is_none() {
                        return None;
                    }
                    m
                }
                None => find(&c.regex, text, start, c.unicode).filter(|m| m.start() == start)?,
            }
        } else {
            find(&c.regex, text, start, c.unicode)?
        };
        let mut groups = Vec::with_capacity(ncap + 1);
        groups.push(Some((m.start(), m.end())));
        for i in 1..=ncap {
            groups.push(m.group(i).map(|r| (r.start, r.end)));
        }
        Some(Match { start: m.start(), end: m.end(), groups })
    }
}

fn find(re: &crate::regress::Regex, text: &[u16], start: usize, unicode: bool) -> Option<crate::regress::Match> {
    if unicode {
        re.find_from_utf16(text, start).next()
    } else {
        re.find_from_ucs2(text, start).next()
    }
}

// ---------------------------------------------------------------------------------------
// Algorithms
// ---------------------------------------------------------------------------------------

/// Result of [`exec`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exec {
    pub m: Option<Match>,
    /// The value the caller must store in `lastIndex`, `None` = leave it alone.
    pub last_index: Option<usize>,
}

/// RegExpBuiltinExec(R, S) given `lastIndex` already converted with ToLength (the caller
/// reads `lastIndex` even when not global/sticky, as the spec does). Without `g`/`y` the
/// search starts at 0 and `lastIndex` is untouched; with `g` or `y` it starts at
/// `last_index` and `lastIndex` becomes the match end, or 0 on failure.
pub fn exec(re: &RegExp, text: &[u16], last_index: usize) -> Exec {
    let gy = re.global() || re.sticky();
    let start = if gy { last_index } else { 0 };
    match re.match_at(text, start) {
        Some(m) => Exec { last_index: gy.then_some(m.end), m: Some(m) },
        None => Exec { m: None, last_index: gy.then_some(0) },
    }
}

/// `String.prototype.search` / `RegExp.prototype[@@search]`: the index of the first match
/// from 0 (a sticky regexp only matches at 0). `lastIndex` ends unchanged (the spec saves
/// and restores it).
pub fn search(re: &RegExp, text: &[u16]) -> Option<usize> {
    re.match_at(text, 0).map(|m| m.start)
}

/// Successive matches with the global semantics of `String.prototype.match`/`matchAll`/
/// `replace` (each `exec` from the previous end, an empty match advances `lastIndex` by
/// AdvanceStringIndex: one code point with `u`/`v`, else one unit). Honours `y` (each match
/// must start where the previous ended).
///
/// For `"s".match(/g/)` and `replace` with `g` the caller starts at 0 and afterwards sets
/// `lastIndex = 0`; for `matchAll` it starts at the regexp's `lastIndex` and leaves the
/// original regexp's `lastIndex` alone (the spec iterates over a clone).
pub struct MatchIter<'a> {
    re: &'a RegExp,
    text: &'a [u16],
    last_index: usize,
    done: bool,
}

impl<'a> MatchIter<'a> {
    pub fn new(re: &'a RegExp, text: &'a [u16], start: usize) -> Self {
        MatchIter { re, text, last_index: start, done: false }
    }
    /// The `lastIndex` of the iterating regexp (0 once exhausted).
    pub fn last_index(&self) -> usize {
        self.last_index
    }
}

impl Iterator for MatchIter<'_> {
    type Item = Match;
    fn next(&mut self) -> Option<Match> {
        if self.done {
            return None;
        }
        match self.re.match_at(self.text, self.last_index) {
            None => {
                self.done = true;
                self.last_index = 0;
                None
            }
            Some(m) => {
                self.last_index = m.end;
                if m.start == m.end {
                    self.last_index =
                        advance_string_index(self.text, self.last_index, self.re.unicode_mode());
                }
                Some(m)
            }
        }
    }
}

/// `RegExp.prototype[@@replace](text, template)` with a string replacement (also
/// `replaceAll`; the caller throws the TypeError when the regexp is not global).
/// `last_index` is ToLength(lastIndex) (only used with `y` and no `g`). Returns the new
/// string and the value to store in `lastIndex` (`None` = leave it): `g` → 0; `y` → match
/// end or 0; neither → untouched.
pub fn replace(re: &RegExp, text: &[u16], template: &[u16], last_index: usize) -> (Vec<u16>, Option<usize>) {
    let names = re.group_names();
    let (matches, li): (Vec<Match>, Option<usize>) = if re.global() {
        (MatchIter::new(re, text, 0).collect(), Some(0))
    } else {
        let e = exec(re, text, last_index);
        (e.m.into_iter().collect(), e.last_index)
    };
    let mut out = Vec::with_capacity(text.len());
    let mut next = 0;
    for m in &matches {
        if m.start >= next {
            out.extend_from_slice(&text[next..m.start]);
            out.extend(substitute(template, text, m, &names));
            next = m.end;
        }
    }
    if next < text.len() {
        out.extend_from_slice(&text[next..]);
    }
    (out, li)
}

/// `RegExp.prototype[@@split](text, limit)`. `limit` is ToUint32(limit) or `None` for
/// undefined. Captures that did not participate are `None` (undefined). Does not read or
/// write `lastIndex` (the spec splits with a fresh sticky copy). Like V8's fast path, a
/// non-sticky regexp is searched unit by unit, so with `u`/`v` an empty match may split a
/// surrogate pair (node: `"k🇵🇱".split(/\B/u)` has three parts).
pub fn split(re: &RegExp, text: &[u16], limit: Option<u32>) -> Vec<Option<Vec<u16>>> {
    let lim = limit.unwrap_or(u32::MAX) as usize;
    let mut out = Vec::new();
    if lim == 0 {
        return out;
    }
    let size = text.len();
    if size == 0 {
        if re.match_impl(text, 0, true, !re.sticky()).is_none() {
            out.push(Some(Vec::new()));
        }
        return out;
    }
    let unicode = re.unicode_mode();
    let (mut p, mut q) = (0usize, 0usize);
    while q < size {
        // The spec tries a sticky match at q, q+1, ...; the first success is the leftmost
        // match of a search from q.
        let Some(m) = re.match_impl(text, q, false, !re.sticky()) else { break };
        if m.start >= size {
            break;
        }
        if m.start < p {
            // Cannot happen (a step back would find a match already rejected); never slice
            // backwards.
            q = advance_string_index(text, q, unicode);
            continue;
        }
        let e = m.end.min(size);
        if e == p {
            q = advance_string_index(text, m.start, unicode);
            continue;
        }
        out.push(Some(text[p..m.start].to_vec()));
        if out.len() == lim {
            return out;
        }
        p = e;
        for g in &m.groups[1..] {
            out.push(g.map(|(s, e)| text[s..e].to_vec()));
            if out.len() == lim {
                return out;
            }
        }
        q = p;
    }
    out.push(Some(text[p..].to_vec()));
    out
}

/// GetSubstitution as V8 implements it: `$$`, `$&`, `` $` ``, `$'`, `$n`/`$nn` (two digits
/// when that group exists, `$0`/`$00`/missing groups stay literal, groups that did not
/// participate give ""), `$<name>` only when `names` is non-empty (the regexp has named
/// groups); an unknown name or an unmatched group gives "", a `$<` without `>` stays literal.
pub fn substitute(template: &[u16], text: &[u16], m: &Match, names: &[(String, usize)]) -> Vec<u16> {
    substitute_impl(template, text, m.start, m.end, &m.groups, Some(names))
}

/// GetSubstitution for `String.prototype.replace`/`replaceAll` with a string search value:
/// only `$$`, `$&`, `` $` ``, `$'` (no captures; `$1`, `$<x>` stay literal).
pub fn substitute_str(template: &[u16], text: &[u16], position: usize, matched_len: usize) -> Vec<u16> {
    substitute_impl(template, text, position, position + matched_len, &[], None)
}

fn substitute_impl(
    template: &[u16],
    text: &[u16],
    start: usize,
    end: usize,
    groups: &[Option<(usize, usize)>],
    names: Option<&[(String, usize)]>,
) -> Vec<u16> {
    let d = b'$' as u16;
    let mut out = Vec::with_capacity(template.len());
    // groups includes group 0 when non-empty; captures_length as V8 counts it
    let captures_length = groups.len().max(1);
    let mut i = 0;
    while i < template.len() {
        let c = template[i];
        if c != d || i + 1 >= template.len() {
            out.push(c);
            i += 1;
            continue;
        }
        let peek = template[i + 1];
        match peek {
            0x24 => {
                out.push(d);
                i += 2;
            }
            0x26 => {
                out.extend_from_slice(&text[start..end]);
                i += 2;
            }
            0x60 => {
                out.extend_from_slice(&text[..start]);
                i += 2;
            }
            0x27 => {
                out.extend_from_slice(&text[end.min(text.len())..]);
                i += 2;
            }
            0x30..=0x39 => {
                let mut index = (peek - 0x30) as usize;
                let mut adv = 1;
                if i + 2 < template.len() {
                    let n = template[i + 2];
                    if (0x30..=0x39).contains(&n) {
                        let ni = index * 10 + (n - 0x30) as usize;
                        if ni < captures_length {
                            index = ni;
                            adv = 2;
                        }
                    }
                }
                if index == 0 || index >= captures_length {
                    out.push(d);
                    i += 1;
                } else {
                    if let Some((s, e)) = groups[index] {
                        out.extend_from_slice(&text[s..e]);
                    }
                    i += 1 + adv;
                }
            }
            0x3C => {
                let names = match names {
                    Some(n) if !n.is_empty() => n,
                    _ => {
                        out.push(d);
                        i += 1;
                        continue;
                    }
                };
                let Some(gt) = template[i + 2..].iter().position(|&u| u == b'>' as u16) else {
                    out.push(d);
                    i += 1;
                    continue;
                };
                let name = from_units(&template[i + 2..i + 2 + gt]);
                if let Some((_, idx)) = names.iter().find(|(n, _)| *n == name) {
                    if let Some(Some((s, e))) = groups.get(*idx) {
                        out.extend_from_slice(&text[*s..*e]);
                    }
                }
                i += 2 + gt + 1;
            }
            _ => {
                out.push(d);
                i += 1;
            }
        }
    }
    out
}

/// `String.prototype.replace(search: string, template)` (`all == false`) and
/// `replaceAll(search: string, template)` (`all == true`).
pub fn replace_str(text: &[u16], search: &[u16], template: &[u16], all: bool) -> Vec<u16> {
    let find_from = |from: usize| -> Option<usize> {
        if search.is_empty() {
            return (from <= text.len()).then_some(from);
        }
        if search.len() > text.len() {
            return None;
        }
        (from..=text.len() - search.len()).find(|&i| text[i..i + search.len()] == *search)
    };
    let mut positions = Vec::new();
    let mut pos = find_from(0);
    while let Some(p) = pos {
        positions.push(p);
        if !all {
            break;
        }
        pos = find_from(p + search.len().max(1));
    }
    let mut out = Vec::with_capacity(text.len());
    let mut end_of_last = 0;
    for p in positions {
        out.extend_from_slice(&text[end_of_last..p]);
        out.extend(substitute_str(template, text, p, search.len()));
        end_of_last = p + search.len();
    }
    if end_of_last < text.len() {
        out.extend_from_slice(&text[end_of_last..]);
    }
    out
}

// ---------------------------------------------------------------------------------------
// source
// ---------------------------------------------------------------------------------------

fn is_line_terminator(c: u16) -> bool {
    matches!(c, 0x0A | 0x0D | 0x2028 | 0x2029)
}

/// EscapeRegExpSource (V8's version).
fn escape_source(src: &[u16]) -> Vec<u16> {
    if src.is_empty() {
        return "(?:)".encode_utf16().collect();
    }
    let mut out = Vec::with_capacity(src.len() + 4);
    let mut in_class = false;
    let mut s = 0;
    let push_str = |out: &mut Vec<u16>, t: &str| out.extend(t.encode_utf16());
    while s < src.len() {
        let c = src[s];
        if c == b'\\' as u16 {
            if s + 1 < src.len() && is_line_terminator(src[s + 1]) {
                s += 1;
                continue;
            }
            out.push(c);
            s += 1;
            if s == src.len() {
                break;
            }
        } else if c == b'/' as u16 && !in_class {
            out.push(b'\\' as u16);
        } else if c == b'[' as u16 {
            in_class = true;
        } else if c == b']' as u16 {
            in_class = false;
        } else if c == 0x0A {
            push_str(&mut out, "\\n");
            s += 1;
            continue;
        } else if c == 0x0D {
            push_str(&mut out, "\\r");
            s += 1;
            continue;
        } else if c == 0x2028 {
            push_str(&mut out, "\\u2028");
            s += 1;
            continue;
        } else if c == 0x2029 {
            push_str(&mut out, "\\u2029");
            s += 1;
            continue;
        }
        out.push(src[s]);
        s += 1;
    }
    out
}

// ---------------------------------------------------------------------------------------
// Parser (V8's regexp-parser.cc, re-implemented) and translation to regress syntax
// ---------------------------------------------------------------------------------------

const END: u32 = u32::MAX;
const NAMED_REF_MARK: u32 = 0xFFFF_0000;
const MAX_CAPTURES: usize = 1 << 16;
const INFINITY: u32 = i32::MAX as u32;

mod msg {
    pub const UNTERMINATED_GROUP: &str = "Unterminated group";
    pub const UNMATCHED_PAREN: &str = "Unmatched ')'";
    pub const ESCAPE_AT_END: &str = "\\ at end of pattern";
    pub const INVALID_PROPERTY_NAME: &str = "Invalid property name";
    pub const INVALID_ESCAPE: &str = "Invalid escape";
    pub const INVALID_DECIMAL_ESCAPE: &str = "Invalid decimal escape";
    pub const INVALID_UNICODE_ESCAPE: &str = "Invalid Unicode escape";
    pub const NOTHING_TO_REPEAT: &str = "Nothing to repeat";
    pub const LONE_QUANTIFIER_BRACKETS: &str = "Lone quantifier brackets";
    pub const RANGE_OUT_OF_ORDER: &str = "numbers out of order in {} quantifier";
    pub const INCOMPLETE_QUANTIFIER: &str = "Incomplete quantifier";
    pub const INVALID_QUANTIFIER: &str = "Invalid quantifier";
    pub const INVALID_GROUP: &str = "Invalid group";
    pub const TOO_MANY_CAPTURES: &str = "Too many captures";
    pub const INVALID_CAPTURE_GROUP_NAME: &str = "Invalid capture group name";
    pub const DUPLICATE_CAPTURE_GROUP_NAME: &str = "Duplicate capture group name";
    pub const INVALID_NAMED_REFERENCE: &str = "Invalid named reference";
    pub const INVALID_NAMED_CAPTURE_REFERENCED: &str = "Invalid named capture referenced";
    pub const INVALID_CLASS_ESCAPE: &str = "Invalid class escape";
    pub const INVALID_CLASS_PROPERTY_NAME: &str = "Invalid property name in character class";
    pub const INVALID_CHARACTER_CLASS: &str = "Invalid character class";
    pub const UNTERMINATED_CHARACTER_CLASS: &str = "Unterminated character class";
    pub const OUT_OF_ORDER_CHARACTER_CLASS: &str = "Range out of order in character class";
    pub const INVALID_CLASS_SET_OPERATION: &str = "Invalid set operation in character class";
    pub const INVALID_CHARACTER_IN_CLASS: &str = "Invalid character in character class";
    pub const NEGATED_CHARACTER_CLASS_WITH_STRINGS: &str = "Negated character class may contain strings";
}

type PResult<T> = Result<T, &'static str>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupKind {
    Capture,
    Group,
    Lookahead,
    Lookbehind,
}

struct OpenGroup {
    kind: GroupKind,
    capture_index: usize,
    name: Option<String>,
}

/// What the last term was, for the quantifier rules.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Term {
    Atom,
    Lookahead,
    Lookbehind,
}

/// What a v-mode class (or operand) may hold besides single characters.
#[derive(Clone, Copy)]
struct SetInfo {
    /// V8's may_contain_strings (a static over-approximation).
    may_strings: bool,
    /// Whether the empty string is a member.
    empty: bool,
}

/// Kinds of v-mode class operands (V8's ClassSetOperandType).
#[derive(Clone, Copy, PartialEq, Eq)]
enum SetOp {
    Char,
    Range,
    Escape,
    StringDisjunction,
    Nested,
}

/// One element of a class.
enum Piece {
    Char(u32),
    Range(u32, u32),
    /// \d \D \s \S \w \W
    Escape(char),
    /// Already rendered (property escapes).
    Text(Vec<u32>),
}

struct Parser {
    s: Vec<u32>,
    pos: usize,
    unicode: bool,
    vmode: bool,
    icase: bool,
    /// Case-insensitive without u/v: literals and classes are expanded here.
    ci_nonu: bool,
    out: Vec<u32>,
    captures_started: usize,
    capture_count: usize,
    scanned: bool,
    has_named: bool,
    names: Vec<(String, usize)>,
    named_refs: Vec<String>,
    groups: Vec<OpenGroup>,
    /// Minimum match width (in units) of the atom just parsed.
    atom_width: u32,
    /// Per open group (and the pattern): (min over finished alternatives, current sequence,
    /// width of the last atom).
    widths: Vec<(Option<u32>, u32, u32)>,
    /// Minimum width of the whole pattern (0 = it may match the empty string).
    min_width: u32,
    /// Ranges of `out` that must fail between the halves of a surrogate pair.
    mid_fail: Vec<(usize, usize)>,
}

fn is_syntax_char(c: u32) -> bool {
    matches!(char::from_u32(c), Some('^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'))
}

fn is_class_set_reserved_punctuator(c: u32) -> bool {
    matches!(
        char::from_u32(c),
        Some('&' | '-' | '!' | '#' | '%' | ',' | ':' | ';' | '<' | '=' | '>' | '@' | '`' | '~')
    )
}

fn is_class_set_syntax_char(c: u32) -> bool {
    matches!(char::from_u32(c), Some('(' | ')' | '[' | ']' | '{' | '}' | '/' | '-' | '\\' | '|'))
}

fn is_double_punctuator_char(c: u32) -> bool {
    matches!(
        char::from_u32(c),
        Some(
            '&' | '!' | '#' | '$' | '%' | '*' | '+' | ',' | '.' | ':' | ';' | '<' | '=' | '>' | '?' | '@'
                | '^' | '`' | '~'
        )
    )
}

/// The parser's view of a pattern character: `None` only at the end (lone surrogates are
/// ordinary characters).
fn sym(c: u32) -> Option<char> {
    if c == END {
        None
    } else {
        Some(char::from_u32(c).unwrap_or('\u{FFFD}'))
    }
}

/// Canonicalize(rer, ch) without u/v (ES2024 22.2.2.7.3): the single-unit full uppercase,
/// except that non-ASCII never maps to ASCII. Plus the inverse (classes of equivalent units).
type CanonTables = (Vec<u16>, HashMap<u16, Vec<u16>>);

fn nonu_canon() -> &'static CanonTables {
    static T: OnceLock<CanonTables> = OnceLock::new();
    T.get_or_init(|| {
        let mut canon = vec![0u16; 0x10000];
        for c in 0..0x10000u32 {
            canon[c as usize] = match char::from_u32(c) {
                None => c,
                Some(chr) => {
                    let mut up = chr.to_uppercase();
                    let u1 = up.next().unwrap() as u32;
                    if up.next().is_some() || u1 > 0xFFFF || (c >= 128 && u1 < 128) {
                        c
                    } else {
                        u1
                    }
                }
            } as u16;
        }
        let mut inv: HashMap<u16, Vec<u16>> = HashMap::new();
        for (c, &k) in canon.iter().enumerate() {
            inv.entry(k).or_default().push(c as u16);
        }
        inv.retain(|_, v| v.len() > 1);
        (canon, inv)
    })
}

/// (0026) Canonicalize(ch) without u/v (for back-references).
pub(crate) fn nonu_canonicalize(c: u32) -> u32 {
    if c > 0xFFFF {
        return c;
    }
    nonu_canon().0[c as usize] as u32
}

fn nonu_equivalents(c: u32) -> Vec<u16> {
    if c > 0xFFFF {
        return vec![];
    }
    let (canon, inv) = nonu_canon();
    match inv.get(&canon[c as usize]) {
        Some(v) => v.clone(),
        None => vec![c as u16],
    }
}

/// A set of BMP code units.
struct UnitSet(Vec<u64>);

impl UnitSet {
    fn new() -> Self {
        UnitSet(vec![0; 1024])
    }
    fn add_range(&mut self, a: u32, b: u32) {
        for c in a..=b.min(0xFFFF) {
            self.0[(c >> 6) as usize] |= 1 << (c & 63);
        }
    }
    fn has(&self, c: u32) -> bool {
        self.0[(c >> 6) as usize] & (1 << (c & 63)) != 0
    }
    fn add_escape(&mut self, e: char) {
        let ranges: &[(u32, u32)] = match e.to_ascii_lowercase() {
            'd' => &[(0x30, 0x39)],
            'w' => &[(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A)],
            _ => &WHITESPACE,
        };
        if e.is_ascii_lowercase() {
            for &(a, b) in ranges {
                self.add_range(a, b);
            }
        } else {
            let mut next = 0;
            for &(a, b) in ranges {
                if a > next {
                    self.add_range(next, a - 1);
                }
                next = b + 1;
            }
            self.add_range(next, 0xFFFF);
        }
    }
    /// Closure under Canonicalize (non-unicode): every unit whose canonical form is the
    /// canonical form of a member.
    fn case_closure(&self) -> UnitSet {
        let (canon, _) = nonu_canon();
        let mut canons = UnitSet::new();
        for c in 0..0x10000u32 {
            if self.has(c) {
                let k = canon[c as usize] as u32;
                canons.0[(k >> 6) as usize] |= 1 << (k & 63);
            }
        }
        let mut out = UnitSet::new();
        for c in 0..0x10000u32 {
            if canons.has(canon[c as usize] as u32) {
                out.0[(c >> 6) as usize] |= 1 << (c & 63);
            }
        }
        out
    }
    fn ranges(&self) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        let mut start: Option<u32> = None;
        for c in 0..=0x10000u32 {
            let on = c < 0x10000 && self.has(c);
            match (on, start) {
                (true, None) => start = Some(c),
                (false, Some(s)) => {
                    out.push((s, c - 1));
                    start = None;
                }
                _ => {}
            }
        }
        out
    }
}

/// WhiteSpace and LineTerminator (\s).
const WHITESPACE: [(u32, u32); 10] = [
    (0x09, 0x0D),
    (0x20, 0x20),
    (0xA0, 0xA0),
    (0x1680, 0x1680),
    (0x2000, 0x200A),
    (0x2028, 0x2029),
    (0x202F, 0x202F),
    (0x205F, 0x205F),
    (0x3000, 0x3000),
    (0xFEFF, 0xFEFF),
];

/// \W under /iu and /iv: ſ (U+017F) and K (U+212A) are word characters there.
const NON_WORD_IU: [(u32, u32); 7] = [
    (0x00, 0x2F),
    (0x3A, 0x40),
    (0x5B, 0x5E),
    (0x60, 0x60),
    (0x7B, 0x17E),
    (0x180, 0x2129),
    (0x212B, 0x10FFFF),
];
const WORD_IU: [(u32, u32); 6] = [(0x30, 0x39), (0x41, 0x5A), (0x5F, 0x5F), (0x61, 0x7A), (0x17F, 0x17F), (0x212A, 0x212A)];

/// `[\P{X}]` ⇄ `[^\p{X}]` and `[^\P{X}]` ⇄ `[\p{X}]` (regress class syntax): with v and i,
/// V8 complements after case folding, which regress only does for a negated top-level
/// class. Other complements inside v+i classes stay as regress computes them.
fn flip_lone_negated_property(out: &mut Vec<u32>) {
    let neg = out.get(1) == Some(&ch('^'));
    let body = if neg { 2 } else { 1 };
    let is_lone = out.len() > body + 4
        && out[body] == ch('\\')
        && out[body + 1] == ch('P')
        && out[body + 2] == ch('{')
        && out[out.len() - 2] == ch('}')
        && out[body + 3..out.len() - 2].iter().all(|&c| c != ch('}') && c != ch('[') && c != ch('\\'));
    if !is_lone {
        return;
    }
    let mut v = vec![ch('[')];
    if !neg {
        v.push(ch('^'));
    }
    v.extend([ch('\\'), ch('p')]);
    v.extend_from_slice(&out[body + 2..]);
    *out = v;
}

fn hex_value(c: u32) -> Option<u32> {
    char::from_u32(c).and_then(|c| c.to_digit(16))
}

fn is_digit(c: u32) -> bool {
    (b'0' as u32..=b'9' as u32).contains(&c)
}

fn ch(c: char) -> u32 {
    c as u32
}

const PROPERTIES_OF_STRINGS: &[&str] = &[
    "Basic_Emoji",
    "Emoji_Keycap_Sequence",
    "RGI_Emoji_Modifier_Sequence",
    "RGI_Emoji_Flag_Sequence",
    "RGI_Emoji_Tag_Sequence",
    "RGI_Emoji_ZWJ_Sequence",
    "RGI_Emoji",
];

thread_local! {
    static PROPERTY_OK: RefCell<HashMap<String, bool>> = RefCell::new(HashMap::new());
    static ID_RES: (crate::regress::Regex, crate::regress::Regex) = (
        crate::regress::Regex::with_flags(r"^[\p{ID_Start}$_]$", "u").unwrap(),
        crate::regress::Regex::with_flags(r"^[\p{ID_Continue}$‌‍]$", "u").unwrap(),
    );
}

/// Does `regress` accept `\p{text}`? (Lookups are exact as in V8: no loose matching.)
fn property_known(text: &str) -> bool {
    if let Some(v) = PROPERTY_OK.with(|m| m.borrow().get(text).copied()) {
        return v;
    }
    let ok = crate::regress::Regex::with_flags(&format!("\\p{{{}}}", text), "u").is_ok();
    PROPERTY_OK.with(|m| m.borrow_mut().insert(text.to_string(), ok));
    ok
}

fn id_test(c: u32, start: bool) -> bool {
    let Some(chr) = char::from_u32(c) else { return false };
    let s = chr.to_string();
    ID_RES.with(|(a, b)| if start { a.find(&s).is_some() } else { b.find(&s).is_some() })
}

impl Parser {
    fn new(units: &[u16], unicode: bool, vmode: bool, icase: bool) -> Parser {
        let s: Vec<u32> = if unicode {
            let mut v = Vec::with_capacity(units.len());
            let mut i = 0;
            while i < units.len() {
                let u = units[i] as u32;
                if is_lead(u) && i + 1 < units.len() && is_trail(units[i + 1] as u32) {
                    v.push(0x10000 + ((u - 0xD800) << 10) + (units[i + 1] as u32 - 0xDC00));
                    i += 2;
                } else {
                    v.push(u);
                    i += 1;
                }
            }
            v
        } else {
            units.iter().map(|&u| u as u32).collect()
        };
        Parser {
            s,
            pos: 0,
            unicode,
            vmode,
            icase,
            ci_nonu: icase && !unicode,
            out: Vec::new(),
            captures_started: 0,
            capture_count: 0,
            scanned: false,
            has_named: false,
            names: Vec::new(),
            named_refs: Vec::new(),
            groups: Vec::new(),
            atom_width: 1,
            widths: vec![(None, 0, 0)],
            min_width: 0,
            mid_fail: Vec::new(),
        }
    }

    fn cur(&self) -> u32 {
        self.s.get(self.pos).copied().unwrap_or(END)
    }
    fn next(&self) -> u32 {
        self.s.get(self.pos + 1).copied().unwrap_or(END)
    }
    fn adv(&mut self, n: usize) {
        self.pos = (self.pos + n).min(self.s.len() + 1);
    }
    fn has_more(&self) -> bool {
        self.pos < self.s.len()
    }

    fn emit_str(&mut self, s: &str) {
        self.out.extend(s.chars().map(|c| c as u32));
    }

    /// A literal character, spelled so regress reads it as exactly that unit/code point.
    fn render_char(&self, c: u32, out: &mut Vec<u32>) {
        let alnum = char::from_u32(c).is_some_and(|c| c.is_ascii_alphanumeric());
        if c < 0x80 && !alnum {
            out.extend(format!("\\x{:02X}", c).chars().map(|c| c as u32));
        } else if !self.unicode && c > 0xFFFF {
            out.push(0xD800 + ((c - 0x10000) >> 10));
            out.push(0xDC00 + ((c - 0x10000) & 0x3FF));
        } else {
            out.push(c);
        }
    }

    fn emit_char(&mut self, c: u32) {
        let mut v = Vec::new();
        if self.ci_nonu {
            // Case-insensitive without u: V8's Canonicalize, spelled out (regress's own
            // non-unicode folding differs for a few characters).
            let eq = nonu_equivalents(c);
            if eq.len() > 1 {
                v.push(ch('['));
                for d in eq {
                    self.render_char(d as u32, &mut v);
                }
                v.push(ch(']'));
                self.out.extend(v);
                return;
            }
        }
        self.render_char(c, &mut v);
        self.out.extend(v);
    }

    /// A numbered back-reference (case-insensitive again inside the `(?-i:` wrapper).
    fn emit_backref(&mut self, idx: Option<usize>, mark: u32) {
        self.atom_width = 0;
        let start = self.out.len();
        self.emit_str(if self.ci_nonu { "(?:(?i:\\" } else { "(?:\\" });
        match idx {
            Some(i) => self.emit_str(&i.to_string()),
            None => self.out.push(mark),
        }
        self.emit_str(if self.ci_nonu { "))" } else { ")" });
        self.mid_fail.push((start, self.out.len()));
    }

    /// Emits an anchor (`^`/`$`), which never holds between the halves of a surrogate pair.
    fn emit_anchor(&mut self, a: &str) {
        let start = self.out.len();
        self.emit_str(a);
        self.mid_fail.push((start, self.out.len()));
    }

    fn parse(&mut self) -> PResult<()> {
        self.parse_disjunction()?;
        // PatchNamedBackReferences
        for name in &self.named_refs {
            if !self.names.iter().any(|(n, _)| n == name) {
                return Err(msg::INVALID_NAMED_CAPTURE_REFERENCED);
            }
        }
        Ok(())
    }

    /// The regress pattern. With `mid_pair`, the variant used to decide whether V8 finds an
    /// empty match between the halves of a surrogate pair: it is run on the empty string, so
    /// nothing can be consumed, and anchors and back-references (which V8 checks not to end
    /// inside a pair) fail.
    fn finish(&self, mid_pair: bool) -> PResult<Vec<u32>> {
        let mut out = Vec::with_capacity(self.out.len() + 6);
        if self.ci_nonu {
            out.extend("(?-i:".chars().map(|c| c as u32));
        }
        let mut fails = self.mid_fail.iter().peekable();
        for (i, &c) in self.out.iter().enumerate() {
            if mid_pair {
                if let Some(&&(a, b)) = fails.peek() {
                    if i == a {
                        out.extend("(?!)".chars().map(|c| c as u32));
                    }
                    if i >= a && i < b {
                        if i + 1 == b {
                            fails.next();
                        }
                        continue;
                    }
                }
            }
            if c >= NAMED_REF_MARK && c != END {
                let name = &self.named_refs[(c - NAMED_REF_MARK) as usize];
                let idx = self.names.iter().find(|(n, _)| n == name).unwrap().1;
                out.extend(idx.to_string().chars().map(|c| c as u32));
            } else {
                out.push(c);
            }
        }
        if self.ci_nonu {
            out.push(ch(')'));
        }
        Ok(out)
    }

    fn parse_disjunction(&mut self) -> PResult<()> {
        loop {
            let c = self.cur();
            let term: Term;
            self.atom_width = 1;
            match sym(c) {
                None => {
                    // END (or an impossible value)
                    if !self.groups.is_empty() {
                        return Err(msg::UNTERMINATED_GROUP);
                    }
                    let (alt, seq, _) = self.widths[0];
                    self.min_width = alt.map_or(seq, |a| a.min(seq));
                    return Ok(());
                }
                Some(')') => {
                    let Some(g) = self.groups.pop() else {
                        return Err(msg::UNMATCHED_PAREN);
                    };
                    self.adv(1);
                    if let Some(name) = g.name {
                        if self.names.iter().any(|(n, _)| *n == name) {
                            return Err(msg::DUPLICATE_CAPTURE_GROUP_NAME);
                        }
                        self.names.push((name, g.capture_index));
                    }
                    self.emit_str(")");
                    let (alt, seq, _) = self.widths.pop().unwrap();
                    self.atom_width = alt.map_or(seq, |a| a.min(seq));
                    term = match g.kind {
                        GroupKind::Lookahead => Term::Lookahead,
                        GroupKind::Lookbehind => Term::Lookbehind,
                        _ => Term::Atom,
                    };
                    if term != Term::Atom {
                        self.atom_width = 0;
                    }
                }
                Some('|') => {
                    self.adv(1);
                    self.emit_str("|");
                    let w = self.widths.last_mut().unwrap();
                    w.0 = Some(w.0.map_or(w.1, |a| a.min(w.1)));
                    w.1 = 0;
                    continue;
                }
                Some('*' | '+' | '?') => return Err(msg::NOTHING_TO_REPEAT),
                Some('^') => {
                    self.adv(1);
                    self.emit_anchor("^");
                    continue;
                }
                Some('$') => {
                    self.adv(1);
                    self.emit_anchor("$");
                    continue;
                }
                Some('.') => {
                    self.adv(1);
                    self.emit_str(".");
                    term = Term::Atom;
                }
                Some('(') => {
                    self.parse_open_paren()?;
                    self.widths.push((None, 0, 0));
                    continue;
                }
                Some('[') => {
                    self.parse_class()?;
                    term = Term::Atom;
                }
                Some('\\') => match self.parse_atom_escape()? {
                    Some(t) => term = t,
                    None => continue,
                },
                Some('{') => {
                    if self.parse_interval()?.is_some() {
                        return Err(msg::NOTHING_TO_REPEAT);
                    }
                    if self.unicode {
                        return Err(msg::LONE_QUANTIFIER_BRACKETS);
                    }
                    self.adv(1);
                    self.emit_char(c);
                    term = Term::Atom;
                }
                Some('}' | ']') => {
                    if self.unicode {
                        return Err(msg::LONE_QUANTIFIER_BRACKETS);
                    }
                    self.adv(1);
                    self.emit_char(c);
                    term = Term::Atom;
                }
                Some(_) => {
                    self.adv(1);
                    self.emit_char(c);
                    term = Term::Atom;
                }
            }

            {
                let w = self.atom_width;
                let f = self.widths.last_mut().unwrap();
                f.1 = f.1.saturating_add(w);
                f.2 = w;
            }
            // Quantifier
            let (min, max) = match char::from_u32(self.cur()) {
                Some('*') => {
                    self.adv(1);
                    (0, INFINITY)
                }
                Some('+') => {
                    self.adv(1);
                    (1, INFINITY)
                }
                Some('?') => {
                    self.adv(1);
                    (0, 1)
                }
                Some('{') => match self.parse_interval()? {
                    Some((a, b)) => {
                        if b < a {
                            return Err(msg::RANGE_OUT_OF_ORDER);
                        }
                        (a, b)
                    }
                    None => {
                        if self.unicode {
                            return Err(msg::INCOMPLETE_QUANTIFIER);
                        }
                        continue;
                    }
                },
                _ => continue,
            };
            let lazy = if self.cur() == ch('?') {
                self.adv(1);
                true
            } else {
                false
            };
            match term {
                Term::Lookahead if self.unicode => return Err(msg::INVALID_QUANTIFIER),
                Term::Lookbehind => return Err(msg::INVALID_QUANTIFIER),
                _ => {}
            }
            let q = match (min, max) {
                (0, INFINITY) => "*".to_string(),
                (1, INFINITY) => "+".to_string(),
                (0, 1) => "?".to_string(),
                (a, INFINITY) => format!("{{{},}}", a),
                (a, b) if a == b => format!("{{{}}}", a),
                (a, b) => format!("{{{},{}}}", a, b),
            };
            self.emit_str(&q);
            if lazy {
                self.emit_str("?");
            }
            let f = self.widths.last_mut().unwrap();
            f.1 = f.1 - f.2 + f.2.saturating_mul(min);
        }
    }

    /// ParseIntervalQuantifier: at '{'. `Some((min, max))` and consumed, or `None` and reset.
    fn parse_interval(&mut self) -> PResult<Option<(u32, u32)>> {
        let start = self.pos;
        self.adv(1);
        if !is_digit(self.cur()) {
            self.pos = start;
            return Ok(None);
        }
        let read_num = |p: &mut Parser| -> u32 {
            let mut v: u32 = 0;
            while is_digit(p.cur()) {
                let d = p.cur() - ch('0');
                if v > (INFINITY - d) / 10 {
                    while is_digit(p.cur()) {
                        p.adv(1);
                    }
                    return INFINITY;
                }
                v = v * 10 + d;
                p.adv(1);
            }
            v
        };
        let min = read_num(self);
        let max;
        if self.cur() == ch('}') {
            max = min;
            self.adv(1);
        } else if self.cur() == ch(',') {
            self.adv(1);
            if self.cur() == ch('}') {
                max = INFINITY;
                self.adv(1);
            } else {
                max = read_num(self);
                if self.cur() != ch('}') {
                    self.pos = start;
                    return Ok(None);
                }
                self.adv(1);
            }
        } else {
            self.pos = start;
            return Ok(None);
        }
        Ok(Some((min, max)))
    }

    fn parse_open_paren(&mut self) -> PResult<()> {
        self.adv(1);
        let mut kind = GroupKind::Capture;
        let mut named = false;
        if self.cur() == ch('?') {
            match char::from_u32(self.next()) {
                Some(':') => {
                    self.adv(2);
                    kind = GroupKind::Group;
                    self.emit_str("(?:");
                }
                Some('=') => {
                    self.adv(2);
                    kind = GroupKind::Lookahead;
                    self.emit_str("(?=");
                }
                Some('!') => {
                    self.adv(2);
                    kind = GroupKind::Lookahead;
                    self.emit_str("(?!");
                }
                Some('<') => {
                    self.adv(1);
                    if self.next() == ch('=') {
                        self.adv(2);
                        kind = GroupKind::Lookbehind;
                        self.emit_str("(?<=");
                    } else if self.next() == ch('!') {
                        self.adv(2);
                        kind = GroupKind::Lookbehind;
                        self.emit_str("(?<!");
                    } else {
                        named = true;
                        self.has_named = true;
                        self.adv(1);
                    }
                }
                _ => return Err(msg::INVALID_GROUP),
            }
        }
        let mut name = None;
        let mut capture_index = 0;
        if kind == GroupKind::Capture {
            if self.captures_started >= MAX_CAPTURES {
                return Err(msg::TOO_MANY_CAPTURES);
            }
            self.captures_started += 1;
            capture_index = self.captures_started;
            if named {
                name = Some(self.parse_group_name()?);
            }
            self.emit_str("(");
        }
        self.groups.push(OpenGroup { kind, capture_index, name });
        Ok(())
    }

    /// Reads one character of a group name: identifier names are always read with code
    /// point semantics (V8's ForceUnicodeScope), so a surrogate pair is one character.
    fn name_char(&mut self) -> u32 {
        let c = self.cur();
        if !self.unicode && is_lead(c) && is_trail(self.next()) {
            self.adv(2);
            return 0x10000 + ((c - 0xD800) << 10) + (self.s[self.pos - 1] - 0xDC00);
        }
        self.adv(1);
        c
    }

    /// ParseCaptureGroupName: at the first character after '<', consumes through '>'.
    fn parse_group_name(&mut self) -> PResult<String> {
        let mut name = String::new();
        let mut at_start = true;
        loop {
            let mut c = self.name_char();
            if c == ch('\\') && self.cur() == ch('u') {
                self.adv(1);
                c = self.parse_unicode_escape(true).ok_or(msg::INVALID_UNICODE_ESCAPE)?;
            }
            if c == ch('\\') {
                return Err(msg::INVALID_CAPTURE_GROUP_NAME);
            }
            if at_start {
                if !id_test(c, true) {
                    return Err(msg::INVALID_CAPTURE_GROUP_NAME);
                }
                name.push(char::from_u32(c).unwrap());
                at_start = false;
            } else if c == ch('>') {
                break;
            } else if id_test(c, false) {
                name.push(char::from_u32(c).unwrap());
            } else {
                return Err(msg::INVALID_CAPTURE_GROUP_NAME);
            }
        }
        Ok(name)
    }

    /// ParseUnicodeEscape: after "\u". `None` (position restored) when not an escape.
    fn parse_unicode_escape(&mut self, force_unicode: bool) -> Option<u32> {
        let unicode = self.unicode || force_unicode;
        if self.cur() == ch('{') && unicode {
            let start = self.pos;
            self.adv(1);
            if let Some(v) = self.parse_unlimited_hex(0x10FFFF) {
                if self.cur() == ch('}') {
                    self.adv(1);
                    return Some(v);
                }
            }
            self.pos = start;
            return None;
        }
        let v = self.parse_hex(4)?;
        if unicode && is_lead(v) && self.cur() == ch('\\') {
            let start = self.pos;
            if self.next() == ch('u') {
                self.adv(2);
                if let Some(t) = self.parse_hex(4) {
                    if is_trail(t) {
                        return Some(0x10000 + ((v - 0xD800) << 10) + (t - 0xDC00));
                    }
                }
            }
            self.pos = start;
        }
        Some(v)
    }

    fn parse_hex(&mut self, len: usize) -> Option<u32> {
        let start = self.pos;
        let mut v = 0;
        for _ in 0..len {
            match hex_value(self.cur()) {
                Some(d) => {
                    v = v * 16 + d;
                    self.adv(1);
                }
                None => {
                    self.pos = start;
                    return None;
                }
            }
        }
        Some(v)
    }

    fn parse_unlimited_hex(&mut self, max: u32) -> Option<u32> {
        let mut x: u32 = 0;
        let mut d = hex_value(self.cur())?;
        loop {
            x = x * 16 + d;
            if x > max {
                return None;
            }
            self.adv(1);
            match hex_value(self.cur()) {
                Some(n) => d = n,
                None => break,
            }
        }
        Some(x)
    }

    /// ParseOctalLiteral: at the first octal digit.
    fn parse_octal(&mut self) -> u32 {
        let mut v = self.cur() - ch('0');
        self.adv(1);
        if (ch('0')..=ch('7')).contains(&self.cur()) {
            v = v * 8 + self.cur() - ch('0');
            self.adv(1);
            if v < 32 && (ch('0')..=ch('7')).contains(&self.cur()) {
                v = v * 8 + self.cur() - ch('0');
                self.adv(1);
            }
        }
        v
    }

    /// ScanForCaptures: counts all capturing groups and notes named ones.
    fn scan_for_captures(&mut self, in_class: bool) {
        let saved = self.pos;
        let mut count = self.captures_started;
        if in_class {
            // Skip to the end of the current class.
            while self.cur() != END {
                let c = self.cur();
                self.adv(1);
                if c == ch('\\') {
                    self.adv(1);
                } else if c == ch(']') {
                    break;
                }
            }
        }
        while self.cur() != END {
            let n = self.cur();
            self.adv(1);
            if n == ch('\\') {
                self.adv(1);
            } else if n == ch('[') {
                // With v, classes nest.
                let mut depth = 0;
                while self.cur() != END {
                    let c = self.cur();
                    self.adv(1);
                    if c == ch('\\') {
                        self.adv(1);
                    } else if c == ch('[') && self.vmode {
                        depth += 1;
                    } else if c == ch(']') {
                        if depth == 0 {
                            break;
                        }
                        depth -= 1;
                    }
                }
            } else if n == ch('(') {
                if self.cur() == ch('?') {
                    self.adv(1);
                    if self.cur() != ch('<') {
                        continue;
                    }
                    self.adv(1);
                    if self.cur() == ch('=') || self.cur() == ch('!') {
                        continue;
                    }
                    self.has_named = true;
                }
                count += 1;
            }
        }
        self.capture_count = count;
        self.scanned = true;
        self.pos = saved;
    }

    fn has_named_captures(&mut self, in_class: bool) -> bool {
        if self.has_named || self.scanned {
            return self.has_named;
        }
        self.scan_for_captures(in_class);
        self.has_named
    }

    /// ParseBackReferenceIndex: at '\' followed by 1-9.
    fn parse_backref_index(&mut self) -> Option<usize> {
        let start = self.pos;
        let mut value = (self.next() - ch('0')) as usize;
        self.adv(2);
        while is_digit(self.cur()) {
            value = value * 10 + (self.cur() - ch('0')) as usize;
            if value > MAX_CAPTURES {
                self.pos = start;
                return None;
            }
            self.adv(1);
        }
        if value > self.captures_started {
            if !self.scanned {
                self.scan_for_captures(false);
            }
            if value > self.capture_count {
                self.pos = start;
                return None;
            }
        }
        Some(value)
    }

    fn inside_capture(&self, index: usize) -> bool {
        self.groups.iter().any(|g| g.kind == GroupKind::Capture && g.capture_index == index)
    }

    /// At '\' outside a class. `None` = an assertion (no quantifier may follow).
    fn parse_atom_escape(&mut self) -> PResult<Option<Term>> {
        let n = self.next();
        match sym(n) {
            None => return Err(msg::ESCAPE_AT_END),
            Some('1'..='9') => {
                if let Some(idx) = self.parse_backref_index() {
                    if self.inside_capture(idx) {
                        self.atom_width = 0;
                        self.emit_str("(?:)");
                    } else {
                        self.emit_backref(Some(idx), 0);
                    }
                    return Ok(Some(Term::Atom));
                }
                if self.unicode {
                    return Err(msg::INVALID_ESCAPE);
                }
                if n == ch('8') || n == ch('9') {
                    self.adv(2);
                    self.emit_char(n);
                    return Ok(Some(Term::Atom));
                }
                self.adv(1);
                let v = self.parse_octal();
                self.emit_char(v);
                return Ok(Some(Term::Atom));
            }
            Some('0') => {
                self.adv(1);
                if self.unicode && is_digit(self.next()) {
                    return Err(msg::INVALID_DECIMAL_ESCAPE);
                }
                let v = self.parse_octal();
                self.emit_char(v);
                return Ok(Some(Term::Atom));
            }
            Some('b') => {
                self.adv(2);
                self.emit_str("\\b");
                return Ok(None);
            }
            Some('B') => {
                self.adv(2);
                self.emit_str("\\B");
                return Ok(None);
            }
            Some(c @ ('d' | 'D' | 's' | 'S' | 'w' | 'W')) => {
                self.adv(2);
                self.emit_str(&format!("\\{}", c));
                return Ok(Some(Term::Atom));
            }
            Some('p' | 'P') => {
                self.adv(2);
                if self.unicode {
                    let negate = n == ch('P');
                    let (text, strings) =
                        self.parse_property_ext(negate, self.vmode).ok_or(msg::INVALID_PROPERTY_NAME)?;
                    if strings {
                        // regress tries the code points before the strings outside a class.
                        self.out.push(ch('['));
                        self.out.extend(text);
                        self.out.push(ch(']'));
                    } else if negate && self.vmode && self.icase {
                        // With v and i the complement is taken after case folding (so
                        // \P{Lu} matches no cased letter); regress folds a negated class that way.
                        self.out.extend([ch('['), ch('^')]);
                        self.out.extend(text.iter().enumerate().map(|(i, &c)| if i == 1 { ch('p') } else { c }));
                        self.out.push(ch(']'));
                    } else {
                        self.out.extend(text);
                    }
                } else {
                    self.emit_char(n);
                }
                return Ok(Some(Term::Atom));
            }
            Some('k') if self.unicode || self.has_named_captures(false) => {
                self.adv(2);
                self.parse_named_backref()?;
                return Ok(Some(Term::Atom));
            }
            _ => {}
        }
        let c = self.parse_char_escape(false)?;
        self.emit_char(c);
        Ok(Some(Term::Atom))
    }

    /// ParseNamedBackReference: after "\k".
    fn parse_named_backref(&mut self) -> PResult<()> {
        if self.cur() != ch('<') {
            return Err(msg::INVALID_NAMED_REFERENCE);
        }
        self.adv(1);
        let name = self.parse_group_name()?;
        if self.groups.iter().any(|g| g.name.as_deref() == Some(name.as_str())) {
            self.atom_width = 0;
            self.emit_str("(?:)");
        } else {
            let i = self.named_refs.len() as u32;
            self.named_refs.push(name);
            self.emit_backref(None, NAMED_REF_MARK + i);
        }
        Ok(())
    }

    /// ParsePropertyClassName + AddPropertyClassRange: after "\p"/"\P". Returns the regress
    /// spelling, or `None` when the name is invalid. With `vmode`, properties of strings are
    /// allowed (not negated).
    fn parse_property(&mut self, negate: bool, vmode: bool) -> Option<Vec<u32>> {
        self.parse_property_ext(negate, vmode).map(|(t, _)| t)
    }

    /// As [`parse_property`]; the flag says whether it is a property of strings.
    fn parse_property_ext(&mut self, negate: bool, vmode: bool) -> Option<(Vec<u32>, bool)> {
        if self.cur() != ch('{') {
            return None;
        }
        let ok_char = |c: u32| char::from_u32(c).is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let mut name1 = String::new();
        let mut name2: Option<String> = None;
        self.adv(1);
        while self.cur() != ch('}') && self.cur() != ch('=') {
            if !ok_char(self.cur()) || self.pos + 1 >= self.s.len() {
                return None;
            }
            name1.push(char::from_u32(self.cur()).unwrap());
            self.adv(1);
        }
        if self.cur() == ch('=') {
            let mut n2 = String::new();
            self.adv(1);
            while self.cur() != ch('}') {
                if !ok_char(self.cur()) || self.pos + 1 >= self.s.len() {
                    return None;
                }
                n2.push(char::from_u32(self.cur()).unwrap());
                self.adv(1);
            }
            name2 = Some(n2);
        }
        self.adv(1);
        let is_strings = name2.is_none() && PROPERTIES_OF_STRINGS.contains(&name1.as_str());
        if is_strings {
            if !vmode || negate {
                return None;
            }
        } else {
            if name1.is_empty() {
                return None;
            }
            if let Some(n2) = &name2 {
                if n2.is_empty() {
                    return None;
                }
                if !matches!(
                    name1.as_str(),
                    "General_Category" | "gc" | "Script" | "sc" | "Script_Extensions" | "scx"
                ) {
                    return None;
                }
            }
            let text = match &name2 {
                Some(n2) => format!("{}={}", name1, n2),
                None => name1.clone(),
            };
            if !property_known(&text) {
                return None;
            }
        }
        let text = match &name2 {
            Some(n2) => format!("\\{}{{{}={}}}", if negate { 'P' } else { 'p' }, name1, n2),
            None => format!("\\{}{{{}}}", if negate { 'P' } else { 'p' }, name1),
        };
        Some((text.chars().map(|c| c as u32).collect(), is_strings))
    }

    /// ParseCharacterEscape: at '\'. Returns the character.
    fn parse_char_escape(&mut self, in_class: bool) -> PResult<u32> {
        self.adv(1);
        let c = self.cur();
        match char::from_u32(c) {
            Some('f') => {
                self.adv(1);
                return Ok(0x0C);
            }
            Some('n') => {
                self.adv(1);
                return Ok(0x0A);
            }
            Some('r') => {
                self.adv(1);
                return Ok(0x0D);
            }
            Some('t') => {
                self.adv(1);
                return Ok(0x09);
            }
            Some('v') => {
                self.adv(1);
                return Ok(0x0B);
            }
            Some('c') => {
                let n = self.next();
                let letter = n & !0x20;
                if n != END && (ch('A')..=ch('Z')).contains(&letter) {
                    self.adv(2);
                    return Ok(n & 0x1F);
                }
                if self.unicode {
                    return Err(msg::INVALID_UNICODE_ESCAPE);
                }
                if in_class && (is_digit(n) || n == ch('_')) {
                    self.adv(2);
                    return Ok(n & 0x1F);
                }
                // The backslash is a literal; 'c' is read again as a character.
                return Ok(ch('\\'));
            }
            Some('0') if !is_digit(self.next()) => {
                self.adv(1);
                return Ok(0);
            }
            Some('0'..='7') => {
                if self.unicode {
                    return Err(msg::INVALID_CLASS_ESCAPE);
                }
                return Ok(self.parse_octal());
            }
            Some('x') => {
                self.adv(1);
                if let Some(v) = self.parse_hex(2) {
                    return Ok(v);
                }
                if self.unicode {
                    return Err(msg::INVALID_ESCAPE);
                }
                return Ok(ch('x'));
            }
            Some('u') => {
                self.adv(1);
                if let Some(v) = self.parse_unicode_escape(false) {
                    return Ok(v);
                }
                if self.unicode {
                    return Err(msg::INVALID_UNICODE_ESCAPE);
                }
                return Ok(ch('u'));
            }
            _ => {}
        }
        if !self.unicode {
            if c != ch('k') || !self.has_named_captures(in_class) {
                self.adv(1);
                return Ok(c);
            }
            return Err(msg::INVALID_ESCAPE);
        }
        if is_syntax_char(c) || c == ch('/') {
            self.adv(1);
            return Ok(c);
        }
        if self.vmode && in_class && is_class_set_reserved_punctuator(c) {
            self.adv(1);
            return Ok(c);
        }
        Err(msg::INVALID_ESCAPE)
    }

    // ----- character classes (no v flag) -----

    fn parse_class(&mut self) -> PResult<()> {
        self.adv(1);
        let negated = if self.cur() == ch('^') {
            self.adv(1);
            true
        } else {
            false
        };
        if self.vmode {
            let mut out = Vec::new();
            let info = self.parse_class_v_body(negated, &mut out)?;
            if self.icase {
                flip_lone_negated_property(&mut out);
            }
            if info.empty {
                self.atom_width = 0;
                // regress drops empty strings from classes.
                self.emit_str("(?:");
                self.out.extend(out);
                self.emit_str("|)");
            } else {
                self.out.extend(out);
            }
            return Ok(());
        }
        let mut pieces: Vec<Piece> = Vec::new();
        if self.cur() == ch(']') {
            self.adv(1);
            self.emit_class(negated, &pieces);
            return Ok(());
        }
        while self.has_more() && self.cur() != ch(']') {
            let a = self.parse_class_escape()?;
            if self.cur() == ch('-') {
                self.adv(1);
                if self.cur() == END {
                    // Let the check below report the error.
                    pieces.push(a);
                    break;
                } else if self.cur() == ch(']') {
                    pieces.push(a);
                    pieces.push(Piece::Char(ch('-')));
                    break;
                }
                let b = self.parse_class_escape()?;
                match (&a, &b) {
                    (Piece::Char(x), Piece::Char(y)) => {
                        if x > y {
                            return Err(msg::OUT_OF_ORDER_CHARACTER_CLASS);
                        }
                        pieces.push(Piece::Range(*x, *y));
                    }
                    _ => {
                        if self.unicode {
                            return Err(msg::INVALID_CHARACTER_CLASS);
                        }
                        pieces.push(a);
                        pieces.push(Piece::Char(ch('-')));
                        pieces.push(b);
                    }
                }
            } else {
                pieces.push(a);
            }
        }
        if !self.has_more() {
            return Err(msg::UNTERMINATED_CHARACTER_CLASS);
        }
        self.adv(1);
        self.emit_class(negated, &pieces);
        Ok(())
    }

    /// Writes a (non-v) class for regress.
    fn emit_class(&mut self, negated: bool, pieces: &[Piece]) {
        let mut out: Vec<u32> = vec![ch('[')];
        if negated {
            out.push(ch('^'));
        }
        if self.ci_nonu {
            // Closure under V8's non-unicode Canonicalize, matched case-sensitively.
            let mut set = UnitSet::new();
            for p in pieces {
                match p {
                    Piece::Char(c) => set.add_range(*c, *c),
                    Piece::Range(a, b) => set.add_range(*a, *b),
                    Piece::Escape(e) => set.add_escape(*e),
                    Piece::Text(_) => unreachable!("no property escapes without u"),
                }
            }
            for (a, b) in set.case_closure().ranges() {
                self.render_range(a, b, &mut out);
            }
        } else {
            for p in pieces {
                self.render_piece(p, &mut out);
            }
        }
        out.push(ch(']'));
        self.out.extend(out);
    }

    fn render_range(&self, a: u32, b: u32, out: &mut Vec<u32>) {
        self.render_char(a, out);
        if b > a {
            out.push(ch('-'));
            self.render_char(b, out);
        }
    }

    /// One class piece as regress class contents (without brackets).
    fn render_piece(&self, p: &Piece, out: &mut Vec<u32>) {
        match p {
            Piece::Char(c) => self.render_char(*c, out),
            Piece::Range(a, b) => self.render_range(*a, *b, out),
            Piece::Escape(e @ ('w' | 'W')) if self.icase && self.unicode => {
                // regress does not make ſ and K word characters inside classes under /iu.
                let table: &[(u32, u32)] = if *e == 'w' { &WORD_IU } else { &NON_WORD_IU };
                if self.vmode {
                    out.push(ch('['));
                }
                for &(a, b) in table {
                    self.render_range(a, b, out);
                }
                if self.vmode {
                    out.push(ch(']'));
                }
            }
            Piece::Escape(e) => out.extend([ch('\\'), *e as u32]),
            Piece::Text(t) => out.extend_from_slice(t),
        }
    }

    /// ParseClassEscape (one class atom, not necessarily an escape).
    fn parse_class_escape(&mut self) -> PResult<Piece> {
        if self.cur() != ch('\\') {
            let c = self.cur();
            self.adv(1);
            return Ok(Piece::Char(c));
        }
        let n = self.next();
        match sym(n) {
            Some('b') => {
                self.adv(2);
                return Ok(Piece::Char(8));
            }
            Some('-') if self.unicode => {
                self.adv(2);
                return Ok(Piece::Char(n));
            }
            None => return Err(msg::ESCAPE_AT_END),
            _ => {}
        }
        if let Some(p) = self.try_class_escape(n)? {
            return Ok(p);
        }
        let c = self.parse_char_escape(true)?;
        Ok(Piece::Char(c))
    }

    /// TryParseCharacterClassEscape inside a class (non-v): \d \D \s \S \w \W, and \p \P with u.
    fn try_class_escape(&mut self, n: u32) -> PResult<Option<Piece>> {
        match char::from_u32(n) {
            Some(c @ ('d' | 'D' | 's' | 'S' | 'w' | 'W')) => {
                self.adv(2);
                Ok(Some(Piece::Escape(c)))
            }
            Some('p' | 'P') if self.unicode => {
                self.adv(2);
                let t = self.parse_property(n == ch('P'), false).ok_or(msg::INVALID_CLASS_PROPERTY_NAME)?;
                Ok(Some(Piece::Text(t)))
            }
            _ => Ok(None),
        }
    }

    // ----- character classes with the v flag -----

    /// After '[' and an optional '^'. Writes the regress class to `out`.
    fn parse_class_v_body(&mut self, negated: bool, out: &mut Vec<u32>) -> PResult<SetInfo> {
        let mut inner = Vec::new();
        let info;
        let mut set_operation = false;
        if self.cur() == ch(']') {
            self.adv(1);
            info = SetInfo { may_strings: false, empty: false };
        } else {
            let (ty, first, c) = self.parse_class_set_operand(&mut inner)?;
            if self.cur() == ch('-') && self.next() == ch('-') {
                set_operation = true;
                info = self.parse_class_subtraction(negated, first, &mut inner)?;
            } else if self.cur() == ch('&') && self.next() == ch('&') {
                set_operation = true;
                info = self.parse_class_intersection(negated, first, &mut inner)?;
            } else {
                info = self.parse_class_union(negated, ty, first, c, &mut inner)?;
            }
        }
        out.push(ch('['));
        if negated {
            out.push(ch('^'));
        }
        if negated && set_operation {
            // regress rejects strings anywhere under a negation; V8 only rejects a result
            // that may contain strings.
            out.push(ch('['));
            out.extend(inner);
            out.push(ch(']'));
        } else {
            out.extend(inner);
        }
        out.push(ch(']'));
        Ok(if negated { SetInfo { may_strings: false, empty: false } } else { info })
    }

    fn parse_class_union(
        &mut self,
        negated: bool,
        first_ty: SetOp,
        first: SetInfo,
        first_char: u32,
        out: &mut Vec<u32>,
    ) -> PResult<SetInfo> {
        let mut info = first;
        let mut last = first_ty;
        let mut character = first_char;
        while self.has_more() && self.cur() != ch(']') {
            if self.cur() == ch('-') {
                if self.next() == ch('-') {
                    return Err(msg::INVALID_CLASS_SET_OPERATION);
                }
                if last != SetOp::Char {
                    return Err(msg::INVALID_CHARACTER_CLASS);
                }
                let from = character;
                self.adv(1);
                // The first end is already rendered (possibly as a class of case variants).
                let mut second = Vec::new();
                let (ty, _, c) = self.parse_class_set_operand(&mut second)?;
                if ty != SetOp::Char {
                    return Err(msg::INVALID_CHARACTER_CLASS);
                }
                if from > c {
                    return Err(msg::OUT_OF_ORDER_CHARACTER_CLASS);
                }
                out.push(ch('-'));
                out.extend(second);
                last = SetOp::Range;
            } else {
                if self.cur() == ch('&') && self.next() == ch('&') {
                    return Err(msg::INVALID_CLASS_SET_OPERATION);
                }
                let (ty, m, c) = self.parse_class_set_operand(out)?;
                info.may_strings |= m.may_strings;
                info.empty |= m.empty;
                last = ty;
                character = c;
            }
        }
        if !self.has_more() {
            return Err(msg::UNTERMINATED_CHARACTER_CLASS);
        }
        self.adv(1);
        if negated && info.may_strings {
            return Err(msg::NEGATED_CHARACTER_CLASS_WITH_STRINGS);
        }
        Ok(info)
    }

    fn parse_class_intersection(&mut self, negated: bool, first: SetInfo, out: &mut Vec<u32>) -> PResult<SetInfo> {
        let mut info = first;
        while self.has_more() && self.cur() != ch(']') {
            if self.cur() != ch('&') || self.next() != ch('&') {
                return Err(msg::INVALID_CLASS_SET_OPERATION);
            }
            self.adv(2);
            out.extend([ch('&'), ch('&')]);
            if self.cur() == ch('&') {
                return Err(msg::INVALID_CHARACTER_IN_CLASS);
            }
            let (_, m, _) = self.parse_class_set_operand(out)?;
            if !m.may_strings {
                info.may_strings = false;
            }
            info.empty &= m.empty;
        }
        if !self.has_more() {
            return Err(msg::UNTERMINATED_CHARACTER_CLASS);
        }
        if negated && info.may_strings {
            return Err(msg::NEGATED_CHARACTER_CLASS_WITH_STRINGS);
        }
        self.adv(1);
        Ok(info)
    }

    fn parse_class_subtraction(&mut self, negated: bool, first: SetInfo, out: &mut Vec<u32>) -> PResult<SetInfo> {
        if negated && first.may_strings {
            return Err(msg::NEGATED_CHARACTER_CLASS_WITH_STRINGS);
        }
        let mut info = first;
        while self.has_more() && self.cur() != ch(']') {
            if self.cur() != ch('-') || self.next() != ch('-') {
                return Err(msg::INVALID_CLASS_SET_OPERATION);
            }
            self.adv(2);
            out.extend([ch('-'), ch('-')]);
            let (_, m, _) = self.parse_class_set_operand(out)?;
            if m.empty {
                info.empty = false;
            }
        }
        if !self.has_more() {
            return Err(msg::UNTERMINATED_CHARACTER_CLASS);
        }
        self.adv(1);
        Ok(info)
    }

    /// ParseClassSetOperand. Returns (type, strings info, the character for Char).
    fn parse_class_set_operand(&mut self, out: &mut Vec<u32>) -> PResult<(SetOp, SetInfo, u32)> {
        let none = SetInfo { may_strings: false, empty: false };
        let c = self.cur();
        if c == ch('\\') {
            let n = self.next();
            if n == ch('q') {
                let info = self.parse_class_string_disjunction(out)?;
                return Ok((SetOp::StringDisjunction, info, 0));
            }
            match char::from_u32(n) {
                Some(e @ ('d' | 'D' | 's' | 'S' | 'w' | 'W')) => {
                    self.adv(2);
                    self.render_piece(&Piece::Escape(e), out);
                    return Ok((SetOp::Escape, none, 0));
                }
                Some('p' | 'P') => {
                    self.adv(2);
                    let (t, strings) =
                        self.parse_property_ext(n == ch('P'), true).ok_or(msg::INVALID_CLASS_PROPERTY_NAME)?;
                    out.extend(t);
                    return Ok((SetOp::Escape, SetInfo { may_strings: strings, empty: false }, 0));
                }
                _ => {}
            }
        }
        if c == ch('[') {
            self.adv(1);
            let negated = if self.cur() == ch('^') {
                self.adv(1);
                true
            } else {
                false
            };
            let info = self.parse_class_v_body(negated, out)?;
            return Ok((SetOp::Nested, info, 0));
        }
        let c = self.parse_class_set_character()?;
        self.render_char(c, out);
        Ok((SetOp::Char, none, c))
    }

    /// ParseClassSetCharacter.
    fn parse_class_set_character(&mut self) -> PResult<u32> {
        let c = self.cur();
        if c == ch('\\') {
            let n = self.next();
            if n == ch('b') {
                self.adv(2);
                return Ok(8);
            }
            if n == END {
                return Err(msg::ESCAPE_AT_END);
            }
            return self.parse_char_escape(true);
        }
        if is_class_set_syntax_char(c) {
            return Err(msg::INVALID_CHARACTER_IN_CLASS);
        }
        if is_double_punctuator_char(c) && self.next() == c {
            return Err(msg::INVALID_CLASS_SET_OPERATION);
        }
        self.adv(1);
        Ok(c)
    }

    /// ParseClassStringDisjunction: at "\q". Rendered as a nested class holding the
    /// one-character strings as characters (regress treats them as strings, which breaks
    /// negation) and the longer ones in a `\q{}`; empty strings (which regress drops) are
    /// reported in `SetInfo::empty`.
    fn parse_class_string_disjunction(&mut self, out: &mut Vec<u32>) -> PResult<SetInfo> {
        self.adv(2);
        if self.cur() != ch('{') {
            return Err(msg::INVALID_ESCAPE);
        }
        self.adv(1);
        let mut strings: Vec<Vec<u32>> = vec![Vec::new()];
        while self.has_more() && self.cur() != ch('}') {
            if self.cur() == ch('|') {
                strings.push(Vec::new());
                self.adv(1);
            } else {
                let c = self.parse_class_set_character()?;
                strings.last_mut().unwrap().push(c);
            }
        }
        self.adv(1);
        let mut info = SetInfo { may_strings: false, empty: false };
        out.push(ch('['));
        let mut multi = Vec::new();
        // (0028) The one-character strings in a `\q{}` of their own: the
        // vendored regress takes them as characters, folded but not closed
        // under case with `i`, as V8 has them (`/[\q{a}]/iv` takes no `A`).
        let mut single = Vec::new();
        for s in &strings {
            match s.len() {
                0 => {
                    info.may_strings = true;
                    info.empty = true;
                }
                1 => {
                    if !single.is_empty() {
                        single.push(ch('|'));
                    }
                    self.render_char(s[0], &mut single);
                }
                _ => {
                    info.may_strings = true;
                    if !multi.is_empty() {
                        multi.push(ch('|'));
                    }
                    for &c in s {
                        self.render_char(c, &mut multi);
                    }
                }
            }
        }
        for part in [single, multi] {
            if !part.is_empty() {
                out.extend("\\q{".chars().map(|c| c as u32));
                out.extend(part);
                out.push(ch('}'));
            }
        }
        out.push(ch(']'));
        Ok(info)
    }
}
