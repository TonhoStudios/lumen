//! Settles `@container` rules, whose conditions test the size of boxes.
//!
//! The cascade can only test a container once a layout has sized it. When the
//! sheets have container queries, the document is laid out with its current
//! styles, the content boxes of its query containers are read, and styles are
//! computed again with those sizes, until the sizes stop changing or
//! [`MAX_CONTAINER_PASSES`] layouts have run. Pages without `@container` rules
//! skip all of this.

use std::sync::Arc;

use lumen_css::{
    compute_styles_prepared, compute_styles_with_state, sheets_have_container_queries,
    ComputedStyle, ContainerSizes, InteractionState as CssInteractionState, PreparedSheets,
    SizedContainer, Stylesheet,
};
use lumen_dom::Document;
use lumen_error::LumenError;
#[cfg(test)]
use lumen_layout::LayoutTree;
use lumen_layout::{MeasuredPage, PageInputs};
use lumen_limits::ResourceLimits;

/// Most layouts run to settle the container sizes of one frame. A page whose
/// sizes keep changing (a query that resizes its own container) stops here and
/// keeps the styles of the last sizes found, as browsers stop at a fixed point.
pub(crate) const MAX_CONTAINER_PASSES: usize = 3;

/// Whether any element in `styles` establishes a query container.
pub(crate) fn styles_have_containers(styles: &[ComputedStyle]) -> bool {
    styles.iter().any(|style| style.container.is_container())
}

/// The query containers of a [`MeasuredPage`] and their content-box sizes.
pub(crate) fn measured_containers_from_page(
    page: &MeasuredPage,
    styles: &[ComputedStyle],
) -> ContainerSizes {
    ContainerSizes::new(
        page.container_boxes
            .iter()
            .filter_map(|&(node, rect)| {
                let spec = styles.get(node.0 as usize)?.container;
                spec.is_container().then(|| SizedContainer {
                    node,
                    spec,
                    width: finite(rect.width),
                    height: finite(rect.height),
                })
            })
            .collect(),
    )
}

/// The query containers of a laid-out document and their content-box sizes.
#[cfg(test)]
pub(crate) fn measured_containers(tree: &LayoutTree, styles: &[ComputedStyle]) -> ContainerSizes {
    ContainerSizes::new(
        tree.boxes
            .iter()
            .filter_map(|lbox| {
                let node = lbox.node_id?;
                let spec = styles.get(node.0 as usize)?.container;
                spec.is_container().then(|| {
                    let rect = lbox.geometry.content_rect;
                    SizedContainer {
                        node,
                        spec,
                        width: finite(rect.width),
                        height: finite(rect.height),
                    }
                })
            })
            .collect(),
    )
}

fn finite(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

/// Styles computed with the container sizes they settle at. `styles` were
/// computed with `css_state`, whose containers this updates; `layout` lays the
/// document out with a set of styles and the state they were computed with.
/// `prepared`, made for `sheets`, spares indexing their rules again.
#[cfg(test)]
pub(crate) fn settle_styles(
    doc: &Document,
    sheets: &[Stylesheet],
    prepared: Option<&Arc<PreparedSheets>>,
    css_state: &mut CssInteractionState,
    mut styles: Vec<ComputedStyle>,
    limits: &ResourceLimits,
    mut layout: impl FnMut(&[ComputedStyle], &CssInteractionState) -> Result<LayoutTree, LumenError>,
) -> Result<Vec<ComputedStyle>, LumenError> {
    if !sheets_have_container_queries(sheets)
        || (css_state.containers.is_empty() && !styles_have_containers(&styles))
    {
        return Ok(styles);
    }
    for _ in 0..MAX_CONTAINER_PASSES {
        let tree = layout(&styles, css_state)?;
        let sizes = measured_containers(&tree, &styles);
        if sizes.same_as(&css_state.containers) {
            break;
        }
        css_state.containers = sizes;
        styles = match prepared {
            Some(prepared) => compute_styles_prepared(doc, sheets, prepared, css_state, limits)?,
            None => compute_styles_with_state(doc, sheets, css_state, limits)?,
        };
    }
    Ok(styles)
}

/// What a layout of the document needs besides its styles.
pub(crate) struct LayoutInputs<'a> {
    pub fonts: &'a lumen_font::FontRegistry,
    pub images: &'a std::collections::HashMap<String, lumen_layout::LayoutImage>,
    pub layout_state: &'a lumen_layout::LayoutInteractionState,
    pub viewport: (u32, u32),
    pub scroll: lumen_layout::ViewportScroll,
    /// What was prepared for the sheets, when the caller keeps it.
    pub prepared: Option<&'a Arc<PreparedSheets>>,
}

