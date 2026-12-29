//! Line clamping, text fill colors, layered backgrounds and grid spans on both sides.

use lumen_display::{Color, DisplayItem};

use crate::test_page::{lay_out, Page};

const BASE: &str = "body { margin: 0; font-size: 16px; line-height: 20px } #box { width: 200px }";
const CLAMP: &str =
    "display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; overflow: hidden";
const LINES: &str = "<div id=box>aa<br>bb<br>cc<br>dd</div>";

fn text(page: &Page) -> String {
    page.list.glyphs.iter().map(|g| g.codepoint).collect()
}

fn glyph_colors(page: &Page) -> Vec<Color> {
    page.list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::DrawGlyphRun { color, .. } => Some(*color),
            _ => None,
        })
        .collect()
}

fn images(page: &Page) -> Vec<[u8; 4]> {
    page.list
        .items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::DrawImage { rgba_pixels, .. } => Some([
                rgba_pixels[0],
                rgba_pixels[1],
                rgba_pixels[2],
                rgba_pixels[3],
            ]),
            _ => None,
        })
        .collect()
}

#[test]
fn line_clamp_keeps_the_first_lines_and_marks_the_last() {
    let page = lay_out(&format!("{BASE} #box {{ {CLAMP} }}"), LINES);
    assert_eq!(page.rects["box"].height, 40.0);
    let shown = text(&page);
    assert!(shown.starts_with("aabb"), "{shown}");
    assert!(!shown.contains('c'), "{shown}");
    assert!(shown.ends_with('…') || shown.ends_with("..."), "{shown}");
}

#[test]
fn line_clamp_needs_a_vertical_clipped_webkit_box() {
    for undo in [
        "display: block",
        "-webkit-box-orient: horizontal",
        "-webkit-line-clamp: none",
        "-webkit-line-clamp: 4",
        "overflow: visible",
    ] {
        let page = lay_out(&format!("{BASE} #box {{ {CLAMP}; {undo} }}"), LINES);
        assert_eq!(page.rects["box"].height, 80.0, "{undo}");
        assert_eq!(text(&page), "aabbccdd", "{undo}");
    }
    let inline = CLAMP.replace("-webkit-box;", "-webkit-inline-box;");
    let page = lay_out(&format!("{BASE} #box {{ {inline} }}"), LINES);
    assert_eq!(page.rects["box"].height, 40.0);
}

#[test]
fn text_fill_color_is_inherited_and_paints_the_glyphs() {
    let red = Color::rgba(255, 0, 0, 255);
    let page = lay_out(
        &format!("{BASE} #box {{ color: blue; -webkit-text-fill-color: red }}"),
        "<div id=box><span>a</span></div>",
    );
    assert_eq!(glyph_colors(&page), [red]);
    let page = lay_out(
        &format!(
            "{BASE} #box {{ -webkit-text-fill-color: red }}              span {{ color: blue; -webkit-text-fill-color: currentcolor }}"
        ),
        "<div id=box><span>a</span></div>",
    );
    assert_eq!(glyph_colors(&page), [Color::rgba(0, 0, 255, 255)]);
}

#[test]
fn text_clipped_backgrounds_color_the_text_instead_of_filling_the_box() {
    let page = lay_out(
        &format!(
            "{BASE} #box {{ background: linear-gradient(red, red); -webkit-background-clip: text;              -webkit-text-fill-color: transparent }}"
        ),
        "<div id=box>a</div>",
    );
    assert!(images(&page).is_empty());
    assert_eq!(glyph_colors(&page), [Color::rgba(255, 0, 0, 255)]);
}

#[test]
fn gradient_layers_are_painted_from_the_bottom_up() {
    let page = lay_out(
        &format!(
            "{BASE} #box {{ height: 20px; background-image: linear-gradient(red, red),              linear-gradient(blue, blue) }}"
        ),
        "<div id=box></div>",
    );
    assert_eq!(images(&page), [[0, 0, 255, 255], [255, 0, 0, 255]]);
}

#[test]
fn a_grid_item_with_spans_on_both_sides_spans_its_columns() {
    let page = lay_out(
        "body { margin: 0 } #box { display: grid; width: 300px;          grid-template-columns: repeat(3, 100px) } #a { grid-column: span 3/span 3; height: 10px }",
        "<div id=box><div id=a></div></div>",
    );
    assert_eq!(page.at("a"), "0,0,300,10");
}
