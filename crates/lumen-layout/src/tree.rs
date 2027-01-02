#![forbid(unsafe_code)]

//! Internal layout tree representation, resource budget tracking, DOM filtering,
//! form control helpers, positioning queues, and CSS box-model resolution.

use std::collections::HashMap;

use lumen_css::{
    BoxSizing, ColorRgba, ComputedStyle, Dimension, Edges, Overflow, Position, PseudoElement,
};
use lumen_display::{Affine, BorderRadii, BorderWidths, Color, Rect};
use lumen_dom::{Document, NodeId, NodeKind};
use lumen_error::{ErrorTier, Subsystem};
use lumen_font::{Font, FontRegistry, FontRequest};
use lumen_limits::{check_limit, BudgetCounter, LimitKind, ResourceLimits};

use crate::measured::Measured;
use crate::transforms::BoxTransforms;
use crate::{BoxGeometry, LayoutBox, LayoutImage, LayoutInteractionState};

/// Shared read-only context passed across layout passes.
#[derive(Clone, Copy)]
pub(crate) struct LayoutReadCtx<'a> {
    pub marker_images: &'a HashMap<NodeId, &'a LayoutImage>,
    pub ordinals: &'a HashMap<NodeId, i32>,
    pub doc: &'a Document,
    pub styles: &'a [ComputedStyle],
    pub fonts: &'a FontRegistry,
    pub images: &'a HashMap<String, LayoutImage>,
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub state: &'a LayoutInteractionState,
    pub document_order: &'a crate::document_order::DocumentOrder,
}

/// The [`Font`] for the family, weight and slope of `style`.
pub(crate) fn font_for_style(fonts: &FontRegistry, style: &ComputedStyle) -> Font {
    fonts.resolve(&FontRequest {
        family: style.font_family.as_deref(),
        weight: style.font_weight,
        italic: style.font_italic,
    })
}

impl<'a> LayoutReadCtx<'a> {
    /// The nearest ancestor of `node_id` that makes a box: the inverse of `children`.
    pub fn box_parent(&self, node_id: NodeId) -> Option<NodeId> {
        let mut parent = self.doc.flat_parent(node_id);
        while let Some(id) = parent.filter(|&id| self.makes_no_box(id)) {
            parent = self.doc.flat_parent(id);
        }
        parent
    }

    /// The image an `<img>` shows in this viewport.
    pub fn image_source(&self, node_id: NodeId) -> Option<lumen_css::ImageSource> {
        let (width, height) = (self.viewport_width, self.viewport_height);
        let media = lumen_css::MediaContext::new(width as u32, height as u32);
        lumen_css::image_source(self.doc, node_id, &media)
    }

    /// The nodes laid out as children of `node_id`: its shadow tree when it hosts one, with each
    /// element that makes no box (`display: contents`, as slots by default) replaced by what it
    /// holds.
    pub fn children(&self, node_id: NodeId) -> Vec<NodeId> {
        let children = self.shown_children(node_id);
        if !children.iter().any(|child| self.makes_no_box(*child)) {
            return children;
        }
        let mut out = Vec::new();
        let mut open: Vec<NodeId> = children.into_iter().rev().collect();
        // Each node is in the flat tree once.
        for _ in 0..self.doc.node_count() {
            let Some(child) = open.pop() else {
                break;
            };
            if self.makes_no_box(child) {
                open.extend(self.shown_children(child).into_iter().rev());
            } else {
                out.push(child);
            }
        }
        out
    }

    /// The flat tree children of `node_id`, without what a closed `<details>` hides: everything
    /// but its first `<summary>`, text included. The HTML standard hides it in a slot of its
    /// own, so no `display` the page sets on the content shows it.
    fn shown_children(&self, node_id: NodeId) -> Vec<NodeId> {
        let children = self.doc.flat_children(node_id);
        let is = |node: NodeId, name: &str| {
            self.doc
                .tag_name(node)
                .is_some_and(|tag| tag.eq_ignore_ascii_case(name))
        };
        if !is(node_id, "details") || self.doc.get_attribute(node_id, "open").is_some() {
            return children;
        }
        children
            .into_iter()
            .find(|child| is(*child, "summary"))
            .into_iter()
            .collect()
    }

    fn makes_no_box(&self, node_id: NodeId) -> bool {
        self.doc.tag_name(node_id).is_some()
            && self.style_of(node_id).display == lumen_css::Display::Contents
    }

    /// Resolves the active [`Font`] for `style.font_family` (falling back to the default font).
    pub fn font_for_style(&self, style: &ComputedStyle) -> Font {
        font_for_style(self.fonts, style)
    }

    /// Returns the computed pseudo-element style (`::before` / `::after`) for `node_id`, if any.
    pub fn pseudo_style(
        &self,
        node_id: NodeId,
        pseudo: PseudoElement,
    ) -> Option<&'a ComputedStyle> {
        self.state.pseudo_styles.get(&(node_id, pseudo))
    }
    /// Returns the resolved [`ComputedStyle`] for `node_id`, falling back to
    /// [`ComputedStyle::default`] if `styles` is shorter than the DOM arena.
    pub fn style_of(&self, node_id: NodeId) -> &ComputedStyle {
        static DEFAULT_STYLE: std::sync::LazyLock<ComputedStyle> =
            std::sync::LazyLock::new(ComputedStyle::default);
        self.styles
            .get(node_id.0 as usize)
            .unwrap_or(&DEFAULT_STYLE)
    }
}

/// Tracks `max_layout_boxes`, `max_layout_steps`, `max_grid_tracks`, and
/// `max_form_text_bytes` budgets, recording at most one `ErrorTier::Medium` log
/// per breached limit.
#[derive(Debug)]
pub(crate) struct BudgetTracker {
    boxes: BudgetCounter,
    steps: BudgetCounter,
    max_grid_tracks: usize,
    max_form_text_bytes: usize,
    boxes_exhausted: bool,
    steps_exhausted: bool,
    grid_tracks_logged: bool,
    form_text_logged: bool,
    pub measured: Measured,
}

impl BudgetTracker {
    pub fn new(limits: &ResourceLimits) -> Self {
        Self {
            boxes: BudgetCounter::new(LimitKind::LayoutBoxes, limits.max_layout_boxes),
            steps: BudgetCounter::new(LimitKind::LayoutSteps, limits.max_layout_steps),
            max_grid_tracks: limits.max_grid_tracks,
            max_form_text_bytes: limits.max_form_text_bytes,
            boxes_exhausted: false,
            steps_exhausted: false,
            grid_tracks_logged: false,
            form_text_logged: false,
            measured: Measured::default(),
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

    pub fn max_grid_tracks(&self) -> usize {
        self.max_grid_tracks
    }

    /// Validates `requested` track count against `max_grid_tracks` via [`BudgetCounter`],
    /// recording `ErrorTier::Medium` `LimitKind::GridTracks` once and clamping to the limit.
    pub fn check_grid_tracks(&mut self, requested: usize) -> usize {
        let mut counter = BudgetCounter::new(LimitKind::GridTracks, self.max_grid_tracks);
        if let Err(violation) = counter.consume(requested) {
            if !self.grid_tracks_logged {
                self.grid_tracks_logged = true;
                let _ = lumen_error::record(
                    ErrorTier::Medium,
                    Subsystem::Layout,
                    violation.kind.as_str(),
                    violation.to_string(),
                );
            }
            self.max_grid_tracks
        } else {
            requested
        }
    }

    /// Clamps `text` to `max_form_text_bytes` on a UTF-8 boundary, recording
    /// `ErrorTier::Medium` `LimitKind::FormTextBytes` once on overflow.
    pub fn clamp_form_text<'a>(&mut self, text: &'a str) -> &'a str {
        if let Err(violation) = check_limit(
            LimitKind::FormTextBytes,
            text.len(),
            self.max_form_text_bytes,
        ) {
            if !self.form_text_logged {
                self.form_text_logged = true;
                let _ = lumen_error::record(
                    ErrorTier::Medium,
                    Subsystem::Layout,
                    violation.kind.as_str(),
                    violation.to_string(),
                );
            }
            truncate_utf8_bytes(text, self.max_form_text_bytes)
        } else {
            text
        }
    }
}

