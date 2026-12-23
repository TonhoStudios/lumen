//! The host side of a content process's network requests.
//!
//! The host makes each request with its own cookie jar and network process. The content
//! process cannot choose cookies or connection headers, cannot reach anything but web
//! addresses, and gets nothing when its view has no network access or its document has no web
//! address.

use std::sync::{Arc, Mutex};

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_ipc::FetchReferrer;
use lumen_limits::ResourceLimits;
use lumen_net::referrer::Referrer;
use lumen_net::{CookieJar, HttpMethod, HttpResponse, ParsedUrl, UrlScheme};

use crate::net_loader::{fetch_request_via_ipc, now_epoch_ms};

/// Headers the host owns: cookies come from its jar, the referrer from the document it loaded,
/// connection management from its network process.
const HOST_OWNED_HEADERS: &[&str] = &[
    "cookie",
    "cookie2",
    "referer",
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

/// The referrer a content process asks for, when it is an address of `document`'s origin. A
/// process that claims any other page's address gets none.
fn checked_referrer(
    asked: Option<FetchReferrer>,
    document: &ParsedUrl,
    limits: &ResourceLimits,
) -> Option<Referrer> {
    let FetchReferrer { url, policy } = asked?;
    let source = ParsedUrl::parse(&url, limits)
        .ok()
        .filter(|source| source.origin_string() == document.origin_string());
    if source.is_none() {
        let _ = record(
            ErrorTier::Medium,
            Subsystem::Net,
            "FETCH_REFERRER_DENIED",
            "a content process gave a referrer that is not of its document's origin",
        );
    }
    Some(Referrer {
        source: source?,
        policy,
    })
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
        referrer: Option<FetchReferrer>,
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
        let referrer = checked_referrer(referrer, document, limits);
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
            referrer.as_ref(),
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
                .serve(url, "GET", Vec::new(), None, None, &limits)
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
                .serve("https://a.test/", "BREW", Vec::new(), None, None, &limits)
                .unwrap_err()
                .code,
            "UNSUPPORTED_HTTP_METHOD"
        );
    }

    #[test]
    fn a_content_process_cannot_claim_the_address_of_another_site() {
        let logs = lumen_error::ScopedThreadLogDir::new_temp("host_fetch_referrer");
        let limits = ResourceLimits::strict_for_tests();
        let document = ParsedUrl::parse("https://a.test/page", &limits).unwrap();
        let check = |url: &str| {
            let asked = FetchReferrer {
                url: url.into(),
                policy: lumen_net::referrer::ReferrerPolicy::UnsafeUrl,
            };
            checked_referrer(Some(asked), &document, &limits)
                .map(|referrer| referrer.source.as_str().to_owned())
        };
        assert_eq!(
            check("https://a.test/other").as_deref(),
            Some("https://a.test/other")
        );
        assert_eq!(checked_referrer(None, &document, &limits), None);
        assert!(!logs.path().join("medium.jsonl").exists());
        for forged in [
            "https://b.test/",
            "http://a.test/",
            "file:///etc/hosts",
            "https://a.test@b.test/",
            "\r\nCookie: x",
            "",
        ] {
            assert_eq!(check(forged), None, "{forged}");
        }
        let log = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
        assert!(log.contains("FETCH_REFERRER_DENIED"));
        assert!(!log.contains("b.test"));
    }

    #[test]
    fn the_host_owns_cookie_and_connection_headers() {
        for name in [
            "Cookie",
            "cookie2",
            "Referer",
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
