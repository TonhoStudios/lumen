//! Cached CSS cascade for the properties exposed by getComputedStyle.

use std::collections::HashMap;

use lumen_css::{
    compute_styles, parse_stylesheet_with_media, ColorRgba, ComputedStyle, Dimension, Display,
    MediaContext, Position,
};
use lumen_dom::{Document, NodeId, StylesheetSource};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};

use crate::ScriptValue;

#[derive(Debug, Clone, Default)]
pub(crate) struct ComputedStyles {
    external: HashMap<String, String>,
    cached: Option<Vec<ComputedStyle>>,
}

impl ComputedStyles {
    pub(crate) fn set_external(&mut self, stylesheets: &HashMap<String, String>) {
        self.external.clone_from(stylesheets);
        self.invalidate();
    }

    pub(crate) fn invalidate(&mut self) {
        self.cached = None;
    }

    pub(crate) fn for_element(
        &mut self,
        doc: &Document,
        node: NodeId,
        viewport: (u32, u32),
    ) -> Result<Vec<(String, ScriptValue)>, LumenError> {
        if self.cached.is_none() {
            let media = MediaContext::new(viewport.0, viewport.1);
            let sources = doc.collect_stylesheet_sources();
            let mut stylesheets = Vec::new();
            for source in &sources {
                let css = match source {
                    StylesheetSource::Inline(css) => Some(css),
                    StylesheetSource::ExternalHref(href) => self.external.get(href),
                };
                if let Some(css) = css {
                    stylesheets.push(parse_stylesheet_with_media(css, &media, doc.limits())?);
                }
            }
            self.cached = Some(compute_styles(doc, &stylesheets, doc.limits())?);
        }
        let style = self
            .cached
            .as_ref()
            .and_then(|styles| styles.get(node.0 as usize))
            .ok_or_else(|| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_TYPE_ERROR",
                    "getComputedStyle element has no computed style",
                )
            })?;
        let display = match style.display {
            Display::Block => "block",
            Display::Inline => "inline",
            Display::InlineBlock => "inline-block",
            Display::Flex => "flex",
            Display::Grid => "grid",
            Display::Table => "table",
            Display::TableRow => "table-row",
            Display::TableCell => "table-cell",
            Display::None => "none",
        };
        let position = match style.position {
            Position::Static => "static",
            Position::Relative => "relative",
            Position::Absolute => "absolute",
            Position::Fixed => "fixed",
            Position::Sticky => "sticky",
        };
        let mut properties = vec![(
            "__lumen_kind".to_owned(),
            ScriptValue::String("computed_style".to_owned()),
        )];
        for (name, value) in [
            ("display", display.to_owned()),
            ("position", position.to_owned()),
            ("opacity", style.opacity.to_string()),
            ("color", color(style.color)),
            ("background-color", color(style.background_color)),
            ("width", dimension(style.width)),
            ("height", dimension(style.height)),
            ("top", dimension(style.top)),
            ("right", dimension(style.right)),
            ("bottom", dimension(style.bottom)),
            ("left", dimension(style.left)),
            ("font-size", format!("{}px", style.font_size)),
            ("line-height", format!("{}px", style.line_height)),
            ("font-weight", style.font_weight.to_string()),
        ] {
            properties.push((name.to_owned(), ScriptValue::String(value)));
        }
        Ok(properties)
    }
}

pub(crate) fn read_property(
    pairs: &[(String, ScriptValue)],
    property: &str,
) -> Option<ScriptValue> {
    if property.starts_with("__lumen_") {
        return None;
    }
    let mut name = String::with_capacity(property.len());
    for ch in property.chars() {
        if ch.is_ascii_uppercase() {
            name.push('-');
            name.push(ch.to_ascii_lowercase());
        } else {
            name.push(ch);
        }
    }
    pairs
        .iter()
        .find(|(key, _)| key == &name)
        .map(|(_, value)| value.clone())
}

fn dimension(value: Dimension) -> String {
    match value {
        Dimension::Auto => "auto".to_owned(),
        Dimension::Px(px) => format!("{px}px"),
        Dimension::Percent(pct) => format!("{pct}%"),
    }
}

fn color(value: ColorRgba) -> String {
    if value.a == 255 {
        format!("rgb({}, {}, {})", value.r, value.g, value.b)
    } else {
        format!(
            "rgba({}, {}, {}, {})",
            value.r,
            value.g,
            value.b,
            f32::from(value.a) / 255.0
        )
    }
}
