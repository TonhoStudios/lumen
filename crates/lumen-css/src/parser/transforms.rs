//! Parsing of `transform` and `transform-origin`.

use super::{
    find_matching_paren, parse_css_math_scalar, parse_f32_finite, parse_length,
    split_top_level_commas, split_top_level_whitespace, CssLength,
};
use crate::transform::IndividualTransform;

/// One function of a `transform` list, before `em` and `rem` are resolved. Angles are in
/// degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TransformOp {
    Translate(CssLength, CssLength),
    Scale(f32, f32),
    Rotate(f32),
    Skew(f32, f32),
    Matrix([f32; 6]),
}

/// Units of angles and how many degrees each has. `grad` comes before `rad`, which ends it.
const ANGLE_UNITS: [(&str, f64); 4] = [
    ("deg", 1.0),
    ("grad", 0.9),
    ("rad", 180.0 / std::f64::consts::PI),
    ("turn", 360.0),
];

fn parse_translate_length(raw: &str) -> Option<CssLength> {
    let len = parse_length(raw, false)?;
    len.resolve_parts(16.0, 16.0)?;
    Some(len)
}

/// An angle in degrees: a number with a unit, a zero without one, or a math function.
fn parse_angle(raw: &str) -> Option<f32> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.ends_with(')') {
        let (degrees, percent) = parse_css_math_scalar(&angles_in_degrees(&lower)?)?;
        return (!percent).then_some(degrees);
    }
    for (unit, degrees) in ANGLE_UNITS {
        if let Some(number) = lower.strip_suffix(unit) {
            let angle = (f64::from(parse_f32_finite(number)?) * degrees) as f32;
            return angle.is_finite().then_some(angle);
        }
    }
    parse_f32_finite(&lower).filter(|angle| *angle == 0.0)
}

/// Writes each angle of a math function as its number of degrees; `None` when it has none.
fn angles_in_degrees(expression: &str) -> Option<String> {
    let bytes = expression.as_bytes();
    let mut out = String::with_capacity(expression.len());
    let mut found = false;
    let mut pos = 0;
    while pos < bytes.len() {
        let start = pos;
        let is_number = |b: u8| b.is_ascii_digit() || b == b'.';
        while pos < bytes.len() && is_number(bytes[pos]) {
            pos += 1;
        }
        if pos == start {
            let next = expression[pos..].chars().next()?;
            out.push(next);
            pos += next.len_utf8();
            continue;
        }
        let rest = &expression[pos..];
        let unit = ANGLE_UNITS.iter().find(|(unit, _)| rest.starts_with(unit));
        if let Some((unit, degrees)) = unit {
            let number: f64 = expression[start..pos].parse().ok()?;
            out.push_str(&format!("{:.6}", number * degrees));
            pos += unit.len();
            found = true;
        } else {
            out.push_str(&expression[start..pos]);
        }
    }
    found.then_some(out)
}

fn parse_numbers<const N: usize>(args: &[&str]) -> Option<[f32; N]> {
    if args.len() != N {
        return None;
    }
    let mut numbers = [0.0; N];
    for (number, arg) in numbers.iter_mut().zip(args) {
        *number = parse_f32_finite(arg)?;
    }
    Some(numbers)
}

/// The flat matrix of a `matrix3d()` that leaves depth alone.
fn flatten_matrix3d(m: [f32; 16]) -> Option<[f32; 6]> {
    let depth_free = [2, 3, 6, 7, 8, 9, 11].iter().all(|&i| m[i] == 0.0) && m[15] == 1.0;
    depth_free.then_some([m[0], m[1], m[4], m[5], m[12], m[13]])
}

/// Parses a CSS `transform` value: `none`, or a list of functions. Those of depth, which pages
/// add to have a box drawn by the GPU, leave a flat page as it is. A list with a function that
/// turns the box out of the page is refused.
pub(crate) fn parse_transform(input: &str) -> Option<Vec<TransformOp>> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }

    let bytes = trimmed.as_bytes();
    let mut pos = 0usize;
    let mut ops = Vec::new();

    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }

        let name_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_alphanumeric() {
            pos += 1;
        }
        if pos == name_start || bytes.get(pos) != Some(&b'(') {
            return None;
        }
        let name = trimmed[name_start..pos].to_ascii_lowercase();
        let close_idx = find_matching_paren(trimmed, pos)?;
        let args = split_top_level_commas(&trimmed[pos + 1..close_idx]);
        ops.push(parse_function(&name, &args)?);
        pos = close_idx + 1;
    }

    (!ops.is_empty()).then_some(ops)
}

