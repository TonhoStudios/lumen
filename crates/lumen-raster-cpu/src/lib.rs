#![forbid(unsafe_code)]

//! Deterministic CPU 2D RGBA8 rasterizer and pure-Rust PNG encoder for Lumen.

pub mod compositor;
pub mod png;
pub mod raster;

pub use compositor::{CompositorStats, TileCompositor, TILE_SIZE};
pub use png::{decode_png_basic, encode_png};
pub use raster::CpuRasterizer;

#[cfg(test)]
mod tests {
    use lumen_display::{
        BorderRadii, BorderWidths, Color, DisplayItem, DisplayList, Framebuffer, PaintBackend,
        PositionedGlyph, Rect,
    };
    use lumen_error::{ErrorTier, ScopedThreadLogDir};
    use lumen_limits::ResourceLimits;

    use super::*;

    #[test]
    fn fill_rect_clip_and_opacity_stack() {
        let limits = ResourceLimits::strict_for_tests();
        let mut list = DisplayList::new(20, 20, Color::WHITE);

        list.push_item(
            DisplayItem::PushClip {
                rect: Rect::new(2.0, 2.0, 10.0, 10.0),
                radii: BorderRadii::ZERO,
            },
            &limits,
        )
        .unwrap();
        list.push_item(DisplayItem::PushOpacity { opacity: 0.5 }, &limits)
            .unwrap();
        // Extends outside clip [2..12, 2..12]; only clipped interior should be blended.
        list.push_item(
            DisplayItem::FillRect {
                rect: Rect::new(0.0, 0.0, 20.0, 20.0),
                color: Color::rgba(200, 0, 0, 255),
                radii: BorderRadii::ZERO,
            },
            &limits,
        )
        .unwrap();
        list.push_item(DisplayItem::PopOpacity, &limits).unwrap();
        list.push_item(DisplayItem::PopClip, &limits).unwrap();

        let mut rasterizer = CpuRasterizer::new();
        let fb = rasterizer.paint(&list, &limits).unwrap();

        // Outside clip remains pure white.
        assert_eq!(fb.pixel(1, 1), Some([255, 255, 255, 255]));
        assert_eq!(fb.pixel(12, 5), Some([255, 255, 255, 255]));
        // Inside clip is 50% red over white: R = 200*0.5 + 255*0.5 = 228, G/B = 128.
        assert_eq!(fb.pixel(5, 5), Some([228, 128, 128, 255]));
    }

    #[test]
    fn rounded_rect_and_rounded_clip_produce_antialiased_corners() {
        let limits = ResourceLimits::strict_for_tests();
        let mut list = DisplayList::new(24, 24, Color::BLACK);

        list.push_item(
            DisplayItem::PushClip {
                rect: Rect::new(2.0, 2.0, 20.0, 20.0),
                radii: BorderRadii::uniform(6.0),
            },
            &limits,
        )
        .unwrap();
        list.push_item(
            DisplayItem::FillRect {
                rect: Rect::new(2.0, 2.0, 20.0, 20.0),
                color: Color::WHITE,
                radii: BorderRadii::uniform(6.0),
            },
            &limits,
        )
        .unwrap();
        list.push_item(DisplayItem::PopClip, &limits).unwrap();

        let mut rasterizer = CpuRasterizer::new();
        let fb = rasterizer.paint(&list, &limits).unwrap();

        // Outer corner pixel inside bounding box but outside rounded radius stays black.
        assert_eq!(fb.pixel(2, 2), Some([0, 0, 0, 255]));
        // Center is fully white.
        assert_eq!(fb.pixel(12, 12), Some([255, 255, 255, 255]));
        // Transition pixel along top-left arc has intermediate gray anti-aliasing.
        let arc = fb.pixel(4, 3).unwrap();
        assert!(arc[0] > 0 && arc[0] < 255);
    }

