//! Computed `transform` and `transform-origin` values.
//!
//! A computed transform keeps its list of functions instead of one matrix: percentages wait for
//! the size of the box, and animations go function by function, so that `rotate(0deg)` to
//! `rotate(360deg)` is a whole turn.

use std::sync::Arc;

/// The numbers of CSS `matrix(a, b, c, d, e, f)`: `(x, y)` goes to
/// `(a x + c y + e, b x + d y + f)`.
pub type TransformMatrix = [f64; 6];

const IDENTITY: TransformMatrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// How deep mixes of transforms may nest: each time a transition between lists that do not
/// match is turned around before it ends, its start is a mix itself.
const MAX_MIX_DEPTH: usize = 8;

/// A length and a percentage of the size of the box, as a fraction.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LengthPercentage {
    pub px: f32,
    pub fraction: f32,
}

impl LengthPercentage {
    /// `px` pixels.
    #[must_use]
    pub const fn px(px: f32) -> Self {
        Self { px, fraction: 0.0 }
    }

    /// `fraction` of the size of the box.
    #[must_use]
    pub const fn fraction(fraction: f32) -> Self {
        Self { px: 0.0, fraction }
    }

    fn resolve(self, size: f32) -> f64 {
        f64::from(self.px) + f64::from(self.fraction) * f64::from(size)
    }

    fn lerp(self, to: Self, t: f32) -> Self {
        Self {
            px: lerp(self.px, to.px, t),
            fraction: lerp(self.fraction, to.fraction, t),
        }
    }
}

/// One function of a `transform` list. Angles are in degrees.
#[derive(Debug, Clone, PartialEq)]
pub enum TransformFunction {
    Translate(LengthPercentage, LengthPercentage),
    Scale(f32, f32),
    Rotate(f32),
    Skew(f32, f32),
    Matrix([f32; 6]),
    /// The way between two lists whose functions do not match, found from their matrices.
    Mix(Arc<TransformMix>),
}

/// The transform a fraction `t` of the way between two lists.
#[derive(Debug, Clone, PartialEq)]
pub struct TransformMix {
    from: CssTransform,
    to: CssTransform,
    t: f32,
}

impl TransformFunction {
    fn matrix(&self, width: f32, height: f32) -> TransformMatrix {
        match self {
            Self::Translate(x, y) => [1.0, 0.0, 0.0, 1.0, x.resolve(width), y.resolve(height)],
            Self::Scale(x, y) => [f64::from(*x), 0.0, 0.0, f64::from(*y), 0.0, 0.0],
            Self::Rotate(degrees) => rotation(f64::from(*degrees)),
            Self::Skew(x, y) => [
                1.0,
                f64::from(*y).to_radians().tan(),
                f64::from(*x).to_radians().tan(),
                1.0,
                0.0,
                0.0,
            ],
            Self::Matrix(numbers) => numbers.map(f64::from),
            Self::Mix(mix) => mix.matrix(width, height),
        }
    }

    /// The function a fraction `t` of the way to `to`, when the two are of the same kind.
    fn interpolate(&self, to: &Self, t: f32) -> Option<Self> {
        Some(match (self, to) {
            (Self::Translate(ax, ay), Self::Translate(bx, by)) => {
                Self::Translate(ax.lerp(*bx, t), ay.lerp(*by, t))
            }
            (Self::Scale(ax, ay), Self::Scale(bx, by)) => {
                Self::Scale(lerp(*ax, *bx, t), lerp(*ay, *by, t))
            }
            (Self::Rotate(a), Self::Rotate(b)) => Self::Rotate(lerp(*a, *b, t)),
            (Self::Skew(ax, ay), Self::Skew(bx, by)) => {
                Self::Skew(lerp(*ax, *bx, t), lerp(*ay, *by, t))
            }
            _ => return None,
        })
    }

