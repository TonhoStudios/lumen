use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::{BorderWidths, Color, DisplayItem, DisplayList, Rect};
use lumen_dom::Document;
use lumen_error::{ErrorTier, LumenError, ScopedThreadLogDir};
use lumen_font::Font;
use lumen_layout::{layout_with_state, LayoutInteractionState, ViewportScroll};
use lumen_limits::ResourceLimits;

fn render(
    rule: &str,
    focused: bool,
    limits: ResourceLimits,
) -> Result<(Rect, DisplayList), LumenError> {
    let mut doc = Document::new(limits);
    let parent = doc.create_element("div", &[])?;
    let link = doc.create_element("a", &[])?;
    let text = doc.create_text("Link")?;
    doc.append_child(doc.root(), parent)?;
    doc.append_child(parent, link)?;
    doc.append_child(link, text)?;
    let css = format!("div{{display:block;padding:20px}}a{{display:block;width:90px;height:30px;color:#123456;{rule}}}");
    let sheet = parse_stylesheet(&css, &limits)?;
    let styles = compute_styles(&doc, &[sheet], &limits)?;
    let state = LayoutInteractionState {
        focused_node: focused.then_some(link),
        ..Default::default()
    };
    let (tree, dl) = layout_with_state(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        &Default::default(),
        320,
        200,
        ViewportScroll::default(),
        &state,
        &limits,
    )?;
    Ok((tree.find_by_node(link).unwrap().geometry.border_rect, dl))
}

fn strokes(dl: &DisplayList) -> Vec<(Rect, BorderWidths, Color)> {
    dl.items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::StrokeBorder {
                rect,
                widths,
                color,
                ..
            } => Some((*rect, *widths, *color)),
            _ => None,
        })
        .collect()
}

#[test]
fn outline_surrounds_clipped_content_without_resizing_it() {
    let _logs = ScopedThreadLogDir::new_temp("outline_clip");
    let limits = ResourceLimits::strict_for_tests();
    let (before, _) = render("", false, limits).unwrap();
    let (rect, dl) = render(
        "overflow:hidden;outline-offset:3px;outline:solid 2px currentColor",
        true,
        limits,
    )
    .unwrap();
    assert_eq!(before, rect);
    assert_eq!(
        strokes(&dl),
        vec![(
            Rect::new(rect.x - 5.0, rect.y - 5.0, 100.0, 40.0),
            BorderWidths::uniform(2.0),
            Color::rgba(18, 52, 86, 255)
        )]
    );
    assert!(matches!(
        dl.items.last(),
        Some(DisplayItem::StrokeBorder { .. })
    ));
    assert!(dl.items.contains(&DisplayItem::PopClip));
}

#[test]
fn inline_focus_ring_is_replaced_or_removed_explicitly() {
    let _logs = ScopedThreadLogDir::new_temp("outline_focus");
    let limits = ResourceLimits::strict_for_tests();
    for position in ["static", "relative"] {
        let css = format!("display:inline;position:{position};");
        assert!(strokes(&render(&css, false, limits).unwrap().1).is_empty());
        let default = strokes(&render(&css, true, limits).unwrap().1);
        assert_eq!(default.len(), 1);
        let reset =
            format!("{css}outline:none;outline-offset:3px;outline:revert;outline-offset:revert");
        assert_eq!(strokes(&render(&reset, true, limits).unwrap().1), default);
        assert!(strokes(&render(&reset, false, limits).unwrap().1).is_empty());
        assert_eq!(default[0].1, BorderWidths::uniform(2.0));
        for reset in ["outline:none", "outline:0", "outline-style:initial"] {
            assert!(strokes(&render(&format!("{css}{reset}"), true, limits).unwrap().1).is_empty());
        }
        let (rect, dl) = render(
            &format!("{css}outline:-webkit-focus-ring-color auto 5px;outline-offset:-2px"),
            true,
            limits,
        )
        .unwrap();
        assert_eq!(
            strokes(&dl),
            vec![(
                Rect::new(
                    rect.x - 3.0,
                    rect.y - 3.0,
                    rect.width + 6.0,
                    rect.height + 6.0
                ),
                BorderWidths::uniform(5.0),
                Color::rgba(37, 99, 235, 255)
            )]
        );
    }
}

#[test]
fn invalid_outline_declarations_are_atomic_and_redacted() {
    let logs = ScopedThreadLogDir::new_temp("outline_invalid");
    let limits = ResourceLimits::strict_for_tests();
    let css = "outline:solid red 2px;outline-offset:1px;";
    let (_, expected) = render(css, false, limits).unwrap();
    let (_, actual) = render(&format!("{css}outline:blue 3px invalid-probe;outline-width:-1px;outline-offset:2%;outline:solid solid"),false,limits).unwrap();
    assert_eq!(strokes(&expected), strokes(&actual));
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("CSS_OUTLINE_UNSUPPORTED"));
    assert!(low.contains("outline-width"));
    assert!(low.contains("outline-offset"));
    assert!(!low.contains("invalid-probe"));
}

#[test]
fn outlines_respect_limits_and_keep_inset_geometry_finite() {
    let _logs = ScopedThreadLogDir::new_temp("outline_limits");
    let mut limits = ResourceLimits::strict_for_tests();
    let css = "outline-style:solid;outline-color:red;outline-width:thin;outline-offset:-1000px";
    let (_, dl) = render(css, false, limits).unwrap();
    let rect = strokes(&dl)[0].0;
    assert_eq!((rect.width, rect.height), (2.0, 2.0));
    limits.max_display_items = dl.items.len() - 1;
    assert_eq!(
        render(css, false, limits).unwrap_err().tier,
        ErrorTier::Medium
    );
}
