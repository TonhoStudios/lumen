#![forbid(unsafe_code)]

//! Visual and structural regression tests (reftests) for Lumen's end-to-end pipeline.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use lumen_display::{Color, DisplayItem, Framebuffer};
use lumen_dom::NodeKind;
use lumen_engine::{
    fnv1a_64, render_html_to_png, render_html_with_assets, NavigatorSession, RenderOptions,
    RenderOutput,
};
use lumen_error::{ErrorTier, ScopedThreadLogDir};
use lumen_html::parse_html;
use lumen_image::{decode_image, encode_test_jpeg, encode_test_png_dynamic_huffman};
use lumen_layout::{LayoutImage, ViewportScroll};
use lumen_limits::LimitKind;
use lumen_raster_cpu::decode_png_basic;
use lumen_window::{
    CursorIcon, HeadlessWindow, MouseButton, WindowBackend, WindowConfig, WindowEvent,
};

const HTML_01: &str = include_str!("../../../tests/reftests/01_box_model.html");
const HTML_02: &str = include_str!("../../../tests/reftests/02_margin_collapsing.html");
const HTML_03: &str = include_str!("../../../tests/reftests/03_inline_text_align.html");
const HTML_04: &str = include_str!("../../../tests/reftests/04_cascade_specificity.html");
const HTML_05: &str = include_str!("../../../tests/reftests/05_inheritance.html");
const HTML_06: &str = include_str!("../../../tests/reftests/06_flexbox_row.html");
const HTML_07: &str = include_str!("../../../tests/reftests/07_flexbox_column_grow.html");
const HTML_08: &str = include_str!("../../../tests/reftests/08_border_radius.html");
const HTML_09: &str = include_str!("../../../tests/reftests/09_opacity_blending.html");
const HTML_10: &str = include_str!("../../../tests/reftests/10_overflow_hidden_clip.html");
const HTML_11: &str = include_str!("../../../tests/reftests/11_malformed_html_recovery.html");
const HTML_12: &str = include_str!("../../../tests/reftests/12_limit_stress_10k_nodes.html");
const HTML_13: &str = include_str!("../../../tests/reftests/13_image_rendering.html");
const HTML_14: &str = include_str!("../../../tests/reftests/14_scroll_and_links.html");

fn render_verified_deterministic(name: &str, html: &str) -> RenderOutput {
    let options = RenderOptions::default();
    let out_a = render_html_to_png(html, &options)
        .unwrap_or_else(|err| panic!("reftest {name} failed on first render: {err}"));
    let out_b = render_html_to_png(html, &options)
        .unwrap_or_else(|err| panic!("reftest {name} failed on second render: {err}"));

    assert_eq!(
        out_a.png_data, out_b.png_data,
        "reftest {name} produced non-deterministic PNG bytes"
    );
    assert_eq!(
        fnv1a_64(&out_a.png_data),
        fnv1a_64(&out_b.png_data),
        "reftest {name} produced differing FNV-1a hashes"
    );

    let decoded = decode_png_basic(&out_a.png_data, &options.limits)
        .unwrap_or_else(|err| panic!("reftest {name} emitted invalid PNG: {err}"));
    assert_eq!(
        decoded, out_a.framebuffer,
        "reftest {name} decoded PNG differs from framebuffer"
    );

    out_a
}

fn dark_pixel_x_bounds(
    fb: &Framebuffer,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
) -> Option<(u32, u32, f64)> {
    let mut min_x = u32::MAX;
    let mut max_x = 0u32;
    let mut sum_x = 0u64;
    let mut count = 0u64;

    for y in y0..y1 {
        for x in x0..x1 {
            let Some(px) = fb.pixel(x, y) else {
                continue;
            };
            if px[0] < 180 && px[1] < 180 && px[2] < 180 {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                sum_x += u64::from(x);
                count += 1;
            }
        }
    }

    if count == 0 {
        None
    } else {
        Some((min_x, max_x, sum_x as f64 / count as f64))
    }
}

