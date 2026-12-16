//! Outlines of shapes as polylines: path data, ellipses and rounded rectangles.

use super::geometry::{Numbers, Point};

/// The most straight pieces one curve becomes.
const MAX_PIECES: f32 = 64.0;

/// One piece of an outline.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Contour {
    pub points: Vec<Point>,
    pub closed: bool,
}

/// An outline in user units, with its curves cut into straight pieces.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Outline {
    pub contours: Vec<Contour>,
}

impl Outline {
    pub fn move_to(&mut self, point: Point) {
        self.contours.push(Contour {
            points: vec![point],
            closed: false,
        });
    }

    pub fn line_to(&mut self, point: Point) {
        match self.contours.last_mut() {
            Some(contour) => contour.points.push(point),
            None => self.move_to(point),
        }
    }

    pub fn close(&mut self) {
        if let Some(contour) = self.contours.last_mut() {
            contour.closed = true;
        }
    }

    fn quadratic(&mut self, from: Point, control: Point, to: Point, tolerance: f32) {
        let bend = (from.0 - 2.0 * control.0 + to.0).hypot(from.1 - 2.0 * control.1 + to.1);
        let pieces = piece_count(0.25 * bend / tolerance);
        for piece in 1..=pieces {
            let t = piece as f32 / pieces as f32;
            let s = 1.0 - t;
            let mix = |a: f32, b: f32, c: f32| s * s * a + 2.0 * s * t * b + t * t * c;
            self.line_to((mix(from.0, control.0, to.0), mix(from.1, control.1, to.1)));
        }
    }

    fn cubic(&mut self, from: Point, controls: (Point, Point), to: Point, tolerance: f32) {
        let (first, second) = controls;
        let bend =
            |a: Point, b: Point, c: Point| (a.0 - 2.0 * b.0 + c.0).hypot(a.1 - 2.0 * b.1 + c.1);
        let most = bend(from, first, second).max(bend(first, second, to));
        let pieces = piece_count(0.75 * most / tolerance);
        for piece in 1..=pieces {
            let t = piece as f32 / pieces as f32;
            let s = 1.0 - t;
            let mix = |a: f32, b: f32, c: f32, d: f32| {
                s * s * s * a + 3.0 * s * s * t * b + 3.0 * s * t * t * c + t * t * t * d
            };
            self.line_to((
                mix(from.0, first.0, second.0, to.0),
                mix(from.1, first.1, second.1, to.1),
            ));
        }
    }

    /// An elliptical arc of path data, whose parameters name its ends instead of its center.
    fn arc(&mut self, from: Point, arc: &Arc, to: Point, tolerance: f32) {
        let (mut rx, mut ry) = (arc.radii.0.abs(), arc.radii.1.abs());
        if rx < 1e-6 || ry < 1e-6 || from == to {
            self.line_to(to);
            return;
        }
        let (sin, cos) = arc.rotation.to_radians().sin_cos();
        let half = ((from.0 - to.0) / 2.0, (from.1 - to.1) / 2.0);
        let (x, y) = (cos * half.0 + sin * half.1, cos * half.1 - sin * half.0);
        // Radii too small to reach both ends grow until they do.
        let reach = (x / rx).powi(2) + (y / ry).powi(2);
        if reach > 1.0 {
            rx *= reach.sqrt();
            ry *= reach.sqrt();
        }
        let below = (rx * y).powi(2) + (ry * x).powi(2);
        let offset = (((rx * ry).powi(2) - below).max(0.0) / below).sqrt();
        let offset = if arc.large == arc.sweep {
            -offset
        } else {
            offset
        };
        let center = (offset * rx * y / ry, -offset * ry * x / rx);
        let middle = ((from.0 + to.0) / 2.0, (from.1 + to.1) / 2.0);
        let start = ((y - center.1) / ry).atan2((x - center.0) / rx);
        let end = ((-y - center.1) / ry).atan2((-x - center.0) / rx);
        let mut sweep = end - start;
        if arc.sweep && sweep < 0.0 {
            sweep += std::f32::consts::TAU;
        } else if !arc.sweep && sweep > 0.0 {
            sweep -= std::f32::consts::TAU;
        }
        let pieces = arc_pieces(rx.max(ry), sweep, tolerance);
        for piece in 1..pieces {
            let angle = start + sweep * piece as f32 / pieces as f32;
            let (x, y) = (center.0 + rx * angle.cos(), center.1 + ry * angle.sin());
            self.line_to((middle.0 + cos * x - sin * y, middle.1 + sin * x + cos * y));
        }
        self.line_to(to);
    }
}

struct Arc {
    radii: Point,
    rotation: f32,
    large: bool,
    sweep: bool,
}

