#![forbid(unsafe_code)]

//! Core CSS computed style types, AST definitions, and measurement primitives.

pub use crate::grid::{
    GridArea, GridAreas, GridAutoFlow, GridAutoRepeat, GridLine, GridLineNames, GridNamedLines,
    GridPlacement, GridTrack, GridTrackSize,
};
use crate::selectors::Selector;
use crate::svg_properties::SvgProperties;
use crate::transform::{CssTransform, IndividualTransforms, TransformOrigin};

/// An 8-bit per channel RGBA color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorRgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ColorRgba {
    /// Fully transparent black (`rgba(0, 0, 0, 0)`).
    pub const TRANSPARENT: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };

    /// Opaque black (`#000000`).
    pub const BLACK: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };

    /// Opaque white (`#ffffff`).
    pub const WHITE: Self = Self {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };

    /// Constructs an opaque RGB color.
    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Constructs an RGBA color.
    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

impl Default for ColorRgba {
    fn default() -> Self {
        Self::TRANSPARENT
    }
}

/// Supported CSS `display` layout modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    Block,
    Inline,
    InlineBlock,
    Flex,
    Grid,
    Table,
    TableRow,
    TableCell,
    /// The element makes no box; its children are laid out in its place.
    Contents,
    None,
}

/// Supported CSS `visibility` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    #[default]
    Visible,
    Hidden,
    Collapse,
}

/// Supported CSS `float` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Float {
    #[default]
    None,
    Left,
    Right,
}

/// Supported CSS `clear` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Clear {
    #[default]
    None,
    Left,
    Right,
    Both,
}

/// Supported CSS `position` schemes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

/// Supported CSS `box-sizing` models.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

/// Supported CSS `overflow` clipping/scrolling modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Hidden,
    Scroll,
    Auto,
}

/// `aspect-ratio`: the preferred width-to-height ratio of a box.
///
/// Packed in one `f32` to keep styles small: `0` is `auto`, a positive value
/// is `<ratio>` and a negative one is `auto <ratio>`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AspectRatio(f32);

impl AspectRatio {
    /// `auto`: only a replaced element's natural ratio applies.
    pub const AUTO: Self = Self(0.0);

    /// `<ratio>`, which applies even over a natural ratio; a degenerate
    /// ratio (zero, negative or not finite) is `auto`.
    #[must_use]
    pub fn ratio(ratio: f32) -> Self {
        if ratio.is_finite() && ratio > 0.0 {
            Self(ratio)
        } else {
            Self::AUTO
        }
    }

    /// `auto <ratio>`: the natural ratio when there is one, else this ratio.
    #[must_use]
    pub fn auto_or(ratio: f32) -> Self {
        Self(-Self::ratio(ratio).0)
    }

    /// Whether `auto` is part of the value, and the `<ratio>` if any.
    #[must_use]
    pub fn parts(self) -> (bool, Option<f32>) {
        (self.0 <= 0.0, (self.0 != 0.0).then_some(self.0.abs()))
    }

    /// Parses `auto`, `<ratio>`, `auto <ratio>` or `<ratio> auto`; a ratio is
    /// `<number> [/ <number>]`. A degenerate ratio (zero or infinite) is `auto`.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value.eq_ignore_ascii_case("auto") {
            return Some(Self::AUTO);
        }
        let lower = value.to_ascii_lowercase();
        let (auto, ratio) = if let Some(rest) = lower.strip_prefix("auto") {
            (true, rest)
        } else if let Some(rest) = lower.strip_suffix("auto") {
            (true, rest)
        } else {
            (false, lower.as_str())
        };
        if auto && !value.contains(char::is_whitespace) {
            return None;
        }
        let parse = |s: &str| -> Option<f32> {
            let n: f32 = crate::parser::parse_f32_finite(s.trim())?;
            (n >= 0.0).then_some(n)
        };
        let ratio = match ratio.trim().split_once('/') {
            Some((w, h)) => {
                let (w, h) = (parse(w)?, parse(h)?);
                if h == 0.0 {
                    0.0
                } else {
                    w / h
                }
            }
            None => parse(ratio)?,
        };
        Some(if auto {
            Self::auto_or(ratio)
        } else {
            Self::ratio(ratio)
        })
    }

    /// The width-to-height ratio a box uses, given its natural ratio (`None`
    /// for boxes that are not replaced elements or have no natural ratio).
    #[must_use]
    pub fn for_box(self, natural: Option<f32>) -> Option<f32> {
        match self.parts() {
            (true, ratio) => natural.or(ratio),
            (false, ratio) => ratio,
        }
    }

    /// The ratio of a box that is not a replaced element, if any.
    #[must_use]
    pub fn preferred(self) -> Option<f32> {
        self.for_box(None)
    }
}

