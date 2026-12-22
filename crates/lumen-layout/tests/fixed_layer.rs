//! The display list marks where its content fixed to the viewport starts.

use std::collections::HashMap;

use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::{DisplayItem, DisplayList};
use lumen_dom::{Document, NodeId};
use lumen_error::ScopedThreadLogDir;
use lumen_font::{Font, FontRegistry};
use lumen_layout::{layout_page, LayoutInteractionState, PageInputs, PaintCache, ViewportScroll};
use lumen_limits::ResourceLimits;

fn add(doc: &mut Document, parent: NodeId, class: &str) -> NodeId {
    let id = doc.create_element("div", &[("class", class)]).unwrap();
    doc.append_child(parent, id).unwrap();
    id
}

/// The `(top, height)` of fills.
type Fills = Vec<(f32, f32)>;

/// The fills the ranges of `list` hold, and the rest.
fn fills(list: &DisplayList) -> (Fills, Fills) {
    let mut fixed = Vec::new();
    let mut page = Vec::new();
    for (index, item) in list.items.iter().enumerate() {
        if let DisplayItem::FillRect { rect, .. } = item {
            let inside = list
                .fixed_ranges
                .iter()
                .any(|&(s, e)| (s as usize..e as usize).contains(&index));
            if inside { &mut fixed } else { &mut page }.push((rect.y, rect.height));
        }
    }
    (fixed, page)
}

/// Lays out `classes` (one `div` each, in order) styled by `css`, scrolled down `scroll_y`.
fn render(css: &str, classes: &[&str], scroll_y: f32) -> DisplayList {
    render_in(css, classes, scroll_y, false)
}

/// [`render`], with the `div`s inside `<html><body>` when `in_body` is set.
fn render_in(css: &str, classes: &[&str], scroll_y: f32, in_body: bool) -> DisplayList {
    let limits = ResourceLimits::default();
    let mut doc = Document::new(limits);
    let mut root = doc.root();
    if in_body {
        let html = doc.create_element("html", &[]).unwrap();
        doc.append_child(root, html).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        doc.append_child(html, body).unwrap();
        root = body;
    }
    for class in classes {
        add(&mut doc, root, class);
    }
    let sheet = parse_stylesheet(css, &limits).unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    let fonts = FontRegistry::new(Font::builtin_test_font());
    let images = HashMap::new();
    let inputs = PageInputs {
        doc: &doc,
        styles: &styles,
        fonts: &fonts,
        images: &images,
        limits: &limits,
    };
    let scroll = ViewportScroll {
        scroll_x: 0.0,
        scroll_y,
    };
    let state = LayoutInteractionState::default();
    let (_, list, _) = layout_page(
        &inputs,
        (200, 200),
        scroll,
        &state,
        &mut PaintCache::default(),
    )
    .unwrap();
    list
}

const CSS: &str = "body{margin:0} .page{height:2000px;background:#ddd} \
    .banner{position:fixed;bottom:0;left:0;width:200px;height:40px;background:#a00;z-index:5} \
    .empty{position:fixed;top:0;width:10px;height:10px}";

#[test]
fn fixed_content_is_marked_where_it_starts() {
    let _log = ScopedThreadLogDir::new_temp("fixed_layer_marked");
    for scroll_y in [0.0, 300.0] {
        let list = render(CSS, &["page", "banner"], scroll_y);
        assert_eq!(list.fixed_ranges.len(), 1, "one fixed banner");
        let (start, end) = list.fixed_ranges[0];
        let (start, end) = (start as usize, end as usize);
        let fixed = &list.items[start..end];
        // The banner sits at the bottom of the viewport however far the page scrolled.
        assert!(
            fixed.iter().any(|item| matches!(
                item,
                DisplayItem::FillRect { rect, .. } if rect.y == 160.0 && rect.height == 40.0
            )),
            "{fixed:?}"
        );
        assert!(!list.items[..start]
            .iter()
            .chain(&list.items[end..])
            .any(|item| matches!(
                item,
                DisplayItem::FillRect { rect, .. } if rect.y == 160.0 && rect.height == 40.0
            )));
    }
}

#[test]
fn pages_without_drawn_fixed_content_have_no_mark() {
    let _log = ScopedThreadLogDir::new_temp("fixed_layer_none");
    assert!(render(CSS, &["page"], 0.0).fixed_ranges.is_empty());
    // A fixed box that draws nothing marks nothing.
    assert!(render(CSS, &["page", "empty"], 0.0).fixed_ranges.is_empty());
}

/// Whether `list` opens a clip.
fn clips(list: &DisplayList) -> bool {
    list.items
        .iter()
        .any(|item| matches!(item, DisplayItem::PushClip { .. }))
}

#[test]
fn root_overflow_applies_to_the_viewport_not_the_root_box() {
    let _log = ScopedThreadLogDir::new_temp("fixed_layer_root_overflow");
    for (css, clipped) in [
        ("html{overflow:scroll}", false),
        ("body{overflow:hidden}", false),
        // With the root's overflow taken, `<body>` keeps its own.
        ("html{overflow:auto} body{overflow:hidden}", true),
    ] {
        let css = format!("{CSS} {css}");
        let list = render_in(&css, &["page", "banner"], 300.0, true);
        assert_eq!(clips(&list), clipped, "{css}");
        assert!(!list.fixed_ranges.is_empty(), "{css}");
    }
}

#[test]
fn stuck_sticky_boxes_are_drawn_where_they_are_in_the_viewport() {
    let _log = ScopedThreadLogDir::new_temp("fixed_layer_sticky");
    let css = "body{margin:0} .lead{height:100px;background:#eee} \
        .side{position:sticky;top:10px;height:50px;background:#00a} \
        .page{height:2000px;background:#ddd}";
    let classes = ["lead", "side", "page"];
    // In normal flow the sidebar scrolls with the page.
    let (fixed, _) = fills(&render(css, &classes, 0.0));
    assert!(fixed.is_empty(), "{fixed:?}");
    // Stuck, it stays 10 pixels from the top of the viewport.
    let list = render(css, &classes, 400.0);
    let (fixed, page) = fills(&list);
    assert_eq!(fixed, vec![(10.0, 50.0)]);
    assert!(!page.contains(&(10.0, 50.0)));
}
