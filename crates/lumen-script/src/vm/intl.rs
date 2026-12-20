//! A small `Intl`: `NumberFormat` and `DateTimeFormat` in English, in UTC (the VM's clock).
//!
//! Pages use them to format counts and durations (`new Intl.NumberFormat("en", {
//! minimumIntegerDigits: 2 }).format(5)` gives `"05"`) and to read the time zone
//! (`new Intl.DateTimeFormat().resolvedOptions().timeZone`). Other locales are formatted the
//! English way; options Lumen does not know are ignored. `Intl.Locale` parses a language tag
//! (`new Intl.Locale("pt-BR").region` is `"BR"`). `Intl.Segmenter`, `Intl.RelativeTimeFormat`
//! and `Intl.ListFormat` work in English too (see `intl_text`).
use super::intl_text::{self, Granularity, ListKind};
use super::{host_object_tag, ScriptValue};

const NUMBER_FORMAT_TAG: &str = "intl_number_format";
const DATE_TIME_FORMAT_TAG: &str = "intl_date_time_format";
const LOCALE_TAG: &str = "intl_locale";
const PLURAL_RULES_TAG: &str = "intl_plural_rules";
const SEGMENTER_TAG: &str = "intl_segmenter";
const RELATIVE_TIME_TAG: &str = "intl_relative_time_format";
const LIST_FORMAT_TAG: &str = "intl_list_format";

/// The most segments one `segment()` call gives.
const MAX_SEGMENTS: usize = 1 << 16;

/// Which `Intl` constructor is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IntlKind {
    NumberFormat,
    DateTimeFormat,
    Locale,
    PluralRules,
    Segmenter,
    RelativeTimeFormat,
    ListFormat,
}

/// Builds a formatter from the constructor's options (`options` are the own properties of its
/// second argument).
/// `supportedLocalesOf(locales)`: Lumen formats in English, so the English locales asked for.
pub(super) fn supported_locales_of(locales: Option<&ScriptValue>) -> ScriptValue {
    let requested = match locales {
        Some(ScriptValue::String(locale)) => vec![locale.to_string()],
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
            .map(|s| ScriptValue::String(s.into()))
            .collect::<Vec<_>>()
            .into(),
    )
}

pub(super) fn construct(
    kind: IntlKind,
    first: Option<&ScriptValue>,
    options: &[(String, ScriptValue)],
) -> ScriptValue {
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
            ScriptValue::Object(
                vec![
                    (
                        crate::dom_api::TAG_KEY.to_string(),
                        ScriptValue::String(NUMBER_FORMAT_TAG.to_string().into()),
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
                ]
                .into(),
            )
        }
        IntlKind::DateTimeFormat => ScriptValue::Object(
            vec![(
                crate::dom_api::TAG_KEY.to_string(),
                ScriptValue::String(DATE_TIME_FORMAT_TAG.to_string().into()),
            )]
            .into(),
        ),
        IntlKind::Locale => locale(first, &option),
        IntlKind::Segmenter => tagged(
            SEGMENTER_TAG,
            "__lumen_granularity",
            Granularity::parse(
                &option("granularity")
                    .map(|v| v.to_js_string())
                    .unwrap_or_default(),
            )
            .name(),
        ),
        IntlKind::RelativeTimeFormat => tagged(
            RELATIVE_TIME_TAG,
            "__lumen_numeric",
            if option("numeric").is_some_and(|v| v.to_js_string() == "auto") {
                "auto"
            } else {
                "always"
            },
        ),
        IntlKind::ListFormat => tagged(
            LIST_FORMAT_TAG,
            "__lumen_list_type",
            ListKind::parse(&option("type").map(|v| v.to_js_string()).unwrap_or_default()).name(),
        ),
        IntlKind::PluralRules => ScriptValue::Object(
            vec![
                (
                    crate::dom_api::TAG_KEY.to_string(),
                    ScriptValue::String(PLURAL_RULES_TAG.to_string().into()),
                ),
                (
                    "__lumen_ordinal".to_string(),
                    ScriptValue::Bool(
                        option("type").is_some_and(|kind| kind.to_js_string() == "ordinal"),
                    ),
                ),
            ]
            .into(),
        ),
    }
}

/// A formatter object with one option.
fn tagged(tag: &str, field: &str, value: &str) -> ScriptValue {
    ScriptValue::Object(
        vec![
            (
                crate::dom_api::TAG_KEY.to_string(),
                ScriptValue::String(tag.to_string().into()),
            ),
            (
                field.to_string(),
                ScriptValue::String(value.to_string().into()),
            ),
        ]
        .into(),
    )
}

