#![forbid(unsafe_code)]

//! Bounded origin-scoped HTTP cookie jar enforcing `SameSite`, `Secure`, `HttpOnly`, and path/expiry rules.

use std::collections::BTreeMap;

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::url::{ParsedUrl, UrlScheme};

/// `SameSite` policy attribute for stored cookies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SameSitePolicy {
    Strict,
    #[default]
    Lax,
    None,
}

/// A single parsed cookie scoped to a canonical origin and path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCookie {
    pub name: String,
    pub value: String,
    pub origin: String,
    pub path: String,
    pub expires_at_ms: Option<u64>,
    pub http_only: bool,
    pub secure: bool,
    pub same_site: SameSitePolicy,
}

impl StoredCookie {
    /// Returns `true` if this cookie has expired at `now_ms`.
    #[must_use]
    pub fn is_expired(&self, now_ms: u64) -> bool {
        self.expires_at_ms.is_some_and(|exp| exp <= now_ms)
    }
}

/// Bounded per-origin cookie jar enforcing [`ResourceLimits`] without logging cookie contents.
#[derive(Debug, Clone, Default)]
pub struct CookieJar {
    by_origin: BTreeMap<String, Vec<StoredCookie>>,
}

impl CookieJar {
    /// Creates an empty cookie jar.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns all stored cookies for `origin` (including any not yet purged).
    #[must_use]
    pub fn cookies_for_origin(&self, origin: &str) -> &[StoredCookie] {
        self.by_origin.get(origin).map_or(&[], Vec::as_slice)
    }

    /// Returns the total number of stored cookies across all origins.
    #[must_use]
    pub fn len(&self) -> usize {
        self.by_origin.values().map(Vec::len).sum()
    }

