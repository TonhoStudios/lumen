//! CSS properties that only change how SVG shapes are drawn (`fill`, `stroke`, ...).

/// The properties, in lowercase.
const NAMES: [&str; 16] = [
    "clip-rule",
    "dominant-baseline",
    "fill",
    "fill-opacity",
    "fill-rule",
    "stop-color",
    "stop-opacity",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "text-anchor",
];

/// The SVG property called `name` (lowercase), if it is one.
pub(crate) fn svg_property(name: &str) -> Option<&'static str> {
    NAMES
        .binary_search(&name)
        .ok()
        .and_then(|index| NAMES.get(index).copied())
}

/// The SVG properties that style rules set on one element, with their values as written.
///
/// Values are neither inherited nor interpreted here: an attribute such as `fill="red"` comes
/// between a rule for the element and the value of its parent, and whoever draws the shapes
/// reads those.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SvgProperties(Vec<(&'static str, String)>);

impl SvgProperties {
    /// The value of the property `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(held, _)| *held == name)
            .map(|(_, value)| value.as_str())
    }

    /// Sets the property `name`, if it is one SVG shapes have.
    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        let Some(name) = svg_property(name) else {
            return;
        };
        let value = value.into();
        match self.0.iter_mut().find(|(held, _)| *held == name) {
            Some((_, held)) => *held = value,
            None => self.0.push((name, value)),
        }
    }

    /// Whether no property is set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_sorted_for_the_search() {
        assert!(NAMES.is_sorted());
        assert_eq!(svg_property("stroke-width"), Some("stroke-width"));
        assert_eq!(svg_property("color"), None);
    }

    #[test]
    fn the_last_value_of_a_property_stays() {
        let mut properties = SvgProperties::default();
        properties.set("fill", "red");
        properties.set("fill", "blue");
        properties.set("width", "3px");
        assert_eq!(properties.get("fill"), Some("blue"));
        assert_eq!(properties.get("width"), None);
    }
}