/// `segmenter.segment(text)`: the segments as `{ segment, index, input[, isWordLike] }`
/// objects, in an array (which `for...of`, spread and `Array.from` iterate).
fn segment(text: &str, granularity: Granularity) -> ScriptValue {
    let items: Vec<ScriptValue> = intl_text::segments(text, granularity, MAX_SEGMENTS)
        .into_iter()
        .map(|piece| {
            let mut pairs = vec![
                (
                    "segment".to_string(),
                    ScriptValue::String(piece.text.into()),
                ),
                ("index".to_string(), ScriptValue::Number(piece.index as f64)),
                (
                    "input".to_string(),
                    ScriptValue::String(text.to_string().into()),
                ),
            ];
            if let Some(word_like) = piece.word_like {
                pairs.push(("isWordLike".to_string(), ScriptValue::Bool(word_like)));
            }
            ScriptValue::Object(pairs.into())
        })
        .collect();
    ScriptValue::Array(items.into())
}

/// `new Intl.Locale(tag, options)`: the language, script and region of a BCP 47 tag; options
/// `language`, `script` and `region` replace the tag's.
fn locale(
    first: Option<&ScriptValue>,
    option: &dyn Fn(&str) -> Option<ScriptValue>,
) -> ScriptValue {
    let tag = match first {
        Some(ScriptValue::Object(pairs)) if host_object_tag(pairs) == Some(LOCALE_TAG) => pairs
            .iter()
            .find(|(k, _)| k == "baseName")
            .map(|(_, v)| v.to_js_string())
            .unwrap_or_default(),
        Some(value) => value.to_js_string(),
        None => String::new(),
    };
    let mut language = String::new();
    let mut script = None;
    let mut region = None;
    for (index, part) in tag.split(['-', '_']).enumerate() {
        let alpha = part.bytes().all(|b| b.is_ascii_alphabetic());
        if index == 0 {
            language = part.to_ascii_lowercase();
        } else if part.len() == 4 && alpha && script.is_none() && region.is_none() {
            let mut name = part.to_ascii_lowercase();
            name[..1].make_ascii_uppercase();
            script = Some(name);
        } else if region.is_none()
            && ((part.len() == 2 && alpha)
                || (part.len() == 3 && part.bytes().all(|b| b.is_ascii_digit())))
        {
            region = Some(part.to_ascii_uppercase());
        } else {
            break;
        }
    }
    let text = |name: &str| option(name).map(|value| value.to_js_string());
    let language = text("language").unwrap_or(language);
    let script = text("script").or(script);
    let region = text("region").or(region);
    let base_name = [Some(language.clone()), script.clone(), region.clone()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("-");
    let optional = |value: Option<String>| {
        value.map_or(ScriptValue::Undefined, |s| ScriptValue::String(s.into()))
    };
    ScriptValue::Object(
        vec![
            (
                crate::dom_api::TAG_KEY.to_string(),
                ScriptValue::String(LOCALE_TAG.to_string().into()),
            ),
            (
                "baseName".to_string(),
                ScriptValue::String(base_name.into()),
            ),
            ("language".to_string(), ScriptValue::String(language.into())),
            ("script".to_string(), optional(script)),
            ("region".to_string(), optional(region)),
            ("calendar".to_string(), optional(text("calendar"))),
            ("hourCycle".to_string(), optional(text("hourCycle"))),
            (
                "numberingSystem".to_string(),
                optional(text("numberingSystem")),
            ),
        ]
        .into(),
    )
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
        (NUMBER_FORMAT_TAG, "format") => Some(ScriptValue::String(
            (format_number(
                args.first().map_or(f64::NAN, ScriptValue::to_number),
                number("__lumen_min_int") as usize,
                number("__lumen_min_frac") as usize,
                number("__lumen_max_frac") as usize,
                field("__lumen_grouping").is_none_or(|v| v.is_truthy()),
            ))
            .into(),
        )),
        (DATE_TIME_FORMAT_TAG, "format") => Some(ScriptValue::String(
            (format_date(args.first().map_or(f64::NAN, |value| match value {
                ScriptValue::Undefined => f64::NAN,
                other => other.to_number(),
            })))
            .into(),
        )),
        (LOCALE_TAG, "toString" | "valueOf") => field("baseName"),
        (SEGMENTER_TAG, "segment") => Some(segment(
            &args
                .first()
                .map(ScriptValue::to_js_string)
                .unwrap_or_default(),
            Granularity::parse(&field("__lumen_granularity")?.to_js_string()),
        )),
        (RELATIVE_TIME_TAG, "format") => intl_text::relative_time(
            args.first().map_or(f64::NAN, ScriptValue::to_number),
            &args
                .get(1)
                .map(ScriptValue::to_js_string)
                .unwrap_or_default(),
            field("__lumen_numeric").is_some_and(|v| v.to_js_string() == "auto"),
        )
        .map(|s| ScriptValue::String(s.into())),
        (LIST_FORMAT_TAG, "format") => {
            let items: Vec<String> = match args.first() {
                Some(ScriptValue::Array(list)) => list
                    .snapshot()
                    .iter()
                    .map(ScriptValue::to_js_string)
                    .collect(),
                _ => Vec::new(),
            };
            let kind = ListKind::parse(&field("__lumen_list_type")?.to_js_string());
            Some(ScriptValue::String(
                intl_text::list_format(&items, kind).into(),
            ))
        }
        (SEGMENTER_TAG | RELATIVE_TIME_TAG | LIST_FORMAT_TAG, "resolvedOptions") => {
            let mut options = vec![("locale".to_string(), ScriptValue::String("en-US".into()))];
            for (name, key) in [
                ("granularity", "__lumen_granularity"),
                ("numeric", "__lumen_numeric"),
                ("type", "__lumen_list_type"),
            ] {
                if let Some(value) = field(key) {
                    options.push((name.to_string(), value));
                }
            }
            if host_object_tag(pairs) == Some(RELATIVE_TIME_TAG) {
                options.push(("style".to_string(), ScriptValue::String("long".into())));
            }
            Some(ScriptValue::Object(options.into()))
        }
        (PLURAL_RULES_TAG, "select") => Some(ScriptValue::String(
            (plural_category(
                args.first().map_or(f64::NAN, ScriptValue::to_number),
                field("__lumen_ordinal").is_some_and(|v| v.is_truthy()),
            )
            .to_string())
            .into(),
        )),
        (PLURAL_RULES_TAG, "resolvedOptions") => {
            let ordinal = field("__lumen_ordinal").is_some_and(|v| v.is_truthy());
            let categories: &[&str] = if ordinal {
                &["few", "one", "two", "other"]
            } else {
                &["one", "other"]
            };
            Some(ScriptValue::Object(
                vec![
                    ("locale".to_string(), ScriptValue::String("en-US".into())),
                    (
                        "type".to_string(),
                        ScriptValue::String(
                            (if ordinal { "ordinal" } else { "cardinal" }.to_string()).into(),
                        ),
                    ),
                    (
                        "pluralCategories".to_string(),
                        ScriptValue::Array(
                            categories
                                .iter()
                                .map(|name| ScriptValue::String((*name).to_string().into()))
                                .collect::<Vec<_>>()
                                .into(),
                        ),
                    ),
                ]
                .into(),
            ))
        }
        (LOCALE_TAG, "maximize" | "minimize") => Some(ScriptValue::Object(pairs.to_vec().into())),
        (NUMBER_FORMAT_TAG | DATE_TIME_FORMAT_TAG, "resolvedOptions") => {
            let mut options = vec![
                ("locale".to_string(), ScriptValue::String("en-US".into())),
                (
                    "numberingSystem".to_string(),
                    ScriptValue::String("latn".into()),
                ),
            ];
            if host_object_tag(pairs) == Some(DATE_TIME_FORMAT_TAG) {
                options.push((
                    "calendar".to_string(),
                    ScriptValue::String("gregory".into()),
                ));
                options.push(("timeZone".to_string(), ScriptValue::String("UTC".into())));
            } else {
                for (name, key) in [
                    ("minimumIntegerDigits", "__lumen_min_int"),
                    ("minimumFractionDigits", "__lumen_min_frac"),
                    ("maximumFractionDigits", "__lumen_max_frac"),
                ] {
                    options.push((name.to_string(), ScriptValue::Number(number(key))));
                }
            }
            Some(ScriptValue::Object(options.into()))
        }
        _ => None,
    }
}

/// The English plural category of `n`: cardinal `one`/`other`, or ordinal `one` (1st),
/// `two` (2nd), `few` (3rd) and `other`.
fn plural_category(n: f64, ordinal: bool) -> &'static str {
    if !n.is_finite() {
        return "other";
    }
    if !ordinal {
        return if n == 1.0 { "one" } else { "other" };
    }
    if n.fract() != 0.0 {
        return "other";
    }
    let n = n.abs();
    let (last, last_two) = (n % 10.0, n % 100.0);
    match (last as u8, last_two as u8) {
        (1, two) if two != 11 => "one",
        (2, two) if two != 12 => "two",
        (3, two) if two != 13 => "few",
        _ => "other",
    }
}

/// English number formatting: grouping commas, a `.` decimal point, at least `min_int`
/// integer digits and between `min_frac` and `max_frac` fraction digits.
pub(super) fn format_number(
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
