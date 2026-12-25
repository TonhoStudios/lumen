//! `XMLHttpRequest`: requests go through the same host resolver as `fetch()`.
//!
//! `send()` asks the resolver for the response at once (the network wait happens there), then
//! queues a task (a zero-delay timer) that moves the request to `readyState` 4 and runs
//! `onreadystatechange`, then `onload` (or `onerror`), then `onloadend`, each followed by its
//! listeners. A synchronous request (`open(method, url, false)`) finishes inside `send()`.
//! Every failure is logged with the request's origin and path (never its query string).

use lumen_dom::Document;
use lumen_error::{record, report_error, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, BudgetCounter, LimitKind};

use super::{
    decode_fetch_data_url, resolve_relative_http_url, truncate_chars, EvalAbort, FetchResolver,
    ScheduledTimer, ScriptContext, ScriptFetchKind, ScriptFetchRequest, ScriptFetchResponse,
    ScriptValue,
};

const METHOD_KEY: &str = "__lumen_xhr_method";
const URL_KEY: &str = "__lumen_xhr_url";
const ASYNC_KEY: &str = "__lumen_xhr_async";
const REQUEST_HEADERS_KEY: &str = "__lumen_xhr_request_headers";
const RESPONSE_HEADERS_KEY: &str = "__lumen_xhr_response_headers";
const PENDING_STATUS_KEY: &str = "__lumen_xhr_pending_status";
const PENDING_BODY_KEY: &str = "__lumen_xhr_pending_body";
/// The bytes of a body that is not text.
const BYTES_KEY: &str = "__lumen_xhr_bytes";
const PENDING_URL_KEY: &str = "__lumen_xhr_pending_url";
const ACTIVE_KEY: &str = "__lumen_xhr_active";
const LISTENERS_KEY: &str = "__lumen_xhr_listeners";

/// A member of an `XMLHttpRequest` object, implemented by the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum XhrMethod {
    Open,
    Send,
    SetRequestHeader,
    GetResponseHeader,
    GetAllResponseHeaders,
    Abort,
    Noop,
    AddListener,
    RemoveListener,
    /// The task `send()` queued (not a page-visible member).
    Deliver,
}

impl XhrMethod {
    pub(crate) const ALL: [Self; 10] = [
        Self::Open,
        Self::Send,
        Self::SetRequestHeader,
        Self::GetResponseHeader,
        Self::GetAllResponseHeaders,
        Self::Abort,
        Self::Noop,
        Self::AddListener,
        Self::RemoveListener,
        Self::Deliver,
    ];

    const fn index(self) -> usize {
        self as usize
    }
}

/// Function ids of the host members, indexed by [`XhrMethod`].
pub(crate) type XhrFns = [usize; XhrMethod::ALL.len()];

impl ScriptContext {
    fn xhr_fn(&self, method: XhrMethod) -> ScriptValue {
        ScriptValue::Function(self.host_fns.xhr[method.index()])
    }

