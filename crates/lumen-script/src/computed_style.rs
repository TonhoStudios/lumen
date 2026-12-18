//! Cached CSS cascade for the properties exposed by getComputedStyle.

use std::collections::HashMap;

use lumen_css::{
    parse_stylesheet_with_media, BoxSizing, ColorRgba, ComputedStyle, Dimension, Display,
    ElementStyles, Float, MediaContext, Overflow, Position, Stylesheet, TextAlign, TextTransform,
    Visibility, WhiteSpace,
};
use lumen_dom::{Document, NodeId, StylesheetSource};
use lumen_error::LumenError;

use crate::ScriptValue;

#[derive(Debug, Clone, Default)]
pub(crate) struct ComputedStyles {
    external: HashMap<String, String>,
    /// The sheets of the last cascade and their texts. Scripts read styles after every change
    /// of the document, while its sheets seldom change.
    sheets: Vec<Stylesheet>,
    texts: Vec<String>,
    parsed_for: (u32, u32),
    cached: Option<ElementStyles>,
    /// Whether the document changed since `cached` was filled.
    stale: bool,
}

impl ComputedStyles {
    pub(crate) fn set_external(&mut self, stylesheets: &HashMap<String, String>) {
        self.external.clone_from(stylesheets);
        self.invalidate();
    }

    pub(crate) fn invalidate(&mut self) {
        self.stale = true;
    }

    /// Brings `sheets` up to date with the document, parsing only the texts not seen before.
    /// Styles of other sheets are dropped.
    fn update_sheets(&mut self, doc: &Document, viewport: (u32, u32)) -> Result<(), LumenError> {
        if self.parsed_for != viewport {
            self.parsed_for = viewport;
            self.sheets.clear();
            self.texts.clear();
            self.cached = None;
        }
        let media = MediaContext::new(viewport.0, viewport.1);
        let sources =
            doc.stylesheet_sources_matching(|q| lumen_css::media_query_matches(q, &media));
        let texts: Vec<&str> = sources
            .iter()
            .filter_map(|source| match source {
                StylesheetSource::Inline(css) => Some(css.as_str()),
                StylesheetSource::ExternalHref(href) => self.external.get(href).map(String::as_str),
            })
            .collect();
        if self.texts.iter().eq(texts.iter()) {
            return Ok(());
        }
        self.cached = None;
        let mut known: HashMap<String, Stylesheet> = std::mem::take(&mut self.texts)
            .into_iter()
            .zip(std::mem::take(&mut self.sheets))
            .collect();
        for css in texts {
            let sheet = match known.remove(css) {
                Some(sheet) => sheet,
                None => parse_stylesheet_with_media(css, &media, doc.limits())?,
            };
            self.sheets.push(sheet);
            self.texts.push(css.to_owned());
        }
        Ok(())
    }