/// Interactive form control kind painted by `paint.rs`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FormControlKind {
    TextInput,
    TextArea,
    Button,
    Checkbox { checked: bool },
    Radio { checked: bool },
    Select,
}

/// Resolved paint payload for a form control box (`<input>`, `<textarea>`, `<button>`, `<select>`).
#[derive(Debug, Clone)]
pub(crate) struct FormControlPaint {
    pub spacing: crate::inline::Spacing,
    pub selection: Option<(usize, usize)>,
    pub kind: FormControlKind,
    pub display_text: String,
    pub is_placeholder: bool,
    /// The color of the text when it is the placeholder.
    pub placeholder_color: Color,
    pub font_size: f32,
    pub line_height: f32,
    pub text_color: Color,
}

/// Paint metadata retained alongside each [`LayoutBox`] for display-list emission.
#[derive(Debug, Clone)]
pub(crate) struct PaintStyle {
    pub is_html: bool,
    pub is_body: bool,
    pub background_color: Color,
    pub background_gradient: Option<lumen_css::LinearGradient>,
    pub mask_image: Option<std::sync::Arc<str>>,
    pub background_url: Option<std::sync::Arc<str>>,
    pub background_tile: lumen_css::TilePlacement,
    pub mask_tile: lumen_css::TilePlacement,
    pub background_radial_gradient: Option<lumen_css::RadialGradient>,
    pub background_under_gradients: Option<std::sync::Arc<[lumen_css::GradientLayer]>>,
    pub object_fit: lumen_css::ObjectFit,
    /// Border colors in CSS side order: top, right, bottom, left.
    pub border_colors: [Color; 4],
    pub border_widths: BorderWidths,
    pub border_radii: BorderRadii,
    /// Radii given as percentages of the border box, resolved once its size is known.
    pub border_radii_percent: BorderRadii,
    pub opacity: f32,
    pub filter_blur: f32,
    pub visibility: lumen_css::Visibility,
    pub overflow_clips: bool,
    pub clip: Option<std::sync::Arc<lumen_css::AutoEdges>>,
    pub inset: Option<std::sync::Arc<lumen_css::AutoEdges>>,
    pub scroll_offset: (f32, f32),
    pub has_nonzero_margin: bool,
    pub image_src: Option<String>,
    pub canvas_node: Option<NodeId>,
    pub svg_node: Option<NodeId>,
    pub transform: lumen_css::CssTransform,
    pub transform_origin: Option<std::sync::Arc<lumen_css::TransformOrigin>>,
    pub z_index: i32,
    pub is_positioned: bool,
    pub can_stack_z: bool,
    pub fixed_to_viewport: bool,
    pub is_sticky: bool,
    pub isolate: bool,
    pub focused: bool,
    pub outline: lumen_css::Outline,
    pub form_control: Option<FormControlPaint>,
    pub box_shadow: Option<lumen_css::BoxShadowSpec>,
    pub text_shadow: Option<lumen_css::TextShadowSpec>,
    pub font_family: Option<String>,
    pub font_weight: u16,
    pub font_italic: bool,
}

impl Default for PaintStyle {
    fn default() -> Self {
        Self {
            is_html: false,
            is_body: false,
            background_color: Color::TRANSPARENT,
            background_gradient: None,
            mask_image: None,
            background_url: None,
            background_tile: Default::default(),
            mask_tile: Default::default(),
            background_radial_gradient: None,
            background_under_gradients: None,
            object_fit: lumen_css::ObjectFit::Fill,
            border_colors: [Color::BLACK; 4],
            border_widths: BorderWidths::ZERO,
            border_radii: BorderRadii::ZERO,
            border_radii_percent: BorderRadii::ZERO,
            opacity: 1.0,
            filter_blur: 0.0,
            visibility: lumen_css::Visibility::Visible,
            overflow_clips: false,
            clip: None,
            inset: None,
            scroll_offset: (0.0, 0.0),
            has_nonzero_margin: false,
            image_src: None,
            canvas_node: None,
            svg_node: None,
            transform: lumen_css::CssTransform::NONE,
            transform_origin: None,
            z_index: 0,
            is_positioned: false,
            can_stack_z: false,
            fixed_to_viewport: false,
            is_sticky: false,
            isolate: false,
            focused: false,
            outline: lumen_css::Outline::default(),
            form_control: None,
            box_shadow: None,
            text_shadow: None,
            font_family: None,
            font_weight: 400,
            font_italic: false,
        }
    }
}

