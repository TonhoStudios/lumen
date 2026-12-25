use super::*;
use lumen_html::parse_html;

/// Draws `content` in a 20 by 20 `<svg>`, with the rules of `css`.
fn draw_with(css: &str, attributes: &str, content: &str) -> Drawing {
    let limits = ResourceLimits::strict_for_tests();
    let html = format!("<svg width=20 height=20 {attributes}>{content}</svg>");
    let doc = parse_html(&html, &limits).unwrap().document;
    let sheet = lumen_css::parse_stylesheet(css, &limits).unwrap();
    let styles = lumen_css::compute_styles(&doc, &[sheet], &limits).unwrap();
    let svg = doc
        .descendants(doc.root())
        .into_iter()
        .find(|node| doc.tag_name(*node) == Some("svg"))
        .unwrap();
    let fonts = FontRegistry::new(lumen_font::Font::builtin_test_font());
    let (pixels, exceeded) = rasterize(&doc, &styles, svg, (20, 20), Some(&fonts), &limits);
    assert!(exceeded.is_none());
    Drawing(pixels)
}

fn draw(content: &str) -> Drawing {
    draw_with("", "", content)
}

struct Drawing(Vec<u8>);

impl Drawing {
    fn at(&self, x: usize, y: usize) -> [u8; 4] {
        let start = (y * 20 + x) * 4;
        self.0[start..start + 4].try_into().unwrap()
    }
}

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const CLEAR: [u8; 4] = [0, 0, 0, 0];

#[test]
fn style_rules_win_over_attributes_and_are_inherited() {
    let drawing = draw_with(
        ".red { fill: red } .blue { color: blue }",
        "class=red",
        "<rect width=5 height=5 /><rect x=10 width=5 height=5 fill=blue />\
         <rect y=10 width=5 height=5 fill=red class=blue style='fill: currentColor' />",
    );
    assert_eq!(drawing.at(2, 2), RED);
    assert_eq!(drawing.at(12, 2), BLUE);
    assert_eq!(drawing.at(2, 12), BLUE);

    let drawing = draw_with(
        "rect { fill: red }",
        "",
        "<rect width=5 height=5 fill=blue />",
    );
    assert_eq!(drawing.at(2, 2), RED);
}

#[test]
fn attributes_use_custom_properties() {
    let css = "svg { --ink: red } .blue { --ink: blue } .rule { fill: blue }";
    let drawing = draw_with(
        css,
        "fill=blue",
        "<rect width=5 height=5 fill='var(--ink)' />\
         <g class=blue fill='var(--ink)'><rect x=10 width=5 height=5 /></g>\
         <rect y=10 width=5 height=5 fill='var(--none, red)' />\
         <rect x=10 y=10 width=5 height=5 fill='var(--ink)' class=rule />\
         <rect x=15 y=15 width=5 height=5 fill='var(--none)' />",
    );
    assert_eq!(drawing.at(2, 2), RED);
    assert_eq!(
        drawing.at(12, 2),
        BLUE,
        "children inherit what it resolves to"
    );
    assert_eq!(drawing.at(2, 12), RED, "the fallback is used");
    assert_eq!(drawing.at(12, 12), BLUE, "style rules win");
    assert_eq!(drawing.at(17, 17), BLUE, "an unknown variable inherits");
}

#[test]
fn transforms_nest() {
    let drawing = draw(
        "<g transform='translate(10 0)'><rect width=1 height=1 fill=red \
         transform='scale(5)' /></g>",
    );
    assert_eq!(drawing.at(12, 2), RED);
    assert_eq!(drawing.at(2, 2), CLEAR);
    assert_eq!(drawing.at(16, 2), CLEAR);
}

#[test]
fn curves_are_round_and_smooth() {
    let drawing = draw("<circle cx=10 cy=10 r=10 fill=red />");
    assert_eq!(drawing.at(10, 10), RED);
    assert_eq!(drawing.at(0, 0), CLEAR);
    let partial = (0..20).filter(|x| {
        let alpha = drawing.at(*x, 1)[3];
        alpha > 0 && alpha < 255
    });
    assert!(partial.count() >= 2);
}

#[test]
fn even_odd_paths_have_holes() {
    let path = "M0 0H20V20H0Z M5 5H15V15H5Z";
    let filled = draw(&format!("<path fill=red d='{path}' />"));
    assert_eq!(filled.at(10, 10), RED);
    let hole = draw(&format!("<path fill=red fill-rule=evenodd d='{path}' />"));
    assert_eq!(hole.at(10, 10), CLEAR);
    assert_eq!(hole.at(2, 10), RED);
}

