#![forbid(unsafe_code)]

//! Internal layout tree representation, resource budget tracking, DOM filtering,
//! and CSS box-model resolution helpers.

use std::collections::HashMap;

use lumen_css::{BoxSizing, ColorRgba, ComputedStyle, Dimension, Edges};
use lumen_display::{BorderRadii, BorderWidths, Color, Rect};
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{ErrorTier, Subsystem};
use lumen_font::Font;
use lumen_limits::{BudgetCounter, LimitKind, ResourceLimits};

use crate::{BoxGeometry, LayoutBox, LayoutImage};

/// Shared read-only context passed across layout passes.
#[derive(Clone, Copy)]
pub(crate) struct LayoutReadCtx<'a> {
    pub doc: &'a Document,
    pub styles: &'a [ComputedStyle],
    pub font: &'a Font,
    pub images: &'a HashMap<String, LayoutImage>,
    pub viewport_width: f32,
    pub viewport_height: f32,
}

impl<'a> LayoutReadCtx<'a> {
    /// Returns the resolved [`ComputedStyle`] for `node_id`, falling back to
    /// [`ComputedStyle::default`] if `styles` is shorter than the DOM arena.
    pub fn style_of(&self, node_id: NodeId) -> &ComputedStyle {
        static DEFAULT_STYLE: ComputedStyle = ComputedStyle {
            display: lumen_css::Display::Inline,
            box_sizing: BoxSizing::ContentBox,
            width: Dimension::Auto,
            height: Dimension::Auto,
            min_width: Dimension::Auto,
            min_height: Dimension::Auto,
            max_width: Dimension::Auto,
            max_height: Dimension::Auto,
            margin: lumen_css::AutoEdges::ZERO,
            padding: Edges::ZERO,
            border_width: Edges::ZERO,
            border_color: ColorRgba::BLACK,
            border_radius: lumen_css::CornerRadii::ZERO,
            background_color: ColorRgba::TRANSPARENT,
            color: ColorRgba::BLACK,
            opacity: 1.0,
            overflow: lumen_css::Overflow::Visible,
            font_size: 16.0,
            line_height: 20.0,
            font_weight: 400,
            text_align: lumen_css::TextAlign::Left,
            flex_direction: lumen_css::FlexDirection::Row,
            flex_wrap: lumen_css::FlexWrap::NoWrap,
            justify_content: lumen_css::JustifyContent::FlexStart,
            align_items: lumen_css::AlignItems::Stretch,
            gap: 0.0,
            row_gap: 0.0,
            column_gap: 0.0,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Dimension::Auto,
        };
        self.styles
            .get(node_id.0 as usize)
            .unwrap_or(&DEFAULT_STYLE)
    }
}

/// Tracks `max_layout_boxes` and `max_layout_steps` budgets and records at most
/// one `ErrorTier::Medium` log per breached limit.
#[derive(Debug)]
pub(crate) struct BudgetTracker {
    boxes: BudgetCounter,
    steps: BudgetCounter,
    boxes_exhausted: bool,
    steps_exhausted: bool,
}

impl BudgetTracker {
    pub fn new(limits: &ResourceLimits) -> Self {
        Self {
            boxes: BudgetCounter::new(LimitKind::LayoutBoxes, limits.max_layout_boxes),
            steps: BudgetCounter::new(LimitKind::LayoutSteps, limits.max_layout_steps),
            boxes_exhausted: false,
            steps_exhausted: false,
        }
    }

    pub fn try_step(&mut self) -> bool {
        if self.steps_exhausted || self.boxes_exhausted {
            return false;
        }
        if let Err(violation) = self.steps.step() {
            self.steps_exhausted = true;
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Layout,
                violation.kind.as_str(),
                violation.to_string(),
            );
            return false;
        }
        true
    }

    pub fn try_alloc_box(&mut self) -> bool {
        if !self.try_step() {
            return false;
        }
        if let Err(violation) = self.boxes.step() {
            self.boxes_exhausted = true;
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Layout,
                violation.kind.as_str(),
                violation.to_string(),
            );
            return false;
        }
        true
    }

    pub fn is_exhausted(&self) -> bool {
        self.boxes_exhausted || self.steps_exhausted
    }
}