/// Supported CSS `object-fit` sizing modes for replaced elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ObjectFit {
    #[default]
    Fill,
    Contain,
    Cover,
}

/// Supported CSS `text-align` alignments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// CSS `text-transform` values (inherited).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextTransform {
    #[default]
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

/// System focus color used for native rings and CSS focus color requests.
pub const FOCUS_RING_COLOR: ColorRgba = ColorRgba::rgb(37, 99, 235);

/// The native focus indicator applies only without an author outline style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutlineStyle {
    #[default]
    NativeFocus,
    None,
    Solid,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Outline {
    pub style: OutlineStyle,
    pub color: ColorRgba,
    pub width: f32,
    pub offset: f32,
}

impl Default for Outline {
    fn default() -> Self {
        Self {
            style: OutlineStyle::NativeFocus,
            color: ColorRgba::BLACK,
            width: 3.0,
            offset: 0.0,
        }
    }
}

/// Vertical placement within an inline formatting context.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum VerticalAlign {
    Offset(Dimension),
    #[default]
    Baseline,
    Top,
    Middle,
    Bottom,
    TextTop,
    TextBottom,
    Sub,
    Super,
}

/// Inherited marker style for list items.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ListStyleType {
    #[default]
    Disc,
    Circle,
    Square,
    Decimal,
    DecimalLeadingZero,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
    None,
}

impl ListStyleType {
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Disc => "disc",
            Self::Circle => "circle",
            Self::Square => "square",
            Self::Decimal => "decimal",
            Self::DecimalLeadingZero => "decimal-leading-zero",
            Self::LowerAlpha => "lower-alpha",
            Self::UpperAlpha => "upper-alpha",
            Self::LowerRoman => "lower-roman",
            Self::UpperRoman => "upper-roman",
            Self::None => "none",
        }
    }
}

/// The color scheme an element is rendered with (`color-scheme`), which picks
/// the branch of `light-dark()` and the values of system colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorScheme {
    #[default]
    Light,
    Dark,
}

/// `letter-spacing` or `word-spacing`: `normal` or a finite length in CSS pixels, packed in
/// one `f32` (`normal` is infinity) to keep [`ComputedStyle`] small.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spacing(f32);

impl Spacing {
    /// `normal`.
    pub const NORMAL: Self = Self(f32::INFINITY);

    /// A length in CSS pixels; a non-finite one is `normal`.
    #[must_use]
    pub fn px(px: f32) -> Self {
        if px.is_finite() {
            Self(px)
        } else {
            Self::NORMAL
        }
    }

    /// The length, or `None` for `normal`.
    #[must_use]
    pub fn get(self) -> Option<f32> {
        self.0.is_finite().then_some(self.0)
    }
}

impl Default for Spacing {
    fn default() -> Self {
        Self::NORMAL
    }
}

impl ColorScheme {
    /// The `Canvas` system color of this scheme: the page background when no element paints
    /// one.
    #[must_use]
    pub const fn canvas(self) -> ColorRgba {
        match self {
            Self::Light => ColorRgba::WHITE,
            Self::Dark => ColorRgba::rgb(0x12, 0x12, 0x12),
        }
    }
}

/// Inherited CSS word breaking policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WordBreak {
    #[default]
    Normal,
    BreakAll,
    KeepAll,
    BreakWord,
}

/// Emergency line breaking for words wider than the available line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverflowWrap {
    #[default]
    Normal,
    BreakWord,
    Anywhere,
}

/// CSS `white-space` values (inherited).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhiteSpace {
    /// Collapse spaces and newlines; wrap lines.
    #[default]
    Normal,
    /// Collapse spaces and newlines; never wrap.
    NoWrap,
    /// Preserve spaces and newlines; never wrap.
    Pre,
    /// Preserve spaces and newlines; wrap lines.
    PreWrap,
    /// Collapse spaces, preserve newlines; wrap lines.
    PreLine,
}

impl WhiteSpace {
    /// Whether runs of spaces and tabs collapse to one space.
    #[must_use]
    pub fn collapses_spaces(self) -> bool {
        matches!(self, Self::Normal | Self::NoWrap | Self::PreLine)
    }

    /// Whether newlines in the source force a line break.
    #[must_use]
    pub fn preserves_newlines(self) -> bool {
        matches!(self, Self::Pre | Self::PreWrap | Self::PreLine)
    }

