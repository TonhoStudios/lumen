//! Presentational hints: legacy HTML attributes that set style (`bgcolor`, `<font color>`,
//! `width` on table cells and the like).
//!
//! The HTML standard maps these attributes to CSS declarations of the author origin with zero
//! specificity, placed before every author rule, so any stylesheet or `style` attribute
//! overrides them. Values are validated here and rebuilt as CSS text, so an attribute can never
//! smuggle in extra declarations.

use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

use crate::parser::parse_inline_declarations;
use crate::selectors::DomView;
use crate::types::Declaration;

/// Returns the declarations that the presentational attributes of element `id` imply, in the
/// order they should enter the cascade. Elements without such attributes get an empty list.
pub(crate) fn presentational_hints<D: DomView>(
    dom: &D,
    id: D::Id,
    limits: &ResourceLimits,
) -> Result<Vec<Declaration>, LumenError> {
    let Some(tag) = dom.tag_name(id) else {
        return Ok(Vec::new());
    };
    let tag = tag.to_ascii_lowercase();
    let mut css = String::new();
    let mut push = |property: &str, value: Option<String>| {
        if let Some(value) = value {
            css.push_str(property);
            css.push(':');
            css.push_str(&value);
            css.push(';');
        }
    };

    if matches!(tag.as_str(), "body" | "table" | "tr" | "td" | "th") {
        push(
            "background-color",
            dom.attr_value(id, "bgcolor").and_then(legacy_color),
        );
    }
    match tag.as_str() {
        "ol" | "ul" | "li" => {
            let kind = match dom.attr_value(id, "type") {
                Some("1") if tag != "ul" => Some("decimal"),
                Some("A") if tag != "ul" => Some("upper-alpha"),
                Some("a") if tag != "ul" => Some("lower-alpha"),
                Some("I") if tag != "ul" => Some("upper-roman"),
                Some("i") if tag != "ul" => Some("lower-roman"),
                Some(value) if tag != "ol" => ["disc", "square", "circle"]
                    .into_iter()
                    .find(|k| value.eq_ignore_ascii_case(k)),
                _ => None,
            };
            push("list-style-type", kind.map(str::to_owned));
        }
        "body" => push("color", dom.attr_value(id, "text").and_then(legacy_color)),
        "font" => push("color", dom.attr_value(id, "color").and_then(legacy_color)),
        _ => {}
    }
    // Layout handles pixel attributes directly. Percentages need a containing
    // block and must participate in the cascade before layout.
    if tag == "img" {
        for axis in ["width", "height"] {
            let percent = dom
                .attr_value(id, axis)
                .and_then(|v| v.trim().strip_suffix('%'))
                .filter(|v| v.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|n| n.is_finite())
                .map(|n| format!("{n}%"));
            push(axis, percent);
        }
    }
    if matches!(tag.as_str(), "table" | "td" | "th" | "col" | "hr") {
        // A zero width on a cell is ignored by browsers, as if the attribute were absent.
        let allow_zero = !matches!(tag.as_str(), "td" | "th");
        push(
            "width",
            dom.attr_value(id, "width")
                .and_then(|v| legacy_length(v, allow_zero)),
        );
    }
    if matches!(tag.as_str(), "table" | "tr" | "td" | "th") {
        push(
            "height",
            dom.attr_value(id, "height")
                .and_then(|v| legacy_length(v, true)),
        );
    }
    if matches!(
        tag.as_str(),
        "tr" | "td" | "th" | "thead" | "tbody" | "tfoot"
    ) {
        push(
            "text-align",
            dom.attr_value(id, "align").and_then(cell_align),
        );
    }

    if css.is_empty() {
        return Ok(Vec::new());
    }
    parse_inline_declarations(&css, limits)
}

/// Parses a legacy color attribute value. Accepts `#rgb`/`#rrggbb`, hex digits without the
/// `#` (as old pages write them) and color keywords; anything else is ignored.
fn legacy_color(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("transparent") {
        return None;
    }
    let hex = value.strip_prefix('#').unwrap_or(value);
    if matches!(hex.len(), 3 | 6) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(format!("#{hex}"));
    }
    if value.bytes().all(|b| b.is_ascii_alphabetic()) && value.len() <= 32 {
        return Some(value.to_ascii_lowercase());
    }
    None
}

