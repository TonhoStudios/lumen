//! A small `Intl`: `NumberFormat` and `DateTimeFormat` in English, in UTC (the VM's clock).
//!
//! Pages use them to format counts and durations (`new Intl.NumberFormat("en", {
//! minimumIntegerDigits: 2 }).format(5)` gives `"05"`) and to read the time zone
//! (`new Intl.DateTimeFormat().resolvedOptions().timeZone`). Other locales are formatted the
//! English way; options Lumen does not know are ignored.
use super::{host_object_tag, ScriptValue};

const NUMBER_FORMAT_TAG: &str = "intl_number_format";
const DATE_TIME_FORMAT_TAG: &str = "intl_date_time_format";

/// Which `Intl` constructor is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IntlKind {
    NumberFormat,
    DateTimeFormat,
}

/// Builds a formatter from the constructor's options (`options` are the own properties of its
/// second argument).
/// `supportedLocalesOf(locales)`: Lumen formats in English, so the English locales asked for.
pub(super) fn supported_locales_of(locales: Option<&ScriptValue>) -> ScriptValue {
    let requested = match locales {
        Some(ScriptValue::String(locale)) => vec![locale.clone()],
        Some(ScriptValue::Array(list)) => list
            .snapshot()
            .iter()
            .map(ScriptValue::to_js_string)
            .collect(),
        _ => Vec::new(),
    };
    ScriptValue::Array(
        requested
            .into_iter()
            .filter(|locale| {
                locale
                    .get(..2)
                    .is_some_and(|lang| lang.eq_ignore_ascii_case("en"))
                    && matches!(locale.as_bytes().get(2), None | Some(b'-' | b'_'))
            })
            .map(ScriptValue::String)
            .collect::<Vec<_>>()
            .into(),
    )
}

