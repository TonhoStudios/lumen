#![forbid(unsafe_code)]

//! Safe CSS3 tokenizer, selector matcher, cascade, and computed style engine for Lumen.

pub mod cascade;
pub mod parser;
pub mod selectors;
pub mod types;
pub mod ua;

pub use cascade::{compute_styles, compute_styles_with_state};
pub use parser::{
    parse_css_color, parse_inline_declarations, parse_stylesheet, parse_stylesheet_with_media,
};
pub use selectors::{
    parse_selector, parse_selector_list, AttributeMatchOp, AttributeSelector, Combinator,
    CompoundSelector, InteractionState, PseudoClass, Selector, SelectorPart,
};
pub use types::{
    AlignItems, AutoEdges, BoxSizing, ColorRgba, ComputedStyle, CornerRadii, CssTransform2D,
    CssTransitionSpec, Declaration, Dimension, Display, Edges, FlexDirection, FlexWrap,
    GradientStop, GridTrackSize, JustifyContent, LinearGradient, MediaContext, Overflow, Position,
    Rule, Specificity, Stylesheet, TextAlign,
};
pub use ua::{default_ua_stylesheet, DEFAULT_UA_CSS};
