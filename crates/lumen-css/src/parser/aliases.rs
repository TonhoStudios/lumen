//! Properties that are other names for the ones the cascade knows: logical properties, which
//! Lumen resolves for left-to-right horizontal text, vendor prefixes and simple shorthands.

use super::{is_known_property, split_top_level_whitespace};

/// Logical property groups as `(prefix, suffix)` of their physical names: `margin-inline-start`
/// is `margin` + `left`, `border-block-end-color` is `border` + `bottom` + `-color`.
const SIDES: &[(&str, &str)] = &[
    ("margin", ""),
    ("padding", ""),
    ("border", ""),
    ("border", "-width"),
    ("border", "-style"),
    ("border", "-color"),
];

const RENAMED: &[(&str, &str)] = &[
    ("inline-size", "width"),
    ("block-size", "height"),
    ("min-inline-size", "min-width"),
    ("min-block-size", "min-height"),
    ("max-inline-size", "max-width"),
    ("max-block-size", "max-height"),
    ("border-start-start-radius", "border-top-left-radius"),
    ("border-start-end-radius", "border-top-right-radius"),
    ("border-end-start-radius", "border-bottom-left-radius"),
    ("border-end-end-radius", "border-bottom-right-radius"),
    ("inset-inline-start", "left"),
    ("inset-inline-end", "right"),
    ("inset-block-start", "top"),
    ("inset-block-end", "bottom"),
    ("grid-gap", "gap"),
    ("grid-row-gap", "row-gap"),
    ("grid-column-gap", "column-gap"),
    ("place-items", "align-items"),
];

/// The declarations `property: value` stands for, or `None` when it is not another name for
/// something.
pub(super) fn expand(property: &str, value: &str) -> Option<Vec<(String, String)>> {
    if property.starts_with("--") {
        return None;
    }
    if let Some((_, physical)) = RENAMED.iter().find(|(name, _)| *name == property) {
        let first = split_top_level_whitespace(value).first().copied();
        let value = match (property, first) {
            // The second value is for `justify-items`.
            ("place-items", Some(first)) => first,
            _ => value,
        };
        return Some(vec![((*physical).to_string(), value.to_string())]);
    }
    match property {
        "inset-inline" => return Some(pair(value, "left", "right")),
        "inset-block" => return Some(pair(value, "top", "bottom")),
        "flex-flow" => return Some(flex_flow(value)),
        "grid-area" => return grid_area(value),
        "place-content" => {
            let tokens = split_top_level_whitespace(value);
            let justify = tokens.last()?;
            return Some(vec![("justify-content".into(), (*justify).to_string())]);
        }
        _ => {}
    }
    if let Some(plain) = property
        .strip_prefix("-webkit-")
        .or_else(|| property.strip_prefix("-moz-"))
    {
        return is_known_property(plain).then(|| vec![(plain.to_string(), value.to_string())]);
    }
    for (prefix, suffix) in SIDES {
        let Some(rest) = property
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
        else {
            continue;
        };
        let name = |side: &str| format!("{prefix}-{side}{suffix}");
        let one = |side| Some(vec![(name(side), value.to_string())]);
        let both = |first, second| {
            // `border-inline: 1px solid red` is one value for both sides.
            if *prefix == "border" && suffix.is_empty() {
                let value = value.to_string();
                Some(vec![(name(first), value.clone()), (name(second), value)])
            } else {
                Some(pair(value, &name(first), &name(second)))
            }
        };
        match rest {
            "-inline-start" => return one("left"),
            "-inline-end" => return one("right"),
            "-block-start" => return one("top"),
            "-block-end" => return one("bottom"),
            "-inline" => return both("left", "right"),
            "-block" => return both("top", "bottom"),
            _ => {}
        }
    }
    None
}

/// Gives the first value to `first` and the second, or the same one, to `second`.
fn pair(value: &str, first: &str, second: &str) -> Vec<(String, String)> {
    let tokens = split_top_level_whitespace(value);
    let a = tokens.first().copied().unwrap_or(value);
    let b = tokens.get(1).copied().unwrap_or(a);
    vec![
        (first.to_string(), a.to_string()),
        (second.to_string(), b.to_string()),
    ]
}

fn flex_flow(value: &str) -> Vec<(String, String)> {
    split_top_level_whitespace(value)
        .into_iter()
        .map(|token| {
            let name = if token.to_ascii_lowercase().contains("wrap") {
                "flex-wrap"
            } else {
                "flex-direction"
            };
            (name.to_string(), token.to_string())
        })
        .collect()
}

/// `row / column / row-end / column-end`. Named areas are not laid out, so they say nothing.
fn grid_area(value: &str) -> Option<Vec<(String, String)>> {
    let names = [
        "grid-row-start",
        "grid-column-start",
        "grid-row-end",
        "grid-column-end",
    ];
    value.contains('/').then(|| {
        names
            .iter()
            .zip(value.split('/'))
            .map(|(name, line)| ((*name).to_string(), line.trim().to_string()))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded(property: &str, value: &str) -> String {
        expand(property, value)
            .unwrap_or_default()
            .iter()
            .map(|(name, value)| format!("{name}:{value};"))
            .collect()
    }

    #[test]
    fn logical_properties_become_physical_ones() {
        assert_eq!(
            expanded("margin-inline", "auto"),
            "margin-left:auto;margin-right:auto;"
        );
        assert_eq!(
            expanded("padding-block", "1px 2px"),
            "padding-top:1px;padding-bottom:2px;"
        );
        assert_eq!(
            expanded("inset-inline", "calc(1px + 2px) 3px"),
            "left:calc(1px + 2px);right:3px;"
        );
        assert_eq!(
            expanded("border-block-end", "1px solid red"),
            "border-bottom:1px solid red;"
        );
        assert_eq!(
            expanded("border-inline-start-width", "2px"),
            "border-left-width:2px;"
        );
        assert_eq!(
            expanded("border-inline", "1px solid"),
            "border-left:1px solid;border-right:1px solid;"
        );
        assert_eq!(expanded("inline-size", "50%"), "width:50%;");
    }

    #[test]
    fn prefixes_and_shorthands_expand_only_to_what_the_cascade_knows() {
        assert_eq!(expanded("-webkit-transform", "none"), "transform:none;");
        assert_eq!(expanded("-webkit-line-clamp", "3"), "");
        assert_eq!(
            expanded("flex-flow", "column wrap"),
            "flex-direction:column;flex-wrap:wrap;"
        );
        assert_eq!(
            expanded("place-content", "center"),
            "justify-content:center;"
        );
        assert_eq!(
            expanded("grid-area", "1 / 2 / 3 / 4"),
            "grid-row-start:1;grid-column-start:2;grid-row-end:3;grid-column-end:4;"
        );
        assert_eq!(expanded("grid-area", "main"), "");
        assert_eq!(expanded("margin-top", "1px"), "");
        assert_eq!(expanded("--margin-inline", "1px"), "");
    }
}
