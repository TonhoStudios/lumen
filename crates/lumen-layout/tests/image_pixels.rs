//! Images keep only the pixels the frame draws: decoded when they reach the viewport, at the
//! size they are drawn at, and released when a frame no longer draws them.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use lumen_css::{compute_styles, parse_stylesheet};
use lumen_display::{DisplayItem, DisplayList};
use lumen_dom::Document;
use lumen_error::{LumenError, ScopedThreadLogDir};
use lumen_font::Font;
use lumen_layout::{layout_with_images_and_scroll, DecodedPixels, LayoutImage, ViewportScroll};
use lumen_limits::ResourceLimits;

static DECODES: AtomicUsize = AtomicUsize::new(0);

/// A 400 x 200 gray image.
fn decode_photo(_: &[u8], _: &ResourceLimits) -> Result<DecodedPixels, LumenError> {
    DECODES.fetch_add(1, Ordering::Relaxed);
    Ok((400, 200, [128, 128, 128, 255].repeat(400 * 200)).into())
}

fn images(limits: &ResourceLimits) -> HashMap<String, LayoutImage> {
    let photo = |name: &str| {
        (
            name.to_owned(),
            LayoutImage::encoded(
                400,
                200,
                Arc::from(&b"photo"[..]),
                decode_photo,
                limits,
                None,
            ),
        )
    };
    HashMap::from([photo("near.png"), photo("far.png")])
}

/// A page with `near.png` drawn at `width` CSS pixels at the top and `far.png` far below
/// the 600 x 300 viewport.
fn paint(
    images: &HashMap<String, LayoutImage>,
    width: u32,
    scroll_y: f32,
    limits: &ResourceLimits,
) -> DisplayList {
    let mut doc = Document::new(*limits);
    let near = doc
        .create_element(
            "img",
            &[("src", "near.png"), ("style", &format!("width:{width}px"))],
        )
        .unwrap();
    let gap = doc
        .create_element("div", &[("style", "height:3000px")])
        .unwrap();
    let far = doc
        .create_element("img", &[("src", "far.png"), ("style", "width:100px")])
        .unwrap();
    for node in [near, gap, far] {
        doc.append_child(doc.root(), node).unwrap();
    }
    let sheet = parse_stylesheet("img { display: block }", limits).unwrap();
    let styles = compute_styles(&doc, &[sheet], limits).unwrap();
    let scroll = ViewportScroll {
        scroll_x: 0.0,
        scroll_y,
    };
    layout_with_images_and_scroll(
        &doc,
        &styles,
        &Font::builtin_test_font(),
        images,
        600,
        300,
        scroll,
        limits,
    )
    .unwrap()
    .1
}

fn drawn_sizes(list: &DisplayList) -> Vec<(u32, u32)> {
    list.items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::DrawImage { width, height, .. } => Some((*width, *height)),
            _ => None,
        })
        .collect()
}

#[test]
fn images_keep_only_the_pixels_frames_draw() {
    let _logs = ScopedThreadLogDir::new_temp("image_pixels");
    let limits = ResourceLimits::browsing();
    let images = images(&limits);

    // Drawn at a quarter of its width: the image keeps a quarter-size reduction, and the
    // image below the viewport is never decoded.
    let list = paint(&images, 100, 0.0, &limits);
    assert_eq!(drawn_sizes(&list), vec![(100, 50)]);
    assert_eq!(images["near.png"].kept_pixel_bytes(), 100 * 50 * 4);
    assert_eq!(images["far.png"].kept_pixel_bytes(), 0);
    assert_eq!(DECODES.load(Ordering::Relaxed), 1);

    // Drawn larger: decoded again at its natural size, never more.
    let list = paint(&images, 500, 0.0, &limits);
    assert_eq!(drawn_sizes(&list), vec![(400, 200)]);

    // Scrolled to the bottom: the top image gives its pixels back, the bottom one is decoded.
    let list = paint(&images, 500, 3000.0, &limits);
    assert_eq!(drawn_sizes(&list), vec![(100, 50)]);
    assert_eq!(images["near.png"].kept_pixel_bytes(), 0);
    assert_eq!(images["far.png"].kept_pixel_bytes(), 100 * 50 * 4);
    // Layout still uses the natural size of images it does not draw.
    assert_eq!(
        (images["near.png"].width, images["near.png"].height),
        (400, 200)
    );
}