    pub(crate) fn for_element(
        &mut self,
        doc: &Document,
        node: NodeId,
        viewport: (u32, u32),
    ) -> Result<Vec<(String, ScriptValue)>, LumenError> {
        if self.stale || self.cached.is_none() {
            self.update_sheets(doc, viewport)?;
            if let Some(styles) = self.cached.as_mut() {
                styles.clear();
            }
            self.stale = false;
        }
        let detached;
        let style = match self
            .cached
            .get_or_insert_with(|| ElementStyles::new(&self.sheets, doc.limits()))
            .style(doc, &self.sheets, node, doc.limits())?
        {
            Some(style) => style,
            // An element outside the page has the initial values.
            None => {
                detached = ComputedStyle::default();
                &detached
            }
        };
        let display = match style.display {
            Display::Block => "block",
            Display::Inline => "inline",
            Display::InlineBlock => "inline-block",
            Display::Flex if style.display_inline => "inline-flex",
            Display::Grid if style.display_inline => "inline-grid",
            Display::Table if style.display_inline => "inline-table",
            Display::Flex => "flex",
            Display::Grid => "grid",
            Display::Table => "table",
            Display::Contents => "contents",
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
        let mut properties = vec![
            (
                "__lumen_kind".to_owned(),
                ScriptValue::String("computed_style".to_owned()),
            ),
            crate::dom_api::new_identity(),
        ];
        let layout = doc
            .layout_rect(node)
            .filter(|_| style.display != Display::None);
        // `width` and `height` are the used sizes of the content box once the page has a layout.
        let used = |size: f32, before: f32, after: f32| {
            let inner = if style.box_sizing == BoxSizing::BorderBox {
                size
            } else {
                (size - before - after).max(0.0)
            };
            format!("{inner}px")
        };
        let (padding, border) = (style.padding, style.border_width);
        let width = layout
            .filter(|_| style.display != Display::Inline)
            .map_or_else(
                || dimension(style.width),
                |(_, _, width, _)| {
                    used(
                        width,
                        padding.left + border.left,
                        padding.right + border.right,
                    )
                },
            );
        let height = layout
            .filter(|_| style.display != Display::Inline)
            .map_or_else(
                || dimension(style.height),
                |(_, _, _, height)| {
                    used(
                        height,
                        padding.top + border.top,
                        padding.bottom + border.bottom,
                    )
                },
            );
        let z_index = if style.position == Position::Static {
            "auto".to_owned()
        } else {
            style.z_index.to_string()
        };
        let overflow = match style.overflow {
            Overflow::Visible => "visible",
            Overflow::Hidden => "hidden",
            Overflow::Scroll => "scroll",
            Overflow::Auto => "auto",
        };
        let px = |value: f32| format!("{value}px");
        for (name, value) in [
            ("display", display.to_owned()),
            ("position", position.to_owned()),
            ("opacity", style.opacity.to_string()),
            ("color", color(style.color)),
            ("background-color", color(style.background_color)),
            ("width", width),
            ("height", height),
            ("top", dimension(style.top)),
            ("right", dimension(style.right)),
            ("bottom", dimension(style.bottom)),
            ("left", dimension(style.left)),
            ("font-size", format!("{}px", style.font_size)),
            ("line-height", format!("{}px", style.line_height)),
            ("font-weight", style.font_weight.to_string()),
            ("z-index", z_index),
            ("overflow", overflow.to_owned()),
            ("overflow-x", overflow.to_owned()),
            ("overflow-y", overflow.to_owned()),
            ("min-width", dimension(style.min_width)),
            ("min-height", dimension(style.min_height)),
            ("max-width", maximum(style.max_width)),
            ("max-height", maximum(style.max_height)),
            ("margin-top", dimension(style.margin.top)),
            ("margin-right", dimension(style.margin.right)),
            ("margin-bottom", dimension(style.margin.bottom)),
            ("margin-left", dimension(style.margin.left)),
            ("padding-top", px(padding.top)),
            ("padding-right", px(padding.right)),
            ("padding-bottom", px(padding.bottom)),
            ("padding-left", px(padding.left)),
            ("border-top-width", px(border.top)),
            ("border-right-width", px(border.right)),
            ("border-bottom-width", px(border.bottom)),
            ("border-left-width", px(border.left)),
            ("row-gap", px(style.row_gap)),
            ("column-gap", px(style.column_gap)),
            ("flex-grow", style.flex_grow.to_string()),
            ("flex-shrink", style.flex_shrink.to_string()),
            (
                "font-family",
                style
                    .font_family
                    .clone()
                    .unwrap_or_else(|| "sans-serif".to_owned()),
            ),
            (
                "pointer-events",
                if style.pointer_events { "auto" } else { "none" }.to_owned(),
            ),
            (
                "visibility",
                match style.visibility {
                    Visibility::Visible => "visible",
                    Visibility::Hidden => "hidden",
                    Visibility::Collapse => "collapse",
                }
                .to_owned(),
            ),
            (
                "box-sizing",
                match style.box_sizing {
                    BoxSizing::BorderBox => "border-box",
                    BoxSizing::ContentBox => "content-box",
                }
                .to_owned(),
            ),
            (
                "float",
                match style.float {
                    Float::None => "none",
                    Float::Left => "left",
                    Float::Right => "right",
                }
                .to_owned(),
            ),
            (
                "text-align",
                match style.text_align {
                    TextAlign::Left => "left",
                    TextAlign::Center => "center",
                    TextAlign::Right => "right",
                }
                .to_owned(),
            ),
            (
                "text-transform",
                match style.text_transform {
                    TextTransform::None => "none",
                    TextTransform::Uppercase => "uppercase",
                    TextTransform::Lowercase => "lowercase",
                    TextTransform::Capitalize => "capitalize",
                }
                .to_owned(),
            ),
            (
                "white-space",
                match style.white_space {
                    WhiteSpace::Normal => "normal",
                    WhiteSpace::NoWrap => "nowrap",
                    WhiteSpace::Pre => "pre",
                    WhiteSpace::PreWrap => "pre-wrap",
                    WhiteSpace::PreLine => "pre-line",
                }
                .to_owned(),
            ),
            (
                "font-style",
                if style.font_italic {
                    "italic"
                } else {
                    "normal"
                }
                .to_string(),
            ),
        ] {
            properties.push((name.to_owned(), ScriptValue::String(value)));
        }
        properties.extend(
            style
                .custom_properties
                .iter()
                .map(|(name, value)| (name.clone(), ScriptValue::String(value.clone()))),
        );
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
    if property.starts_with("--") {
        return pairs
            .iter()
            .find(|(key, _)| key == property)
            .map(|(_, value)| value.clone());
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

fn maximum(value: Dimension) -> String {
    match value {
        Dimension::Auto => "none".to_owned(),
        other => dimension(other),
    }
}

fn dimension(value: Dimension) -> String {
    match value {
        Dimension::Auto => "auto".to_owned(),
        Dimension::Px(px) => format!("{px}px"),
        Dimension::Percent(pct) => format!("{pct}%"),
        Dimension::Calc { px, percent } => {
            let sign = if px < 0.0 { '-' } else { '+' };
            format!("calc({percent}% {sign} {}px)", px.abs())
        }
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
