#![forbid(unsafe_code)]

//! CSS cascade, specificity, `!important`, unit resolution, shorthands, and inheritance.

mod background;
mod clipping;
pub(crate) mod compat;
mod content;
mod cycles;
mod grid_lines;
mod grid_shorthand;
mod grid_tracks;
mod lists;
mod outline;
mod placement;
mod tiles;
pub(crate) mod viewport_units;
mod warnings;

use grid_tracks::GridTracksValue;
use placement::Named;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use lumen_dom::{Document, NodeId};
use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, LimitViolation, ResourceLimits};

use crate::ancestor_filter::{AncestorFilter, AncestorFilters};
use crate::container::{query_holds, ContainerNames, ContainerSpec, ContainerType};
use crate::custom_properties::{CustomMemo, CustomProperties, Overlay, Registered, VarLookup};
use crate::hints::presentational_hints;
use crate::layers::LayerRanks;
use crate::parser::{
    check_css_math_depth, find_matching_paren, parse_animation_direction_list,
    parse_animation_duration_list, parse_animation_iteration_count_list, parse_animation_name_list,
    parse_animation_shorthand, parse_box_shadow, parse_color, parse_f32_finite,
    parse_individual_transform, parse_inline_declarations, parse_length, parse_linear_gradient,
    parse_object_fit, parse_radial_gradient_with_color, parse_text_shadow, parse_transform,
    parse_transform_origin, parse_transition_duration_list, parse_transition_property_list,
    parse_transition_shorthand, record_unknown_property, split_top_level_whitespace, ColorContext,
    ColorValue, CssLength, ParsedBoxShadow, ParsedTextShadow, TransformOp,
};
use crate::rule_index::RuleIndex;
use crate::selectors::{DomView, InteractionState, PseudoElement, Selector, SelectorTarget};
use crate::svg_properties::{svg_property, SvgProperties};
use crate::transform::{
    CssTransform, IndividualTransform, LengthPercentage, TransformFunction, TransformOrigin,
};
use crate::types::{
    AlignItems, AnimationDirection, AnimationIterationCount, AspectRatio, AutoEdges, BoxShadowSpec,
    BoxSizing, Clear, ColorRgba, ColorScheme, ComputedStyle, CornerRadii, CssAnimationSpec,
    CssTransitionSpec, Declaration, Dimension, Display, Edges, FlexDirection, FlexWrap, Float,
    GridAreas, GridAutoFlow, GridLine, JustifyContent, KeyframeStop, KeyframesRule, ObjectFit,
    Overflow, OverflowWrap, Position, Spacing, Specificity, Stylesheet, TextAlign, TextIndent,
    TextShadowSpec, TextTransform, VerticalAlign, Visibility, WhiteSpace, WordBreak,
};
use crate::ua::default_ua_stylesheet;

