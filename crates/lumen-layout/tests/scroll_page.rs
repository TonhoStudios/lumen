//! A page drawn again at another scroll offset from its kept layout is the page laid out there.

use std::collections::HashMap;

use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::{DisplayItem, SharedPixels};
use lumen_dom::{Document, NodeId};
use lumen_error::ScopedThreadLogDir;
use lumen_font::{Font, FontRegistry};
use lumen_layout::{
    layout_page, scroll_page, LayoutImage, LayoutInteractionState, PageInputs, PaintCache,
    ViewportScroll,
};
use lumen_limits::ResourceLimits;

const CSS: &str = "body{margin:0} .tall{height:3000px;background-image:url(tile);\
    box-shadow:0 0 12px #123} .hold{height:700px;overflow:visible} \
    .bar{position:sticky;top:10px;height:200px;background:#0a0} \
    .inner{position:sticky;top:40px;height:20px;background:#a00;transform:translate(3px,5px)} \
    .grad{height:80px;background-image:linear-gradient(red,blue)} \
    .drawer{position:fixed;top:0;left:0;width:90px;height:300px} \
    .pinned{position:sticky;top:0;height:10px;background:#00a}";

fn add(doc: &mut Document, parent: NodeId, tag: &str, class: &str) -> NodeId {
    let id = doc.create_element(tag, &[("class", class)]).unwrap();
    doc.append_child(parent, id).unwrap();
    id
}

fn at(scroll_y: f32) -> ViewportScroll {
    ViewportScroll {
        scroll_x: 0.0,
        scroll_y,
    }
}

/// The images a list draws.
fn images(items: &[DisplayItem]) -> Vec<&SharedPixels> {
    items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::DrawImage { rgba_pixels, .. } => Some(rgba_pixels),
            _ => None,
        })
        .collect()
}

#[test]
fn scrolling_a_kept_layout_gives_what_laying_out_again_gives() {
    let _log = ScopedThreadLogDir::new_temp("scroll_page");
    let limits = ResourceLimits::default();
    let mut doc = Document::new(limits);
    let root = doc.root();
    let hold = add(&mut doc, root, "div", "hold");
    let bar = add(&mut doc, hold, "div", "bar");
    let spacer = add(&mut doc, bar, "div", "grad");
    let inner = add(&mut doc, bar, "div", "inner");
    let text = doc.create_text("sticky text").unwrap();
    doc.append_child(inner, text).unwrap();
    let _ = spacer;
    add(&mut doc, root, "div", "tall");
    let drawer = add(&mut doc, root, "div", "drawer");
    let pinned = add(&mut doc, drawer, "div", "pinned");

    let sheet = parse_stylesheet(CSS, &limits).unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    let fonts = FontRegistry::new(Font::builtin_test_font());
    let images_by_src = HashMap::from([(
        "tile".to_owned(),
        LayoutImage::new(1, 2, vec![1, 2, 3, 255, 4, 5, 6, 255]),
    )]);
    let inputs = PageInputs {
        doc: &doc,
        styles: &styles,
        fonts: &fonts,
        images: &images_by_src,
        limits: &limits,
    };
    let state = LayoutInteractionState::default();
    let viewport = (300, 400);
    let mut cache = PaintCache::default();
    let (mut tree, mut last, mut kept) =
        layout_page(&inputs, viewport, at(0.0), &state, &mut cache).unwrap();

    // Down past every sticky limit, and back up to the start.
    for y in [
        40.0, 80.0, 333.0, 600.0, 640.0, 1560.0, 1600.0, 3000.0, 80.0, 0.0,
    ] {
        let list = scroll_page(&inputs, &mut tree, &mut kept, at(y), &mut cache).unwrap();
        let mut fresh_cache = PaintCache::default();
        let (fresh_tree, fresh_list, _) =
            layout_page(&inputs, viewport, at(y), &state, &mut fresh_cache).unwrap();
        assert!(list == fresh_list, "display list at {y}");
        assert!(tree == fresh_tree, "layout tree at {y}");
        // A sticky box in a fixed one stays put, however far the page scrolls.
        let rect = tree.find_by_node(pinned).unwrap().geometry.border_rect;
        assert_eq!(rect.y, 0.0);
        if y == 1600.0 {
            // 40 pixels on, the page shows the same pieces of its layers.
            let ids = |items| images(items).iter().map(|p| p.id()).collect::<Vec<_>>();
            assert!(!ids(&list.items).is_empty());
            assert_eq!(ids(&list.items), ids(&last.items));
        }
        last = list;
    }
    assert!(cache.kept_pixel_bytes() > 0);
}