fn has_dark_pixel(fb: &Framebuffer, x0: u32, y0: u32, x1: u32, y1: u32) -> bool {
    for y in y0..y1 {
        for x in x0..x1 {
            let Some(px) = fb.pixel(x, y) else {
                continue;
            };
            if px[0] < 100 && px[1] < 100 && px[2] < 100 {
                return true;
            }
        }
    }
    false
}

#[test]
fn reftest_01_box_model() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_01");
    let out = render_verified_deterministic("01_box_model", HTML_01);
    assert!(out.warnings.is_empty());

    // content-box: 100x60 + 2*10 padding + 2*10 border = 140x100 at y=0..100.
    assert_eq!(out.framebuffer.pixel(5, 5), Some([0, 0, 255, 255]));
    assert_eq!(out.framebuffer.pixel(15, 15), Some([255, 0, 0, 255]));
    assert_eq!(out.framebuffer.pixel(50, 50), Some([255, 0, 0, 255]));
    assert_eq!(out.framebuffer.pixel(135, 50), Some([0, 0, 255, 255]));
    assert_eq!(out.framebuffer.pixel(145, 50), Some([255, 255, 255, 255]));

    // border-box: total 100x60 at y=100..160.
    assert_eq!(out.framebuffer.pixel(5, 105), Some([0, 128, 0, 255]));
    assert_eq!(out.framebuffer.pixel(15, 115), Some([255, 255, 0, 255]));
    assert_eq!(out.framebuffer.pixel(50, 130), Some([255, 255, 0, 255]));
    assert_eq!(out.framebuffer.pixel(95, 130), Some([0, 128, 0, 255]));
    assert_eq!(out.framebuffer.pixel(105, 130), Some([255, 255, 255, 255]));

    let has_140 = out
        .layout_tree
        .boxes
        .iter()
        .any(|b| (b.geometry.border_rect.width - 140.0).abs() < 0.5);
    let has_100 = out
        .layout_tree
        .boxes
        .iter()
        .any(|b| (b.geometry.border_rect.width - 100.0).abs() < 0.5);
    assert!(has_140 && has_100);
}

#[test]
fn reftest_02_margin_collapsing() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_02");
    let out = render_verified_deterministic("02_margin_collapsing", HTML_02);
    assert!(out.warnings.is_empty());

    // First block occupies y=0..40, collapsed gap is max(30, 20)=30 (y=40..70),
    // second block occupies y=70..110.
    assert_eq!(out.framebuffer.pixel(60, 20), Some([255, 0, 0, 255]));
    assert_eq!(out.framebuffer.pixel(60, 55), Some([255, 255, 255, 255]));
    assert_eq!(out.framebuffer.pixel(60, 75), Some([0, 0, 255, 255]));
    assert_eq!(out.framebuffer.pixel(60, 105), Some([0, 0, 255, 255]));
    assert_eq!(out.framebuffer.pixel(60, 115), Some([255, 255, 255, 255]));
}

#[test]
fn reftest_03_inline_text_align() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_03");
    let out = render_verified_deterministic("03_inline_text_align", HTML_03);
    assert!(out.warnings.is_empty());

    let left_bounds = dark_pixel_x_bounds(&out.framebuffer, 0, 0, 220, 70);
    let (left_min, left_max, left_mean) = left_bounds.expect("left glyph pixels");
    let center_bounds = dark_pixel_x_bounds(&out.framebuffer, 0, 70, 220, 140);
    let (center_min, center_max, center_mean) = center_bounds.expect("center glyph pixels");
    let right_bounds = dark_pixel_x_bounds(&out.framebuffer, 0, 140, 220, 210);
    let (right_min, right_max, right_mean) = right_bounds.expect("right glyph pixels");

    assert!(left_min <= 15, "left min_x={left_min}");
    assert!(left_max < 170, "left max_x={left_max}");

    assert!(center_min >= 25, "center min_x={center_min}");
    assert!(center_max <= 195, "center max_x={center_max}");

    assert!(right_min >= 70, "right min_x={right_min}");
    assert!(right_max >= 200, "right max_x={right_max}");

    assert!(
        center_mean - left_mean > 30.0 && right_mean - center_mean > 30.0,
        "expected distinct centroids: left={left_mean:.1}, center={center_mean:.1}, \
         right={right_mean:.1}"
    );
}

