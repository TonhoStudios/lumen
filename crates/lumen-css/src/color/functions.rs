//! The absolute color functions of CSS Color 4: `rgb()`, `hsl()`, `hwb()`,
//! `lab()`, `lch()`, `oklab()`, `oklch()` and `color()`.

use super::components::{parse_arguments, parse_component, Arguments, Component};
use super::spaces::Space;
use super::Color;

/// Parses `name(inner)` when `name` is an absolute color function.
pub(crate) fn parse_function(name: &str, inner: &str) -> Option<Color> {
    match name {
        "rgb" | "rgba" => rgb(inner),
        "hsl" | "hsla" => hsl(inner),
        "hwb" => hwb(inner),
        "lab" => lab_like(inner, Space::Lab, [100.0, 125.0, 125.0]),
        "oklab" => lab_like(inner, Space::Oklab, [1.0, 0.4, 0.4]),
        "lch" => lch_like(inner, Space::Lch, [100.0, 150.0]),
        "oklch" => lch_like(inner, Space::Oklch, [1.0, 0.4]),
        "color" => predefined(inner),
        _ => None,
    }
}

fn alpha(args: &Arguments) -> Option<Option<f64>> {
    match args.alpha {
        Some(component) => component.alpha(),
        None => Some(Some(1.0)),
    }
}

fn rgb(inner: &str) -> Option<Color> {
    let args = parse_arguments(inner, true)?;
    let mut c = [None; 3];
    for (slot, component) in c.iter_mut().zip(args.components) {
        *slot = match component {
            Component::Number(n) => Some((n / 255.0).clamp(0.0, 1.0)),
            Component::Percent(p) => Some((p / 100.0).clamp(0.0, 1.0)),
            Component::None => None,
            Component::Angle(_) => return None,
        };
    }
    Some(Color {
        space: Space::Srgb,
        c,
        alpha: alpha(&args)?,
    })
}

fn hsl(inner: &str) -> Option<Color> {
    let args = parse_arguments(inner, true)?;
    let hue = args.components[0].hue()?;
    let mut rest = [None; 2];
    for (slot, component) in rest.iter_mut().zip(&args.components[1..]) {
        // Legacy syntax requires percentages; the modern one also takes numbers.
        if args.legacy && !matches!(component, Component::Percent(_)) {
            return None;
        }
        *slot = component.scalar(100.0)?;
    }
    let saturation = rest[0].map(|s| s.max(0.0));
    Some(Color {
        space: Space::Hsl,
        c: [hue, saturation, rest[1]],
        alpha: alpha(&args)?,
    })
}

fn hwb(inner: &str) -> Option<Color> {
    let args = parse_arguments(inner, false)?;
    Some(Color {
        space: Space::Hwb,
        c: [
            args.components[0].hue()?,
            args.components[1].scalar(100.0)?,
            args.components[2].scalar(100.0)?,
        ],
        alpha: alpha(&args)?,
    })
}

/// `lab()` and `oklab()`: lightness and two opposing axes.
fn lab_like(inner: &str, space: Space, percent_refs: [f64; 3]) -> Option<Color> {
    let args = parse_arguments(inner, false)?;
    let lightness = args.components[0].scalar(percent_refs[0])?;
    Some(Color {
        space,
        c: [
            lightness.map(|l| l.clamp(0.0, percent_refs[0])),
            args.components[1].scalar(percent_refs[1])?,
            args.components[2].scalar(percent_refs[2])?,
        ],
        alpha: alpha(&args)?,
    })
}

/// `lch()` and `oklch()`: lightness, chroma and hue.
fn lch_like(inner: &str, space: Space, percent_refs: [f64; 2]) -> Option<Color> {
    let args = parse_arguments(inner, false)?;
    let lightness = args.components[0].scalar(percent_refs[0])?;
    let chroma = args.components[1].scalar(percent_refs[1])?;
    Some(Color {
        space,
        c: [
            lightness.map(|l| l.clamp(0.0, percent_refs[0])),
            chroma.map(|c| c.max(0.0)),
            args.components[2].hue()?,
        ],
        alpha: alpha(&args)?,
    })
}

/// `color(<space> c1 c2 c3 [/ alpha])`.
fn predefined(inner: &str) -> Option<Color> {
    let inner = inner.trim_start();
    let split = inner.find(|c: char| c.is_ascii_whitespace())?;
    let space = Space::from_predefined(&inner[..split])?;
    let args = parse_arguments(&inner[split..], false)?;
    let mut c = [None; 3];
    for (slot, component) in c.iter_mut().zip(args.components) {
        *slot = component.scalar(1.0)?;
    }
    Some(Color {
        space,
        c,
        alpha: alpha(&args)?,
    })
}

/// A percentage of a `color-mix()` argument, between 0% and 100%.
pub(crate) fn mix_percentage(token: &str) -> Option<f64> {
    match parse_component(token)? {
        Component::Percent(p) if (0.0..=100.0).contains(&p) => Some(p),
        _ => None,
    }
}