impl PaintStyle {
    pub fn from_pseudo_style(style: &ComputedStyle, margins: (f32, f32, f32, f32)) -> Self {
        Self::build(
            false,
            false,
            style,
            margins,
            None,
            None,
            None,
            false,
            false,
            (0.0, 0.0),
            None,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub fn from_node_with_ctx(
        ctx: &LayoutReadCtx<'_>,
        node_id: NodeId,
        is_html: bool,
        is_body: bool,
        style: &ComputedStyle,
        margins: (f32, f32, f32, f32),
        is_flex_or_grid_item: bool,
        budget: &mut BudgetTracker,
    ) -> Self {
        let canvas_node = if is_canvas_tag(ctx.doc, node_id) {
            Some(node_id)
        } else {
            None
        };
        let svg_node = if is_svg_tag(ctx.doc, node_id) {
            Some(node_id)
        } else {
            None
        };
        let image_src =
            if canvas_node.is_none() && svg_node.is_none() && is_img_tag(ctx.doc, node_id) {
                ctx.image_source(node_id).map(|source| source.url)
            } else {
                None
            };
        let focused = ctx.state.focused_node == Some(node_id);
        // The `overflow` of the root element, or of `<body>` when the root's is `visible`,
        // applies to the viewport (CSS Overflow, propagation to the viewport): that box
        // neither clips nor scrolls its content itself.
        let overflow_to_viewport = is_html
            || (is_body
                && ctx
                    .doc
                    .node(node_id)
                    .and_then(|n| n.parent)
                    .is_some_and(|html| ctx.style_of(html).overflow == Overflow::Visible));
        let scroll_offset = if overflow_to_viewport {
            (0.0, 0.0)
        } else if matches!(style.overflow, Overflow::Scroll | Overflow::Auto) {
            ctx.state
                .scroll_offsets
                .get(&node_id)
                .map_or((0.0, 0.0), |s| {
                    (sanitize_finite(s.scroll_x), sanitize_finite(s.scroll_y))
                })
        } else {
            (0.0, 0.0)
        };
        let is_bare_mark = style.appearance_none
            && (is_checkbox_input(ctx.doc, node_id) || is_radio_input(ctx.doc, node_id));
        let form_control = if is_form_control_tag(ctx.doc, node_id) && !is_bare_mark {
            Some(build_form_control_paint(ctx, node_id, style, budget))
        } else {
            None
        };

        let mut paint = Self::build(
            is_html,
            is_body,
            style,
            margins,
            image_src,
            canvas_node,
            svg_node,
            is_flex_or_grid_item,
            focused,
            scroll_offset,
            form_control,
        );
        if overflow_to_viewport {
            paint.overflow_clips = false;
        }
        paint
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        is_html: bool,
        is_body: bool,
        style: &ComputedStyle,
        margins: (f32, f32, f32, f32),
        image_src: Option<String>,
        canvas_node: Option<NodeId>,
        svg_node: Option<NodeId>,
        is_flex_or_grid_item: bool,
        focused: bool,
        scroll_offset: (f32, f32),
        form_control: Option<FormControlPaint>,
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
        let is_positioned = style.position != Position::Static;
        let overflow_clips = matches!(
            style.overflow,
            Overflow::Hidden | Overflow::Scroll | Overflow::Auto
        );

        Self {
            is_html,
            is_body,
            background_color: if style.background_clip_text() {
                Color::TRANSPARENT
            } else {
                to_display_color(style.background_color)
            },
            background_gradient: style
                .background_gradient
                .clone()
                .filter(|_| !style.background_clip_text()),
            mask_image: style.mask_image.clone(),
            background_url: style
                .background_url
                .clone()
                .filter(|_| !style.background_clip_text()),
            background_tile: style.background_tile,
            mask_tile: style.mask_tile,
            background_radial_gradient: style
                .background_radial_gradient
                .clone()
                .filter(|_| !style.background_clip_text()),
            background_under_gradients: style
                .background_under_gradients()
                .cloned()
                .filter(|_| !style.background_clip_text()),
            object_fit: style.object_fit,
            border_colors: style.border_colors.map(to_display_color),
            border_widths: BorderWidths {
                top: bw.top,
                right: bw.right,
                bottom: bw.bottom,
                left: bw.left,
            },
            border_radii: radii,
            border_radii_percent: percent_radii(style),
            opacity,
            filter_blur: style.filter_blur(),
            visibility: style.visibility,
            overflow_clips,
            clip: if matches!(style.position, Position::Absolute | Position::Fixed) {
                style.clip.clone()
            } else {
                None
            },
            inset: style.clip_path_inset.clone(),
            scroll_offset,
            has_nonzero_margin,
            image_src,
            canvas_node,
            svg_node,
            transform: style.full_transform(),
            transform_origin: style.transform_origin.clone(),
            z_index: style.z_index,
            is_positioned,
            can_stack_z: is_positioned || is_flex_or_grid_item || style.is_transformed(),
            fixed_to_viewport: style.position == Position::Fixed,
            is_sticky: style.position == Position::Sticky,
            isolate: style.isolation,
            focused,
            outline: style.outline,
            form_control,
            box_shadow: style.box_shadow,
            text_shadow: style.text_shadow,
            font_family: style.font_family.clone(),
            font_weight: style.font_weight,
            font_italic: style.font_italic,
        }
    }
}

/// Deferred out-of-flow (`Position::Absolute` / `Position::Fixed`) element awaiting
/// its containing block's final `padding_rect` or the viewport rect.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DeferredPositioned {
    pub node_id: NodeId,
    /// Set when the positioned box is this pseudo-element of `node_id`.
    pub pseudo: Option<PseudoElement>,
    pub static_x: f32,
    pub static_y: f32,
}

/// Queues accumulating deferred out-of-flow elements during tree layout.
#[derive(Debug, Default)]
pub(crate) struct LayoutQueues {
    pub abs_queue: Vec<DeferredPositioned>,
    pub fixed_queue: Vec<DeferredPositioned>,
}

/// A single atomic painting instruction inside a laid-out inline line.
#[derive(Debug, Clone)]
pub(crate) enum LineCommand {
    MarkerImage {
        rect: Rect,
        node: NodeId,
    },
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
        spacing: crate::inline::Spacing,
        x: f32,
        baseline_y: f32,
        text: String,
        font_size: f32,
        color: Color,
        font: Font,
    },
    InlineBox(usize),
}

/// A laid-out horizontal line inside an inline formatting context.
#[derive(Debug, Clone, Default)]
pub(crate) struct InlineLine {
    pub commands: Vec<LineCommand>,
}

/// Ordered contents owned by a block, flex, grid, or table container box.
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
    pub inline_fragments: Vec<Rect>,
    /// The box's place in the document (see [`crate::document_order`]); 0 for anonymous boxes,
    /// which are never positioned.
    pub document_order: u32,
    /// The element whose `::before` or `::after` made the box.
    pub pseudo_owner: Option<NodeId>,
    /// The box around the box's place in the document, for boxes that may hang under another
    /// one (see [`crate::stacking`]).
    pub written_in: Option<usize>,
}

