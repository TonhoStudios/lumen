//! `color-mix()` (CSS Color 5 §2): interpolates two colors in a chosen space
//! with premultiplied alpha and a hue interpolation method.

use super::functions::mix_percentage;
use super::spaces::{convert, Analog, Space};
use super::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HueMethod {
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

/// The parsed parts of `color-mix(in <space> [<hue> hue], <c1> [p1], <c2> [p2])`.
pub(crate) struct MixSpec<'a> {
    pub space: Space,
    pub hue: HueMethod,
    pub first: &'a str,
    pub second: &'a str,
    /// Normalized weight of the second color, 0..=1.
    pub weight: f64,
    /// Factor applied to the result's alpha when the percentages sum below 100%.
    pub alpha_scale: f64,
}

pub(crate) fn parse_spec(inner: &str) -> Option<MixSpec<'_>> {
    let parts = split_commas(inner)?;
    let [method, first, second] = parts.as_slice() else {
        return None;
    };
    let (space, hue) = parse_method(method)?;
    let (first, p1) = color_and_percentage(first)?;
    let (second, p2) = color_and_percentage(second)?;
    let (p1, p2) = match (p1, p2) {
        (None, None) => (50.0, 50.0),
        (Some(p1), None) => (p1, 100.0 - p1),
        (None, Some(p2)) => (100.0 - p2, p2),
        (Some(p1), Some(p2)) => (p1, p2),
    };
    let sum = p1 + p2;
    if sum <= 0.0 {
        return None;
    }
    Some(MixSpec {
        space,
        hue,
        first,
        second,
        weight: p2 / sum,
        alpha_scale: (sum / 100.0).min(1.0),
    })
}

fn parse_method(method: &str) -> Option<(Space, HueMethod)> {
    let words: Vec<&str> = method.split_ascii_whitespace().collect();
    let (&"in", rest) = words.split_first()? else {
        return None;
    };
    let (space_name, rest) = rest.split_first()?;
    let space = Space::from_interpolation(space_name)?;
    let hue = match rest {
        [] => HueMethod::Shorter,
        [method, "hue"] if space.hue_index().is_some() => match *method {
            "shorter" => HueMethod::Shorter,
            "longer" => HueMethod::Longer,
            "increasing" => HueMethod::Increasing,
            "decreasing" => HueMethod::Decreasing,
            _ => return None,
        },
        _ => return None,
    };
    Some((space, hue))
}

/// Splits `<color> [<percentage>]` in either order.
fn color_and_percentage(part: &str) -> Option<(&str, Option<f64>)> {
    let part = part.trim();
    if let Some((head, tail)) = split_last_token(part) {
        if is_percentage_token(tail) {
            return Some((head, Some(mix_percentage(tail)?)));
        }
    }
    if let Some((head, tail)) = split_first_token(part) {
        if is_percentage_token(head) {
            return Some((tail, Some(mix_percentage(head)?)));
        }
    }
    (!part.is_empty()).then_some((part, None))
}

/// A token written as a percentage, whether or not its value is allowed.
fn is_percentage_token(token: &str) -> bool {
    token.ends_with('%') || token.starts_with("calc(")
}

fn split_last_token(part: &str) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    for (index, ch) in part.char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' => depth -= 1,
            c if c.is_ascii_whitespace() && depth == 0 => {
                return Some((part[..index].trim_end(), &part[index + 1..]));
            }
            _ => {}
        }
    }
    None
}

fn split_first_token(part: &str) -> Option<(&str, &str)> {
    let index = part.find(|c: char| c.is_ascii_whitespace())?;
    Some((&part[..index], part[index..].trim_start()))
}