    /// The function of this kind that changes nothing.
    fn neutral(&self) -> Option<Self> {
        Some(match self {
            Self::Translate(..) => {
                Self::Translate(LengthPercentage::default(), LengthPercentage::default())
            }
            Self::Scale(..) => Self::Scale(1.0, 1.0),
            Self::Rotate(_) => Self::Rotate(0.0),
            Self::Skew(..) => Self::Skew(0.0, 0.0),
            Self::Matrix(_) | Self::Mix(_) => return None,
        })
    }

    fn mix_depth(&self) -> usize {
        match self {
            Self::Mix(mix) => 1 + mix.from.mix_depth().max(mix.to.mix_depth()),
            _ => 0,
        }
    }
}

/// A computed `transform`: `none`, or a list of functions, the first one outermost. Clones
/// share the list, behind one thin pointer: every style and box holds one of these.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CssTransform(Option<Arc<Vec<TransformFunction>>>);

impl CssTransform {
    /// `transform: none`.
    pub const NONE: Self = Self(None);

    /// The transform of a list; `none` when it is empty.
    #[must_use]
    pub fn new(functions: Vec<TransformFunction>) -> Self {
        Self((!functions.is_empty()).then(|| Arc::new(functions)))
    }

    /// Whether this is `none`. Any list, even one that changes nothing, makes the box a
    /// stacking context and the containing block of the positioned boxes in it.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        self.0.is_none()
    }

    /// The functions, the first one outermost.
    #[must_use]
    pub fn functions(&self) -> &[TransformFunction] {
        self.0
            .as_ref()
            .map_or(&[], |functions| functions.as_slice())
    }

    /// The matrix of the list for a box of the given size, without its `transform-origin`.
    /// May not be finite.
    #[must_use]
    pub fn matrix(&self, width: f32, height: f32) -> TransformMatrix {
        self.functions().iter().fold(IDENTITY, |total, function| {
            multiply(total, function.matrix(width, height))
        })
    }

    /// The matrix for a box of the given size, in coordinates measured from its top left
    /// corner, that keeps `origin` (by default its middle) where [`Self::matrix`] moves it.
    #[must_use]
    pub fn matrix_around(
        &self,
        origin: Option<&TransformOrigin>,
        width: f32,
        height: f32,
    ) -> TransformMatrix {
        let (x, y) = origin.copied().unwrap_or_default().resolve(width, height);
        let [a, b, c, d, e, f] = self.matrix(width, height);
        [a, b, c, d, e + x - (a * x + c * y), f + y - (b * x + d * y)]
    }

    /// The transform a fraction `t` of the way from `self` to `to` (CSS Transforms,
    /// interpolation of transforms).
    #[must_use]
    pub fn interpolate(&self, to: &Self, t: f32) -> Self {
        if t <= 0.0 || self == to {
            return self.clone();
        }
        if t >= 1.0 {
            return to.clone();
        }
        let (from_list, to_list) = (self.functions(), to.functions());
        let count = from_list.len().max(to_list.len());
        let mut functions = Vec::with_capacity(count);
        for index in 0..count {
            // The shorter list goes on with functions that change nothing.
            let step = match (from_list.get(index), to_list.get(index)) {
                (Some(a), Some(b)) => a.interpolate(b, t),
                (Some(a), None) => a.neutral().and_then(|b| a.interpolate(&b, t)),
                (None, Some(b)) => b.neutral().and_then(|a| a.interpolate(b, t)),
                (None, None) => None,
            };
            let Some(step) = step else {
                // From here on the lists do not match: their matrices are mixed.
                let rest = |list: &[TransformFunction]| {
                    Self::new(list.get(index..).unwrap_or_default().to_vec())
                };
                let mix = TransformMix {
                    from: rest(from_list),
                    to: rest(to_list),
                    t,
                };
                if mix.from.mix_depth().max(mix.to.mix_depth()) >= MAX_MIX_DEPTH {
                    return if t < 0.5 { self.clone() } else { to.clone() };
                }
                functions.push(TransformFunction::Mix(Arc::new(mix)));
                break;
            };
            functions.push(step);
        }
        Self::new(functions)
    }

    fn mix_depth(&self) -> usize {
        self.functions()
            .iter()
            .map(TransformFunction::mix_depth)
            .max()
            .unwrap_or(0)
    }
}

