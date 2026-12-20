use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::{DisplayItem, DisplayList};
use lumen_dom::Document;
use lumen_error::{ErrorTier, LumenError, ScopedThreadLogDir};
use lumen_font::Font;
use lumen_layout::layout_and_build_display_list;
use lumen_limits::ResourceLimits;

fn render(rule: &str, label: &str, limits: ResourceLimits) -> Result<DisplayList, LumenError> {
    let mut doc = Document::new(limits);
    let parent = doc.create_element("div", &[])?;
    let link = doc.create_element("a", &[])?;
    let inner = doc.create_element("span", &[])?;
    let text = doc.create_text(label)?;
    doc.append_child(doc.root(), parent)?;
    doc.append_child(parent, link)?;
    doc.append_child(link, inner)?;
    doc.append_child(inner, text)?;
    let css = format!("div{{display:block;padding:12px}}a{{display:inline;color:black;{rule}}}span{{display:inline}}");
    let sheet = parse_stylesheet(&css, &limits)?;
    let styles = compute_styles(&doc, &[sheet], &limits)?;
    let (_, dl) = layout_and_build_display_list(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        320,
        200,
        &limits,
    )?;
    Ok(dl)
}

#[test]
fn relative_link_paints_its_nested_label_above_the_gradient_once() {
    let _logs = ScopedThreadLogDir::new_temp("inline_gradient");
    let dl = render(
        "position:relative;top:5px;background:linear-gradient(gold,orange);border:1px solid black",
        "Donate",
        ResourceLimits::strict_for_tests(),
    )
    .unwrap();
    let image = dl
        .items
        .iter()
        .position(|i| matches!(i, DisplayItem::DrawImage { .. }))
        .unwrap();
    let border = dl
        .items
        .iter()
        .position(|i| matches!(i, DisplayItem::StrokeBorder { .. }))
        .unwrap();
    let label = dl
        .items
        .iter()
        .position(|i| matches!(i, DisplayItem::DrawGlyphRun { .. }))
        .unwrap();
    assert!(image < border && border < label);
    assert_eq!(
        dl.items
            .iter()
            .filter(|i| matches!(i, DisplayItem::StrokeBorder { .. }))
            .count(),
        1
    );
    assert_eq!(
        dl.glyphs.iter().map(|g| g.codepoint).collect::<String>(),
        "Donate"
    );
}

#[test]
fn opacity_groups_the_fill_and_glyphs_without_dimming_twice() {
    let _logs = ScopedThreadLogDir::new_temp("inline_opacity");
    let dl = render(
        "background:red;opacity:0.5",
        "Label",
        ResourceLimits::strict_for_tests(),
    )
    .unwrap();
    assert!(matches!(
        dl.items.as_slice(),
        [
            DisplayItem::PushOpacity { opacity: 0.5 },
            DisplayItem::FillRect { .. },
            DisplayItem::DrawGlyphRun { .. },
            DisplayItem::PopOpacity
        ]
    ));
}

#[test]
fn wrapped_links_paint_separate_fragments_and_respect_display_limits() {
    let _logs = ScopedThreadLogDir::new_temp("inline_fragments");
    let mut limits = ResourceLimits::strict_for_tests();
    let rule = "position:relative;z-index:2;white-space:pre;background:red";
    let text = "ABC\nD";
    let dl = render(rule, text, limits).unwrap();
    let rects: Vec<_> = dl
        .items
        .iter()
        .filter_map(|i| match i {
            DisplayItem::FillRect { rect, .. } => Some(rect),
            _ => None,
        })
        .collect();
    assert_eq!(rects.len(), 2);
    assert!(rects[0].y < rects[1].y && rects[0].width > rects[1].width);
    assert_eq!(dl.glyphs.len(), 4);
    limits.max_display_items = dl.items.len() - 1;
    assert_eq!(
        render(rule, text, limits).unwrap_err().tier,
        ErrorTier::Medium
    );
}
