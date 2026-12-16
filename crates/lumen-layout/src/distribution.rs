//! What `justify-content` and `align-content` do with the space that is left.

use lumen_css::JustifyContent;

/// The space before the first of `count` boxes and the space added between them, when `free`
/// is left.
pub(crate) fn distribute(how: JustifyContent, free: f32, count: usize) -> (f32, f32) {
    let count = count as f32;
    match how {
        JustifyContent::Normal | JustifyContent::FlexStart => (0.0, 0.0),
        JustifyContent::Center => (free * 0.5, 0.0),
        JustifyContent::FlexEnd => (free, 0.0),
        JustifyContent::SpaceBetween if count > 1.0 => (0.0, free / (count - 1.0)),
        JustifyContent::SpaceAround if count > 0.0 => (free / count * 0.5, free / count),
        JustifyContent::SpaceEvenly => (free / (count + 1.0), free / (count + 1.0)),
        JustifyContent::SpaceBetween | JustifyContent::SpaceAround => (0.0, 0.0),
    }
}
