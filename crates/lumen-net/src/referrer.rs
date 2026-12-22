//! Referrer policies: how much of its address a page reveals to the servers it calls.

use crate::identity::{default_referrer, referrer_from_origin};
use crate::ParsedUrl;

/// A policy of the Referrer Policy specification.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginWhenCrossOrigin,
    #[default]
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

impl ReferrerPolicy {
    /// The policy a keyword names; `None` for unknown ones, which are ignored.
    #[must_use]
    pub fn from_keyword(keyword: &str) -> Option<Self> {
        const KEYWORDS: [(&str, ReferrerPolicy); 8] = [
            ("no-referrer", ReferrerPolicy::NoReferrer),
            (
                "no-referrer-when-downgrade",
                ReferrerPolicy::NoReferrerWhenDowngrade,
            ),
            ("same-origin", ReferrerPolicy::SameOrigin),
            ("origin", ReferrerPolicy::Origin),
            ("strict-origin", ReferrerPolicy::StrictOrigin),
            (
                "origin-when-cross-origin",
                ReferrerPolicy::OriginWhenCrossOrigin,
            ),
            (
                "strict-origin-when-cross-origin",
                ReferrerPolicy::StrictOriginWhenCrossOrigin,
            ),
            ("unsafe-url", ReferrerPolicy::UnsafeUrl),
        ];
        let keyword = keyword.trim();
        KEYWORDS
            .iter()
            .find(|(name, _)| keyword.eq_ignore_ascii_case(name))
            .map(|(_, policy)| *policy)
    }

    /// The policy of the `Referrer-Policy` headers of a response: the last one known.
    #[must_use]
    pub fn from_headers(headers: &[(String, String)]) -> Option<Self> {
        headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("referrer-policy"))
            .flat_map(|(_, value)| value.split(','))
            .filter_map(Self::from_keyword)
            .next_back()
    }

    /// The policy of a `<meta name="referrer">`, which also knows four older keywords.
    #[must_use]
    pub fn from_meta(content: &str) -> Option<Self> {
        match content.trim().to_ascii_lowercase().as_str() {
            "never" => Some(Self::NoReferrer),
            "default" => Some(Self::default()),
            "always" => Some(Self::UnsafeUrl),
            "origin-when-crossorigin" => Some(Self::OriginWhenCrossOrigin),
            keyword => Self::from_keyword(keyword),
        }
    }

    /// The `Referer` of a request to `target` made by `page`.
    #[must_use]
    pub fn referrer(self, page: &ParsedUrl, target: &ParsedUrl) -> Option<String> {
        use crate::UrlScheme::{Http, Https};
        if !matches!(page.scheme(), Http | Https) {
            return None;
        }
        let origin = page.origin_string();
        let same_origin = origin == target.origin_string();
        let downgrade = page.scheme() == Https && target.scheme() == Http;
        let full = || Some(page.as_str().to_string());
        let only_origin = || Some(format!("{origin}/"));
        match self {
            Self::NoReferrer => None,
            Self::NoReferrerWhenDowngrade => (!downgrade).then(full).flatten(),
            Self::SameOrigin => same_origin.then(full).flatten(),
            Self::Origin => only_origin(),
            Self::StrictOrigin => (!downgrade).then(only_origin).flatten(),
            Self::OriginWhenCrossOrigin if same_origin => full(),
            Self::OriginWhenCrossOrigin => only_origin(),
            Self::StrictOriginWhenCrossOrigin => default_referrer(page, target),
            Self::UnsafeUrl => full(),
        }
    }

    /// [`Self::referrer`] when only the origin of the page is known. The rest of its address
    /// is never invented: policies that would send it send the origin.
    #[must_use]
    pub fn referrer_of_origin(self, origin: &str, target: &ParsedUrl) -> Option<String> {
        match self {
            Self::NoReferrer => None,
            Self::SameOrigin if origin != target.origin_string() => None,
            _ => referrer_from_origin(origin, target),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_limits::ResourceLimits;

    #[test]
    fn each_policy_reveals_what_the_specification_allows() {
        let url = |text: &str| ParsedUrl::parse(text, &ResourceLimits::default()).unwrap();
        let page = url("https://a.example/path?q=1");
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
            for (target, expected) in [&same, &cross, &plain].into_iter().zip(expected) {
                assert_eq!(
                    policy.referrer(&page, target).as_deref(),
                    expected,
                    "{keyword} to {}",
                    target.as_str()
                );
            }
        }
        let same_origin = ReferrerPolicy::SameOrigin;
        assert_eq!(
            same_origin.referrer_of_origin("https://a.example", &cross),
            None
        );
        assert_eq!(
            same_origin
                .referrer_of_origin("https://a.example", &same)
                .as_deref(),
            origin
        );
    }

    #[test]
    fn unknown_policies_are_ignored() {
        let header = |value: &str| {
            ReferrerPolicy::from_headers(&[("Referrer-Policy".into(), value.to_string())])
        };
        assert_eq!(
            header("no-referrer, future-policy"),
            Some(ReferrerPolicy::NoReferrer)
        );
        assert_eq!(
            header("origin, SAME-ORIGIN"),
            Some(ReferrerPolicy::SameOrigin)
        );
        assert_eq!(header("\u{0},,"), None);
        assert_eq!(
            ReferrerPolicy::from_meta(" never "),
            Some(ReferrerPolicy::NoReferrer)
        );
        assert_eq!(ReferrerPolicy::from_meta(""), None);
    }
}
