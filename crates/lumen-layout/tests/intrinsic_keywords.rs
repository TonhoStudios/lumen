//! Intrinsic sizing keywords (`width: min-content`, `max-content`, `fit-content`), including
//! grid tracks with `overflow-wrap: anywhere` items.

use lumen_css::{compute_styles, parse_stylesheet};
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::layout_and_build_display_list;
use lumen_limits::ResourceLimits;

fn layout_html(html: &str, viewport_w: u32) -> (lumen_dom::Document, lumen_layout::LayoutTree) {
    let limits = ResourceLimits::strict_for_tests();
    let parsed = lumen_html::parse_html(html, &limits).unwrap();
    let sheets: Vec<_> = parsed
        .document
        .collect_style_texts()
        .iter()
        .map(|css| parse_stylesheet(css, &limits).unwrap())
        .collect();
    let styles = compute_styles(&parsed.document, &sheets, &limits).unwrap();
    let (tree, _) = layout_and_build_display_list(
        &parsed.document,
        &styles,
        &Font::builtin_test_font(),
        viewport_w,
        400,
        &limits,
    )
    .unwrap();
    (parsed.document, tree)
}

#[test]
fn width_max_content_min_content_and_fit_content_size_blocks() {
    let _logs = ScopedThreadLogDir::new_temp("intrinsic_width_keywords");
    let (doc, tree) = layout_html(
        "<style>\
         #max { width: max-content; }\
         #min { width: min-content; }\
         #fit-wide { width: fit-content; }\
         #fit-narrow { width: fit-content; }\
         .narrow { width: 60px; }\
         </style>\
         <div id=max>hello world</div>\
         <div id=min>hello world</div>\
         <div id=fit-wide>hello world</div>\
         <div class=narrow><div id=fit-narrow>hello world</div></div>",
        400,
    );
    let width_of = |id: &str| {
        let node = doc.get_element_by_id(id).unwrap();
        tree.find_by_node(node).unwrap().geometry.border_rect.width
    };
    let w_max = width_of("max");
    let w_min = width_of("min");
    let w_fit_wide = width_of("fit-wide");
    let w_fit_narrow = width_of("fit-narrow");

    // `max-content` fits the whole line without stretching to 400px.
    assert!(w_max > w_min && w_max < 200.0, "max={w_max}, min={w_min}");
    // `fit-content` uses `max-content` when it fits, and clamps to available width (60px) when narrow.
    assert!((w_fit_wide - w_max).abs() < 0.5);
    assert!(
        (w_fit_narrow - 60.0).abs() < 0.5,
        "fit-narrow={w_fit_narrow}"
    );
}

#[test]
fn grid_with_width_max_content_does_not_crush_anywhere_wrapping_items() {
    let _logs = ScopedThreadLogDir::new_temp("grid_max_content_anywhere");
    let (doc, tree) = layout_html(
        "<style>\
         .track { display: grid; grid-auto-flow: column; width: max-content; }\
         .cell { padding: 0 10px; }\
         .stat { display: inline-grid; overflow-wrap: anywhere; font-size: 24px; }\
         .pad { width: 300px; }\
         </style>\
         <div class=track>\
           <div class=pad></div>\
           <div class=cell><span id=stat class=stat><span>225M+</span></span></div>\
           <div class=pad></div>\
         </div>",
        200,
    );
    let stat = doc.get_element_by_id("stat").unwrap();
    let rect = tree.find_by_node(stat).unwrap().geometry.border_rect;
    // The 5-character stat must stay on a single line instead of collapsing to 1 char per line.
    assert!(
        rect.width > 50.0 && rect.height < 45.0,
        "expected single-line stat, got {rect:?}"
    );
}
