#![forbid(unsafe_code)]

//! Glyphs as closed polylines, for drawings that scale, turn, stroke or mask text (SVG).

use crate::ttf::{Contour, OutlinePoint};
use crate::{Font, OBLIQUE_SLANT};

/// The most straight pieces one curve becomes.
const MAX_PIECES: f32 = 32.0;

impl Font {
    /// The outline of the glyph that draws `ch` at `font_size_px`: closed polylines around the
    /// pen origin, with y growing downwards, filled by the non-zero rule. Curves stay within
    /// `tolerance` pixels of their pieces. Synthetic bold is left out.
    #[must_use]
    pub fn char_outline(
        &self,
        ch: char,
        font_size_px: f32,
        tolerance: f32,
    ) -> Vec<Vec<(f32, f32)>> {
        let (link, glyph_id) = self.pick(ch);
        let scale = link.scale_for(font_size_px);
        let Some(glyph) = link.inner.data.glyphs.get(usize::from(glyph_id)) else {
            return Vec::new();
        };
        let slant = if link.oblique { OBLIQUE_SLANT } else { 0.0 };
        let place = |point: &OutlinePoint| {
            let (x, y) = (point.x * scale, point.y * scale);
            (x + y * slant, -y)
        };
        glyph
            .contours
            .iter()
            .map(|contour| polyline(contour, place, tolerance.max(1e-3)))
            .filter(|points| points.len() > 2)
            .collect()
    }
}

fn middle(a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    ((a.0 + b.0) * 0.5, (a.1 + b.1) * 0.5)
}

/// The points of `contour`, whose curves are quadratic: between two control points in a row
/// lies a point of the outline halfway.
fn polyline(
    contour: &Contour,
    place: impl Fn(&OutlinePoint) -> (f32, f32),
    tolerance: f32,
) -> Vec<(f32, f32)> {
    let points: Vec<((f32, f32), bool)> = contour
        .points
        .iter()
        .map(|point| (place(point), point.on_curve))
        .collect();
    let (Some(&first), Some(&last)) = (points.first(), points.last()) else {
        return Vec::new();
    };
    let start = match (first.1, last.1) {
        (true, _) => first.0,
        (false, true) => last.0,
        (false, false) => middle(first.0, last.0),
    };
    let mut out = vec![start];
    let mut from = start;
    let mut control: Option<(f32, f32)> = None;
    for &(point, on_curve) in points.iter().skip(usize::from(first.1)) {
        match (control, on_curve) {
            (None, true) => {
                out.push(point);
                from = point;
            }
            (None, false) => control = Some(point),
            (Some(bend), true) => {
                curve(&mut out, from, bend, point, tolerance);
                from = point;
                control = None;
            }
            (Some(bend), false) => {
                let to = middle(bend, point);
                curve(&mut out, from, bend, to, tolerance);
                from = to;
                control = Some(point);
            }
        }
    }
    if let Some(bend) = control {
        curve(&mut out, from, bend, start, tolerance);
    }
    out
}

fn curve(
    out: &mut Vec<(f32, f32)>,
    from: (f32, f32),
    bend: (f32, f32),
    to: (f32, f32),
    tolerance: f32,
) {
    let size = (from.0 - 2.0 * bend.0 + to.0).hypot(from.1 - 2.0 * bend.1 + to.1);
    let pieces = (0.25 * size / tolerance)
        .sqrt()
        .ceil()
        .clamp(1.0, MAX_PIECES);
    for piece in 1..=pieces as usize {
        let t = piece as f32 / pieces;
        let s = 1.0 - t;
        let mix = |a: f32, b: f32, c: f32| s * s * a + 2.0 * s * t * b + t * t * c;
        out.push((mix(from.0, bend.0, to.0), mix(from.1, bend.1, to.1)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(x: f32, y: f32, on_curve: bool) -> OutlinePoint {
        OutlinePoint { x, y, on_curve }
    }

    #[test]
    fn contours_of_control_points_only_are_round() {
        let corners = [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)];
        let contour = Contour {
            points: corners.map(|(x, y)| point(x, y, false)).to_vec(),
        };
        let line = polyline(&contour, |p| (p.x, p.y), 0.01);
        assert!(line.len() > 8);
        assert!(line.iter().all(|(x, y)| (0.98..1.1).contains(&x.hypot(*y))));
    }

    #[test]
    fn empty_contours_give_nothing() {
        let contour = Contour { points: Vec::new() };
        assert!(polyline(&contour, |p| (p.x, p.y), 0.1).is_empty());
    }

    #[test]
    fn glyphs_stand_on_the_baseline() {
        let font = Font::builtin_test_font();
        let outline = font.char_outline('H', 100.0, 0.1);
        let ys: Vec<f32> = outline.iter().flatten().map(|(_, y)| *y).collect();
        let low = ys.iter().copied().fold(f32::INFINITY, f32::min);
        let high = ys.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!((-100.0..-50.0).contains(&low), "{low}");
        assert!(high.abs() < 1.0, "{high}");
        assert!(font.char_outline(' ', 100.0, 0.1).is_empty());
        assert!(font
            .char_outline('H', f32::NAN, 0.1)
            .iter()
            .flatten()
            .all(|p| *p == (0.0, 0.0)));
    }
}
