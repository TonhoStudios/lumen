#![forbid(unsafe_code)]

//! Flat, serializable DisplayList and PaintBackend contract for Lumen.

pub mod codec;
pub mod types;

pub use types::{
    BorderRadii, BorderWidths, Color, DisplayItem, DisplayList, Framebuffer, PaintBackend,
    PositionedGlyph, Rect,
};

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_error::{ErrorTier, ScopedThreadLogDir};
    use lumen_limits::ResourceLimits;

    #[test]
    fn display_list_roundtrip_all_variants() {
        let limits = ResourceLimits::strict_for_tests();
        let mut list = DisplayList::new(320, 240, Color::WHITE);

        let glyph_idx = list
            .push_glyph(
                PositionedGlyph {
                    glyph_id: 42,
                    codepoint: 'A',
                    x: 12.5,
                    y: 28.0,
                    font_size_px: 16.0,
                    width: 2,
                    height: 2,
                    bearing_x: 1,
                    bearing_y: 12,
                    coverage: vec![0, 128, 200, 255],
                },
                &limits,
            )
            .expect("push glyph");
        assert_eq!(glyph_idx, 0);

        list.push_item(
            DisplayItem::PushClip {
                rect: Rect::new(4.0, 4.0, 100.0, 100.0),
                radii: BorderRadii::uniform(8.0),
            },
            &limits,
        )
        .expect("push clip");
        list.push_item(DisplayItem::PushOpacity { opacity: 0.75 }, &limits)
            .expect("push opacity");
        list.push_item(
            DisplayItem::FillRect {
                rect: Rect::new(10.0, 10.0, 50.0, 30.0),
                color: Color::rgba(20, 140, 220, 255),
                radii: BorderRadii {
                    top_left: 4.0,
                    top_right: 6.0,
                    bottom_right: 8.0,
                    bottom_left: 2.0,
                },
            },
            &limits,
        )
        .expect("fill rect");
        list.push_item(
            DisplayItem::StrokeBorder {
                rect: Rect::new(10.0, 10.0, 50.0, 30.0),
                widths: BorderWidths {
                    top: 1.0,
                    right: 2.0,
                    bottom: 3.0,
                    left: 4.0,
                },
                color: Color::BLACK,
                radii: BorderRadii::uniform(4.0),
            },
            &limits,
        )
        .expect("stroke border");
        list.push_item(
            DisplayItem::DrawGlyphRun {
                glyph_start: 0,
                glyph_count: 1,
                color: Color::BLACK,
            },
            &limits,
        )
        .expect("draw glyph run");
        list.push_item(
            DisplayItem::DrawImage {
                rect: Rect::new(70.0, 10.0, 2.0, 2.0),
                width: 2,
                height: 2,
                rgba_pixels: vec![
                    255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128,
                ],
            },
            &limits,
        )
        .expect("draw image");
        list.push_item(DisplayItem::PopOpacity, &limits)
            .expect("pop opacity");
        list.push_item(DisplayItem::PopClip, &limits)
            .expect("pop clip");

        let encoded = list.encode_binary(&limits).expect("encode binary");
        assert_eq!(&encoded[..4], b"LDIS");
        let decoded = DisplayList::decode_binary(&encoded, &limits).expect("decode binary");
        assert_eq!(list, decoded);
    }

    #[test]
    fn enforces_item_glyph_and_frame_limits_with_medium_logs() {
        let scope = ScopedThreadLogDir::new_temp("display_limits");
        let limits = ResourceLimits {
            max_display_items: 1,
            max_positioned_glyphs: 1,
            max_ipc_frame_bytes: 64,
            ..ResourceLimits::strict_for_tests()
        };

        let mut list = DisplayList::new(10, 10, Color::BLACK);
        list.push_item(DisplayItem::PopClip, &limits).unwrap();
        let err_item = list.push_item(DisplayItem::PopClip, &limits).unwrap_err();
        assert_eq!(err_item.tier, ErrorTier::Medium);

        list.push_glyph(
            PositionedGlyph {
                glyph_id: 1,
                codepoint: 'x',
                x: 0.0,
                y: 0.0,
                font_size_px: 12.0,
                width: 1,
                height: 1,
                bearing_x: 0,
                bearing_y: 1,
                coverage: vec![255],
            },
            &limits,
        )
        .unwrap();
        let err_glyph = list
            .push_glyph(
                PositionedGlyph {
                    glyph_id: 2,
                    codepoint: 'y',
                    x: 0.0,
                    y: 0.0,
                    font_size_px: 12.0,
                    width: 1,
                    height: 1,
                    bearing_x: 0,
                    bearing_y: 1,
                    coverage: vec![255],
                },
                &limits,
            )
            .unwrap_err();
        assert_eq!(err_glyph.tier, ErrorTier::Medium);

        let err_frame = list.encode_binary(&limits).unwrap_err();
        assert_eq!(err_frame.tier, ErrorTier::Medium);

        let log = std::fs::read_to_string(scope.path().join("medium.jsonl")).unwrap();
        assert!(log.contains("DISPLAY_ITEMS"));
        assert!(log.contains("POSITIONED_GLYPHS"));
        assert!(log.contains("IPC_FRAME_BYTES"));
    }

    #[test]
    fn decode_rejects_corrupt_magic_version_bounds_and_lengths() {
        let _scope = ScopedThreadLogDir::new_temp("display_corrupt");
        let limits = ResourceLimits::strict_for_tests();

        let mut list = DisplayList::new(16, 16, Color::TRANSPARENT);
        list.push_item(DisplayItem::PopClip, &limits).unwrap();
        let valid = list.encode_binary(&limits).unwrap();

        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert!(DisplayList::decode_binary(&bad_magic, &limits).is_err());

        let mut bad_ver = valid.clone();
        bad_ver[4] = 99;
        assert!(DisplayList::decode_binary(&bad_ver, &limits).is_err());

        let truncated = &valid[..valid.len() - 1];
        assert!(DisplayList::decode_binary(truncated, &limits).is_err());

        let mut trailing = valid.clone();
        trailing.push(0);
        assert!(DisplayList::decode_binary(&trailing, &limits).is_err());

        // Malicious inflated item count without enough bytes must fail without OOM.
        let mut inflated_count = valid.clone();
        inflated_count[20..24].copy_from_slice(&500_000u32.to_le_bytes());
        assert!(DisplayList::decode_binary(&inflated_count, &limits).is_err());
    }

    #[test]
    fn rejects_mismatched_image_and_glyph_buffers() {
        let _scope = ScopedThreadLogDir::new_temp("display_buffers");
        let limits = ResourceLimits::strict_for_tests();
        let mut list = DisplayList::new(32, 32, Color::WHITE);

        assert!(list
            .push_item(
                DisplayItem::DrawImage {
                    rect: Rect::new(0.0, 0.0, 2.0, 2.0),
                    width: 2,
                    height: 2,
                    rgba_pixels: vec![0; 12],
                },
                &limits,
            )
            .is_err());

        assert!(list
            .push_glyph(
                PositionedGlyph {
                    glyph_id: 1,
                    codepoint: 'a',
                    x: 0.0,
                    y: 0.0,
                    font_size_px: 12.0,
                    width: 2,
                    height: 2,
                    bearing_x: 0,
                    bearing_y: 0,
                    coverage: vec![0; 3],
                },
                &limits,
            )
            .is_err());

        // Direct construction bypassing push_item/push_glyph must also fail encode_binary.
        list.items.push(DisplayItem::DrawImage {
            rect: Rect::new(0.0, 0.0, 2.0, 2.0),
            width: 2,
            height: 2,
            rgba_pixels: vec![0; 15],
        });
        assert!(list.encode_binary(&limits).is_err());
    }

    #[test]
    fn framebuffer_allocation_and_pixel_lookup() {
        let _scope = ScopedThreadLogDir::new_temp("display_fb");
        let limits = ResourceLimits::strict_for_tests();

        let fb = Framebuffer::new_rgba8(4, 3, Color::rgba(10, 20, 30, 40), &limits).unwrap();
        assert_eq!(fb.pixels.len(), 4 * 3 * 4);
        assert_eq!(fb.pixel(0, 0), Some([10, 20, 30, 40]));
        assert_eq!(fb.pixel(3, 2), Some([10, 20, 30, 40]));
        assert_eq!(fb.pixel(4, 0), None);
        assert_eq!(fb.pixel(0, 3), None);

        let too_big = Framebuffer::new_rgba8(2000, 2000, Color::BLACK, &limits).unwrap_err();
        assert_eq!(too_big.tier, ErrorTier::Medium);
    }
}
