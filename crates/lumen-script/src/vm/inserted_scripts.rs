//! `<script>` elements that scripts insert into the document (`appendChild(script)`), which is
//! how bundles load their chunks and how loaders such as WhatsApp's bootloader start the app.
//!
//! An inserted script runs once, after the script that inserted it and its microtasks, like an
//! `async` script: its `src` is fetched through the host's fetch resolver as a no-cors script
//! request (`data:` sources are decoded in memory), or its text is run when it has no `src`.
//! `document.currentScript` is the element while it runs, and then the element's `onload`
//! handler and `load` listeners run (`error` when the source could not be loaded). Scripts the
//! document's parser created are marked as started by the host and never run again here.

use lumen_dom::{Document, NodeId};
use lumen_error::{record, report_error, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind};

use super::inserted_stylesheets::{stylesheet_href, LinkOutcome};
use super::parallel_loads::BATCH;
use super::{
    construct_event, decode_fetch_data_url, ScriptContext, ScriptFetchKind, ScriptFetchRequest,
    ScriptReferrer, ScriptValue,
};

/// Whether the `type` attribute of a script element names JavaScript (as the parser checks).
fn is_javascript_type(raw_type: Option<&str>) -> bool {
    raw_type.is_none_or(|raw| {
        let t = raw.trim();
        t.is_empty()
            || t.eq_ignore_ascii_case("text/javascript")
            || t.eq_ignore_ascii_case("application/javascript")
            || t.eq_ignore_ascii_case("application/x-javascript")
            || t.eq_ignore_ascii_case("javascript")
            || t.eq_ignore_ascii_case("module")
    })
}

fn is_data_url(src: &str) -> bool {
    src.get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
}

/// A script element that holds or names JavaScript.
struct InsertedScript {
    src: Option<String>,
    is_module: bool,
}

