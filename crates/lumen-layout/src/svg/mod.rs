//! Drawing of `<svg>` elements: shapes, paths, groups, `<use>`, gradients, clips, masks
//! and text.
//!
//! Filters, patterns and references to other files are not drawn.

mod geometry;
mod masks;
mod path;
mod raster;
mod stroke;
mod style;
#[cfg(test)]
mod tests;
mod text;

use std::collections::HashMap;
use std::rc::Rc;

use lumen_css::ComputedStyle;
use lumen_dom::{Document, NodeId};
use lumen_error::{ErrorTier, Subsystem};
use lumen_font::FontRegistry;
use lumen_limits::{BudgetCounter, LimitKind, LimitViolation, ResourceLimits};

use crate::tree::parse_svg_viewbox;
use geometry::{length, parse_transform, Affine, Numbers, Point};
use path::{ellipse, rectangle, Outline};

/// Intrinsic sizes have no containing block for resolving percentages.
pub(crate) fn intrinsic_length(value: &str) -> Option<f32> {
    length(value, 0.0).filter(|px| *px > 0.0)
}
use raster::{add_to_mask, Canvas, FillRule, Gradient, GradientShape, Mask, Rgba, Shader, Spread};
use style::{local_url, parse_opacity, rgba, Paint, ShapeStyle, Styles};

/// How far a curve may be from its straight pieces, in pixels.
const TOLERANCE: f32 = 0.1;
/// How deep groups and `<use>` may nest.
const MAX_DEPTH: usize = 64;
/// How many clips and masks one drawing may have. Each one takes as many numbers as the drawing has pixels.
const MAX_CLIPS: usize = 64;
/// How many gradients may take their stops or attributes from each other.
const MAX_GRADIENT_LINKS: usize = 8;

/// Draws the `<svg>` element `svg` as `width` by `height` pixels of straight-alpha RGBA. `styles`
/// are the computed styles by node, and may be empty. Without `fonts` or styles, text is left out. When the shapes go over the segment limit,
/// the drawing ends there and the violation is returned with it.
pub(crate) fn rasterize(
    doc: &Document,
    styles: &[ComputedStyle],
    svg: NodeId,
    (width, height): (u32, u32),
    fonts: Option<&FontRegistry>,
    limits: &ResourceLimits,
) -> (Vec<u8>, Option<LimitViolation>) {
    let size = (width as f32, height as f32);
    let styles = Styles {
        doc,
        computed: styles,
    };
    let mut scene = Scene {
        doc,
        styles,
        fonts,
        canvas: Canvas::new(width as usize, height as usize),
        segments: BudgetCounter::new(LimitKind::SvgPathSegments, limits.max_svg_path_segments),
        exceeded: None,
        ids: None,
        svg,
        clips_left: MAX_CLIPS,
        reused: Vec::new(),
    };
    let view = scene.view_box(svg, size);
    let place = Place {
        transform: view.transform,
        view: view.size,
        clip: None,
        depth: 0,
    };
    let style = ShapeStyle::of_root(styles, svg);
    scene.children(svg, &style, &place);
    (scene.canvas.pixels, scene.exceeded)
}

/// Records that a drawing was cut short.
pub(crate) fn record_exceeded(violation: &LimitViolation) {
    let _ = lumen_error::record(
        ErrorTier::Medium,
        Subsystem::Layout,
        violation.kind.as_str(),
        violation.to_string(),
    );
}

/// Where an element is drawn.
#[derive(Clone)]
struct Place {
    /// From the user units of the element to pixels.
    transform: Affine,
    /// The size percentages refer to.
    view: Point,
    clip: Option<Rc<Mask>>,
    depth: usize,
}

impl Place {
    /// Lets through only what both `mask` and the clip already here do.
    fn narrow(&mut self, mut mask: Mask) {
        if let Some(outer) = &self.clip {
            for (held, through) in mask.0.iter_mut().zip(&outer.0) {
                *held *= through;
            }
        }
        self.clip = Some(Rc::new(mask));
    }
}

struct ViewBox {
    transform: Affine,
    size: Point,
}

