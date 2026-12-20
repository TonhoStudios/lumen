use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::{Color, DisplayItem, DisplayList, Rect};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::{layout_with_state, LayoutInteractionState};
use lumen_limits::ResourceLimits;

fn render(
    tag: &str,
    text: &str,
    css: &str,
    selection: Option<(usize, usize)>,
    limits: ResourceLimits,
) -> (Rect, DisplayList) {
    let mut doc = Document::new(limits);
    let (tag, attrs): (&str, &[(&str, &str)]) = match tag {
        "submit" => ("input", &[("type", "submit")]),
        _ => (tag, &[]),
    };
    let control = doc.create_element(tag, attrs).unwrap();
    doc.append_child(doc.root(), control).unwrap();
    let mut state = LayoutInteractionState::default();
    if tag == "button" {
        let label = doc.create_text(text).unwrap();
        doc.append_child(control, label).unwrap();
    } else if tag == "select" {
        let option = doc.create_element("option", &[]).unwrap();
        doc.append_child(control, option).unwrap();
        let label = doc.create_text(text).unwrap();
        doc.append_child(option, label).unwrap();
    } else {
        state.text_values.insert(control, text.into());
    }
    if selection.is_some() {
        state.focused_node = Some(control);
        state.text_selection = selection;
    }
    let sheet = parse_stylesheet(
        &format!("{tag} {{font-size:16px;line-height:20px;{css}}}"),
        &limits,
    )
    .unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    let (tree, list) = layout_with_state(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        &Default::default(),
        600,
        200,
        Default::default(),
        &state,
        &limits,
    )
    .unwrap();
    (
        tree.find_by_node(control).unwrap().geometry.border_rect,
        list,
    )
}

const SPACING: &str = "letter-spacing:2px;word-spacing:4px";

#[test]
fn inputs_buttons_and_selects_use_spaced_advances_and_label_widths() {
    let _logs = ScopedThreadLogDir::new_temp("control_spacing");
    let limits = ResourceLimits::strict_for_tests();
    let text = "A Babcdefghijkl";
    for tag in ["input", "button", "submit", "select"] {
        let (base, plain) = render(tag, text, "", None, limits);
        let (rect, spaced) = render(tag, text, SPACING, None, limits);
        let gap = |dl: &DisplayList| dl.glyphs[1].x - dl.glyphs[0].x;
        assert!((gap(&spaced) - gap(&plain) - 8.0).abs() < 0.01, "{tag}");
        if tag != "input" {
            let delta = 2.0 * text.len() as f32 + 4.0;
            assert!((rect.width - base.width - delta).abs() < 0.01, "{tag}");
        }
        if tag == "submit" {
            assert!((spaced.glyphs[0].x - plain.glyphs[0].x).abs() < 0.01);
        }
    }
}

#[test]
fn selection_and_caret_match_the_next_glyph_after_spacing() {
    let _logs = ScopedThreadLogDir::new_temp("textarea_spacing");
    let (_, dl) = render(
        "textarea",
        "A B",
        SPACING,
        Some((0, 2)),
        ResourceLimits::strict_for_tests(),
    );
    let selected = dl
        .items
        .iter()
        .find_map(|item| match item {
            DisplayItem::FillRect { rect, color, .. }
                if *color == Color::rgba(176, 210, 252, 255) =>
            {
                Some(rect)
            }
            _ => None,
        })
        .unwrap();
    let x = dl.glyphs[1].x;
    assert!((selected.x + selected.width - x).abs() < 0.01);
    assert!(dl.items.iter().any(|item| matches!(item,DisplayItem::FillRect{rect,..} if rect.width==1.0 && (rect.x-x).abs()<0.01)));
}

#[test]
fn caret_before_a_combining_mark_does_not_include_trailing_spacing() {
    let _logs = ScopedThreadLogDir::new_temp("textarea_combining");
    let (_, dl) = render(
        "textarea",
        "e\u{301}x",
        SPACING,
        Some((1, 1)),
        ResourceLimits::strict_for_tests(),
    );
    let expected = dl.glyphs[0].x + Font::builtin_test_font().glyph_advance('e', 16.0);
    assert!(dl.items.iter().any(|item| matches!(item,DisplayItem::FillRect{rect,..} if rect.width==1.0 && (rect.x-expected).abs()<0.01)));
}

#[test]
fn textarea_wraps_spaced_text_and_clamps_selection_to_the_text_budget() {
    let logs = ScopedThreadLogDir::new_temp("textarea_limit");
    let mut limits = ResourceLimits::strict_for_tests();
    limits.max_form_text_bytes = 3;
    let (_, dl) = render(
        "textarea",
        "ABCé",
        "width:36px;height:100px;letter-spacing:20px",
        Some((usize::MAX, usize::MAX)),
        limits,
    );
    assert_eq!(
        dl.glyphs.iter().map(|g| g.codepoint).collect::<String>(),
        "ABC"
    );
    assert!(dl.glyphs[1].y > dl.glyphs[0].y);
    assert!(std::fs::read_to_string(logs.path().join("medium.jsonl"))
        .unwrap()
        .contains("FORM_TEXT_BYTES"));
}