/// FNV-1a hash of a script URL without its query, so logs name a source without the URL.
fn source_id(src: &str) -> u64 {
    let reference = src.split(['?', '#']).next().unwrap_or_default();
    reference.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

impl ScriptContext {
    /// Marks script elements as already started: the host runs the parser's scripts itself.
    pub fn mark_scripts_started(&mut self, nodes: impl IntoIterator<Item = NodeId>) {
        self.started_scripts.extend(nodes);
    }

    /// Whether the script element `node` has started, or never will.
    pub(crate) fn is_script_started(&self, node: NodeId) -> bool {
        self.started_scripts.contains(&node)
    }

    /// Errors of inserted scripts not yet handed to the host.
    pub(super) fn take_inserted_script_errors(&mut self) -> Vec<LumenError> {
        std::mem::take(&mut self.inserted_script_errors)
    }

    /// Queues the script elements that `added` brought into the document.
    pub(super) fn note_inserted_scripts(&mut self, doc: &Document, added: &[NodeId]) {
        for &root in added {
            if !doc.is_connected(root) {
                continue;
            }
            for node in std::iter::once(root).chain(doc.descendants(root)) {
                let is_script_or_link = doc.tag_name(node).is_some_and(|name| {
                    name.eq_ignore_ascii_case("script") || name.eq_ignore_ascii_case("link")
                });
                if is_script_or_link && self.started_scripts.insert(node) {
                    self.pending_scripts.push(node);
                    if self.parallel_loads.is_some() {
                        self.load_early(doc, &[node]);
                    }
                }
            }
        }
    }

    pub(super) fn has_pending_scripts(&self) -> bool {
        !self.pending_scripts.is_empty() && !self.running_inserted_scripts
    }

    /// Runs the scripts inserted since the last call, in insertion order.
    pub(super) fn run_inserted_scripts(&mut self, doc: &mut Document) {
        if self.running_inserted_scripts {
            return;
        }
        self.running_inserted_scripts = true;
        while !self.pending_scripts.is_empty() {
            let queued = std::mem::take(&mut self.pending_scripts);
            for (index, &node) in queued.iter().enumerate() {
                // Top up the bounded set of downloads ahead.
                if self.parallel_loads.is_some()
                    && (index % BATCH == 0 || self.early_responses.len() < BATCH / 2)
                {
                    let end = (index + BATCH).min(queued.len());
                    self.load_early(doc, &queued[index..end]);
                }
                self.run_inserted_script(doc, node);
                self.discard_early_response(node);
            }
        }
        self.running_inserted_scripts = false;
    }

    /// How the script element `node` runs, or `None` when it does not hold JavaScript.
    fn inserted_script(&self, doc: &Document, node: NodeId) -> Option<InsertedScript> {
        // `script.type = ...` may be stored as a property instead of the attribute.
        let type_property = match self.node_script_property(doc, node, "type") {
            Some(ScriptValue::String(value)) => Some(value),
            _ => None,
        };
        let script_type = doc.get_attribute(node, "type").or(type_property.as_deref());
        if !is_javascript_type(script_type) || doc.is_fallback_script(node) {
            return None;
        }
        Some(InsertedScript {
            src: doc
                .get_attribute(node, "src")
                .map(str::trim)
                .filter(|src| !src.is_empty())
                .map(str::to_string),
            is_module: script_type.is_some_and(|value| value.trim().eq_ignore_ascii_case("module")),
        })
    }

    /// What the inserted element `node` asks the host for.
    pub(super) fn inserted_source(
        &self,
        doc: &Document,
        node: NodeId,
    ) -> Option<(ScriptFetchKind, String)> {
        if doc.tag_name(node)?.eq_ignore_ascii_case("link") {
            let href = stylesheet_href(doc, node)?;
            return Some((ScriptFetchKind::Style, href.to_string()));
        }
        let src = self.inserted_script(doc, node)?.src?;
        (!is_data_url(&src)).then_some((ScriptFetchKind::Script, src))
    }

    fn run_inserted_script(&mut self, doc: &mut Document, node: NodeId) {
        if doc
            .tag_name(node)
            .is_some_and(|name| name.eq_ignore_ascii_case("link"))
        {
            let kind = match self.load_inserted_link(doc, node) {
                LinkOutcome::Other | LinkOutcome::Loaded => "load",
                LinkOutcome::Failed => "error",
            };
            self.fire_script_event(doc, node, kind);
            return;
        }
        let Some(InsertedScript { src, is_module }) = self.inserted_script(doc, node) else {
            return;
        };
        let number = self.inserted_script_count.saturating_add(1);
        let label = match &src {
            Some(src) => format!("inserted script #{number} (source {:016x})", source_id(src)),
            None => format!("inserted script #{number}"),
        };
        if let Err(violation) = check_limit(
            LimitKind::ExternalScripts,
            number,
            self.limits.max_external_scripts,
        ) {
            if !self.inserted_script_limit_logged {
                self.inserted_script_limit_logged = true;
                self.note_inserted_error(LumenError::new(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    format!("{label} did not run: {violation}"),
                ));
            }
            return;
        }
        self.inserted_script_count = number;
        let source = match &src {
            Some(src) => {
                match self.load_inserted_script(src, ScriptReferrer::of_element(doc, node)) {
                    Ok(source) => source,
                    Err(err) => {
                        self.note_inserted_error(LumenError::new(
                            ErrorTier::Low,
                            err.subsystem,
                            err.code,
                            format!("{label} was not loaded and did not run: {}", err.message),
                        ));
                        self.fire_script_event(doc, node, "error");
                        return;
                    }
                }
            }
            None => doc.text_content(node),
        };
        if !source.trim().is_empty() {
            self.set_next_script_name(label.clone());
            if let Some(src) = &src {
                self.set_next_script_source(src);
            }
            // `document.currentScript` is null while a module runs.
            let previous = std::mem::replace(
                &mut self.current_script_element,
                (!is_module).then_some(node),
            );
            let result = if is_module {
                self.next_script_name = None;
                let url = match &src {
                    Some(src) => super::resolve_relative_http_url(&self.location_href, src)
                        .unwrap_or_else(|| src.clone()),
                    None => self.location_href.clone(),
                };
                let referrer = ScriptReferrer::of_element(doc, node);
                let outer = std::mem::replace(&mut self.module_referrer, referrer);
                let result = self.eval_module_source(doc, &source, &url, src.is_none());
                self.module_referrer = outer;
                result
            } else {
                self.eval_inserted_source(doc, &source)
            };
            self.current_script_element = previous;
            if let Err(err) = result {
                let err = LumenError::new(
                    err.tier,
                    err.subsystem,
                    err.code,
                    format!("{label}: {}", err.message),
                );
                self.note_inserted_error(err);
            }
        }
        if src.is_some() {
            let prev = self.current_script_element.take();
            self.fire_script_event(doc, node, "load");
            self.current_script_element = prev;
        }
    }

    fn eval_inserted_source(
        &mut self,
        doc: &mut Document,
        source: &str,
    ) -> Result<ScriptValue, LumenError> {
        let name = self
            .next_script_name
            .take()
            .unwrap_or_else(|| "inserted script".to_string());
        let previous = self.current_script;
        let replacement = Self::script_override(&name);
        let source = replacement.as_deref().unwrap_or(source);
        self.current_script = self.register_script(name, source);
        let result = self.eval_script_source(doc, source);
        self.current_script = previous;
        result
    }

    /// The text of the script at `src`: decoded from a `data:` URL, or fetched by the host.
    fn load_inserted_script(
        &mut self,
        src: &str,
        referrer: ScriptReferrer,
    ) -> Result<String, LumenError> {
        if is_data_url(src) {
            return decode_fetch_data_url(src, self.limits.max_script_bytes)
                .map(|(_, body)| body)
                .map_err(|(code, message)| {
                    record(ErrorTier::Medium, Subsystem::Script, code, message)
                });
        }
        let Some(resolver) = self.fetch_resolver.0.clone() else {
            return Err(record(
                ErrorTier::Low,
                Subsystem::Script,
                "INSERTED_SCRIPT_NO_NETWORK",
                "no network is available to load an inserted script",
            ));
        };
        let request = ScriptFetchRequest {
            url: src.to_string(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
            kind: ScriptFetchKind::Script,
            referrer,
            document_url: Some(self.location_href.clone()),
        };
        let response = self.load_for_element(&resolver, &request)?;
        if !(200..300).contains(&response.status) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "INSERTED_SCRIPT_HTTP_STATUS",
                format!("the server answered HTTP {}", response.status),
            ));
        }
        Ok(response.body)
    }

    /// Runs the element's `on<kind>` handler and its `kind` listeners.
    pub(super) fn fire_script_event(&mut self, doc: &mut Document, node: NodeId, kind: &str) {
        let mut fuel = self.begin_step_budget();
        let event =
            match construct_event(self, &[ScriptValue::String(kind.to_string().into())], false) {
                Ok(event) => event,
                Err(err) => {
                    report_error(&err);
                    return;
                }
            };
        if let Err(err) = self.dispatch_script_event(doc, node, &[event], &mut fuel, 0, None) {
            self.report_inserted_script_abort(err, kind);
        }
    }

    fn report_inserted_script_abort(&mut self, err: super::EvalAbort, kind: &str) {
        let err = match err {
            super::EvalAbort::Lumen(err) => err,
            super::EvalAbort::JsThrow(value) => super::uncaught_throw_error(self, &value),
        };
        let err = LumenError::new(
            err.tier,
            err.subsystem,
            err.code,
            format!("'{kind}' handler of an inserted script: {}", err.message),
        );
        self.note_inserted_error(err);
    }

    /// Logs an error of an inserted script, saying which one; while the document loads it is
    /// also handed to the host with the document's other warnings.
    pub(super) fn note_inserted_error(&mut self, err: LumenError) {
        report_error(&err);
        if !self.readiness.started {
            self.inserted_script_errors.push(err);
        }
    }
}
