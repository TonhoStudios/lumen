//! Painting boxes through their CSS transforms.
//!
//! What a transformed box draws is given in untransformed coordinates between a
//! [`DisplayItem::PushTransform`] and its [`DisplayItem::PopTransform`].

use std::collections::HashMap;

use lumen_display::Affine;

use super::{
    bands, check_limit, paint_box_and_descendants, DisplayItem, DisplayList, ErrorTier,
    FrameGlyphCache, HashSet, InternalTree, LimitKind, LumenError, PaintCtx, Rect, Subsystem,
};
use crate::transforms::placed_by_transforms;

/// Rows and columns that the part of a transformed box to draw is rounded out to, so that
/// images computed for that part stay the same over a scroll.
const VIEW_STEP: f32 = 256.0;

/// Text is not made larger than this to be drawn through a transform, in pixels.
const MAX_TEXT_PX: f32 = 200.0;

/// The transforms around the box being painted.
#[derive(Debug, Clone, Copy)]
pub(super) struct Through {
    total: Affine,
    depth: usize,
    /// How large one pixel of the box shows; 1 outside transforms.
    pub scale: f32,
}

impl Through {
    pub(super) const NOTHING: Self = Self {
        total: Affine::IDENTITY,
        depth: 0,
        scale: 1.0,
    };

    /// How much larger to draw text of `font_size` pixels so that it shows sharp, or `None`
    /// when it is drawn as it is.
    pub(super) fn text_scale(&self, font_size: f32) -> Option<f32> {
        if self.scale == 1.0 || !font_size.is_finite() || font_size <= 0.0 {
            return None;
        }
        let upright = self.total.b == 0.0 && self.total.c == 0.0;
        // Upright text drawn at its very size needs no resampling. Other text does either way,
        // so its sizes are kept few: each is a set of glyphs to draw.
        let scale = if upright {
            self.scale
        } else {
            ((self.scale.log2() * 4.0).ceil() / 4.0).exp2()
        };
        let scale = scale
            .min((MAX_TEXT_PX / font_size).max(1.0))
            .max(1.0 / 16.0);
        (scale != 1.0).then_some(scale)
    }
}

impl PaintCtx<'_> {
    /// Cuts the rows of an image computed for the part of a box that is drawn, in coordinates
    /// `scroll` away from those of the view.
    pub(super) fn bands(
        &self,
        rows: (f32, f32),
        scroll: f32,
    ) -> impl Iterator<Item = (f32, f32)> + use<> {
        let (start, height) = (scroll + self.view.y, self.view.height);
        let max_rows = self.limits.max_image_height;
        let turned = self.through.depth > 0;
        let whole = turned.then(|| bands::uncut(rows, start, height, max_rows));
        let cut = (!turned).then(|| bands::visible(rows, start, height, max_rows));
        whole.into_iter().flatten().chain(cut.into_iter().flatten())
    }
}

/// Paints the box `box_idx` and its descendants through the box's transform.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_box(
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
    let mut paint = |ctx: &mut PaintCtx<'_>, list: &mut DisplayList| {
        paint_box_and_descendants(
            ctx,
            box_idx,
            scroll_x,
            scroll_y,
            is_sc_root,
            hoisted_skip,
            empty_skip,
            glyph_cache,
            list,
        )
    };
    let Some(own) = ctx.tree.transforms.get(&box_idx) else {
        return paint(ctx, list);
    };
    let (Some(layout_box), Some(data)) =
        (ctx.tree.boxes.get(box_idx), ctx.tree.internal.get(box_idx))
    else {
        return Ok(());
    };
    let (sx, sy) = if data.paint.fixed_to_viewport {
        (0.0, 0.0)
    } else {
        (scroll_x, scroll_y)
    };
    let corner = layout_box.geometry.border_rect;
    let matrix = own.at(f64::from(corner.x - sx), f64::from(corner.y - sy));
    let total = ctx.through.total.then_inner(matrix);
    // Flattened boxes, and boxes in them, have nothing to show.
    let (Some(back), Some(_)) = (matrix.inverse(), total.inverse()) else {
        return Ok(());
    };
    // Text may add a transform of its own.
    let depth = ctx.through.depth + 1;
    let nested = check_limit(
        LimitKind::TransformStackDepth,
        depth + 1,
        ctx.limits.max_transform_stack_depth,
    );
    if let Err(violation) = nested {
        if !ctx.transform_depth_logged {
            ctx.transform_depth_logged = true;
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Layout,
                violation.kind.as_str(),
                violation.to_string(),
            );
        }
        return Ok(());
    }
    let view = rounded_out(back.map_rect(ctx.view), (sx, sy));
    let scale = total.largest_scale();
    let through = Through {
        total,
        depth,
        scale: if (scale - 1.0).abs() < 1e-4 {
            1.0
        } else {
            scale as f32
        },
    };
    let outer = (ctx.view, ctx.through, ctx.in_fixed_range);
    (ctx.view, ctx.through) = (view, through);
    // Nothing in the box is drawn where it is in the viewport by itself.
    ctx.in_fixed_range = true;
    let painted = between(ctx, matrix, list, paint);
    (ctx.view, ctx.through, ctx.in_fixed_range) = outer;
    painted
}