    /// `new XMLHttpRequest()`.
    pub(super) fn construct_xhr(&mut self) -> Result<ScriptValue, LumenError> {
        let upload = self.alloc_plain_object(vec![
            ("addEventListener".to_string(), self.xhr_fn(XhrMethod::Noop)),
            (
                "removeEventListener".to_string(),
                self.xhr_fn(XhrMethod::Noop),
            ),
        ])?;
        let mut props = vec![
            ("readyState".to_string(), ScriptValue::Number(0.0)),
            ("status".to_string(), ScriptValue::Number(0.0)),
            (
                "statusText".to_string(),
                ScriptValue::String(String::new().into()),
            ),
            (
                "responseText".to_string(),
                ScriptValue::String(String::new().into()),
            ),
            (
                "response".to_string(),
                ScriptValue::String(String::new().into()),
            ),
            (
                "responseType".to_string(),
                ScriptValue::String(String::new().into()),
            ),
            (
                "responseURL".to_string(),
                ScriptValue::String(String::new().into()),
            ),
            ("responseXML".to_string(), ScriptValue::Null),
            ("timeout".to_string(), ScriptValue::Number(0.0)),
            ("withCredentials".to_string(), ScriptValue::Bool(false)),
            ("upload".to_string(), upload),
            ("UNSENT".to_string(), ScriptValue::Number(0.0)),
            ("OPENED".to_string(), ScriptValue::Number(1.0)),
            ("HEADERS_RECEIVED".to_string(), ScriptValue::Number(2.0)),
            ("LOADING".to_string(), ScriptValue::Number(3.0)),
            ("DONE".to_string(), ScriptValue::Number(4.0)),
            ("open".to_string(), self.xhr_fn(XhrMethod::Open)),
            ("send".to_string(), self.xhr_fn(XhrMethod::Send)),
            (
                "setRequestHeader".to_string(),
                self.xhr_fn(XhrMethod::SetRequestHeader),
            ),
            (
                "getResponseHeader".to_string(),
                self.xhr_fn(XhrMethod::GetResponseHeader),
            ),
            (
                "getAllResponseHeaders".to_string(),
                self.xhr_fn(XhrMethod::GetAllResponseHeaders),
            ),
            ("abort".to_string(), self.xhr_fn(XhrMethod::Abort)),
            ("overrideMimeType".to_string(), self.xhr_fn(XhrMethod::Noop)),
            (
                "addEventListener".to_string(),
                self.xhr_fn(XhrMethod::AddListener),
            ),
            (
                "removeEventListener".to_string(),
                self.xhr_fn(XhrMethod::RemoveListener),
            ),
            (
                LISTENERS_KEY.to_string(),
                ScriptValue::Array(Vec::new().into()),
            ),
        ];
        for kind in [
            "onreadystatechange",
            "onload",
            "onerror",
            "onloadend",
            "onloadstart",
            "onabort",
            "ontimeout",
            "onprogress",
        ] {
            props.push((kind.to_string(), ScriptValue::Null));
        }
        self.alloc_plain_object(props)
    }

    fn xhr_field(&self, xhr: &ScriptValue, key: &str) -> Option<ScriptValue> {
        let ScriptValue::ObjectRef(id) = xhr else {
            return None;
        };
        self.plain_objects
            .get(*id)?
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    }

    fn set_xhr_field(
        &mut self,
        xhr: &ScriptValue,
        key: &str,
        value: ScriptValue,
    ) -> Result<(), LumenError> {
        if let ScriptValue::ObjectRef(id) = xhr {
            self.set_plain_property(*id, key, value)?;
        }
        Ok(())
    }

