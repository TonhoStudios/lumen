#![forbid(unsafe_code)]

//! Display-list builder translating the laid-out [`InternalTree`] into a flat
//! sequence of [`lumen_display::DisplayItem`] commands and positioned glyphs,
//! supporting CSS `z-index` stacking contexts, `Position::Fixed`, `Overflow`
//! clipping & scrolling, form controls, and focus outlines.

mod bands;
mod blur;
mod box_shadow;
mod cache;
use box_shadow::emit_box_shadow;
pub use cache::PaintCache;
use cache::{KeyBuilder, RasterKind};
mod outline;
pub(crate) use outline::outline_stroke;
mod text_area;
mod through;
mod tiles;
use through::Through;

use std::collections::{HashMap, HashSet};

use lumen_css::ComputedStyle;
use lumen_display::{
    BorderRadii, BorderWidths, Color, DisplayItem, DisplayList, PositionedGlyph, Rect, SharedPixels,
};
use lumen_dom::{Document, NodeId};
use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_font::{Font, FontRegistry, FontRequest, RasterizedGlyph};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::stacking::Adoptions;
use crate::tree::{
    sanitize_finite, svg_intrinsic_dimensions, BoxContent, FormControlKind, FormControlPaint,
    InternalTree, LineCommand, PaintStyle,
};
use crate::{BoxGeometry, LayoutImage, PageInputs, ViewportScroll};

struct FrameGlyphCache {
    /// Plain glyphs by font, character and size, with whether the glyph has a color form.
    entries: HashMap<(usize, char, u32), (u16, RasterizedGlyph, bool)>,
    /// Color glyphs by font, character, size and text color, with their pixels shared by
    /// every place the frame draws them.
    colors: HashMap<(usize, char, u32, [u8; 4]), Option<FrameColorGlyph>>,
    missing: u8,
}

/// A color glyph (emoji) drawn as an image.
struct FrameColorGlyph {
    width: u32,
    height: u32,
    bearing_x: i32,
    bearing_y: i32,
    pixels: SharedPixels,
}

impl FrameGlyphCache {
    fn note_missing(&mut self, ch: char) {
        // Only report broad categories, never the character, text or font name.
        self.missing |= match ch as u32 {
            0xe000..=0xf8ff | 0xf0000..=0xffffd | 0x100000..=0x10fffd => 1,
            0x2190..=0x2bff | 0x1f000..=0x1faff => 2,
            _ if ch.is_control() || ch.is_whitespace() => 0,
            _ => 4,
        };
    }

    fn report_missing(&self) {
        if self.missing != 0 {
            let _ = lumen_error::record(
                ErrorTier::Low,
                Subsystem::Font,
                "FONT_GLYPH_MISSING",
                format!(
                    "Missing glyphs after font fallback (private-use={}, symbols={}, other={})",
                    self.missing & 1 != 0,
                    self.missing & 2 != 0,
                    self.missing & 4 != 0
                ),
            );
        }
    }
}

struct PaintCtx<'a> {
    doc: &'a Document,
    styles: &'a [ComputedStyle],
    tree: &'a InternalTree,
    fonts: &'a FontRegistry,
    images: &'a HashMap<String, LayoutImage>,
    canvas_bg: Color,
    /// The part of the viewport to draw, in the coordinates items are given in: those of the
    /// viewport, or of the innermost transformed box being painted.
    view: Rect,
    through: Through,
    limits: &'a ResourceLimits,
    pub svg_elements_seen: usize,
    pub svg_elements_logged: bool,
    pub svg_segments_logged: bool,
    pub shadow_blur_logged: bool,
    transform_depth_logged: bool,
    tile_bytes: usize,
    tile_limit_logged: bool,
    cache: &'a mut PaintCache,
    /// Sticky boxes stuck to the viewport, sorted.
    stuck: &'a [usize],
    adoptions: Adoptions,
    /// Whether the box being painted is inside one drawn where it is in the viewport.
    in_fixed_range: bool,
}

/// Computes back-to-front box paint order across the entire [`InternalTree`]
/// respecting stacking contexts and `(z_index, tree_order)`.
pub(crate) fn compute_paint_order(tree: &InternalTree) -> Vec<usize> {
    let mut order = Vec::with_capacity(tree.boxes.len());
    let Some(root_idx) = tree.root else {
        return order;
    };
    let empty_skip = HashSet::new();
    let adoptions = Adoptions::new(tree);
    record_box_order(tree, &adoptions, root_idx, true, &empty_skip, &mut order);
    order
}

/// Computes per-box `fixed_to_viewport` flags inherited down subtrees.
pub(crate) fn compute_fixed_flags(tree: &InternalTree) -> Vec<bool> {
    let mut flags = vec![false; tree.boxes.len()];
    let Some(root_idx) = tree.root else {
        return flags;
    };
    let mut stack = vec![(root_idx, false)];
    let mut visited = 0usize;
    while let Some((idx, parent_fixed)) = stack.pop() {
        if visited >= tree.boxes.len() {
            break;
        }
        visited += 1;
        let is_fixed = parent_fixed
            || tree
                .internal
                .get(idx)
                .is_some_and(|d| d.paint.fixed_to_viewport);
        if let Some(slot) = flags.get_mut(idx) {
            *slot = is_fixed;
        }
        if let Some(lbox) = tree.boxes.get(idx) {
            for &child in lbox.children.iter().rev() {
                stack.push((child, is_fixed));
            }
        }
    }
    flags
}

/// Computes accumulated overflow-container scroll offsets inherited by each box.
pub(crate) fn compute_scroll_offsets(tree: &InternalTree) -> Vec<(f32, f32)> {
    let mut offsets = vec![(0.0_f32, 0.0_f32); tree.boxes.len()];
    let Some(root_idx) = tree.root else {
        return offsets;
    };
    let mut stack = vec![(root_idx, (0.0_f32, 0.0_f32))];
    let mut visited = 0usize;
    while let Some((idx, inherited_scroll)) = stack.pop() {
        if visited >= tree.boxes.len() {
            break;
        }
        visited += 1;
        let (is_fixed, own_scroll) = tree.internal.get(idx).map_or((false, (0.0, 0.0)), |d| {
            (d.paint.fixed_to_viewport, d.paint.scroll_offset)
        });
        let eff_scroll = if is_fixed {
            (0.0, 0.0)
        } else {
            inherited_scroll
        };
        if let Some(slot) = offsets.get_mut(idx) {
            *slot = eff_scroll;
        }
        let child_scroll = (eff_scroll.0 + own_scroll.0, eff_scroll.1 + own_scroll.1);
        if let Some(lbox) = tree.boxes.get(idx) {
            for &child in lbox.children.iter().rev() {
                stack.push((child, child_scroll));
            }
        }
    }
    offsets
}

/// Computes `(parent_box_index, box_clips_children)` metadata for hit-testing.
pub(crate) fn compute_clip_metadata(tree: &InternalTree) -> (Vec<Option<usize>>, Vec<bool>) {
    let n = tree.boxes.len();
    let mut parents = vec![None; n];
    let clips = tree
        .internal
        .iter()
        .map(|d| d.paint.overflow_clips)
        .collect();
    for (p_idx, lbox) in tree.boxes.iter().enumerate() {
        for &c_idx in &lbox.children {
            if let Some(slot) = parents.get_mut(c_idx) {
                *slot = Some(p_idx);
            }
        }
    }
    (parents, clips)
}

/// The `z-index` of a box, 0 where it does not apply.
pub(crate) fn effective_z_index(paint: &PaintStyle) -> i32 {
    if paint.can_stack_z {
        paint.z_index
    } else {
        0
    }
}

pub(crate) fn creates_stacking_context(paint: &PaintStyle) -> bool {
    effective_z_index(paint) != 0
        || paint.fixed_to_viewport
        || paint.is_sticky
        || paint.isolate
        || paint.clip.is_some()
        || paint.inset.is_some()
        || paint.overflow_clips
        || paint.opacity < 1.0 - 1e-6
        || paint.filter_blur > 0.0
        || !paint.transform.is_none()
}

struct StackingChildren {
    neg: Vec<usize>,
    zero_layer: Vec<usize>,
    pos: Vec<usize>,
    hoisted: HashSet<usize>,
}