#[test]
fn uses_draw_symbols_in_their_own_view_box() {
    let drawing = draw(
        "<symbol id=icon viewBox='0 0 2 2'><rect width=1 height=2 /></symbol>\
         <use href='#icon' x=10 y=10 width=10 height=10 fill=red />",
    );
    assert_eq!(drawing.at(12, 15), RED);
    assert_eq!(drawing.at(17, 15), CLEAR);
    assert_eq!(drawing.at(2, 2), CLEAR);
}

#[test]
fn uses_of_themselves_end() {
    let drawing = draw(
        "<g id=a><rect width=5 height=5 fill=red /><use href='#a' /><use href='#a' x=1 /></g>",
    );
    assert_eq!(drawing.at(2, 2), RED);
}

#[test]
fn gradients_go_from_stop_to_stop() {
    let drawing = draw(
        "<defs><linearGradient id=stops><stop stop-color=red /><stop offset=1 \
         stop-color=blue /></linearGradient><linearGradient id=down href='#stops' x2=0 y2=1 />\
         <radialGradient id=round href='#stops' /></defs>\
         <rect width=20 height=10 fill='url(#stops)' />\
         <rect y=10 width=10 height=10 fill='url(#down)' />\
         <rect x=10 y=10 width=10 height=10 fill='url(#round)' />",
    );
    let reddish = |[r, _, b, _]: [u8; 4]| r > b;
    assert!(reddish(drawing.at(1, 5)) && !reddish(drawing.at(18, 5)));
    assert!(reddish(drawing.at(5, 11)) && !reddish(drawing.at(5, 18)));
    assert!(reddish(drawing.at(15, 15)) && !reddish(drawing.at(10, 10)));
}

#[test]
fn paints_without_a_gradient_use_the_fallback() {
    let drawing = draw(
        "<rect width=5 height=5 fill='url(#no) red' /><rect x=10 width=5 height=5 \
         fill='url(#no)' />",
    );
    assert_eq!(drawing.at(2, 2), RED);
    assert_eq!(drawing.at(12, 2), CLEAR);
}

#[test]
fn clips_cut_shapes_and_nest() {
    let drawing = draw(
        "<clipPath id=left><rect width=10 height=20 /></clipPath>\
         <clipPath id=top clipPathUnits=objectBoundingBox><rect width=1 height='.5' /></clipPath>\
         <g clip-path='url(#left)'><rect width=20 height=20 fill=red clip-path='url(#top)' /></g>",
    );
    assert_eq!(drawing.at(5, 5), RED);
    assert_eq!(drawing.at(15, 5), CLEAR);
    assert_eq!(drawing.at(5, 15), CLEAR);
}

#[test]
fn hidden_shapes_are_not_drawn() {
    let drawing = draw_with(
        ".gone { display: none } .unseen { visibility: hidden }",
        "",
        "<rect class=gone width=20 height=20 /><g class=unseen><rect width=20 height=20 /></g>\
         <g display=none><rect width=20 height=20 /></g><defs><rect width=20 height=20 /></defs>",
    );
    assert_eq!(drawing.at(5, 5), CLEAR);
}

#[test]
fn view_boxes_keep_their_proportions() {
    let content = "<rect width=2 height=1 fill=red />";
    let centered = draw_with("", "viewBox='0 0 2 1'", content);
    assert_eq!(centered.at(10, 2), CLEAR);
    assert_eq!(centered.at(10, 10), RED);
    let stretched = draw_with("", "viewBox='0 0 2 1' preserveAspectRatio=none", content);
    assert_eq!(stretched.at(10, 2), RED);
}

#[test]
fn lines_have_strokes_and_no_fill() {
    let drawing = draw("<line x1=0 y1=10 x2=20 y2=10 stroke=red stroke-width=4 />");
    assert_eq!(drawing.at(10, 9), RED);
    assert_eq!(drawing.at(10, 11), RED);
    assert_eq!(drawing.at(10, 13), CLEAR);
}

#[test]
fn malformed_content_is_left_out() {
    let drawing = draw(
        "<path d='M0 0 L x' fill=red /><rect width=-5 height=5 /><circle r=NaN />\
         <rect width=5 height=5 fill='#zz' stroke='url(#' clip-path='url(#none)' />\
         <polygon points='1,' /><use href='#nothing' /><use />",
    );
    assert_eq!(drawing.at(2, 2), [0, 0, 0, 255]);
    assert_eq!(drawing.at(12, 12), CLEAR);
}

