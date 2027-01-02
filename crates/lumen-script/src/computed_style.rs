//! Cached CSS cascade for the properties exposed by getComputedStyle.

use std::collections::HashMap;

use lumen_css::{
    parse_stylesheet_with_media, BoxSizing, ColorRgba, ComputedStyle, Dimension, Display,
    ElementStyles, Float, IndividualTransform, LengthPercentage, MediaContext, ObjectFit,
    OutlineStyle, Overflow, OverflowWrap, Position, PseudoElement, Stylesheet, TextAlign,
    TextTransform, TransformFunction, VerticalAlign, Visibility, WhiteSpace, WordBreak,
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
    /// The query containers as the page's layout sized them.
    containers: lumen_css::ContainerSizes,
    snapshots: HashMap<(NodeId, Option<PseudoElement>), Snapshot>,
    snapshot_bytes: usize,
    snapshot_state: Option<(u64, (u32, u32))>,
}

/// Bounds on the serialized styles kept between calls to getComputedStyle.
const MAX_SNAPSHOTS: usize = 128;
const MAX_SNAPSHOT_BYTES: usize = 2 * 1024 * 1024;

type RectBits = Option<[u32; 4]>;

#[derive(Debug, Clone)]
struct Snapshot {
    properties: crate::ObjectPairs,
    layout: RectBits,
    parent_layout: (Option<NodeId>, RectBits),
    bytes: usize,
    stored: usize,
}

fn rect_bits(rect: Option<(f32, f32, f32, f32)>) -> RectBits {
    rect.map(|(x, y, w, h)| [x.to_bits(), y.to_bits(), w.to_bits(), h.to_bits()])
}

impl ComputedStyles {
    pub(crate) fn set_external(&mut self, stylesheets: &HashMap<String, String>) {
        self.external.clone_from(stylesheets);
        self.invalidate();
    }

    /// The linked sheets by address.
    pub(crate) const fn external(&self) -> &HashMap<String, String> {
        &self.external
    }

    /// The text of the linked sheet at `href`, once loaded.
    pub(crate) fn external_text(&self, href: &str) -> Option<&str> {
        self.external.get(href).map(String::as_str)
    }

    pub(crate) fn invalidate(&mut self) {
        self.stale = true;
        self.clear_snapshots();
    }

    fn clear_snapshots(&mut self) {
        self.snapshots.clear();
        self.snapshot_bytes = 0;
    }

