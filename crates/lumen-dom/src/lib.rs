#![forbid(unsafe_code)]

//! Arena-backed DOM tree and string interner for Lumen.

mod interner;
mod tree;

pub use interner::{Atom, StringInterner};
pub use tree::{
    Attribute, CanvasSurface, Document, DomChanges, ElementData, Node, NodeId, NodeKind,
    ScriptSource, StylesheetSource, SHADOW_ROOT_TAG,
};