/// Paint metadata retained alongside each [`LayoutBox`] for display-list emission.
#[derive(Debug, Clone)]
pub(crate) struct PaintStyle {
    pub is_html: bool,
    pub is_body: bool,
    pub background_color: Color,
    pub border_color: Color,
    pub border_widths: BorderWidths,
    pub border_radii: BorderRadii,
    pub opacity: f32,
    pub overflow_hidden: bool,
    pub has_nonzero_margin: bool,
    pub image_src: Option<String>,
}

impl Default for PaintStyle {
    fn default() -> Self {
        Self {
            is_html: false,
            is_body: false,
            background_color: Color::TRANSPARENT,
            border_color: Color::BLACK,
            border_widths: BorderWidths::ZERO,
            border_radii: BorderRadii::ZERO,
            opacity: 1.0,
            overflow_hidden: false,
            has_nonzero_margin: false,
            image_src: None,
        }
    }
}

impl PaintStyle {
    pub fn from_computed(
        is_html: bool,
        is_body: bool,
        style: &ComputedStyle,
        margins: (f32, f32, f32, f32),
    ) -> Self {
        Self::with_image(is_html, is_body, style, margins, None)
    }

    pub fn from_node_computed(
        doc: &Document,
        node_id: NodeId,
        is_html: bool,
        is_body: bool,
        style: &ComputedStyle,
        margins: (f32, f32, f32, f32),
    ) -> Self {
        let image_src = if is_img_tag(doc, node_id) {
            img_src_and_attrs(doc, node_id).0.map(str::to_owned)
        } else {
            None
        };
        Self::with_image(is_html, is_body, style, margins, image_src)
    }

    fn with_image(
        is_html: bool,
        is_body: bool,
        style: &ComputedStyle,
        margins: (f32, f32, f32, f32),
        image_src: Option<String>,
    ) -> Self {
        let bw = resolve_border_widths(style);
        let radii = resolve_border_radii(style);
        let opacity = if style.opacity.is_finite() {
            style.opacity.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let has_nonzero_margin = margins.0.abs() > 1e-6
            || margins.1.abs() > 1e-6
            || margins.2.abs() > 1e-6
            || margins.3.abs() > 1e-6;

        Self {
            is_html,
            is_body,
            background_color: to_display_color(style.background_color),
            border_color: to_display_color(style.border_color),
            border_widths: BorderWidths {
                top: bw.top,
                right: bw.right,
                bottom: bw.bottom,
                left: bw.left,
            },
            border_radii: radii,
            opacity,
            overflow_hidden: style.overflow == lumen_css::Overflow::Hidden,
            has_nonzero_margin,
            image_src,
        }
    }
}

/// A single atomic painting instruction inside a laid-out inline line.
#[derive(Debug, Clone)]
pub(crate) enum LineCommand {
    PushOpacity(f32),
    PopOpacity,
    FillRect {
        rect: Rect,
        color: Color,
        radii: BorderRadii,
    },
    StrokeBorder {
        rect: Rect,
        widths: BorderWidths,
        color: Color,
        radii: BorderRadii,
    },
    TextRun {
        x: f32,
        baseline_y: f32,
        text: String,
        font_size: f32,
        color: Color,
    },
    InlineBox(usize),
}

/// A laid-out horizontal line inside an inline formatting context.
#[derive(Debug, Clone, Default)]
pub(crate) struct InlineLine {
    pub commands: Vec<LineCommand>,
}

/// Ordered contents owned by a block or flex container box.
#[derive(Debug, Clone)]
pub(crate) enum BoxContent {
    ChildBox(usize),
    InlineLines(Vec<InlineLine>),
}

/// Internal per-box metadata stored parallel to `LayoutTree::boxes`.
#[derive(Debug, Clone, Default)]
pub(crate) struct InternalBoxData {
    pub paint: PaintStyle,
    pub contents: Vec<BoxContent>,
}

/// Internal layout tree built during the commit pass before finalizing `LayoutTree`.
#[derive(Debug, Default)]
pub(crate) struct InternalTree {
    pub boxes: Vec<LayoutBox>,
    pub internal: Vec<InternalBoxData>,
    pub root: Option<usize>,
}

impl InternalTree {
    pub fn alloc_box(
        &mut self,
        node_id: Option<NodeId>,
        geometry: BoxGeometry,
        paint: PaintStyle,
        budget: &mut BudgetTracker,
    ) -> Option<usize> {
        if !budget.try_alloc_box() {
            return None;
        }
        let idx = self.boxes.len();
        self.boxes.push(LayoutBox {
            node_id,
            geometry,
            children: Vec::new(),
        });
        self.internal.push(InternalBoxData {
            paint,
            contents: Vec::new(),
        });
        Some(idx)
    }
}

/// Measured box extent returned by the non-committing measurement pass.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MeasuredSize {
    pub border_width: f32,
    pub border_height: f32,
}