    /// Whether lines may wrap at spaces.
    #[must_use]
    pub fn wraps(self) -> bool {
        matches!(self, Self::Normal | Self::PreWrap | Self::PreLine)
    }
}

/// Supported CSS `flex-direction` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

impl FlexDirection {
    /// Whether the main axis is horizontal.
    pub fn is_row(self) -> bool {
        matches!(self, Self::Row | Self::RowReverse)
    }

    /// Whether items run from the end of the main axis (`row-reverse`, `column-reverse`).
    pub fn is_reversed(self) -> bool {
        matches!(self, Self::RowReverse | Self::ColumnReverse)
    }

    /// The CSS keyword.
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Row => "row",
            Self::RowReverse => "row-reverse",
            Self::Column => "column",
            Self::ColumnReverse => "column-reverse",
        }
    }
}

/// Supported CSS `flex-wrap` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexWrap {
    NoWrap,
    Wrap,
    /// Lines stack from the end of the cross axis.
    WrapReverse,
}

impl FlexWrap {
    /// Whether items may break into several lines.
    pub fn wraps(self) -> bool {
        !matches!(self, Self::NoWrap)
    }

    /// The CSS keyword.
    pub fn keyword(self) -> &'static str {
        match self {
            Self::NoWrap => "nowrap",
            Self::Wrap => "wrap",
            Self::WrapReverse => "wrap-reverse",
        }
    }
}

/// Supported CSS `justify-content` and `align-content` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JustifyContent {
    /// `normal` and `stretch`: `auto` tracks of grids grow, and the rest is at the start.
    Normal,
    FlexStart,
    Center,
    FlexEnd,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// Supported CSS `align-items` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignItems {
    Stretch,
    FlexStart,
    Center,
    FlexEnd,
}

/// A resolved or percentage CSS dimension.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dimension {
    Auto,
    MinContent,
    MaxContent,
    FitContent,
    Px(f32),
    Percent(f32),
    /// `calc()` of a length and a percentage.
    Calc {
        px: f32,
        percent: f32,
    },
    /// `min()`, `max()` or `clamp()` that depends on the size its percentages refer to.
    Bounded(crate::bounded::BoundedLength),
}

/// The offset and line selection are inherited together.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextIndent<T = Dimension> {
    pub amount: T,
    pub hanging: bool,
    pub each_line: bool,
}

impl Default for TextIndent {
    fn default() -> Self {
        Self {
            amount: Dimension::Px(0.0),
            hanging: false,
            each_line: false,
        }
    }
}

/// A solid decoration with pixel metrics fixed by its originating element.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextDecoration {
    pub color: ColorRgba,
    pub thickness: f32,
    /// Signed distance from the baseline to the top of this line.
    pub offset: f32,
}

/// Sizing of a background or mask tile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TileSize<T = Dimension> {
    Explicit(T, T),
    Cover,
    Contain,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TilePlacement {
    pub size: TileSize,
    pub position: (Dimension, Dimension),
    pub repeat: (bool, bool),
}

impl Default for TilePlacement {
    fn default() -> Self {
        Self {
            size: TileSize::Explicit(Dimension::Auto, Dimension::Auto),
            position: (Dimension::Percent(0.0), Dimension::Percent(0.0)),
            repeat: (true, true),
        }
    }
}

/// Four-sided pixel distances used for padding and border widths.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    /// Zero distances on all four edges.
    pub const ZERO: Self = Self {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };

    /// Uniform distances on all four edges.
    #[must_use]
    pub const fn all(value: f32) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }
}

/// Four-sided dimensions used for margins (supports `auto`, `px`, `%`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoEdges {
    pub top: Dimension,
    pub right: Dimension,
    pub bottom: Dimension,
    pub left: Dimension,
}

impl AutoEdges {
    /// Zero pixel dimensions on all four edges.
    pub const ZERO: Self = Self {
        top: Dimension::Px(0.0),
        right: Dimension::Px(0.0),
        bottom: Dimension::Px(0.0),
        left: Dimension::Px(0.0),
    };
}

impl Default for AutoEdges {
    fn default() -> Self {
        Self::ZERO
    }
}

/// Four-corner radii in pixels used for `border-radius`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CornerRadii {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl CornerRadii {
    /// Zero radius on all four corners.
    pub const ZERO: Self = Self {
        top_left: 0.0,
        top_right: 0.0,
        bottom_right: 0.0,
        bottom_left: 0.0,
    };

    /// Uniform radius on all four corners.
    #[must_use]
    pub const fn all(value: f32) -> Self {
        Self {
            top_left: value,
            top_right: value,
            bottom_right: value,
            bottom_left: value,
        }
    }
}