/// Internal layout tree built during the commit pass before finalizing `LayoutTree`.
#[derive(Debug, Default)]
pub(crate) struct InternalTree {
    pub boxes: Vec<LayoutBox>,
    pub internal: Vec<InternalBoxData>,
    pub css_clips: HashMap<usize, Rect>,
    pub transforms: BoxTransforms,
    pub root: Option<usize>,
    /// Sticky boxes, moved for the scroll once the whole tree is laid out.
    pub sticky: Vec<crate::sticky::StickyBox>,
    /// Width and height of the viewport.
    pub viewport: (f32, f32),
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
            inline_fragments: Vec::new(),
            document_order: 0,
            pseudo_owner: None,
            written_in: None,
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

/// Truncates `s` to at most `max_bytes` on a valid UTF-8 boundary.
#[must_use]
pub(crate) fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Returns `true` if `style.position` takes the element out of normal flow.
#[must_use]
pub(crate) fn is_out_of_flow(style: &ComputedStyle) -> bool {
    matches!(style.position, Position::Absolute | Position::Fixed)
}

/// Resolves relative/sticky `(dx, dy)` offset from `left`/`right`/`top`/`bottom`.
#[must_use]
pub(crate) fn resolve_relative_offset(
    style: &ComputedStyle,
    cb_w: f32,
    cb_h: Option<f32>,
) -> (f32, f32) {
    let dx = if let Some(l) = resolve_dimension(style.left, Some(cb_w)) {
        l
    } else if let Some(r) = resolve_dimension(style.right, Some(cb_w)) {
        -r
    } else {
        0.0
    };
    let dy = if let Some(t) = resolve_dimension(style.top, cb_h) {
        t
    } else if let Some(b) = resolve_dimension(style.bottom, cb_h) {
        -b
    } else {
        0.0
    };
    (dx, dy)
}

/// Calls `visit` with the position (`x`, `y`) of everything the box `idx` itself draws or
/// measures, always in the same order: its fragments, its lines and its box-model rectangles.
pub(crate) fn visit_box_positions(
    tree: &mut InternalTree,
    idx: usize,
    visit: &mut impl FnMut(&mut f32, &mut f32),
) {
    if let Some(internal) = tree.internal.get_mut(idx) {
        for rect in &mut internal.inline_fragments {
            visit(&mut rect.x, &mut rect.y);
        }
        for content in &mut internal.contents {
            let BoxContent::InlineLines(lines) = content else {
                continue;
            };
            for cmd in lines.iter_mut().flat_map(|line| &mut line.commands) {
                match cmd {
                    LineCommand::MarkerImage { rect, .. }
                    | LineCommand::FillRect { rect, .. }
                    | LineCommand::StrokeBorder { rect, .. } => visit(&mut rect.x, &mut rect.y),
                    LineCommand::TextRun { x, baseline_y, .. } => visit(x, baseline_y),
                    LineCommand::PushOpacity(_)
                    | LineCommand::PopOpacity
                    | LineCommand::InlineBox(_) => {}
                }
            }
        }
    }
    if let Some(lbox) = tree.boxes.get_mut(idx) {
        let geometry = &mut lbox.geometry;
        for rect in [
            &mut geometry.content_rect,
            &mut geometry.padding_rect,
            &mut geometry.border_rect,
            &mut geometry.margin_rect,
        ] {
            visit(&mut rect.x, &mut rect.y);
        }
    }
}

/// Recursively shifts `box_idx` and its non-fixed subtree by `(dx, dy)`.
pub(crate) fn shift_box_subtree_recursive(
    tree: &mut InternalTree,
    box_idx: usize,
    dx: f32,
    dy: f32,
) {
    if dx.abs() < 1e-6 && dy.abs() < 1e-6 {
        return;
    }
    let max_visits = tree.boxes.len();
    let mut stack = vec![(box_idx, true)];
    let mut visited = 0usize;

    while let Some((idx, is_root_shift)) = stack.pop() {
        if visited >= max_visits {
            break;
        }
        visited += 1;
        let Some(internal) = tree.internal.get(idx) else {
            continue;
        };
        if !is_root_shift && internal.paint.fixed_to_viewport {
            continue;
        }
        visit_box_positions(tree, idx, &mut |x, y| {
            *x += dx;
            *y += dy;
        });
        let Some(lbox) = tree.boxes.get(idx) else {
            continue;
        };
        for &child_idx in &lbox.children {
            stack.push((child_idx, false));
        }
    }
}

/// Applies the CSS `transform` of the laid-out boxes. One that only moves its box moves the
/// box and its subtree; the matrix of any other goes to [`InternalTree::transforms`], and the
/// boxes under it stay where layout placed them.
pub(crate) fn apply_css_transforms(tree: &mut InternalTree) {
    for idx in 0..tree.boxes.len() {
        let paint = &tree.internal[idx].paint;
        if paint.transform.is_none() {
            continue;
        }
        let border = tree.boxes[idx].geometry.border_rect;
        let origin = paint.transform_origin.as_deref();
        // The boxes of inline text are not transformable: they only move.
        let only_moves = !tree.internal[idx].inline_fragments.is_empty();
        let matrix = if only_moves {
            let [.., x, y] = paint.transform.matrix(border.width, border.height);
            Affine::translate(x, y)
        } else {
            let around = paint
                .transform
                .matrix_around(origin, border.width, border.height);
            Affine::new(around)
        };
        if matrix.is_translation() {
            let (dx, dy) = (matrix.e as f32, matrix.f as f32);
            shift_box_subtree_recursive(tree, idx, sanitize_finite(dx), sanitize_finite(dy));
        } else {
            tree.transforms.insert(idx, matrix);
        }
    }
}

/// Resolves a `Dimension` against an optional percentage reference extent.
#[must_use]
pub(crate) fn resolve_dimension(dim: Dimension, reference: Option<f32>) -> Option<f32> {
    match dim {
        Dimension::Auto | Dimension::MinContent | Dimension::MaxContent | Dimension::FitContent => {
            None
        }
        Dimension::Px(v) => Some(sanitize_finite(v)),
        Dimension::Percent(p) => {
            reference.map(|r| sanitize_finite(r) * (sanitize_finite(p) / 100.0))
        }
        Dimension::Calc { px, percent } => reference.map(|r| {
            sanitize_finite(
                sanitize_finite(px) + sanitize_finite(r) * sanitize_finite(percent) / 100.0,
            )
        }),
        Dimension::Bounded(bounded) => {
            reference.map(|r| sanitize_finite(bounded.resolve(sanitize_finite(r))))
        }
    }
}

/// Content height of a box with `height: auto` and an `aspect-ratio`, from its
/// content width; the ratio applies to the box named by `box-sizing`.
#[must_use]
pub(crate) fn ratio_content_height(
    style: &ComputedStyle,
    content_w: f32,
    h_pad_border: f32,
    v_pad_border: f32,
) -> Option<f32> {
    if style.height != Dimension::Auto {
        return None;
    }
    let ratio = style.aspect_ratio.preferred()?;
    let h = match style.box_sizing {
        BoxSizing::ContentBox => content_w / ratio,
        BoxSizing::BorderBox => (content_w + h_pad_border) / ratio - v_pad_border,
    };
    Some(sanitize_non_neg(h))
}

/// Content width of a box with `width: auto`, a definite height and an
/// `aspect-ratio`.
#[must_use]
pub(crate) fn ratio_content_width(
    style: &ComputedStyle,
    containing_h: Option<f32>,
    h_pad_border: f32,
    v_pad_border: f32,
) -> Option<f32> {
    if style.width != Dimension::Auto {
        return None;
    }
    let ratio = style.aspect_ratio.preferred()?;
    let h = resolve_dimension(style.height, containing_h)?;
    let content_h = dimension_to_content(h, v_pad_border, style.box_sizing);
    let w = match style.box_sizing {
        BoxSizing::ContentBox => content_h * ratio,
        BoxSizing::BorderBox => (content_h + v_pad_border) * ratio - h_pad_border,
    };
    Some(sanitize_non_neg(w))
}

/// Whether a box's height comes from its `aspect-ratio` yet may still grow to
/// fit its content (its automatic minimum height, when overflow is visible).
#[must_use]
pub(crate) fn ratio_height_grows(style: &ComputedStyle) -> bool {
    style.height == Dimension::Auto
        && style.overflow == Overflow::Visible
        && style.aspect_ratio.preferred().is_some()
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

/// The padding of a box whose containing block is `containing_w` wide: percentages on every
/// side are of that width. `None` measures an intrinsic size, where they count as zero.
#[must_use]
pub(crate) fn resolve_padding(style: &ComputedStyle, containing_w: Option<f32>) -> Edges {
    let side = |px: f32, percent: f32| {
        let from_percent = match containing_w {
            Some(width) if percent != 0.0 && width.is_finite() => percent / 100.0 * width.max(0.0),
            _ => 0.0,
        };
        sanitize_non_neg(px + from_percent)
    };
    let percent = &style.padding_percent;
    let bounded = |index: usize, px: f32, percent: f32| match style.padding_bounded[index] {
        Some(length) => sanitize_non_neg(length.resolve(containing_w.map_or(0.0, |w| w.max(0.0)))),
        None => side(px, percent),
    };
    Edges {
        top: bounded(0, style.padding.top, percent.top),
        right: bounded(1, style.padding.right, percent.right),
        bottom: bounded(2, style.padding.bottom, percent.bottom),
        left: bounded(3, style.padding.left, percent.left),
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
/// The percentage corner radii of a style, as given (0..=100+ per corner).
pub(crate) fn percent_radii(style: &ComputedStyle) -> BorderRadii {
    let p = style.border_radius_percent;
    BorderRadii {
        top_left: sanitize_non_neg(p.top_left),
        top_right: sanitize_non_neg(p.top_right),
        bottom_right: sanitize_non_neg(p.bottom_right),
        bottom_left: sanitize_non_neg(p.bottom_left),
    }
}

/// Adds percentage radii to `radii` for a box of the given border size.
///
/// Corners are circular, so a percentage resolves against the shorter side:
/// exact for squares (`50%` makes a circle) and a pill shape otherwise.
pub(crate) fn with_percent_radii(
    radii: BorderRadii,
    percent: BorderRadii,
    width: f32,
    height: f32,
) -> BorderRadii {
    let base = width.min(height).max(0.0) / 100.0;
    BorderRadii {
        top_left: radii.top_left + percent.top_left * base,
        top_right: radii.top_right + percent.top_right * base,
        bottom_right: radii.bottom_right + percent.bottom_right * base,
        bottom_left: radii.bottom_left + percent.bottom_left * base,
    }
}

/// Resolves percentage radii of every box now that border boxes are final.
pub(crate) fn resolve_percent_radii(tree: &mut InternalTree) {
    for (layout_box, data) in tree.boxes.iter().zip(tree.internal.iter_mut()) {
        let percent = data.paint.border_radii_percent;
        if percent == BorderRadii::ZERO {
            continue;
        }
        let rect = layout_box.geometry.border_rect;
        data.paint.border_radii =
            with_percent_radii(data.paint.border_radii, percent, rect.width, rect.height);
    }
}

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
    containing_h: Option<f32>,
    h_pad_border: f32,
    v_pad_border: f32,
) -> (f32, f32, f32) {
    let ml_fixed = resolve_dimension(style.margin.left, Some(avail_width)).unwrap_or(0.0);
    let mr_fixed = resolve_dimension(style.margin.right, Some(avail_width)).unwrap_or(0.0);

    let tentative_content_w = match resolve_dimension(style.width, Some(avail_width)) {
        Some(w) => dimension_to_content(w, h_pad_border, style.box_sizing),
        None => ratio_content_width(style, containing_h, h_pad_border, v_pad_border)
            .unwrap_or_else(|| (avail_width - ml_fixed - mr_fixed - h_pad_border).max(0.0)),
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
        style.width != Dimension::Auto
            || ratio_content_width(style, containing_h, h_pad_border, v_pad_border).is_some(),
    )
}

/// Resolves block-level content width and horizontal margins, accounting for
/// replaced `<img>`, form controls, and shrink-to-fit `Display::Table`.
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
    budget: &mut BudgetTracker,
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
    } else if is_form_control_tag(ctx.doc, node_id) {
        let (content_w, _) = resolve_form_control_content_size(
            ctx,
            node_id,
            style,
            Some(avail_width),
            containing_h,
            h_pad_border,
            v_pad_border,
            budget,
        );
        distribute_block_h_margins(style, avail_width, content_w, h_pad_border, true)
    } else if is_button_tag(ctx.doc, node_id) && style.width == Dimension::Auto {
        let widths = crate::block::measure_node_intrinsic_widths(ctx, node_id, budget);
        let border_w = widths.max_content.min(avail_width).max(widths.min_content);
        let content_w = (border_w - h_pad_border).max(0.0);
        distribute_block_h_margins(style, avail_width, content_w, h_pad_border, true)
    } else if matches!(
        style.width,
        Dimension::MinContent | Dimension::MaxContent | Dimension::FitContent
    ) {
        let widths = crate::block::measure_node_intrinsic_widths(ctx, node_id, budget);
        let margins = resolve_margins_zero_auto(style, avail_width);
        let avail_border = (avail_width - margins.1 - margins.3).max(h_pad_border);
        let border_w = match style.width {
            Dimension::MinContent => widths.min_content,
            Dimension::MaxContent => widths.max_content,
            Dimension::FitContent => widths.max_content.min(avail_border).max(widths.min_content),
            _ => unreachable!(),
        };
        let border_w = clamp_border_size(
            border_w,
            style.min_width,
            style.max_width,
            Some(avail_width),
            h_pad_border,
            style.box_sizing,
        );
        let content_w = (border_w - h_pad_border).max(0.0);
        distribute_block_h_margins(style, avail_width, content_w, h_pad_border, true)
    } else if style.display == lumen_css::Display::Table {
        crate::table::resolve_table_width_and_h_margins(
            ctx,
            node_id,
            style,
            avail_width,
            h_pad_border,
            budget,
        )
    } else {
        resolve_block_width_and_h_margins(
            style,
            avail_width,
            containing_h,
            h_pad_border,
            v_pad_border,
        )
    }
}

#[must_use]
pub(crate) fn distribute_block_h_margins(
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
/// (`Display::None`, comments, `<input type="hidden">`, and non-rendered metadata/script elements).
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
            if is_hidden_input(ctx.doc, node_id) {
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
pub(crate) fn is_canvas_tag(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("canvas"))
}

#[must_use]
pub(crate) fn is_svg_tag(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("svg"))
}

#[must_use]
pub(crate) fn is_img_tag(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id).is_some_and(|tag| {
        tag.eq_ignore_ascii_case("img")
            || tag.eq_ignore_ascii_case("canvas")
            || tag.eq_ignore_ascii_case("svg")
    })
}