#[test]
fn drawings_over_the_segment_limit_stop() {
    let limits = ResourceLimits {
        max_svg_path_segments: 2,
        ..ResourceLimits::strict_for_tests()
    };
    let html = "<svg><rect width=5 height=5 fill=red /><rect width=1 height=1 />\
                <rect width=20 height=20 fill=blue /></svg>";
    let doc = parse_html(html, &limits).unwrap().document;
    let svg = doc
        .descendants(doc.root())
        .into_iter()
        .find(|node| doc.tag_name(*node) == Some("svg"))
        .unwrap();
    let (pixels, exceeded) = rasterize(&doc, &[], svg, (20, 20), None, &limits);
    assert_eq!(exceeded.unwrap().kind, LimitKind::SvgPathSegments);
    let drawing = Drawing(pixels);
    assert_eq!(drawing.at(3, 3), RED);
    assert_eq!(drawing.at(12, 12), CLEAR);
}

#[test]
fn masks_show_by_brightness_and_alpha() {
    let drawing = draw(
        "<mask id=m maskUnits=userSpaceOnUse x=0 y=0 width=20 height=15>\
         <rect width=10 height=20 fill=white /><rect x=10 width=5 height=20 fill=black />\
         <rect x=15 width=5 height=20 fill=white opacity=.5 /></mask>\
         <g mask='url(#m)'><rect width=20 height=20 fill=red /></g>",
    );
    assert_eq!(drawing.at(2, 2), RED);
    assert_eq!(drawing.at(12, 2), CLEAR, "black hides");
    assert!((120..=135).contains(&drawing.at(17, 2)[3]));
    assert_eq!(drawing.at(2, 17), CLEAR, "outside of the mask's rectangle");

    let drawing = draw(
        "<mask id=m style='mask-type: alpha'><rect width=10 height=20 /></mask>\
         <rect width=20 height=20 fill=red mask='url(#m)' />",
    );
    assert_eq!(drawing.at(2, 2), RED);
    assert_eq!(drawing.at(12, 2), CLEAR);
}

#[test]
fn masks_may_be_measured_by_the_box_of_the_shape() {
    let drawing = draw(
        "<mask id=m maskContentUnits=objectBoundingBox>\
         <rect width=.5 height=1 fill=white /></mask>\
         <rect x=10 width=10 height=10 fill=red mask='url(#m)' />",
    );
    assert_eq!(drawing.at(12, 2), RED);
    assert_eq!(drawing.at(17, 2), CLEAR);
}

#[test]
fn masks_that_are_missing_or_mask_themselves_end() {
    let shape = "<rect width=20 height=20 fill=red mask='url(#m)' />";
    assert_eq!(draw(shape).at(2, 2), RED, "no such mask");
    let own = "<mask id=m><rect width=20 height=20 fill=white mask='url(#m)' /></mask>";
    assert_eq!(draw(&format!("{own}{shape}")).at(2, 2), RED);
    let empty = format!("<mask id=m></mask>{shape}");
    assert_eq!(
        draw(&empty).at(2, 2),
        CLEAR,
        "an empty mask hides everything"
    );
}

/// The columns and the rows of the pixels a drawing fills, from the first to the last.
fn extent(drawing: &Drawing) -> Option<((usize, usize), (usize, usize))> {
    let drawn = |x: usize, y: usize| drawing.at(x, y)[3] > 127;
    let xs: Vec<usize> = (0..20).filter(|x| (0..20).any(|y| drawn(*x, y))).collect();
    let ys: Vec<usize> = (0..20).filter(|y| (0..20).any(|x| drawn(x, *y))).collect();
    Some(((*xs.first()?, *xs.last()?), (*ys.first()?, *ys.last()?)))
}

#[test]
fn text_stands_on_its_position() {
    let at = |attributes: &str| {
        extent(&draw(&format!(
            "<text x=10 y=15 font-size=10 fill=red {attributes}>H</text>"
        )))
        .unwrap()
    };
    let (start, rows) = at("");
    assert!(start.0 >= 10 && rows.1 == 14, "{start:?} {rows:?}");
    let (end, _) = at("text-anchor=end");
    assert!(end.1 < 10, "{end:?}");
    let (middle, _) = at("text-anchor=middle");
    assert!(middle.0 < 10 && middle.1 >= 10, "{middle:?}");
    let (_, lower) = at("dominant-baseline=central");
    assert!(lower.1 > rows.1);
    let (_, moved) = at("dy=-.5em");
    assert_eq!(moved.1, rows.1 - 5);
    let (_, shifted) = at("transform='translate(0 2)'");
    assert_eq!(shifted.1, rows.1 + 2);
}

