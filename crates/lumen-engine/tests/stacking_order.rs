//! Boxes of the same stacking level paint in document order, wherever layout placed them.

use lumen_engine::{render_html_to_png, RenderOptions};
use lumen_error::ScopedThreadLogDir;

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];

/// The colour at (10, 10) of `body`, where `.a` is an absolute red box that covers its container
/// and `.c` a relative green one.
fn top_colour(css: &str, body: &str) -> [u8; 3] {
    let _logs = ScopedThreadLogDir::new_temp("stacking_order");
    let html = format!(
        "<!doctype html><style>body{{margin:0}}.r{{position:relative;width:40px;height:40px}}\
         .a{{position:absolute;inset:0;background:#f00}}\
         .c{{position:relative;width:40px;height:40px;background:#0f0}}{css}</style>{body}"
    );
    let options = RenderOptions {
        width: 60,
        height: 60,
        ..RenderOptions::default()
    };
    let frame = render_html_to_png(&html, &options).unwrap().framebuffer;
    let at = (10 * frame.width as usize + 10) * 4;
    frame.pixels[at..at + 3].try_into().unwrap()
}

#[test]
fn a_later_relative_box_covers_an_earlier_absolute_one() {
    let body = "<div class=r><div class=a></div><div class=c></div></div>";
    assert_eq!(top_colour("", body), GREEN);
    let body = "<div class=r><div class=c></div><div class=a></div></div>";
    assert_eq!(top_colour("", body), RED);
}

#[test]
fn static_wrappers_do_not_change_the_order() {
    let body = "<div class=r><div><div class=a></div></div><div><div class=c></div></div></div>";
    assert_eq!(top_colour("", body), GREEN);
}

#[test]
fn equal_z_indexes_paint_in_document_order() {
    for z in ["1", "-1"] {
        let css = format!(".r{{z-index:0}}.a,.c{{z-index:{z}}}");
        let body = "<div class=r><div class=a></div><div class=c></div></div>";
        assert_eq!(top_colour(&css, body), GREEN, "z-index {z}");
    }
    let body = "<div class=r><div class=a></div><div class=c></div></div>";
    assert_eq!(top_colour(".a{z-index:2}.c{z-index:1}", body), RED);
}

#[test]
fn generated_boxes_take_the_place_of_their_pseudo_element() {
    let css = ".r::before{content:'';position:absolute;inset:0;background:#f00}";
    let body = "<div class=r><div class=c></div></div>";
    assert_eq!(top_colour(css, body), GREEN);
    let css = ".r::after{content:'';position:absolute;inset:0;background:#f00}";
    assert_eq!(top_colour(css, body), RED);
}

#[test]
fn flex_items_paint_in_order_modified_document_order() {
    let body = "<div class=r><div class=a></div><div class=c></div></div>";
    assert_eq!(top_colour(".r{display:flex}", body), GREEN);
    // `order` moves the item before its sibling for painting too.
    let css = ".r{display:flex}.c{order:-1}.d{position:relative;width:40px;height:40px;\
               margin-left:-40px;flex:none;background:#f00}.c{flex:none}";
    let body = "<div class=r><div class=d style='margin-left:0'></div><div class=c \
                style='margin-right:-40px'></div></div>";
    assert_eq!(top_colour(css, body), RED);
}
