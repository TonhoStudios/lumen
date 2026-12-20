use lumen_css::{compute_styles, parse_stylesheet};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::layout_and_build_display_list;
use lumen_limits::ResourceLimits;

fn render(css: &str, text: &str, limits: ResourceLimits) -> (f32, Vec<(char, f32)>) {
    let mut doc = Document::new(limits);
    let outer = doc.create_element("section", &[]).unwrap();
    let inner = doc.create_element("div", &[]).unwrap();
    let node = doc.create_text(text).unwrap();
    doc.append_child(doc.root(), outer).unwrap();
    doc.append_child(outer, inner).unwrap();
    doc.append_child(inner, node).unwrap();
    let sheet = parse_stylesheet(css, &limits).unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    let (tree, dl) =
        layout_and_build_display_list(&doc, &styles, &Font::builtin_test_font(), 400, 400, &limits)
            .unwrap();
    (
        tree.find_by_node(inner)
            .map_or(0.0, |b| b.geometry.content_rect.width),
        dl.glyphs.iter().map(|g| (g.codepoint, g.y)).collect(),
    )
}

#[test]
fn long_words_wrap_only_when_allowed_and_keep_all_glyphs() {
    let logs = ScopedThreadLogDir::new_temp("wrap_long_words");
    let limits = ResourceLimits::strict_for_tests();
    let text = "abcdefghijk";
    for (rule, wraps) in [
        ("overflow-wrap:anywhere", true),
        ("word-wrap:break-word", true),
        ("overflow-wrap:unset", true),
        ("overflow-wrap:initial", false),
        ("word-wrap:break-word;overflow-wrap:normal", false),
        ("white-space:nowrap", false),
        ("white-space:pre", false),
        ("overflow-wrap:invalid-probe", true),
    ] {
        let css = format!("section{{overflow-wrap:anywhere}} div{{width:35px;{rule}}}");
        let (_, glyphs) = render(&css, text, limits);
        assert_eq!(glyphs.iter().map(|g| g.0).collect::<String>(), text);
        assert_eq!(glyphs.last().unwrap().1 > glyphs[0].1, wraps, "{rule}");
    }
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("CSS_OVERFLOW_WRAP_UNSUPPORTED"));
    assert!(!low.contains("invalid-probe"));
}

#[test]
fn only_anywhere_reduces_flex_min_content_width() {
    let _logs = ScopedThreadLogDir::new_temp("wrap_min_content");
    let limits = ResourceLimits::strict_for_tests();
    for (mode, shrink) in [("anywhere", true), ("break-word", false), ("normal", false)] {
        let css = format!("section{{display:flex;width:40px}} div{{overflow-wrap:{mode}}}");
        let (width, glyphs) = render(&css, "Unbreakableword", limits);
        assert!(width > 0.0);
        assert_eq!(width <= 40.01, shrink, "{mode} width {width}");
        assert_eq!(glyphs.last().unwrap().1 > glyphs[0].1, shrink);
    }
}

#[test]
fn break_all_uses_the_remaining_space_but_break_word_prefers_whole_words() {
    let logs = ScopedThreadLogDir::new_temp("word_break");
    let limits = ResourceLimits::strict_for_tests();
    let width = Font::builtin_test_font().measure_text("AB C", 16.0) + 0.1;
    for (rule, partial) in [
        ("word-break:break-all", true),
        ("word-break:break-word", false),
        ("word-break:initial", false),
        ("word-break:unset", true),
        ("word-break:break-all;word-break:invalid-probe", true),
    ] {
        let css = format!("section{{word-break:break-all}}div{{width:{width}px;{rule}}}");
        let (_, g) = render(&css, "AB CDEFGHI", limits);
        assert_eq!(g.iter().map(|p| p.0).collect::<String>(), "ABCDEFGHI");
        assert_eq!(g[2].1 == g[0].1, partial, "{rule}");
        assert!(g[3].1 > g[0].1);
    }
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("CSS_WORD_BREAK_UNSUPPORTED"));
    assert!(!low.contains("invalid-probe"));
}

#[test]
fn word_break_respects_preserved_lines_and_character_groups() {
    let _logs = ScopedThreadLogDir::new_temp("word_break_groups");
    let limits = ResourceLimits::strict_for_tests();
    for mode in ["nowrap", "pre", "normal"] {
        let css = format!("div{{width:1px;white-space:{mode};word-break:break-all}}");
        let (_, g) = render(&css, "e\u{301}B", limits);
        assert_eq!(g[0].1, g[1].1);
        assert_eq!(g[2].1 > g[0].1, mode == "normal");
    }
}

#[test]
fn keep_all_preserves_unspaced_east_asian_words() {
    let _logs = ScopedThreadLogDir::new_temp("word_break_keep");
    let limits = ResourceLimits::strict_for_tests();
    for text in ["漢字", "かな", "한글"] {
        for mode in ["normal", "keep-all"] {
            let css = format!("div{{width:1px;word-break:{mode}}}");
            let (_, g) = render(&css, text, limits);
            assert_eq!(g[1].1 > g[0].1, mode == "normal", "{text} {mode}");
        }
    }
}

#[test]
fn break_word_and_break_all_allow_flex_items_to_shrink() {
    let _logs = ScopedThreadLogDir::new_temp("word_break_flex");
    for mode in ["break-word", "break-all"] {
        let css = format!(
            "section{{display:flex;width:40px}}div{{word-break:{mode};overflow-wrap:normal}}"
        );
        let (width, g) = render(&css, "Unbreakableword", ResourceLimits::strict_for_tests());
        assert!(width > 0.0 && width <= 40.01);
        assert!(g.last().unwrap().1 > g[0].1);
    }
}

#[test]
fn narrow_columns_consume_layout_steps_even_for_one_word() {
    let logs = ScopedThreadLogDir::new_temp("wrap_budget");
    let mut limits = ResourceLimits::strict_for_tests();
    limits.max_layout_steps = 64;
    let (_, glyphs) = render(
        "div{width:1px;overflow-wrap:anywhere}",
        &"x".repeat(500),
        limits,
    );
    assert!(glyphs.len() < 64);
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
    assert!(medium.contains("LAYOUT_STEPS"));
}
