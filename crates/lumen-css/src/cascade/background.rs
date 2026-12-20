//! The `background` shorthand and the images of `background-image`.

use super::{
    parse_linear_gradient, parse_radial_gradient_with_color, set_background_gradient_winner,
    set_winner, BackgroundGradientValue, CascadeWinners, CascadedValue, Priority, PropertyId,
};
use crate::parser::{
    parse_color, parse_length, split_top_level_commas, split_top_level_whitespace, ColorContext,
    ColorValue,
};
use crate::types::ColorRgba;

pub(super) fn apply_background(val: &str, priority: Priority, winners: &mut CascadeWinners) {
    let Some((color, gradient)) = parse_background(val) else {
        return;
    };
    apply_url(val, priority, winners, true);
    set_winner(
        &mut winners.props,
        PropertyId::BackgroundColor,
        priority,
        CascadedValue::Color(color),
    );
    set_background_gradient_winner(&mut winners.background_gradient, priority, gradient);
}

pub(super) fn apply_background_image(val: &str, priority: Priority, winners: &mut CascadeWinners) {
    let images: Option<Vec<_>> = split_top_level_commas(val)
        .into_iter()
        .map(|layer| parse_image(layer.trim()))
        .collect();
    if let Some(images) = images {
        apply_url(val, priority, winners, false);
        set_background_gradient_winner(
            &mut winners.background_gradient,
            priority,
            first_gradient(images),
        );
    }
}

fn apply_url(val: &str, priority: Priority, winners: &mut CascadeWinners, shorthand: bool) {
    let tile = &mut winners.background_tile;
    if shorthand {
        tile.reset("background", priority, false);
    }
    let mut image = super::ImageSource::None;
    for layer in split_top_level_commas(val) {
        let mut position = Vec::new();
        let mut size = Vec::new();
        let mut repeat = Vec::new();
        let mut after_slash = false;
        for token in split_top_level_whitespace(layer) {
            if token
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case("url("))
            {
                if let Some(url) = crate::parser::extract_first_css_url(token) {
                    image = super::ImageSource::Url(url.into());
                }
                continue;
            }
            if !shorthand {
                continue;
            }
            let lower = token.to_ascii_lowercase();
            let parts = if lower.contains('(') { 1 } else { 2 };
            for (i, part) in lower.splitn(parts, '/').enumerate() {
                after_slash |= i == 1;
                if matches!(part, "repeat" | "no-repeat" | "repeat-x" | "repeat-y") {
                    repeat.push(part.to_string());
                } else if matches!(
                    part,
                    "top" | "bottom" | "left" | "right" | "center" | "cover" | "contain"
                ) || parse_length(part, true).is_some()
                {
                    if after_slash {
                        size.push(part.to_string());
                    } else {
                        position.push(part.to_string());
                    }
                }
            }
        }
        if shorthand {
            tile.apply("background-position", &position.join(" "), priority);
            tile.apply("background-size", &size.join(" "), priority);
            tile.apply("background-repeat", &repeat.join(" "), priority);
        }
        if matches!(image, super::ImageSource::Url(_)) {
            break;
        }
    }
    super::set_slot_winner(&mut winners.background_url, priority, image);
}

/// The color and the gradient of a `background` value, `None` when it is not valid. What the value
/// does not mention goes back to its initial value, so `0 0` means no background at all.
fn parse_background(val: &str) -> Option<(ColorValue, BackgroundGradientValue)> {
    if let Some(color) = parse_color(val) {
        return Some((color, BackgroundGradientValue::None));
    }
    let layers = split_top_level_commas(val);
    let mut images = Vec::with_capacity(layers.len());
    let mut color = None;
    for (index, layer) in layers.iter().enumerate() {
        let mut image = None;
        let tokens = split_top_level_whitespace(layer);
        if tokens.is_empty() {
            return None;
        }
        for token in tokens.into_iter().flat_map(split_slash) {
            if let Some(parsed) = parse_image(token) {
                if image.replace(parsed).is_some() {
                    return None;
                }
            } else if let Some(parsed) = parse_color(token) {
                // Only the last layer has a color.
                if index + 1 != layers.len() || color.replace(parsed).is_some() {
                    return None;
                }
            } else if !is_placement(token) {
                return None;
            }
        }
        images.push(image.unwrap_or(BackgroundGradientValue::None));
    }
    Some((
        color.unwrap_or(ColorValue::Rgba(ColorRgba::TRANSPARENT)),
        first_gradient(images),
    ))
}