pub(super) fn construct(kind: IntlKind, options: &[(String, ScriptValue)]) -> ScriptValue {
    let option = |name: &str| {
        options
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    let digits = |name: &str, default: f64, max: f64| {
        option(name)
            .map(|v| v.to_number())
            .filter(|n| n.is_finite())
            .map_or(default, |n| n.clamp(0.0, max).trunc())
    };
    match kind {
        IntlKind::NumberFormat => {
            let min_frac = digits("minimumFractionDigits", 0.0, 100.0);
            let max_frac = digits("maximumFractionDigits", min_frac.max(3.0), 100.0).max(min_frac);
            let grouping = option("useGrouping").is_none_or(|v| v.is_truthy());
            ScriptValue::Object(vec![
                (
                    crate::dom_api::TAG_KEY.to_string(),
                    ScriptValue::String(NUMBER_FORMAT_TAG.to_string()),
                ),
                (
                    "__lumen_min_int".to_string(),
                    ScriptValue::Number(digits("minimumIntegerDigits", 1.0, 21.0).max(1.0)),
                ),
                (
                    "__lumen_min_frac".to_string(),
                    ScriptValue::Number(min_frac),
                ),
                (
                    "__lumen_max_frac".to_string(),
                    ScriptValue::Number(max_frac),
                ),
                ("__lumen_grouping".to_string(), ScriptValue::Bool(grouping)),
            ])
        }
        IntlKind::DateTimeFormat => ScriptValue::Object(vec![(
            crate::dom_api::TAG_KEY.to_string(),
            ScriptValue::String(DATE_TIME_FORMAT_TAG.to_string()),
        )]),
    }
}

/// A method of a formatter, or `None` when `pairs` is not one (or the method is unknown).
pub(super) fn call_method(
    pairs: &[(String, ScriptValue)],
    method: &str,
    args: &[ScriptValue],
) -> Option<ScriptValue> {
    let field = |name: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    let number = |name: &str| field(name).map_or(0.0, |v| v.to_number());
    match (host_object_tag(pairs)?, method) {
        (NUMBER_FORMAT_TAG, "format") => Some(ScriptValue::String(format_number(
            args.first().map_or(f64::NAN, ScriptValue::to_number),
            number("__lumen_min_int") as usize,
            number("__lumen_min_frac") as usize,
            number("__lumen_max_frac") as usize,
            field("__lumen_grouping").is_none_or(|v| v.is_truthy()),
        ))),
        (DATE_TIME_FORMAT_TAG, "format") => Some(ScriptValue::String(format_date(
            args.first().map_or(f64::NAN, |value| match value {
                ScriptValue::Undefined => f64::NAN,
                other => other.to_number(),
            }),
        ))),
        (NUMBER_FORMAT_TAG | DATE_TIME_FORMAT_TAG, "resolvedOptions") => {
            let mut options = vec![
                (
                    "locale".to_string(),
                    ScriptValue::String("en-US".to_string()),
                ),
                (
                    "numberingSystem".to_string(),
                    ScriptValue::String("latn".to_string()),
                ),
            ];
            if host_object_tag(pairs) == Some(DATE_TIME_FORMAT_TAG) {
                options.push((
                    "calendar".to_string(),
                    ScriptValue::String("gregory".to_string()),
                ));
                options.push((
                    "timeZone".to_string(),
                    ScriptValue::String("UTC".to_string()),
                ));
            } else {
                for (name, key) in [
                    ("minimumIntegerDigits", "__lumen_min_int"),
                    ("minimumFractionDigits", "__lumen_min_frac"),
                    ("maximumFractionDigits", "__lumen_max_frac"),
                ] {
                    options.push((name.to_string(), ScriptValue::Number(number(key))));
                }
            }
            Some(ScriptValue::Object(options))
        }
        _ => None,
    }
}

/// English number formatting: grouping commas, a `.` decimal point, at least `min_int`
/// integer digits and between `min_frac` and `max_frac` fraction digits.
fn format_number(
    value: f64,
    min_int: usize,
    min_frac: usize,
    max_frac: usize,
    grouping: bool,
) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-∞" } else { "∞" }.to_string();
    }
    let fixed = format!("{:.*}", max_frac.min(20), value.abs());
    let (int_part, frac_part) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let mut frac = frac_part.to_string();
    while frac.len() > min_frac && frac.ends_with('0') {
        frac.pop();
    }
    let mut int_digits = int_part.to_string();
    while int_digits.len() < min_int {
        int_digits.insert(0, '0');
    }
    if grouping {
        let mut grouped = String::with_capacity(int_digits.len() + int_digits.len() / 3);
        for (index, ch) in int_digits.chars().enumerate() {
            if index > 0 && (int_digits.len() - index) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(ch);
        }
        int_digits = grouped;
    }
    let has_nonzero_digit = int_digits
        .chars()
        .chain(frac.chars())
        .any(|c| c.is_ascii_digit() && c != '0');
    let negative = value < 0.0 && has_nonzero_digit;
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    out.push_str(&int_digits);
    if !frac.is_empty() {
        out.push('.');
        out.push_str(&frac);
    }
    out
}

/// `M/D/YYYY` in UTC, as `en-US` formats a date by default; the current time without one.
fn format_date(ms: f64) -> String {
    let ms = if ms.is_nan() {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_millis() as f64)
    } else {
        ms
    };
    let field = |name: &str| crate::date::read(ms, name);
    let (year, month, day) = (
        field("getUTCFullYear"),
        field("getUTCMonth"),
        field("getUTCDate"),
    );
    if year.is_nan() {
        return "Invalid Date".to_string();
    }
    format!("{}/{}/{}", month as i64 + 1, day as i64, year as i64)
}

#[cfg(test)]
mod tests {
    use super::format_number;

    #[test]
    fn numbers_are_formatted_the_english_way() {
        assert_eq!(format_number(1234567.891, 1, 0, 3, true), "1,234,567.891");
        assert_eq!(format_number(5.0, 2, 0, 3, true), "05");
        assert_eq!(format_number(-0.0004, 1, 0, 3, true), "0");
        assert_eq!(format_number(-12.5, 1, 2, 2, false), "-12.50");
        assert_eq!(format_number(f64::NAN, 1, 0, 3, true), "NaN");
    }
}
