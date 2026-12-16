//! Strokes as polygons: one for each straight piece, joint and end of an outline. They overlap,
//! and filling them with the nonzero rule gives the stroke.

use super::geometry::Point;
use super::path::{arc_pieces, Contour, Outline};

/// The most dashes one shape is cut into.
const MAX_DASHES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Join {
    Miter,
    Round,
    Bevel,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct StrokeStyle {
    pub width: f32,
    pub cap: Cap,
    pub join: Join,
    pub miter_limit: f32,
    /// Lengths of the dashes and the gaps between them; empty for a solid line.
    pub dashes: Vec<f32>,
    pub dash_offset: f32,
}

/// The polygons that cover the stroke of `outline`.
pub(super) fn stroke(outline: &Outline, style: &StrokeStyle, tolerance: f32) -> Vec<Vec<Point>> {
    let mut pen = Pen {
        half: style.width / 2.0,
        style,
        tolerance,
        polygons: Vec::new(),
    };
    let mut dashes_left = MAX_DASHES;
    for contour in &outline.contours {
        let points = distinct(contour);
        if points.len() < 2 {
            pen.dot(contour);
        } else if style.dashes.is_empty() {
            pen.line(&points, contour.closed);
        } else {
            let dashes = cut(points, contour.closed, style, dashes_left);
            dashes_left = dashes_left.saturating_sub(dashes.len());
            for dash in dashes {
                pen.line(&dash, false);
            }
        }
    }
    pen.polygons
}

/// The points of `contour` without the ones that repeat the point before them.
fn distinct(contour: &Contour) -> Vec<Point> {
    let mut points = contour.points.clone();
    let near = |a: &Point, b: &Point| (a.0 - b.0).abs() < 1e-5 && (a.1 - b.1).abs() < 1e-5;
    points.dedup_by(|a, b| near(a, b));
    if contour.closed {
        while points.len() > 1 && near(&points[0], &points[points.len() - 1]) {
            points.pop();
        }
    }
    points
}

/// Cuts a line into at most `most` dashes.
fn cut(mut points: Vec<Point>, closed: bool, style: &StrokeStyle, most: usize) -> Vec<Vec<Point>> {
    let lengths = &style.dashes;
    let length_at = |index: usize| lengths[index % lengths.len()];
    let total: f32 = lengths.iter().sum();
    if most == 0 || total <= 0.0 || total.is_nan() {
        return Vec::new();
    }
    if closed {
        points.push(points[0]);
    }
    // An odd list repeats with dashes and gaps swapped.
    let cycle = if lengths.len().is_multiple_of(2) {
        total
    } else {
        total * 2.0
    };
    let mut index = 0;
    let mut skip = style.dash_offset.rem_euclid(cycle);
    while skip >= length_at(index) && index < 2 * lengths.len() {
        skip -= length_at(index);
        index += 1;
    }
    let mut left = (length_at(index) - skip).max(1e-3);
    let mut out: Vec<Vec<Point>> = Vec::new();
    let mut drawing = index.is_multiple_of(2);
    if drawing {
        out.push(vec![points[0]]);
    }
    for pair in points.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let length = (to.0 - from.0).hypot(to.1 - from.1);
        let mut done = 0.0;
        while length - done > left {
            done += left;
            let t = done / length;
            let point = (from.0 + t * (to.0 - from.0), from.1 + t * (to.1 - from.1));
            if !drawing {
                if out.len() >= most {
                    return out;
                }
                out.push(vec![point]);
            } else if let Some(dash) = out.last_mut() {
                dash.push(point);
            }
            drawing = !drawing;
            index += 1;
            left = length_at(index).max(1e-3);
        }
        left -= length - done;
        if drawing {
            if let Some(dash) = out.last_mut() {
                dash.push(to);
            }
        }
    }
    out
}

struct Pen<'a> {
    half: f32,
    style: &'a StrokeStyle,
    tolerance: f32,
    polygons: Vec<Vec<Point>>,
}

