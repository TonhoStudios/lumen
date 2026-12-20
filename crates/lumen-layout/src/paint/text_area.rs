use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn emit(
    ctx: &mut PaintCtx<'_>,
    fc: &FormControlPaint,
    resolved_font: &Font,
    clip_rect: Rect,
    text_color: Color,
    text_shadow: Option<lumen_css::TextShadowSpec>,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    let asc = resolved_font.ascender(fc.font_size);
    let desc = resolved_font.descender(fc.font_size);
    let text = &fc.display_text;
    let measure = |s: &str| fc.spacing.measure(resolved_font, s, fc.font_size);
    let lines = textarea_lines(text, clip_rect.width, measure);
    let selection = fc.selection.map(|(a, c)| {
        let len = if fc.is_placeholder { 0 } else { text.len() };
        (
            text.floor_char_boundary(a.min(len)),
            text.floor_char_boundary(c.min(len)),
        )
    });
    let height = fc.line_height.max(1.0);
    let visible = ((clip_rect.height / height).floor() as usize).max(1);
    let caret_line =
        selection.map(|(_, c)| lines.partition_point(|r| r.start <= c).saturating_sub(1));
    let first = caret_line.map_or(0, |i| (i + 1).saturating_sub(visible));
    for (row, range) in lines.iter().enumerate().skip(first) {
        let y = clip_rect.y + (row - first) as f32 * height;
        if y >= clip_rect.y + clip_rect.height {
            break;
        }
        let x_at = |offset: usize| {
            clip_rect.x
                + fc.spacing.measure_prefix(
                    resolved_font,
                    &text[range.clone()],
                    fc.font_size,
                    offset - range.start,
                )
        };
        if let Some((anchor, caret)) = selection {
            let start = anchor.min(caret).clamp(range.start, range.end);
            let end = anchor.max(caret).clamp(range.start, range.end);
            let newline_selected = text.as_bytes().get(range.end) == Some(&b'\n')
                && anchor.min(caret) <= range.end
                && anchor.max(caret) > range.end;
            if start < end || newline_selected {
                let x = x_at(start);
                let width = x_at(end) - x + if newline_selected { measure(" ") } else { 0.0 };
                list.push_item(
                    DisplayItem::FillRect {
                        rect: Rect::new(x, y, width, height),
                        color: Color::rgba(176, 210, 252, 255),
                        radii: BorderRadii::ZERO,
                    },
                    ctx.limits,
                )?;
            }
        }
        emit_glyph_run_with_shadow(
            ctx,
            resolved_font,
            clip_rect.x,
            y + (height - (asc - desc)) * 0.5 + asc,
            &text[range.clone()],
            fc.font_size,
            fc.spacing,
            text_color,
            text_shadow,
            glyph_cache,
            list,
        )?;
        if let Some((_, caret)) = selection {
            if caret_line == Some(row) {
                let x = x_at(caret).min(clip_rect.x + clip_rect.width - 1.0);
                list.push_item(
                    DisplayItem::FillRect {
                        rect: Rect::new(x, y, 1.0, height),
                        color: fc.text_color,
                        radii: BorderRadii::ZERO,
                    },
                    ctx.limits,
                )?;
            }
        }
    }
    Ok(())
}

/// Preserve byte offsets across explicit newlines, wrapped words and empty lines.
fn textarea_lines(
    text: &str,
    width: f32,
    advance: impl Fn(&str) -> f32,
) -> Vec<std::ops::Range<usize>> {
    let mut lines = Vec::new();
    let mut start = 0;
    for paragraph in text.split('\n') {
        let mut idx = start;
        let mut used = 0.0;
        let mut word_start = start;
        let mut word_width = 0.0;
        for unit in crate::inline::units(paragraph) {
            let w = advance(unit);
            let space = unit.starts_with(char::is_whitespace);
            if idx > start && used + w > width {
                if word_start > start && !space {
                    lines.push(start..word_start);
                    start = word_start;
                    used = word_width;
                }
                // The word itself may still exceed the full line width.
                if idx > start && used + w > width {
                    lines.push(start..idx);
                    start = idx;
                    word_start = idx;
                    used = 0.0;
                    word_width = 0.0;
                }
            }
            used += w;
            word_width += w;
            idx += unit.len();
            if space {
                word_start = idx;
                word_width = 0.0;
            }
        }
        lines.push(start..idx);
        start = idx + 1;
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_lines_keep_marks_and_joined_emoji_with_their_base() {
        let text = "x e\u{301}👩🏽‍💻yz";
        let lines = textarea_lines(text, 2.0, |_| 1.0);
        let slices: Vec<_> = lines.into_iter().map(|r| &text[r]).collect();
        assert_eq!(slices, ["x ", "e\u{301}👩🏽‍💻", "yz"]);
    }

    #[test]
    fn wrapping_preserves_newlines_trailing_spaces_and_utf8_boundaries() {
        let text = "ação  é\n\nfim\n";
        let lines = textarea_lines(text, 4.0, |_| 1.0);
        let slices: Vec<_> = lines.into_iter().map(|r| &text[r]).collect();
        assert_eq!(slices, ["ação", "  é", "", "fim", ""]);
    }
}
