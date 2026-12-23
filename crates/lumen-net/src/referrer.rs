//! How much of its address a page reveals to the servers it calls.

pub use lumen_url::ReferrerPolicy;

use lumen_limits::ResourceLimits;

use crate::{ParsedUrl, UrlScheme};

/// Referrers longer than this are cut to their origin (Referrer Policy, "Determine request's
/// Referrer").
const MAX_REFERRER_BYTES: usize = 4096;

/// Who makes a request and what may be told about it. Requests without a referrer have none of
/// these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Referrer {
    /// The address of the page (or what the page gave in its place).
    pub source: ParsedUrl,
    pub policy: ReferrerPolicy,
}

impl Referrer {
    /// The `Referer` of a request to `target`; `None` when nothing may be told.
    #[must_use]
    pub fn header_for(&self, target: &ParsedUrl) -> Option<String> {
        use ReferrerPolicy as Policy;
        if !matches!(self.source.scheme(), UrlScheme::Http | UrlScheme::Https) {
            return None;
        }
        let origin = self.source.origin_string();
        let same_origin = origin == target.origin_string();
        let downgrade = is_downgrade(&self.source, target);
        let only_origin = || Some(format!("{origin}/"));
        let full = || {
            let url = self.source.as_str();
            if url.len() > MAX_REFERRER_BYTES {
                only_origin()
            } else {
                Some(url.to_string())
            }
        };
        match self.policy {
            Policy::NoReferrer => None,
            Policy::NoReferrerWhenDowngrade if downgrade => None,
            Policy::NoReferrerWhenDowngrade | Policy::UnsafeUrl => full(),
            Policy::SameOrigin => same_origin.then(full).flatten(),
            Policy::Origin => only_origin(),
            Policy::StrictOrigin => (!downgrade).then(only_origin).flatten(),
            Policy::OriginWhenCrossOrigin | Policy::StrictOriginWhenCrossOrigin if same_origin => {
                full()
            }
            Policy::OriginWhenCrossOrigin => only_origin(),
            Policy::StrictOriginWhenCrossOrigin => (!downgrade).then(only_origin).flatten(),
        }
    }

    /// The referrer of the same request once `from` redirected it with `headers`: it stays as
    /// short as `from` saw it (`sent`), under the policy of the redirect if it has one.
    #[must_use]
    pub fn after_redirect(
        &self,
        sent: Option<&str>,
        headers: &[(String, String)],
        limits: &ResourceLimits,
    ) -> Option<Self> {
        let source = ParsedUrl::parse(sent?, limits).ok()?;
        Some(Self {
            source,
            policy: ReferrerPolicy::from_headers(headers).unwrap_or(self.policy),
        })
    }

    /// The `Origin` of a navigation that sends a form to `target` (Fetch, "append a request
    /// `Origin` header"): `null` where the policy hides who asks.
    #[must_use]
    pub fn form_origin_for(&self, target: &ParsedUrl) -> String {
        use ReferrerPolicy as Policy;
        let origin = self.source.origin_string();
        let hidden = match self.policy {
            Policy::NoReferrer => true,
            Policy::NoReferrerWhenDowngrade
            | Policy::StrictOrigin
            | Policy::StrictOriginWhenCrossOrigin => is_downgrade(&self.source, target),
            Policy::SameOrigin => origin != target.origin_string(),
            Policy::Origin | Policy::OriginWhenCrossOrigin | Policy::UnsafeUrl => false,
        };
        if hidden {
            "null".to_string()
        } else {
            origin
        }
    }
}

