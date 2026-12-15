//! ES modules: evaluation, specifier resolution and live exports.

use super::*;

impl ScriptContext {
    /// Evaluates an ES module from `source` with optional `url`, returning its namespace object.
    pub fn eval_module(
        &mut self,
        doc: &mut Document,
        source: &str,
        url: Option<&str>,
    ) -> Result<ScriptValue, LumenError> {
        // A module's URL is absolute: `src` attributes arrive as written (`/app.js`).
        let module_url = match url {
            Some(u) if u.contains("://") || u.starts_with("data:") => u.to_string(),
            Some(u) => resolve_relative_http_url(&self.location_href, u.trim())
                .unwrap_or_else(|| u.to_string()),
            None => self.location_href.clone(),
        };
        self.enter_script_task(doc);
        let mut res = self.eval_module_inner(doc, source, &module_url);
        if let Err(ref mut err) = res {
            enrich_error_line_col(&mut err.message, source);
        }
        self.leave_script_task();
        res
    }

    pub(super) fn eval_module_inner(
        &mut self,
        doc: &mut Document,
        source: &str,
        module_url: &str,
    ) -> Result<ScriptValue, LumenError> {
        if let Some(cached) = self.modules.get(module_url).cloned() {
            return Ok(cached);
        }
        let replacement = Self::script_override(module_url);
        let source = replacement.as_deref().unwrap_or(source);
        let next_bytes = self.total_script_bytes.saturating_add(source.len());
        if let Err(violation) = check_limit(
            LimitKind::ScriptBytes,
            next_bytes,
            self.limits.max_script_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        self.total_script_bytes = next_bytes;

        let ns_val = self.alloc_plain_object(Vec::new())?;
        let ScriptValue::ObjectRef(ns_id) = ns_val else {
            return Ok(ScriptValue::Undefined);
        };
        self.modules.insert(module_url.to_string(), ns_val.clone());

        let prev_script_name = self.current_script;
        self.current_script = self.register_script(module_url.to_string(), source);
        let prev_url = self.current_script_url.replace(module_url.to_string());
        let prev_origins = std::mem::take(&mut self.active_origins);
        self.module_exports_stack.push(ns_id);
        self.scopes.push(Scope::new(HashMap::new()));

        let result = (|| -> Result<ScriptValue, LumenError> {
            let tokens = tokenize(source, &self.limits)?;
            let program = crate::parser::parse_module(&tokens, &self.limits)?;
            let mut fuel = BudgetCounter::new(LimitKind::ScriptSteps, self.limits.max_script_steps);
            let mut micro_budget =
                BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
            crate::ast::visit_var_names(&program.statements, |name| {
                self.declare_undefined_for_kind(name, true)
            });
            self.hoist_fn_decls(&program.statements)?;
            for stmt in &program.statements {
                if matches!(stmt, Stmt::FnDecl(_)) {
                    continue;
                }
                let (cf, _) = self.exec_stmt(doc, stmt, &mut fuel, 0, None, false)?;
                match cf {
                    ControlFlow::None => {}
                    ControlFlow::Throw(err_val) => {
                        return Err(uncaught_throw_error(self, &err_val));
                    }
                    ControlFlow::Return(_) | ControlFlow::Break(_) | ControlFlow::Continue(_) => {
                        break
                    }
                }
            }
            // Microtasks run only once the outermost module graph has finished evaluating, so
            // a task never sees the half-initialised namespace of a module still in progress.
            if self.module_exports_stack.len() == 1 {
                let _ =
                    self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)?;
            }
            Ok(ns_val)
        })();

        self.scopes.pop();
        self.module_exports_stack.pop();
        self.active_origins = prev_origins;
        self.current_script_url = prev_url;
        self.current_script = prev_script_name;
        if result.is_err() {
            self.modules.remove(module_url);
        }
        result
    }

    pub(super) fn active_module_base_url(&self) -> &str {
        if let Some(url) = self.current_script_url.as_deref() {
            return url;
        }
        if let Some(origin) = self.active_origins.last() {
            if let Some(name) = self.script_names.get(origin.script as usize) {
                if name.starts_with("http://") || name.starts_with("https://") {
                    return name.as_str();
                }
            }
        }
        &self.location_href
    }

