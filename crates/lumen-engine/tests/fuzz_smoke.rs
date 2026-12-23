#![forbid(unsafe_code)]

//! Deterministic structure-aware and byte-level fuzz smoke suite for Lumen.

use std::collections::HashMap;

use lumen_css::{
    parse_inline_declarations, parse_stylesheet, parse_stylesheet_with_media, MediaContext,
};
use lumen_display::{
    BorderRadii, BorderWidths, Color, DisplayItem, DisplayList, PaintBackend, PositionedGlyph, Rect,
};
use lumen_engine::{
    enforce_sandbox_filesystem_access, enforce_sandbox_gpu_window_access,
    enforce_sandbox_network_access, render_html_to_png, render_url_to_png, EngineTileCompositor,
    NavigatorSession, RenderOptions, SandboxPolicy, ScopedSandboxGuard, ScriptEventKind,
};
use lumen_error::{ErrorTier, ScopedThreadLogDir};
use lumen_font::Font;
use lumen_html::parse_html;
use lumen_image::{
    decode_image, decode_jpeg, decode_png, encode_test_jpeg, encode_test_png_dynamic_huffman,
    encode_test_png_fixed_huffman,
};
use lumen_ipc::{
    decode_content_to_host, decode_host_to_content, encode_content_to_host, encode_host_to_content,
    read_lipc_frame, ContentToHost, HostToContent, IpcChannel, OsIpcChannel,
};
use lumen_limits::ResourceLimits;
use lumen_net::{
    parse_http_response_bytes, requires_cors_preflight, validate_cors_preflight, CookieJar,
    HttpCache, HttpMethod, ParsedUrl,
};
use lumen_window::{HeadlessWindow, KeyCode, MouseButton, WindowConfig, WindowEvent};

const FIXED_SEED: u64 = 0x4C55_4D45_4E5F_4655;
const ITERATIONS: usize = 256;

const SEED_HTML_BASIC: &[u8] = include_bytes!("../../../fuzz/corpus/html/seed_basic.html");
const SEED_HTML_BAD: &[u8] = include_bytes!("../../../fuzz/corpus/html/seed_malformed.html");
const SEED_CSS_BASIC: &[u8] = include_bytes!("../../../fuzz/corpus/css/seed_basic.css");
const SEED_CSS_BAD: &[u8] = include_bytes!("../../../fuzz/corpus/css/seed_malformed.css");
const SEED_FONT_SFNT: &[u8] = include_bytes!("../../../fuzz/corpus/font/seed_sfnt.bin");
const SEED_DISPLAY_BIN: &[u8] = include_bytes!("../../../fuzz/corpus/display/seed_display.bin");
const SEED_IPC_HTC: &[u8] = include_bytes!("../../../fuzz/corpus/ipc/seed_host_to_content.bin");
const SEED_IPC_CTH: &[u8] = include_bytes!("../../../fuzz/corpus/ipc/seed_content_to_host.bin");

struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    const fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 { 1 } else { seed },
        }
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    fn next_usize(&mut self, upper_exclusive: usize) -> usize {
        if upper_exclusive <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % upper_exclusive
    }

    fn next_byte(&mut self) -> u8 {
        (self.next_u64() & 0xFF) as u8
    }

    fn random_bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = self.next_usize(max_len.saturating_add(1));
        let mut buf = Vec::with_capacity(len);
        for _ in 0..len {
            buf.push(self.next_byte());
        }
        buf
    }

    fn mutate_bytes(&mut self, seed: &[u8], max_len: usize) -> Vec<u8> {
        if seed.is_empty() || self.next_usize(8) == 0 {
            return self.random_bytes(max_len);
        }

        let mut buf = seed.to_vec();
        let edits = 1 + self.next_usize(6);
        for _ in 0..edits {
            match self.next_usize(5) {
                0 if !buf.is_empty() => {
                    let pos = self.next_usize(buf.len());
                    let bit = 1u8 << self.next_usize(8);
                    buf[pos] ^= bit;
                }
                1 if !buf.is_empty() => {
                    let pos = self.next_usize(buf.len());
                    buf[pos] = self.next_byte();
                }
                2 if buf.len() < max_len => {
                    let pos = self.next_usize(buf.len() + 1);
                    let byte = self.next_byte();
                    buf.insert(pos, byte);
                }
                3 if buf.len() > 1 => {
                    let new_len = self.next_usize(buf.len());
                    buf.truncate(new_len);
                }
                _ if !buf.is_empty() && buf.len() < max_len => {
                    let start = self.next_usize(buf.len());
                    let avail = (buf.len() - start).min(max_len - buf.len());
                    let chunk_len = 1 + self.next_usize(avail.max(1));
                    let end = (start + chunk_len).min(buf.len());
                    let slice = buf[start..end].to_vec();
                    buf.extend_from_slice(&slice);
                }
                _ => {}
            }
        }
        if buf.len() > max_len {
            buf.truncate(max_len);
        }
        buf
    }
}

#[test]
fn fuzz_html_parse_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_html");
    let limits = ResourceLimits::strict_for_tests();

    let basic_str = std::str::from_utf8(SEED_HTML_BASIC).expect("basic seed utf8");
    let malformed_str = std::str::from_utf8(SEED_HTML_BAD).expect("malformed seed utf8");
    assert!(parse_html(basic_str, &limits).is_ok());
    assert!(parse_html(malformed_str, &limits).is_ok());

    let mut rng = XorShift64::new(FIXED_SEED);
    for iter in 0..ITERATIONS {
        let seed = if iter.is_multiple_of(2) {
            SEED_HTML_BASIC
        } else {
            SEED_HTML_BAD
        };
        let mutated = rng.mutate_bytes(seed, 8192);
        let lossy = String::from_utf8_lossy(&mutated);
        let _ = parse_html(&lossy, &limits);

        match iter % 4 {
            0 => {
                let repeat = 1 + rng.next_usize(128);
                let unclosed = "<div><p><span><b>".repeat(repeat);
                let _ = parse_html(&unclosed, &limits);
            }
            1 => {
                let attr_len = 1 + rng.next_usize(6000);
                let huge_attr = format!(
                    "<div id=\"x\" data-big=\"{}\" style=\"color:red\">txt</div>",
                    "A".repeat(attr_len)
                );
                let _ = parse_html(&huge_attr, &limits);
            }
            2 => {
                let depth = 1 + rng.next_usize(96);
                let nested = format!("{}{}", "<div>".repeat(depth), "</div>".repeat(depth));
                let _ = parse_html(&nested, &limits);
            }
            _ => {
                let raw = rng.random_bytes(512);
                let raw_lossy = String::from_utf8_lossy(&raw);
                let _ = parse_html(&raw_lossy, &limits);
            }
        }
    }
}