impl TransformMix {
    fn matrix(&self, width: f32, height: f32) -> TransformMatrix {
        let (from, to) = (
            self.from.matrix(width, height),
            self.to.matrix(width, height),
        );
        match (Parts::of(from), Parts::of(to)) {
            (Some(a), Some(b)) => a.towards(b, f64::from(self.t)).matrix(),
            // A flat matrix has no way there: the change happens at once.
            _ if self.t < 0.5 => from,
            _ => to,
        }
    }
}

/// One of the properties that move, turn or size a box on their own, in the order they apply
/// around `transform`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndividualTransform {
    Translate,
    Rotate,
    Scale,
}

impl IndividualTransform {
    pub const ALL: [Self; 3] = [Self::Translate, Self::Rotate, Self::Scale];

    /// The property called `name`, in lower case.
    #[must_use]
    pub fn from_property(name: &str) -> Option<Self> {
        Some(match name {
            "translate" => Self::Translate,
            "rotate" => Self::Rotate,
            "scale" => Self::Scale,
            _ => return None,
        })
    }
}

/// The computed `translate`, `rotate` and `scale`. Few boxes have any, and those that do not
/// keep nothing.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IndividualTransforms(Option<Arc<[CssTransform; 3]>>);

impl IndividualTransforms {
    /// Whether all three are `none`.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        self.0.is_none()
    }

    /// The value of one property: `none`, or its one function.
    #[must_use]
    pub fn get(&self, property: IndividualTransform) -> &CssTransform {
        const NONE: &CssTransform = &CssTransform::NONE;
        self.0
            .as_ref()
            .map_or(NONE, |values| &values[property as usize])
    }

    /// Sets the value of one property.
    pub fn set(&mut self, property: IndividualTransform, value: CssTransform) {
        if *self.get(property) == value {
            return;
        }
        let mut values = self.0.as_deref().cloned().unwrap_or_default();
        values[property as usize] = value;
        self.0 = values
            .iter()
            .any(|value| !value.is_none())
            .then(|| Arc::new(values));
    }

    /// `transform` with these around it: `translate` outermost, then `rotate`, then `scale`.
    #[must_use]
    pub fn around(&self, transform: &CssTransform) -> CssTransform {
        let Some(values) = &self.0 else {
            return transform.clone();
        };
        CssTransform::new(
            values
                .iter()
                .chain([transform])
                .flat_map(CssTransform::functions)
                .cloned()
                .collect(),
        )
    }
}

/// A computed `transform-origin`, from the top left corner of the box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformOrigin {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
}

impl Default for TransformOrigin {
    fn default() -> Self {
        Self {
            x: LengthPercentage::fraction(0.5),
            y: LengthPercentage::fraction(0.5),
        }
    }
}

impl TransformOrigin {
    /// The origin in a box of the given size.
    #[must_use]
    pub fn resolve(self, width: f32, height: f32) -> (f64, f64) {
        (self.x.resolve(width), self.y.resolve(height))
    }
}

/// A matrix as a movement, a turn, what remains of the shape, and a scale, applied from the
/// last to the first.
#[derive(Debug, Clone, Copy)]
struct Parts {
    movement: [f64; 2],
    degrees: f64,
    shape: [f64; 4],
    scale: [f64; 2],
}

impl Parts {
    fn of([a, b, c, d, e, f]: TransformMatrix) -> Option<Self> {
        let det = a * d - b * c;
        if ![a, b, c, d, e, f, det].iter().all(|v| v.is_finite()) || det.abs() < 1e-12 {
            return None;
        }
        let mut scale = [a.hypot(b), c.hypot(d)];
        if det < 0.0 {
            // A mirrored matrix: mirror the axis that is turned the most.
            let axis = usize::from(a >= d);
            scale[axis] = -scale[axis];
        }
        let (a, b, c, d) = (a / scale[0], b / scale[0], c / scale[1], d / scale[1]);
        let degrees = b.atan2(a).to_degrees();
        let back = rotation(-degrees);
        let [a, b, c, d, ..] = multiply(back, [a, b, c, d, 0.0, 0.0]);
        Some(Self {
            movement: [e, f],
            degrees,
            shape: [a, b, c, d],
            scale,
        })
    }

