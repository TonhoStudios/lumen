//! Marker type, image and position cascade independently.
use super::*;
use crate::ListStyleType as Kind;

pub(super) fn apply(
    prop: &str,
    value: &str,
    priority: Priority,
    cascade: &mut CascadeWinners,
) -> Option<()> {
    let mut kind = None;
    let mut inside = None;
    let mut image = None;
    let mut none = 0;
    for raw in split_top_level_whitespace(value) {
        if raw.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("url(")) {
            if !matches!(prop, "list-style" | "list-style-image")
                || image.is_some()
                || find_matching_paren(raw, 3) != Some(raw.len() - 1)
            {
                return None;
            }
            image = Some(ImageSource::Url(
                crate::parser::extract_first_css_url(raw)?.into(),
            ));
            continue;
        }
        let lower = raw.to_ascii_lowercase();
        let token = lower.as_str();
        if token == "none" && prop != "list-style-position" {
            none += 1;
            continue;
        }
        if prop == "list-style-image" {
            return None;
        }
        if matches!(token, "inside" | "outside") {
            if prop == "list-style-type" || inside.replace(token == "inside").is_some() {
                return None;
            }
        } else {
            if prop == "list-style-position" || kind.is_some() {
                return None;
            }
            kind = Some(match token {
                "disc" => Kind::Disc,
                "circle" => Kind::Circle,
                "square" => Kind::Square,
                "decimal" => Kind::Decimal,
                "decimal-leading-zero" => Kind::DecimalLeadingZero,
                "lower-alpha" | "lower-latin" => Kind::LowerAlpha,
                "upper-alpha" | "upper-latin" => Kind::UpperAlpha,
                "lower-roman" => Kind::LowerRoman,
                "upper-roman" => Kind::UpperRoman,
                _ => return None,
            });
        }
    }
    // In the shorthand, none fills either missing slot, or both when alone.
    if none > 0 {
        let type_slot = kind.is_none() && prop != "list-style-image";
        let image_slot = image.is_none() && prop != "list-style-type";
        if none > usize::from(type_slot) + usize::from(image_slot) {
            return None;
        }
        if type_slot {
            kind = Some(Kind::None);
        }
    }
    if matches!(prop, "list-style" | "list-style-image") {
        set_slot_winner(
            &mut cascade.list_image,
            priority,
            image.unwrap_or(ImageSource::None),
        );
    }
    if prop == "list-style-image" {
        return Some(());
    }
    let winners = &mut cascade.props;
    if prop != "list-style-position" {
        set_winner(
            winners,
            PropertyId::ListStyleType,
            priority,
            CascadedValue::ListStyleType(kind.unwrap_or_default()),
        );
    }
    if prop != "list-style-type" {
        set_winner(
            winners,
            PropertyId::ListStylePosition,
            priority,
            CascadedValue::ListStyleInside(inside.unwrap_or(false)),
        );
    }
    Some(())
}

pub(super) fn resolve(winners: &Winners, style: &mut ComputedStyle, parent: &ComputedStyle) {
    style.list_item = match winners[PropertyId::Display as usize] {
        Some((_, CascadedValue::ListItem)) => true,
        Some((_, CascadedValue::Inherit)) => parent.list_item,
        _ => false,
    };
    style.flow_root = match winners[PropertyId::Display as usize] {
        Some((_, CascadedValue::FlowRoot)) => true,
        Some((_, CascadedValue::Inherit)) => parent.flow_root,
        _ => false,
    };
    style.list_style_type = match winners[PropertyId::ListStyleType as usize] {
        Some((_, CascadedValue::ListStyleType(kind))) => kind,
        Some((_, CascadedValue::Initial)) => Kind::Disc,
        _ => parent.list_style_type,
    };
    style.list_style_inside = match winners[PropertyId::ListStylePosition as usize] {
        Some((_, CascadedValue::ListStyleInside(inside))) => inside,
        Some((_, CascadedValue::Initial)) => false,
        _ => parent.list_style_inside,
    };
}
