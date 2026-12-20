use lumen_css::{compute_styles, parse_stylesheet};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::{layout_with_state, LayoutInteractionState, ViewportScroll};
use lumen_limits::ResourceLimits;

#[test]
fn hidden_icons_use_text_fallback_and_report_only_unmapped_groups() {
    let logs = ScopedThreadLogDir::new_temp("missing_glyph");
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let root = doc.create_element("div", &[]).unwrap();
    doc.append_child(doc.root(), root).unwrap();
    let label = doc.create_text("\u{25bc}\u{fe0f}\u{25b2}").unwrap();
    doc.append_child(root, label).unwrap();
    let sheet = parse_stylesheet(r#"div:before{content:"\e61d";display:none}"#, &limits).unwrap();
    let font = Font::builtin_test_font();
    let render = |doc: &Document| {
        let styles = compute_styles(doc, std::slice::from_ref(&sheet), &limits).unwrap();
        let state = LayoutInteractionState {
            pseudo_styles: lumen_css::compute_pseudo_styles_with_state(
                doc,
                std::slice::from_ref(&sheet),
                &styles,
                &Default::default(),
                &limits,
            )
            .unwrap(),
            ..Default::default()
        };
        layout_with_state(
            doc,
            &styles,
            &font,
            &Default::default(),
            500,
            150,
            ViewportScroll::default(),
            &state,
            &limits,
        )
        .unwrap()
        .1
    };
    let dl = render(&doc);
    assert_eq!(dl.glyphs.len(), 3);
    assert!(dl.glyphs.iter().all(|g| g.glyph_id != 0));
    assert_eq!(dl.glyphs[1].x, dl.glyphs[2].x);
    let extra = doc
        .create_text("probe-label\u{e61d}\u{e61d}\u{1f680}")
        .unwrap();
    doc.append_child(root, extra).unwrap();
    let dl = render(&doc);
    assert_eq!(dl.glyphs.iter().filter(|g| g.glyph_id == 0).count(), 3);
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert_eq!(low.matches("FONT_GLYPH_MISSING").count(), 1);
    assert!(low.contains("private-use=true") && low.contains("symbols=true"));
    assert!(
        !low.contains("probe-label") && !low.contains('\u{e61d}') && !low.contains('\u{1f680}')
    );
}
