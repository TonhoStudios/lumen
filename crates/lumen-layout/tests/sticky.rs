//! `position: sticky` keeps its place until the scroll would carry it past its inset, and
//! never leaves its containing block.

use lumen_css::{compute_styles, parse_stylesheet};
use lumen_dom::{Document, NodeId};
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::{layout_with_state, LayoutInteractionState, ViewportScroll};
use lumen_limits::ResourceLimits;

fn add(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
    let id = doc.create_element("div", &[("class", class)]).unwrap();
    doc.append_child(parent, id).unwrap();
    id
}

/// A 300px header, then a 600px section holding a sticky bar, then a long footer.
/// Returns the bar's top edge in page coordinates.
fn bar_top(css: &str, scroll_y: f32) -> f32 {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let root = doc.root();
    add(&mut doc, root, "header");
    let section = add(&mut doc, root, "section");
    let bar = add(&mut doc, section, "bar");
    add(&mut doc, root, "footer");
    let sheet = parse_stylesheet(
        &format!(
            "body{{margin:0}} .header{{height:300px}} .section{{height:600px}} \
             .bar{{height:40px}} .footer{{height:2000px}} {css}"
        ),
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
        500,
        ViewportScroll {
            scroll_x: 0.0,
            scroll_y,
        },
        &LayoutInteractionState::default(),
        &limits,
    )
    .unwrap();
    tree.find_by_node(bar).unwrap().geometry.border_rect.y
}

#[test]
fn sticky_top_moves_only_once_scrolled_past_and_stops_at_its_container() {
    let _log = ScopedThreadLogDir::new_temp("sticky_top");
    let css = ".bar{position:sticky;top:80px}";
    assert_eq!(bar_top(css, 0.0), 300.0, "in view: normal flow");
    assert_eq!(bar_top(css, 220.0), 300.0, "exactly at the inset");
    assert_eq!(
        bar_top(css, 400.0),
        480.0,
        "pinned 80px below the top of the viewport"
    );
    assert_eq!(
        bar_top(css, 1000.0),
        860.0,
        "held at the bottom of its section"
    );
}

#[test]
fn sticky_bottom_pulls_the_box_up_into_view() {
    let _log = ScopedThreadLogDir::new_temp("sticky_bottom");
    let css = ".section{padding-top:100px;height:500px} .bar{position:sticky;bottom:10px;margin-top:400px}";
    // In flow at 800px, below the 500px viewport: pulled up to end 10px above its bottom edge.
    assert_eq!(bar_top(css, 0.0), 450.0);
    assert_eq!(bar_top(css, 400.0), 800.0, "back in flow once visible");
}

#[test]
fn sticky_inside_a_scroll_container_ignores_the_viewport() {
    let _log = ScopedThreadLogDir::new_temp("sticky_scroller");
    let css = ".section{overflow:auto} .bar{position:sticky;top:0}";
    assert_eq!(bar_top(css, 400.0), 300.0, "the section is not scrolled");
}
