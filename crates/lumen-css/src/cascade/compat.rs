//! Compatibility properties: `-webkit-line-clamp`, `-webkit-box-orient`,
//! `-webkit-text-fill-color` and `background-clip: text`.

use super::*;
use crate::parser::split_top_level_commas;
use crate::types::{CompatStyle, GradientLayer, LineClamp};

/// `-webkit-line-clamp`: `none` (0) or a positive integer. Huge counts saturate.
pub(crate) fn parse_line_clamp(value: &str) -> Option<u32> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some(0);
    }
    let digits = value.strip_prefix('+').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match digits.parse::<u32>() {
        Ok(0) => None,
        Ok(lines) => Some(lines),
        Err(_) => Some(u32::MAX),
    }
}

/// Whether `-webkit-box-orient` stacks its content vertically.
pub(crate) fn parse_box_orient(lower: &str) -> Option<bool> {
    match lower {
        "vertical" | "block-axis" => Some(true),
        "horizontal" | "inline-axis" => Some(false),
        _ => None,
    }
}

fn parse_clip_text(lower: &str) -> Option<bool> {
    let mut text = true;
    for layer in split_top_level_commas(lower) {
        match layer.trim() {
            "text" => {}
            "border-box" | "padding-box" | "content-box" | "border-area" | "no-clip" => {
                text = false;
            }
            _ => return None,
        }
    }
    Some(text)
}

pub(super) fn apply(prop: &str, lower: &str, priority: Priority, cascade: &mut CascadeWinners) {
    let parsed = match prop {
        "-webkit-line-clamp" => parse_line_clamp(lower)
            .map(|lines| (PropertyId::LineClamp, CascadedValue::LineClamp(lines))),
        "-webkit-box-orient" => parse_box_orient(lower)
            .map(|vertical| (PropertyId::BoxOrient, CascadedValue::BoxOrient(vertical))),
        "-webkit-text-fill-color" => {
            parse_color(lower).map(|color| (PropertyId::TextFillColor, CascadedValue::Color(color)))
        }
        _ => parse_clip_text(lower).map(|text| {
            (
                PropertyId::BackgroundClip,
                CascadedValue::BackgroundClipText(text),
            )
        }),
    };
    match parsed {
        Some((id, value)) => set_winner(&mut cascade.props, id, priority, value),
        // Other `background-clip` values are left as they were: not drawn differently.
        None if prop.ends_with("background-clip") || matches!(lower, "revert" | "revert-layer") => {
        }
        None => warnings::unsupported(
            "CSS_COMPAT_VALUE_UNSUPPORTED",
            format!("invalid or unsupported value for {prop}"),
        ),
    }
}

type Layers = Option<std::sync::Arc<[GradientLayer]>>;

/// A color that stands for the background of a `background-clip: text` box.
fn background_stand_in(style: &ComputedStyle, under: &[GradientLayer]) -> ColorRgba {
    let first = style
        .background_gradient
        .as_ref()
        .map(|gradient| gradient.stops.as_slice())
        .or_else(|| {
            style
                .background_radial_gradient
                .as_ref()
                .map(|gradient| gradient.stops.as_slice())
        });
    let stops = first
        .into_iter()
        .chain(under.iter().map(GradientLayer::stops));
    for layer in stops {
        let visible: Vec<_> = layer.iter().filter(|stop| stop.color.a > 0).collect();
        if let Some(stop) = visible.get(visible.len() / 2) {
            return stop.color;
        }
    }
    if style.background_color.a > 0 {
        style.background_color
    } else if style.color.a > 0 {
        style.color
    } else {
        ColorRgba::TRANSPARENT
    }
}

/// `compat`, shared with `parent` when they are the same; `None` when nothing is set.
fn share(compat: CompatStyle, parent: &ComputedStyle) -> Option<std::sync::Arc<CompatStyle>> {
    if let Some(theirs) = parent.compat.as_ref() {
        if **theirs == compat {
            return Some(theirs.clone());
        }
    }
    (compat != CompatStyle::default()).then(|| std::sync::Arc::new(compat))
}

/// What a text node takes from its parent.
pub(super) fn inherited(parent: &ComputedStyle) -> Option<std::sync::Arc<CompatStyle>> {
    let theirs = parent.compat.as_deref()?;
    share(
        CompatStyle {
            clip_text_color: theirs.clip_text_color,
            text_fill_color: theirs.text_fill_color,
            ..CompatStyle::default()
        },
        parent,
    )
}