/// Converts a CSS RGBA color into a `lumen_display::Color`.
#[must_use]
pub(crate) const fn to_display_color(c: ColorRgba) -> Color {
    Color::rgba(c.r, c.g, c.b, c.a)
}

/// Returns `true` if `v` is finite, otherwise `0.0`.
#[must_use]
pub(crate) fn sanitize_finite(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

/// Returns `v` clamped to `>= 0.0`, or `0.0` if non-finite.
#[must_use]
pub(crate) fn sanitize_non_neg(v: f32) -> f32 {
    if v.is_finite() {
        v.max(0.0)
    } else {
        0.0
    }
}

/// Resolves a `Dimension` against an optional percentage reference extent.
#[must_use]
pub(crate) fn resolve_dimension(dim: Dimension, reference: Option<f32>) -> Option<f32> {
    match dim {
        Dimension::Auto => None,
        Dimension::Px(v) => Some(sanitize_finite(v)),
        Dimension::Percent(p) => {
            reference.map(|r| sanitize_finite(r) * (sanitize_finite(p) / 100.0))
        }
    }
}

/// Converts a resolved outer or inner dimension to content-box size according to `box_sizing`.
#[must_use]
pub(crate) fn dimension_to_content(val: f32, pad_border: f32, box_sizing: BoxSizing) -> f32 {
    let v = sanitize_non_neg(val);
    match box_sizing {
        BoxSizing::ContentBox => v,
        BoxSizing::BorderBox => (v - pad_border).max(0.0),
    }
}

/// Clamps a content-box size against `min_dim` and `max_dim` respecting `box_sizing`.
///
/// Per CSS Sizing, `min` takes precedence over `max` if `min > max`.
#[must_use]
pub(crate) fn clamp_content_size(
    val: f32,
    min_dim: Dimension,
    max_dim: Dimension,
    reference: Option<f32>,
    pad_border: f32,
    box_sizing: BoxSizing,
) -> f32 {
    let mut out = val.max(0.0);
    if let Some(max_v) = resolve_dimension(max_dim, reference) {
        let max_content = dimension_to_content(max_v, pad_border, box_sizing);
        out = out.min(max_content);
    }
    if let Some(min_v) = resolve_dimension(min_dim, reference) {
        let min_content = dimension_to_content(min_v, pad_border, box_sizing);
        out = out.max(min_content);
    }
    out
}

/// Clamps a border-box size against `min_dim` and `max_dim` respecting `box_sizing`.
#[must_use]
pub(crate) fn clamp_border_size(
    border_val: f32,
    min_dim: Dimension,
    max_dim: Dimension,
    reference: Option<f32>,
    pad_border: f32,
    box_sizing: BoxSizing,
) -> f32 {
    let content = (border_val - pad_border).max(0.0);
    let clamped = clamp_content_size(content, min_dim, max_dim, reference, pad_border, box_sizing);
    clamped + pad_border
}

#[must_use]
pub(crate) fn resolve_padding(style: &ComputedStyle) -> Edges {
    Edges {
        top: sanitize_non_neg(style.padding.top),
        right: sanitize_non_neg(style.padding.right),
        bottom: sanitize_non_neg(style.padding.bottom),
        left: sanitize_non_neg(style.padding.left),
    }
}

#[must_use]
pub(crate) fn resolve_border_widths(style: &ComputedStyle) -> Edges {
    Edges {
        top: sanitize_non_neg(style.border_width.top),
        right: sanitize_non_neg(style.border_width.right),
        bottom: sanitize_non_neg(style.border_width.bottom),
        left: sanitize_non_neg(style.border_width.left),
    }
}

#[must_use]
pub(crate) fn resolve_border_radii(style: &ComputedStyle) -> BorderRadii {
    BorderRadii {
        top_left: sanitize_non_neg(style.border_radius.top_left),
        top_right: sanitize_non_neg(style.border_radius.top_right),
        bottom_right: sanitize_non_neg(style.border_radius.bottom_right),
        bottom_left: sanitize_non_neg(style.border_radius.bottom_left),
    }
}

/// Resolves fixed/percentage margins (treating `Auto` as `0.0`).
/// Percentage margins always resolve against `containing_width`.
#[must_use]
pub(crate) fn resolve_margins_zero_auto(
    style: &ComputedStyle,
    containing_width: f32,
) -> (f32, f32, f32, f32) {
    let w_ref = Some(containing_width);
    (
        resolve_dimension(style.margin.top, w_ref).unwrap_or(0.0),
        resolve_dimension(style.margin.right, w_ref).unwrap_or(0.0),
        resolve_dimension(style.margin.bottom, w_ref).unwrap_or(0.0),
        resolve_dimension(style.margin.left, w_ref).unwrap_or(0.0),
    )
}

/// Resolves block-level horizontal margins including `margin-left: auto` and
/// `margin-right: auto` distribution when the box has a definite width or is
/// constrained below `avail_width` (e.g. via `max-width`).
#[must_use]
pub(crate) fn resolve_block_width_and_h_margins(
    style: &ComputedStyle,
    avail_width: f32,
    h_pad_border: f32,
) -> (f32, f32, f32) {
    let ml_fixed = resolve_dimension(style.margin.left, Some(avail_width)).unwrap_or(0.0);
    let mr_fixed = resolve_dimension(style.margin.right, Some(avail_width)).unwrap_or(0.0);

    let tentative_content_w = match resolve_dimension(style.width, Some(avail_width)) {
        Some(w) => dimension_to_content(w, h_pad_border, style.box_sizing),
        None => (avail_width - ml_fixed - mr_fixed - h_pad_border).max(0.0),
    };

    let content_w = clamp_content_size(
        tentative_content_w,
        style.min_width,
        style.max_width,
        Some(avail_width),
        h_pad_border,
        style.box_sizing,
    );

    distribute_block_h_margins(
        style,
        avail_width,
        content_w,
        h_pad_border,
        style.width != Dimension::Auto,
    )
}

/// Resolves block-level content width and horizontal margins, accounting for
/// replaced `<img>` intrinsic/attribute sizing when `node_id` is an `<img>`.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_block_level_width_and_h_margins(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    avail_width: f32,
    containing_h: Option<f32>,
    h_pad_border: f32,
    v_pad_border: f32,
) -> (f32, f32, f32) {
    if is_img_tag(ctx.doc, node_id) {
        let (content_w, _) = resolve_img_content_size(
            ctx,
            node_id,
            style,
            Some(avail_width),
            containing_h,
            h_pad_border,
            v_pad_border,
        );
        distribute_block_h_margins(style, avail_width, content_w, h_pad_border, true)
    } else {
        resolve_block_width_and_h_margins(style, avail_width, h_pad_border)
    }
}