/// A single color stop along a CSS `linear-gradient(...)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    pub color: ColorRgba,
    pub position: f32,
}

/// Parsed CSS `linear-gradient(...)` background image specification.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearGradient {
    pub angle_deg: f32,
    pub stops: Vec<GradientStop>,
}

/// Parsed CSS `radial-gradient(...)` background image specification.
#[derive(Debug, Clone, PartialEq)]
pub struct RadialGradient {
    pub stops: Vec<GradientStop>,
}

/// One gradient layer of a background.
#[derive(Debug, Clone, PartialEq)]
pub enum GradientLayer {
    Linear(LinearGradient),
    Radial(RadialGradient),
}

impl GradientLayer {
    /// The color stops of the gradient.
    #[must_use]
    pub fn stops(&self) -> &[GradientStop] {
        match self {
            Self::Linear(gradient) => &gradient.stops,
            Self::Radial(gradient) => &gradient.stops,
        }
    }
}

/// The legacy `-webkit-box` properties that clamp text to a number of lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineClamp {
    /// Whether the box is a `-webkit-box` or `-webkit-inline-box`.
    pub webkit_box: bool,
    /// Whether `-webkit-box-orient` is `vertical`.
    pub vertical: bool,
    /// `-webkit-line-clamp`; 0 is `none`.
    pub lines: u32,
}

/// Rarely used style values, shared by the styles that have them so that the others stay small.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompatStyle {
    /// Standard deviation of a single CSS blur filter, in CSS pixels.
    pub filter_blur: f32,
    /// The gradient layers below the first one, topmost first.
    pub under_gradients: Option<std::sync::Arc<[GradientLayer]>>,
    /// Whether `background-clip: text` clips the background to the text.
    pub background_clip_text: bool,
    /// The color text takes inside a `background-clip: text` box when its own is transparent.
    pub clip_text_color: Option<ColorRgba>,
    /// Inherited `-webkit-text-fill-color`; `None` is `currentcolor`.
    pub text_fill_color: Option<ColorRgba>,
    pub line_clamp: LineClamp,
}

/// A parsed CSS `transition` specification for a single property.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CssTransitionSpec {
    pub property: String,
    pub duration_ms: u64,
}

/// A parsed CSS `box-shadow` specification.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxShadowSpec {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur_radius: f32,
    pub spread_radius: f32,
    pub color: ColorRgba,
    pub inset: bool,
}

/// A parsed CSS `text-shadow` specification.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextShadowSpec {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur_radius: f32,
    pub color: ColorRgba,
}

/// Supported CSS `animation-direction` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnimationDirection {
    #[default]
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

/// Supported CSS `animation-iteration-count` values.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum AnimationIterationCount {
    #[default]
    One,
    Count(f32),
    Infinite,
}

/// A parsed CSS `animation` specification referencing a `@keyframes` rule.
#[derive(Debug, Clone, PartialEq)]
pub struct CssAnimationSpec {
    pub name: String,
    pub duration_ms: u64,
    pub iteration_count: AnimationIterationCount,
    pub direction: AnimationDirection,
}

/// A single keyframe stop within a `@keyframes` rule.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyframeStop {
    pub offset: f32,
    pub declarations: Vec<Declaration>,
}

/// A parsed CSS `@keyframes` rule mapping a name to ordered stops.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyframesRule {
    pub name: String,
    pub stops: Vec<KeyframeStop>,
}

/// A parsed CSS `@font-face` rule binding a family name to a font source URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFaceRule {
    pub font_family: String,
    pub src_url: String,
    /// Lowest and highest `font-weight` the file covers.
    pub weights: (u16, u16),
    pub italic: bool,
    /// First and last code points of each `unicode-range`; empty when the rule has none.
    pub unicode_ranges: Vec<(u32, u32)>,
}