/// Whether `node_id` is a `<button>`: a box with its own content, unlike the other controls, that
/// is as wide as that content and centers it vertically.
#[must_use]
pub(crate) fn is_button_tag(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("button"))
}

/// Whether `node_id` is a control whose content the engine draws itself.
#[must_use]
pub(crate) fn is_form_control_tag(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id).is_some_and(|tag| {
        tag.eq_ignore_ascii_case("input")
            || tag.eq_ignore_ascii_case("textarea")
            || tag.eq_ignore_ascii_case("select")
    })
}

fn input_type_attr(doc: &Document, node_id: NodeId) -> Option<&str> {
    let Some(NodeKind::Element(ref data)) = doc.node(node_id).map(|n| &n.kind) else {
        return None;
    };
    data.attr_value(doc.interner(), "type")
}

#[must_use]
pub(crate) fn is_hidden_input(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("input"))
        && input_type_attr(doc, node_id).is_some_and(|t| t.trim().eq_ignore_ascii_case("hidden"))
}

#[must_use]
pub(crate) fn is_checkbox_input(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("input"))
        && input_type_attr(doc, node_id).is_some_and(|t| t.trim().eq_ignore_ascii_case("checkbox"))
}

#[must_use]
pub(crate) fn is_radio_input(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("input"))
        && input_type_attr(doc, node_id).is_some_and(|t| t.trim().eq_ignore_ascii_case("radio"))
}

#[must_use]
pub(crate) fn is_select_tag(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("select"))
}

#[must_use]
pub(crate) fn is_button_like_control(doc: &Document, node_id: NodeId) -> bool {
    let Some(tag) = doc.tag_name(node_id) else {
        return false;
    };
    if tag.eq_ignore_ascii_case("button") {
        return true;
    }
    if tag.eq_ignore_ascii_case("input") {
        if let Some(t) = input_type_attr(doc, node_id) {
            let trimmed = t.trim();
            return trimmed.eq_ignore_ascii_case("submit")
                || trimmed.eq_ignore_ascii_case("button")
                || trimmed.eq_ignore_ascii_case("reset");
        }
    }
    false
}

