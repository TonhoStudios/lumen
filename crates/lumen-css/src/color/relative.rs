//! Relative colors of CSS Color 5: `rgb(from <color> r g calc(b / 2) / alpha)`.
//!
//! The origin color is converted into the space of the function, and each of
//! its channels becomes a keyword (`r`, `g`, `b`, `h`, `s`, `l`, `w`, `a`,
//! `c`, `x`, `y`, `z` and `alpha`, depending on the space) that the new
//! components may use on their own or inside math functions. The keywords are
//! replaced by their values and the result is read like an absolute color.

use super::functions::parse_function;
use super::spaces::{convert, Space};
use super::{parse, Color, Parsed};

/// Channel values are kept within this magnitude when written back as text,
/// so a hostile origin cannot make the substituted text grow without bound.
const MAX_CHANNEL_MAGNITUDE: f64 = 1e9;

/// Parses `name(from <origin> <components> [/ <alpha>])`, when `inner` starts
/// with `from`.
pub(super) fn parse_relative(name: &str, inner: &str, depth: usize) -> Option<Parsed> {
    let rest = inner.trim_start().strip_prefix("from")?;
    if !rest.starts_with(|c: char| c.is_ascii_whitespace()) {
        return None;
    }
    let rest = rest.trim_start();
    let split = origin_end(rest)?;
    let (origin, components) = (&rest[..split], &rest[split..]);
    let origin = parse(origin, depth + 1)?;
    Some(match origin {
        // `currentcolor` is only known once the element is styled.
        Parsed::Current => return None,
        Parsed::Fixed(color) => Parsed::Fixed(relative(name, color, components)?),
        Parsed::Scheme { light, dark } => Parsed::Scheme {
            light: relative(name, light, components)?,
            dark: relative(name, dark, components)?,
        },
    })
}

/// The end of the origin color: the first whitespace outside parentheses.
fn origin_end(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1)?,
            c if c.is_ascii_whitespace() && depth == 0 => return Some(index),
            _ => {}
        }
    }
    None
}

/// The color `name(components)` built on the channels of `origin`.
fn relative(name: &str, origin: Color, components: &str) -> Option<Color> {
    let (space, prefix, components) = match name {
        "rgb" | "rgba" => (Space::Srgb, "", components),
        "hsl" | "hsla" => (Space::Hsl, "", components),
        "hwb" => (Space::Hwb, "", components),
        "lab" => (Space::Lab, "", components),
        "lch" => (Space::Lch, "", components),
        "oklab" => (Space::Oklab, "", components),
        "oklch" => (Space::Oklch, "", components),
        "color" => {
            let components = components.trim_start();
            let split = components.find(|c: char| c.is_ascii_whitespace())?;
            let space = Space::from_predefined(&components[..split])?;
            (space, &components[..split], &components[split..])
        }
        _ => return None,
    };
    if components.contains(',') {
        return None;
    }
    // `rgb()` counts its channels to 255; `color(srgb …)` to 1.
    let scale = if prefix.is_empty() && space == Space::Srgb {
        255.0
    } else {
        1.0
    };
    let channels = channels(origin, space, scale);
    let names = channel_names(space);
    let mut text = String::with_capacity(prefix.len() + components.len() + 32);
    text.push_str(prefix);
    text.push(' ');
    substitute(components, &names, &channels, &mut text);
    if !has_alpha(components) {
        // Without an alpha of its own, the color keeps the origin's.
        text.push_str(" / ");
        push_number(&mut text, channels[3]);
    }
    parse_function(name, &text)
}

/// The origin's channels in `space`, times `scale`, and its alpha; missing
/// ones are zero.
fn channels(origin: Color, space: Space, scale: f64) -> [f64; 4] {
    let c = convert(
        origin.space,
        space,
        origin.c.map(|component| component.unwrap_or(0.0)),
    );
    let value = |component: Option<f64>| component.unwrap_or(0.0) * scale;
    [
        value(c[0]),
        value(c[1]),
        value(c[2]),
        origin.alpha.unwrap_or(0.0),
    ]
}

/// The keywords of the channels of `space`, then `alpha`.
fn channel_names(space: Space) -> [&'static str; 4] {
    match space {
        Space::Hsl => ["h", "s", "l", "alpha"],
        Space::Hwb => ["h", "w", "b", "alpha"],
        Space::Lab | Space::Oklab => ["l", "a", "b", "alpha"],
        Space::Lch | Space::Oklch => ["l", "c", "h", "alpha"],
        Space::XyzD50 | Space::XyzD65 => ["x", "y", "z", "alpha"],
        Space::Srgb
        | Space::SrgbLinear
        | Space::DisplayP3
        | Space::A98Rgb
        | Space::ProphotoRgb
        | Space::Rec2020 => ["r", "g", "b", "alpha"],
    }
}

/// Copies `components` into `out`, writing the value of each channel keyword.
/// Function names (an identifier before `(`) and units (an identifier right
/// after a digit) are not keywords.
fn substitute(components: &str, names: &[&str; 4], values: &[f64; 4], out: &mut String) {
    let is_identifier = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let mut rest = components;
    let mut previous: Option<char> = None;
    while let Some(ch) = rest.chars().next() {
        if !(ch.is_ascii_alphabetic() || ch == '_') {
            out.push(ch);
            previous = Some(ch);
            rest = &rest[ch.len_utf8()..];
            continue;
        }
        let end = rest.find(|c: char| !is_identifier(c)).unwrap_or(rest.len());
        let word = &rest[..end];
        let is_function = rest[end..].starts_with('(');
        let after_number = previous.is_some_and(|c| c.is_ascii_digit() || c == '.');
        match names.iter().position(|name| *name == word) {
            Some(channel) if !is_function && !after_number => push_number(out, values[channel]),
            _ => out.push_str(word),
        }
        previous = word.chars().last();
        rest = &rest[end..];
    }
}

/// Whether `text` has a `/` outside parentheses: an alpha of its own.
fn has_alpha(text: &str) -> bool {
    let mut depth = 0usize;
    text.chars().any(|ch| {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '/' if depth == 0 => return true,
            _ => {}
        }
        false
    })
}

fn push_number(out: &mut String, value: f64) {
    let value = if value.is_finite() {
        value.clamp(-MAX_CHANNEL_MAGNITUDE, MAX_CHANNEL_MAGNITUDE)
    } else {
        0.0
    };
    // Six decimals keep the round trip exact enough for 8-bit output.
    let text = format!("{value:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    out.push_str(if text == "-0" || text.is_empty() {
        "0"
    } else {
        text
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_channel_keywords_are_replaced() {
        let mut out = String::new();
        let names = ["r", "g", "b", "alpha"];
        substitute(
            "calc(b / 2) 10b b(1) alpha-x é g",
            &names,
            &[1.0, 2.5, 3.0, 0.5],
            &mut out,
        );
        // A unit after a number, a function name and a longer identifier stay.
        assert_eq!(out, "calc(3 / 2) 10b b(1) alpha-x é 2.5");
    }

    #[test]
    fn substituted_numbers_stay_short() {
        let mut out = String::new();
        for value in [1e300, -1e300, f64::NAN, -0.0, 0.1234567] {
            push_number(&mut out, value);
            out.push(' ');
        }
        assert_eq!(out, "1000000000 -1000000000 0 0 0.123457 ");
        assert!(has_alpha("r g b / 1") && !has_alpha("calc(r / 2) g b"));
    }
}