    fn towards(mut self, mut to: Self, t: f64) -> Self {
        // Mirrored on one axis and on the other: the same as a half turn apart.
        if (self.scale[0] < 0.0 && to.scale[1] < 0.0) || (self.scale[1] < 0.0 && to.scale[0] < 0.0)
        {
            self.scale = self.scale.map(|v| -v);
            self.degrees += if self.degrees < 0.0 { 180.0 } else { -180.0 };
        }
        // The shorter way around.
        if (self.degrees - to.degrees).abs() > 180.0 {
            if self.degrees > to.degrees {
                self.degrees -= 360.0;
            } else {
                to.degrees -= 360.0;
            }
        }
        let mix = |a: f64, b: f64| a + (b - a) * t;
        Self {
            movement: [0, 1].map(|i| mix(self.movement[i], to.movement[i])),
            degrees: mix(self.degrees, to.degrees),
            shape: [0, 1, 2, 3].map(|i| mix(self.shape[i], to.shape[i])),
            scale: [0, 1].map(|i| mix(self.scale[i], to.scale[i])),
        }
    }

    fn matrix(self) -> TransformMatrix {
        let [a, b, c, d] = self.shape;
        let turned = multiply(rotation(self.degrees), [a, b, c, d, 0.0, 0.0]);
        let [a, b, c, d, ..] = multiply(turned, [self.scale[0], 0.0, 0.0, self.scale[1], 0.0, 0.0]);
        [a, b, c, d, self.movement[0], self.movement[1]]
    }
}

/// The matrix of a turn; quarter turns are exact, so upright boxes stay upright.
fn rotation(degrees: f64) -> TransformMatrix {
    let turn = degrees.rem_euclid(360.0);
    let (sin, cos) = if turn == 0.0 {
        (0.0, 1.0)
    } else if turn == 90.0 {
        (1.0, 0.0)
    } else if turn == 180.0 {
        (0.0, -1.0)
    } else if turn == 270.0 {
        (-1.0, 0.0)
    } else {
        turn.to_radians().sin_cos()
    };
    [cos, sin, -sin, cos, 0.0, 0.0]
}