    #[test]
    fn stroke_border_draws_edges_and_rounded_corners_leaving_interior_clear() {
        let limits = ResourceLimits::strict_for_tests();
        let mut list = DisplayList::new(20, 20, Color::WHITE);

        list.push_item(
            DisplayItem::StrokeBorder {
                rect: Rect::new(2.0, 2.0, 16.0, 16.0),
                widths: BorderWidths::uniform(2.0),
                color: Color::rgba(0, 0, 255, 255),
                radii: BorderRadii::ZERO,
            },
            &limits,
        )
        .unwrap();

        list.push_item(
            DisplayItem::StrokeBorder {
                rect: Rect::new(4.0, 4.0, 12.0, 12.0),
                widths: BorderWidths::uniform(2.0),
                color: Color::rgba(0, 200, 0, 255),
                radii: BorderRadii::uniform(4.0),
            },
            &limits,
        )
        .unwrap();

        let mut rasterizer = CpuRasterizer::new();
        let fb = rasterizer.paint(&list, &limits).unwrap();

        // Outer blue border pixel at (2, 2).
        assert_eq!(fb.pixel(2, 2), Some([0, 0, 255, 255]));
        // Inner rounded green border along top edge at (10, 4).
        assert_eq!(fb.pixel(10, 4), Some([0, 200, 0, 255]));
        // Center stays untouched white.
        assert_eq!(fb.pixel(10, 10), Some([255, 255, 255, 255]));
        // Outer corner of inner rounded border at (4, 4) was NOT overwritten by green.
        assert_eq!(fb.pixel(4, 4), Some([255, 255, 255, 255]));
    }

    #[test]
    fn draw_glyph_run_positions_by_bearings_respects_clip_and_validates_bounds() {
        let _scope = ScopedThreadLogDir::new_temp("raster_glyph");
        let limits = ResourceLimits::strict_for_tests();
        let mut list = DisplayList::new(20, 20, Color::WHITE);

        let idx = list
            .push_glyph(
                PositionedGlyph {
                    glyph_id: 1,
                    codepoint: 'T',
                    x: 5.0,
                    y: 12.0,
                    font_size_px: 12.0,
                    width: 2,
                    height: 2,
                    bearing_x: 1,
                    bearing_y: 4,
                    // Origin = (5 + 1, 12 - 4) = (6, 8) -> covers (6..8, 8..10)
                    coverage: vec![255, 128, 0, 255],
                },
                &limits,
            )
            .unwrap();

        list.push_item(
            DisplayItem::PushClip {
                rect: Rect::new(6.0, 8.0, 2.0, 1.0),
                radii: BorderRadii::ZERO,
            },
            &limits,
        )
        .unwrap();
        list.push_item(
            DisplayItem::DrawGlyphRun {
                glyph_start: idx,
                glyph_count: 1,
                color: Color::BLACK,
            },
            &limits,
        )
        .unwrap();
        list.push_item(DisplayItem::PopClip, &limits).unwrap();

        let mut rasterizer = CpuRasterizer::new();
        let fb = rasterizer.paint(&list, &limits).unwrap();

        assert_eq!(fb.pixel(6, 8), Some([0, 0, 0, 255]));
        let half = fb.pixel(7, 8).unwrap();
        assert!(half[0] > 100 && half[0] < 150);
        // Row y=9 was clipped out so it stays white.
        assert_eq!(fb.pixel(7, 9), Some([255, 255, 255, 255]));

        // Out-of-bounds glyph run must log ErrorTier::Medium and return Err.
        let mut bad_list = DisplayList::new(10, 10, Color::WHITE);
        bad_list
            .push_item(
                DisplayItem::DrawGlyphRun {
                    glyph_start: 0,
                    glyph_count: 1,
                    color: Color::BLACK,
                },
                &limits,
            )
            .unwrap();
        let err = rasterizer.paint(&bad_list, &limits).unwrap_err();
        assert_eq!(err.tier, ErrorTier::Medium);
    }