    /// Returns `true` if no cookies are currently stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_origin.values().all(Vec::is_empty)
    }

    /// Removes all stored cookies.
    pub fn clear(&mut self) {
        self.by_origin.clear();
    }

    /// Removes all cookies expired at or before `now_ms`.
    pub fn purge_expired(&mut self, now_ms: u64) {
        self.by_origin.retain(|_, list| {
            list.retain(|c| !c.is_expired(now_ms));
            !list.is_empty()
        });
    }

    /// Parses and stores a `Set-Cookie` HTTP response header for `url`.
    pub fn set_cookie_header(
        &mut self,
        url: &ParsedUrl,
        raw: &str,
        now_ms: u64,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        self.insert_cookie(url, raw, now_ms, limits, true)
    }

    /// Parses and stores a cookie assigned via `document.cookie` (ignoring `HttpOnly` and
    /// refusing to overwrite existing `HttpOnly` cookies).
    pub fn set_document_cookie(
        &mut self,
        url: &ParsedUrl,
        raw: &str,
        now_ms: u64,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        self.insert_cookie(url, raw, now_ms, limits, false)
    }

    /// Serializes cookies visible to `document.cookie` for `url` at `now_ms`.
    #[must_use]
    pub fn document_cookie_string(&self, url: &ParsedUrl, now_ms: u64) -> String {
        if url.scheme() == UrlScheme::File {
            return String::new();
        }
        let origin = url.origin_string();
        let Some(cookies) = self.by_origin.get(&origin) else {
            return String::new();
        };

        let is_https = url.scheme() == UrlScheme::Https;
        let mut pairs = Vec::new();
        for cookie in cookies {
            if cookie.is_expired(now_ms)
                || cookie.http_only
                || (cookie.secure && !is_https)
                || (cookie.same_site == SameSitePolicy::None && (!cookie.secure || !is_https))
                || !path_matches(url.path(), &cookie.path)
            {
                continue;
            }
            pairs.push(format!("{}={}", cookie.name, cookie.value));
        }
        pairs.join("; ")
    }

    /// Formats the `Cookie` HTTP request header for `url` at `now_ms`, enforcing `Secure`,
    /// path matching, expiration, and `SameSite` policy.
    #[must_use]
    pub fn request_cookie_header(
        &self,
        url: &ParsedUrl,
        is_cross_site: bool,
        now_ms: u64,
    ) -> Option<String> {
        self.cookie_header(url, now_ms, |same_site| {
            !is_cross_site || same_site == SameSitePolicy::None
        })
    }

    /// The `Cookie` header of a `GET` that opens a page: one another site started still carries
    /// `SameSite=Lax` cookies, but no `Strict` ones.
    #[must_use]
    pub fn navigation_cookie_header(
        &self,
        url: &ParsedUrl,
        is_cross_site: bool,
        now_ms: u64,
    ) -> Option<String> {
        self.cookie_header(url, now_ms, |same_site| {
            !is_cross_site || same_site != SameSitePolicy::Strict
        })
    }

    fn cookie_header(
        &self,
        url: &ParsedUrl,
        now_ms: u64,
        allows: impl Fn(SameSitePolicy) -> bool,
    ) -> Option<String> {
        if url.scheme() == UrlScheme::File {
            return None;
        }
        let origin = url.origin_string();
        let cookies = self.by_origin.get(&origin)?;

        let is_https = url.scheme() == UrlScheme::Https;
        let mut pairs = Vec::new();
        for cookie in cookies {
            if cookie.is_expired(now_ms) || !path_matches(url.path(), &cookie.path) {
                continue;
            }
            if cookie.secure && !is_https {
                continue;
            }
            if cookie.same_site == SameSitePolicy::None && (!cookie.secure || !is_https) {
                continue;
            }
            if !allows(cookie.same_site) {
                continue;
            }
            pairs.push(format!("{}={}", cookie.name, cookie.value));
        }

        if pairs.is_empty() {
            None
        } else {
            Some(pairs.join("; "))
        }
    }

    fn insert_cookie(
        &mut self,
        url: &ParsedUrl,
        raw: &str,
        now_ms: u64,
        limits: &ResourceLimits,
        from_http: bool,
    ) -> Result<(), LumenError> {
        if url.scheme() == UrlScheme::File {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "COOKIE_UNSUPPORTED_SCHEME",
                "cookies are not supported for file:// URLs",
            ));
        }

        if raw.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n') {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "INVALID_COOKIE",
                "cookie header contains forbidden control characters",
            ));
        }

        check_limit(LimitKind::CookieBytes, raw.len(), limits.max_cookie_bytes).map_err(
            |violation| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Net,
                    violation.kind.as_str(),
                    format!(
                        "cookie byte size {} exceeds limit {}",
                        violation.attempted, violation.limit
                    ),
                )
            },
        )?;

        let Some(parsed) = parse_cookie_attributes(url, raw, now_ms, from_http) else {
            return Ok(());
        };

        let origin = url.origin_string();
        let list = self.by_origin.entry(origin.clone()).or_default();
        list.retain(|c| !c.is_expired(now_ms));

        let existing_idx = list
            .iter()
            .position(|c| c.name == parsed.cookie.name && c.path == parsed.cookie.path);

        if let Some(idx) = existing_idx {
            if !from_http && list[idx].http_only {
                return Ok(());
            }
            if parsed.expired_immediately {
                list.remove(idx);
                if list.is_empty() {
                    self.by_origin.remove(&origin);
                }
                return Ok(());
            }
            list[idx] = parsed.cookie;
            return Ok(());
        }

        if parsed.expired_immediately {
            if list.is_empty() {
                self.by_origin.remove(&origin);
            }
            return Ok(());
        }

        check_limit(
            LimitKind::CookiesPerOrigin,
            list.len().saturating_add(1),
            limits.max_cookies_per_origin,
        )
        .map_err(|violation| {
            record(
                ErrorTier::Medium,
                Subsystem::Net,
                violation.kind.as_str(),
                format!(
                    "origin cookie count {} exceeds limit {}",
                    violation.attempted, violation.limit
                ),
            )
        })?;

        list.push(parsed.cookie);
        Ok(())
    }
}

struct ParsedCookieRecord {
    cookie: StoredCookie,
    expired_immediately: bool,
}

