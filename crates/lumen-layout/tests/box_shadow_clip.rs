//! Outer box shadows are painted only outside the border box.

use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::{BorderWidths, Color, DisplayItem, DisplayList, Rect};
use lumen_dom::Document;
use lumen_error::ScopedThreadLogDir;
use lumen_font::Font;
use lumen_layout::{layout_with_state, LayoutInteractionState, ViewportScroll};
use lumen_limits::ResourceLimits;

const GRAY: Color = Color::rgba(128, 128, 128, 255);

fn render(rule: &str) -> (Rect, DisplayList) {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let target = doc.create_element("div", &[]).unwrap();
    doc.append_child(doc.root(), target).unwrap();
    let css = format!("div{{display:block;margin:20px;width:100px;height:40px;{rule}}}");
    let sheet = parse_stylesheet(&css, &limits).unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    let (tree, dl) = layout_with_state(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        &Default::default(),
        320,
        200,
        ViewportScroll::default(),
        &LayoutInteractionState::default(),
        &limits,
    )
    .unwrap();
    (tree.find_by_node(target).unwrap().geometry.border_rect, dl)
}

fn gray_fills(dl: &DisplayList) -> Vec<Rect> {
    dl.items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::FillRect { rect, color, .. } if *color == GRAY => Some(*rect),
            _ => None,
        })
        .collect()
}

#[test]
fn offset_shadow_on_a_transparent_box_is_a_strip() {
    let _log = ScopedThreadLogDir::new_temp("box_shadow_strip");
    let (border, dl) = render("box-shadow:-2px 0 0 rgb(128 128 128)");
    assert_eq!(
        gray_fills(&dl),
        vec![Rect::new(border.x - 2.0, border.y, 2.0, border.height)]
    );
}

#[test]
fn spread_ring_surrounds_the_box() {
    let _log = ScopedThreadLogDir::new_temp("box_shadow_ring");
    let (border, dl) = render("box-shadow:0 0 0 3px gray");
    let fills = gray_fills(&dl);
    assert_eq!(fills.len(), 4);
    let area: f32 = fills.iter().map(|r| r.width * r.height).sum();
    assert!((area - (106.0 * 46.0 - 100.0 * 40.0)).abs() < 1e-3);
    assert!(fills.iter().all(|r| {
        let inside_x = r.x >= border.x && r.x + r.width <= border.x + border.width;
        let inside_y = r.y >= border.y && r.y + r.height <= border.y + border.height;
        !(inside_x && inside_y)
    }));

    let (border, dl) = render("border-radius:6px;box-shadow:0 0 0 3px gray");
    let ring = dl.items.iter().find_map(|item| match item {
        DisplayItem::StrokeBorder {
            rect,
            widths,
            color,
            radii,
        } if *color == GRAY => Some((*rect, *widths, radii.top_left)),
        _ => None,
    });
    assert_eq!(
        ring,
        Some((
            Rect::new(border.x - 3.0, border.y - 3.0, 106.0, 46.0),
            BorderWidths::uniform(3.0),
            9.0
        ))
    );
}

#[test]
fn shadow_hidden_behind_the_box_paints_nothing() {
    let _log = ScopedThreadLogDir::new_temp("box_shadow_hidden");
    let (_, dl) = render("box-shadow:1px 1px 0 -2px gray");
    assert!(gray_fills(&dl).is_empty());
    let (_, dl) = render("border-radius:8px;box-shadow:0 0 0 -4px gray");
    assert!(!dl.items.iter().any(|item| matches!(
        item,
        DisplayItem::DrawImage { .. } | DisplayItem::StrokeBorder { .. }
    )));
}
