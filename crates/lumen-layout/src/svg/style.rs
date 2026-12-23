//! What decides how a shape looks: style rules first, then the `style` attribute, then attributes
//! such as `fill="red"`, then the parent.

use lumen_css::{ColorRgba, ComputedStyle, CssTransform2D, Display, Visibility};
use lumen_dom::{Document, NodeId};

use super::geometry::{length, Numbers};
use super::raster::{FillRule, Rgba};
use super::stroke::{Cap, Join, StrokeStyle};

/// Where the styles of a document come from.
#[derive(Clone, Copy)]
pub(super) struct Styles<'a> {
    pub doc: &'a Document,
    /// Computed styles by node; may be shorter than the document.
    pub computed: &'a [ComputedStyle],
}

impl<'a> Styles<'a> {
    pub fn computed(self, node: NodeId) -> Option<&'a ComputedStyle> {
        self.computed.get(node.0 as usize)
    }

    /// What the rules and the attributes of `node` say about `name`, without its parents.
    pub fn property(self, node: NodeId, name: &str) -> Option<String> {
        let rule = self
            .computed(node)
            .and_then(|style| style.svg.as_ref())
            .and_then(|properties| properties.get(name))
            .map(str::to_owned);
        rule.or_else(|| self.doc.get_inline_style_property(node, name))
            .or_else(|| self.doc.get_attribute(node, name).map(str::to_owned))
    }

    pub fn is_hidden(self, node: NodeId) -> bool {
        self.computed(node)
            .is_some_and(|style| style.display == Display::None)
            || self
                .doc
                .get_attribute(node, "display")
                .is_some_and(|display| display.trim() == "none")
    }

    /// The `transform` style rules set.
    pub fn css_transform(self, node: NodeId) -> CssTransform2D {
        self.computed(node)
            .map_or(CssTransform2D::IDENTITY, |style| style.transform)
    }

    fn color(self, node: NodeId) -> ColorRgba {
        self.computed(node)
            .map_or(ColorRgba::BLACK, |style| style.color)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Paint {
    None,
    Color(ColorRgba),
    /// The text color of the element that is drawn.
    CurrentColor,
    /// A gradient of the document, and what to use when there is none with that id.
    Server(String, Option<Box<Paint>>),
}

impl Paint {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("none") {
            return Some(Self::None);
        }
        if text.eq_ignore_ascii_case("currentcolor") {
            return Some(Self::CurrentColor);
        }
        if let Some((id, fallback)) = local_url(text) {
            return Some(Self::Server(
                id.to_owned(),
                Self::parse(fallback).map(Box::new),
            ));
        }
        lumen_css::parse_css_color(text).map(Self::Color)
    }
}

/// The id in `url(#id)` and what follows it.
pub(super) fn local_url(text: &str) -> Option<(&str, &str)> {
    let start = text.get(..4)?;
    if !start.eq_ignore_ascii_case("url(") {
        return None;
    }
    let (inside, after) = text.get(4..)?.split_once(')')?;
    let id = inside
        .trim()
        .trim_matches(['"', '\''])
        .trim()
        .strip_prefix('#')?;
    Some((id, after.trim()))
}

/// Which part of a chunk of text its position is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Anchor {
    Start,
    Middle,
    End,
}

/// Which line of the text its vertical position is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Baseline {
    Alphabetic,
    Central,
    Middle,
    Hanging,
    Top,
    Bottom,
}

/// The style of one element, with what it inherited.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ShapeStyle {
    pub fill: Paint,
    pub fill_opacity: f32,
    pub fill_rule: FillRule,
    pub clip_rule: FillRule,
    pub stroke: Paint,
    pub stroke_opacity: f32,
    pub stroke_style: StrokeStyle,
    pub visible: bool,
    /// The opacities of the element and of the groups it is in, multiplied.
    pub opacity: f32,
    pub color: ColorRgba,
    pub anchor: Anchor,
    pub baseline: Baseline,
}

impl Default for ShapeStyle {
    fn default() -> Self {
        Self {
            fill: Paint::Color(ColorRgba::BLACK),
            fill_opacity: 1.0,
            fill_rule: FillRule::NonZero,
            clip_rule: FillRule::NonZero,
            stroke: Paint::None,
            stroke_opacity: 1.0,
            stroke_style: StrokeStyle {
                width: 1.0,
                cap: Cap::Butt,
                join: Join::Miter,
                miter_limit: 4.0,
                dashes: Vec::new(),
                dash_offset: 0.0,
            },
            visible: true,
            opacity: 1.0,
            color: ColorRgba::BLACK,
            anchor: Anchor::Start,
            baseline: Baseline::Alphabetic,
        }
    }
}

impl ShapeStyle {
    /// The style of the `<svg>` element `root`, which inherits what style rules say about the
    /// elements around it (`.button { fill: red }`).
    pub fn of_root(styles: Styles<'_>, root: NodeId) -> Self {
        let mut around = Vec::new();
        let mut node = styles.doc.composed_parent(root);
        while let Some(id) = node {
            if let Some(properties) = styles.computed(id).and_then(|style| style.svg.as_ref()) {
                around.push(properties);
            }
            node = styles.doc.composed_parent(id);
        }
        let mut style = Self::default();
        for properties in around.into_iter().rev() {
            style.apply(|name| properties.get(name).map(str::to_owned));
        }
        // The box of the element already has the opacity style rules give it.
        let opacity = styles
            .doc
            .get_attribute(root, "opacity")
            .and_then(parse_opacity);
        style.enter(styles, root);
        style.opacity = opacity.unwrap_or(1.0);
        style
    }

