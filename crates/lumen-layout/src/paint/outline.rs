//! Outlines are drawn after content, outside the element's own overflow clip.
use super::{BorderWidths, Color, PaintStyle, Rect};
use crate::tree::to_display_color;
use lumen_css::{OutlineStyle, Visibility};

pub(crate) fn outline_stroke(
    paint: &PaintStyle,
    border: Rect,
) -> Option<(Rect, BorderWidths, Color)> {
    if paint.visibility != Visibility::Visible || border.width <= 0.0 || border.height <= 0.0 {
        return None;
    }
    let outline = paint.outline;
    let (width, color) = match outline.style {
        OutlineStyle::NativeFocus if paint.focused => {
            (2.0, to_display_color(lumen_css::FOCUS_RING_COLOR))
        }
        OutlineStyle::None | OutlineStyle::NativeFocus => return None,
        OutlineStyle::Solid | OutlineStyle::Auto => {
            (outline.width, to_display_color(outline.color))
        }
    };
    if width <= 0.0 || color.a == 0 || !width.is_finite() || !outline.offset.is_finite() {
        return None;
    }
    // Clamp inset distances per axis so the inner edge never inverts.
    let expand = |size: f32| width + outline.offset.max(-size * 0.5);
    let dx = expand(border.width);
    let dy = expand(border.height);
    let rect = Rect::new(
        border.x - dx,
        border.y - dy,
        border.width + dx * 2.0,
        border.height + dy * 2.0,
    );
    [rect.x, rect.y, rect.width, rect.height]
        .into_iter()
        .all(f32::is_finite)
        .then_some((rect, BorderWidths::uniform(width), color))
}