/// Parses a legacy dimension attribute (`100`, `85%`, `100px`): leading digits, with an
/// optional fraction, as pixels, or a percentage when followed by `%`.
fn legacy_length(value: &str, allow_zero: bool) -> Option<String> {
    let value = value.trim();
    let digits_end = value
        .char_indices()
        .find(|&(_, c)| !(c.is_ascii_digit() || c == '.'))
        .map_or(value.len(), |(i, _)| i);
    let number: f32 = value[..digits_end].parse().ok()?;
    if !number.is_finite() || number < 0.0 || (number == 0.0 && !allow_zero) {
        return None;
    }
    let unit = if value[digits_end..].starts_with('%') {
        "%"
    } else {
        "px"
    };
    Some(format!("{number}{unit}"))
}

/// Maps the `align` attribute of table rows and cells to `text-align`.
fn cell_align(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    match value.as_str() {
        "left" | "right" | "center" | "justify" => Some(value),
        "middle" => Some("center".to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selectors::test_dom::MockDom;

    fn hint_pairs(dom: &MockDom, id: usize) -> Vec<(String, String)> {
        presentational_hints(dom, id, &ResourceLimits::default())
            .expect("hints parse")
            .into_iter()
            .map(|d| (d.property, d.value))
            .collect()
    }

    #[test]
    fn image_percentages_are_validated_before_cascading() {
        let mut dom = MockDom::new();
        let img = dom.add_element_with_attrs(
            0,
            "img",
            None,
            &[],
            &[("width", " 100% "), ("height", "37.5%")],
            None,
        );
        assert_eq!(
            hint_pairs(&dom, img),
            vec![
                ("width".into(), "100%".into()),
                ("height".into(), "37.5%".into())
            ]
        );
        let bad = dom.add_element_with_attrs(
            0,
            "img",
            None,
            &[],
            &[("width", "50%;height:20%"), ("height", "-1%")],
            None,
        );
        assert!(hint_pairs(&dom, bad).is_empty());
    }

    #[test]
    fn maps_legacy_attributes_to_declarations() {
        let mut dom = MockDom::new();
        let html = dom.add_element(0, "html", None, &[], None);
        let body = dom.add_element_with_attrs(
            html,
            "BODY",
            None,
            &[],
            &[("bgcolor", "ff6600"), ("text", "Black")],
            None,
        );
        let table = dom.add_element_with_attrs(
            body,
            "table",
            None,
            &[],
            &[("width", "85%"), ("height", "10px")],
            None,
        );
        let td = dom.add_element_with_attrs(
            table,
            "td",
            None,
            &[],
            &[("bgcolor", "#f6f6ef"), ("align", "RIGHT"), ("width", "0")],
            None,
        );
        let font = dom.add_element_with_attrs(body, "font", None, &[], &[("color", "#abc")], None);

        let body_hints = hint_pairs(&dom, body);
        assert!(body_hints.iter().any(|(p, _)| p == "background-color"));
        assert!(body_hints.iter().any(|(p, v)| p == "color" && v == "black"));
        let table_hints = hint_pairs(&dom, table);
        assert!(table_hints.iter().any(|(p, v)| p == "width" && v == "85%"));
        assert!(table_hints
            .iter()
            .any(|(p, v)| p == "height" && v == "10px"));
        let td_hints = hint_pairs(&dom, td);
        assert!(td_hints
            .iter()
            .any(|(p, v)| p == "text-align" && v == "right"));
        assert!(
            td_hints.iter().all(|(p, _)| p != "width"),
            "zero cell width is ignored"
        );
        assert!(hint_pairs(&dom, font).iter().any(|(p, _)| p == "color"));
    }

    #[test]
    fn rejects_malformed_values_without_injecting_declarations() {
        let mut dom = MockDom::new();
        let html = dom.add_element(0, "html", None, &[], None);
        let body = dom.add_element_with_attrs(
            html,
            "body",
            None,
            &[],
            &[("bgcolor", "red;display:none"), ("text", "#12")],
            None,
        );
        let td = dom.add_element_with_attrs(
            body,
            "td",
            None,
            &[],
            &[("width", "-5"), ("height", "abc"), ("align", "evil;x:y")],
            None,
        );
        let div = dom.add_element_with_attrs(body, "div", None, &[], &[("bgcolor", "red")], None);
        assert!(hint_pairs(&dom, body).is_empty());
        assert!(hint_pairs(&dom, td).is_empty());
        assert!(hint_pairs(&dom, div).is_empty(), "div has no bgcolor hint");
    }
}