    /// Answers `@container` rules with `containers`, the sizes the page's layout found.
    pub(crate) fn set_containers(&mut self, containers: lumen_css::ContainerSizes) {
        if self.containers != containers {
            self.clear_snapshots();
        }
        if let Some(styles) = self.cached.as_mut() {
            styles.set_containers(&containers);
        }
        self.containers = containers;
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

    /// The host object of getComputedStyle and the bytes it charges to the script heap.
    /// Repeated reads of an unchanged element share the serialized properties.
    pub(crate) fn object_for_element(
        &mut self,
        doc: &Document,
        node: NodeId,
        pseudo: Option<PseudoElement>,
        viewport: (u32, u32),
    ) -> Result<(crate::ObjectPairs, usize, bool), LumenError> {
        let state = (doc.revision(), viewport);
        if self.stale || self.snapshot_state != Some(state) {
            self.clear_snapshots();
            self.snapshot_state = Some(state);
        }
        let layout = rect_bits(doc.layout_rect(node));
        let parent = doc.parent_element(node);
        let parent_layout = (parent, parent.and_then(|p| rect_bits(doc.layout_rect(p))));
        let key = (node, pseudo);
        if let Some(snapshot) = self.snapshots.get(&key) {
            if snapshot.layout == layout && snapshot.parent_layout == parent_layout {
                return Ok((snapshot.properties.distinct(), snapshot.bytes, true));
            }
        }
        let properties = self.serialize_element(doc, node, pseudo, viewport)?;
        let bytes = properties.iter().fold(24usize, |size, (key, value)| {
            size.saturating_add(key.len())
                .saturating_add(crate::vm::style_value_bytes(value))
        });
        let properties = crate::ObjectPairs::from(properties);
        if let Some(old) = self.snapshots.remove(&key) {
            self.snapshot_bytes = self.snapshot_bytes.saturating_sub(old.stored);
        }
        // Long strings own more memory than their estimated script charge.
        let stored = properties
            .iter()
            .fold(bytes, |size, (_, value)| match value {
                ScriptValue::String(text) if text.len() >= crate::vm::STYLE_LARGE_STRING => {
                    size.saturating_add(text.len())
                }
                _ => size,
            });
        if stored <= MAX_SNAPSHOT_BYTES {
            if self.snapshots.len() >= MAX_SNAPSHOTS
                || self.snapshot_bytes.saturating_add(stored) > MAX_SNAPSHOT_BYTES
            {
                self.clear_snapshots();
            }
            self.snapshots.insert(
                key,
                Snapshot {
                    properties: properties.clone(),
                    layout,
                    parent_layout,
                    bytes,
                    stored,
                },
            );
            self.snapshot_bytes = self.snapshot_bytes.saturating_add(stored);
        }
        Ok((properties, bytes, false))
    }

    fn serialize_element(
        &mut self,
        doc: &Document,
        node: NodeId,
        pseudo: Option<PseudoElement>,
        viewport: (u32, u32),
    ) -> Result<Vec<(String, ScriptValue)>, LumenError> {
        if self.stale || self.cached.is_none() {
            self.update_sheets(doc, viewport)?;
            if let Some(styles) = self.cached.as_mut() {
                styles.clear();
            }
            self.stale = false;
        }
        // Percentages of padding refer to the width of the containing block: the content box
        // of the parent, once laid out.
        let containing_width = match doc.parent_element(node) {
            Some(parent) => match doc.layout_rect(parent) {
                Some((_, _, width, _)) => {
                    let parent_style = self
                        .cached
                        .as_mut()
                        .map(|styles| styles.style(doc, &self.sheets, parent, doc.limits()))
                        .transpose()?
                        .flatten();
                    let inset = parent_style.map_or(0.0, |p| {
                        p.padding.left
                            + p.padding.right
                            + p.border_width.left
                            + p.border_width.right
                    });
                    Some((width - inset).max(0.0))
                }
                None => None,
            },
            None => None,
        };
        let detached;
        let generated;
        let styles = self.cached.get_or_insert_with(|| {
            let mut styles = ElementStyles::new(
                &self.sheets,
                MediaContext::new(viewport.0, viewport.1),
                doc.limits(),
            );
            styles.set_containers(&self.containers);
            styles
        });
        let found = match pseudo {
            Some(pseudo) => {
                generated = styles.pseudo_style(doc, &self.sheets, node, pseudo, doc.limits())?;
                generated.as_ref()
            }
            None => styles.style(doc, &self.sheets, node, doc.limits())?,
        };
        let style = match found {
            Some(style) => style,
            // An element outside the page has the initial values.
            None => {
                detached = ComputedStyle::default();
                &detached
            }
        };
        // `content` computes to `normal` on elements; a pseudo-element without content has
        // `none`.
        let content = match (&style.content, pseudo) {
            (Some(text), Some(_)) => css_string(text),
            (_, Some(_)) => "none".to_owned(),
            (_, None) => "normal".to_owned(),
        };
        let display = match style.display {
            Display::Block if style.list_item => "list-item",
            Display::Block if style.flow_root => "flow-root",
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
        let wrap = match style.overflow_wrap {
            OverflowWrap::Normal => "normal",
            OverflowWrap::BreakWord => "break-word",
            OverflowWrap::Anywhere => "anywhere",
        };
        let mut properties = vec![
            (
                "__lumen_kind".to_owned(),
                ScriptValue::String("computed_style".into()),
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
        let border = style.border_width;
        let padding_side = |index: usize, px: f32, percent: f32| match style.padding_bounded[index]
        {
            Some(length) => length.resolve(containing_width.unwrap_or(0.0)).max(0.0),
            None => (px + containing_width.map_or(0.0, |w| w * percent / 100.0)).max(0.0),
        };
        let padding = lumen_css::Edges {
            top: padding_side(0, style.padding.top, style.padding_percent.top),
            right: padding_side(1, style.padding.right, style.padding_percent.right),
            bottom: padding_side(2, style.padding.bottom, style.padding_percent.bottom),
            left: padding_side(3, style.padding.left, style.padding_percent.left),
        };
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
            (
                "filter",
                if style.filter_blur() > 0.0 {
                    format!("blur({}px)", style.filter_blur())
                } else {
                    "none".to_owned()
                },
            ),
            ("transform", transform(style, layout)),
            (
                "translate",
                individual_transform(style, IndividualTransform::Translate),
            ),
            (
                "rotate",
                individual_transform(style, IndividualTransform::Rotate),
            ),
            (
                "scale",
                individual_transform(style, IndividualTransform::Scale),
            ),
            ("transform-origin", transform_origin(style, layout)),
            (
                "list-style-image",
                style.list_style_image.as_deref().map_or_else(
                    || "none".to_owned(),
                    |src| {
                        format!(
                            "url(\"{}\")",
                            src.replace('\\', "\\\\").replace('"', "\\\"")
                        )
                    },
                ),
            ),
            (
                "list-style-type",
                style.list_style_type.keyword().to_owned(),
            ),
            (
                "list-style-position",
                if style.list_style_inside {
                    "inside"
                } else {
                    "outside"
                }
                .to_owned(),
            ),
            ("color", color(style.color)),
            ("outline-color", color(style.outline.color)),
            ("outline-offset", px(style.outline.offset)),
            (
                "outline-width",
                px(match style.outline.style {
                    OutlineStyle::NativeFocus | OutlineStyle::None => 0.0,
                    _ => style.outline.width,
                }),
            ),
            (
                "outline-style",
                match style.outline.style {
                    OutlineStyle::NativeFocus | OutlineStyle::None => "none",
                    OutlineStyle::Auto => "auto",
                    OutlineStyle::Solid => "solid",
                }
                .to_owned(),
            ),
            ("background-color", color(style.background_color)),
            ("background-image", background_image(style)),
            (
                "mask-image",
                style
                    .mask_image
                    .as_deref()
                    .map_or_else(|| "none".to_owned(), css_url),
            ),
            (
                "object-fit",
                match style.object_fit {
                    ObjectFit::Fill => "fill",
                    ObjectFit::Contain => "contain",
                    ObjectFit::Cover => "cover",
                }
                .to_owned(),
            ),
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
            (
                "vertical-align",
                match style.vertical_align {
                    VerticalAlign::Offset(value) => dimension(value),
                    VerticalAlign::Baseline => "baseline".to_owned(),
                    VerticalAlign::Top => "top".to_owned(),
                    VerticalAlign::Middle => "middle".to_owned(),
                    VerticalAlign::Bottom => "bottom".to_owned(),
                    VerticalAlign::TextTop => "text-top".to_owned(),
                    VerticalAlign::TextBottom => "text-bottom".to_owned(),
                    VerticalAlign::Sub => "sub".to_owned(),
                    VerticalAlign::Super => "super".to_owned(),
                },
            ),
            (
                "clip",
                style.clip.as_ref().map_or_else(
                    || "auto".to_owned(),
                    |e| {
                        format!(
                            "rect({}, {}, {}, {})",
                            dimension(e.top),
                            dimension(e.right),
                            dimension(e.bottom),
                            dimension(e.left)
                        )
                    },
                ),
            ),
            (
                "clip-path",
                style.clip_path_inset.as_ref().map_or_else(
                    || "none".to_owned(),
                    |e| {
                        format!(
                            "inset({} {} {} {})",
                            dimension(e.top),
                            dimension(e.right),
                            dimension(e.bottom),
                            dimension(e.left)
                        )
                    },
                ),
            ),
            ("overflow", overflow.to_owned()),
            (
                "text-overflow",
                if style.text_overflow_ellipsis {
                    "ellipsis"
                } else {
                    "clip"
                }
                .to_owned(),
            ),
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
            ("flex-direction", style.flex_direction.keyword().to_owned()),
            ("flex-wrap", style.flex_wrap.keyword().to_owned()),
            ("order", style.order.to_string()),
            (
                "justify-content",
                content_distribution(style.justify_content).to_owned(),
            ),
            (
                "align-content",
                content_distribution(style.align_content).to_owned(),
            ),
            ("align-items", item_alignment(style.align_items).to_owned()),
            (
                "align-self",
                style.align_self.map_or("auto", item_alignment).to_owned(),
            ),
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
                "aspect-ratio",
                match style.aspect_ratio.parts() {
                    (_, None) => "auto".to_owned(),
                    (false, Some(r)) => format!("{r} / 1"),
                    (true, Some(r)) => format!("auto {r} / 1"),
                },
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
            ("text-indent", {
                let mut value = dimension(style.text_indent.amount);
                if style.text_indent.hanging {
                    value.push_str(" hanging");
                }
                if style.text_indent.each_line {
                    value.push_str(" each-line");
                }
                value
            }),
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
                "letter-spacing",
                style
                    .letter_spacing
                    .get()
                    .map_or_else(|| "normal".to_owned(), px),
            ),
            (
                "word-spacing",
                style
                    .word_spacing
                    .get()
                    .map_or_else(|| "normal".to_owned(), px),
            ),
            ("overflow-wrap", wrap.to_owned()),
            ("word-wrap", wrap.to_owned()),
            ("content", content),
            (
                "word-break",
                match style.word_break {
                    WordBreak::Normal => "normal",
                    WordBreak::BreakAll => "break-all",
                    WordBreak::KeepAll => "keep-all",
                    WordBreak::BreakWord => "break-word",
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
            // Standard WebKit-prefixed compatibility aliases exposed by modern engines.
            ("-webkit-transform", transform(style, layout)),
            (
                "-webkit-box-sizing",
                match style.box_sizing {
                    BoxSizing::BorderBox => "border-box",
                    BoxSizing::ContentBox => "content-box",
                }
                .to_owned(),
            ),
            ("-webkit-appearance", "none".to_owned()),
        ] {
            properties.push((name.to_owned(), ScriptValue::String(value.into())));
        }
        properties.extend(
            style
                .custom_properties
                .to_map()
                .into_iter()
                .map(|(name, value)| (name, ScriptValue::String(value.into()))),
        );
        Ok(properties)
    }
}

/// The `transform` of a style as a matrix, for the border box `layout` gives; percentages of a
/// box that is not laid out count as nothing.
fn transform(style: &ComputedStyle, layout: Option<(f32, f32, f32, f32)>) -> String {
    if style.transform.is_none() {
        return "none".to_owned();
    }
    let (width, height) = layout.map_or((0.0, 0.0), |(_, _, width, height)| (width, height));
    let matrix = style.transform.matrix(width, height);
    // Six decimals, as browsers give; `+ 0.0` turns a negative zero into zero.
    let numbers = matrix.map(|value| ((value * 1e6).round() / 1e6 + 0.0).to_string());
    format!("matrix({})", numbers.join(", "))
}

/// The `translate`, `rotate` or `scale` of a style, as computed.
fn individual_transform(style: &ComputedStyle, property: IndividualTransform) -> String {
    let value = style.individual_transforms.get(property);
    match value.functions() {
        [TransformFunction::Translate(x, y)] if *y == LengthPercentage::default() => {
            length_percentage(*x)
        }
        [TransformFunction::Translate(x, y)] => {
            format!("{} {}", length_percentage(*x), length_percentage(*y))
        }
        [TransformFunction::Rotate(degrees)] => format!("{degrees}deg"),
        [TransformFunction::Scale(x, y)] if x == y => x.to_string(),
        [TransformFunction::Scale(x, y)] => format!("{x} {y}"),
        _ => "none".to_owned(),
    }
}

/// The `transform-origin` of a style: in pixels of the border box `layout` gives, or as
/// computed without one.
fn transform_origin(style: &ComputedStyle, layout: Option<(f32, f32, f32, f32)>) -> String {
    let origin = style
        .transform_origin
        .as_deref()
        .copied()
        .unwrap_or_default();
    if let Some((_, _, width, height)) = layout {
        let (x, y) = origin.resolve(width, height);
        return format!("{}px {}px", x as f32, y as f32);
    }
    format!(
        "{} {}",
        length_percentage(origin.x),
        length_percentage(origin.y)
    )
}

fn length_percentage(length: LengthPercentage) -> String {
    let percent = length.fraction * 100.0;
    match (length.px, percent) {
        (px, 0.0) => format!("{px}px"),
        (0.0, percent) => format!("{percent}%"),
        (px, percent) if px < 0.0 => format!("calc({percent}% - {}px)", -px),
        (px, percent) => format!("calc({percent}% + {px}px)"),
    }
}

/// `src` as a CSS `url()` value.
fn css_url(src: &str) -> String {
    format!("url({})", css_string(src))
}

/// The background image layers that the engine paints, topmost first.
fn background_image(style: &lumen_css::ComputedStyle) -> String {
    let stops = |stops: &[lumen_css::GradientStop]| {
        stops
            .iter()
            .map(|stop| {
                let percent = (stop.position * 10_000.0).round() / 100.0;
                format!("{} {percent}%", color(stop.color))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut layers = Vec::new();
    if let Some(gradient) = &style.background_radial_gradient {
        layers.push(format!("radial-gradient({})", stops(&gradient.stops)));
    }
    if let Some(gradient) = &style.background_gradient {
        // `180deg` (to bottom) is the initial direction, which is left out.
        let direction = if gradient.angle_deg == 180.0 {
            String::new()
        } else {
            format!("{}deg, ", gradient.angle_deg)
        };
        layers.push(format!(
            "linear-gradient({direction}{})",
            stops(&gradient.stops)
        ));
    }
    if let Some(src) = &style.background_url {
        layers.push(css_url(src));
    }
    if layers.is_empty() {
        "none".to_owned()
    } else {
        layers.join(", ")
    }
}

/// `text` as a CSS string, the way `getComputedStyle` serializes generated content.
fn css_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len().saturating_add(2));
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            '\n' => out.push_str("\\a "),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

pub(crate) fn read_property(
    pairs: &[(String, ScriptValue)],
    property: &str,
) -> Option<ScriptValue> {
    if property.starts_with("__lumen_") {
        return None;
    }
    if property == "length" {
        let count = pairs
            .iter()
            .filter(|(key, _)| !key.starts_with("__lumen_"))
            .count();
        return Some(ScriptValue::Number(count as f64));
    }
    if !property.is_empty() && property.bytes().all(|b| b.is_ascii_digit()) {
        if let Ok(index) = property.parse::<usize>() {
            return pairs
                .iter()
                .filter(|(key, _)| !key.starts_with("__lumen_"))
                .nth(index)
                .map(|(key, _)| ScriptValue::String(key.clone().into()));
        }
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
        Dimension::MinContent => "min-content".to_owned(),
        Dimension::MaxContent => "max-content".to_owned(),
        Dimension::FitContent => "fit-content".to_owned(),
        Dimension::Px(px) => format!("{px}px"),
        Dimension::Percent(pct) => format!("{pct}%"),
        Dimension::Calc { px, percent } => {
            let sign = if px < 0.0 { '-' } else { '+' };
            format!("calc({percent}% {sign} {}px)", px.abs())
        }
        Dimension::Bounded(bounded) => bounded.to_css(),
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
            alpha(value.a)
        )
    }
}

/// An 8-bit alpha as the shortest decimal that gives the same byte back: two places, or three
/// when two are not enough (CSS Color 4, serializing alpha values).
fn alpha(byte: u8) -> f64 {
    let exact = f64::from(byte) / 255.0;
    let two = (exact * 100.0).round() / 100.0;
    if (two * 255.0).round() as u8 == byte {
        two
    } else {
        (exact * 1000.0).round() / 1000.0
    }
}

/// The keyword of a `justify-content` / `align-content` value.
fn content_distribution(value: lumen_css::JustifyContent) -> &'static str {
    use lumen_css::JustifyContent as J;
    match value {
        J::Normal => "normal",
        J::FlexStart => "flex-start",
        J::Center => "center",
        J::FlexEnd => "flex-end",
        J::SpaceBetween => "space-between",
        J::SpaceAround => "space-around",
        J::SpaceEvenly => "space-evenly",
    }
}

/// The keyword of an `align-items` / `align-self` value; the initial `stretch` reads `normal`.
fn item_alignment(value: lumen_css::AlignItems) -> &'static str {
    use lumen_css::AlignItems as A;
    match value {
        A::Stretch => "normal",
        A::FlexStart => "flex-start",
        A::Center => "center",
        A::FlexEnd => "flex-end",
    }
}

#[cfg(test)]
mod tests {
    use super::alpha;

    #[test]
    fn alpha_is_serialized_as_the_shortest_decimal_that_round_trips() {
        assert_eq!(alpha(128).to_string(), "0.5");
        assert_eq!(alpha(0).to_string(), "0");
        assert_eq!(alpha(51).to_string(), "0.2");
        assert_eq!(alpha(1).to_string(), "0.004");
        for byte in 0..=255u8 {
            assert_eq!((alpha(byte) * 255.0).round() as u8, byte);
        }
    }
}
