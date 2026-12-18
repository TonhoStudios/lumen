#![forbid(unsafe_code)]

//! Visual and structural regression tests (reftests) for Lumen's end-to-end pipeline.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lumen_display::{Color, DisplayItem, Framebuffer};
use lumen_dom::NodeKind;
use lumen_engine::{
    fnv1a_64, maybe_run_sandbox_worker_from_env, render_html_to_png, render_html_with_assets,
    render_url_to_png, run_wpt_suite, AccessibilityRole, NavigatorSession, RenderOptions,
    RenderOutput, SandboxSupervisor,
};
use lumen_error::{ErrorTier, ScopedThreadLogDir, Subsystem};
use lumen_html::parse_html;
use lumen_image::{
    compress_raw_deflate_fixed, decode_image, encode_test_jpeg, encode_test_png_dynamic_huffman,
    encode_test_png_fixed_huffman,
};
use lumen_ipc::ContentToHost;
use lumen_layout::{LayoutImage, ViewportScroll};
use lumen_limits::{LimitKind, ResourceLimits};
use lumen_raster_cpu::decode_png_basic;
use lumen_window::{
    CursorIcon, HeadlessWindow, KeyCode, MouseButton, WindowBackend, WindowConfig, WindowEvent,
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
const HTML_15: &str = include_str!("../../../tests/reftests/15_external_subresources.html");
const HTML_16: &str = include_str!("../../../tests/reftests/16_grid_position_and_forms.html");
const HTML_17: &str = include_str!("../../../tests/reftests/17_multisandbox_isolation.html");
const HTML_18: &str = include_str!("../../../tests/reftests/18_scripting_dom_and_events.html");
const HTML_19: &str =
    include_str!("../../../tests/reftests/19_compositor_media_vars_and_timers.html");
const HTML_20: &str =
    include_str!("../../../tests/reftests/20_canvas_gradients_math_and_fetch.html");
const HTML_21: &str =
    include_str!("../../../tests/reftests/21_svg_transforms_transitions_and_storage.html");
const HTML_22: &str = include_str!(
    "../../../tests/reftests/22_keyframes_shadows_url_history_and_mutation_observer.html"
);
const HTML_24: &str =
    include_str!("../../../tests/reftests/24_modern_web_apps_http_cookies_js_and_css.html");

fn render_verified_deterministic(name: &str, html: &str) -> RenderOutput {
    render_verified_deterministic_with(name, html, &RenderOptions::default())
}

fn render_verified_deterministic_with(
    name: &str,
    html: &str,
    options: &RenderOptions,
) -> RenderOutput {
    let options = *options;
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
    // The browsing profile allows far more nodes; these documents are built for 10,000.
    let mut options = RenderOptions::default();
    options.limits.max_dom_nodes = 10_000;

    // 1. Static fixture (>10,500 DOM nodes) truncates cleanly at 10,000 nodes.
    let fixture_out =
        render_verified_deterministic_with("12_limit_stress_10k_nodes", HTML_12, &options);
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
    let nodes_out =
        render_verified_deterministic_with("12_programmatic_nodes", &many_nodes_html, &options);
    assert_eq!(nodes_out.metrics.dom_nodes, options.limits.max_dom_nodes);
    let nodes_has_warn = nodes_out
        .warnings
        .iter()
        .any(|w| w.code == LimitKind::DomNodes.as_str());
    assert!(nodes_has_warn);

    // 3. Programmatic document nested deeper than the depth limit.
    let depth = options.limits.max_dom_depth + 64;
    let deep_html = format!(
        "<!DOCTYPE html><html><body style=\"margin:0;\">{}{}</body></html>",
        "<div>".repeat(depth),
        "</div>".repeat(depth)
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
    for px in png_rgba.as_chunks_mut::<4>().0 {
        px.copy_from_slice(&[220, 40, 20, 255]);
    }
    let png_bytes = encode_test_png_dynamic_huffman(4, 4, &png_rgba);
    let decoded_png = decode_image(&png_bytes, &options.limits).expect("decode dynamic png");

    let mut jpg_rgba = vec![0u8; 48 * 48 * 4];
    for px in jpg_rgba.as_chunks_mut::<4>().0 {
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
    // The link underline scrolls with the text. Sample the green background
    // beyond the label on the same row and immediately below the underline.
    assert_eq!(
        scrolled.framebuffer.pixel(40, 260),
        Some([0, 102, 204, 255])
    );
    assert_eq!(
        scrolled.framebuffer.pixel(200, 260),
        Some([0, 170, 68, 255])
    );
    assert_eq!(scrolled.framebuffer.pixel(40, 264), Some([0, 170, 68, 255]));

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

fn build_gzip_bytes_for_test(raw: &[u8]) -> Vec<u8> {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in raw {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    let crc = !crc;
    let isize_le = (raw.len() as u32).to_le_bytes();

    let mut out = Vec::with_capacity(10 + raw.len() + 24);
    out.extend_from_slice(&[0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 255]);
    out.extend_from_slice(&compress_raw_deflate_fixed(raw));
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&isize_le);
    out
}

fn spawn_reftest_15_http_server(badge_png: Vec<u8>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback server");
    let addr = listener.local_addr().expect("local addr");
    listener
        .set_nonblocking(false)
        .expect("blocking accept loop");

    let base_css = b"html, body { margin: 0; padding: 0; background-color: #f8fafc; }\n\
                     .stage-a { display: block; width: 180px; height: 40px; background-color: #111111; }\n\
                     .stage-b { display: block; width: 180px; height: 40px; background-color: #111111; }\n\
                     img { display: block; }\n"
        .to_vec();
    let override_css = build_gzip_bytes_for_test(b".stage-b { background-color: #2255dd; }\n");
    let page2_html = concat!(
        "<!DOCTYPE html><html><head><style>",
        "html, body { margin: 0; padding: 0; background-color: #441166; }",
        "</style></head><body><p>HTTP Page 2</p></body></html>"
    )
    .as_bytes()
    .to_vec();

    let handle = thread::spawn(move || {
        let mut served = 0usize;
        while served < 32 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(2000)));
            let mut req_buf = [0u8; 2048];
            let Ok(n) = stream.read(&mut req_buf) else {
                continue;
            };
            if n == 0 {
                continue;
            }
            let req_line = String::from_utf8_lossy(&req_buf[..n]);
            let path = req_line
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");

            if path == "/__stop" {
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                break;
            }
            served += 1;

            match path {
                "/index.html" => {
                    let body = HTML_15.as_bytes();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body);
                }
                "/base.css" => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/css\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        base_css.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&base_css);
                }
                "/override.css" => {
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/css\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(head.as_bytes());
                    let split = override_css.len() / 2;
                    for part in [&override_css[..split], &override_css[split..]] {
                        let chunk_hdr = format!("{:x}\r\n", part.len());
                        let _ = stream.write_all(chunk_hdr.as_bytes());
                        let _ = stream.write_all(part);
                        let _ = stream.write_all(b"\r\n");
                    }
                    let _ = stream.write_all(b"0\r\n\r\n");
                }
                "/badge.png" => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        badge_png.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&badge_png);
                }
                "/page2.html" => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        page2_html.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&page2_html);
                }
                _ => {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        }
    });

    (format!("http://{addr}/index.html"), handle)
}

#[test]
fn reftest_15_external_subresources_over_http_and_origin_policy() {
    let log_scope = ScopedThreadLogDir::new_temp("reftest_15");
    let badge_rgba = [240u8, 160, 20, 255].repeat(48 * 48);
    let badge_png = encode_test_png_fixed_huffman(48, 48, &badge_rgba);
    let (index_url, server_handle) = spawn_reftest_15_http_server(badge_png);

    let options = RenderOptions {
        width: 400,
        height: 300,
        ..RenderOptions::default()
    };

    let out_a = render_url_to_png(&index_url, &options).expect("render_url_to_png first");
    let out_b = render_url_to_png(&index_url, &options).expect("render_url_to_png second");
    assert_eq!(out_a.png_data, out_b.png_data);
    assert_eq!(fnv1a_64(&out_a.png_data), fnv1a_64(&out_b.png_data));

    // Inline <style> (#cc3333) overrides base.css (#111111) on .stage-a (y=0..40).
    assert_eq!(
        out_a.framebuffer.pixel(150, 20),
        Some([0xcc, 0x33, 0x33, 255])
    );
    // Subsequent <link rel="stylesheet" href="override.css"> (#2255dd) overrides inline <style> on .stage-b (y=40..80).
    assert_eq!(
        out_a.framebuffer.pixel(100, 60),
        Some([0x22, 0x55, 0xdd, 255])
    );
    // Remote <img src="badge.png"> renders 48x48 amber square at y=80..128.
    assert_eq!(out_a.framebuffer.pixel(24, 104), Some([240, 160, 20, 255]));

    // Origin scheme violation (<link href="file:///etc/passwd"> inside http:// page) must log ErrorTier::High without aborting render.
    assert!(out_a
        .warnings
        .iter()
        .any(|w| w.tier == ErrorTier::High && w.code == "ORIGIN_SCHEME_VIOLATION"));
    let high_log =
        fs::read_to_string(log_scope.path().join("high.jsonl")).expect("read high.jsonl");
    assert!(high_log.contains("ORIGIN_SCHEME_VIOLATION"));

    // Interactive NavigatorSession over HTTP: click link -> page2.html, then back -> index.html.
    let mut session = NavigatorSession::new(options);
    let session_initial = session.load_url(&index_url).expect("session load_url");
    assert_eq!(session_initial.framebuffer, out_a.framebuffer);

    let navigated = session.handle_click(150.0, 20.0).expect("click page2.html");
    assert!(navigated);
    assert_eq!(
        session
            .last_output()
            .and_then(|o| o.framebuffer.pixel(250, 200)),
        Some([0x44, 0x11, 0x66, 255])
    );

    assert!(session.back().expect("navigate back over http"));
    assert_eq!(
        session
            .last_output()
            .and_then(|o| o.framebuffer.pixel(150, 20)),
        Some([0xcc, 0x33, 0x33, 255])
    );

    // Explicitly shut down local server loop cleanly.
    let stop_url = index_url.replace("/index.html", "/__stop");
    let _ = render_url_to_png(&stop_url, &options);
    let _ = server_handle.join();
}

