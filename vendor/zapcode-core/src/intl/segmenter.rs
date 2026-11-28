//! `Intl.Segmenter` on ICU4X's segmenters (dictionary-based word breaking for CJK and
//! South-East Asian scripts, as ICU4C does).

use super::locale::{negotiate, supported_locales, Service};
use super::*;
use icu::locale::LanguageIdentifier;
use icu::segmenter::options::{SentenceBreakOptions, WordBreakOptions};
use icu::segmenter::{GraphemeClusterSegmenter, SentenceSegmenter, WordSegmenter};
use std::cell::RefCell;
use std::collections::HashMap;

/// One segment as yielded by `segment(text)[Symbol.iterator]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    /// The segment text.
    pub segment: String,
    /// Start offset in UTF-16 code units.
    pub index: usize,
    /// `isWordLike` (only for granularity "word").
    pub is_word_like: Option<bool>,
}

/// A segment of UTF-16 input: code-unit range and `isWordLike`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment16 {
    /// Start offset (UTF-16 code units).
    pub start: usize,
    /// End offset (UTF-16 code units).
    pub end: usize,
    /// `isWordLike` (only for granularity "word").
    pub is_word_like: Option<bool>,
}

/// `Intl.Segmenter` with its resolved options.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segmenter {
    locale: String,
    granularity: String,
}

thread_local! {
    static WORD: RefCell<HashMap<String, WordSegmenter>> = RefCell::new(HashMap::new());
    static SENT: RefCell<HashMap<String, SentenceSegmenter>> = RefCell::new(HashMap::new());
}

impl Segmenter {
    /// `new Intl.Segmenter(locales, options)`.
    pub fn new(locales: &[String], get: Get) -> Result<Segmenter> {
        let c = "Intl.Segmenter";
        let req = locale::canonicalize_list(locales)?;
        get_string_opt(get, "localeMatcher", &["lookup", "best fit"], c)?;
        let neg = negotiate(Service::Segmenter, &req)?;
        let granularity = get_string_opt(get, "granularity", &["grapheme", "word", "sentence"], c)?
            .unwrap_or_else(|| "grapheme".into());
        Ok(Segmenter { locale: neg.data_locale, granularity })
    }

    /// `resolvedOptions()`.
    pub fn resolved_options(&self) -> Vec<(String, OptVal)> {
        vec![("locale".into(), s(&self.locale)), ("granularity".into(), s(&self.granularity))]
    }

    /// `Intl.Segmenter.supportedLocalesOf(locales)`.
    pub fn supported_locales_of(locales: &[String]) -> Result<Vec<String>> {
        supported_locales(Service::Segmenter, locales)
    }

    fn langid(&self) -> LanguageIdentifier {
        self.locale.parse().unwrap_or(icu::locale::langid!("und"))
    }

    /// Segments UTF-16 text (lone surrogates allowed): boundaries and word-likeness.
    pub fn segment_utf16(&self, text: &[u16]) -> Vec<Segment16> {
        let mut out = Vec::new();
        let mut push = |b: &[usize], wl: Option<Vec<bool>>| {
            for i in 1..b.len() {
                out.push(Segment16 { start: b[i - 1], end: b[i], is_word_like: wl.as_ref().map(|w| w[i - 1]) });
            }
        };
        match self.granularity.as_str() {
            "word" => WORD.with(|m| {
                let mut m = m.borrow_mut();
                let seg = m.entry(self.locale.clone()).or_insert_with(|| {
                    let l = self.langid();
                    let mut o = WordBreakOptions::default();
                    o.content_locale = Some(&l);
                    WordSegmenter::try_new_dictionary(o).expect("segmenter data")
                });
                let mut b = vec![];
                let mut wl = vec![];
                let mut prev = 0;
                for (i, t) in seg.as_borrowed().segment_utf16(text).iter_with_word_type() {
                    if i > 0 {
                        // ICU4X reports the status of the segment's last character class (e.g. None
                        // after a combining mark or for dictionary-segmented CJK); ICU4C reports the
                        // rule that matched, which is word-like whenever the segment starts with a
                        // letter, digit, kana or ideograph.
                        let first = char::decode_utf16(text[prev..i].iter().copied()).next();
                        let alnum = matches!(first, Some(Ok(c)) if c.is_alphanumeric());
                        wl.push(t.is_word_like() || alnum);
                    }
                    prev = i;
                    b.push(i);
                }
                if text.is_empty() {
                    b.clear();
                }
                push(&b, Some(wl));
            }),
            "sentence" => SENT.with(|m| {
                let mut m = m.borrow_mut();
                let seg = m.entry(self.locale.clone()).or_insert_with(|| {
                    let l = self.langid();
                    let mut o = SentenceBreakOptions::default();
                    o.content_locale = Some(&l);
                    SentenceSegmenter::try_new(o).expect("segmenter data")
                });
                let b: Vec<usize> = seg.as_borrowed().segment_utf16(text).collect();
                push(&b, None);
            }),
            _ => {
                let b: Vec<usize> = GraphemeClusterSegmenter::new().segment_utf16(text).collect();
                push(&b, None);
            }
        }
        out
    }

    /// Segments a string; indices are in UTF-16 code units, as in JS.
    pub fn segment(&self, text: &str) -> Vec<Segment> {
        let u: Vec<u16> = text.encode_utf16().collect();
        self.segment_utf16(&u)
            .into_iter()
            .map(|s| Segment {
                segment: String::from_utf16_lossy(&u[s.start..s.end]),
                index: s.start,
                is_word_like: s.is_word_like,
            })
            .collect()
    }
}