    /// Merges the import map `json` (the text of a `<script type="importmap">`) into the
    /// document's map; its relative addresses resolve against the document URL.
    pub fn add_import_map(&mut self, json: &str) -> Result<(), LumenError> {
        let base = self.location_href.clone();
        self.import_map
            .merge_json(json, &base, resolve_relative_http_url)
            .map(|_| ())
            .map_err(|err| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "IMPORT_MAP_INVALID",
                    format!("import map ignored: {}", err.0),
                )
            })
    }

    /// Resolves a module specifier through the import map, then against the importing
    /// module's URL. A bare specifier (`react`) the import map does not name is an error.
    pub(super) fn resolve_module_url(&self, specifier: &str) -> Result<String, LumenError> {
        let trimmed = specifier.trim();
        let base = self.active_module_base_url();
        let lower = trimmed.to_ascii_lowercase();
        let as_url = if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("data:")
            || lower.starts_with("blob:")
        {
            Some(trimmed.to_string())
        } else if import_map::is_url_like(trimmed) {
            resolve_relative_http_url(base, trimmed)
        } else {
            None
        };
        if !self.import_map.is_empty() {
            if let Some(mapped) = self.import_map.resolve(trimmed, as_url.as_deref(), base) {
                return Ok(mapped);
            }
        }
        if let Some(url) = as_url {
            return Ok(url);
        }
        let why = if import_map::is_url_like(trimmed) {
            format!("relative module specifier '{trimmed}' cannot resolve against '{base}'")
        } else if self.import_map.is_empty() {
            format!(
                "bare module specifier '{trimmed}' needs an import map, and the document has none"
            )
        } else {
            format!("bare module specifier '{trimmed}' is not named by the document's import map")
        };
        Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "MODULE_RESOLVE_ERROR",
            why,
        ))
    }

    pub(super) fn load_module_by_specifier(
        &mut self,
        doc: &mut Document,
        specifier: &str,
    ) -> Result<ScriptValue, LumenError> {
        let resolved_url = self.resolve_module_url(specifier)?;
        if let Some(cached) = self.modules.get(&resolved_url).cloned() {
            return Ok(cached);
        }
        if let Some((status, body)) = self.fetch_resources.get(&resolved_url).cloned() {
            if status >= 400 {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "MODULE_LOAD_ERROR",
                    format!("module '{resolved_url}' returned HTTP {status}"),
                ));
            }
            return self.eval_module_inner(doc, &body, &resolved_url);
        }
        let Some(resolver) = self.fetch_resolver.0.clone() else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "MODULE_LOAD_ERROR",
                format!("no fetch resolver configured for module '{resolved_url}'"),
            ));
        };
        let req = ScriptFetchRequest {
            url: resolved_url.clone(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
            kind: ScriptFetchKind::Script,
        };
        let resp = resolver(&resolved_url, &req)?;
        if resp.status >= 400 {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "MODULE_LOAD_ERROR",
                format!("module '{resolved_url}' returned HTTP {}", resp.status),
            ));
        }
        self.eval_module_inner(doc, &resp.body, &resolved_url)
    }

    pub(super) fn set_active_module_export(
        &mut self,
        name: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        if let Some(&ns_id) = self.module_exports_stack.last() {
            self.set_plain_property(ns_id, name, value)?;
        }
        Ok(())
    }

    pub(super) fn set_active_module_live_export(
        &mut self,
        exported: &str,
        source_scope: Scope,
        local: &str,
    ) {
        if let Some(&ns_id) = self.module_exports_stack.last() {
            self.module_live_exports
                .entry(ns_id)
                .or_default()
                .insert(exported.to_string(), (source_scope, local.to_string()));
        }
    }

    pub(super) fn lookup_module_live_export(
        &self,
        ns_val: &ScriptValue,
        name: &str,
    ) -> Option<(Scope, String)> {
        if let ScriptValue::ObjectRef(id) = ns_val {
            return self
                .module_live_exports
                .get(id)
                .and_then(|m| m.get(name))
                .cloned();
        }
        None
    }

    pub(super) fn read_module_export(&self, ns_val: &ScriptValue, name: &str) -> ScriptValue {
        if let Some((scope, local)) = self.lookup_module_live_export(ns_val, name) {
            return scope.get(&local).unwrap_or(ScriptValue::Undefined);
        }
        if let ScriptValue::ObjectRef(id) = ns_val {
            if let Some(props) = self.plain_objects.get(*id) {
                if let Some((_, val)) = props.iter().find(|(k, _)| k == name) {
                    return val.clone();
                }
            }
        }
        ScriptValue::Undefined
    }
}