fn split_commas(inner: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (index, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                parts.push(&inner[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    parts.push(&inner[start..]);
    Some(parts)
}

/// Mixes two colors as `color-mix()` describes, returning a color in `spec.space`.
pub(crate) fn mix(a: Color, b: Color, spec: &MixSpec<'_>) -> Color {
    let space = spec.space;
    let mut ca = to_interpolation_space(a, space);
    let mut cb = to_interpolation_space(b, space);
    // A missing component takes the other color's value.
    for i in 0..3 {
        match (ca.c[i], cb.c[i]) {
            (None, Some(v)) => ca.c[i] = Some(v),
            (Some(v), None) => cb.c[i] = Some(v),
            _ => {}
        }
    }
    match (ca.alpha, cb.alpha) {
        (None, Some(v)) => ca.alpha = Some(v),
        (Some(v), None) => cb.alpha = Some(v),
        _ => {}
    }

    let hue_index = space.hue_index();
    if let Some(h) = hue_index {
        if let (Some(h1), Some(h2)) = (ca.c[h], cb.c[h]) {
            let (h1, h2) = fix_hues(h1, h2, spec.hue);
            ca.c[h] = Some(h1);
            cb.c[h] = Some(h2);
        }
    }

    let t = spec.weight;
    let alpha_a = ca.alpha.unwrap_or(0.0);
    let alpha_b = cb.alpha.unwrap_or(0.0);
    let alpha = alpha_a * (1.0 - t) + alpha_b * t;
    let mut c = [None; 3];
    for (i, slot) in c.iter_mut().enumerate() {
        let (Some(x), Some(y)) = (ca.c[i], cb.c[i]) else {
            continue;
        };
        *slot = Some(if Some(i) == hue_index {
            (x * (1.0 - t) + y * t).rem_euclid(360.0)
        } else {
            let premultiplied = x * alpha_a * (1.0 - t) + y * alpha_b * t;
            if alpha == 0.0 {
                premultiplied
            } else {
                premultiplied / alpha
            }
        });
    }
    Color {
        space,
        c,
        alpha: (ca.alpha.is_some() || cb.alpha.is_some()).then_some(alpha * spec.alpha_scale),
    }
}

/// Converts a color, keeping components that were missing in the source
/// missing where the target has an analogous component.
fn to_interpolation_space(color: Color, space: Space) -> Color {
    let mut converted = convert(color.space, space, color.c.map(|v| v.unwrap_or(0.0)));
    if color.space != space {
        let source = color.space.analogs();
        for (i, analog) in space.analogs().iter().enumerate() {
            if *analog == Analog::Other {
                continue;
            }
            if let Some(j) = source.iter().position(|a| a == analog) {
                if color.c[j].is_none() {
                    converted[i] = None;
                }
            }
        }
    } else {
        for (slot, original) in converted.iter_mut().zip(color.c) {
            if original.is_none() {
                *slot = None;
            }
        }
    }
    Color {
        space,
        c: converted,
        alpha: color.alpha,
    }
}

fn fix_hues(mut h1: f64, mut h2: f64, method: HueMethod) -> (f64, f64) {
    let diff = h2 - h1;
    match method {
        HueMethod::Shorter => {
            if diff > 180.0 {
                h1 += 360.0;
            } else if diff < -180.0 {
                h2 += 360.0;
            }
        }
        HueMethod::Longer => {
            if 0.0 < diff && diff < 180.0 {
                h1 += 360.0;
            } else if -180.0 < diff && diff <= 0.0 {
                h2 += 360.0;
            }
        }
        HueMethod::Increasing => {
            if h2 < h1 {
                h2 += 360.0;
            }
        }
        HueMethod::Decreasing => {
            if h1 < h2 {
                h1 += 360.0;
            }
        }
    }
    (h1, h2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages_are_normalized() {
        let spec = parse_spec("in srgb, red, blue").unwrap();
        assert_eq!((spec.weight, spec.alpha_scale), (0.5, 1.0));
        let spec = parse_spec("in srgb, red 25%, blue").unwrap();
        assert_eq!(spec.weight, 0.75);
        let spec = parse_spec("in srgb, 30% red, blue 30%").unwrap();
        assert_eq!((spec.weight, spec.alpha_scale), (0.5, 0.6));
        let spec = parse_spec("in srgb, red 80%, blue 80%").unwrap();
        assert_eq!((spec.weight, spec.alpha_scale), (0.5, 1.0));
        assert_eq!(spec.first, "red");
        assert_eq!(spec.second, "blue");
    }

    #[test]
    fn rejects_invalid_mixes() {
        for bad in [
            "srgb, red, blue",
            "in nowhere, red, blue",
            "in srgb longer hue, red, blue",
            "in oklch sideways hue, red, blue",
            "in srgb, red 0%, blue 0%",
            "in srgb, red 120%, blue",
            "in srgb, red -5%, blue",
            "in srgb, red",
            "in srgb, red, blue, green",
            "in srgb, (red, blue",
        ] {
            assert!(parse_spec(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn hue_methods_choose_the_arc() {
        assert_eq!(fix_hues(350.0, 10.0, HueMethod::Shorter), (350.0, 370.0));
        assert_eq!(fix_hues(10.0, 350.0, HueMethod::Shorter), (370.0, 350.0));
        assert_eq!(fix_hues(10.0, 50.0, HueMethod::Longer), (370.0, 50.0));
        assert_eq!(fix_hues(50.0, 10.0, HueMethod::Increasing), (50.0, 370.0));
        assert_eq!(fix_hues(10.0, 50.0, HueMethod::Decreasing), (370.0, 50.0));
    }
}
