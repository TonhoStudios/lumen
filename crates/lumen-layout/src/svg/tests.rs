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
    let (pixels, exceeded) = rasterize(&doc, &styles, svg, (20, 20), &limits);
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
    let (pixels, exceeded) = rasterize(&doc, &[], svg, (20, 20), &limits);
    assert_eq!(exceeded.unwrap().kind, LimitKind::SvgPathSegments);
    let drawing = Drawing(pixels);
    assert_eq!(drawing.at(3, 3), RED);
    assert_eq!(drawing.at(12, 12), CLEAR);
}