fn parse_cookie_attributes(
    url: &ParsedUrl,
    raw: &str,
    now_ms: u64,
    from_http: bool,
) -> Option<ParsedCookieRecord> {
    let mut parts = raw.split(';');
    let name_value = parts.next()?.trim();
    let (raw_name, raw_value) = name_value.split_once('=')?;
    let name = raw_name.trim();
    if name.is_empty() || !name.bytes().all(is_valid_cookie_name_byte) {
        return None;
    }
    let value = raw_value.trim_matches(|c| c == ' ' || c == '\t');
    if value.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }

    let mut path: Option<String> = None;
    let mut max_age_ms: Option<Option<u64>> = None;
    let mut expires_ms: Option<Option<u64>> = None;
    let mut http_only = false;
    let mut secure = false;
    let mut same_site = SameSitePolicy::Lax;

    for attr in parts {
        let trimmed = attr.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (attr_name, attr_val) = match trimmed.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (trimmed, None),
        };

        if attr_name.eq_ignore_ascii_case("path") {
            if let Some(val) = attr_val {
                if val.starts_with('/') {
                    path = Some(val.to_string());
                }
            }
        } else if attr_name.eq_ignore_ascii_case("domain") {
            let val = attr_val?;
            if !domain_matches(url.host(), val) {
                return None;
            }
        } else if attr_name.eq_ignore_ascii_case("max-age") {
            if let Some(val) = attr_val {
                if let Some(secs) = parse_max_age_secs(val) {
                    if secs <= 0 {
                        max_age_ms = Some(Some(now_ms));
                    } else {
                        let delta_ms = (secs as u64).saturating_mul(1000);
                        max_age_ms = Some(Some(now_ms.saturating_add(delta_ms)));
                    }
                }
            }
        } else if attr_name.eq_ignore_ascii_case("expires") {
            if let Some(val) = attr_val {
                if let Some(ts_ms) = parse_http_date_ms(val) {
                    expires_ms = Some(Some(ts_ms));
                }
            }
        } else if attr_name.eq_ignore_ascii_case("httponly") {
            if from_http {
                http_only = true;
            }
        } else if attr_name.eq_ignore_ascii_case("secure") {
            secure = true;
        } else if attr_name.eq_ignore_ascii_case("samesite") {
            if let Some(val) = attr_val {
                if val.eq_ignore_ascii_case("strict") {
                    same_site = SameSitePolicy::Strict;
                } else if val.eq_ignore_ascii_case("lax") {
                    same_site = SameSitePolicy::Lax;
                } else if val.eq_ignore_ascii_case("none") {
                    same_site = SameSitePolicy::None;
                }
            }
        }
    }

    let expires_at_ms = match max_age_ms {
        Some(ts) => ts,
        None => expires_ms.flatten(),
    };
    let expired_immediately = expires_at_ms.is_some_and(|exp| exp <= now_ms);

    let cookie = StoredCookie {
        name: name.to_string(),
        value: value.to_string(),
        origin: url.origin_string(),
        path: path.unwrap_or_else(|| default_cookie_path(url.path())),
        expires_at_ms,
        http_only,
        secure,
        same_site,
    };

    Some(ParsedCookieRecord {
        cookie,
        expired_immediately,
    })
}

const fn is_valid_cookie_name_byte(b: u8) -> bool {
    b.is_ascii_graphic()
        && !matches!(
            b,
            b'(' | b')'
                | b'<'
                | b'>'
                | b'@'
                | b','
                | b';'
                | b':'
                | b'\\'
                | b'"'
                | b'/'
                | b'['
                | b']'
                | b'?'
                | b'='
                | b'{'
                | b'}'
        )
}

fn default_cookie_path(request_path: &str) -> String {
    if !request_path.starts_with('/') {
        return "/".to_string();
    }
    match request_path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(idx) => request_path[..idx].to_string(),
    }
}

fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    if request_path == cookie_path {
        return true;
    }
    if let Some(rest) = request_path.strip_prefix(cookie_path) {
        return cookie_path.ends_with('/') || rest.starts_with('/');
    }
    false
}

fn domain_matches(request_host: &str, raw_domain: &str) -> bool {
    let trimmed = raw_domain
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    if trimmed.is_empty() {
        return false;
    }
    let host_lower = request_host.to_ascii_lowercase();
    if host_lower == trimmed {
        return true;
    }
    host_lower.ends_with(&format!(".{trimmed}"))
}

fn parse_max_age_secs(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match trimmed.parse::<i64>() {
        Ok(v) => Some(v),
        Err(_) => {
            if trimmed.starts_with('-') {
                Some(i64::MIN)
            } else {
                Some(i64::MAX)
            }
        }
    }
}

