#![forbid(unsafe_code)]

//! Flat, serializable DisplayList and PaintBackend contract for Lumen.

mod affine;
pub mod codec;
pub mod types;

pub use affine::Affine;
pub use types::{
    BorderRadii, BorderWidths, Color, DisplayItem, DisplayList, Framebuffer, PaintBackend,
    PositionedGlyph, Rect, SharedPixels,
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
                ]
                .into(),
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
        // The item count follows the magic, version, flags, size, background and page origin.
        inflated_count[28..32].copy_from_slice(&500_000u32.to_le_bytes());
        assert!(DisplayList::decode_binary(&inflated_count, &limits).is_err());
    }

    #[test]
    fn transforms_survive_encoding_and_must_be_finite() {
        let _scope = ScopedThreadLogDir::new_temp("display_transforms");
        let limits = ResourceLimits::strict_for_tests();
        let with = |matrix| {
            let mut list = DisplayList::new(8, 8, Color::WHITE);
            list.push_item(DisplayItem::PushTransform { matrix }, &limits)
                .unwrap();
            list.push_item(DisplayItem::PopTransform, &limits).unwrap();
            list
        };
        let list = with(Affine::new([0.5, -0.25, 1e-9, 2.0, 123_456.789, -3.0]));
        let bytes = list.encode_binary(&limits).unwrap();
        assert_eq!(DisplayList::decode_binary(&bytes, &limits).unwrap(), list);
        assert!(DisplayList::decode_binary(&bytes[..bytes.len() - 9], &limits).is_err());

        for bad in [f64::NAN, f64::INFINITY] {
            let bytes = with(Affine::scale(bad)).encode_binary(&limits).unwrap();
            assert!(DisplayList::decode_binary(&bytes, &limits).is_err());
        }
    }

    #[test]
    fn page_origin_survives_encoding() {
        let _scope = ScopedThreadLogDir::new_temp("display_page_origin");
        let limits = ResourceLimits::strict_for_tests();
        let mut list = DisplayList::new(32, 32, Color::WHITE);
        list.page_origin = (-7, 1_234_567);
        let bytes = list.encode_binary(&limits).unwrap();
        let decoded = DisplayList::decode_binary(&bytes, &limits).unwrap();
        assert_eq!(decoded.page_origin, (-7, 1_234_567));
    }

    #[test]
    fn fixed_ranges_survive_encoding_and_are_checked() {
        let _scope = ScopedThreadLogDir::new_temp("display_fixed_ranges");
        let limits = ResourceLimits::strict_for_tests();
        let mut list = DisplayList::new(32, 32, Color::WHITE);
        for _ in 0..4 {
            list.push_item(DisplayItem::PopClip, &limits).unwrap();
        }
        for ranges in [vec![], vec![(0, 4)], vec![(0, 1), (1, 2), (3, 4)]] {
            list.fixed_ranges = ranges.clone();
            let bytes = list.encode_binary(&limits).unwrap();
            let decoded = DisplayList::decode_binary(&bytes, &limits).unwrap();
            assert_eq!(decoded.fixed_ranges, ranges);
        }
        for bad in [
            vec![(0, 5)],
            vec![(2, 2)],
            vec![(2, 3), (1, 2)],
            vec![(0, 2), (1, 3)],
        ] {
            list.fixed_ranges = bad.clone();
            assert!(list.encode_binary(&limits).is_err(), "{bad:?}");
        }

        // A hostile frame with ranges past its items, or more of them than it has items, is
        // rejected.
        list.fixed_ranges = vec![(1, 2)];
        let mut bytes = list.encode_binary(&limits).unwrap();
        let end = bytes.len();
        bytes[end - 4..].copy_from_slice(&9u32.to_le_bytes());
        assert!(DisplayList::decode_binary(&bytes, &limits).is_err());
        bytes[end - 12..end - 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(DisplayList::decode_binary(&bytes, &limits).is_err());
        assert!(DisplayList::decode_binary(&bytes[..end - 4], &limits).is_err());
    }

    #[test]
    fn shared_pixels_clone_without_copying_and_compare_by_content() {
        let a = SharedPixels::new(vec![1, 2, 3, 4]);
        let b = a.clone();
        assert_eq!(a.id(), b.id());
        assert!(std::ptr::eq(a.as_slice(), b.as_slice()));
        let c = SharedPixels::new(vec![1, 2, 3, 4]);
        assert_ne!(a.id(), c.id());
        assert_eq!(a, c);
        assert_eq!(a.digest(), c.digest());
        assert_ne!(a.digest(), SharedPixels::new(vec![1, 2, 3, 5]).digest());
    }

    #[test]
    fn image_references_carry_ids_and_resolve_through_the_receiver() {
        let _scope = ScopedThreadLogDir::new_temp("display_image_refs");
        let limits = ResourceLimits::strict_for_tests();
        let pixels = SharedPixels::new(vec![9; 16]);
        let mut list = DisplayList::new(16, 16, Color::WHITE);
        for x in [0.0, 4.0] {
            list.push_item(
                DisplayItem::DrawImage {
                    rect: Rect::new(x, 0.0, 2.0, 2.0),
                    width: 2,
                    height: 2,
                    rgba_pixels: pixels.clone(),
                },
                &limits,
            )
            .unwrap();
        }
        assert_eq!(list.images().len(), 1);
        // Equal pixels in another buffer are the same image.
        list.push_item(
            DisplayItem::DrawImage {
                rect: Rect::new(8.0, 0.0, 2.0, 2.0),
                width: 2,
                height: 2,
                rgba_pixels: SharedPixels::new(vec![9; 16]),
            },
            &limits,
        )
        .unwrap();
        assert_eq!(list.images().len(), 1);

        let full = list.encode_binary(&limits).unwrap();
        let refs = list.encode_binary_with_image_refs(&limits).unwrap();
        assert!(refs.len() + 16 < full.len());
        // A self-contained decoder refuses references, and the reference decoder refuses
        // self-contained lists.
        assert!(DisplayList::decode_binary(&refs, &limits).is_err());
        assert!(DisplayList::decode_binary_with_image_refs(&full, &limits, &mut |_| None).is_err());

        let held = SharedPixels::new(pixels.to_vec());
        let mut asked = Vec::new();
        let decoded = DisplayList::decode_binary_with_image_refs(&refs, &limits, &mut |id| {
            asked.push(id);
            (id == pixels.digest()).then(|| held.clone())
        })
        .unwrap();
        assert_eq!(asked, [pixels.digest(); 3]);
        assert_eq!(decoded, list);

        // Unknown ids and pixels of the wrong size fail the list.
        assert!(DisplayList::decode_binary_with_image_refs(&refs, &limits, &mut |_| None).is_err());
        let short = SharedPixels::new(vec![0; 12]);
        assert!(
            DisplayList::decode_binary_with_image_refs(&refs, &limits, &mut |_| Some(
                short.clone()
            ))
            .is_err()
        );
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
                    rgba_pixels: vec![0; 12].into(),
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
            rgba_pixels: vec![0; 15].into(),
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