#[test]
fn fuzz_css_parse_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_css");
    let limits = ResourceLimits::strict_for_tests();

    let basic_css = std::str::from_utf8(SEED_CSS_BASIC).expect("basic css utf8");
    let malformed_css = std::str::from_utf8(SEED_CSS_BAD).expect("malformed css utf8");
    assert!(parse_stylesheet(basic_css, &limits).is_ok());
    let _ = parse_stylesheet(malformed_css, &limits);

    let mut rng = XorShift64::new(FIXED_SEED ^ 0x1111_2222_3333_4444);
    for iter in 0..ITERATIONS {
        let seed = if iter.is_multiple_of(2) {
            SEED_CSS_BASIC
        } else {
            SEED_CSS_BAD
        };
        let mutated = rng.mutate_bytes(seed, 8192);
        let lossy = String::from_utf8_lossy(&mutated);
        let _ = parse_stylesheet(&lossy, &limits);
        let _ = parse_inline_declarations(&lossy, &limits);

        match iter % 3 {
            0 => {
                let braces = 1 + rng.next_usize(64);
                let nested = format!(
                    "{} div {{ color: #123456; width: 10px; }} {}",
                    "@media screen { ".repeat(braces),
                    "}".repeat(braces)
                );
                let _ = parse_stylesheet(&nested, &limits);
            }
            1 => {
                let sel_len = 1 + rng.next_usize(5000);
                let huge_sel = format!(".{} {{ opacity: 0.5; }}", "s".repeat(sel_len));
                let _ = parse_stylesheet(&huge_sel, &limits);
            }
            _ => {
                let raw = rng.random_bytes(512);
                let raw_lossy = String::from_utf8_lossy(&raw);
                let _ = parse_stylesheet(&raw_lossy, &limits);
            }
        }
    }
}

#[test]
fn fuzz_font_ttf_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_font");
    let limits = ResourceLimits::strict_for_tests();
    let builtin_bytes = Font::builtin_test_font_bytes();
    assert!(Font::from_ttf_bytes(&builtin_bytes, &limits).is_ok());
    assert!(Font::from_ttf_bytes(SEED_FONT_SFNT, &limits).is_err());

    let mut rng = XorShift64::new(FIXED_SEED ^ 0x5555_6666_7777_8888);
    for iter in 0..ITERATIONS {
        let input = match iter % 3 {
            0 => rng.mutate_bytes(&builtin_bytes, builtin_bytes.len() + 256),
            1 => rng.mutate_bytes(SEED_FONT_SFNT, 2048),
            _ => rng.random_bytes(2048),
        };
        if let Ok(font) = Font::from_ttf_bytes(&input, &limits) {
            let _ = font.glyph_id_for_char('A');
            let _ = font.measure_text("Lumen", 16.0);
        }
    }
}

#[test]
fn fuzz_display_decode_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_display");
    let limits = ResourceLimits::strict_for_tests();
    assert!(DisplayList::decode_binary(SEED_DISPLAY_BIN, &limits).is_ok());

    let rich_bytes = build_rich_display_list_bytes(&limits);
    assert!(DisplayList::decode_binary(&rich_bytes, &limits).is_ok());

    let mut rng = XorShift64::new(FIXED_SEED ^ 0x9999_AAAA_BBBB_CCCC);
    for iter in 0..ITERATIONS {
        let input = match iter % 3 {
            0 => rng.mutate_bytes(SEED_DISPLAY_BIN, 4096),
            1 => rng.mutate_bytes(&rich_bytes, 4096),
            _ => rng.random_bytes(1024),
        };
        let _ = DisplayList::decode_binary(&input, &limits);
    }
}

#[test]
fn fuzz_ipc_decode_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_ipc");
    let limits = ResourceLimits::strict_for_tests();
    assert!(decode_host_to_content(SEED_IPC_HTC, &limits).is_ok());
    assert!(decode_content_to_host(SEED_IPC_CTH, &limits).is_ok());

    let resize_msg = HostToContent::Resize {
        width: 640,
        height: 480,
    };
    let htc_resize = encode_host_to_content(&resize_msg, &limits).expect("encode resize");
    let err_msg = ContentToHost::ErrorEvent {
        tier: lumen_error::ErrorTier::Medium,
        code: "TEST_CODE".to_string(),
        message: "test message".to_string(),
    };
    let cth_err = encode_content_to_host(&err_msg, &limits).expect("encode error event");

    let mut rng = XorShift64::new(FIXED_SEED ^ 0xDDDD_EEEE_FFFF_0001);
    for iter in 0..ITERATIONS {
        let htc_input = match iter % 3 {
            0 => rng.mutate_bytes(SEED_IPC_HTC, 4096),
            1 => rng.mutate_bytes(&htc_resize, 4096),
            _ => rng.random_bytes(1024),
        };
        let _ = decode_host_to_content(&htc_input, &limits);

        let cth_input = match iter % 3 {
            0 => rng.mutate_bytes(SEED_IPC_CTH, 4096),
            1 => rng.mutate_bytes(&cth_err, 4096),
            _ => rng.random_bytes(1024),
        };
        let _ = decode_content_to_host(&cth_input, &limits);
    }
}

#[test]
fn fuzz_image_png_and_jpeg_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_image");
    let limits = ResourceLimits::strict_for_tests();

    let sample_rgba = vec![
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
    ];
    let seed_png_fixed = encode_test_png_fixed_huffman(2, 2, &sample_rgba);
    let seed_png_dyn = encode_test_png_dynamic_huffman(2, 2, &sample_rgba);
    let seed_jpeg = encode_test_jpeg(2, 2, &sample_rgba);

    // Crafted decompression bomb PNG header claiming 50000x50000 dimensions.
    let mut bomb_png = seed_png_fixed.clone();
    if bomb_png.len() > 24 {
        bomb_png[16..20].copy_from_slice(&50_000u32.to_be_bytes());
        bomb_png[20..24].copy_from_slice(&50_000u32.to_be_bytes());
    }

    let mut rng = XorShift64::new(FIXED_SEED ^ 0xEEEE_FFFF_1111_2222);
    for iter in 0..ITERATIONS {
        let png_input = match iter % 4 {
            0 => rng.mutate_bytes(&seed_png_fixed, 8192),
            1 => rng.mutate_bytes(&seed_png_dyn, 8192),
            2 => rng.mutate_bytes(&bomb_png, 8192),
            _ => rng.random_bytes(2048),
        };
        let _ = decode_png(&png_input, &limits);
        let _ = decode_image(&png_input, &limits);

        let jpeg_input = if iter % 3 == 0 {
            rng.random_bytes(2048)
        } else {
            rng.mutate_bytes(&seed_jpeg, 8192)
        };
        let _ = decode_jpeg(&jpeg_input, &limits);
        let _ = decode_image(&jpeg_input, &limits);
    }
}

