//! CSS color values (CSS Color 4 and 5).
//!
//! Supports hexadecimal and named colors, `transparent`, `currentcolor`, system
//! colors, the absolute color functions (`rgb()`, `hsl()`, `hwb()`, `lab()`,
//! `lch()`, `oklab()`, `oklch()`, `color()`) and their relative forms
//! (`rgb(from <color> …)`), `color-mix()` and `light-dark()`.
//! Colors are computed in floating point in their own space and mapped into
//! sRGB, the space Lumen paints in, only at the end.

mod components;
mod functions;
mod gamut;
mod mix;
mod named;
mod relative;
mod spaces;

use crate::types::ColorRgba;
use spaces::Space;

/// How deeply `color-mix()` and `light-dark()` may nest.
const MAX_NESTING: usize = 16;

/// A parsed CSS color, resolved against the element where it is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ColorValue {
    Rgba(ColorRgba),
    CurrentColor,
    /// A color that depends on the element's used color scheme: `light-dark()`
    /// and system colors.
    LightDark {
        light: ColorRgba,
        dark: ColorRgba,
    },
}

impl ColorValue {
    /// The color to paint with, given the element's `color` and color scheme.
    pub(crate) const fn resolve(self, current: ColorRgba, dark: bool) -> ColorRgba {
        match self {
            Self::Rgba(c) => c,
            Self::CurrentColor => current,
            Self::LightDark { light, dark: d } => {
                if dark {
                    d
                } else {
                    light
                }
            }
        }
    }
}

/// What a color value is resolved against: the element's `color` and scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ColorContext {
    pub current: ColorRgba,
    pub dark: bool,
}

impl ColorContext {
    /// A light-scheme context whose `currentcolor` is `current`.
    pub(crate) const fn light(current: ColorRgba) -> Self {
        Self {
            current,
            dark: false,
        }
    }

    pub(crate) const fn resolve(self, value: ColorValue) -> ColorRgba {
        value.resolve(self.current, self.dark)
    }
}

/// A color in its own space. `None` components are missing (`none`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Color {
    pub space: Space,
    pub c: [Option<f64>; 3],
    pub alpha: Option<f64>,
}

impl Color {
    const fn srgb(c: ColorRgba) -> Self {
        Self {
            space: Space::Srgb,
            c: [
                Some(c.r as f64 / 255.0),
                Some(c.g as f64 / 255.0),
                Some(c.b as f64 / 255.0),
            ],
            alpha: Some(c.a as f64 / 255.0),
        }
    }

    /// The displayed sRGB color: missing components count as zero.
    fn to_rgba(self) -> ColorRgba {
        let rgb = gamut::to_srgb(self.space, self.c.map(|v| v.unwrap_or(0.0)));
        let byte = |v: f64| (v * 255.0).round().clamp(0.0, 255.0) as u8;
        ColorRgba::rgba(
            byte(rgb[0]),
            byte(rgb[1]),
            byte(rgb[2]),
            byte(self.alpha.unwrap_or(0.0).clamp(0.0, 1.0)),
        )
    }
}

/// A color before it is quantized to sRGB bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Parsed {
    Current,
    Fixed(Color),
    Scheme { light: Color, dark: Color },
}

impl Parsed {
    /// The color under one scheme. `currentcolor` has no fixed value.
    const fn for_scheme(self, dark: bool) -> Option<Color> {
        match self {
            Self::Current => None,
            Self::Fixed(c) => Some(c),
            Self::Scheme { light, dark: d } => Some(if dark { d } else { light }),
        }
    }
}

/// Parses a CSS color value.
pub(crate) fn parse_color(input: &str) -> Option<ColorValue> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    Some(match parse(&lower, 0)? {
        Parsed::Current => ColorValue::CurrentColor,
        Parsed::Fixed(c) => ColorValue::Rgba(c.to_rgba()),
        Parsed::Scheme { light, dark } => {
            let (light, dark) = (light.to_rgba(), dark.to_rgba());
            if light == dark {
                ColorValue::Rgba(light)
            } else {
                ColorValue::LightDark { light, dark }
            }
        }
    })
}

fn parse(lower: &str, depth: usize) -> Option<Parsed> {
    if depth > MAX_NESTING {
        return None;
    }
    let lower = lower.trim();
    match lower {
        "transparent" => return Some(Parsed::Fixed(Color::srgb(ColorRgba::TRANSPARENT))),
        "currentcolor" => return Some(Parsed::Current),
        _ => {}
    }
    if let Some(hex) = lower.strip_prefix('#') {
        return named::parse_hex_color(hex).map(|c| Parsed::Fixed(Color::srgb(c)));
    }
    if let Some(open) = lower.find('(') {
        let inner = lower[open + 1..].strip_suffix(')')?;
        let name = lower[..open].trim_end();
        return match name {
            "light-dark" => light_dark(inner, depth),
            "color-mix" => color_mix(inner, depth),
            _ if inner.trim_start().starts_with("from") => {
                relative::parse_relative(name, inner, depth)
            }
            _ => functions::parse_function(name, inner).map(Parsed::Fixed),
        };
    }
    if let Some(c) = named::named_color(lower) {
        return Some(Parsed::Fixed(Color::srgb(c)));
    }
    named::system_color(lower).map(|(light, dark)| Parsed::Scheme {
        light: Color::srgb(light),
        dark: Color::srgb(dark),
    })
}

/// `light-dark(<light>, <dark>)`.
fn light_dark(inner: &str, depth: usize) -> Option<Parsed> {
    let comma = top_level_comma(inner)?;
    let light = parse(&inner[..comma], depth + 1)?.for_scheme(false)?;
    let dark = parse(&inner[comma + 1..], depth + 1)?.for_scheme(true)?;
    Some(Parsed::Scheme { light, dark })
}

/// The only top-level comma of a two-argument function.
fn top_level_comma(inner: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut found = None;
    for (index, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 && found.replace(index).is_some() => return None,
            _ => {}
        }
    }
    found
}

fn color_mix(inner: &str, depth: usize) -> Option<Parsed> {
    let spec = mix::parse_spec(inner)?;
    let first = parse(spec.first, depth + 1)?;
    let second = parse(spec.second, depth + 1)?;
    let mixed = |dark: bool| {
        Some(mix::mix(
            first.for_scheme(dark)?,
            second.for_scheme(dark)?,
            &spec,
        ))
    };
    let light = mixed(false)?;
    let dark = mixed(true)?;
    Some(if light == dark {
        Parsed::Fixed(light)
    } else {
        Parsed::Scheme { light, dark }
    })
}

#[cfg(test)]
mod tests;