fn parse_function(name: &str, args: &[&str]) -> Option<TransformOp> {
    const ZERO: CssLength = CssLength::Px(0.0);
    const NOTHING: TransformOp = TransformOp::Scale(1.0, 1.0);
    let length = parse_translate_length;
    // Depths have no size to take a percentage of.
    let depth = |raw: &str| parse_length(raw, false)?.resolve_px(16.0, 16.0);
    Some(match (name, args) {
        ("translate" | "translatex", [x]) => TransformOp::Translate(length(x)?, ZERO),
        ("translatey", [y]) => TransformOp::Translate(ZERO, length(y)?),
        ("translate", [x, y]) => TransformOp::Translate(length(x)?, length(y)?),
        ("translate3d", [x, y, z]) => {
            depth(z)?;
            TransformOp::Translate(length(x)?, length(y)?)
        }
        ("translatez", [z]) => {
            depth(z)?;
            NOTHING
        }
        ("perspective", [distance]) => {
            if !distance.trim().eq_ignore_ascii_case("none") {
                depth(distance)?;
            }
            NOTHING
        }
        ("scale", [both]) => {
            let factor = parse_f32_finite(both)?;
            TransformOp::Scale(factor, factor)
        }
        ("scale", [x, y]) => TransformOp::Scale(parse_f32_finite(x)?, parse_f32_finite(y)?),
        ("scale3d", [x, y, z]) => {
            parse_f32_finite(z)?;
            TransformOp::Scale(parse_f32_finite(x)?, parse_f32_finite(y)?)
        }
        ("scalex", [x]) => TransformOp::Scale(parse_f32_finite(x)?, 1.0),
        ("scaley", [y]) => TransformOp::Scale(1.0, parse_f32_finite(y)?),
        ("scalez", [z]) => {
            parse_f32_finite(z)?;
            NOTHING
        }
        ("rotate" | "rotatez", [angle]) => TransformOp::Rotate(parse_angle(angle)?),
        ("rotatex" | "rotatey", [angle]) => {
            if parse_angle(angle)? != 0.0 {
                return None;
            }
            NOTHING
        }
        ("rotate3d", [x, y, z, angle]) => {
            let angle = parse_angle(angle)?;
            match parse_numbers::<3>(&[x, y, z])? {
                [x, y, z] if x == 0.0 && y == 0.0 && z != 0.0 => {
                    TransformOp::Rotate(if z > 0.0 { angle } else { -angle })
                }
                _ if angle == 0.0 => NOTHING,
                _ => return None,
            }
        }
        ("skew" | "skewx", [x]) => TransformOp::Skew(parse_angle(x)?, 0.0),
        ("skewy", [y]) => TransformOp::Skew(0.0, parse_angle(y)?),
        ("skew", [x, y]) => TransformOp::Skew(parse_angle(x)?, parse_angle(y)?),
        ("matrix", args) => TransformOp::Matrix(parse_numbers(args)?),
        ("matrix3d", args) => TransformOp::Matrix(flatten_matrix3d(parse_numbers(args)?)?),
        _ => return None,
    })
}

