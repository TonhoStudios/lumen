use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::{DisplayItem, DisplayList};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::layout_and_build_display_list;
use lumen_limits::ResourceLimits;

fn render(css: &str, text: &str) -> DisplayList {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let parent = doc.create_element("div", &[]).unwrap();
    let child = doc.create_element("span", &[]).unwrap();
    let node = doc.create_text(text).unwrap();
    doc.append_child(doc.root(), parent).unwrap();
    doc.append_child(parent, child).unwrap();
    doc.append_child(child, node).unwrap();
    let sheet = parse_stylesheet(css, &limits).unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    layout_and_build_display_list(&doc, &styles, &Font::builtin_test_font(), 400, 200, &limits)
        .unwrap()
        .1
}

#[test]
fn text_shadow_keeps_the_same_spacing_as_the_foreground() {
    let _logs = ScopedThreadLogDir::new_temp("spacing_shadow");
    let dl = render(
        "div{letter-spacing:2px;word-spacing:4px;text-shadow:3px 2px red}",
        "A B",
    );
    assert_eq!(dl.glyphs.len(), 4);
    for i in 0..2 {
        assert!((dl.glyphs[i].x - dl.glyphs[i + 2].x - 3.0).abs() < 0.01);
    }
}

#[test]
fn inherited_spacing_moves_glyphs_and_extends_underline() {
    let _logs = ScopedThreadLogDir::new_temp("spacing_line");
    let simple = render("div{font-size:20px}span{font-size:16px}", "AB C");
    let spaced=render("div{font-size:20px;letter-spacing:.1em;word-spacing:5px}span{font-size:16px;text-decoration:underline}", "AB C");
    assert_eq!(spaced.glyphs.len(), 3);
    for (index, delta) in [0.0, 2.0, 11.0].iter().enumerate() {
        assert!((spaced.glyphs[index].x - simple.glyphs[index].x - delta).abs() < 0.01);
    }
    let width = Font::builtin_test_font().measure_text("AB C", 16.0) + 13.0;
    assert!(spaced.items.iter().any(
        |item| matches!(item,DisplayItem::FillRect{rect,..} if (rect.width-width).abs()<0.01)
    ));
}

#[test]
fn preserved_spaces_and_negative_tracking_use_the_same_advances_as_layout() {
    let _logs = ScopedThreadLogDir::new_temp("spacing_spaces");
    let dl = render(
        "div{white-space:pre-wrap;word-spacing:3px;letter-spacing:-1px;font-size:16px}",
        "A   B",
    );
    let expected = Font::builtin_test_font().measure_text("A   ", 16.0) + 5.0;
    assert!((dl.glyphs[1].x - dl.glyphs[0].x - expected).abs() < 0.01);
    let tight = render("div{letter-spacing:-100px}", "ABC");
    assert_eq!(tight.glyphs.len(), 3);
    assert_eq!(tight.glyphs[0].x, tight.glyphs[2].x);
}

#[test]
fn spacing_changes_breaks_and_invalid_values_preserve_the_cascade() {
    let logs = ScopedThreadLogDir::new_temp("spacing_wrap");
    let width = Font::builtin_test_font().measure_text("AB", 16.0) + 1.0;
    let css =
        format!("div{{width:{width}px;font-size:16px;overflow-wrap:anywhere;letter-spacing:3px}}");
    let split = render(
        &format!("{css} span{{letter-spacing:inherit;letter-spacing:invalid-probe}}"),
        "AB",
    );
    assert!(split.glyphs[1].y > split.glyphs[0].y);
    let reset = render(&format!("{css} span{{letter-spacing:normal}}"), "AB");
    assert_eq!(reset.glyphs[0].y, reset.glyphs[1].y);
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("CSS_TEXT_SPACING_UNSUPPORTED"));
    assert!(!low.contains("invalid-probe"));
}