    /// Runs one host member of an `XMLHttpRequest`.
    pub(super) fn call_xhr_method(
        &mut self,
        doc: &mut Document,
        method: XhrMethod,
        this: Option<ScriptValue>,
        args: &[ScriptValue],
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<ScriptValue, EvalAbort> {
        let arg = |index: usize| args.get(index).cloned().unwrap_or(ScriptValue::Undefined);
        if method == XhrMethod::Deliver {
            self.xhr_deliver(doc, arg(0), fuel, depth)?;
            return Ok(ScriptValue::Undefined);
        }
        if method == XhrMethod::Noop {
            return Ok(ScriptValue::Undefined);
        }
        let Some(xhr) = this.filter(|this| self.xhr_field(this, LISTENERS_KEY).is_some()) else {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                "an XMLHttpRequest method was called on something that is not an XMLHttpRequest",
            )));
        };
        match method {
            XhrMethod::Open => {
                let verb = arg(0).to_js_string().to_ascii_uppercase();
                self.set_xhr_field(&xhr, METHOD_KEY, ScriptValue::String(verb.into()))?;
                self.set_xhr_field(
                    &xhr,
                    URL_KEY,
                    ScriptValue::String(arg(1).to_js_string().into()),
                )?;
                let is_async = !matches!(args.get(2), Some(ScriptValue::Bool(false)));
                self.set_xhr_field(&xhr, ASYNC_KEY, ScriptValue::Bool(is_async))?;
                self.set_xhr_field(
                    &xhr,
                    REQUEST_HEADERS_KEY,
                    ScriptValue::Array(Vec::new().into()),
                )?;
                self.set_xhr_field(&xhr, ACTIVE_KEY, ScriptValue::Bool(false))?;
                self.set_xhr_field(&xhr, "readyState", ScriptValue::Number(1.0))?;
                self.set_xhr_field(&xhr, "status", ScriptValue::Number(0.0))?;
            }
            XhrMethod::SetRequestHeader => {
                if let Some(ScriptValue::Array(list)) = self.xhr_field(&xhr, REQUEST_HEADERS_KEY) {
                    let pair = vec![
                        ScriptValue::String(arg(0).to_js_string().into()),
                        ScriptValue::String(arg(1).to_js_string().into()),
                    ];
                    list.items().push(ScriptValue::Array(pair.into()));
                }
            }
            XhrMethod::GetResponseHeader => {
                let name = arg(0).to_js_string();
                return Ok(self
                    .xhr_response_headers(&xhr)
                    .into_iter()
                    .filter(|(key, _)| key.eq_ignore_ascii_case(&name))
                    .map(|(_, value)| value)
                    .reduce(|joined, value| format!("{joined}, {value}"))
                    .map_or(ScriptValue::Null, |s| ScriptValue::String(s.into())));
            }
            XhrMethod::GetAllResponseHeaders => {
                let text: String = self
                    .xhr_response_headers(&xhr)
                    .into_iter()
                    .map(|(key, value)| format!("{}: {value}\r\n", key.to_ascii_lowercase()))
                    .collect();
                return Ok(ScriptValue::String(text.into()));
            }
            XhrMethod::Abort => {
                let was_active = matches!(
                    self.xhr_field(&xhr, ACTIVE_KEY),
                    Some(ScriptValue::Bool(true))
                );
                self.set_xhr_field(&xhr, ACTIVE_KEY, ScriptValue::Bool(false))?;
                self.set_xhr_field(&xhr, "readyState", ScriptValue::Number(0.0))?;
                self.set_xhr_field(&xhr, "status", ScriptValue::Number(0.0))?;
                if was_active {
                    self.xhr_fire(doc, &xhr, "abort", fuel, depth)?;
                    self.xhr_fire(doc, &xhr, "loadend", fuel, depth)?;
                }
            }
            XhrMethod::AddListener | XhrMethod::RemoveListener => {
                self.xhr_listener(&xhr, args, method == XhrMethod::RemoveListener);
            }
            XhrMethod::Send => self.xhr_send(doc, &xhr, args.first(), fuel, depth)?,
            XhrMethod::Noop | XhrMethod::Deliver => {}
        }
        Ok(ScriptValue::Undefined)
    }

    fn xhr_response_headers(&self, xhr: &ScriptValue) -> Vec<(String, String)> {
        let Some(ScriptValue::Array(list)) = self.xhr_field(xhr, RESPONSE_HEADERS_KEY) else {
            return Vec::new();
        };
        string_pairs(&list.snapshot())
    }

    fn xhr_listener(&mut self, xhr: &ScriptValue, args: &[ScriptValue], remove: bool) {
        let (Some(ScriptValue::Array(list)), Some(kind), Some(ScriptValue::Function(listener))) = (
            self.xhr_field(xhr, LISTENERS_KEY),
            args.first().map(ScriptValue::to_js_string),
            args.get(1),
        ) else {
            return;
        };
        let mut items = list.items();
        let position = items.iter().position(|item| {
            let ScriptValue::Array(pair) = item else {
                return false;
            };
            let pair = pair.snapshot();
            matches!(pair.as_slice(), [ScriptValue::String(k), ScriptValue::Function(f)]
                if *k == kind && f == listener)
        });
        match (remove, position) {
            (true, Some(index)) => {
                items.remove(index);
            }
            (false, None) => items.push(ScriptValue::Array(
                vec![
                    ScriptValue::String(kind.into()),
                    ScriptValue::Function(*listener),
                ]
                .into(),
            )),
            _ => {}
        }
    }

    /// `send(body)`: asks the host for the response, then finishes now or in a queued task.
    fn xhr_send(
        &mut self,
        doc: &mut Document,
        xhr: &ScriptValue,
        body: Option<&ScriptValue>,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        let method = match self.xhr_field(xhr, METHOD_KEY) {
            Some(ScriptValue::String(method)) => method,
            _ => {
                return Err(EvalAbort::Lumen(record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "DOM_ERROR",
                    "XMLHttpRequest.send() was called before open()",
                )));
            }
        };
        let url = self
            .xhr_field(xhr, URL_KEY)
            .map(|url| url.to_js_string())
            .unwrap_or_default();
        let headers = match self.xhr_field(xhr, REQUEST_HEADERS_KEY) {
            Some(ScriptValue::Array(list)) => string_pairs(&list.snapshot()),
            _ => Vec::new(),
        };
        let body = body
            .filter(|body| !matches!(body, ScriptValue::Undefined | ScriptValue::Null))
            .map(|body| {
                self.bytes_of(body)
                    .unwrap_or_else(|| body.to_js_string().into_bytes())
            })
            .filter(|_| !matches!(method.as_str(), "GET" | "HEAD"));
        if let Some(body) = &body {
            self.alloc_heap(body.len())?;
        }
        let is_async = !matches!(
            self.xhr_field(xhr, ASYNC_KEY),
            Some(ScriptValue::Bool(false))
        );
        if is_async {
            if let Some(authorize) = self.interactive_fetch {
                let trimmed = url.trim();
                let lower = trimmed.to_ascii_lowercase();
                if !lower.starts_with("data:") && !self.fetch_resources.contains_key(trimmed) {
                    self.set_xhr_field(xhr, ACTIVE_KEY, ScriptValue::Bool(true))?;
                    self.xhr_fire(doc, xhr, "loadstart", fuel, depth)?;
                    if !matches!(
                        self.xhr_field(xhr, ACTIVE_KEY),
                        Some(ScriptValue::Bool(true))
                    ) {
                        return Ok(());
                    }
                    let started = authorize().and_then(|()| {
                        let (target, resolver, request) =
                            self.xhr_prepare_network(&method, &url, headers, body)?;
                        crate::background_fetch::PendingXhr::start(
                            xhr.clone(),
                            method.to_string(),
                            url.clone(),
                            target,
                            resolver,
                            self.origin.clone(),
                            request,
                            self.pending_fetches.len() + self.pending_xhrs.len(),
                            self.limits.max_subresources_per_document,
                        )
                    });
                    match started {
                        Ok(pending) => {
                            self.pending_xhrs.push(pending);
                            return Ok(());
                        }
                        Err(err) => {
                            self.xhr_finish_response(xhr, &method, &url, Err(err))?;
                            self.xhr_enqueue_deliver(xhr)?;
                            return Ok(());
                        }
                    }
                }
            }
        }
        let outcome = self.xhr_request(&method, &url, headers, body);
        self.xhr_finish_response(xhr, &method, &url, outcome)?;
        self.set_xhr_field(xhr, ACTIVE_KEY, ScriptValue::Bool(true))?;

        if !is_async {
            return self.xhr_deliver(doc, xhr.clone(), fuel, depth);
        }
        self.xhr_fire(doc, xhr, "loadstart", fuel, depth)?;
        self.xhr_enqueue_deliver(xhr)?;
        Ok(())
    }

    fn xhr_finish_response(
        &mut self,
        xhr: &ScriptValue,
        method: &str,
        url: &str,
        outcome: Result<(String, ScriptFetchResponse), LumenError>,
    ) -> Result<(), LumenError> {
        let (status, response_url, response) = match outcome {
            Ok((response_url, response)) => (response.status, response_url, Some(response)),
            Err(err) => {
                if err.code == LimitKind::HttpBodyBytes.as_str() {
                    return Err(err);
                }
                report_error(&LumenError::new(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "SCRIPT_XHR_FAILED",
                    format!(
                        "the page's XMLHttpRequest {} to {} failed ({}): {}",
                        truncate_chars(method, 16),
                        truncate_chars(url_without_query(url), 200),
                        err.code,
                        truncate_chars(&err.message, 300)
                    ),
                ));
                (0, String::new(), None)
            }
        };
        let (body, bytes, headers) = response.map_or((None, None, Vec::new()), |response| {
            (Some(response.body), response.binary_body, response.headers)
        });
        let bytes = match bytes {
            Some(bytes) => self.uint8_array(bytes)?,
            None => ScriptValue::Null,
        };
        self.set_xhr_field(xhr, BYTES_KEY, bytes)?;
        self.alloc_heap(body.as_ref().map_or(0, String::len))?;
        let header_values: Vec<ScriptValue> = headers
            .into_iter()
            .map(|(key, value)| {
                ScriptValue::Array(
                    vec![
                        ScriptValue::String(key.into()),
                        ScriptValue::String(value.into()),
                    ]
                    .into(),
                )
            })
            .collect();
        self.set_xhr_field(
            xhr,
            RESPONSE_HEADERS_KEY,
            ScriptValue::Array(header_values.into()),
        )?;
        self.set_xhr_field(
            xhr,
            PENDING_STATUS_KEY,
            ScriptValue::Number(f64::from(status)),
        )?;
        self.set_xhr_field(
            xhr,
            PENDING_BODY_KEY,
            body.map_or(ScriptValue::Null, |s| ScriptValue::String(s.into())),
        )?;
        self.set_xhr_field(
            xhr,
            PENDING_URL_KEY,
            ScriptValue::String(response_url.into()),
        )?;
        Ok(())
    }

    fn xhr_enqueue_deliver(&mut self, xhr: &ScriptValue) -> Result<(), LumenError> {
        check_limit(
            LimitKind::PendingTimers,
            self.timers.len().saturating_add(1),
            self.limits.max_pending_timers,
        )
        .map_err(|violation| {
            record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                format!("XMLHttpRequest.send: {violation}"),
            )
        })?;
        let id = self.next_timer_id;
        self.next_timer_id = self.next_timer_id.saturating_add(1);
        self.timers.push(ScheduledTimer {
            id,
            fn_id: self.host_fns.xhr[XhrMethod::Deliver.index()],
            due_ms: self.virtual_time_ms,
            is_raf: false,
            nesting: 0,
            interval_ms: None,
            args: vec![xhr.clone()],
        });
        Ok(())
    }

    /// Polls background async `XMLHttpRequest` workers and schedules delivery for finished ones.
    pub(super) fn poll_pending_xhrs(&mut self) -> Result<(), LumenError> {
        let mut i = 0;
        while i < self.pending_xhrs.len() {
            if !matches!(
                self.xhr_field(&self.pending_xhrs[i].xhr, ACTIVE_KEY),
                Some(ScriptValue::Bool(true))
            ) {
                self.pending_xhrs.remove(i);
                continue;
            }
            if self.pending_xhrs[i].result.get().is_none() {
                i += 1;
                continue;
            }
            let pending = self.pending_xhrs.remove(i);
            let result = pending.result.get().expect("completed xhr request").clone();
            let outcome = result.and_then(|response| {
                check_limit(
                    LimitKind::HttpBodyBytes,
                    response.body.len(),
                    self.limits.max_http_body_bytes,
                )
                .map_err(|violation| {
                    record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        violation.kind.as_str(),
                        violation.to_string(),
                    )
                })?;
                Ok((pending.target, response))
            });
            self.xhr_finish_response(&pending.xhr, &pending.method, &pending.url, outcome)?;
            self.xhr_enqueue_deliver(&pending.xhr)?;
        }
        Ok(())
    }

    fn xhr_prepare_network(
        &self,
        method: &str,
        url: &str,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> Result<(String, FetchResolver, ScriptFetchRequest), LumenError> {
        let trimmed = url.trim();
        let lower = trimmed.to_ascii_lowercase();
        check_limit(
            LimitKind::UrlBytes,
            trimmed.len(),
            self.limits.max_url_bytes,
        )
        .map_err(|violation| {
            LumenError::new(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            )
        })?;
        let target = if lower.starts_with("http://") || lower.starts_with("https://") {
            Some(trimmed.to_string())
        } else if has_scheme(trimmed) {
            None
        } else {
            resolve_relative_http_url(&self.location_href, trimmed)
        };
        let Some(target) = target else {
            return Err(LumenError::new(
                ErrorTier::Medium,
                Subsystem::Script,
                "FETCH_ORIGIN_DENIED",
                "the URL is not an http(s) URL the document may request",
            ));
        };
        let Some(resolver) = self.fetch_resolver.0.clone() else {
            return Err(LumenError::new(
                ErrorTier::Low,
                Subsystem::Script,
                "FETCH_NOT_FOUND",
                "no network is available to this document",
            ));
        };
        let request = ScriptFetchRequest {
            url: target.clone(),
            method: method.to_string(),
            headers,
            body,
            kind: ScriptFetchKind::Fetch,
            referrer: Default::default(),
            document_url: Some(self.location_href.clone()),
        };
        Ok((target, resolver, request))
    }

    /// Resolves the URL and gets the response. Returns the absolute URL and the response.
    fn xhr_request(
        &mut self,
        method: &str,
        url: &str,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> Result<(String, ScriptFetchResponse), LumenError> {
        let trimmed = url.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("data:") {
            let (status, body) = decode_fetch_data_url(trimmed, self.limits.max_http_body_bytes)
                .map_err(|(code, message)| {
                    LumenError::new(ErrorTier::Medium, Subsystem::Script, code, message)
                })?;
            let headers = vec![("content-type".to_string(), "text/plain".to_string())];
            return Ok((
                trimmed.to_string(),
                ScriptFetchResponse {
                    status,
                    headers,
                    body,
                    binary_body: None,
                },
            ));
        }
        if let Some((status, body)) = self.fetch_resources.get(trimmed) {
            let response = ScriptFetchResponse {
                status: *status,
                headers: Vec::new(),
                body: body.clone(),
                binary_body: None,
            };
            return Ok((trimmed.to_string(), response));
        }
        let (target, resolver, request) = self.xhr_prepare_network(method, url, headers, body)?;
        let response = resolver(&self.origin, &request)?;
        check_limit(
            LimitKind::HttpBodyBytes,
            response.body.len(),
            self.limits.max_http_body_bytes,
        )
        .map_err(|violation| {
            record(
                ErrorTier::Medium,
                Subsystem::Script,
                violation.kind.as_str(),
                violation.to_string(),
            )
        })?;
        Ok((target, response))
    }

    /// The task `send()` queued: publishes the response and runs the handlers.
    fn xhr_deliver(
        &mut self,
        doc: &mut Document,
        xhr: ScriptValue,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        if !matches!(
            self.xhr_field(&xhr, ACTIVE_KEY),
            Some(ScriptValue::Bool(true))
        ) {
            return Ok(());
        }
        self.set_xhr_field(&xhr, ACTIVE_KEY, ScriptValue::Bool(false))?;
        let status = match self.xhr_field(&xhr, PENDING_STATUS_KEY) {
            Some(ScriptValue::Number(status)) => status,
            _ => 0.0,
        };
        let body = self.xhr_field(&xhr, PENDING_BODY_KEY);
        let failed = !matches!(body, Some(ScriptValue::String(_)));
        let text = body.map(|body| body.to_js_string()).filter(|_| !failed);
        let response_type = self
            .xhr_field(&xhr, "responseType")
            .map(|kind| kind.to_js_string())
            .unwrap_or_default();
        let response = match (&text, response_type.as_str()) {
            (None, _) => ScriptValue::Null,
            (Some(text), "json") => match crate::dom_api::parse_json_value(self, text) {
                Ok(value) => value,
                Err(err) => {
                    report_error(&LumenError::new(
                        ErrorTier::Low,
                        Subsystem::Script,
                        "SCRIPT_XHR_BAD_JSON",
                        format!(
                            "an XMLHttpRequest with responseType 'json' got a body that is not \
                             JSON ({}); response is null",
                            err.code
                        ),
                    ));
                    ScriptValue::Null
                }
            },
            (Some(text), _) => ScriptValue::String(text.clone().into()),
        };
        let url = self
            .xhr_field(&xhr, PENDING_URL_KEY)
            .unwrap_or(ScriptValue::String(String::new().into()));
        self.set_xhr_field(&xhr, PENDING_BODY_KEY, ScriptValue::Null)?;
        self.set_xhr_field(&xhr, "status", ScriptValue::Number(status))?;
        self.set_xhr_field(
            &xhr,
            "statusText",
            ScriptValue::String(status_text(status).to_string().into()),
        )?;
        self.set_xhr_field(
            &xhr,
            "responseText",
            ScriptValue::String(text.unwrap_or_default().into()),
        )?;
        self.set_xhr_field(&xhr, "response", response)?;
        self.set_xhr_field(&xhr, "responseURL", url)?;
        self.set_xhr_field(&xhr, "readyState", ScriptValue::Number(4.0))?;
        self.xhr_fire(doc, &xhr, "readystatechange", fuel, depth)?;
        self.xhr_fire(
            doc,
            &xhr,
            if failed { "error" } else { "load" },
            fuel,
            depth,
        )?;
        self.xhr_fire(doc, &xhr, "loadend", fuel, depth)
    }

    /// Runs `on<kind>`, then the `kind` listeners, with `this` set to the request.
    fn xhr_fire(
        &mut self,
        doc: &mut Document,
        xhr: &ScriptValue,
        kind: &str,
        fuel: &mut BudgetCounter,
        depth: usize,
    ) -> Result<(), EvalAbort> {
        let mut handlers = Vec::new();
        if let Some(ScriptValue::Function(id)) = self.xhr_field(xhr, &format!("on{kind}")) {
            handlers.push(id);
        }
        if let Some(ScriptValue::Array(list)) = self.xhr_field(xhr, LISTENERS_KEY) {
            for item in list.snapshot() {
                let ScriptValue::Array(pair) = item else {
                    continue;
                };
                if let [ScriptValue::String(k), ScriptValue::Function(f)] =
                    pair.snapshot().as_slice()
                {
                    if k == kind {
                        handlers.push(*f);
                    }
                }
            }
        }
        if handlers.is_empty() {
            return Ok(());
        }
        let size = match self.xhr_field(xhr, "responseText") {
            Some(ScriptValue::String(text)) => text.len() as f64,
            _ => 0.0,
        };
        let event = self.alloc_plain_object(vec![
            (
                "type".to_string(),
                ScriptValue::String(kind.to_string().into()),
            ),
            ("target".to_string(), xhr.clone()),
            ("currentTarget".to_string(), xhr.clone()),
            (
                "lengthComputable".to_string(),
                ScriptValue::Bool(size > 0.0),
            ),
            ("loaded".to_string(), ScriptValue::Number(size)),
            ("total".to_string(), ScriptValue::Number(size)),
        ])?;
        for handler in handlers {
            self.call_user_fn_with_this(
                doc,
                handler,
                vec![event.clone()],
                Some(xhr.clone()),
                fuel,
                depth,
                None,
            )?;
        }
        Ok(())
    }
}

/// `[[name, value], ...]` arrays as string pairs.
fn string_pairs(items: &[ScriptValue]) -> Vec<(String, String)> {
    items
        .iter()
        .filter_map(|item| match item {
            ScriptValue::Array(pair) => match pair.snapshot().as_slice() {
                [key, value] => Some((key.to_js_string(), value.to_js_string())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Whether `url` starts with a scheme (`mailto:`, `file:`...), so it is not a relative URL.
fn has_scheme(url: &str) -> bool {
    url.split_once(':').is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// The URL without its query string or fragment, which may carry keys or personal data.
fn url_without_query(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

fn status_text(status: f64) -> &'static str {
    match status as u16 {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "",
    }
}
