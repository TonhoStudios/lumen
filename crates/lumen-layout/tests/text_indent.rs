use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::DisplayList;
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::layout_and_build_display_list;
use lumen_limits::ResourceLimits;

fn render(css: &str, text: &str) -> DisplayList {
    render_nodes(css, text.split('\n'))
}

fn render_nodes<'a>(css: &str, nodes: impl Iterator<Item = &'a str>) -> DisplayList {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let section = doc.create_element("section", &[]).unwrap();
    let div = doc.create_element("div", &[]).unwrap();
    doc.append_child(doc.root(), section).unwrap();
    doc.append_child(section, div).unwrap();
    for (i, line) in nodes.enumerate() {
        if i > 0 {
            let br = doc.create_element("br", &[]).unwrap();
            doc.append_child(div, br).unwrap();
        }
        let node = doc.create_text(line).unwrap();
        doc.append_child(div, node).unwrap();
    }
    let sheet = parse_stylesheet(css, &limits).unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    layout_and_build_display_list(&doc, &styles, &Font::builtin_test_font(), 440, 300, &limits)
        .unwrap()
        .1
}

#[test]
fn each_line_honors_preserved_cr_lf_and_crlf_once() {
    let _logs = ScopedThreadLogDir::new_temp("indent_preserved_lines");
    let dl = render_nodes(
        "div{white-space:pre-wrap;line-height:20px;text-indent:10px each-line}",
        std::iter::once("A\rB\r\nC\nD"),
    );
    assert_eq!(dl.glyphs.len(), 4);
    assert!(dl.glyphs.iter().all(|g| g.x == 10.0));
    assert!(dl
        .glyphs
        .windows(2)
        .all(|p| (p[1].y - p[0].y - 20.0).abs() < 0.01));
}

#[test]
fn indent_modifiers_distinguish_forced_breaks_from_wrapping() {
    let _logs = ScopedThreadLogDir::new_temp("indent_modifiers");
    for (value, expected) in [
        ("5px", [5.0, 0.0, 0.0, 0.0]),
        ("5px hanging", [0.0, 5.0, 5.0, 5.0]),
        ("each-line 5px", [5.0, 0.0, 5.0, 0.0]),
        ("each-line calc(10% + 3px) HANGING", [0.0, 5.0, 0.0, 5.0]),
    ] {
        let css = format!("section{{text-indent:{value}}}div{{width:20px;font-size:16px}}");
        let dl = render(&css, "A B\nC D");
        assert_eq!(dl.glyphs.len(), 4);
        assert!(dl.glyphs.windows(2).all(|pair| pair[0].y < pair[1].y));
        assert_eq!(
            dl.glyphs.iter().map(|g| g.x).collect::<Vec<_>>(),
            expected,
            "{value}"
        );
    }
}

#[test]
fn hanging_indent_keeps_making_progress_in_narrow_columns() {
    let _logs = ScopedThreadLogDir::new_temp("indent_narrow");
    let dl = render(
        "div{width:8px;text-indent:12px hanging each-line;overflow-wrap:anywhere}",
        "ABC\nDE",
    );
    assert_eq!(
        dl.glyphs.iter().map(|g| g.x).collect::<Vec<_>>(),
        [0.0, 12.0, 12.0, 0.0, 12.0]
    );
    assert!(dl.glyphs.windows(2).all(|pair| pair[0].y < pair[1].y));
}

#[test]
fn malformed_modifiers_do_not_replace_the_previous_declaration() {
    let _logs = ScopedThreadLogDir::new_temp("indent_invalid_modifiers");
    for invalid in [
        "each-line",
        "hanging hanging 5px",
        "5px each-line each-line",
        "5px 3px",
        "5px hanging unknown",
    ] {
        let css = format!("div{{text-indent:7px each-line;text-indent:{invalid}}}");
        let dl = render(&css, "A\nB");
        assert_eq!(
            dl.glyphs.iter().map(|g| g.x).collect::<Vec<_>>(),
            [7.0, 7.0],
            "{invalid}"
        );
    }
}

#[test]
fn inherited_indent_resolves_percent_at_child_width_and_lengths_at_origin() {
    let _logs = ScopedThreadLogDir::new_temp("indent_inherit");
    let dl=render("section{width:300px;font-size:20px;text-indent:calc(10% + 1em)}div{width:100px;font-size:12px}","A\nB");
    assert_eq!(dl.glyphs.len(), 2);
    assert_eq!(dl.glyphs[0].x, 30.0);
    assert_eq!(dl.glyphs[1].x, 0.0);
    assert!(dl.glyphs[1].y > dl.glyphs[0].y);
}

#[test]
fn first_line_width_affects_wrapping_without_creating_an_empty_line() {
    let _logs = ScopedThreadLogDir::new_temp("indent_break");
    let width = Font::builtin_test_font().measure_text("AB CD", 16.0) + 1.0;
    let dl = render(
        &format!("div{{width:{width}px;text-indent:6px;font-size:16px}}"),
        "AB CD",
    );
    assert_eq!(dl.glyphs[0].x, 6.0);
    assert_eq!(dl.glyphs[2].x, 0.0);
    assert!(dl.glyphs[2].y > dl.glyphs[1].y);
    let narrow = render(
        "div{width:20px;text-indent:20px;overflow-wrap:anywhere}",
        "AB",
    );
    assert_eq!(narrow.glyphs[0].y, dl.glyphs[0].y);
    assert_eq!(narrow.glyphs[1].x, 0.0);
}

#[test]
fn negative_indent_and_invalid_values_preserve_layout_and_log_privately() {
    let logs = ScopedThreadLogDir::new_temp("indent_negative");
    let dl = render(
        "div{margin-left:40px;text-indent:-12px;text-indent:invalid-probe}",
        "A\nB",
    );
    assert_eq!(dl.glyphs[0].x, 28.0);
    assert_eq!(dl.glyphs[1].x, 40.0);
    let hidden = render("div{text-indent:-9999px}", "A\nB");
    assert_eq!(
        hidden
            .glyphs
            .iter()
            .map(|g| g.codepoint)
            .collect::<String>(),
        "B"
    );
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("CSS_TEXT_INDENT_UNSUPPORTED"));
    assert!(!low.contains("invalid-probe"));
}

#[test]
fn following_block_and_trailing_text_do_not_restart_the_parent_indent() {
    let _logs = ScopedThreadLogDir::new_temp("indent_blocks");
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let parent = doc.create_element("div", &[]).unwrap();
    doc.append_child(doc.root(), parent).unwrap();
    let before = doc.create_text("A").unwrap();
    let block = doc.create_element("section", &[]).unwrap();
    let inside = doc.create_text("B").unwrap();
    let after = doc.create_text("C").unwrap();
    doc.append_child(parent, before).unwrap();
    doc.append_child(parent, block).unwrap();
    doc.append_child(block, inside).unwrap();
    doc.append_child(parent, after).unwrap();
    let sheet =
        parse_stylesheet("div{text-indent:25px}section{text-indent:initial}", &limits).unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    let (_, dl) =
        layout_and_build_display_list(&doc, &styles, &Font::builtin_test_font(), 440, 300, &limits)
            .unwrap();
    assert_eq!(
        dl.glyphs.iter().map(|g| g.x).collect::<Vec<_>>(),
        [25.0, 0.0, 0.0]
    );
}