#[must_use]
fn distribute_block_h_margins(
    style: &ComputedStyle,
    avail_width: f32,
    content_w: f32,
    h_pad_border: f32,
    has_intrinsic_or_definite_width: bool,
) -> (f32, f32, f32) {
    let left_auto = style.margin.left == Dimension::Auto;
    let right_auto = style.margin.right == Dimension::Auto;
    let ml_fixed = resolve_dimension(style.margin.left, Some(avail_width)).unwrap_or(0.0);
    let mr_fixed = resolve_dimension(style.margin.right, Some(avail_width)).unwrap_or(0.0);

    let border_w = content_w + h_pad_border;
    let free = (avail_width - border_w).max(0.0);
    let can_distribute = has_intrinsic_or_definite_width || border_w < avail_width - 1e-4;

    let (ml, mr) = match (left_auto, right_auto) {
        (true, true) if can_distribute => {
            let half = free * 0.5;
            (half, half)
        }
        (true, true) => (0.0, 0.0),
        (true, false) if can_distribute => ((avail_width - border_w - mr_fixed).max(0.0), mr_fixed),
        (true, false) => (0.0, mr_fixed),
        (false, true) if can_distribute => (ml_fixed, (avail_width - border_w - ml_fixed).max(0.0)),
        (false, true) => (ml_fixed, 0.0),
        (false, false) => (ml_fixed, mr_fixed),
    };

    (content_w, ml, mr)
}

