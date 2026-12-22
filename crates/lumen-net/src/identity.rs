//! Browser identity sent by Lumen's HTTP client.
//!
//! Many sites refuse to run, or serve a degraded page in a legacy charset, to
//! a `User-Agent` they do not recognize. Lumen therefore identifies itself
//! with the same shape as Chromium-based browsers and appends its own
//! `Lumen/<version>` product token, as other Chromium-compatible browsers do.
//!
//! `lumen-script` exposes the same string as `navigator.userAgent`; an engine
//! test keeps both values identical.

/// Operating-system token of the `User-Agent` for the current platform.
#[cfg(target_os = "windows")]
pub const PLATFORM_TOKEN: &str = "Windows NT 10.0; Win64; x64";
/// Operating-system token of the `User-Agent` for the current platform.
#[cfg(not(target_os = "windows"))]
pub const PLATFORM_TOKEN: &str = "X11; Linux x86_64";

/// Default `User-Agent` request header sent when a request sets none.
#[cfg(target_os = "windows")]
pub const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Lumen/0.16";
/// Default `User-Agent` request header sent when a request sets none.
#[cfg(not(target_os = "windows"))]
pub const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Lumen/0.16";

/// Default `Accept-Language` request header sent when a request sets none.
pub const ACCEPT_LANGUAGE: &str = "en-US,en;q=0.9";

/// What a request is for, sent as `Sec-Fetch-Dest` (Fetch Metadata).
///
/// Sites that see a Chromium `User-Agent` without Fetch Metadata headers may
/// treat the request as automated and refuse it (WhatsApp Web answers `400`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchDestination {
    /// A top-level page navigation.
    Document,
    /// A `<script src>` file.
    Script,
    /// A `<link rel="stylesheet">` file.
    Style,
    /// An `<img>` or CSS image.
    Image,
    /// An `@font-face` file.
    Font,
    /// A script `fetch()` request.
    Empty,
}

impl FetchDestination {
    /// Value of the `Sec-Fetch-Dest` header.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Script => "script",
            Self::Style => "style",
            Self::Image => "image",
            Self::Font => "font",
            Self::Empty => "empty",
        }
    }

    /// Value of the `Sec-Fetch-Mode` header.
    #[must_use]
    pub const fn mode(self) -> &'static str {
        match self {
            Self::Document => "navigate",
            Self::Font | Self::Empty => "cors",
            Self::Script | Self::Style | Self::Image => "no-cors",
        }
    }

    /// Value of the `Accept` header.
    ///
    /// Images only advertise formats Lumen decodes, so servers that choose a
    /// format from `Accept` do not answer with one Lumen cannot show.
    #[must_use]
    pub const fn accept(self) -> &'static str {
        match self {
            Self::Document => "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            Self::Style => "text/css,*/*;q=0.1",
            Self::Image => "image/webp,image/png,image/jpeg,image/gif,image/*;q=0.8,*/*;q=0.5",
            Self::Script | Self::Font | Self::Empty => "*/*",
        }
    }
}

/// Value of the `Sec-Fetch-Site` header for a request from `initiator_origin`
/// (`None` when the user started it, for example from the address bar) to
/// `target_origin`. Origins are serialized as `scheme://host[:port]`.
///
/// Sites are compared by their last two host labels, or three when the
/// domain sits under a common two-letter country suffix such as `co.uk` or
/// `com.br`; IP addresses and single-label hosts must match exactly.
#[must_use]
pub fn fetch_site(initiator_origin: Option<&str>, target_origin: &str) -> &'static str {
    let Some(initiator) = initiator_origin else {
        return "none";
    };
    if initiator.eq_ignore_ascii_case(target_origin) {
        return "same-origin";
    }
    match (split_origin(initiator), split_origin(target_origin)) {
        (Some((scheme_a, host_a)), Some((scheme_b, host_b)))
            if scheme_a.eq_ignore_ascii_case(scheme_b)
                && site_of(host_a).eq_ignore_ascii_case(site_of(host_b)) =>
        {
            "same-site"
        }
        _ => "cross-site",
    }
}

