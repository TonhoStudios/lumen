//! Absolutely and fixed positioned `::before` / `::after` boxes.
//!
//! These leave the flow of their owner like positioned elements do: they take
//! no space where they are generated and are placed against their containing
//! block once it is known, starting from their static position.

use lumen_css::{Dimension, PseudoElement};
use lumen_display::Rect;
use lumen_dom::NodeId;

use crate::block::{
    layout_pseudo_box_commit_at_position, measure_pseudo_border_height,
    measure_pseudo_intrinsic_widths,
};
use crate::tree::{
    clamp_border_size, dimension_to_content, resolve_border_widths, resolve_dimension,
    resolve_padding, BudgetTracker, InternalTree, LayoutQueues, LayoutReadCtx,
};

/// Lays out a positioned pseudo-element inside `cb_rect`, its containing block's
/// padding box, returning the new box's index.
#[allow(clippy::too_many_arguments)]
pub(crate) fn commit(
    ctx: &LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
    static_x: f32,
    static_y: f32,
    cb_rect: Rect,
    tree: &mut InternalTree,
    queues: &mut LayoutQueues,
    budget: &mut BudgetTracker,
) -> Option<usize> {
    let style = ctx.pseudo_style(owner, pseudo)?;
    let padding = resolve_padding(style, Some(cb_rect.width));
    let border = resolve_border_widths(style);
    let h_pb = padding.left + padding.right + border.left + border.right;
    let v_pb = padding.top + padding.bottom + border.top + border.bottom;
    let cb_w = Some(cb_rect.width);
    let cb_h = Some(cb_rect.height);

    let mt = resolve_dimension(style.margin.top, cb_w).unwrap_or(0.0);
    let mr = resolve_dimension(style.margin.right, cb_w).unwrap_or(0.0);
    let mb = resolve_dimension(style.margin.bottom, cb_w).unwrap_or(0.0);
    let ml = resolve_dimension(style.margin.left, cb_w).unwrap_or(0.0);
    let left = resolve_dimension(style.left, cb_w);
    let right = resolve_dimension(style.right, cb_w);
    let top = resolve_dimension(style.top, cb_h);
    let bottom = resolve_dimension(style.bottom, cb_h);

    let clamp_w = |border_w: f32| {
        clamp_border_size(
            border_w,
            style.min_width,
            style.max_width,
            cb_w,
            h_pb,
            style.box_sizing,
        )
    };
    let border_w = if let Some(w) = resolve_dimension(style.width, cb_w) {
        clamp_w(dimension_to_content(w, h_pb, style.box_sizing) + h_pb)
    } else if let (Some(l), Some(r)) = (left, right) {
        clamp_w((cb_rect.width - l - r - ml - mr).max(h_pb))
    } else {
        let intrinsic = measure_pseudo_intrinsic_widths(ctx, owner, pseudo, style, budget);
        let avail =
            (cb_rect.width - ml - mr - left.unwrap_or(0.0) - right.unwrap_or(0.0)).max(h_pb);
        clamp_w(intrinsic.max_content.min(avail).max(intrinsic.min_content))
    };

    let (final_ml, final_mr, border_x) = match (left, right) {
        (Some(l), Some(r))
            if style.width != Dimension::Auto
                && style.margin.left == Dimension::Auto
                && style.margin.right == Dimension::Auto =>
        {
            let half = (cb_rect.width - l - r - border_w).max(0.0) * 0.5;
            (half, half, cb_rect.x + l + half)
        }
        (Some(l), _) => (ml, mr, cb_rect.x + l + ml),
        (None, Some(r)) => (ml, mr, cb_rect.x + cb_rect.width - border_w - r - mr),
        (None, None) => (ml, mr, static_x + ml),
    };

    let clamp_h = |border_h: f32| {
        clamp_border_size(
            border_h,
            style.min_height,
            style.max_height,
            cb_h,
            v_pb,
            style.box_sizing,
        )
    };
    let forced_border_h = if let Some(h) = resolve_dimension(style.height, cb_h) {
        Some(clamp_h(
            dimension_to_content(h, v_pb, style.box_sizing) + v_pb,
        ))
    } else if let (Some(t), Some(b)) = (top, bottom) {
        Some(clamp_h((cb_rect.height - t - b - mt - mb).max(v_pb)))
    } else if top.is_none() && bottom.is_some() {
        Some(measure_pseudo_border_height(
            ctx,
            owner,
            pseudo,
            style,
            border_w,
            Some(cb_rect.width),
            budget,
        ))
    } else {
        None
    };

    let border_y = match (top, bottom) {
        (Some(t), _) => cb_rect.y + t + mt,
        (None, Some(b)) => cb_rect.y + cb_rect.height - forced_border_h.unwrap_or(0.0) - b - mb,
        (None, None) => static_y + mt,
    };

    layout_pseudo_box_commit_at_position(
        ctx,
        owner,
        pseudo,
        border_x,
        border_y,
        cb_rect.width,
        Some(border_w),
        forced_border_h,
        (mt, final_mr, mb, final_ml),
        tree,
        queues,
        budget,
    )
}
