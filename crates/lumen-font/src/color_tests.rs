//! Color glyph tests: layered `COLR`/`CPAL` glyphs, `CBLC`/`CBDT` bitmaps and malformed tables.

use super::*;
use crate::test_fonts::{
    assemble_sfnt, cmap_a_to_1, colr, cpal, hmtx, layered_font, make_head, make_hhea, make_maxp,
    write_u16, write_u32,
};
use crate::{ColorGlyph, Font};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

fn pixel(glyph: &ColorGlyph, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * glyph.width + x) * 4) as usize;
    glyph.rgba[at..at + 4].try_into().unwrap()
}

#[test]
fn layered_glyphs_are_drawn_in_their_palette_colors() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("color_layers");
    let font =
        Font::from_ttf_bytes(&layered_font(colr(), cpal()), &ResourceLimits::default()).unwrap();
    assert!(font.has_color_glyph('A'));
    assert!(!font.has_color_glyph('B'));

    let glyph = font.color_glyph_for_char('A', 10.0, BLUE).unwrap();
    assert_eq!((glyph.width, glyph.height), (8, 8));
    assert_eq!((glyph.bearing_x, glyph.bearing_y), (0, 8));
    assert_eq!(glyph.rgba.len(), 8 * 8 * 4);
    assert_eq!(
        pixel(&glyph, 0, 0),
        RED,
        "the bottom layer uses the palette"
    );
    assert_eq!(
        pixel(&glyph, 4, 4),
        BLUE,
        "the top layer uses the text color"
    );

    // The text color's alpha fades the whole glyph.
    let faded = font
        .color_glyph_for_char('A', 10.0, [0, 0, 255, 128])
        .unwrap();
    assert_eq!(pixel(&faded, 0, 0), [255, 0, 0, 128]);

    // Glyphs without a color form are drawn plainly.
    assert!(font.color_glyph_for_char('B', 10.0, BLUE).is_none());
    assert!(font.color_glyph_for_char('A', 0.0, BLUE).is_none());
    assert!(font.color_glyph_for_char('A', f32::NAN, BLUE).is_none());
}

#[test]
fn broken_color_tables_leave_plain_glyphs() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("color_broken");
    let limits = ResourceLimits::default();

    // Every truncation of either table: the font loads and nothing panics.
    let (full_colr, full_cpal) = (colr(), cpal());
    for cut in 0..full_colr.len() {
        let font = layered_font(full_colr[..cut].to_vec(), cpal());
        let font = Font::from_ttf_bytes(&font, &limits).unwrap();
        let _ = font.color_glyph_for_char('A', 12.0, BLUE);
        assert_eq!(font.glyph_id_for_char('A'), 1);
    }
    for cut in 0..full_cpal.len() {
        let font = layered_font(colr(), full_cpal[..cut].to_vec());
        let font = Font::from_ttf_bytes(&font, &limits).unwrap();
        assert!(font.color_glyph_for_char('A', 12.0, BLUE).is_none());
    }

    // A layer that names a glyph the font lacks, or a palette color it lacks.
    let mut bad_layer = colr();
    bad_layer[20..22].copy_from_slice(&900u16.to_be_bytes());
    let font = Font::from_ttf_bytes(&layered_font(bad_layer, cpal()), &limits).unwrap();
    assert!(font.color_glyph_for_char('A', 12.0, BLUE).is_none());
    let mut bad_color = colr();
    bad_color[22..24].copy_from_slice(&7u16.to_be_bytes());
    let font = Font::from_ttf_bytes(&layered_font(bad_color, cpal()), &limits).unwrap();
    assert!(font.color_glyph_for_char('A', 12.0, BLUE).is_none());

    // A base record whose layers run past the layer list.
    let mut overrun = colr();
    overrun[18..20].copy_from_slice(&40u16.to_be_bytes());
    let font = Font::from_ttf_bytes(&layered_font(overrun, cpal()), &limits).unwrap();
    assert!(font.color_glyph_for_char('A', 12.0, BLUE).is_none());

    // Base records out of order are refused as a whole.
    let mut records = Vec::new();
    for v in [0u16, 2] {
        write_u16(&mut records, v);
    }
    write_u32(&mut records, 14);
    write_u32(&mut records, 26);
    write_u16(&mut records, 2);
    for v in [5u16, 0, 1, 1, 1, 1, 2, 0, 3, 0] {
        write_u16(&mut records, v);
    }
    let font = Font::from_ttf_bytes(&layered_font(records, cpal()), &limits).unwrap();
    assert!(!font.has_color_glyph('A'));
}

/// `CBLC` with one 8 ppem strike whose only glyph, 1, is image format 17 at `CBDT` offset 4.
fn cblc(png_len: usize) -> Vec<u8> {
    let mut cblc = Vec::new();
    write_u16(&mut cblc, 3);
    write_u16(&mut cblc, 0);
    write_u32(&mut cblc, 1);
    // BitmapSize record.
    write_u32(&mut cblc, 56);
    write_u32(&mut cblc, 24);
    write_u32(&mut cblc, 1);
    write_u32(&mut cblc, 0);
    cblc.extend_from_slice(&[0; 24]);
    for v in [1u16, 1] {
        write_u16(&mut cblc, v);
    }
    cblc.extend_from_slice(&[8, 8, 32, 1]);
    // Index subtable array, then subtable format 1 for image format 17.
    for v in [1u16, 1] {
        write_u16(&mut cblc, v);
    }
    write_u32(&mut cblc, 8);
    for v in [1u16, 17] {
        write_u16(&mut cblc, v);
    }
    write_u32(&mut cblc, 4);
    write_u32(&mut cblc, 0);
    write_u32(&mut cblc, u32::try_from(9 + png_len).unwrap());
    cblc
}