/// Fetch Metadata and `Accept` headers a browser sends for `destination`.
///
/// `user_activated` adds `Sec-Fetch-User: ?1` to navigations the user started.
#[must_use]
pub fn fetch_metadata_headers(
    destination: FetchDestination,
    site: &str,
    user_activated: bool,
) -> Vec<(String, String)> {
    let mut headers = vec![
        ("Accept".to_string(), destination.accept().to_string()),
        (
            "Sec-Fetch-Dest".to_string(),
            destination.as_str().to_string(),
        ),
        ("Sec-Fetch-Mode".to_string(), destination.mode().to_string()),
        ("Sec-Fetch-Site".to_string(), site.to_string()),
    ];
    if destination == FetchDestination::Document {
        if user_activated {
            headers.push(("Sec-Fetch-User".to_string(), "?1".to_string()));
        }
        headers.push(("Upgrade-Insecure-Requests".to_string(), "1".to_string()));
    }
    headers
}

fn split_origin(origin: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = origin.split_once("://")?;
    let host = if let Some(bracketed) = rest.strip_prefix('[') {
        bracketed.split(']').next()?
    } else {
        rest.split(':').next()?
    };
    Some((scheme, host))
}

fn site_of(host: &str) -> &str {
    let host = host.trim_end_matches('.');
    if host.contains(':') || host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return host;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let keep = match labels.as_slice() {
        [.., second, last]
            if last.len() == 2
                && matches!(
                    second.to_ascii_lowercase().as_str(),
                    "co" | "com" | "net" | "org" | "gov" | "edu" | "ac" | "gob" | "or" | "ne"
                ) =>
        {
            3
        }
        _ => 2,
    };
    if labels.len() <= keep {
        return host;
    }
    let skip: usize = labels[..labels.len() - keep]
        .iter()
        .map(|label| label.len() + 1)
        .sum();
    &host[skip..]
}

/// The `Referer` a browser sends for a request to `target` made by the page at `referrer`,
/// under the default policy `strict-origin-when-cross-origin`: the whole URL (its fragment
/// is never kept) to the page's own origin, only the origin to other origins, and nothing
/// when the request goes from HTTPS to HTTP or the page is not an HTTP(S) page.
#[must_use]
pub fn default_referrer(referrer: &crate::ParsedUrl, target: &crate::ParsedUrl) -> Option<String> {
    let origin = referrer.origin_string();
    if origin == target.origin_string() {
        return matches!(
            referrer.scheme(),
            crate::UrlScheme::Http | crate::UrlScheme::Https
        )
        .then(|| referrer.as_str().to_string());
    }
    referrer_from_origin(&origin, target)
}