fn parse_http_date_ms(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    let after_comma = match trimmed.split_once(',') {
        Some((_, rest)) => rest.trim(),
        None => trimmed,
    };
    let tokens: Vec<&str> = after_comma.split_whitespace().collect();

    let (day, month, year, time_str) = if tokens.len() == 5
        && (tokens[4].eq_ignore_ascii_case("GMT") || tokens[4].eq_ignore_ascii_case("UTC"))
    {
        (
            tokens[0].parse::<u32>().ok()?,
            parse_month(tokens[1])?,
            parse_year(tokens[2])?,
            tokens[3],
        )
    } else if tokens.len() == 3
        && tokens[0].contains('-')
        && (tokens[2].eq_ignore_ascii_case("GMT") || tokens[2].eq_ignore_ascii_case("UTC"))
    {
        let mut date_parts = tokens[0].split('-');
        let d = date_parts.next()?.parse::<u32>().ok()?;
        let m = parse_month(date_parts.next()?)?;
        let y = parse_year(date_parts.next()?)?;
        if date_parts.next().is_some() {
            return None;
        }
        (d, m, y, tokens[1])
    } else if tokens.len() == 5 && tokens[3].contains(':') {
        // asctime: "Sun Nov  6 08:49:37 1994"
        (
            tokens[2].parse::<u32>().ok()?,
            parse_month(tokens[1])?,
            parse_year(tokens[4])?,
            tokens[3],
        )
    } else {
        return None;
    };

    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if day > days_in_month(year, month) {
        return None;
    }

    let mut t_parts = time_str.split(':');
    let hour = t_parts.next()?.parse::<u64>().ok()?;
    let min = t_parts.next()?.parse::<u64>().ok()?;
    let sec = t_parts.next()?.parse::<u64>().ok()?;
    if t_parts.next().is_some() || hour > 23 || min > 59 || sec > 59 {
        return None;
    }

    let days = days_from_civil(year, month, day);
    if days < 0 {
        return Some(0);
    }
    let total_secs = (days as u64)
        .checked_mul(86_400)?
        .checked_add(hour * 3_600)?
        .checked_add(min * 60)?
        .checked_add(sec)?;
    total_secs.checked_mul(1000)
}

fn parse_month(s: &str) -> Option<u32> {
    if s.eq_ignore_ascii_case("jan") {
        Some(1)
    } else if s.eq_ignore_ascii_case("feb") {
        Some(2)
    } else if s.eq_ignore_ascii_case("mar") {
        Some(3)
    } else if s.eq_ignore_ascii_case("apr") {
        Some(4)
    } else if s.eq_ignore_ascii_case("may") {
        Some(5)
    } else if s.eq_ignore_ascii_case("jun") {
        Some(6)
    } else if s.eq_ignore_ascii_case("jul") {
        Some(7)
    } else if s.eq_ignore_ascii_case("aug") {
        Some(8)
    } else if s.eq_ignore_ascii_case("sep") {
        Some(9)
    } else if s.eq_ignore_ascii_case("oct") {
        Some(10)
    } else if s.eq_ignore_ascii_case("nov") {
        Some(11)
    } else if s.eq_ignore_ascii_case("dec") {
        Some(12)
    } else {
        None
    }
}

fn parse_year(s: &str) -> Option<i64> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let raw = s.parse::<i64>().ok()?;
    if s.len() == 2 {
        if raw < 70 {
            Some(2000 + raw)
        } else {
            Some(1900 + raw)
        }
    } else if s.len() == 4 {
        Some(raw)
    } else {
        None
    }
}

const fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

const fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + (day as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use lumen_error::{ErrorTier, ScopedThreadLogDir, Subsystem};
    use lumen_limits::ResourceLimits;

    use super::*;

    #[test]
    fn http_date_parser_matches_known_epoch_timestamps() {
        assert_eq!(parse_http_date_ms("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(
            parse_http_date_ms("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(1_445_412_480_000)
        );
        assert_eq!(
            parse_http_date_ms("Wednesday, 21-Oct-2015 07:28:00 GMT"),
            Some(1_445_412_480_000)
        );
        assert_eq!(parse_http_date_ms("not a date"), None);
        assert_eq!(parse_http_date_ms("Thu, 31 Feb 2025 00:00:00 GMT"), None);
    }

    #[test]
    fn cookie_jar_enforces_http_only_secure_samesite_path_and_expiry() {
        let _scope = ScopedThreadLogDir::new_temp("cookie_jar_policy");
        let limits = ResourceLimits::strict_for_tests();
        let mut jar = CookieJar::new();

        let https_app = ParsedUrl::parse("https://example.com/app/profile", &limits).unwrap();
        let https_other_path = ParsedUrl::parse("https://example.com/apple", &limits).unwrap();
        let http_app = ParsedUrl::parse("http://example.com/app/profile", &limits).unwrap();

        let now = 1_700_000_000_000u64;
        jar.set_cookie_header(
            &https_app,
            "sid=secret123; Path=/app; HttpOnly; Secure; SameSite=Strict; Max-Age=60",
            now,
            &limits,
        )
        .unwrap();
        jar.set_cookie_header(&https_app, "prefs=dark; Path=/; SameSite=Lax", now, &limits)
            .unwrap();
        jar.set_cookie_header(
            &https_app,
            "xsite=1; Path=/; Secure; SameSite=None",
            now,
            &limits,
        )
        .unwrap();
        // SameSite=None without Secure must not be served.
        jar.set_cookie_header(
            &https_app,
            "insecure_none=bad; Path=/; SameSite=None",
            now,
            &limits,
        )
        .unwrap();

        // JS document.cookie hides HttpOnly, respects path & Secure.
        assert_eq!(
            jar.document_cookie_string(&https_app, now),
            "prefs=dark; xsite=1"
        );
        assert_eq!(jar.document_cookie_string(&http_app, now), "");

        // Same-site HTTPS request to /app/profile includes sid, prefs, xsite.
        assert_eq!(
            jar.request_cookie_header(&https_app, false, now).as_deref(),
            Some("sid=secret123; prefs=dark; xsite=1")
        );
        // Path prefix /app must NOT match /apple.
        assert_eq!(
            jar.request_cookie_header(&https_other_path, false, now)
                .as_deref(),
            Some("prefs=dark; xsite=1")
        );
        // Cross-site HTTPS request only sends SameSite=None; Secure.
        assert_eq!(
            jar.request_cookie_header(&https_app, true, now).as_deref(),
            Some("xsite=1")
        );
        // Non-HTTPS cannot receive Secure cookies.
        assert_eq!(jar.request_cookie_header(&http_app, false, now), None);

        // After 60 seconds, sid expires while session cookies remain.
        assert_eq!(
            jar.request_cookie_header(&https_app, false, now + 60_000)
                .as_deref(),
            Some("prefs=dark; xsite=1")
        );

        // JS cannot set HttpOnly or overwrite an existing HttpOnly cookie.
        jar.set_document_cookie(&https_app, "sid=hijacked; Path=/app", now, &limits)
            .unwrap();
        jar.set_document_cookie(&https_app, "js_cookie=ok; HttpOnly; Path=/", now, &limits)
            .unwrap();
        assert_eq!(
            jar.request_cookie_header(&https_app, false, now).as_deref(),
            Some("sid=secret123; prefs=dark; xsite=1; js_cookie=ok")
        );
        assert!(jar
            .document_cookie_string(&https_app, now)
            .contains("js_cookie=ok"));

        // Past Expires or Max-Age=0 deletes existing cookie, invalid Expires is ignored.
        jar.set_cookie_header(
            &https_app,
            "prefs=gone; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
            now,
            &limits,
        )
        .unwrap();
        assert!(!jar
            .document_cookie_string(&https_app, now)
            .contains("prefs="));

        jar.set_cookie_header(
            &https_app,
            "keep=1; Path=/; Expires=not-a-valid-date",
            now,
            &limits,
        )
        .unwrap();
        assert!(jar
            .document_cookie_string(&https_app, now)
            .contains("keep=1"));
        jar.set_cookie_header(&https_app, "keep=0; Path=/; Max-Age=0", now, &limits)
            .unwrap();
        assert!(!jar
            .document_cookie_string(&https_app, now)
            .contains("keep="));
    }

    #[test]
    fn cookie_jar_enforces_limits_without_logging_cookie_values() {
        let scope = ScopedThreadLogDir::new_temp("cookie_jar_limits");
        let limits = ResourceLimits::strict_for_tests();
        let mut jar = CookieJar::new();
        let url = ParsedUrl::parse("https://example.com/", &limits).unwrap();
        let now = 1_000u64;

        let big_secret = format!("session_secret={}", "S".repeat(limits.max_cookie_bytes));
        let err_bytes = jar
            .set_cookie_header(&url, &big_secret, now, &limits)
            .unwrap_err();
        assert_eq!(err_bytes.tier, ErrorTier::Medium);
        assert_eq!(err_bytes.subsystem, Subsystem::Net);
        assert_eq!(err_bytes.code, "COOKIE_BYTES");

        for i in 0..limits.max_cookies_per_origin {
            jar.set_cookie_header(&url, &format!("k{i}=val{i}"), now, &limits)
                .unwrap();
        }
        let err_count = jar
            .set_cookie_header(&url, "overflow=secret_val", now, &limits)
            .unwrap_err();
        assert_eq!(err_count.tier, ErrorTier::Medium);
        assert_eq!(err_count.subsystem, Subsystem::Net);
        assert_eq!(err_count.code, "COOKIES_PER_ORIGIN");

        let med_log = std::fs::read_to_string(scope.path().join("medium.jsonl")).unwrap();
        assert!(med_log.contains("COOKIE_BYTES"));
        assert!(med_log.contains("COOKIES_PER_ORIGIN"));
        assert!(!med_log.contains("session_secret"));
        assert!(!med_log.contains("SSSS"));
        assert!(!med_log.contains("secret_val"));
    }
}