const PROP_COUNT: usize = PropertyId::BackgroundClip as usize + 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CascadeOrigin {
    UaNormal = 0,
    AuthorNormal = 1,
    InlineNormal = 2,
    AuthorImportant = 3,
    InlineImportant = 4,
    UaImportant = 5,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Priority {
    origin: CascadeOrigin,
    /// Rank of the cascade layer (see [`LayerRanks`]).
    layer: u32,
    specificity: Specificity,
    order: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
enum PropertyId {
    Display = 0,
    BoxSizing,
    Width,
    Height,
    MinWidth,
    MinHeight,
    MaxWidth,
    MaxHeight,
    MarginTop,
    MarginRight,
    MarginBottom,
    MarginLeft,
    PaddingTop,
    PaddingRight,
    PaddingBottom,
    PaddingLeft,
    BorderTopWidth,
    BorderRightWidth,
    BorderBottomWidth,
    BorderLeftWidth,
    BorderTopStyle,
    BorderRightStyle,
    BorderBottomStyle,
    BorderLeftStyle,
    BorderTopColor,
    BorderRightColor,
    BorderBottomColor,
    BorderLeftColor,
    OutlineColor,
    OutlineWidth,
    OutlineStyle,
    OutlineOffset,
    BorderTopLeftRadius,
    BorderTopRightRadius,
    BorderBottomRightRadius,
    BorderBottomLeftRadius,
    BackgroundColor,
    Color,
    Opacity,
    Overflow,
    VerticalAlign,
    TextOverflow,
    FontSize,
    LineHeight,
    FontWeight,
    FontStyle,
    TextAlign,
    TextIndent,
    DecorationLines,
    DecorationColor,
    DecorationThickness,
    UnderlineOffset,
    TextTransform,
    WhiteSpace,
    OverflowWrap,
    ListStyleType,
    ListStylePosition,
    WordBreak,
    ColorScheme,
    LetterSpacing,
    WordSpacing,
    FlexDirection,
    FlexWrap,
    JustifyContent,
    AlignContent,
    AlignItems,
    JustifyItems,
    AlignSelf,
    JustifySelf,
    Order,
    GridAutoFlow,
    RowGap,
    ColumnGap,
    GapSummary,
    FlexGrow,
    FlexShrink,
    FlexBasis,
    Position,
    Top,
    Right,
    Bottom,
    Left,
    ZIndex,
    Isolation,
    GridColumnStart,
    GridColumnEnd,
    GridRowStart,
    GridRowEnd,
    ObjectFit,
    Appearance,
    Visibility,
    PointerEvents,
    Float,
    Clear,
    AspectRatio,
    ContainerType,
    ContainerName,
    LineClamp,
    BoxOrient,
    TextFillColor,
    FilterBlur,
    BackgroundClip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BorderStyleKind {
    None,
    Visible,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CascadedValue {
    Inherit,
    Initial,
    Display(Display),
    /// `inline-flex`, `inline-grid`, `inline-table`.
    InlineDisplay(Display),
    Visibility(Visibility),
    PointerEvents(bool),
    Isolation(bool),
    Float(Float),
    Clear(Clear),
    BoxSizing(BoxSizing),
    Length(CssLength),
    Color(ColorValue),
    BorderStyle(BorderStyleKind),
    OutlineStyle(crate::OutlineStyle),
    Number(f32),
    Percent(f32),
    NormalKeyword,
    FontSizeKeyword(f32),
    FontSizeRelative(f32),
    FontWeight(u16),
    FontItalic(bool),
    FontWeightRelative(i16),
    Overflow(Overflow),
    VerticalAlign(VerticalAlign),
    VerticalShift(CssLength),
    TextOverflow(bool),
    ObjectFit(ObjectFit),
    /// Whether `appearance` is `none`.
    Appearance(bool),
    TextAlign(TextAlign),
    TextIndent(TextIndent<CssLength>),
    DecorationLines([bool; 3]),
    TextTransform(TextTransform),
    WhiteSpace(WhiteSpace),
    OverflowWrap(OverflowWrap),
    ListItem,
    FlowRoot,
    /// `-webkit-box` or `-webkit-inline-box`, laid out as the block it holds.
    WebkitBox(Display),
    LineClamp(u32),
    BoxOrient(bool),
    BackgroundClipText(bool),
    ListStyleType(crate::ListStyleType),
    ListStyleInside(bool),
    WordBreak(WordBreak),
    ColorScheme(ColorScheme),
    FlexDirection(FlexDirection),
    FlexWrap(FlexWrap),
    JustifyContent(JustifyContent),
    AlignItems(AlignItems),
    AlignSelf(Option<AlignItems>),
    Order(i32),
    GridAutoFlow(GridAutoFlow),
    Position(Position),
    ZIndex(i32),
    GridLine(GridLine),
    AspectRatio(AspectRatio),
    ContainerType(ContainerType),
    ContainerName(ContainerNames),
}

/// The `line-height` an element passes on to its children: `normal` and numbers are
/// inherited as they are and resolved against each child's own font size, lengths and
/// percentages as the pixels they came to.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum LineHeightSpec {
    #[default]
    Normal,
    Number(f32),
    FixedPx(f32),
}

impl LineHeightSpec {
    fn resolve(self, font_size: f32) -> f32 {
        match self {
            Self::Normal => 1.25 * font_size,
            Self::Number(factor) => factor * font_size,
            Self::FixedPx(px) => px,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BackgroundGradientValue {
    Inherit,
    Initial,
    None,
    Linear(String),
    Radial(String),
    /// Several gradients, topmost first.
    Layers(Vec<BackgroundGradientValue>),
}

#[derive(Debug, Clone, PartialEq)]
enum TransformValue {
    Inherit,
    Initial,
    Ops(Vec<TransformOp>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TransformOriginValue {
    Inherit,
    Initial,
    At(CssLength, CssLength),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TransitionPropertyValue {
    Inherit,
    Initial,
    None,
    Properties(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TransitionDurationValue {
    Inherit,
    Initial,
    Durations(Vec<u64>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum BoxShadowValue {
    Inherit,
    Initial,
    None,
    Shadow(ParsedBoxShadow),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TextShadowValue {
    Inherit,
    Initial,
    None,
    Shadow(ParsedTextShadow),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AnimationNameValue {
    Inherit,
    Initial,
    None,
    Names(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AnimationDurationValue {
    Inherit,
    Initial,
    Durations(Vec<u64>),
}

#[derive(Debug, Clone, PartialEq)]
enum AnimationIterationCountValue {
    Inherit,
    Initial,
    Counts(Vec<AnimationIterationCount>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AnimationDirectionValue {
    Inherit,
    Initial,
    Directions(Vec<AnimationDirection>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum FontFamilyValue {
    Inherit,
    Initial,
    Family(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ContentValue {
    Inherit,
    Initial,
    None,
    Text(String),
}

enum ImageSource {
    Inherit,
    None,
    Url(Arc<str>),
}

type Winners = [Option<(Priority, CascadedValue)>; PROP_COUNT];

struct CascadeWinners {
    props: Winners,
    clip: clipping::Slot,
    clip_path: clipping::Slot,
    grid_template_columns: Option<(Priority, GridTracksValue)>,
    grid_template_rows: Option<(Priority, GridTracksValue)>,
    background_gradient: Option<(Priority, BackgroundGradientValue)>,
    mask_image: Option<(Priority, ImageSource)>,
    list_image: Option<(Priority, ImageSource)>,
    background_url: Option<(Priority, ImageSource)>,
    background_tile: tiles::Winners,
    mask_tile: tiles::Winners,
    transform: Option<(Priority, TransformValue)>,
    /// `translate`, `rotate` and `scale`.
    individual_transforms: [Option<(Priority, TransformValue)>; 3],
    transform_origin: Option<(Priority, TransformOriginValue)>,
    transition_property: Option<(Priority, TransitionPropertyValue)>,
    transition_duration: Option<(Priority, TransitionDurationValue)>,
    box_shadow: Option<(Priority, BoxShadowValue)>,
    text_shadow: Option<(Priority, TextShadowValue)>,
    animation_name: Option<(Priority, AnimationNameValue)>,
    animation_duration: Option<(Priority, AnimationDurationValue)>,
    animation_iteration_count: Option<(Priority, AnimationIterationCountValue)>,
    animation_direction: Option<(Priority, AnimationDirectionValue)>,
    font_family: Option<(Priority, FontFamilyValue)>,
    grid_auto_columns: Option<(Priority, GridTracksValue)>,
    grid_auto_rows: Option<(Priority, GridTracksValue)>,
    /// The names of the row start, column start, row end and column end.
    grid_lines: [Option<(Priority, Named<Arc<str>>)>; 4],
    grid_template_areas: Option<(Priority, Named<Arc<GridAreas>>)>,
    content: Option<(Priority, ContentValue)>,
    svg: Vec<(Priority, &'static str, String)>,
}

impl CascadeWinners {
    fn new() -> Self {
        Self {
            props: [None; PROP_COUNT],
            grid_template_columns: None,
            grid_template_rows: None,
            background_gradient: None,
            clip: None,
            clip_path: None,
            mask_image: None,
            list_image: None,
            background_url: None,
            background_tile: Default::default(),
            mask_tile: Default::default(),
            transform: None,
            individual_transforms: Default::default(),
            transform_origin: None,
            transition_property: None,
            transition_duration: None,
            box_shadow: None,
            text_shadow: None,
            animation_name: None,
            animation_duration: None,
            animation_iteration_count: None,
            animation_direction: None,
            font_family: None,
            grid_auto_columns: None,
            grid_auto_rows: None,
            grid_lines: [None, None, None, None],
            grid_template_areas: None,
            content: None,
            svg: Vec::new(),
        }
    }

    /// Adds a declaration of a property SVG shapes have. The one with the highest priority,
    /// or the last of equal ones, wins.
    fn set_svg(&mut self, priority: Priority, name: &'static str, value: &str) {
        match self.svg.iter_mut().find(|(_, held, _)| *held == name) {
            Some((held, _, text)) if priority >= *held => {
                *held = priority;
                value.clone_into(text);
            }
            Some(_) => {}
            None => self.svg.push((priority, name, value.to_owned())),
        }
    }
}

fn set_slot_winner<T>(slot: &mut Option<(Priority, T)>, priority: Priority, value: T) {
    let should_replace = match slot {
        Some((existing_prio, _)) => priority >= *existing_prio,
        None => true,
    };
    if should_replace {
        *slot = Some((priority, value));
    }
}

fn set_background_gradient_winner(
    slot: &mut Option<(Priority, BackgroundGradientValue)>,
    priority: Priority,
    value: BackgroundGradientValue,
) {
    set_slot_winner(slot, priority, value);
}

fn set_winner(winners: &mut Winners, prop: PropertyId, priority: Priority, value: CascadedValue) {
    let slot = &mut winners[prop as usize];
    set_slot_winner(slot, priority, value);
}

pub(crate) fn limit_error(violation: LimitViolation) -> LumenError {
    lumen_error::record(
        ErrorTier::Medium,
        Subsystem::Css,
        violation.kind.as_str(),
        violation.to_string(),
    )
}

/// Computes fully cascaded and inherited styles for every node in `doc`.
///
/// The returned `Vec<ComputedStyle>` has length `doc.node_count()` and is indexed by
/// `NodeId.0 as usize`.
pub fn compute_styles(
    doc: &Document,
    stylesheets: &[Stylesheet],
    limits: &ResourceLimits,
) -> Result<Vec<ComputedStyle>, LumenError> {
    compute_styles_with_state(doc, stylesheets, &InteractionState::default(), limits)
}

/// Computes fully cascaded and inherited styles for every node in `doc`, taking interactive DOM
/// state (`:focus`, `:hover`, `:checked`) into account.
pub fn compute_styles_with_state(
    doc: &Document,
    stylesheets: &[Stylesheet],
    state: &InteractionState,
    limits: &ResourceLimits,
) -> Result<Vec<ComputedStyle>, LumenError> {
    compute_styles_view_with_state(doc, stylesheets, state, limits)
}

/// [`compute_styles_with_state`] with what was prepared once for `stylesheets`.
pub fn compute_styles_prepared(
    doc: &Document,
    stylesheets: &[Stylesheet],
    prepared: &Arc<PreparedSheets>,
    state: &InteractionState,
    limits: &ResourceLimits,
) -> Result<Vec<ComputedStyle>, LumenError> {
    compute_styles_view_prepared(
        doc,
        stylesheets,
        ElementCascade::with_prepared(prepared, stylesheets, limits),
        state,
        limits,
    )
}

/// What the cascade of every element shares about one set of sheets: the order of their
/// layers and an index of their rules. A page keeps it from frame to frame until its sheets
/// change, instead of indexing every rule again for each restyle.
#[derive(Debug)]
pub struct PreparedSheets {
    layers: LayerRanks,
    /// One index for each sheet.
    indexes: Vec<RuleIndex>,
    sheets_have_custom_props: bool,
    registered: Registered,
    /// The number of rules and the tree of each sheet, which the sheets given with it are
    /// checked against.
    shape: Vec<(usize, Option<usize>)>,
    /// The indexes of the pseudo-element rules, made when first asked for.
    pseudo: OnceLock<PseudoIndexes>,
    /// Precomputed selector reach metadata for incremental restyling, made when first asked for.
    restyle_info: OnceLock<crate::restyle::RestyleSheetInfo>,
}

impl PreparedSheets {
    #[must_use]
    pub fn new(stylesheets: &[Stylesheet]) -> Self {
        Self {
            layers: LayerRanks::new(stylesheets),
            indexes: stylesheets.iter().map(RuleIndex::new).collect(),
            sheets_have_custom_props: stylesheets.iter().any(|s| {
                s.rules
                    .iter()
                    .any(|r| r.declarations.iter().any(|d| d.property.starts_with("--")))
            }),
            registered: registered_in(stylesheets),
            shape: Self::shape_of(stylesheets),
            pseudo: OnceLock::new(),
            restyle_info: OnceLock::new(),
        }
    }

    /// Precomputed selector reach metadata for incremental restyling of `stylesheets`.
    pub(crate) fn restyle_info(
        &self,
        stylesheets: &[Stylesheet],
    ) -> Option<&crate::restyle::RestyleSheetInfo> {
        self.fits(stylesheets).then(|| {
            self.restyle_info
                .get_or_init(|| crate::restyle::compute_restyle_info(stylesheets))
        })
    }

    /// What the pseudo-element cascade reads of `stylesheets`, when this was prepared for
    /// them.
    fn pseudo_sheets(&self, stylesheets: &[Stylesheet]) -> Option<PseudoSheetsRef<'_>> {
        self.fits(stylesheets).then(|| PseudoSheetsRef {
            layers: &self.layers,
            registered: &self.registered,
            indexes: self.pseudo.get_or_init(|| PseudoIndexes::new(stylesheets)),
        })
    }

    fn shape_of(stylesheets: &[Stylesheet]) -> Vec<(usize, Option<usize>)> {
        stylesheets
            .iter()
            .map(|sheet| (sheet.rules.len(), sheet.scope))
            .collect()
    }

    /// Whether this was prepared for sheets shaped like `stylesheets`.
    fn fits(&self, stylesheets: &[Stylesheet]) -> bool {
        self.shape.len() == stylesheets.len()
            && self
                .shape
                .iter()
                .zip(stylesheets)
                .all(|(&(rules, scope), sheet)| rules == sheet.rules.len() && scope == sheet.scope)
    }
}

/// What the document sheets among `stylesheets` register; shadow trees cannot.
fn registered_in(stylesheets: &[Stylesheet]) -> Registered {
    let document = stylesheets.iter().filter(|sheet| sheet.scope.is_none());
    Registered::new(document.flat_map(|sheet| &sheet.registered), MAX_REGISTERED)
}

/// How many custom properties a page may register.
const MAX_REGISTERED: usize = 1_024;

#[allow(dead_code)]
pub(crate) fn compute_styles_view<D: DomView>(
    dom: &D,
    stylesheets: &[Stylesheet],
    limits: &ResourceLimits,
) -> Result<Vec<ComputedStyle>, LumenError> {
    compute_styles_view_with_state(dom, stylesheets, &InteractionState::default(), limits)
}

/// What the cascade of one element after another shares: the order of the layers and an index of
/// the rules, the root font size of `rem` lengths and the limits that were already reported.
#[derive(Debug, Clone)]
pub(crate) struct ElementCascade {
    prepared: Arc<PreparedSheets>,
    max_span: u16,
    pub(crate) root_font_size: f32,
    grid_limit_logged: bool,
    custom_prop_limit_logged: bool,
    var_cycle_logged: bool,
    var_depth_logged: bool,
    math_depth_logged: bool,
    shadow_blur_limit_logged: bool,
    unknown_props_seen: HashSet<String>,
    custom_memo: CustomMemo,
    /// One index of `::before`/`::after` rules for each author sheet, made when a pseudo-element
    /// style is first asked for.
    pseudo_indexes: Option<Vec<RuleIndex>>,
    pseudo_run: PseudoCascadeRun,
    /// The ancestors of the elements of the current document state, for a quick rejection
    /// of selectors that need ancestors an element does not have.
    ancestors: AncestorFilters,
}

impl ElementCascade {
    pub(crate) fn new(stylesheets: &[Stylesheet], limits: &ResourceLimits) -> Self {
        Self::from_prepared(Arc::new(PreparedSheets::new(stylesheets)), limits)
    }

    /// A cascade over what was prepared for `stylesheets`; prepared for other sheets, it is
    /// made again.
    pub(crate) fn with_prepared(
        prepared: &Arc<PreparedSheets>,
        stylesheets: &[Stylesheet],
        limits: &ResourceLimits,
    ) -> Self {
        if prepared.fits(stylesheets) {
            Self::from_prepared(Arc::clone(prepared), limits)
        } else {
            Self::new(stylesheets, limits)
        }
    }

    fn from_prepared(prepared: Arc<PreparedSheets>, limits: &ResourceLimits) -> Self {
        warnings::reset();
        Self {
            prepared,
            max_span: limits.max_grid_tracks.clamp(1, u16::MAX as usize) as u16,
            root_font_size: 16.0,
            grid_limit_logged: false,
            custom_prop_limit_logged: false,
            var_cycle_logged: false,
            var_depth_logged: false,
            math_depth_logged: false,
            shadow_blur_limit_logged: false,
            unknown_props_seen: HashSet::new(),
            custom_memo: CustomMemo::default(),
            pseudo_indexes: None,
            pseudo_run: PseudoCascadeRun::new(limits),
            ancestors: AncestorFilters::default(),
        }
    }

    /// The style of the `::before` or `::after` pseudo-element of the element `node_id`, whose
    /// own style is `element_style`. Without a rule for it, the style it inherits.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compute_pseudo(
        &mut self,
        doc: &Document,
        node_id: NodeId,
        pe: PseudoElement,
        stylesheets: &[Stylesheet],
        state: &InteractionState,
        limits: &ResourceLimits,
        element_style: &ComputedStyle,
    ) -> ComputedStyle {
        let indexes = self.pseudo_indexes.get_or_insert_with(|| {
            stylesheets
                .iter()
                .map(RuleIndex::for_pseudo_elements)
                .collect()
        });
        let candidates: Vec<Vec<u32>> = indexes
            .iter()
            .map(|index| index.selector_candidates(doc, node_id))
            .collect();
        let element = PseudoOrigin {
            doc,
            node_id,
            trees: NodeTrees::of(doc, node_id),
            indexes,
            candidates: &candidates,
            ancestors: self.ancestors.of(doc, node_id),
            parent_style: element_style,
            limits,
        };
        self.pseudo_run
            .style(
                &element,
                pe,
                stylesheets,
                &self.prepared.layers,
                &self.prepared.registered,
                state,
                self.root_font_size,
                true,
            )
            .unwrap_or_else(|| element_style.clone())
    }

    /// Forgets what holds for the last document state: its root font size and its ancestors.
    pub(crate) fn reset(&mut self) {
        self.root_font_size = 16.0;
        self.ancestors.clear();
    }

    /// The style of the element `node_id`, whose `parent` was computed before it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compute<D: DomView>(
        &mut self,
        dom: &D,
        node_id: D::Id,
        stylesheets: &[Stylesheet],
        state: &InteractionState,
        limits: &ResourceLimits,
        parent: Option<(&ComputedStyle, LineHeightSpec)>,
    ) -> Result<(ComputedStyle, LineHeightSpec), LumenError> {
        let default_parent_style;
        let (parent_style, parent_lh) = match parent {
            Some(parent) => parent,
            None => {
                default_parent_style = ComputedStyle::default();
                (&default_parent_style, LineHeightSpec::Normal)
            }
        };
        let inline_decls = match dom.inline_style(node_id) {
            Some(inline_css) => parse_inline_declarations(inline_css, limits)?,
            None => Vec::new(),
        };
        let hint_decls = presentational_hints(dom, node_id, limits)?;
        let ancestors = self.ancestors.of(dom, node_id);
        let matched_decls = collect_all_matched_decls(
            dom,
            node_id,
            AuthorSheets {
                stylesheets,
                indexes: &self.prepared.indexes,
                layers: &self.prepared.layers,
            },
            &ancestors,
            state,
            &hint_decls,
            &inline_decls,
        );

        // Shared between a parent and every descendant that declares no custom property of its
        // own, so a page with thousands of them does not copy the whole set onto every element.
        let inherited_custom = parent_style.custom_properties.clone();
        let custom_properties = if self.prepared.sheets_have_custom_props
            || !self.prepared.registered.is_empty()
            || !inherited_custom.is_empty()
            || inline_decls.iter().any(|d| d.property.starts_with("--"))
        {
            resolve_node_custom_properties(
                inherited_custom,
                &mut self.custom_memo,
                &self.prepared.registered,
                &matched_decls,
                limits,
                &mut self.custom_prop_limit_logged,
                &mut self.var_cycle_logged,
                &mut self.var_depth_logged,
            )
        } else {
            inherited_custom
        };

        let winners = resolve_cascade_winners(
            &matched_decls,
            &custom_properties,
            &state.viewport,
            limits,
            &mut self.var_depth_logged,
            &mut self.grid_limit_logged,
            &mut self.math_depth_logged,
            &mut self.unknown_props_seen,
        );
        let (mut computed, resolved_lh) = resolve_element_style(
            &winners,
            parent_style,
            parent_lh,
            self.root_font_size,
            self.max_span,
            limits,
            &mut self.shadow_blur_limit_logged,
        );
        if dom
            .tag_name(node_id)
            .is_some_and(|t| t.eq_ignore_ascii_case("html"))
        {
            self.root_font_size = computed.font_size;
        }
        computed.custom_properties = custom_properties;
        Ok((computed, resolved_lh))
    }
}

pub(crate) fn compute_styles_view_with_state<D: DomView>(
    dom: &D,
    stylesheets: &[Stylesheet],
    state: &InteractionState,
    limits: &ResourceLimits,
) -> Result<Vec<ComputedStyle>, LumenError> {
    compute_styles_view_prepared(
        dom,
        stylesheets,
        ElementCascade::new(stylesheets, limits),
        state,
        limits,
    )
}

fn compute_styles_view_prepared<D: DomView>(
    dom: &D,
    stylesheets: &[Stylesheet],
    mut cascade: ElementCascade,
    state: &InteractionState,
    limits: &ResourceLimits,
) -> Result<Vec<ComputedStyle>, LumenError> {
    let node_count = dom.node_count();
    if let Err(v) = check_limit(
        LimitKind::DomNodes,
        dom.live_node_count(),
        limits.max_dom_nodes,
    ) {
        return Err(limit_error(v));
    }
    if node_count == 0 {
        return Ok(Vec::new());
    }

    let mut styles = vec![ComputedStyle::default(); node_count];
    let mut lh_specs = vec![LineHeightSpec::Normal; node_count];
    let order = build_top_down_order(dom, node_count);

    for node_id in order {
        let idx = D::index(node_id);
        if idx >= node_count {
            continue;
        }

        if dom.is_text(node_id) {
            if let Some(parent_id) = dom.parent(node_id) {
                let p_idx = D::index(parent_id);
                if p_idx < node_count {
                    inherit_text_style(&mut styles, idx, p_idx);
                    lh_specs[idx] = lh_specs[p_idx];
                }
            }
            continue;
        }

        if !dom.is_element(node_id) {
            continue;
        }

        let parent = dom
            .parent(node_id)
            .map(D::index)
            .filter(|&p_idx| p_idx < node_count)
            .map(|p_idx| (&styles[p_idx], lh_specs[p_idx]));
        let (computed, resolved_lh) =
            cascade.compute(dom, node_id, stylesheets, state, limits, parent)?;
        styles[idx] = computed;
        lh_specs[idx] = resolved_lh;
    }

    Ok(styles)
}

/// Computes generated `::before` and `::after` pseudo-element [`ComputedStyle`] entries for
/// every element in `doc` whose matching pseudo-element rules produce non-`none` `content`.
pub fn compute_pseudo_styles_with_state(
    doc: &Document,
    stylesheets: &[Stylesheet],
    element_styles: &[ComputedStyle],
    state: &InteractionState,
    limits: &ResourceLimits,
) -> Result<HashMap<(NodeId, PseudoElement), ComputedStyle>, LumenError> {
    let sheets = PseudoSheets::new(stylesheets);
    pseudo_styles_of(
        doc,
        stylesheets,
        &sheets.borrow(),
        element_styles,
        state,
        limits,
        None,
    )
}

/// [`compute_pseudo_styles_with_state`] with what was prepared once for `stylesheets`.
pub fn compute_pseudo_styles_prepared(
    doc: &Document,
    stylesheets: &[Stylesheet],
    prepared: &PreparedSheets,
    element_styles: &[ComputedStyle],
    state: &InteractionState,
    limits: &ResourceLimits,
) -> Result<HashMap<(NodeId, PseudoElement), ComputedStyle>, LumenError> {
    match prepared.pseudo_sheets(stylesheets) {
        Some(sheets) => pseudo_styles_of(
            doc,
            stylesheets,
            &sheets,
            element_styles,
            state,
            limits,
            None,
        ),
        None => compute_pseudo_styles_with_state(doc, stylesheets, element_styles, state, limits),
    }
}

/// Like [`compute_pseudo_styles_with_state`], for the `::before` and `::after` of `nodes`
/// only. A frame where only these elements changed style, such as animated ones, replaces
/// their entries in the last frame's map with these.
pub fn compute_pseudo_styles_for_nodes(
    doc: &Document,
    stylesheets: &[Stylesheet],
    element_styles: &[ComputedStyle],
    state: &InteractionState,
    limits: &ResourceLimits,
    nodes: &[NodeId],
) -> Result<HashMap<(NodeId, PseudoElement), ComputedStyle>, LumenError> {
    if nodes.is_empty() {
        return Ok(HashMap::new());
    }
    let sheets = PseudoSheets::new(stylesheets);
    pseudo_styles_of(
        doc,
        stylesheets,
        &sheets.borrow(),
        element_styles,
        state,
        limits,
        Some(nodes),
    )
}

/// [`compute_pseudo_styles_for_nodes`] with what was prepared once for `stylesheets`.
pub fn compute_pseudo_styles_for_nodes_prepared(
    doc: &Document,
    stylesheets: &[Stylesheet],
    prepared: &PreparedSheets,
    element_styles: &[ComputedStyle],
    state: &InteractionState,
    limits: &ResourceLimits,
    nodes: &[NodeId],
) -> Result<HashMap<(NodeId, PseudoElement), ComputedStyle>, LumenError> {
    if nodes.is_empty() {
        return Ok(HashMap::new());
    }
    match prepared.pseudo_sheets(stylesheets) {
        Some(sheets) => pseudo_styles_of(
            doc,
            stylesheets,
            &sheets,
            element_styles,
            state,
            limits,
            Some(nodes),
        ),
        None => {
            compute_pseudo_styles_for_nodes(doc, stylesheets, element_styles, state, limits, nodes)
        }
    }
}

/// The indexes of the `::before` and `::after` rules of a set of sheets.
#[derive(Debug)]
struct PseudoIndexes {
    has_pseudo_rules: bool,
    /// The rules of each sheet for pseudo-elements.
    indexes: Vec<RuleIndex>,
    /// Those of them that can give a pseudo-element content.
    content_indexes: Vec<RuleIndex>,
}

impl PseudoIndexes {
    fn new(stylesheets: &[Stylesheet]) -> Self {
        let has_pseudo_rules = stylesheets.iter().any(|sheet| {
            sheet.rules.iter().any(|rule| {
                rule.selectors
                    .iter()
                    .any(|sel| sel.pseudo_element.is_some())
            })
        });
        if !has_pseudo_rules {
            return Self {
                has_pseudo_rules,
                indexes: Vec::new(),
                content_indexes: Vec::new(),
            };
        }
        Self {
            has_pseudo_rules,
            indexes: stylesheets
                .iter()
                .map(RuleIndex::for_pseudo_elements)
                .collect(),
            content_indexes: stylesheets
                .iter()
                .map(RuleIndex::for_generated_content)
                .collect(),
        }
    }
}

/// The layers and pseudo-element indexes of sheets that were not prepared.
struct PseudoSheets {
    layers: LayerRanks,
    registered: Registered,
    indexes: PseudoIndexes,
}

impl PseudoSheets {
    fn new(stylesheets: &[Stylesheet]) -> Self {
        Self {
            layers: LayerRanks::new(stylesheets),
            registered: registered_in(stylesheets),
            indexes: PseudoIndexes::new(stylesheets),
        }
    }

    fn borrow(&self) -> PseudoSheetsRef<'_> {
        PseudoSheetsRef {
            layers: &self.layers,
            registered: &self.registered,
            indexes: &self.indexes,
        }
    }
}

/// What the pseudo-element cascade reads of a set of sheets.
#[derive(Clone, Copy)]
struct PseudoSheetsRef<'a> {
    layers: &'a LayerRanks,
    registered: &'a Registered,
    indexes: &'a PseudoIndexes,
}

/// The `::before` and `::after` styles of the elements of `doc`, or of `only` those.
fn pseudo_styles_of(
    doc: &Document,
    stylesheets: &[Stylesheet],
    prepared: &PseudoSheetsRef<'_>,
    element_styles: &[ComputedStyle],
    state: &InteractionState,
    limits: &ResourceLimits,
    only: Option<&[NodeId]>,
) -> Result<HashMap<(NodeId, PseudoElement), ComputedStyle>, LumenError> {
    let node_count = doc.node_count();
    if let Err(v) = check_limit(
        LimitKind::DomNodes,
        doc.live_node_count(),
        limits.max_dom_nodes,
    ) {
        return Err(limit_error(v));
    }
    let PseudoSheetsRef {
        layers,
        registered,
        indexes,
    } = *prepared;
    let PseudoIndexes {
        has_pseudo_rules,
        indexes,
        content_indexes,
    } = indexes;
    if !has_pseudo_rules || node_count == 0 {
        return Ok(HashMap::new());
    }

    let is_html = |id: NodeId| {
        doc.tag_name(id)
            .is_some_and(|t| t.eq_ignore_ascii_case("html"))
    };
    // The root element is a child of the document, unless a script moved it.
    let root_element = doc
        .children(doc.root())
        .into_iter()
        .find(|&id| is_html(id))
        .or_else(|| {
            doc.descendants(doc.root())
                .into_iter()
                .find(|&id| is_html(id))
        });
    let root_font_size = root_element
        .and_then(|id| element_styles.get(id.0 as usize))
        .map_or(16.0_f32, |s| s.font_size);

    let default_style = ComputedStyle::default();
    let mut run = PseudoCascadeRun::new(limits);
    let mut ancestors = AncestorFilters::default();
    let mut out = HashMap::new();
    // The elements of the document in tree order, or those of `only` it holds.
    let nodes = match only {
        Some(only) => {
            let mut nodes: Vec<NodeId> = only
                .iter()
                .copied()
                .filter(|&id| doc.is_connected(id))
                .collect();
            nodes.sort_unstable();
            nodes.dedup();
            nodes
        }
        None => doc.descendants(doc.root()),
    };

    for node_id in nodes {
        if !doc.is_element(node_id) {
            continue;
        }
        // Rules such as `*, ::before, ::after { box-sizing: border-box }` reach the
        // pseudo-elements of every element, but only those a rule may give content have
        // a box.
        if content_indexes
            .iter()
            .all(|index| !index.has_candidates(doc, node_id))
        {
            continue;
        }
        let parent_style = element_styles
            .get(node_id.0 as usize)
            .unwrap_or(&default_style);
        let trees = NodeTrees::of(doc, node_id);
        let candidates: Vec<Vec<u32>> = stylesheets
            .iter()
            .zip(indexes)
            .map(|(sheet, index)| {
                if sheet_reach(sheet, trees).is_some() {
                    index.selector_candidates(doc, node_id)
                } else {
                    Vec::new()
                }
            })
            .collect();
        if candidates.iter().all(Vec::is_empty) {
            continue;
        }
        let element = PseudoOrigin {
            doc,
            node_id,
            trees,
            indexes,
            candidates: &candidates,
            ancestors: ancestors.of(doc, node_id),
            parent_style,
            limits,
        };
        for pe in [PseudoElement::Before, PseudoElement::After] {
            let Some(computed) = run.style(
                &element,
                pe,
                stylesheets,
                layers,
                registered,
                state,
                root_font_size,
                false,
            ) else {
                continue;
            };
            if computed.content.is_some() && computed.display != Display::None {
                out.insert((node_id, pe), computed);
            }
        }
        let has_hint = doc
            .tag_name(node_id)
            .is_some_and(|tag| matches!(tag, "input" | "textarea"))
            && doc.get_attribute(node_id, "placeholder").is_some();
        if has_hint {
            let pe = PseudoElement::Placeholder;
            let style = run.style(
                &element,
                pe,
                stylesheets,
                layers,
                registered,
                state,
                root_font_size,
                false,
            );
            if let Some(computed) = style {
                out.insert((node_id, pe), computed);
            }
        }
    }

    Ok(out)
}

/// The color browsers give the hint text of a field when the page gives it none.
static PLACEHOLDER_COLOR: std::sync::LazyLock<Declaration> =
    std::sync::LazyLock::new(|| Declaration {
        property: "color".to_owned(),
        value: "#64748b".to_owned(),
        important: false,
    });

/// The element a pseudo-element style is computed for, with what its cascade needs.
struct PseudoOrigin<'a> {
    doc: &'a Document,
    node_id: NodeId,
    trees: NodeTrees,
    /// The pseudo-element index of each author sheet.
    indexes: &'a [RuleIndex],
    /// The selectors of each author sheet that may match the element's pseudo-elements.
    candidates: &'a [Vec<u32>],
    /// The ancestors of the element.
    ancestors: AncestorFilter,
    /// The style of the element, which the pseudo-element inherits from.
    parent_style: &'a ComputedStyle,
    limits: &'a ResourceLimits,
}

/// What one pass of pseudo-element cascades shares: the custom property memo and the
/// once-only warnings.
#[derive(Debug, Clone)]
pub(crate) struct PseudoCascadeRun {
    custom_memo: CustomMemo,
    max_span: u16,
    custom_prop_limit_logged: bool,
    var_cycle_logged: bool,
    grid_limit_logged: bool,
    var_depth_logged: bool,
    math_depth_logged: bool,
    shadow_blur_limit_logged: bool,
    unknown_props_seen: HashSet<String>,
}

impl PseudoCascadeRun {
    fn new(limits: &ResourceLimits) -> Self {
        Self {
            custom_memo: CustomMemo::default(),
            max_span: limits.max_grid_tracks.clamp(1, u16::MAX as usize) as u16,
            custom_prop_limit_logged: false,
            var_cycle_logged: false,
            grid_limit_logged: false,
            var_depth_logged: false,
            math_depth_logged: false,
            shadow_blur_limit_logged: false,
            unknown_props_seen: HashSet::new(),
        }
    }

    /// The style of the pseudo-element `pe` of `element`. With no rule for it, `None`, unless
    /// `unmatched` asks for the style it would have (what it inherits) all the same.
    #[allow(clippy::too_many_arguments)]
    fn style(
        &mut self,
        element: &PseudoOrigin<'_>,
        pe: PseudoElement,
        stylesheets: &[Stylesheet],
        layers: &LayerRanks,
        registered: &Registered,
        state: &InteractionState,
        root_font_size: f32,
        unmatched: bool,
    ) -> Option<ComputedStyle> {
        let PseudoOrigin {
            doc,
            node_id,
            trees,
            indexes,
            candidates,
            ancestors,
            parent_style,
            limits,
        } = *element;
        let mut decl_seq = 0_u64;
        let mut matched_decls: Vec<(Priority, &Declaration)> = Vec::new();
        let mut has_content = false;
        for (index, sheet) in stylesheets.iter().enumerate() {
            let Some(target) = sheet_reach(sheet, trees) else {
                continue;
            };
            let (Some(selectors), Some(rule_index)) = (candidates.get(index), indexes.get(index))
            else {
                continue;
            };
            // The rules that apply, each with the highest specificity of its selectors that
            // match; the candidates of one rule come one after another.
            let mut matched_rules: Vec<(usize, Specificity)> = Vec::new();
            let mut current: Option<(usize, bool)> = None;
            for &position in selectors {
                let Some(entry) = rule_index.entry(position) else {
                    continue;
                };
                if !entry.may_match_under(target, &ancestors) {
                    continue;
                }
                let Some(rule) = sheet.rules.get(entry.rule) else {
                    continue;
                };
                let Some(sel) = rule.selectors.get(entry.selector) else {
                    continue;
                };
                if sel.pseudo_element != Some(pe) {
                    continue;
                }
                let holds = match current {
                    Some((at, holds)) if at == entry.rule => holds,
                    _ => rule.container.is_none_or(|query| {
                        query_holds(doc, node_id, true, sheet, query, &state.containers)
                    }),
                };
                current = Some((entry.rule, holds));
                if !holds
                    || !sel.matches_element_ignoring_pseudo_view(doc, node_id, state)
                    || (target == SelectorTarget::Part
                        && !part_host_in_sheet(sel, doc, node_id, sheet, state))
                {
                    continue;
                }
                let spec = sel.specificity();
                match matched_rules.last_mut() {
                    Some((at, best)) if *at == entry.rule => *best = (*best).max(spec),
                    _ => matched_rules.push((entry.rule, spec)),
                }
            }
            for (position, specificity) in matched_rules {
                let Some(rule) = sheet.rules.get(position) else {
                    continue;
                };
                for decl in &rule.declarations {
                    let origin = if decl.important {
                        CascadeOrigin::AuthorImportant
                    } else {
                        CascadeOrigin::AuthorNormal
                    };
                    if !has_content && decl.property.eq_ignore_ascii_case("content") {
                        has_content = true;
                    }
                    decl_seq += 1;
                    matched_decls.push((
                        Priority {
                            origin,
                            layer: layers.rank(index, rule.layer, decl.important),
                            specificity,
                            order: decl_seq,
                        },
                        decl,
                    ));
                }
            }
        }
        if matched_decls.is_empty() && !unmatched {
            return None;
        }
        // `::before` and `::after` only generate a box when a matched rule sets `content`.
        // Skipping custom-property resolution and full style cascade when no matched rule
        // declares `content` avoids expensive work for universal rules like `*, ::before, ::after`.
        if !unmatched && matches!(pe, PseudoElement::Before | PseudoElement::After) && !has_content
        {
            return None;
        }
        if pe == PseudoElement::Placeholder {
            let priority = Priority {
                origin: CascadeOrigin::UaNormal,
                layer: 0,
                specificity: Specificity::ZERO,
                order: 0,
            };
            matched_decls.push((priority, &PLACEHOLDER_COLOR));
        }
        let custom_properties = resolve_node_custom_properties(
            parent_style.custom_properties.clone(),
            &mut self.custom_memo,
            registered,
            &matched_decls,
            limits,
            &mut self.custom_prop_limit_logged,
            &mut self.var_cycle_logged,
            &mut self.var_depth_logged,
        );
        let winners = resolve_cascade_winners(
            &matched_decls,
            &custom_properties,
            &state.viewport,
            limits,
            &mut self.var_depth_logged,
            &mut self.grid_limit_logged,
            &mut self.math_depth_logged,
            &mut self.unknown_props_seen,
        );
        let (computed, _) = resolve_element_style(
            &winners,
            parent_style,
            LineHeightSpec::FixedPx(parent_style.line_height),
            root_font_size,
            self.max_span,
            limits,
            &mut self.shadow_blur_limit_logged,
        );
        Some(computed)
    }
}

/// Incrementally recomputes styles when interactive DOM state (`:focus`, `:hover`, `:active`, `:checked`)
/// changes without requiring a full document cascade when rules allow localized updates.
/// See [`crate::restyle`], which also follows changes to the document.
pub fn recompute_styles_for_state_change(
    doc: &Document,
    stylesheets: &[Stylesheet],
    prev_styles: &[ComputedStyle],
    prev_state: &InteractionState,
    new_state: &InteractionState,
    limits: &ResourceLimits,
) -> Result<Vec<ComputedStyle>, LumenError> {
    if prev_styles.len() != doc.node_count() {
        return compute_styles_with_state(doc, stylesheets, new_state, limits);
    }
    Ok(crate::restyle::restyle(
        doc,
        stylesheets,
        prev_styles.to_vec(),
        prev_state,
        new_state,
        &lumen_dom::DomChanges::None,
        limits,
    )?
    .styles)
}

/// Gives text node `idx` the inherited properties of its parent `p_idx` that text uses.
pub(crate) fn inherit_text_style(styles: &mut [ComputedStyle], idx: usize, p_idx: usize) {
    if idx == p_idx {
        return;
    }
    let (parent, text) = if p_idx < idx {
        let (head, tail) = styles.split_at_mut(idx);
        (&head[p_idx], &mut tail[0])
    } else {
        let (head, tail) = styles.split_at_mut(p_idx);
        (&tail[0], &mut head[idx])
    };
    text.color = parent.color;
    text.color_alt = parent.color_alt;
    text.compat = compat::inherited(parent);
    text.font_size = parent.font_size;
    text.line_height = parent.line_height;
    text.line_height_spec = parent.line_height_spec;
    text.font_weight = parent.font_weight;
    text.font_italic = parent.font_italic;
    text.text_align = parent.text_align;
    text.text_transform = parent.text_transform;
    text.white_space = parent.white_space;
    text.text_shadow = parent.text_shadow;
    text.font_family.clone_from(&parent.font_family);
    text.text_indent = parent.text_indent;
    text.letter_spacing = parent.letter_spacing;
    text.word_spacing = parent.word_spacing;
    text.word_break = parent.word_break;
    text.list_style_type = parent.list_style_type;
    text.list_style_inside = parent.list_style_inside;
    text.list_style_image.clone_from(&parent.list_style_image);
    text.overflow_wrap = parent.overflow_wrap;
    text.pointer_events = parent.pointer_events;
    text.visibility = parent.visibility;
}

/// The author sheets of a document, with the rule index of each and the order of their layers.
#[derive(Clone, Copy)]
struct AuthorSheets<'a, 'i> {
    stylesheets: &'a [Stylesheet],
    indexes: &'i [RuleIndex],
    layers: &'i LayerRanks,
}

/// The declarations that apply to one element, numbered in the order they were found.
#[derive(Default)]
struct MatchedDecls<'a> {
    decls: Vec<(Priority, &'a Declaration)>,
    order: u64,
}

impl<'a> MatchedDecls<'a> {
    fn push(
        &mut self,
        origin: CascadeOrigin,
        layer: u32,
        specificity: Specificity,
        decl: &'a Declaration,
    ) {
        self.order += 1;
        let priority = Priority {
            origin,
            layer,
            specificity,
            order: self.order,
        };
        self.decls.push((priority, decl));
    }
}

fn collect_all_matched_decls<'a, D: DomView>(
    dom: &D,
    node_id: D::Id,
    author: AuthorSheets<'a, '_>,
    ancestors: &AncestorFilter,
    state: &InteractionState,
    hint_decls: &'a [Declaration],
    inline_decls: &'a [Declaration],
) -> Vec<(Priority, &'a Declaration)> {
    let AuthorSheets {
        stylesheets,
        indexes,
        layers,
    } = author;
    let mut matched = MatchedDecls::default();
    let mut candidates_buf = Vec::new();
    collect_stylesheet_declarations(
        dom,
        node_id,
        default_ua_stylesheet(),
        ua_rule_index(),
        SheetUse {
            is_ua: true,
            index: usize::MAX,
            layers,
            target: SelectorTarget::Tree,
            ancestors,
        },
        state,
        &mut candidates_buf,
        &mut matched,
    );
    // Presentational hints: author origin, zero specificity, before every author rule.
    for decl in hint_decls {
        matched.push(
            CascadeOrigin::AuthorNormal,
            LayerRanks::LOWEST,
            Specificity::ZERO,
            decl,
        );
    }
    let trees = NodeTrees::of(dom, node_id);
    for (index, (sheet, rules)) in stylesheets.iter().zip(indexes).enumerate() {
        let Some(target) = sheet_reach(sheet, trees) else {
            continue;
        };
        collect_stylesheet_declarations(
            dom,
            node_id,
            sheet,
            rules,
            SheetUse {
                is_ua: false,
                index,
                layers,
                target,
                ancestors,
            },
            state,
            &mut candidates_buf,
            &mut matched,
        );
    }
    for decl in inline_decls {
        let origin = if decl.important {
            CascadeOrigin::InlineImportant
        } else {
            CascadeOrigin::InlineNormal
        };
        matched.push(origin, LayerRanks::LOWEST, Specificity::ZERO, decl);
    }
    matched.decls
}

#[allow(clippy::too_many_arguments)]
fn resolve_cascade_winners(
    matched_decls: &[(Priority, &Declaration)],
    current_custom: &CustomProperties,
    viewport: &crate::types::MediaContext,
    limits: &ResourceLimits,
    var_depth_logged: &mut bool,
    grid_limit_logged: &mut bool,
    math_depth_logged: &mut bool,
    unknown_props_seen: &mut HashSet<String>,
) -> CascadeWinners {
    let mut winners = CascadeWinners::new();
    for &(priority, decl) in matched_decls {
        if decl.property.starts_with("--") {
            continue;
        }
        let mut value = std::borrow::Cow::Borrowed(decl.value.as_str());
        if (!current_custom.is_empty() || value.contains("var(")) && contains_var_call(&value) {
            match resolve_css_var_str(&value, current_custom, limits, 0, var_depth_logged) {
                Some(resolved) => value = std::borrow::Cow::Owned(resolved),
                None => continue,
            }
        }
        if let Some(pixels) = viewport_units::substitute(&value, viewport) {
            value = std::borrow::Cow::Owned(pixels);
        }
        let resolved_decl;
        let decl = match value {
            std::borrow::Cow::Borrowed(_) => decl,
            std::borrow::Cow::Owned(value) => {
                resolved_decl = Declaration {
                    property: decl.property.clone(),
                    value,
                    important: decl.important,
                };
                &resolved_decl
            }
        };
        apply_declaration(
            decl,
            priority,
            &mut winners,
            limits,
            grid_limit_logged,
            math_depth_logged,
            unknown_props_seen,
        );
    }
    winners
}

/// Evaluates normalized keyframe progress `(progress_0_to_1, finished)` for `spec` at `elapsed_ms`.
///
/// Returns `None` when the animation name is empty/`"none"`, when `iteration_count` is negative,
/// non-finite, or `0`, or when `duration_ms == 0` with `Infinite` iterations.
#[must_use]
pub fn evaluate_animation_progress(
    spec: &CssAnimationSpec,
    elapsed_ms: u64,
) -> Option<(f32, bool)> {
    if spec.name.is_empty() || spec.name.eq_ignore_ascii_case("none") {
        return None;
    }

    let total_iterations: Option<f64> = match spec.iteration_count {
        AnimationIterationCount::One => Some(1.0),
        AnimationIterationCount::Count(n) => {
            if !n.is_finite() || n <= 0.0 {
                return None;
            }
            Some(f64::from(n))
        }
        AnimationIterationCount::Infinite => None,
    };

    if spec.duration_ms == 0 {
        return total_iterations.map(|_| {
            let end_progress = match spec.direction {
                AnimationDirection::Reverse | AnimationDirection::AlternateReverse => 0.0,
                AnimationDirection::Normal | AnimationDirection::Alternate => 1.0,
            };
            (end_progress, true)
        });
    }

    let dur = spec.duration_ms as f64;
    let (iter_idx, local, finished) = match total_iterations {
        Some(count) if (elapsed_ms as f64) >= count * dur => {
            if count.fract() == 0.0 {
                let idx = (count.min(u64::MAX as f64) as u64).saturating_sub(1);
                (idx, 1.0_f64, true)
            } else {
                let idx = count.floor().min(u64::MAX as f64) as u64;
                (idx, count.fract(), true)
            }
        }
        _ => {
            let idx = elapsed_ms / spec.duration_ms;
            let rem = elapsed_ms % spec.duration_ms;
            (idx, (rem as f64) / dur, false)
        }
    };

    let reversed = match spec.direction {
        AnimationDirection::Normal => false,
        AnimationDirection::Reverse => true,
        AnimationDirection::Alternate => iter_idx % 2 == 1,
        AnimationDirection::AlternateReverse => iter_idx % 2 == 0,
    };
    let directed = if reversed { 1.0 - local } else { local };
    Some(((directed as f32).clamp(0.0, 1.0), finished))
}

/// Resolves and linearly interpolates `@keyframes` declarations on top of `base_style` at
/// `progress` (`0.0..=1.0`).
#[must_use]
pub fn apply_keyframes_at_progress(
    base_style: &ComputedStyle,
    rule: &KeyframesRule,
    progress: f32,
    root_font_size: f32,
    limits: &ResourceLimits,
) -> ComputedStyle {
    let mut out = base_style.clone();
    if rule.stops.is_empty() {
        return out;
    }

    let t = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let mut sorted_stops: Vec<(f32, &KeyframeStop)> = rule
        .stops
        .iter()
        .filter(|s| s.offset.is_finite())
        .map(|s| (s.offset.clamp(0.0, 1.0), s))
        .collect();
    if sorted_stops.is_empty() {
        return out;
    }
    sorted_stops.sort_by(|a, b| a.0.total_cmp(&b.0));

    let self_fs = base_style.font_size;
    let max_blur = limits.max_shadow_blur_px as f32;

    let mut opacity_kf: Vec<(f32, f32)> = Vec::new();
    let mut width_kf: Vec<(f32, Dimension)> = Vec::new();
    let mut height_kf: Vec<(f32, Dimension)> = Vec::new();
    let mut bg_kf: Vec<(f32, ColorRgba)> = Vec::new();
    let mut color_kf: Vec<(f32, ColorRgba)> = Vec::new();
    let mut transform_kf: Vec<(f32, CssTransform)> = Vec::new();
    let mut individual_kf: [Vec<(f32, CssTransform)>; 3] = Default::default();
    let mut box_shadow_kf: Vec<(f32, Option<BoxShadowSpec>)> = Vec::new();
    let mut text_shadow_kf: Vec<(f32, Option<TextShadowSpec>)> = Vec::new();

    let mut idx = 0usize;
    while idx < sorted_stops.len() {
        let offset = sorted_stops[idx].0;
        let mut end = idx + 1;
        while end < sorted_stops.len() && (sorted_stops[end].0 - offset).abs() <= 1e-6 {
            end += 1;
        }

        let mut stop_opacity: Option<f32> = None;
        let mut stop_width: Option<Dimension> = None;
        let mut stop_height: Option<Dimension> = None;
        let mut stop_bg: Option<ColorValue> = None;
        let mut stop_color: Option<ColorRgba> = None;
        let mut stop_transform: Option<CssTransform> = None;
        let mut stop_box_shadow: Option<Option<ParsedBoxShadow>> = None;
        let mut stop_text_shadow: Option<Option<ParsedTextShadow>> = None;

        for &(_, stop) in &sorted_stops[idx..end] {
            for decl in &stop.declarations {
                let val = decl.value.trim();
                if val.is_empty() || !check_css_math_depth(val, limits.max_css_math_depth) {
                    continue;
                }
                let lower_prop = decl.property.to_ascii_lowercase();
                let lower_val = val.to_ascii_lowercase();
                match lower_prop.as_str() {
                    "opacity" => {
                        if lower_val == "inherit" {
                            stop_opacity = Some(base_style.opacity);
                        } else if lower_val == "initial" || lower_val == "unset" {
                            stop_opacity = Some(1.0);
                        } else if let Some(pct_str) = lower_val.strip_suffix('%') {
                            if let Some(pct) = parse_f32_finite(pct_str) {
                                stop_opacity = Some((pct / 100.0).clamp(0.0, 1.0));
                            }
                        } else if let Some(num) = parse_f32_finite(&lower_val) {
                            stop_opacity = Some(num.clamp(0.0, 1.0));
                        }
                    }
                    "width" => {
                        if let Some(dim) = parse_keyframe_dimension(
                            val,
                            &lower_val,
                            base_style.width,
                            self_fs,
                            root_font_size,
                        ) {
                            stop_width = Some(dim);
                        }
                    }
                    "height" => {
                        if let Some(dim) = parse_keyframe_dimension(
                            val,
                            &lower_val,
                            base_style.height,
                            self_fs,
                            root_font_size,
                        ) {
                            stop_height = Some(dim);
                        }
                    }
                    "color" => {
                        if lower_val == "inherit" || lower_val == "unset" {
                            stop_color = Some(base_style.color);
                        } else if lower_val == "initial" {
                            stop_color = Some(ColorRgba::BLACK);
                        } else if let Some(cv) = parse_color(val) {
                            stop_color = Some(cv.resolve(
                                base_style.color,
                                base_style.color_scheme == ColorScheme::Dark,
                            ));
                        }
                    }
                    "background-color" => {
                        if lower_val == "inherit" {
                            stop_bg = Some(ColorValue::Rgba(base_style.background_color));
                        } else if lower_val == "initial" || lower_val == "unset" {
                            stop_bg = Some(ColorValue::Rgba(ColorRgba::TRANSPARENT));
                        } else if let Some(cv) = parse_color(val) {
                            stop_bg = Some(cv);
                        }
                    }
                    "transform" => {
                        if lower_val == "inherit" {
                            stop_transform = Some(base_style.transform.clone());
                        } else if lower_val == "initial" || lower_val == "unset" {
                            stop_transform = Some(CssTransform::NONE);
                        } else if let Some(ops) = parse_transform(val) {
                            stop_transform = Some(compute_transform(&ops, self_fs, root_font_size));
                        }
                    }
                    "translate" | "rotate" | "scale" => {
                        let Some(property) = IndividualTransform::from_property(&lower_prop) else {
                            continue;
                        };
                        let value = match lower_val.as_str() {
                            "inherit" => {
                                Some(base_style.individual_transforms.get(property).clone())
                            }
                            "initial" | "unset" => Some(CssTransform::NONE),
                            _ => parse_individual_transform(property, val)
                                .map(|ops| compute_transform(&ops, self_fs, root_font_size)),
                        };
                        if let Some(value) = value {
                            let track = &mut individual_kf[property as usize];
                            // A later declaration of the same stop replaces an earlier one.
                            if track.last().is_some_and(|(at, _)| *at == offset) {
                                track.pop();
                            }
                            track.push((offset, value));
                        }
                    }
                    "box-shadow" => {
                        if lower_val == "inherit" {
                            if let Some(s) = base_style.box_shadow {
                                stop_box_shadow = Some(Some(ParsedBoxShadow {
                                    offset_x: CssLength::Px(s.offset_x),
                                    offset_y: CssLength::Px(s.offset_y),
                                    blur_radius: Some(CssLength::Px(s.blur_radius)),
                                    spread_radius: Some(CssLength::Px(s.spread_radius)),
                                    color: Some(ColorValue::Rgba(s.color)),
                                    inset: s.inset,
                                }));
                            } else {
                                stop_box_shadow = Some(None);
                            }
                        } else if lower_val == "initial" || lower_val == "unset" {
                            stop_box_shadow = Some(None);
                        } else if let Some(parsed) = parse_box_shadow(val) {
                            stop_box_shadow = Some(parsed);
                        }
                    }
                    "text-shadow" => {
                        if lower_val == "inherit" || lower_val == "unset" {
                            if let Some(s) = base_style.text_shadow {
                                stop_text_shadow = Some(Some(ParsedTextShadow {
                                    offset_x: CssLength::Px(s.offset_x),
                                    offset_y: CssLength::Px(s.offset_y),
                                    blur_radius: Some(CssLength::Px(s.blur_radius)),
                                    color: Some(ColorValue::Rgba(s.color)),
                                }));
                            } else {
                                stop_text_shadow = Some(None);
                            }
                        } else if lower_val == "initial" {
                            stop_text_shadow = Some(None);
                        } else if let Some(parsed) = parse_text_shadow(val) {
                            stop_text_shadow = Some(parsed);
                        }
                    }
                    _ => {}
                }
            }
        }

        let resolved_stop_color = stop_color.unwrap_or(base_style.color);

        if let Some(op) = stop_opacity {
            opacity_kf.push((offset, op));
        }
        if let Some(w) = stop_width {
            width_kf.push((offset, w));
        }
        if let Some(h) = stop_height {
            height_kf.push((offset, h));
        }
        if let Some(c) = stop_color {
            color_kf.push((offset, c));
        }
        if let Some(cv) = stop_bg {
            let bg = cv.resolve(
                resolved_stop_color,
                base_style.color_scheme == ColorScheme::Dark,
            );
            bg_kf.push((offset, bg));
        }
        if let Some(tx) = stop_transform {
            transform_kf.push((offset, tx));
        }
        if let Some(bs) = stop_box_shadow {
            let resolved = bs.and_then(|p| {
                resolve_parsed_box_shadow(
                    p,
                    self_fs,
                    root_font_size,
                    ColorContext {
                        current: resolved_stop_color,
                        dark: base_style.color_scheme == ColorScheme::Dark,
                    },
                    limits,
                    None,
                )
            });
            box_shadow_kf.push((offset, resolved));
        }
        if let Some(ts) = stop_text_shadow {
            let resolved = ts.and_then(|p| {
                resolve_parsed_text_shadow(
                    p,
                    self_fs,
                    root_font_size,
                    ColorContext {
                        current: resolved_stop_color,
                        dark: base_style.color_scheme == ColorScheme::Dark,
                    },
                    limits,
                    None,
                )
            });
            text_shadow_kf.push((offset, resolved));
        }

        idx = end;
    }

    out.opacity = interpolate_track(&opacity_kf, &base_style.opacity, t, |&a, &b, f| {
        lerp_f32(a, b, f).clamp(0.0, 1.0)
    });
    out.width = interpolate_track(&width_kf, &base_style.width, t, |&a, &b, f| {
        lerp_dimension(a, b, f)
    });
    out.height = interpolate_track(&height_kf, &base_style.height, t, |&a, &b, f| {
        lerp_dimension(a, b, f)
    });
    out.color = interpolate_track(&color_kf, &base_style.color, t, |&a, &b, f| {
        lerp_color(a, b, f)
    });
    if out.color != base_style.color {
        out.color_alt = out.color;
    }
    out.background_color =
        interpolate_track(&bg_kf, &base_style.background_color, t, |&a, &b, f| {
            lerp_color(a, b, f)
        });
    out.transform = interpolate_track(&transform_kf, &base_style.transform, t, |a, b, f| {
        a.interpolate(b, f)
    });
    for property in IndividualTransform::ALL {
        let track = &individual_kf[property as usize];
        if !track.is_empty() {
            let base = base_style.individual_transforms.get(property);
            let value = interpolate_track(track, base, t, |a, b, f| a.interpolate(b, f));
            out.individual_transforms.set(property, value);
        }
    }
    out.box_shadow = interpolate_track(&box_shadow_kf, &base_style.box_shadow, t, |&a, &b, f| {
        lerp_box_shadow(a, b, f, max_blur)
    });
    out.text_shadow =
        interpolate_track(&text_shadow_kf, &base_style.text_shadow, t, |&a, &b, f| {
            lerp_text_shadow(a, b, f, max_blur)
        });

    out
}

fn parse_keyframe_dimension(
    val: &str,
    lower_val: &str,
    base_dim: Dimension,
    self_fs: f32,
    root_fs: f32,
) -> Option<Dimension> {
    if lower_val == "inherit" {
        return Some(base_dim);
    }
    if lower_val == "initial" || lower_val == "unset" {
        return Some(Dimension::Auto);
    }
    parse_non_negative_length(val, true)?.resolve_dimension(self_fs, root_fs)
}

fn interpolate_track<T: Clone>(
    keyframes: &[(f32, T)],
    base_val: &T,
    progress: f32,
    lerp: impl Fn(&T, &T, f32) -> T,
) -> T {
    if keyframes.is_empty() {
        return base_val.clone();
    }
    let t = progress.clamp(0.0, 1.0);
    let first = &keyframes[0];
    let last = &keyframes[keyframes.len() - 1];

    if t < first.0 {
        let local_t = if first.0 <= 1e-6 {
            1.0
        } else {
            (t / first.0).clamp(0.0, 1.0)
        };
        return lerp(base_val, &first.1, local_t);
    }

    if t > last.0 {
        let span = 1.0 - last.0;
        let local_t = if span <= 1e-6 {
            1.0
        } else {
            ((t - last.0) / span).clamp(0.0, 1.0)
        };
        return lerp(&last.1, base_val, local_t);
    }

    for pair in keyframes.windows(2) {
        let (o0, v0) = &pair[0];
        let (o1, v1) = &pair[1];
        if t >= *o0 && t <= *o1 {
            let span = o1 - o0;
            if span <= 1e-6 {
                return v1.clone();
            }
            let local_t = ((t - o0) / span).clamp(0.0, 1.0);
            return lerp(v0, v1, local_t);
        }
    }

    last.1.clone()
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_color(a: ColorRgba, b: ColorRgba, t: f32) -> ColorRgba {
    let lerp_u8 = |x: u8, y: u8| -> u8 {
        let v = f32::from(x) + (f32::from(y) - f32::from(x)) * t;
        v.round().clamp(0.0, 255.0) as u8
    };
    ColorRgba::rgba(
        lerp_u8(a.r, b.r),
        lerp_u8(a.g, b.g),
        lerp_u8(a.b, b.b),
        lerp_u8(a.a, b.a),
    )
}

fn lerp_dimension(a: Dimension, b: Dimension, t: f32) -> Dimension {
    match (a, b) {
        (Dimension::Px(x), Dimension::Px(y)) => Dimension::Px(lerp_f32(x, y, t).max(0.0)),
        (Dimension::Percent(x), Dimension::Percent(y)) => {
            Dimension::Percent(lerp_f32(x, y, t).max(0.0))
        }
        _ => {
            if t < 0.5 {
                a
            } else {
                b
            }
        }
    }
}

fn lerp_box_shadow(
    a: Option<BoxShadowSpec>,
    b: Option<BoxShadowSpec>,
    t: f32,
    max_blur: f32,
) -> Option<BoxShadowSpec> {
    let clamp_s = |mut s: BoxShadowSpec| -> BoxShadowSpec {
        s.blur_radius = s.blur_radius.clamp(0.0, max_blur);
        s
    };
    match (a, b) {
        (None, None) => None,
        (Some(sa), Some(sb)) if sa.inset == sb.inset => Some(BoxShadowSpec {
            offset_x: lerp_f32(sa.offset_x, sb.offset_x, t),
            offset_y: lerp_f32(sa.offset_y, sb.offset_y, t),
            blur_radius: lerp_f32(sa.blur_radius, sb.blur_radius, t).clamp(0.0, max_blur),
            spread_radius: lerp_f32(sa.spread_radius, sb.spread_radius, t),
            color: lerp_color(sa.color, sb.color, t),
            inset: sa.inset,
        }),
        (Some(sa), Some(sb)) => Some(clamp_s(if t < 0.5 { sa } else { sb })),
        (Some(sa), None) => {
            if t >= 1.0 {
                None
            } else {
                let zero = BoxShadowSpec {
                    offset_x: 0.0,
                    offset_y: 0.0,
                    blur_radius: 0.0,
                    spread_radius: 0.0,
                    color: ColorRgba::rgba(sa.color.r, sa.color.g, sa.color.b, 0),
                    inset: sa.inset,
                };
                lerp_box_shadow(Some(sa), Some(zero), t, max_blur)
            }
        }
        (None, Some(sb)) => {
            if t <= 0.0 {
                None
            } else {
                let zero = BoxShadowSpec {
                    offset_x: 0.0,
                    offset_y: 0.0,
                    blur_radius: 0.0,
                    spread_radius: 0.0,
                    color: ColorRgba::rgba(sb.color.r, sb.color.g, sb.color.b, 0),
                    inset: sb.inset,
                };
                lerp_box_shadow(Some(zero), Some(sb), t, max_blur)
            }
        }
    }
}

fn lerp_text_shadow(
    a: Option<TextShadowSpec>,
    b: Option<TextShadowSpec>,
    t: f32,
    max_blur: f32,
) -> Option<TextShadowSpec> {
    match (a, b) {
        (None, None) => None,
        (Some(sa), Some(sb)) => Some(TextShadowSpec {
            offset_x: lerp_f32(sa.offset_x, sb.offset_x, t),
            offset_y: lerp_f32(sa.offset_y, sb.offset_y, t),
            blur_radius: lerp_f32(sa.blur_radius, sb.blur_radius, t).clamp(0.0, max_blur),
            color: lerp_color(sa.color, sb.color, t),
        }),
        (Some(sa), None) => {
            if t >= 1.0 {
                None
            } else {
                let zero = TextShadowSpec {
                    offset_x: 0.0,
                    offset_y: 0.0,
                    blur_radius: 0.0,
                    color: ColorRgba::rgba(sa.color.r, sa.color.g, sa.color.b, 0),
                };
                lerp_text_shadow(Some(sa), Some(zero), t, max_blur)
            }
        }
        (None, Some(sb)) => {
            if t <= 0.0 {
                None
            } else {
                let zero = TextShadowSpec {
                    offset_x: 0.0,
                    offset_y: 0.0,
                    blur_radius: 0.0,
                    color: ColorRgba::rgba(sb.color.r, sb.color.g, sb.color.b, 0),
                };
                lerp_text_shadow(Some(zero), Some(sb), t, max_blur)
            }
        }
    }
}

pub(crate) fn build_top_down_order<D: DomView>(dom: &D, node_count: usize) -> Vec<D::Id> {
    let mut visited = vec![false; node_count];
    let mut order = Vec::with_capacity(node_count);

    let root = dom.root();
    let root_idx = D::index(root);
    if root_idx < node_count {
        visited[root_idx] = true;
        order.push(root);
    }

    for id in dom.descendants(root) {
        let idx = D::index(id);
        if idx < node_count && !visited[idx] {
            visited[idx] = true;
            order.push(id);
        }
    }

    // Stable sort by tree depth guarantees every parent is processed before its children.
    order.sort_by_cached_key(|&id| dom.depth(id));
    order
}

/// The trees an element belongs to, as far as the reach of a sheet goes.
#[derive(Clone, Copy)]
struct NodeTrees {
    /// The tree that holds the element.
    scope: Option<usize>,
    /// The shadow tree the element hosts.
    hosted: Option<usize>,
    /// The shadow tree of the host whose light child the element is.
    slotting: Option<usize>,
    /// The trees that hold the host of the element's shadow tree, the host of that host's
    /// tree, and so on outwards: `::part()` rules reach the element from each of them, through
    /// `exportparts` beyond the first.
    host_scopes: [Option<Option<usize>>; MAX_PART_TREES],
}

/// How many shadow trees out `::part()` rules reach an element from.
const MAX_PART_TREES: usize = 8;

impl NodeTrees {
    fn of<D: DomView>(dom: &D, id: D::Id) -> Self {
        Self {
            scope: dom.style_scope(id),
            hosted: dom.hosted_scope(id),
            slotting: dom.slotting_scope(id),
            host_scopes: {
                let mut scopes = [None; MAX_PART_TREES];
                let mut host = dom.shadow_host_of(id);
                for slot in &mut scopes {
                    let Some(current) = host else {
                        break;
                    };
                    *slot = Some(dom.style_scope(current));
                    host = dom.shadow_host_of(current);
                }
                scopes
            },
        }
    }
}

/// Whether the rules of `sheet` reach an element: sheets apply inside their own tree, except
/// that their `:host` rules reach the element that hosts the tree, their `::slotted()` rules
/// its light children and their `::part()` rules the shadow trees of their hosts.
fn sheet_reach(sheet: &Stylesheet, trees: NodeTrees) -> Option<SelectorTarget> {
    if sheet.scope == trees.scope {
        Some(SelectorTarget::Tree)
    } else if sheet.scope.is_some() && sheet.scope == trees.hosted {
        Some(SelectorTarget::Host)
    } else if sheet.scope.is_some() && sheet.scope == trees.slotting {
        Some(SelectorTarget::Slotted)
    } else if trees.host_scopes.contains(&Some(sheet.scope)) {
        Some(SelectorTarget::Part)
    } else {
        None
    }
}

/// How the rules of one sheet are matched against an element.
#[derive(Clone, Copy)]
struct SheetUse<'a> {
    is_ua: bool,
    /// The position of the sheet among the author sheets, which `layers` ranks.
    index: usize,
    layers: &'a LayerRanks,
    /// The selectors that apply: the others pick elements of another tree.
    target: SelectorTarget,
    /// The ancestors of the element, which selectors needing others cannot match.
    ancestors: &'a AncestorFilter,
}

/// Whether `sel` of `sheet` matches the element. A `::part()` rule matches only through a
/// host in the sheet's own tree.
fn matches_in_sheet<D: DomView>(
    sel: &Selector,
    dom: &D,
    node_id: D::Id,
    sheet: &Stylesheet,
    state: &InteractionState,
) -> bool {
    if sel.target() == SelectorTarget::Part {
        sel.pseudo_element.is_none() && part_host_in_sheet(sel, dom, node_id, sheet, state)
    } else {
        sel.matches_view_with_state(dom, node_id, state)
    }
}

fn part_host_in_sheet<D: DomView>(
    sel: &Selector,
    dom: &D,
    node_id: D::Id,
    sheet: &Stylesheet,
    state: &InteractionState,
) -> bool {
    sel.part_host_view(dom, node_id, state, |host| {
        dom.style_scope(host) == sheet.scope
    })
    .is_some()
}

fn ua_rule_index() -> &'static RuleIndex {
    static INDEX: OnceLock<RuleIndex> = OnceLock::new();
    INDEX.get_or_init(|| RuleIndex::new(default_ua_stylesheet()))
}

#[allow(clippy::too_many_arguments)]
fn collect_stylesheet_declarations<'a, D: DomView>(
    dom: &D,
    node_id: D::Id,
    stylesheet: &'a Stylesheet,
    index: &RuleIndex,
    usage: SheetUse<'_>,
    state: &InteractionState,
    candidates_buf: &mut Vec<u32>,
    out: &mut MatchedDecls<'a>,
) {
    let (normal_origin, important_origin) = if usage.is_ua {
        (CascadeOrigin::UaNormal, CascadeOrigin::UaImportant)
    } else {
        (CascadeOrigin::AuthorNormal, CascadeOrigin::AuthorImportant)
    };

    // The candidate selectors of one rule come one after another: the rule applies with the
    // highest specificity among those that match.
    let mut matched_rules: Vec<(usize, Specificity)> = Vec::new();
    // The rule being matched, and whether its `@container` query holds once asked.
    let mut current: Option<(usize, Option<bool>)> = None;
    index.selector_candidates_into(dom, node_id, candidates_buf);
    for &position in candidates_buf.iter() {
        let Some(entry) = index.entry(position) else {
            continue;
        };
        if !entry.may_match_under(usage.target, usage.ancestors) {
            continue;
        }
        let Some(rule) = stylesheet.rules.get(entry.rule) else {
            continue;
        };
        let Some(sel) = rule.selectors.get(entry.selector) else {
            continue;
        };
        let container = match current {
            Some((at, container)) if at == entry.rule => container,
            _ => None,
        };
        let holds = container.unwrap_or_else(|| {
            rule.container.is_none_or(|query| {
                query_holds(dom, node_id, false, stylesheet, query, &state.containers)
            })
        });
        current = Some((entry.rule, Some(holds)));
        if !holds || !matches_in_sheet(sel, dom, node_id, stylesheet, state) {
            continue;
        }
        let spec = sel.specificity();
        match matched_rules.last_mut() {
            Some((at, best)) if *at == entry.rule => *best = (*best).max(spec),
            _ => matched_rules.push((entry.rule, spec)),
        }
    }

    for (position, specificity) in matched_rules {
        let Some(rule) = stylesheet.rules.get(position) else {
            continue;
        };

        for decl in &rule.declarations {
            let origin = if decl.important {
                important_origin
            } else {
                normal_origin
            };
            let layer = usage.layers.rank(usage.index, rule.layer, decl.important);
            out.push(origin, layer, specificity, decl);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_node_custom_properties(
    parent: CustomProperties,
    memo: &mut CustomMemo,
    registered: &Registered,
    matched_decls: &[(Priority, &Declaration)],
    limits: &ResourceLimits,
    custom_prop_limit_logged: &mut bool,
    var_cycle_logged: &mut bool,
    var_depth_logged: &mut bool,
) -> CustomProperties {
    let inherited = memo.start(parent.clone(), registered);
    let custom: Vec<(Priority, &Declaration)> = matched_decls
        .iter()
        .copied()
        .filter(|(_, decl)| decl.property.starts_with("--"))
        .collect();
    if custom.is_empty() {
        return inherited;
    }
    // Siblings with the same classes match the same declarations over the same inherited
    // set: the first one's result serves them all.
    let key = CustomMemo::key(
        &inherited,
        custom
            .iter()
            .map(|(priority, decl)| {
                let specificity = priority.specificity;
                (
                    std::ptr::from_ref::<Declaration>(decl) as usize,
                    priority.layer,
                    (priority.origin as u64) << 48
                        | u64::from(specificity.id) << 32
                        | u64::from(specificity.class) << 16
                        | u64::from(specificity.tag),
                )
            })
            .collect(),
    );
    let contents = || {
        custom
            .iter()
            .map(|(_, decl)| (decl.property.as_str(), decl.value.as_str()))
    };
    if let Some(known) = memo.get(&key, contents()) {
        return known;
    }
    let mut winners: HashMap<&str, (Priority, &str)> = HashMap::new();
    for &(priority, decl) in &custom {
        let replace = winners
            .get(decl.property.as_str())
            .is_none_or(|(prev_prio, _)| priority >= *prev_prio);
        if replace {
            winners.insert(decl.property.as_str(), (priority, decl.value.as_str()));
        }
    }

    // What this element changes, over the set it inherits: only these values can still hold
    // `var()`, as inherited ones were resolved where they were declared.
    let mut own: HashMap<String, Option<String>> = HashMap::new();
    let mut declared = Vec::with_capacity(winners.len());
    // What the page only registers does not count as declared.
    let mut visible = inherited.len().saturating_sub(registered.len());
    for (name, (_prio, val)) in winners {
        let trimmed = val.trim();
        let keyword = |keyword| trimmed.eq_ignore_ascii_case(keyword);
        if keyword("inherit") && inherited.get(name) != parent.get(name) {
            // One that does not inherit takes the value of the parent when asked to.
            own.insert(name.to_owned(), parent.get(name).map(str::to_owned));
        } else if keyword("initial") {
            if inherited.contains(name) {
                visible = visible.saturating_sub(1);
                let initial = registered.initial(name).map(str::to_owned);
                own.insert(name.to_owned(), initial);
            }
        } else if trimmed.eq_ignore_ascii_case("inherit") || trimmed.eq_ignore_ascii_case("unset") {
            // Custom properties inherit: the parent's value stays.
        } else if inherited.contains(name) {
            own.insert(name.to_owned(), Some(trimmed.to_owned()));
            declared.push(name);
        } else if let Err(violation) = check_limit(
            LimitKind::CssCustomProperties,
            visible.saturating_add(1),
            limits.max_css_custom_properties,
        ) {
            if !*custom_prop_limit_logged {
                let _ = limit_error(violation);
                *custom_prop_limit_logged = true;
            }
        } else {
            visible += 1;
            own.insert(name.to_owned(), Some(trimmed.to_owned()));
            declared.push(name);
        }
    }

    cycles::discard_cycles(&declared, &mut own, var_cycle_logged);
    let resolved: Vec<(&str, Option<String>)> = declared
        .into_iter()
        .filter_map(|key| {
            let raw = own.get(key)?.as_deref()?;
            contains_var_call(raw).then(|| {
                let view = Overlay {
                    base: &inherited,
                    own: &own,
                };
                (
                    key,
                    resolve_css_var_str(raw, &view, limits, 0, var_depth_logged),
                )
            })
        })
        .collect();
    for (name, value) in resolved {
        own.insert(name.to_owned(), value);
    }

    let result = inherited.with_changes(own);
    let declared = contents()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    memo.insert(key, inherited, declared, result.clone());
    result
}

pub(crate) fn contains_var_call(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() < 4 {
        return false;
    }
    for i in 0..=bytes.len() - 4 {
        if bytes[i].eq_ignore_ascii_case(&b'v')
            && bytes[i + 1].eq_ignore_ascii_case(&b'a')
            && bytes[i + 2].eq_ignore_ascii_case(&b'r')
            && bytes[i + 3] == b'('
        {
            return true;
        }
    }
    false
}

fn find_var_call_start(s: &str, from: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut i = from;

    while i + 3 < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
            i += 1;
            continue;
        }
        let boundary_ok = i == 0
            || (!bytes[i - 1].is_ascii_alphanumeric()
                && bytes[i - 1] != b'-'
                && bytes[i - 1] != b'_');
        if boundary_ok
            && b.eq_ignore_ascii_case(&b'v')
            && bytes[i + 1].eq_ignore_ascii_case(&b'a')
            && bytes[i + 2].eq_ignore_ascii_case(&b'r')
            && bytes[i + 3] == b'('
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn split_first_top_level_comma(input: &str) -> Option<(&str, &str)> {
    let bytes = input.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;

    for (idx, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return Some((&input[..idx], &input[idx + 1..])),
            _ => {}
        }
    }
    None
}

fn resolve_css_var_str<V: VarLookup + ?Sized>(
    input: &str,
    vars: &V,
    limits: &ResourceLimits,
    depth: usize,
    depth_logged: &mut bool,
) -> Option<String> {
    if !contains_var_call(input) {
        return Some(input.to_owned());
    }

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;

    while let Some(var_start) = find_var_call_start(input, cursor) {
        out.push_str(&input[cursor..var_start]);
        let open_paren = var_start + 3;
        let close_paren = find_matching_paren(input, open_paren)?;
        let inner = &input[open_paren + 1..close_paren];
        let (name_raw, fallback_opt) = match split_first_top_level_comma(inner) {
            Some((name, fb)) => (name.trim(), Some(fb.trim())),
            None => (inner.trim(), None),
        };
        if !name_raw.starts_with("--") || name_raw.len() <= 2 {
            return None;
        }

        if let Err(violation) = check_limit(
            LimitKind::CssVarDepth,
            depth.saturating_add(1),
            limits.max_css_var_depth,
        ) {
            if !*depth_logged {
                let _ = limit_error(violation);
                *depth_logged = true;
            }
            return None;
        }

        let resolved_var = vars
            .var(name_raw)
            .and_then(|val| resolve_css_var_str(val, vars, limits, depth + 1, depth_logged));
        let replacement = match resolved_var {
            Some(resolved) => resolved,
            None => resolve_css_var_str(fallback_opt?, vars, limits, depth + 1, depth_logged)?,
        };

        let next_len = out.len().saturating_add(replacement.len());
        if check_limit(LimitKind::StringBytes, next_len, limits.max_string_bytes).is_err() {
            return None;
        }
        // Substitution works on tokens: a value never merges with what touches the `var()`
        // (`var(--w)minmax(0,1fr)` is two tracks), so such neighbors get a space.
        if merges_with(out.chars().next_back(), replacement.chars().next()) {
            out.push(' ');
        }
        out.push_str(&replacement);
        cursor = close_paren + 1;
        if merges_with(
            replacement.chars().next_back(),
            input[cursor..].chars().next(),
        ) {
            out.push(' ');
        }
    }

    out.push_str(&input[cursor..]);
    if check_limit(LimitKind::StringBytes, out.len(), limits.max_string_bytes).is_err() {
        return None;
    }
    Some(out)
}

/// Whether two characters next to each other would read as one token.
fn merges_with(before: Option<char>, after: Option<char>) -> bool {
    let word = |c: Option<char>| {
        c.is_some_and(|c| {
            c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '%' | '#') || !c.is_ascii()
        })
    };
    word(before) && word(after)
}

fn resolve_element_style(
    cascade_winners: &CascadeWinners,
    parent: &ComputedStyle,
    parent_lh: LineHeightSpec,
    root_font_size: f32,
    max_span: u16,
    limits: &ResourceLimits,
    shadow_blur_limit_logged: &mut bool,
) -> (ComputedStyle, LineHeightSpec) {
    let winners = &cascade_winners.props;
    let default = ComputedStyle::default();
    let mut style = ComputedStyle {
        color: parent.color,
        font_size: parent.font_size,
        font_weight: parent.font_weight,
        font_italic: parent.font_italic,
        text_align: parent.text_align,
        text_transform: parent.text_transform,
        white_space: parent.white_space,
        text_shadow: parent.text_shadow,
        font_family: parent.font_family.clone(),
        ..default
    };

    // 1. Resolve `font_size` first (`em` and `%` on `font-size` refer to parent's font-size).
    style.font_size = match winners[PropertyId::FontSize as usize] {
        Some((_, CascadedValue::Initial)) => default.font_size,
        Some((_, CascadedValue::FontSizeKeyword(px))) => px,
        Some((_, CascadedValue::FontSizeRelative(factor))) => parent.font_size * factor,
        Some((_, CascadedValue::Length(len))) => match len {
            CssLength::Auto => parent.font_size,
            _ => len
                .resolve_parts(parent.font_size, root_font_size)
                .map_or(parent.font_size, |(px, percent)| {
                    (px + percent / 100.0 * parent.font_size).max(0.0)
                }),
        },
        _ => parent.font_size,
    };

    let self_fs = style.font_size;

    // 2. Resolve the color scheme, then `color` (needed for `light-dark()` and
    // `currentcolor` on `border-color` / `background-color`).
    style.color_scheme = match winners[PropertyId::ColorScheme as usize] {
        Some((_, CascadedValue::Initial)) => default.color_scheme,
        Some((_, CascadedValue::ColorScheme(scheme))) => scheme,
        _ => parent.color_scheme,
    };
    let dark = style.color_scheme == ColorScheme::Dark;
    let color_pair = match winners[PropertyId::Color as usize] {
        Some((_, CascadedValue::Initial)) => [ColorRgba::BLACK, ColorRgba::WHITE],
        Some((_, CascadedValue::Color(ColorValue::LightDark { light, dark }))) => [light, dark],
        Some((_, CascadedValue::Color(ColorValue::Rgba(c)))) => [c, c],
        _ => parent.color_pair(),
    };
    style.color = color_pair[usize::from(dark)];
    style.color_alt = color_pair[usize::from(!dark)];

    let self_color = style.color;
    let colors = ColorContext {
        current: self_color,
        dark,
    };

    // 3. Resolve inherited text & line-height properties.
    let lh_spec = match winners[PropertyId::LineHeight as usize] {
        Some((_, CascadedValue::Inherit)) => parent_lh,
        Some((_, CascadedValue::Initial | CascadedValue::NormalKeyword)) => LineHeightSpec::Normal,
        Some((_, CascadedValue::Number(factor))) => LineHeightSpec::Number(factor),
        Some((_, CascadedValue::Length(len))) => match len {
            CssLength::Auto => LineHeightSpec::Normal,
            _ => len
                .resolve_parts(self_fs, root_font_size)
                .map_or(LineHeightSpec::Normal, |(px, percent)| {
                    LineHeightSpec::FixedPx((px + percent / 100.0 * self_fs).max(0.0))
                }),
        },
        _ => parent_lh,
    };
    style.line_height = lh_spec.resolve(self_fs);

    style.font_weight = match winners[PropertyId::FontWeight as usize] {
        Some((_, CascadedValue::Inherit)) => parent.font_weight,
        Some((_, CascadedValue::Initial)) => default.font_weight,
        Some((_, CascadedValue::FontWeight(w))) => w,
        Some((_, CascadedValue::FontWeightRelative(delta))) => {
            resolve_relative_weight(parent.font_weight, delta)
        }
        _ => parent.font_weight,
    };

    style.font_italic = match winners[PropertyId::FontStyle as usize] {
        Some((_, CascadedValue::Initial)) => default.font_italic,
        Some((_, CascadedValue::FontItalic(italic))) => italic,
        _ => parent.font_italic,
    };

    style.text_indent = match winners[PropertyId::TextIndent as usize] {
        Some((_, CascadedValue::Initial)) => default.text_indent,
        Some((_, CascadedValue::TextIndent(indent))) => TextIndent {
            amount: indent
                .amount
                .resolve_dimension(self_fs, root_font_size)
                .unwrap_or(default.text_indent.amount),
            hanging: indent.hanging,
            each_line: indent.each_line,
        },
        _ => parent.text_indent,
    };
    style.text_align = match winners[PropertyId::TextAlign as usize] {
        Some((_, CascadedValue::Inherit)) => parent.text_align,
        Some((_, CascadedValue::Initial)) => default.text_align,
        Some((_, CascadedValue::TextAlign(v))) => v,
        _ => parent.text_align,
    };
    style.text_transform = match winners[PropertyId::TextTransform as usize] {
        Some((_, CascadedValue::Initial)) => default.text_transform,
        Some((_, CascadedValue::TextTransform(v))) => v,
        _ => parent.text_transform,
    };
    let spacing = |id: PropertyId, inherited| match winners[id as usize] {
        Some((_, CascadedValue::Initial)) => Spacing::NORMAL,
        Some((_, CascadedValue::Length(length))) => length
            .resolve_px(self_fs, root_font_size)
            .map_or(Spacing::NORMAL, Spacing::px),
        _ => inherited,
    };
    style.letter_spacing = spacing(PropertyId::LetterSpacing, parent.letter_spacing);
    style.word_spacing = spacing(PropertyId::WordSpacing, parent.word_spacing);
    style.word_break = match winners[PropertyId::WordBreak as usize] {
        Some((_, CascadedValue::Initial)) => default.word_break,
        Some((_, CascadedValue::WordBreak(v))) => v,
        _ => parent.word_break,
    };
    style.overflow_wrap = match winners[PropertyId::OverflowWrap as usize] {
        Some((_, CascadedValue::Initial)) => default.overflow_wrap,
        Some((_, CascadedValue::OverflowWrap(v))) => v,
        _ => parent.overflow_wrap,
    };
    style.white_space = match winners[PropertyId::WhiteSpace as usize] {
        Some((_, CascadedValue::Initial)) => default.white_space,
        Some((_, CascadedValue::WhiteSpace(v))) => v,
        _ => parent.white_space,
    };

    style.pointer_events = match winners[PropertyId::PointerEvents as usize] {
        Some((_, CascadedValue::Initial)) => default.pointer_events,
        Some((_, CascadedValue::PointerEvents(v))) => v,
        _ => parent.pointer_events,
    };
    style.visibility = match winners[PropertyId::Visibility as usize] {
        Some((_, CascadedValue::Inherit)) => parent.visibility,
        Some((_, CascadedValue::Initial)) => default.visibility,
        Some((_, CascadedValue::Visibility(v))) => v,
        _ => parent.visibility,
    };

    // 4. Resolve non-inherited layout & visual properties.
    style.display = match winners[PropertyId::Display as usize] {
        Some((_, CascadedValue::Inherit)) => parent.display,
        Some((_, CascadedValue::Initial)) => default.display,
        Some((_, CascadedValue::ListItem | CascadedValue::FlowRoot)) => Display::Block,
        Some((
            _,
            CascadedValue::Display(v)
            | CascadedValue::InlineDisplay(v)
            | CascadedValue::WebkitBox(v),
        )) => v,
        _ => default.display,
    };
    lists::resolve(winners, &mut style, parent);
    style.list_style_image = match &cascade_winners.list_image {
        Some((_, ImageSource::None)) => None,
        Some((_, ImageSource::Url(src))) => Some(src.clone()),
        _ => parent.list_style_image.clone(),
    };
    style.display_inline = match winners[PropertyId::Display as usize] {
        Some((_, CascadedValue::InlineDisplay(_))) => true,
        Some((_, CascadedValue::Inherit)) => parent.display_inline,
        _ => false,
    };

    style.box_sizing = match winners[PropertyId::BoxSizing as usize] {
        Some((_, CascadedValue::Inherit)) => parent.box_sizing,
        Some((_, CascadedValue::Initial)) => default.box_sizing,
        Some((_, CascadedValue::BoxSizing(v))) => v,
        _ => default.box_sizing,
    };

    style.width = resolve_dimension_slot(
        winners[PropertyId::Width as usize],
        parent.width,
        default.width,
        self_fs,
        root_font_size,
    );
    style.height = resolve_dimension_slot(
        winners[PropertyId::Height as usize],
        parent.height,
        default.height,
        self_fs,
        root_font_size,
    );
    style.min_width = resolve_dimension_slot(
        winners[PropertyId::MinWidth as usize],
        parent.min_width,
        default.min_width,
        self_fs,
        root_font_size,
    );
    style.min_height = resolve_dimension_slot(
        winners[PropertyId::MinHeight as usize],
        parent.min_height,
        default.min_height,
        self_fs,
        root_font_size,
    );
    style.max_width = resolve_dimension_slot(
        winners[PropertyId::MaxWidth as usize],
        parent.max_width,
        default.max_width,
        self_fs,
        root_font_size,
    );
    style.max_height = resolve_dimension_slot(
        winners[PropertyId::MaxHeight as usize],
        parent.max_height,
        default.max_height,
        self_fs,
        root_font_size,
    );

    style.margin = AutoEdges {
        top: resolve_dimension_slot(
            winners[PropertyId::MarginTop as usize],
            parent.margin.top,
            default.margin.top,
            self_fs,
            root_font_size,
        ),
        right: resolve_dimension_slot(
            winners[PropertyId::MarginRight as usize],
            parent.margin.right,
            default.margin.right,
            self_fs,
            root_font_size,
        ),
        bottom: resolve_dimension_slot(
            winners[PropertyId::MarginBottom as usize],
            parent.margin.bottom,
            default.margin.bottom,
            self_fs,
            root_font_size,
        ),
        left: resolve_dimension_slot(
            winners[PropertyId::MarginLeft as usize],
            parent.margin.left,
            default.margin.left,
            self_fs,
            root_font_size,
        ),
    };

    let padding_side = |id: PropertyId, parent_px: f32, parent_percent: f32| {
        let side = match id {
            PropertyId::PaddingTop => 0,
            PropertyId::PaddingRight => 1,
            PropertyId::PaddingBottom => 2,
            _ => 3,
        };
        resolve_padding_slot(
            winners[id as usize],
            (parent_px, parent_percent, parent.padding_bounded[side]),
            self_fs,
            root_font_size,
        )
    };
    let sides = [
        padding_side(
            PropertyId::PaddingTop,
            parent.padding.top,
            parent.padding_percent.top,
        ),
        padding_side(
            PropertyId::PaddingRight,
            parent.padding.right,
            parent.padding_percent.right,
        ),
        padding_side(
            PropertyId::PaddingBottom,
            parent.padding.bottom,
            parent.padding_percent.bottom,
        ),
        padding_side(
            PropertyId::PaddingLeft,
            parent.padding.left,
            parent.padding_percent.left,
        ),
    ];
    style.padding = Edges {
        top: sides[0].0,
        right: sides[1].0,
        bottom: sides[2].0,
        left: sides[3].0,
    };
    style.padding_percent = Edges {
        top: sides[0].1,
        right: sides[1].1,
        bottom: sides[2].1,
        left: sides[3].1,
    };
    style.padding_bounded = [sides[0].2, sides[1].2, sides[2].2, sides[3].2];

    style.border_width = Edges {
        top: resolve_border_side(
            winners[PropertyId::BorderTopWidth as usize],
            winners[PropertyId::BorderTopStyle as usize],
            parent.border_width.top,
            self_fs,
            root_font_size,
        ),
        right: resolve_border_side(
            winners[PropertyId::BorderRightWidth as usize],
            winners[PropertyId::BorderRightStyle as usize],
            parent.border_width.right,
            self_fs,
            root_font_size,
        ),
        bottom: resolve_border_side(
            winners[PropertyId::BorderBottomWidth as usize],
            winners[PropertyId::BorderBottomStyle as usize],
            parent.border_width.bottom,
            self_fs,
            root_font_size,
        ),
        left: resolve_border_side(
            winners[PropertyId::BorderLeftWidth as usize],
            winners[PropertyId::BorderLeftStyle as usize],
            parent.border_width.left,
            self_fs,
            root_font_size,
        ),
    };

    style.outline = outline::resolve(winners, parent, colors, self_fs, root_font_size);
    for (side, id) in BORDER_COLOR_PROPS.into_iter().enumerate() {
        style.border_colors[side] = match winners[id as usize] {
            Some((_, CascadedValue::Inherit)) => parent.border_colors[side],
            Some((_, CascadedValue::Color(c))) => c.resolve(self_color, dark),
            _ => self_color,
        };
    }

    let radius_percent = |id: PropertyId, parent: f32| match winners[id as usize] {
        Some((_, CascadedValue::Percent(p))) => p,
        Some((_, CascadedValue::Inherit)) => parent,
        _ => 0.0,
    };
    style.border_radius_percent = CornerRadii {
        top_left: radius_percent(
            PropertyId::BorderTopLeftRadius,
            parent.border_radius_percent.top_left,
        ),
        top_right: radius_percent(
            PropertyId::BorderTopRightRadius,
            parent.border_radius_percent.top_right,
        ),
        bottom_right: radius_percent(
            PropertyId::BorderBottomRightRadius,
            parent.border_radius_percent.bottom_right,
        ),
        bottom_left: radius_percent(
            PropertyId::BorderBottomLeftRadius,
            parent.border_radius_percent.bottom_left,
        ),
    };
    style.border_radius = CornerRadii {
        top_left: resolve_px_slot(
            winners[PropertyId::BorderTopLeftRadius as usize],
            parent.border_radius.top_left,
            default.border_radius.top_left,
            self_fs,
            root_font_size,
        ),
        top_right: resolve_px_slot(
            winners[PropertyId::BorderTopRightRadius as usize],
            parent.border_radius.top_right,
            default.border_radius.top_right,
            self_fs,
            root_font_size,
        ),
        bottom_right: resolve_px_slot(
            winners[PropertyId::BorderBottomRightRadius as usize],
            parent.border_radius.bottom_right,
            default.border_radius.bottom_right,
            self_fs,
            root_font_size,
        ),
        bottom_left: resolve_px_slot(
            winners[PropertyId::BorderBottomLeftRadius as usize],
            parent.border_radius.bottom_left,
            default.border_radius.bottom_left,
            self_fs,
            root_font_size,
        ),
    };

    style.background_color = match winners[PropertyId::BackgroundColor as usize] {
        Some((_, CascadedValue::Inherit)) => parent.background_color,
        Some((_, CascadedValue::Initial)) => default.background_color,
        Some((_, CascadedValue::Color(c))) => c.resolve(self_color, dark),
        _ => default.background_color,
    };

    style.background_tile =
        cascade_winners
            .background_tile
            .resolve(parent.background_tile, self_fs, root_font_size);
    style.mask_tile = cascade_winners
        .mask_tile
        .resolve(parent.mask_tile, self_fs, root_font_size);
    style.background_url = match &cascade_winners.background_url {
        Some((_, ImageSource::Inherit)) => parent.background_url.clone(),
        Some((_, ImageSource::Url(url))) => Some(url.clone()),
        _ => None,
    };
    style.mask_image = match &cascade_winners.mask_image {
        Some((_, ImageSource::Inherit)) => parent.mask_image.clone(),
        Some((_, ImageSource::Url(url))) => Some(url.clone()),
        _ => None,
    };
    let mut under_gradients = None;
    match &cascade_winners.background_gradient {
        Some((_, BackgroundGradientValue::Inherit)) => {
            style.background_gradient = parent.background_gradient.clone();
            style.background_radial_gradient = parent.background_radial_gradient.clone();
            under_gradients = parent.background_under_gradients().cloned();
        }
        Some((_, BackgroundGradientValue::Layers(layers))) => {
            under_gradients = background::resolve_layers(&mut style, layers, colors);
        }
        Some((_, BackgroundGradientValue::Initial | BackgroundGradientValue::None)) | None => {
            style.background_gradient = None;
            style.background_radial_gradient = None;
        }
        Some((_, BackgroundGradientValue::Linear(raw))) => {
            style.background_gradient = parse_linear_gradient(raw, colors);
            style.background_radial_gradient = None;
        }
        Some((_, BackgroundGradientValue::Radial(raw))) => {
            style.background_gradient = None;
            style.background_radial_gradient = parse_radial_gradient_with_color(raw, colors);
        }
    };

    style.opacity = match winners[PropertyId::Opacity as usize] {
        Some((_, CascadedValue::Inherit)) => parent.opacity,
        Some((_, CascadedValue::Initial)) => default.opacity,
        Some((_, CascadedValue::Number(v))) => v.clamp(0.0, 1.0),
        Some((_, CascadedValue::Percent(pct))) => (pct / 100.0).clamp(0.0, 1.0),
        _ => default.opacity,
    };

    style.vertical_align = match winners[PropertyId::VerticalAlign as usize] {
        Some((_, CascadedValue::Inherit)) => parent.vertical_align,
        Some((_, CascadedValue::VerticalAlign(value))) => value,
        Some((_, CascadedValue::VerticalShift(length))) => length
            .resolve_dimension(self_fs, root_font_size)
            .map_or(default.vertical_align, VerticalAlign::Offset),
        _ => default.vertical_align,
    };
    style.text_overflow_ellipsis = match winners[PropertyId::TextOverflow as usize] {
        Some((_, CascadedValue::Inherit)) => parent.text_overflow_ellipsis,
        Some((_, CascadedValue::TextOverflow(ellipsis))) => ellipsis,
        _ => false,
    };
    style.overflow = match winners[PropertyId::Overflow as usize] {
        Some((_, CascadedValue::Inherit)) => parent.overflow,
        Some((_, CascadedValue::Initial)) => default.overflow,
        Some((_, CascadedValue::Overflow(v))) => v,
        _ => default.overflow,
    };

    style.appearance_none = match winners[PropertyId::Appearance as usize] {
        Some((_, CascadedValue::Inherit)) => parent.appearance_none,
        Some((_, CascadedValue::Appearance(none))) => none,
        _ => default.appearance_none,
    };
    style.object_fit = match winners[PropertyId::ObjectFit as usize] {
        Some((_, CascadedValue::Inherit)) => parent.object_fit,
        Some((_, CascadedValue::Initial)) => default.object_fit,
        Some((_, CascadedValue::ObjectFit(v))) => v,
        _ => default.object_fit,
    };

    style.float = match winners[PropertyId::Float as usize] {
        Some((_, CascadedValue::Inherit)) => parent.float,
        Some((_, CascadedValue::Initial)) => default.float,
        Some((_, CascadedValue::Float(v))) => v,
        _ => default.float,
    };

    style.aspect_ratio = match winners[PropertyId::AspectRatio as usize] {
        Some((_, CascadedValue::Inherit)) => parent.aspect_ratio,
        Some((_, CascadedValue::AspectRatio(v))) => v,
        _ => default.aspect_ratio,
    };
    let container_type = match winners[PropertyId::ContainerType as usize] {
        Some((_, CascadedValue::Inherit)) => parent.container.kind(),
        Some((_, CascadedValue::ContainerType(v))) => v,
        _ => ContainerType::Normal,
    };
    let container_names = match winners[PropertyId::ContainerName as usize] {
        Some((_, CascadedValue::Inherit)) => parent.container.names(),
        Some((_, CascadedValue::ContainerName(v))) => v,
        _ => ContainerNames::NONE,
    };
    style.container = ContainerSpec::new(container_type, container_names);
    style.clear = match winners[PropertyId::Clear as usize] {
        Some((_, CascadedValue::Inherit)) => parent.clear,
        Some((_, CascadedValue::Initial)) => default.clear,
        Some((_, CascadedValue::Clear(v))) => v,
        _ => default.clear,
    };

    style.flex_direction = match winners[PropertyId::FlexDirection as usize] {
        Some((_, CascadedValue::Inherit)) => parent.flex_direction,
        Some((_, CascadedValue::Initial)) => default.flex_direction,
        Some((_, CascadedValue::FlexDirection(v))) => v,
        _ => default.flex_direction,
    };

    style.flex_wrap = match winners[PropertyId::FlexWrap as usize] {
        Some((_, CascadedValue::Inherit)) => parent.flex_wrap,
        Some((_, CascadedValue::Initial)) => default.flex_wrap,
        Some((_, CascadedValue::FlexWrap(v))) => v,
        _ => default.flex_wrap,
    };

    style.row_gap = resolve_px_slot(
        winners[PropertyId::RowGap as usize],
        parent.row_gap,
        default.row_gap,
        self_fs,
        root_font_size,
    );
    style.column_gap = resolve_px_slot(
        winners[PropertyId::ColumnGap as usize],
        parent.column_gap,
        default.column_gap,
        self_fs,
        root_font_size,
    );
    style.gap = resolve_px_slot(
        winners[PropertyId::GapSummary as usize],
        parent.gap,
        default.gap,
        self_fs,
        root_font_size,
    );

    style.flex_grow = match winners[PropertyId::FlexGrow as usize] {
        Some((_, CascadedValue::Inherit)) => parent.flex_grow,
        Some((_, CascadedValue::Initial)) => default.flex_grow,
        Some((_, CascadedValue::Number(v))) => v,
        _ => default.flex_grow,
    };

    style.flex_shrink = match winners[PropertyId::FlexShrink as usize] {
        Some((_, CascadedValue::Inherit)) => parent.flex_shrink,
        Some((_, CascadedValue::Initial)) => default.flex_shrink,
        Some((_, CascadedValue::Number(v))) => v,
        _ => default.flex_shrink,
    };

    style.flex_basis = resolve_dimension_slot(
        winners[PropertyId::FlexBasis as usize],
        parent.flex_basis,
        default.flex_basis,
        self_fs,
        root_font_size,
    );

    style.clip = clipping::resolve(&cascade_winners.clip, &parent.clip, self_fs, root_font_size);
    style.clip_path_inset = clipping::resolve(
        &cascade_winners.clip_path,
        &parent.clip_path_inset,
        self_fs,
        root_font_size,
    );
    style.position = match winners[PropertyId::Position as usize] {
        Some((_, CascadedValue::Inherit)) => parent.position,
        Some((_, CascadedValue::Initial)) => default.position,
        Some((_, CascadedValue::Position(p))) => p,
        _ => default.position,
    };

    style.top = resolve_dimension_slot(
        winners[PropertyId::Top as usize],
        parent.top,
        default.top,
        self_fs,
        root_font_size,
    );
    style.right = resolve_dimension_slot(
        winners[PropertyId::Right as usize],
        parent.right,
        default.right,
        self_fs,
        root_font_size,
    );
    style.bottom = resolve_dimension_slot(
        winners[PropertyId::Bottom as usize],
        parent.bottom,
        default.bottom,
        self_fs,
        root_font_size,
    );
    style.left = resolve_dimension_slot(
        winners[PropertyId::Left as usize],
        parent.left,
        default.left,
        self_fs,
        root_font_size,
    );

    style.z_index = match winners[PropertyId::ZIndex as usize] {
        Some((_, CascadedValue::Inherit)) => parent.z_index,
        Some((_, CascadedValue::Initial)) => default.z_index,
        Some((_, CascadedValue::ZIndex(z))) => z,
        _ => default.z_index,
    };
    style.isolation = match winners[PropertyId::Isolation as usize] {
        Some((_, CascadedValue::Inherit)) => parent.isolation,
        Some((_, CascadedValue::Initial)) => default.isolation,
        Some((_, CascadedValue::Isolation(v))) => v,
        _ => default.isolation,
    };

    grid_tracks::resolve(&mut style, parent, cascade_winners, self_fs, root_font_size);
    placement::resolve(&mut style, parent, cascade_winners, max_span);

    style.transform = resolve_transform_slot(
        cascade_winners.transform.as_ref(),
        &parent.transform,
        self_fs,
        root_font_size,
    );
    for property in IndividualTransform::ALL {
        let slot = cascade_winners.individual_transforms[property as usize].as_ref();
        if slot.is_some() {
            let value = resolve_transform_slot(
                slot,
                parent.individual_transforms.get(property),
                self_fs,
                root_font_size,
            );
            style.individual_transforms.set(property, value);
        }
    }
    style.transform_origin = match cascade_winners.transform_origin {
        Some((_, TransformOriginValue::Inherit)) => parent.transform_origin.clone(),
        Some((_, TransformOriginValue::Initial)) | None => None,
        Some((_, TransformOriginValue::At(x, y))) => {
            compute_transform_origin(x, y, self_fs, root_font_size)
        }
    };
    style.transitions = resolve_transitions_slot(
        cascade_winners.transition_property.as_ref(),
        cascade_winners.transition_duration.as_ref(),
        &parent.transitions,
    );
    style.box_shadow = resolve_box_shadow_slot(
        cascade_winners.box_shadow.as_ref(),
        parent.box_shadow,
        self_fs,
        root_font_size,
        colors,
        limits,
        shadow_blur_limit_logged,
    );
    style.text_shadow = resolve_text_shadow_slot(
        cascade_winners.text_shadow.as_ref(),
        parent.text_shadow,
        self_fs,
        root_font_size,
        colors,
        limits,
        shadow_blur_limit_logged,
    );
    style.animations = resolve_animations_slot(
        cascade_winners.animation_name.as_ref(),
        cascade_winners.animation_duration.as_ref(),
        cascade_winners.animation_iteration_count.as_ref(),
        cascade_winners.animation_direction.as_ref(),
        &parent.animations,
    );
    style.font_family = match &cascade_winners.font_family {
        Some((_, FontFamilyValue::Inherit)) | None => parent.font_family.clone(),
        Some((_, FontFamilyValue::Initial)) => None,
        Some((_, FontFamilyValue::Family(ff))) => Some(ff.clone()),
    };
    if !cascade_winners.svg.is_empty() {
        let mut properties = SvgProperties::default();
        for (_, name, value) in &cascade_winners.svg {
            // Whoever draws the shapes does not know the color scheme.
            let schemed = match parse_color(value) {
                Some(color @ ColorValue::LightDark { .. })
                    if matches!(*name, "fill" | "stroke" | "stop-color") =>
                {
                    let ColorRgba { r, g, b, a } = colors.resolve(color);
                    Some(format!("#{r:02x}{g:02x}{b:02x}{a:02x}"))
                }
                _ => None,
            };
            properties.set(name, schemed.as_deref().unwrap_or(value));
        }
        style.svg = Some(std::sync::Arc::new(properties));
    }

    style.content = match &cascade_winners.content {
        Some((_, ContentValue::Inherit)) => parent.content.clone(),
        Some((_, ContentValue::Initial | ContentValue::None)) | None => None,
        Some((_, ContentValue::Text(txt))) => Some(txt.clone()),
    };

    let blur = match winners[PropertyId::FilterBlur as usize] {
        Some((_, CascadedValue::Inherit)) => parent.filter_blur(),
        Some((_, CascadedValue::Length(length))) => {
            let px = length.resolve_px(self_fs, root_font_size).unwrap_or(0.0);
            clamp_shadow_blur(px, limits, Some(shadow_blur_limit_logged))
        }
        _ => 0.0,
    };
    compat::resolve(&mut style, parent, cascade_winners, under_gradients, blur);
    decoration::resolve(&mut style, parent, cascade_winners, root_font_size);
    style.line_height_spec = lh_spec;
    (style, lh_spec)
}

/// A length of a transform with its `em` and `rem` resolved.
fn transform_length(length: CssLength, self_fs: f32, root_fs: f32) -> Option<LengthPercentage> {
    let (px, percent) = length.resolve_parts(self_fs, root_fs)?;
    let fraction = percent / 100.0;
    (px.is_finite() && fraction.is_finite()).then_some(LengthPercentage { px, fraction })
}

/// The computed transform of a list; `none` when one of its lengths is out of range.
fn compute_transform(ops: &[TransformOp], self_fs: f32, root_fs: f32) -> CssTransform {
    let functions: Option<Vec<TransformFunction>> = ops
        .iter()
        .map(|op| {
            Some(match *op {
                TransformOp::Translate(x, y) => TransformFunction::Translate(
                    transform_length(x, self_fs, root_fs)?,
                    transform_length(y, self_fs, root_fs)?,
                ),
                TransformOp::Scale(x, y) => TransformFunction::Scale(x, y),
                TransformOp::Rotate(degrees) => TransformFunction::Rotate(degrees),
                TransformOp::Skew(x, y) => TransformFunction::Skew(x, y),
                TransformOp::Matrix(numbers) => TransformFunction::Matrix(numbers),
            })
        })
        .collect();
    functions.map_or(CssTransform::NONE, CssTransform::new)
}

/// The computed `transform-origin`.
fn compute_transform_origin(
    x: CssLength,
    y: CssLength,
    self_fs: f32,
    root_fs: f32,
) -> Option<Arc<TransformOrigin>> {
    Some(Arc::new(TransformOrigin {
        x: transform_length(x, self_fs, root_fs)?,
        y: transform_length(y, self_fs, root_fs)?,
    }))
}

fn resolve_transform_slot(
    slot: Option<&(Priority, TransformValue)>,
    parent_transform: &CssTransform,
    self_fs: f32,
    root_fs: f32,
) -> CssTransform {
    match slot {
        Some((_, TransformValue::Inherit)) => parent_transform.clone(),
        Some((_, TransformValue::Initial)) | None => CssTransform::NONE,
        Some((_, TransformValue::Ops(ops))) => compute_transform(ops, self_fs, root_fs),
    }
}

const DEFAULT_SHADOW_COLOR: ColorRgba = ColorRgba::rgba(0, 0, 0, 128);

fn resolve_shadow_color(color: Option<ColorValue>, colors: ColorContext) -> ColorRgba {
    match color {
        Some(value) => colors.resolve(value),
        None => DEFAULT_SHADOW_COLOR,
    }
}

fn clamp_shadow_blur(blur: f32, limits: &ResourceLimits, logged: Option<&mut bool>) -> f32 {
    let max_blur = limits.max_shadow_blur_px as f32;
    if blur > max_blur {
        if let Some(flag) = logged {
            if !*flag {
                *flag = true;
                let attempted = (blur.ceil().clamp(0.0, usize::MAX as f32) as usize)
                    .max((limits.max_shadow_blur_px as usize).saturating_add(1));
                let violation = LimitViolation {
                    kind: LimitKind::ShadowBlurPx,
                    limit: limits.max_shadow_blur_px as usize,
                    attempted,
                };
                let _ = limit_error(violation);
            }
        }
        max_blur
    } else {
        blur.max(0.0)
    }
}

fn resolve_parsed_box_shadow(
    parsed: ParsedBoxShadow,
    self_fs: f32,
    root_fs: f32,
    colors: ColorContext,
    limits: &ResourceLimits,
    logged: Option<&mut bool>,
) -> Option<BoxShadowSpec> {
    let offset_x = parsed.offset_x.resolve_px(self_fs, root_fs)?;
    let offset_y = parsed.offset_y.resolve_px(self_fs, root_fs)?;
    let raw_blur = match parsed.blur_radius {
        Some(len) => {
            let b = len.resolve_px(self_fs, root_fs)?;
            if b < 0.0 {
                return None;
            }
            b
        }
        None => 0.0,
    };
    let blur_radius = clamp_shadow_blur(raw_blur, limits, logged);
    let spread_radius = match parsed.spread_radius {
        Some(len) => len.resolve_px(self_fs, root_fs)?,
        None => 0.0,
    };
    Some(BoxShadowSpec {
        offset_x,
        offset_y,
        blur_radius,
        spread_radius,
        color: resolve_shadow_color(parsed.color, colors),
        inset: parsed.inset,
    })
}

fn resolve_parsed_text_shadow(
    parsed: ParsedTextShadow,
    self_fs: f32,
    root_fs: f32,
    colors: ColorContext,
    limits: &ResourceLimits,
    logged: Option<&mut bool>,
) -> Option<TextShadowSpec> {
    let offset_x = parsed.offset_x.resolve_px(self_fs, root_fs)?;
    let offset_y = parsed.offset_y.resolve_px(self_fs, root_fs)?;
    let raw_blur = match parsed.blur_radius {
        Some(len) => {
            let b = len.resolve_px(self_fs, root_fs)?;
            if b < 0.0 {
                return None;
            }
            b
        }
        None => 0.0,
    };
    let blur_radius = clamp_shadow_blur(raw_blur, limits, logged);
    Some(TextShadowSpec {
        offset_x,
        offset_y,
        blur_radius,
        color: resolve_shadow_color(parsed.color, colors),
    })
}

fn resolve_box_shadow_slot(
    slot: Option<&(Priority, BoxShadowValue)>,
    parent_shadow: Option<BoxShadowSpec>,
    self_fs: f32,
    root_fs: f32,
    colors: ColorContext,
    limits: &ResourceLimits,
    logged: &mut bool,
) -> Option<BoxShadowSpec> {
    match slot {
        Some((_, BoxShadowValue::Inherit)) => parent_shadow,
        Some((_, BoxShadowValue::Initial | BoxShadowValue::None)) | None => None,
        Some((_, BoxShadowValue::Shadow(parsed))) => {
            resolve_parsed_box_shadow(*parsed, self_fs, root_fs, colors, limits, Some(logged))
        }
    }
}

fn resolve_text_shadow_slot(
    slot: Option<&(Priority, TextShadowValue)>,
    parent_shadow: Option<TextShadowSpec>,
    self_fs: f32,
    root_fs: f32,
    colors: ColorContext,
    limits: &ResourceLimits,
    logged: &mut bool,
) -> Option<TextShadowSpec> {
    match slot {
        Some((_, TextShadowValue::Inherit)) | None => parent_shadow,
        Some((_, TextShadowValue::Initial | TextShadowValue::None)) => None,
        Some((_, TextShadowValue::Shadow(parsed))) => {
            resolve_parsed_text_shadow(*parsed, self_fs, root_fs, colors, limits, Some(logged))
        }
    }
}

fn resolve_animations_slot(
    name_slot: Option<&(Priority, AnimationNameValue)>,
    dur_slot: Option<&(Priority, AnimationDurationValue)>,
    count_slot: Option<&(Priority, AnimationIterationCountValue)>,
    dir_slot: Option<&(Priority, AnimationDirectionValue)>,
    parent_animations: &[CssAnimationSpec],
) -> Vec<CssAnimationSpec> {
    let names: Vec<String> = match name_slot {
        Some((_, AnimationNameValue::None | AnimationNameValue::Initial)) | None => {
            return Vec::new();
        }
        Some((_, AnimationNameValue::Inherit)) => {
            if parent_animations.is_empty() {
                return Vec::new();
            }
            parent_animations.iter().map(|a| a.name.clone()).collect()
        }
        Some((_, AnimationNameValue::Names(list))) => {
            if list.is_empty() {
                return Vec::new();
            }
            list.clone()
        }
    };

    let durations: Vec<u64> = match dur_slot {
        Some((_, AnimationDurationValue::Durations(list))) if !list.is_empty() => list.clone(),
        Some((_, AnimationDurationValue::Inherit)) if !parent_animations.is_empty() => {
            parent_animations.iter().map(|a| a.duration_ms).collect()
        }
        _ => vec![0],
    };

    let counts: Vec<AnimationIterationCount> = match count_slot {
        Some((_, AnimationIterationCountValue::Counts(list))) if !list.is_empty() => list.clone(),
        Some((_, AnimationIterationCountValue::Inherit)) if !parent_animations.is_empty() => {
            parent_animations
                .iter()
                .map(|a| a.iteration_count)
                .collect()
        }
        _ => vec![AnimationIterationCount::One],
    };

    let dirs: Vec<AnimationDirection> = match dir_slot {
        Some((_, AnimationDirectionValue::Directions(list))) if !list.is_empty() => list.clone(),
        Some((_, AnimationDirectionValue::Inherit)) if !parent_animations.is_empty() => {
            parent_animations.iter().map(|a| a.direction).collect()
        }
        _ => vec![AnimationDirection::Normal],
    };

    names
        .into_iter()
        .enumerate()
        .filter_map(|(idx, name)| {
            if name.is_empty() || name.eq_ignore_ascii_case("none") {
                return None;
            }
            Some(CssAnimationSpec {
                name,
                duration_ms: durations[idx % durations.len()],
                iteration_count: counts[idx % counts.len()],
                direction: dirs[idx % dirs.len()],
            })
        })
        .collect()
}

fn resolve_transitions_slot(
    prop_slot: Option<&(Priority, TransitionPropertyValue)>,
    dur_slot: Option<&(Priority, TransitionDurationValue)>,
    parent_transitions: &[CssTransitionSpec],
) -> Vec<CssTransitionSpec> {
    if prop_slot.is_none() && dur_slot.is_none() {
        return Vec::new();
    }

    let props: Vec<String> = match prop_slot {
        Some((_, TransitionPropertyValue::None)) => return Vec::new(),
        Some((_, TransitionPropertyValue::Properties(list))) => {
            if list.is_empty() {
                return Vec::new();
            }
            list.clone()
        }
        Some((_, TransitionPropertyValue::Inherit)) => {
            if parent_transitions.is_empty() {
                return Vec::new();
            }
            parent_transitions
                .iter()
                .map(|t| t.property.clone())
                .collect()
        }
        Some((_, TransitionPropertyValue::Initial)) | None => {
            let has_active_duration = match dur_slot {
                Some((_, TransitionDurationValue::Durations(_))) => true,
                Some((_, TransitionDurationValue::Inherit)) => !parent_transitions.is_empty(),
                _ => false,
            };
            if !has_active_duration {
                return Vec::new();
            }
            vec!["all".to_string()]
        }
    };

    let durations: Vec<u64> = match dur_slot {
        Some((_, TransitionDurationValue::Durations(list))) if !list.is_empty() => list.clone(),
        Some((_, TransitionDurationValue::Inherit)) if !parent_transitions.is_empty() => {
            parent_transitions.iter().map(|t| t.duration_ms).collect()
        }
        _ => vec![0],
    };

    props
        .into_iter()
        .enumerate()
        .map(|(idx, property)| CssTransitionSpec {
            property,
            duration_ms: durations[idx % durations.len()],
        })
        .collect()
}

fn resolve_dimension_slot(
    slot: Option<(Priority, CascadedValue)>,
    parent_val: Dimension,
    initial_val: Dimension,
    self_font_size: f32,
    root_font_size: f32,
) -> Dimension {
    match slot {
        Some((_, CascadedValue::Inherit)) => parent_val,
        Some((_, CascadedValue::Initial)) => initial_val,
        Some((_, CascadedValue::Length(len))) => len
            .resolve_dimension(self_font_size, root_font_size)
            .unwrap_or(initial_val),
        _ => initial_val,
    }
}

fn resolve_px_slot(
    slot: Option<(Priority, CascadedValue)>,
    parent_val: f32,
    initial_val: f32,
    self_font_size: f32,
    root_font_size: f32,
) -> f32 {
    match slot {
        Some((_, CascadedValue::Inherit)) => parent_val,
        Some((_, CascadedValue::Initial)) => initial_val,
        Some((_, CascadedValue::Length(len))) => len
            .resolve_px(self_font_size, root_font_size)
            .unwrap_or(initial_val),
        _ => initial_val,
    }
}

/// A padding side as `(px, percent of the containing block's width)`. Layout clamps the sum
/// at zero, as `calc(100% - 2rem)` may have a negative part.
fn resolve_padding_slot(
    slot: Option<(Priority, CascadedValue)>,
    parent: (f32, f32, Option<crate::bounded::BoundedLength>),
    self_font_size: f32,
    root_font_size: f32,
) -> (f32, f32, Option<crate::bounded::BoundedLength>) {
    let value = match slot {
        Some((_, CascadedValue::Inherit)) => return parent,
        Some((_, CascadedValue::Length(len @ CssLength::Bounded(_)))) => {
            return match len.resolve_dimension(self_font_size, root_font_size) {
                Some(Dimension::Bounded(bounded)) => (0.0, 0.0, Some(bounded)),
                Some(Dimension::Px(px)) if px.is_finite() => (px, 0.0, None),
                _ => (0.0, 0.0, None),
            };
        }
        Some((_, CascadedValue::Length(len))) => match len {
            CssLength::Percent(percent) => (0.0, percent),
            CssLength::Calc {
                px,
                em,
                rem,
                percent,
            } => (px + em * self_font_size + rem * root_font_size, percent),
            other => (
                other
                    .resolve_px(self_font_size, root_font_size)
                    .unwrap_or(0.0),
                0.0,
            ),
        },
        _ => (0.0, 0.0),
    };
    if value.0.is_finite() && value.1.is_finite() {
        (value.0, value.1, None)
    } else {
        (0.0, 0.0, None)
    }
}

fn resolve_border_side(
    width_slot: Option<(Priority, CascadedValue)>,
    style_slot: Option<(Priority, CascadedValue)>,
    parent_width: f32,
    self_font_size: f32,
    root_font_size: f32,
) -> f32 {
    let style_is_none = matches!(
        style_slot,
        Some((_, CascadedValue::BorderStyle(BorderStyleKind::None)))
    );
    if style_is_none {
        return 0.0;
    }
    resolve_px_slot(
        width_slot,
        parent_width,
        0.0,
        self_font_size,
        root_font_size,
    )
}

const fn resolve_relative_weight(parent: u16, delta: i16) -> u16 {
    if delta > 0 {
        if parent < 350 {
            400
        } else if parent < 550 {
            700
        } else {
            900
        }
    } else if parent > 750 {
        700
    } else if parent > 550 {
        400
    } else {
        100
    }
}

mod decoration;

#[allow(clippy::too_many_arguments)]
fn apply_declaration(
    decl: &Declaration,
    priority: Priority,
    cascade_winners: &mut CascadeWinners,
    limits: &ResourceLimits,
    grid_limit_logged: &mut bool,
    math_depth_logged: &mut bool,
    unknown_props_seen: &mut HashSet<String>,
) {
    let prop_owned;
    let prop = if decl.property.bytes().any(|b| b.is_ascii_uppercase()) {
        prop_owned = decl.property.to_ascii_lowercase();
        prop_owned.as_str()
    } else {
        decl.property.as_str()
    };
    let val = decl.value.trim();
    if val.is_empty() {
        return;
    }

    if val.eq_ignore_ascii_case("inherit") {
        apply_keyword_to_property(prop, CascadedValue::Inherit, priority, cascade_winners);
        return;
    }
    if val.eq_ignore_ascii_case("initial") {
        apply_keyword_to_property(prop, CascadedValue::Initial, priority, cascade_winners);
        return;
    }
    if val.eq_ignore_ascii_case("unset") {
        let kw = if is_inherited_property(prop) {
            CascadedValue::Inherit
        } else {
            CascadedValue::Initial
        };
        apply_keyword_to_property(prop, kw, priority, cascade_winners);
        return;
    }

    if !check_css_math_depth(val, limits.max_css_math_depth) {
        if !*math_depth_logged {
            *math_depth_logged = true;
            let violation = LimitViolation {
                kind: LimitKind::CssMathDepth,
                limit: limits.max_css_math_depth,
                attempted: limits.max_css_math_depth.saturating_add(1),
            };
            let _ = limit_error(violation);
        }
        return;
    }

    let winners = &mut cascade_winners.props;
    let lower = val.to_ascii_lowercase();
    match prop {
        "display" => {
            let parsed = match lower.as_str() {
                "block" => Some(Display::Block),
                "inline" => Some(Display::Inline),
                "inline-block" => Some(Display::InlineBlock),
                "flex" => Some(Display::Flex),
                "grid" => Some(Display::Grid),
                "table" => Some(Display::Table),
                "table-row" => Some(Display::TableRow),
                "table-cell" => Some(Display::TableCell),
                "none" => Some(Display::None),
                "contents" => Some(Display::Contents),
                "list-item" => {
                    set_winner(
                        winners,
                        PropertyId::Display,
                        priority,
                        CascadedValue::ListItem,
                    );
                    return;
                }
                "flow-root" => {
                    set_winner(
                        winners,
                        PropertyId::Display,
                        priority,
                        CascadedValue::FlowRoot,
                    );
                    return;
                }
                "-webkit-box" | "-webkit-inline-box" => {
                    let shown = if lower == "-webkit-box" {
                        Display::Block
                    } else {
                        Display::InlineBlock
                    };
                    set_winner(
                        winners,
                        PropertyId::Display,
                        priority,
                        CascadedValue::WebkitBox(shown),
                    );
                    return;
                }
                "-webkit-flex" => Some(Display::Flex),
                _ => None,
            };
            let inline = match lower.as_str() {
                "inline-flex" | "-webkit-inline-flex" => Some(Display::Flex),
                "inline-grid" => Some(Display::Grid),
                "inline-table" => Some(Display::Table),
                _ => None,
            };
            if let Some(d) = inline {
                set_winner(
                    winners,
                    PropertyId::Display,
                    priority,
                    CascadedValue::InlineDisplay(d),
                );
            } else if let Some(d) = parsed {
                set_winner(
                    winners,
                    PropertyId::Display,
                    priority,
                    CascadedValue::Display(d),
                );
            }
        }
        "pointer-events" => {
            let enabled = match lower.as_str() {
                "auto" => true,
                "none" => false,
                _ => {
                    warnings::unsupported(
                        "CSS_POINTER_EVENTS_UNSUPPORTED",
                        "pointer-events supports auto and none",
                    );
                    return;
                }
            };
            set_winner(
                winners,
                PropertyId::PointerEvents,
                priority,
                CascadedValue::PointerEvents(enabled),
            );
        }
        "visibility" => {
            let parsed = match lower.as_str() {
                "visible" => Some(Visibility::Visible),
                "hidden" => Some(Visibility::Hidden),
                "collapse" => Some(Visibility::Collapse),
                _ => None,
            };
            if let Some(v) = parsed {
                set_winner(
                    winners,
                    PropertyId::Visibility,
                    priority,
                    CascadedValue::Visibility(v),
                );
            }
        }
        "float" => {
            let parsed = match lower.as_str() {
                "none" => Some(Float::None),
                "left" => Some(Float::Left),
                "right" => Some(Float::Right),
                _ => None,
            };
            if let Some(v) = parsed {
                set_winner(
                    winners,
                    PropertyId::Float,
                    priority,
                    CascadedValue::Float(v),
                );
            }
        }
        "clear" => {
            let parsed = match lower.as_str() {
                "none" => Some(Clear::None),
                "left" => Some(Clear::Left),
                "right" => Some(Clear::Right),
                "both" => Some(Clear::Both),
                _ => None,
            };
            if let Some(v) = parsed {
                set_winner(
                    winners,
                    PropertyId::Clear,
                    priority,
                    CascadedValue::Clear(v),
                );
            }
        }
        "box-sizing" => {
            let parsed = match lower.as_str() {
                "content-box" => Some(BoxSizing::ContentBox),
                "border-box" => Some(BoxSizing::BorderBox),
                _ => None,
            };
            if let Some(bs) = parsed {
                set_winner(
                    winners,
                    PropertyId::BoxSizing,
                    priority,
                    CascadedValue::BoxSizing(bs),
                );
            }
        }
        "width" | "height" | "min-width" | "min-height" => {
            let len = match lower.as_str() {
                "min-content" | "-webkit-min-content" | "-moz-min-content" => {
                    Some(CssLength::MinContent)
                }
                "max-content" | "-webkit-max-content" | "-moz-max-content" => {
                    Some(CssLength::MaxContent)
                }
                "fit-content" | "-webkit-fit-content" | "-moz-fit-content" => {
                    Some(CssLength::FitContent)
                }
                _ => parse_non_negative_length(val, true),
            };
            if let Some(len) = len {
                let target = match prop {
                    "width" => PropertyId::Width,
                    "height" => PropertyId::Height,
                    "min-width" => PropertyId::MinWidth,
                    _ => PropertyId::MinHeight,
                };
                set_winner(winners, target, priority, CascadedValue::Length(len));
            }
        }
        "max-width" | "max-height" => {
            let len = match lower.as_str() {
                "none" => Some(CssLength::Auto),
                "min-content" | "-webkit-min-content" | "-moz-min-content" => {
                    Some(CssLength::MinContent)
                }
                "max-content" | "-webkit-max-content" | "-moz-max-content" => {
                    Some(CssLength::MaxContent)
                }
                "fit-content" | "-webkit-fit-content" | "-moz-fit-content" => {
                    Some(CssLength::FitContent)
                }
                _ => parse_non_negative_length(val, true),
            };
            if let Some(l) = len {
                let target = if prop == "max-width" {
                    PropertyId::MaxWidth
                } else {
                    PropertyId::MaxHeight
                };
                set_winner(winners, target, priority, CascadedValue::Length(l));
            }
        }
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
            if let Some(len) = parse_length(val, true) {
                let target = match prop {
                    "margin-top" => PropertyId::MarginTop,
                    "margin-right" => PropertyId::MarginRight,
                    "margin-bottom" => PropertyId::MarginBottom,
                    _ => PropertyId::MarginLeft,
                };
                set_winner(winners, target, priority, CascadedValue::Length(len));
            }
        }
        "margin" => {
            if let Some([t, r, b, l]) = parse_four_sides(val, |tok| parse_length(tok, true)) {
                set_winner(
                    winners,
                    PropertyId::MarginTop,
                    priority,
                    CascadedValue::Length(t),
                );
                set_winner(
                    winners,
                    PropertyId::MarginRight,
                    priority,
                    CascadedValue::Length(r),
                );
                set_winner(
                    winners,
                    PropertyId::MarginBottom,
                    priority,
                    CascadedValue::Length(b),
                );
                set_winner(
                    winners,
                    PropertyId::MarginLeft,
                    priority,
                    CascadedValue::Length(l),
                );
            }
        }
        "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
            if let Some(len) = parse_padding_length(val) {
                let target = match prop {
                    "padding-top" => PropertyId::PaddingTop,
                    "padding-right" => PropertyId::PaddingRight,
                    "padding-bottom" => PropertyId::PaddingBottom,
                    _ => PropertyId::PaddingLeft,
                };
                set_winner(winners, target, priority, CascadedValue::Length(len));
            }
        }
        "padding" => {
            if let Some([t, r, b, l]) = parse_four_sides(val, parse_padding_length) {
                set_winner(
                    winners,
                    PropertyId::PaddingTop,
                    priority,
                    CascadedValue::Length(t),
                );
                set_winner(
                    winners,
                    PropertyId::PaddingRight,
                    priority,
                    CascadedValue::Length(r),
                );
                set_winner(
                    winners,
                    PropertyId::PaddingBottom,
                    priority,
                    CascadedValue::Length(b),
                );
                set_winner(
                    winners,
                    PropertyId::PaddingLeft,
                    priority,
                    CascadedValue::Length(l),
                );
            }
        }
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width" => {
            if let Some(len) = parse_border_width_token(val) {
                let target = match prop {
                    "border-top-width" => PropertyId::BorderTopWidth,
                    "border-right-width" => PropertyId::BorderRightWidth,
                    "border-bottom-width" => PropertyId::BorderBottomWidth,
                    _ => PropertyId::BorderLeftWidth,
                };
                set_winner(winners, target, priority, CascadedValue::Length(len));
            }
        }
        "outline" | "outline-style" | "outline-color" | "outline-width" | "outline-offset" => {
            if outline::apply(prop, &lower, priority, winners).is_none() {
                warnings::unsupported(
                    "CSS_OUTLINE_UNSUPPORTED",
                    match prop {
                        "outline-width" => {
                            "outline-width requires a nonnegative length or width keyword"
                        }
                        "outline-color" => "Unsupported outline-color",
                        "outline-offset" => "outline-offset requires a length without percentages",
                        "outline-style" => "outline-style expects solid, auto or none",
                        _ => "outline expects at most one supported width, style and color",
                    },
                );
            }
        }
        "border-width" => {
            if let Some(sides) = parse_four_sides(val, parse_border_width_token) {
                let props = [
                    PropertyId::BorderTopWidth,
                    PropertyId::BorderRightWidth,
                    PropertyId::BorderBottomWidth,
                    PropertyId::BorderLeftWidth,
                ];
                for (target, side_len) in props.into_iter().zip(sides) {
                    set_winner(winners, target, priority, CascadedValue::Length(side_len));
                }
            }
        }
        "border-top-style" | "border-right-style" | "border-bottom-style" | "border-left-style" => {
            if let Some(st) = parse_border_style_token(val) {
                let target = match prop {
                    "border-top-style" => PropertyId::BorderTopStyle,
                    "border-right-style" => PropertyId::BorderRightStyle,
                    "border-bottom-style" => PropertyId::BorderBottomStyle,
                    _ => PropertyId::BorderLeftStyle,
                };
                set_winner(winners, target, priority, CascadedValue::BorderStyle(st));
            }
        }
        "border-style" => {
            if let Some(sides) = parse_four_sides(val, parse_border_style_token) {
                let props = [
                    PropertyId::BorderTopStyle,
                    PropertyId::BorderRightStyle,
                    PropertyId::BorderBottomStyle,
                    PropertyId::BorderLeftStyle,
                ];
                for (target, side_style) in props.into_iter().zip(sides) {
                    set_winner(
                        winners,
                        target,
                        priority,
                        CascadedValue::BorderStyle(side_style),
                    );
                }
            }
        }
        "border-top-color" | "border-right-color" | "border-bottom-color" | "border-left-color" => {
            if let (Some(c), Some(side)) = (parse_color(val), border_side_index(prop)) {
                set_winner(
                    winners,
                    BORDER_COLOR_PROPS[side],
                    priority,
                    CascadedValue::Color(c),
                );
            }
        }
        "border-color" => {
            if let Some(colors) = parse_four_sides(val, parse_color) {
                for (id, c) in BORDER_COLOR_PROPS.into_iter().zip(colors) {
                    set_winner(winners, id, priority, CascadedValue::Color(c));
                }
            }
        }
        "border" => apply_border_shorthand(val, priority, winners, None),
        "border-top" => apply_border_shorthand(val, priority, winners, Some(0)),
        "border-right" => apply_border_shorthand(val, priority, winners, Some(1)),
        "border-bottom" => apply_border_shorthand(val, priority, winners, Some(2)),
        "border-left" => apply_border_shorthand(val, priority, winners, Some(3)),
        "border-top-left-radius"
        | "border-top-right-radius"
        | "border-bottom-right-radius"
        | "border-bottom-left-radius" => {
            let first = split_top_level_whitespace(val.split('/').next().unwrap_or(val));
            if let Some(value) = first.first().and_then(|v| parse_radius_value(v)) {
                let target = match prop {
                    "border-top-left-radius" => PropertyId::BorderTopLeftRadius,
                    "border-top-right-radius" => PropertyId::BorderTopRightRadius,
                    "border-bottom-right-radius" => PropertyId::BorderBottomRightRadius,
                    _ => PropertyId::BorderBottomLeftRadius,
                };
                set_winner(winners, target, priority, value);
            }
        }
        "border-radius" => {
            let horiz = val.split('/').next().unwrap_or(val).trim();
            if let Some(corners) = parse_four_sides(horiz, parse_radius_value) {
                for (id, value) in RADIUS_PROPS.into_iter().zip(corners) {
                    set_winner(winners, id, priority, value);
                }
            }
        }
        "background-color" => {
            if let Some(c) = parse_color(val) {
                set_winner(
                    winners,
                    PropertyId::BackgroundColor,
                    priority,
                    CascadedValue::Color(c),
                );
            }
        }
        "background-image" => {
            background::apply_background_image(val, priority, cascade_winners, limits);
        }
        "background-size" | "background-position" | "background-repeat" => {
            cascade_winners.background_tile.apply(prop, val, priority);
        }
        "mask-size"
        | "mask-position"
        | "mask-repeat"
        | "-webkit-mask-size"
        | "-webkit-mask-position"
        | "-webkit-mask-repeat" => {
            cascade_winners.mask_tile.apply(prop, val, priority);
        }
        "mask-image" | "-webkit-mask-image" => {
            let mask = if val.eq_ignore_ascii_case("none") {
                ImageSource::None
            } else if val.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("url("))
                && find_matching_paren(val, 3) == Some(val.len() - 1)
            {
                let Some(url) = crate::parser::extract_first_css_url(val) else {
                    return;
                };
                ImageSource::Url(url.into())
            } else {
                warnings::unsupported(
                    "CSS_MASK_UNSUPPORTED",
                    "mask-image requires a single URL or none",
                );
                return;
            };
            set_slot_winner(&mut cascade_winners.mask_image, priority, mask);
        }
        "background" => background::apply_background(val, priority, cascade_winners, limits),
        "color" => {
            if let Some(c) = parse_color(val) {
                set_winner(
                    winners,
                    PropertyId::Color,
                    priority,
                    CascadedValue::Color(c),
                );
            }
        }
        "opacity" => {
            if let Some(pct_str) = lower.strip_suffix('%') {
                if let Some(pct) = parse_f32_finite(pct_str) {
                    set_winner(
                        winners,
                        PropertyId::Opacity,
                        priority,
                        CascadedValue::Percent(pct),
                    );
                }
            } else if let Some(num) = parse_f32_finite(&lower) {
                set_winner(
                    winners,
                    PropertyId::Opacity,
                    priority,
                    CascadedValue::Number(num),
                );
            }
        }
        "vertical-align" => {
            let align = match lower.as_str() {
                "baseline" => VerticalAlign::Baseline,
                "top" => VerticalAlign::Top,
                "middle" => VerticalAlign::Middle,
                "bottom" => VerticalAlign::Bottom,
                "text-top" => VerticalAlign::TextTop,
                "text-bottom" => VerticalAlign::TextBottom,
                "sub" => VerticalAlign::Sub,
                "super" => VerticalAlign::Super,
                _ => {
                    if let Some(length) = parse_length(&lower, false) {
                        set_winner(
                            winners,
                            PropertyId::VerticalAlign,
                            priority,
                            CascadedValue::VerticalShift(length),
                        );
                        return;
                    }
                    warnings::unsupported(
                        "CSS_VERTICAL_ALIGN_UNSUPPORTED",
                        "vertical-align expects an alignment keyword, length or percentage",
                    );
                    return;
                }
            };
            set_winner(
                winners,
                PropertyId::VerticalAlign,
                priority,
                CascadedValue::VerticalAlign(align),
            );
        }
        "filter" => {
            let value = if matches!(lower.as_str(), "none" | "blur()") {
                Some(CascadedValue::Initial)
            } else {
                lower
                    .strip_prefix("blur(")
                    .and_then(|s| s.strip_suffix(')'))
                    .and_then(|s| parse_non_negative_px_length(s.trim()))
                    .map(CascadedValue::Length)
            };
            if let Some(value) = value {
                set_winner(winners, PropertyId::FilterBlur, priority, value);
            } else {
                warnings::unsupported(
                    "CSS_FILTER_UNSUPPORTED",
                    "invalid or unsupported CSS filter",
                );
            }
        }
        "-webkit-line-clamp"
        | "-webkit-box-orient"
        | "-webkit-text-fill-color"
        | "background-clip"
        | "-webkit-background-clip" => {
            compat::apply(prop, &lower, priority, cascade_winners);
        }
        "text-overflow" => {
            let ellipsis = match lower.as_str() {
                "clip" => false,
                "ellipsis" => true,
                _ => {
                    warnings::unsupported(
                        "CSS_TEXT_OVERFLOW_UNSUPPORTED",
                        "text-overflow expects clip or ellipsis",
                    );
                    return;
                }
            };
            set_winner(
                winners,
                PropertyId::TextOverflow,
                priority,
                CascadedValue::TextOverflow(ellipsis),
            );
        }
        "overflow" | "overflow-x" | "overflow-y" => {
            if let Some(ov) = parse_overflow_value(&lower) {
                set_winner(
                    winners,
                    PropertyId::Overflow,
                    priority,
                    CascadedValue::Overflow(ov),
                );
            }
        }
        "appearance" => {
            set_winner(
                winners,
                PropertyId::Appearance,
                priority,
                CascadedValue::Appearance(lower == "none"),
            );
        }
        "container-type" => {
            if let Some(kind) = ContainerType::parse(val) {
                set_winner(
                    winners,
                    PropertyId::ContainerType,
                    priority,
                    CascadedValue::ContainerType(kind),
                );
            }
        }
        "container-name" => {
            if let Some(names) = ContainerNames::parse(val) {
                set_winner(
                    winners,
                    PropertyId::ContainerName,
                    priority,
                    CascadedValue::ContainerName(names),
                );
            }
        }
        "container" => {
            // `<name> [/ <type>]`, or `none`.
            let (names, kind) = match val.split_once('/') {
                Some((names, kind)) => (names, ContainerType::parse(kind)),
                None => (val, Some(ContainerType::Normal)),
            };
            if let (Some(names), Some(kind)) = (ContainerNames::parse(names), kind) {
                set_winner(
                    winners,
                    PropertyId::ContainerName,
                    priority,
                    CascadedValue::ContainerName(names),
                );
                set_winner(
                    winners,
                    PropertyId::ContainerType,
                    priority,
                    CascadedValue::ContainerType(kind),
                );
            }
        }
        "aspect-ratio" => {
            if let Some(ratio) = AspectRatio::parse(val) {
                set_winner(
                    winners,
                    PropertyId::AspectRatio,
                    priority,
                    CascadedValue::AspectRatio(ratio),
                );
            }
        }
        "object-fit" => {
            if let Some(fit) = parse_object_fit(&lower) {
                set_winner(
                    winners,
                    PropertyId::ObjectFit,
                    priority,
                    CascadedValue::ObjectFit(fit),
                );
            }
        }
        "font-size" => apply_font_size(val, &lower, priority, winners),
        "line-height" => apply_line_height(val, &lower, priority, winners),
        "font-weight" => apply_font_weight(&lower, priority, winners),
        "font-style" => {
            if let Some(italic) = parse_font_style(&lower) {
                let value = CascadedValue::FontItalic(italic);
                set_winner(winners, PropertyId::FontStyle, priority, value);
            }
        }
        "font" => {
            if let Some(family) = apply_font_shorthand(val, priority, winners) {
                let family = FontFamilyValue::Family(family.to_owned());
                set_slot_winner(&mut cascade_winners.font_family, priority, family);
            }
        }
        "text-decoration"
        | "text-decoration-line"
        | "text-decoration-color"
        | "text-decoration-thickness"
        | "text-underline-offset" => {
            decoration::apply(prop, &lower, priority, cascade_winners);
        }
        "text-indent" => {
            if let Some(indent) = parse_text_indent(&lower) {
                set_winner(
                    winners,
                    PropertyId::TextIndent,
                    priority,
                    CascadedValue::TextIndent(indent),
                );
            } else {
                warnings::unsupported("CSS_TEXT_INDENT_UNSUPPORTED",
                    "text-indent expects one length or percentage and optional hanging and each-line modifiers",
                );
            }
        }
        "text-align" => {
            let parsed = match lower.as_str() {
                "left" | "start" => Some(TextAlign::Left),
                "center" => Some(TextAlign::Center),
                "right" | "end" => Some(TextAlign::Right),
                _ => None,
            };
            if let Some(ta) = parsed {
                set_winner(
                    winners,
                    PropertyId::TextAlign,
                    priority,
                    CascadedValue::TextAlign(ta),
                );
            }
        }
        "text-transform" => {
            let parsed = match lower.as_str() {
                "none" => Some(TextTransform::None),
                "uppercase" => Some(TextTransform::Uppercase),
                "lowercase" => Some(TextTransform::Lowercase),
                "capitalize" => Some(TextTransform::Capitalize),
                _ => None,
            };
            if let Some(tt) = parsed {
                set_winner(
                    winners,
                    PropertyId::TextTransform,
                    priority,
                    CascadedValue::TextTransform(tt),
                );
            }
        }
        "letter-spacing" | "word-spacing" => {
            let id = if prop == "letter-spacing" {
                PropertyId::LetterSpacing
            } else {
                PropertyId::WordSpacing
            };
            let value = if lower == "normal" {
                CascadedValue::Initial
            } else if let Some(length) =
                parse_length(val, false).filter(|v| v.resolve_px(1.0, 1.0).is_some())
            {
                CascadedValue::Length(length)
            } else {
                warnings::unsupported(
                    "CSS_TEXT_SPACING_UNSUPPORTED",
                    format!("{prop} expects normal or a length"),
                );
                return;
            };
            set_winner(winners, id, priority, value);
        }
        "list-style" | "list-style-type" | "list-style-position" | "list-style-image" => {
            if lists::apply(prop, val, priority, cascade_winners).is_none() {
                warnings::unsupported(
                    "CSS_LIST_STYLE_UNSUPPORTED",
                    "Unsupported list marker type, position or image",
                );
            }
        }
        "color-scheme" => {
            if let Some(scheme) = parse_color_scheme(&lower) {
                set_winner(
                    winners,
                    PropertyId::ColorScheme,
                    priority,
                    CascadedValue::ColorScheme(scheme),
                );
            }
        }
        "word-break" => {
            let policy = match lower.as_str() {
                "normal" => WordBreak::Normal,
                "break-all" => WordBreak::BreakAll,
                "keep-all" => WordBreak::KeepAll,
                "break-word" => WordBreak::BreakWord,
                _ => {
                    warnings::unsupported(
                        "CSS_WORD_BREAK_UNSUPPORTED",
                        "word-break supports normal, break-all, keep-all and break-word",
                    );
                    return;
                }
            };
            set_winner(
                winners,
                PropertyId::WordBreak,
                priority,
                CascadedValue::WordBreak(policy),
            );
        }
        "overflow-wrap" | "word-wrap" => {
            let wrap = match lower.as_str() {
                "normal" => OverflowWrap::Normal,
                "anywhere" => OverflowWrap::Anywhere,
                "break-word" => OverflowWrap::BreakWord,
                _ => {
                    warnings::unsupported(
                        "CSS_OVERFLOW_WRAP_UNSUPPORTED",
                        "overflow-wrap supports normal, anywhere and break-word",
                    );
                    return;
                }
            };
            set_winner(
                winners,
                PropertyId::OverflowWrap,
                priority,
                CascadedValue::OverflowWrap(wrap),
            );
        }
        "white-space" | "white-space-collapse" | "text-wrap-mode" => {
            let parsed = match (prop, lower.as_str()) {
                ("white-space", "normal") => Some(WhiteSpace::Normal),
                ("white-space", "nowrap") | ("text-wrap-mode", "nowrap") => {
                    Some(WhiteSpace::NoWrap)
                }
                ("white-space", "pre") => Some(WhiteSpace::Pre),
                ("white-space", "pre-wrap" | "break-spaces")
                | ("white-space-collapse", "preserve" | "break-spaces") => {
                    Some(WhiteSpace::PreWrap)
                }
                ("white-space", "pre-line") | ("white-space-collapse", "preserve-breaks") => {
                    Some(WhiteSpace::PreLine)
                }
                ("white-space-collapse", "collapse") | ("text-wrap-mode", "wrap") => {
                    Some(WhiteSpace::Normal)
                }
                _ => None,
            };
            if let Some(ws) = parsed {
                set_winner(
                    winners,
                    PropertyId::WhiteSpace,
                    priority,
                    CascadedValue::WhiteSpace(ws),
                );
            }
        }
        "flex-direction" => {
            let parsed = match lower.as_str() {
                "row" => Some(FlexDirection::Row),
                "row-reverse" => Some(FlexDirection::RowReverse),
                "column" => Some(FlexDirection::Column),
                "column-reverse" => Some(FlexDirection::ColumnReverse),
                _ => None,
            };
            if let Some(fd) = parsed {
                set_winner(
                    winners,
                    PropertyId::FlexDirection,
                    priority,
                    CascadedValue::FlexDirection(fd),
                );
            }
        }
        "flex-wrap" => {
            let parsed = match lower.as_str() {
                "nowrap" => Some(FlexWrap::NoWrap),
                "wrap" => Some(FlexWrap::Wrap),
                "wrap-reverse" => Some(FlexWrap::WrapReverse),
                _ => None,
            };
            if let Some(fw) = parsed {
                set_winner(
                    winners,
                    PropertyId::FlexWrap,
                    priority,
                    CascadedValue::FlexWrap(fw),
                );
            }
        }
        "align-items"
        | "justify-items"
        | "align-self"
        | "justify-self"
        | "justify-content"
        | "place-items"
        | "place-self"
        | "place-content"
        | "order"
        | "align-content"
        | "grid"
        | "grid-template"
        | "grid-template-columns"
        | "grid-template-rows"
        | "grid-template-areas"
        | "grid-auto-columns"
        | "grid-auto-rows"
        | "grid-auto-flow"
        | "grid-area"
        | "grid-column"
        | "grid-column-start"
        | "grid-column-end"
        | "grid-row"
        | "grid-row-start"
        | "grid-row-end" => {
            placement::apply(
                prop,
                val,
                limits,
                grid_limit_logged,
                priority,
                cascade_winners,
            );
        }
        "row-gap" | "column-gap" => {
            let len = if lower == "normal" {
                Some(CssLength::Px(0.0))
            } else {
                parse_non_negative_px_length(val)
            };
            if let Some(l) = len {
                let target = if prop == "row-gap" {
                    PropertyId::RowGap
                } else {
                    PropertyId::ColumnGap
                };
                set_winner(winners, target, priority, CascadedValue::Length(l));
            }
        }
        "gap" => apply_gap_shorthand(val, priority, winners),
        "flex-grow" => {
            if let Some(num) = parse_non_negative_number(val) {
                set_winner(
                    winners,
                    PropertyId::FlexGrow,
                    priority,
                    CascadedValue::Number(num),
                );
            }
        }
        "flex-shrink" => {
            if let Some(num) = parse_non_negative_number(val) {
                set_winner(
                    winners,
                    PropertyId::FlexShrink,
                    priority,
                    CascadedValue::Number(num),
                );
            }
        }
        "flex-basis" => {
            let len = if lower == "content" {
                Some(CssLength::Auto)
            } else {
                parse_non_negative_length(val, true)
            };
            if let Some(l) = len {
                set_winner(
                    winners,
                    PropertyId::FlexBasis,
                    priority,
                    CascadedValue::Length(l),
                );
            }
        }
        "flex" => apply_flex_shorthand(val, &lower, priority, winners),
        "clip" | "clip-path" | "-webkit-clip-path" => {
            clipping::apply(cascade_winners, prop, &lower, priority)
        }
        "position" => {
            let parsed = match lower.as_str() {
                "static" => Some(Position::Static),
                "relative" => Some(Position::Relative),
                "absolute" => Some(Position::Absolute),
                "fixed" => Some(Position::Fixed),
                "sticky" => Some(Position::Sticky),
                _ => None,
            };
            if let Some(pos) = parsed {
                set_winner(
                    winners,
                    PropertyId::Position,
                    priority,
                    CascadedValue::Position(pos),
                );
            }
        }
        "top" | "right" | "bottom" | "left" => {
            if let Some(len) = parse_length(val, true) {
                let target = match prop {
                    "top" => PropertyId::Top,
                    "right" => PropertyId::Right,
                    "bottom" => PropertyId::Bottom,
                    _ => PropertyId::Left,
                };
                set_winner(winners, target, priority, CascadedValue::Length(len));
            }
        }
        "inset" => {
            if let Some([t, r, b, l]) = parse_four_sides(val, |tok| parse_length(tok, true)) {
                set_winner(winners, PropertyId::Top, priority, CascadedValue::Length(t));
                set_winner(
                    winners,
                    PropertyId::Right,
                    priority,
                    CascadedValue::Length(r),
                );
                set_winner(
                    winners,
                    PropertyId::Bottom,
                    priority,
                    CascadedValue::Length(b),
                );
                set_winner(
                    winners,
                    PropertyId::Left,
                    priority,
                    CascadedValue::Length(l),
                );
            }
        }
        "z-index" => {
            if let Some(z) = parse_z_index(val) {
                set_winner(
                    winners,
                    PropertyId::ZIndex,
                    priority,
                    CascadedValue::ZIndex(z),
                );
            }
        }
        "isolation" => {
            let isolated = match lower.as_str() {
                "auto" => false,
                "isolate" => true,
                _ => {
                    warnings::unsupported(
                        "CSS_ISOLATION_UNSUPPORTED",
                        "isolation supports auto and isolate",
                    );
                    return;
                }
            };
            set_winner(
                winners,
                PropertyId::Isolation,
                priority,
                CascadedValue::Isolation(isolated),
            );
        }
        "border-collapse" => {}
        "transform" => {
            if let Some(ops) = parse_transform(val) {
                set_slot_winner(
                    &mut cascade_winners.transform,
                    priority,
                    TransformValue::Ops(ops),
                );
            }
        }
        "translate" | "rotate" | "scale" => {
            if let Some(property) = IndividualTransform::from_property(prop) {
                if let Some(ops) = parse_individual_transform(property, val) {
                    set_slot_winner(
                        &mut cascade_winners.individual_transforms[property as usize],
                        priority,
                        TransformValue::Ops(ops),
                    );
                }
            }
        }
        "transform-origin" => {
            if let Some((x, y)) = parse_transform_origin(val) {
                set_slot_winner(
                    &mut cascade_winners.transform_origin,
                    priority,
                    TransformOriginValue::At(x, y),
                );
            }
        }
        "transition" => {
            if let Some(specs) = parse_transition_shorthand(val) {
                if specs.is_empty() {
                    set_slot_winner(
                        &mut cascade_winners.transition_property,
                        priority,
                        TransitionPropertyValue::None,
                    );
                    set_slot_winner(
                        &mut cascade_winners.transition_duration,
                        priority,
                        TransitionDurationValue::Initial,
                    );
                } else {
                    let props = specs.iter().map(|s| s.property.clone()).collect();
                    let durs = specs.iter().map(|s| s.duration_ms).collect();
                    set_slot_winner(
                        &mut cascade_winners.transition_property,
                        priority,
                        TransitionPropertyValue::Properties(props),
                    );
                    set_slot_winner(
                        &mut cascade_winners.transition_duration,
                        priority,
                        TransitionDurationValue::Durations(durs),
                    );
                }
            }
        }
        "transition-property" => {
            if let Some(prop_opt) = parse_transition_property_list(val) {
                let value = match prop_opt {
                    Some(props) => TransitionPropertyValue::Properties(props),
                    None => TransitionPropertyValue::None,
                };
                set_slot_winner(&mut cascade_winners.transition_property, priority, value);
            }
        }
        "transition-duration" => {
            if let Some(durs) = parse_transition_duration_list(val) {
                set_slot_winner(
                    &mut cascade_winners.transition_duration,
                    priority,
                    TransitionDurationValue::Durations(durs),
                );
            }
        }
        "box-shadow" => {
            if let Some(parsed) = parse_box_shadow(val) {
                let value = match parsed {
                    Some(shadow) => BoxShadowValue::Shadow(shadow),
                    None => BoxShadowValue::None,
                };
                set_slot_winner(&mut cascade_winners.box_shadow, priority, value);
            }
        }
        "text-shadow" => {
            if let Some(parsed) = parse_text_shadow(val) {
                let value = match parsed {
                    Some(shadow) => TextShadowValue::Shadow(shadow),
                    None => TextShadowValue::None,
                };
                set_slot_winner(&mut cascade_winners.text_shadow, priority, value);
            }
        }
        "animation" => {
            if let Some(specs) = parse_animation_shorthand(val) {
                if specs.is_empty() {
                    set_slot_winner(
                        &mut cascade_winners.animation_name,
                        priority,
                        AnimationNameValue::None,
                    );
                    set_slot_winner(
                        &mut cascade_winners.animation_duration,
                        priority,
                        AnimationDurationValue::Initial,
                    );
                    set_slot_winner(
                        &mut cascade_winners.animation_iteration_count,
                        priority,
                        AnimationIterationCountValue::Initial,
                    );
                    set_slot_winner(
                        &mut cascade_winners.animation_direction,
                        priority,
                        AnimationDirectionValue::Initial,
                    );
                } else {
                    let names = specs.iter().map(|s| s.name.clone()).collect();
                    let durs = specs.iter().map(|s| s.duration_ms).collect();
                    let counts = specs.iter().map(|s| s.iteration_count).collect();
                    let dirs = specs.iter().map(|s| s.direction).collect();
                    set_slot_winner(
                        &mut cascade_winners.animation_name,
                        priority,
                        AnimationNameValue::Names(names),
                    );
                    set_slot_winner(
                        &mut cascade_winners.animation_duration,
                        priority,
                        AnimationDurationValue::Durations(durs),
                    );
                    set_slot_winner(
                        &mut cascade_winners.animation_iteration_count,
                        priority,
                        AnimationIterationCountValue::Counts(counts),
                    );
                    set_slot_winner(
                        &mut cascade_winners.animation_direction,
                        priority,
                        AnimationDirectionValue::Directions(dirs),
                    );
                }
            }
        }
        "animation-name" => {
            if let Some(names) = parse_animation_name_list(val) {
                let value = if names.iter().all(|n| n.eq_ignore_ascii_case("none")) {
                    AnimationNameValue::None
                } else {
                    AnimationNameValue::Names(names)
                };
                set_slot_winner(&mut cascade_winners.animation_name, priority, value);
            }
        }
        "animation-duration" => {
            if let Some(durs) = parse_animation_duration_list(val) {
                set_slot_winner(
                    &mut cascade_winners.animation_duration,
                    priority,
                    AnimationDurationValue::Durations(durs),
                );
            }
        }
        "animation-iteration-count" => {
            if let Some(counts) = parse_animation_iteration_count_list(val) {
                set_slot_winner(
                    &mut cascade_winners.animation_iteration_count,
                    priority,
                    AnimationIterationCountValue::Counts(counts),
                );
            }
        }
        "animation-direction" => {
            if let Some(dirs) = parse_animation_direction_list(val) {
                set_slot_winner(
                    &mut cascade_winners.animation_direction,
                    priority,
                    AnimationDirectionValue::Directions(dirs),
                );
            }
        }
        "font-family" => {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                set_slot_winner(
                    &mut cascade_winners.font_family,
                    priority,
                    FontFamilyValue::Family(trimmed.to_string()),
                );
            }
        }
        "content" => {
            if let Some(parsed) = parse_css_content_value(val) {
                set_slot_winner(&mut cascade_winners.content, priority, parsed);
            }
        }
        other => match svg_property(other) {
            Some(name) => cascade_winners.set_svg(priority, name, val),
            None if crate::parser::is_known_property(other) => {}
            None => record_unknown_property(other, Some(unknown_props_seen)),
        },
    }
}

fn parse_css_content_value(val: &str) -> Option<ContentValue> {
    let t = val.trim();
    if t.eq_ignore_ascii_case("none") || t.eq_ignore_ascii_case("normal") {
        return Some(ContentValue::None);
    }
    if t.starts_with(['"', '\'']) {
        return content::decode(t).map(ContentValue::Text);
    }
    None
}

fn is_inherited_property(prop: &str) -> bool {
    matches!(
        prop,
        "color"
            | "font-size"
            | "line-height"
            | "font-weight"
            | "font-style"
            | "font"
            | "font-family"
            | "text-align"
            | "text-indent"
            | "text-shadow"
            | "-webkit-text-fill-color"
            | "text-underline-offset"
            | "letter-spacing"
            | "word-spacing"
            | "overflow-wrap"
            | "word-wrap"
            | "list-style"
            | "list-style-image"
            | "list-style-type"
            | "list-style-position"
            | "word-break"
            | "color-scheme"
            | "visibility"
            | "pointer-events"
    ) || (svg_property(prop).is_some() && !prop.starts_with("stop-"))
}

fn apply_keyword_to_property(
    prop: &str,
    kw: CascadedValue,
    priority: Priority,
    cascade_winners: &mut CascadeWinners,
) {
    let inherit = matches!(kw, CascadedValue::Inherit);
    if matches!(prop, "background" | "background-image") {
        set_slot_winner(
            &mut cascade_winners.background_url,
            priority,
            if inherit {
                ImageSource::Inherit
            } else {
                ImageSource::None
            },
        );
    }
    if prop == "background"
        || matches!(
            prop,
            "background-size" | "background-position" | "background-repeat"
        )
    {
        cascade_winners
            .background_tile
            .reset(prop, priority, inherit);
        if prop != "background" {
            return;
        }
    }
    if matches!(
        prop.strip_prefix("-webkit-").unwrap_or(prop),
        "mask-size" | "mask-position" | "mask-repeat"
    ) {
        cascade_winners.mask_tile.reset(prop, priority, inherit);
        return;
    }
    let winners = &mut cascade_winners.props;
    match prop {
        "display" => set_winner(winners, PropertyId::Display, priority, kw),
        "pointer-events" => set_winner(winners, PropertyId::PointerEvents, priority, kw),
        "visibility" => set_winner(winners, PropertyId::Visibility, priority, kw),
        "float" => set_winner(winners, PropertyId::Float, priority, kw),
        "clear" => set_winner(winners, PropertyId::Clear, priority, kw),
        "aspect-ratio" => set_winner(winners, PropertyId::AspectRatio, priority, kw),
        "container-type" => set_winner(winners, PropertyId::ContainerType, priority, kw),
        "container-name" => set_winner(winners, PropertyId::ContainerName, priority, kw),
        "container" => {
            set_winner(winners, PropertyId::ContainerType, priority, kw);
            set_winner(winners, PropertyId::ContainerName, priority, kw);
        }
        "box-sizing" => set_winner(winners, PropertyId::BoxSizing, priority, kw),
        "width" => set_winner(winners, PropertyId::Width, priority, kw),
        "height" => set_winner(winners, PropertyId::Height, priority, kw),
        "min-width" => set_winner(winners, PropertyId::MinWidth, priority, kw),
        "min-height" => set_winner(winners, PropertyId::MinHeight, priority, kw),
        "max-width" => set_winner(winners, PropertyId::MaxWidth, priority, kw),
        "max-height" => set_winner(winners, PropertyId::MaxHeight, priority, kw),
        "margin-top" => set_winner(winners, PropertyId::MarginTop, priority, kw),
        "margin-right" => set_winner(winners, PropertyId::MarginRight, priority, kw),
        "margin-bottom" => set_winner(winners, PropertyId::MarginBottom, priority, kw),
        "margin-left" => set_winner(winners, PropertyId::MarginLeft, priority, kw),
        "margin" => {
            for p in [
                PropertyId::MarginTop,
                PropertyId::MarginRight,
                PropertyId::MarginBottom,
                PropertyId::MarginLeft,
            ] {
                set_winner(winners, p, priority, kw);
            }
        }
        "padding-top" => set_winner(winners, PropertyId::PaddingTop, priority, kw),
        "padding-right" => set_winner(winners, PropertyId::PaddingRight, priority, kw),
        "padding-bottom" => set_winner(winners, PropertyId::PaddingBottom, priority, kw),
        "padding-left" => set_winner(winners, PropertyId::PaddingLeft, priority, kw),
        "padding" => {
            for p in [
                PropertyId::PaddingTop,
                PropertyId::PaddingRight,
                PropertyId::PaddingBottom,
                PropertyId::PaddingLeft,
            ] {
                set_winner(winners, p, priority, kw);
            }
        }
        "border-top-width" => set_winner(winners, PropertyId::BorderTopWidth, priority, kw),
        "border-right-width" => set_winner(winners, PropertyId::BorderRightWidth, priority, kw),
        "border-bottom-width" => set_winner(winners, PropertyId::BorderBottomWidth, priority, kw),
        "border-left-width" => set_winner(winners, PropertyId::BorderLeftWidth, priority, kw),
        "border-width" => {
            for p in [
                PropertyId::BorderTopWidth,
                PropertyId::BorderRightWidth,
                PropertyId::BorderBottomWidth,
                PropertyId::BorderLeftWidth,
            ] {
                set_winner(winners, p, priority, kw);
            }
        }
        "border-top-style" => set_winner(winners, PropertyId::BorderTopStyle, priority, kw),
        "border-right-style" => set_winner(winners, PropertyId::BorderRightStyle, priority, kw),
        "border-bottom-style" => set_winner(winners, PropertyId::BorderBottomStyle, priority, kw),
        "border-left-style" => set_winner(winners, PropertyId::BorderLeftStyle, priority, kw),
        "border-style" => {
            for p in [
                PropertyId::BorderTopStyle,
                PropertyId::BorderRightStyle,
                PropertyId::BorderBottomStyle,
                PropertyId::BorderLeftStyle,
            ] {
                set_winner(winners, p, priority, kw);
            }
        }
        "outline" => {
            for id in [
                PropertyId::OutlineColor,
                PropertyId::OutlineStyle,
                PropertyId::OutlineWidth,
            ] {
                set_winner(winners, id, priority, kw);
            }
        }
        "outline-width" => set_winner(winners, PropertyId::OutlineWidth, priority, kw),
        "outline-offset" => set_winner(winners, PropertyId::OutlineOffset, priority, kw),
        "outline-color" => set_winner(winners, PropertyId::OutlineColor, priority, kw),
        "outline-style" => set_winner(winners, PropertyId::OutlineStyle, priority, kw),
        "border-color" => {
            for id in BORDER_COLOR_PROPS {
                set_winner(winners, id, priority, kw);
            }
        }
        "border-top-color" | "border-right-color" | "border-bottom-color" | "border-left-color" => {
            if let Some(side) = border_side_index(prop) {
                set_winner(winners, BORDER_COLOR_PROPS[side], priority, kw);
            }
        }
        "border" => {
            for p in [
                PropertyId::BorderTopWidth,
                PropertyId::BorderRightWidth,
                PropertyId::BorderBottomWidth,
                PropertyId::BorderLeftWidth,
                PropertyId::BorderTopStyle,
                PropertyId::BorderRightStyle,
                PropertyId::BorderBottomStyle,
                PropertyId::BorderLeftStyle,
                PropertyId::BorderTopColor,
                PropertyId::BorderRightColor,
                PropertyId::BorderBottomColor,
                PropertyId::BorderLeftColor,
            ] {
                set_winner(winners, p, priority, kw);
            }
        }
        "border-top" => {
            set_winner(winners, PropertyId::BorderTopWidth, priority, kw);
            set_winner(winners, PropertyId::BorderTopStyle, priority, kw);
            set_winner(winners, PropertyId::BorderTopColor, priority, kw);
        }
        "border-right" => {
            set_winner(winners, PropertyId::BorderRightWidth, priority, kw);
            set_winner(winners, PropertyId::BorderRightStyle, priority, kw);
            set_winner(winners, PropertyId::BorderRightColor, priority, kw);
        }
        "border-bottom" => {
            set_winner(winners, PropertyId::BorderBottomWidth, priority, kw);
            set_winner(winners, PropertyId::BorderBottomStyle, priority, kw);
            set_winner(winners, PropertyId::BorderBottomColor, priority, kw);
        }
        "border-left" => {
            set_winner(winners, PropertyId::BorderLeftWidth, priority, kw);
            set_winner(winners, PropertyId::BorderLeftStyle, priority, kw);
            set_winner(winners, PropertyId::BorderLeftColor, priority, kw);
        }
        "border-top-left-radius" => {
            set_winner(winners, PropertyId::BorderTopLeftRadius, priority, kw);
        }
        "border-top-right-radius" => {
            set_winner(winners, PropertyId::BorderTopRightRadius, priority, kw);
        }
        "border-bottom-right-radius" => {
            set_winner(winners, PropertyId::BorderBottomRightRadius, priority, kw);
        }
        "border-bottom-left-radius" => {
            set_winner(winners, PropertyId::BorderBottomLeftRadius, priority, kw);
        }
        "border-radius" => {
            for p in [
                PropertyId::BorderTopLeftRadius,
                PropertyId::BorderTopRightRadius,
                PropertyId::BorderBottomRightRadius,
                PropertyId::BorderBottomLeftRadius,
            ] {
                set_winner(winners, p, priority, kw);
            }
        }
        "background" => {
            set_winner(winners, PropertyId::BackgroundColor, priority, kw);
            set_winner(winners, PropertyId::BackgroundClip, priority, kw);
            let bg_grad = match kw {
                CascadedValue::Inherit => BackgroundGradientValue::Inherit,
                _ => BackgroundGradientValue::Initial,
            };
            set_background_gradient_winner(
                &mut cascade_winners.background_gradient,
                priority,
                bg_grad,
            );
        }
        "background-color" => {
            set_winner(winners, PropertyId::BackgroundColor, priority, kw);
        }
        "mask-image" | "-webkit-mask-image" => {
            let mask = if matches!(kw, CascadedValue::Inherit) {
                ImageSource::Inherit
            } else {
                ImageSource::None
            };
            set_slot_winner(&mut cascade_winners.mask_image, priority, mask);
        }
        "background-image" => {
            let bg_grad = match kw {
                CascadedValue::Inherit => BackgroundGradientValue::Inherit,
                _ => BackgroundGradientValue::Initial,
            };
            set_background_gradient_winner(
                &mut cascade_winners.background_gradient,
                priority,
                bg_grad,
            );
        }
        "color" => set_winner(winners, PropertyId::Color, priority, kw),
        "opacity" => set_winner(winners, PropertyId::Opacity, priority, kw),
        "filter" => set_winner(winners, PropertyId::FilterBlur, priority, kw),
        "vertical-align" => set_winner(winners, PropertyId::VerticalAlign, priority, kw),
        "text-overflow" => set_winner(winners, PropertyId::TextOverflow, priority, kw),
        "-webkit-line-clamp" => set_winner(winners, PropertyId::LineClamp, priority, kw),
        "-webkit-box-orient" => set_winner(winners, PropertyId::BoxOrient, priority, kw),
        "-webkit-text-fill-color" => {
            set_winner(winners, PropertyId::TextFillColor, priority, kw);
        }
        "background-clip" | "-webkit-background-clip" => {
            set_winner(winners, PropertyId::BackgroundClip, priority, kw);
        }
        "overflow" | "overflow-x" | "overflow-y" => {
            set_winner(winners, PropertyId::Overflow, priority, kw);
        }
        "appearance" => {
            set_winner(winners, PropertyId::Appearance, priority, kw);
        }
        "object-fit" => {
            set_winner(winners, PropertyId::ObjectFit, priority, kw);
        }
        "font-size" => set_winner(winners, PropertyId::FontSize, priority, kw),
        "line-height" => set_winner(winners, PropertyId::LineHeight, priority, kw),
        "font-weight" => set_winner(winners, PropertyId::FontWeight, priority, kw),
        "font-style" => set_winner(winners, PropertyId::FontStyle, priority, kw),
        "font" => {
            for property in [
                PropertyId::FontStyle,
                PropertyId::FontWeight,
                PropertyId::FontSize,
                PropertyId::LineHeight,
            ] {
                set_winner(winners, property, priority, kw);
            }
            let family = if matches!(kw, CascadedValue::Inherit) {
                FontFamilyValue::Inherit
            } else {
                FontFamilyValue::Initial
            };
            set_slot_winner(&mut cascade_winners.font_family, priority, family);
        }
        "text-decoration" => {
            set_winner(winners, PropertyId::DecorationLines, priority, kw);
            set_winner(winners, PropertyId::DecorationColor, priority, kw);
            set_winner(winners, PropertyId::DecorationThickness, priority, kw);
        }
        "text-decoration-thickness" => {
            set_winner(winners, PropertyId::DecorationThickness, priority, kw)
        }
        "text-underline-offset" => set_winner(winners, PropertyId::UnderlineOffset, priority, kw),
        "text-decoration-line" => set_winner(winners, PropertyId::DecorationLines, priority, kw),
        "text-decoration-color" => set_winner(winners, PropertyId::DecorationColor, priority, kw),
        "list-style" | "list-style-type" | "list-style-position" | "list-style-image" => {
            if matches!(prop, "list-style" | "list-style-image") {
                let image = if inherit {
                    ImageSource::Inherit
                } else {
                    ImageSource::None
                };
                set_slot_winner(&mut cascade_winners.list_image, priority, image);
            }
            if matches!(prop, "list-style" | "list-style-type") {
                set_winner(winners, PropertyId::ListStyleType, priority, kw);
            }
            if matches!(prop, "list-style" | "list-style-position") {
                set_winner(winners, PropertyId::ListStylePosition, priority, kw);
            }
        }
        "word-break" => set_winner(winners, PropertyId::WordBreak, priority, kw),
        "color-scheme" => set_winner(winners, PropertyId::ColorScheme, priority, kw),
        "overflow-wrap" | "word-wrap" => {
            set_winner(winners, PropertyId::OverflowWrap, priority, kw)
        }
        "letter-spacing" => set_winner(winners, PropertyId::LetterSpacing, priority, kw),
        "word-spacing" => set_winner(winners, PropertyId::WordSpacing, priority, kw),
        "text-indent" => set_winner(winners, PropertyId::TextIndent, priority, kw),
        "text-align" => set_winner(winners, PropertyId::TextAlign, priority, kw),
        "text-transform" => set_winner(winners, PropertyId::TextTransform, priority, kw),
        "white-space" | "white-space-collapse" | "text-wrap-mode" => {
            set_winner(winners, PropertyId::WhiteSpace, priority, kw);
        }
        "flex-direction" => set_winner(winners, PropertyId::FlexDirection, priority, kw),
        "flex-wrap" => set_winner(winners, PropertyId::FlexWrap, priority, kw),
        "align-items"
        | "justify-items"
        | "align-self"
        | "justify-self"
        | "justify-content"
        | "place-items"
        | "place-self"
        | "place-content"
        | "order"
        | "align-content"
        | "grid"
        | "grid-template"
        | "grid-template-columns"
        | "grid-template-rows"
        | "grid-template-areas"
        | "grid-auto-columns"
        | "grid-auto-rows"
        | "grid-auto-flow"
        | "grid-area"
        | "grid-column"
        | "grid-column-start"
        | "grid-column-end"
        | "grid-row"
        | "grid-row-start"
        | "grid-row-end" => {
            placement::apply_keyword(prop, kw, priority, cascade_winners);
        }
        "row-gap" => set_winner(winners, PropertyId::RowGap, priority, kw),
        "column-gap" => set_winner(winners, PropertyId::ColumnGap, priority, kw),
        "gap" => {
            set_winner(winners, PropertyId::RowGap, priority, kw);
            set_winner(winners, PropertyId::ColumnGap, priority, kw);
            set_winner(winners, PropertyId::GapSummary, priority, kw);
        }
        "flex-grow" => set_winner(winners, PropertyId::FlexGrow, priority, kw),
        "flex-shrink" => set_winner(winners, PropertyId::FlexShrink, priority, kw),
        "flex-basis" => set_winner(winners, PropertyId::FlexBasis, priority, kw),
        "flex" => {
            set_winner(winners, PropertyId::FlexGrow, priority, kw);
            set_winner(winners, PropertyId::FlexShrink, priority, kw);
            set_winner(winners, PropertyId::FlexBasis, priority, kw);
        }
        "clip" | "clip-path" | "-webkit-clip-path" => {
            clipping::reset(cascade_winners, prop, inherit, priority)
        }
        "position" => set_winner(winners, PropertyId::Position, priority, kw),
        "top" => set_winner(winners, PropertyId::Top, priority, kw),
        "right" => set_winner(winners, PropertyId::Right, priority, kw),
        "bottom" => set_winner(winners, PropertyId::Bottom, priority, kw),
        "left" => set_winner(winners, PropertyId::Left, priority, kw),
        "inset" => {
            for p in [
                PropertyId::Top,
                PropertyId::Right,
                PropertyId::Bottom,
                PropertyId::Left,
            ] {
                set_winner(winners, p, priority, kw);
            }
        }
        "z-index" => set_winner(winners, PropertyId::ZIndex, priority, kw),
        "isolation" => set_winner(winners, PropertyId::Isolation, priority, kw),
        "border-collapse" => {}
        "transform" | "translate" | "rotate" | "scale" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                TransformValue::Inherit
            } else {
                TransformValue::Initial
            };
            let slot = match IndividualTransform::from_property(prop) {
                Some(property) => &mut cascade_winners.individual_transforms[property as usize],
                None => &mut cascade_winners.transform,
            };
            set_slot_winner(slot, priority, val);
        }
        "transform-origin" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                TransformOriginValue::Inherit
            } else {
                TransformOriginValue::Initial
            };
            set_slot_winner(&mut cascade_winners.transform_origin, priority, val);
        }
        "transition" => {
            let (prop_val, dur_val) = if matches!(kw, CascadedValue::Inherit) {
                (
                    TransitionPropertyValue::Inherit,
                    TransitionDurationValue::Inherit,
                )
            } else {
                (
                    TransitionPropertyValue::Initial,
                    TransitionDurationValue::Initial,
                )
            };
            set_slot_winner(&mut cascade_winners.transition_property, priority, prop_val);
            set_slot_winner(&mut cascade_winners.transition_duration, priority, dur_val);
        }
        "transition-property" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                TransitionPropertyValue::Inherit
            } else {
                TransitionPropertyValue::Initial
            };
            set_slot_winner(&mut cascade_winners.transition_property, priority, val);
        }
        "transition-duration" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                TransitionDurationValue::Inherit
            } else {
                TransitionDurationValue::Initial
            };
            set_slot_winner(&mut cascade_winners.transition_duration, priority, val);
        }
        "box-shadow" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                BoxShadowValue::Inherit
            } else {
                BoxShadowValue::Initial
            };
            set_slot_winner(&mut cascade_winners.box_shadow, priority, val);
        }
        "text-shadow" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                TextShadowValue::Inherit
            } else {
                TextShadowValue::Initial
            };
            set_slot_winner(&mut cascade_winners.text_shadow, priority, val);
        }
        "animation" => {
            let (name_val, dur_val, count_val, dir_val) = if matches!(kw, CascadedValue::Inherit) {
                (
                    AnimationNameValue::Inherit,
                    AnimationDurationValue::Inherit,
                    AnimationIterationCountValue::Inherit,
                    AnimationDirectionValue::Inherit,
                )
            } else {
                (
                    AnimationNameValue::Initial,
                    AnimationDurationValue::Initial,
                    AnimationIterationCountValue::Initial,
                    AnimationDirectionValue::Initial,
                )
            };
            set_slot_winner(&mut cascade_winners.animation_name, priority, name_val);
            set_slot_winner(&mut cascade_winners.animation_duration, priority, dur_val);
            set_slot_winner(
                &mut cascade_winners.animation_iteration_count,
                priority,
                count_val,
            );
            set_slot_winner(&mut cascade_winners.animation_direction, priority, dir_val);
        }
        "animation-name" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                AnimationNameValue::Inherit
            } else {
                AnimationNameValue::Initial
            };
            set_slot_winner(&mut cascade_winners.animation_name, priority, val);
        }
        "animation-duration" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                AnimationDurationValue::Inherit
            } else {
                AnimationDurationValue::Initial
            };
            set_slot_winner(&mut cascade_winners.animation_duration, priority, val);
        }
        "animation-iteration-count" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                AnimationIterationCountValue::Inherit
            } else {
                AnimationIterationCountValue::Initial
            };
            set_slot_winner(
                &mut cascade_winners.animation_iteration_count,
                priority,
                val,
            );
        }
        "animation-direction" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                AnimationDirectionValue::Inherit
            } else {
                AnimationDirectionValue::Initial
            };
            set_slot_winner(&mut cascade_winners.animation_direction, priority, val);
        }
        "font-family" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                FontFamilyValue::Inherit
            } else {
                FontFamilyValue::Initial
            };
            set_slot_winner(&mut cascade_winners.font_family, priority, val);
        }
        "content" => {
            let val = if matches!(kw, CascadedValue::Inherit) {
                ContentValue::Inherit
            } else {
                ContentValue::Initial
            };
            set_slot_winner(&mut cascade_winners.content, priority, val);
        }
        _ => {
            if let Some(name) = svg_property(prop) {
                let value = match kw {
                    CascadedValue::Inherit => "inherit",
                    _ => "initial",
                };
                cascade_winners.set_svg(priority, name, value);
            }
        }
    }
}

