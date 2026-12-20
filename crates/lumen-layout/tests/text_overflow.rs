use lumen_css::{compute_styles, parse_stylesheet};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::layout_and_build_display_list;
use lumen_limits::ResourceLimits;

fn marker(font: &Font) -> &'static str {
    if font.glyph_id_for_char('…') == 0 {
        "..."
    } else {
        "…"
    }
}

fn paint(parts: &[&str], width: f32, css: &str, limits: ResourceLimits) -> String {
    let mut doc = Document::new(limits);
    let parent = doc.create_element("div", &[]).unwrap();
    doc.append_child(doc.root(), parent).unwrap();
    for part in parts {
        let attrs: &[(&str, &str)] = if part.is_empty() {
            &[("style", "display:inline-block;width:18px;height:12px")]
        } else {
            &[]
        };
        let span = doc.create_element("span", attrs).unwrap();
        let text = doc.create_text(part).unwrap();
        doc.append_child(parent, span).unwrap();
        doc.append_child(span, text).unwrap();
    }
    let sheet = parse_stylesheet(
        &format!(
            "div {{ font-size:16px; white-space:nowrap; width:{width}px;
            overflow:hidden; text-overflow:ellipsis; {css} }}
            span:first-child {{ color:red }}"
        ),
        &limits,
    )
    .unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    let (_, dl) =
        layout_and_build_display_list(&doc, &styles, &Font::builtin_test_font(), 600, 200, &limits)
            .unwrap();
    assert_eq!(doc.text_content(parent), parts.concat());
    dl.glyphs.iter().map(|g| g.codepoint).collect()
}

#[test]
fn one_marker_spans_styled_runs_and_respects_spacing_and_indent() {
    let _logs = ScopedThreadLogDir::new_temp("ellipsis_runs");
    let limits = ResourceLimits::strict_for_tests();
    let font = Font::builtin_test_font();
    let expected = format!("ABC{}", marker(&font));
    let width = font.measure_text(&expected, 16.0) + expected.chars().count() as f32 * 2.0 + 6.0;
    assert_eq!(
        paint(
            &["AB", "CDEFGHIJK", "LMNOP"],
            width,
            "letter-spacing:2px;text-indent:6px",
            limits
        ),
        expected
    );
}

#[test]
fn leading_inline_icon_reserves_its_width_before_the_text_marker() {
    let _logs = ScopedThreadLogDir::new_temp("ellipsis_icon");
    let font = Font::builtin_test_font();
    let expected = format!("AB{}", marker(&font));
    let width = 18.0 + font.measure_text(&expected, 16.0) + 0.1;
    let painted = paint(
        &["", "ABCDEFGHIJK"],
        width,
        "",
        ResourceLimits::strict_for_tests(),
    );
    assert_eq!(painted, expected);
}

#[test]
fn fitting_visible_and_clipped_text_do_not_gain_a_marker() {
    let _logs = ScopedThreadLogDir::new_temp("ellipsis_clip");
    let limits = ResourceLimits::strict_for_tests();
    let text = "ABCDEFGHIJ";
    let width = Font::builtin_test_font().measure_text(text, 16.0);
    assert_eq!(paint(&[text], width, "", limits), text);
    for rule in [
        "overflow:visible",
        "text-overflow:clip",
        "text-overflow:unset",
    ] {
        assert_eq!(paint(&[text], 40.0, rule, limits), text);
    }
    assert_eq!(paint(&[text], 1.0, "", limits), "A");
}

#[test]
fn ellipsis_preserves_groups_and_invalid_values_do_not_override_it() {
    let logs = ScopedThreadLogDir::new_temp("ellipsis_groups");
    let font = Font::builtin_test_font();
    let expected = format!("Ae\u{301}{}", marker(&font));
    let width = font.measure_text(&expected, 16.0) + 0.1;
    let mut limits = ResourceLimits::strict_for_tests();
    limits.max_positioned_glyphs = expected.chars().count();
    assert_eq!(
        paint(
            &["Ae\u{301}BCDEFGHIJKLMNOP"],
            width,
            "text-overflow:invalid-probe",
            limits
        ),
        expected
    );
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("CSS_TEXT_OVERFLOW_UNSUPPORTED"));
    assert!(!low.contains("invalid-probe"));
}
