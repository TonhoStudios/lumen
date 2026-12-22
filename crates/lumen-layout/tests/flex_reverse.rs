//! `row-reverse`, `column-reverse` and `wrap-reverse` place flex items from the end of an axis.

use lumen_css::{compute_styles, parse_stylesheet};
use lumen_dom::{Document, NodeId};
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::{layout_with_state, LayoutInteractionState, ViewportScroll};
use lumen_limits::ResourceLimits;

/// Lays out a container `#c` with three empty items and returns each item's `(x, y)`.
fn item_positions(container: &str, items: &str) -> Vec<(f32, f32)> {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let parent = doc.create_element("div", &[("id", "c")]).unwrap();
    doc.append_child(doc.root(), parent).unwrap();
    let children: Vec<NodeId> = (0..3)
        .map(|_| {
            let child = doc.create_element("div", &[]).unwrap();
            doc.append_child(parent, child).unwrap();
            child
        })
        .collect();
    let css = format!("body{{margin:0}} #c{{display:flex;{container}}} #c>div{{{items}}}");
    let sheet = parse_stylesheet(&css, &limits).unwrap();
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
    children
        .iter()
        .map(|&child| {
            let rect = tree.find_by_node(child).unwrap().geometry.border_rect;
            (rect.x, rect.y)
        })
        .collect()
}

#[test]
fn row_reverse_starts_at_the_right_edge() {
    let _log = ScopedThreadLogDir::new_temp("flex_row_reverse");
    let xs: Vec<f32> = item_positions("flex-direction:row-reverse", "width:50px;height:10px")
        .iter()
        .map(|p| p.0)
        .collect();
    assert_eq!(xs, [350.0, 300.0, 250.0]);
    // The margin at the start of a reversed row is the right one.
    let xs: Vec<f32> = item_positions(
        "flex-flow:row-reverse",
        "width:50px;height:10px;margin-right:10px",
    )
    .iter()
    .map(|p| p.0)
    .collect();
    assert_eq!(xs, [340.0, 280.0, 220.0]);
    // `flex-end` packs a reversed row at the left.
    let xs: Vec<f32> = item_positions(
        "flex-direction:row-reverse;justify-content:flex-end",
        "width:50px;height:10px",
    )
    .iter()
    .map(|p| p.0)
    .collect();
    assert_eq!(xs, [100.0, 50.0, 0.0]);
}

#[test]
fn column_reverse_stacks_from_the_bottom() {
    let _log = ScopedThreadLogDir::new_temp("flex_column_reverse");
    let ys: Vec<f32> = item_positions(
        "flex-direction:column-reverse;gap:5px",
        "width:50px;height:10px",
    )
    .iter()
    .map(|p| p.1)
    .collect();
    assert_eq!(ys, [30.0, 15.0, 0.0]);
    let ys: Vec<f32> = item_positions("flex-direction:column-reverse;height:100px", "height:10px")
        .iter()
        .map(|p| p.1)
        .collect();
    assert_eq!(ys, [90.0, 80.0, 70.0]);
}

#[test]
fn wrap_reverse_stacks_lines_upwards() {
    let _log = ScopedThreadLogDir::new_temp("flex_wrap_reverse");
    let positions = item_positions(
        "flex-wrap:wrap-reverse;width:120px",
        "width:50px;height:10px",
    );
    assert_eq!(positions, [(0.0, 10.0), (50.0, 10.0), (0.0, 0.0)]);
}