fn collect_stacking_children(
    tree: &InternalTree,
    adoptions: &Adoptions,
    sc_root: usize,
) -> StackingChildren {
    let mut neg: Vec<(i32, usize)> = Vec::new();
    let mut zero_layer: Vec<usize> = Vec::new();
    let mut pos: Vec<(i32, usize)> = Vec::new();
    let mut hoisted: HashSet<usize> = HashSet::new();

    let mut stack: Vec<usize> = Vec::new();
    if let Some(lbox) = tree.boxes.get(sc_root) {
        for &c in lbox.children.iter().rev() {
            stack.push(c);
        }
    }
    stack.extend(adoptions.adopted_by(sc_root));

    let max_visits = tree.boxes.len();
    let mut visits = 0usize;
    while let Some(idx) = stack.pop() {
        if visits >= max_visits {
            break;
        }
        visits += 1;
        let Some(internal) = tree.internal.get(idx) else {
            continue;
        };
        if adoptions
            .painter(idx)
            .is_some_and(|painter| painter != sc_root)
        {
            hoisted.insert(idx);
            continue;
        }
        let eff_z = effective_z_index(&internal.paint);
        if eff_z < 0 {
            neg.push((eff_z, idx));
            hoisted.insert(idx);
            continue;
        }
        if eff_z > 0 {
            pos.push((eff_z, idx));
            hoisted.insert(idx);
            continue;
        }
        if creates_stacking_context(&internal.paint) {
            zero_layer.push(idx);
            hoisted.insert(idx);
            continue;
        }
        if internal.paint.is_positioned {
            zero_layer.push(idx);
            hoisted.insert(idx);
            // A positioned box with `z-index: auto` does not trap `z-index != 0`
            // descendants, so continue scanning its subtree; its own normal-flow
            // descendants stay painted with it because `idx` is in `zero_layer`.
            if let Some(lbox) = tree.boxes.get(idx) {
                for &c in lbox.children.iter().rev() {
                    stack.push(c);
                }
            }
            continue;
        }
        if let Some(lbox) = tree.boxes.get(idx) {
            for &c in lbox.children.iter().rev() {
                stack.push(c);
            }
        }
    }

    // Among equal levels, what comes later in the document is painted on top. The box tree has
    // absolutely positioned boxes after their siblings, wherever they are written.
    let place = |idx: usize| tree.internal.get(idx).map_or(0, |data| data.document_order);
    neg.sort_by_key(|&(z, idx)| (z, place(idx)));
    zero_layer.sort_by_key(|&idx| place(idx));
    pos.sort_by_key(|&(z, idx)| (z, place(idx)));

    StackingChildren {
        neg: neg.into_iter().map(|(_, idx)| idx).collect(),
        zero_layer,
        pos: pos.into_iter().map(|(_, idx)| idx).collect(),
        hoisted,
    }
}

fn record_box_order(
    tree: &InternalTree,
    adoptions: &Adoptions,
    box_idx: usize,
    is_sc_root: bool,
    hoisted_skip: &HashSet<usize>,
    order: &mut Vec<usize>,
) {
    if order.len() >= tree.boxes.len() {
        return;
    }
    let Some(lbox) = tree.boxes.get(box_idx) else {
        return;
    };
    let Some(internal) = tree.internal.get(box_idx) else {
        return;
    };

    order.push(box_idx);

    if is_sc_root {
        let sc = collect_stacking_children(tree, adoptions, box_idx);
        for neg_idx in sc.neg {
            record_box_order(tree, adoptions, neg_idx, true, &HashSet::new(), order);
        }
        for &child_idx in &lbox.children {
            if sc.hoisted.contains(&child_idx) {
                continue;
            }
            let child_is_sc = tree
                .internal
                .get(child_idx)
                .is_some_and(|d| creates_stacking_context(&d.paint));
            record_box_order(tree, adoptions, child_idx, child_is_sc, &sc.hoisted, order);
        }
        for zero_idx in sc.zero_layer {
            let child_is_sc = tree
                .internal
                .get(zero_idx)
                .is_some_and(|d| creates_stacking_context(&d.paint));
            record_box_order(tree, adoptions, zero_idx, child_is_sc, &sc.hoisted, order);
        }
        for pos_idx in sc.pos {
            record_box_order(tree, adoptions, pos_idx, true, &HashSet::new(), order);
        }
    } else {
        let _ = internal;
        for &child_idx in &lbox.children {
            if hoisted_skip.contains(&child_idx) {
                continue;
            }
            let child_is_sc = tree
                .internal
                .get(child_idx)
                .is_some_and(|d| creates_stacking_context(&d.paint));
            record_box_order(tree, adoptions, child_idx, child_is_sc, hoisted_skip, order);
        }
    }
}

/// Builds a [`DisplayList`] from `tree` respecting CSS stacking/paint order,
/// viewport scroll, `Position::Fixed`, overflow clipping/scroll, decoded `images`,
/// form controls, and `limits`.
pub(crate) fn emit_display_list(
    inputs: &PageInputs<'_>,
    tree: &InternalTree,
    (viewport_width, viewport_height): (u32, u32),
    scroll: ViewportScroll,
    canvas_bg: Color,
    stuck: &[usize],
    cache: &mut PaintCache,
) -> Result<DisplayList, LumenError> {
    let PageInputs {
        doc,
        styles,
        fonts,
        images,
        limits,
    } = *inputs;
    let mut list = DisplayList::new(viewport_width, viewport_height, canvas_bg);
    let Some(root_idx) = tree.root else {
        return Ok(list);
    };

    let mut glyph_cache = FrameGlyphCache {
        entries: HashMap::with_capacity(128),
        colors: HashMap::new(),
        missing: 0,
    };
    let mut ctx = PaintCtx {
        doc,
        styles,
        tree,
        fonts,
        images,
        canvas_bg,
        view: Rect::new(0.0, 0.0, viewport_width as f32, viewport_height as f32),
        through: Through::NOTHING,
        limits,
        svg_elements_seen: 0,
        svg_elements_logged: false,
        svg_segments_logged: false,
        shadow_blur_logged: false,
        transform_depth_logged: false,
        tile_bytes: 0,
        tile_limit_logged: false,
        cache,
        stuck,
        adoptions: Adoptions::new(tree),
        in_fixed_range: false,
    };
    let scroll_x = sanitize_finite(scroll.scroll_x);
    let scroll_y = sanitize_finite(scroll.scroll_y);
    // `as` saturates, so a huge offset stays in range.
    list.page_origin = (scroll_x.round() as i32, scroll_y.round() as i32);
    let empty_skip = HashSet::new();
    paint_box(
        &mut ctx,
        root_idx,
        scroll_x,
        scroll_y,
        true,
        &empty_skip,
        &empty_skip,
        &mut glyph_cache,
        &mut list,
    )?;
    glyph_cache.report_missing();
    // Images this frame did not draw give their pixels back.
    for image in images.values() {
        image.end_frame();
    }
    cache.end_frame();
    Ok(list)
}

#[inline]
fn translate_rect(rect: Rect, scroll_x: f32, scroll_y: f32) -> Rect {
    Rect::new(
        rect.x - scroll_x,
        rect.y - scroll_y,
        rect.width,
        rect.height,
    )
}

/// Starts decoding ahead the images that the box `box_idx` and its descendants draw near the
/// viewport, for a box that is not painted this frame because it lies outside the viewport.
fn prefetch_images(ctx: &PaintCtx<'_>, box_idx: usize, scroll: (f32, f32)) {
    let tree = ctx.tree;
    let mut stack = vec![(box_idx, scroll)];
    // Bounded by the tree: each box is visited once.
    while let Some((idx, (sx, sy))) = stack.pop() {
        let (Some(lbox), Some(internal)) = (tree.boxes.get(idx), tree.internal.get(idx)) else {
            continue;
        };
        let paint = &internal.paint;
        let (sx, sy) = if paint.fixed_to_viewport {
            (0.0, 0.0)
        } else {
            (sx, sy)
        };
        let geom = &lbox.geometry;
        let near = |rect: Rect| ctx.near(translate_rect(rect, sx, sy));
        if let Some(image) = paint.image_src.as_deref().and_then(|s| ctx.images.get(s)) {
            if image.width > 0 && image.height > 0 {
                let (draw, _) = compute_object_fit_rect(
                    geom.content_rect,
                    image.width,
                    image.height,
                    paint.object_fit,
                );
                if near(draw) {
                    image.prefetch(
                        (draw.width.max(0.0) * ctx.through.scale).ceil() as u32,
                        (draw.height.max(0.0) * ctx.through.scale).ceil() as u32,
                    );
                }
            }
        }
        if let Some(image) = paint
            .background_url
            .as_deref()
            .and_then(|s| ctx.images.get(s))
        {
            if near(geom.border_rect) {
                image.prefetch(image.width, image.height);
            }
        }
        let child_scroll = (sx + paint.scroll_offset.0, sy + paint.scroll_offset.1);
        stack.extend(lbox.children.iter().map(|&child| (child, child_scroll)));
    }
}

impl PaintCtx<'_> {
    /// Whether part of `rect`, in the coordinates of [`Self::view`], is drawn.
    #[inline]
    fn shows(&self, rect: Rect) -> bool {
        let view = &self.view;
        rect.width > 0.0
            && rect.height > 0.0
            && rect.x < view.x + view.width
            && rect.y < view.y + view.height
            && (rect.x + rect.width) > view.x
            && (rect.y + rect.height) > view.y
    }

    /// Whether `rect` lies within one viewport of what is drawn: content a short scroll brings
    /// into view, whose images are decoded ahead.
    fn near(&self, rect: Rect) -> bool {
        let (w, h) = (self.view.width, self.view.height);
        self.shows(Rect::new(
            rect.x - w,
            rect.y - h,
            rect.width + 2.0 * w,
            rect.height + 2.0 * h,
        )) && rect.width > 0.0
            && rect.height > 0.0
    }
}

#[derive(Clone, Copy)]
struct PaintBoxState {
    pushed_opacity: bool,
    pushed_clip: bool,
    box_in_viewport: bool,
    eff_scroll_x: f32,
    eff_scroll_y: f32,
    child_scroll_x: f32,
    child_scroll_y: f32,
}

