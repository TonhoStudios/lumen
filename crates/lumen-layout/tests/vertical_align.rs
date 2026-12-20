use lumen_css::{compute_styles, parse_stylesheet};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::layout_and_build_display_list;
use lumen_limits::ResourceLimits;

fn render(rule: &str) -> (f32, f32) {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let line = doc.create_element("div", &[]).unwrap();
    doc.append_child(doc.root(), line).unwrap();
    let text = doc.create_text("A").unwrap();
    doc.append_child(line, text).unwrap();
    let span = doc.create_element("span", &[]).unwrap();
    doc.append_child(line, span).unwrap();
    let label = doc.create_text("A").unwrap();
    doc.append_child(span, label).unwrap();
    let icon = doc.create_element("i", &[]).unwrap();
    doc.append_child(line, icon).unwrap();
    let css = format!(
        "div{{display:block;line-height:60px;font-size:16px;vertical-align:top}}
         span{{display:inline;{rule}}}
         i{{display:inline-block;margin:3px 0 5px;width:10px;height:12px;{rule}}}"
    );
    let sheet = parse_stylesheet(&css, &limits).unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    let (tree, dl) =
        layout_and_build_display_list(&doc, &styles, &Font::builtin_test_font(), 400, 400, &limits)
            .unwrap();
    let y = tree.find_by_node(icon).unwrap().geometry.border_rect.y
        - tree.find_by_node(line).unwrap().geometry.content_rect.y;
    (y, dl.glyphs[1].y - dl.glyphs[0].y)
}

#[test]
fn inline_margin_boxes_follow_line_and_font_edges() {
    let _logs = ScopedThreadLogDir::new_temp("vertical_edges");
    let top = render("vertical-align:top").0;
    let bottom = render("vertical-align:bottom").0;
    assert_eq!(top, 3.0);
    assert_eq!(bottom, 43.0);
    for keyword in ["middle", "text-top", "text-bottom"] {
        let y = render(&format!("vertical-align:{keyword}")).0;
        assert!(y > top && y < bottom, "{keyword} {y}");
    }
    assert_eq!(render("vertical-align:inherit").0, top);
    assert_eq!(render("vertical-align:unset"), render(""));
    assert_ne!(render("").0, top);
}

#[test]
fn script_offsets_compose_with_relative_positioning() {
    let _logs = ScopedThreadLogDir::new_temp("vertical_script");
    assert_eq!(render("vertical-align:baseline").1, 0.0);
    let raised = render("vertical-align:super").1;
    let lowered = render("vertical-align:sub").1;
    assert!(raised < 0.0 && lowered > 0.0);
    assert_eq!(
        render("position:relative;top:2px;vertical-align:super").1,
        raised + 2.0
    );
}

#[test]
fn offsets_raise_and_lower_boxes_and_text_using_their_own_line_height() {
    let _logs = ScopedThreadLogDir::new_temp("vertical_offsets");
    for (value, shift) in [
        ("4px", 4.0),
        ("-25%", -15.0),
        ("calc(10% + 2px)", 8.0),
        ("0.5em", 8.0),
    ] {
        let (y, dy) = render(&format!("vertical-align:{value}"));
        assert_eq!(dy, -shift, "{value}");
        assert_eq!(y, 43.0 - shift, "{value}");
    }
}

#[test]
fn invalid_alignment_preserves_the_previous_value_and_redacts_input() {
    let logs = ScopedThreadLogDir::new_temp("vertical_invalid");
    assert_eq!(
        render("vertical-align:top;vertical-align:invalid-probe").0,
        3.0
    );
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("CSS_VERTICAL_ALIGN_UNSUPPORTED"));
    assert!(!low.contains("invalid-probe"));
}
