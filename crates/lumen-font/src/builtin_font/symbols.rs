//! Original geometric fallback glyphs for navigation and list markers.
use super::{ellipse_pts, ensure_cw, rect_ccw, rect_cw, BTreeMap, GlyphBody, GlyphSpec, Pt};

pub(super) fn append(glyphs: &mut Vec<GlyphSpec>, cmap: &mut BTreeMap<u32, u16>) {
    let mut add = |code: u32, advance, contours| {
        cmap.insert(code, glyphs.len() as u16);
        glyphs.push(GlyphSpec {
            advance,
            body: GlyphBody::Simple(contours),
        });
    };

    // Rotate a single up-pointing outline clockwise around its optical center.
    for (codes, advance, vertices) in [
        (
            [0x25b2, 0x25b6, 0x25bc, 0x25c0],
            840,
            &[(-360, -295), (0, 315), (360, -295)][..],
        ),
        (
            [0x25b4, 0x25b8, 0x25be, 0x25c2],
            580,
            &[(-240, -195), (0, 210), (240, -195)][..],
        ),
        (
            [0x2191, 0x2192, 0x2193, 0x2190],
            860,
            &[
                (-45, -335),
                (-45, 170),
                (-222, -7),
                (-284, 55),
                (0, 339),
                (284, 55),
                (222, -7),
                (45, 170),
                (45, -335),
            ][..],
        ),
    ] {
        for (turn, code) in codes.into_iter().enumerate() {
            let outline = vertices
                .iter()
                .map(|&(x, y)| {
                    let (dx, dy) = match turn {
                        0 => (x, y),
                        1 => (y, -x),
                        2 => (-x, -y),
                        _ => (-y, x),
                    };
                    Pt::on(advance as i16 / 2 + dx, 350 + dy)
                })
                .collect();
            add(code, advance, vec![ensure_cw(outline)]);
        }
    }

    for (solid, hollow, size, advance) in [
        (Some(0x25cf), 0x25cb, 300.0, 740),
        (None, 0x25e6, 140.0, 460),
    ] {
        let center = f64::from(advance) * 0.5;
        let outer = ellipse_pts(center, 350.0, size, size, true);
        if let Some(solid) = solid {
            add(solid, advance, vec![outer.clone()]);
        }
        add(
            hollow,
            advance,
            vec![
                outer,
                ellipse_pts(center, 350.0, size * 0.65, size * 0.65, false),
            ],
        );
    }
    for (solid, hollow, size) in [(0x25a0, 0x25a1, 600), (0x25aa, 0x25ab, 280)] {
        let (low, high) = (350 - size / 2, 350 + size / 2);
        let stroke = size / 6;
        let outer = rect_cw(70, low, 70 + size, high);
        let advance = (size + 140) as u16;
        add(solid, advance, vec![outer.clone()]);
        add(
            hollow,
            advance,
            vec![
                outer,
                rect_ccw(70 + stroke, low + stroke, 70 + size - stroke, high - stroke),
            ],
        );
    }
    add(
        0x2713,
        800,
        vec![ensure_cw(vec![
            Pt::on(50, 326),
            Pt::on(128, 395),
            Pt::on(303, 196),
            Pt::on(670, 680),
            Pt::on(754, 616),
            Pt::on(310, 32),
        ])],
    );
}

#[cfg(test)]
mod tests {
    use crate::Font;

    #[test]
    fn symbols_have_ink_and_hollow_markers_have_clear_centers() {
        let font = Font::builtin_test_font();
        for code in [
            0x25b2, 0x25b6, 0x25bc, 0x25c0, 0x25b4, 0x25b8, 0x25be, 0x25c2, 0x2191, 0x2192, 0x2193,
            0x2190, 0x25cf, 0x25cb, 0x25e6, 0x25a0, 0x25a1, 0x25aa, 0x25ab, 0x2713,
        ] {
            let ch = char::from_u32(code).unwrap();
            assert_ne!(font.glyph_id_for_char(ch), 0);
            let g = font.rasterize_char(ch, 32.0).unwrap();
            assert!(g.advance_x > 0.0 && g.coverage.iter().any(|&v| v > 180));
            if matches!(code, 0x25cb | 0x25e6 | 0x25a1 | 0x25ab) {
                let center = (g.height / 2 * g.width + g.width / 2) as usize;
                assert_eq!(g.coverage[center], 0);
            }
        }
    }

    #[test]
    fn triangle_orientation_and_invisible_variation_selectors() {
        let font = Font::builtin_test_font();
        for (ch, up) in [('\u{25b2}', true), ('\u{25bc}', false)] {
            let g = font.rasterize_char(ch, 24.0).unwrap();
            let (top, bottom) = g.coverage.split_at(g.coverage.len() / 2);
            let ink = |v: &[u8]| v.iter().map(|&p| u32::from(p)).sum::<u32>();
            assert_eq!(ink(top) < ink(bottom), up);
        }
        for ch in ['\u{fe00}', '\u{fe0e}', '\u{fe0f}'] {
            let g = font.rasterize_char(ch, 16.0).unwrap();
            assert!(g.coverage.is_empty());
            assert_eq!(g.advance_x, 0.0);
        }
    }
}