#[test]
fn reftest_16_grid_position_tables_forms_and_wpt_suite() {
    let _log_guard = ScopedThreadLogDir::new_temp("reftest_16");
    let options = RenderOptions {
        width: 400,
        height: 300,
        ..RenderOptions::default()
    };

    let mut session = NavigatorSession::new(options);
    let initial = session
        .load_html_with_images(HTML_16, HashMap::new())
        .expect("render 16_grid_position_and_forms");

    // 1. Fixed header (#0f172a), CSS Grid tracks + sibling (+) selector, and z-index layering.
    assert_eq!(
        initial.framebuffer.pixel(350, 15),
        Some([0x0f, 0x17, 0x2a, 255])
    );
    assert_eq!(
        initial.framebuffer.pixel(60, 55),
        Some([0x0e, 0xa5, 0xe9, 255])
    );
    assert_eq!(
        initial.framebuffer.pixel(300, 55),
        Some([0x22, 0xc5, 0x5e, 255])
    );
    assert_eq!(
        initial.framebuffer.pixel(60, 95),
        Some([0xf5, 0x9e, 0x0b, 255])
    );
    assert_eq!(
        initial.framebuffer.pixel(25, 125),
        Some([0x1d, 0x4e, 0xd8, 255])
    );
    assert_eq!(
        initial.framebuffer.pixel(50, 140),
        Some([0xef, 0x44, 0x44, 255])
    );

    // 2. Scroll by 100px: position: fixed header remains pinned at (350, 15), while flow scrolls.
    let scrolled = session.scroll_by(0.0, 100.0).expect("scroll_by");
    assert_eq!(
        scrolled.framebuffer.pixel(350, 15),
        Some([0x0f, 0x17, 0x2a, 255])
    );
    assert_ne!(
        scrolled.framebuffer.pixel(60, 55),
        Some([0x0e, 0xa5, 0xe9, 255])
    );
    let _ = session.scroll_by(0.0, -100.0).expect("reset scroll");

    // 3. Accessibility tree contains table structure and interactive form controls.
    let a11y_initial = session.accessibility_tree();
    assert!(a11y_initial
        .nodes
        .iter()
        .any(|n| n.role == AccessibilityRole::Table));
    assert!(a11y_initial
        .nodes
        .iter()
        .any(|n| n.role == AccessibilityRole::Row));
    assert!(a11y_initial
        .nodes
        .iter()
        .any(|n| n.role == AccessibilityRole::Cell));
    let input_node = a11y_initial
        .nodes
        .iter()
        .find(|n| n.role == AccessibilityRole::TextInput)
        .expect("text input a11y node")
        .clone();
    let checkbox_node = a11y_initial
        .nodes
        .iter()
        .find(|n| n.role == AccessibilityRole::Checkbox)
        .expect("checkbox a11y node")
        .clone();
    assert!(a11y_initial
        .nodes
        .iter()
        .any(|n| n.role == AccessibilityRole::Button));

    // Unfocused text input uses #ffffff background.
    let sample_x = (input_node.bounds.x + input_node.bounds.width - 10.0) as u32;
    let sample_y = (input_node.bounds.y + 6.0) as u32;
    let unfocused = session.last_output().expect("last output");
    assert_eq!(
        unfocused.framebuffer.pixel(sample_x, sample_y),
        Some([0xff, 0xff, 0xff, 255])
    );

    // 4. Drive HeadlessWindow interaction: Tab -> type "Lumen" + Backspace -> Tab + Space.
    let mut window = HeadlessWindow::new(WindowConfig {
        title: "M4 Forms".to_string(),
        width: 400,
        height: 300,
        limits: options.limits,
    })
    .expect("headless window");
    session
        .drive_window(&mut window)
        .expect("initial idle drive");

    // Step 4a: Tab focuses the text input and applies :focus (#dbeafe).
    window.push_event(WindowEvent::KeyDown {
        key: KeyCode::Tab,
        alt: false,
    });
    let t_tab = Instant::now();
    session.drive_window(&mut window).expect("drive Tab");
    let tab_elapsed = t_tab.elapsed();
    assert!(
        tab_elapsed < Duration::from_millis(16),
        "Tab focus-to-display-list latency exceeded 16ms: {tab_elapsed:?}"
    );
    let focused_output = session.last_output().expect("focused output");
    assert_eq!(
        focused_output.framebuffer.pixel(sample_x, sample_y),
        Some([0xdb, 0xea, 0xfe, 255])
    );

    // Step 4b: Type "Lumen" then Backspace -> "Lume".
    for ch in "Lumen".chars() {
        window.push_event(WindowEvent::TextInput { ch });
    }
    window.push_event(WindowEvent::KeyDown {
        key: KeyCode::Backspace,
        alt: false,
    });
    let t_type = Instant::now();
    session.drive_window(&mut window).expect("drive text input");
    let type_elapsed = t_type.elapsed();
    assert!(
        type_elapsed < Duration::from_millis(16),
        "Typing latency exceeded 16ms: {type_elapsed:?}"
    );
    assert_eq!(
        session.input_value(input_node.node_id).as_deref(),
        Some("Lume")
    );

    // Step 4c: Tab to checkbox and Space to toggle checked state.
    window.push_event(WindowEvent::KeyDown {
        key: KeyCode::Tab,
        alt: false,
    });
    window.push_event(WindowEvent::KeyDown {
        key: KeyCode::Space,
        alt: false,
    });
    let t_check = Instant::now();
    session
        .drive_window(&mut window)
        .expect("drive checkbox toggle");
    let check_elapsed = t_check.elapsed();
    assert!(
        check_elapsed < Duration::from_millis(16),
        "Checkbox toggle latency exceeded 16ms: {check_elapsed:?}"
    );
    assert!(session.is_checkbox_checked(checkbox_node.node_id));

    let a11y_updated = session.accessibility_tree();
    let updated_input = a11y_updated
        .nodes
        .iter()
        .find(|n| n.node_id == input_node.node_id)
        .expect("updated input a11y");
    assert_eq!(updated_input.value.as_deref(), Some("Lume"));
    let updated_checkbox = a11y_updated
        .nodes
        .iter()
        .find(|n| n.node_id == checkbox_node.node_id)
        .expect("updated checkbox a11y");
    assert!(updated_checkbox.focused);
    assert_eq!(updated_checkbox.checked, Some(true));

    // 5. Run the complete offline WPT conformance reftest suite (60/60 pairs across 12 areas).
    let suites_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/wpt/suites");
    let report = run_wpt_suite(&suites_dir).expect("run offline WPT suite");
    assert_eq!(report.areas.len(), 12);
    assert_eq!(report.total_cases, 60);
    assert_eq!(
        report.total_passed,
        60,
        "failing WPT cases: {:?}",
        report
            .cases
            .iter()
            .filter(|c| !c.passed)
            .map(|c| (&c.area, &c.name, c.diff_pixels, &c.error))
            .collect::<Vec<_>>()
    );
}

#[test]
fn reftest_17_os_ipc_sandbox_and_crash_recovery() {
    if maybe_run_sandbox_worker_from_env() {
        return;
    }

    let log_scope = ScopedThreadLogDir::new_temp("reftest_17");
    let options = RenderOptions {
        width: 400,
        height: 300,
        limits: ResourceLimits::strict_for_tests(),
    };

    let mut supervisor =
        SandboxSupervisor::spawn_for_test(options, "reftest_17_os_ipc_sandbox_and_crash_recovery")
            .expect("spawn sandboxed worker");
    let first_pid = supervisor.worker_pid();
    assert_ne!(first_pid, std::process::id());

    match supervisor.ping_sandbox().expect("ping sandboxed worker") {
        ContentToHost::SandboxStatus {
            pid,
            sandboxed,
            fs_blocked,
            net_blocked,
            gpu_blocked,
            estimated_mem_bytes,
        } => {
            assert_eq!(pid, first_pid);
            assert!(sandboxed, "ambient env must be stripped in child worker");
            assert!(fs_blocked, "filesystem access must be blocked in sandbox");
            assert!(net_blocked, "network access must be blocked in sandbox");
            assert!(gpu_blocked, "GPU/window access must be blocked in sandbox");
            assert!(estimated_mem_bytes < options.limits.max_sandbox_memory_bytes as u64);
        }
        other => panic!("unexpected ping response: {other:?}"),
    }

    let direct_out = render_html_to_png(HTML_17, &options).expect("direct render HTML_17");
    let sandbox_out = supervisor
        .render_html(HTML_17)
        .expect("sandboxed worker render HTML_17");
    assert_eq!(
        fnv1a_64(&sandbox_out.png_data),
        fnv1a_64(&direct_out.png_data)
    );
    assert_eq!(
        sandbox_out.framebuffer.pixel(350, 5),
        Some([0x0f, 0x17, 0x2a, 255])
    );
    assert_eq!(
        sandbox_out.framebuffer.pixel(150, 170),
        Some([0x16, 0xa3, 0x4a, 255])
    );
    assert_eq!(
        sandbox_out.framebuffer.pixel(340, 170),
        Some([0x25, 0x63, 0xeb, 255])
    );
    assert_eq!(
        sandbox_out.framebuffer.pixel(340, 270),
        Some([0xd9, 0x77, 0x06, 255])
    );

    // Crash #1: worker terminates abruptly; supervisor logs Critical crash and respawns cleanly.
    let second_pid = supervisor
        .simulate_worker_crash()
        .expect("crash recovery #1");
    assert_ne!(second_pid, first_pid);
    assert_eq!(supervisor.crash_count(), 1);
    assert_eq!(supervisor.restart_count(), 1);

    let critical_log =
        fs::read_to_string(log_scope.path().join("critical.jsonl")).expect("read critical log");
    assert!(critical_log.contains("CONTENT_WORKER_CRASHED"));

    let recovered_out = supervisor
        .render_html(HTML_17)
        .expect("render HTML_17 after recovery");
    assert_eq!(
        fnv1a_64(&recovered_out.png_data),
        fnv1a_64(&direct_out.png_data)
    );

    // Crash #2 hits max_worker_restarts (2); Crash #3 must fail closed with WORKER_RESTARTS.
    let third_pid = supervisor
        .simulate_worker_crash()
        .expect("crash recovery #2");
    assert_ne!(third_pid, second_pid);
    assert_eq!(supervisor.restart_count(), 2);

    let err_exhausted = supervisor
        .simulate_worker_crash()
        .expect_err("third crash must exceed strict max_worker_restarts (2)");
    assert_eq!(err_exhausted.code, "WORKER_RESTARTS");
    assert_eq!(err_exhausted.tier, ErrorTier::High);

    let high_log = fs::read_to_string(log_scope.path().join("high.jsonl")).expect("read high log");
    assert!(high_log.contains("WORKER_RESTARTS"));
}

#[test]
fn reftest_18_sandboxed_scripting_dom_mutation_and_click_events() {
    if maybe_run_sandbox_worker_from_env() {
        return;
    }

    let log_scope = ScopedThreadLogDir::new_temp("reftest_18");
    let options = RenderOptions {
        width: 400,
        height: 300,
        limits: ResourceLimits::strict_for_tests(),
    };

    let direct_out = render_html_to_png(HTML_18, &options).expect("direct render HTML_18");
    let mut supervisor = SandboxSupervisor::spawn_for_test(
        options,
        "reftest_18_sandboxed_scripting_dom_mutation_and_click_events",
    )
    .expect("spawn sandboxed worker for HTML_18");
    let sandbox_out = supervisor
        .render_html(HTML_18)
        .expect("sandboxed worker render HTML_18");
    assert_eq!(
        fnv1a_64(&sandbox_out.png_data),
        fnv1a_64(&direct_out.png_data)
    );

    // Verify initial <script> mutations executed identically in direct and worker pipelines.
    assert_eq!(
        sandbox_out.framebuffer.pixel(200, 30),
        Some([0x25, 0x63, 0xeb, 255])
    );
    assert_eq!(
        sandbox_out.framebuffer.pixel(280, 30),
        Some([0xf5, 0x9e, 0x0b, 255])
    );
    assert_eq!(
        sandbox_out.framebuffer.pixel(200, 90),
        Some([0xef, 0x44, 0x44, 255])
    );
    assert_eq!(
        sandbox_out.framebuffer.pixel(160, 145),
        Some([0x02, 0x84, 0xc7, 255])
    );

    // Interactive click event dispatch inside NavigatorSession mutates the live DOM.
    let mut session = NavigatorSession::new(options);
    let initial = session
        .load_html_with_images(HTML_18, HashMap::new())
        .expect("load HTML_18 into session");
    assert_eq!(
        initial.framebuffer.pixel(200, 90),
        Some([0xef, 0x44, 0x44, 255])
    );

    let clicked = session.handle_click(90.0, 145.0).expect("click action-btn");
    assert!(clicked);
    let after_click = session.last_output().expect("output after click");
    assert_eq!(
        after_click.framebuffer.pixel(200, 90),
        Some([0x22, 0xc5, 0x5e, 255])
    );
    assert!(session.console_logs().iter().any(|msg| msg == "clicked!"));

    // Scroll/resize re-renders preserve mutated live DOM state instead of re-parsing HTML.
    let resized = session.resize(400, 300).expect("resize re-render");
    assert_eq!(
        resized.framebuffer.pixel(200, 90),
        Some([0x22, 0xc5, 0x5e, 255])
    );

    // Ad-hoc script evaluation updates inline style immediately.
    let _ = session
        .eval_script(
            r###"document.getElementById("status-box").style.backgroundColor = "#7c3aed";"###,
        )
        .expect("ad-hoc eval_script");
    assert_eq!(
        session
            .last_output()
            .expect("output after eval_script")
            .framebuffer
            .pixel(200, 90),
        Some([0x7c, 0x3a, 0xed, 255])
    );

    // Adversarial infinite loop fails closed with SCRIPT_STEPS and Medium/Script error log.
    let err = session
        .eval_script("while (true) {}")
        .expect_err("infinite loop must exhaust script fuel");
    assert_eq!(err.code, "SCRIPT_STEPS");
    assert_eq!(err.tier, ErrorTier::Medium);
    assert_eq!(err.subsystem, Subsystem::Script);

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("read medium log");
    assert!(medium_log.contains("SCRIPT_STEPS"));
    assert!(medium_log.contains("\"subsystem\":\"script\""));
}