fn cbdt(png: &[u8]) -> Vec<u8> {
    let mut cbdt = Vec::new();
    write_u16(&mut cbdt, 3);
    write_u16(&mut cbdt, 0);
    cbdt.extend_from_slice(&[8, 8, 0, 8, 8]);
    write_u32(&mut cbdt, u32::try_from(png.len()).unwrap());
    cbdt.extend_from_slice(png);
    cbdt
}

/// A bitmap-only emoji font (no outlines): glyph 1 ('A') is an 8×8 PNG, red on top and blue
/// below.
fn bitmap_font(cblc: Vec<u8>, cbdt: Vec<u8>) -> Vec<u8> {
    assemble_sfnt(vec![
        (*b"head", make_head(1000, 1)),
        (*b"hhea", make_hhea(880, -120, 0, 2)),
        (*b"maxp", make_maxp(2)),
        (*b"cmap", cmap_a_to_1()),
        (*b"hmtx", hmtx(2)),
        (*b"CBLC", cblc),
        (*b"CBDT", cbdt),
    ])
}

fn two_band_png() -> Vec<u8> {
    let mut rgba = Vec::new();
    for row in 0..8 {
        for _ in 0..8 {
            rgba.extend_from_slice(if row < 4 { &RED } else { &BLUE });
        }
    }
    lumen_image::encode_test_png_fixed_huffman(8, 8, &rgba)
}

#[test]
fn embedded_bitmaps_are_scaled_to_the_text_size() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("color_bitmaps");
    let png = two_band_png();
    let font = bitmap_font(cblc(png.len()), cbdt(&png));
    let font = Font::from_ttf_bytes(&font, &ResourceLimits::default()).unwrap();
    assert!(font.has_color_glyph('A'));

    let large = font.color_glyph_for_char('A', 16.0, BLUE).unwrap();
    assert_eq!((large.width, large.height), (16, 16));
    assert_eq!((large.bearing_x, large.bearing_y), (0, 16));
    assert_eq!(pixel(&large, 3, 2), RED);
    assert_eq!(pixel(&large, 3, 13), BLUE);
    assert!((large.advance_x - 16.0).abs() < 0.01);

    let small = font.color_glyph_for_char('A', 4.0, BLUE).unwrap();
    assert_eq!((small.width, small.height), (4, 4));
    assert_eq!(pixel(&small, 0, 0), RED);
    assert_eq!(pixel(&small, 0, 3), BLUE);

    // The text color's alpha fades bitmaps too.
    let faded = font.color_glyph_for_char('A', 8.0, [0, 0, 0, 0]).unwrap();
    assert_eq!(pixel(&faded, 0, 0)[3], 0);
}

#[test]
fn broken_embedded_bitmaps_are_skipped() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("color_bitmaps_broken");
    let limits = ResourceLimits::default();
    let png = two_band_png();
    let (full_cblc, full_cbdt) = (cblc(png.len()), cbdt(&png));
    for cut in 0..full_cblc.len() {
        let font = bitmap_font(full_cblc[..cut].to_vec(), cbdt(&png));
        if let Ok(font) = Font::from_ttf_bytes(&font, &limits) {
            assert!(font.color_glyph_for_char('A', 12.0, BLUE).is_none());
        }
    }
    for cut in 0..full_cbdt.len() {
        let font = bitmap_font(cblc(png.len()), full_cbdt[..cut].to_vec());
        let font = Font::from_ttf_bytes(&font, &limits).unwrap();
        assert!(font.color_glyph_for_char('A', 12.0, BLUE).is_none());
    }
    // A PNG whose bytes are not an image.
    let garbage = vec![0x55; png.len()];
    let font = bitmap_font(cblc(garbage.len()), cbdt(&garbage));
    let font = Font::from_ttf_bytes(&font, &limits).unwrap();
    assert!(font.color_glyph_for_char('A', 12.0, BLUE).is_none());
    // A glyph length past the data.
    let mut overrun = cblc(png.len());
    let len = overrun.len();
    overrun[len - 4..].copy_from_slice(&u32::MAX.to_be_bytes());
    let font = Font::from_ttf_bytes(&bitmap_font(overrun, cbdt(&png)), &limits).unwrap();
    assert!(font.color_glyph_for_char('A', 12.0, BLUE).is_none());
}

#[test]
fn drawn_color_glyphs_are_kept_within_bounds() {
    let mut cache = crate::ColorCache::default();
    let glyph = ColorGlyph {
        width: 64,
        height: 64,
        bearing_x: 0,
        bearing_y: 64,
        advance_x: 64.0,
        rgba: vec![0; 64 * 64 * 4].into(),
    };
    for id in 0..2000u16 {
        cache.insert((id, 0, [0; 4]), Some(glyph.clone()));
        assert!(cache.entries.len() <= crate::MAX_COLOR_CACHE_ENTRIES);
        assert!(cache.bytes <= crate::MAX_COLOR_CACHE_BYTES);
        assert_eq!(cache.entries.len(), cache.order.len());
    }
    // A glyph too big for the whole cache is not kept.
    let huge = ColorGlyph {
        rgba: vec![0; crate::MAX_COLOR_CACHE_BYTES + 4].into(),
        ..glyph
    };
    cache.insert((9999, 0, [0; 4]), Some(huge));
    assert!(!cache.entries.contains_key(&(9999, 0, [0; 4])));
    assert!(cache.bytes <= crate::MAX_COLOR_CACHE_BYTES);
}
