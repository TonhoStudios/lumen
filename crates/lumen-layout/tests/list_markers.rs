use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::{DisplayItem, DisplayList};
use lumen_dom::Document;
use lumen_error::{ErrorTier, LumenError, ScopedThreadLogDir};
use lumen_font::Font;
use lumen_layout::{layout_with_images_and_scroll, LayoutImage, ViewportScroll};
use lumen_limits::ResourceLimits;
use std::collections::HashMap;

fn render(
    attrs: &[(&str, &str)],
    css: &str,
    limits: ResourceLimits,
) -> Result<DisplayList, LumenError> {
    render_with_images(attrs, css, limits, &HashMap::new())
}

fn render_with_images(
    attrs: &[(&str, &str)],
    css: &str,
    limits: ResourceLimits,
    images: &HashMap<String, LayoutImage>,
) -> Result<DisplayList, LumenError> {
    let mut doc = Document::new(limits);
    let ol = doc.create_element("ol", attrs)?;
    doc.append_child(doc.root(), ol)?;
    for attrs in [&[][..], &[("value", "4")], &[]] {
        let item = doc.create_element("li", attrs)?;
        let text = doc.create_text("X")?;
        doc.append_child(ol, item)?;
        doc.append_child(item, text)?;
    }
    let sheet = parse_stylesheet(css, &limits)?;
    let styles = compute_styles(&doc, &[sheet], &limits)?;
    let (_, dl) = layout_with_images_and_scroll(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        images,
        600,
        300,
        ViewportScroll::default(),
        &limits,
    )?;
    Ok(dl)
}
fn text(attrs: &[(&str, &str)], css: &str) -> String {
    render(attrs, css, ResourceLimits::strict_for_tests())
        .unwrap()
        .glyphs
        .iter()
        .map(|g| g.codepoint)
        .filter(|c| !c.is_whitespace())
        .collect()
}

#[test]
fn reversed_lists_restart_and_css_overrides_html_type() {
    let _logs = ScopedThreadLogDir::new_temp("ordered");
    assert_eq!(text(&[("reversed", "")], ""), "3.X4.X3.X");
    let attrs = [("type", "A"), ("start", "27")];
    assert_eq!(text(&attrs, ""), "AA.XD.XE.X");
    assert_eq!(
        text(&attrs, "ol{list-style:inside lower-roman}"),
        "xxvii.Xiv.Xv.X"
    );
    assert_eq!(
        text(
            &[("start", "bad")],
            "ol{list-style-type:decimal-leading-zero}"
        ),
        "01.X04.X05.X"
    );
    assert_eq!(
        text(&[("start", "-3")], "ol{list-style:upper-alpha}"),
        "-3.XD.XE.X"
    );
}

#[test]
fn hiding_a_marker_keeps_its_counter_but_hiding_the_item_removes_it() {
    let _logs = ScopedThreadLogDir::new_temp("hidden_marker");
    assert_eq!(text(&[], "li:nth-child(2){list-style:none}"), "1.XX5.X");
    assert_eq!(text(&[], "li:nth-child(2){display:none}"), "1.X2.X");
    assert_eq!(text(&[], "li{display:block}"), "XXX");
    assert_eq!(text(&[], "ol{list-style:none}"), "XXX");
}

#[test]
fn invalid_shorthand_preserves_previous_markers_and_redacts_input() {
    let logs = ScopedThreadLogDir::new_temp("invalid_marker");
    assert_eq!(
        text(
            &[],
            "ol{list-style:upper-roman;list-style:none invalid-probe;list-style-position:disc}"
        ),
        "I.XIV.XV.X"
    );
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("CSS_LIST_STYLE_UNSUPPORTED"));
    assert!(!low.contains("invalid-probe"));
}

#[test]
fn outside_shapes_preserve_text_coordinates_and_consume_display_budget() {
    let _logs = ScopedThreadLogDir::new_temp("marker_display");
    let mut limits = ResourceLimits::strict_for_tests();
    let css = "ol{list-style:square outside}";
    let dl = render(&[], css, limits).unwrap();
    let no_markers = render(&[], "ol{list-style:none}", limits).unwrap();
    assert_eq!(dl.glyphs, no_markers.glyphs);
    assert_eq!(
        dl.items
            .iter()
            .filter(|i| matches!(i, DisplayItem::FillRect { .. }))
            .count(),
        3
    );
    limits.max_display_items = dl.items.len() - 1;
    assert_eq!(
        render(&[], css, limits).unwrap_err().tier,
        ErrorTier::Medium
    );
}

fn marker_images() -> HashMap<String, LayoutImage> {
    HashMap::from([(
        "Mark A.png".to_owned(),
        LayoutImage {
            width: 8,
            height: 10,
            rgba_pixels: vec![255; 320].into(),
        },
    )])
}

#[test]
fn image_markers_respect_position_cascade_case_and_reset() {
    let _logs = ScopedThreadLogDir::new_temp("list_images");
    let limits = ResourceLimits::strict_for_tests();
    let css = r#"ol{list-style:url("Mark A.png") outside none}li:nth-child(2){list-style-position:inside}li:last-child{list-style:none}"#;
    let dl = render_with_images(&[], css, limits, &marker_images()).unwrap();
    let rects: Vec<_> = dl
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::DrawImage { rect, .. } => Some(*rect),
            _ => None,
        })
        .collect();
    assert_eq!(rects.len(), 2);
    assert_eq!((rects[0].width, rects[0].height), (8.0, 10.0));
    assert!(rects[0].x < rects[1].x && rects[0].y < rects[1].y);
    assert_eq!(dl.glyphs.len(), 3);
    assert!(dl.glyphs[1].x > dl.glyphs[0].x);
    assert_eq!(dl.glyphs[0].x, dl.glyphs[2].x);
}

#[test]
fn unavailable_invalid_and_oversized_images_keep_decimal_fallback() {
    let logs = ScopedThreadLogDir::new_temp("list_fallback");
    let mut limits = ResourceLimits::strict_for_tests();
    let css = r#"ol{list-style-image:url("Mark A.png");list-style-image:url(bad) url(other)}"#;
    let expected = render(&[], "", limits).unwrap();
    assert_eq!(render(&[], css, limits).unwrap(), expected);
    let mut images = marker_images();
    let image = images.get_mut("Mark A.png").unwrap();
    let mut short = image.rgba_pixels.to_vec();
    short.pop();
    image.rgba_pixels = short.into();
    assert_eq!(
        render_with_images(&[], css, limits, &images).unwrap(),
        expected
    );
    limits.max_image_width = 7;
    assert_eq!(
        render_with_images(&[], css, limits, &marker_images()).unwrap(),
        expected
    );
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
    assert_eq!(medium.matches("INVALID_IMAGE_PIXELS").count(), 1);
    assert!(medium.contains("IMAGE_WIDTH"));
    assert!(!medium.contains("Mark A"));
}

#[test]
fn repeated_marker_pixels_obey_the_css_image_frame_budget() {
    let logs = ScopedThreadLogDir::new_temp("list_image_budget");
    let mut limits = ResourceLimits::strict_for_tests();
    limits.max_ipc_frame_bytes = 320;
    let css = r#"ol{list-style-image:url("Mark A.png")}"#;
    let dl = render_with_images(&[], css, limits, &marker_images()).unwrap();
    assert_eq!(
        dl.items
            .iter()
            .filter(|i| matches!(i, DisplayItem::DrawImage { .. }))
            .count(),
        1
    );
    assert_eq!(dl.glyphs.len(), 3);
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
    assert_eq!(medium.matches("CSS_TILE_BYTES").count(), 1);
}