#[inline(never)]
fn paint_box_chrome_and_clip(
    ctx: &mut PaintCtx<'_>,
    box_idx: usize,
    scroll_x: f32,
    scroll_y: f32,
    list: &mut DisplayList,
) -> Result<Option<PaintBoxState>, LumenError> {
    let tree = ctx.tree;
    let Some(lbox) = tree.boxes.get(box_idx) else {
        return Ok(None);
    };
    let Some(internal) = tree.internal.get(box_idx) else {
        return Ok(None);
    };
    let paint = &internal.paint;
    let geom = &lbox.geometry;

    let (eff_scroll_x, eff_scroll_y) = if paint.fixed_to_viewport {
        (0.0, 0.0)
    } else {
        (scroll_x, scroll_y)
    };

    let border_rect = translate_rect(geom.border_rect, eff_scroll_x, eff_scroll_y);

    if paint.overflow_clips
        && paint.filter_blur == 0.0
        && !ctx.shows(border_rect)
        && !outline_stroke(paint, border_rect).is_some_and(|(rect, _, _)| ctx.shows(rect))
    {
        if ctx.near(border_rect) {
            prefetch_images(ctx, box_idx, (eff_scroll_x, eff_scroll_y));
        }
        return Ok(None);
    }

    if let Some(clip) = tree.css_clips.get(&box_idx) {
        let rect = translate_rect(*clip, eff_scroll_x, eff_scroll_y);
        if !ctx.shows(rect) {
            return Ok(None);
        }
        list.push_item(
            DisplayItem::PushClip {
                rect,
                radii: BorderRadii::ZERO,
            },
            ctx.limits,
        )?;
    }
    let box_in_viewport = ctx.shows(border_rect);

    let is_visible = paint.visibility == lumen_css::Visibility::Visible;
    let pushed_opacity = if is_visible && paint.opacity < 1.0 - 1e-6 {
        list.push_item(
            DisplayItem::PushOpacity {
                opacity: paint.opacity.clamp(0.0, 1.0),
            },
            ctx.limits,
        )?;
        true
    } else {
        false
    };

    let fragments = if !is_visible {
        &[][..]
    } else if internal.inline_fragments.is_empty() {
        std::slice::from_ref(&geom.border_rect)
    } else {
        internal.inline_fragments.as_slice()
    };
    let eff_scroll = (eff_scroll_x, eff_scroll_y);
    for &fragment in fragments {
        let border_rect = translate_rect(fragment, eff_scroll_x, eff_scroll_y);
        let box_in_viewport = ctx.shows(border_rect);
        if let Some(bs) = paint.box_shadow {
            emit_box_shadow(
                ctx,
                fragment,
                paint.border_radii,
                &bs,
                eff_scroll_x,
                eff_scroll_y,
                list,
            )?;
        }

        if paint.background_color.a > 0
            && (box_in_viewport || paint.filter_blur > 0.0)
            && (paint.mask_image.is_some() || !is_redundant_canvas_fill(paint, ctx.canvas_bg))
        {
            if paint.filter_blur >= 0.25 && paint.mask_image.is_none() {
                blur::emit(ctx, paint, border_rect, list)?;
            } else if let Some(src) = &paint.mask_image {
                if box_in_viewport {
                    tiles::emit(ctx, src, paint, fragment, eff_scroll, true, list)?;
                }
            } else if box_in_viewport {
                list.push_item(
                    DisplayItem::FillRect {
                        rect: border_rect,
                        color: paint.background_color,
                        radii: paint.border_radii,
                    },
                    ctx.limits,
                )?;
            }
        }

        if box_in_viewport {
            if let Some(src) = &paint.background_url {
                tiles::emit(ctx, src, paint, fragment, eff_scroll, false, list)?;
            }
        } else if ctx.near(border_rect) {
            // Background layers sample the image at its natural size.
            if let Some(image) = paint
                .background_url
                .as_deref()
                .and_then(|s| ctx.images.get(s))
            {
                image.prefetch(image.width, image.height);
            }
        }
        if box_in_viewport {
            if let Some(ref under) = paint.background_under_gradients {
                for layer in under.iter().rev() {
                    match layer {
                        lumen_css::GradientLayer::Linear(grad) => {
                            emit_linear_gradient_item(
                                ctx,
                                grad,
                                border_rect,
                                paint.border_radii,
                                list,
                            )?;
                        }
                        lumen_css::GradientLayer::Radial(rg) => {
                            emit_radial_gradient_item(
                                ctx,
                                rg,
                                fragment,
                                paint.border_radii,
                                eff_scroll_x,
                                eff_scroll_y,
                                list,
                            )?;
                        }
                    }
                }
            }
            if let Some(ref grad) = paint.background_gradient {
                emit_linear_gradient_item(ctx, grad, border_rect, paint.border_radii, list)?;
            }
            if let Some(ref rg) = paint.background_radial_gradient {
                emit_radial_gradient_item(
                    ctx,
                    rg,
                    fragment,
                    paint.border_radii,
                    eff_scroll_x,
                    eff_scroll_y,
                    list,
                )?;
            }
        }

        if box_in_viewport && has_border(&paint.border_widths) {
            for (widths, color) in
                crate::border_sides::split_border(paint.border_widths, paint.border_colors)
            {
                list.push_item(
                    DisplayItem::StrokeBorder {
                        rect: border_rect,
                        widths,
                        color,
                        radii: paint.border_radii,
                    },
                    ctx.limits,
                )?;
            }
        }

        if box_in_viewport {
            if let Some(ref fc) = paint.form_control {
                emit_form_control_chrome(paint, fc, border_rect, ctx.limits, list)?;
            }
        }
    }

    let pushed_clip = if paint.overflow_clips {
        list.push_item(
            DisplayItem::PushClip {
                rect: translate_rect(geom.padding_rect, eff_scroll_x, eff_scroll_y),
                radii: paint.border_radii,
            },
            ctx.limits,
        )?;
        true
    } else {
        false
    };

    Ok(Some(PaintBoxState {
        pushed_opacity,
        pushed_clip,
        box_in_viewport,
        eff_scroll_x,
        eff_scroll_y,
        child_scroll_x: eff_scroll_x + paint.scroll_offset.0,
        child_scroll_y: eff_scroll_y + paint.scroll_offset.1,
    }))
}