#[test]
fn reftest_19_tile_compositor_media_queries_css_vars_and_timers() {
    if maybe_run_sandbox_worker_from_env() {
        return;
    }

    let log_scope = ScopedThreadLogDir::new_temp("reftest_19");
    let options = RenderOptions {
        width: 400,
        height: 300,
        limits: ResourceLimits::strict_for_tests(),
    };

    // 1. Worker vs direct render parity on @media (narrow), CSS variables, and initial script.
    let direct_out = render_html_to_png(HTML_19, &options).expect("direct render HTML_19");
    let mut supervisor = SandboxSupervisor::spawn_for_test(
        options,
        "reftest_19_tile_compositor_media_queries_css_vars_and_timers",
    )
    .expect("spawn sandboxed worker for HTML_19");
    let sandbox_out = supervisor
        .render_html(HTML_19)
        .expect("sandboxed worker render HTML_19");
    assert_eq!(
        fnv1a_64(&sandbox_out.png_data),
        fnv1a_64(&direct_out.png_data)
    );
    assert_eq!(
        sandbox_out.framebuffer.pixel(160, 25),
        Some([0xef, 0x44, 0x44, 255])
    );
    assert_eq!(
        sandbox_out.framebuffer.pixel(120, 75),
        Some([0x16, 0xa3, 0x4a, 255])
    );
    assert_eq!(
        sandbox_out.framebuffer.pixel(140, 125),
        Some([0xef, 0x44, 0x44, 255])
    );

    // 2. Drive NavigatorSession: initial frame uses TileCompositor, then timers mutate tiles locally.
    let mut session = NavigatorSession::new(options);
    let _ = session
        .load_html_with_images(HTML_19, HashMap::new())
        .expect("load HTML_19");
    assert_eq!(session.pending_timer_count(), 2);
    let initial_stats = session.compositor_stats();
    assert_eq!(initial_stats.dirty_tiles, initial_stats.total_tiles);

    // Advance 20ms: fires requestAnimationFrame (16ms), leaving setTimeout(40ms) pending.
    assert_eq!(session.tick_timers(20).expect("tick 20ms"), 1);
    assert_eq!(session.pending_timer_count(), 1);
    assert_eq!(
        session
            .last_output()
            .expect("after raf")
            .framebuffer
            .pixel(120, 75),
        Some([0x02, 0x84, 0xc7, 255])
    );
    let stats_after_raf = session.compositor_stats();
    assert!(stats_after_raf.cached_tiles > 0);
    assert!(stats_after_raf.dirty_tiles < stats_after_raf.total_tiles);

    // Advance +30ms (total 50ms): fires setTimeout(40ms), turning #timer-box #22c55e while caching clean tiles.
    assert_eq!(session.tick_timers(30).expect("tick 50ms"), 1);
    assert_eq!(session.pending_timer_count(), 0);
    let after_timer = session.last_output().expect("after timeout");
    assert_eq!(
        after_timer.framebuffer.pixel(140, 125),
        Some([0x22, 0xc5, 0x5e, 255])
    );
    assert_eq!(
        after_timer.framebuffer.pixel(320, 75),
        Some([0x0f, 0x17, 0x2a, 255])
    );
    let stats_after_timer = session.compositor_stats();
    assert!(stats_after_timer.cached_tiles > 0);
    assert!(stats_after_timer.dirty_tiles < stats_after_timer.total_tiles);

    // 3. Resize to 520x300 activates `@media (min-width: 480px)` on `#media-bar`.
    let wide = session.resize(520, 300).expect("resize 520x300");
    assert_eq!(
        wide.framebuffer.pixel(220, 25),
        Some([0x25, 0x63, 0xeb, 255])
    );
    assert_eq!(
        wide.framebuffer.pixel(120, 75),
        Some([0x02, 0x84, 0xc7, 255])
    );
    assert_eq!(
        wide.framebuffer.pixel(140, 125),
        Some([0x22, 0xc5, 0x5e, 255])
    );

    // 4. Fail-closed PENDING_TIMERS and CSS_VAR_DEPTH budget enforcement logged cleanly.
    let err = session
        .eval_script("for (let i = 0; i < 40; i++) { setTimeout(() => {}, 10); }")
        .expect_err("excess pending timers must fail closed");
    assert_eq!(err.code, LimitKind::PendingTimers.as_str());
    assert_eq!(err.tier, ErrorTier::Medium);

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("read medium log");
    assert!(medium_log.contains("PENDING_TIMERS"));
}

#[test]
fn reftest_20_canvas_2d_css_math_linear_gradients_json_and_fetch() {
    if maybe_run_sandbox_worker_from_env() {
        return;
    }

    let log_scope = ScopedThreadLogDir::new_temp("reftest_20");
    let out = render_verified_deterministic("20_canvas_gradients_math_and_fetch", HTML_20);

    // 1. Verify horizontal linear-gradient varies from blue (#1d4ed8) on left to cyan (#06b6d4) on right.
    let grad_left = out
        .framebuffer
        .pixel(24, 48)
        .expect("left banner pixel in viewport");
    let grad_right = out
        .framebuffer
        .pixel(256, 48)
        .expect("right banner pixel in viewport");
    assert_ne!(
        grad_left, grad_right,
        "linear-gradient banner should transition horizontally"
    );

    // 2. Verify <canvas> 2D fillRect (#0f172a), strokeRect (#f59e0b), arc/fill (#ef4444) reached final framebuffer.
    let fb = &out.framebuffer;
    let mut has_canvas_bg = false;
    let mut has_stroke_gold = false;
    let mut has_arc_red = false;
    for y in 0..fb.height {
        for x in 0..fb.width {
            match fb.pixel(x, y) {
                Some([0x0f, 0x17, 0x2a, 255]) => has_canvas_bg = true,
                Some([0xf5, 0x9e, 0x0b, 255]) => has_stroke_gold = true,
                Some([0xef, 0x44, 0x44, 255]) => has_arc_red = true,
                _ => {}
            }
        }
    }
    assert!(has_canvas_bg, "canvas fillRect (#0f172a) must render");
    assert!(has_stroke_gold, "canvas strokeRect (#f59e0b) must render");
    assert!(has_arc_red, "canvas arc/fill (#ef4444) must render");

    // 3. Verify NavigatorSession offline fetch() + JSON + Math + canvas re-render.
    let mut session = NavigatorSession::new(RenderOptions::default());
    session
        .load_html_with_images(HTML_20, HashMap::new())
        .expect("load initial M8 document");
    session
        .register_fetch_response("/live/stats.json", 200, "{\"w\":44,\"h\":24}")
        .expect("register fetch response");
    session
        .eval_script(
            r##"
            fetch("/live/stats.json").then(async (res) => {
                const stats = await res.json();
                const ctx = document.getElementById("scene").getContext("2d");
                ctx.fillStyle = "#22c55e";
                ctx.fillRect(220, 90, stats.w, stats.h);
            });
            "##,
        )
        .expect("fetch and canvas redraw");

    let live_fb = &session
        .last_output()
        .expect("updated session output")
        .framebuffer;
    let mut has_green_bar = false;
    for y in 0..live_fb.height {
        for x in 0..live_fb.width {
            if live_fb.pixel(x, y) == Some([0x22, 0xc5, 0x5e, 255]) {
                has_green_bar = true;
                break;
            }
        }
        if has_green_bar {
            break;
        }
    }
    assert!(
        has_green_bar,
        "fetch-driven canvas redraw (#22c55e) must appear in session framebuffer"
    );

    // 4. Verify CSS_MATH_DEPTH and CANVAS_OPS_PER_FRAME limits enforce cleanly.
    let mut math_limits = ResourceLimits::strict_for_tests();
    math_limits.max_css_math_depth = 3;
    let deep_math_html = "<!doctype html><html><head><style>#a{width:calc(calc(calc(calc(10px))));height:10px;background:#000;}</style></head><body><div id=\"a\"></div></body></html>";
    let _ = render_html_to_png(
        deep_math_html,
        &RenderOptions {
            limits: math_limits,
            ..RenderOptions::default()
        },
    )
    .expect("excess math depth degrades cleanly");

    let mut canvas_limits = ResourceLimits::strict_for_tests();
    canvas_limits.max_canvas_ops_per_frame = 4;
    let mut capped = NavigatorSession::new(RenderOptions {
        limits: canvas_limits,
        ..RenderOptions::default()
    });
    capped
        .load_html_with_images(
            "<canvas id=\"c\" width=\"40\" height=\"20\"></canvas>",
            HashMap::new(),
        )
        .expect("load canvas limit doc");
    let ops_err = capped
        .eval_script("const g = document.getElementById('c').getContext('2d'); for (let i = 0; i < 10; i++) { g.fillRect(0, 0, 5, 5); }")
        .expect_err("excess canvas ops must fail closed");
    assert_eq!(ops_err.code, LimitKind::CanvasOpsPerFrame.as_str());

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("read medium log");
    assert!(medium_log.contains("CSS_MATH_DEPTH"));
    assert!(medium_log.contains("CANVAS_OPS_PER_FRAME"));
}

fn spawn_storage_origin_http_server(
    pages: Vec<(&'static str, &'static str)>,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind storage test listener");
    let addr = listener.local_addr().expect("listener addr");
    listener.set_nonblocking(false).expect("blocking listener");

    let handle = thread::spawn(move || {
        for _ in 0..16 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(2000)));
            let mut buf = [0u8; 2048];
            let Ok(n) = stream.read(&mut buf) else {
                continue;
            };
            if n == 0 {
                continue;
            }
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            if path == "/__stop" {
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                break;
            }
            if let Some((_, body)) = pages.iter().find(|(p, _)| *p == path) {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body.as_bytes());
            } else {
                let _ = stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        }
    });
    (format!("http://{addr}"), handle)
}

