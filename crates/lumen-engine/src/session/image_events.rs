//! The `load` and `error` events of `<img>` elements.
//!
//! Images are fetched by the engine, not by scripts, so the session tells the page how each
//! one turned out: once an `<img>`'s source is in the image cache it fires `load`, once the
//! source was tried and is not there it fires `error`. Each element hears about each source
//! once. Pages depend on this: React's `onLoad` hides the placeholder drawn over a picture,
//! lazy loaders and galleries reveal images when they arrive.

use super::*;
use lumen_script::ImageOutcome;

/// How many times one call lets image handlers change the page and fire events for images
/// those changes brought in.
const MAX_IMAGE_EVENT_ROUNDS: usize = 4;

/// The `<img>` elements of `doc` whose source has settled since they were last told, with
/// how it settled.
pub(super) fn settled_images(
    doc: &Document,
    images: &HashMap<String, LayoutImage>,
    state: &ImageState,
    told: &HashMap<NodeId, String>,
    media: &MediaContext,
) -> Vec<(NodeId, String, ImageOutcome)> {
    let mut settled = Vec::new();
    for index in 0..doc.node_count() {
        let id = NodeId(u32::try_from(index).unwrap_or(u32::MAX));
        if !doc.is_connected(id) {
            continue;
        }
        let Some(source) = lumen_css::image_source(doc, id, media) else {
            continue;
        };
        let src = source.url.as_str();
        if told.get(&id).is_some_and(|last| last == src) {
            continue;
        }
        let outcome = if let Some(image) = images.get(src) {
            let (width, height) = source.natural_size(image.width, image.height);
            ImageOutcome::Loaded {
                width: width.round() as u32,
                height: height.round() as u32,
            }
        } else if state.was_attempted(src) {
            ImageOutcome::Failed
        } else {
            continue;
        };
        settled.push((id, src.to_owned(), outcome));
    }
    settled
}

impl NavigatorSession {
    /// Fires `load`/`error` on every `<img>` whose source settled since it was last told and
    /// re-renders when the handlers changed the page, repeating for images that brought in.
    /// Returns whether it re-rendered.
    pub(super) fn fire_image_events(&mut self, include_png: bool) -> Result<bool, LumenError> {
        let mut rendered = false;
        for _ in 0..MAX_IMAGE_EVENT_ROUNDS {
            if !self.fire_image_events_once() {
                break;
            }
            self.document_mutated();
            let _ = self.render_current_internal(include_png, true)?;
            rendered = true;
        }
        Ok(rendered)
    }

    /// One round of [`Self::fire_image_events`]; returns whether the handlers changed the DOM.
    fn fire_image_events_once(&mut self) -> bool {
        if !std::mem::take(&mut self.images_unsettled) {
            return false;
        }
        let settled = match self.current_doc.as_ref() {
            Some(doc) => settled_images(
                doc,
                &self.images,
                &self.image_state,
                &self.told_images,
                &MediaContext::new(self.options.width, self.options.height),
            ),
            None => return false,
        };
        if settled.is_empty() {
            return false;
        }
        self.ensure_layout_rects_synced();
        let origin = self.document_origin(self.base_url.as_ref());
        let (Some(doc), Some(ctx)) = (self.current_doc.as_mut(), self.script_ctx.as_mut()) else {
            return false;
        };
        ctx.set_origin(&origin);
        ctx.set_viewport_size(self.options.width, self.options.height);
        ctx.clear_dom_mutated();
        for (id, src, outcome) in settled {
            if self.told_images.len() >= self.options.limits.max_images_per_document
                && !self.told_images.contains_key(&id)
            {
                break;
            }
            if let Err(err) = with_script_stack(ctx, "an image event", |ctx| {
                ctx.fire_image_outcome(doc, id, &src, outcome);
            }) {
                if self.document_warnings.len() < 256 {
                    self.document_warnings.push(err);
                }
            }
            self.told_images.insert(id, src);
        }
        self.local_storage_snapshot = ctx.local_storage_snapshot();
        let mutated = ctx.dom_mutated();
        ctx.clear_dom_mutated();
        mutated
    }
}