#[inline(never)]
fn paint_box_replaced_and_forms(
    ctx: &mut PaintCtx<'_>,
    box_idx: usize,
    state: &PaintBoxState,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    let tree = ctx.tree;
    let Some(lbox) = tree.boxes.get(box_idx) else {
        return Ok(());
    };
    let Some(internal) = tree.internal.get(box_idx) else {
        return Ok(());
    };
    let paint = &internal.paint;
    let geom = &lbox.geometry;

    if paint.visibility != lumen_css::Visibility::Visible {
        return Ok(());
    }

    if let Some(canvas_id) = paint.canvas_node {
        let doc = ctx.doc;
        let content = translate_rect(geom.content_rect, state.eff_scroll_x, state.eff_scroll_y);
        let on_screen = ctx.shows(content);
        if let Some(surface) = doc.canvas_surface(canvas_id).filter(|_| on_screen) {
            emit_fitted_image_item(
                ctx,
                geom.content_rect,
                state.eff_scroll_x,
                state.eff_scroll_y,
                paint.object_fit,
                surface.width,
                surface.height,
                surface.rgba_pixels.clone().into(),
                list,
            )?;
        }
    } else if let Some(svg_id) = paint.svg_node {
        emit_inline_svg_item(
            ctx,
            svg_id,
            geom.content_rect,
            paint.object_fit,
            state.eff_scroll_x,
            state.eff_scroll_y,
            list,
        )?;
    } else if let Some(ref src) = paint.image_src {
        let images = ctx.images;
        if let Some(img) = images.get(src) {
            emit_layout_image_item(
                ctx,
                geom.content_rect,
                state.eff_scroll_x,
                state.eff_scroll_y,
                paint.object_fit,
                img,
                list,
            )?;
        }
    }

    if state.box_in_viewport {
        if let Some(ref fc) = paint.form_control {
            let border_rect =
                translate_rect(geom.border_rect, state.eff_scroll_x, state.eff_scroll_y);
            let content_r =
                translate_rect(geom.content_rect, state.eff_scroll_x, state.eff_scroll_y);
            emit_form_control_text(
                ctx,
                fc,
                &FontRequest {
                    family: paint.font_family.as_deref(),
                    weight: paint.font_weight,
                    italic: paint.font_italic,
                },
                paint.text_shadow,
                border_rect,
                content_r,
                glyph_cache,
                list,
            )?;
        }
    }

    Ok(())
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn paint_inline_line_cmd(
    ctx: &mut PaintCtx<'_>,
    cmd: &LineCommand,
    child_scroll_x: f32,
    child_scroll_y: f32,
    text_shadow: Option<lumen_css::TextShadowSpec>,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    match cmd {
        LineCommand::MarkerImage { rect, node } => {
            let rect = translate_rect(*rect, child_scroll_x, child_scroll_y);
            if ctx.shows(rect) {
                let Some(image) = ctx
                    .styles
                    .get(node.0 as usize)
                    .and_then(|s| s.list_style_image.as_deref())
                    .and_then(|src| ctx.images.get(src))
                else {
                    return Ok(());
                };
                let scale = ctx.through.scale;
                let need = [rect.width, rect.height].map(|side| (side * scale).ceil() as u32);
                let Some((width, height, rgba_pixels)) = image.pixels_for(need[0], need[1]) else {
                    return Ok(());
                };
                if tiles::reserve(ctx, rgba_pixels.len()) {
                    list.push_item(
                        DisplayItem::DrawImage {
                            rect,
                            width,
                            height,
                            rgba_pixels,
                        },
                        ctx.limits,
                    )?;
                }
            }
        }
        LineCommand::PushOpacity(opacity) => {
            list.push_item(
                DisplayItem::PushOpacity {
                    opacity: opacity.clamp(0.0, 1.0),
                },
                ctx.limits,
            )?;
        }
        LineCommand::PopOpacity => {
            list.push_item(DisplayItem::PopOpacity, ctx.limits)?;
        }
        LineCommand::FillRect { rect, color, radii } => {
            let translated = translate_rect(*rect, child_scroll_x, child_scroll_y);
            if ctx.shows(translated) {
                list.push_item(
                    DisplayItem::FillRect {
                        rect: translated,
                        color: *color,
                        radii: *radii,
                    },
                    ctx.limits,
                )?;
            }
        }
        LineCommand::StrokeBorder {
            rect,
            widths,
            color,
            radii,
        } => {
            let translated = translate_rect(*rect, child_scroll_x, child_scroll_y);
            if ctx.shows(translated) {
                list.push_item(
                    DisplayItem::StrokeBorder {
                        rect: translated,
                        widths: *widths,
                        color: *color,
                        radii: *radii,
                    },
                    ctx.limits,
                )?;
            }
        }
        LineCommand::TextRun {
            spacing,
            x,
            baseline_y,
            text,
            font_size,
            color,
            font,
        } => {
            emit_glyph_run_with_shadow(
                ctx,
                font,
                *x - child_scroll_x,
                *baseline_y - child_scroll_y,
                text,
                *font_size,
                *spacing,
                *color,
                text_shadow,
                glyph_cache,
                list,
            )?;
        }
        LineCommand::InlineBox(_) => {}
    }
    Ok(())
}

#[inline(never)]
fn paint_box_leave(
    ctx: &PaintCtx<'_>,
    box_idx: usize,
    state: &PaintBoxState,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if state.pushed_clip {
        list.push_item(DisplayItem::PopClip, ctx.limits)?;
    }

    if let (Some(lbox), Some(internal)) =
        (ctx.tree.boxes.get(box_idx), ctx.tree.internal.get(box_idx))
    {
        let paint = &internal.paint;
        if let Some((rect, widths, color)) = outline_stroke(paint, lbox.geometry.border_rect) {
            let rect = translate_rect(rect, state.eff_scroll_x, state.eff_scroll_y);
            if ctx.shows(rect) {
                list.push_item(
                    DisplayItem::StrokeBorder {
                        rect,
                        widths,
                        color,
                        radii: paint.border_radii,
                    },
                    ctx.limits,
                )?;
            }
        }
    }

    if state.pushed_opacity {
        list.push_item(DisplayItem::PopOpacity, ctx.limits)?;
    }
    if ctx.tree.css_clips.contains_key(&box_idx) {
        list.push_item(DisplayItem::PopClip, ctx.limits)?;
    }
    Ok(())
}

/// Paints a box and its descendants. The items of a fixed box, or of a sticky box stuck to
/// the viewport, that is not inside another one form one of the list's
/// [`DisplayList::fixed_ranges`].
#[allow(clippy::too_many_arguments)]
fn paint_box(
    ctx: &mut PaintCtx<'_>,
    box_idx: usize,
    scroll_x: f32,
    scroll_y: f32,
    is_sc_root: bool,
    hoisted_skip: &HashSet<usize>,
    empty_skip: &HashSet<usize>,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    let opens_range = !ctx.in_fixed_range
        && (ctx
            .tree
            .internal
            .get(box_idx)
            .is_some_and(|d| d.paint.fixed_to_viewport)
            || ctx.stuck.binary_search(&box_idx).is_ok());
    let start = list.items.len();
    ctx.in_fixed_range |= opens_range;
    // Most boxes take the short way: nesting is deep on some pages, and each step of it costs
    // stack.
    let paint = if ctx.tree.transforms.contains_key(&box_idx) {
        through::paint_box
    } else {
        paint_box_and_descendants
    };
    let painted = paint(
        ctx,
        box_idx,
        scroll_x,
        scroll_y,
        is_sc_root,
        hoisted_skip,
        empty_skip,
        glyph_cache,
        list,
    );
    if opens_range {
        ctx.in_fixed_range = false;
        let end = list.items.len();
        if painted.is_ok() && end > start {
            if let (Ok(start), Ok(end)) = (u32::try_from(start), u32::try_from(end)) {
                list.fixed_ranges.push((start, end));
            }
        }
    }
    painted
}

#[allow(clippy::too_many_arguments)]
fn paint_box_and_descendants(
    ctx: &mut PaintCtx<'_>,
    box_idx: usize,
    scroll_x: f32,
    scroll_y: f32,
    is_sc_root: bool,
    hoisted_skip: &HashSet<usize>,
    empty_skip: &HashSet<usize>,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    let Some(state) = paint_box_chrome_and_clip(ctx, box_idx, scroll_x, scroll_y, list)? else {
        return Ok(());
    };

    let tree = ctx.tree;
    let Some(internal) = tree.internal.get(box_idx) else {
        return Ok(());
    };

    let sc_children = if is_sc_root {
        Some(Box::new(collect_stacking_children(
            tree,
            &ctx.adoptions,
            box_idx,
        )))
    } else {
        None
    };
    let active_skip = sc_children
        .as_deref()
        .map_or(hoisted_skip, |sc| &sc.hoisted);

    if let Some(sc) = sc_children.as_deref() {
        for &neg_idx in &sc.neg {
            paint_box(
                ctx,
                neg_idx,
                state.child_scroll_x,
                state.child_scroll_y,
                true,
                empty_skip,
                empty_skip,
                glyph_cache,
                list,
            )?;
        }
    }

    paint_box_replaced_and_forms(ctx, box_idx, &state, glyph_cache, list)?;

    for content in &internal.contents {
        match content {
            BoxContent::ChildBox(child_idx) => {
                if active_skip.contains(child_idx) {
                    continue;
                }
                let child_is_sc = tree
                    .internal
                    .get(*child_idx)
                    .is_some_and(|d| creates_stacking_context(&d.paint));
                paint_box(
                    ctx,
                    *child_idx,
                    state.child_scroll_x,
                    state.child_scroll_y,
                    child_is_sc,
                    active_skip,
                    empty_skip,
                    glyph_cache,
                    list,
                )?;
            }
            BoxContent::InlineLines(lines) => {
                for line in lines {
                    for cmd in &line.commands {
                        if let LineCommand::InlineBox(ib_idx) = cmd {
                            if active_skip.contains(ib_idx) {
                                continue;
                            }
                            let child_is_sc = tree
                                .internal
                                .get(*ib_idx)
                                .is_some_and(|d| creates_stacking_context(&d.paint));
                            paint_box(
                                ctx,
                                *ib_idx,
                                state.child_scroll_x,
                                state.child_scroll_y,
                                child_is_sc,
                                active_skip,
                                empty_skip,
                                glyph_cache,
                                list,
                            )?;
                        } else if internal.paint.visibility == lumen_css::Visibility::Visible {
                            paint_inline_line_cmd(
                                ctx,
                                cmd,
                                state.child_scroll_x,
                                state.child_scroll_y,
                                internal.paint.text_shadow,
                                glyph_cache,
                                list,
                            )?;
                        }
                    }
                }
            }
        }
    }

    if let Some(sc) = sc_children.as_deref() {
        for &zero_idx in &sc.zero_layer {
            let child_is_sc = tree
                .internal
                .get(zero_idx)
                .is_some_and(|d| creates_stacking_context(&d.paint));
            paint_box(
                ctx,
                zero_idx,
                state.child_scroll_x,
                state.child_scroll_y,
                child_is_sc,
                active_skip,
                empty_skip,
                glyph_cache,
                list,
            )?;
        }
        for &pos_idx in &sc.pos {
            paint_box(
                ctx,
                pos_idx,
                state.child_scroll_x,
                state.child_scroll_y,
                true,
                empty_skip,
                empty_skip,
                glyph_cache,
                list,
            )?;
        }
    }

    paint_box_leave(ctx, box_idx, &state, list)
}

fn emit_form_control_chrome(
    paint: &PaintStyle,
    fc: &FormControlPaint,
    border_rect: Rect,
    limits: &ResourceLimits,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if border_rect.width <= 0.0 || border_rect.height <= 0.0 {
        return Ok(());
    }
    let radio_side = border_rect.width.min(border_rect.height);
    let default_radii = match fc.kind {
        FormControlKind::Checkbox { .. } => BorderRadii::uniform(2.0),
        FormControlKind::Radio { .. } => BorderRadii::uniform(radio_side * 0.5),
        FormControlKind::Button => BorderRadii::uniform(4.0),
        FormControlKind::TextInput | FormControlKind::TextArea | FormControlKind::Select => {
            BorderRadii::uniform(3.0)
        }
    };
    let radii = if has_radii(&paint.border_radii) {
        paint.border_radii
    } else {
        default_radii
    };

    // Check boxes and radio buttons can always be seen; the look of the others is all in the style
    // sheets, so that pages can take it away.
    let is_mark = matches!(
        fc.kind,
        FormControlKind::Checkbox { .. } | FormControlKind::Radio { .. }
    );
    if is_mark && paint.background_color.a == 0 {
        list.push_item(
            DisplayItem::FillRect {
                rect: border_rect,
                color: Color::WHITE,
                radii,
            },
            limits,
        )?;
    }
    if is_mark && !has_border(&paint.border_widths) {
        list.push_item(
            DisplayItem::StrokeBorder {
                rect: border_rect,
                widths: BorderWidths::uniform(1.0),
                color: Color::rgba(100, 116, 139, 255),
                radii,
            },
            limits,
        )?;
    }

    match fc.kind {
        FormControlKind::Checkbox { checked: true } => {
            let inset = (radio_side * 0.2).clamp(2.0, 4.0);
            let inner_w = (border_rect.width - inset * 2.0).max(0.0);
            let inner_h = (border_rect.height - inset * 2.0).max(0.0);
            if inner_w > 0.0 && inner_h > 0.0 {
                list.push_item(
                    DisplayItem::FillRect {
                        rect: Rect::new(
                            border_rect.x + inset,
                            border_rect.y + inset,
                            inner_w,
                            inner_h,
                        ),
                        color: Color::rgba(2, 132, 199, 255),
                        radii: BorderRadii::uniform(1.0),
                    },
                    limits,
                )?;
            }
        }
        FormControlKind::Radio { checked: true } => {
            let inset = (radio_side * 0.25).clamp(2.0, 4.0);
            let dot_side = (radio_side - inset * 2.0).max(0.0);
            if dot_side > 0.0 {
                let dot_x = border_rect.x + (border_rect.width - dot_side) * 0.5;
                let dot_y = border_rect.y + (border_rect.height - dot_side) * 0.5;
                list.push_item(
                    DisplayItem::FillRect {
                        rect: Rect::new(dot_x, dot_y, dot_side, dot_side),
                        color: Color::rgba(2, 132, 199, 255),
                        radii: BorderRadii::uniform(dot_side * 0.5),
                    },
                    limits,
                )?;
            }
        }
        FormControlKind::Select if border_rect.width >= 18.0 && border_rect.height >= 10.0 => {
            let cx = border_rect.x + border_rect.width - 10.0;
            let cy = border_rect.y + border_rect.height * 0.5;
            let indicator_color = Color::rgba(71, 85, 105, 255);
            let bars = [(8.0_f32, -2.0_f32), (5.0, -0.5), (2.0, 1.0)];
            for (w, dy) in bars {
                list.push_item(
                    DisplayItem::FillRect {
                        rect: Rect::new(cx - w * 0.5, cy + dy, w, 1.5),
                        color: indicator_color,
                        radii: BorderRadii::ZERO,
                    },
                    limits,
                )?;
            }
        }
        _ => {}
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_form_control_text(
    ctx: &mut PaintCtx<'_>,
    fc: &FormControlPaint,
    font_request: &FontRequest<'_>,
    text_shadow: Option<lumen_css::TextShadowSpec>,
    border_rect: Rect,
    content_rect: Rect,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if (fc.display_text.is_empty() && fc.selection.is_none())
        || matches!(
            fc.kind,
            FormControlKind::Checkbox { .. } | FormControlKind::Radio { .. }
        )
    {
        return Ok(());
    }

    let text_color = if fc.is_placeholder {
        fc.placeholder_color
    } else {
        fc.text_color
    };

    let has_custom_pad = (content_rect.x - border_rect.x).abs() > 1e-4;
    let clip_rect = if matches!(fc.kind, FormControlKind::Select) {
        let left = if has_custom_pad {
            content_rect.x
        } else {
            border_rect.x + 6.0
        };
        let top = if has_custom_pad {
            content_rect.y
        } else {
            border_rect.y + 2.0
        };
        let right = (border_rect.x + border_rect.width - 18.0).max(left);
        let bottom = if has_custom_pad {
            content_rect.y + content_rect.height
        } else {
            border_rect.y + border_rect.height - 2.0
        };
        Rect::new(left, top, (right - left).max(0.0), (bottom - top).max(0.0))
    } else if has_custom_pad {
        content_rect
    } else {
        Rect::new(
            border_rect.x + 6.0,
            border_rect.y + 2.0,
            (border_rect.width - 12.0).max(0.0),
            (border_rect.height - 4.0).max(0.0),
        )
    };
    if clip_rect.width <= 0.0 || clip_rect.height <= 0.0 {
        return Ok(());
    }

    list.push_item(
        DisplayItem::PushClip {
            rect: clip_rect,
            radii: BorderRadii::ZERO,
        },
        ctx.limits,
    )?;

    let resolved_font = &ctx.fonts.resolve(font_request);
    let asc = resolved_font.ascender(fc.font_size);
    let desc = resolved_font.descender(fc.font_size);

    match fc.kind {
        FormControlKind::Button => {
            let text_w = fc
                .spacing
                .measure(resolved_font, &fc.display_text, fc.font_size);
            let start_x = border_rect.x + (border_rect.width - text_w) * 0.5;
            let baseline_y = border_rect.y + (border_rect.height - (asc - desc)) * 0.5 + asc;
            emit_glyph_run_with_shadow(
                ctx,
                resolved_font,
                start_x,
                baseline_y,
                &fc.display_text,
                fc.font_size,
                fc.spacing,
                text_color,
                text_shadow,
                glyph_cache,
                list,
            )?;
        }
        FormControlKind::TextInput | FormControlKind::Select => {
            let baseline_y = border_rect.y + (border_rect.height - (asc - desc)) * 0.5 + asc;
            emit_glyph_run_with_shadow(
                ctx,
                resolved_font,
                clip_rect.x,
                baseline_y,
                &fc.display_text,
                fc.font_size,
                fc.spacing,
                text_color,
                text_shadow,
                glyph_cache,
                list,
            )?;
        }
        FormControlKind::TextArea => text_area::emit(
            ctx,
            fc,
            resolved_font,
            clip_rect,
            text_color,
            text_shadow,
            glyph_cache,
            list,
        )?,
        FormControlKind::Checkbox { .. } | FormControlKind::Radio { .. } => {}
    }

    list.push_item(DisplayItem::PopClip, ctx.limits)?;
    Ok(())
}

pub(crate) fn validate_raster_buffer(
    limits: &ResourceLimits,
    width: u32,
    height: u32,
) -> Option<usize> {
    match limits.validate_image_dimensions(width, height) {
        Ok(len) => Some(len),
        Err(violation) => {
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Layout,
                violation.kind.as_str(),
                violation.to_string(),
            );
            None
        }
    }
}

fn emit_linear_gradient_item(
    ctx: &mut PaintCtx<'_>,
    grad: &lumen_css::LinearGradient,
    border_rect: Rect,
    radii: BorderRadii,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if border_rect.width <= 0.0 || border_rect.height <= 0.0 || grad.stops.is_empty() {
        return Ok(());
    }
    let rad = grad.angle_deg.to_radians();
    let dx = rad.sin();
    let dy = -rad.cos();
    let raw_w = border_rect.width.ceil().clamp(1.0, 256.0) as u32;
    let raw_h = border_rect.height.ceil().clamp(1.0, 256.0) as u32;
    let (img_w, img_h) = if dx.abs() < 1e-4 {
        (1, (border_rect.height.ceil() as u32).clamp(1, 512))
    } else if dy.abs() < 1e-4 {
        ((border_rect.width.ceil() as u32).clamp(1, 512), 1)
    } else {
        (raw_w, raw_h)
    };
    let Some(byte_len) = validate_raster_buffer(ctx.limits, img_w, img_h) else {
        return Ok(());
    };
    let key = KeyBuilder::new(RasterKind::LinearGradient)
        .floats(&[grad.angle_deg, border_rect.width, border_rect.height])
        .stops(&grad.stops)
        .build();
    let pixels = ctx.cache.get_or_compute(key, || {
        let total_len = (dx.abs() * border_rect.width + dy.abs() * border_rect.height).max(1e-4);
        let mut pixels = vec![0u8; byte_len];
        for py in 0..img_h {
            let ry = ((py as f32 + 0.5) / img_h as f32 - 0.5) * border_rect.height;
            for px in 0..img_w {
                let rx = ((px as f32 + 0.5) / img_w as f32 - 0.5) * border_rect.width;
                let proj = rx * dx + ry * dy;
                let t = (proj / total_len + 0.5).clamp(0.0, 1.0);
                let c = sample_gradient_stops(&grad.stops, t);
                let idx = ((py as usize) * (img_w as usize) + (px as usize)) * 4;
                pixels[idx] = c.r;
                pixels[idx + 1] = c.g;
                pixels[idx + 2] = c.b;
                pixels[idx + 3] = c.a;
            }
        }
        Some(pixels)
    });
    let Some(rgba_pixels) = pixels else {
        return Ok(());
    };

    let rounded = push_rounded_clip(border_rect, radii, ctx.limits, list)?;
    list.push_item(
        DisplayItem::DrawImage {
            rect: border_rect,
            width: img_w,
            height: img_h,
            rgba_pixels,
        },
        ctx.limits,
    )?;
    if rounded {
        list.push_item(DisplayItem::PopClip, ctx.limits)?;
    }
    Ok(())
}

/// Clips what follows to the rounded corners of `rect`, when it has any. Returns whether a
/// clip was pushed, for the caller to pop.
fn push_rounded_clip(
    rect: Rect,
    radii: BorderRadii,
    limits: &ResourceLimits,
    list: &mut DisplayList,
) -> Result<bool, LumenError> {
    let rounded = has_radii(&radii);
    if rounded {
        list.push_item(DisplayItem::PushClip { rect, radii }, limits)?;
    }
    Ok(rounded)
}

#[allow(clippy::too_many_arguments)]
fn emit_radial_gradient_item(
    ctx: &mut PaintCtx<'_>,
    rg: &lumen_css::RadialGradient,
    page_border_rect: Rect,
    radii: BorderRadii,
    scroll_x: f32,
    scroll_y: f32,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if page_border_rect.width <= 0.0 || page_border_rect.height <= 0.0 || rg.stops.is_empty() {
        return Ok(());
    }
    let translated = translate_rect(page_border_rect, scroll_x, scroll_y);
    if !ctx.shows(translated) {
        return Ok(());
    }
    let img_w = page_border_rect.width.ceil().clamp(1.0, 256.0) as u32;
    let img_h = page_border_rect.height.ceil().clamp(1.0, 256.0) as u32;
    let Some(byte_len) = validate_raster_buffer(ctx.limits, img_w, img_h) else {
        return Ok(());
    };
    let key = KeyBuilder::new(RasterKind::RadialGradient)
        .ints(&[img_w, img_h])
        .stops(&rg.stops)
        .build();
    let pixels = ctx.cache.get_or_compute(key, || {
        let cx = img_w as f32 * 0.5;
        let cy = img_h as f32 * 0.5;
        let rx = cx.max(1e-4);
        let ry = cy.max(1e-4);
        let mut pixels = vec![0u8; byte_len];
        for py in 0..img_h {
            let dy = (py as f32 + 0.5 - cy) / ry;
            for px in 0..img_w {
                let dx = (px as f32 + 0.5 - cx) / rx;
                let t = dx.hypot(dy).clamp(0.0, 1.0);
                let c = sample_gradient_stops(&rg.stops, t);
                let idx = ((py as usize) * (img_w as usize) + (px as usize)) * 4;
                pixels[idx] = c.r;
                pixels[idx + 1] = c.g;
                pixels[idx + 2] = c.b;
                pixels[idx + 3] = c.a;
            }
        }
        Some(pixels)
    });
    let Some(pixels) = pixels else {
        return Ok(());
    };

    let rounded = push_rounded_clip(translated, radii, ctx.limits, list)?;
    emit_raw_image_item(
        ctx,
        page_border_rect,
        scroll_x,
        scroll_y,
        img_w,
        img_h,
        pixels,
        list,
    )?;
    if rounded {
        list.push_item(DisplayItem::PopClip, ctx.limits)?;
    }
    Ok(())
}

fn sample_gradient_stops(stops: &[lumen_css::GradientStop], t: f32) -> lumen_css::ColorRgba {
    let first = stops[0];
    if t <= first.position {
        return first.color;
    }
    for win in stops.windows(2) {
        let a = win[0];
        let b = win[1];
        if t <= b.position {
            let span = (b.position - a.position).max(1e-6);
            let k = ((t - a.position) / span).clamp(0.0, 1.0);
            let lerp = |u: u8, v: u8| -> u8 {
                (f32::from(u) + (f32::from(v) - f32::from(u)) * k)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            return lumen_css::ColorRgba::rgba(
                lerp(a.color.r, b.color.r),
                lerp(a.color.g, b.color.g),
                lerp(a.color.b, b.color.b),
                lerp(a.color.a, b.color.a),
            );
        }
    }
    stops.last().map_or(first.color, |s| s.color)
}

fn compute_object_fit_rect(
    content_rect: Rect,
    src_w: u32,
    src_h: u32,
    object_fit: lumen_css::ObjectFit,
) -> (Rect, bool) {
    if content_rect.width <= 0.0 || content_rect.height <= 0.0 || src_w == 0 || src_h == 0 {
        return (content_rect, false);
    }
    let cw = content_rect.width;
    let ch = content_rect.height;
    let sw = src_w as f32;
    let sh = src_h as f32;
    match object_fit {
        lumen_css::ObjectFit::Fill => (content_rect, false),
        lumen_css::ObjectFit::Contain => {
            let scale = (cw / sw).min(ch / sh);
            let dw = sw * scale;
            let dh = sh * scale;
            let dx = content_rect.x + (cw - dw) * 0.5;
            let dy = content_rect.y + (ch - dh) * 0.5;
            (Rect::new(dx, dy, dw, dh), false)
        }
        lumen_css::ObjectFit::Cover => {
            let scale = (cw / sw).max(ch / sh);
            let dw = sw * scale;
            let dh = sh * scale;
            let dx = content_rect.x + (cw - dw) * 0.5;
            let dy = content_rect.y + (ch - dh) * 0.5;
            (Rect::new(dx, dy, dw, dh), true)
        }
    }
}

pub(crate) fn validate_raw_image_pixels(width: u32, height: u32, rgba_pixels: &[u8]) -> bool {
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4));
    if expected_len != Some(rgba_pixels.len()) {
        let _ = lumen_error::record(
            ErrorTier::Medium,
            Subsystem::Layout,
            "INVALID_IMAGE_PIXELS",
            format!(
                "image pixel buffer length {} does not match {}x{} RGBA",
                rgba_pixels.len(),
                width,
                height
            ),
        );
        return false;
    }
    width > 0 && height > 0
}

/// Draws a [`LayoutImage`] fitted into `content_rect`: sized by its natural size, drawn from
/// pixels decoded for the size it covers, and decoded only when it reaches the viewport.
#[allow(clippy::too_many_arguments)]
fn emit_layout_image_item(
    ctx: &PaintCtx<'_>,
    content_rect: Rect,
    scroll_x: f32,
    scroll_y: f32,
    object_fit: lumen_css::ObjectFit,
    image: &LayoutImage,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if image.width == 0 || image.height == 0 {
        return Ok(());
    }
    let (draw_rect, needs_clip) =
        compute_object_fit_rect(content_rect, image.width, image.height, object_fit);
    let on_screen = |rect: Rect| ctx.shows(translate_rect(rect, scroll_x, scroll_y));
    // `as` saturates.
    let need_w = (draw_rect.width.max(0.0) * ctx.through.scale).ceil() as u32;
    let need_h = (draw_rect.height.max(0.0) * ctx.through.scale).ceil() as u32;
    if !on_screen(draw_rect) || (needs_clip && !on_screen(content_rect)) {
        let shown = translate_rect(draw_rect, scroll_x, scroll_y);
        if ctx.near(shown) {
            image.prefetch(need_w, need_h);
        }
        return Ok(());
    }
    let Some((width, height, rgba_pixels)) = image.pixels_for(need_w, need_h) else {
        return Ok(());
    };
    emit_object_fit_image(
        ctx,
        content_rect,
        draw_rect,
        needs_clip,
        scroll_x,
        scroll_y,
        width,
        height,
        rgba_pixels,
        list,
    )
}

#[allow(clippy::too_many_arguments)]
fn emit_fitted_image_item(
    ctx: &PaintCtx<'_>,
    content_rect: Rect,
    scroll_x: f32,
    scroll_y: f32,
    object_fit: lumen_css::ObjectFit,
    width: u32,
    height: u32,
    rgba_pixels: SharedPixels,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if !validate_raw_image_pixels(width, height, &rgba_pixels) {
        return Ok(());
    }
    let (draw_rect, needs_clip) = compute_object_fit_rect(content_rect, width, height, object_fit);
    emit_object_fit_image(
        ctx,
        content_rect,
        draw_rect,
        needs_clip,
        scroll_x,
        scroll_y,
        width,
        height,
        rgba_pixels,
        list,
    )
}

#[allow(clippy::too_many_arguments)]
fn emit_object_fit_image(
    ctx: &PaintCtx<'_>,
    content_rect: Rect,
    draw_rect: Rect,
    needs_clip: bool,
    scroll_x: f32,
    scroll_y: f32,
    width: u32,
    height: u32,
    rgba_pixels: SharedPixels,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if !validate_raw_image_pixels(width, height, &rgba_pixels) {
        return Ok(());
    }
    let clipped_content_rect = translate_rect(content_rect, scroll_x, scroll_y);
    let draw_vp_rect = translate_rect(draw_rect, scroll_x, scroll_y);
    if !ctx.shows(draw_vp_rect) {
        return Ok(());
    }
    if needs_clip {
        if !ctx.shows(clipped_content_rect) {
            return Ok(());
        }
        list.push_item(
            DisplayItem::PushClip {
                rect: clipped_content_rect,
                radii: BorderRadii::ZERO,
            },
            ctx.limits,
        )?;
    }
    list.push_item(
        DisplayItem::DrawImage {
            rect: draw_vp_rect,
            width,
            height,
            rgba_pixels,
        },
        ctx.limits,
    )?;
    if needs_clip {
        list.push_item(DisplayItem::PopClip, ctx.limits)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_raw_image_item(
    ctx: &PaintCtx<'_>,
    content_rect: Rect,
    scroll_x: f32,
    scroll_y: f32,
    width: u32,
    height: u32,
    rgba_pixels: SharedPixels,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if !validate_raw_image_pixels(width, height, &rgba_pixels) {
        return Ok(());
    }
    let translated = translate_rect(content_rect, scroll_x, scroll_y);
    if ctx.shows(translated) {
        list.push_item(
            DisplayItem::DrawImage {
                rect: translated,
                width,
                height,
                rgba_pixels,
            },
            ctx.limits,
        )?;
    }
    Ok(())
}

/// Rasterizes an `<svg>` element from `doc` into a bounded [`LayoutImage`] at its intrinsic
/// dimensions. Preserves the specific resource limit for the image loader.
fn clamp_svg_raster_dimensions(width: u32, height: u32, limits: &ResourceLimits) -> (u32, u32) {
    if width == 0 || height == 0 || limits.max_image_width == 0 || limits.max_image_height == 0 {
        return (width, height);
    }
    let mut w = f64::from(width);
    let mut h = f64::from(height);
    let max_w = f64::from(limits.max_image_width);
    let max_h = f64::from(limits.max_image_height);
    if w > max_w || h > max_h {
        let scale = (max_w / w).min(max_h / h);
        w = (w * scale).floor().max(1.0);
        h = (h * scale).floor().max(1.0);
    }
    let max_pixels = (limits.max_image_bytes / 4) as f64;
    if max_pixels >= 1.0 && w * h > max_pixels {
        let scale = (max_pixels / (w * h)).sqrt();
        w = (w * scale).floor().max(1.0);
        h = (h * scale).floor().max(1.0);
    }
    (
        (w as u32).clamp(1, limits.max_image_width),
        (h as u32).clamp(1, limits.max_image_height),
    )
}

pub(crate) fn rasterize_svg_document(
    doc: &Document,
    svg_id: NodeId,
    limits: &ResourceLimits,
) -> Result<LayoutImage, LumenError> {
    let (intrinsic_w, intrinsic_h) = svg_intrinsic_dimensions(doc, svg_id);
    // SVGs are vector graphics: instead of rejecting a valid SVG whose intrinsic size or
    // `viewBox` exceeds the bitmap dimension limit, scale the rasterized target down
    // proportionally so the output stays strictly within `max_image_width` / `max_image_height`
    // and `max_image_pixels`.
    let (width, height) = clamp_svg_raster_dimensions(intrinsic_w, intrinsic_h, limits);
    limits
        .validate_image_dimensions(width, height)
        .map_err(|v| {
            lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Layout,
                v.kind.as_str(),
                v.to_string(),
            )
        })?;
    // The file's own `<style>`; a sheet over the limits is recorded and left out.
    let sheets: Vec<lumen_css::Stylesheet> = doc
        .collect_style_texts()
        .iter()
        .filter_map(|text| lumen_css::parse_stylesheet(text, limits).ok())
        .collect();
    let styles = lumen_css::compute_styles(doc, &sheets, limits).unwrap_or_default();
    static SVG_IMAGE_FONTS: std::sync::OnceLock<lumen_font::FontRegistry> =
        std::sync::OnceLock::new();
    let fonts = (!doc.elements_by_tag_name("text").is_empty()).then(|| {
        SVG_IMAGE_FONTS
            .get_or_init(|| lumen_font::FontRegistry::new(lumen_font::Font::builtin_test_font()))
    });
    let (rgba_pixels, exceeded) =
        crate::svg::rasterize(doc, &styles, svg_id, (width, height), fonts, limits);
    if let Some(violation) = exceeded {
        crate::svg::record_exceeded(&violation);
    }
    Ok(LayoutImage::new(width, height, rgba_pixels))
}

fn emit_inline_svg_item(
    ctx: &mut PaintCtx<'_>,
    svg_id: NodeId,
    content_rect: Rect,
    object_fit: lumen_css::ObjectFit,
    scroll_x: f32,
    scroll_y: f32,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    ctx.svg_elements_seen = ctx.svg_elements_seen.saturating_add(1);
    if let Err(violation) = check_limit(
        LimitKind::SvgElements,
        ctx.svg_elements_seen,
        ctx.limits.max_svg_elements,
    ) {
        if !ctx.svg_elements_logged {
            ctx.svg_elements_logged = true;
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Layout,
                violation.kind.as_str(),
                violation.to_string(),
            );
        }
        return Ok(());
    }

    let (intr_w, intr_h) = svg_intrinsic_dimensions(ctx.doc, svg_id);
    let (draw_rect, needs_clip) = compute_object_fit_rect(content_rect, intr_w, intr_h, object_fit);
    let w = if draw_rect.width.is_finite() && draw_rect.width > 0.0 {
        draw_rect.width.round().max(1.0) as u32
    } else {
        intr_w
    };
    let h = if draw_rect.height.is_finite() && draw_rect.height > 0.0 {
        draw_rect.height.round().max(1.0) as u32
    } else {
        intr_h
    };

    let (w, h) = clamp_svg_raster_dimensions(w, h, ctx.limits);
    if validate_raster_buffer(ctx.limits, w, h).is_none() {
        return Ok(());
    }
    // Drawn larger through a transform, unless pictures may not be that large.
    let (w, h) = Some([w, h].map(|side| (side as f32 * ctx.through.scale.max(1.0)).ceil() as u32))
        .filter(|&[w, h]| ctx.limits.validate_image_dimensions(w, h).is_ok())
        .map_or((w, h), |[w, h]| (w, h));
    // Drawing a picture costs far more than finding out that it is off screen.
    let on_screen = |rect: Rect| ctx.shows(translate_rect(rect, scroll_x, scroll_y));
    if !on_screen(draw_rect) || (needs_clip && !on_screen(content_rect)) {
        return Ok(());
    }
    let key = KeyBuilder::new(RasterKind::Svg)
        .ints(&[svg_id.0, w, h])
        .build();
    let (doc, styles, fonts, limits) = (ctx.doc, ctx.styles, ctx.fonts, ctx.limits);
    let mut exceeded = None;
    let pixels = ctx.cache.get_or_compute(key, || {
        let (pixels, violation) =
            crate::svg::rasterize(doc, styles, svg_id, (w, h), Some(fonts), limits);
        exceeded = violation;
        Some(pixels)
    });
    if let Some(violation) = exceeded.filter(|_| !ctx.svg_segments_logged) {
        ctx.svg_segments_logged = true;
        crate::svg::record_exceeded(&violation);
    }
    let Some(pixels) = pixels else {
        return Ok(());
    };

    emit_object_fit_image(
        ctx,
        content_rect,
        draw_rect,
        needs_clip,
        scroll_x,
        scroll_y,
        w,
        h,
        pixels,
        list,
    )
}

fn clamp_shadow_blur(ctx: &mut PaintCtx<'_>, blur_radius: f32) -> f32 {
    let max_blur = ctx.limits.max_shadow_blur_px as f32;
    if (!blur_radius.is_finite() || blur_radius > max_blur) && !ctx.shadow_blur_logged {
        ctx.shadow_blur_logged = true;
        let requested = if blur_radius.is_finite() {
            blur_radius.max(0.0).ceil() as usize
        } else {
            usize::MAX
        };
        let msg = match check_limit(
            LimitKind::ShadowBlurPx,
            requested,
            ctx.limits.max_shadow_blur_px as usize,
        ) {
            Err(violation) => violation.to_string(),
            Ok(()) => format!(
                "limit {} exceeded: requested {blur_radius}, max {}",
                LimitKind::ShadowBlurPx.as_str(),
                ctx.limits.max_shadow_blur_px
            ),
        };
        let _ = lumen_error::record(
            ErrorTier::Medium,
            Subsystem::Layout,
            LimitKind::ShadowBlurPx.as_str(),
            msg,
        );
    }
    if blur_radius.is_nan() {
        0.0
    } else {
        blur_radius.clamp(0.0, max_blur)
    }
}

fn shadow_corner_radius(r: f32, spread: f32) -> f32 {
    if r <= 0.0 || !r.is_finite() {
        0.0
    } else {
        (r + spread).max(0.0)
    }
}

fn shadow_radii(radii: BorderRadii, spread: f32) -> BorderRadii {
    BorderRadii {
        top_left: shadow_corner_radius(radii.top_left, spread),
        top_right: shadow_corner_radius(radii.top_right, spread),
        bottom_right: shadow_corner_radius(radii.bottom_right, spread),
        bottom_left: shadow_corner_radius(radii.bottom_left, spread),
    }
}

fn clamp_rounded_rect_radii(radii: BorderRadii, width: f32, height: f32) -> BorderRadii {
    if width <= 0.0 || height <= 0.0 {
        return BorderRadii::ZERO;
    }
    let mut tl = radii.top_left.max(0.0);
    let mut tr = radii.top_right.max(0.0);
    let mut br = radii.bottom_right.max(0.0);
    let mut bl = radii.bottom_left.max(0.0);

    let mut scale = 1.0_f32;
    let top_sum = tl + tr;
    if top_sum > width && top_sum > 0.0 {
        scale = scale.min(width / top_sum);
    }
    let bottom_sum = bl + br;
    if bottom_sum > width && bottom_sum > 0.0 {
        scale = scale.min(width / bottom_sum);
    }
    let left_sum = tl + bl;
    if left_sum > height && left_sum > 0.0 {
        scale = scale.min(height / left_sum);
    }
    let right_sum = tr + br;
    if right_sum > height && right_sum > 0.0 {
        scale = scale.min(height / right_sum);
    }
    if scale < 1.0 {
        tl *= scale;
        tr *= scale;
        br *= scale;
        bl *= scale;
    }
    BorderRadii {
        top_left: tl,
        top_right: tr,
        bottom_right: br,
        bottom_left: bl,
    }
}

#[allow(clippy::too_many_arguments)]
fn distance_outside_rounded_rect(
    x: f32,
    y: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    r: BorderRadii,
) -> f32 {
    if x < x0 + r.top_left && y < y0 + r.top_left {
        ((x - (x0 + r.top_left)).hypot(y - (y0 + r.top_left)) - r.top_left).max(0.0)
    } else if x > x1 - r.top_right && y < y0 + r.top_right {
        ((x - (x1 - r.top_right)).hypot(y - (y0 + r.top_right)) - r.top_right).max(0.0)
    } else if x > x1 - r.bottom_right && y > y1 - r.bottom_right {
        ((x - (x1 - r.bottom_right)).hypot(y - (y1 - r.bottom_right)) - r.bottom_right).max(0.0)
    } else if x < x0 + r.bottom_left && y > y1 - r.bottom_left {
        ((x - (x0 + r.bottom_left)).hypot(y - (y1 - r.bottom_left)) - r.bottom_left).max(0.0)
    } else {
        let dx = (x0 - x).max(x - x1).max(0.0);
        let dy = (y0 - y).max(y - y1).max(0.0);
        dx.hypot(dy)
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_glyph_run_with_shadow(
    ctx: &mut PaintCtx<'_>,
    font: &Font,
    start_x: f32,
    baseline_y: f32,
    text: &str,
    font_size_px: f32,
    spacing: crate::inline::Spacing,
    color: Color,
    text_shadow: Option<lumen_css::TextShadowSpec>,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if let Some(scale) = ctx.through.text_scale(font_size_px) {
        return through::larger(ctx, scale, list, |ctx, list| {
            let shadow = text_shadow.map(|shadow| lumen_css::TextShadowSpec {
                offset_x: shadow.offset_x * scale,
                offset_y: shadow.offset_y * scale,
                blur_radius: shadow.blur_radius * scale,
                ..shadow
            });
            emit_glyph_run_with_shadow(
                ctx,
                font,
                start_x * scale,
                baseline_y * scale,
                text,
                font_size_px * scale,
                spacing.scaled(scale),
                color,
                shadow,
                glyph_cache,
                list,
            )
        });
    }
    if let Some(ts) = text_shadow {
        if ts.color.a > 0 {
            let blur = clamp_shadow_blur(ctx, ts.blur_radius);
            let ox = start_x + sanitize_finite(ts.offset_x);
            let oy = baseline_y + sanitize_finite(ts.offset_y);
            if blur <= 0.5 {
                let shadow_color = Color::rgba(ts.color.r, ts.color.g, ts.color.b, ts.color.a);
                emit_glyph_run(
                    font,
                    ox,
                    oy,
                    text,
                    font_size_px,
                    spacing,
                    shadow_color,
                    ctx.view,
                    ctx.limits,
                    glyph_cache,
                    list,
                )?;
            } else {
                let r = (blur * 0.5).max(1.0);
                let tap_alpha = ((u16::from(ts.color.a) * 2) / 7).clamp(1, 255) as u8;
                let tap_color = Color::rgba(ts.color.r, ts.color.g, ts.color.b, tap_alpha);
                let offsets = [
                    (ox, oy),
                    (ox - r, oy),
                    (ox + r, oy),
                    (ox, oy - r),
                    (ox, oy + r),
                ];
                for (tx, ty) in offsets {
                    emit_glyph_run(
                        font,
                        tx,
                        ty,
                        text,
                        font_size_px,
                        spacing,
                        tap_color,
                        ctx.view,
                        ctx.limits,
                        glyph_cache,
                        list,
                    )?;
                }
            }
        }
    }

    emit_glyph_run(
        font,
        start_x,
        baseline_y,
        text,
        font_size_px,
        spacing,
        color,
        ctx.view,
        ctx.limits,
        glyph_cache,
        list,
    )
}

#[allow(clippy::too_many_arguments)]
fn emit_glyph_run(
    font: &Font,
    start_x: f32,
    baseline_y: f32,
    text: &str,
    font_size_px: f32,
    spacing: crate::inline::Spacing,
    color: Color,
    view: Rect,
    limits: &ResourceLimits,
    glyph_cache: &mut FrameGlyphCache,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    if color.a == 0
        || !font_size_px.is_finite()
        || font_size_px <= 0.0
        || text.is_empty()
        || baseline_y - font_size_px * 1.5 >= view.y + view.height
        || baseline_y + font_size_px <= view.y
        || start_x >= view.x + view.width
    {
        return Ok(());
    }

    let glyph_start = u32::try_from(list.glyphs.len()).unwrap_or(u32::MAX);
    let mut glyph_count = 0_u32;
    let mut pen_x = start_x;
    let size_bits = font_size_px.to_bits();
    let font_key = font.identity();

    for (ch, extra) in spacing.characters(text) {
        if pen_x >= view.x + view.width {
            break;
        }
        if ch == ' ' {
            pen_x += crate::inline::Spacing::advance(font.glyph_advance(' ', font_size_px), extra);
            continue;
        }
        let key = (font_key, ch, size_bits);
        let (glyph_id, rasterized, colored) = if let Some(cached) = glyph_cache.entries.get(&key) {
            cached
        } else {
            let rast = font.rasterize_char(ch, font_size_px)?;
            let gid = font.glyph_id_for_char(ch);
            if gid == 0 {
                glyph_cache.note_missing(ch);
            }
            let colored = font.has_color_glyph(ch);
            glyph_cache
                .entries
                .entry(key)
                .or_insert((gid, rast, colored))
        };
        let advance = crate::inline::Spacing::advance(rasterized.advance_x, extra);
        if pen_x + rasterized.advance_x <= view.x {
            pen_x += advance;
            continue;
        }
        if *colored {
            let rgba = [color.r, color.g, color.b, color.a];
            let drawn = glyph_cache
                .colors
                .entry((font_key, ch, size_bits, rgba))
                .or_insert_with(|| {
                    font.color_glyph_for_char(ch, font_size_px, rgba)
                        .map(|glyph| FrameColorGlyph {
                            width: glyph.width,
                            height: glyph.height,
                            bearing_x: glyph.bearing_x,
                            bearing_y: glyph.bearing_y,
                            pixels: SharedPixels::new(glyph.rgba.to_vec()),
                        })
                });
            if let Some(glyph) = drawn {
                if glyph.width > 0 && glyph.height > 0 {
                    list.push_item(
                        DisplayItem::DrawImage {
                            rect: Rect {
                                x: pen_x.round() + glyph.bearing_x as f32,
                                y: baseline_y.round() - glyph.bearing_y as f32,
                                width: glyph.width as f32,
                                height: glyph.height as f32,
                            },
                            width: glyph.width,
                            height: glyph.height,
                            rgba_pixels: glyph.pixels.clone(),
                        },
                        limits,
                    )?;
                }
                pen_x += advance;
                continue;
            }
        }

        list.push_glyph(
            PositionedGlyph {
                glyph_id: *glyph_id,
                codepoint: ch,
                x: pen_x,
                y: baseline_y,
                font_size_px,
                width: rasterized.width,
                height: rasterized.height,
                bearing_x: rasterized.bearing_x,
                bearing_y: rasterized.bearing_y,
                coverage: rasterized.coverage.clone(),
            },
            limits,
        )?;
        glyph_count = glyph_count.saturating_add(1);
        pen_x += advance;
    }

    if glyph_count > 0 {
        list.push_item(
            DisplayItem::DrawGlyphRun {
                glyph_start,
                glyph_count,
                color,
            },
            limits,
        )?;
    }
    Ok(())
}

fn is_redundant_canvas_fill(paint: &PaintStyle, canvas_bg: Color) -> bool {
    if !(paint.is_html || paint.is_body) {
        return false;
    }
    if paint.background_color != canvas_bg || paint.background_color.a < 255 {
        return false;
    }
    if paint.opacity < 1.0 - 1e-6
        || has_border(&paint.border_widths)
        || has_radii(&paint.border_radii)
        || paint.box_shadow.is_some()
    {
        return false;
    }
    if paint.is_body && paint.has_nonzero_margin {
        return false;
    }
    true
}

fn has_border(w: &BorderWidths) -> bool {
    w.top > 0.0 || w.right > 0.0 || w.bottom > 0.0 || w.left > 0.0
}

fn has_radii(r: &BorderRadii) -> bool {
    r.top_left > 0.0 || r.top_right > 0.0 || r.bottom_right > 0.0 || r.bottom_left > 0.0
}

/// Computes `(content_width, content_height)` bounds across all laid-out boxes.
pub(crate) fn compute_tree_content_extents(tree: &InternalTree) -> (f32, f32) {
    let mut max_w = 0.0_f32;
    let mut max_h = 0.0_f32;
    let shown = through::shown_extents(tree);
    for (idx, lbox) in tree.boxes.iter().enumerate() {
        let mapped = shown.get(&idx).map(|matrix| BoxGeometry {
            border_rect: matrix.map_rect(lbox.geometry.border_rect),
            margin_rect: matrix.map_rect(lbox.geometry.margin_rect),
            ..lbox.geometry
        });
        let g = mapped.as_ref().unwrap_or(&lbox.geometry);
        let br_x =
            (g.border_rect.x + g.border_rect.width).max(g.margin_rect.x + g.margin_rect.width);
        let br_y =
            (g.border_rect.y + g.border_rect.height).max(g.margin_rect.y + g.margin_rect.height);
        if br_x.is_finite() {
            max_w = max_w.max(br_x);
        }
        if br_y.is_finite() {
            max_h = max_h.max(br_y);
        }
    }
    (max_w.max(0.0), max_h.max(0.0))
}