#[test]
fn reftest_21_svg_transforms_transitions_web_storage_and_dom_geometry() {
    if maybe_run_sandbox_worker_from_env() {
        return;
    }

    let log_scope = ScopedThreadLogDir::new_temp("reftest_21");

    // 1. Deterministic PNG + FNV-1a and sandboxed worker parity.
    let out = render_verified_deterministic("21_svg_transforms_transitions_and_storage", HTML_21);

    let strict_opts = RenderOptions {
        width: 360,
        height: 300,
        limits: ResourceLimits::strict_for_tests(),
    };
    let direct_strict = render_html_to_png(HTML_21, &strict_opts).expect("direct strict render");
    let mut supervisor = SandboxSupervisor::spawn_for_test(
        strict_opts,
        "reftest_21_svg_transforms_transitions_web_storage_and_dom_geometry",
    )
    .expect("spawn sandboxed worker for HTML_21");
    let worker_out = supervisor
        .render_html(HTML_21)
        .expect("worker render HTML_21");
    assert_eq!(
        fnv1a_64(&worker_out.png_data),
        fnv1a_64(&direct_strict.png_data)
    );

    // 2. Verify inline <svg> shapes (rect, circle, polygon, path, line) and viewBox scaling.
    assert_eq!(out.framebuffer.pixel(5, 5), Some([0x0f, 0x17, 0x2a, 255]));
    assert_eq!(out.framebuffer.pixel(30, 30), Some([0x25, 0x63, 0xeb, 255]));
    assert_eq!(out.framebuffer.pixel(90, 30), Some([0xef, 0x44, 0x44, 255]));
    assert_eq!(
        out.framebuffer.pixel(160, 30),
        Some([0x16, 0xa3, 0x4a, 255])
    );
    assert_eq!(out.framebuffer.pixel(50, 90), Some([0xf5, 0x9e, 0x0b, 255]));
    assert_eq!(
        out.framebuffer.pixel(150, 90),
        Some([0x06, 0xb6, 0xd4, 255])
    );

    // 3. Verify 2D CSS transform (translate + scale) shifts & scales box off original (0, 120).
    assert_eq!(
        out.framebuffer.pixel(20, 130),
        Some([0xf8, 0xfa, 0xfc, 255])
    );
    assert_eq!(
        out.framebuffer.pixel(100, 160),
        Some([0x7c, 0x3a, 0xed, 255])
    );

    // 4. Verify initial getBoundingClientRect() + dataset + children positioned #geo-out (#10b981).
    assert_eq!(
        out.framebuffer.pixel(115, 270),
        Some([0x10, 0xb9, 0x81, 255])
    );

    // 5. Verify multi-step CSS transition interpolation at 0ms, 50ms midpoint, and 100ms completion.
    let mut session = NavigatorSession::new(RenderOptions {
        width: 360,
        height: 300,
        limits: ResourceLimits::default(),
    });
    session
        .load_html_with_images(HTML_21, HashMap::new())
        .expect("load HTML_21 into session");

    let dom_summary = session
        .eval_script(
            r#"
            const panel = document.getElementById("dom-panel");
            const xf = document.getElementById("xf-box").getBoundingClientRect();
            const cb = document.getElementById("child-b").getBoundingClientRect();
            [
                panel.dataset.role,
                panel.dataset.childCount,
                panel.children.length,
                localStorage.getItem("m9Role"),
                sessionStorage.getItem("m9Kids"),
                xf.x,
                xf.y,
                xf.width,
                xf.height,
                cb.x,
                cb.y,
                cb.width,
                cb.height
            ];
            "#,
        )
        .expect("read dataset, children, storage, and laid-out rects");
    assert_eq!(
        dom_summary,
        lumen_engine::ScriptValue::Array(lumen_engine::JsArray::from(vec![
            lumen_engine::ScriptValue::String("summary".to_string()),
            lumen_engine::ScriptValue::String("2".to_string()),
            lumen_engine::ScriptValue::Number(2.0),
            lumen_engine::ScriptValue::String("summary".to_string()),
            lumen_engine::ScriptValue::String("2".to_string()),
            lumen_engine::ScriptValue::Number(40.0),
            lumen_engine::ScriptValue::Number(140.0),
            lumen_engine::ScriptValue::Number(80.0),
            lumen_engine::ScriptValue::Number(40.0),
            lumen_engine::ScriptValue::Number(10.0),
            lumen_engine::ScriptValue::Number(260.0),
            lumen_engine::ScriptValue::Number(80.0),
            lumen_engine::ScriptValue::Number(20.0),
        ]))
    );

    session
        .eval_script(
            r#"
            const box = document.getElementById("trans-box");
            box.style.width = "200px";
            box.style.backgroundColor = "rgb(0, 200, 0)";
            box.style.opacity = "0.5";
            "#,
        )
        .expect("trigger CSS transitions");
    assert_eq!(session.active_transition_count(), 3);

    // 0ms: start values still active (width=100, rgb(200,0,0), opacity=1.0).
    let fb_0 = &session.last_output().expect("0ms frame").framebuffer;
    assert_eq!(fb_0.pixel(50, 210), Some([200, 0, 0, 255]));
    assert_eq!(fb_0.pixel(130, 210), Some([248, 250, 252, 255]));

    // 50ms midpoint: width=150, bg=rgb(100,100,0), opacity=0.75.
    assert_eq!(session.tick_timers(50).expect("tick 50ms"), 0);
    assert_eq!(session.active_transition_count(), 3);
    let fb_50 = &session.last_output().expect("50ms frame").framebuffer;
    let mid_px = fb_50.pixel(130, 210).expect("midpoint pixel");
    assert!(
        (125..=150).contains(&mid_px[0])
            && (125..=150).contains(&mid_px[1])
            && (50..=75).contains(&mid_px[2]),
        "unexpected 50ms interpolated pixel: {mid_px:?}"
    );
    let mid_w = session
        .eval_script("document.getElementById('trans-box').getBoundingClientRect().width")
        .expect("50ms width rect");
    assert_eq!(mid_w, lumen_engine::ScriptValue::Number(150.0));

    // 100ms completion: width=200, bg=rgb(0,200,0), opacity=0.5, active transitions pruned.
    assert_eq!(session.tick_timers(50).expect("tick 100ms"), 0);
    assert_eq!(session.active_transition_count(), 0);
    let fb_100 = &session.last_output().expect("100ms frame").framebuffer;
    let end_px = fb_100.pixel(180, 210).expect("settled end pixel");
    assert!(
        (118..=132).contains(&end_px[0])
            && (218..=232).contains(&end_px[1])
            && (118..=132).contains(&end_px[2]),
        "unexpected 100ms settled pixel: {end_px:?}"
    );
    let end_w = session
        .eval_script("document.getElementById('trans-box').getBoundingClientRect().width")
        .expect("100ms width rect");
    assert_eq!(end_w, lumen_engine::ScriptValue::Number(200.0));

    // Verify drive_window 16ms ticks advance and finish a 32ms transition.
    session
        .eval_script(
            r#"
            const box = document.getElementById("trans-box");
            box.style.transition = "width 32ms";
            box.style.width = "100px";
            "#,
        )
        .expect("start 32ms transition");
    assert_eq!(session.active_transition_count(), 1);
    let mut win = HeadlessWindow::new(WindowConfig {
        title: "Transitions".to_string(),
        width: 360,
        height: 300,
        limits: ResourceLimits::default(),
    })
    .expect("headless window");
    session.drive_window(&mut win).expect("drive 16ms");
    assert_eq!(session.active_transition_count(), 1);
    session.drive_window(&mut win).expect("drive 32ms");
    assert_eq!(session.active_transition_count(), 0);

    // 6. Verify origin-isolated localStorage persistence & sessionStorage isolation across HTTP origins.
    let (origin_a, srv_a) = spawn_storage_origin_http_server(vec![
        (
            "/page1.html",
            r#"<!doctype html><html><body><div id="out"></div><script>
            localStorage.setItem("token", "alpha-1");
            sessionStorage.setItem("tab", "p1");
            </script></body></html>"#,
        ),
        (
            "/page2.html",
            r#"<!doctype html><html><body><div id="out"></div><script>
            const sameLocal = localStorage.getItem("token");
            const sameSess = sessionStorage.getItem("tab");
            document.getElementById("out").textContent = `${sameLocal}|${sameSess}`;
            </script></body></html>"#,
        ),
    ]);
    let (origin_b, srv_b) = spawn_storage_origin_http_server(vec![(
        "/other.html",
        r#"<!doctype html><html><body><div id="out"></div><script>
        const otherLocal = localStorage.getItem("token");
        localStorage.setItem("token", "beta-2");
        document.getElementById("out").textContent = String(otherLocal);
        </script></body></html>"#,
    )]);

    let mut net_session = NavigatorSession::new(RenderOptions {
        width: 200,
        height: 120,
        limits: ResourceLimits::default(),
    });
    net_session
        .load_url(&format!("{origin_a}/page1.html"))
        .expect("load origin A page1");
    net_session
        .load_url(&format!("{origin_a}/page2.html"))
        .expect("load origin A page2");
    assert_eq!(
        net_session
            .eval_script("document.getElementById('out').textContent")
            .expect("read same-origin storage"),
        lumen_engine::ScriptValue::String("alpha-1|null".to_string())
    );
    net_session
        .load_url(&format!("{origin_b}/other.html"))
        .expect("load origin B other");
    assert_eq!(
        net_session
            .eval_script("document.getElementById('out').textContent")
            .expect("read cross-origin isolation"),
        lumen_engine::ScriptValue::String("null".to_string())
    );
    net_session
        .load_url(&format!("{origin_a}/page1.html"))
        .expect("return to origin A");
    assert_eq!(
        net_session
            .eval_script("localStorage.getItem('token')")
            .expect("origin A value intact"),
        lumen_engine::ScriptValue::String("alpha-1".to_string())
    );
    let _ = render_url_to_png(&format!("{origin_a}/__stop"), &strict_opts);
    let _ = render_url_to_png(&format!("{origin_b}/__stop"), &strict_opts);
    let _ = srv_a.join();
    let _ = srv_b.join();

    // 7. Verify limit enforcement (SVG_ELEMENTS, SVG_PATH_SEGMENTS, ACTIVE_TRANSITIONS, STORAGE_ENTRIES).
    let svg_limits = ResourceLimits {
        max_svg_elements: 1,
        max_svg_path_segments: 2,
        ..ResourceLimits::strict_for_tests()
    };
    let svg_limit_html = r##"<!doctype html><html><body style="margin:0">
        <svg width="40" height="40"><path d="M 0 0 L 20 0 L 20 20 L 0 20 Z" fill="#ff0000" /></svg>
        <svg width="40" height="40"><rect x="0" y="0" width="20" height="20" fill="#00ff00" /></svg>
    </body></html>"##;
    let _ = render_html_to_png(
        svg_limit_html,
        &RenderOptions {
            width: 120,
            height: 80,
            limits: svg_limits,
        },
    )
    .expect("SVG limits degrade cleanly");

    let trans_limits = ResourceLimits {
        max_active_transitions: 2,
        ..ResourceLimits::strict_for_tests()
    };
    let mut trans_sess = NavigatorSession::new(RenderOptions {
        width: 200,
        height: 120,
        limits: trans_limits,
    });
    trans_sess
        .load_html_with_images(
            r#"<!doctype html><html><body style="margin:0">
                <div class="t" style="width:20px;height:10px;transition:width 100ms"></div>
                <div class="t" style="width:20px;height:10px;transition:width 100ms"></div>
                <div class="t" style="width:20px;height:10px;transition:width 100ms"></div>
                <div class="t" style="width:20px;height:10px;transition:width 100ms"></div>
            </body></html>"#,
            HashMap::new(),
        )
        .expect("load transition limit doc");
    trans_sess
        .eval_script("for (let el of document.querySelectorAll('.t')) { el.style.width = '60px'; }")
        .expect("exceeding max_active_transitions degrades cleanly");
    assert_eq!(trans_sess.active_transition_count(), 2);

    let storage_limits = ResourceLimits {
        max_storage_entries: 2,
        ..ResourceLimits::strict_for_tests()
    };
    let mut storage_sess = NavigatorSession::new(RenderOptions {
        width: 120,
        height: 80,
        limits: storage_limits,
    });
    storage_sess
        .load_html_with_images("<html><body></body></html>", HashMap::new())
        .expect("load storage limit doc");
    let storage_err = storage_sess
        .eval_script("localStorage.setItem('k1','v1'); localStorage.setItem('k2','v2'); localStorage.setItem('k3','v3');")
        .expect_err("exceeding max_storage_entries must fail closed");
    assert_eq!(storage_err.code, LimitKind::StorageEntries.as_str());

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("read medium log");
    assert!(medium_log.contains("SVG_ELEMENTS"));
    assert!(medium_log.contains("SVG_PATH_SEGMENTS"));
    assert!(medium_log.contains("ACTIVE_TRANSITIONS"));
    assert!(medium_log.contains("STORAGE_ENTRIES"));
}

