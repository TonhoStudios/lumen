//! Percentage padding resolves against the width of the containing block, on every side.

use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::Rect;
use lumen_dom::{Document, NodeId};
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::{layout_with_state, LayoutInteractionState, LayoutTree, ViewportScroll};
use lumen_limits::ResourceLimits;

/// `<div class=outer><div class=inner></div></div>` styled by `css`, in a 400px viewport.
fn layout(css: &str) -> (LayoutTree, NodeId, NodeId) {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let outer = doc.create_element("div", &[("class", "outer")]).unwrap();
    doc.append_child(doc.root(), outer).unwrap();
    let inner = doc.create_element("div", &[("class", "inner")]).unwrap();
    doc.append_child(outer, inner).unwrap();
    let sheet = parse_stylesheet(
        &format!("body{{margin:0}} .outer{{width:200px}} {css}"),
        &limits,
    )
    .unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    let (tree, _) = layout_with_state(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        &Default::default(),
        400,
        300,
        ViewportScroll::default(),
        &LayoutInteractionState::default(),
        &limits,
    )
    .unwrap();
    (tree, outer, inner)
}

fn rects(tree: &LayoutTree, id: NodeId) -> (Rect, Rect) {
    let geometry = &tree.find_by_node(id).unwrap().geometry;
    (geometry.border_rect, geometry.content_rect)
}

#[test]
fn vertical_padding_percentages_use_the_containing_width() {
    let _log = ScopedThreadLogDir::new_temp("padding_percent_block");
    // The aspect-ratio idiom: a 16:9 box from `padding-top: 56.25%`.
    let (tree, _, inner) = layout(".inner{padding-top:56.25%}");
    let (border, content) = rects(&tree, inner);
    assert_eq!((border.width, border.height), (200.0, 112.5));
    assert_eq!(content.height, 0.0);

    let (tree, _, inner) = layout(".inner{padding:10% calc(5% + 4px) 0 5%;height:20px}");
    let (border, content) = rects(&tree, inner);
    assert_eq!(content.y - border.y, 20.0);
    assert_eq!(content.x - border.x, 10.0);
    assert_eq!(border.x + border.width - (content.x + content.width), 14.0);
    assert_eq!(border.height, 40.0);
}

#[test]
fn flex_and_grid_items_use_their_container_or_area_width() {
    let _log = ScopedThreadLogDir::new_temp("padding_percent_flex_grid");
    let (tree, _, inner) = layout(".outer{display:flex} .inner{padding-top:50%;width:10px}");
    assert_eq!(rects(&tree, inner).0.height, 100.0);

    let (tree, _, inner) =
        layout(".outer{display:grid;grid-template-columns:100px 100px} .inner{padding-bottom:20%}");
    assert_eq!(
        rects(&tree, inner).0.height,
        20.0,
        "20% of the 100px grid area"
    );
}

#[test]
fn positioned_boxes_and_containers_use_their_containing_block() {
    let _log = ScopedThreadLogDir::new_temp("padding_percent_positioned");
    let (tree, outer, inner) = layout(
        ".outer{position:relative;padding:10%} .inner{position:absolute;top:0;left:0;padding-left:50%}",
    );
    let (outer_border, outer_content) = rects(&tree, outer);
    // The outer box's 10% is of the 400px viewport; the inner box's 50% of the outer padding box.
    assert_eq!(outer_content.x - outer_border.x, 40.0);
    assert_eq!(rects(&tree, inner).0.width, 140.0);

    // Intrinsic sizes count percentage padding as zero, then the used padding applies.
    let (tree, _, inner) = layout(".outer{display:flex} .inner{padding-left:10%}");
    let (border, content) = rects(&tree, inner);
    assert_eq!(content.x - border.x, 20.0);
    assert_eq!(content.width, 0.0);
}