fn parse_overflow_keyword(tok: &str) -> Option<Overflow> {
    match tok {
        "visible" => Some(Overflow::Visible),
        "hidden" | "clip" => Some(Overflow::Hidden),
        "scroll" => Some(Overflow::Scroll),
        "auto" => Some(Overflow::Auto),
        _ => None,
    }
}

fn parse_overflow_value(lower: &str) -> Option<Overflow> {
    if let Some(ov) = parse_overflow_keyword(lower) {
        return Some(ov);
    }
    let tokens = split_top_level_whitespace(lower);
    if tokens.len() == 2 {
        let first = parse_overflow_keyword(tokens[0])?;
        let _second = parse_overflow_keyword(tokens[1])?;
        Some(first)
    } else {
        None
    }
}

fn parse_z_index(input: &str) -> Option<i32> {
    let t = input.trim();
    if t.eq_ignore_ascii_case("auto") {
        return Some(0);
    }
    match t.parse::<i32>() {
        Ok(v) => Some(v),
        Err(err) => match err.kind() {
            std::num::IntErrorKind::PosOverflow => Some(i32::MAX),
            std::num::IntErrorKind::NegOverflow => Some(i32::MIN),
            _ => None,
        },
    }
}

fn parse_non_negative_number(input: &str) -> Option<f32> {
    let v = parse_f32_finite(input)?;
    if v >= 0.0 {
        Some(v)
    } else {
        None
    }
}