#[test]
fn reftest_22_keyframes_shadows_url_history_and_mutation_observer() {
    if maybe_run_sandbox_worker_from_env() {
        return;
    }

    let log_scope = ScopedThreadLogDir::new_temp("reftest_22");
    let strict_opts = RenderOptions {
        width: 360,
        height: 300,
        limits: ResourceLimits::strict_for_tests(),
    };

    // 1. Deterministic PNG + FNV-1a and sandboxed worker parity at 360x300.
    let out_a = render_html_to_png(HTML_22, &strict_opts).expect("first render HTML_22");
    let out_b = render_html_to_png(HTML_22, &strict_opts).expect("second render HTML_22");
    assert_eq!(out_a.png_data, out_b.png_data);
    assert_eq!(fnv1a_64(&out_a.png_data), fnv1a_64(&out_b.png_data));
    let decoded = decode_png_basic(&out_a.png_data, &strict_opts.limits).expect("decode PNG");
    assert_eq!(decoded, out_a.framebuffer);

    let mut supervisor = SandboxSupervisor::spawn_for_test(
        strict_opts,
        "reftest_22_keyframes_shadows_url_history_and_mutation_observer",
    )
    .expect("spawn sandboxed worker for HTML_22");
    let worker_out = supervisor
        .render_html(HTML_22)
        .expect("worker render HTML_22");
    assert_eq!(fnv1a_64(&worker_out.png_data), fnv1a_64(&out_a.png_data));

    // 2. Verify initial @keyframes (0ms), sharp & blurred box-shadow / text-shadow, and DOM microtask box.
    assert_eq!(out_a.framebuffer.pixel(40, 22), Some([200, 0, 0, 255]));
    assert_eq!(
        out_a.framebuffer.pixel(100, 22),
        Some([0xf8, 0xfa, 0xfc, 255])
    );
    // Sharp box-shadow (offset 10,8 spread 4 around 20,84 60x32 => shadow x=26..94, y=88..124).
    assert_eq!(
        out_a.framebuffer.pixel(88, 120),
        Some([0x1d, 0x4e, 0xd8, 255])
    );
    assert_eq!(
        out_a.framebuffer.pixel(50, 100),
        Some([0xf5, 0x9e, 0x0b, 255])
    );
    // Blurred box-shadow below #blur-box (x=130..190, y=84..116, blur=8, offsetY=8).
    let mut found_blur_box_px = false;
    for y in 118..134 {
        for x in 140..180 {
            if let Some(px) = out_a.framebuffer.pixel(x, y) {
                if px != [0xf8, 0xfa, 0xfc, 255] && px != [0x0f, 0x17, 0x2a, 255] {
                    found_blur_box_px = true;
                    break;
                }
            }
        }
        if found_blur_box_px {
            break;
        }
    }
    assert!(found_blur_box_px, "expected blurred box-shadow pixels");

    // Sharp red text-shadow around #txt-sharp and blurred blue text-shadow around #txt-blur.
    let mut found_red_text_shadow = false;
    for y in 142..176 {
        for x in 20..80 {
            if let Some([r, g, b, _]) = out_a.framebuffer.pixel(x, y) {
                if r > 180 && g < 80 && b < 80 {
                    found_red_text_shadow = true;
                    break;
                }
            }
        }
        if found_red_text_shadow {
            break;
        }
    }
    assert!(
        found_red_text_shadow,
        "expected sharp red text-shadow pixels"
    );

    let mut found_blue_text_shadow = false;
    for y in 140..178 {
        for x in 130..200 {
            if let Some([r, g, b, _]) = out_a.framebuffer.pixel(x, y) {
                if u16::from(b) > u16::from(r) + 25 && u16::from(b) > u16::from(g) + 15 {
                    found_blue_text_shadow = true;
                    break;
                }
            }
        }
        if found_blue_text_shadow {
            break;
        }
    }
    assert!(
        found_blue_text_shadow,
        "expected blurred blue text-shadow pixels"
    );

    // Initial MutationObserver + URL + innerWidth/innerHeight check turned #dom-ok green (#16a34a).
    assert_eq!(
        out_a.framebuffer.pixel(50, 206),
        Some([0x16, 0xa3, 0x4a, 255])
    );

    // 3. NavigatorSession virtual-clock @keyframes progression: 0ms, 50ms midpoint, 100ms completion,
    //    infinite/alternate cycling, and HeadlessWindow + drive_window progression.
    let mut session = NavigatorSession::new(RenderOptions {
        width: 360,
        height: 300,
        limits: ResourceLimits::default(),
    });
    session
        .load_html_with_images(HTML_22, HashMap::new())
        .expect("load HTML_22 into session");
    // #kf-finite, #kf-alt, #kf-text = 3 active animations initially.
    assert_eq!(session.active_animation_count(), 3);

    // Advance 50ms: #kf-finite midpoint width = 110, interpolated color ~(100, 100, 0).
    assert_eq!(session.tick_timers(50).expect("tick 50ms"), 0);
    assert_eq!(session.active_animation_count(), 3);
    let mid_w = session
        .eval_script("document.getElementById('kf-finite').getBoundingClientRect().width")
        .expect("50ms finite width");
    assert_eq!(mid_w, lumen_engine::ScriptValue::Number(110.0));
    let mid_px = session
        .last_output()
        .expect("50ms output")
        .framebuffer
        .pixel(80, 22)
        .expect("50ms midpoint px");
    assert!(
        (95..=105).contains(&mid_px[0]) && (95..=105).contains(&mid_px[1]) && mid_px[2] < 10,
        "unexpected 50ms keyframe pixel: {mid_px:?}"
    );

    // Advance +50ms (100ms total): #kf-finite & #kf-text finish, #kf-alt remains active (infinite).
    assert_eq!(session.tick_timers(50).expect("tick 100ms"), 0);
    assert_eq!(session.active_animation_count(), 1);
    let end_w = session
        .eval_script("document.getElementById('kf-finite').getBoundingClientRect().width")
        .expect("100ms finite width");
    assert_eq!(end_w, lumen_engine::ScriptValue::Number(160.0));
    assert_eq!(
        session
            .last_output()
            .expect("100ms output")
            .framebuffer
            .pixel(150, 22),
        Some([0, 200, 0, 255])
    );
    // Animated text color settled at green rgb(0, 160, 0) on #kf-text.
    let mut found_green_kf_text = false;
    let fb_100 = &session.last_output().expect("100ms output").framebuffer;
    for y in 12..40 {
        for x in 190..260 {
            if let Some([r, g, b, _]) = fb_100.pixel(x, y) {
                if g > 130 && r < 40 && b < 40 {
                    found_green_kf_text = true;
                    break;
                }
            }
        }
        if found_green_kf_text {
            break;
        }
    }
    assert!(
        found_green_kf_text,
        "expected animated green text color at 100ms"
    );

    // Verify HeadlessWindow + drive_window (16ms ticks) drives a 32ms finite animation and infinite alternate cycling.
    session
        .eval_script(
            r#"
            const box = document.getElementById("kf-finite");
            box.style.animation = "kfFinite 32ms";
            "#,
        )
        .expect("attach 32ms finite keyframe");
    assert_eq!(session.active_animation_count(), 2);
    let mut win = HeadlessWindow::new(WindowConfig {
        title: "Keyframes".to_string(),
        width: 360,
        height: 300,
        limits: ResourceLimits::default(),
    })
    .expect("headless window");
    session.drive_window(&mut win).expect("drive 16ms");
    assert_eq!(session.active_animation_count(), 2);
    let mid_drive_w = session
        .eval_script("document.getElementById('kf-finite').getBoundingClientRect().width")
        .expect("16ms width");
    assert_eq!(mid_drive_w, lumen_engine::ScriptValue::Number(110.0));

    session.drive_window(&mut win).expect("drive 32ms");
    assert_eq!(session.active_animation_count(), 1);
    assert_eq!(
        win.last_framebuffer().and_then(|fb| fb.pixel(150, 22)),
        Some([0, 200, 0, 255])
    );

    // Drive #kf-alt (64ms infinite alternate) and verify width oscillates deterministically.
    let w_before_alt = session
        .eval_script("document.getElementById('kf-alt').getBoundingClientRect().width")
        .expect("alt width before");
    session.drive_window(&mut win).expect("drive alt +16ms");
    let w_after_alt = session
        .eval_script("document.getElementById('kf-alt').getBoundingClientRect().width")
        .expect("alt width after");
    assert_ne!(w_before_alt, w_after_alt);
    assert_eq!(session.active_animation_count(), 1);

    // 4. Verify MutationObserver microtask delivery, disconnect(), resize viewport, and HTTP location/history persistence.
    let mut mo_session = NavigatorSession::new(RenderOptions {
        width: 360,
        height: 300,
        limits: ResourceLimits::default(),
    });
    mo_session
        .load_html_with_images(HTML_22, HashMap::new())
        .expect("load mo session");
    let mo_res = mo_session
        .eval_script(
            r#"
            let seen = 0;
            const el = document.getElementById("mo-target");
            const o2 = new MutationObserver((recs) => { seen += recs.length; });
            o2.observe(el, { attributes: true, childList: true });
            el.setAttribute("data-a", "1");
            el.appendChild(document.createElement("i"));
            // Wait for microtask? eval_script flushes microtasks after script, so let's verify via second eval / disconnect.
            seen;
            "#,
        )
        .expect("setup mo2");
    assert_eq!(mo_res, lumen_engine::ScriptValue::Number(0.0));
    let mo_after = mo_session
        .eval_script(
            r#"
            o2.disconnect();
            el.setAttribute("data-b", "2");
            seen;
            "#,
        )
        .expect("disconnect mo2");
    assert_eq!(mo_after, lumen_engine::ScriptValue::Number(2.0));
    let mo_final = mo_session
        .eval_script("seen")
        .expect("disconnected observer must not receive data-b");
    assert_eq!(mo_final, lumen_engine::ScriptValue::Number(2.0));

    // Verify viewport resize updates window.innerWidth / window.innerHeight.
    let _ = mo_session.resize(320, 240).expect("resize session");
    let vp_after = mo_session
        .eval_script("[window.innerWidth, window.innerHeight]")
        .expect("read resized viewport");
    assert_eq!(
        vp_after,
        lumen_engine::ScriptValue::Array(lumen_engine::JsArray::from(vec![
            lumen_engine::ScriptValue::Number(320.0),
            lumen_engine::ScriptValue::Number(240.0),
        ]))
    );

    // HTTP session: resolved location.href, history pushState/replaceState/back/forward persist across eval_script/tick_timers/drive_window.
    let (base_http, srv_handle) = spawn_storage_origin_http_server(vec![(
        "/app/home.html",
        r#"<!doctype html><html><body style="margin:0"><div id="loc"></div><script>
        document.getElementById("loc").textContent = window.location.href;
        </script></body></html>"#,
    )]);
    let start_url = format!("{base_http}/app/home.html");
    let mut http_session = NavigatorSession::new(RenderOptions {
        width: 360,
        height: 300,
        limits: ResourceLimits::default(),
    });
    http_session.load_url(&start_url).expect("load HTTP page");
    assert_eq!(
        http_session
            .eval_script("document.getElementById('loc').textContent")
            .expect("initial HTTP location.href"),
        lumen_engine::ScriptValue::String(start_url.clone())
    );
    let hist_vals = http_session
        .eval_script(
            r#"
            history.pushState({ n: 1 }, "", "/app/step1?x=1#h1");
            history.pushState({ n: 2 }, "", "/app/step2#h2");
            history.replaceState({ n: 20 }, "", "/app/step2b#h2b");
            [window.location.pathname, window.location.hash, history.state.n]
            "#,
        )
        .expect("pushState and replaceState");
    assert_eq!(
        hist_vals,
        lumen_engine::ScriptValue::Array(lumen_engine::JsArray::from(vec![
            lumen_engine::ScriptValue::String("/app/step2b".to_string()),
            lumen_engine::ScriptValue::String("#h2b".to_string()),
            lumen_engine::ScriptValue::Number(20.0),
        ]))
    );
    // Subsequent tick_timers / drive_window / eval_script must NOT overwrite mutated location_href.
    let _ = http_session.tick_timers(16).expect("tick timers");
    let mut http_win = HeadlessWindow::new(WindowConfig {
        title: "History".to_string(),
        width: 360,
        height: 300,
        limits: ResourceLimits::default(),
    })
    .expect("http window");
    let _ = http_session
        .drive_window(&mut http_win)
        .expect("drive window");
    assert_eq!(
        http_session
            .eval_script("window.location.pathname + window.location.hash")
            .expect("location persisted across tick & drive_window"),
        lumen_engine::ScriptValue::String("/app/step2b#h2b".to_string())
    );

    let back_fwd = http_session
        .eval_script(
            r#"
            history.back();
            const at1 = window.location.pathname + window.location.search + window.location.hash + ":" + history.state.n;
            history.forward();
            const at2 = window.location.pathname + window.location.hash + ":" + history.state.n;
            [at1, at2]
            "#,
        )
        .expect("history back and forward");
    assert_eq!(
        back_fwd,
        lumen_engine::ScriptValue::Array(lumen_engine::JsArray::from(vec![
            lumen_engine::ScriptValue::String("/app/step1?x=1#h1:1".to_string()),
            lumen_engine::ScriptValue::String("/app/step2b#h2b:20".to_string()),
        ]))
    );

    let _ = render_url_to_png(&format!("{base_http}/__stop"), &strict_opts);
    let _ = srv_handle.join();

    // 5. Strict limit enforcement + ScopedThreadLogDir verification for all 8 limit/error codes.
    let kf_limits = ResourceLimits {
        max_keyframes_rules: 1,
        max_keyframes_stops: 2,
        max_shadow_blur_px: 8,
        ..ResourceLimits::strict_for_tests()
    };
    let kf_rules_html = r#"<!doctype html><html><head>
        <style>#a { width: 20px; height: 20px; box-shadow: 2px 2px 50px #000; animation: k1 100ms; }</style>
        <style>
            @keyframes k1 { from { opacity: 1; } to { opacity: 0; } }
            @keyframes k2 { from { opacity: 0; } to { opacity: 1; } }
        </style>
    </head><body><div id="a"></div></body></html>"#;
    let _ = render_html_to_png(
        kf_rules_html,
        &RenderOptions {
            width: 120,
            height: 80,
            limits: kf_limits,
        },
    )
    .expect("keyframes rules and shadow blur limits degrade cleanly");

    let kf_stops_html = r#"<!doctype html><html><head><style>
        @keyframes k3 { 0% { opacity: 1; } 50% { opacity: 0.5; } 100% { opacity: 0; } }
        #a { width: 20px; height: 20px; animation: k3 100ms; }
    </style></head><body><div id="a"></div></body></html>"#;
    let _ = render_html_to_png(
        kf_stops_html,
        &RenderOptions {
            width: 120,
            height: 80,
            limits: kf_limits,
        },
    )
    .expect("keyframes stops limit degrades cleanly");

    let anim_limits = ResourceLimits {
        max_active_animations: 1,
        ..ResourceLimits::strict_for_tests()
    };
    let anim_limit_html = r#"<!doctype html><html><head><style>
        @keyframes a { from { opacity: 0.2; } to { opacity: 1; } }
        .x { width: 10px; height: 10px; animation: a 100ms; }
    </style></head><body><div class="x"></div><div class="x"></div></body></html>"#;
    let anim_out = render_html_to_png(
        anim_limit_html,
        &RenderOptions {
            width: 120,
            height: 80,
            limits: anim_limits,
        },
    )
    .expect("max_active_animations degrades cleanly");
    assert!(anim_out
        .warnings
        .iter()
        .any(|w| w.code == LimitKind::ActiveAnimations.as_str()));

    let dom_limits = ResourceLimits {
        max_mutation_observers: 1,
        max_mutation_records: 2,
        max_history_entries: 2,
        ..ResourceLimits::strict_for_tests()
    };
    let mut dom_sess = NavigatorSession::new(RenderOptions {
        width: 120,
        height: 80,
        limits: dom_limits,
    });
    dom_sess
        .load_html_with_images(
            "<html><body><div id='t'></div></body></html>",
            HashMap::new(),
        )
        .expect("load dom limit doc");

    let obs_err = dom_sess
        .eval_script(
            "new MutationObserver(() => {}).observe(document.getElementById('t'), { attributes: true }); \
             new MutationObserver(() => {}).observe(document.getElementById('t'), { attributes: true });",
        )
        .expect_err("exceeding max_mutation_observers must fail closed");
    assert_eq!(obs_err.code, LimitKind::MutationObservers.as_str());

    let rec_err = dom_sess
        .eval_script(
            "const t = document.getElementById('t'); \
             for (let i = 0; i < 6; i++) { t.setAttribute('data-i', String(i)); }",
        )
        .expect_err("exceeding max_mutation_records must fail closed");
    assert_eq!(rec_err.code, LimitKind::MutationRecords.as_str());

    let origin_err = dom_sess
        .eval_script("history.pushState(null, '', 'https://evil.example/steal');")
        .expect_err("cross-origin pushState must fail closed");
    assert_eq!(origin_err.code, "HISTORY_ORIGIN_DENIED");

    let hist_err = dom_sess
        .eval_script(
            "history.pushState(null, '', '/a'); \
             history.pushState(null, '', '/b'); \
             history.pushState(null, '', '/c');",
        )
        .expect_err("exceeding max_history_entries must fail closed");
    assert_eq!(hist_err.code, LimitKind::HistoryEntries.as_str());

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("read medium log");
    assert!(medium_log.contains("KEYFRAMES_RULES"));
    assert!(medium_log.contains("KEYFRAMES_STOPS"));
    assert!(medium_log.contains("ACTIVE_ANIMATIONS"));
    assert!(medium_log.contains("SHADOW_BLUR_PX"));
    assert!(medium_log.contains("MUTATION_OBSERVERS"));
    assert!(medium_log.contains("MUTATION_RECORDS"));
    assert!(medium_log.contains("HISTORY_ENTRIES"));
    let high_log = fs::read_to_string(log_scope.path().join("high.jsonl")).unwrap_or_default();
    assert!(
        medium_log.contains("HISTORY_ORIGIN_DENIED") || high_log.contains("HISTORY_ORIGIN_DENIED"),
        "expected HISTORY_ORIGIN_DENIED in error logs"
    );
}