/// [`settle_styles`] for a document laid out with `inputs`, its pseudo-element
/// styles computed along. Gives the settled styles and, when the sheets have
/// container queries, the state they were computed with.
pub(crate) fn settle_document_styles(
    doc: &Document,
    sheets: &[Stylesheet],
    css_state: &CssInteractionState,
    mut styles: Vec<ComputedStyle>,
    inputs: &LayoutInputs<'_>,
    limits: &ResourceLimits,
) -> Result<(Vec<ComputedStyle>, Option<CssInteractionState>), LumenError> {
    if !sheets_have_container_queries(sheets)
        || (css_state.containers.is_empty() && !styles_have_containers(&styles))
    {
        return Ok((styles, None));
    }
    let mut state = css_state.clone();
    let mut changed = false;
    let prepared = inputs.prepared;
    for _ in 0..MAX_CONTAINER_PASSES {
        let mut layout_state = inputs.layout_state.clone();
        layout_state.pseudo_styles = match prepared {
            Some(prepared) => lumen_css::compute_pseudo_styles_prepared(
                doc, sheets, prepared, &styles, &state, limits,
            )?,
            None => {
                lumen_css::compute_pseudo_styles_with_state(doc, sheets, &styles, &state, limits)?
            }
        };
        let page = lumen_layout::measure_page(
            &PageInputs {
                doc,
                styles: &styles,
                fonts: inputs.fonts,
                images: inputs.images,
                limits,
            },
            inputs.viewport,
            inputs.scroll,
            &layout_state,
        );
        let sizes = measured_containers_from_page(&page, &styles);
        if sizes.same_as(&state.containers) {
            break;
        }
        state.containers = sizes;
        changed = true;
        styles = match prepared {
            Some(prepared) => compute_styles_prepared(doc, sheets, prepared, &state, limits)?,
            None => compute_styles_with_state(doc, sheets, &state, limits)?,
        };
    }
    Ok((styles, changed.then_some(state)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_css::{compute_styles, parse_stylesheet};
    use lumen_display::Rect;
    use lumen_layout::{BoxGeometry, LayoutBox};

    fn tree_with(node: lumen_dom::NodeId, width: f32) -> LayoutTree {
        let rect = Rect::new(0.0, 0.0, width, 10.0);
        LayoutTree {
            boxes: vec![LayoutBox {
                node_id: Some(node),
                geometry: BoxGeometry {
                    content_rect: rect,
                    padding_rect: rect,
                    border_rect: rect,
                    margin_rect: rect,
                },
                children: Vec::new(),
            }],
            ..LayoutTree::default()
        }
    }

    #[test]
    fn settling_stops_after_the_pass_limit() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("container_settle_limit");
        let limits = ResourceLimits::strict_for_tests();
        let doc = lumen_html::parse_html(r#"<div id="c"><p>x</p></div>"#, &limits)
            .unwrap()
            .document;
        let sheet = parse_stylesheet(
            "#c { container-type: inline-size } @container (width > 1px) { p { color: red } }",
            &limits,
        )
        .unwrap();
        let sheets = [sheet];
        let styles = compute_styles(&doc, &sheets, &limits).unwrap();
        let node = doc.get_element_by_id("c").unwrap();
        let mut state = CssInteractionState::default();
        let mut layouts = 0;
        // A layout whose container never keeps its size.
        settle_styles(&doc, &sheets, None, &mut state, styles, &limits, |_, _| {
            layouts += 1;
            Ok(tree_with(node, layouts as f32 * 100.0))
        })
        .unwrap();
        assert_eq!(layouts, MAX_CONTAINER_PASSES);

        // Stable sizes need one layout to find them and one to confirm them.
        let styles = compute_styles(&doc, &sheets, &limits).unwrap();
        let mut state = CssInteractionState::default();
        let mut layouts = 0;
        settle_styles(&doc, &sheets, None, &mut state, styles, &limits, |_, _| {
            layouts += 1;
            Ok(tree_with(node, 300.0))
        })
        .unwrap();
        assert_eq!(layouts, 2);
        assert!(measured_containers(&tree_with(node, 300.0), &[]).is_empty());
    }
}
