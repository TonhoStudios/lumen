//! Starts downloading the scripts and style sheets that scripts insert as soon as they are
//! inserted, so independent downloads overlap each other and the execution of earlier scripts.
//!
//! Only the downloads run in parallel. The document thread runs the elements in insertion
//! order. The host turns it on with [`ScriptContext::enable_parallel_loads`], whose check runs
//! on the document thread before any other thread asks for something.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use lumen_dom::{Document, NodeId};
use lumen_error::LumenError;

use super::{
    ScriptContext, ScriptFetchKind, ScriptFetchRequest, ScriptFetchResponse, ScriptReferrer,
};

/// The most elements whose responses are held in memory before they run.
pub(super) const BATCH: usize = 16;

/// The most response bytes kept ahead; once reached, further elements load when they run.
const MAX_PREFETCHED_BYTES: usize = 16 * 1024 * 1024;

type Response = Result<ScriptFetchResponse, LumenError>;

/// A response an inserted element asks for later.
#[derive(Debug, Clone)]
pub(super) struct EarlyResponse {
    node: NodeId,
    origin: String,
    request: ScriptFetchRequest,
    response: Arc<OnceLock<Response>>,
}

impl ScriptContext {
    /// Lets inserted elements load ahead and at the same time, when `authorize` says that this
    /// thread may use the network.
    pub fn enable_parallel_loads(&mut self, authorize: fn() -> Result<(), LumenError>) {
        self.parallel_loads = Some(authorize);
    }

    /// Starts the downloads of `nodes` without waiting for them.
    pub(super) fn load_early(&mut self, doc: &Document, nodes: &[NodeId]) {
        let (Some(authorize), Some(resolver)) =
            (self.parallel_loads, self.fetch_resolver.0.clone())
        else {
            return;
        };
        let mut authorized = false;
        for &node in nodes {
            if self.early_responses.len() >= BATCH {
                break;
            }
            if self.early_responses.iter().any(|early| early.node == node) {
                continue;
            }
            let Some((kind, url)) = self.inserted_source(doc, node) else {
                continue;
            };
            // Past the limits nothing loads, so nothing is asked for.
            let style = kind == ScriptFetchKind::Style;
            let queued = self
                .early_responses
                .iter()
                .filter(|early| (early.request.kind == ScriptFetchKind::Style) == style)
                .count();
            let left = if style {
                self.limits
                    .max_subresources_per_document
                    .saturating_sub(self.inserted_stylesheets.count())
            } else {
                self.limits
                    .max_external_scripts
                    .saturating_sub(self.inserted_script_count)
            };
            if queued >= left {
                continue;
            }
            let held = self
                .early_responses
                .iter()
                .filter_map(|early| early.response.get()?.as_ref().ok())
                .fold(0usize, |sum, response| {
                    sum.saturating_add(response.body.len())
                        .saturating_add(response.binary_body.as_ref().map_or(0, Vec::len))
                });
            if held >= MAX_PREFETCHED_BYTES {
                break;
            }
            if !authorized {
                if authorize().is_err() {
                    return;
                }
                authorized = true;
            }
            let request = ScriptFetchRequest {
                url,
                method: "GET".to_string(),
                headers: Vec::new(),
                body: None,
                kind,
                referrer: ScriptReferrer::of_element(doc, node),
                document_url: Some(self.location_href.clone()),
            };
            let Some(response) = crate::background_fetch::start_prefetch(
                Arc::clone(&resolver),
                self.origin.clone(),
                request.clone(),
                self.early_responses.len(),
                BATCH,
            ) else {
                break;
            };
            self.early_responses.push(EarlyResponse {
                node,
                origin: self.origin.clone(),
                request,
                response,
            });
        }
    }

    /// The response to `request`: the one started early, or a new one.
    pub(super) fn load_for_element(
        &mut self,
        resolver: &super::FetchResolver,
        request: &ScriptFetchRequest,
    ) -> Response {
        let early = self
            .early_responses
            .iter()
            .position(|early| early.request == *request && early.origin == self.origin);
        let Some(index) = early else {
            return resolver(&self.origin, request);
        };
        let early = self.early_responses.swap_remove(index);
        if early.response.get().is_none() {
            lumen_limits::waiting(|| {
                while early.response.get().is_none() {
                    let seen = crate::background_fetch::completion_generation();
                    if early.response.get().is_none() {
                        crate::background_fetch::wait_for_any_completion(
                            seen,
                            Duration::from_millis(25),
                        );
                    }
                }
            });
        }
        match early.response.get() {
            Some(response) => response.clone(),
            None => resolver(&self.origin, request),
        }
    }

    /// Drops what was loaded ahead for an element that has run and did not use it.
    pub(super) fn discard_early_response(&mut self, node: NodeId) {
        self.early_responses.retain(|early| early.node != node);
    }
}