/// Paints with every length `scale` times as large, shown at its real size.
pub(super) fn larger(
    ctx: &mut PaintCtx<'_>,
    scale: f32,
    list: &mut DisplayList,
    paint: impl FnOnce(&mut PaintCtx<'_>, &mut DisplayList) -> Result<(), LumenError>,
) -> Result<(), LumenError> {
    let outer = (ctx.view, ctx.through);
    let back = 1.0 / f64::from(scale);
    let view = ctx.view;
    ctx.view = Rect::new(
        view.x * scale,
        view.y * scale,
        view.width * scale,
        view.height * scale,
    );
    ctx.through.scale = 1.0;
    let painted = between(ctx, Affine::scale(back), list, paint);
    (ctx.view, ctx.through) = outer;
    painted
}

/// Puts what `paint` gives, if anything, between the start and the end of a transform.
fn between(
    ctx: &mut PaintCtx<'_>,
    matrix: Affine,
    list: &mut DisplayList,
    paint: impl FnOnce(&mut PaintCtx<'_>, &mut DisplayList) -> Result<(), LumenError>,
) -> Result<(), LumenError> {
    list.push_item(DisplayItem::PushTransform { matrix }, ctx.limits)?;
    let start = list.items.len();
    paint(ctx, list)?;
    if list.items.len() == start {
        list.items.pop();
        return Ok(());
    }
    list.push_item(DisplayItem::PopTransform, ctx.limits)
}

/// `view`, in coordinates `scroll` away from those of the page, made to start and end at steps
/// of the page.
fn rounded_out(view: Rect, scroll: (f32, f32)) -> Rect {
    let span = |start: f32, length: f32, scroll: f32| {
        let first = ((start + scroll) / VIEW_STEP).floor() * VIEW_STEP;
        let end = ((start + length + scroll) / VIEW_STEP).ceil() * VIEW_STEP;
        (first - scroll, end - first)
    };
    let (x, width) = span(view.x, view.width, scroll.0);
    let (y, height) = span(view.y, view.height, scroll.1);
    Rect::new(x, y, width, height)
}

/// The boxes that count for the size of the page where a transform shows them, with the matrix
/// that takes them there. Where a box around the transform clips, or stays in the viewport, the
/// transform does not make the page larger.
pub(super) fn shown_extents(tree: &InternalTree) -> HashMap<usize, Affine> {
    if tree.transforms.is_empty() {
        return HashMap::new();
    }
    let mut held = vec![false; tree.boxes.len()];
    let mut stack: Vec<(usize, bool)> = tree.root.map(|root| (root, false)).into_iter().collect();
    // Each box is visited once; the bound guards against a bad tree.
    for _ in 0..tree.boxes.len() {
        let Some((idx, around)) = stack.pop() else {
            break;
        };
        let (Some(layout_box), Some(data)) = (tree.boxes.get(idx), tree.internal.get(idx)) else {
            continue;
        };
        let own = around || data.paint.fixed_to_viewport;
        held[idx] = own;
        let inside = own || data.paint.overflow_clips;
        stack.extend(layout_box.children.iter().map(|&child| (child, inside)));
    }
    placed_by_transforms(&tree.boxes, tree.root, &tree.transforms)
        .into_iter()
        .filter(|(idx, _)| !held.get(*idx).copied().unwrap_or(true))
        .collect()
}
