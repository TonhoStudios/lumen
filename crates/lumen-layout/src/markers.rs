//! List numbering and outside markers. Inside markers join the inline run.
use crate::inline::{sanitize_font_size, sanitize_line_height, Spacing};
use crate::tree::{
    to_display_color, BoxContent, BudgetTracker, InlineLine, LayoutReadCtx, LineCommand,
};
use lumen_css::{ComputedStyle, ListStyleType as Kind};
use lumen_display::{BorderRadii, BorderWidths, Rect};
use lumen_dom::{Document, NodeId};
use std::collections::HashMap;

// Validate each decoded resource once, before intrinsic sizing or paint.
pub(crate) fn images<'a>(
    styles: &[ComputedStyle],
    images: &'a HashMap<String, crate::LayoutImage>,
    limits: &lumen_limits::ResourceLimits,
    budget: &mut BudgetTracker,
) -> HashMap<NodeId, &'a crate::LayoutImage> {
    let mut selected = HashMap::new();
    if images.is_empty() {
        return selected;
    }
    let mut checked = HashMap::new();
    for (idx, style) in styles.iter().enumerate() {
        if !style.list_item {
            continue;
        }
        let Some(src) = style.list_style_image.as_deref() else {
            continue;
        };
        if !budget.try_step() {
            break;
        }
        let image = checked.entry(src).or_insert_with(|| {
            let image = images.get(src)?;
            let (width, height) = image.pixel_size();
            crate::paint::validate_raster_buffer(limits, width, height)?;
            let pixels = image.full_pixels()?;
            crate::paint::validate_raw_image_pixels(width, height, &pixels).then_some(image)
        });
        if let Some(img) = *image {
            selected.insert(NodeId(idx as u32), img);
        }
    }
    selected
}

pub(crate) fn enabled(ctx: &LayoutReadCtx<'_>, id: NodeId) -> bool {
    let style = ctx.style_of(id);
    style.list_item && (style.list_style_type != Kind::None || ctx.marker_images.contains_key(&id))
}

// Visit each sibling group once, including items that hide their own marker.
pub(crate) fn ordinals(
    doc: &Document,
    styles: &[ComputedStyle],
    budget: &mut BudgetTracker,
) -> HashMap<NodeId, i32> {
    let mut result = HashMap::new();
    for (idx, style) in styles.iter().take(doc.node_count()).enumerate() {
        if !style.list_item
            || matches!(
                style.list_style_type,
                Kind::None | Kind::Square | Kind::Circle | Kind::Disc
            )
        {
            continue;
        }
        let id = NodeId(idx as u32);
        if result.contains_key(&id) {
            continue;
        }
        let Some(parent) = doc.parent_element(id) else {
            continue;
        };
        let ordered = doc.tag_name(parent) == Some("ol");
        let reversed = ordered && doc.get_attribute(parent, "reversed").is_some();
        let mut items = Vec::new();
        for child in doc.children(parent) {
            if !budget.try_step() {
                return result;
            }
            if styles.get(child.0 as usize).is_some_and(|s| s.list_item) {
                items.push(child);
            }
        }
        let number = |node, name| {
            doc.get_attribute(node, name)
                .and_then(|s| s.trim().parse::<i32>().ok())
        };
        let mut n = if ordered {
            number(parent, "start")
        } else {
            None
        }
        .unwrap_or(if reversed { items.len() as i32 } else { 1 });
        for child in items {
            if doc.tag_name(child) == Some("li") {
                n = number(child, "value").unwrap_or(n);
            }
            result.insert(child, n);
            n = n.saturating_add(if reversed { -1 } else { 1 });
        }
    }
    result
}

pub(crate) fn label(ctx: &LayoutReadCtx<'_>, id: NodeId) -> String {
    let n = ctx.ordinals.get(&id).copied().unwrap_or(1);
    let kind = ctx.style_of(id).list_style_type;
    let mut text = match kind {
        Kind::None => return String::new(),
        Kind::Disc => return "\u{2022}".into(),
        Kind::Circle => return "\u{25e6}".into(),
        Kind::Square => return "\u{25aa}".into(),
        Kind::DecimalLeadingZero => format!("{n:0width$}", width = if n < 0 { 3 } else { 2 }),
        Kind::LowerAlpha | Kind::UpperAlpha if n > 0 => {
            let mut num = n;
            let mut letters = String::new();
            while num > 0 {
                num -= 1;
                letters.push((b'a' + (num % 26) as u8) as char);
                num /= 26;
            }
            letters.chars().rev().collect()
        }
        Kind::LowerRoman | Kind::UpperRoman if (1..=3999).contains(&n) => {
            let mut num = n;
            let mut roman = String::new();
            for (amount, symbol) in [
                (1000, "m"),
                (900, "cm"),
                (500, "d"),
                (400, "cd"),
                (100, "c"),
                (90, "xc"),
                (50, "l"),
                (40, "xl"),
                (10, "x"),
                (9, "ix"),
                (5, "v"),
                (4, "iv"),
                (1, "i"),
            ] {
                while num >= amount {
                    roman.push_str(symbol);
                    num -= amount;
                }
            }
            roman
        }
        _ => n.to_string(),
    };
    if matches!(kind, Kind::UpperAlpha | Kind::UpperRoman) {
        text.make_ascii_uppercase();
    }
    text.push('.');
    text
}

pub(crate) fn height(ctx: &LayoutReadCtx<'_>, id: NodeId) -> f32 {
    let line = sanitize_line_height(ctx.style_of(id));
    ctx.marker_images
        .get(&id)
        .map_or(line, |img| line.max(img.height as f32))
}

pub(crate) fn outside(ctx: &LayoutReadCtx<'_>, id: NodeId, x: f32, y: f32) -> BoxContent {
    let style = ctx.style_of(id);
    let font_size = sanitize_font_size(style.font_size);
    let font = ctx.font_for_style(style);
    let color = to_display_color(style.text_paint_color());
    let center = y + height(ctx, id) * 0.5;
    let right = x - font_size * 0.5;
    let cmd = if let Some(img) = ctx.marker_images.get(&id) {
        let (w, h) = (img.width as f32, img.height as f32);
        LineCommand::MarkerImage {
            node: id,
            rect: Rect::new(right - w, center - h * 0.5, w, h),
        }
    } else {
        match style.list_style_type {
            Kind::Disc | Kind::Square | Kind::Circle => {
                let size = font_size * 0.35;
                let rect = Rect::new(right - size, center - size * 0.5, size, size);
                let radii = BorderRadii::uniform(if style.list_style_type == Kind::Square {
                    0.0
                } else {
                    size * 0.5
                });
                if style.list_style_type == Kind::Circle {
                    LineCommand::StrokeBorder {
                        rect,
                        color,
                        radii,
                        widths: BorderWidths::uniform(size * 0.18),
                    }
                } else {
                    LineCommand::FillRect { rect, color, radii }
                }
            }
            _ => {
                let text = label(ctx, id);
                let spacing = Spacing::from(style);
                let x = right - spacing.measure(&font, &text, font_size);
                let baseline_y =
                    center + (font.ascender(font_size) + font.descender(font_size)) * 0.5;
                LineCommand::TextRun {
                    x,
                    baseline_y,
                    text,
                    spacing,
                    font_size,
                    color,
                    font,
                }
            }
        }
    };
    BoxContent::InlineLines(vec![InlineLine {
        commands: vec![cmd],
    }])
}