#[test]
fn spans_go_on_after_the_text_before_them() {
    let drawing = draw(
        "<text y=10 font-size=8 fill=red>\n I<tspan fill=blue> I</tspan><tspan x=0 y=20>I</tspan></text>",
    );
    // Thin strokes cover their pixels in part, which fades the color and does not change it.
    let has = |color: [u8; 4], rows: std::ops::Range<usize>| {
        rows.clone().any(|y| {
            (0..20).any(|x| {
                let [r, g, b, a] = drawing.at(x, y);
                a > 0 && [r, g, b] == color[..3]
            })
        })
    };
    assert!(has(RED, 0..10) && has(BLUE, 0..10));
    assert!(has(RED, 12..20) && !has(BLUE, 12..20));
}

#[test]
fn text_can_be_cut_out_with_a_mask() {
    let drawing = draw(
        "<mask id=m><rect width=20 height=20 fill=white />\
         <text x=2 y=18 font-size=20>H</text></mask>\
         <rect width=20 height=20 fill=red mask='url(#m)' />",
    );
    assert_eq!(drawing.at(0, 0), RED);
    assert!((0..20).any(|x| drawing.at(x, 10) == CLEAR));
}

#[test]
fn fills_follow_the_color_scheme() {
    let css = "rect { fill: light-dark(red, blue) } .dark { color-scheme: dark }";
    let drawing = draw_with(
        css,
        "",
        "<rect width=5 height=5 /><rect x=10 width=5 height=5 class=dark />",
    );
    assert_eq!(drawing.at(2, 2), RED);
    assert_eq!(drawing.at(12, 2), BLUE);
}

#[test]
fn text_supports_per_character_positions_and_rotation() {
    let drawing = draw("<text x='1 13' y='9 18' font-size=8 fill=red>II</text>");
    let has_in = |xs: std::ops::Range<usize>, ys: std::ops::Range<usize>| {
        ys.clone()
            .any(|y| xs.clone().any(|x| drawing.at(x, y)[3] > 64))
    };
    // First 'I' is placed near (1, 9); second 'I' jumps to (13, 18).
    assert!(has_in(0..8, 1..10));
    assert!(has_in(12..20, 10..20));
    assert!(!has_in(12..20, 0..8));
}

#[test]
fn text_path_follows_referenced_and_inline_paths() {
    // Vertical path going down at x=10: text laid along it spreads vertically across rows.
    let drawing = draw(
        "<defs><path id=p d='M 10 0 L 10 20' /></defs>\
         <text font-size=8 fill=red><textPath href='#p' startOffset='10%'>HHH</textPath></text>",
    );
    let top = (1..10).any(|y| (4..18).any(|x| drawing.at(x, y)[3] > 64));
    let bottom = (10..20).any(|y| (4..18).any(|x| drawing.at(x, y)[3] > 64));
    assert!(
        top && bottom,
        "textPath along vertical path should draw top and bottom"
    );

    // Inline `path` attribute (SVG 2) with `startOffset="50%"` and `text-anchor="middle"`.
    let inline = draw(
        "<text font-size=8 fill=blue text-anchor=middle>\
         <textPath path='M 0 14 L 20 14' startOffset='50%'>I</textPath></text>",
    );
    assert!(
        (6..14).any(|x| (4..16).any(|y| inline.at(x, y)[3] > 64)),
        "inline textPath should draw centered along the path"
    );
}

#[test]
fn svg_image_document_renders_text() {
    let limits = ResourceLimits::strict_for_tests();
    let parsed = lumen_html::parse_html(
        "<svg width=20 height=20><text x=2 y=15 font-size=12 fill=red>H</text></svg>",
        &limits,
    )
    .unwrap();
    let svg = parsed.document.elements_by_tag_name("svg")[0];
    let img = crate::try_rasterize_svg_document(&parsed.document, svg, &limits).unwrap();
    let pixels = img.rgba_pixels().unwrap();
    let has_red = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px[0] > 200 && px[1] < 50 && px[3] > 127);
    assert!(has_red, "SVG rasterized as an image must render <text>");
}
