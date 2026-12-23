//! Presentational hints: legacy HTML attributes that set style (`bgcolor`, `<font color>`,
//! `width` on table cells and the like), and SVG presentation attributes that use `var()`.
//!
//! The HTML standard maps these attributes to CSS declarations of the author origin with zero
//! specificity, placed before every author rule, so any stylesheet or `style` attribute
//! overrides them. Values are validated here and rebuilt as CSS text, so an attribute can never
//! smuggle in extra declarations.

use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

use crate::cascade::contains_var_call;
use crate::parser::parse_inline_declarations;
use crate::selectors::DomView;
use crate::svg_properties::svg_property;
use crate::types::Declaration;

/// Longest SVG presentation attribute with `var()` that is read, in bytes.
const MAX_SVG_HINT_BYTES: usize = 1_024;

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
    if is_svg_element(&tag) {
        dom.for_each_attr_name(id, &mut |name| {
            if let Some(property) = svg_property(name) {
                push(
                    property,
                    dom.attr_value(id, name).and_then(svg_value_with_var),
                );
            } else if let Some(property) = svg_font_property(name) {
                let value = dom.attr_value(id, name).and_then(svg_font_value);
                push(
                    property,
                    value.map(|value| {
                        let is_length =
                            matches!(property, "font-size" | "letter-spacing" | "word-spacing");
                        if is_length && value.parse::<f32>().is_ok_and(f32::is_finite) {
                            format!("{value}px")
                        } else {
                            value
                        }
                    }),
                );
            }
        });
    }

    if css.is_empty() {
        return Ok(Vec::new());
    }
    parse_inline_declarations(&css, limits)
}

/// Whether `tag` is an SVG element whose presentation attributes change what is drawn.
fn is_svg_element(tag: &str) -> bool {
    matches!(
        tag,
        "svg"
            | "g"
            | "a"
            | "use"
            | "symbol"
            | "defs"
            | "clippath"
            | "mask"
            | "path"
            | "rect"
            | "circle"
            | "ellipse"
            | "line"
            | "polyline"
            | "polygon"
            | "stop"
            | "text"
            | "tspan"
    )
}

/// The font property the SVG attribute `name` sets. Text is measured with the computed style, so
/// these take part in the cascade like any other property.
fn svg_font_property(name: &str) -> Option<&'static str> {
    [
        "font-family",
        "font-size",
        "font-style",
        "font-weight",
        "letter-spacing",
        "word-spacing",
    ]
    .into_iter()
    .find(|property| *property == name)
}

/// The value of an SVG font attribute, when it holds nothing but names and numbers. Quotes around
/// family names are dropped, as names need none.
fn svg_font_value(value: &str) -> Option<String> {
    let value: String = value.trim().replace(['"', '\''], "");
    let safe = |ch: char| ch.is_alphanumeric() || matches!(ch, ' ' | ',' | '-' | '_' | '.' | '%');
    (!value.is_empty() && value.len() <= MAX_SVG_HINT_BYTES && value.chars().all(safe))
        .then_some(value)
}

/// An SVG presentation attribute (`fill="var(--ink)"`) that needs the custom properties of the
/// element, which only the cascade has. Whoever draws the shapes reads the other values from
/// the attribute itself, so they are not copied into the style of every shape.
fn svg_value_with_var(value: &str) -> Option<String> {
    let value = value.trim();
    if value.len() > MAX_SVG_HINT_BYTES || !contains_var_call(value) {
        return None;
    }
    let mut depth = 0_usize;
    for byte in value.bytes() {
        match byte {
            b'(' => depth += 1,
            b')' => depth = depth.checked_sub(1)?,
            // What could end the declaration or hide the ones after it.
            b';' | b'{' | b'}' | b'[' | b']' | b'!' | b'\\' | b'"' | b'\'' | b'*' => return None,
            _ => {}
        }
    }
    (depth == 0).then(|| value.to_owned())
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

    #[test]
    fn svg_attributes_with_variables_enter_the_cascade() {
        let mut dom = MockDom::new();
        let path = dom.add_element_with_attrs(
            0,
            "path",
            None,
            &[],
            &[("fill", " var(--ink, red) "), ("stroke", "blue")],
            None,
        );
        assert_eq!(
            hint_pairs(&dom, path),
            vec![("fill".into(), "var(--ink, red)".into())]
        );
        let long = format!("var(--{})", "x".repeat(MAX_SVG_HINT_BYTES));
        for bad in [
            "var(--a);display:none",
            "var(--a",
            "var(--a))(",
            "var(--a) /* ",
            "var(--a) !important",
            &long,
        ] {
            let path = dom.add_element_with_attrs(0, "path", None, &[], &[("fill", bad)], None);
            assert!(hint_pairs(&dom, path).is_empty(), "{bad}");
        }
        let div = dom.add_element_with_attrs(0, "div", None, &[], &[("fill", "var(--a)")], None);
        assert!(hint_pairs(&dom, div).is_empty());
    }

    #[test]
    fn svg_font_attributes_enter_the_cascade() {
        let mut dom = MockDom::new();
        let text = dom.add_element_with_attrs(
            0,
            "text",
            None,
            &[],
            &[
                ("font-size", "12"),
                ("font-weight", "700"),
                ("font-family", "'Open Sans', serif"),
                ("letter-spacing", "1px;color:red"),
            ],
            None,
        );
        let mut hints = hint_pairs(&dom, text);
        hints.sort();
        assert_eq!(
            hints,
            vec![
                ("font-family".into(), "Open Sans, serif".into()),
                ("font-size".into(), "12px".into()),
                ("font-weight".into(), "700".into()),
            ]
        );
    }
}