fn parse_text_indent(value: &str) -> Option<TextIndent<CssLength>> {
    let mut amount = None;
    let mut hanging = false;
    let mut each_line = false;
    for token in split_top_level_whitespace(value) {
        match token {
            "hanging" if !hanging => hanging = true,
            "each-line" if !each_line => each_line = true,
            _ if amount.is_none() => amount = Some(parse_length(token, false)?),
            _ => return None,
        }
    }
    Some(TextIndent {
        amount: amount?,
        hanging,
        each_line,
    })
}

fn parse_non_negative_length(input: &str, allow_auto: bool) -> Option<CssLength> {
    let len = parse_length(input, allow_auto)?;
    let valid = match len {
        CssLength::Auto | CssLength::MinContent | CssLength::MaxContent | CssLength::FitContent => {
            true
        }
        CssLength::Px(v) | CssLength::Em(v) | CssLength::Rem(v) | CssLength::Percent(v) => v >= 0.0,
        // Its sign is only known with the container: a negative one counts as zero.
        CssLength::Calc { percent, .. } if percent != 0.0 => true,
        CssLength::Calc { .. } => len.resolve_px(16.0, 16.0).is_some_and(|v| v >= 0.0),
        // A negative result counts as zero, like a negative `calc()`.
        CssLength::Bounded(_) => true,
    };
    if valid {
        Some(len)
    } else {
        None
    }
}

