//! Outlines are paint-only and do not contribute to the border box.
use super::*;
use crate::{Outline, OutlineStyle};

fn outline_color(value: &str) -> Option<ColorValue> {
    if value == "-webkit-focus-ring-color" {
        Some(ColorValue::Rgba(crate::FOCUS_RING_COLOR))
    } else {
        parse_color(value)
    }
}

fn parse_style(token: &str) -> Option<OutlineStyle> {
    match token {
        "auto" => Some(OutlineStyle::Auto),
        "none" => Some(OutlineStyle::None),
        "solid" => Some(OutlineStyle::Solid),
        _ => None,
    }
}

pub(super) fn apply(
    prop: &str,
    value: &str,
    priority: Priority,
    winners: &mut Winners,
) -> Option<()> {
    let mut set = |id, val| set_winner(winners, id, priority, val);
    // Lumen supplies its native focus ring at paint time, with no UA
    // outline declarations. Revert must restore that ring, unlike initial.
    if value == "revert" {
        let native = CascadedValue::OutlineStyle(OutlineStyle::NativeFocus);
        match prop {
            "outline" => {
                set(PropertyId::OutlineStyle, native);
                set(PropertyId::OutlineWidth, CascadedValue::Initial);
                set(PropertyId::OutlineColor, CascadedValue::Initial);
            }
            "outline-style" => set(PropertyId::OutlineStyle, native),
            "outline-color" => set(PropertyId::OutlineColor, CascadedValue::Initial),
            "outline-width" => set(PropertyId::OutlineWidth, CascadedValue::Initial),
            "outline-offset" => set(PropertyId::OutlineOffset, CascadedValue::Initial),
            _ => return None,
        }
        return Some(());
    }
    match prop {
        "outline-offset" => {
            let length = parse_length(value, false)?;
            length.resolve_px(1.0, 1.0)?;
            set(PropertyId::OutlineOffset, CascadedValue::Length(length));
        }
        "outline-width" => set(
            PropertyId::OutlineWidth,
            CascadedValue::Length(parse_border_width_token(value)?),
        ),
        "outline-color" => set(
            PropertyId::OutlineColor,
            CascadedValue::Color(outline_color(value)?),
        ),
        "outline-style" => set(
            PropertyId::OutlineStyle,
            CascadedValue::OutlineStyle(parse_style(value)?),
        ),
        "outline" => {
            let tokens = split_top_level_whitespace(value);
            if !(1..=3).contains(&tokens.len()) {
                return None;
            }
            let (mut style, mut width, mut color) = (None, None, None);
            for token in tokens {
                if let Some(s) = parse_style(token) {
                    if style.replace(s).is_some() {
                        return None;
                    }
                } else if let Some(w) = parse_border_width_token(token) {
                    if width.replace(w).is_some() {
                        return None;
                    }
                } else if color.replace(outline_color(token)?).is_some() {
                    return None;
                }
            }
            // Commit all three longhands only after validation. Offset is independent.
            set(
                PropertyId::OutlineStyle,
                CascadedValue::OutlineStyle(style.unwrap_or(OutlineStyle::None)),
            );
            set(
                PropertyId::OutlineColor,
                CascadedValue::Color(color.unwrap_or(ColorValue::CurrentColor)),
            );
            set(
                PropertyId::OutlineWidth,
                CascadedValue::Length(width.unwrap_or(CssLength::Px(3.0))),
            );
        }
        _ => return None,
    }
    Some(())
}

pub(super) fn resolve(
    winners: &Winners,
    parent: &ComputedStyle,
    colors: ColorContext,
    em: f32,
    rem: f32,
) -> Outline {
    let inherited = parent.outline;
    let defaults = Outline::default();
    let style = match winners[PropertyId::OutlineStyle as usize] {
        Some((_, CascadedValue::Inherit)) => match inherited.style {
            OutlineStyle::NativeFocus => OutlineStyle::None,
            style => style,
        },
        Some((_, CascadedValue::OutlineStyle(s))) => s,
        Some(_) => OutlineStyle::None,
        None => OutlineStyle::NativeFocus,
    };
    let color = match winners[PropertyId::OutlineColor as usize] {
        Some((_, CascadedValue::Inherit)) => inherited.color,
        Some((_, CascadedValue::Color(c))) => colors.resolve(c),
        _ => colors.current,
    };
    Outline {
        style,
        color,
        width: resolve_px_slot(
            winners[PropertyId::OutlineWidth as usize],
            inherited.width,
            defaults.width,
            em,
            rem,
        )
        .max(0.0),
        offset: resolve_px_slot(
            winners[PropertyId::OutlineOffset as usize],
            inherited.offset,
            defaults.offset,
            em,
            rem,
        ),
    }
}
