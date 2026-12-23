//! Shared advances for wrapping, decoration widths and glyph positions.
use super::{wrapping::units, ComputedStyle, Font};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Spacing {
    letter: f32,
    word: f32,
}

impl From<&ComputedStyle> for Spacing {
    fn from(style: &ComputedStyle) -> Self {
        Self {
            letter: style.letter_spacing.get().unwrap_or_default(),
            word: style.word_spacing.get().unwrap_or_default(),
        }
    }
}

impl Spacing {
    pub(crate) fn measure(self, font: &Font, text: &str, size: f32) -> f32 {
        self.measure_prefix(font, text, size, text.len())
    }

    /// Keep the full line available when a byte offset falls inside a character
    /// group. Only the last character in that group receives letter spacing.
    pub(crate) fn measure_prefix(self, font: &Font, text: &str, size: f32, end: usize) -> f32 {
        if self == Self::default() {
            return font.measure_text(&text[..end], size);
        }
        let mut offset = 0;
        self.characters(text)
            .take_while(|(ch, _)| {
                offset += ch.len_utf8();
                offset <= end
            })
            .map(|(ch, extra)| Self::advance(font.glyph_advance(ch, size), extra))
            .sum()
    }

    /// The spacing of text drawn `scale` times as large.
    pub(crate) fn scaled(self, scale: f32) -> Self {
        Self {
            letter: self.letter * scale,
            word: self.word * scale,
        }
    }

    // Keep the pen monotonic even with large negative spacing.
    pub(crate) fn advance(base: f32, extra: f32) -> f32 {
        let value = base + extra;
        if value.is_finite() {
            value.max(0.0)
        } else {
            base
        }
    }

    pub(crate) fn characters(self, text: &str) -> impl Iterator<Item = (char, f32)> + '_ {
        let mut groups = units(text);
        let mut end = 0;
        text.char_indices().map(move |(i, ch)| {
            let mut extra = if matches!(ch, ' ' | '\u{a0}') {
                self.word
            } else {
                0.0
            };
            if self.letter != 0.0 {
                if i == end {
                    end += groups.next().map_or(0, str::len);
                }
                if i + ch.len_utf8() == end {
                    extra += self.letter;
                }
            }
            (ch, extra)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Spacing;

    #[test]
    fn spacing_follows_combining_marks_and_counts_nonbreaking_spaces() {
        let spacing = Spacing {
            letter: 2.0,
            word: 4.0,
        };
        let extras: Vec<_> = spacing
            .characters("a\u{301}\u{a0}b")
            .map(|(_, extra)| extra)
            .collect();
        assert_eq!(extras, [0.0, 2.0, 6.0, 2.0]);
    }
}
