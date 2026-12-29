//! `fetch()`: requests, host-resolved responses and polling.

use super::*;

/// The media type a `data:` URL declares (`data:image/png;base64,...`), or the default one.
fn data_url_media_type(url: &str) -> String {
    let declared = url.get(5..).and_then(|rest| rest.split(',').next());
    let mut declared = declared.unwrap_or_default().trim();
    if let Some((before, encoding)) = declared.rsplit_once(';') {
        if encoding.trim().eq_ignore_ascii_case("base64") {
            declared = before;
        }
    }
    match declared {
        "" => "text/plain;charset=US-ASCII".to_string(),
        parameters if parameters.starts_with(';') => format!("text/plain{parameters}"),
        declared => declared.to_ascii_lowercase(),
    }
}

impl ScriptContext {
    /// Registers an offline or host-fetched response for `fetch(url)` inside the sandboxed VM
    /// within URL, HTTP body, and per-document subresource budgets.
    pub fn register_fetch_response(
        &mut self,
        url: &str,
        status: u16,
        body: &str,
    ) -> Result<(), LumenError> {
        let trimmed = url.trim();
        if let Err(violation) = check_limit(
            LimitKind::UrlBytes,
            trimmed.len(),
            self.limits.max_url_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        if let Err(violation) = check_limit(
            LimitKind::HttpBodyBytes,
            body.len(),
            self.limits.max_http_body_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        if !self.fetch_resources.contains_key(trimmed) {
            if let Err(violation) = check_limit(
                LimitKind::SubresourcesPerDocument,
                self.fetch_resources.len().saturating_add(1),
                self.limits.max_subresources_per_document,
            ) {
                return Err(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    violation.kind.as_str(),
                    violation.to_string(),
                ));
            }
        }
        self.fetch_resources
            .insert(trimmed.to_owned(), (status, body.to_owned()));
        Ok(())
    }

    /// Installs or clears a host-supplied resolver for live `http://`/`https://` `fetch()` calls.
    pub fn set_fetch_resolver(&mut self, resolver: Option<FetchResolver>) {
        self.early_responses.clear();
        // The script waits while the host answers, which is no work of its own.
        self.fetch_resolver = HostFetchHook(resolver.map(|resolver| -> FetchResolver {
            Arc::new(move |origin, request| lumen_limits::waiting(|| resolver(origin, request)))
        }));
    }

    /// Allows live promise-based fetches to complete on subsequent window ticks.
    pub fn enable_interactive_fetch(&mut self, authorize: fn() -> Result<(), LumenError>) {
        self.interactive_fetch = Some(authorize);
    }

    /// Whether the host should continue polling for live responses.
    pub fn has_pending_fetches(&self) -> bool {
        !self.pending_fetches.is_empty() || !self.pending_xhrs.is_empty()
    }

    /// Waits up to `max_wait` for in-flight background `fetch()` and async `XMLHttpRequest`
    /// jobs to finish, delivering each completed response and draining its microtasks as soon
    /// as it arrives.
    pub fn wait_for_pending_fetches(
        &mut self,
        doc: &mut Document,
        max_wait: std::time::Duration,
    ) -> Result<(), LumenError> {
        if !self.has_pending_fetches() || max_wait.is_zero() {
            return Ok(());
        }
        let started = std::time::Instant::now();
        while self.has_pending_fetches() {
            let seen = crate::background_fetch::completion_generation();
            let before = self.pending_fetches.len() + self.pending_xhrs.len();
            self.poll_fetches()?;
            let after = self.pending_fetches.len() + self.pending_xhrs.len();
            if after != before || self.pending_microtask_count() > 0 || self.has_pending_scripts() {
                self.drain_microtasks(doc)?;
            }
            if !self.has_pending_fetches() {
                break;
            }
            let Some(remaining) = max_wait.checked_sub(started.elapsed()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            if after == before {
                let step = remaining.min(std::time::Duration::from_millis(50));
                lumen_limits::waiting(|| {
                    let _ = crate::background_fetch::wait_for_any_completion(seen, step);
                });
            }
        }
        Ok(())
    }

    pub(super) fn poll_fetches(&mut self) -> Result<(), LumenError> {
        let mut i = 0;
        while i < self.pending_fetches.len() {
            let pending = &self.pending_fetches[i];
            if pending
                .signal
                .and_then(|id| self.abort_signals.get(id))
                .is_some_and(|s| s.aborted)
            {
                let pid = pending.promise;
                self.pending_fetches.remove(i);
                self.settle_promise(
                    pid,
                    false,
                    ScriptValue::String("AbortError: The operation was aborted".into()),
                )?;
                continue;
            }
            if pending.result.get().is_none() {
                i += 1;
                continue;
            }
            let pending = self.pending_fetches.remove(i);
            let result = pending.result.get().expect("completed request");
            let value = match result {
                Ok(response) => self.fetch_response_value(response.clone()),
                Err(err) => Err(err.clone()),
            };
            match value {
                Ok(response) => self.settle_promise(pending.promise, true, response)?,
                Err(err) => self.settle_promise(
                    pending.promise,
                    false,
                    ScriptValue::String(err.code.to_string().into()),
                )?,
            }
        }
        self.poll_pending_xhrs()?;
        Ok(())
    }

    pub(super) fn fetch_response_value(
        &mut self,
        response: ScriptFetchResponse,
    ) -> Result<ScriptValue, LumenError> {
        check_limit(
            LimitKind::HttpBodyBytes,
            response
                .binary_body
                .as_ref()
                .map_or(response.body.len(), Vec::len),
            self.limits.max_http_body_bytes,
        )
        .map_err(|v| {
            record(
                ErrorTier::Medium,
                Subsystem::Script,
                v.kind.as_str(),
                v.to_string(),
            )
        })?;
        self.alloc_heap(response.body.len().saturating_add(64))?;
        let mut object =
            make_fetch_response_object(response.status, &response.headers, response.body);
        if let (ScriptValue::Object(pairs), Some(bytes)) = (&mut object, response.binary_body) {
            pairs.push(("__lumen_bytes".to_string(), self.uint8_array(bytes)?));
        }
        Ok(object)
    }

    pub(super) fn execute_fetch_builtin(
        &mut self,
        doc: &mut Document,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        call_depth: usize,
        event_state: Option<&mut EventRuntimeState>,
    ) -> Result<ScriptValue, EvalAbort> {
        let from_request = self.fetch_args_from_request(args);
        let args = from_request.as_deref().unwrap_or(args);
        let mut method = "GET".to_string();
        let mut req_headers: Vec<(String, String)> = Vec::new();
        let mut req_body: Option<Vec<u8>> = None;
        let mut referrer = ScriptReferrer::default();
        let mut no_cors = false;

        let mut signal = None;
        if let Some(init_pairs) = args.get(1).and_then(|value| self.object_properties(value)) {
            if let Some((_, ScriptValue::Object(pairs))) =
                init_pairs.iter().find(|(k, _)| k == "signal")
            {
                if host_object_tag(pairs) == Some("abort_signal") {
                    signal = host_usize_field(pairs, "__lumen_signal_id");
                }
            }
            if signal
                .and_then(|id| self.abort_signals.get(id))
                .is_some_and(|s| s.aborted)
            {
                return Ok(make_rejected_promise(
                    "AbortError: The operation was aborted".into(),
                ));
            }

            if let Some((_, m_val)) = init_pairs.iter().find(|(k, _)| k == "method") {
                if !matches!(m_val, ScriptValue::Undefined | ScriptValue::Null) {
                    let normalized = m_val.to_js_string().trim().to_ascii_uppercase();
                    if !matches!(
                        normalized.as_str(),
                        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
                    ) {
                        return Ok(make_rejected_promise(format!(
                            "FETCH_INVALID_METHOD: unsupported HTTP method '{normalized}'"
                        )));
                    }
                    method = normalized;
                }
            }

            let text_option = |name: &str| {
                init_pairs
                    .iter()
                    .find(|(k, v)| k == name && !matches!(v, ScriptValue::Undefined))
                    .map(|(_, v)| v.to_js_string())
            };
            referrer = ScriptReferrer {
                url: text_option("referrer").filter(|url| url != "about:client"),
                policy: text_option("referrerPolicy")
                    .and_then(|name| lumen_url::ReferrerPolicy::from_keyword(&name)),
            };
            if let Some(mode) = text_option("mode") {
                if mode.eq_ignore_ascii_case("no-cors") {
                    no_cors = true;
                }
            }
            if let Some(url) = &referrer.url {
                if let Err(violation) =
                    check_limit(LimitKind::UrlBytes, url.len(), self.limits.max_url_bytes)
                {
                    let err = record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        violation.kind.as_str(),
                        violation.to_string(),
                    );
                    return Ok(make_rejected_promise(format!(
                        "{}: {}",
                        err.code, err.message
                    )));
                }
            }

            if let Some((_, h_val)) = init_pairs.iter().find(|(k, _)| k == "headers") {
                match h_val {
                    ScriptValue::Object(_) | ScriptValue::ObjectRef(_) => {
                        let h_pairs = self.object_properties(h_val).unwrap_or_default();
                        if matches!(h_val, ScriptValue::Object(_))
                            && host_object_tag(h_pairs) == Some("headers")
                        {
                            if let Some((_, ScriptValue::Array(entries))) =
                                h_pairs.iter().find(|(k, _)| k == "__lumen_headers")
                            {
                                for entry in entries.snapshot() {
                                    if let ScriptValue::Array(kv) = entry {
                                        let kv = kv.items();
                                        if let (Some(k), Some(v)) = (kv.first(), kv.get(1)) {
                                            req_headers.push((k.to_js_string(), v.to_js_string()));
                                        }
                                    }
                                }
                            }
                        } else {
                            for (k, v) in h_pairs {
                                if !k.starts_with("__lumen_") {
                                    req_headers.push((k.clone(), v.to_js_string()));
                                }
                            }
                        }
                    }
                    ScriptValue::Array(entries) => {
                        for entry in entries.snapshot() {
                            if let ScriptValue::Array(kv) = entry {
                                let kv = kv.items();
                                if let (Some(k), Some(v)) = (kv.first(), kv.get(1)) {
                                    req_headers.push((k.to_js_string(), v.to_js_string()));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }

            if let Some((_, b_val)) = init_pairs.iter().find(|(k, _)| k == "body") {
                if !matches!(b_val, ScriptValue::Undefined | ScriptValue::Null) {
                    let bytes = self
                        .bytes_of(b_val)
                        .unwrap_or_else(|| b_val.to_js_string().into_bytes());
                    if let Err(violation) = check_limit(
                        LimitKind::HttpBodyBytes,
                        bytes.len(),
                        self.limits.max_http_body_bytes,
                    ) {
                        return Err(EvalAbort::Lumen(record(
                            ErrorTier::Medium,
                            Subsystem::Script,
                            violation.kind.as_str(),
                            violation.to_string(),
                        )));
                    }
                    req_body = Some(bytes);
                }
            }
        }

        let header_bytes = req_headers
            .iter()
            .map(|(key, value)| key.len().saturating_add(value.len()).saturating_add(16))
            .fold(0usize, usize::saturating_add);
        self.alloc_heap(header_bytes)?;

        if let Some(body) = &req_body {
            self.alloc_heap(body.len())?;
        }

        let Some(url_val) = args.first() else {
            let err = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "FETCH_ORIGIN_DENIED",
                "fetch() requires a non-empty URL",
            );
            return Ok(make_rejected_promise(format!(
                "FETCH_ORIGIN_DENIED: {}",
                err.message
            )));
        };
        let raw_url = url_val.to_js_string();
        let trimmed = raw_url.trim();
        // A `data:` URL carries its body, so it is bounded like a response body.
        let (url_limit_kind, url_limit) = if trimmed
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
        {
            (LimitKind::HttpBodyBytes, self.limits.max_http_body_bytes)
        } else {
            (LimitKind::UrlBytes, self.limits.max_url_bytes)
        };
        if let Err(violation) = check_limit(url_limit_kind, trimmed.len(), url_limit) {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            )));
        }
        if trimmed.is_empty() {
            let err = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "FETCH_ORIGIN_DENIED",
                "fetch() URL must not be empty",
            );
            return Ok(make_rejected_promise(format!(
                "FETCH_ORIGIN_DENIED: {}",
                err.message
            )));
        }

        let lower = trimmed.to_ascii_lowercase();
        let blocked_scheme = ["file:", "javascript:", "ftp:", "vbscript:"]
            .into_iter()
            .any(|prefix| lower.starts_with(prefix));
        let has_dotdot = trimmed.split(['/', '\\']).any(|seg| seg == "..");
        if blocked_scheme || has_dotdot {
            let scheme_label = trimmed
                .split(':')
                .next()
                .filter(|_| trimmed.contains(':'))
                .unwrap_or("relative");
            let err = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "FETCH_ORIGIN_DENIED",
                format!("fetch() blocked unsafe or cross-origin URL ({scheme_label})"),
            );
            return Ok(make_rejected_promise(format!(
                "FETCH_ORIGIN_DENIED: {}",
                err.message
            )));
        }

        let resolved_resp: Result<ScriptFetchResponse, LumenError> = if lower.starts_with("data:") {
            match decode_data_url_bytes(trimmed, self.limits.max_http_body_bytes) {
                Ok(bytes) => Ok(ScriptFetchResponse::from_bytes(
                    200,
                    vec![("content-type".to_string(), data_url_media_type(trimmed))],
                    bytes,
                )),
                Err((code, msg)) => {
                    let err = record(ErrorTier::Medium, Subsystem::Script, code, msg);
                    if code == LimitKind::HttpBodyBytes.as_str() {
                        return Err(EvalAbort::Lumen(err));
                    }
                    return Ok(make_rejected_promise(format!("{code}: {}", err.message)));
                }
            }
        } else if let Some((status, body)) = self.fetch_resources.get(trimmed).or_else(|| {
            // Resources registered by path are found by their absolute URL too.
            self.fetch_resources
                .get(trimmed.strip_prefix(self.origin.as_str())?)
        }) {
            Ok(ScriptFetchResponse {
                status: *status,
                headers: Vec::new(),
                body: body.clone(),
                binary_body: None,
            })
        } else if let Some(resolver) = self.fetch_resolver.0.clone() {
            let target_url = if lower.starts_with("http://") || lower.starts_with("https://") {
                trimmed.to_string()
            } else if let Some(abs) = resolve_relative_http_url(&self.location_href, trimmed) {
                abs
            } else {
                let err = record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "FETCH_NOT_FOUND",
                    "fetch() requested unregistered offline resource",
                );
                return Ok(make_rejected_promise(format!(
                    "FETCH_NOT_FOUND: {}",
                    err.message
                )));
            };
            if no_cors && !matches!(method.as_str(), "GET" | "HEAD" | "POST") {
                return Ok(make_rejected_promise(format!(
                    "TypeError: '{method}' is unsupported in no-cors mode"
                )));
            }
            let req = ScriptFetchRequest {
                url: target_url,
                method,
                headers: req_headers,
                body: req_body,
                kind: if no_cors {
                    ScriptFetchKind::FetchNoCors
                } else {
                    ScriptFetchKind::Fetch
                },
                referrer,
                document_url: Some(self.location_href.clone()),
            };
            if let Some(authorize) = self
                .interactive_fetch
                .filter(|_| !matches!(args.get(1), Some(ScriptValue::Function(_))))
            {
                if let Err(err) = authorize() {
                    return Ok(make_rejected_promise(err.code.to_string()));
                }
                let pid = self.alloc_promise(PromiseStatus::Pending)?;
                match crate::background_fetch::PendingFetch::start(
                    pid,
                    signal,
                    resolver,
                    self.origin.clone(),
                    req,
                    self.pending_fetches.len() + self.pending_xhrs.len(),
                    self.limits.max_subresources_per_document,
                ) {
                    Ok(job) => self.pending_fetches.push(job),
                    Err(err) => self.settle_promise(
                        pid,
                        false,
                        ScriptValue::String(err.code.to_string().into()),
                    )?,
                }
                return Ok(make_arena_promise_object(pid));
            }
            resolver(&self.origin, &req)
        } else {
            let err = record(
                ErrorTier::Medium,
                Subsystem::Script,
                "FETCH_NOT_FOUND",
                "fetch() requested unregistered offline resource",
            );
            return Ok(make_rejected_promise(format!(
                "FETCH_NOT_FOUND: {}",
                err.message
            )));
        };

        let resp = match resolved_resp {
            Ok(ok) => ok,
            Err(err) => {
                if err.code == LimitKind::HttpBodyBytes.as_str()
                    || err.code == LimitKind::UrlBytes.as_str()
                {
                    return Err(EvalAbort::Lumen(err));
                }
                return Ok(make_rejected_promise(format!(
                    "{}: {}",
                    err.code, err.message
                )));
            }
        };

        let response = self.fetch_response_value(resp)?;
        if let Some(ScriptValue::Function(cb_id)) = args.get(1) {
            let _ = self.call_user_fn(
                doc,
                *cb_id,
                vec![response.clone()],
                fuel,
                call_depth,
                event_state,
            )?;
        }
        Ok(make_settled_promise(response))
    }
}