#[must_use]
pub(crate) fn is_password_input(doc: &Document, node_id: NodeId) -> bool {
    doc.tag_name(node_id)
        .is_some_and(|tag| tag.eq_ignore_ascii_case("input"))
        && input_type_attr(doc, node_id).is_some_and(|t| t.trim().eq_ignore_ascii_case("password"))
}

#[must_use]
pub(crate) fn checkbox_is_checked(
    doc: &Document,
    node_id: NodeId,
    state: &LayoutInteractionState,
) -> bool {
    if let Some(&override_val) = state.checked_overrides.get(&node_id) {
        return override_val;
    }
    let Some(NodeKind::Element(ref data)) = doc.node(node_id).map(|n| &n.kind) else {
        return false;
    };
    data.attr_value(doc.interner(), "checked")
        .is_some_and(|v| !v.trim().eq_ignore_ascii_case("false"))
}

/// Collects normalized descendant text inside `root` without unbounded recursion,
/// skipping non-visual elements such as `<style>` and `<script>`.
#[must_use]
pub(crate) fn collect_descendant_text(doc: &Document, root: NodeId) -> String {
    let mut out = String::new();
    let mut stack: Vec<NodeId> = doc.children(root).iter().copied().rev().collect();
    while let Some(id) = stack.pop() {
        let Some(node) = doc.node(id) else {
            continue;
        };
        match &node.kind {
            NodeKind::Text(t) => {
                for word in t.split_whitespace() {
                    if !out.is_empty() {
                        out.push(' ');
                    }
                    out.push_str(word);
                }
            }
            NodeKind::Element(_) => {
                if doc.tag_name(id).is_some_and(is_non_visual_tag) {
                    continue;
                }
                for &child in doc.children(id).iter().rev() {
                    stack.push(child);
                }
            }
            NodeKind::Comment(_) | NodeKind::Document => {}
        }
    }
    out
}

fn resolve_form_control_text(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    budget: &mut BudgetTracker,
) -> (String, bool) {
    let tag = ctx.doc.tag_name(node_id).unwrap_or("");
    let elem_data = match ctx.doc.node(node_id).map(|n| &n.kind) {
        Some(NodeKind::Element(data)) => Some(data),
        _ => None,
    };
    let interner = ctx.doc.interner();

    if is_button_like_control(ctx.doc, node_id) {
        let raw = if let Some(val) = ctx.state.text_values.get(&node_id) {
            val.clone()
        } else {
            elem_data
                .and_then(|d| d.attr_value(interner, "value"))
                .unwrap_or("")
                .to_owned()
        };
        let clamped = budget.clamp_form_text(&raw).to_owned();
        return (clamped, false);
    }

    // <input> (non-button, non-checkbox) or <textarea>
    let override_val = ctx.state.text_values.get(&node_id).map(String::as_str);
    let dom_val = if tag.eq_ignore_ascii_case("textarea") {
        Some(ctx.doc.textarea_value(node_id))
    } else {
        elem_data
            .and_then(|d| d.attr_value(interner, "value"))
            .map(str::to_owned)
    };

    let active_text = match override_val {
        Some(s) => Some(s.to_owned()),
        None => dom_val,
    };

    if let Some(txt) = active_text {
        if !txt.is_empty() {
            let clamped = budget.clamp_form_text(&txt);
            let final_txt = if is_password_input(ctx.doc, node_id) {
                "*".repeat(clamped.chars().count())
            } else {
                clamped.to_owned()
            };
            return (final_txt, false);
        }
    }

    if let Some(ph) = elem_data.and_then(|d| d.attr_value(interner, "placeholder")) {
        if !ph.is_empty() {
            let clamped = budget.clamp_form_text(ph).to_owned();
            return (clamped, true);
        }
    }

    (String::new(), false)
}

/// Resolves the active display label for a `<select>` element from
/// `state.select_values`, falling back to the first direct `<option>` child with
/// a `selected` attribute, falling back to the first `<option>` child's text, else `""`.
#[must_use]
pub(crate) fn resolve_select_display_text(
    doc: &Document,
    node_id: NodeId,
    state: &LayoutInteractionState,
) -> String {
    let mut options: Vec<NodeId> = Vec::new();
    for child_id in doc.children(node_id) {
        if doc
            .tag_name(child_id)
            .is_some_and(|tag| tag.eq_ignore_ascii_case("option"))
        {
            options.push(child_id);
        }
    }
    let interner = doc.interner();

    if let Some(selected_val) = state.select_values.get(&node_id) {
        for &opt_id in &options {
            if let Some(NodeKind::Element(ref data)) = doc.node(opt_id).map(|n| &n.kind) {
                if data.attr_value(interner, "value") == Some(selected_val.as_str()) {
                    let label = collect_descendant_text(doc, opt_id);
                    if !label.is_empty() {
                        return label;
                    }
                }
            }
        }
        return selected_val.clone();
    }

    for &opt_id in &options {
        if let Some(NodeKind::Element(ref data)) = doc.node(opt_id).map(|n| &n.kind) {
            if data
                .attr_value(interner, "selected")
                .is_some_and(|v| !v.trim().eq_ignore_ascii_case("false"))
            {
                return collect_descendant_text(doc, opt_id);
            }
        }
    }

    if let Some(&first_opt) = options.first() {
        return collect_descendant_text(doc, first_opt);
    }

    String::new()
}

/// The color of a placeholder no `::placeholder` rule matches.
const DEFAULT_PLACEHOLDER_COLOR: Color = Color::rgba(100, 116, 139, 255);

fn form_control_font_metrics(style: &ComputedStyle) -> (f32, f32) {
    let font_size = if style.font_size.is_finite() && style.font_size > 0.0 {
        style.font_size
    } else {
        16.0
    };
    let line_height = {
        let lh = sanitize_non_neg(style.line_height);
        if lh > 0.0 {
            lh
        } else {
            font_size * 1.25
        }
    };
    (font_size, line_height)
}

/// The color of the placeholder of a field: what `::placeholder` rules give it, faded by their
/// `opacity`, or a gray.
fn placeholder_color(ctx: &LayoutReadCtx<'_>, node_id: NodeId) -> Color {
    let Some(style) = ctx.pseudo_style(node_id, PseudoElement::Placeholder) else {
        return DEFAULT_PLACEHOLDER_COLOR;
    };
    if style.display == lumen_css::Display::None
        || style.visibility != lumen_css::Visibility::Visible
    {
        return Color::TRANSPARENT;
    }
    let mut color = to_display_color(style.text_paint_color());
    color.a = (f32::from(color.a) * style.opacity.clamp(0.0, 1.0)).round() as u8;
    color
}