    /// The style of `node`, whose parent has this one.
    pub fn of_child(&self, styles: Styles<'_>, node: NodeId) -> Self {
        let mut style = self.clone();
        style.enter(styles, node);
        let computed = styles.computed(node).map_or(1.0, |style| style.opacity);
        let opacity = if computed == 1.0 {
            styles
                .property(node, "opacity")
                .and_then(|text| parse_opacity(&text))
                .unwrap_or(1.0)
        } else {
            computed
        };
        style.opacity *= opacity.clamp(0.0, 1.0);
        style
    }

    fn enter(&mut self, styles: Styles<'_>, node: NodeId) {
        self.apply(|name| styles.property(node, name));
        self.color = styles.color(node);
        if let Some(computed) = styles.computed(node) {
            self.visible = computed.visibility == Visibility::Visible;
        }
        if let Some(visibility) = styles.doc.get_attribute(node, "visibility") {
            self.visible = self.visible && visibility.trim() == "visible";
        }
    }

    fn apply(&mut self, property: impl Fn(&str) -> Option<String>) {
        let default = Self::default();
        let given = |name: &str| property(name).filter(|value| value.trim() != "inherit");
        let is_initial = |value: &str| value.trim() == "initial";
        if let Some(value) = given("fill") {
            if is_initial(&value) {
                self.fill = default.fill;
            } else if let Some(paint) = Paint::parse(&value) {
                self.fill = paint;
            }
        }
        if let Some(value) = given("stroke") {
            if is_initial(&value) {
                self.stroke = default.stroke;
            } else if let Some(paint) = Paint::parse(&value) {
                self.stroke = paint;
            }
        }
        if let Some(value) = given("fill-opacity").and_then(|text| parse_opacity(&text)) {
            self.fill_opacity = value;
        }
        if let Some(value) = given("stroke-opacity").and_then(|text| parse_opacity(&text)) {
            self.stroke_opacity = value;
        }
        if let Some(rule) = given("fill-rule") {
            self.fill_rule = parse_rule(&rule);
        }
        if let Some(rule) = given("clip-rule") {
            self.clip_rule = parse_rule(&rule);
        }
        if let Some(anchor) = given("text-anchor") {
            self.anchor = match anchor.trim() {
                "middle" => Anchor::Middle,
                "end" => Anchor::End,
                _ => Anchor::Start,
            };
        }
        if let Some(baseline) = given("dominant-baseline") {
            self.baseline = match baseline.trim() {
                "central" => Baseline::Central,
                "middle" => Baseline::Middle,
                "hanging" => Baseline::Hanging,
                "text-before-edge" | "text-top" => Baseline::Top,
                "text-after-edge" | "text-bottom" | "ideographic" => Baseline::Bottom,
                _ => Baseline::Alphabetic,
            };
        }
        let stroke = &mut self.stroke_style;
        if let Some(width) = given("stroke-width")
            .and_then(|text| length(&text, 0.0))
            .filter(|width| *width >= 0.0)
        {
            stroke.width = width;
        }
        if let Some(cap) = given("stroke-linecap") {
            stroke.cap = match cap.trim() {
                "round" => Cap::Round,
                "square" => Cap::Square,
                _ => Cap::Butt,
            };
        }
        if let Some(join) = given("stroke-linejoin") {
            stroke.join = match join.trim() {
                "round" => Join::Round,
                "bevel" => Join::Bevel,
                _ => Join::Miter,
            };
        }
        if let Some(limit) = given("stroke-miterlimit").and_then(|text| length(&text, 0.0)) {
            stroke.miter_limit = limit;
        }
        if let Some(offset) = given("stroke-dashoffset").and_then(|text| length(&text, 0.0)) {
            stroke.dash_offset = offset;
        }
        if let Some(dashes) = given("stroke-dasharray") {
            let mut numbers = Numbers::new(&dashes);
            stroke.dashes = std::iter::from_fn(|| {
                let value = numbers.number();
                while value.is_some() && numbers.letter().is_some() {}
                value
            })
            .take(64)
            .collect();
            // Invalid lists, and lists of zeros, mean a solid line.
            let valid = stroke.dashes.iter().all(|dash| *dash >= 0.0)
                && stroke.dashes.iter().sum::<f32>() > 0.0;
            if !valid {
                stroke.dashes.clear();
            }
        }
    }
}

pub(super) fn parse_opacity(text: &str) -> Option<f32> {
    length(text, 1.0).map(|value| value.clamp(0.0, 1.0))
}

fn parse_rule(text: &str) -> FillRule {
    if text.trim().eq_ignore_ascii_case("evenodd") {
        FillRule::EvenOdd
    } else {
        FillRule::NonZero
    }
}

/// `color` with its alpha multiplied by `opacity`.
pub(super) fn rgba(color: ColorRgba, opacity: f32) -> Rgba {
    let part = |value: u8| f32::from(value) / 255.0;
    [
        part(color.r),
        part(color.g),
        part(color.b),
        part(color.a) * opacity,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paints_name_colors_and_gradients() {
        assert_eq!(Paint::parse(" NONE "), Some(Paint::None));
        assert_eq!(Paint::parse("currentColor"), Some(Paint::CurrentColor));
        assert_eq!(
            Paint::parse("url('#a') none"),
            Some(Paint::Server("a".to_owned(), Some(Box::new(Paint::None))))
        );
        assert_eq!(Paint::parse("url(other.svg#a)"), None);
        assert_eq!(Paint::parse("\u{20ac}\u{20ac}"), None);
    }

    #[test]
    fn opacities_stay_between_zero_and_one() {
        assert_eq!(parse_opacity("50%"), Some(0.5));
        assert_eq!(parse_opacity("7"), Some(1.0));
        assert_eq!(parse_opacity("-1"), Some(0.0));
        assert_eq!(parse_opacity("x"), None);
    }
}
