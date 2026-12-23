//! Points, affine transforms and the number syntax of SVG attributes.

/// A point in some coordinate system of the drawing.
pub(super) type Point = (f32, f32);

/// The transform `(x, y) -> (a x + c y + e, b x + d y + f)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Affine {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Affine {
    pub const IDENTITY: Self = Self::new(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);

    pub const fn new(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Self {
        Self { a, b, c, d, e, f }
    }

    pub const fn translate(x: f32, y: f32) -> Self {
        Self::new(1.0, 0.0, 0.0, 1.0, x, y)
    }

    pub const fn scale(x: f32, y: f32) -> Self {
        Self::new(x, 0.0, 0.0, y, 0.0, 0.0)
    }

    fn rotate(degrees: f32) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Self::new(cos, sin, -sin, cos, 0.0, 0.0)
    }

    /// The transform that applies `inner` first and `self` after it.
    pub fn then_inner(self, inner: Self) -> Self {
        Self::new(
            self.a * inner.a + self.c * inner.b,
            self.b * inner.a + self.d * inner.b,
            self.a * inner.c + self.c * inner.d,
            self.b * inner.c + self.d * inner.d,
            self.a * inner.e + self.c * inner.f + self.e,
            self.b * inner.e + self.d * inner.f + self.f,
        )
    }

    pub fn apply(self, (x, y): Point) -> Point {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    /// The inverse transform, unless this one flattens the plane.
    pub fn inverse(self) -> Option<Self> {
        let det = self.a * self.d - self.b * self.c;
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        let (a, b, c, d) = (self.d / det, -self.b / det, -self.c / det, self.a / det);
        Some(Self::new(
            a,
            b,
            c,
            d,
            -(a * self.e + c * self.f),
            -(b * self.e + d * self.f),
        ))
    }

    /// How much lengths grow, on average.
    pub fn mean_scale(self) -> f32 {
        (self.a * self.d - self.b * self.c).abs().sqrt()
    }

    pub fn is_finite(self) -> bool {
        [self.a, self.b, self.c, self.d, self.e, self.f]
            .iter()
            .all(|value| value.is_finite())
    }
}

/// Reads the numbers of an attribute such as `d`, `points` or `transform`, where separators may
/// be left out (`1-2.5.5`).
pub(super) struct Numbers<'a> {
    text: &'a str,
    pos: usize,
}

impl<'a> Numbers<'a> {
    pub const fn new(text: &'a str) -> Self {
        Self { text, pos: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn skip_separators(&mut self) {
        while self
            .peek()
            .is_some_and(|byte| byte.is_ascii_whitespace() || byte == b',')
        {
            self.pos += 1;
        }
    }

    fn skip_digits(&mut self) -> usize {
        let start = self.pos;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.pos += 1;
        }
        self.pos - start
    }

    /// What was not read yet.
    fn rest(&self) -> &'a str {
        self.text.get(self.pos..).unwrap_or_default()
    }

    pub fn at_end(&mut self) -> bool {
        self.skip_separators();
        self.rest().is_empty()
    }

    /// The next character when it is a letter, as path commands are.
    pub fn letter(&mut self) -> Option<u8> {
        self.skip_separators();
        let byte = self.peek().filter(u8::is_ascii_alphabetic)?;
        self.pos += 1;
        Some(byte)
    }

    /// An arc flag: one `0` or `1`, which the next number may follow at once.
    pub fn flag(&mut self) -> Option<bool> {
        self.skip_separators();
        let flag = match self.peek()? {
            b'0' => false,
            b'1' => true,
            _ => return None,
        };
        self.pos += 1;
        Some(flag)
    }

    pub fn number(&mut self) -> Option<f32> {
        self.skip_separators();
        let start = self.pos;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        let mut digits = self.skip_digits();
        if self.peek() == Some(b'.') {
            self.pos += 1;
            digits += self.skip_digits();
        }
        if digits == 0 {
            self.pos = start;
            return None;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let mark = self.pos;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if self.skip_digits() == 0 {
                self.pos = mark;
            }
        }
        let text = self.text.get(start..self.pos)?;
        text.parse::<f32>().ok().filter(|value| value.is_finite())
    }

