#![forbid(unsafe_code)]

//! Arena-backed DOM tree and string interner for Lumen.

mod interner;
mod tree;

pub use interner::{Atom, StringInterner};
pub use tree::DocumentElement;
pub use tree::{
    Attribute, CanvasSurface, DetailedDomChanges, Document, DomChangeEntry, DomChanges,
    ElementData, Node, NodeId, NodeKind, ScriptSource, StylesheetSource, SHADOW_ROOT_TAG,
};
