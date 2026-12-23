//! 2D affine transforms, as CSS `transform` and the display list use them.

use crate::Rect;

/// The transform `(x, y) -> (a x + c y + e, b x + d y + f)`.
///
/// Its numbers are `f64`: they multiply page coordinates, which grow with the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

/// Determinants under this flatten the plane: what is drawn through them has no visible area.
const SINGULAR: f64 = 1e-12;

impl Affine {
    /// The transform that changes nothing.
    pub const IDENTITY: Self = Self::new([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    /// The transform with the numbers of CSS `matrix(a, b, c, d, e, f)`.
    #[must_use]
    pub const fn new([a, b, c, d, e, f]: [f64; 6]) -> Self {
        Self { a, b, c, d, e, f }
    }

    /// Moves by `(x, y)`.
    #[must_use]
    pub const fn translate(x: f64, y: f64) -> Self {
        Self::new([1.0, 0.0, 0.0, 1.0, x, y])
    }

    /// Scales both axes by `factor`.
    #[must_use]
    pub const fn scale(factor: f64) -> Self {
        Self::new([factor, 0.0, 0.0, factor, 0.0, 0.0])
    }

    /// The transform that applies `inner` first and `self` after it.
    #[must_use]
    pub fn then_inner(self, inner: Self) -> Self {
        Self {
            a: self.a * inner.a + self.c * inner.b,
            b: self.b * inner.a + self.d * inner.b,
            c: self.a * inner.c + self.c * inner.d,
            d: self.b * inner.c + self.d * inner.d,
            e: self.a * inner.e + self.c * inner.f + self.e,
            f: self.b * inner.e + self.d * inner.f + self.f,
        }
    }

    /// This transform, written for coordinates seen from `(x, y)`, for the coordinates that
    /// point is given in.
    #[must_use]
    pub fn at(self, x: f64, y: f64) -> Self {
        Self::translate(x, y)
            .then_inner(self)
            .then_inner(Self::translate(-x, -y))
    }

    /// Where `(x, y)` goes.
    #[must_use]
    pub fn apply(self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    /// The transform that undoes this one, or `None` when this one flattens the plane or is
    /// not finite.
    #[must_use]
    pub fn inverse(self) -> Option<Self> {
        let det = self.a * self.d - self.b * self.c;
        if !self.is_finite() || !det.is_finite() || det.abs() < SINGULAR {
            return None;
        }
        let (a, b, c, d) = (self.d / det, -self.b / det, -self.c / det, self.a / det);
        let inverse = Self {
            a,
            b,
            c,
            d,
            e: -(a * self.e + c * self.f),
            f: -(b * self.e + d * self.f),
        };
        inverse.is_finite().then_some(inverse)
    }

    /// Whether every number is finite.
    #[must_use]
    pub fn is_finite(self) -> bool {
        [self.a, self.b, self.c, self.d, self.e, self.f]
            .iter()
            .all(|value| value.is_finite())
    }

    /// Whether this only moves, up to rounding.
    #[must_use]
    pub fn is_translation(self) -> bool {
        const ROUNDING: f64 = 1e-6;
        (self.a - 1.0).abs() < ROUNDING
            && (self.d - 1.0).abs() < ROUNDING
            && self.b.abs() < ROUNDING
            && self.c.abs() < ROUNDING
    }

    /// Whether upright rectangles stay upright and unmirrored.
    #[must_use]
    pub fn keeps_boxes(self) -> bool {
        self.b == 0.0 && self.c == 0.0 && self.a > 0.0 && self.d > 0.0
    }

    /// How much the axis that grows most grows.
    #[must_use]
    pub fn largest_scale(self) -> f64 {
        self.a.hypot(self.b).max(self.c.hypot(self.d))
    }

    /// The smallest upright rectangle around where `rect` goes.
    #[must_use]
    pub fn map_rect(self, rect: Rect) -> Rect {
        let (x0, y0) = (f64::from(rect.x), f64::from(rect.y));
        let (x1, y1) = (x0 + f64::from(rect.width), y0 + f64::from(rect.height));
        let span = |along_x: f64, along_y: f64, offset: f64| {
            let (p, q) = (along_x * x0, along_x * x1);
            let (r, s) = (along_y * y0, along_y * y1);
            (p.min(q) + r.min(s) + offset, p.max(q) + r.max(s) + offset)
        };
        let (left, right) = span(self.a, self.c, self.e);
        let (top, bottom) = span(self.b, self.d, self.f);
        Rect::new(
            left as f32,
            top as f32,
            (right - left) as f32,
            (bottom - top) as f32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUARTER: Affine = Affine::new([0.0, 1.0, -1.0, 0.0, 0.0, 0.0]);

    #[test]
    fn composition_applies_the_inner_transform_first() {
        let both = Affine::translate(10.0, 20.0).then_inner(QUARTER);
        assert_eq!(both.apply(1.0, 0.0), (10.0, 21.0));
        let undone = both.inverse().unwrap().apply(10.0, 21.0);
        assert_eq!(undone, (1.0, 0.0));
    }

    #[test]
    fn a_transform_placed_at_a_point_keeps_the_point() {
        let turned = QUARTER.at(5.0, 7.0);
        assert_eq!(turned.apply(5.0, 7.0), (5.0, 7.0));
        assert_eq!(turned.apply(6.0, 7.0), (5.0, 8.0));
    }

    #[test]
    fn flat_and_broken_transforms_have_no_inverse() {
        assert_eq!(Affine::scale(0.0).inverse(), None);
        assert_eq!(Affine::scale(f64::NAN).inverse(), None);
        assert_eq!(Affine::scale(f64::INFINITY).inverse(), None);
        assert_eq!(Affine::scale(f64::MAX).inverse(), None);
        assert_eq!(
            Affine::new([1.0, 1.0, 1.0, 1.0, 0.0, 0.0]).inverse(),
            None,
            "a line"
        );
        assert!(Affine::translate(f64::MAX, 0.0).inverse().is_some());
    }

    #[test]
    fn rectangles_map_to_their_bounds() {
        let rect = Rect::new(1.0, 2.0, 10.0, 4.0);
        assert_eq!(QUARTER.map_rect(rect), Rect::new(-6.0, 1.0, 4.0, 10.0));
        let mirrored = Affine::new([-2.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        assert_eq!(mirrored.map_rect(rect), Rect::new(-22.0, 2.0, 20.0, 4.0));
        assert!(!mirrored.keeps_boxes() && Affine::scale(2.0).keeps_boxes());
    }
}
