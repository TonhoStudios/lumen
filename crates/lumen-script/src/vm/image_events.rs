//! The `load` and `error` events of `<img>` elements, fired by the host once it knows whether
//! an image's source could be fetched and decoded.
//!
//! Pages wait for these events: React's `onLoad` hides the placeholder drawn over an image,
//! lazy-loading libraries swap `data-src` in, galleries reveal a picture once it has arrived.
//! The host fires an event once per element and source; the element remembers the outcome
//! (`__lumen_image` holds the loaded source and its natural size) so that `complete`,
//! `naturalWidth` and `naturalHeight` describe the real image.

use lumen_dom::{Document, NodeId};
use lumen_error::report_error;

use super::{ScriptContext, ScriptValue};

/// The outcome of fetching and decoding an image's source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageOutcome {
    /// The image was decoded; its natural width and height in pixels.
    Loaded { width: u32, height: u32 },
    /// The source could not be fetched or decoded.
    Failed,
}

impl ScriptContext {
    /// Records how the image `src` of the `<img>` element `node` turned out and fires the
    /// element's `onload`/`onerror` handler and `load`/`error` listeners (the events do not
    /// bubble). Microtasks the handlers queue run before this returns.
    pub fn fire_image_outcome(
        &mut self,
        doc: &mut Document,
        node: NodeId,
        src: &str,
        outcome: ImageOutcome,
    ) {
        let (kind, width, height) = match outcome {
            ImageOutcome::Loaded { width, height } => ("load", width, height),
            ImageOutcome::Failed => ("error", 0, 0),
        };
        let record = ScriptValue::Object(
            vec![
                ("src".to_owned(), ScriptValue::String(src.to_owned().into())),
                ("ok".to_owned(), ScriptValue::Bool(kind == "load")),
                ("width".to_owned(), ScriptValue::Number(f64::from(width))),
                ("height".to_owned(), ScriptValue::Number(f64::from(height))),
            ]
            .into(),
        );
        if let Err(err) = self.set_node_script_property(node, "__lumen_image", record) {
            report_error(&err);
            return;
        }
        self.enter_script_task(doc);
        self.fire_script_event(doc, node, kind);
        self.leave_script_task();
    }
}