fn piece_count(squared: f32) -> usize {
    let pieces = squared.max(0.0).sqrt().ceil();
    if pieces.is_nan() {
        1
    } else {
        pieces.clamp(1.0, MAX_PIECES) as usize
    }
}

/// How many straight pieces an arc of `sweep` radians needs to stay within `tolerance`.
pub(super) fn arc_pieces(radius: f32, sweep: f32, tolerance: f32) -> usize {
    let step = 2.0 * (1.0 - (tolerance / radius).min(1.0)).acos();
    let pieces = (sweep.abs() / step.max(1e-3)).ceil();
    let least = (sweep.abs() / std::f32::consts::FRAC_PI_4).ceil().max(1.0);
    if pieces.is_nan() || least.is_nan() {
        1
    } else {
        pieces.clamp(least.min(8.0), 2.0 * MAX_PIECES) as usize
    }
}

/// The ellipse around `center`.
pub(super) fn ellipse(center: Point, radii: Point, tolerance: f32) -> Outline {
    let pieces = arc_pieces(radii.0.max(radii.1), std::f32::consts::TAU, tolerance);
    let points = (0..pieces)
        .map(|piece| {
            let (sin, cos) = (std::f32::consts::TAU * piece as f32 / pieces as f32).sin_cos();
            (center.0 + radii.0 * cos, center.1 + radii.1 * sin)
        })
        .collect();
    Outline {
        contours: vec![Contour {
            points,
            closed: true,
        }],
    }
}

/// The rectangle at `(x, y)`, with corners rounded by `radii`.
pub(super) fn rectangle((x, y): Point, (w, h): Point, radii: Point, tolerance: f32) -> Outline {
    let (rx, ry) = (radii.0.min(w / 2.0), radii.1.min(h / 2.0));
    let mut outline = Outline::default();
    if rx <= 0.0 || ry <= 0.0 {
        outline.move_to((x, y));
        for corner in [(x + w, y), (x + w, y + h), (x, y + h)] {
            outline.line_to(corner);
        }
        outline.close();
        return outline;
    }
    let corner = Arc {
        radii: (rx, ry),
        rotation: 0.0,
        large: false,
        sweep: true,
    };
    outline.move_to((x + rx, y));
    for (from, to) in [
        ((x + w - rx, y), (x + w, y + ry)),
        ((x + w, y + h - ry), (x + w - rx, y + h)),
        ((x + rx, y + h), (x, y + h - ry)),
        ((x, y + ry), (x + rx, y)),
    ] {
        outline.line_to(from);
        outline.arc(from, &corner, to, tolerance);
    }
    outline.close();
    outline
}

/// Where the next command of a path starts.
struct Cursor {
    at: Point,
    start: Point,
    /// The control point `S` and `T` reflect, and whether it is of a cubic curve.
    control: Option<(Point, bool)>,
    /// Whether commands go on with the last contour.
    open: bool,
}

/// The outline of `data`, the `d` of a `<path>`. `step` is asked before each command that draws
/// and stops the path when it returns `false`. An error in the data ends the path there, as the
/// standard says.
pub(super) fn parse(data: &str, tolerance: f32, step: &mut dyn FnMut() -> bool) -> Outline {
    let mut outline = Outline::default();
    let mut numbers = Numbers::new(data);
    let mut cursor = Cursor {
        at: (0.0, 0.0),
        start: (0.0, 0.0),
        control: None,
        open: false,
    };
    let mut command = None;
    while !numbers.at_end() {
        // Coordinates without a letter repeat the command before, except a closing.
        let Some(letter) = numbers.letter().or(command) else {
            break;
        };
        let moves = letter.eq_ignore_ascii_case(&b'm');
        if !moves && !step() {
            break;
        }
        if !cursor.open && !moves {
            if outline.contours.is_empty() {
                break;
            }
            outline.move_to(cursor.at);
            cursor.start = cursor.at;
            cursor.open = true;
        }
        let reached = draw(&mut outline, &mut numbers, &mut cursor, letter, tolerance)
            .filter(|(x, y)| x.is_finite() && y.is_finite());
        let Some(reached) = reached else {
            break;
        };
        cursor.at = reached;
        // More pairs after a move draw lines.
        command = match letter {
            b'm' => Some(b'l'),
            b'M' => Some(b'L'),
            b'z' | b'Z' => None,
            other => Some(other),
        };
    }
    outline
}

