//! `::before` and `::after` as flex and grid items.
//!
//! A flex or grid container's generated content takes part in its layout like
//! its children: in-flow pseudo-elements become items placed before and after
//! the children, and positioned ones leave the flow.

use lumen_css::{AlignItems, ComputedStyle, PseudoElement};
use lumen_dom::NodeId;

use crate::block::{
    active_pseudo_style, measure_pseudo_border_height, measure_pseudo_intrinsic_widths,
};
use crate::inline::IntrinsicWidths;
use crate::tree::{
    clamp_border_size, dimension_to_content, is_out_of_flow, resolve_dimension, BudgetTracker,
    LayoutReadCtx,
};

/// Where a pseudo-element of a flex or grid container goes.
pub(crate) enum Placement {
    Item,
    OutOfFlow,
}

/// The pseudo-element `pseudo` of `owner`, when it generates a box.
pub(crate) fn placement(
    ctx: &LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
) -> Option<Placement> {
    let style = active_pseudo_style(ctx, owner, pseudo)?;
    Some(if is_out_of_flow(style) {
        Placement::OutOfFlow
    } else {
        Placement::Item
    })
}

/// The pseudo-element's style. Items are only created for pseudo-elements
/// that have one, so the owner's style is an unreachable fallback.
pub(crate) fn style<'a>(
    ctx: &'a LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
) -> &'a ComputedStyle {
    ctx.pseudo_style(owner, pseudo)
        .unwrap_or_else(|| ctx.style_of(owner))
}

/// Border-box intrinsic widths.
pub(crate) fn intrinsic(
    ctx: &LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
    budget: &mut BudgetTracker,
) -> IntrinsicWidths {
    measure_pseudo_intrinsic_widths(ctx, owner, pseudo, style(ctx, owner, pseudo), budget)
}

/// Border-box height when laid out at `border_w` in a container `content_w` wide.
pub(crate) fn height_at(
    ctx: &LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
    border_w: f32,
    content_w: f32,
    budget: &mut BudgetTracker,
) -> f32 {
    measure_pseudo_border_height(
        ctx,
        owner,
        pseudo,
        style(ctx, owner, pseudo),
        border_w,
        Some(content_w),
        budget,
    )
}

/// Border-box width in a column container: stretched unless aligned otherwise.
#[allow(clippy::too_many_arguments)]
pub(crate) fn column_width(
    ctx: &LayoutReadCtx<'_>,
    owner: NodeId,
    pseudo: PseudoElement,
    container_style: &ComputedStyle,
    container_content_w: f32,
    h_margins: f32,
    h_pad_border: f32,
    has_h_auto_margin: bool,
    budget: &mut BudgetTracker,
) -> f32 {
    let item_style = style(ctx, owner, pseudo);
    let clamp = |w: f32| {
        clamp_border_size(
            w,
            item_style.min_width,
            item_style.max_width,
            Some(container_content_w),
            h_pad_border,
            item_style.box_sizing,
        )
    };
    if let Some(w) = resolve_dimension(item_style.width, Some(container_content_w)) {
        return clamp(dimension_to_content(w, h_pad_border, item_style.box_sizing) + h_pad_border);
    }
    let avail = (container_content_w - h_margins).max(h_pad_border);
    let alignment = item_style.align_self.unwrap_or(container_style.align_items);
    if !has_h_auto_margin && alignment == AlignItems::Stretch {
        clamp(avail)
    } else {
        let w = intrinsic(ctx, owner, pseudo, budget);
        clamp(w.max_content.min(avail).max(w.min_content))
    }
}