fn build_form_control_paint(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    budget: &mut BudgetTracker,
) -> FormControlPaint {
    let (font_size, line_height) = form_control_font_metrics(style);
    let text_color = to_display_color(style.text_paint_color());

    if is_checkbox_input(ctx.doc, node_id) {
        let checked = checkbox_is_checked(ctx.doc, node_id, ctx.state);
        return FormControlPaint {
            spacing: style.into(),
            selection: None,
            kind: FormControlKind::Checkbox { checked },
            display_text: String::new(),
            is_placeholder: false,
            placeholder_color: DEFAULT_PLACEHOLDER_COLOR,
            font_size,
            line_height,
            text_color,
        };
    }

    if is_radio_input(ctx.doc, node_id) {
        let checked = checkbox_is_checked(ctx.doc, node_id, ctx.state);
        return FormControlPaint {
            spacing: style.into(),
            selection: None,
            kind: FormControlKind::Radio { checked },
            display_text: String::new(),
            is_placeholder: false,
            placeholder_color: DEFAULT_PLACEHOLDER_COLOR,
            font_size,
            line_height,
            text_color,
        };
    }

    if is_select_tag(ctx.doc, node_id) {
        let raw = resolve_select_display_text(ctx.doc, node_id, ctx.state);
        let display_text = budget.clamp_form_text(&raw).to_owned();
        return FormControlPaint {
            spacing: style.into(),
            selection: None,
            kind: FormControlKind::Select,
            display_text,
            is_placeholder: false,
            placeholder_color: DEFAULT_PLACEHOLDER_COLOR,
            font_size,
            line_height,
            text_color,
        };
    }

    let (display_text, is_placeholder) = resolve_form_control_text(ctx, node_id, budget);
    let kind = if is_button_like_control(ctx.doc, node_id) {
        FormControlKind::Button
    } else if ctx
        .doc
        .tag_name(node_id)
        .is_some_and(|t| t.eq_ignore_ascii_case("textarea"))
    {
        FormControlKind::TextArea
    } else {
        FormControlKind::TextInput
    };

    let selection = (matches!(kind, FormControlKind::TextArea)
        && ctx.state.focused_node == Some(node_id))
    .then(|| {
        let end = if is_placeholder {
            0
        } else {
            display_text.len()
        };
        ctx.state.text_selection.unwrap_or((end, end))
    });
    FormControlPaint {
        spacing: style.into(),
        selection,
        kind,
        display_text,
        is_placeholder,
        placeholder_color: placeholder_color(ctx, node_id),
        font_size,
        line_height,
        text_color,
    }
}

/// Computes intrinsic border-box `(width, height)` for `<input>`, `<textarea>`, `<button>`, `<select>`.
#[must_use]
pub(crate) fn resolve_form_control_intrinsic_border_size(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    budget: &mut BudgetTracker,
) -> (f32, f32) {
    let padding = resolve_padding(style, None);
    let border = resolve_border_widths(style);
    let h_pb = padding.left + padding.right + border.left + border.right;
    let v_pb = padding.top + padding.bottom + border.top + border.bottom;

    if is_checkbox_input(ctx.doc, node_id) {
        return (16.0_f32.max(h_pb), 16.0_f32.max(v_pb));
    }
    if is_radio_input(ctx.doc, node_id) {
        return (14.0_f32.max(h_pb), 14.0_f32.max(v_pb));
    }
    if is_select_tag(ctx.doc, node_id) {
        let raw = resolve_select_display_text(ctx.doc, node_id, ctx.state);
        let label = budget.clamp_form_text(&raw);
        let (font_size, line_h) = form_control_font_metrics(style);
        let label_w = crate::inline::Spacing::from(style).measure(
            &ctx.font_for_style(style),
            label,
            font_size,
        );
        let default_h_pad = if padding.left + padding.right == 0.0 {
            12.0
        } else {
            0.0
        };
        let default_v_pad = if padding.top + padding.bottom == 0.0 {
            4.0
        } else {
            0.0
        };
        let indicator_w = 20.0;
        let w = (label_w + h_pb + default_h_pad + indicator_w)
            .max(110.0)
            .max(h_pb);
        let h = (line_h + v_pb + default_v_pad).max(24.0).max(v_pb);
        return (w, h);
    }
    if ctx
        .doc
        .tag_name(node_id)
        .is_some_and(|t| t.eq_ignore_ascii_case("textarea"))
    {
        return (200.0_f32.max(h_pb), 68.0_f32.max(v_pb));
    }
    if is_button_like_control(ctx.doc, node_id) {
        let (label, _) = resolve_form_control_text(ctx, node_id, budget);
        let (font_size, line_h) = form_control_font_metrics(style);
        let label_w = crate::inline::Spacing::from(style).measure(
            &ctx.font_for_style(style),
            &label,
            font_size,
        );
        let default_h_pad = if padding.left + padding.right == 0.0 {
            16.0
        } else {
            0.0
        };
        let default_v_pad = if padding.top + padding.bottom == 0.0 {
            6.0
        } else {
            0.0
        };
        let w = (label_w + h_pb + default_h_pad).max(32.0).max(h_pb);
        let h = (line_h + v_pb + default_v_pad).max(26.0).max(v_pb);
        return (w, h);
    }

    let (_, line_h) = form_control_font_metrics(style);
    (160.0_f32.max(h_pb), 26.0_f32.max(line_h + v_pb))
}

/// Resolves `(content_w, content_h)` for a form control honoring explicit CSS width/height.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_form_control_content_size(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    containing_w: Option<f32>,
    containing_h: Option<f32>,
    h_pad_border: f32,
    v_pad_border: f32,
    budget: &mut BudgetTracker,
) -> (f32, f32) {
    let (intr_bw, intr_bh) =
        resolve_form_control_intrinsic_border_size(ctx, node_id, style, budget);

    let raw_cw = match resolve_dimension(style.width, containing_w) {
        Some(w) => dimension_to_content(w, h_pad_border, style.box_sizing),
        None => (intr_bw - h_pad_border).max(0.0),
    };
    let cw = clamp_content_size(
        raw_cw,
        style.min_width,
        style.max_width,
        containing_w,
        h_pad_border,
        style.box_sizing,
    );

    let raw_ch = match resolve_dimension(style.height, containing_h) {
        Some(h) => dimension_to_content(h, v_pad_border, style.box_sizing),
        None => (intr_bh - v_pad_border).max(0.0),
    };
    let ch = clamp_content_size(
        raw_ch,
        style.min_height,
        style.max_height,
        containing_h,
        v_pad_border,
        style.box_sizing,
    );

    (cw, ch)
}

/// Parses HTML `colspan` attribute (`>= 1`), safely capped by `max_cap`.
#[must_use]
pub(crate) fn parse_colspan_attr(doc: &Document, node_id: NodeId, max_cap: usize) -> usize {
    let cap = max_cap.max(1);
    let Some(NodeKind::Element(ref data)) = doc.node(node_id).map(|n| &n.kind) else {
        return 1;
    };
    let Some(raw) = data.attr_value(doc.interner(), "colspan") else {
        return 1;
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return 1;
    }
    trimmed.parse::<usize>().ok().unwrap_or(1).clamp(1, cap)
}