#[test]
fn fuzz_url_and_http_response_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_net");
    let limits = ResourceLimits::strict_for_tests();

    let base_url = ParsedUrl::parse("https://example.com:8443/articles/intro.html?v=1", &limits)
        .expect("seed url");
    let seed_urls: [&[u8]; 4] = [
        b"https://example.com/assets/style.css?ver=2#top",
        b"http://[::1]:8080/nested/../ok.html",
        b"https://user:secret_pass_fuzz@example.com/private",
        b"file:///etc/passwd",
    ];
    let seed_http_responses: [&[u8]; 3] = [
        b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 5\r\n\r\nHello",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nLumen\r\n0\r\n\r\n",
        b"HTTP/1.1 302 Found\r\nLocation: /redirected\r\nContent-Length: 0\r\n\r\n",
    ];

    let mut rng = XorShift64::new(FIXED_SEED ^ 0x1234_5678_9ABC_DEF0);
    for iter in 0..ITERATIONS {
        let seed_u = seed_urls[iter % seed_urls.len()];
        let mutated_u = rng.mutate_bytes(seed_u, 1024);
        let raw_u = String::from_utf8_lossy(&mutated_u);
        let _ = ParsedUrl::parse(&raw_u, &limits);
        let _ = base_url.resolve(&raw_u, &limits);

        let raw_rand_u = rng.random_bytes(600);
        let rand_u_str = String::from_utf8_lossy(&raw_rand_u);
        let _ = ParsedUrl::parse(&rand_u_str, &limits);

        let http_input = match iter % 4 {
            0..=2 => rng.mutate_bytes(seed_http_responses[iter % seed_http_responses.len()], 4096),
            _ => rng.random_bytes(2048),
        };
        let _ = parse_http_response_bytes(&http_input, base_url.clone(), &limits);
    }
}

fn build_rich_display_list_bytes(limits: &ResourceLimits) -> Vec<u8> {
    let mut list = DisplayList::new(120, 80, Color::WHITE);
    let _ = list.push_glyph(
        PositionedGlyph {
            glyph_id: 1,
            codepoint: 'L',
            x: 10.0,
            y: 24.0,
            font_size_px: 16.0,
            width: 2,
            height: 2,
            bearing_x: 1,
            bearing_y: 12,
            coverage: vec![255, 128, 64, 255],
        },
        limits,
    );
    let _ = list.push_item(
        DisplayItem::PushClip {
            rect: Rect::new(0.0, 0.0, 100.0, 60.0),
            radii: BorderRadii::uniform(6.0),
        },
        limits,
    );
    let _ = list.push_item(DisplayItem::PushOpacity { opacity: 0.5 }, limits);
    let matrix = lumen_display::Affine::new([0.8, 0.6, -0.6, 0.8, 4.0, -2.0]);
    let _ = list.push_item(DisplayItem::PushTransform { matrix }, limits);
    let _ = list.push_item(DisplayItem::PopTransform, limits);
    let _ = list.push_item(
        DisplayItem::StrokeBorder {
            rect: Rect::new(2.0, 2.0, 80.0, 40.0),
            widths: BorderWidths::uniform(2.0),
            color: Color::BLACK,
            radii: BorderRadii::uniform(4.0),
        },
        limits,
    );
    let _ = list.push_item(
        DisplayItem::DrawGlyphRun {
            glyph_start: 0,
            glyph_count: 1,
            color: Color::BLACK,
        },
        limits,
    );
    let _ = list.push_item(
        DisplayItem::DrawImage {
            rect: Rect::new(20.0, 20.0, 2.0, 2.0),
            width: 2,
            height: 2,
            rgba_pixels: vec![255; 16].into(),
        },
        limits,
    );
    let _ = list.push_item(DisplayItem::PopOpacity, limits);
    let _ = list.push_item(DisplayItem::PopClip, limits);
    list.encode_binary(limits)
        .expect("encode rich display list")
}

#[test]
fn fuzz_grid_position_and_a11y_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_grid_a11y");
    let limits = ResourceLimits::strict_for_tests();
    let mut rng = XorShift64::new(FIXED_SEED ^ 0xA11C_E400_5400_0004);

    let repeats = [
        "repeat(2, 1fr)",
        "repeat(99999, 1fr)",
        "repeat(0, 10px)",
        "repeat(-3, auto)",
        "1fr 50% 40px auto",
        "minmax(10px, 1fr)",
    ];
    let positions = [
        "static", "relative", "absolute", "fixed", "sticky", "invalid",
    ];
    let z_indices = ["-9999", "0", "7", "999999", "auto", "nan"];
    let overflow_vals = ["visible", "hidden", "scroll", "auto"];

    let mut window = HeadlessWindow::new(WindowConfig {
        title: "Fuzz Grid & A11y".to_string(),
        width: 240,
        height: 180,
        limits,
    })
    .expect("headless window");

    for iter in 0..64 {
        let rep = repeats[rng.next_usize(repeats.len())];
        let pos = positions[rng.next_usize(positions.len())];
        let z = z_indices[rng.next_usize(z_indices.len())];
        let ov = overflow_vals[rng.next_usize(overflow_vals.len())];
        let span = (rng.next_u64() % 16) + 1;
        let top_px = (rng.next_u64() % 120) as i32 - 30;
        let left_px = (rng.next_u64() % 120) as i32 - 30;

        let html = format!(
            "<!doctype html><html><head><style>\
            .g {{ display: grid; grid-template-columns: {rep}; grid-template-rows: repeat(2, 24px); overflow: {ov}; }}\
            .g > div:first-child + div {{ background: #22c55e; grid-column: span {span}; }}\
            .p {{ position: {pos}; top: {top_px}px; left: {left_px}px; z-index: {z}; width: 60px; height: 20px; }}\
            input[data-k^=\"v\"]:focus {{ background: #dbeafe; }}\
            input:checked ~ button {{ background: #ef4444; }}\
            input:disabled {{ background: #cbd5e1; }}\
            </style></head><body>\
            <div class=\"g\"><div>A</div><div class=\"p\">B</div><div>C</div></div>\
            <table><tr><th>H1</th><th>H2</th></tr><tr><td>D1</td><td>D2</td></tr></table>\
            <form>\
              <input type=\"text\" data-k=\"val-{iter}\" value=\"x\">\
              <input type=\"checkbox\">\
              <textarea>note</textarea>\
              <input type=\"text\" disabled value=\"locked\">\
              <button>Go</button>\
            </form>\
            </body></html>"
        );

        let options = RenderOptions {
            width: 240,
            height: 180,
            limits,
        };
        let mut session = NavigatorSession::new(options);
        if session.load_html_with_images(&html, HashMap::new()).is_ok() {
            let _ = session.cycle_focus(iter % 2 == 1);
            window.push_event(WindowEvent::KeyDown {
                key: KeyCode::Tab,
                alt: false,
            });
            window.push_event(WindowEvent::TextInput {
                ch: char::from(b'a' + (rng.next_byte() % 26)),
            });
            window.push_event(WindowEvent::KeyDown {
                key: KeyCode::Space,
                alt: false,
            });
            window.push_event(WindowEvent::KeyDown {
                key: KeyCode::Backspace,
                alt: false,
            });
            let _ = session.drive_window(&mut window);
            let a11y = session.accessibility_tree();
            assert!(
                a11y.nodes.len() <= limits.max_accessibility_nodes,
                "accessibility tree exceeded bounded limit"
            );
        }
    }
}