#[test]
fn reftest_04_cascade_specificity() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_04");
    let out = render_verified_deterministic("04_cascade_specificity", HTML_04);
    assert!(out.warnings.is_empty());

    assert_eq!(out.framebuffer.pixel(50, 20), Some([255, 0, 0, 255]));
    assert_eq!(out.framebuffer.pixel(50, 60), Some([0, 255, 0, 255]));
    assert_eq!(out.framebuffer.pixel(50, 100), Some([0, 0, 255, 255]));
    assert_eq!(out.framebuffer.pixel(50, 140), Some([255, 255, 0, 255]));
    assert_eq!(out.framebuffer.pixel(50, 180), Some([255, 0, 255, 255]));
    assert_eq!(out.framebuffer.pixel(50, 220), Some([0, 255, 255, 255]));
}

#[test]
fn reftest_05_inheritance() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_05");
    let out = render_verified_deterministic("05_inheritance", HTML_05);
    assert!(out.warnings.is_empty());

    assert!(!out.display_list.glyphs.is_empty());
    for glyph in &out.display_list.glyphs {
        let fs = glyph.font_size_px;
        assert!(
            (fs - 24.0).abs() < 1e-2,
            "expected inherited 24px font_size, got {fs}"
        );
    }

    let expected_blue = Color::rgba(0, 0, 255, 255);
    let mut has_blue_run = false;
    for item in &out.display_list.items {
        let DisplayItem::DrawGlyphRun { color, .. } = item else {
            continue;
        };
        if *color == expected_blue {
            has_blue_run = true;
        }
    }
    assert!(has_blue_run, "expected inherited blue DrawGlyphRun");
    assert!(out.layout_tree.content_height >= 35.0);

    let mut found_blue_pixel = false;
    for y in 0..45 {
        for x in 0..400 {
            let Some([r, g, b, _]) = out.framebuffer.pixel(x, y) else {
                continue;
            };
            if b > 200 && r < 150 && g < 150 {
                found_blue_pixel = true;
            }
            assert!(
                !(r < 50 && g < 50 && b < 50),
                "unexpected black glyph pixel at ({x}, {y})"
            );
        }
    }
    assert!(found_blue_pixel, "expected visible blue glyph pixels");
}

#[test]
fn reftest_06_flexbox_row() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_06");
    let out = render_verified_deterministic("06_flexbox_row", HTML_06);
    assert!(out.warnings.is_empty());

    // Item A (x=0..60, y=40..80), Item B (x=170..230, y=10..110), Item C (x=340..400, y=30..90).
    assert_eq!(out.framebuffer.pixel(30, 60), Some([255, 0, 0, 255]));
    assert_eq!(out.framebuffer.pixel(30, 20), Some([238, 238, 238, 255]));
    assert_eq!(out.framebuffer.pixel(200, 60), Some([0, 255, 0, 255]));
    assert_eq!(out.framebuffer.pixel(200, 15), Some([0, 255, 0, 255]));
    assert_eq!(out.framebuffer.pixel(200, 5), Some([238, 238, 238, 255]));
    assert_eq!(out.framebuffer.pixel(370, 60), Some([0, 0, 255, 255]));
    assert_eq!(out.framebuffer.pixel(370, 15), Some([238, 238, 238, 255]));
    assert_eq!(out.framebuffer.pixel(115, 60), Some([238, 238, 238, 255]));
    assert_eq!(out.framebuffer.pixel(285, 60), Some([238, 238, 238, 255]));
}

