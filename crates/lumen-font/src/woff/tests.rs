//! WOFF/WOFF2 tests. `testdata/test.ttf` holds simple, empty and composite glyphs (including
//! coordinates that need every WOFF2 triplet size); the `.woff`/`.woff2` files are the same
//! font packed by an independent encoder, with `glyf`/`loca`/`hmtx` transformed in
//! `test.woff2` and only `glyf`/`loca` in `test_plain_hmtx.woff2`.

use lumen_limits::ResourceLimits;

use super::to_sfnt;
use crate::Font;

const TTF: &[u8] = include_bytes!("testdata/test.ttf");
const WOFF: &[u8] = include_bytes!("testdata/test.woff");
const WOFF2: &[u8] = include_bytes!("testdata/test.woff2");
const WOFF2_PLAIN_HMTX: &[u8] = include_bytes!("testdata/test_plain_hmtx.woff2");

fn assert_same_font(packed: &[u8]) {
    let limits = ResourceLimits::default();
    let reference = Font::from_ttf_bytes(TTF, &limits).expect("reference TTF");
    let font = Font::from_ttf_bytes(packed, &limits).expect("packed font");
    assert_eq!(font.units_per_em(), reference.units_per_em());
    assert_eq!(font.ascender(16.0), reference.ascender(16.0));
    for ch in [' ', 'A', 'B', 'C', 'D', 'Z'] {
        let gid = reference.glyph_id_for_char(ch);
        assert_eq!(font.glyph_id_for_char(ch), gid, "glyph id of {ch:?}");
        assert_eq!(
            font.glyph_metrics(gid, 32.0),
            reference.glyph_metrics(gid, 32.0),
            "metrics of {ch:?}"
        );
        assert_eq!(
            font.rasterize_glyph(gid, 40.0).expect("packed glyph"),
            reference
                .rasterize_glyph(gid, 40.0)
                .expect("reference glyph"),
            "outline of {ch:?}"
        );
    }
}

#[test]
fn woff1_unpacks_to_the_original_font() {
    assert_same_font(WOFF);
}

#[test]
fn woff2_reconstructs_transformed_glyf_loca_and_hmtx() {
    assert_same_font(WOFF2);
    assert_same_font(WOFF2_PLAIN_HMTX);
}

#[test]
fn truncated_or_corrupted_containers_fail_cleanly() {
    let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("woff_corruption");
    let limits = ResourceLimits::default();
    for packed in [WOFF, WOFF2] {
        // The last bytes may be padding, so the final cut removes four.
        for cut in [4, 20, 48, packed.len() / 2, packed.len() - 4] {
            assert!(
                Font::from_ttf_bytes(&packed[..cut], &limits).is_err(),
                "cut at {cut}"
            );
        }
        let mut state = 7u32;
        for _ in 0..400 {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let mut corrupted = packed.to_vec();
            let at = (state >> 8) as usize % corrupted.len();
            corrupted[at] ^= 1 << (state % 8);
            let _ = Font::from_ttf_bytes(&corrupted, &limits);
        }
    }
}

#[test]
fn unpacked_size_is_bounded_by_the_font_limit() {
    let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("woff_limit");
    let limits = ResourceLimits {
        max_font_bytes: 600,
        ..ResourceLimits::default()
    };
    for packed in [WOFF, WOFF2] {
        let error = to_sfnt(packed, &limits).expect_err("over the limit");
        assert_eq!(error.code, "WOFF_TOO_LARGE");
    }
}

#[test]
fn font_collections_are_reported() {
    let _log_scope = lumen_error::ScopedThreadLogDir::new_temp("woff_collection");
    let mut collection = WOFF2.to_vec();
    collection[4..8].copy_from_slice(b"ttcf");
    let error = to_sfnt(&collection, &ResourceLimits::default()).expect_err("collection");
    assert_eq!(error.code, "WOFF2_INVALID");
    assert!(error.message.contains("collections"));
}

#[test]
fn reconstruct_glyf_upgrades_short_loca_when_glyf_exceeds_u16_range() {
    let num_glyphs: usize = 600;
    let points_per_glyph: usize = 100;
    let mut n_contours = Vec::with_capacity(num_glyphs * 2);
    let mut n_points = Vec::with_capacity(num_glyphs);
    let mut flags = Vec::with_capacity(num_glyphs * points_per_glyph);
    let mut glyphs = Vec::with_capacity(num_glyphs * (points_per_glyph + 1));
    for _ in 0..num_glyphs {
        n_contours.extend_from_slice(&1i16.to_be_bytes());
        n_points.push(points_per_glyph as u8);
        // Flag 20: dx = -(1 + 0 + (b1 >> 4)), dy = -(1 + 0 + (b1 & 0x0F)) -> both non-zero,
        // consuming 1 byte per point from `glyphs`.
        flags.extend(std::iter::repeat_n(20u8, points_per_glyph));
        glyphs.extend(std::iter::repeat_n(0x11u8, points_per_glyph));
        glyphs.push(0u8); // instruction_len = 0
    }
    let bbox = vec![0u8; 4 * num_glyphs.div_ceil(32)];

    let mut data = Vec::new();
    data.extend_from_slice(&0u16.to_be_bytes()); // reserved
    data.extend_from_slice(&0u16.to_be_bytes()); // option_flags
    data.extend_from_slice(&(num_glyphs as u16).to_be_bytes());
    data.extend_from_slice(&0u16.to_be_bytes()); // index_format = 0 (short loca)
    for len in [
        n_contours.len(),
        n_points.len(),
        flags.len(),
        glyphs.len(),
        0,
        bbox.len(),
        0,
    ] {
        data.extend_from_slice(&(len as u32).to_be_bytes());
    }
    data.extend_from_slice(&n_contours);
    data.extend_from_slice(&n_points);
    data.extend_from_slice(&flags);
    data.extend_from_slice(&glyphs);
    data.extend_from_slice(&bbox);

    let rebuilt = super::reconstruct_glyf(&data, 1_000_000).expect("should upgrade to long loca");
    assert!(rebuilt.glyf.len() > usize::from(u16::MAX) * 2);
    assert!(rebuilt.upgraded_to_long_loca);
    assert_eq!(rebuilt.loca.len(), (num_glyphs + 1) * 4);
    let last_offset = u32::from_be_bytes(
        rebuilt.loca[rebuilt.loca.len() - 4..]
            .try_into()
            .expect("4 bytes"),
    );
    assert_eq!(last_offset as usize, rebuilt.glyf.len());
}