#[test]
fn fuzz_os_ipc_stream_and_sandbox_smoke() {
    use std::io::Cursor;

    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_os_ipc_sandbox");
    let limits = ResourceLimits::strict_for_tests();
    let mut rng = XorShift64::new(FIXED_SEED ^ 0x5A1D_B005_F005_0005);

    for iter in 0..ITERATIONS {
        let mut raw = match iter % 4 {
            0 => {
                // Craft valid "LIPC" magic followed by oversized length (up to u32::MAX).
                let mut v = Vec::from(*b"LIPC");
                let huge_len = (rng.next_u64() as u32) | 0x8000_0000;
                v.extend_from_slice(&huge_len.to_le_bytes());
                v.resize(24, rng.next_byte());
                v
            }
            1 => {
                // Truncated LIPC header or truncated payload.
                let mut v = Vec::from(*b"LIPC");
                v.extend_from_slice(&256u32.to_le_bytes());
                v.resize(12 + rng.next_usize(32), rng.next_byte());
                v
            }
            2 => {
                // Valid framed LIPC envelope with fuzzed/unknown tag bytes inside.
                let payload_len = rng.next_usize(64).max(1);
                let mut v = Vec::from(*b"LIPC");
                v.extend_from_slice(&(payload_len as u32).to_le_bytes());
                for i in 0..payload_len {
                    if i == 0 {
                        v.push(0x80 | (rng.next_byte() & 0x7F));
                    } else {
                        v.push(rng.next_byte());
                    }
                }
                v
            }
            _ => {
                // Arbitrary fuzzed bytes.
                let len = rng.next_usize(96);
                let mut v = Vec::with_capacity(len);
                for _ in 0..len {
                    v.push(rng.next_byte());
                }
                v
            }
        };

        // Ensure read_lipc_frame never panics or performs unbounded allocations.
        let mut direct_cursor = Cursor::new(raw.clone());
        if let Ok(frame) = read_lipc_frame(&mut direct_cursor, &limits) {
            let _ = decode_content_to_host(&frame, &limits);
            let _ = decode_host_to_content(&frame, &limits);
        }

        // Feed mutated stream into OsIpcChannel::from_streams and verify fail-closed Err.
        if raw.is_empty() {
            raw.push(0xFF);
        }
        let chan: OsIpcChannel<HostToContent, ContentToHost> =
            OsIpcChannel::from_streams(Cursor::new(raw), Vec::<u8>::new(), limits);
        assert!(chan.recv().is_err());
    }

    // Verify ScopedSandboxGuard blocks FS, Network, and GPU/window paths fail-closed.
    let _sandbox = ScopedSandboxGuard::new(SandboxPolicy::strict_content(&limits));
    let fs_err = enforce_sandbox_filesystem_access("fuzz probe").expect_err("must block FS");
    assert_eq!(fs_err.tier, ErrorTier::High);
    assert_eq!(fs_err.code, "SANDBOX_FILESYSTEM_DENIED");

    let net_err = enforce_sandbox_network_access("fuzz probe").expect_err("must block NET");
    assert_eq!(net_err.tier, ErrorTier::High);
    assert_eq!(net_err.code, "SANDBOX_NETWORK_DENIED");

    let gpu_err = enforce_sandbox_gpu_window_access("fuzz probe").expect_err("must block GPU");
    assert_eq!(gpu_err.tier, ErrorTier::Critical);
    assert_eq!(gpu_err.code, "SANDBOX_WINDOW_DENIED");

    let opts = RenderOptions {
        width: 120,
        height: 80,
        limits,
    };
    let file_url_err =
        render_url_to_png("file:///etc/passwd", &opts).expect_err("must block file:// in sandbox");
    assert_eq!(file_url_err.code, "SANDBOX_FILESYSTEM_DENIED");

    let http_url_err = render_url_to_png("http://127.0.0.1:1/test", &opts)
        .expect_err("must block http:// in sandbox");
    assert_eq!(http_url_err.code, "SANDBOX_NETWORK_DENIED");
}

#[test]
fn fuzz_script_lexer_parser_vm_and_dom_bindings_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_script");
    let limits = ResourceLimits::strict_for_tests();
    let mut rng = XorShift64::new(FIXED_SEED ^ 0x5C41_F700_0000_0006);
    let opts = RenderOptions {
        width: 120,
        height: 80,
        limits,
    };

    let base_html = r###"<!doctype html><html><body style="margin:0"><div id="target" class="box">Seed</div></body></html>"###;
    let mut session = NavigatorSession::new(opts);
    let _ = session.load_html_with_images(base_html, HashMap::new());
    let root_id = parse_html(base_html, &limits)
        .expect("parse base HTML")
        .document
        .root();

    for iter in 0..ITERATIONS {
        let script = match iter % 6 {
            0 => "while (true) {}".to_string(),
            1 => "function boom(n) { return boom(n + 1); } boom(0);".to_string(),
            2 => {
                // Deeply nested expressions and calls hitting ScriptCallDepth or syntax caps.
                let depth = 1 + rng.next_usize(48);
                let mut s = "(".repeat(depth);
                s.push('1');
                s.push_str(&")".repeat(depth));
                s.push(';');
                s
            }
            3 => {
                // Heap growth stress via repeated string concatenation and array pushes.
                "let s = \"aaaa\"; let a = []; for (let i = 0; i < 6000; i++) { s = s + s; a.push(s); }"
                    .to_string()
            }
            4 => {
                // Arbitrary fuzzed tokens mixing script keywords, selectors, and control bytes.
                const TOKENS: [&str; 12] = [
                    "let ",
                    "const ",
                    "function ",
                    "=> ",
                    "document.getElementById(\"target\")",
                    ".classList.toggle(\"on\")",
                    ".style.width = \"20px\"",
                    ";",
                    "(",
                    ")",
                    "{",
                    "}",
                ];
                let count = 4 + rng.next_usize(36);
                let mut s = String::new();
                for _ in 0..count {
                    if rng.next_usize(5) == 0 {
                        let ch = char::from(32 + (rng.next_byte() % 95));
                        s.push(ch);
                    } else {
                        s.push_str(TOKENS[rng.next_usize(TOKENS.len())]);
                    }
                }
                s
            }
            _ => {
                // Arbitrary pseudo-random script bytes converted lossily into UTF-8.
                let len = rng.next_usize(180);
                let mut bytes = Vec::with_capacity(len);
                for _ in 0..len {
                    bytes.push(rng.next_byte());
                }
                String::from_utf8_lossy(&bytes).into_owned()
            }
        };

        let _ = session.eval_script(&script);
        let _ = session.dispatch_dom_event(root_id, ScriptEventKind::Click, None);

        let wrapped = format!(
            "<html><body><div id=\"target\" class=\"box\"></div><script>{script}</script></body></html>"
        );
        let _ = render_html_to_png(&wrapped, &opts);
    }
}

