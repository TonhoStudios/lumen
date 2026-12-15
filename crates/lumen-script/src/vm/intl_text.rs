//! Text algorithms behind `Intl.Segmenter`, `Intl.RelativeTimeFormat` and `Intl.ListFormat`,
//! in English.
//!
//! Segmentation approximates the Unicode text segmentation rules: a grapheme is a code point
//! with the combining marks, variation selectors, emoji modifiers and zero-width-joiner
//! sequences that follow it (and regional indicators in pairs); a word is a run of letters,
//! digits and marks, with apostrophes and periods between letters; a sentence ends after
//! `.`, `!` or `?` and the spaces that follow.

/// One segment: its text, its index in UTF-16 code units, and for words whether it is
/// word-like (letters or digits rather than spaces and punctuation).
pub(super) struct Segment {
    pub(super) text: String,
    pub(super) index: usize,
    pub(super) word_like: Option<bool>,
}

/// How `Intl.Segmenter` splits text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Granularity {
    Grapheme,
    Word,
    Sentence,
}

impl Granularity {
    pub(super) fn parse(name: &str) -> Self {
        match name {
            "word" => Self::Word,
            "sentence" => Self::Sentence,
            _ => Self::Grapheme,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Grapheme => "grapheme",
            Self::Word => "word",
            Self::Sentence => "sentence",
        }
    }
}

/// Code points that stay with the code point before them in a grapheme.
fn extends_grapheme(ch: char) -> bool {
    let code = u32::from(ch);
    matches!(code, 0xFE00..=0xFE0F | 0xE0100..=0xE01EF | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F)
        || (!ch.is_ascii()
            && !ch.is_alphanumeric()
            && !matches!(
                ch,
                '\u{200C}' | '\u{203F}' | '\u{2040}' | '\u{2054}' | '\u{FF3F}'
            )
            && !('\u{FE33}'..='\u{FE34}').contains(&ch)
            && !('\u{FE4D}'..='\u{FE4F}').contains(&ch)
            && !matches!(
                ch,
                '\u{00B7}' | '\u{0387}' | '\u{1369}'..='\u{1371}' | '\u{19DA}'
            )
            && crate::ident_chars::is_id_continue(ch))
}

fn is_regional_indicator(ch: char) -> bool {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&ch)
}

/// The graphemes of `text` as byte ranges.
fn grapheme_ranges(text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let start = chars[i].0;
        let first = chars[i].1;
        i += 1;
        // CR LF and a pair of regional indicators (a flag) are one grapheme each.
        let pairs_with_next = chars.get(i).is_some_and(|&(_, c)| {
            (first == '\r' && c == '\n')
                || (is_regional_indicator(first) && is_regional_indicator(c))
        });
        if pairs_with_next {
            i += 1;
        }
        loop {
            match chars.get(i) {
                Some(&(_, c)) if extends_grapheme(c) => i += 1,
                // A zero-width joiner keeps the next code point in the grapheme.
                Some(&(_, '\u{200D}')) => i += if i + 1 < chars.len() { 2 } else { 1 },
                _ => break,
            }
        }
        let end = chars.get(i).map_or(text.len(), |&(offset, _)| offset);
        ranges.push((start, end));
    }
    ranges
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || extends_grapheme(ch)
}