/// Parses a positive integer HTML dimension attribute (e.g. `"120"` or `"120px"`).
#[must_use]
pub(crate) fn parse_html_img_dimension(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    let digits = if trimmed.len() >= 2
        && trimmed.is_char_boundary(trimmed.len() - 2)
        && trimmed[trimmed.len() - 2..].eq_ignore_ascii_case("px")
    {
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

/// Parses an optional SVG `viewBox="min_x min_y vb_w vb_h"` attribute when `vb_w > 0 && vb_h > 0`.
#[must_use]
pub(crate) fn parse_svg_viewbox(doc: &Document, node_id: NodeId) -> Option<(f32, f32, f32, f32)> {
    let raw = doc.get_attribute(node_id, "viewBox")?;
    let mut vals = [0.0_f32; 4];
    let mut count = 0usize;
    for tok in raw
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
    {
        if count >= 4 {
            return None;
        }
        let v = tok.parse::<f32>().ok()?;
        if !v.is_finite() {
            return None;
        }
        vals[count] = v;
        count += 1;
    }
    if count != 4 || vals[2] <= 0.0 || vals[3] <= 0.0 {
        return None;
    }
    Some((vals[0], vals[1], vals[2], vals[3]))
}

/// Returns intrinsic `(width, height)` for an inline `<svg>` element from its
/// `width`/`height` attributes, `viewBox` dimensions if positive, or `(300, 150)`.
#[must_use]
pub(crate) fn svg_intrinsic_dimensions(doc: &Document, node_id: NodeId) -> (u32, u32) {
    let attr_w = doc
        .get_attribute(node_id, "width")
        .and_then(crate::svg::intrinsic_length);
    let attr_h = doc
        .get_attribute(node_id, "height")
        .and_then(crate::svg::intrinsic_length);
    let vb = parse_svg_viewbox(doc, node_id);
    let w = attr_w
        .or_else(|| {
            attr_h
                .zip(vb)
                .map(|(height, (_, _, vw, vh))| height * (vw / vh))
        })
        .or_else(|| vb.map(|(_, _, vw, _)| vw))
        .unwrap_or(300.0)
        .round()
        .max(1.0) as u32;
    let h = attr_h
        .or_else(|| {
            attr_w
                .zip(vb)
                .map(|(width, (_, _, vw, vh))| width * (vh / vw))
        })
        .or_else(|| vb.map(|(_, _, _, vh)| vh))
        .unwrap_or(150.0)
        .round()
        .max(1.0) as u32;
    (w, h)
}

/// The size an element node gives itself with its `width` and `height` attributes.
#[must_use]
fn img_attribute_size(doc: &Document, node_id: NodeId) -> (Option<f32>, Option<f32>) {
    let Some(NodeKind::Element(ref data)) = doc.node(node_id).map(|n| &n.kind) else {
        return (None, None);
    };
    let interner = doc.interner();
    let html_w = data
        .attr_value(interner, "width")
        .and_then(parse_html_img_dimension);
    let html_h = data
        .attr_value(interner, "height")
        .and_then(parse_html_img_dimension);
    (html_w, html_h)
}

#[must_use]
pub(crate) fn img_has_definite_width(
    doc: &Document,
    node_id: NodeId,
    style: &ComputedStyle,
    containing_w: Option<f32>,
) -> bool {
    resolve_dimension(style.width, containing_w).is_some()
        || img_attribute_size(doc, node_id).0.is_some()
}

#[must_use]
pub(crate) fn img_has_definite_height(
    doc: &Document,
    node_id: NodeId,
    style: &ComputedStyle,
    containing_h: Option<f32>,
) -> bool {
    resolve_dimension(style.height, containing_h).is_some()
        || img_attribute_size(doc, node_id).1.is_some()
}

/// The natural size of a replaced element, reshaped by its `aspect-ratio`: a
/// ratio that overrides the natural one keeps the natural width, and a box
/// with a ratio but no natural size takes the 300px default object width.
#[must_use]
fn intrinsic_replaced_size(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
) -> Option<(f32, f32)> {
    const DEFAULT_OBJECT_WIDTH: f32 = 300.0;
    let natural = natural_replaced_size(ctx, node_id);
    let natural_ratio = natural.and_then(|(w, h)| (w > 0.0 && h > 0.0).then(|| w / h));
    match (natural, style.aspect_ratio.for_box(natural_ratio)) {
        (Some((w, _)), Some(ratio)) if natural_ratio != Some(ratio) && w > 0.0 => {
            Some((w, w / ratio))
        }
        (None, Some(ratio)) => Some((DEFAULT_OBJECT_WIDTH, DEFAULT_OBJECT_WIDTH / ratio)),
        _ => natural,
    }
}

#[must_use]
fn natural_replaced_size(ctx: &LayoutReadCtx<'_>, node_id: NodeId) -> Option<(f32, f32)> {
    if is_canvas_tag(ctx.doc, node_id) {
        let (cw, ch) = ctx.doc.canvas_dimensions(node_id);
        Some((cw as f32, ch as f32))
    } else if is_svg_tag(ctx.doc, node_id) {
        let (sw, sh) = svg_intrinsic_dimensions(ctx.doc, node_id);
        Some((sw as f32, sh as f32))
    } else {
        let source = ctx.image_source(node_id)?;
        ctx.images
            .get(&source.url)
            .map(|image| source.natural_size(image.width, image.height))
    }
}

#[must_use]
fn aspect_height_for_width(content_w: f32, intrinsic: Option<(f32, f32)>) -> f32 {
    match intrinsic {
        Some((iw, ih)) if iw > 0.0 && ih > 0.0 => {
            if (content_w - iw).abs() < 1e-5 {
                ih
            } else {
                content_w * (ih / iw)
            }
        }
        Some((_, ih)) => ih,
        None => 0.0,
    }
}

#[must_use]
fn aspect_width_for_height(content_h: f32, intrinsic: Option<(f32, f32)>) -> f32 {
    match intrinsic {
        Some((iw, ih)) if iw > 0.0 && ih > 0.0 => {
            if (content_h - ih).abs() < 1e-5 {
                iw
            } else {
                content_h * (iw / ih)
            }
        }
        Some((iw, _)) => iw,
        None => 0.0,
    }
}

/// Resolves `(content_width, content_height)` for an `<img>` or `<canvas>` element following
/// CSS > HTML attribute > intrinsic size > aspect-ratio > `0.0` fallback.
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
    let (html_w, html_h) = img_attribute_size(ctx.doc, node_id);
    let intrinsic = intrinsic_replaced_size(ctx, node_id, style);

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
            let raw_h = aspect_height_for_width(cw, intrinsic);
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
            let raw_w = aspect_width_for_height(ch, intrinsic);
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
            let (intr_w, intr_h) = intrinsic.unwrap_or((0.0, 0.0));
            let cw = clamp_content_size(
                intr_w,
                style.min_width,
                style.max_width,
                containing_w,
                h_pad_border,
                style.box_sizing,
            );
            let raw_h = if (cw - intr_w).abs() > 1e-4 {
                aspect_height_for_width(cw, intrinsic)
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

/// Resolves an `<img>` or `<canvas>` element's content height given a fixed `content_w`.
#[must_use]
pub(crate) fn resolve_img_height_at_content_width(
    ctx: &LayoutReadCtx<'_>,
    node_id: NodeId,
    style: &ComputedStyle,
    content_w: f32,
    containing_h: Option<f32>,
    v_pad_border: f32,
) -> f32 {
    let (_, html_h) = img_attribute_size(ctx.doc, node_id);
    let intrinsic = intrinsic_replaced_size(ctx, node_id, style);
    let css_h = resolve_dimension(style.height, containing_h)
        .map(|v| dimension_to_content(v, v_pad_border, style.box_sizing));
    let raw_h = css_h
        .or(html_h)
        .unwrap_or_else(|| aspect_height_for_width(content_w, intrinsic));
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
/// and finally the `Canvas` color of the root's color scheme.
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
    find_first_element_by_tag(ctx.doc, "html").map_or(Color::WHITE, |html_id| {
        to_display_color(ctx.style_of(html_id).color_scheme.canvas())
    })
}

fn find_first_element_by_tag(doc: &Document, tag: &str) -> Option<NodeId> {
    doc.elements_by_tag_name(tag).into_iter().next()
}

/// Returns `true` if `text` contains only whitespace.
#[must_use]
pub(crate) fn is_whitespace_only(text: &str) -> bool {
    text.trim().is_empty()
}