#[test]
fn fuzz_media_queries_css_vars_timers_and_compositor_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_m7");
    let limits = ResourceLimits::strict_for_tests();
    let mut rng = XorShift64::new(FIXED_SEED ^ 0x4D37_C0DE_0000_0007);
    let opts = RenderOptions {
        width: 240,
        height: 180,
        limits,
    };
    let mut compositor = EngineTileCompositor::new();

    for iter in 0..ITERATIONS {
        let vw = 120 + (rng.next_u64() as u32 % 900);
        let vh = 100 + (rng.next_u64() as u32 % 700);
        let media = MediaContext {
            viewport_width: vw,
            viewport_height: vh,
            dark_mode: iter % 2 == 0,
        };

        let css_snippet = match iter % 4 {
            0 => format!(
                ":root {{ --a: var(--b); --b: var(--a); }} \
                 @media (min-width: {vw}px) and (orientation: landscape) {{ \
                   div {{ width: var(--a, 80px); color: var(--missing, #16a34a); }} \
                 }}"
            ),
            1 => format!(
                "@media not screen and (max-width: {vh}px), (prefers-color-scheme: dark) {{ \
                   #x {{ --v0: 10px; background-color: var(--v0, #2563eb); }} \
                 }}"
            ),
            2 => {
                let mut decls = String::new();
                for i in 0..48 {
                    decls.push_str(&format!("--k{i}: var(--k{}, 4px); ", (i + 1) % 48));
                }
                format!(":root {{ {decls} }} div {{ width: var(--k0, 20px); }}")
            }
            _ => {
                let len = rng.next_usize(140);
                let mut bytes = Vec::with_capacity(len);
                for _ in 0..len {
                    bytes.push(rng.next_byte());
                }
                String::from_utf8_lossy(&bytes).into_owned()
            }
        };

        let _ = parse_stylesheet_with_media(&css_snippet, &media, &limits);
        let _ = parse_inline_declarations(&css_snippet, &limits);

        let html = format!(
            r###"<!doctype html><html><head><style>{css_snippet}</style></head><body style="margin:0"><div id="x" style="width:60px;height:40px;background-color:#ef4444;">Hi</div><script>setTimeout(() => {{}}, 0); requestAnimationFrame(() => {{}});</script></body></html>"###
        );
        if let Ok(out) = render_html_to_png(&html, &opts) {
            let _ = compositor.paint(&out.display_list, &limits);
        }

        let mut list = DisplayList::new(240, 180, Color::WHITE);
        let x = (rng.next_u64() % 200) as f32;
        let y = (rng.next_u64() % 140) as f32;
        let _ = list.push_item(
            DisplayItem::FillRect {
                rect: Rect::new(x, y, 48.0, 48.0),
                color: Color::rgba(rng.next_byte(), rng.next_byte(), rng.next_byte(), 255),
                radii: BorderRadii::uniform(4.0),
            },
            &limits,
        );
        let _ = compositor.paint(&list, &limits);
    }
}

#[test]
fn fuzz_css_math_gradients_canvas_json_and_fetch_smoke() {
    let _log_guard = ScopedThreadLogDir::new_temp("fuzz_m8_canvas_math_json");
    let mut rng = XorShift64::new(FIXED_SEED ^ 0x0808_0808);
    let mut limits = ResourceLimits::strict_for_tests();
    limits.max_css_math_depth = 8;
    limits.max_canvas_elements = 8;
    limits.max_canvas_ops_per_frame = 256;
    limits.max_json_depth = 8;
    let opts = RenderOptions {
        width: 240,
        height: 160,
        limits,
    };
    let media = MediaContext::new(240, 160);

    for idx in 0..ITERATIONS {
        let mut css_expr = String::from("calc(10px + 20px)");
        if idx % 7 == 0 {
            css_expr = "calc(".repeat(18) + "1px" + &")".repeat(18);
        } else if idx % 3 == 0 {
            css_expr = format!(
                "clamp(4px, {}px + {}px, 120px)",
                rng.next_u64() % 80,
                idx % 30
            );
        }
        let css_snippet = format!(
            "#box {{ width: {css_expr}; height: min(80px, 64px); background: linear-gradient(to right, #ef4444, #3b82f6); }}"
        );
        let _ = parse_stylesheet_with_media(&css_snippet, &media, &limits);
        let _ = parse_inline_declarations(&css_snippet, &limits);

        let depth = (idx % 12) + 1;
        let json_payload = "[".repeat(depth) + "1" + &"]".repeat(depth);
        let fetch_url = match idx % 4 {
            0 => "file:///etc/passwd",
            1 => "javascript:alert(1)",
            2 => "data:application/json,%7B%22n%22%3A7%7D",
            _ => "/unregistered/item.json",
        };
        let html = format!(
            r##"<!doctype html><html><head><style>{css_snippet}</style></head><body style="margin:0"><div id="box"></div><canvas id="cv" width="48" height="24"></canvas><script>
            try {{ JSON.parse("{json_payload}"); }} catch (e) {{}}
            const cv = document.getElementById("cv");
            const ctx = cv.getContext("2d");
            ctx.fillStyle = "#2563eb";
            ctx.fillRect(0, 0, {w}, {h});
            ctx.clearRect(2, 2, 8, 8);
            ctx.fillText("fuzz", 4, 16);
            fetch("{fetch_url}").catch(() => {{}});
            </script></body></html>"##,
            w = (rng.next_u64() % 64) + 1,
            h = (rng.next_u64() % 32) + 1,
        );
        let _ = render_html_to_png(&html, &opts);
    }

    // Mutate raw HTML/CSS corpus seeds combined with calc/gradient/JSON/canvas grammar.
    for seed in [SEED_HTML_BASIC, SEED_HTML_BAD, SEED_CSS_BASIC, SEED_CSS_BAD] {
        let mut buf = seed.to_vec();
        let half = buf.len() / 2;
        if let Some(slot) = buf.get_mut(half) {
            *slot ^= rng.next_byte();
        }
        let lossy = String::from_utf8_lossy(&buf);
        let _ = parse_html(&lossy, &limits);
        let _ = parse_stylesheet(&lossy, &limits);
    }
}