fn is_downgrade(source: &ParsedUrl, target: &ParsedUrl) -> bool {
    source.scheme() == UrlScheme::Https && target.scheme() == UrlScheme::Http
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> ParsedUrl {
        ParsedUrl::parse(text, &ResourceLimits::default()).unwrap()
    }

    fn referrer(source: &str, policy: ReferrerPolicy) -> Referrer {
        Referrer {
            source: url(source),
            policy,
        }
    }

    #[test]
    fn each_policy_reveals_what_the_specification_allows() {
        let (same, cross, plain) = (
            url("https://a.example/x"),
            url("https://b.example/x"),
            url("http://b.example/x"),
        );
        let full = Some("https://a.example/path?q=1");
        let origin = Some("https://a.example/");
        for (keyword, expected) in [
            ("no-referrer", [None, None, None]),
            ("no-referrer-when-downgrade", [full, full, None]),
            ("same-origin", [full, None, None]),
            ("origin", [origin, origin, origin]),
            ("strict-origin", [origin, origin, None]),
            ("origin-when-cross-origin", [full, origin, origin]),
            ("strict-origin-when-cross-origin", [full, origin, None]),
            ("unsafe-url", [full, full, full]),
        ] {
            let policy = ReferrerPolicy::from_keyword(keyword).unwrap();
            let referrer = referrer("https://a.example/path?q=1#top", policy);
            for (target, expected) in [&same, &cross, &plain].into_iter().zip(expected) {
                assert_eq!(
                    referrer.header_for(target).as_deref(),
                    expected,
                    "{keyword} to {}",
                    target.as_str()
                );
            }
        }
        let file = referrer("file:///tmp/page.html", ReferrerPolicy::UnsafeUrl);
        assert_eq!(file.header_for(&same), None);
    }

    #[test]
    fn long_addresses_are_cut_to_their_origin() {
        let limits = ResourceLimits {
            max_url_bytes: 2 * MAX_REFERRER_BYTES,
            ..ResourceLimits::default()
        };
        let long = format!("https://a.example/{}", "x".repeat(MAX_REFERRER_BYTES));
        let long = Referrer {
            source: ParsedUrl::parse(&long, &limits).unwrap(),
            policy: ReferrerPolicy::UnsafeUrl,
        };
        assert_eq!(
            long.header_for(&url("https://a.example/")).as_deref(),
            Some("https://a.example/")
        );
    }

    #[test]
    fn redirects_never_reveal_more_than_was_sent_before() {
        let limits = ResourceLimits::default();
        let page = "https://a.example/page?q=1";
        let policy = |value: &str| vec![("Referrer-Policy".to_string(), value.to_string())];
        // Sends to `first`, which redirects to `second` with `headers`.
        let follow = |start: ReferrerPolicy, first: &str, headers: &[_], second: &str| {
            let start = referrer(page, start);
            let sent = start.header_for(&url(first));
            start
                .after_redirect(sent.as_deref(), headers, &limits)?
                .header_for(&url(second))
        };
        let (a, b) = ("https://a.example/1", "https://b.example/2");
        let default = ReferrerPolicy::default();
        assert_eq!(follow(default, a, &[], a).as_deref(), Some(page));
        assert_eq!(
            follow(default, a, &[], b).as_deref(),
            Some("https://a.example/")
        );
        // Back at the page's own origin, the address is not restored.
        assert_eq!(
            follow(default, b, &[], a).as_deref(),
            Some("https://a.example/")
        );
        assert_eq!(follow(default, a, &[], "http://b.example/"), None);
        assert_eq!(follow(ReferrerPolicy::SameOrigin, a, &[], b), None);
        assert_eq!(follow(ReferrerPolicy::SameOrigin, b, &[], a), None);
        assert_eq!(follow(default, a, &policy("no-referrer"), a), None);
        assert_eq!(
            follow(default, a, &policy("unsafe-url"), b).as_deref(),
            Some(page)
        );
        assert_eq!(
            follow(default, a, &policy("nonsense"), b).as_deref(),
            Some("https://a.example/")
        );
    }

    #[test]
    fn forms_hide_their_origin_where_the_policy_says() {
        let (same, cross) = (url("https://a.example/x"), url("https://b.example/x"));
        let origin =
            |policy, target| referrer("https://a.example/p", policy).form_origin_for(target);
        assert_eq!(origin(ReferrerPolicy::NoReferrer, &same), "null");
        assert_eq!(
            origin(ReferrerPolicy::SameOrigin, &same),
            "https://a.example"
        );
        assert_eq!(origin(ReferrerPolicy::SameOrigin, &cross), "null");
        assert_eq!(
            origin(ReferrerPolicy::default(), &cross),
            "https://a.example"
        );
        assert_eq!(
            origin(ReferrerPolicy::default(), &url("http://b.example/")),
            "null"
        );
    }
}
