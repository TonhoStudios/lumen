#![forbid(unsafe_code)]

//! Safe CSS3 tokenizer, selector matcher, cascade, and computed style engine for Lumen.

mod ancestor_filter;
mod bounded;
pub mod cascade;
mod color;
mod container;
mod css_string;
mod custom_properties;
mod element_styles;
mod grid;
mod hints;
mod image_source;
mod layers;
pub mod media;
pub mod parser;
mod restyle;
mod rule_edit;
mod rule_index;
mod rule_text;
pub mod selectors;
mod svg_properties;
mod transform;
pub mod types;
pub mod ua;

pub use bounded::{BoundedLength, Bounds, Linear};
pub use cascade::{
    apply_keyframes_at_progress, compute_pseudo_styles_for_nodes,
    compute_pseudo_styles_for_nodes_prepared, compute_pseudo_styles_prepared,
    compute_pseudo_styles_with_state, compute_styles, compute_styles_prepared,
    compute_styles_with_state, evaluate_animation_progress, recompute_styles_for_state_change,
    PreparedSheets,
};
pub use container::{
    sheets_have_container_queries, ContainerSizes, ContainerSpec, ContainerType, SizedContainer,
};
pub use custom_properties::CustomProperties;
pub use element_styles::ElementStyles;
pub use image_source::{image_source, image_sources, ImageSource};
pub use media::media_query_matches;
pub use parser::{
    is_known_property, parse_css_color, parse_inline_declarations, parse_radial_gradient,
    parse_stylesheet, parse_stylesheet_with_media,
};
pub use restyle::{restyle, restyle_prepared, restyle_prepared_detailed, Restyle, RestyleScope};
pub use rule_edit::{
    declaration_block, inner_rule, with_declaration, with_declarations, with_inner_rule,
    with_prelude, without_declaration,
};
pub use rule_text::{split_declarations, split_rules, DeclarationText, RuleText};
pub use selectors::{
    parse_selector, parse_selector_list, AttributeCase, AttributeMatchOp, AttributeSelector,
    Combinator, CompoundSelector, InteractionState, Nth, PseudoClass, PseudoElement, Selector,
    SelectorPart, SelectorTarget,
};
pub use svg_properties::SvgProperties;
pub use transform::{
    CssTransform, IndividualTransform, IndividualTransforms, LengthPercentage, TransformFunction,
    TransformMatrix, TransformOrigin,
};
pub use types::{
    AlignItems, AnimationDirection, AnimationIterationCount, AspectRatio, AutoEdges, BoxShadowSpec,
    BoxSizing, Clear, ColorRgba, ColorScheme, CompatStyle, ComputedStyle, ContainerQuery,
    CornerRadii, CssAnimationSpec, CssTransitionSpec, Declaration, Dimension, Display, Edges,
    FlexDirection, FlexWrap, Float, FontFaceRule, GradientLayer, GradientStop, GridArea, GridAreas,
    GridAutoFlow, GridAutoRepeat, GridLine, GridLineNames, GridNamedLines, GridPlacement,
    GridTrack, GridTrackSize, JustifyContent, KeyframeStop, KeyframesRule, LineClamp,
    LinearGradient, ListStyleType, MediaContext, ObjectFit, Outline, OutlineStyle, Overflow,
    OverflowWrap, Position, RadialGradient, Rule, Spacing, Specificity, Stylesheet, TextAlign,
    TextDecoration, TextIndent, TextShadowSpec, TextTransform, TilePlacement, TileSize,
    VerticalAlign, Visibility, WhiteSpace, WordBreak, FOCUS_RING_COLOR,
};
pub use ua::{default_ua_stylesheet, DEFAULT_UA_CSS};

#[cfg(test)]
mod shadow_tests;