#[test]
fn reftest_07_flexbox_column_grow() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_07");
    let out = render_verified_deterministic("07_flexbox_column_grow", HTML_07);
    assert!(out.warnings.is_empty());

    // Column flex container (y=0..200): 40px red, 120px green (flex-grow: 1), 40px blue.
    assert_eq!(out.framebuffer.pixel(100, 20), Some([255, 0, 0, 255]));
    assert_eq!(out.framebuffer.pixel(100, 50), Some([0, 255, 0, 255]));
    assert_eq!(out.framebuffer.pixel(100, 100), Some([0, 255, 0, 255]));
    assert_eq!(out.framebuffer.pixel(100, 150), Some([0, 255, 0, 255]));
    assert_eq!(out.framebuffer.pixel(100, 180), Some([0, 0, 255, 255]));

    // Row flex-wrap container (y=200..300): w1 & w2 on row 1, w3 wraps to row 2.
    assert_eq!(out.framebuffer.pixel(45, 225), Some([255, 128, 0, 255]));
    assert_eq!(out.framebuffer.pixel(135, 225), Some([128, 0, 255, 255]));
    assert_eq!(out.framebuffer.pixel(45, 275), Some([0, 255, 255, 255]));
    assert_eq!(out.framebuffer.pixel(135, 275), Some([221, 221, 221, 255]));
}

#[test]
fn reftest_08_border_radius() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_08");
    let out = render_verified_deterministic("08_border_radius", HTML_08);
    assert!(out.warnings.is_empty());

    assert_eq!(out.framebuffer.pixel(1, 1), Some([255, 255, 255, 255]));
    assert_eq!(out.framebuffer.pixel(98, 1), Some([255, 255, 255, 255]));
    assert_eq!(out.framebuffer.pixel(1, 98), Some([255, 255, 255, 255]));
    assert_eq!(out.framebuffer.pixel(98, 98), Some([255, 255, 255, 255]));
    assert_eq!(out.framebuffer.pixel(50, 50), Some([0, 0, 255, 255]));
    assert_eq!(out.framebuffer.pixel(50, 5), Some([0, 0, 255, 255]));
}

#[test]
fn reftest_09_opacity_blending() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_09");
    let out = render_verified_deterministic("09_opacity_blending", HTML_09);
    assert!(out.warnings.is_empty());

    let inside = out.framebuffer.pixel(50, 50).expect("inside blended pixel");
    let g = inside[1];
    let b = inside[2];
    assert_eq!(inside[0], 255);
    assert!((127..=128).contains(&g), "unexpected g={g}");
    assert!((127..=128).contains(&b), "unexpected b={b}");
    assert_eq!(inside[3], 255);
    assert_eq!(out.framebuffer.pixel(120, 50), Some([255, 255, 255, 255]));
}

#[test]
fn reftest_10_overflow_hidden_clip() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_10");
    let out = render_verified_deterministic("10_overflow_hidden_clip", HTML_10);
    assert!(out.warnings.is_empty());

    assert_eq!(out.framebuffer.pixel(50, 50), Some([255, 0, 0, 255]));
    assert_eq!(out.framebuffer.pixel(99, 99), Some([255, 0, 0, 255]));
    assert_eq!(out.framebuffer.pixel(100, 50), Some([255, 255, 255, 255]));
    assert_eq!(out.framebuffer.pixel(150, 50), Some([255, 255, 255, 255]));
    assert_eq!(out.framebuffer.pixel(50, 100), Some([255, 255, 255, 255]));
    assert_eq!(out.framebuffer.pixel(150, 150), Some([255, 255, 255, 255]));
}

