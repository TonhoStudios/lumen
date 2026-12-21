//! `color-scheme`, `light-dark()`, modern color functions in the cascade and
//! color values inside `@supports`.

use lumen_css::{compute_styles, parse_stylesheet, ColorRgba, ColorScheme, ComputedStyle};
use lumen_error::ScopedThreadLogDir;
use lumen_html::parse_html;
use lumen_limits::ResourceLimits;

fn styles_by_id(html: &str, css: &str, ids: &[&str]) -> Vec<ComputedStyle> {
    let limits = ResourceLimits::strict_for_tests();
    let doc = parse_html(html, &limits).unwrap().document;
    let sheet = parse_stylesheet(css, &limits).unwrap();
    let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
    ids.iter()
        .map(|id| {
            let node = doc.get_element_by_id(id).unwrap();
            styles[node.0 as usize].clone()
        })
        .collect()
}

const WHITE: ColorRgba = ColorRgba::WHITE;
const BLACK: ColorRgba = ColorRgba::BLACK;

#[test]
fn light_dark_follows_the_inherited_color_scheme() {
    let _log = ScopedThreadLogDir::new_temp("color_scheme_inherit");
    let styles = styles_by_id(
        r#"<div id="light"><p id="inner-light">a</p></div>
           <div id="dark"><p id="inner-dark">b</p><p id="back">c</p></div>"#,
        "p, div { color: light-dark(black, white); background-color: light-dark(white, black);
                  border: 1px solid light-dark(red, lime) }
         #dark { color-scheme: dark }
         #back { color-scheme: light dark }",
        &["light", "inner-light", "dark", "inner-dark", "back"],
    );
    assert_eq!(styles[0].color_scheme, ColorScheme::Light);
    assert_eq!(styles[1].color, BLACK);
    assert_eq!(styles[1].background_color, WHITE);
    assert_eq!(styles[2].color_scheme, ColorScheme::Dark);
    assert_eq!(
        styles[3].color_scheme,
        ColorScheme::Dark,
        "color-scheme inherits"
    );
    assert_eq!(styles[3].color, WHITE);
    assert_eq!(styles[3].background_color, BLACK);
    assert_eq!(styles[3].border_colors, [ColorRgba::rgb(0, 255, 0); 4]);
    // Offering both schemes keeps the light one.
    assert_eq!(styles[4].color_scheme, ColorScheme::Light);
    assert_eq!(styles[4].color, BLACK);
}

#[test]
fn the_default_text_and_controls_follow_the_color_scheme() {
    let _log = ScopedThreadLogDir::new_temp("color_scheme_defaults");
    let styles = styles_by_id(
        r#"<div id="dark"><p id="text">a</p><button id="button">b</button>
             <a id="link" href="/x">c</a></div>
           <div id="fixed"><p id="fixed-dark">d</p></div>
           <div id="pair"><p id="pair-dark">e</p></div>
           <p id="light">f</p><button id="light-button">g</button>"#,
        "#dark, #fixed-dark, #pair-dark { color-scheme: dark }
         #fixed { color: #000000 }
         #pair { color: light-dark(#102030, #a0b0c0) }",
        &[
            "dark",
            "text",
            "button",
            "link",
            "fixed-dark",
            "pair-dark",
            "light",
            "light-button",
        ],
    );
    // The initial color is `CanvasText`, inherited as the keyword: dark descendants of a
    // light page resolve it again, like the system colors of the controls.
    assert_eq!(styles[0].color, WHITE);
    assert_eq!(styles[1].color, WHITE);
    assert_eq!(styles[2].color, ColorRgba::rgb(0xf1, 0xf5, 0xf9));
    assert_ne!(styles[2].background_color, ColorRgba::rgb(0xe2, 0xe8, 0xf0));
    assert_eq!(styles[3].color, ColorRgba::rgb(0x9e, 0x9e, 0xff));
    // A fixed color is inherited as it is; a `light-dark()` pair is chosen again.
    assert_eq!(styles[4].color, BLACK);
    assert_eq!(styles[5].color, ColorRgba::rgb(0xa0, 0xb0, 0xc0));
    // The light page keeps its colors.
    assert_eq!(styles[6].color, BLACK);
    assert_eq!(styles[7].background_color, ColorRgba::rgb(0xe2, 0xe8, 0xf0));
    assert_eq!(styles[7].color, ColorRgba::rgb(0x0f, 0x17, 0x2a));
}

#[test]
fn color_scheme_values() {
    let _log = ScopedThreadLogDir::new_temp("color_scheme_values");
    let styles = styles_by_id(
        r#"<div id="a"></div><div id="b"></div><div id="c"></div><div id="d"></div>"#,
        "div { color-scheme: dark }
         #a { color-scheme: only dark }
         #b { color-scheme: normal }
         #c { color-scheme: dark normal }
         #d { color-scheme: only }",
        &["a", "b", "c", "d"],
    );
    assert_eq!(styles[0].color_scheme, ColorScheme::Dark);
    assert_eq!(styles[1].color_scheme, ColorScheme::Light);
    // Invalid declarations leave the earlier value in place.
    assert_eq!(styles[2].color_scheme, ColorScheme::Dark);
    assert_eq!(styles[3].color_scheme, ColorScheme::Dark);
}

#[test]
fn modern_color_functions_reach_computed_styles() {
    let _log = ScopedThreadLogDir::new_temp("color_scheme_functions");
    let styles = styles_by_id(
        r#"<p id="p">x</p>"#,
        "p { color: hsl(120 100% 25%); background-color: color-mix(in srgb, red 25%, blue);
             outline: 2px solid oklch(62.796% 0.25768 29.23);
             text-decoration: underline lab(50% 0 0);
             box-shadow: 0 0 2px hwb(0 0% 0%) }",
        &["p"],
    );
    let p = &styles[0];
    assert_eq!(p.color, ColorRgba::rgb(0, 128, 0));
    assert_eq!(p.background_color, ColorRgba::rgb(64, 0, 191));
    assert_eq!(p.outline.color, ColorRgba::rgb(255, 0, 0));
    assert_eq!(p.decoration_color, Some(ColorRgba::rgb(119, 119, 119)));
    assert_eq!(
        p.box_shadow.map(|s| s.color),
        Some(ColorRgba::rgb(255, 0, 0))
    );
}

#[test]
fn supports_checks_color_values() {
    let _log = ScopedThreadLogDir::new_temp("color_scheme_supports");
    let styles = styles_by_id(
        r#"<p id="p">x</p>"#,
        "p { width: 1px; height: 1px }
         @supports (color: light-dark(red, red)) { p { width: 2px } }
         @supports (color: not-a-color(1)) { p { height: 9px } }
         @supports not (color: oklch(50% 0.1 10)) { p { height: 9px } }
         @supports (border-color: red hsl(0 0% 0%)) and (color: var(--x)) { p { height: 3px } }",
        &["p"],
    );
    assert_eq!(styles[0].width, lumen_css::Dimension::Px(2.0));
    assert_eq!(styles[0].height, lumen_css::Dimension::Px(3.0));
}