    #[test]
    fn draw_image_and_stack_limit_errors() {
        let _scope = ScopedThreadLogDir::new_temp("raster_limits");
        let limits = ResourceLimits {
            max_clip_stack_depth: 1,
            max_opacity_stack_depth: 1,
            ..ResourceLimits::strict_for_tests()
        };

        let mut list = DisplayList::new(4, 4, Color::TRANSPARENT);
        list.push_item(
            DisplayItem::DrawImage {
                rect: Rect::new(0.0, 0.0, 4.0, 4.0),
                width: 2,
                height: 2,
                rgba_pixels: vec![
                    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
                ]
                .into(),
            },
            &limits,
        )
        .unwrap();
        let mut rasterizer = CpuRasterizer::new();
        let fb = rasterizer.paint(&list, &limits).unwrap();
        assert_eq!(fb.pixel(0, 0), Some([255, 0, 0, 255]));
        assert_eq!(fb.pixel(3, 3), Some([255, 255, 255, 255]));

        let mut deep_clip = DisplayList::new(4, 4, Color::BLACK);
        deep_clip
            .push_item(
                DisplayItem::PushClip {
                    rect: Rect::new(0.0, 0.0, 4.0, 4.0),
                    radii: BorderRadii::ZERO,
                },
                &limits,
            )
            .unwrap();
        deep_clip
            .push_item(
                DisplayItem::PushClip {
                    rect: Rect::new(0.0, 0.0, 4.0, 4.0),
                    radii: BorderRadii::ZERO,
                },
                &limits,
            )
            .unwrap();
        let clip_err = rasterizer.paint(&deep_clip, &limits).unwrap_err();
        assert_eq!(clip_err.tier, ErrorTier::Medium);
    }

