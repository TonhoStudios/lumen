//! The names of the referrer policies (Referrer Policy, "Referrer Policies"). What each one
//! reveals is decided where requests are made (`lumen-net`).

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
    /// Every policy. The position of each is its number between processes: add at the end.
    const ALL: [Self; 8] = [
        Self::NoReferrer,
        Self::NoReferrerWhenDowngrade,
        Self::SameOrigin,
        Self::Origin,
        Self::StrictOrigin,
        Self::OriginWhenCrossOrigin,
        Self::StrictOriginWhenCrossOrigin,
        Self::UnsafeUrl,
    ];

    /// The keyword that names this policy.
    #[must_use]
    pub const fn as_keyword(self) -> &'static str {
        match self {
            Self::NoReferrer => "no-referrer",
            Self::NoReferrerWhenDowngrade => "no-referrer-when-downgrade",
            Self::SameOrigin => "same-origin",
            Self::Origin => "origin",
            Self::StrictOrigin => "strict-origin",
            Self::OriginWhenCrossOrigin => "origin-when-cross-origin",
            Self::StrictOriginWhenCrossOrigin => "strict-origin-when-cross-origin",
            Self::UnsafeUrl => "unsafe-url",
        }
    }

    /// The number that stands for this policy between processes.
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// The policy with the number `code`; `None` when there is none.
    #[must_use]
    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.get(usize::from(code)).copied()
    }

    /// The policy a keyword names; `None` for unknown ones, which are ignored. This is also how
    /// a `referrerpolicy` attribute is read.
    #[must_use]
    pub fn from_keyword(keyword: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|policy| keyword.eq_ignore_ascii_case(policy.as_keyword()))
    }

    /// The policy of the `Referrer-Policy` headers of a response: the last one known.
    #[must_use]
    pub fn from_headers(headers: &[(String, String)]) -> Option<Self> {
        headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("referrer-policy"))
            .flat_map(|(_, value)| value.split(','))
            .filter_map(|keyword| Self::from_keyword(keyword.trim()))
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_and_codes_name_the_same_policies() {
        for (index, policy) in ReferrerPolicy::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(policy.code()), index);
            assert_eq!(ReferrerPolicy::from_code(policy.code()), Some(policy));
            assert_eq!(
                ReferrerPolicy::from_keyword(&policy.as_keyword().to_uppercase()),
                Some(policy)
            );
        }
        assert_eq!(ReferrerPolicy::from_code(8), None);
        assert_eq!(ReferrerPolicy::from_code(255), None);
        for unknown in ["", " origin", "never", "no-referrer,origin", "\u{0}"] {
            assert_eq!(ReferrerPolicy::from_keyword(unknown), None, "{unknown:?}");
        }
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