#[test]
fn fuzz_svg_transforms_transitions_and_storage_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_m9_svg_transform_storage");
    let limits = ResourceLimits::strict_for_tests();
    let mut rng = XorShift64::new(FIXED_SEED ^ 0x0909_5647_5452_0009);
    let opts = RenderOptions {
        width: 240,
        height: 180,
        limits,
    };

    let viewboxes = [
        "0 0 100 100",
        "0 0 -10 50",
        "0 0 0 0",
        "nan inf 10 10",
        "-50 -50 99999 99999",
        "1 2 3",
        "",
    ];
    let path_seeds: [&[u8]; 4] = [
        b"M 0 0 L 50 0 L 50 50 Z",
        b"M10 10h20v20h-20zm5 5l-10-5 5 10z",
        b"C 1 2 3 4 5 6 Q 7 8 9 10 A 5 5 0 0 1 20 20",
        b"M 0 0 L 1 1 L 2 2 ZZZZ @@@",
    ];
    let transforms = [
        "translate(10px, -20px) scale(2, 0.5)",
        "translateX(99999px) scale(-3)",
        "scale(0, 0) translate(1em, 2rem)",
        "none",
        "skew(30deg) garbage(",
    ];
    let transitions = [
        "all 100ms",
        "opacity 50ms, width 0ms, background-color 1s",
        "transform 200ms ease-in-out",
        "unknown-prop -10ms",
        "none",
    ];

    for iter in 0..ITERATIONS {
        let vb = viewboxes[rng.next_usize(viewboxes.len())];
        let xf = transforms[rng.next_usize(transforms.len())];
        let tr = transitions[rng.next_usize(transitions.len())];
        let mut d_bytes = rng.mutate_bytes(path_seeds[iter % path_seeds.len()], 256);
        for b in &mut d_bytes {
            if *b == b'"' || *b == b'<' || *b == b'>' {
                *b = b' ';
            }
        }
        let d_attr = String::from_utf8_lossy(&d_bytes);
        let seg_flood = " L 10 10".repeat(if iter % 11 == 0 { 160 } else { 4 });

        let w = (rng.next_u64() % 120) + 1;
        let h = (rng.next_u64() % 90) + 1;
        let svg_count = if iter % 13 == 0 { 12 } else { 1 };
        let extra_svgs =
            "<svg width=\"16\" height=\"16\"><rect width=\"10\" height=\"10\" fill=\"red\"/></svg>"
                .repeat(svg_count);

        let html = format!(
            r##"<!doctype html><html><head><style>
            body {{ margin: 0; }}
            #xf {{ width: {w}px; height: {h}px; background: #2563eb; transform: {xf}; transition: {tr}; }}
            </style></head><body>
            <svg width="80" height="60" viewBox="{vb}">
              <defs><rect width="80" height="60" fill="#000"/></defs>
              <rect x="2" y="2" width="{w}" height="{h}" fill="#16a34a" />
              <circle cx="30" cy="20" r="10" fill="#ef4444" />
              <polygon points="0,0 20,0 10,{h}" fill="#f59e0b" />
              <path d="{d_attr}{seg_flood}" fill="#0ea5e9" stroke="#111827" stroke-width="2" />
            </svg>
            {extra_svgs}
            <div id="xf" data-iter="{iter}" data-camel-key="v{iter}"><span>A</span><span>B</span></div>
            <script>
              const el = document.getElementById("xf");
              const r = el.getBoundingClientRect();
              el.dataset.rectW = String(r.width);
              el.dataset.childCount = String(el.children.length);
              try {{
                for (let i = 0; i < {store_iters}; i++) {{
                  localStorage.setItem("k" + i, "val-" + i);
                  sessionStorage.setItem("s" + i, "sv-" + i);
                }}
              }} catch (e) {{}}
              localStorage.key(-1);
              localStorage.removeItem("k0");
              if ({clear_flag}) {{ sessionStorage.clear(); }}
            </script>
            </body></html>"##,
            store_iters = if iter % 9 == 0 { 40 } else { 3 },
            clear_flag = if iter % 2 == 0 { "true" } else { "false" },
        );

        let _ = render_html_to_png(&html, &opts);

        if iter % 4 == 0 {
            let mut session = NavigatorSession::new(opts);
            if session.load_html_with_images(&html, HashMap::new()).is_ok() {
                let next_w = (rng.next_u64() % 160) + 10;
                let _ = session.eval_script(&format!(
                    "const e = document.getElementById('xf'); e.style.width = '{next_w}px'; e.style.opacity = '0.4'; e.style.transform = 'translate(5px, 5px) scale(1.2)';"
                ));
                let _ = session.tick_timers(25);
                let _ = session.tick_timers(80);
            }
        }
    }
}

