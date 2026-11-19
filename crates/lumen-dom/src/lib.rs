#![forbid(unsafe_code)]

//! Arena-backed DOM tree and string interner for Lumen.

mod interner;
mod tree;

pub use interner::{Atom, StringInterner};
pub use tree::{Attribute, Document, ElementData, Node, NodeId, NodeKind, StylesheetSource};