/// The words, spaces and punctuation of `text` as byte ranges, each with whether it is
/// word-like.
fn word_ranges(text: &str) -> Vec<(usize, usize, bool)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let start = chars[i].0;
        let first = chars[i].1;
        let word_like = is_word_char(first) && !extends_grapheme(first);
        i += 1;
        if word_like {
            while let Some(&(_, c)) = chars.get(i) {
                let joins_letters = matches!(c, '\'' | '\u{2019}' | '.' | ':')
                    && chars.get(i + 1).is_some_and(|&(_, n)| n.is_alphanumeric())
                    && chars[i - 1].1.is_alphanumeric();
                if is_word_char(c) || joins_letters {
                    i += 1;
                } else {
                    break;
                }
            }
        } else if first.is_whitespace() && first != '\n' && first != '\r' {
            while chars
                .get(i)
                .is_some_and(|&(_, c)| c.is_whitespace() && c != '\n' && c != '\r')
            {
                i += 1;
            }
        } else {
            while chars.get(i).is_some_and(|&(_, c)| extends_grapheme(c)) {
                i += 1;
            }
        }
        let end = chars.get(i).map_or(text.len(), |&(offset, _)| offset);
        ranges.push((start, end, word_like));
    }
    ranges
}

/// The sentences of `text` as byte ranges.
fn sentence_ranges(text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i].1;
        i += 1;
        if matches!(ch, '.' | '!' | '?' | '\u{3002}') || ch == '\n' {
            while chars
                .get(i)
                .is_some_and(|&(_, c)| matches!(c, '.' | '!' | '?' | '"' | '\'' | ')'))
            {
                i += 1;
            }
            let next_is_space = chars.get(i).is_none_or(|&(_, c)| c.is_whitespace());
            if ch == '\n' || next_is_space {
                while chars.get(i).is_some_and(|&(_, c)| c.is_whitespace()) {
                    i += 1;
                }
                let end = chars.get(i).map_or(text.len(), |&(offset, _)| offset);
                ranges.push((start, end));
                start = end;
            }
        }
    }
    if start < text.len() {
        ranges.push((start, text.len()));
    }
    ranges
}

/// Splits `text`; at most `max_segments` segments are produced.
pub(super) fn segments(text: &str, granularity: Granularity, max_segments: usize) -> Vec<Segment> {
    let ranges: Vec<(usize, usize, Option<bool>)> = match granularity {
        Granularity::Grapheme => grapheme_ranges(text)
            .into_iter()
            .map(|(s, e)| (s, e, None))
            .collect(),
        Granularity::Word => word_ranges(text)
            .into_iter()
            .map(|(s, e, w)| (s, e, Some(w)))
            .collect(),
        Granularity::Sentence => sentence_ranges(text)
            .into_iter()
            .map(|(s, e)| (s, e, None))
            .collect(),
    };
    let mut utf16_index = 0;
    let mut previous_end = 0;
    let mut out = Vec::with_capacity(ranges.len().min(max_segments));
    for (start, end, word_like) in ranges.into_iter().take(max_segments) {
        utf16_index += text[previous_end..start].encode_utf16().count();
        let piece = &text[start..end];
        out.push(Segment {
            text: piece.to_string(),
            index: utf16_index,
            word_like,
        });
        utf16_index += piece.encode_utf16().count();
        previous_end = end;
    }
    out
}

/// `Intl.RelativeTimeFormat#format` in English; `None` for an unknown unit.
pub(super) fn relative_time(value: f64, unit: &str, numeric_auto: bool) -> Option<String> {
    let unit = unit.strip_suffix('s').unwrap_or(unit);
    if !matches!(
        unit,
        "second" | "minute" | "hour" | "day" | "week" | "month" | "quarter" | "year"
    ) {
        return None;
    }
    if numeric_auto && value.fract() == 0.0 {
        let special = match (unit, value as i64) {
            ("day", -1) => Some("yesterday".to_string()),
            ("day", 0) => Some("today".to_string()),
            ("day", 1) => Some("tomorrow".to_string()),
            ("second", 0) => Some("now".to_string()),
            ("minute" | "hour", 0) => Some(format!("this {unit}")),
            ("week" | "month" | "quarter" | "year", -1) => Some(format!("last {unit}")),
            ("week" | "month" | "quarter" | "year", 0) => Some(format!("this {unit}")),
            ("week" | "month" | "quarter" | "year", 1) => Some(format!("next {unit}")),
            _ => None,
        };
        if special.is_some() {
            return special;
        }
    }
    if !value.is_finite() {
        return None;
    }
    let past = value < 0.0 || (value == 0.0 && value.is_sign_negative());
    let amount = value.abs();
    let number = super::intl::format_number(amount, 1, 0, 3, true);
    let plural = if amount == 1.0 { "" } else { "s" };
    Some(if past {
        format!("{number} {unit}{plural} ago")
    } else {
        format!("in {number} {unit}{plural}")
    })
}