#[test]
fn fuzz_keyframes_shadows_url_history_and_mutation_observer_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_m10_keyframes_shadows_dom");
    let limits = ResourceLimits::strict_for_tests();
    let mut rng = XorShift64::new(FIXED_SEED ^ 0x1010_4B46_5348_0010);
    let opts = RenderOptions {
        width: 240,
        height: 180,
        limits,
    };
    let media = MediaContext::new(240, 180);

    let keyframe_snippets = [
        "@keyframes a { 0% { opacity: 0; } 100% { opacity: 1; } }",
        "@keyframes a { from { width: 10px; transform: translate(5px, 5px); } 50% { width: 99999px; } to { width: 40px; } }",
        "@keyframes bad { -50% { color: #123456; } 150% { width: -10px; } nan% { opacity: inf; } }",
        "@keyframes empty { }",
        "@keyframes",
    ];
    let box_shadows = [
        "10px 10px 0 4px #1d4ed8",
        "-20px -20px 99999px 999px rgba(0,0,0,0.5)",
        "0 4px 12px #000000, inset 2px 2px 4px #ffffff",
        "none",
        "bad shadow 10px garbage(",
    ];
    let text_shadows = [
        "2px 2px 0 #dc2626",
        "10px -10px 5000px #2563eb",
        "none",
        "invalid text shadow (",
    ];
    let url_inputs = [
        "https://example.com:8443/path?a=1&b=2#top",
        "not a valid url ::::////",
        "javascript:alert(1)",
        "https://user:pass@evil.example/../../../etc/passwd",
        "",
    ];

    let mut window = HeadlessWindow::new(WindowConfig {
        title: "Fuzz M10".to_string(),
        width: 240,
        height: 180,
        limits,
    })
    .expect("headless window");

    for iter in 0..ITERATIONS {
        let kf = keyframe_snippets[rng.next_usize(keyframe_snippets.len())];
        let bsh = box_shadows[rng.next_usize(box_shadows.len())];
        let tsh = text_shadows[rng.next_usize(text_shadows.len())];
        let url_str = url_inputs[rng.next_usize(url_inputs.len())];
        let dir = ["normal", "reverse", "alternate", "bogus"][rng.next_usize(4)];
        let dur_ms = rng.next_u64() % 200;
        let iters = if iter % 3 == 0 { "infinite" } else { "2" };

        let extra_stops = if iter % 17 == 0 {
            let mut stops = String::new();
            for s in 0..48 {
                stops.push_str(&format!("{}% {{ opacity: 0.5; }} ", (s * 2) % 101));
            }
            format!("@keyframes many {{ {stops} }}")
        } else {
            String::new()
        };

        let css = format!(
            "{kf}\n{extra_stops}\n\
             #box {{ width: 60px; height: 30px; background: #2563eb; box-shadow: {bsh}; text-shadow: {tsh}; animation: a {dur_ms}ms {iters} {dir}; }}"
        );
        let _ = parse_stylesheet_with_media(&css, &media, &limits);
        let _ = parse_inline_declarations(&css, &limits);

        let mut raw_url_bytes = rng.mutate_bytes(url_str.as_bytes(), 160);
        for b in &mut raw_url_bytes {
            if *b == b'"' || *b == b'\\' || *b < 0x20 {
                *b = b'x';
            }
        }
        let fuzzed_url = String::from_utf8_lossy(&raw_url_bytes);

        let recursive_mo = if iter % 7 == 0 {
            "const mo = new MutationObserver(() => { t.setAttribute('data-loop', String(Math.random())); }); \
             mo.observe(t, { attributes: true, childList: true }); \
             t.setAttribute('data-loop', '0');"
        } else {
            "const mo = new MutationObserver((recs) => { if (recs.length > 0) { t.classList.add('seen'); } }); \
             mo.observe(t, { attributes: true, childList: true }); \
             t.setAttribute('data-k', '1'); \
             mo.takeRecords(); \
             t.appendChild(document.createElement('span')); \
             mo.disconnect();"
        };

        let html = format!(
            r##"<!doctype html><html><head><style>
            body {{ margin: 0; }}
            {css}
            </style></head><body>
            <div id="box">Fuzz</div>
            <div id="t"></div>
            <script>
              const t = document.getElementById("t");
              try {{
                const u = new URL("{fuzzed_url}");
                u.searchParams.set("k", "v");
                u.searchParams.append("k", "w");
                u.searchParams.delete("missing");
                u.searchParams.toString();
              }} catch (e) {{}}
              try {{
                history.pushState({{ iter: {iter} }}, "", "/fuzz-{iter}?q=1#h");
                history.replaceState({{ iter: {iter} }}, "", "https://cross.invalid/pwn");
              }} catch (e) {{}}
              try {{
                history.back();
                history.forward();
              }} catch (e) {{}}
              try {{
                {recursive_mo}
              }} catch (e) {{}}
            </script>
            </body></html>"##
        );

        let _ = render_html_to_png(&html, &opts);

        if iter % 5 == 0 {
            let mut session = NavigatorSession::new(opts);
            if session.load_html_with_images(&html, HashMap::new()).is_ok() {
                let _ = session.tick_timers(16);
                let _ = session.drive_window(&mut window);
                let _ = session
                    .eval_script("try { history.pushState(null, '', '/next'); } catch (e) {}");
                let _ = session.tick_timers(64);
            }
        }
    }
}

#[test]
fn fuzz_m11_async_microtasks_cors_font_face_and_pseudos_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_m11_live_web");
    let limits = ResourceLimits {
        max_microtasks: 16,
        max_web_fonts: 2,
        max_external_scripts: 2,
        ..ResourceLimits::strict_for_tests()
    };
    let media = MediaContext::new(240, 180);
    let mut rng = XorShift64::new(FIXED_SEED ^ 0x0011_C0D5_F00D_BEEF);
    let opts = RenderOptions {
        width: 240,
        height: 180,
        limits,
    };

    let pseudo_snippets = [
        ".card::before { content: \"[\"; color: #dc2626; }",
        ".card::after { content: \"]\"; display: block; width: 40px; height: 10px; background: #16a34a; }",
        ".card:active { background-color: #2563eb; transform: scale(0.98); }",
        "@font-face { font-family: \"FuzzyFont\"; src: url(\"data:font/ttf;base64,AAEAAA==\"); }",
        "@font-face { font-family: \"Bad\"; src: url(\"javascript:alert(1)\"); }",
    ];

    for iter in 0..ITERATIONS {
        let p0 = pseudo_snippets[rng.next_usize(pseudo_snippets.len())];
        let p1 = pseudo_snippets[rng.next_usize(pseudo_snippets.len())];
        let mut raw_b64 = rng.mutate_bytes(b"AAEAAA==", 48);
        for b in &mut raw_b64 {
            if *b == b'"' || *b == b'<' || *b < 0x20 {
                *b = b'A';
            }
        }
        let fuzz_b64 = String::from_utf8_lossy(&raw_b64);
        let css = format!(
            "{p0}\n{p1}\n@font-face {{ font-family: \"R\"; src: url(\"data:font/ttf;base64,{fuzz_b64}\"); }}\n.card {{ font-family: \"R\"; }}"
        );
        let _ = parse_stylesheet_with_media(&css, &media, &limits);
        let _ = parse_inline_declarations(&css, &limits);

        let throw_stmt = if iter % 3 == 0 {
            "throw new Error('fuzz');"
        } else {
            ""
        };
        let html = format!(
            r#"<!doctype html><html><head><style>{css}</style></head>
            <body>
              <div class="card">Item</div>
              <script src="/fuzz-{iter}.js"></script>
              <script>
                async function fuzzRun() {{
                  try {{
                    {throw_stmt}
                    const p = Promise.resolve({iter});
                    for (let i = 0; i < 8; i++) {{
                      await p.then((x) => x + i);
                    }}
                  }} catch (e) {{
                    return e.message;
                  }} finally {{
                    document.querySelector(".card").classList.toggle("seen");
                  }}
                }}
                fuzzRun();
              </script>
            </body></html>"#
        );

        let _ = render_html_to_png(&html, &opts);
        if iter % 8 == 0 {
            let mut session = NavigatorSession::new(opts);
            if session.load_html_with_images(&html, HashMap::new()).is_ok() {
                let mut window = HeadlessWindow::new(WindowConfig {
                    title: "m11-fuzz".to_owned(),
                    width: 240,
                    height: 180,
                    limits,
                })
                .expect("headless window");
                window.push_event(WindowEvent::MouseDown {
                    x: 10.0,
                    y: 10.0,
                    button: MouseButton::Left,
                });
                window.push_event(WindowEvent::MouseUp {
                    x: 10.0,
                    y: 10.0,
                    button: MouseButton::Left,
                });
                let _ = session.drive_window(&mut window);
            }
        }
    }
}