/// Corner radius slots in CSS order: top-left, top-right, bottom-right, bottom-left.
const RADIUS_PROPS: [PropertyId; 4] = [
    PropertyId::BorderTopLeftRadius,
    PropertyId::BorderTopRightRadius,
    PropertyId::BorderBottomRightRadius,
    PropertyId::BorderBottomLeftRadius,
];

/// A corner radius: a non-negative length or percentage of the box size.
fn parse_radius_value(input: &str) -> Option<CascadedValue> {
    if let Some(number) = input.trim().strip_suffix('%') {
        return parse_f32_finite(number)
            .filter(|p| *p >= 0.0)
            .map(CascadedValue::Percent);
    }
    parse_non_negative_px_length(input).map(CascadedValue::Length)
}

fn parse_non_negative_px_length(input: &str) -> Option<CssLength> {
    let len = parse_length(input, false)?;
    match len {
        CssLength::Px(v) | CssLength::Em(v) | CssLength::Rem(v) if v >= 0.0 => Some(len),
        CssLength::Calc { .. } if len.resolve_px(16.0, 16.0).is_some_and(|v| v >= 0.0) => Some(len),
        _ => None,
    }
}

/// A padding: a non-negative length or percentage, or a `calc()` that may mix them (layout
/// clamps its result at zero).
fn parse_padding_length(input: &str) -> Option<CssLength> {
    match parse_length(input, false)? {
        CssLength::Percent(p) if p >= 0.0 => Some(CssLength::Percent(p)),
        len @ CssLength::Calc { percent, .. } if percent != 0.0 => Some(len),
        // A negative result counts as zero when the padding is used.
        len @ CssLength::Bounded(_) => Some(len),
        _ => parse_non_negative_px_length(input),
    }
}