fn multiply(m: TransformMatrix, n: TransformMatrix) -> TransformMatrix {
    [
        m[0] * n[0] + m[2] * n[1],
        m[1] * n[0] + m[3] * n[1],
        m[0] * n[2] + m[2] * n[3],
        m[1] * n[2] + m[3] * n[3],
        m[0] * n[4] + m[2] * n[5] + m[4],
        m[1] * n[4] + m[3] * n[5] + m[5],
    ]
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;
    use TransformFunction::{Matrix, Rotate, Scale, Skew, Translate};

    fn list(functions: &[TransformFunction]) -> CssTransform {
        CssTransform::new(functions.to_vec())
    }

    fn px(x: f32, y: f32) -> TransformFunction {
        Translate(LengthPercentage::px(x), LengthPercentage::px(y))
    }

    #[track_caller]
    fn assert_close(actual: TransformMatrix, expected: TransformMatrix) {
        for (a, b) in actual.iter().zip(expected) {
            assert!((a - b).abs() < 1e-4, "{actual:?} is not {expected:?}");
        }
    }

    #[test]
    fn functions_compose_from_the_last_to_the_first() {
        assert_close(
            list(&[px(10.0, 20.0), Rotate(90.0), Scale(2.0, 3.0)]).matrix(0.0, 0.0),
            [0.0, 2.0, -3.0, 0.0, 10.0, 20.0],
        );
        assert_close(
            list(&[Scale(2.0, 3.0), px(10.0, 20.0)]).matrix(0.0, 0.0),
            [2.0, 0.0, 0.0, 3.0, 20.0, 60.0],
        );
        assert_close(
            list(&[Skew(45.0, 0.0)]).matrix(0.0, 0.0),
            [1.0, 0.0, 1.0, 1.0, 0.0, 0.0],
        );
        assert_eq!(CssTransform::NONE.matrix(5.0, 5.0), IDENTITY);
    }

    #[test]
    fn percentages_and_the_origin_wait_for_the_size() {
        let half = Translate(
            LengthPercentage::fraction(-0.5),
            LengthPercentage::fraction(1.0),
        );
        assert_close(
            list(&[half]).matrix(200.0, 50.0),
            [1.0, 0.0, 0.0, 1.0, -100.0, 50.0],
        );
        // The middle stays where it is; a given origin stays instead.
        let turned = list(&[Rotate(90.0)]);
        assert_close(
            turned.matrix_around(None, 40.0, 20.0),
            [0.0, 1.0, -1.0, 0.0, 30.0, -10.0],
        );
        let corner = TransformOrigin {
            x: LengthPercentage::px(0.0),
            y: LengthPercentage::px(0.0),
        };
        assert_close(
            turned.matrix_around(Some(&corner), 40.0, 20.0),
            [0.0, 1.0, -1.0, 0.0, 0.0, 0.0],
        );
    }

    #[test]
    fn matching_lists_change_function_by_function() {
        let from = list(&[Rotate(0.0)]);
        let to = list(&[Rotate(360.0)]);
        assert_eq!(from.interpolate(&to, 0.25), list(&[Rotate(90.0)]));
        // `none` stands for functions that change nothing, and a shorter list goes on with them.
        assert_eq!(
            CssTransform::NONE.interpolate(&list(&[px(8.0, 0.0), Scale(3.0, 1.0)]), 0.5),
            list(&[px(4.0, 0.0), Scale(2.0, 1.0)])
        );
        assert_eq!(
            list(&[px(8.0, 0.0), Scale(3.0, 1.0)]).interpolate(&list(&[px(0.0, 0.0)]), 0.5),
            list(&[px(4.0, 0.0), Scale(2.0, 1.0)])
        );
        assert_eq!(from.interpolate(&to, 0.0), from);
        assert_eq!(from.interpolate(&to, 1.0), to);
    }

    #[test]
    fn other_lists_mix_their_matrices() {
        let from = list(&[Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])]);
        let to = list(&[px(10.0, 0.0), Rotate(90.0)]);
        let (sin, cos) = 45f64.to_radians().sin_cos();
        assert_close(
            from.interpolate(&to, 0.5).matrix(0.0, 0.0),
            [cos, sin, -sin, cos, 5.0, 0.0],
        );
        // The ends of a mix are the ends of the way, mirrored and skewed ones too.
        for end in [
            list(&[Matrix([-1.0, 0.5, 0.25, 2.0, 3.0, 4.0])]),
            list(&[Rotate(200.0), Skew(20.0, 0.0), Scale(-1.0, 2.0)]),
        ] {
            assert_close(
                from.interpolate(&end, 0.999_999).matrix(0.0, 0.0),
                end.matrix(0.0, 0.0),
            );
        }
        // A flat end is jumped to.
        let flat = list(&[Matrix([0.0; 6])]);
        assert_close(from.interpolate(&flat, 0.4).matrix(0.0, 0.0), IDENTITY);
        assert_close(from.interpolate(&flat, 0.6).matrix(0.0, 0.0), [0.0; 6]);
    }

    #[test]
    fn mixes_of_mixes_stay_shallow() {
        let ends = [list(&[Rotate(10.0)]), list(&[Scale(2.0, 2.0)])];
        let mut current = ends[0].clone();
        for step in 0..1000 {
            current = current.interpolate(&ends[step % 2], 0.4);
            assert!(current.mix_depth() <= MAX_MIX_DEPTH);
        }
        assert!(current.matrix(1.0, 1.0).iter().all(|v| v.is_finite()));
    }

    #[test]
    fn functions_stay_small() {
        assert!(std::mem::size_of::<TransformFunction>() <= 32);
        assert!(std::mem::size_of::<CssTransform>() <= 8);
    }
}