#[test]
fn reftest_23_live_web_interactivity() {
    if maybe_run_sandbox_worker_from_env() {
        return;
    }

    let log_scope = ScopedThreadLogDir::new_temp("reftest_23");
    let strict_opts = RenderOptions {
        width: 360,
        height: 260,
        limits: ResourceLimits::strict_for_tests(),
    };

    const SQUARE_TTF_B64: &str = "AAEAAAAHAAAAAAAAY21hcAAAAAAAAAB8AAAALGdseWYAAAAAAAAAqAAAACJoZWFkAAAAAAAAAMwAAAA2aGhlYQAAAAAAAAEEAAAAJGhtdHgAAAAAAAABKAAAAAhsb2NhAAAAAAAAATAAAAAGbWF4cAAAAAAAAAE4AAAAIAAAAAEAAwABAAAADAAEACAAAAAEAAIAAQAAAEH//wAAAEH////AAAEAAAAAAAEAAAAAA+gDIAADAAABAQEBAAAAAAPoAAAAAAMgAAD84AAAAAEAAAABAAAAAAAAXw889QAAA+gAAAAAAAAAAAAAAAAAAAAAAAAAAAPoAyAAAAAIAAIAAAAAAAAAAQAAAyD/OADIA+gAAAAAAAAAAAABAAAAAAAAAAAAAAAAAAIB9AAAA+gAAAAAAAAAEQAAAAEAAAACAAQAAQAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    // 1. Offline parity & Sandboxed worker parity (data: @font-face, ::before/::after, async/await, try/catch).
    let worker_html = format!(
        r##"<!doctype html><html><head><style>
        @font-face {{
          font-family: "SquareBlock";
          src: url("data:font/ttf;base64,{SQUARE_TTF_B64}");
        }}
        html, body {{ margin: 0; padding: 0; background-color: #ffffff; }}
        #glyphs {{ font-family: "SquareBlock"; font-size: 20px; line-height: 20px; color: #1d4ed8; margin: 0; }}
        #pseudo {{ display: block; color: #0f172a; margin-top: 4px; font-size: 16px; line-height: 20px; }}
        #pseudo::before {{ content: "HEAD"; display: block; width: 90px; height: 22px; background-color: #16a34a; color: #ffffff; }}
        #pseudo::after {{ content: "!"; color: #dc2626; }}
        #async-box {{ width: 40px; height: 24px; background-color: #ef4444; }}
        </style></head><body>
        <p id="glyphs">AA</p>
        <div id="pseudo">Mid</div>
        <div id="async-box"></div>
        <script>
          async function finish() {{
            try {{
              const val = await Promise.resolve("ok");
              if (val === "ok") {{
                const b = document.getElementById("async-box");
                b.style.width = "140px";
                b.style.backgroundColor = "#2563eb";
              }}
            }} catch (e) {{}}
          }}
          finish();
        </script>
        </body></html>"##
    );

    let out_a = render_html_to_png(&worker_html, &strict_opts).expect("host render worker_html");
    let out_b = render_html_to_png(&worker_html, &strict_opts).expect("deterministic repeat");
    assert_eq!(out_a.png_data, out_b.png_data);
    assert_eq!(fnv1a_64(&out_a.png_data), fnv1a_64(&out_b.png_data));

    let mut supervisor =
        SandboxSupervisor::spawn_for_test(strict_opts, "reftest_23_live_web_interactivity")
            .expect("spawn sandboxed worker");
    let worker_out = supervisor
        .render_html(&worker_html)
        .expect("worker render HTML");
    assert_eq!(fnv1a_64(&worker_out.png_data), fnv1a_64(&out_a.png_data));
    // SquareBlock "AA" renders 40x16 #1d4ed8 at (0, 0).
    assert_eq!(
        out_a.framebuffer.pixel(15, 8),
        Some([0x1d, 0x4e, 0xd8, 255])
    );
    // ::before block bar (width 90, height 22) rendered green below "AA".
    assert_eq!(
        out_a.framebuffer.pixel(40, 32),
        Some([0x16, 0xa3, 0x4a, 255])
    );
    // Async script box updated to 140px blue.
    assert_eq!(
        out_a.framebuffer.pixel(110, 76),
        Some([0x25, 0x63, 0xeb, 255])
    );

    // 2. Local HTTP servers for <script src>, @font-face over HTTP, same-origin & CORS fetch(),
    // and fail-closed cross-origin CORS_ORIGIN_DENIED over OsIpcChannel -> lumen-net.
    fn decode_b64_bytes(b64: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let mut q = [0u8; 4];
        let mut n = 0usize;
        let mut pad = 0usize;
        for b in b64.bytes() {
            let v = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' => {
                    pad += 1;
                    0
                }
                _ => continue,
            };
            q[n] = v;
            n += 1;
            if n == 4 {
                out.push((q[0] << 2) | (q[1] >> 4));
                if pad < 2 {
                    out.push((q[1] << 4) | (q[2] >> 2));
                }
                if pad == 0 {
                    out.push((q[2] << 6) | q[3]);
                }
                n = 0;
            }
        }
        out
    }
    let ttf_bytes = decode_b64_bytes(SQUARE_TTF_B64);

    let main_listener = TcpListener::bind("127.0.0.1:0").expect("bind main HTTP server");
    let main_port = main_listener.local_addr().unwrap().port();
    let cors_listener = TcpListener::bind("127.0.0.1:0").expect("bind CORS HTTP server");
    let cors_port = cors_listener.local_addr().unwrap().port();
    let denied_listener = TcpListener::bind("127.0.0.1:0").expect("bind denied HTTP server");
    let denied_port = denied_listener.local_addr().unwrap().port();

    let page_html = r#"<!doctype html><html><head><style>
        @font-face { font-family: "RemoteSquare"; src: url("/font.ttf"); }
        html, body { margin: 0; padding: 0; background-color: #ffffff; }
        #gly { font-family: "RemoteSquare"; font-size: 20px; line-height: 20px; color: #0f766e; margin: 0; }
        #same-box { width: 20px; height: 20px; background-color: #dc2626; }
        #cors-box { width: 20px; height: 20px; background-color: #dc2626; }
        #denied-box { width: 20px; height: 20px; background-color: #dc2626; }
        #active-btn { width: 120px; height: 30px; background-color: #64748b; color: #ffffff; }
        #active-btn:hover { background-color: #2563eb; }
        #active-btn:active { background-color: #16a34a; }
        </style></head><body>
        <p id="gly">A</p>
        <div id="same-box"></div>
        <div id="cors-box"></div>
        <div id="denied-box"></div>
        <div id="active-btn">Press</div>
        <script>window.__order = "1";</script>
        <script src="/ext.js"></script>
        </body></html>"#.to_string();
    let ext_js = format!(
        r##"
        window.__order = window.__order + "2";
        async function loadAll() {{
          const r1 = await fetch("/api/same");
          const h1 = r1.headers.get("X-Lumen-Test");
          const b1 = await r1.text();
          if (r1.status === 200 && h1 === "live" && b1 === "same-ok" && window.__order === "12") {{
            const s = document.getElementById("same-box");
            s.style.width = "100px";
            s.style.backgroundColor = "#16a34a";
          }}
          const r2 = await fetch("http://127.0.0.1:{cors_port}/cors-ok");
          if (r2.ok && (await r2.text()) === "cors-allowed") {{
            const c = document.getElementById("cors-box");
            c.style.width = "100px";
            c.style.backgroundColor = "#2563eb";
          }}
          try {{
            await fetch("http://127.0.0.1:{denied_port}/secret");
          }} catch (err) {{
            const d = document.getElementById("denied-box");
            d.style.width = "100px";
            d.style.backgroundColor = "#f59e0b";
          }}
        }}
        loadAll();
        "##
    );

    let main_ttf = ttf_bytes.clone();
    let main_handle = thread::spawn(move || {
        // Expect 4 requests: /index.html, /ext.js, /font.ttf, /api/same
        for _ in 0..4 {
            let (mut stream, _) = main_listener.accept().expect("accept main request");
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            let (ct, extra_hdr, body): (&str, &str, Vec<u8>) = match path {
                "/index.html" => ("text/html", "", page_html.as_bytes().to_vec()),
                "/ext.js" => ("application/javascript", "", ext_js.as_bytes().to_vec()),
                "/font.ttf" => ("font/ttf", "", main_ttf.clone()),
                "/api/same" => ("text/plain", "X-Lumen-Test: live\r\n", b"same-ok".to_vec()),
                _ => ("text/plain", "", b"not found".to_vec()),
            };
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\n{extra_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(hdr.as_bytes());
            let _ = stream.write_all(&body);
        }
    });

    let cors_handle = thread::spawn(move || {
        let (mut stream, _) = cors_listener.accept().expect("accept cors request");
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let body = b"cors-allowed";
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(hdr.as_bytes());
        let _ = stream.write_all(body);
    });

    let denied_handle = thread::spawn(move || {
        let (mut stream, _) = denied_listener.accept().expect("accept denied request");
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let body = b"top-secret";
        let hdr = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(hdr.as_bytes());
        let _ = stream.write_all(body);
    });

    let mut session = NavigatorSession::new(strict_opts);
    let url = format!("http://127.0.0.1:{main_port}/index.html");
    let loaded = session.load_url(&url).expect("load M11 HTTP page");
    // Remote font "A" rendered teal #0f766e at (10, 8).
    assert_eq!(
        loaded.framebuffer.pixel(10, 8),
        Some([0x0f, 0x76, 0x6e, 255])
    );
    // same-origin fetch updated #same-box to #16a34a.
    assert_eq!(
        loaded.framebuffer.pixel(60, 28),
        Some([0x16, 0xa3, 0x4a, 255])
    );
    // CORS ACAO: * fetch updated #cors-box to #2563eb.
    assert_eq!(
        loaded.framebuffer.pixel(60, 48),
        Some([0x25, 0x63, 0xeb, 255])
    );
    // Cross-origin blocked by validate_cors_access -> catch branch turned #denied-box amber #f59e0b.
    assert_eq!(
        loaded.framebuffer.pixel(60, 68),
        Some([0xf5, 0x9e, 0x0b, 255])
    );
    // Default button background at (60, 92) is #64748b.
    assert_eq!(
        loaded.framebuffer.pixel(60, 92),
        Some([0x64, 0x74, 0x8b, 255])
    );

    // Drive :hover -> MouseDown (:active) -> MouseUp in NavigatorSession via HeadlessWindow.
    let mut win = HeadlessWindow::new(WindowConfig {
        title: "m11-active".to_owned(),
        width: strict_opts.width,
        height: strict_opts.height,
        limits: strict_opts.limits,
    })
    .expect("headless window");
    win.push_event(WindowEvent::MouseMove { x: 60.0, y: 92.0 });
    session.drive_window(&mut win).expect("drive hover");
    assert_eq!(
        session.last_output().unwrap().framebuffer.pixel(60, 92),
        Some([0x25, 0x63, 0xeb, 255])
    );
    win.push_event(WindowEvent::MouseDown {
        x: 60.0,
        y: 92.0,
        button: MouseButton::Left,
    });
    session.drive_window(&mut win).expect("drive active down");
    assert_eq!(
        session.last_output().unwrap().framebuffer.pixel(60, 92),
        Some([0x16, 0xa3, 0x4a, 255])
    );
    win.push_event(WindowEvent::MouseUp {
        x: 60.0,
        y: 92.0,
        button: MouseButton::Left,
    });
    session.drive_window(&mut win).expect("drive active up");
    assert_eq!(
        session.last_output().unwrap().framebuffer.pixel(60, 92),
        Some([0x25, 0x63, 0xeb, 255])
    );

    main_handle.join().expect("main server thread finished");
    cors_handle.join().expect("cors server thread finished");
    denied_handle.join().expect("denied server thread finished");

    // 3. Verify M11 resource limit enforcement (max_web_fonts, max_external_scripts, max_microtasks).
    let tight_limits = ResourceLimits {
        max_web_fonts: 1,
        max_external_scripts: 1,
        max_microtasks: 2,
        ..ResourceLimits::strict_for_tests()
    };
    let limit_html = format!(
        r#"<!doctype html><html><head><style>
        @font-face {{ font-family: "F1"; src: url("data:font/ttf;base64,{SQUARE_TTF_B64}"); }}
        @font-face {{ font-family: "F2"; src: url("data:font/ttf;base64,{SQUARE_TTF_B64}"); }}
        </style></head><body>
        <script src="/a.js"></script><script src="/b.js"></script>
        <script>
          Promise.resolve(1).then(() => 2).then(() => 3).then(() => 4);
        </script>
        </body></html>"#
    );
    let limit_out = render_html_to_png(
        &limit_html,
        &RenderOptions {
            width: 120,
            height: 80,
            limits: tight_limits,
        },
    )
    .expect("M11 limits degrade cleanly");
    assert!(limit_out
        .warnings
        .iter()
        .any(|w| w.code == LimitKind::WebFonts.as_str()));
    assert!(limit_out
        .warnings
        .iter()
        .any(|w| w.code == LimitKind::ExternalScripts.as_str()));
    assert!(limit_out
        .warnings
        .iter()
        .any(|w| w.code == LimitKind::Microtasks.as_str()));

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("read medium log");
    assert!(medium_log.contains("CORS_ORIGIN_DENIED"));
    assert!(medium_log.contains("WEB_FONTS"));
    assert!(medium_log.contains("EXTERNAL_SCRIPTS"));
    assert!(medium_log.contains("MICROTASKS"));
}

#[test]
fn reftest_24_modern_web_apps_http_cookies_js_and_css() {
    if maybe_run_sandbox_worker_from_env() {
        return;
    }

    let log_scope = ScopedThreadLogDir::new_temp("reftest_24");
    let strict_opts = RenderOptions {
        width: 360,
        height: 300,
        limits: ResourceLimits::strict_for_tests(),
    };

    // 1. Deterministic PNG + FNV-1a and sandboxed worker parity for HTML_24 at 360x300.
    let out_a = render_html_to_png(HTML_24, &strict_opts).expect("first render HTML_24");
    let out_b = render_html_to_png(HTML_24, &strict_opts).expect("second render HTML_24");
    assert_eq!(out_a.png_data, out_b.png_data);
    assert_eq!(fnv1a_64(&out_a.png_data), fnv1a_64(&out_b.png_data));
    let decoded =
        decode_png_basic(&out_a.png_data, &strict_opts.limits).expect("decode HTML_24 PNG");
    assert_eq!(decoded, out_a.framebuffer);

    let mut supervisor = SandboxSupervisor::spawn_for_test(
        strict_opts,
        "reftest_24_modern_web_apps_http_cookies_js_and_css",
    )
    .expect("spawn sandboxed worker for HTML_24");
    let worker_out = supervisor
        .render_html(HTML_24)
        .expect("worker render HTML_24");
    assert_eq!(fnv1a_64(&worker_out.png_data), fnv1a_64(&out_a.png_data));

    // Verify :nth-child(2n+1), :nth-child(even), :not(), :is() Level 4 specificity.
    assert_eq!(
        out_a.framebuffer.pixel(20, 10),
        Some([0x16, 0xa3, 0x4a, 255])
    );
    assert_eq!(
        out_a.framebuffer.pixel(60, 10),
        Some([0x25, 0x63, 0xeb, 255])
    );
    assert_eq!(
        out_a.framebuffer.pixel(100, 10),
        Some([0xf5, 0x9e, 0x0b, 255])
    );
    assert_eq!(
        out_a.framebuffer.pixel(140, 10),
        Some([0x0f, 0x76, 0x6e, 255])
    );

    // Verify radial-gradient() center (red-ish) vs edge (blue-ish).
    let grad_center = out_a.framebuffer.pixel(40, 48).expect("grad center");
    let grad_edge = out_a.framebuffer.pixel(5, 30).expect("grad edge");
    assert!(
        grad_center[0] > grad_center[2],
        "grad center expected reddish: {grad_center:?}"
    );
    assert!(
        grad_edge[2] > grad_edge[0],
        "grad edge expected bluish: {grad_edge:?}"
    );

    // Verify object-fit: contain letterbox background (#e2e8f0) at top/bottom, red left, blue right.
    assert_eq!(
        out_a.framebuffer.pixel(20, 80),
        Some([0xe2, 0xe8, 0xf0, 255])
    );
    assert_eq!(
        out_a.framebuffer.pixel(20, 104),
        Some([0xef, 0x44, 0x44, 255])
    );
    assert_eq!(
        out_a.framebuffer.pixel(60, 104),
        Some([0x25, 0x63, 0xeb, 255])
    );

    // 2. Interactive <input type="radio"> exclusivity & <select> cycling + a11y + history.
    let mut session = NavigatorSession::new(strict_opts);
    session
        .load_html_with_images(HTML_24, HashMap::new())
        .expect("load HTML_24 into session");

    let a11y = session.accessibility_tree();
    let radios: Vec<_> = a11y
        .nodes
        .iter()
        .filter(|n| n.role == AccessibilityRole::Radio)
        .cloned()
        .collect();
    assert_eq!(radios.len(), 3);
    assert_eq!(radios[0].checked, Some(true));
    assert_eq!(radios[1].checked, Some(false));
    assert_eq!(radios[2].checked, Some(true));
    let combo = a11y
        .nodes
        .iter()
        .find(|n| n.role == AccessibilityRole::ComboBox)
        .cloned()
        .expect("ComboBox a11y node");
    assert_eq!(session.selected_value(combo.node_id).as_deref(), Some("b"));

    // Click radio #r2: checks r2, unchecks r1 (same name="grp"), keeps r3 (name="other") checked!
    let r2_x = radios[1].bounds.x + radios[1].bounds.width * 0.5;
    let r2_y = radios[1].bounds.y + radios[1].bounds.height * 0.5;
    assert!(session.handle_click(r2_x, r2_y).expect("click r2"));
    assert!(!session.is_radio_checked(radios[0].node_id));
    assert!(session.is_radio_checked(radios[1].node_id));
    assert!(session.is_radio_checked(radios[2].node_id));

    // Click <select>: cycles "b" -> "c", then ArrowDown -> "a", ArrowUp -> "c", Space -> "a".
    let sel_x = combo.bounds.x + combo.bounds.width * 0.5;
    let sel_y = combo.bounds.y + combo.bounds.height * 0.5;
    assert!(session.handle_click(sel_x, sel_y).expect("click select"));
    assert_eq!(session.selected_value(combo.node_id).as_deref(), Some("c"));

    let mut win = HeadlessWindow::new(WindowConfig {
        title: "M12 Forms".to_string(),
        width: strict_opts.width,
        height: strict_opts.height,
        limits: strict_opts.limits,
    })
    .expect("headless window");
    win.push_event(WindowEvent::KeyDown {
        key: KeyCode::Down,
        alt: false,
    });
    session.drive_window(&mut win).expect("select ArrowDown");
    assert_eq!(session.selected_value(combo.node_id).as_deref(), Some("a"));

    win.push_event(WindowEvent::KeyDown {
        key: KeyCode::Up,
        alt: false,
    });
    session.drive_window(&mut win).expect("select ArrowUp");
    assert_eq!(session.selected_value(combo.node_id).as_deref(), Some("c"));

    win.push_event(WindowEvent::KeyDown {
        key: KeyCode::Space,
        alt: false,
    });
    session.drive_window(&mut win).expect("select Space");
    assert_eq!(session.selected_value(combo.node_id).as_deref(), Some("a"));

    let a11y_after = session.accessibility_tree();
    let combo_after = a11y_after
        .nodes
        .iter()
        .find(|n| n.node_id == combo.node_id)
        .expect("combo after");
    assert_eq!(combo_after.value.as_deref(), Some("Alpha"));

    // Preserve radio/select state across history back/forward.
    session.register_virtual_page("next.html", "<!doctype html><html><body>Next</body></html>");
    session.eval_script("/* noop */").expect("eval noop");
    // Navigate via link or load_html_with_images then back():
    session
        .load_html_with_images(
            "<!doctype html><html><body>Page2</body></html>",
            HashMap::new(),
        )
        .expect("load page2");
    assert!(session.back().expect("history back"));
    assert!(session.is_radio_checked(radios[1].node_id));
    assert!(!session.is_radio_checked(radios[0].node_id));
    assert_eq!(session.selected_value(combo.node_id).as_deref(), Some("a"));
    assert!(session.forward().expect("history forward"));
    assert!(session.back().expect("history back again"));

    // 3. HTTP Set-Cookie (HttpOnly + document.cookie), Cache-Control max-age, ETag 304,
    //    CORS OPTIONS preflight (allowed & fail-closed CORS_PREFLIGHT_DENIED), and AbortController.
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let main_listener = TcpListener::bind("127.0.0.1:0").expect("bind main HTTP");
    let main_port = main_listener.local_addr().unwrap().port();
    let cors_ok_listener = TcpListener::bind("127.0.0.1:0").expect("bind cors ok HTTP");
    let cors_ok_port = cors_ok_listener.local_addr().unwrap().port();
    let cors_deny_listener = TcpListener::bind("127.0.0.1:0").expect("bind cors deny HTTP");
    let cors_deny_port = cors_deny_listener.local_addr().unwrap().port();

    let cached_hits = Arc::new(AtomicUsize::new(0));
    let cached_hits_srv = Arc::clone(&cached_hits);
    let deny_put_hits = Arc::new(AtomicUsize::new(0));
    let deny_put_hits_srv = Arc::clone(&deny_put_hits);

    let app_html = format!(
        r##"<!doctype html><html><body style="margin:0;background:#ffffff">
        <div id="status" style="width:40px;height:40px;background:#dc2626"></div>
        <script>
          async function runM12Net() {{
            const docCookies = document.cookie;
            const hasTheme = docCookies.includes("theme=light");
            const hidSid = !docCookies.includes("sid=");
            document.cookie = "client=yes; Path=/";

            const rEcho = await fetch("/api/echo");
            const echoText = await rEcho.text();

            const c1 = await fetch("/api/cached");
            const c2 = await fetch("/api/cached");
            const ct1 = await c1.text();
            const ct2 = await c2.text();

            const e1 = await fetch("/api/etag");
            const e2 = await fetch("/api/etag");
            const et1 = await e1.text();
            const et2 = await e2.text();

            const putOk = await fetch("http://127.0.0.1:{cors_ok_port}/item", {{
              method: "PUT",
              headers: {{ "X-Custom": "1" }},
              body: "payload"
            }});
            const putText = await putOk.text();

            let preflightDenied = false;
            try {{
              await fetch("http://127.0.0.1:{cors_deny_port}/item", {{
                method: "PUT",
                headers: {{ "X-Custom": "1" }},
                body: "nope"
              }});
            }} catch (err) {{
              preflightDenied = true;
            }}

            let aborted = false;
            try {{
              const ac = new AbortController();
              ac.abort();
              await fetch("/api/echo", {{ signal: ac.signal }});
            }} catch (err) {{
              aborted = true;
            }}

            console.log("FLAGS", hasTheme, hidSid, echoText, ct1, ct2, et1, et2, e2.status, putOk.status, putText, preflightDenied, aborted);
            if (
              hasTheme && hidSid &&
              echoText.includes("sid=secret123") &&
              echoText.includes("theme=light") &&
              echoText.includes("client=yes") &&
              ct1 === "cached-v1" && ct2 === "cached-v1" &&
              et1 === "etag-v1" && et2 === "etag-v1" && e2.status === 200 &&
              putOk.status === 200 && putText === "put:payload" &&
              preflightDenied && aborted
            ) {{
              const st = document.getElementById("status");
              st.style.width = "160px";
              st.style.backgroundColor = "#16a34a";
            }}
          }}
          runM12Net();
        </script></body></html>"##
    );

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut raw = Vec::new();
        let mut buf = [0u8; 1024];
        let mut header_end = None;
        let mut content_len = 0usize;
        loop {
            let n = stream.read(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            if header_end.is_none() {
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let hdr_str = String::from_utf8_lossy(&raw[..pos]);
                    for line in hdr_str.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse::<usize>().unwrap_or(0);
                            }
                        }
                    }
                }
            }
            if let Some(hend) = header_end {
                if raw.len() >= hend + content_len {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&raw).into_owned()
    }

    let main_handle = thread::spawn(move || {
        // 5 requests: /index.html, /api/echo, /api/cached (1st only!), /api/etag (x2)
        for _ in 0..5 {
            let (mut stream, _) = main_listener.accept().expect("accept main");
            let req = read_http_request(&mut stream);
            let first_line = req.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("/");
            let cookie_line = req
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
                .map(|l| l.split_once(':').map_or("", |(_, v)| v.trim()))
                .unwrap_or("");
            let inm_line = req
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("if-none-match:"))
                .map(|l| l.split_once(':').map_or("", |(_, v)| v.trim()))
                .unwrap_or("");

            match path {
                "/index.html" => {
                    let body = app_html.as_bytes();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nSet-Cookie: sid=secret123; HttpOnly; Path=/\r\nSet-Cookie: theme=light; Path=/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(body);
                }
                "/api/echo" => {
                    let body = cookie_line.as_bytes();
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(body);
                }
                "/api/cached" => {
                    cached_hits_srv.fetch_add(1, Ordering::SeqCst);
                    let body = b"cached-v1";
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nCache-Control: max-age=60\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(body);
                }
                "/api/etag" => {
                    if inm_line == "\"v1\"" {
                        let hdr = "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nCache-Control: max-age=0\r\nConnection: close\r\n\r\n";
                        let _ = stream.write_all(hdr.as_bytes());
                    } else {
                        let body = b"etag-v1";
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nETag: \"v1\"\r\nCache-Control: max-age=0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(body);
                    }
                }
                _ => {
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        }
    });

    let cors_ok_handle = thread::spawn(move || {
        // Expect OPTIONS preflight followed by PUT /item
        for idx in 0..2 {
            let (mut stream, _) = cors_ok_listener.accept().expect("accept cors ok");
            let req = read_http_request(&mut stream);
            let method = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().next())
                .unwrap_or("");
            if idx == 0 {
                assert_eq!(method, "OPTIONS");
                let hdr = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: PUT, GET\r\nAccess-Control-Allow-Headers: X-Custom\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(hdr.as_bytes());
            } else {
                assert_eq!(method, "PUT");
                let req_body = req.split("\r\n\r\n").nth(1).unwrap_or("");
                let resp_body = format!("put:{req_body}");
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp_body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(resp_body.as_bytes());
            }
        }
    });

    let cors_deny_handle = thread::spawn(move || {
        // Only OPTIONS preflight arrives; PUT must NEVER be sent.
        let (mut stream, _) = cors_deny_listener.accept().expect("accept cors deny");
        let req = read_http_request(&mut stream);
        let method = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().next())
            .unwrap_or("");
        if method != "OPTIONS" {
            deny_put_hits_srv.fetch_add(1, Ordering::SeqCst);
        }
        let hdr = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(hdr.as_bytes());
    });

    // Seven requests in one script: the parts of `fetch` written in JavaScript count as steps.
    let mut net_opts = strict_opts;
    net_opts.limits.max_script_steps = 32_768;
    net_opts.limits.max_microtasks = 256;
    let mut net_session = NavigatorSession::new(net_opts);
    let loaded = net_session
        .load_url(&format!("http://127.0.0.1:{main_port}/index.html"))
        .expect("load M12 HTTP app");
    assert_eq!(
        loaded.framebuffer.pixel(120, 20),
        Some([0x16, 0xa3, 0x4a, 255])
    );
    assert_eq!(cached_hits.load(Ordering::SeqCst), 1);
    assert_eq!(deny_put_hits.load(Ordering::SeqCst), 0);

    main_handle.join().expect("main handle");
    cors_ok_handle.join().expect("cors ok handle");
    cors_deny_handle.join().expect("cors deny handle");

    // 4. Strict limit checks: COOKIES_PER_ORIGIN, COOKIE_BYTES, HTTP_CACHE_BYTES, SELECTOR_NESTING_DEPTH.
    let tight_limits = ResourceLimits {
        max_cookies_per_origin: 2,
        max_cookie_bytes: 32,
        max_http_cache_bytes: 64,
        max_selector_nesting_depth: 2,
        ..ResourceLimits::strict_for_tests()
    };
    let deep_sel_html = r#"<!doctype html><html><head><style>
        div:is(:not(:is(.a))) { color: #ff0000; }
    </style></head><body><div class="a">ok</div></body></html>"#;
    let sel_out = render_html_to_png(
        deep_sel_html,
        &RenderOptions {
            width: 120,
            height: 80,
            limits: tight_limits,
        },
    )
    .expect("deep selector limit degrades cleanly");
    assert!(sel_out
        .warnings
        .iter()
        .any(|w| w.code == LimitKind::SelectorNestingDepth.as_str()));

    let limit_srv = TcpListener::bind("127.0.0.1:0").expect("bind limit HTTP");
    let limit_port = limit_srv.local_addr().unwrap().port();
    let limit_handle = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = limit_srv.accept().expect("accept limit req");
            let req = read_http_request(&mut stream);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            if path == "/index.html" {
                let body = r#"<!doctype html><html><body><script>
                    async function go() { await fetch("/big-cache"); }
                    go();
                    </script></body></html>"#;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(body.as_bytes());
            } else {
                let body = vec![b'A'; 128];
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nCache-Control: max-age=60\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&body);
            }
        }
    });

    let mut limit_session = NavigatorSession::new(RenderOptions {
        width: 120,
        height: 80,
        limits: tight_limits,
    });
    let _ = limit_session
        .load_url(&format!("http://127.0.0.1:{limit_port}/index.html"))
        .expect("load limit test page");
    limit_handle.join().expect("limit server");

    let cookie_byte_err = limit_session
        .eval_script(&format!(r#"document.cookie = "big={}";"#, "x".repeat(64)))
        .expect_err("oversized cookie must fail closed with COOKIE_BYTES");
    assert_eq!(cookie_byte_err.code, LimitKind::CookieBytes.as_str());

    let cookie_count_err = limit_session
        .eval_script(
            r#"document.cookie = "c1=1"; document.cookie = "c2=2"; document.cookie = "c3=3";"#,
        )
        .expect_err("exceeding max_cookies_per_origin must fail closed");
    assert_eq!(cookie_count_err.code, LimitKind::CookiesPerOrigin.as_str());

    let medium_log =
        fs::read_to_string(log_scope.path().join("medium.jsonl")).expect("read medium log");
    assert!(medium_log.contains("CORS_PREFLIGHT_DENIED"));
    assert!(medium_log.contains("COOKIES_PER_ORIGIN"));
    assert!(medium_log.contains("COOKIE_BYTES"));
    assert!(medium_log.contains("HTTP_CACHE_BYTES"));
    assert!(medium_log.contains("SELECTOR_NESTING_DEPTH"));
}