    pub fn pair(&mut self) -> Option<Point> {
        Some((self.number()?, self.number()?))
    }
}

/// A length attribute in user units. Percentages are parts of `whole`.
pub(super) fn length(text: &str, whole: f32) -> Option<f32> {
    let mut numbers = Numbers::new(text);
    let value = numbers.number()?;
    let factor = match numbers.rest().trim().to_ascii_lowercase().as_str() {
        "" | "px" => 1.0,
        "%" => whole / 100.0,
        "em" | "rem" | "pc" => 16.0,
        "ex" => 8.0,
        "pt" => 4.0 / 3.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        _ => return None,
    };
    Some(value * factor).filter(|value| value.is_finite())
}

/// A `transform` attribute: the functions of the list, the first one outermost.
pub(super) fn parse_transform(text: &str) -> Option<Affine> {
    let mut total = Affine::IDENTITY;
    let mut rest = text.trim();
    while !rest.is_empty() {
        let (name, after) = rest.split_once('(')?;
        let (arguments, after) = after.split_once(')')?;
        let mut numbers = Numbers::new(arguments);
        let mut values = Vec::with_capacity(6);
        while let Some(value) = numbers.number() {
            values.push(value);
            // `rotate(45deg)`, `translate(3px)`: the unit is the default one.
            while numbers.letter().is_some() {}
        }
        let at = |index: usize| values.get(index).copied();
        let next = match name.trim().to_ascii_lowercase().as_str() {
            "matrix" => Affine::new(at(0)?, at(1)?, at(2)?, at(3)?, at(4)?, at(5)?),
            "translate" => Affine::translate(at(0)?, at(1).unwrap_or(0.0)),
            "translatex" => Affine::translate(at(0)?, 0.0),
            "translatey" => Affine::translate(0.0, at(0)?),
            "scale" => Affine::scale(at(0)?, at(1).or(at(0))?),
            "rotate" => {
                let turn = Affine::rotate(at(0)?);
                match (at(1), at(2)) {
                    (Some(x), Some(y)) => Affine::translate(x, y)
                        .then_inner(turn)
                        .then_inner(Affine::translate(-x, -y)),
                    _ => turn,
                }
            }
            "skewx" => Affine::new(1.0, 0.0, at(0)?.to_radians().tan(), 1.0, 0.0, 0.0),
            "skewy" => Affine::new(1.0, at(0)?.to_radians().tan(), 0.0, 1.0, 0.0, 0.0),
            _ => return None,
        };
        total = total.then_inner(next);
        rest = after.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
    }
    total.is_finite().then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_need_no_separators() {
        let mut numbers = Numbers::new("1-2.5.5,1e2 -.5e-1z");
        let read: Vec<f32> = std::iter::from_fn(|| numbers.number()).collect();
        assert_eq!(read, [1.0, -2.5, 0.5, 100.0, -0.05]);
        assert_eq!(numbers.letter(), Some(b'z'));
        assert!(numbers.at_end());
    }

    #[test]
    fn transforms_apply_the_last_function_first() {
        let transform = parse_transform("translate(10 20), scale(2) rotate(90)").unwrap();
        let (x, y) = transform.apply((1.0, 0.0));
        assert!((x - 10.0).abs() < 1e-4 && (y - 22.0).abs() < 1e-4);
        let (x, y) = transform.inverse().unwrap().apply((x, y));
        assert!((x - 1.0).abs() < 1e-4 && y.abs() < 1e-4);
        assert_eq!(parse_transform("scale(NaN)"), None);
        assert_eq!(parse_transform("translate(1"), None);
        assert_eq!(Affine::scale(0.0, 1.0).inverse(), None);
    }

    #[test]
    fn lengths_have_units() {
        assert_eq!(length("12px", 0.0), Some(12.0));
        assert_eq!(length(" 50% ", 32.0), Some(16.0));
        assert_eq!(length("1e2", 0.0), Some(100.0));
        assert_eq!(length("2em", 0.0), Some(32.0));
        assert_eq!(length("auto", 0.0), None);
        assert_eq!(length("", 0.0), None);
    }
}