impl Pen<'_> {
    /// Adds a polygon, turned so that all of them wind the same way and overlaps add up.
    fn add(&mut self, mut polygon: Vec<Point>) {
        let area: f32 = polygon
            .iter()
            .zip(polygon.iter().cycle().skip(1))
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum();
        if area < 0.0 {
            polygon.reverse();
        }
        self.polygons.push(polygon);
    }

    fn disc(&mut self, center: Point) {
        let pieces = arc_pieces(self.half, std::f32::consts::TAU, self.tolerance);
        let polygon = (0..pieces)
            .map(|piece| {
                let (sin, cos) = (std::f32::consts::TAU * piece as f32 / pieces as f32).sin_cos();
                (center.0 + self.half * cos, center.1 + self.half * sin)
            })
            .collect();
        self.add(polygon);
    }

    /// A contour without length is drawn only by its ends.
    fn dot(&mut self, contour: &Contour) {
        let drawn = contour.closed || contour.points.len() > 1;
        let Some(&(x, y)) = contour.points.first().filter(|_| drawn) else {
            return;
        };
        let half = self.half;
        match self.style.cap {
            Cap::Butt => {}
            Cap::Round => self.disc((x, y)),
            Cap::Square => self.add(vec![
                (x - half, y - half),
                (x + half, y - half),
                (x + half, y + half),
                (x - half, y + half),
            ]),
        }
    }

    fn line(&mut self, points: &[Point], closed: bool) {
        let count = points.len();
        if count < 2 {
            return;
        }
        let pieces = if closed { count } else { count - 1 };
        let directions: Vec<Point> = (0..pieces)
            .map(|index| {
                let (from, to) = (points[index], points[(index + 1) % count]);
                let length = (to.0 - from.0).hypot(to.1 - from.1).max(1e-9);
                ((to.0 - from.0) / length, (to.1 - from.1) / length)
            })
            .collect();
        for (index, &(dx, dy)) in directions.iter().enumerate() {
            let (mut from, mut to) = (points[index], points[(index + 1) % count]);
            if !closed && self.style.cap == Cap::Square {
                if index == 0 {
                    from = (from.0 - dx * self.half, from.1 - dy * self.half);
                }
                if index + 1 == pieces {
                    to = (to.0 + dx * self.half, to.1 + dy * self.half);
                }
            }
            let (nx, ny) = (-dy * self.half, dx * self.half);
            self.add(vec![
                (from.0 + nx, from.1 + ny),
                (to.0 + nx, to.1 + ny),
                (to.0 - nx, to.1 - ny),
                (from.0 - nx, from.1 - ny),
            ]);
        }
        if closed {
            for index in 0..count {
                let before = directions[(index + count - 1) % count];
                self.joint(points[index], before, directions[index]);
            }
        } else {
            for index in 1..pieces {
                self.joint(points[index], directions[index - 1], directions[index]);
            }
            if self.style.cap == Cap::Round {
                self.disc(points[0]);
                self.disc(points[count - 1]);
            }
        }
    }

    /// Fills the gap between two pieces that meet at `at`.
    fn joint(&mut self, at: Point, before: Point, after: Point) {
        let cross = before.0 * after.1 - before.1 * after.0;
        let dot = before.0 * after.0 + before.1 * after.1;
        if cross.abs() < 1e-4 && dot > 0.0 {
            return;
        }
        // Pieces of one curve bend too little for a round joint to show.
        if self.style.join == Join::Round && dot < 0.95 {
            self.disc(at);
            return;
        }
        let side = if cross > 0.0 { -self.half } else { self.half };
        let first = (at.0 - before.1 * side, at.1 + before.0 * side);
        let second = (at.0 - after.1 * side, at.1 + after.0 * side);
        let mut polygon = vec![at, first];
        if self.style.join == Join::Miter || dot >= 0.95 {
            // The miter is `1 / sin(angle / 2)` stroke widths long.
            let half_sine = ((1.0 + dot) / 2.0).max(0.0).sqrt();
            if half_sine > 1e-4 && 1.0 / half_sine <= self.style.miter_limit.max(1.0) {
                let middle = ((first.0 + second.0) / 2.0, (first.1 + second.1) / 2.0);
                let (x, y) = (middle.0 - at.0, middle.1 - at.1);
                let reach = self.half / (half_sine * x.hypot(y).max(1e-9));
                polygon.push((at.0 + x * reach, at.1 + y * reach));
            }
        }
        polygon.push(second);
        self.add(polygon);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: f32) -> StrokeStyle {
        StrokeStyle {
            width,
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: 4.0,
            dashes: Vec::new(),
            dash_offset: 0.0,
        }
    }

    fn line(points: &[Point], closed: bool) -> Outline {
        Outline {
            contours: vec![Contour {
                points: points.to_vec(),
                closed,
            }],
        }
    }

    fn bounds(polygons: &[Vec<Point>]) -> (f32, f32, f32, f32) {
        polygons.iter().flatten().fold(
            (f32::MAX, f32::MAX, f32::MIN, f32::MIN),
            |(x0, y0, x1, y1), &(x, y)| (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
        )
    }

    #[test]
    fn ends_and_miters_reach_as_far_as_they_should() {
        let flat = line(&[(0.0, 0.0), (10.0, 0.0)], false);
        assert_eq!(
            bounds(&stroke(&flat, &solid(2.0), 0.1)),
            (0.0, -1.0, 10.0, 1.0)
        );
        let square = StrokeStyle {
            cap: Cap::Square,
            ..solid(2.0)
        };
        assert_eq!(
            bounds(&stroke(&flat, &square, 0.1)),
            (-1.0, -1.0, 11.0, 1.0)
        );
        let corner = line(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], false);
        let (_, top, right, _) = bounds(&stroke(&corner, &solid(2.0), 0.1));
        assert!((right - 11.0).abs() < 1e-4 && (top + 1.0).abs() < 1e-4);
        // A sharp corner is cut off at the miter limit.
        let sharp = line(&[(0.0, 0.0), (10.0, 0.0), (0.0, 0.5)], false);
        assert!(bounds(&stroke(&sharp, &solid(2.0), 0.1)).2 < 11.1);
    }

    #[test]
    fn dashes_go_on_around_corners() {
        let style = StrokeStyle {
            dashes: vec![3.0, 1.0],
            ..solid(1.0)
        };
        let corner = vec![(0.0, 0.0), (4.5, 0.0), (4.5, 4.0)];
        let dashes = cut(corner, false, &style, MAX_DASHES);
        assert_eq!(dashes.len(), 3);
        assert_eq!(dashes[0], [(0.0, 0.0), (3.0, 0.0)]);
        assert_eq!(dashes[1], [(4.0, 0.0), (4.5, 0.0), (4.5, 2.5)]);
        let endless = StrokeStyle {
            dashes: vec![1e-3],
            ..solid(1.0)
        };
        let dashes = cut(vec![(0.0, 0.0), (1e4, 0.0)], false, &endless, MAX_DASHES);
        assert_eq!(dashes.len(), MAX_DASHES);
        let nothing = StrokeStyle {
            dashes: vec![0.0, 0.0],
            ..solid(1.0)
        };
        assert!(cut(vec![(0.0, 0.0), (1.0, 0.0)], false, &nothing, 9).is_empty());
    }

    #[test]
    fn points_without_length_show_only_their_ends() {
        let dot = line(&[(5.0, 5.0), (5.0, 5.0)], false);
        assert!(stroke(&dot, &solid(2.0), 0.1).is_empty());
        let round = StrokeStyle {
            cap: Cap::Round,
            ..solid(2.0)
        };
        assert_eq!(stroke(&dot, &round, 0.1).len(), 1);
    }
}