/// Parses the value of `translate`, `rotate` or `scale`: an empty list for `none`, or the one
/// function it stands for. Turns out of the page are refused.
pub(crate) fn parse_individual_transform(
    property: IndividualTransform,
    input: &str,
) -> Option<Vec<TransformOp>> {
    let lower = input.trim().to_ascii_lowercase();
    if lower == "none" {
        return Some(Vec::new());
    }
    let parts = split_top_level_whitespace(&lower);
    let factor = |raw: &str| {
        let (number, percent) = match raw.strip_suffix('%') {
            Some(number) => (parse_f32_finite(number)?, true),
            None if raw.ends_with(')') => parse_css_math_scalar(raw)?,
            None => (parse_f32_finite(raw)?, false),
        };
        Some(if percent { number / 100.0 } else { number })
    };
    let op = match (property, parts.as_slice()) {
        (IndividualTransform::Translate, [x]) => parse_function("translate", &[x])?,
        (IndividualTransform::Translate, [x, y]) => parse_function("translate", &[x, y])?,
        (IndividualTransform::Translate, [x, y, z]) => parse_function("translate3d", &[x, y, z])?,
        (IndividualTransform::Rotate, [angle] | ["z", angle] | [angle, "z"]) => {
            TransformOp::Rotate(parse_angle(angle)?)
        }
        (IndividualTransform::Rotate, ["x" | "y", angle] | [angle, "x" | "y"]) => {
            parse_function("rotatex", &[angle])?
        }
        (IndividualTransform::Rotate, [x, y, z, angle]) => {
            match parse_angle(angle) {
                Some(_) => parse_function("rotate3d", &[x, y, z, angle])?,
                // The angle may also come first.
                None => parse_function("rotate3d", &[y, z, angle, x])?,
            }
        }
        (IndividualTransform::Scale, [both]) => TransformOp::Scale(factor(both)?, factor(both)?),
        (IndividualTransform::Scale, [x, y]) => TransformOp::Scale(factor(x)?, factor(y)?),
        (IndividualTransform::Scale, [x, y, z]) => {
            factor(z)?;
            TransformOp::Scale(factor(x)?, factor(y)?)
        }
        _ => return None,
    };
    Some(vec![op])
}