    #[test]
    fn png_encode_decode_roundtrip_and_multiblock_validation() {
        let _scope = ScopedThreadLogDir::new_temp("raster_png");
        let limits = ResourceLimits::strict_for_tests();

        // 200x100 framebuffer has raw size 200*100*4 + 100 = 80,100 bytes (> 65,535 stored block limit),
        // exercising multi-block DEFLATE encoding and decoding.
        let mut fb =
            Framebuffer::new_rgba8(200, 100, Color::rgba(12, 34, 56, 255), &limits).unwrap();
        fb.pixels[0..4].copy_from_slice(&[255, 128, 64, 200]);

        let png_bytes = encode_png(&fb).expect("encode multi-block png");
        assert_eq!(&png_bytes[0..8], b"\x89PNG\r\n\x1a\n");
        let decoded = decode_png_basic(&png_bytes, &limits).expect("decode multi-block png");
        assert_eq!(decoded, fb);

        // Corrupt a byte inside IDAT and verify CRC check rejects it.
        let mut bad_crc = png_bytes.clone();
        let mid = bad_crc.len() / 2;
        bad_crc[mid] ^= 0xFF;
        let err = decode_png_basic(&bad_crc, &limits).unwrap_err();
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.code, "PNG_BAD_CRC");
    }

    #[test]
    fn png_decoder_supports_all_five_png_scanline_filters() {
        let limits = ResourceLimits::strict_for_tests();
        // 2x2 RGBA pixels:
        // row 0: [10, 20, 30, 255], [25, 45, 70, 255]
        // row 1: [40, 60, 80, 255], [90, 110, 130, 255]
        let expected = Framebuffer {
            width: 2,
            height: 2,
            pixels: vec![
                10, 20, 30, 255, 25, 45, 70, 255, 40, 60, 80, 255, 90, 110, 130, 255,
            ],
        };

        // Build filtered scanlines using Sub (1) on row 0 and Paeth (4) on row 1,
        // and also test Up (2) + Average (3).
        let raw_sub_paeth = vec![
            1, 10, 20, 30, 255, 15, 25, 40, 0, // Sub: [25-10, 45-20, 70-30, 255-255]
            4, 30, 40, 50, 0, 50, 50, 50, 0, // Paeth row 1
        ];
        let png_a = build_test_png_from_raw(2, 2, &raw_sub_paeth);
        assert_eq!(decode_png_basic(&png_a, &limits).unwrap(), expected);

        let raw_up_avg = vec![
            0, 10, 20, 30, 255, 25, 45, 70, 255, // None on row 0
            2, 30, 40, 50, 0, 65, 65, 60, 0, // Up on row 1
        ];
        let png_b = build_test_png_from_raw(2, 2, &raw_up_avg);
        assert_eq!(decode_png_basic(&png_b, &limits).unwrap(), expected);

        // Average (3) on row 1:
        // col 0: a=0, b=[10,20,30,255] -> avg=[5,10,15,127] -> diff=[35,50,65,128]
        // col 1: a=[40,60,80,255], b=[25,45,70,255] -> avg=[32,52,75,255] -> diff=[58,58,55,0]
        let raw_avg = vec![
            0, 10, 20, 30, 255, 25, 45, 70, 255, 3, 35, 50, 65, 128, 58, 58, 55, 0,
        ];
        let png_c = build_test_png_from_raw(2, 2, &raw_avg);
        assert_eq!(decode_png_basic(&png_c, &limits).unwrap(), expected);
    }

    #[test]
    fn nested_clips_nested_opacity_and_asymmetric_rounded_border() {
        let _scope = ScopedThreadLogDir::new_temp("raster_nested");
        let limits = ResourceLimits::strict_for_tests();
        let mut list = DisplayList::new(24, 24, Color::WHITE);

        // Intersect [2..16, 2..16] with [6..20, 6..20] -> [6..16, 6..16].
        list.push_item(
            DisplayItem::PushClip {
                rect: Rect::new(2.0, 2.0, 14.0, 14.0),
                radii: BorderRadii::ZERO,
            },
            &limits,
        )
        .unwrap();
        list.push_item(
            DisplayItem::PushClip {
                rect: Rect::new(6.0, 6.0, 14.0, 14.0),
                radii: BorderRadii::ZERO,
            },
            &limits,
        )
        .unwrap();
        // Nested opacity: 0.5 * 0.5 = 0.25.
        list.push_item(DisplayItem::PushOpacity { opacity: 0.5 }, &limits)
            .unwrap();
        list.push_item(DisplayItem::PushOpacity { opacity: 0.5 }, &limits)
            .unwrap();
        list.push_item(
            DisplayItem::FillRect {
                rect: Rect::new(0.0, 0.0, 24.0, 24.0),
                color: Color::rgba(0, 0, 0, 255),
                radii: BorderRadii::ZERO,
            },
            &limits,
        )
        .unwrap();
        list.push_item(DisplayItem::PopOpacity, &limits).unwrap();
        list.push_item(DisplayItem::PopOpacity, &limits).unwrap();
        list.push_item(DisplayItem::PopClip, &limits).unwrap();
        list.push_item(DisplayItem::PopClip, &limits).unwrap();

        // Asymmetric rounded border outside the clip.
        list.push_item(
            DisplayItem::StrokeBorder {
                rect: Rect::new(16.0, 2.0, 6.0, 6.0),
                widths: BorderWidths {
                    top: 2.0,
                    right: 1.0,
                    bottom: 1.0,
                    left: 2.0,
                },
                color: Color::rgba(255, 0, 0, 255),
                radii: BorderRadii::uniform(2.0),
            },
            &limits,
        )
        .unwrap();

        let mut rasterizer = CpuRasterizer::new();
        let fb = rasterizer.paint(&list, &limits).unwrap();

        // Inside first clip only (4, 4) remains white; inside intersection (10, 10) is 25% black over white = 191.
        assert_eq!(fb.pixel(4, 4), Some([255, 255, 255, 255]));
        assert_eq!(fb.pixel(18, 18), Some([255, 255, 255, 255]));
        assert_eq!(fb.pixel(10, 10), Some([191, 191, 191, 255]));
        // Top edge of asymmetric border (19, 2) is red, interior (19, 5) is white.
        assert_eq!(fb.pixel(19, 2), Some([255, 0, 0, 255]));
        assert_eq!(fb.pixel(19, 5), Some([255, 255, 255, 255]));
    }

    fn build_test_png_from_raw(width: u32, height: u32, raw: &[u8]) -> Vec<u8> {
        // Re-use encode_png's helpers via CRC/Adler in test:
        fn test_crc32(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
            let mut crc = !0u32;
            for &b in chunk_type.iter().chain(data.iter()) {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
            }
            !crc
        }

        fn test_adler32(data: &[u8]) -> u32 {
            let mut s1 = 1u32;
            let mut s2 = 0u32;
            for &b in data {
                s1 = (s1 + u32::from(b)) % 65_521;
                s2 = (s2 + s1) % 65_521;
            }
            (s2 << 16) | s1
        }

        fn push_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(&kind);
            out.extend_from_slice(data);
            out.extend_from_slice(&test_crc32(&kind, data).to_be_bytes());
        }

        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 6;

        let mut zlib = Vec::new();
        zlib.push(0x78);
        zlib.push(0x01);
        zlib.push(0x01);
        let len = raw.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(raw);
        zlib.extend_from_slice(&test_adler32(raw).to_be_bytes());

        let mut out = Vec::new();
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        push_chunk(&mut out, *b"IHDR", &ihdr);
        push_chunk(&mut out, *b"IDAT", &zlib);
        push_chunk(&mut out, *b"IEND", &[]);
        out
    }
}