fn parse_border_width_token(input: &str) -> Option<CssLength> {
    match input.trim().to_ascii_lowercase().as_str() {
        "thin" => Some(CssLength::Px(1.0)),
        "medium" => Some(CssLength::Px(3.0)),
        "thick" => Some(CssLength::Px(5.0)),
        _ => parse_non_negative_px_length(input),
    }
}

fn parse_border_style_token(input: &str) -> Option<BorderStyleKind> {
    match input.trim().to_ascii_lowercase().as_str() {
        "none" | "hidden" => Some(BorderStyleKind::None),
        "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" => {
            Some(BorderStyleKind::Visible)
        }
        _ => None,
    }
}

fn parse_four_sides<T: Copy>(input: &str, parse_one: impl Fn(&str) -> Option<T>) -> Option<[T; 4]> {
    let tokens = split_top_level_whitespace(input);
    match tokens.len() {
        1 => {
            let a = parse_one(tokens[0])?;
            Some([a, a, a, a])
        }
        2 => {
            let a = parse_one(tokens[0])?;
            let b = parse_one(tokens[1])?;
            Some([a, b, a, b])
        }
        3 => {
            let a = parse_one(tokens[0])?;
            let b = parse_one(tokens[1])?;
            let c = parse_one(tokens[2])?;
            Some([a, b, c, b])
        }
        4 => {
            let a = parse_one(tokens[0])?;
            let b = parse_one(tokens[1])?;
            let c = parse_one(tokens[2])?;
            let d = parse_one(tokens[3])?;
            Some([a, b, c, d])
        }
        _ => None,
    }
}

fn apply_border_shorthand(
    val: &str,
    priority: Priority,
    winners: &mut Winners,
    side: Option<usize>,
) {
    let tokens = split_top_level_whitespace(val);
    if tokens.is_empty() || tokens.len() > 3 {
        return;
    }

    let mut width: Option<CssLength> = None;
    let mut style: Option<BorderStyleKind> = None;
    let mut color: Option<ColorValue> = None;

    for tok in tokens {
        if let Some(st) = parse_border_style_token(tok) {
            if style.is_some() {
                return;
            }
            style = Some(st);
        } else if let Some(w) = parse_border_width_token(tok) {
            if width.is_some() {
                return;
            }
            width = Some(w);
        } else if let Some(c) = parse_color(tok) {
            if color.is_some() {
                return;
            }
            color = Some(c);
        } else {
            return;
        }
    }

    let resolved_style = style.unwrap_or(BorderStyleKind::Visible);
    let resolved_width = match width {
        Some(w) => w,
        None => {
            if resolved_style == BorderStyleKind::None {
                CssLength::Px(0.0)
            } else {
                CssLength::Px(3.0)
            }
        }
    };
    let resolved_color = color.unwrap_or(ColorValue::CurrentColor);

    const WIDTH_PROPS: [PropertyId; 4] = [
        PropertyId::BorderTopWidth,
        PropertyId::BorderRightWidth,
        PropertyId::BorderBottomWidth,
        PropertyId::BorderLeftWidth,
    ];
    const STYLE_PROPS: [PropertyId; 4] = [
        PropertyId::BorderTopStyle,
        PropertyId::BorderRightStyle,
        PropertyId::BorderBottomStyle,
        PropertyId::BorderLeftStyle,
    ];

    match side {
        Some(idx) => {
            set_winner(
                winners,
                WIDTH_PROPS[idx],
                priority,
                CascadedValue::Length(resolved_width),
            );
            set_winner(
                winners,
                STYLE_PROPS[idx],
                priority,
                CascadedValue::BorderStyle(resolved_style),
            );
            set_winner(
                winners,
                BORDER_COLOR_PROPS[idx],
                priority,
                CascadedValue::Color(resolved_color),
            );
        }
        None => {
            for idx in 0..4 {
                set_winner(
                    winners,
                    WIDTH_PROPS[idx],
                    priority,
                    CascadedValue::Length(resolved_width),
                );
                set_winner(
                    winners,
                    STYLE_PROPS[idx],
                    priority,
                    CascadedValue::BorderStyle(resolved_style),
                );
                set_winner(
                    winners,
                    BORDER_COLOR_PROPS[idx],
                    priority,
                    CascadedValue::Color(resolved_color),
                );
            }
        }
    }
}

/// Border color slots in CSS side order: top, right, bottom, left.
const BORDER_COLOR_PROPS: [PropertyId; 4] = [
    PropertyId::BorderTopColor,
    PropertyId::BorderRightColor,
    PropertyId::BorderBottomColor,
    PropertyId::BorderLeftColor,
];

/// Side index (top, right, bottom, left) named by a `border-<side>-color` property.
fn border_side_index(name: &str) -> Option<usize> {
    match name {
        "border-top-color" => Some(0),
        "border-right-color" => Some(1),
        "border-bottom-color" => Some(2),
        "border-left-color" => Some(3),
        _ => None,
    }
}

/// Reads `color-scheme`: `normal` or a list of schemes, optionally with `only`.
/// The element uses the dark scheme when the list offers dark but not light.
fn parse_color_scheme(lower: &str) -> Option<ColorScheme> {
    if lower == "normal" {
        return Some(ColorScheme::Light);
    }
    let (mut light, mut dark, mut only, mut any) = (false, false, false, false);
    for word in lower.split_ascii_whitespace() {
        match word {
            "light" => light = true,
            "dark" => dark = true,
            "only" if !only => only = true,
            "normal" | "only" | "inherit" | "initial" | "unset" | "revert" | "default" => {
                return None
            }
            _ => {}
        }
        if word != "only" {
            any = true;
        }
    }
    any.then_some(if dark && !light {
        ColorScheme::Dark
    } else {
        ColorScheme::Light
    })
}

fn apply_font_size(val: &str, lower: &str, priority: Priority, winners: &mut Winners) {
    if let Some(value) = font_size_value(val, lower) {
        set_winner(winners, PropertyId::FontSize, priority, value);
    }
}

fn font_size_value(val: &str, lower: &str) -> Option<CascadedValue> {
    let keyword = match lower {
        "xx-small" => Some(CascadedValue::FontSizeKeyword(9.0)),
        "x-small" => Some(CascadedValue::FontSizeKeyword(10.0)),
        "small" => Some(CascadedValue::FontSizeKeyword(13.0)),
        "medium" => Some(CascadedValue::FontSizeKeyword(16.0)),
        "large" => Some(CascadedValue::FontSizeKeyword(18.0)),
        "x-large" => Some(CascadedValue::FontSizeKeyword(24.0)),
        "xx-large" => Some(CascadedValue::FontSizeKeyword(32.0)),
        "smaller" => Some(CascadedValue::FontSizeRelative(1.0 / 1.2)),
        "larger" => Some(CascadedValue::FontSizeRelative(1.2)),
        _ => None,
    };
    keyword.or_else(|| parse_non_negative_length(val, false).map(CascadedValue::Length))
}

fn apply_line_height(val: &str, lower: &str, priority: Priority, winners: &mut Winners) {
    if lower == "normal" {
        set_winner(
            winners,
            PropertyId::LineHeight,
            priority,
            CascadedValue::NormalKeyword,
        );
        return;
    }
    if let Some(num) = parse_non_negative_number(lower) {
        set_winner(
            winners,
            PropertyId::LineHeight,
            priority,
            CascadedValue::Number(num),
        );
        return;
    }
    if let Some(len) = parse_non_negative_length(val, false) {
        set_winner(
            winners,
            PropertyId::LineHeight,
            priority,
            CascadedValue::Length(len),
        );
    }
}

/// Whether a `font-style` value slants text; `None` when it is not one.
pub(crate) fn parse_font_style(lower: &str) -> Option<bool> {
    match lower.split_ascii_whitespace().next()? {
        "normal" => Some(false),
        "italic" | "oblique" => Some(true),
        _ => None,
    }
}

/// `font: [style || variant || weight || stretch]? size[/line-height]? family`. Everything
/// left out is reset. Returns the family list; a value of another shape (`font: caption`)
/// sets nothing.
fn apply_font_shorthand<'a>(
    val: &'a str,
    priority: Priority,
    winners: &mut Winners,
) -> Option<&'a str> {
    let (mut weight, mut italic) = ("normal".to_owned(), false);
    let mut rest = val.trim();
    let size = loop {
        let token = *split_top_level_whitespace(rest).first()?;
        rest = rest[token.len()..].trim_start();
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            "normal" | "small-caps" | "condensed" | "expanded" | "semi-condensed"
            | "semi-expanded" | "extra-condensed" | "extra-expanded" | "ultra-condensed"
            | "ultra-expanded" => {}
            "italic" | "oblique" => italic = true,
            "bold" | "bolder" | "lighter" => weight = lower,
            _ if lower.bytes().all(|b| b.is_ascii_digit()) => weight = lower,
            _ => break token,
        }
    };
    // Spaces may stand around the slash: `12px / 1.5 serif`.
    let (size, mut line_height) = match size.split_once('/') {
        Some((size, height)) => (size, Some(height)),
        None => (size, None),
    };
    if line_height.is_none() {
        if let Some(after) = rest.strip_prefix('/') {
            rest = after.trim_start();
            line_height = Some("");
        }
    }
    if line_height == Some("") {
        let height = *split_top_level_whitespace(rest).first()?;
        rest = rest[height.len()..].trim_start();
        line_height = Some(height);
    }
    if rest.is_empty() {
        return None;
    }
    let size = font_size_value(size, &size.to_ascii_lowercase())?;
    set_winner(winners, PropertyId::FontSize, priority, size);
    let height = line_height.unwrap_or("normal");
    apply_line_height(height, &height.to_ascii_lowercase(), priority, winners);
    apply_font_weight(&weight, priority, winners);
    let style = CascadedValue::FontItalic(italic);
    set_winner(winners, PropertyId::FontStyle, priority, style);
    Some(rest)
}

fn apply_font_weight(lower: &str, priority: Priority, winners: &mut Winners) {
    match lower {
        "normal" => set_winner(
            winners,
            PropertyId::FontWeight,
            priority,
            CascadedValue::FontWeight(400),
        ),
        "bold" => set_winner(
            winners,
            PropertyId::FontWeight,
            priority,
            CascadedValue::FontWeight(700),
        ),
        "bolder" => set_winner(
            winners,
            PropertyId::FontWeight,
            priority,
            CascadedValue::FontWeightRelative(1),
        ),
        "lighter" => set_winner(
            winners,
            PropertyId::FontWeight,
            priority,
            CascadedValue::FontWeightRelative(-1),
        ),
        _ => {
            if let Some(num) = parse_f32_finite(lower) {
                if (1.0..=1000.0).contains(&num) {
                    let rounded = num.round().clamp(1.0, 1000.0) as u16;
                    set_winner(
                        winners,
                        PropertyId::FontWeight,
                        priority,
                        CascadedValue::FontWeight(rounded),
                    );
                }
            }
        }
    }
}

fn apply_gap_shorthand(val: &str, priority: Priority, winners: &mut Winners) {
    let tokens = split_top_level_whitespace(val);
    let parse_gap_tok = |tok: &str| -> Option<CssLength> {
        if tok.eq_ignore_ascii_case("normal") {
            Some(CssLength::Px(0.0))
        } else {
            parse_non_negative_px_length(tok)
        }
    };

    match tokens.len() {
        1 => {
            let Some(a) = parse_gap_tok(tokens[0]) else {
                return;
            };
            set_winner(
                winners,
                PropertyId::RowGap,
                priority,
                CascadedValue::Length(a),
            );
            set_winner(
                winners,
                PropertyId::ColumnGap,
                priority,
                CascadedValue::Length(a),
            );
            set_winner(
                winners,
                PropertyId::GapSummary,
                priority,
                CascadedValue::Length(a),
            );
        }
        2 => {
            let (Some(row), Some(col)) = (parse_gap_tok(tokens[0]), parse_gap_tok(tokens[1]))
            else {
                return;
            };
            set_winner(
                winners,
                PropertyId::RowGap,
                priority,
                CascadedValue::Length(row),
            );
            set_winner(
                winners,
                PropertyId::ColumnGap,
                priority,
                CascadedValue::Length(col),
            );
            set_winner(
                winners,
                PropertyId::GapSummary,
                priority,
                CascadedValue::Length(row),
            );
        }
        _ => {}
    }
}