/// Builds a [`BoxGeometry`] from content-box origin and dimensions plus resolved edges.
#[must_use]
pub(crate) fn build_box_geometry(
    content_x: f32,
    content_y: f32,
    content_w: f32,
    content_h: f32,
    padding: Edges,
    border: Edges,
    margins: (f32, f32, f32, f32),
) -> BoxGeometry {
    let cw = content_w.max(0.0);
    let ch = content_h.max(0.0);
    let content_rect = Rect::new(content_x, content_y, cw, ch);

    let pad_x = content_x - padding.left;
    let pad_y = content_y - padding.top;
    let pad_w = cw + padding.left + padding.right;
    let pad_h = ch + padding.top + padding.bottom;
    let padding_rect = Rect::new(pad_x, pad_y, pad_w, pad_h);

    let brd_x = pad_x - border.left;
    let brd_y = pad_y - border.top;
    let brd_w = pad_w + border.left + border.right;
    let brd_h = pad_h + border.top + border.bottom;
    let border_rect = Rect::new(brd_x, brd_y, brd_w, brd_h);

    let (mt, mr, mb, ml) = margins;
    let margin_rect = Rect::new(
        brd_x - ml,
        brd_y - mt,
        (brd_w + ml + mr).max(0.0),
        (brd_h + mt + mb).max(0.0),
    );

    BoxGeometry {
        content_rect,
        padding_rect,
        border_rect,
        margin_rect,
    }
}

/// Collapses two adjacent vertical margins in a BFC.
#[must_use]
pub(crate) fn collapse_margins(m1: f32, m2: f32) -> f32 {
    if m1 >= 0.0 && m2 >= 0.0 {
        m1.max(m2)
    } else if m1 < 0.0 && m2 < 0.0 {
        m1.min(m2)
    } else {
        m1 + m2
    }
}

/// Resolves effective `(row_gap, column_gap)` from a [`ComputedStyle`], handling
/// both cascaded styles and manually constructed `ComputedStyle { gap, .. }`.
#[must_use]
pub(crate) fn effective_gaps(style: &ComputedStyle) -> (f32, f32) {
    let rg = sanitize_non_neg(style.row_gap);
    let cg = sanitize_non_neg(style.column_gap);
    let g = sanitize_non_neg(style.gap);

    let row_gap = if rg > 0.0 {
        rg
    } else if cg == 0.0 {
        g
    } else {
        0.0
    };
    let col_gap = if cg > 0.0 {
        cg
    } else if rg == 0.0 {
        g
    } else {
        0.0
    };
    (row_gap, col_gap)
}

/// Returns `true` if `node_id` must be completely skipped during layout
/// (`Display::None`, comments, and non-rendered metadata/script elements).
#[must_use]
pub(crate) fn is_ignored_node(ctx: &LayoutReadCtx<'_>, node_id: NodeId) -> bool {
    let Some(node) = ctx.doc.node(node_id) else {
        return true;
    };
    match &node.kind {
        NodeKind::Comment(_) => true,
        NodeKind::Document => false,
        NodeKind::Text(_) => false,
        NodeKind::Element(_) => {
            if ctx.style_of(node_id).display == lumen_css::Display::None {
                return true;
            }
            if let Some(tag) = ctx.doc.tag_name(node_id) {
                is_non_visual_tag(tag)
            } else {
                false
            }
        }
    }
}