/// Adds what the command `letter` draws and returns where it ends, or `None` for bad data.
fn draw(
    outline: &mut Outline,
    numbers: &mut Numbers<'_>,
    cursor: &mut Cursor,
    letter: u8,
    tolerance: f32,
) -> Option<Point> {
    let at = cursor.at;
    let base = if letter.is_ascii_lowercase() {
        at
    } else {
        (0.0, 0.0)
    };
    let place = |(x, y): Point| (base.0 + x, base.1 + y);
    let before = cursor.control.take();
    // The last control point mirrored at the current one, when the curve before was alike.
    let reflected = |cubic: bool| {
        before
            .filter(|(_, held)| *held == cubic)
            .map_or(at, |((x, y), _)| (2.0 * at.0 - x, 2.0 * at.1 - y))
    };
    Some(match letter.to_ascii_lowercase() {
        b'm' => {
            let point = place(numbers.pair()?);
            outline.move_to(point);
            cursor.start = point;
            cursor.open = true;
            point
        }
        b'z' => {
            outline.close();
            cursor.open = false;
            cursor.start
        }
        b'l' => {
            let to = place(numbers.pair()?);
            outline.line_to(to);
            to
        }
        b'h' => {
            let to = (base.0 + numbers.number()?, at.1);
            outline.line_to(to);
            to
        }
        b'v' => {
            let to = (at.0, base.1 + numbers.number()?);
            outline.line_to(to);
            to
        }
        kind @ (b'c' | b's') => {
            let first = if kind == b'c' {
                place(numbers.pair()?)
            } else {
                reflected(true)
            };
            let second = place(numbers.pair()?);
            let to = place(numbers.pair()?);
            outline.cubic(at, (first, second), to, tolerance);
            cursor.control = Some((second, true));
            to
        }
        kind @ (b'q' | b't') => {
            let middle = if kind == b'q' {
                place(numbers.pair()?)
            } else {
                reflected(false)
            };
            let to = place(numbers.pair()?);
            outline.quadratic(at, middle, to, tolerance);
            cursor.control = Some((middle, false));
            to
        }
        b'a' => {
            let arc = Arc {
                radii: numbers.pair()?,
                rotation: numbers.number()?,
                large: numbers.flag()?,
                sweep: numbers.flag()?,
            };
            let to = place(numbers.pair()?);
            outline.arc(at, &arc, to, tolerance);
            to
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(data: &str) -> Vec<Vec<Point>> {
        parse(data, 0.1, &mut || true)
            .contours
            .into_iter()
            .map(|contour| contour.points)
            .collect()
    }

    #[test]
    fn commands_repeat_and_start_again_after_closing() {
        assert_eq!(
            points("M1 1 2 2h3v-1zl1 0m5 5l1 1"),
            [
                vec![(1.0, 1.0), (2.0, 2.0), (5.0, 2.0), (5.0, 1.0)],
                vec![(1.0, 1.0), (2.0, 1.0)],
                vec![(7.0, 6.0), (8.0, 7.0)],
            ]
        );
    }

    #[test]
    fn errors_keep_what_came_before() {
        assert_eq!(points("M0 0L1 1L2"), [[(0.0, 0.0), (1.0, 1.0)]]);
        assert_eq!(points("M0 0 5 5 z 3 3").len(), 1);
        assert!(points("L1 1").is_empty());
        assert!(points("\u{e9}").is_empty());
        assert_eq!(points("M0 0L1 1L1e39 0L3 3")[0].len(), 2);
    }

    #[test]
    fn curves_stay_close_to_their_shape() {
        // A circle of radius 10 drawn with arcs whose flags touch the next number.
        let circle = points("M10 0a10 10 0 01-20 0 10 10 0 1120 0z");
        assert_eq!(circle.len(), 1);
        for (x, y) in &circle[0] {
            assert!((x.hypot(*y) - 10.0).abs() < 0.01, "{x} {y}");
        }
        assert!(circle[0].len() > 16);
        // `S` and `T` go on smoothly from the curve before.
        let smooth = points("M0 0C0 10 10 10 10 0S20-10 20 0");
        assert!(smooth[0].iter().any(|(x, y)| *x > 10.0 && *y < -5.0));
        let smooth = points("M0 0Q5 10 10 0T20 0");
        assert!(smooth[0].iter().any(|(x, y)| *x > 10.0 && *y < -4.0));
    }

    #[test]
    fn the_budget_stops_a_path() {
        let mut left = 2;
        let outline = parse("M0 0L1 1L2 2L3 3", 0.1, &mut || {
            left -= 1;
            left >= 0
        });
        assert_eq!(outline.contours[0].points.len(), 3);
    }

    #[test]
    fn rounded_corners_take_at_most_half_a_side() {
        let outline = rectangle((0.0, 0.0), (10.0, 4.0), (50.0, 50.0), 0.05);
        for (x, y) in &outline.contours[0].points {
            assert!((-0.01..=10.01).contains(x) && (-0.01..=4.01).contains(y));
        }
        let square = rectangle((1.0, 2.0), (3.0, 4.0), (0.0, 0.0), 0.05);
        assert_eq!(square.contours[0].points.len(), 4);
    }
}
