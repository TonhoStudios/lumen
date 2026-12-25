//! Downloads the scripts and style sheets of elements inserted together at the same time.
//!
//! Only the downloads run in parallel. The document thread waits for them and then runs the
//! elements in insertion order, as it does without this. The host turns it on with
//! [`ScriptContext::enable_parallel_loads`], whose check runs on the document thread before any
//! other thread asks for something.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;

use lumen_dom::{Document, NodeId};
use lumen_error::LumenError;

use super::{
    ScriptContext, ScriptFetchKind, ScriptFetchRequest, ScriptFetchResponse, ScriptReferrer,
};

/// The most requests at once.
const WORKERS: usize = 4;

/// The most elements whose responses are held in memory before they run.
pub(super) const BATCH: usize = 16;

type Response = Result<ScriptFetchResponse, LumenError>;

/// A response an element of the batch in progress asks for later.
#[derive(Debug, Clone)]
pub(super) struct EarlyResponse {
    request: ScriptFetchRequest,
    response: Response,
}

impl ScriptContext {
    /// Lets elements inserted together load at the same time, when `authorize` says that this
    /// thread may use the network.
    pub fn enable_parallel_loads(&mut self, authorize: fn() -> Result<(), LumenError>) {
        self.parallel_loads = Some(authorize);
    }

    /// Asks for what `nodes` need, when that is more than one thing.
    pub(super) fn load_early(&mut self, doc: &Document, nodes: &[NodeId]) {
        self.early_responses.clear();
        let (Some(authorize), Some(resolver)) =
            (self.parallel_loads, self.fetch_resolver.0.clone())
        else {
            return;
        };
        // Past the limits nothing loads, so nothing is asked for.
        let mut scripts = self
            .limits
            .max_external_scripts
            .saturating_sub(self.inserted_script_count);
        let mut sheets = self
            .limits
            .max_subresources_per_document
            .saturating_sub(self.inserted_stylesheets.count());
        let mut requests: Vec<ScriptFetchRequest> = Vec::new();
        for &node in nodes {
            let Some((kind, url)) = self.inserted_source(doc, node) else {
                continue;
            };
            let left = match kind {
                ScriptFetchKind::Style => &mut sheets,
                _ => &mut scripts,
            };
            if *left == 0 {
                continue;
            }
            *left -= 1;
            let request = ScriptFetchRequest {
                url,
                method: "GET".to_string(),
                headers: Vec::new(),
                body: None,
                kind,
                referrer: ScriptReferrer::of_element(doc, node),
                document_url: Some(self.location_href.clone()),
            };
            if !requests.contains(&request) {
                requests.push(request);
            }
        }
        if requests.len() < 2 || authorize().is_err() {
            return;
        }
        let responses: Vec<OnceLock<Response>> = requests.iter().map(|_| OnceLock::new()).collect();
        let next = AtomicUsize::new(0);
        let origin = self.origin.as_str();
        let work = || {
            while let Some((request, response)) = {
                let index = next.fetch_add(1, Ordering::Relaxed);
                requests.get(index).zip(responses.get(index))
            } {
                let _ = response.set(resolver(origin, request));
            }
        };
        lumen_limits::waiting(|| {
            std::thread::scope(|scope| {
                let workers: Vec<_> = (0..WORKERS.min(requests.len()))
                    .filter_map(|_| {
                        std::thread::Builder::new()
                            .name("lumen-load".into())
                            .spawn_scoped(scope, work)
                            .ok()
                    })
                    .collect();
                for worker in workers {
                    // What a failed worker leaves out is asked for again when its element runs.
                    let _ = worker.join();
                }
            });
        });
        self.early_responses = requests
            .into_iter()
            .zip(responses)
            .filter_map(|(request, response)| {
                Some(EarlyResponse {
                    request,
                    response: response.into_inner()?,
                })
            })
            .collect();
    }

    /// The response to `request`: the one loaded early, or a new one.
    pub(super) fn load_for_element(
        &mut self,
        resolver: &super::FetchResolver,
        request: &ScriptFetchRequest,
    ) -> Response {
        let early = self
            .early_responses
            .iter()
            .position(|early| early.request == *request);
        match early {
            Some(index) => self.early_responses.swap_remove(index).response,
            None => resolver(&self.origin, request),
        }
    }
}