/// Fully cascaded and resolved computed style for a DOM node.
#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyle {
    /// Values of the custom properties (`--name`) in effect, with `var()` resolved.
    pub custom_properties: crate::custom_properties::CustomProperties,
    pub display: Display,
    /// Whether a `Flex`, `Grid` or `Table` box stands in a line of text (`inline-flex`).
    pub display_inline: bool,
    pub list_item: bool,
    /// Whether a `Block` box holds the floats inside it whatever else it is (`flow-root`).
    pub flow_root: bool,
    pub list_style_type: ListStyleType,
    pub list_style_inside: bool,
    pub list_style_image: Option<std::sync::Arc<str>>,
    pub visibility: Visibility,
    /// Inherited pointer targeting, true for auto and false for none.
    pub pointer_events: bool,
    pub float: Float,
    pub clear: Clear,
    pub box_sizing: BoxSizing,
    pub width: Dimension,
    pub height: Dimension,
    pub min_width: Dimension,
    pub min_height: Dimension,
    pub max_width: Dimension,
    pub max_height: Dimension,
    pub margin: AutoEdges,
    pub padding: Edges,
    /// Padding given as percentages of the containing block's width, added to `padding`
    /// (`calc(1rem + 5%)` has both parts).
    pub padding_percent: Edges,
    /// Padding sides given by `min()`, `max()` or `clamp()` of a percentage and a length
    /// (top, right, bottom, left); such a side ignores `padding` and `padding_percent`.
    pub padding_bounded: [Option<crate::bounded::BoundedLength>; 4],
    pub border_width: Edges,
    /// Border colors in CSS side order: top, right, bottom, left.
    pub border_colors: [ColorRgba; 4],
    pub outline: Outline,
    pub border_radius: CornerRadii,
    /// Corner radii given as percentages of the border box, added to `border_radius`.
    pub border_radius_percent: CornerRadii,
    pub background_color: ColorRgba,
    pub background_gradient: Option<LinearGradient>,
    /// Single URL alpha mask for the solid background.
    pub mask_image: Option<std::sync::Arc<str>>,
    pub background_url: Option<std::sync::Arc<str>>,
    pub background_tile: TilePlacement,
    pub mask_tile: TilePlacement,
    pub background_radial_gradient: Option<RadialGradient>,
    /// Further gradient layers, text fill and clipping, and line clamping, when any is set.
    pub compat: Option<std::sync::Arc<CompatStyle>>,
    pub color: ColorRgba,
    pub opacity: f32,
    pub overflow: Overflow,
    pub vertical_align: VerticalAlign,
    /// Use an ellipsis at the end of overflowing, clipped text lines.
    pub text_overflow_ellipsis: bool,
    pub object_fit: ObjectFit,
    /// `aspect-ratio`.
    pub aspect_ratio: AspectRatio,
    /// `container-type` and `container-name`.
    pub container: crate::container::ContainerSpec,
    /// Whether `appearance: none` takes the look of a check box or radio button away.
    pub appearance_none: bool,
    pub font_size: f32,
    pub line_height: f32,
    pub font_weight: u16,
    /// Inherited `font-style`: `true` for `italic` and `oblique`.
    pub font_italic: bool,
    pub text_align: TextAlign,
    /// Inherited first-line indent, relative to the containing block width.
    pub text_indent: TextIndent,
    /// Local underline, overline and line-through flags, before propagation.
    pub decoration_lines: [bool; 3],
    /// None represents currentColor.
    pub decoration_color: Option<ColorRgba>,
    pub decoration_thickness: Dimension,
    pub underline_offset: Dimension,
    /// Lines propagated from decorating boxes, in decoration_lines order.
    pub decorations: [Option<TextDecoration>; 3],
    /// Inherited `text-transform`.
    pub text_transform: TextTransform,
    /// Inherited `white-space`.
    pub white_space: WhiteSpace,
    pub overflow_wrap: OverflowWrap,
    pub word_break: WordBreak,
    /// Used color scheme (inherited).
    pub color_scheme: ColorScheme,
    /// `color` in the other scheme: equal to `color` unless the value is scheme-dependent (a
    /// system color such as the initial `CanvasText`, or `light-dark()`). Descendants that
    /// inherit it resolve it again in their own scheme, as the keyword is what they inherit.
    pub color_alt: ColorRgba,
    /// Inherited extra spacing between letters and words.
    pub letter_spacing: Spacing,
    pub word_spacing: Spacing,
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub justify_content: JustifyContent,
    pub align_content: JustifyContent,
    pub align_items: AlignItems,
    pub justify_items: AlignItems,
    /// `None` is `auto`: what the container says.
    pub align_self: Option<AlignItems>,
    pub justify_self: Option<AlignItems>,
    pub order: i32,
    pub gap: f32,
    pub row_gap: f32,
    pub column_gap: f32,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Dimension,
    pub clip: Option<std::sync::Arc<AutoEdges>>,
    pub clip_path_inset: Option<std::sync::Arc<AutoEdges>>,
    pub position: Position,
    pub top: Dimension,
    pub right: Dimension,
    pub bottom: Dimension,
    pub left: Dimension,
    pub z_index: i32,
    /// Whether `isolation: isolate` creates a new stacking context.
    pub isolation: bool,
    pub grid_template_columns: Vec<GridTrack>,
    pub grid_template_rows: Vec<GridTrack>,
    pub grid_column_names: GridLineNames,
    pub grid_row_names: GridLineNames,
    /// The tracks that items outside the template add, in turns.
    pub grid_auto_columns: Vec<GridTrack>,
    pub grid_auto_rows: Vec<GridTrack>,
    /// The tracks of `grid_template_columns` that repeat to fill the container.
    pub grid_auto_repeat: Option<std::sync::Arc<GridAutoRepeat>>,
    pub grid_template_areas: Option<std::sync::Arc<GridAreas>>,
    pub grid_auto_flow: GridAutoFlow,
    pub grid_column: GridPlacement,
    pub grid_row: GridPlacement,
    /// The sides of the item that are at lines with a name.
    pub grid_named_lines: GridNamedLines,
    pub transform: CssTransform,
    /// `translate`, `rotate` and `scale`, which apply around `transform`.
    pub individual_transforms: IndividualTransforms,
    /// `transform-origin`; `None` when no rule gives one: the middle of the box, or the origin of
    /// the user units in a drawing.
    pub transform_origin: Option<std::sync::Arc<TransformOrigin>>,
    pub transitions: Vec<CssTransitionSpec>,
    pub box_shadow: Option<BoxShadowSpec>,
    pub text_shadow: Option<TextShadowSpec>,
    pub animations: Vec<CssAnimationSpec>,
    pub font_family: Option<String>,
    pub content: Option<String>,
    /// What style rules say about drawing SVG shapes. Not inherited.
    pub svg: Option<std::sync::Arc<SvgProperties>>,
    /// How `line-height` was given, which children inherit (see
    /// [`crate::cascade::LineHeightSpec`]).
    pub line_height_spec: crate::cascade::LineHeightSpec,
}