struct Scene<'a> {
    doc: &'a Document,
    styles: Styles<'a>,
    fonts: Option<&'a FontRegistry>,
    canvas: Canvas,
    segments: BudgetCounter,
    exceeded: Option<LimitViolation>,
    /// The elements of the drawing by id, collected when the first one is asked for.
    ids: Option<HashMap<String, NodeId>>,
    svg: NodeId,
    clips_left: usize,
    /// What the `<use>` elements around the current one draw.
    reused: Vec<NodeId>,
}

impl Scene<'_> {
    /// Takes one unit of the drawing's budget. After the last one nothing more is drawn.
    fn step(&mut self) -> bool {
        if self.exceeded.is_none() {
            self.exceeded = self.segments.step().err();
        }
        self.exceeded.is_none()
    }

    fn element_with_id(&mut self, id: &str) -> Option<NodeId> {
        let (doc, svg) = (self.doc, self.svg);
        let ids = self.ids.get_or_insert_with(|| {
            let mut ids = HashMap::new();
            for node in doc.descendants(svg) {
                if let Some(id) = doc.get_attribute(node, "id") {
                    ids.entry(id.to_owned()).or_insert(node);
                }
            }
            ids
        });
        if let Some(node) = ids.get(id) {
            return Some(*node);
        }
        // Pages keep shared icons in another `<svg>`.
        let node = doc.get_element_by_id(id)?;
        ids.insert(id.to_owned(), node);
        Some(node)
    }

    fn attribute(&self, node: NodeId, name: &str) -> Option<&str> {
        self.doc.get_attribute(node, name)
    }

    fn length(&self, node: NodeId, name: &str, whole: f32) -> Option<f32> {
        length(self.attribute(node, name)?, whole)
    }

    /// The element `href` names, when it is in this document.
    fn linked(&mut self, node: NodeId) -> Option<NodeId> {
        let link = self
            .attribute(node, "href")
            .or_else(|| self.attribute(node, "xlink:href"))?;
        let id = link.trim().strip_prefix('#')?.to_owned();
        self.element_with_id(&id)
    }

    /// How the content of `node`, an `<svg>` or `<symbol>`, fits in a viewport of `size`.
    fn view_box(&self, node: NodeId, size: Point) -> ViewBox {
        let Some((x, y, w, h)) = parse_svg_viewbox(self.doc, node) else {
            return ViewBox {
                transform: Affine::IDENTITY,
                size,
            };
        };
        let fit = self
            .attribute(node, "preserveAspectRatio")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let (sx, sy) = (size.0 / w, size.1 / h);
        let (sx, sy) = if fit.starts_with("none") {
            (sx, sy)
        } else if fit.ends_with("slice") {
            (sx.max(sy), sx.max(sy))
        } else {
            (sx.min(sy), sx.min(sy))
        };
        let part = |low: &str, high: &str| {
            if fit.contains(low) {
                0.0
            } else if fit.contains(high) {
                1.0
            } else {
                0.5
            }
        };
        let left = (size.0 - w * sx) * part("xmin", "xmax");
        let top = (size.1 - h * sy) * part("ymin", "ymax");
        ViewBox {
            transform: Affine::translate(left, top)
                .then_inner(Affine::scale(sx, sy))
                .then_inner(Affine::translate(-x, -y)),
            size: (w, h),
        }
    }

    fn children(&mut self, node: NodeId, style: &ShapeStyle, place: &Place) {
        for child in self.doc.children(node) {
            if self.exceeded.is_some() {
                return;
            }
            self.element(child, style, place);
        }
    }

    fn element(&mut self, node: NodeId, parent: &ShapeStyle, place: &Place) {
        let Some(tag) = self.doc.tag_name(node).map(str::to_ascii_lowercase) else {
            return;
        };
        let group = matches!(tag.as_str(), "g" | "a" | "switch" | "svg" | "use");
        if !(group || tag == "text" || is_shape(&tag))
            || place.depth >= MAX_DEPTH
            || self.styles.is_hidden(node)
        {
            return;
        }
        let style = parent.of_child(self.styles, node);
        let mut place = Place {
            transform: place
                .transform
                .then_inner(self.own_transform(node, place.view)),
            depth: place.depth + 1,
            ..place.clone()
        };
        let clip = self.styles.property(node, "clip-path");
        if let Some((id, _)) = clip.as_deref().and_then(local_url) {
            self.clip_by(id, node, &mut place);
        }
        let mask = self.styles.property(node, "mask");
        if let Some((id, _)) = mask.as_deref().and_then(local_url) {
            self.mask_by(id, node, &mut place);
        }
        match tag.as_str() {
            "svg" => {
                let x = self.length(node, "x", place.view.0).unwrap_or(0.0);
                let y = self.length(node, "y", place.view.1).unwrap_or(0.0);
                self.viewport(node, (x, y), None, &style, &place);
            }
            "use" => self.reuse(node, &style, &place),
            "text" => self.text(node, &style, &place),
            _ if group => self.children(node, &style, &place),
            _ => {
                let tolerance = tolerance_under(place.transform);
                if let Some(outline) = self.outline(node, &tag, &place, tolerance) {
                    self.paint(&outline, &style, &place, tolerance);
                }
            }
        }
    }

    /// The transform of `node`, from style rules or else its attribute. Percentages are of
    /// `view`, and it turns around the origin of the user units unless a rule says otherwise.
    fn own_transform(&self, node: NodeId, view: Point) -> Affine {
        let style = self.styles.computed(node);
        let css = style
            .map(ComputedStyle::full_transform)
            .filter(|css| !css.is_none());
        let own = match css {
            Some(css) => {
                let [a, b, c, d, e, f] = css.matrix(view.0, view.1).map(|v| v as f32);
                let own = Affine::new(a, b, c, d, e, f);
                // Numbers too large to tell leave nothing to see.
                Some(own)
                    .filter(|own| own.is_finite())
                    .unwrap_or(Affine::scale(0.0, 0.0))
            }
            None => self
                .attribute(node, "transform")
                .and_then(parse_transform)
                .unwrap_or(Affine::IDENTITY),
        };
        let Some(origin) = style.and_then(|style| style.transform_origin.as_deref()) else {
            return own;
        };
        let (x, y) = origin.resolve(view.0, view.1);
        let (x, y) = (x as f32, y as f32);
        Affine::translate(x, y)
            .then_inner(own)
            .then_inner(Affine::translate(-x, -y))
    }

    /// Draws the content of an `<svg>` or `<symbol>` at `at`.
    fn viewport(
        &mut self,
        node: NodeId,
        at: Point,
        size: Option<Point>,
        style: &ShapeStyle,
        place: &Place,
    ) {
        let size = size.unwrap_or_else(|| {
            (
                self.length(node, "width", place.view.0)
                    .unwrap_or(place.view.0),
                self.length(node, "height", place.view.1)
                    .unwrap_or(place.view.1),
            )
        });
        if size.0 <= 0.0 || size.1 <= 0.0 {
            return;
        }
        let view = self.view_box(node, size);
        let place = Place {
            transform: place
                .transform
                .then_inner(Affine::translate(at.0, at.1))
                .then_inner(view.transform),
            view: view.size,
            ..place.clone()
        };
        self.children(node, style, &place);
    }

    fn reuse(&mut self, node: NodeId, style: &ShapeStyle, place: &Place) {
        // Each use costs a unit, so uses of uses cannot multiply without end.
        let Some(target) = self.linked(node).filter(|_| self.step()) else {
            return;
        };
        if self.reused.contains(&target) {
            return;
        }
        self.reused.push(target);
        let x = self.length(node, "x", place.view.0).unwrap_or(0.0);
        let y = self.length(node, "y", place.view.1).unwrap_or(0.0);
        let has_view = self.doc.tag_name(target).is_some_and(|tag| {
            tag.eq_ignore_ascii_case("symbol") || tag.eq_ignore_ascii_case("svg")
        });
        if has_view {
            let own = |scene: &Self, name: &str, whole: f32| {
                scene
                    .length(node, name, whole)
                    .or_else(|| scene.length(target, name, whole))
                    .unwrap_or(whole)
            };
            let size = (
                own(self, "width", place.view.0),
                own(self, "height", place.view.1),
            );
            let style = style.of_child(self.styles, target);
            self.viewport(target, (x, y), Some(size), &style, place);
        } else {
            let place = Place {
                transform: place.transform.then_inner(Affine::translate(x, y)),
                ..place.clone()
            };
            self.element(target, style, &place);
        }
        self.reused.pop();
    }

    /// The outline of a shape in user units, or `None` when it draws nothing.
    fn outline(
        &mut self,
        node: NodeId,
        tag: &str,
        place: &Place,
        tolerance: f32,
    ) -> Option<Outline> {
        let (width, height) = place.view;
        let across = |name: &str| self.length(node, name, width).unwrap_or(0.0);
        let down = |name: &str| self.length(node, name, height).unwrap_or(0.0);
        let outline = match tag {
            "path" => {
                let data = self.doc.get_attribute(node, "d")?;
                return Some(path::parse(data, tolerance, &mut || self.step()));
            }
            "polyline" | "polygon" => {
                let mut numbers = Numbers::new(self.doc.get_attribute(node, "points")?);
                let mut outline = Outline::default();
                while let Some(point) = numbers.pair() {
                    if !self.step() {
                        break;
                    }
                    outline.line_to(point);
                }
                if tag == "polygon" {
                    outline.close();
                }
                return Some(outline);
            }
            "line" => {
                let mut outline = Outline::default();
                outline.move_to((across("x1"), down("y1")));
                outline.line_to((across("x2"), down("y2")));
                outline
            }
            "circle" => {
                let whole = ((width * width + height * height) / 2.0).sqrt();
                let radius = self.length(node, "r", whole).filter(|r| *r > 0.0)?;
                ellipse((across("cx"), down("cy")), (radius, radius), tolerance)
            }
            "ellipse" => {
                let radii = (across("rx"), down("ry"));
                if radii.0 <= 0.0 || radii.1 <= 0.0 {
                    return None;
                }
                ellipse((across("cx"), down("cy")), radii, tolerance)
            }
            "rect" => {
                let size = (across("width"), down("height"));
                if size.0 <= 0.0 || size.1 <= 0.0 {
                    return None;
                }
                let rx = self.length(node, "rx", width);
                let ry = self.length(node, "ry", height);
                let radii = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
                rectangle((across("x"), down("y")), size, radii, tolerance)
            }
            _ => return None,
        };
        self.step().then_some(outline)
    }

    fn paint(&mut self, outline: &Outline, style: &ShapeStyle, place: &Place, tolerance: f32) {
        if !style.visible || style.opacity <= 0.0 {
            return;
        }
        let bounds = bounds_of(outline);
        let mask = place.clip.as_deref();
        if let Some(shader) = self.shader(&style.fill, style, bounds, place) {
            let polygons = in_pixels(
                outline.contours.iter().map(|contour| &contour.points),
                place.transform,
            );
            let opacity = style.opacity * style.fill_opacity;
            self.canvas
                .fill(&polygons, style.fill_rule, &shader, opacity, mask);
        }
        if style.stroke_style.width <= 0.0 {
            return;
        }
        if let Some(shader) = self.shader(&style.stroke, style, bounds, place) {
            let stroke = stroke::stroke(outline, &style.stroke_style, tolerance);
            let polygons = in_pixels(stroke.iter(), place.transform);
            let opacity = style.opacity * style.stroke_opacity;
            self.canvas
                .fill(&polygons, FillRule::NonZero, &shader, opacity, mask);
        }
    }

    fn shader(
        &mut self,
        paint: &Paint,
        style: &ShapeStyle,
        bounds: (Point, Point),
        place: &Place,
    ) -> Option<Shader> {
        match paint {
            Paint::None => None,
            Paint::Color(color) => Some(Shader::Solid(rgba(*color, 1.0))),
            Paint::CurrentColor => Some(Shader::Solid(rgba(style.color, 1.0))),
            Paint::Server(id, fallback) => {
                let node = self.element_with_id(id);
                match node.and_then(|node| self.gradient(node, bounds, place)) {
                    Some(shader) => Some(shader),
                    None => self.shader(fallback.as_deref()?, style, bounds, place),
                }
            }
        }
    }

    fn gradient(
        &mut self,
        node: NodeId,
        (low, high): (Point, Point),
        place: &Place,
    ) -> Option<Shader> {
        // A gradient takes what it lacks from the one its `href` names.
        let mut chain = vec![node];
        while chain.len() < MAX_GRADIENT_LINKS {
            match chain.last().and_then(|last| self.linked(*last)) {
                Some(next) if !chain.contains(&next) => chain.push(next),
                _ => break,
            }
        }
        let is = |node: NodeId, name: &str| {
            self.doc
                .tag_name(node)
                .is_some_and(|tag| tag.eq_ignore_ascii_case(name))
        };
        let radial = is(node, "radialgradient");
        if !radial && !is(node, "lineargradient") {
            return None;
        }
        let given = |name: &str| chain.iter().find_map(|node| self.attribute(*node, name));
        let mut stops = chain
            .iter()
            .map(|node| self.stops(*node))
            .find(|stops| !stops.is_empty())?;
        if let [(_, color)] = stops[..] {
            return Some(Shader::Solid(color));
        }
        // Offsets never go back.
        let mut reached = 0.0_f32;
        for (offset, _) in &mut stops {
            reached = reached.max(*offset);
            *offset = reached;
        }

        let in_user_units = given("gradientUnits").is_some_and(|units| units == "userSpaceOnUse");
        let (whole, units) = if in_user_units {
            (place.view, Affine::IDENTITY)
        } else {
            let size = (high.0 - low.0, high.1 - low.1);
            let units = Affine::translate(low.0, low.1).then_inner(Affine::scale(size.0, size.1));
            ((1.0, 1.0), units)
        };
        let number = |name: &str, whole: f32, default: f32| {
            given(name)
                .and_then(|text| length(text, whole))
                .unwrap_or(default * whole)
        };
        let (shape, own) = if radial {
            let diagonal = ((whole.0 * whole.0 + whole.1 * whole.1) / 2.0).sqrt();
            let (cx, cy) = (number("cx", whole.0, 0.5), number("cy", whole.1, 0.5));
            let radius = number("r", diagonal, 0.5);
            let fx = given("fx").and_then(|text| length(text, whole.0));
            let fy = given("fy").and_then(|text| length(text, whole.1));
            let radius = radius.max(1e-6);
            let focus = (
                (fx.unwrap_or(cx) - cx) / radius,
                (fy.unwrap_or(cy) - cy) / radius,
            );
            // A focus outside the circle moves to its edge.
            let reach = focus.0.hypot(focus.1).max(0.99) / 0.99;
            (
                GradientShape::Radial {
                    focus: (focus.0 / reach, focus.1 / reach),
                },
                Affine::translate(cx, cy).then_inner(Affine::scale(radius, radius)),
            )
        } else {
            let (x1, y1) = (number("x1", whole.0, 0.0), number("y1", whole.1, 0.0));
            let (x2, y2) = (number("x2", whole.0, 1.0), number("y2", whole.1, 0.0));
            let (dx, dy) = (x2 - x1, y2 - y1);
            (GradientShape::Linear, Affine::new(dx, dy, -dy, dx, x1, y1))
        };
        let extra = given("gradientTransform")
            .and_then(parse_transform)
            .unwrap_or(Affine::IDENTITY);
        let from_pixels = place
            .transform
            .then_inner(units)
            .then_inner(extra)
            .then_inner(own)
            .inverse();
        let spread = match given("spreadMethod") {
            Some("reflect") => Spread::Reflect,
            Some("repeat") => Spread::Repeat,
            _ => Spread::Pad,
        };
        let last = stops.last().map(|(_, color)| *color)?;
        // A gradient without length shows its last color.
        Some(from_pixels.map_or(Shader::Solid(last), |from_pixels| {
            Shader::Gradient(Gradient {
                shape,
                from_pixels,
                stops,
                spread,
            })
        }))
    }

    fn stops(&self, gradient: NodeId) -> Vec<(f32, Rgba)> {
        let mut stops = Vec::new();
        for stop in self.doc.children(gradient) {
            let is_stop = self
                .doc
                .tag_name(stop)
                .is_some_and(|tag| tag.eq_ignore_ascii_case("stop"));
            if !is_stop {
                continue;
            }
            let offset = self
                .attribute(stop, "offset")
                .and_then(parse_opacity)
                .unwrap_or(0.0);
            let style = ShapeStyle::default().of_child(self.styles, stop);
            let color = match self.styles.property(stop, "stop-color") {
                Some(text) if text.trim().eq_ignore_ascii_case("currentcolor") => style.color,
                Some(text) => {
                    lumen_css::parse_css_color(text.trim()).unwrap_or(lumen_css::ColorRgba::BLACK)
                }
                None => lumen_css::ColorRgba::BLACK,
            };
            let opacity = self
                .styles
                .property(stop, "stop-opacity")
                .and_then(|text| parse_opacity(&text))
                .unwrap_or(1.0);
            stops.push((offset, rgba(color, opacity)));
        }
        stops
    }

    /// Narrows `place` to what the `<clipPath>` called `id` lets through.
    fn clip_by(&mut self, id: &str, clipped: NodeId, place: &mut Place) {
        let Some(clip) = self.element_with_id(id) else {
            return;
        };
        let is_clip = self
            .doc
            .tag_name(clip)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("clippath"));
        if !is_clip || self.clips_left == 0 {
            return;
        }
        self.clips_left -= 1;
        let mut transform = place.transform;
        if self.attribute(clip, "clipPathUnits") == Some("objectBoundingBox") {
            // The box of a group is not known here, so such a clip of a group is left out.
            let tag = self.doc.tag_name(clipped).unwrap_or_default();
            let tag = tag.to_ascii_lowercase();
            let tolerance = tolerance_under(transform);
            let Some(outline) = self.outline(clipped, &tag, place, tolerance) else {
                return;
            };
            let (low, high) = bounds_of(&outline);
            transform = transform
                .then_inner(Affine::translate(low.0, low.1))
                .then_inner(Affine::scale(high.0 - low.0, high.1 - low.1));
        }
        transform = transform.then_inner(self.own_transform(clip, place.view));
        let (width, height) = (self.canvas.width, self.canvas.height);
        let mut mask = Mask(vec![0.0; width * height]);
        let style = ShapeStyle::default().of_child(self.styles, clip);
        for child in self.doc.children(clip) {
            let Some(tag) = self.doc.tag_name(child).map(str::to_ascii_lowercase) else {
                continue;
            };
            if self.styles.is_hidden(child) {
                continue;
            }
            let style = style.of_child(self.styles, child);
            let mut inner = Place {
                transform: transform.then_inner(self.own_transform(child, place.view)),
                ..place.clone()
            };
            let (mut shape, mut tag) = (child, tag);
            if tag == "use" {
                let Some(target) = self.linked(child) else {
                    continue;
                };
                let x = self.length(child, "x", place.view.0).unwrap_or(0.0);
                let y = self.length(child, "y", place.view.1).unwrap_or(0.0);
                inner.transform = inner
                    .transform
                    .then_inner(Affine::translate(x, y))
                    .then_inner(self.own_transform(target, place.view));
                shape = target;
                tag = self
                    .doc
                    .tag_name(target)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
            }
            let tolerance = tolerance_under(inner.transform);
            if let Some(outline) = self.outline(shape, &tag, &inner, tolerance) {
                let polygons = in_pixels(
                    outline.contours.iter().map(|contour| &contour.points),
                    inner.transform,
                );
                add_to_mask(&mut mask, &polygons, style.clip_rule, width, height);
            }
        }
        place.narrow(mask);
    }
}

fn is_shape(tag: &str) -> bool {
    matches!(
        tag,
        "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon"
    )
}

/// [`TOLERANCE`] in the user units `transform` turns into pixels.
fn tolerance_under(transform: Affine) -> f32 {
    TOLERANCE / transform.mean_scale().max(1e-6)
}

fn in_pixels<'a>(
    contours: impl Iterator<Item = &'a Vec<Point>>,
    transform: Affine,
) -> Vec<Vec<Point>> {
    contours
        .map(|points| points.iter().map(|point| transform.apply(*point)).collect())
        .collect()
}

/// The lowest and the highest corner of the box around `outline`.
fn bounds_of(outline: &Outline) -> (Point, Point) {
    let mut points = outline.contours.iter().flat_map(|contour| &contour.points);
    let Some(&first) = points.next() else {
        return ((0.0, 0.0), (0.0, 0.0));
    };
    points.fold((first, first), |(low, high), &(x, y)| {
        ((low.0.min(x), low.1.min(y)), (high.0.max(x), high.1.max(y)))
    })
}