/// The gradient that is drawn out of the layers of a background.
fn first_gradient(images: Vec<BackgroundGradientValue>) -> BackgroundGradientValue {
    images
        .into_iter()
        .find(|image| *image != BackgroundGradientValue::None)
        .unwrap_or(BackgroundGradientValue::None)
}

/// An `<image>` or `none`. Images that are not drawn yet count as `none`.
fn parse_image(token: &str) -> Option<BackgroundGradientValue> {
    if parse_linear_gradient(token, ColorContext::light(ColorRgba::BLACK)).is_some() {
        return Some(BackgroundGradientValue::Linear(token.to_owned()));
    }
    if parse_radial_gradient_with_color(token, ColorContext::light(ColorRgba::BLACK)).is_some() {
        return Some(BackgroundGradientValue::Radial(token.to_owned()));
    }
    let lower = token.to_ascii_lowercase();
    let is_image = lower == "none"
        || lower.split_once('(').is_some_and(|(name, rest)| {
            rest.ends_with(')')
                && (matches!(
                    name,
                    "url" | "image-set" | "-webkit-image-set" | "cross-fade"
                ) || name.ends_with("-gradient"))
        });
    is_image.then_some(BackgroundGradientValue::None)
}

/// The parts of `center/cover`.
fn split_slash(token: &str) -> impl Iterator<Item = &str> {
    let whole = token.contains('(');
    let parts = if whole { 1 } else { usize::MAX };
    token.splitn(parts, '/').filter(|part| !part.is_empty())
}

/// Whether `token` says where, how often or how large an image is drawn.
fn is_placement(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "repeat"
            | "no-repeat"
            | "repeat-x"
            | "repeat-y"
            | "space"
            | "round"
            | "center"
            | "top"
            | "bottom"
            | "left"
            | "right"
            | "cover"
            | "contain"
            | "fixed"
            | "scroll"
            | "local"
            | "border-box"
            | "padding-box"
            | "content-box"
            | "text"
    ) || parse_length(token, true).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLEAR: ColorValue = ColorValue::Rgba(ColorRgba::TRANSPARENT);

    fn color(val: &str) -> Option<ColorValue> {
        parse_background(val).map(|(color, _)| color)
    }

    #[test]
    fn values_without_a_color_have_no_color() {
        for value in [
            "0 0",
            "none",
            "0 0/cover",
            "url(a.png) no-repeat 50% 50%/contain",
            "url('a,b c.png'), linear-gradient(red, blue) center / 10px auto",
        ] {
            assert_eq!(color(value), Some(CLEAR), "{value}");
        }
    }

    #[test]
    fn the_last_layer_may_have_a_color() {
        let red = parse_color("red");
        assert_eq!(color("red"), red);
        assert_eq!(color("red url(a.png) 0 0"), red);
        assert_eq!(color("url(a.png), url(b.png) red"), red);
        assert_eq!(color("red, url(a.png)"), None);
    }

    #[test]
    fn the_first_gradient_is_drawn() {
        let (_, gradient) =
            parse_background("url(a.png), linear-gradient(red, blue), none").unwrap();
        assert!(matches!(gradient, BackgroundGradientValue::Linear(_)));
    }

    #[test]
    fn invalid_values_are_ignored() {
        for value in ["", "wrong", "red blue", "0 0,", "none none", "url(a.png"] {
            assert_eq!(color(value), None, "{value}");
        }
    }
}