pub(super) fn resolve(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    cascade: &CascadeWinners,
    under_gradients: Layers,
    filter_blur: f32,
) {
    let winners = &cascade.props;
    let none = CompatStyle::default();
    let theirs = parent.compat.as_deref().unwrap_or(&none);
    let inherited = theirs.line_clamp;
    let line_clamp = LineClamp {
        webkit_box: match winners[PropertyId::Display as usize] {
            Some((_, CascadedValue::WebkitBox(_))) => true,
            Some((_, CascadedValue::Inherit)) => inherited.webkit_box,
            _ => false,
        },
        vertical: match winners[PropertyId::BoxOrient as usize] {
            Some((_, CascadedValue::BoxOrient(vertical))) => vertical,
            Some((_, CascadedValue::Inherit)) => inherited.vertical,
            _ => false,
        },
        lines: match winners[PropertyId::LineClamp as usize] {
            Some((_, CascadedValue::LineClamp(lines))) => lines,
            Some((_, CascadedValue::Inherit)) => inherited.lines,
            _ => 0,
        },
    };
    let text_fill_color = match winners[PropertyId::TextFillColor as usize] {
        Some((_, CascadedValue::Color(ColorValue::CurrentColor) | CascadedValue::Initial)) => None,
        Some((_, CascadedValue::Color(color))) => {
            Some(color.resolve(style.color, style.color_scheme == ColorScheme::Dark))
        }
        _ => theirs.text_fill_color,
    };
    let background_clip_text = match winners[PropertyId::BackgroundClip as usize] {
        Some((_, CascadedValue::BackgroundClipText(text))) => text,
        Some((_, CascadedValue::Inherit)) => theirs.background_clip_text,
        _ => false,
    };
    let clip_text_color = if background_clip_text {
        let own = background_stand_in(style, under_gradients.as_deref().unwrap_or(&[]));
        if own.a > 0 {
            Some(own)
        } else {
            theirs.clip_text_color.or(Some(own))
        }
    } else {
        theirs.clip_text_color
    };
    style.compat = share(
        CompatStyle {
            under_gradients,
            filter_blur,
            background_clip_text,
            clip_text_color,
            text_fill_color,
            line_clamp,
        },
        parent,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_limits::ResourceLimits;

    fn styles(css: &str) -> (ComputedStyle, ComputedStyle) {
        let limits = ResourceLimits::strict_for_tests();
        let doc = lumen_html::parse_html("<div id=a><p id=b>x</p></div>", &limits)
            .unwrap()
            .document;
        let sheet = crate::parse_stylesheet(css, &limits).unwrap();
        let styles = crate::compute_styles(&doc, &[sheet], &limits).unwrap();
        let of = |id| styles[doc.get_element_by_id(id).unwrap().0 as usize].clone();
        (of("a"), of("b"))
    }

    #[test]
    fn compatibility_properties_are_known() {
        for prop in [
            "-webkit-line-clamp",
            "-webkit-box-orient",
            "-webkit-text-fill-color",
        ] {
            assert!(crate::is_known_property(prop), "{prop}");
        }
        assert_eq!(parse_line_clamp("none"), Some(0));
        assert_eq!(parse_line_clamp("3"), Some(3));
        assert_eq!(parse_line_clamp("99999999999999"), Some(u32::MAX));
        for bad in ["0", "-1", "1.5", "two", ""] {
            assert_eq!(parse_line_clamp(bad), None, "{bad}");
        }
        assert_eq!(parse_box_orient("vertical"), Some(true));
        assert_eq!(parse_box_orient("horizontal"), Some(false));
        assert_eq!(parse_box_orient("diagonal"), None);
    }

    #[test]
    fn line_clamping_is_computed_and_not_inherited() {
        let (a, b) = styles(
            "#a { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3;              overflow: hidden } #b { overflow: hidden }",
        );
        assert_eq!(a.display, Display::Block);
        assert_eq!(a.clamped_lines(), Some(3));
        assert_eq!(b.line_clamp(), LineClamp::default());
        let (a, _) = styles("#a { display: -webkit-inline-box }");
        assert_eq!(a.display, Display::InlineBlock);
        assert!(a.line_clamp().webkit_box);
    }

    #[test]
    fn text_fill_and_clip_text_reach_descendants() {
        let (a, b) = styles("#a { background: red text; -webkit-text-fill-color: transparent }");
        assert!(a.background_clip_text());
        assert!(!b.background_clip_text());
        assert_eq!(
            b.compat.as_ref().unwrap().text_fill_color,
            Some(ColorRgba::TRANSPARENT)
        );
        assert_eq!(b.text_paint_color(), a.background_color);
        let (a, _) = styles("#a { background-clip: text; background: red }");
        assert!(!a.background_clip_text(), "the shorthand resets the clip");
    }
}
