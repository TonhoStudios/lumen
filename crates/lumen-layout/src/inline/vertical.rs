//! Align inline margin boxes and text runs against the current line.
use super::{sanitize_font_size, sanitize_line_height, ComputedStyle, LayoutReadCtx};
use lumen_css::VerticalAlign;

pub(super) struct LineMetrics {
    height: f32,
    baseline: f32,
    middle: f32,
    text_top: f32,
    text_bottom: f32,
    em: f32,
}

impl LineMetrics {
    pub(super) fn new(
        ctx: &LayoutReadCtx<'_>,
        style: &ComputedStyle,
        baseline: f32,
        height: f32,
    ) -> Self {
        let font = ctx.font_for_style(style);
        let em = sanitize_font_size(style.font_size);
        let x = font.glyph_id_for_char('x');
        let x_height = font
            .glyph_metrics(x, em)
            .filter(|g| x != 0 && g.bounds_ymax > 0)
            .map_or(em * 0.5, |g| {
                f32::from(g.bounds_ymax) * em / f32::from(font.units_per_em().max(1))
            });
        Self {
            height,
            baseline,
            middle: baseline - x_height * 0.5,
            text_top: baseline - font.ascender(em),
            text_bottom: baseline - font.descender(em),
            em,
        }
    }

    fn shift(&self, style: &ComputedStyle) -> f32 {
        match style.vertical_align {
            VerticalAlign::Offset(value) => {
                -super::resolve_dimension(value, Some(sanitize_line_height(style)))
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0)
            }
            VerticalAlign::Sub => self.em * 0.2,
            VerticalAlign::Super => -self.em * 0.35,
            _ => 0.0,
        }
    }

    pub(super) fn box_top(&self, style: &ComputedStyle, height: f32) -> f32 {
        let bottom = (self.height - height).max(0.0);
        match style.vertical_align {
            VerticalAlign::Top => 0.0,
            VerticalAlign::Middle => (self.middle - height * 0.5).clamp(0.0, bottom),
            VerticalAlign::TextTop => self.text_top.clamp(0.0, bottom),
            VerticalAlign::TextBottom => (self.text_bottom - height).clamp(0.0, bottom),
            VerticalAlign::Sub | VerticalAlign::Super | VerticalAlign::Offset(_) => {
                bottom + self.shift(style)
            }
            // Preserve the existing fallback for boxes without an internal baseline.
            VerticalAlign::Baseline | VerticalAlign::Bottom => bottom,
        }
    }

    pub(super) fn span_offset(&self, ctx: &LayoutReadCtx<'_>, style: &ComputedStyle) -> f32 {
        match style.vertical_align {
            VerticalAlign::Baseline
            | VerticalAlign::Sub
            | VerticalAlign::Super
            | VerticalAlign::Offset(_) => self.shift(style),
            _ => {
                let font = ctx.font_for_style(style);
                let fs = sanitize_font_size(style.font_size);
                let height = sanitize_line_height(style);
                let ascent = (height + font.ascender(fs) + font.descender(fs)) * 0.5;
                self.box_top(style, height) + ascent - self.baseline
            }
        }
    }
}
