//! Solid text decorations. Validate the whole shorthand before changing either winner.

use super::*;

fn thickness(token: &str) -> Option<CssLength> {
    match token {
        // Fonts without a supplied underline metric use the automatic size.
        "from-font" => Some(CssLength::Auto),
        _ => parse_non_negative_length(token, true),
    }
}

fn parse(prop: &str, value: &str) -> Option<([bool; 3], ColorValue, CssLength)> {
    let shorthand = prop == "text-decoration";
    let mut lines = [false; 3];
    let mut none = false;
    let mut solid = false;
    let mut color = None;
    let mut size = None;
    for token in split_top_level_whitespace(value) {
        match token {
            "underline" if !lines[0] => lines[0] = true,
            "overline" if !lines[1] => lines[1] = true,
            "line-through" if !lines[2] => lines[2] = true,
            "none" if !none => none = true,
            "solid" if shorthand && !solid => solid = true,
            _ if !shorthand => return None,
            _ => {
                if let Some(length) = thickness(token) {
                    if size.replace(length).is_some() {
                        return None;
                    }
                } else if color.replace(parse_color(token)?).is_some() {
                    return None;
                }
            }
        }
    }
    if none && lines.contains(&true) {
        return None;
    }
    Some((
        lines,
        color.unwrap_or(ColorValue::CurrentColor),
        size.unwrap_or(CssLength::Auto),
    ))
}

pub(super) fn apply(prop: &str, value: &str, priority: Priority, cascade: &mut CascadeWinners) {
    let parsed = match prop {
        "text-decoration-color" => {
            parse_color(value).map(|c| (PropertyId::DecorationColor, CascadedValue::Color(c)))
        }
        "text-decoration-thickness" => {
            thickness(value).map(|l| (PropertyId::DecorationThickness, CascadedValue::Length(l)))
        }
        "text-underline-offset" => parse_length(value, true)
            .map(|l| (PropertyId::UnderlineOffset, CascadedValue::Length(l))),
        _ => parse(prop, value).map(|(lines, color, size)| {
            if prop == "text-decoration" {
                set_winner(
                    &mut cascade.props,
                    PropertyId::DecorationColor,
                    priority,
                    CascadedValue::Color(color),
                );
                set_winner(
                    &mut cascade.props,
                    PropertyId::DecorationThickness,
                    priority,
                    CascadedValue::Length(size),
                );
            }
            (
                PropertyId::DecorationLines,
                CascadedValue::DecorationLines(lines),
            )
        }),
    };
    if let Some((id, v)) = parsed {
        set_winner(&mut cascade.props, id, priority, v);
    } else {
        super::warnings::unsupported(
            "CSS_TEXT_DECORATION_UNSUPPORTED",
            format!("invalid or unsupported value for {prop}"),
        );
    }
}

fn pixels(dim: Dimension, font: f32, auto: f32) -> f32 {
    let px = match dim {
        Dimension::Auto | Dimension::MinContent | Dimension::MaxContent | Dimension::FitContent => {
            auto
        }
        Dimension::Px(px) => px,
        Dimension::Percent(percent) => font * (percent / 100.0),
        Dimension::Calc { px, percent } => px + font * (percent / 100.0),
        Dimension::Bounded(bounded) => bounded.resolve(font),
    };
    if px.is_finite() {
        px
    } else {
        auto
    }
}

pub(super) fn resolve(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    cascade: &CascadeWinners,
    root_font_size: f32,
) {
    let font = style.font_size;
    style.decoration_thickness = resolve_dimension_slot(
        cascade.props[PropertyId::DecorationThickness as usize],
        parent.decoration_thickness,
        Dimension::Auto,
        font,
        root_font_size,
    );
    let offset = cascade.props[PropertyId::UnderlineOffset as usize];
    style.underline_offset = if offset.is_none() {
        parent.underline_offset
    } else {
        resolve_dimension_slot(
            offset,
            parent.underline_offset,
            Dimension::Auto,
            font,
            root_font_size,
        )
    };
    style.decoration_lines = match cascade.props[PropertyId::DecorationLines as usize] {
        Some((_, CascadedValue::DecorationLines(lines))) => lines,
        Some((_, CascadedValue::Inherit)) => parent.decoration_lines,
        _ => [false; 3],
    };
    style.decoration_color = match cascade.props[PropertyId::DecorationColor as usize] {
        Some((_, CascadedValue::Color(ColorValue::CurrentColor))) => None,
        Some((_, CascadedValue::Color(color))) => {
            Some(color.resolve(style.color, style.color_scheme == ColorScheme::Dark))
        }
        Some((_, CascadedValue::Inherit)) => parent.decoration_color,
        _ => None,
    };
    // An inline descendant cannot cancel a line started by an ancestor.
    if style.display != Display::InlineBlock
        && !style.display_inline
        && style.float == Float::None
        && !matches!(style.position, Position::Absolute | Position::Fixed)
    {
        style.decorations = parent.decorations;
    }
    if !style.decoration_lines.contains(&true) {
        return;
    }
    let auto = (font / 16.0).round().max(1.0);
    let thickness = pixels(style.decoration_thickness, font, auto)
        .round()
        .max(1.0);
    let offsets = [
        pixels(style.underline_offset, font, auto),
        -font * 0.8,
        -font * 0.3,
    ];
    let color = style
        .decoration_color
        .unwrap_or_else(|| style.text_paint_color());
    for ((slot, enabled), offset) in style
        .decorations
        .iter_mut()
        .zip(style.decoration_lines)
        .zip(offsets)
    {
        if enabled {
            *slot = Some(crate::TextDecoration {
                color,
                thickness,
                offset,
            });
        }
    }
}
