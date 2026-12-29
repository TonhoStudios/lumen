//! ES modules: evaluation, specifier resolution and live exports.

use super::*;

/// The module whose body is running: what its `export` statements and relative `import()`
/// specifiers refer to.
#[derive(Debug, Clone)]
pub(super) struct RunningModule {
    /// The namespace object that receives the exports.
    pub(super) exports: usize,
    pub(super) url: String,
}

/// JSON modules are kept apart from scripts of the same URL.
fn json_module_key(url: &str) -> String {
    format!("json {url}")
}

/// Whether `stmt` names another module, which runs first.
const fn requests_module(stmt: &Stmt) -> bool {
    matches!(
        stmt,
        Stmt::ImportDecl { .. }
            | Stmt::ExportAll { .. }
            | Stmt::ExportNamed {
                source: Some(_),
                ..
            }
    )
}

/// Separates what an `export` statement runs from the names it exports, as only ordinary
/// statements can hold an `await`.
fn split_export(stmt: Stmt) -> Vec<Stmt> {
    /// Not a name scripts can write.
    const DEFAULT: &str = "%default";
    match stmt {
        Stmt::ExportDecl { stmt, names } => {
            let export = Stmt::ExportNamed {
                specifiers: names,
                source: None,
                module_type: None,
            };
            if matches!(*stmt, Stmt::FnDecl(_)) {
                vec![export]
            } else {
                vec![*stmt, export]
            }
        }
        Stmt::ExportDefault(value) => vec![
            Stmt::VarDecl {
                pattern: BindingPattern::Ident(DEFAULT.to_string().into()),
                init: Some(value),
                is_var: false,
            },
            Stmt::ExportNamed {
                specifiers: vec![ExportSpecifier {
                    local: DEFAULT.to_string(),
                    exported: "default".to_string(),
                }],
                source: None,
                module_type: None,
            },
        ],
        other => vec![other],
    }
}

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
        let referrer = self
            .current_script_element
            .map(|script| ScriptReferrer::of_element(doc, script))
            .unwrap_or_default();
        let outer = std::mem::replace(&mut self.module_referrer, referrer);
        let mut res = self.eval_module_source(doc, source, &module_url, url.is_none());
        self.module_referrer = outer;
        if let Err(ref mut err) = res {
            enrich_error_line_col(&mut err.message, source);
        }
        self.leave_script_task();
        res
    }

    /// Evaluates the module at `module_url`, or the text of a `<script type="module">` of the
    /// document at that URL when it is `inline`. Each inline module runs, though all of them
    /// have the URL of the document, and none can be imported.
    pub(super) fn eval_module_source(
        &mut self,
        doc: &mut Document,
        source: &str,
        module_url: &str,
        inline: bool,
    ) -> Result<ScriptValue, LumenError> {
        self.module_failure = None;
        let result = if inline {
            let document = self.modules.remove(module_url);
            let result = self.eval_module_inner(doc, source, module_url);
            match document {
                Some(module) => self.modules.insert(module_url.to_string(), module),
                None => self.modules.remove(module_url),
            };
            result
        } else {
            self.eval_module_inner(doc, source, module_url)
        };
        let failure = self.module_failure.take();
        let Err(err) = result else {
            return result;
        };
        // The module that failed may be one that this module imports.
        let (abort, script) = match failure {
            Some((value, script)) => (EvalAbort::JsThrow(value), Some(script)),
            None => (EvalAbort::Lumen(err.clone()), None),
        };
        let mut fuel = self.begin_step_budget();
        let mut micro_budget =
            BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
        let handled = self
            .report_uncaught(doc, abort, script, &mut fuel, 0)
            .is_ok();
        self.drain_microtasks_and_observers(doc, &mut fuel, &mut micro_budget, None)?;
        if handled {
            Ok(ScriptValue::Undefined)
        } else {
            Err(err)
        }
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
        if module_url != self.location_href {
            self.set_next_script_source(module_url);
        }
        self.current_script = self.register_script(module_url.to_string(), source);
        let prev_url = self.current_script_url.replace(module_url.to_string());
        let prev_origins = std::mem::take(&mut self.active_origins);
        self.module_exports_stack.push(ns_id);
        self.scopes
            .push(Scope::new(crate::scope::Bindings::default()));

        let result = (|| -> Result<ScriptValue, LumenError> {
            // A script that imports this module reports the error: name the module it is in.
            let program = tokenize(source, &self.limits)
                .and_then(|tokens| {
                    crate::parser::parse_module_with_source(&tokens, source, &self.limits)
                })
                .map_err(|mut err| {
                    enrich_error_line_col(&mut err.message, source);
                    let name = module_url.split(['?', '#']).next().unwrap_or(module_url);
                    err.with_context(format!("module {name}"))
                })?;
            let mut fuel = self.begin_step_budget();
            let mut micro_budget =
                BudgetCounter::new(LimitKind::Microtasks, self.limits.max_microtasks);
            crate::ast::visit_var_names(&program.statements, |name| {
                self.declare_undefined_for_kind(&crate::JsStr::from(name), true)
            });
            self.hoist_fn_decls(&program.statements)?;
            self.link_own_exports(&program.statements);
            // The modules this one needs run before any of its own code.
            let (requests, body): (Vec<Stmt>, Vec<Stmt>) = program
                .statements
                .into_iter()
                .filter(|stmt| !matches!(stmt, Stmt::FnDecl(_)))
                .partition(requests_module);
            self.run_module_statements(doc, &requests, &mut fuel)?;
            let body: Vec<Stmt> = body.into_iter().flat_map(split_export).collect();
            match crate::suspend::lower_body(&body, true, false) {
                None => self.run_module_statements(doc, &body, &mut fuel)?,
                Some(suspendable) => {
                    let module = RunningModule {
                        exports: ns_id,
                        url: module_url.to_string(),
                    };
                    self.run_async_module(doc, suspendable, module, &mut fuel, &mut micro_budget)?;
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

    fn run_module_statements(
        &mut self,
        doc: &mut Document,
        statements: &[Stmt],
        fuel: &mut BudgetCounter,
    ) -> Result<(), LumenError> {
        for stmt in statements {
            match self.exec_stmt(doc, stmt, fuel, 0, None, false)?.0 {
                ControlFlow::None => {}
                ControlFlow::Throw(err_val) => {
                    let err = uncaught_throw_error(self, &err_val);
                    self.module_failure = Some((err_val, self.current_script));
                    return Err(err);
                }
                ControlFlow::Return(_) | ControlFlow::Break(_) | ControlFlow::Continue(_) => break,
            }
        }
        Ok(())
    }

    pub(super) fn set_promise_handled(&mut self, promise: &ScriptValue, handled: bool) {
        if let Some(entry) = arena_promise_id(promise).and_then(|id| self.promises.get_mut(id)) {
            entry.handled = handled;
        }
    }

    /// Makes the exports of the module about to run point at its variables, so modules that
    /// import each other in a circle see functions at once and other values once they are set.
    fn link_own_exports(&mut self, statements: &[Stmt]) {
        let Some(scope) = self.scopes.last().cloned() else {
            return;
        };
        for stmt in statements {
            let (Stmt::ExportDecl { names, .. }
            | Stmt::ExportNamed {
                specifiers: names,
                source: None,
                ..
            }) = stmt
            else {
                continue;
            };
            for ExportSpecifier { local, exported } in names {
                self.set_active_module_live_export(exported, scope.clone(), local);
            }
        }
    }

    /// Runs a module body with an `await` at its top level, like the body of an async
    /// function. It waits for downloads, as the modules that import it need its exports, but
    /// not for timers and events: then the module goes on when they come.
    fn run_async_module(
        &mut self,
        doc: &mut Document,
        suspendable: Arc<crate::ast::CoList>,
        module: RunningModule,
        fuel: &mut BudgetCounter,
        micro_budget: &mut BudgetCounter,
    ) -> Result<(), LumenError> {
        let function = Arc::new(crate::ast::FnNode {
            suspendable: Some(suspendable),
            is_async: true,
            is_strict: true,
            ..crate::ast::FnNode::default()
        });
        let scopes = self.scopes[1..].to_vec();
        let origin = self.code_origin(0);
        let promise = self
            .start_coroutine(
                doc,
                function,
                scopes,
                None,
                origin,
                Some(module),
                fuel,
                0,
                None,
            )
            .map_err(|abort| abort_to_lumen_error(self, abort))?;
        // A failure while this waits is the error of the module, not an unhandled rejection.
        self.set_promise_handled(&promise, true);
        loop {
            self.drain_microtasks_and_observers(doc, fuel, micro_budget, None)?;
            match self.inspect_settled_promise(&promise) {
                Some((true, _)) => return Ok(()),
                Some((false, reason)) => {
                    return Err(uncaught_throw_error(self, &reason));
                }
                None if self.has_pending_fetches() => {
                    self.poll_fetches()?;
                    if self.has_pending_fetches() {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
                None => {
                    self.set_promise_handled(&promise, false);
                    return Ok(());
                }
            }
        }
    }

    pub(super) fn active_module_base_url(&self) -> &str {
        // Per ECMAScript GetActiveScriptOrModule, a function's own defining script/module
        // takes precedence over whatever outer script invoked it (e.g. a dynamic `import()`
        // or `import.meta.url` inside a module callback called from an inline script).
        if let Some(origin) = self.active_origins.last() {
            if let Some(name) = self.script_names.get(origin.script as usize) {
                if name.starts_with("http://")
                    || name.starts_with("https://")
                    || name.starts_with("file://")
                {
                    return name.as_str();
                }
            }
        }
        if let Some(url) = self.current_script_url.as_deref() {
            return url;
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

    /// The specifier and the module type of `import(specifier, options)`.
    pub(super) fn import_request(
        &mut self,
        doc: &mut Document,
        specifier: ScriptValue,
        options: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
        mut event: Option<&mut EventRuntimeState>,
    ) -> Result<(String, Option<String>), EvalAbort> {
        let specifier = self.to_text(doc, specifier, fuel, depth, event.as_deref_mut())?;
        if matches!(options, ScriptValue::Undefined) {
            return Ok((specifier, None));
        }
        if !options.is_object() {
            return Err(self.method_type_error("import() options must be an object".into()));
        }
        let mut attributes = ScriptValue::Undefined;
        for name in ["with", "assert"] {
            attributes = self.read_script_property(
                doc,
                &options,
                &ReceiverKey::Named(name),
                fuel,
                depth,
                event.as_deref_mut(),
            )?;
            if !matches!(attributes, ScriptValue::Undefined) {
                break;
            }
        }
        if matches!(attributes, ScriptValue::Undefined) {
            return Ok((specifier, None));
        }
        if !attributes.is_object() {
            return Err(self.method_type_error("import() attributes must be an object".into()));
        }
        let module_type = self.read_script_property(
            doc,
            &attributes,
            &ReceiverKey::Named("type"),
            fuel,
            depth,
            event,
        )?;
        match module_type {
            ScriptValue::Undefined => Ok((specifier, None)),
            ScriptValue::String(text) => Ok((specifier, Some(text.to_string()))),
            _ => Err(self.method_type_error("import() attribute 'type' must be a string".into())),
        }
    }

    pub(super) fn load_module_by_specifier(
        &mut self,
        doc: &mut Document,
        specifier: &str,
        module_type: Option<&str>,
    ) -> Result<ScriptValue, LumenError> {
        let json = match module_type {
            None => false,
            Some("json") => true,
            Some(other) => {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "MODULE_TYPE_UNSUPPORTED",
                    format!(
                        "module type '{}' is not supported",
                        truncate_chars(other, 64)
                    ),
                ));
            }
        };
        let resolved_url = self.resolve_module_url(specifier)?;
        let key = if json {
            json_module_key(&resolved_url)
        } else {
            resolved_url.clone()
        };
        if let Some(cached) = self.modules.get(&key).cloned() {
            return Ok(cached);
        }
        if resolved_url
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
        {
            let (_status, body) =
                decode_fetch_data_url(&resolved_url, self.limits.max_script_bytes).map_err(
                    |(code, msg)| record(ErrorTier::Medium, Subsystem::Script, code, msg),
                )?;
            return self.eval_typed_module(doc, &body, &resolved_url, json);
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
            return self.eval_typed_module(doc, &body, &resolved_url, json);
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
            referrer: self.module_referrer.clone(),
            document_url: Some(self.location_href.clone()),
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
        self.eval_typed_module(doc, &resp.body, &resolved_url, json)
    }

    fn eval_typed_module(
        &mut self,
        doc: &mut Document,
        source: &str,
        module_url: &str,
        json: bool,
    ) -> Result<ScriptValue, LumenError> {
        if !json {
            return self.eval_module_inner(doc, source, module_url);
        }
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
        let value = crate::dom_api::parse_json_value(self, source).map_err(|err| {
            let name = module_url.split(['?', '#']).next().unwrap_or(module_url);
            err.with_context(format!("JSON module {name}"))
        })?;
        let namespace = self.alloc_plain_object(vec![("default".to_string(), value)])?;
        self.modules
            .insert(json_module_key(module_url), namespace.clone());
        Ok(namespace)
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
                if let Some((_, val)) = props.find_entry(name) {
                    return val.clone();
                }
            }
        }
        ScriptValue::Undefined
    }
}
