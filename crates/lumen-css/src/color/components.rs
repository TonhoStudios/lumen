//! Splits the arguments of a CSS color function and reads its components.

use crate::parser::parse_css_math_scalar;

/// One component of a color function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Component {
    Number(f64),
    Percent(f64),
    /// An angle, in degrees.
    Angle(f64),
    /// The `none` keyword: a missing component.
    None,
}

/// The arguments of a color function: three components and an optional alpha.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Arguments {
    pub components: [Component; 3],
    pub alpha: Option<Component>,
    /// Written with commas (`rgb(1, 2, 3)`), which forbids `none`.
    pub legacy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token<'a> {
    Value(&'a str),
    Comma,
    Slash,
}

/// Splits top-level whitespace, commas and slashes, keeping nested functions whole.
fn tokenize(inner: &str) -> Option<Vec<Token<'_>>> {
    let mut tokens = Vec::new();
    let mut depth = 0usize;
    let mut start: Option<usize> = None;
    for (index, ch) in inner.char_indices() {
        match ch {
            '(' => {
                depth += 1;
                start.get_or_insert(index);
            }
            ')' => {
                depth = depth.checked_sub(1)?;
            }
            ',' | '/' if depth == 0 => {
                if let Some(s) = start.take() {
                    tokens.push(Token::Value(&inner[s..index]));
                }
                tokens.push(if ch == ',' {
                    Token::Comma
                } else {
                    Token::Slash
                });
            }
            c if c.is_ascii_whitespace() && depth == 0 => {
                if let Some(s) = start.take() {
                    tokens.push(Token::Value(&inner[s..index]));
                }
            }
            _ => {
                start.get_or_insert(index);
            }
        }
    }
    if depth != 0 {
        return None;
    }
    if let Some(s) = start {
        tokens.push(Token::Value(&inner[s..]));
    }
    Some(tokens)
}

/// Reads `a b c [/ alpha]`, or `a, b, c[, alpha]` when `allow_legacy` is set.
pub(crate) fn parse_arguments(inner: &str, allow_legacy: bool) -> Option<Arguments> {
    let tokens = tokenize(inner)?;
    let legacy = tokens.contains(&Token::Comma);
    let values: Vec<&str> = if legacy {
        if !allow_legacy || tokens.contains(&Token::Slash) {
            return None;
        }
        // Values and commas must alternate: v , v , v [, v]
        let mut values = Vec::with_capacity(4);
        for (index, token) in tokens.iter().enumerate() {
            match (index % 2, token) {
                (0, Token::Value(v)) => values.push(*v),
                (1, Token::Comma) => {}
                _ => return None,
            }
        }
        if tokens.len() % 2 == 0 {
            return None;
        }
        values
    } else {
        let mut values = Vec::with_capacity(4);
        let mut slash_at = None;
        for token in &tokens {
            match token {
                Token::Value(v) => values.push(*v),
                Token::Slash if slash_at.is_none() && values.len() == 3 => {
                    slash_at = Some(values.len());
                }
                _ => return None,
            }
        }
        if slash_at.is_some() != (values.len() == 4) {
            return None;
        }
        values
    };
    if values.len() != 3 && values.len() != 4 {
        return None;
    }
    let mut components = [Component::None; 3];
    for (slot, value) in components.iter_mut().zip(&values) {
        *slot = parse_component(value)?;
    }
    let alpha = match values.get(3) {
        Some(value) => Some(parse_component(value)?),
        None => None,
    };
    if legacy && (components.contains(&Component::None) || alpha == Some(Component::None)) {
        return None;
    }
    Some(Arguments {
        components,
        alpha,
        legacy,
    })
}

pub(crate) fn parse_component(token: &str) -> Option<Component> {
    let t = token.trim();
    if t == "none" {
        return Some(Component::None);
    }
    if t.ends_with(')') {
        let (value, percent) = parse_css_math_scalar(t)?;
        let value = f64::from(value);
        return Some(if percent {
            Component::Percent(value)
        } else {
            Component::Number(value)
        });
    }
    if let Some(number) = t.strip_suffix('%') {
        return number_value(number).map(Component::Percent);
    }
    for (unit, to_degrees) in [
        ("deg", 1.0),
        ("grad", 0.9),
        ("rad", 180.0 / std::f64::consts::PI),
        ("turn", 360.0),
    ] {
        if let Some(number) = t.strip_suffix(unit) {
            return number_value(number).map(|n| Component::Angle(n * to_degrees));
        }
    }
    number_value(t).map(Component::Number)
}

fn number_value(text: &str) -> Option<f64> {
    let valid = !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'));
    if !valid {
        return None;
    }
    text.parse::<f64>().ok().filter(|v| v.is_finite())
}

impl Component {
    /// A number, or a percentage scaled so that 100% is `percent_reference`.
    pub(crate) fn scalar(self, percent_reference: f64) -> Option<Option<f64>> {
        match self {
            Self::Number(n) => Some(Some(n)),
            Self::Percent(p) => Some(Some(p / 100.0 * percent_reference)),
            Self::None => Some(None),
            Self::Angle(_) => None,
        }
    }

    /// A hue in degrees: a number or an angle.
    pub(crate) fn hue(self) -> Option<Option<f64>> {
        match self {
            Self::Number(n) | Self::Angle(n) => Some(Some(n.rem_euclid(360.0))),
            Self::None => Some(None),
            Self::Percent(_) => None,
        }
    }

    /// An alpha value clamped to 0..=1.
    pub(crate) fn alpha(self) -> Option<Option<f64>> {
        self.scalar(1.0)
            .map(|value| value.map(|a| a.clamp(0.0, 1.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_modern_and_legacy_arguments() {
        let modern = parse_arguments("10 20% none / 50%", true).unwrap();
        assert_eq!(
            modern.components,
            [
                Component::Number(10.0),
                Component::Percent(20.0),
                Component::None
            ]
        );
        assert_eq!(modern.alpha, Some(Component::Percent(50.0)));
        assert!(!modern.legacy);

        let legacy = parse_arguments("120deg, 50%, 25%, .5", true).unwrap();
        assert!(legacy.legacy);
        assert_eq!(legacy.components[0], Component::Angle(120.0));
        assert_eq!(legacy.alpha, Some(Component::Number(0.5)));
    }

    #[test]
    fn rejects_malformed_arguments() {
        for bad in [
            "1 2",
            "1 2 3 4",
            "1 2 3 /",
            "1 / 2 3",
            "1, 2 3",
            "1, 2, 3 / 4",
            "1,,2,3",
            "none, 2, 3",
            "1 2 3 / 4 / 5",
            "1px 2 3",
            "calc(1 2 3",
        ] {
            assert_eq!(parse_arguments(bad, true), None, "{bad}");
        }
        assert_eq!(parse_arguments("1, 2, 3", false), None);
    }

    #[test]
    fn evaluates_math_and_angle_units() {
        assert_eq!(
            parse_component("calc(10% * 2)"),
            Some(Component::Percent(20.0))
        );
        assert_eq!(parse_component("calc(1 + 2)"), Some(Component::Number(3.0)));
        assert_eq!(parse_component("0.5turn"), Some(Component::Angle(180.0)));
        assert_eq!(parse_component("200grad"), Some(Component::Angle(180.0)));
        assert!(
            matches!(parse_component("3.14159265rad"), Some(Component::Angle(a)) if (a - 180.0).abs() < 1e-4)
        );
        assert_eq!(parse_component("inf"), None);
        assert_eq!(parse_component("1e400"), None);
    }
}