#[test]
fn reftest_11_malformed_html_recovery() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_11");
    let out = render_verified_deterministic("11_malformed_html_recovery", HTML_11);
    assert!(out.warnings.is_empty());

    assert_eq!(out.framebuffer.pixel(230, 20), Some([255, 204, 204, 255]));
    assert_eq!(out.framebuffer.pixel(230, 60), Some([0, 204, 0, 255]));
    assert!(has_dark_pixel(&out.framebuffer, 0, 0, 180, 40));
    assert!(has_dark_pixel(&out.framebuffer, 0, 40, 180, 80));

    let parsed = parse_html(HTML_11, &RenderOptions::default().limits).expect("parse malformed");
    let mut joined_text = String::new();
    for id in parsed.document.descendants(parsed.document.root()) {
        let Some(node) = parsed.document.node(id) else {
            continue;
        };
        if let NodeKind::Text(ref t) = node.kind {
            joined_text.push_str(t);
        }
    }
    assert!(joined_text.contains("& < > ©"));
}

#[test]
fn reftest_12_limit_stress_10k_nodes_and_deep_nesting() {
    let log_scope = ScopedThreadLogDir::new_temp("reftest_12");
    let options = RenderOptions::default();

    // 1. Static fixture (>10,500 DOM nodes) truncates cleanly at 10,000 nodes.
    let fixture_out = render_verified_deterministic("12_limit_stress_10k_nodes", HTML_12);
    assert_eq!(fixture_out.metrics.dom_nodes, options.limits.max_dom_nodes);
    let fixture_has_warn = fixture_out
        .warnings
        .iter()
        .any(|w| w.code == LimitKind::DomNodes.as_str() && w.tier == ErrorTier::Medium);
    assert!(fixture_has_warn);
    assert_eq!(
        fixture_out.framebuffer.pixel(50, 20),
        Some([0, 0, 255, 255])
    );

    // 2. Programmatic >10,500 nodes document.
    let many_nodes_html = format!(
        "<!DOCTYPE html><html><body style=\"margin:0;\">{}</body></html>",
        "<span></span>".repeat(10_600)
    );
    let nodes_out = render_verified_deterministic("12_programmatic_nodes", &many_nodes_html);
    assert_eq!(nodes_out.metrics.dom_nodes, options.limits.max_dom_nodes);
    let nodes_has_warn = nodes_out
        .warnings
        .iter()
        .any(|w| w.code == LimitKind::DomNodes.as_str());
    assert!(nodes_has_warn);

    // 3. Programmatic >300 depth document.
    let deep_html = format!(
        "<!DOCTYPE html><html><body style=\"margin:0;\">{}{}</body></html>",
        "<div>".repeat(320),
        "</div>".repeat(320)
    );
    let deep_out = render_verified_deterministic("12_programmatic_depth", &deep_html);
    let depth_has_warn = deep_out
        .warnings
        .iter()
        .any(|w| w.code == LimitKind::DomDepth.as_str() && w.tier == ErrorTier::Medium);
    assert!(depth_has_warn);

    let medium_log = fs::read_to_string(log_scope.path().join("medium.jsonl"))
        .expect("medium.jsonl must exist for limit warnings");
    assert!(medium_log.contains("DOM_NODES"));
    assert!(medium_log.contains("DOM_DEPTH"));
}

