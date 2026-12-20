//! `Request` objects and their use by `fetch`.
//!
//! A `Request` keeps what it was built with in internal slots. `fetch(request)` reads those
//! slots, as browsers do, so a page that redefines `request.url` with `Object.defineProperty`
//! (YouTube does this to detect patched `fetch` functions) still fetches the original URL.
use lumen_error::LumenError;

use super::{host_object_tag, ScriptContext, ScriptValue};

const REQUEST_TAG: &str = "request";
const URL_SLOT: &str = "__lumen_request_url";
const METHOD_SLOT: &str = "__lumen_request_method";
const HEADERS_SLOT: &str = "__lumen_request_headers";
const BODY_SLOT: &str = "__lumen_request_body";

impl ScriptContext {
    /// `new Request(input, init)`: `input` is a URL or another request.
    pub(super) fn construct_request(
        &mut self,
        args: &[ScriptValue],
    ) -> Result<ScriptValue, LumenError> {
        let source = args
            .first()
            .and_then(|input| self.request_slots(input))
            .unwrap_or_default();
        let raw_url = match (args.first(), source.url.as_ref()) {
            (_, Some(url)) => url.clone(),
            (Some(input), None) => crate::dom_api::value_to_url_string(self, input),
            (None, None) => String::new(),
        };
        // A `data:` URL is already absolute and may be far longer than other URLs.
        let is_data_url = raw_url
            .trim_start()
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"));
        let url = if is_data_url {
            raw_url
        } else {
            crate::url_api::resolve_url(
                &raw_url,
                None,
                self.location_href(),
                self.limits.max_url_bytes,
            )
            .map_or(raw_url, |parsed| parsed.href)
        };
        let init = args
            .get(1)
            .and_then(|value| self.object_properties(value))
            .map(<[(String, ScriptValue)]>::to_vec)
            .unwrap_or_default();
        let init_field = |name: &str| {
            init.iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .filter(|v| !matches!(v, ScriptValue::Undefined))
        };
        let method = init_field("method")
            .map(|m| m.to_js_string().trim().to_ascii_uppercase())
            .or(source.method)
            .unwrap_or_else(|| "GET".to_string());
        let headers = init_field("headers")
            .or(source.headers)
            .unwrap_or(ScriptValue::Null);
        let body = init_field("body")
            .or(source.body)
            .unwrap_or(ScriptValue::Null);
        self.alloc_plain_object(vec![
            (
                crate::dom_api::TAG_KEY.to_string(),
                ScriptValue::String(REQUEST_TAG.to_string().into()),
            ),
            (
                URL_SLOT.to_string(),
                ScriptValue::String(url.clone().into()),
            ),
            (
                METHOD_SLOT.to_string(),
                ScriptValue::String(method.clone().into()),
            ),
            (HEADERS_SLOT.to_string(), headers.clone()),
            (BODY_SLOT.to_string(), body),
            ("url".to_string(), ScriptValue::String(url.into())),
            ("method".to_string(), ScriptValue::String(method.into())),
            ("headers".to_string(), headers),
            (
                "credentials".to_string(),
                ScriptValue::String("same-origin".into()),
            ),
            ("mode".to_string(), ScriptValue::String("cors".into())),
            ("cache".to_string(), ScriptValue::String("default".into())),
            ("redirect".to_string(), ScriptValue::String("follow".into())),
            ("bodyUsed".to_string(), ScriptValue::Bool(false)),
        ])
    }

    /// `fetch(request, init)` as `fetch(url, init)`: the request's own URL, method, headers and
    /// body, with `init` taking precedence. Other arguments are returned unchanged.
    pub(super) fn fetch_args_from_request(&self, args: &[ScriptValue]) -> Option<Vec<ScriptValue>> {
        let slots = self.request_slots(args.first()?)?;
        let mut init: Vec<(String, ScriptValue)> = Vec::new();
        let mut put = |name: &str, value: Option<ScriptValue>| {
            if let Some(value) = value.filter(|v| !matches!(v, ScriptValue::Null)) {
                init.push((name.to_string(), value));
            }
        };
        put(
            "method",
            slots.method.map(|s| ScriptValue::String(s.into())),
        );
        put("headers", slots.headers);
        put("body", slots.body);
        if let Some(extra) = args.get(1).and_then(|value| self.object_properties(value)) {
            for (name, value) in extra {
                init.retain(|(k, _)| k != name);
                init.push((name.clone(), value.clone()));
            }
        }
        let mut out = vec![
            ScriptValue::String(slots.url.unwrap_or_default().into()),
            ScriptValue::Object(init.into()),
        ];
        out.extend(args.iter().skip(2).cloned());
        Some(out)
    }

    fn request_slots(&self, value: &ScriptValue) -> Option<RequestSlots> {
        let pairs = self.object_properties(value)?;
        if host_object_tag(pairs) != Some(REQUEST_TAG) {
            return None;
        }
        let slot = |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        };
        Some(RequestSlots {
            url: slot(URL_SLOT).map(|v| v.to_js_string()),
            method: slot(METHOD_SLOT).map(|v| v.to_js_string()),
            headers: slot(HEADERS_SLOT).filter(|v| !matches!(v, ScriptValue::Null)),
            body: slot(BODY_SLOT).filter(|v| !matches!(v, ScriptValue::Null)),
        })
    }
}

/// What a request was built with.
#[derive(Default)]
struct RequestSlots {
    url: Option<String>,
    method: Option<String>,
    headers: Option<ScriptValue>,
    body: Option<ScriptValue>,
}
