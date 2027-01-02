//! Accessors the engine uses to configure a context and read its state.

use super::*;

impl ScriptContext {
    /// Sets the layout viewport dimensions exposed via `window.innerWidth` and
    /// `window.innerHeight`.
    pub fn set_viewport_size(&mut self, width: u32, height: u32) {
        if self.viewport_size() != (width, height) {
            self.computed_styles.invalidate();
            self.intersection_pending = self.intersection_active;
        }
        self.viewport_width = width;
        self.viewport_height = height;
    }

    /// Document rectangles are measured before the root viewport is scrolled.
    pub fn set_intersection_scroll(&mut self, x: f32, y: f32) {
        if self.intersection_scroll != (x, y) {
            self.intersection_scroll = (x, y);
            self.intersection_pending = self.intersection_active;
        }
    }

    /// Whether an observer needs a layout sample on the next frame.
    #[must_use]
    pub fn has_pending_intersections(&self) -> bool {
        self.intersection_pending
    }

    /// Supplies the query containers of the page as its last layout sized them, which
    /// `getComputedStyle` uses for `@container` rules.
    pub fn set_container_sizes(&mut self, sizes: lumen_css::ContainerSizes) {
        self.computed_styles.set_containers(sizes);
    }

    /// Supplies local external stylesheets fetched for this document.
    pub fn set_external_stylesheets(&mut self, stylesheets: &HashMap<String, String>) {
        self.computed_styles.set_external(stylesheets);
        self.rule_lists.clear();
    }

    /// Installs what lays the page out when a script measures it. Without one, scripts read
    /// the rectangles the host recorded last.
    pub fn set_page_layout(&mut self, layout: Arc<std::sync::Mutex<dyn PageLayout>>) {
        self.page_layout = Some(layout);
    }

    /// Lays the page out if it changed since its last layout, before `node` is measured.
    pub(crate) fn settle_layout(&mut self, doc: &mut Document, node: NodeId) {
        if doc.is_layout_current() || !doc.is_connected(node) {
            return;
        }
        let Some(layout) = self.page_layout.clone() else {
            return;
        };
        // The time goes to the layout's own limit, not to that of the script.
        let containers = lumen_limits::waiting(|| {
            let mut layout = layout.lock().ok()?;
            layout.lay_out(doc, self.computed_styles.external())
        });
        if let Some(containers) = containers {
            self.set_container_sizes(containers);
        }
    }

    pub(crate) fn get_computed_style(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
    ) -> Result<ScriptValue, LumenError> {
        let Some(ScriptValue::Element(node)) = args.first() else {
            return Err(self.guarded_record(
                "SCRIPT_TYPE_ERROR",
                "SCRIPT_TYPE_IN_TRY",
                format!(
                    "getComputedStyle expects an element {}",
                    self.describe_origin()
                ),
            ));
        };
        if doc.tag_name(*node).is_none() {
            return Err(self.guarded_record(
                "SCRIPT_TYPE_ERROR",
                "SCRIPT_TYPE_IN_TRY",
                format!(
                    "getComputedStyle expects an element node {}",
                    self.describe_origin()
                ),
            ));
        }
        // The second argument names a pseudo-element; anything else asks for the element.
        let pseudo = match args.get(1) {
            Some(ScriptValue::String(name)) => {
                let bare = name.strip_prefix("::").or_else(|| name.strip_prefix(':'));
                match bare.map(str::to_ascii_lowercase).as_deref() {
                    Some("before") => Some(lumen_css::PseudoElement::Before),
                    Some("after") => Some(lumen_css::PseudoElement::After),
                    Some("placeholder") => Some(lumen_css::PseudoElement::Placeholder),
                    _ => None,
                }
            }
            _ => None,
        };
        self.settle_layout(doc, *node);
        let (properties, bytes, cached) =
            self.computed_styles
                .object_for_element(doc, *node, pseudo, self.viewport_size())?;
        for (_, value) in properties.iter() {
            if !cached
                || matches!(value, ScriptValue::String(text) if text.len() >= heap::LARGE_STRING_THRESHOLD)
            {
                self.charge_large_string(value)?;
            }
        }
        self.alloc_heap(bytes)?;
        Ok(ScriptValue::Object(properties))
    }

    /// Returns the layout viewport dimensions `(width, height)` in CSS pixels.
    #[must_use]
    pub const fn viewport_size(&self) -> (u32, u32) {
        (self.viewport_width, self.viewport_height)
    }

    /// Returns the active Web Storage origin key.
    #[must_use]
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// Sets `document.referrer`: the address the server was told the document was reached from,
    /// empty when it was told none.
    pub fn set_document_referrer(&mut self, referrer: &str) {
        self.document_referrer = referrer.to_owned();
    }

    pub(crate) fn document_referrer(&self) -> &str {
        &self.document_referrer
    }

    /// Sets the active Web Storage origin used to isolate `localStorage` and `sessionStorage`.
    pub fn set_origin(&mut self, origin: &str) {
        let trimmed = origin.trim();
        self.origin = if trimmed.is_empty() {
            "local://document".to_owned()
        } else {
            trimmed.to_owned()
        };
    }

    /// Returns the [`ResourceLimits`] enforced by this scripting context.
    #[must_use]
    pub const fn limits(&self) -> &ResourceLimits {
        &self.limits
    }

    /// Returns `true` if any DOM mutation occurred during the most recent evaluation or dispatch.
    #[must_use]
    pub const fn dom_mutated(&self) -> bool {
        self.dom_mutated
    }

    /// Clears the dirty DOM mutation flag after the host re-renders.
    pub fn clear_dom_mutated(&mut self) {
        self.dom_mutated = false;
    }

    /// Returns captured `console.log`/`warn`/`error` output messages.
    #[must_use]
    pub fn console_logs(&self) -> &[String] {
        &self.console_logs
    }

    /// Returns tracked dynamic heap bytes consumed within this scripting context.
    #[must_use]
    pub fn heap_bytes_used(&self) -> usize {
        self.heap_bytes_used.saturating_sub(
            self.heap_released
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    pub(crate) const fn host_fn_ids(&self) -> HostFnIds {
        self.host_fns
    }

    pub(crate) fn global_var(&self, name: &str) -> Option<ScriptValue> {
        self.scopes.first().and_then(|scope| scope.get(name))
    }

    pub(crate) fn set_global_var(
        &mut self,
        name: &str,
        val: ScriptValue,
    ) -> Result<(), LumenError> {
        self.charge_large_string(&val)?;
        self.alloc_heap(name.len().saturating_add(estimate_value_bytes(&val)))?;
        let replaced = self
            .scopes
            .first()
            .and_then(|global_scope| global_scope.insert(name.to_owned().into(), val));
        if let Some(old) = replaced {
            self.release_heap(name.len().saturating_add(estimate_value_bytes(&old)));
        }
        Ok(())
    }

    pub(crate) fn set_runtime_location_href(&mut self, href: String) {
        self.location_href = href;
    }
}
