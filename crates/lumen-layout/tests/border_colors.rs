//! Per-side border colors: each side keeps its own color through the cascade
//! and into the display list.

use lumen_css::{compute_styles, parse_stylesheet, ColorRgba};
use lumen_display::{BorderWidths, Color, DisplayItem};
use lumen_dom::Document;
use lumen_error::{LumenError, ScopedThreadLogDir};
use lumen_font::Font;
use lumen_layout::{layout_with_state, LayoutInteractionState, ViewportScroll};
use lumen_limits::ResourceLimits;

struct Rendered {
    colors: [ColorRgba; 4],
    strokes: Vec<(BorderWidths, Color)>,
}

fn render(tag: &str, rule: &str) -> Result<Rendered, LumenError> {
    let limits = ResourceLimits::strict_for_tests();
    let mut doc = Document::new(limits);
    let parent = doc.create_element("div", &[])?;
    let target = doc.create_element(tag, &[])?;
    let text = doc.create_text("Box")?;
    doc.append_child(doc.root(), parent)?;
    doc.append_child(parent, target)?;
    doc.append_child(target, text)?;
    let css = format!(
        "div{{display:block;color:#102030}}{tag}{{width:80px;height:20px;color:#405060;{rule}}}"
    );
    let sheet = parse_stylesheet(&css, &limits)?;
    let styles = compute_styles(&doc, &[sheet], &limits)?;
    let (_, dl) = layout_with_state(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        &Default::default(),
        320,
        200,
        ViewportScroll::default(),
        &LayoutInteractionState::default(),
        &limits,
    )?;
    let strokes = dl
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::StrokeBorder { widths, color, .. } => Some((*widths, *color)),
            _ => None,
        })
        .collect();
    Ok(Rendered {
        colors: styles[target.0 as usize].border_colors,
        strokes,
    })
}

const CURRENT: ColorRgba = ColorRgba::rgb(0x40, 0x50, 0x60);
const RED: ColorRgba = ColorRgba::rgb(255, 0, 0);
const BLUE: ColorRgba = ColorRgba::rgb(0, 0, 255);

#[test]
fn side_shorthand_keeps_the_other_side_colors() {
    let _log = ScopedThreadLogDir::new_temp("border_colors_side_shorthand");
    let out = render("p", "border:2px solid #0000;border-bottom:none").unwrap();
    assert_eq!(out.colors[0], ColorRgba::TRANSPARENT);
    assert_eq!(out.colors[1], ColorRgba::TRANSPARENT);
    assert_eq!(out.colors[3], ColorRgba::TRANSPARENT);
    assert!(
        out.strokes.is_empty(),
        "transparent sides must not be painted"
    );

    let out = render("p", "border:2px solid red;border-bottom:none").unwrap();
    assert_eq!(out.colors[0], RED);
    assert_eq!(
        out.strokes,
        vec![(
            BorderWidths {
                bottom: 0.0,
                ..BorderWidths::uniform(2.0)
            },
            Color::rgba(255, 0, 0, 255)
        )]
    );
}

#[test]
fn longhands_and_four_value_border_color_set_each_side() {
    let _log = ScopedThreadLogDir::new_temp("border_colors_longhands");
    let out = render("p", "border:1px solid;border-left-color:red").unwrap();
    assert_eq!(out.colors, [CURRENT, CURRENT, CURRENT, RED]);

    let out = render("p", "border:1px solid;border-color:red blue").unwrap();
    assert_eq!(out.colors, [RED, BLUE, RED, BLUE]);
    assert_eq!(
        out.strokes,
        vec![
            (
                BorderWidths {
                    top: 1.0,
                    bottom: 1.0,
                    ..BorderWidths::ZERO
                },
                Color::rgba(255, 0, 0, 255)
            ),
            (
                BorderWidths {
                    right: 1.0,
                    left: 1.0,
                    ..BorderWidths::ZERO
                },
                Color::rgba(0, 0, 255, 255)
            ),
        ]
    );
}

#[test]
fn keywords_apply_per_side() {
    let _log = ScopedThreadLogDir::new_temp("border_colors_keywords");
    let out = render(
        "p",
        "border:1px solid red;border-top-color:initial;border-right-color:inherit",
    )
    .unwrap();
    assert_eq!(
        out.colors,
        [CURRENT, ColorRgba::rgb(0x10, 0x20, 0x30), RED, RED]
    );

    let out = render("p", "border:1px solid red;border-color:initial").unwrap();
    assert_eq!(out.colors, [CURRENT; 4]);
}

#[test]
fn inline_spans_split_strokes_by_color() {
    let _log = ScopedThreadLogDir::new_temp("border_colors_inline");
    let out = render("span", "border:1px solid red;border-left-color:blue").unwrap();
    assert_eq!(out.strokes.len(), 2);
    assert_eq!(out.strokes[0].1, Color::rgba(255, 0, 0, 255));
    assert_eq!(out.strokes[0].0.left, 0.0);
    assert_eq!(out.strokes[1].1, Color::rgba(0, 0, 255, 255));
    assert_eq!(
        out.strokes[1].0,
        BorderWidths {
            left: 1.0,
            ..BorderWidths::ZERO
        }
    );
}

#[test]
fn malformed_colors_leave_the_previous_value() {
    let _log = ScopedThreadLogDir::new_temp("border_colors_malformed");
    let out = render(
        "p",
        "border:1px solid red;border-bottom-color:#12345;border-color:red blue green yellow purple",
    )
    .unwrap();
    assert_eq!(out.colors, [RED; 4]);
}