#[test]
fn reftest_13_image_rendering() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_13");
    let options = RenderOptions {
        width: 240,
        height: 120,
        ..RenderOptions::default()
    };

    // 1. Build a 4x4 RGBA PNG using dynamic Huffman DEFLATE and a 48x48 solid blue JPEG.
    let mut png_rgba = vec![0u8; 4 * 4 * 4];
    for px in png_rgba.chunks_exact_mut(4) {
        px.copy_from_slice(&[220, 40, 20, 255]);
    }
    let png_bytes = encode_test_png_dynamic_huffman(4, 4, &png_rgba);
    let decoded_png = decode_image(&png_bytes, &options.limits).expect("decode dynamic png");

    let mut jpg_rgba = vec![0u8; 48 * 48 * 4];
    for px in jpg_rgba.chunks_exact_mut(4) {
        px.copy_from_slice(&[20, 80, 220, 255]);
    }
    let jpg_bytes = encode_test_jpeg(48, 48, &jpg_rgba);
    let decoded_jpg = decode_image(&jpg_bytes, &options.limits).expect("decode baseline jpeg");

    let mut images = HashMap::new();
    images.insert(
        "badge.png".to_string(),
        LayoutImage {
            width: decoded_png.width,
            height: decoded_png.height,
            rgba_pixels: decoded_png.rgba_pixels,
        },
    );
    images.insert(
        "photo.jpg".to_string(),
        LayoutImage {
            width: decoded_jpg.width,
            height: decoded_jpg.height,
            rgba_pixels: decoded_jpg.rgba_pixels,
        },
    );

    let out_a = render_html_with_assets(HTML_13, &images, ViewportScroll::default(), &options)
        .expect("render images");
    let out_b = render_html_with_assets(HTML_13, &images, ViewportScroll::default(), &options)
        .expect("render images repeat");
    assert_eq!(out_a.png_data, out_b.png_data);
    assert_eq!(fnv1a_64(&out_a.png_data), fnv1a_64(&out_b.png_data));

    // badge.png scaled to 40x40 starts at (20, 20) -> center (40, 40) is red.
    assert_eq!(out_a.framebuffer.pixel(40, 40), Some([220, 40, 20, 255]));
    // photo.jpg (48x48) starts at (80, 20) due to gap: 20px -> center (104, 44) is bluish.
    let [r, g, b, a] = out_a.framebuffer.pixel(104, 44).expect("jpeg pixel");
    assert_eq!(a, 255);
    assert!(
        b > 180 && r < 60 && g < 120,
        "unexpected jpeg rgb=({r},{g},{b})"
    );

    // 2. Also verify loading the HTML and image files from an isolated temp directory on disk.
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos());
    let temp_dir =
        env::temp_dir().join(format!("lumen_reftest_13_{}_{}", std::process::id(), stamp));
    fs::create_dir_all(&temp_dir).expect("create temp dir");
    let html_path = temp_dir.join("index.html");
    fs::write(&html_path, HTML_13).expect("write html");
    fs::write(temp_dir.join("badge.png"), &png_bytes).expect("write badge.png");
    fs::write(temp_dir.join("photo.jpg"), &jpg_bytes).expect("write photo.jpg");

    let mut session = NavigatorSession::new(options);
    let file_out = session
        .load_file(&html_path)
        .expect("load local file with images");
    assert_eq!(file_out.framebuffer, out_a.framebuffer);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn reftest_14_scroll_links_and_hundred_navigations() {
    let _log_scope = ScopedThreadLogDir::new_temp("reftest_14");
    let options = RenderOptions {
        width: 400,
        height: 300,
        ..RenderOptions::default()
    };

    let page_next = concat!(
        "<!DOCTYPE html><html><head><style>",
        "html, body { margin: 0; padding: 0; background-color: #ffffff; }",
        ".banner { display: block; width: 220px; height: 50px; background-color: #1144aa; }",
        "</style></head><body>",
        "<a href=\"14_scroll_and_links.html\"><span class=\"banner\">Back Home</span></a>",
        "</body></html>"
    );
    let page_bottom = concat!(
        "<!DOCTYPE html><html><head><style>",
        "html, body { margin: 0; padding: 0; background-color: #331155; }",
        "</style></head><body><p>Bottom Reached</p></body></html>"
    );

    let mut session = NavigatorSession::new(options);
    session.register_virtual_page("next.html", page_next);
    session.register_virtual_page("bottom.html", page_bottom);
    session.register_virtual_page("14_scroll_and_links.html", HTML_14);

    let initial = session
        .load_html_with_images(HTML_14, HashMap::new())
        .expect("load scroll & links")
        .clone();

    // Verify default UA link text color (#0066cc) exists in top link text area.
    let mut found_ua_link_blue = false;
    for y in 16..48 {
        for x in 16..140 {
            if let Some([r, g, b, _]) = initial.framebuffer.pixel(x, y) {
                if b > 160 && r < 80 && g > 60 && g < 160 {
                    found_ua_link_blue = true;
                    break;
                }
            }
        }
        if found_ua_link_blue {
            break;
        }
    }
    assert!(found_ua_link_blue, "expected #0066cc UA color on <a> link");

    // Hovering over top link sets Pointer cursor; moving to spacer resets to Default.
    let hit_top = session
        .handle_pointer_move(120.0, 28.0)
        .expect("hit top link");
    assert_eq!(hit_top.link_href.as_deref(), Some("next.html"));
    assert_eq!(session.cursor(), CursorIcon::Pointer);

    let _ = session.handle_pointer_move(20.0, 120.0);
    assert_eq!(session.cursor(), CursorIcon::Default);

    // Scroll down to max_scroll_y (756 - 300 = 456); bottom target (page y=700..740)
    // lands at viewport y=244..284.
    let scrolled = session
        .scroll_by(0.0, 500.0)
        .expect("scroll to bottom link");
    assert_eq!(scrolled.framebuffer.pixel(40, 260), Some([0, 170, 68, 255]));

    // Hit-test after scroll resolves bottom.html cleanly.
    let hit_bottom = session
        .handle_pointer_move(40.0, 260.0)
        .expect("hit bottom link after scroll");
    assert_eq!(hit_bottom.link_href.as_deref(), Some("bottom.html"));

    // Drive HeadlessWindow with 60 scroll steps + 100 consecutive navigations (click/back/forward).
    session.scroll_by(0.0, -500.0).expect("reset scroll");
    let mut window = HeadlessWindow::new(WindowConfig {
        title: "Scroll & Nav Stress".to_string(),
        width: 400,
        height: 300,
        limits: options.limits,
    })
    .expect("headless window");
    window
        .present(&initial.framebuffer)
        .expect("initial present");

    for _ in 0..30 {
        window.push_event(WindowEvent::Scroll {
            delta_x: 0.0,
            delta_y: 15.0,
        });
        session.drive_window(&mut window).expect("scroll down step");
    }
    for _ in 0..30 {
        window.push_event(WindowEvent::Scroll {
            delta_x: 0.0,
            delta_y: -15.0,
        });
        session.drive_window(&mut window).expect("scroll up step");
    }
    assert_eq!(session.scroll(), ViewportScroll::default());

    for step in 0..100usize {
        if step % 3 == 0 {
            window.push_events([
                WindowEvent::MouseMove { x: 120.0, y: 28.0 },
                WindowEvent::MouseDown {
                    x: 120.0,
                    y: 28.0,
                    button: MouseButton::Left,
                },
            ]);
            session
                .drive_window(&mut window)
                .expect("navigate forward link");
            assert_eq!(
                window.last_framebuffer().and_then(|fb| fb.pixel(180, 25)),
                Some([0x11, 0x44, 0xaa, 255])
            );
        } else if step % 3 == 1 {
            window.push_event(WindowEvent::NavigateBack);
            session.drive_window(&mut window).expect("navigate back");
            assert_eq!(
                window.last_framebuffer().and_then(|fb| fb.pixel(10, 120)),
                Some([0xdd, 0xdd, 0xdd, 255])
            );
        } else {
            window.push_event(WindowEvent::NavigateForward);
            session.drive_window(&mut window).expect("navigate forward");
            assert_eq!(
                window.last_framebuffer().and_then(|fb| fb.pixel(180, 25)),
                Some([0x11, 0x44, 0xaa, 255])
            );
            // Return to index so next iteration's link click at (120, 28) still hits next.html
            window.push_event(WindowEvent::NavigateBack);
            session.drive_window(&mut window).expect("return to index");
        }
        assert!(session.back_len() <= options.limits.max_history_entries);
        assert!(session.forward_len() <= options.limits.max_history_entries);
    }
}
