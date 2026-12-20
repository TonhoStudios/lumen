//! The host side of a content process's network requests.
//!
//! The host makes each request with its own cookie jar and network process. The content
//! process cannot choose cookies or connection headers, cannot reach anything but web
//! addresses, and gets nothing when its view has no network access or its document has no web
//! address.

use std::sync::{Arc, Mutex};

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;
use lumen_net::{CookieJar, HttpMethod, HttpResponse, ParsedUrl, UrlScheme};

use crate::net_loader::{fetch_request_via_ipc, now_epoch_ms};

/// Headers the host owns: cookies come from its jar, connection management from its network
/// process.
const HOST_OWNED_HEADERS: &[&str] = &[
    "cookie",
    "cookie2",
    "host",
    "content-length",
    "connection",
    "keep-alive",
    "transfer-encoding",
    "upgrade",
    "te",
    "trailer",
];

fn denied(message: &'static str) -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Net,
        "FETCH_NETWORK_DENIED",
        message,
    )
}

fn host_owned(name: &str) -> bool {
    HOST_OWNED_HEADERS
        .iter()
        .any(|owned| name.eq_ignore_ascii_case(owned))
        || name.len() >= 6 && name[..6].eq_ignore_ascii_case("proxy-")
}

/// What a host lets a content process reach.
#[derive(Default)]
pub(super) struct NetworkAccess {
    /// The jar requests use; `None` when the view has no network access.
    pub(super) cookies: Option<Arc<Mutex<CookieJar>>>,
    /// The web address of the current document; `None` for documents without one.
    pub(super) document: Option<ParsedUrl>,
    next_request_id: u64,
}

impl NetworkAccess {
    /// Makes one request for the content process.
    pub(super) fn serve(
        &mut self,
        url: &str,
        method: &str,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
        limits: &ResourceLimits,
    ) -> Result<HttpResponse, LumenError> {
        let jar = self
            .cookies
            .as_ref()
            .ok_or_else(|| denied("this view has no network access"))?;
        let document = self
            .document
            .as_ref()
            .ok_or_else(|| denied("the document has no web address"))?;
        let target = ParsedUrl::parse(url, limits)?;
        if !matches!(target.scheme(), UrlScheme::Http | UrlScheme::Https) {
            return Err(denied("only web addresses can be fetched"));
        }
        let method = HttpMethod::from_str_ci(method).ok_or_else(|| {
            record(
                ErrorTier::Medium,
                Subsystem::Net,
                "UNSUPPORTED_HTTP_METHOD",
                "unsupported HTTP method in a content process request",
            )
        })?;
        let mut headers: Vec<_> = headers
            .into_iter()
            .filter(|(name, _)| !host_owned(name))
            .collect();
        let now = now_epoch_ms();
        let cross_site = target.origin_string() != document.origin_string();
        if let Ok(jar) = jar.lock() {
            if let Some(cookies) = jar.request_cookie_header(&target, cross_site, now) {
                headers.push(("Cookie".into(), cookies));
            }
        }
        self.next_request_id = self.next_request_id.wrapping_add(1);
        let response = fetch_request_via_ipc(
            self.next_request_id,
            &target,
            method,
            &headers,
            body.as_deref(),
            None,
            limits,
        )?;
        if let Ok(mut jar) = jar.lock() {
            for (name, value) in &response.headers {
                if name.eq_ignore_ascii_case("set-cookie") {
                    let _ = jar.set_cookie_header(&response.final_url, value, now, limits);
                }
            }
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_need_network_access_a_web_document_and_a_web_target() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("host_fetch_denied");
        let limits = ResourceLimits::strict_for_tests();
        let mut access = NetworkAccess::default();
        let fetch = |access: &mut NetworkAccess, url: &str| {
            access
                .serve(url, "GET", Vec::new(), None, &limits)
                .unwrap_err()
                .code
        };
        assert_eq!(
            fetch(&mut access, "https://a.test/"),
            "FETCH_NETWORK_DENIED"
        );
        access.cookies = Some(Arc::default());
        assert_eq!(
            fetch(&mut access, "https://a.test/"),
            "FETCH_NETWORK_DENIED"
        );
        access.document = Some(ParsedUrl::parse("https://a.test/", &limits).unwrap());
        assert_eq!(
            fetch(&mut access, "file:///etc/hosts"),
            "FETCH_NETWORK_DENIED"
        );
        assert_eq!(
            access
                .serve("https://a.test/", "BREW", Vec::new(), None, &limits)
                .unwrap_err()
                .code,
            "UNSUPPORTED_HTTP_METHOD"
        );
    }

    #[test]
    fn the_host_owns_cookie_and_connection_headers() {
        for name in [
            "Cookie",
            "cookie2",
            "HOST",
            "Content-Length",
            "Proxy-Authorization",
        ] {
            assert!(host_owned(name), "{name}");
        }
        for name in [
            "Accept",
            "Origin",
            "Content-Type",
            "X-Requested-With",
            "Prox",
        ] {
            assert!(!host_owned(name), "{name}");
        }
    }
}