impl ComputedStyle {
    #[must_use]
    pub fn filter_blur(&self) -> f32 {
        self.compat.as_deref().map_or(0.0, |rare| rare.filter_blur)
    }

    /// Every function that moves, turns or sizes the box: those of `translate`, `rotate` and
    /// `scale`, then those of `transform`.
    #[must_use]
    pub fn full_transform(&self) -> CssTransform {
        self.individual_transforms.around(&self.transform)
    }

    /// Whether any of `transform`, `translate`, `rotate` and `scale` is not `none`.
    #[must_use]
    pub fn is_transformed(&self) -> bool {
        !self.transform.is_none() || !self.individual_transforms.is_none()
    }

    /// The gradient layers below the first one, topmost first.
    #[must_use]
    pub fn background_under_gradients(&self) -> Option<&std::sync::Arc<[GradientLayer]>> {
        self.compat.as_deref()?.under_gradients.as_ref()
    }

    /// Whether `background-clip: text` clips the background to the text.
    #[must_use]
    pub fn background_clip_text(&self) -> bool {
        self.compat
            .as_deref()
            .is_some_and(|compat| compat.background_clip_text)
    }

    /// The `-webkit-box` properties that clamp lines.
    #[must_use]
    pub fn line_clamp(&self) -> LineClamp {
        self.compat
            .as_deref()
            .map_or_else(LineClamp::default, |compat| compat.line_clamp)
    }

    /// The color the glyphs of the text are filled with.
    #[must_use]
    pub fn text_paint_color(&self) -> ColorRgba {
        let Some(compat) = self.compat.as_deref() else {
            return self.color;
        };
        let fill = compat.text_fill_color.unwrap_or(self.color);
        match compat.clip_text_color {
            Some(fallback) if fill.a == 0 => {
                if fallback.a > 0 {
                    fallback
                } else {
                    self.color
                }
            }
            _ => fill,
        }
    }

    /// The most lines the inline content of the box shows, when it clamps them.
    #[must_use]
    pub fn clamped_lines(&self) -> Option<usize> {
        let clamp = self.line_clamp();
        (clamp.webkit_box
            && clamp.vertical
            && clamp.lines > 0
            && self.overflow != Overflow::Visible
            && matches!(self.display, Display::Block | Display::InlineBlock))
        .then_some(clamp.lines as usize)
    }

