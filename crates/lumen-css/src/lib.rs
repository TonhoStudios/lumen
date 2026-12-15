#![forbid(unsafe_code)]

//! Safe CSS3 tokenizer, selector matcher, cascade, and computed style engine for Lumen.

pub mod cascade;
mod element_styles;
mod hints;
mod layers;
pub mod media;
pub mod parser;
mod rule_index;
pub mod selectors;
pub mod types;
pub mod ua;

pub use cascade::{
    apply_keyframes_at_progress, compute_pseudo_styles_with_state, compute_styles,
    compute_styles_with_state, evaluate_animation_progress, recompute_styles_for_state_change,
};
pub use element_styles::ElementStyles;
pub use media::media_query_matches;
pub use parser::{
    is_known_property, parse_css_color, parse_inline_declarations, parse_radial_gradient,
    parse_stylesheet, parse_stylesheet_with_media,
};
pub use selectors::{
    parse_selector, parse_selector_list, AttributeCase, AttributeMatchOp, AttributeSelector,
    Combinator, CompoundSelector, InteractionState, Nth, PseudoClass, PseudoElement, Selector,
    SelectorPart, SelectorTarget,
};
pub use types::{
    AlignItems, AnimationDirection, AnimationIterationCount, AutoEdges, BoxShadowSpec, BoxSizing,
    Clear, ColorRgba, ComputedStyle, CornerRadii, CssAnimationSpec, CssTransform2D,
    CssTransitionSpec, Declaration, Dimension, Display, Edges, FlexDirection, FlexWrap, Float,
    FontFaceRule, GradientStop, GridTrackSize, JustifyContent, KeyframeStop, KeyframesRule,
    LinearGradient, MediaContext, ObjectFit, Overflow, Position, RadialGradient, Rule, Specificity,
    Stylesheet, TextAlign, TextShadowSpec, TextTransform, Visibility, WhiteSpace,
};
pub use ua::{default_ua_stylesheet, DEFAULT_UA_CSS};

#[cfg(test)]
mod shadow_tests;