/// How `Intl.ListFormat` joins items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ListKind {
    Conjunction,
    Disjunction,
    Unit,
}

impl ListKind {
    pub(super) fn parse(name: &str) -> Self {
        match name {
            "disjunction" => Self::Disjunction,
            "unit" => Self::Unit,
            _ => Self::Conjunction,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Conjunction => "conjunction",
            Self::Disjunction => "disjunction",
            Self::Unit => "unit",
        }
    }
}

/// `Intl.ListFormat#format` in English (long style): `a, b, and c`.
pub(super) fn list_format(items: &[String], kind: ListKind) -> String {
    let word = match kind {
        ListKind::Conjunction => Some("and"),
        ListKind::Disjunction => Some("or"),
        ListKind::Unit => None,
    };
    match (items, word) {
        ([], _) => String::new(),
        ([only], _) => only.clone(),
        ([a, b], Some(word)) => format!("{a} {word} {b}"),
        ([a, b], None) => format!("{a}, {b}"),
        ([init @ .., last], Some(word)) => format!("{}, {word} {last}", init.join(", ")),
        ([init @ .., last], None) => format!("{}, {last}", init.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(text: &str, granularity: Granularity) -> Vec<String> {
        segments(text, granularity, 1000)
            .into_iter()
            .map(|s| s.text)
            .collect()
    }

    #[test]
    fn splits_graphemes_words_and_sentences() {
        assert_eq!(
            texts("e\u{301}a👍🏽🇧🇷", Granularity::Grapheme),
            ["e\u{301}", "a", "👍🏽", "🇧🇷"]
        );
        assert_eq!(
            texts("Don't stop, 3.5 now!", Granularity::Word),
            ["Don't", " ", "stop", ",", " ", "3.5", " ", "now", "!"]
        );
        let words = segments("a  b", Granularity::Word, 10);
        assert_eq!(words[2].index, 3);
        assert_eq!(words[1].word_like, Some(false));
        assert_eq!(
            texts("Hi there. How are you? Fine", Granularity::Sentence),
            ["Hi there. ", "How are you? ", "Fine"]
        );
        let emoji = segments("👍x", Granularity::Grapheme, 10);
        assert_eq!(emoji[1].index, 2);
        assert_eq!(segments("abc", Granularity::Grapheme, 2).len(), 2);
    }

    #[test]
    fn formats_relative_times_and_lists() {
        assert_eq!(
            relative_time(-3.0, "days", false).as_deref(),
            Some("3 days ago")
        );
        assert_eq!(
            relative_time(1.0, "hour", false).as_deref(),
            Some("in 1 hour")
        );
        assert_eq!(
            relative_time(-1.0, "day", true).as_deref(),
            Some("yesterday")
        );
        assert_eq!(
            relative_time(0.0, "year", true).as_deref(),
            Some("this year")
        );
        assert_eq!(
            relative_time(2.0, "week", true).as_deref(),
            Some("in 2 weeks")
        );
        assert_eq!(relative_time(1.0, "fortnight", false), None);
        let items = |list: &[&str]| list.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(
            list_format(&items(&["a", "b", "c"]), ListKind::Conjunction),
            "a, b, and c"
        );
        assert_eq!(
            list_format(&items(&["a", "b"]), ListKind::Disjunction),
            "a or b"
        );
        assert_eq!(list_format(&items(&["a", "b"]), ListKind::Unit), "a, b");
    }
}