#[must_use]
pub(crate) fn is_non_visual_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("head")
        || tag.eq_ignore_ascii_case("style")
        || tag.eq_ignore_ascii_case("script")
        || tag.eq_ignore_ascii_case("title")
        || tag.eq_ignore_ascii_case("meta")
        || tag.eq_ignore_ascii_case("link")
}

#[must_use]
pub(crate) fn is_br_tag(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("br"))
}

#[must_use]
pub(crate) fn is_html_tag(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("html"))
}

#[must_use]
pub(crate) fn is_body_tag(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("body"))
}

#[must_use]
pub(crate) fn is_img_tag(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("img"))
}

/// Parses a positive integer HTML dimension attribute (e.g. `"120"` or `"120px"`).
#[must_use]
pub(crate) fn parse_html_img_dimension(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    let digits = if trimmed.len() >= 2 && trimmed[trimmed.len() - 2..].eq_ignore_ascii_case("px") {
        &trimmed[..trimmed.len() - 2]
    } else {
        trimmed
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let val = digits.parse::<u32>().ok()?;
    if val == 0 {
        return None;
    }
    Some(val as f32)
}

/// Returns `(src, html_width, html_height)` for an element node.
#[must_use]
pub(crate) fn img_src_and_attrs(
    doc: &Document,
    node_id: NodeId,
) -> (Option<&str>, Option<f32>, Option<f32>) {
    let Some(NodeKind::Element(ref data)) = doc.node(node_id).map(|n| &n.kind) else {
        return (None, None, None);
    };
    let interner = doc.interner();
    let src = data.attr_value(interner, "src");
    let html_w = data
        .attr_value(interner, "width")
        .and_then(parse_html_img_dimension);
    let html_h = data
        .attr_value(interner, "height")
        .and_then(parse_html_img_dimension);
    (src, html_w, html_h)
}

#[must_use]
pub(crate) fn img_has_definite_width(
    doc: &Document,
    node_id: NodeId,
    style: &ComputedStyle,
    containing_w: Option<f32>,
) -> bool {
    resolve_dimension(style.width, containing_w).is_some()
        || img_src_and_attrs(doc, node_id).1.is_some()
}

#[must_use]
pub(crate) fn img_has_definite_height(
    doc: &Document,
    node_id: NodeId,
    style: &ComputedStyle,
    containing_h: Option<f32>,
) -> bool {
    resolve_dimension(style.height, containing_h).is_some()
        || img_src_and_attrs(doc, node_id).2.is_some()
}

#[must_use]
fn aspect_height_for_width(content_w: f32, image: Option<&LayoutImage>) -> f32 {
    match image {
        Some(img) if img.width > 0 && img.height > 0 => {
            if (content_w - img.width as f32).abs() < 1e-5 {
                img.height as f32
            } else {
                content_w * (img.height as f32 / img.width as f32)
            }
        }
        Some(img) => img.height as f32,
        None => 0.0,
    }
}

#[must_use]
fn aspect_width_for_height(content_h: f32, image: Option<&LayoutImage>) -> f32 {
    match image {
        Some(img) if img.width > 0 && img.height > 0 => {
            if (content_h - img.height as f32).abs() < 1e-5 {
                img.width as f32
            } else {
                content_h * (img.width as f32 / img.height as f32)
            }
        }
        Some(img) => img.width as f32,
        None => 0.0,
    }
}

/// Resolves `(content_width, content_height)` for an `<img>` element following
/// CSS > HTML attribute > intrinsic `LayoutImage` > aspect-ratio > `0.0` fallback.
#[must_use]
pub(crate) fn resolve_img_content_size(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    containing_w: Option<f32>,
    containing_h: Option<f32>,
    h_pad_border: f32,
    v_pad_border: f32,
) -> (f32, f32) {
    let (src_opt, html_w, html_h) = img_src_and_attrs(ctx.doc, node_id);
    let image = src_opt.and_then(|s| ctx.images.get(s));

    let css_w = resolve_dimension(style.width, containing_w)
        .map(|v| dimension_to_content(v, h_pad_border, style.box_sizing));
    let css_h = resolve_dimension(style.height, containing_h)
        .map(|v| dimension_to_content(v, v_pad_border, style.box_sizing));

    let spec_w = css_w.or(html_w);
    let spec_h = css_h.or(html_h);

    match (spec_w, spec_h) {
        (Some(w), Some(h)) => (
            clamp_content_size(
                w,
                style.min_width,
                style.max_width,
                containing_w,
                h_pad_border,
                style.box_sizing,
            ),
            clamp_content_size(
                h,
                style.min_height,
                style.max_height,
                containing_h,
                v_pad_border,
                style.box_sizing,
            ),
        ),
        (Some(w), None) => {
            let cw = clamp_content_size(
                w,
                style.min_width,
                style.max_width,
                containing_w,
                h_pad_border,
                style.box_sizing,
            );
            let raw_h = aspect_height_for_width(cw, image);
            let ch = clamp_content_size(
                raw_h,
                style.min_height,
                style.max_height,
                containing_h,
                v_pad_border,
                style.box_sizing,
            );
            (cw, ch)
        }
        (None, Some(h)) => {
            let ch = clamp_content_size(
                h,
                style.min_height,
                style.max_height,
                containing_h,
                v_pad_border,
                style.box_sizing,
            );
            let raw_w = aspect_width_for_height(ch, image);
            let cw = clamp_content_size(
                raw_w,
                style.min_width,
                style.max_width,
                containing_w,
                h_pad_border,
                style.box_sizing,
            );
            (cw, ch)
        }
        (None, None) => {
            let (intr_w, intr_h) =
                image.map_or((0.0, 0.0), |img| (img.width as f32, img.height as f32));
            let cw = clamp_content_size(
                intr_w,
                style.min_width,
                style.max_width,
                containing_w,
                h_pad_border,
                style.box_sizing,
            );
            let raw_h = if (cw - intr_w).abs() > 1e-4 {
                aspect_height_for_width(cw, image)
            } else {
                intr_h
            };
            let ch = clamp_content_size(
                raw_h,
                style.min_height,
                style.max_height,
                containing_h,
                v_pad_border,
                style.box_sizing,
            );
            (cw, ch)
        }
    }
}

/// Resolves an `<img>` element's content height given a fixed `content_w`.
#[must_use]
pub(crate) fn resolve_img_height_at_content_width(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    content_w: f32,
    containing_h: Option<f32>,
    v_pad_border: f32,
) -> f32 {
    let (src_opt, _, html_h) = img_src_and_attrs(ctx.doc, node_id);
    let image = src_opt.and_then(|s| ctx.images.get(s));
    let css_h = resolve_dimension(style.height, containing_h)
        .map(|v| dimension_to_content(v, v_pad_border, style.box_sizing));
    let raw_h = css_h
        .or(html_h)
        .unwrap_or_else(|| aspect_height_for_width(content_w, image));
    clamp_content_size(
        raw_h,
        style.min_height,
        style.max_height,
        containing_h,
        v_pad_border,
        style.box_sizing,
    )
}

/// Determines the canvas background color from `<html>`, falling back to `<body>`,
/// and finally `Color::WHITE`.
#[must_use]
pub(crate) fn determine_canvas_background(ctx: &LayoutReadCtx<'_>) -> Color {
    if let Some(html_id) = find_first_element_by_tag(ctx.doc, "html") {
        let style = ctx.style_of(html_id);
        if style.display != lumen_css::Display::None && style.background_color.a > 0 {
            return to_display_color(style.background_color);
        }
    }
    if let Some(body_id) = find_first_element_by_tag(ctx.doc, "body") {
        let style = ctx.style_of(body_id);
        if style.display != lumen_css::Display::None && style.background_color.a > 0 {
            return to_display_color(style.background_color);
        }
    }
    Color::WHITE
}

fn find_first_element_by_tag(doc: &Document, tag: &str) -> Option<NodeId> {
    doc.elements_by_tag_name(tag).into_iter().next()
}

/// Normalizes ASCII whitespace runs inside `text` into single `' '` spaces and
/// returns `None` if `text.trim().is_empty()` when only checking empty status.
#[must_use]
pub(crate) fn is_whitespace_only(text: &str) -> bool {
    text.trim().is_empty()
}
