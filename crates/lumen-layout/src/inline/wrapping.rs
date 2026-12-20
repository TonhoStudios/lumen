//! Word breaking and emergency wrapping.
use super::*;
use lumen_css::{OverflowWrap, WordBreak};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Policy {
    Whole,
    Emergency,
    Anywhere,
    BetweenUnits,
}

fn is_east_asian_letter(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3041..=0x3096 | 0x30a1..=0x30fa | 0x3400..=0x4dbf
            | 0x4e00..=0x9fff | 0xac00..=0xd7a3 | 0x20000..=0x2a6df
    )
}

pub(super) fn policy(style: &ComputedStyle, text: &str) -> Policy {
    if !style.white_space.wraps() {
        return Policy::Whole;
    }
    // Allow ordinary breaks in uninterrupted Han, kana and Hangul runs.
    // Mixed punctuation needs language-specific line breaking rules.
    if style.word_break == WordBreak::BreakAll
        || (style.word_break != WordBreak::KeepAll && text.chars().all(is_east_asian_letter))
    {
        return Policy::BetweenUnits;
    }
    if style.word_break == WordBreak::BreakWord {
        return Policy::Anywhere;
    }
    match style.overflow_wrap {
        OverflowWrap::Normal => Policy::Whole,
        OverflowWrap::BreakWord => Policy::Emergency,
        OverflowWrap::Anywhere => Policy::Anywhere,
    }
}

/// Only keep the pending space when at least one complete unit fits after it.
pub(super) fn starts_here(cluster: &[InlineAtom], mut remaining: f32) -> bool {
    for atom in cluster {
        match &atom.kind {
            InlineAtomKind::SpanEdge { width, .. } => remaining -= width,
            InlineAtomKind::Word {
                wrap: Policy::BetweenUnits,
                text,
                spacing,
                font,
                font_size,
                ..
            } => {
                return units(text).next().is_some_and(|unit| {
                    spacing.measure(font, unit, *font_size) <= remaining + 1e-3
                });
            }
            _ => return false,
        }
    }
    false
}

// Keep common combining sequences, flags and joined emoji together without
// allocating a boundary table proportional to the length of the word.
pub(crate) fn units(text: &str) -> impl Iterator<Item = &str> {
    let mut chars = text.char_indices().peekable();
    std::iter::from_fn(move || {
        let (start, first) = chars.next()?;
        let regional = |ch: char| ('\u{1f1e6}'..='\u{1f1ff}').contains(&ch);
        if regional(first) {
            chars.next_if(|&(_, ch)| regional(ch));
        }
        while let Some(&(_, ch)) = chars.peek() {
            match ch as u32 {
                0x300..=0x36f
                | 0x1ab0..=0x1aff
                | 0x1dc0..=0x1dff
                | 0x20d0..=0x20ff
                | 0xfe00..=0xfe0f
                | 0xfe20..=0xfe2f
                | 0x1f3fb..=0x1f3ff
                | 0xe0020..=0xe007f
                | 0xe0100..=0xe01ef => {
                    chars.next();
                }
                0x200d => {
                    chars.next();
                    chars.next();
                }
                _ => break,
            }
        }
        Some(&text[start..chars.peek().map_or(text.len(), |&(i, _)| i)])
    })
}

pub(super) fn can_split(atom: &InlineAtom) -> bool {
    matches!(&atom.kind, InlineAtomKind::Word {wrap, ..} if *wrap != Policy::Whole)
}

pub(super) fn min_width(atom: &InlineAtom) -> f32 {
    match &atom.kind {
        InlineAtomKind::Word {
            wrap: Policy::Anywhere | Policy::BetweenUnits,
            spacing,
            text,
            font,
            font_size,
            ..
        } => units(text)
            .map(|s| spacing.measure(font, s, *font_size))
            .fold(0.0, f32::max),
        _ => atom.width(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn place_word(
    mut atom: InlineAtom,
    items: &mut Vec<PositionedItem>,
    x: &mut f32,
    wrap_indent: f32,
    lines: &mut Vec<PositionedLine>,
    band: &mut LineBand,
    container: LineBand,
    style: &ComputedStyle,
    floats: Option<&crate::block::FloatBandTracker>,
    budget: &mut BudgetTracker,
) {
    let InlineAtomKind::Word {
        spacing,
        text,
        font,
        font_size,
        ..
    } = &mut atom.kind
    else {
        return;
    };
    // Clone only the empty template, never the unconsumed suffix.
    let source = std::mem::take(text);
    let spacing = *spacing;
    let font = font.clone();
    let size = *font_size;
    let mut start = 0;
    let mut end = 0;
    let mut width = 0.0;
    for unit in units(&source) {
        let advance = spacing.measure(&font, unit, size);
        if *x + width + advance > band.width + 1e-3
            && (start < end
                || items.iter().any(|item| {
                    matches!(
                        item.atom.kind,
                        InlineAtomKind::Word { .. }
                            | InlineAtomKind::MarkerImage { .. }
                            | InlineAtomKind::InlineBlock { .. }
                            | InlineAtomKind::PseudoInlineBlock { .. }
                    )
                }))
        {
            if !budget.try_step() {
                return;
            }
            if start < end {
                append(items, *x, atom.clone(), &source[start..end], width);
            }
            let line = finalize_line(std::mem::take(items), *x + width, true, style, *band);
            *band = LineBand {
                y: band.y + line.line_height,
                ..container
            }
            .beside_floats(floats, budget);
            lines.push(line);
            *x = wrap_indent;
            start = end;
            width = 0.0;
        }
        width += advance;
        end += unit.len();
    }
    append(items, *x, atom, &source[start..], width);
    *x += width;
}

fn append(
    items: &mut Vec<PositionedItem>,
    x_rel: f32,
    mut atom: InlineAtom,
    part: &str,
    advance: f32,
) {
    if let InlineAtomKind::Word { text, width, .. } = &mut atom.kind {
        text.push_str(part);
        *width = advance;
    }
    items.push(PositionedItem { x_rel, atom });
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_accents_flags_and_joined_emoji_together() {
        assert_eq!(
            super::units("e\u{301}🇧🇷👩🏽‍💻!").collect::<Vec<_>>(),
            ["e\u{301}", "🇧🇷", "👩🏽‍💻", "!"]
        );
    }
}
