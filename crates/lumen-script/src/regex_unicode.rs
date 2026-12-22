//! Unicode properties for `\p{...}` in regular expressions.
//!
//! General categories, binary properties and scripts come from the complete tables of the
//! Unicode Character Database in [`properties`] and [`scripts`].

mod properties;
mod scripts;

use properties::{PropertyTable, BINARY_PROPERTIES, GENERAL_CATEGORIES};
use scripts::Flat;

/// A property `\p{...}` can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnicodeProperty {
    Any,
    Ascii,
    /// Every code point outside a table (`Assigned` is outside `Cn`).
    Not(&'static [Flat]),
    /// The code points of a table: the union of its sorted flat `[lo, hi, ...]` ranges.
    Table(&'static [Flat]),
}

/// Binary search over sorted flat `[lo, hi, lo, hi, ...]` ranges.
fn in_flat(flat: &[u32], code: u32) -> bool {
    let pairs = flat.len() / 2;
    // First range whose upper bound is at least `code`.
    let (mut lo, mut hi) = (0, pairs);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if flat[mid * 2 + 1] < code {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo < pairs && flat[lo * 2] <= code
}

fn table(tables: &'static [PropertyTable], name: &str) -> Option<UnicodeProperty> {
    tables
        .iter()
        .find(|table| table.names.contains(&name))
        .map(|table| UnicodeProperty::Table(table.ranges))
}

impl UnicodeProperty {
    /// Reads `L`, `Letter`, `General_Category=Lu`, `Script=Latin`, `Emoji`, ... by the names
    /// and aliases of the Unicode Character Database, matched exactly as ECMAScript requires.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (key, value) = text.split_once('=').unwrap_or(("", text));
        match key {
            "Script" | "sc" => Self::script(value, false),
            "Script_Extensions" | "scx" => Self::script(value, true),
            "General_Category" | "gc" => table(GENERAL_CATEGORIES, value),
            "" => match value {
                "Any" => Some(Self::Any),
                "ASCII" => Some(Self::Ascii),
                "Assigned" => match table(GENERAL_CATEGORIES, "Cn")? {
                    Self::Table(unassigned) => Some(Self::Not(unassigned)),
                    _ => None,
                },
                // Properties of strings, which only the `v` flag allows: their single code
                // points are pictographs.
                "RGI_Emoji" | "Basic_Emoji" => table(BINARY_PROPERTIES, "Extended_Pictographic"),
                _ => table(GENERAL_CATEGORIES, value).or_else(|| table(BINARY_PROPERTIES, value)),
            },
            _ => None,
        }
    }

    /// `Script=` (`extensions == false`) or `Script_Extensions=` by long or short name.
    fn script(name: &str, extensions: bool) -> Option<Self> {
        let table = scripts::SCRIPTS
            .iter()
            .find(|table| table.names.contains(&name))?;
        Some(Self::Table(if extensions {
            std::slice::from_ref(&table.extensions)
        } else {
            std::slice::from_ref(&table.script)
        }))
    }

    pub(crate) fn contains(self, ch: char) -> bool {
        let code = ch as u32;
        match self {
            Self::Any => true,
            Self::Ascii => ch.is_ascii(),
            Self::Not(flats) => !flats.iter().any(|flat| in_flat(flat, code)),
            Self::Table(flats) => flats.iter().any(|flat| in_flat(flat, code)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(property: &str, ch: char) -> bool {
        UnicodeProperty::parse(property)
            .unwrap_or_else(|| panic!("{property} is a property"))
            .contains(ch)
    }

    #[test]
    fn properties_follow_the_unicode_character_database() {
        assert!(has("Sentence_Terminal", '.') && has("STerm", '\u{3002}'));
        assert!(!has("Sentence_Terminal", ','));
        assert!(has("Terminal_Punctuation", ',') && has("Quotation_Mark", '\u{201C}'));
        // `Dash` is not `Dash_Punctuation`: U+2212 MINUS SIGN is a dash and a math symbol.
        assert!(has("Dash", '\u{2212}') && !has("Pd", '\u{2212}') && has("Sm", '\u{2212}'));
        assert!(has("Alphabetic", '\u{0345}') && !has("L", '\u{0345}'));
        assert!(has("Lt", '\u{01C5}') && has("LC", '\u{01C5}') && has("Cased_Letter", 'a'));
        assert!(has("Combining_Mark", '\u{0301}') && has("gc=Mn", '\u{0301}'));
        assert!(has("Cn", '\u{0378}') && !has("Assigned", '\u{0378}') && has("Assigned", 'a'));
        assert!(has("C", '\u{0378}') && has("Other", '\u{0000}'));
        assert!(has("Bidi_Mirrored", '(') && has("Bidi_M", '\u{2039}'));
        assert!(has("Changes_When_NFKC_Casefolded", 'A') && !has("CWKCF", 'a'));
        assert!(has("Extended_Pictographic", '\u{1F600}') && has("Emoji", '#'));
        assert!(has("Script=Latin", 'a') && has("scx=Arab", '\u{0640}'));
        for invalid in [
            "Alphanumeric",
            "sentence_terminal",
            "General_Category=Dash",
            "gc=Alphabetic",
            "Script=Lu",
            "Lowercase=Ll",
        ] {
            assert_eq!(UnicodeProperty::parse(invalid), None, "{invalid}");
        }
    }
}