fn apply_flex_shorthand(val: &str, lower: &str, priority: Priority, winners: &mut Winners) {
    match lower {
        "none" => {
            set_winner(
                winners,
                PropertyId::FlexGrow,
                priority,
                CascadedValue::Number(0.0),
            );
            set_winner(
                winners,
                PropertyId::FlexShrink,
                priority,
                CascadedValue::Number(0.0),
            );
            set_winner(
                winners,
                PropertyId::FlexBasis,
                priority,
                CascadedValue::Length(CssLength::Auto),
            );
            return;
        }
        "auto" => {
            set_winner(
                winners,
                PropertyId::FlexGrow,
                priority,
                CascadedValue::Number(1.0),
            );
            set_winner(
                winners,
                PropertyId::FlexShrink,
                priority,
                CascadedValue::Number(1.0),
            );
            set_winner(
                winners,
                PropertyId::FlexBasis,
                priority,
                CascadedValue::Length(CssLength::Auto),
            );
            return;
        }
        "initial" => {
            set_winner(
                winners,
                PropertyId::FlexGrow,
                priority,
                CascadedValue::Number(0.0),
            );
            set_winner(
                winners,
                PropertyId::FlexShrink,
                priority,
                CascadedValue::Number(1.0),
            );
            set_winner(
                winners,
                PropertyId::FlexBasis,
                priority,
                CascadedValue::Length(CssLength::Auto),
            );
            return;
        }
        _ => {}
    }

    let tokens = split_top_level_whitespace(val);
    let parse_basis_tok = |tok: &str| -> Option<CssLength> {
        if tok.eq_ignore_ascii_case("content") {
            Some(CssLength::Auto)
        } else {
            parse_non_negative_length(tok, true)
        }
    };

    match tokens.len() {
        1 => {
            if let Some(grow) = parse_non_negative_number(tokens[0]) {
                set_winner(
                    winners,
                    PropertyId::FlexGrow,
                    priority,
                    CascadedValue::Number(grow),
                );
                set_winner(
                    winners,
                    PropertyId::FlexShrink,
                    priority,
                    CascadedValue::Number(1.0),
                );
                set_winner(
                    winners,
                    PropertyId::FlexBasis,
                    priority,
                    CascadedValue::Length(CssLength::Px(0.0)),
                );
            } else if let Some(basis) = parse_basis_tok(tokens[0]) {
                set_winner(
                    winners,
                    PropertyId::FlexGrow,
                    priority,
                    CascadedValue::Number(1.0),
                );
                set_winner(
                    winners,
                    PropertyId::FlexShrink,
                    priority,
                    CascadedValue::Number(1.0),
                );
                set_winner(
                    winners,
                    PropertyId::FlexBasis,
                    priority,
                    CascadedValue::Length(basis),
                );
            }
        }
        2 => {
            let Some(grow) = parse_non_negative_number(tokens[0]) else {
                return;
            };
            if let Some(shrink) = parse_non_negative_number(tokens[1]) {
                set_winner(
                    winners,
                    PropertyId::FlexGrow,
                    priority,
                    CascadedValue::Number(grow),
                );
                set_winner(
                    winners,
                    PropertyId::FlexShrink,
                    priority,
                    CascadedValue::Number(shrink),
                );
                set_winner(
                    winners,
                    PropertyId::FlexBasis,
                    priority,
                    CascadedValue::Length(CssLength::Px(0.0)),
                );
            } else if let Some(basis) = parse_basis_tok(tokens[1]) {
                set_winner(
                    winners,
                    PropertyId::FlexGrow,
                    priority,
                    CascadedValue::Number(grow),
                );
                set_winner(
                    winners,
                    PropertyId::FlexShrink,
                    priority,
                    CascadedValue::Number(1.0),
                );
                set_winner(
                    winners,
                    PropertyId::FlexBasis,
                    priority,
                    CascadedValue::Length(basis),
                );
            }
        }
        3 => {
            let (Some(grow), Some(shrink), Some(basis)) = (
                parse_non_negative_number(tokens[0]),
                parse_non_negative_number(tokens[1]),
                parse_basis_tok(tokens[2]),
            ) else {
                return;
            };
            set_winner(
                winners,
                PropertyId::FlexGrow,
                priority,
                CascadedValue::Number(grow),
            );
            set_winner(
                winners,
                PropertyId::FlexShrink,
                priority,
                CascadedValue::Number(shrink),
            );
            set_winner(
                winners,
                PropertyId::FlexBasis,
                priority,
                CascadedValue::Length(basis),
            );
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_stylesheet;
    use crate::selectors::test_dom::MockDom;
    use crate::{GridPlacement, GridTrackSize};
    use lumen_error::ScopedThreadLogDir;

    fn assert_approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-3,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn substituted_values_never_merge_with_their_neighbors() {
        let limits = ResourceLimits::strict_for_tests();
        let vars: HashMap<String, String> = [
            ("--w".to_owned(), "200px".to_owned()),
            ("--n".to_owned(), "1".to_owned()),
            ("--s".to_owned(), "solid".to_owned()),
        ]
        .into_iter()
        .collect();
        let resolve =
            |text: &str| resolve_css_var_str(text, &vars, &limits, 0, &mut false).unwrap();
        assert_eq!(resolve("var(--w)minmax(0,1fr)"), "200px minmax(0,1fr)");
        assert_eq!(resolve("1px var(--s)var(--s)"), "1px solid solid");
        assert_eq!(resolve("calc(var(--n)*2px)"), "calc(1*2px)");
        assert_eq!(resolve("rgb(var(--n),var(--n),0)"), "rgb(1,1,0)");
    }

    #[test]
    fn center_positions_table_without_centering_cell_text() {
        let _logs = ScopedThreadLogDir::new_temp("css_center_table");
        let limits = ResourceLimits::strict_for_tests();
        let mut dom = MockDom::new();
        let center = dom.add_element(0, "center", None, &[], None);
        let table = dom.add_element(center, "table", None, &[], None);
        let row = dom.add_element(table, "tr", None, &[], None);
        let cell = dom.add_element(row, "td", None, &[], None);
        let header = dom.add_element(row, "th", None, &[], None);
        let styles = compute_styles_view(&dom, &[], &limits).unwrap();
        assert_eq!(styles[center].text_align, TextAlign::Center);
        assert_eq!(styles[table].margin.left, Dimension::Auto);
        assert_eq!(styles[table].margin.right, Dimension::Auto);
        assert_eq!(styles[cell].text_align, TextAlign::Left);
        assert_eq!(styles[header].text_align, TextAlign::Center);
        let sheet = parse_stylesheet("table { text-align: right; margin: 0 }", &limits).unwrap();
        let styles = compute_styles_view(&dom, &[sheet], &limits).unwrap();
        assert_eq!(styles[cell].text_align, TextAlign::Right);
        assert_eq!(styles[table].margin.left, Dimension::Px(0.0));
    }

    #[test]
    fn applies_ua_defaults_and_author_override() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_ua");
        let limits = ResourceLimits::strict_for_tests();
        let mut dom = MockDom::new();
        let html = dom.add_element(0, "html", None, &[], None);
        let head = dom.add_element(html, "head", None, &[], None);
        let script = dom.add_element(head, "script", None, &[], None);
        let body = dom.add_element(html, "body", None, &[], None);
        let h1 = dom.add_element(body, "h1", None, &[], None);
        let h2 = dom.add_element(body, "h2", None, &[], None);
        let h6 = dom.add_element(body, "h6", None, &[], None);
        let span = dom.add_element(body, "span", None, &[], None);
        let hr = dom.add_element(body, "hr", None, &[], None);

        let styles = compute_styles_view(&dom, &[], &limits).unwrap();
        assert_eq!(styles.len(), dom.node_count());
        assert_eq!(styles[head].display, Display::None);
        assert_eq!(styles[script].display, Display::None);
        assert_eq!(styles[body].display, Display::Block);
        assert_eq!(styles[body].margin.top, Dimension::Px(8.0));
        assert_eq!(styles[body].margin.left, Dimension::Px(8.0));
        assert_eq!(styles[span].display, Display::Inline);
        assert_eq!(styles[hr].display, Display::Block);
        assert_eq!(styles[h1].font_weight, 700);
        assert_approx(styles[h1].font_size, 32.0);
        assert_approx(styles[h1].line_height, 40.0);
        assert!(styles[h1].font_size > styles[h2].font_size);
        assert!(styles[h2].font_size > styles[h6].font_size);

        // Author `* { margin: 0; }` must override UA `body { margin: 8px; }`.
        let reset = parse_stylesheet("* { margin: 0; }", &limits).unwrap();
        let styles_reset = compute_styles_view(&dom, &[reset], &limits).unwrap();
        assert_eq!(styles_reset[body].margin.top, Dimension::Px(0.0));
    }

    #[test]
    fn enforces_specificity_inline_important_and_source_order() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_specificity");
        let limits = ResourceLimits::strict_for_tests();
        let mut dom = MockDom::new();
        let html = dom.add_element(0, "html", None, &[], None);
        let body = dom.add_element(html, "body", None, &[], None);
        let card = dom.add_element(
            body,
            "div",
            Some("hero"),
            &["card"],
            Some("color: yellow; background-color: orange !important;"),
        );

        let sheet1 = parse_stylesheet(
            r#"
            * { color: gray; background-color: white; }
            div { color: red; }
            .card { color: green; }
            div.card#hero { color: blue; }
            div.card { background-color: black !important; color: pink !important; }
            "#,
            &limits,
        )
        .unwrap();
        let sheet2 = parse_stylesheet(
            r#"
            .card { color: cyan !important; }
            "#,
            &limits,
        )
        .unwrap();

        let styles = compute_styles_view(&dom, &[sheet1, sheet2], &limits).unwrap();

        // For `card`:
        // - `color`: `sheet1`'s `div.card` has `!important` with spec (0,1,1),
        //   beating `sheet2`'s `.card !important` with spec (0,1,0) and inline normal `yellow`!
        assert_eq!(styles[card].color, ColorRgba::rgb(255, 192, 203)); // pink
                                                                       // - `background-color`: inline `!important` (`orange`) beats author `!important` (`black`)!
        assert_eq!(styles[card].background_color, ColorRgba::rgb(255, 165, 0));

        // Pure inline normal vs #id selector and source order tie-breaking:
        let mut dom2 = MockDom::new();
        let h2 = dom2.add_element(0, "html", None, &[], None);
        let b2 = dom2.add_element(h2, "body", None, &[], None);
        let el = dom2.add_element(b2, "div", Some("main"), &[], Some("color: lime;"));
        let el_no_inline = dom2.add_element(b2, "div", Some("main"), &[], None);
        let sheet_id =
            parse_stylesheet("#main { color: red; } #main { color: blue; }", &limits).unwrap();
        let styles2 = compute_styles_view(&dom2, &[sheet_id], &limits).unwrap();
        // Inline normal (`lime`) beats `#main` normal (`blue`).
        assert_eq!(styles2[el].color, ColorRgba::rgb(0, 255, 0));
        // Without inline, later source order `#main { color: blue; }` wins.
        assert_eq!(styles2[el_no_inline].color, ColorRgba::rgb(0, 0, 255));
    }

    #[test]
    fn resolves_em_rem_and_inheritance_including_text_nodes() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_units_inherit");
        let limits = ResourceLimits::strict_for_tests();
        let mut dom = MockDom::new();
        let html = dom.add_element(0, "html", None, &[], None);
        let body = dom.add_element(html, "body", None, &[], None);
        let parent = dom.add_element(body, "div", None, &["parent"], None);
        let child = dom.add_element(parent, "p", None, &["child"], None);
        let text = dom.add_text(child);

        let sheet = parse_stylesheet(
            r#"
            html { font-size: 20px; }
            .parent {
                font-size: 1.5em;
                color: #112233;
                font-weight: bold;
                text-align: center;
                line-height: 1.5;
                background-color: red;
                text-transform: UPPERCASE;
                white-space: nowrap;
            }
            .child {
                white-space: pre-line;
                font-size: 2em;
                width: 2em;
                height: 3rem;
            }
            "#,
            &limits,
        )
        .unwrap();

        let styles = compute_styles_view(&dom, &[sheet], &limits).unwrap();
        // html = 20px -> parent = 1.5 * 20 = 30px -> child = 2 * 30 = 60px
        assert_approx(styles[html].font_size, 20.0);
        assert_approx(styles[parent].font_size, 30.0);
        assert_approx(styles[parent].line_height, 45.0);
        assert_approx(styles[child].font_size, 60.0);
        // Unitless `line-height: 1.5` inherits as factor, resolving against child's 60px -> 90px
        assert_approx(styles[child].line_height, 90.0);
        // `width: 2em` on child uses child's own font-size (120px)
        assert_eq!(styles[child].width, Dimension::Px(120.0));
        // `height: 3rem` uses root html's font-size (3 * 20 = 60px)
        assert_eq!(styles[child].height, Dimension::Px(60.0));
        // Inherited properties
        assert_eq!(styles[child].color, ColorRgba::rgb(0x11, 0x22, 0x33));
        assert_eq!(styles[child].font_weight, 700);
        assert_eq!(styles[child].text_align, TextAlign::Center);
        assert_eq!(styles[child].text_transform, TextTransform::Uppercase);
        assert_eq!(styles[parent].white_space, WhiteSpace::NoWrap);
        assert_eq!(styles[child].white_space, WhiteSpace::PreLine);
        // Non-inherited property
        assert_eq!(styles[child].background_color, ColorRgba::TRANSPARENT);

        // Text node inherits from parent element `child`
        assert_eq!(styles[text].color, ColorRgba::rgb(0x11, 0x22, 0x33));
        assert_approx(styles[text].font_size, 60.0);
        assert_approx(styles[text].line_height, 90.0);
        assert_eq!(styles[text].font_weight, 700);
        assert_eq!(styles[text].text_align, TextAlign::Center);
        assert_eq!(styles[text].display, Display::Inline);
    }

    #[test]
    fn resolves_all_shorthands_and_flexbox_properties() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_shorthands");
        let limits = ResourceLimits::strict_for_tests();
        let mut dom = MockDom::new();
        let html = dom.add_element(0, "html", None, &[], None);
        let body = dom.add_element(html, "body", None, &[], None);
        let box_a = dom.add_element(body, "div", Some("a"), &[], None);
        let box_b = dom.add_element(body, "div", Some("b"), &[], None);
        let box_c = dom.add_element(body, "div", Some("c"), &[], None);

        let sheet = parse_stylesheet(
            r#"
            #a {
                display: flex;
                box-sizing: border-box;
                margin: 10px auto 20px;
                padding: 4px 8px 12px 16px;
                border: 2px solid #333;
                border-radius: 5px 10px;
                background: rgba(10, 20, 30, 0.5);
                overflow: hidden;
                opacity: 0.75;
                flex-direction: column;
                flex-wrap: wrap;
                justify-content: space-between;
                align-items: center;
                gap: 8px 16px;
                flex: 1;
            }
            #b {
                border: 3px red;
                border-bottom-style: none;
                flex: none;
                max-width: none;
                max-height: 250px;
            }
            #c {
                border-width: 5px;
                border-style: none;
                flex: 2 3 50%;
            }
            "#,
            &limits,
        )
        .unwrap();

        let styles = compute_styles_view(&dom, &[sheet], &limits).unwrap();

        let a = &styles[box_a];
        assert_eq!(a.display, Display::Flex);
        assert_eq!(a.box_sizing, BoxSizing::BorderBox);
        assert_eq!(a.margin.top, Dimension::Px(10.0));
        assert_eq!(a.margin.right, Dimension::Auto);
        assert_eq!(a.margin.bottom, Dimension::Px(20.0));
        assert_eq!(a.margin.left, Dimension::Auto);
        assert_eq!(
            a.padding,
            Edges {
                top: 4.0,
                right: 8.0,
                bottom: 12.0,
                left: 16.0
            }
        );
        assert_eq!(a.border_width, Edges::all(2.0));
        assert_eq!(a.border_colors[0], ColorRgba::rgb(0x33, 0x33, 0x33));
        assert_eq!(
            a.border_radius,
            CornerRadii {
                top_left: 5.0,
                top_right: 10.0,
                bottom_right: 5.0,
                bottom_left: 10.0
            }
        );
        assert_eq!(a.background_color, ColorRgba::rgba(10, 20, 30, 128));
        assert_eq!(a.overflow, Overflow::Hidden);
        assert_approx(a.opacity, 0.75);
        assert_eq!(a.flex_direction, FlexDirection::Column);
        assert_eq!(a.flex_wrap, FlexWrap::Wrap);
        assert_eq!(a.justify_content, JustifyContent::SpaceBetween);
        assert_eq!(a.align_items, AlignItems::Center);
        assert_approx(a.row_gap, 8.0);
        assert_approx(a.column_gap, 16.0);
        assert_approx(a.gap, 8.0);
        assert_approx(a.flex_grow, 1.0);
        assert_approx(a.flex_shrink, 1.0);
        assert_eq!(a.flex_basis, Dimension::Px(0.0));

        let b = &styles[box_b];
        assert_approx(b.border_width.top, 3.0);
        assert_approx(b.border_width.right, 3.0);
        assert_approx(b.border_width.bottom, 0.0);
        assert_approx(b.border_width.left, 3.0);
        assert_eq!(b.border_colors[0], ColorRgba::rgb(255, 0, 0));
        assert_approx(b.flex_grow, 0.0);
        assert_approx(b.flex_shrink, 0.0);
        assert_eq!(b.flex_basis, Dimension::Auto);
        assert_eq!(b.max_width, Dimension::Auto);
        assert_eq!(b.max_height, Dimension::Px(250.0));

        let c = &styles[box_c];
        assert_eq!(c.border_width, Edges::ZERO);
        assert_approx(c.flex_grow, 2.0);
        assert_approx(c.flex_shrink, 3.0);
        assert_eq!(c.flex_basis, Dimension::Percent(50.0));
    }

    #[test]
    fn ignores_invalid_declarations_without_clobbering_valid_ones() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_invalid_val");
        let limits = ResourceLimits::strict_for_tests();
        let mut dom = MockDom::new();
        let html = dom.add_element(0, "html", None, &[], None);
        let div = dom.add_element(html, "div", None, &[], None);

        let sheet = parse_stylesheet(
            r#"
            div {
                width: 120px;
                width: -50px;
                width: invalid;
                padding: 10px;
                padding: -5px;
                color: green;
                color: #12345;
            }
            "#,
            &limits,
        )
        .unwrap();

        let styles = compute_styles_view(&dom, &[sheet], &limits).unwrap();
        assert_eq!(styles[div].width, Dimension::Px(120.0));
        assert_eq!(styles[div].padding, Edges::all(10.0));
        assert_eq!(styles[div].color, ColorRgba::rgb(0, 128, 0));
    }

    #[test]
    fn supports_inherit_initial_unset_currentcolor_and_inline_limits() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_keywords_limits");
        let limits = ResourceLimits::strict_for_tests();
        let mut dom = MockDom::new();
        let html = dom.add_element(0, "html", None, &[], None);
        let body = dom.add_element(html, "body", None, &[], None);
        let parent = dom.add_element(
            body,
            "div",
            Some("parent"),
            &[],
            Some("padding: 12px; color: teal;"),
        );
        let child = dom.add_element(
            parent,
            "div",
            Some("child"),
            &[],
            Some("padding: inherit; color: initial; border: 2px solid;"),
        );

        let styles = compute_styles_view(&dom, &[], &limits).unwrap();
        assert_eq!(styles[child].padding, Edges::all(12.0));
        assert_eq!(styles[child].color, ColorRgba::BLACK);
        assert_eq!(styles[child].border_colors[0], ColorRgba::BLACK);
        assert_eq!(styles[parent].border_colors[0], ColorRgba::rgb(0, 128, 128));

        let tight_limits = ResourceLimits {
            max_declarations_per_rule: 1,
            ..ResourceLimits::strict_for_tests()
        };
        let err = compute_styles_view(&dom, &[], &tight_limits).unwrap_err();
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Css);
        assert_eq!(err.code, "DECLARATIONS_PER_RULE");
    }

    #[test]
    fn resolves_positioning_inset_z_index_overflow_and_display_modes() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_pos_overflow_display");
        let limits = ResourceLimits::strict_for_tests();
        let mut dom = MockDom::new();
        let html = dom.add_element(0, "html", None, &[], None);
        let body = dom.add_element(html, "body", None, &[], None);
        let rel = dom.add_element(body, "div", Some("rel"), &[], None);
        let abs = dom.add_element(body, "div", Some("abs"), &[], None);
        let fix = dom.add_element(body, "div", Some("fix"), &[], None);
        let stk = dom.add_element(body, "div", Some("stk"), &[], None);
        let tbl = dom.add_element(body, "div", Some("tbl"), &[], None);

        let sheet = parse_stylesheet(
            r#"
            html { font-size: 20px; }
            #rel {
                position: relative;
                top: -12px;
                left: 2em;
                right: 1rem;
                bottom: -25%;
                z-index: -5;
                overflow: scroll;
                display: grid;
            }
            #abs {
                position: absolute;
                inset: 10px 20px -5px;
                z-index: 15;
                z-index: 10.5;
                z-index: 12px;
                overflow-x: auto;
                display: table;
            }
            #fix {
                position: fixed;
                inset: 4px;
                z-index: auto;
                overflow-y: clip;
                display: table-row;
            }
            #stk {
                position: sticky;
                inset: 1px 2px 3px 4px;
                z-index: 9999999999999;
                display: table-cell;
            }
            #tbl {
                border-collapse: collapse;
                z-index: 7;
                z-index: unset;
                top: 0;
            }
            "#,
            &limits,
        )
        .unwrap();

        let styles = compute_styles_view(&dom, &[sheet], &limits).unwrap();

        assert_eq!(styles[rel].position, Position::Relative);
        assert_eq!(styles[rel].top, Dimension::Px(-12.0));
        assert_eq!(styles[rel].left, Dimension::Px(40.0));
        assert_eq!(styles[rel].right, Dimension::Px(20.0));
        assert_eq!(styles[rel].bottom, Dimension::Percent(-25.0));
        assert_eq!(styles[rel].z_index, -5);
        assert_eq!(styles[rel].overflow, Overflow::Scroll);
        assert_eq!(styles[rel].display, Display::Grid);

        assert_eq!(styles[abs].position, Position::Absolute);
        assert_eq!(styles[abs].top, Dimension::Px(10.0));
        assert_eq!(styles[abs].right, Dimension::Px(20.0));
        assert_eq!(styles[abs].bottom, Dimension::Px(-5.0));
        assert_eq!(styles[abs].left, Dimension::Px(20.0));
        assert_eq!(styles[abs].z_index, 15);
        assert_eq!(styles[abs].overflow, Overflow::Auto);
        assert_eq!(styles[abs].display, Display::Table);

        assert_eq!(styles[fix].position, Position::Fixed);
        assert_eq!(styles[fix].top, Dimension::Px(4.0));
        assert_eq!(styles[fix].right, Dimension::Px(4.0));
        assert_eq!(styles[fix].bottom, Dimension::Px(4.0));
        assert_eq!(styles[fix].left, Dimension::Px(4.0));
        assert_eq!(styles[fix].z_index, 0);
        assert_eq!(styles[fix].overflow, Overflow::Hidden);
        assert_eq!(styles[fix].display, Display::TableRow);

        assert_eq!(styles[stk].position, Position::Sticky);
        assert_eq!(styles[stk].top, Dimension::Px(1.0));
        assert_eq!(styles[stk].right, Dimension::Px(2.0));
        assert_eq!(styles[stk].bottom, Dimension::Px(3.0));
        assert_eq!(styles[stk].left, Dimension::Px(4.0));
        assert_eq!(styles[stk].z_index, i32::MAX);
        assert_eq!(styles[stk].display, Display::TableCell);

        assert_eq!(styles[tbl].position, Position::Static);
        assert_eq!(styles[tbl].z_index, 0);
        assert_eq!(styles[tbl].top, Dimension::Px(0.0));
    }

    #[test]
    fn resolves_grid_tracks_repeat_spans_and_enforces_track_bomb_limit() {
        let scope = ScopedThreadLogDir::new_temp("css_grid_tracks_bomb");
        let limits = ResourceLimits::strict_for_tests();
        let mut dom = MockDom::new();
        let html = dom.add_element(0, "html", None, &[], None);
        let body = dom.add_element(html, "body", None, &[], None);
        let grid = dom.add_element(body, "div", Some("grid"), &[], None);
        let item_a = dom.add_element(grid, "div", Some("item-a"), &[], None);
        let item_b = dom.add_element(grid, "div", Some("item-b"), &[], None);
        let item_c = dom.add_element(grid, "div", Some("item-c"), &[], None);
        let bomb = dom.add_element(body, "div", Some("bomb"), &[], None);
        let bomb2 = dom.add_element(body, "div", Some("bomb2"), &[], None);

        let sheet = parse_stylesheet(
            r#"
            html { font-size: 10px; }
            #grid {
                display: grid;
                font-size: 20px;
                grid-template-columns: repeat(3, 1fr) 100px;
                grid-template-rows: 2em 3rem 25% auto;
            }
            #item-a {
                grid-column: span 2;
                grid-row: 1 / 4;
            }
            #item-b {
                grid-column: 2 / span 3;
                grid-row-start: 2;
                grid-row-end: 6;
            }
            #item-c {
                grid-column-end: span 9999;
                grid-row: span 0;
                grid-column: 0;
            }
            #bomb {
                display: grid;
                grid-template-columns: repeat(100000, 1fr);
                grid-template-rows: none;
            }
            #bomb2 {
                grid-template-columns: repeat(99999999999999999999999999, 50px 1fr);
            }
            "#,
            &limits,
        )
        .unwrap();

        let styles = compute_styles_view(&dom, &[sheet], &limits).unwrap();

        assert_eq!(styles[grid].display, Display::Grid);
        assert_eq!(
            styles[grid].grid_template_columns,
            vec![
                GridTrackSize::Fr(1.0),
                GridTrackSize::Fr(1.0),
                GridTrackSize::Fr(1.0),
                GridTrackSize::Px(100.0),
            ]
        );
        assert_eq!(
            styles[grid].grid_template_rows,
            vec![
                GridTrackSize::Px(40.0),
                GridTrackSize::Px(30.0),
                GridTrackSize::Percent(25.0),
                GridTrackSize::Auto,
            ]
        );

        let between = |start, end| GridPlacement { start, end };
        let (line, span) = (GridLine::Line, GridLine::Span);
        assert_eq!(styles[item_a].grid_column, GridPlacement::span(2));
        assert_eq!(styles[item_a].grid_row, between(line(1), line(4)));
        assert_eq!(styles[item_b].grid_column, between(line(2), span(3)));
        assert_eq!(styles[item_b].grid_row, between(line(2), line(6)));
        let most = span(limits.max_grid_tracks as u16);
        assert_eq!(styles[item_c].grid_column, between(GridLine::Auto, most));
        assert_eq!(styles[item_c].grid_row, GridPlacement::default());

        assert_eq!(
            styles[bomb].grid_template_columns.len(),
            limits.max_grid_tracks
        );
        assert!(styles[bomb]
            .grid_template_columns
            .iter()
            .all(|&t| t == GridTrackSize::Fr(1.0)));
        assert!(styles[bomb].grid_template_rows.is_empty());

        assert_eq!(
            styles[bomb2].grid_template_columns.len(),
            limits.max_grid_tracks
        );
        assert_eq!(
            styles[bomb2].grid_template_columns[0],
            GridTrackSize::Px(50.0)
        );
        assert_eq!(
            styles[bomb2].grid_template_columns[1],
            GridTrackSize::Fr(1.0)
        );

        let medium_log =
            std::fs::read_to_string(scope.path().join("medium.jsonl")).expect("medium.jsonl");
        assert!(medium_log.contains("GRID_TRACKS"));
    }

    #[test]
    fn compute_styles_with_state_applies_dynamic_pseudo_selectors() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_state_cascade");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let h1 = doc.create_element("h1", &[]).unwrap();
        let btn = doc
            .create_element("button", &[("data-action", "save-form")])
            .unwrap();
        let cb = doc
            .create_element("input", &[("type", "checkbox")])
            .unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, h1).unwrap();
        doc.append_child(body, btn).unwrap();
        doc.append_child(body, cb).unwrap();

        let sheet = parse_stylesheet(
            r#"
            h1 + button[data-action*="save"] { color: #111111; }
            button:hover { background-color: #224466; }
            input:focus { border-color: #ff6600; }
            input:checked { background-color: #00aa44; }
            "#,
            &limits,
        )
        .unwrap();

        let state = InteractionState {
            focused_node: Some(cb),
            hovered_node: Some(btn),
            active_node: None,
            active_checked: vec![cb],
            active_unchecked: Vec::new(),
            ..Default::default()
        };

        let styled = compute_styles_with_state(&doc, &[sheet], &state, &limits).unwrap();
        assert_eq!(
            styled[btn.0 as usize].color,
            ColorRgba::rgb(0x11, 0x11, 0x11)
        );
        assert_eq!(
            styled[btn.0 as usize].background_color,
            ColorRgba::rgb(0x22, 0x44, 0x66)
        );
        assert_eq!(
            styled[cb.0 as usize].border_colors[0],
            ColorRgba::rgb(0xff, 0x66, 0x00)
        );
        assert_eq!(
            styled[cb.0 as usize].background_color,
            ColorRgba::rgb(0x00, 0xaa, 0x44)
        );
    }

    #[test]
    fn resolves_css_custom_properties_inheritance_fallbacks_and_cycle_limits() {
        let scope = ScopedThreadLogDir::new_temp("css_custom_vars");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let card = doc
            .create_element(
                "div",
                &[
                    ("id", "card"),
                    ("style", "--card-w: 180px; width: var(--card-w);"),
                ],
            )
            .unwrap();
        let child = doc.create_element("div", &[("id", "child")]).unwrap();
        let cyclic = doc.create_element("div", &[("id", "cyclic")]).unwrap();
        let capped = doc.create_element("div", &[("id", "capped")]).unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, card).unwrap();
        doc.append_child(card, child).unwrap();
        doc.append_child(body, cyclic).unwrap();
        doc.append_child(body, capped).unwrap();

        let mut huge_vars_a = String::new();
        let mut huge_vars_b = String::new();
        for i in 0..=limits.max_css_custom_properties {
            if i < 20 {
                huge_vars_a.push_str(&format!("--v{i}: 1px; "));
            } else {
                huge_vars_b.push_str(&format!("--v{i}: 1px; "));
            }
        }
        let css = format!(
            r#"
            :root {{ --theme-bg: #2563eb; --fallback-a: var(--missing, #16a34a); }}
            #child {{
                width: var(--card-w);
                background-color: var(--theme-bg);
                color: var(--fallback-a);
            }}
            #cyclic {{
                --loop-a: var(--loop-b);
                --loop-b: var(--loop-a);
                width: var(--loop-a);
                background-color: var(--loop-a, #f59e0b);
            }}
            #capped {{ {huge_vars_a} }}
            #capped {{ {huge_vars_b} }}
            "#
        );

        let sheet = parse_stylesheet(&css, &limits).unwrap();
        let styled = compute_styles(&doc, &[sheet], &limits).unwrap();

        assert_eq!(styled[card.0 as usize].width, Dimension::Px(180.0));
        assert_eq!(styled[child.0 as usize].width, Dimension::Px(180.0));
        assert_eq!(
            styled[child.0 as usize].background_color,
            ColorRgba::rgb(0x25, 0x63, 0xeb)
        );
        assert_eq!(
            styled[child.0 as usize].color,
            ColorRgba::rgb(0x16, 0xa3, 0x4a)
        );
        assert_eq!(styled[cyclic.0 as usize].width, Dimension::Auto);
        assert_eq!(
            styled[cyclic.0 as usize].background_color,
            ColorRgba::rgb(0xf5, 0x9e, 0x0b)
        );

        let medium_log =
            std::fs::read_to_string(scope.path().join("medium.jsonl")).expect("medium.jsonl");
        assert!(!medium_log.contains("CSS_VAR_DEPTH"));
        let low_log = std::fs::read_to_string(scope.path().join("low.jsonl")).unwrap();
        assert!(low_log.contains("CSS_VAR_CYCLE"));
        assert!(medium_log.contains("CSS_CUSTOM_PROPERTIES"));
    }

    #[test]
    fn elements_declaring_the_same_custom_properties_resolve_them_against_their_own_parent() {
        // Sibling rows share one set; rows under another parent must not reuse it.
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        doc.append_child(root, html).unwrap();
        let mut rows = Vec::new();
        for (list, width) in [("narrow", "10px"), ("wide", "40px")] {
            let style = format!("--base: {width}");
            let parent = doc
                .create_element("div", &[("class", list), ("style", &style)])
                .unwrap();
            doc.append_child(html, parent).unwrap();
            for _ in 0..3 {
                let row = doc.create_element("p", &[("class", "row")]).unwrap();
                doc.append_child(parent, row).unwrap();
                rows.push(row);
            }
        }
        let css = ".row { --w: calc(var(--base) * 2); --unused: initial; width: var(--w); }";
        let sheet = parse_stylesheet(css, &limits).unwrap();
        let styled = compute_styles(&doc, &[sheet], &limits).unwrap();
        let widths: Vec<_> = rows
            .iter()
            .map(|row| styled[row.0 as usize].width)
            .collect();
        assert_eq!(widths[..3], [Dimension::Px(20.0); 3]);
        assert_eq!(widths[3..], [Dimension::Px(80.0); 3]);
        let first = &styled[rows[0].0 as usize].custom_properties;
        assert_eq!(first, &styled[rows[2].0 as usize].custom_properties);
        assert_eq!(first.get("--w"), Some("calc(10px * 2)"));
        assert_eq!(first.len(), 2);
    }

    #[test]
    fn resolves_css_math_functions_and_linear_gradients_with_depth_limits() {
        let scope = ScopedThreadLogDir::new_temp("css_math_gradients");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let box_a = doc.create_element("div", &[("id", "a")]).unwrap();
        let box_b = doc.create_element("div", &[("id", "b")]).unwrap();
        let deep = doc.create_element("div", &[("id", "deep")]).unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, box_a).unwrap();
        doc.append_child(body, box_b).unwrap();
        doc.append_child(body, deep).unwrap();

        let css = r#"
            :root { --pad: 12px; font-size: 20px; }
            #a {
                width: calc(100px + 2 * var(--pad) + 1rem);
                height: clamp(30px, 2em + 10px, 60px);
                margin-left: min(24px, 40px);
                background: linear-gradient(90deg, #ef4444, #3b82f6);
            }
            #b {
                width: max(25%, 45%);
                background-image: linear-gradient(to bottom, #16a34a 0%, #eab308 50%, #0284c7 100%);
            }
            #deep {
                width: calc(calc(calc(calc(calc(calc(calc(calc(calc(10px)))))))));
            }
        "#;

        let sheet = parse_stylesheet(css, &limits).unwrap();
        let styled = compute_styles(&doc, &[sheet], &limits).unwrap();

        // 100 + 2*12 + 20 = 144px
        assert_approx(
            match styled[box_a.0 as usize].width {
                Dimension::Px(px) => px,
                other => panic!("expected Px width, got {other:?}"),
            },
            144.0,
        );
        // clamp(30px, 2*20 + 10 = 50px, 60px) = 50px
        assert_approx(
            match styled[box_a.0 as usize].height {
                Dimension::Px(px) => px,
                other => panic!("expected Px height, got {other:?}"),
            },
            50.0,
        );
        assert_eq!(styled[box_a.0 as usize].margin.left, Dimension::Px(24.0));
        let grad_a = styled[box_a.0 as usize]
            .background_gradient
            .as_ref()
            .expect("grad a");
        assert_approx(grad_a.angle_deg, 90.0);
        assert_eq!(grad_a.stops.len(), 2);

        assert_eq!(styled[box_b.0 as usize].width, Dimension::Percent(45.0));
        let grad_b = styled[box_b.0 as usize]
            .background_gradient
            .as_ref()
            .expect("grad b");
        assert_approx(grad_b.angle_deg, 180.0);
        assert_eq!(grad_b.stops.len(), 3);
        assert_approx(grad_b.stops[1].position, 0.5);

        assert_eq!(styled[deep.0 as usize].width, Dimension::Auto);
        let medium_log =
            std::fs::read_to_string(scope.path().join("medium.jsonl")).expect("medium.jsonl");
        assert!(medium_log.contains("CSS_MATH_DEPTH"));
    }

    #[test]
    fn resolves_transform_and_transition_cascade_and_math_limits() {
        let scope = ScopedThreadLogDir::new_temp("css_transform_transition");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let parent = doc.create_element("div", &[("id", "parent")]).unwrap();
        let inherited = doc.create_element("div", &[("id", "inherited")]).unwrap();
        let reset = doc.create_element("div", &[("id", "reset")]).unwrap();
        let longhand = doc.create_element("div", &[("id", "longhand")]).unwrap();
        let svg = doc.create_element("svg", &[]).unwrap();
        let deep = doc.create_element("div", &[("id", "deep")]).unwrap();

        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, parent).unwrap();
        doc.append_child(parent, inherited).unwrap();
        doc.append_child(parent, reset).unwrap();
        doc.append_child(body, longhand).unwrap();
        doc.append_child(body, svg).unwrap();
        doc.append_child(body, deep).unwrap();

        let css = r#"
            html { font-size: 10px; }
            #parent {
                font-size: 20px;
                transform: translate(1em, 2rem) scale(2) translateX(5px) scaleX(0.5) scaleY(1.5) translateY(-4px);
                transition: opacity 120ms, width 0.2s, all 100ms;
            }
            #inherited {
                transform: inherit;
                transition: inherit;
            }
            #reset {
                transform: translateX(10px) scale(2);
                transform: none;
                transform: rotate(45px);
                transition: opacity 120ms;
                transition: none;
            }
            #longhand {
                font-size: 20px;
                transform: translateX(calc(10px + 2em)) translateY(clamp(4px, 1rem, 20px));
                transition-property: opacity, transform;
                transition-duration: 150ms;
            }
            #deep {
                transform: translateX(calc(calc(calc(calc(calc(calc(calc(calc(calc(10px))))))))));
            }
        "#;

        let sheet = parse_stylesheet(css, &limits).unwrap();
        let styled = compute_styles(&doc, &[sheet], &limits).unwrap();

        // #parent: font_size=20, root=10
        // Each function works in the coordinates the ones before it leave:
        // x = 1*20 + 2 * 5 = 30, y = 2*10 + (2 * 1.5) * -4 = 8
        // scale = (2 * 0.5, 2 * 1.5) = (1, 3)
        let p_tx = styled[parent.0 as usize].transform.clone();
        assert_eq!(p_tx.matrix(0.0, 0.0), [1.0, 0.0, 0.0, 3.0, 30.0, 8.0]);
        assert_eq!(p_tx.functions().len(), 6);
        assert_eq!(
            styled[parent.0 as usize].transitions,
            vec![
                CssTransitionSpec {
                    property: "opacity".to_string(),
                    duration_ms: 120,
                },
                CssTransitionSpec {
                    property: "width".to_string(),
                    duration_ms: 200,
                },
                CssTransitionSpec {
                    property: "all".to_string(),
                    duration_ms: 100,
                },
            ]
        );

        // #inherited: explicit `inherit` picks up parent transform & transitions.
        assert_eq!(styled[inherited.0 as usize].transform, p_tx);
        assert_eq!(
            styled[inherited.0 as usize].transitions,
            styled[parent.0 as usize].transitions
        );

        // #reset: `none` resets to identity/empty; invalid `rotate(45px)` does not clobber.
        assert!(styled[reset.0 as usize].transform.is_none());
        assert!(styled[reset.0 as usize].transitions.is_empty());

        // #longhand: calc + clamp translate (font_size=20, root=10 -> 10+40=50, clamp(4, 10, 20)=10)
        // and transition-property + single transition-duration cycling.
        let l_tx = styled[longhand.0 as usize].transform.matrix(0.0, 0.0);
        assert_eq!(l_tx, [1.0, 0.0, 0.0, 1.0, 50.0, 10.0]);
        assert_eq!(
            styled[longhand.0 as usize].transitions,
            vec![
                CssTransitionSpec {
                    property: "opacity".to_string(),
                    duration_ms: 150,
                },
                CssTransitionSpec {
                    property: "transform".to_string(),
                    duration_ms: 150,
                },
            ]
        );

        // `<svg>` UA default display is `inline-block`.
        assert_eq!(styled[svg.0 as usize].display, Display::InlineBlock);

        // #deep: exceeds max_css_math_depth -> stays `none` and logs CSS_MATH_DEPTH.
        assert!(styled[deep.0 as usize].transform.is_none());
        let medium_log =
            std::fs::read_to_string(scope.path().join("medium.jsonl")).expect("medium.jsonl");
        assert!(medium_log.contains("CSS_MATH_DEPTH"));
    }

    /// Elements with these ids, each in the body or in the one at the given place in the list.
    fn tree(nodes: &[(&str, Option<usize>)]) -> Document {
        let mut doc = Document::new(ResourceLimits::default());
        let mut made: Vec<NodeId> = Vec::new();
        for &(id, parent) in nodes {
            let parent = parent.map_or(doc.root(), |at| made[at]);
            let node = doc.create_element("div", &[("id", id)]).unwrap();
            doc.append_child(parent, node).unwrap();
            made.push(node);
        }
        doc
    }

    #[test]
    fn registered_custom_properties_start_from_their_initial_value() {
        let _logs = ScopedThreadLogDir::new_temp("cascade_registered");
        let css = "@property --y{syntax:'*';inherits:false;initial-value:0} \
            @property --c{syntax:\"<length>\";inherits:true;initial-value:3px} \
            @property --none{syntax:'*';inherits:false} \
            @property --bad{syntax:'*';initial-value:1} \
            @property --typed{syntax:'<length>';inherits:true} \
            @property --loop{syntax:'*';inherits:true;initial-value:var(--y)} \
            @property x{syntax:'*';inherits:true;initial-value:1} \
            #a{--y:5px;--c:7px;--none:9} #keep{--y:inherit} #back{--c:initial} \
            #a,#b,#keep{translate:1px var(--y)} #a::before{content:var(--y);translate:2px var(--y)}";
        let limits = ResourceLimits::default();
        let doc = tree(&[
            ("a", None),
            ("b", Some(0)),
            ("in", Some(1)),
            ("keep", Some(0)),
            ("back", Some(0)),
        ]);
        let sheet = crate::parse_stylesheet(css, &limits).unwrap();
        assert_eq!(sheet.registered.len(), 3);
        let styles = compute_styles_view(&doc, std::slice::from_ref(&sheet), &limits).unwrap();
        let read = |id: &str, name: &str| {
            let node = doc.get_element_by_id(id).unwrap();
            styles[node.0 as usize]
                .custom_properties
                .get(name)
                .map(str::to_owned)
        };
        let some = |value: &str| Some(value.to_owned());
        assert_eq!(read("a", "--y"), some("5px"));
        assert_eq!(read("a", "--none"), some("9"));
        for id in ["b", "in", "back"] {
            assert_eq!(read(id, "--y"), some("0"), "{id}");
            assert_eq!(read(id, "--none"), None, "{id}");
        }
        assert_eq!(read("in", "--c"), some("7px"));
        assert_eq!(read("back", "--c"), some("3px"));
        assert_eq!(read("keep", "--y"), some("5px"));
        for name in ["--bad", "--typed", "--loop", "x"] {
            assert_eq!(read("in", name), None, "{name}");
        }
        let moved = |style: &ComputedStyle| style.full_transform().matrix(0.0, 0.0);
        let of = |id: &str| moved(&styles[doc.get_element_by_id(id).unwrap().0 as usize]);
        assert_eq!(of("a")[4..], [1.0, 5.0]);
        assert_eq!(of("b")[4..], [1.0, 0.0]);
        assert_eq!(of("keep")[4..], [1.0, 5.0]);
    }

    #[test]
    fn individual_transforms_cascade_and_apply_around_transform() {
        let _logs = ScopedThreadLogDir::new_temp("cascade_individual");
        let css = "#p{font-size:10px;translate:1em 50%;rotate:90deg;scale:2 3;transform:scale(5)} \
            #i{translate:inherit;scale:2;scale:none;rotate:1turn;rotate:45px} #u{translate:unset}";
        let limits = ResourceLimits::default();
        let doc = tree(&[("p", None), ("i", Some(0)), ("u", Some(0))]);
        let sheet = crate::parse_stylesheet(css, &limits).unwrap();
        let styles = compute_styles_view(&doc, std::slice::from_ref(&sheet), &limits).unwrap();
        let style = |id: &str| &styles[doc.get_element_by_id(id).unwrap().0 as usize];
        assert_eq!(
            style("p").full_transform().matrix(0.0, 40.0),
            [0.0, 10.0, -15.0, 0.0, 10.0, 20.0]
        );
        // Only the translation came from the parent; a wrong value keeps the one before.
        let inherited = style("i").full_transform();
        assert_eq!(inherited.functions().len(), 2);
        assert_eq!(inherited.functions()[1], TransformFunction::Rotate(360.0));
        assert!(!style("u").is_transformed());
        assert_eq!(
            crate::IndividualTransforms::default(),
            style("u").individual_transforms
        );
    }

    #[test]
    fn transform_origins_cascade_and_whole_turns_animate() {
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let parent = doc.create_element("div", &[("id", "p")]).unwrap();
        doc.append_child(doc.root(), parent).unwrap();
        let children: Vec<_> = ["i", "u", "bad", "same"]
            .into_iter()
            .map(|id| {
                let child = doc.create_element("p", &[("id", id)]).unwrap();
                doc.append_child(parent, child).unwrap();
                child
            })
            .collect();
        let css = "#p{font-size:10px;-webkit-transform:rotate(90deg);transform-origin:2em 100%} \
            #i{transform-origin:inherit} #u{transform-origin:unset} \
            #bad{transform-origin:0 0;transform-origin:up} #same{transform-origin:center} \
            @keyframes spin{to{transform:rotate(1turn)}}";
        let sheet = parse_stylesheet(css, &limits).unwrap();
        let styles = compute_styles(&doc, std::slice::from_ref(&sheet), &limits).unwrap();
        let origin = |id: NodeId| {
            let style = &styles[id.0 as usize];
            style
                .transform_origin
                .as_deref()
                .map(|o| o.resolve(40.0, 8.0))
        };
        assert_eq!(
            styles[parent.0 as usize].transform.functions(),
            [TransformFunction::Rotate(90.0)]
        );
        assert_eq!(origin(parent), Some((20.0, 8.0)));
        assert_eq!(origin(children[0]), Some((20.0, 8.0)));
        assert_eq!(origin(children[1]), None);
        assert_eq!(origin(children[2]), Some((0.0, 0.0)));
        assert_eq!(origin(children[3]), Some((20.0, 4.0)));

        let base = ComputedStyle::default();
        let quarter = apply_keyframes_at_progress(&base, &sheet.keyframes[0], 0.25, 16.0, &limits);
        assert_eq!(
            quarter.transform.functions(),
            [TransformFunction::Rotate(90.0)]
        );
    }

    #[test]
    fn resolves_box_shadow_text_shadow_inheritance_and_blur_limit() {
        let scope = ScopedThreadLogDir::new_temp("css_shadows_cascade");
        let limits = ResourceLimits::strict_for_tests(); // max_shadow_blur_px = 16
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let parent = doc.create_element("div", &[("id", "parent")]).unwrap();
        let child = doc.create_element("span", &[("id", "child")]).unwrap();
        let text_node = doc.create_text("hello").unwrap();
        let clamped = doc.create_element("div", &[("id", "clamped")]).unwrap();
        let reset = doc.create_element("div", &[("id", "reset")]).unwrap();

        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, parent).unwrap();
        doc.append_child(parent, child).unwrap();
        doc.append_child(child, text_node).unwrap();
        doc.append_child(body, clamped).unwrap();
        doc.append_child(parent, reset).unwrap();

        let css = r#"
            html { font-size: 10px; }
            #parent {
                font-size: 20px;
                color: #336699;
                box-shadow: 0.5em 2rem 8px -2px currentcolor inset;
                text-shadow: 2px 3px 4px;
            }
            #clamped {
                color: #112233;
                box-shadow: 1px 2px 50px #ff0000;
                text-shadow: 0 2px 40px currentcolor;
            }
            #reset {
                box-shadow: 1px 1px 2px #000;
                box-shadow: none;
                text-shadow: none;
            }
        "#;

        let sheet = parse_stylesheet(css, &limits).unwrap();
        let styled = compute_styles(&doc, &[sheet], &limits).unwrap();

        // #parent: box_shadow resolves em/rem and currentcolor; non-inherited
        assert_eq!(
            styled[parent.0 as usize].box_shadow,
            Some(BoxShadowSpec {
                offset_x: 10.0,
                offset_y: 20.0,
                blur_radius: 8.0,
                spread_radius: -2.0,
                color: ColorRgba::rgb(0x33, 0x66, 0x99),
                inset: true,
            })
        );
        // Omitted shadow color defaults to rgba(0, 0, 0, 128)
        let expected_ts = Some(TextShadowSpec {
            offset_x: 2.0,
            offset_y: 3.0,
            blur_radius: 4.0,
            color: ColorRgba::rgba(0, 0, 0, 128),
        });
        assert_eq!(styled[parent.0 as usize].text_shadow, expected_ts);

        // #child: box_shadow is NOT inherited; text_shadow IS inherited onto child & text node
        assert_eq!(styled[child.0 as usize].box_shadow, None);
        assert_eq!(styled[child.0 as usize].text_shadow, expected_ts);
        assert_eq!(styled[text_node.0 as usize].text_shadow, expected_ts);

        // #reset: `none` resets both shadows
        assert_eq!(styled[reset.0 as usize].box_shadow, None);
        assert_eq!(styled[reset.0 as usize].text_shadow, None);

        // #clamped: blur clamped to limits.max_shadow_blur_px (16) and logged once per pass
        assert_eq!(
            styled[clamped.0 as usize].box_shadow.unwrap().blur_radius,
            16.0
        );
        assert_eq!(
            styled[clamped.0 as usize].text_shadow.unwrap().blur_radius,
            16.0
        );
        assert_eq!(
            styled[clamped.0 as usize].text_shadow.unwrap().color,
            ColorRgba::rgb(0x11, 0x22, 0x33)
        );

        let medium_log =
            std::fs::read_to_string(scope.path().join("medium.jsonl")).expect("medium.jsonl");
        let blur_lines = medium_log
            .lines()
            .filter(|line| line.contains("SHADOW_BLUR_PX"))
            .count();
        assert_eq!(blur_lines, 1);
    }

    #[test]
    fn resolves_animations_cascade_shorthand_and_longhands() {
        let _scope = ScopedThreadLogDir::new_temp("css_animations_cascade");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let a = doc.create_element("div", &[("id", "a")]).unwrap();
        let b = doc.create_element("div", &[("id", "b")]).unwrap();
        let c = doc.create_element("div", &[("id", "c")]).unwrap();
        let d = doc.create_element("div", &[("id", "d")]).unwrap();

        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, a).unwrap();
        doc.append_child(a, b).unwrap();
        doc.append_child(body, c).unwrap();
        doc.append_child(body, d).unwrap();

        let css = r#"
            #a {
                animation: fadeIn 400ms alternate 2;
                animation-direction: alternate-reverse;
            }
            #c {
                animation-name: none, pulse, slide;
                animation-duration: 100ms, 500ms;
                animation-iteration-count: infinite;
                animation-direction: reverse, normal;
            }
            #d {
                animation: spin 1s;
                animation: none;
            }
        "#;
        let sheet = parse_stylesheet(css, &limits).unwrap();
        let styled = compute_styles(&doc, &[sheet], &limits).unwrap();

        assert_eq!(
            styled[a.0 as usize].animations,
            vec![CssAnimationSpec {
                name: "fadeIn".to_string(),
                duration_ms: 400,
                iteration_count: AnimationIterationCount::Count(2.0),
                direction: AnimationDirection::AlternateReverse,
            }]
        );
        // Animations are not inherited
        assert!(styled[b.0 as usize].animations.is_empty());

        // Longhands cycle across indices and skip `none` while preserving index alignment
        assert_eq!(
            styled[c.0 as usize].animations,
            vec![
                CssAnimationSpec {
                    name: "pulse".to_string(),
                    duration_ms: 500,
                    iteration_count: AnimationIterationCount::Infinite,
                    direction: AnimationDirection::Normal,
                },
                CssAnimationSpec {
                    name: "slide".to_string(),
                    duration_ms: 100,
                    iteration_count: AnimationIterationCount::Infinite,
                    direction: AnimationDirection::Reverse,
                },
            ]
        );
        assert!(styled[d.0 as usize].animations.is_empty());
    }

    #[test]
    fn evaluates_animation_progress_and_interpolates_keyframes() {
        let _scope = ScopedThreadLogDir::new_temp("css_eval_keyframes");
        let limits = ResourceLimits::strict_for_tests(); // max_shadow_blur_px = 16

        let none_spec = CssAnimationSpec {
            name: "none".to_string(),
            duration_ms: 1000,
            iteration_count: AnimationIterationCount::One,
            direction: AnimationDirection::Normal,
        };
        assert_eq!(evaluate_animation_progress(&none_spec, 500), None);

        let zero_dur = CssAnimationSpec {
            name: "snap".to_string(),
            duration_ms: 0,
            iteration_count: AnimationIterationCount::One,
            direction: AnimationDirection::Normal,
        };
        assert_eq!(evaluate_animation_progress(&zero_dur, 0), Some((1.0, true)));
        let zero_dur_rev = CssAnimationSpec {
            direction: AnimationDirection::Reverse,
            ..zero_dur.clone()
        };
        assert_eq!(
            evaluate_animation_progress(&zero_dur_rev, 0),
            Some((0.0, true))
        );

        let zero_count = CssAnimationSpec {
            name: "skip".to_string(),
            duration_ms: 1000,
            iteration_count: AnimationIterationCount::Count(0.0),
            direction: AnimationDirection::Normal,
        };
        assert_eq!(evaluate_animation_progress(&zero_count, 100), None);

        let alt_spec = CssAnimationSpec {
            name: "pulse".to_string(),
            duration_ms: 1000,
            iteration_count: AnimationIterationCount::Count(2.5),
            direction: AnimationDirection::Alternate,
        };
        assert_eq!(
            evaluate_animation_progress(&alt_spec, 250),
            Some((0.25, false))
        );
        assert_eq!(
            evaluate_animation_progress(&alt_spec, 1250),
            Some((0.75, false))
        );
        assert_eq!(
            evaluate_animation_progress(&alt_spec, 3000),
            Some((0.5, true))
        );

        let inf_alt_rev = CssAnimationSpec {
            name: "loop".to_string(),
            duration_ms: 1000,
            iteration_count: AnimationIterationCount::Infinite,
            direction: AnimationDirection::AlternateReverse,
        };
        assert_eq!(
            evaluate_animation_progress(&inf_alt_rev, 250),
            Some((0.75, false))
        );
        assert_eq!(
            evaluate_animation_progress(&inf_alt_rev, 1250),
            Some((0.25, false))
        );

        let css = r#"
            @keyframes hero {
                50% {
                    opacity: 0.5;
                    background-color: #ff0000;
                    box-shadow: 0 10px 40px #000000;
                }
                to {
                    opacity: 1;
                    width: 200px;
                    height: 100px;
                    color: #0000ff;
                    transform: translate(40px, 20px) scale(2);
                    text-shadow: 2px 4px 8px currentcolor;
                }
            }
        "#;
        let sheet = parse_stylesheet(css, &limits).unwrap();
        let kf = &sheet.keyframes[0];
        let base = ComputedStyle {
            opacity: 0.0,
            width: Dimension::Px(100.0),
            height: Dimension::Px(50.0),
            color: ColorRgba::rgb(255, 0, 0),
            background_color: ColorRgba::rgb(0, 0, 255),
            ..ComputedStyle::default()
        };

        // Missing 0% endpoint uses base_style
        let at_0 = apply_keyframes_at_progress(&base, kf, 0.0, 16.0, &limits);
        assert_approx(at_0.opacity, 0.0);
        assert_eq!(at_0.width, Dimension::Px(100.0));
        assert_eq!(at_0.background_color, ColorRgba::rgb(0, 0, 255));
        assert_eq!(at_0.box_shadow, None);

        // At 0.5: opacity=0.5, width/height/transform halfway between base and 100%,
        // background-color=#ff0000, box-shadow blur clamped to 16px!
        let at_half = apply_keyframes_at_progress(&base, kf, 0.5, 16.0, &limits);
        assert_approx(at_half.opacity, 0.5);
        assert_eq!(at_half.width, Dimension::Px(150.0));
        assert_eq!(at_half.height, Dimension::Px(75.0));
        assert_eq!(at_half.background_color, ColorRgba::rgb(255, 0, 0));
        assert_eq!(at_half.color, ColorRgba::rgb(128, 0, 128));
        assert_eq!(
            at_half.transform.matrix(0.0, 0.0),
            [1.5, 0.0, 0.0, 1.5, 20.0, 10.0]
        );
        assert_eq!(
            at_half.box_shadow,
            Some(BoxShadowSpec {
                offset_x: 0.0,
                offset_y: 10.0,
                blur_radius: 16.0,
                spread_radius: 0.0,
                color: ColorRgba::BLACK,
                inset: false,
            })
        );
        assert_eq!(
            at_half.text_shadow,
            Some(TextShadowSpec {
                offset_x: 1.0,
                offset_y: 2.0,
                blur_radius: 4.0,
                color: ColorRgba::rgba(0, 0, 255, 128),
            })
        );

        // At 1.0: `background-color` and `box-shadow` omitted at 100% interpolate back to base_style
        let at_end = apply_keyframes_at_progress(&base, kf, 1.0, 16.0, &limits);
        assert_approx(at_end.opacity, 1.0);
        assert_eq!(at_end.width, Dimension::Px(200.0));
        assert_eq!(at_end.background_color, ColorRgba::rgb(0, 0, 255));
        assert_eq!(at_end.box_shadow, None);
        assert_eq!(
            at_end.text_shadow,
            Some(TextShadowSpec {
                offset_x: 2.0,
                offset_y: 4.0,
                blur_radius: 8.0,
                color: ColorRgba::rgb(0, 0, 255),
            })
        );
    }

    #[test]
    fn resolves_font_face_font_family_active_and_before_after_pseudos() {
        let scope = ScopedThreadLogDir::new_temp("css_m11_font_face_pseudo");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let badge = doc.create_element("span", &[("class", "badge")]).unwrap();
        let txt = doc.create_text("ok").unwrap();
        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, badge).unwrap();
        doc.append_child(badge, txt).unwrap();

        let css = r#"
            @font-face {
                font-family: "CustomSans";
                src: url("https://cdn.example/custom.ttf") format("truetype");
            }
            body { font-family: "CustomSans", sans-serif; color: #112233; }
            .badge:active { background-color: #ff0000; }
            .badge::before { content: "["; color: #00aa00; }
            .badge::after { content: "]"; }
        "#;
        let sheet = parse_stylesheet(css, &limits).expect("parse @font-face & pseudos");
        assert_eq!(sheet.font_faces.len(), 1);
        assert_eq!(sheet.font_faces[0].font_family, "CustomSans");
        assert_eq!(
            sheet.font_faces[0].src_url,
            "https://cdn.example/custom.ttf"
        );
        assert!(!scope.path().join("low.jsonl").exists());

        let state = InteractionState {
            active_node: Some(badge),
            ..InteractionState::default()
        };
        let styles = compute_styles_with_state(&doc, std::slice::from_ref(&sheet), &state, &limits)
            .expect("compute styles with :active");
        assert_eq!(
            styles[badge.0 as usize].font_family.as_deref(),
            Some("\"CustomSans\", sans-serif")
        );
        assert_eq!(
            styles[badge.0 as usize].background_color,
            ColorRgba::rgb(255, 0, 0)
        );
        assert_eq!(styles[badge.0 as usize].content, None);

        let pseudos = compute_pseudo_styles_with_state(&doc, &[sheet], &styles, &state, &limits)
            .expect("compute pseudo styles");
        let before = pseudos
            .get(&(badge, PseudoElement::Before))
            .expect("::before style");
        assert_eq!(before.content.as_deref(), Some("["));
        assert_eq!(before.color, ColorRgba::rgb(0, 0xaa, 0));
        assert_eq!(
            before.font_family.as_deref(),
            Some("\"CustomSans\", sans-serif")
        );

        let after = pseudos
            .get(&(badge, PseudoElement::After))
            .expect("::after style");
        assert_eq!(after.content.as_deref(), Some("]"));
        assert_eq!(after.color, ColorRgba::rgb(0x11, 0x22, 0x33));

        // Past max_web_fonts (2 in strict_for_tests) the extra @font-face is dropped with
        // WEB_FONTS, and the other rules of the sheet still apply.
        let overflow_css = r#"
            @font-face { font-family: "A"; src: url("a.ttf"); }
            @font-face { font-family: "B"; src: url("b.ttf"); }
            @font-face { font-family: "C"; src: url("c.ttf"); }
            p { color: red; }
        "#;
        let sheet = parse_stylesheet(overflow_css, &limits).expect("sheet keeps two faces");
        assert_eq!(sheet.font_faces.len(), 2);
        assert_eq!(sheet.rules.len(), 1);
        assert_eq!(sheet.dropped_rules.len(), 1);
        assert_eq!(sheet.dropped_rules[0].code, "WEB_FONTS");
    }

    #[test]
    fn cascades_radial_gradient_vs_linear_gradient_and_object_fit() {
        let scope = ScopedThreadLogDir::new_temp("css_m12_radial_object_fit");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let rad_box = doc
            .create_element("div", &[("id", "rad"), ("class", "box")])
            .unwrap();
        let lin_override = doc
            .create_element("div", &[("id", "lin-over"), ("class", "box")])
            .unwrap();
        let cleared = doc
            .create_element("div", &[("id", "cleared"), ("class", "box")])
            .unwrap();
        let img_parent = doc.create_element("div", &[("id", "img-parent")]).unwrap();
        let img_inherit = doc.create_element("img", &[("id", "img-inh")]).unwrap();
        let img_unset = doc.create_element("img", &[("id", "img-unset")]).unwrap();

        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, rad_box).unwrap();
        doc.append_child(body, lin_override).unwrap();
        doc.append_child(body, cleared).unwrap();
        doc.append_child(body, img_parent).unwrap();
        doc.append_child(img_parent, img_inherit).unwrap();
        doc.append_child(img_parent, img_unset).unwrap();

        let css = r#"
            .box {
                background-image: linear-gradient(90deg, #ff0000, #0000ff);
            }
            #rad {
                color: #123456;
                background-image: radial-gradient(circle closest-side at 20% 80%, currentcolor, #ffffff);
                object-fit: cover;
            }
            #lin-over {
                background: radial-gradient(#111111, #eeeeee);
                background: linear-gradient(to right, #00ff00, #0000ff);
                object-fit: contain;
            }
            #cleared {
                background-image: radial-gradient(#111111, #eeeeee);
                background: #abcdef;
            }
            #img-parent {
                object-fit: cover;
            }
            #img-inh {
                object-fit: inherit;
            }
            #img-unset {
                object-fit: unset;
            }
        "#;
        let sheet = parse_stylesheet(css, &limits).expect("parse radial + object-fit");
        let styles = compute_styles(&doc, &[sheet], &limits).expect("compute styles");
        assert!(!scope.path().join("low.jsonl").exists());

        // `#rad` overrides `.box` linear-gradient with radial-gradient and resolves `currentcolor`.
        let rad_style = &styles[rad_box.0 as usize];
        assert!(rad_style.background_gradient.is_none());
        let rg = rad_style
            .background_radial_gradient
            .as_ref()
            .expect("radial gradient");
        assert_eq!(rg.stops.len(), 2);
        assert_eq!(rg.stops[0].color, ColorRgba::rgb(0x12, 0x34, 0x56));
        assert_eq!(rg.stops[1].color, ColorRgba::WHITE);
        assert_eq!(rad_style.object_fit, ObjectFit::Cover);

        // `#lin-over` overrides earlier radial-gradient with later linear-gradient.
        let lin_style = &styles[lin_override.0 as usize];
        assert!(lin_style.background_radial_gradient.is_none());
        assert!(lin_style.background_gradient.is_some());
        assert_eq!(lin_style.object_fit, ObjectFit::Contain);

        // `#cleared` sets solid color background shorthand, clearing radial-gradient.
        let cleared_style = &styles[cleared.0 as usize];
        assert!(cleared_style.background_radial_gradient.is_none());
        assert!(cleared_style.background_gradient.is_none());
        assert_eq!(
            cleared_style.background_color,
            ColorRgba::rgb(0xab, 0xcd, 0xef)
        );
        assert_eq!(cleared_style.object_fit, ObjectFit::Fill);

        // `object-fit` is non-inherited: `inherit` copies parent, `unset` resets to Fill.
        assert_eq!(styles[img_inherit.0 as usize].object_fit, ObjectFit::Cover);
        assert_eq!(styles[img_unset.0 as usize].object_fit, ObjectFit::Fill);
    }

    #[test]
    fn recompute_styles_for_state_change_handles_not_and_is_selectors() {
        let _log_scope = ScopedThreadLogDir::new_temp("css_m12_recompute_not_is");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let html = doc.create_element("html", &[]).unwrap();
        let body = doc.create_element("body", &[]).unwrap();
        let input = doc.create_element("input", &[("class", "field")]).unwrap();
        let hint = doc.create_element("span", &[("class", "hint")]).unwrap();

        doc.append_child(root, html).unwrap();
        doc.append_child(html, body).unwrap();
        doc.append_child(body, input).unwrap();
        doc.append_child(body, hint).unwrap();

        let css = r#"
            .field { color: #111111; }
            .field:not(:focus) { background-color: #dddddd; }
            .field:is(:focus) { background-color: #ffffff; }
            .hint { color: #555555; }
            .field:not(:focus) + .hint { opacity: 0.5; }
            .field:is(:focus) + .hint { opacity: 1.0; }
        "#;
        let sheet = parse_stylesheet(css, &limits).expect("parse :not/:is dynamic");
        let sheets = [sheet];
        let initial_state = InteractionState::default();
        let prev_styles =
            compute_styles_with_state(&doc, &sheets, &initial_state, &limits).unwrap();
        assert_eq!(
            prev_styles[input.0 as usize].background_color,
            ColorRgba::rgb(0xdd, 0xdd, 0xdd)
        );
        assert_approx(prev_styles[hint.0 as usize].opacity, 0.5);

        let focused_state = InteractionState {
            focused_node: Some(input),
            ..InteractionState::default()
        };
        let next_styles = recompute_styles_for_state_change(
            &doc,
            &sheets,
            &prev_styles,
            &initial_state,
            &focused_state,
            &limits,
        )
        .unwrap();
        assert_eq!(
            next_styles[input.0 as usize].background_color,
            ColorRgba::WHITE
        );
        assert_approx(next_styles[hint.0 as usize].opacity, 1.0);
    }

    #[test]
    fn isolation_property_parses_without_inheriting_and_logs_invalid() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("css_isolation");
        let limits = ResourceLimits::strict_for_tests();
        let mut doc = Document::new(limits);
        let root = doc.root();
        let parent = doc.create_element("div", &[("class", "iso")]).unwrap();
        let child = doc.create_element("span", &[]).unwrap();
        let reset = doc.create_element("div", &[("class", "auto")]).unwrap();
        let invalid = doc.create_element("div", &[("class", "bad")]).unwrap();
        doc.append_child(root, parent).unwrap();
        doc.append_child(parent, child).unwrap();
        doc.append_child(root, reset).unwrap();
        doc.append_child(root, invalid).unwrap();

        let sheet = parse_stylesheet(
            ".iso { isolation: isolate; } .auto { isolation: isolate; isolation: auto; } .bad { isolation: bogus; }",
            &limits,
        )
        .unwrap();
        let styles = compute_styles(&doc, &[sheet], &limits).unwrap();
        assert!(styles[parent.0 as usize].isolation);
        assert!(!styles[child.0 as usize].isolation);
        assert!(!styles[reset.0 as usize].isolation);
        assert!(!styles[invalid.0 as usize].isolation);
    }
}