/// Parses a CSS `transform-origin` value: one or two positions, and a depth that is checked
/// and left out.
pub(crate) fn parse_transform_origin(input: &str) -> Option<(CssLength, CssLength)> {
    let lower = input.trim().to_ascii_lowercase();
    let mut parts = split_top_level_whitespace(&lower);
    if parts.len() == 3 {
        let depth = parts.pop()?;
        parse_length(depth, false)?.resolve_px(16.0, 16.0)?;
    }
    let (x, y) = match parts.as_slice() {
        [y @ ("top" | "bottom")] => ("center", *y),
        [x] => (*x, "center"),
        [y @ ("top" | "bottom"), x @ ("left" | "right" | "center")]
        | [y @ "center", x @ ("left" | "right")] => (*x, *y),
        [x, y] => (*x, *y),
        _ => return None,
    };
    let along = |token: &str, start: &str, end: &str| {
        if token == start {
            Some(CssLength::Percent(0.0))
        } else if token == end {
            Some(CssLength::Percent(100.0))
        } else if token == "center" {
            Some(CssLength::Percent(50.0))
        } else {
            parse_translate_length(token)
        }
    };
    Some((along(x, "left", "right")?, along(y, "top", "bottom")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn functions_of_depth_leave_the_rest_of_the_list_alone() {
        let moved = |x, y| TransformOp::Translate(x, y);
        let half = CssLength::Percent(-50.0);
        assert_eq!(
            parse_transform("translateY(-50%) scale(1) translateZ(0)"),
            parse_transform("translateY(-50%) scale(1) scale(1)")
        );
        assert_eq!(
            parse_transform("translate3d(-20px, -50%, 0px)"),
            Some(vec![moved(CssLength::Px(-20.0), half)])
        );
        assert_eq!(
            parse_transform("matrix3d(1,2,0,0, 3,4,0,0, 0,0,1,0, 5,6,0,1)"),
            Some(vec![TransformOp::Matrix([1.0, 2.0, 3.0, 4.0, 5.0, 6.0])])
        );
        for flat in [
            "perspective(500px) rotateX(0deg)",
            "scale3d(1, 1, 1) rotate(0)",
            "rotate3d(1, 1, 0, 0deg)",
        ] {
            assert!(parse_transform(flat).is_some(), "{flat}");
        }
        for refused in [
            "rotateX(5deg)",
            "rotateY(180deg)",
            "rotate3d(1, 0, 0, 5deg)",
            "matrix(1, 0, 0, 1)",
            "matrix3d(1,0,0,0, 0,1,0,0, 0,0,1,0.5, 0,0,0,1)",
            "translate3d(1px, 2px)",
            "translateZ(x)",
            "translateZ(5%)",
            "translate3d(1px, 2px, 3%)",
        ] {
            assert_eq!(parse_transform(refused), None, "{refused}");
        }
    }

    #[test]
    fn turns_and_skews_read_every_angle_unit() {
        for (text, degrees) in [
            ("45deg", 45.0),
            ("-0.5turn", -180.0),
            ("100GRAD", 90.0),
            ("3.14159265rad", 180.0),
            ("0", 0.0),
            ("calc(45deg * 2)", 90.0),
            ("calc(0.25turn - 30deg)", 60.0),
        ] {
            let Some([TransformOp::Rotate(angle)]) = parse_transform(&format!("rotate({text})"))
                .as_deref()
                .map(|ops| [ops[0]])
            else {
                panic!("{text}");
            };
            assert!((angle - degrees).abs() < 1e-3, "{text}: {angle}");
        }
        assert_eq!(
            parse_transform("skew(10deg) skewY(5deg) skew(1deg, 2deg) rotateZ(3deg)"),
            Some(vec![
                TransformOp::Skew(10.0, 0.0),
                TransformOp::Skew(0.0, 5.0),
                TransformOp::Skew(1.0, 2.0),
                TransformOp::Rotate(3.0)
            ])
        );
        for refused in [
            "rotate(45)",
            "rotate(45px)",
            "rotate()",
            "rotate(NaNdeg)",
            "rotate(1e39deg)",
            "rotate(calc(2 * 3))",
            "rotate(calc(1deg / 0))",
            "rotate(é)",
            "rotate(calc(é1deg))",
            "rotate(1deg, 2deg)",
            "skew(1deg, 2deg, 3deg)",
            "matrix(1, 1, 0, inf, 0, 0)",
            "rotate(4deg",
            "rotate(4deg) spin(1)",
        ] {
            assert_eq!(parse_transform(refused), None, "{refused}");
        }
    }

    #[test]
    fn individual_properties_read_their_own_forms() {
        use IndividualTransform::{Rotate, Scale, Translate};
        let half = CssLength::Percent(-50.0);
        let zero = CssLength::Px(0.0);
        for (property, text, expected) in [
            (Translate, "-50%", TransformOp::Translate(half, zero)),
            (Translate, "-50% 0", TransformOp::Translate(half, zero)),
            (Translate, "0 -50% 3px", TransformOp::Translate(zero, half)),
            (Rotate, "90deg", TransformOp::Rotate(90.0)),
            (Rotate, "Z 0.5turn", TransformOp::Rotate(180.0)),
            (Rotate, "0 0 -1 90deg", TransformOp::Rotate(-90.0)),
            (Rotate, "90deg 0 0 1", TransformOp::Rotate(90.0)),
            (Scale, "2", TransformOp::Scale(2.0, 2.0)),
            (Scale, "50% 1", TransformOp::Scale(0.5, 1.0)),
            (Scale, "-1 1 1", TransformOp::Scale(-1.0, 1.0)),
        ] {
            assert_eq!(
                parse_individual_transform(property, text),
                Some(vec![expected]),
                "{text}"
            );
        }
        assert_eq!(parse_individual_transform(Scale, "None"), Some(Vec::new()));
        for (property, text) in [
            (Translate, ""),
            (Translate, "1"),
            (Translate, "1px 2px 3%"),
            (Translate, "1px 2px 3px 4px"),
            (Translate, "1px, 2px"),
            (Rotate, "45"),
            (Rotate, "x 45deg"),
            (Rotate, "1 0 0 45deg"),
            (Rotate, "1 0 45deg"),
            (Scale, "2px"),
            (Scale, "inf"),
            (Scale, "1 2 3 4"),
        ] {
            assert_eq!(parse_individual_transform(property, text), None, "{text}");
        }
    }

    #[test]
    fn origins_take_keywords_in_either_order() {
        use CssLength::{Percent, Px};
        for (text, expected) in [
            ("center", (Percent(50.0), Percent(50.0))),
            ("top", (Percent(50.0), Percent(0.0))),
            ("bottom right", (Percent(100.0), Percent(100.0))),
            ("LEFT 10px", (Percent(0.0), Px(10.0))),
            ("20% 5px 3px", (Percent(20.0), Px(5.0))),
            ("center left", (Percent(0.0), Percent(50.0))),
        ] {
            assert_eq!(parse_transform_origin(text), Some(expected), "{text}");
        }
        for refused in [
            "",
            "up",
            "left left",
            "1px 2px 3%",
            "1px 2px 3px 4px",
            "10px left",
        ] {
            assert_eq!(parse_transform_origin(refused), None, "{refused}");
        }
    }
}