/// [`default_referrer`] when only the origin of the requesting page is known (a navigation
/// it started): the origin, unless the request goes from HTTPS to HTTP.
#[must_use]
pub fn referrer_from_origin(origin: &str, target: &crate::ParsedUrl) -> Option<String> {
    let lower = origin.to_ascii_lowercase();
    let secure = lower.starts_with("https://");
    if !secure && !lower.starts_with("http://") {
        return None;
    }
    if secure && target.scheme() == crate::UrlScheme::Http {
        return None;
    }
    Some(format!("{origin}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn referrers_follow_strict_origin_when_cross_origin() {
        let limits = lumen_limits::ResourceLimits::default();
        let url = |raw: &str| crate::ParsedUrl::parse(raw, &limits).unwrap();
        let page = url("https://www.example.com/news/today?id=7#top");
        assert_eq!(
            default_referrer(&page, &url("https://www.example.com/fonts?f=a")).as_deref(),
            Some("https://www.example.com/news/today?id=7")
        );
        assert_eq!(
            default_referrer(&page, &url("https://cdn.example.net/a.css")).as_deref(),
            Some("https://www.example.com/")
        );
        assert_eq!(
            default_referrer(&page, &url("http://cdn.example.net/a.css")),
            None
        );
        let plain = url("http://example.org/page");
        assert_eq!(
            default_referrer(&plain, &url("https://example.net/x")).as_deref(),
            Some("http://example.org/")
        );
        let file = url("file:///tmp/page.html");
        assert_eq!(default_referrer(&file, &url("https://example.net/x")), None);
        assert_eq!(
            referrer_from_origin("null", &url("https://example.net/")),
            None
        );
        assert_eq!(
            referrer_from_origin("https://a.example", &url("https://b.example/")).as_deref(),
            Some("https://a.example/")
        );
    }

    #[test]
    fn user_agent_is_chromium_compatible_and_names_lumen() {
        assert!(USER_AGENT.starts_with("Mozilla/5.0 ("));
        assert!(USER_AGENT.contains(PLATFORM_TOKEN));
        assert!(USER_AGENT.contains(" Chrome/"));
        assert!(USER_AGENT.contains(" Safari/537.36"));
        assert!(USER_AGENT.ends_with(" Lumen/0.16"));
        assert!(USER_AGENT.bytes().all(|b| (0x20..0x7f).contains(&b)));
    }

    #[test]
    fn fetch_site_compares_origins_and_registrable_domains() {
        assert_eq!(fetch_site(None, "https://web.whatsapp.com"), "none");
        let same = fetch_site(Some("https://a.example.com"), "https://a.example.com");
        assert_eq!(same, "same-origin");
        assert_eq!(
            fetch_site(Some("https://www.youtube.com"), "https://m.youtube.com"),
            "same-site"
        );
        assert_eq!(
            fetch_site(Some("https://a.example.co.uk"), "https://b.example.co.uk"),
            "same-site"
        );
        assert_eq!(
            fetch_site(Some("https://one.co.uk"), "https://two.co.uk"),
            "cross-site"
        );
        assert_eq!(
            fetch_site(
                Some("https://www.google.com.br:8443"),
                "https://google.com.br"
            ),
            "same-site"
        );
        assert_eq!(
            fetch_site(Some("http://example.com"), "https://example.com"),
            "cross-site"
        );
        assert_eq!(
            fetch_site(Some("https://github.com"), "https://githubassets.com"),
            "cross-site"
        );
        assert_eq!(
            fetch_site(Some("http://127.0.0.1:1"), "http://127.0.0.2:1"),
            "cross-site"
        );
        assert_eq!(
            fetch_site(Some("http://[::1]:1"), "http://[::1]:2"),
            "same-site"
        );
        assert_eq!(
            fetch_site(Some("null"), "https://example.com"),
            "cross-site"
        );
    }

    #[test]
    fn fetch_metadata_headers_describe_the_destination() {
        let document = fetch_metadata_headers(FetchDestination::Document, "none", true);
        let value = |headers: &[(String, String)], name: &str| {
            headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(
            value(&document, "Sec-Fetch-Dest").as_deref(),
            Some("document")
        );
        assert_eq!(
            value(&document, "Sec-Fetch-Mode").as_deref(),
            Some("navigate")
        );
        assert_eq!(value(&document, "Sec-Fetch-Site").as_deref(), Some("none"));
        assert_eq!(value(&document, "Sec-Fetch-User").as_deref(), Some("?1"));
        assert!(value(&document, "Accept").unwrap().starts_with("text/html"));

        let script = fetch_metadata_headers(FetchDestination::Script, "cross-site", false);
        assert_eq!(value(&script, "Sec-Fetch-Mode").as_deref(), Some("no-cors"));
        assert_eq!(value(&script, "Sec-Fetch-User"), None);
        assert_eq!(value(&script, "Upgrade-Insecure-Requests"), None);

        let font = fetch_metadata_headers(FetchDestination::Font, "same-site", false);
        assert_eq!(value(&font, "Sec-Fetch-Mode").as_deref(), Some("cors"));

        let image = fetch_metadata_headers(FetchDestination::Image, "same-origin", false);
        let accept = value(&image, "Accept").unwrap();
        assert!(accept.contains("image/webp") && !accept.contains("avif"));
    }
}
