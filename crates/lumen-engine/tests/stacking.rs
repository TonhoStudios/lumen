//! Fixed and absolute boxes are painted in the stacking context they are written in, though
//! their containing block lies outside it.
use lumen_engine::{render_html_to_png, RenderOptions};
use lumen_error::ScopedThreadLogDir;

const STYLE: &str = "<style>body{margin:0}\
    .over{position:fixed;z-index:1000}.veil{position:fixed;inset:0;background:#000}\
    .page{position:relative;width:60px;height:40px;background:#fff}\
    .box{width:20px;height:20px;background:red}</style>";

/// The colors of a 60x40 page at the center of its top left 20x20 square and at its far end.
fn colors(body: &str) -> [[u8; 3]; 2] {
    let _logs = ScopedThreadLogDir::new_temp("stacking");
    let options = RenderOptions {
        width: 60,
        height: 40,
        ..RenderOptions::default()
    };
    let out = render_html_to_png(&format!("{STYLE}{body}"), &options).unwrap();
    [(10, 10), (55, 35)].map(|(x, y)| {
        let start = (y * out.framebuffer.width as usize + x) * 4;
        let pixel = &out.framebuffer.pixels[start..start + 3];
        [pixel[0], pixel[1], pixel[2]]
    })
}

const RED: [u8; 3] = [255, 0, 0];
const BLACK: [u8; 3] = [0, 0, 0];
const WHITE: [u8; 3] = [255, 255, 255];

#[test]
fn a_veil_covers_the_page_with_the_z_index_around_it() {
    for page in [
        "<div class=page></div>",
        "<div class=page style='z-index:999'></div>",
        "<div class=page style='position:static;overflow:hidden'></div>",
        "<div class=page style='position:static;opacity:.99'></div>",
    ] {
        let veil = "<div class=over><div><div class=veil></div></div></div>";
        assert_eq!(colors(&format!("{veil}{page}")), [BLACK; 2], "{page}");
    }
    let above = "<div class=over><div class=veil></div></div>\
                 <div class=page style='z-index:1001'></div>";
    assert_eq!(colors(above), [WHITE; 2]);
    // One made by a pseudo-element.
    let pseudo = "<style>.over::before{content:'';position:fixed;inset:0;background:#000}</style>\
                  <div class=over></div><div class=page></div>";
    assert_eq!(colors(pseudo), [BLACK; 2]);
}

#[test]
fn a_dialog_stays_above_its_own_veil() {
    for dialog in [
        "<div class=box style='position:relative'></div>",
        "<div class=box style='position:relative;z-index:1'></div>",
        "<div class=box style='position:fixed;top:0;left:0'></div>",
        "<div class=box style='position:absolute;top:0;left:0;z-index:2'></div>",
    ] {
        for around in ["", "inset:0;overflow:auto", "inset:0"] {
            let body = format!(
                "<div class=over style='{around}'><div class=veil></div>{dialog}</div>\
                 <div class=page></div>"
            );
            assert_eq!(colors(&body), [RED, BLACK], "{around} {dialog}");
        }
    }
    let below = "<div class=over><div class=veil style='z-index:3'></div>\
                 <div class=box style='position:relative;z-index:2'></div></div>";
    assert_eq!(colors(below), [BLACK; 2]);
}

#[test]
fn a_fixed_box_escapes_the_clip_of_the_box_it_is_written_in() {
    for around in [
        "overflow:hidden;width:0;height:0",
        "overflow:hidden;width:20px;height:20px",
    ] {
        let body = format!(
            "<div class=page></div><div class=over style='{around}'><div class=veil></div></div>"
        );
        assert_eq!(colors(&body), [BLACK; 2], "{around}");
    }
}

#[test]
fn opacity_applies_to_the_positioned_boxes_written_in_it() {
    let body = "<div style='opacity:.5'><div class=veil></div></div>";
    let [near, far] = colors(body);
    assert_eq!(near, far);
    assert!((126..=129).contains(&near[0]), "{near:?}");
    let absolute = "<div class=page><div style='opacity:0'>\
                    <div class=box style='position:absolute;top:0;left:0'></div></div></div>";
    assert_eq!(colors(absolute), [WHITE; 2]);
}