    /// The light and dark values of `color`.
    #[must_use]
    pub const fn color_pair(&self) -> [ColorRgba; 2] {
        match self.color_scheme {
            ColorScheme::Light => [self.color, self.color_alt],
            ColorScheme::Dark => [self.color_alt, self.color],
        }
    }
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            line_height_spec: crate::cascade::LineHeightSpec::Normal,
            custom_properties: crate::custom_properties::CustomProperties::default(),
            display: Display::Inline,
            display_inline: false,
            list_item: false,
            flow_root: false,
            list_style_type: ListStyleType::Disc,
            list_style_inside: false,
            list_style_image: None,
            visibility: Visibility::Visible,
            pointer_events: true,
            float: Float::None,
            clear: Clear::None,
            box_sizing: BoxSizing::ContentBox,
            width: Dimension::Auto,
            height: Dimension::Auto,
            min_width: Dimension::Auto,
            min_height: Dimension::Auto,
            max_width: Dimension::Auto,
            max_height: Dimension::Auto,
            margin: AutoEdges::default(),
            padding: Edges::default(),
            padding_percent: Edges::default(),
            padding_bounded: [None; 4],
            border_width: Edges::default(),
            border_colors: [ColorRgba::BLACK; 4],
            outline: Outline::default(),
            border_radius: CornerRadii::default(),
            border_radius_percent: CornerRadii::default(),
            background_color: ColorRgba::TRANSPARENT,
            background_gradient: None,
            mask_image: None,
            background_url: None,
            background_tile: TilePlacement::default(),
            mask_tile: TilePlacement::default(),
            background_radial_gradient: None,
            compat: None,
            color: ColorRgba::BLACK,
            opacity: 1.0,
            overflow: Overflow::Visible,
            vertical_align: VerticalAlign::Baseline,
            text_overflow_ellipsis: false,
            object_fit: ObjectFit::Fill,
            aspect_ratio: AspectRatio::AUTO,
            container: crate::container::ContainerSpec::default(),
            appearance_none: false,
            font_size: 16.0,
            line_height: 20.0,
            font_weight: 400,
            font_italic: false,
            text_align: TextAlign::Left,
            text_indent: TextIndent::default(),
            decoration_lines: [false; 3],
            decoration_color: None,
            decoration_thickness: Dimension::Auto,
            underline_offset: Dimension::Auto,
            decorations: [None; 3],
            text_transform: TextTransform::None,
            white_space: WhiteSpace::Normal,
            overflow_wrap: OverflowWrap::Normal,
            word_break: WordBreak::Normal,
            color_scheme: ColorScheme::Light,
            color_alt: ColorRgba::WHITE,
            letter_spacing: Spacing::NORMAL,
            word_spacing: Spacing::NORMAL,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            justify_content: JustifyContent::Normal,
            align_content: JustifyContent::Normal,
            align_items: AlignItems::Stretch,
            justify_items: AlignItems::Stretch,
            align_self: None,
            justify_self: None,
            order: 0,
            gap: 0.0,
            row_gap: 0.0,
            column_gap: 0.0,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Dimension::Auto,
            clip: None,
            clip_path_inset: None,
            position: Position::Static,
            top: Dimension::Auto,
            right: Dimension::Auto,
            bottom: Dimension::Auto,
            left: Dimension::Auto,
            z_index: 0,
            isolation: false,
            grid_template_columns: Vec::new(),
            grid_template_rows: Vec::new(),
            grid_column_names: None,
            grid_row_names: None,
            grid_auto_columns: Vec::new(),
            grid_auto_rows: Vec::new(),
            grid_auto_repeat: None,
            grid_template_areas: None,
            grid_auto_flow: GridAutoFlow::default(),
            grid_column: GridPlacement::default(),
            grid_row: GridPlacement::default(),
            grid_named_lines: GridNamedLines::default(),
            transform: CssTransform::NONE,
            individual_transforms: IndividualTransforms::default(),
            transform_origin: None,
            transitions: Vec::new(),
            box_shadow: None,
            text_shadow: None,
            animations: Vec::new(),
            font_family: None,
            content: None,
            svg: None,
        }
    }
}

/// CSS selector specificity ordered as `(id, class, tag)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Specificity {
    pub id: u16,
    pub class: u16,
    pub tag: u16,
}

impl Specificity {
    /// Zero specificity (`(0, 0, 0)`).
    pub const ZERO: Self = Self {
        id: 0,
        class: 0,
        tag: 0,
    };

    /// Constructs a specificity tuple `(id, class, tag)`.
    #[must_use]
    pub const fn new(id: u16, class: u16, tag: u16) -> Self {
        Self { id, class, tag }
    }

    /// Returns specificity as a `(id, class, tag)` tuple.
    #[must_use]
    pub const fn as_tuple(self) -> (u16, u16, u16) {
        (self.id, self.class, self.tag)
    }

    /// Combines two specificities with saturating addition.
    #[must_use]
    pub const fn saturating_add(self, other: Self) -> Self {
        Self {
            id: self.id.saturating_add(other.id),
            class: self.class.saturating_add(other.class),
            tag: self.tag.saturating_add(other.tag),
        }
    }
}

