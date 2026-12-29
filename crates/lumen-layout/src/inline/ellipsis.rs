//! Shorten painted text only. Keep line metrics and inline hit boxes intact.

use super::*;

pub(super) struct Ellipsis {
    marker: Option<PendingTextRun>,
    limit: f32,
    has_content: bool,
    /// Where the text painted so far ends, when the marker closes a clamped line.
    clamped_end: Option<f32>,
}

impl Ellipsis {
    pub(super) fn for_line(
        ctx: &LayoutReadCtx<'_>,
        style: &ComputedStyle,
        line: &PositionedLine,
        line_x: f32,
        baseline_y: f32,
    ) -> Option<Self> {
        let overflows = style.text_overflow_ellipsis
            && style.overflow == lumen_css::Overflow::Hidden
            && line.line_width > line.band.width + 1e-3;
        if !overflows && !line.clamped {
            return None;
        }
        let font = ctx.font_for_style(style);
        let font_size = sanitize_font_size(style.font_size);
        let spacing = Spacing::from(style);
        let text = if font.glyph_id_for_char('…') == 0 {
            "..."
        } else {
            "…"
        };
        let width = spacing.measure(&font, text, font_size);
        // A leading icon can stay in place. If an atomic box itself crosses
        // the marker area, keep normal clipping rather than paint over it.
        let mut has_content = false;
        let mut boxes_end = line.band.x;
        for item in &line.items {
            if item.atom.is_inline_block() {
                if item.x_rel + item.atom.width() > line.band.width - width {
                    return None;
                }
                has_content |= item.atom.width() > 0.0;
                boxes_end = boxes_end.max(line_x + item.x_rel + item.atom.width());
            }
        }
        Some(Self {
            marker: Some(PendingTextRun {
                spacing,
                decorations: style.decorations,
                width,
                x: line.band.x,
                baseline_y,
                text: text.to_owned(),
                font_size,
                color: to_display_color(style.text_paint_color()),
                opacity: 1.0,
                font,
            }),
            limit: line.band.x + line.band.width - width,
            has_content,
            clamped_end: line.clamped.then_some(boxes_end.max(line_x)),
        })
    }

    pub(super) fn emit(&mut self, mut run: PendingTextRun, commands: &mut Vec<LineCommand>) {
        if self.marker.is_none() {
            return;
        }
        if run.x + run.width <= self.limit + 1e-3 {
            self.has_content |= !run.text.is_empty();
            if let Some(end) = self.clamped_end.as_mut() {
                *end = end.max(run.x + run.width);
            }
            emit_text_run(run, commands);
            return;
        }
        let mut end = 0;
        let mut width = 0.0;
        for unit in units(&run.text) {
            let advance = run.spacing.measure(&run.font, unit, run.font_size);
            if run.x + width + advance > self.limit + 1e-3 {
                // If there is no room for both, let the normal clip show the first unit.
                if !self.has_content && end == 0 {
                    end = unit.len();
                    width = advance;
                }
                break;
            }
            end += unit.len();
            width += advance;
        }
        run.text.truncate(end);
        run.width = width;
        let Some(mut marker) = self.marker.take() else {
            return;
        };
        marker.x = run.x + width;
        if end > 0 {
            emit_text_run(run, commands);
        }
        if marker.x <= self.limit + 1e-3 {
            emit_text_run(marker, commands);
        }
    }

    /// Closes a clamped line whose text left room for the marker.
    pub(super) fn finish(self, commands: &mut Vec<LineCommand>) {
        if let (Some(end), Some(mut marker)) = (self.clamped_end, self.marker) {
            if end <= self.limit + 1e-3 {
                marker.x = end;
                emit_text_run(marker, commands);
            }
        }
    }
}