#[test]
fn fuzz_m12_http_cookies_cache_modern_js_and_selectors_smoke() {
    let _log_scope = ScopedThreadLogDir::new_temp("fuzz_smoke_m12_modern_apps");
    let limits = ResourceLimits {
        max_cookies_per_origin: 4,
        max_cookie_bytes: 128,
        max_http_cache_entries: 4,
        max_http_cache_bytes: 512,
        max_selector_nesting_depth: 4,
        ..ResourceLimits::strict_for_tests()
    };
    let media = MediaContext::new(240, 180);
    let mut rng = XorShift64::new(FIXED_SEED ^ 0x0012_A995_C00C_1E50);
    let opts = RenderOptions {
        width: 240,
        height: 180,
        limits,
    };

    let selector_snippets = [
        "div:not(.a):is(.b, .c):nth-child(2n+1) { background-color: #16a34a; }",
        "div:is(:not(:is(:not(:is(.deep))))) { color: #dc2626; }",
        "div:nth-child(even) { background: radial-gradient(circle, #ef4444, #3b82f6, #16a34a); }",
        "div:nth-child(bogus) { background: radial-gradient(circle at 99999px, #000); }",
        "svg, img { object-fit: cover; }",
    ];
    let cookie_snippets = [
        "sid=abc; HttpOnly; SameSite=Strict; Path=/",
        "bad=; Max-Age=-100; Domain=evil.invalid",
        "x=1; Secure; SameSite=None",
        "no_equals_sign",
        ";;;=;;",
    ];
    let cache_snippets = [
        "HTTP/1.1 200 OK\r\nCache-Control: max-age=60\r\nETag: \"v1\"\r\nContent-Length: 4\r\n\r\nbody",
        "HTTP/1.1 304 Not Modified\r\nETag: \"v1\"\r\nCache-Control: max-age=30\r\n\r\n",
        "HTTP/1.1 200 OK\r\nCache-Control: no-store, max-age=999\r\nSet-Cookie: a=1; HttpOnly\r\nContent-Length: 2\r\n\r\nhi",
        "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: PUT\r\n\r\n",
    ];
    let base_url = ParsedUrl::parse("http://127.0.0.1:8080/app/index.html", &limits).expect("url");
    let mut jar = CookieJar::new();
    let mut cache = HttpCache::new();

    for iter in 0..ITERATIONS {
        let s0 = selector_snippets[rng.next_usize(selector_snippets.len())];
        let s1 = selector_snippets[rng.next_usize(selector_snippets.len())];
        let mut grad_stops = String::new();
        if iter % 13 == 0 {
            for k in 0..24 {
                grad_stops.push_str(&format!(", #{:02x}{:02x}{:02x}", (k * 10) % 255, 80, 160));
            }
        }
        let css = format!(
            "{s0}\n{s1}\n.grad {{ width: 80px; height: 40px; background: radial-gradient(circle, #112233{grad_stops}); }}"
        );
        let _ = parse_stylesheet_with_media(&css, &media, &limits);
        let _ = parse_inline_declarations(&css, &limits);

        // Fuzz CookieJar & HttpCache & CORS preflight under strict limits.
        let c_seed = cookie_snippets[rng.next_usize(cookie_snippets.len())];
        let c_mut = rng.mutate_bytes(c_seed.as_bytes(), 192);
        let c_str = String::from_utf8_lossy(&c_mut);
        let now_ms = 1_000_000_u64.saturating_add((iter as u64) * 500);
        let _ = jar.set_cookie_header(&base_url, &c_str, now_ms, &limits);
        let _ = jar.set_document_cookie(&base_url, &c_str, now_ms, &limits);
        let _ = jar.document_cookie_string(&base_url, now_ms);
        let _ = jar.request_cookie_header(&base_url, iter % 2 == 0, now_ms);

        let raw_http = cache_snippets[rng.next_usize(cache_snippets.len())];
        let mut http_bytes = rng.mutate_bytes(raw_http.as_bytes(), 768);
        if iter % 11 == 0 {
            http_bytes.extend_from_slice(&vec![b'Z'; 700]);
        }
        if let Ok(resp) = parse_http_response_bytes(&http_bytes, base_url.clone(), &limits) {
            let _ = cache.store(base_url.as_str(), resp.clone(), now_ms, &limits);
            let _ = cache.lookup_fresh(base_url.as_str(), now_ms);
            let _ = cache.etag_for(base_url.as_str());
            let _ = cache.revalidate_not_modified(base_url.as_str(), &resp, now_ms, &limits);
            let _ = validate_cors_preflight(
                "http://127.0.0.1:8080",
                HttpMethod::Put,
                &[("X-Custom".to_string(), "1".to_string())],
                &resp,
            );
        }
        let _ =
            requires_cors_preflight(HttpMethod::Put, &[("X-Fuzz".to_string(), "1".to_string())]);

        let mut raw_inner = rng.mutate_bytes(b"<div>ok</div><script>throw 1;</script>", 64);
        for b in &mut raw_inner {
            if *b == b'\'' || *b == b'\\' || *b < 0x20 {
                *b = b'x';
            }
        }
        let safe_inner = String::from_utf8_lossy(&raw_inner);
        let html = format!(
            r##"<!doctype html><html><head><style>
              body {{ margin: 0; }}
              {css}
            </style></head><body>
              <div class="grad"></div>
              <input type="radio" name="rg" value="1" checked>
              <input type="radio" name="rg" value="2">
              <select id="s"><option value="a">A</option><option value="b" selected>B</option></select>
              <div id="h"></div>
              <script>
                class F {{ constructor(v) {{ this.v = v; }} }}
                class G extends F {{ constructor(v) {{ super(v + 1); }} }}
                try {{
                  const g = new G({iter});
                  const {{ v }} = g;
                  const [x, ...y] = [v, 2, 3];
                  const mp = new Map(); mp.set("x", x);
                  const st = new Set(y);
                  switch (st.size) {{ case 2: break; default: break; }}
                  const h = document.getElementById("h");
                  h.innerHTML = '{safe_inner}';
                  h.addEventListener("ev", (e) => e.detail);
                  h.dispatchEvent(new CustomEvent("ev", {{ detail: {{ v }}, bubbles: true }}));
                  document.cookie = "f={iter}; path=/";
                  const ac = new AbortController();
                  ac.abort();
                }} catch (e) {{}}
              </script>
            </body></html>"##
        );

        let _ = render_html_to_png(&html, &opts);
        if iter % 12 == 0 {
            let mut session = NavigatorSession::new(opts);
            if session.load_html_with_images(&html, HashMap::new()).is_ok() {
                let mut window = HeadlessWindow::new(WindowConfig {
                    title: "m12-fuzz".to_owned(),
                    width: 240,
                    height: 180,
                    limits,
                })
                .expect("headless window");
                window.push_events([
                    WindowEvent::KeyDown {
                        key: KeyCode::Tab,
                        alt: false,
                    },
                    WindowEvent::KeyDown {
                        key: KeyCode::Tab,
                        alt: false,
                    },
                    WindowEvent::KeyDown {
                        key: KeyCode::Space,
                        alt: false,
                    },
                    WindowEvent::KeyDown {
                        key: KeyCode::Tab,
                        alt: false,
                    },
                    WindowEvent::KeyDown {
                        key: KeyCode::Down,
                        alt: false,
                    },
                    WindowEvent::KeyDown {
                        key: KeyCode::Up,
                        alt: false,
                    },
                ]);
                let _ = session.drive_window(&mut window);
            }
        }
    }
}