/// A parsed CSS property declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    pub property: String,
    pub value: String,
    pub important: bool,
}

/// A CSS rule pairing a selector list with declarations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
    /// Index into [`Stylesheet::layers`] of the cascade layer the rule is in.
    pub layer: Option<usize>,
    /// Index into [`Stylesheet::container_queries`] of the `@container` the rule is in,
    /// which must hold for the rule to apply.
    pub container: Option<u32>,
}

/// The condition of an `@container` rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerQuery {
    /// The name of the container the query asks, if it names one.
    pub name: Option<Box<str>>,
    /// The size condition, lowercase.
    pub condition: Box<str>,
    /// The query of the `@container` around this one, which must hold too.
    pub parent: Option<u32>,
}

/// A custom property registered with `@property`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredProperty {
    pub name: String,
    /// Whether elements that do not set it take the value of their parent.
    pub inherits: bool,
    /// Its value where nothing sets it.
    pub initial: Option<String>,
}

/// A parsed CSS stylesheet containing ordered rules, `@keyframes`, and `@font-face` definitions.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
    pub keyframes: Vec<KeyframesRule>,
    pub font_faces: Vec<FontFaceRule>,
    /// Full names (`outer.inner`) of the `@layer`s of this sheet, in the order they are named.
    pub layers: Vec<String>,
    /// The `@container` conditions its rules depend on.
    pub container_queries: Vec<ContainerQuery>,
    /// The custom properties it registers with `@property`.
    pub registered: Vec<RegisteredProperty>,
    /// Arena index of the shadow root whose `<style>` this sheet came from: its rules apply
    /// only inside that shadow tree, plus `:host` rules to the host. `None` is a document sheet.
    pub scope: Option<usize>,
    /// Rules left out because they broke a per-rule limit (selectors, declarations or
    /// `@keyframes` stops in one rule, or the size of one selector). As in browsers, only
    /// the offending rule is dropped; the rest of the sheet still applies.
    pub dropped_rules: Vec<lumen_error::LumenError>,
}

/// Viewport and environment properties used when evaluating `@media` rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaContext {
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub dark_mode: bool,
}

impl MediaContext {
    /// Creates a light-mode media evaluation context for `(viewport_width, viewport_height)`.
    #[must_use]
    pub const fn new(viewport_width: u32, viewport_height: u32) -> Self {
        Self {
            viewport_width,
            viewport_height,
            dark_mode: false,
        }
    }
}

impl Default for MediaContext {
    fn default() -> Self {
        Self::new(800, 600)
    }
}

#[cfg(test)]
mod aspect_ratio_tests {
    use super::AspectRatio;

    #[test]
    fn aspect_ratios_parse_and_choose_between_natural_and_preferred() {
        let parse = AspectRatio::parse;
        assert_eq!(parse("auto"), Some(AspectRatio::AUTO));
        assert_eq!(parse("16 / 9"), Some(AspectRatio::ratio(16.0 / 9.0)));
        assert_eq!(parse("2"), Some(AspectRatio::ratio(2.0)));
        assert_eq!(parse("auto 1"), Some(AspectRatio::auto_or(1.0)));
        assert_eq!(parse("3/1 AUTO"), Some(AspectRatio::auto_or(3.0)));
        // Degenerate ratios behave as `auto`; malformed ones are rejected.
        assert_eq!(parse("0 / 1"), Some(AspectRatio::AUTO));
        assert_eq!(parse("1 / 0"), Some(AspectRatio::AUTO));
        assert_eq!(parse("auto 0"), Some(AspectRatio::AUTO));
        for bad in [
            "",
            "auto auto",
            "-1",
            "1 / -2",
            "auto1",
            "a / b",
            "1 / 2 / 3",
            "nan",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
        assert_eq!(AspectRatio::AUTO.for_box(Some(2.0)), Some(2.0));
        assert_eq!(AspectRatio::ratio(1.0).for_box(Some(2.0)), Some(1.0));
        assert_eq!(AspectRatio::auto_or(1.0).for_box(Some(2.0)), Some(2.0));
        assert_eq!(AspectRatio::auto_or(1.0).for_box(None), Some(1.0));
        assert_eq!(AspectRatio::AUTO.preferred(), None);
        assert_eq!(AspectRatio::auto_or(4.0).parts(), (true, Some(4.0)));
        assert_eq!(AspectRatio::ratio(f32::INFINITY), AspectRatio::AUTO);
    }
}
