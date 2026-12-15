#![forbid(unsafe_code)]

//! URL parsing, relative resolution, and origin/scheme policy enforcement.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};
use lumen_url::{percent_encode, Component};

/// URL schemes permitted by Lumen's parser and navigation policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UrlScheme {
    Http,
    Https,
    File,
}

impl UrlScheme {
    /// Returns the lowercase canonical scheme name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
            Self::File => "file",
        }
    }

    /// Returns the default TCP port for network schemes, or `None` for `file://`.
    #[must_use]
    pub const fn default_port(self) -> Option<u16> {
        match self {
            Self::Http => Some(80),
            Self::Https => Some(443),
            Self::File => None,
        }
    }
}

impl fmt::Display for UrlScheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A validated, normalized URL without fragment or embedded credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedUrl {
    scheme: UrlScheme,
    host: String,
    port: Option<u16>,
    path: String,
    query: Option<String>,
    canonical: String,
    path_and_query_start: usize,
}

impl ParsedUrl {
    /// Parses and normalizes an absolute URL while enforcing `limits.max_url_bytes`
    /// and rejecting embedded credentials and unsupported schemes.
    pub fn parse(raw: &str, limits: &ResourceLimits) -> Result<Self, LumenError> {
        let raw = &*preprocess(raw);
        check_url_len(raw.len(), limits)?;
        validate_url_chars(raw)?;

        let without_fragment = raw.split_once('#').map_or(raw, |(before, _)| before);
        let (scheme, after_scheme) = split_scheme(without_fragment)?;

        match scheme {
            UrlScheme::Http | UrlScheme::Https => parse_network_url(scheme, after_scheme, limits),
            UrlScheme::File => parse_file_url(after_scheme, limits),
        }
    }

    /// Resolves `reference` relative to `self`, enforcing `limits.max_url_bytes`
    /// and origin scheme policy (blocking `http(s):// -> file://` escalation).
    pub fn resolve(&self, reference: &str, limits: &ResourceLimits) -> Result<Self, LumenError> {
        let reference = &*preprocess(reference);
        check_url_len(reference.len(), limits)?;
        validate_url_chars(reference)?;

        if has_scheme_prefix(reference) {
            let target = Self::parse(reference, limits)?;
            self.validate_subresource_access(&target)?;
            return Ok(target);
        }

        let ref_no_frag = reference
            .split_once('#')
            .map_or(reference, |(before, _)| before);

        if ref_no_frag.is_empty() {
            return Ok(self.clone());
        }

        if let Some(scheme_rel) = ref_no_frag.strip_prefix("//") {
            let full = format!("{}://{scheme_rel}", self.scheme.as_str());
            let target = Self::parse(&full, limits)?;
            self.validate_subresource_access(&target)?;
            return Ok(target);
        }

        if ref_no_frag.starts_with('/') {
            let (raw_path, raw_query) = split_path_query(ref_no_frag);
            let path = normalize_path(raw_path);
            let query = raw_query.map(str::to_string);
            return build_parsed_url(
                self.scheme,
                self.host.clone(),
                self.port,
                path,
                query,
                limits,
            );
        }

        if let Some(raw_query) = ref_no_frag.strip_prefix('?') {
            return build_parsed_url(
                self.scheme,
                self.host.clone(),
                self.port,
                self.path.clone(),
                Some(raw_query.to_string()),
                limits,
            );
        }

        let (rel_path, rel_query) = split_path_query(ref_no_frag);
        let base_dir = match self.path.rfind('/') {
            Some(idx) => &self.path[..=idx],
            None => "/",
        };
        let merged = format!("{base_dir}{rel_path}");
        let path = normalize_path(&merged);
        let query = rel_query.map(str::to_string);
        build_parsed_url(
            self.scheme,
            self.host.clone(),
            self.port,
            path,
            query,
            limits,
        )
    }

    /// Blocks `http://` or `https://` origins from loading `file://` subresources.
    pub fn validate_subresource_access(&self, target: &Self) -> Result<(), LumenError> {
        if matches!(self.scheme, UrlScheme::Http | UrlScheme::Https)
            && target.scheme == UrlScheme::File
        {
            return Err(record(
                ErrorTier::High,
                Subsystem::Net,
                "ORIGIN_SCHEME_VIOLATION",
                format!(
                    "blocked {} origin subresource access to file:// target",
                    self.scheme
                ),
            ));
        }
        Ok(())
    }

    /// Blocks `http://` or `https://` responses from redirecting to `file://` targets.
    pub fn validate_redirect_target(&self, target: &Self) -> Result<(), LumenError> {
        if matches!(self.scheme, UrlScheme::Http | UrlScheme::Https)
            && target.scheme == UrlScheme::File
        {
            return Err(record(
                ErrorTier::High,
                Subsystem::Net,
                "ORIGIN_SCHEME_VIOLATION",
                format!("blocked {} redirect to file:// target", self.scheme),
            ));
        }
        Ok(())
    }

    /// Returns the URL scheme.
    #[must_use]
    pub const fn scheme(&self) -> UrlScheme {
        self.scheme
    }

    /// Returns the normalized host (bracketed for IPv6 literals, empty for `file:///...`).
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Returns the explicit port from the URL, if specified.
    #[must_use]
    pub const fn port(&self) -> Option<u16> {
        self.port
    }

    /// Returns the effective TCP port (`80` for HTTP, `443` for HTTPS, or `None` for `file://`).
    #[must_use]
    pub const fn effective_port(&self) -> Option<u16> {
        match self.scheme {
            UrlScheme::Http => Some(match self.port {
                Some(p) => p,
                None => 80,
            }),
            UrlScheme::Https => Some(match self.port {
                Some(p) => p,
                None => 443,
            }),
            UrlScheme::File => None,
        }
    }

    /// Returns the normalized path (always starting with `'/'`).
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Returns the query string without the leading `'?'`, if present.
    #[must_use]
    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// Returns `path` plus `?<query>` when present, suitable as an HTTP/1.1 origin-form target.
    #[must_use]
    pub fn path_and_query(&self) -> &str {
        &self.canonical[self.path_and_query_start..]
    }

    /// Returns the normalized canonical URL string (without `#fragment`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.canonical
    }

    /// Converts a `file://` URL into a local filesystem path when valid for the current OS.
    #[must_use]
    pub fn to_file_path(&self) -> Option<PathBuf> {
        if self.scheme != UrlScheme::File {
            return None;
        }
        if !self.host.is_empty() && !self.host.eq_ignore_ascii_case("localhost") {
            return None;
        }
        let decoded = percent_decode_utf8(&self.path)?;
        if decoded.contains('\0') {
            return None;
        }

        #[cfg(windows)]
        {
            file_path_to_windows_pathbuf(&decoded)
        }

        #[cfg(not(windows))]
        {
            if decoded.starts_with('/') {
                Some(PathBuf::from(decoded))
            } else {
                None
            }
        }
    }

    /// Returns the host formatted for TCP socket resolution / TLS `ServerName` (unbracketed IPv6).
    pub(crate) fn socket_host(&self) -> &str {
        strip_ipv6_brackets(&self.host)
    }

    /// Formats the HTTP/1.1 `Host` header value (omitting the default port when matching scheme).
    pub(crate) fn http_host_header(&self) -> String {
        match (self.port, self.scheme.default_port()) {
            (Some(port), Some(default)) if port != default => format!("{}:{port}", self.host),
            _ => self.host.clone(),
        }
    }

    /// Returns the serialized origin string (`scheme://host[:port]` for HTTP/HTTPS, or `"null"` for `file://`).
    #[must_use]
    pub fn origin_string(&self) -> String {
        match self.scheme {
            UrlScheme::Http | UrlScheme::Https => {
                let host_port = self.http_host_header();
                format!("{}://{host_port}", self.scheme.as_str())
            }
            UrlScheme::File => "null".to_string(),
        }
    }
}

impl fmt::Display for ParsedUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical)
    }
}

pub(crate) fn strip_ipv6_brackets(host: &str) -> &str {
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        let inner = &host[1..host.len() - 1];
        if inner.parse::<Ipv6Addr>().is_ok() {
            return inner;
        }
    }
    host
}

fn check_url_len(len: usize, limits: &ResourceLimits) -> Result<(), LumenError> {
    check_limit(LimitKind::UrlBytes, len, limits.max_url_bytes).map_err(|violation| {
        record(
            ErrorTier::Medium,
            Subsystem::Net,
            violation.kind.as_str(),
            violation.to_string(),
        )
    })
}

/// Cleans a URL string as the URL Standard's parser does before parsing: leading and
/// trailing C0 controls and spaces are removed, tabs and newlines anywhere are removed, and
/// the remaining spaces and control characters are percent-encoded. (HTML attributes such as
/// `href="\n  /path "` routinely carry such whitespace.)
fn preprocess(raw: &str) -> std::borrow::Cow<'_, str> {
    let trimmed = raw.trim_matches(|c: char| c <= ' ');
    if !trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return std::borrow::Cow::Borrowed(trimmed);
    }
    let mut out = String::with_capacity(trimmed.len() + 8);
    for c in trimmed.chars() {
        if matches!(c, '\t' | '\n' | '\r') {
            continue;
        }
        if c.is_control() || c.is_whitespace() {
            let mut buf = [0u8; 4];
            for byte in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    std::borrow::Cow::Owned(out)
}

fn validate_url_chars(raw: &str) -> Result<(), LumenError> {
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "URL contains whitespace or control characters",
        ));
    }
    Ok(())
}

fn has_scheme_prefix(input: &str) -> bool {
    let mut chars = input.char_indices();
    let Some((_, first)) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    for (idx, ch) in chars {
        if ch == ':' {
            return idx > 0;
        }
        if !(ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')) {
            return false;
        }
    }
    false
}

fn split_scheme(raw: &str) -> Result<(UrlScheme, &str), LumenError> {
    if raw.is_empty() {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "URL is empty",
        ));
    }

    let Some(colon_idx) = raw.find(':') else {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "URL is missing scheme separator ':'",
        ));
    };

    let raw_scheme = &raw[..colon_idx];
    if raw_scheme.is_empty()
        || !raw_scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        || !raw_scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "URL has invalid scheme syntax",
        ));
    }

    let scheme_lower = raw_scheme.to_ascii_lowercase();
    let scheme = match scheme_lower.as_str() {
        "http" => UrlScheme::Http,
        "https" => UrlScheme::Https,
        "file" => UrlScheme::File,
        other => {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "UNSUPPORTED_URL_SCHEME",
                format!("unsupported URL scheme '{other}'"),
            ));
        }
    };

    let rest = &raw[colon_idx + 1..];
    let Some(after_slashes) = rest.strip_prefix("//") else {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            format!("URL with scheme '{scheme}' is missing '://'"),
        ));
    };

    Ok((scheme, after_slashes))
}

fn parse_network_url(
    scheme: UrlScheme,
    after_slashes: &str,
    limits: &ResourceLimits,
) -> Result<ParsedUrl, LumenError> {
    let split_idx = after_slashes
        .find(['/', '?'])
        .unwrap_or(after_slashes.len());
    let authority = &after_slashes[..split_idx];
    let suffix = &after_slashes[split_idx..];

    if authority.is_empty() || authority.contains('\\') {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "URL authority is empty or contains invalid characters",
        ));
    }

    if let Some((_, host_part)) = authority.rsplit_once('@') {
        return Err(record(
            ErrorTier::High,
            Subsystem::Net,
            "URL_CREDENTIALS_REJECTED",
            format!(
                "embedded URL credentials rejected for {}://[REDACTED]@{host_part}",
                scheme.as_str()
            ),
        ));
    }

    let (host, port) = parse_authority_host_port(authority)?;
    let (raw_path, raw_query) = split_path_query(suffix);
    let path = if raw_path.is_empty() {
        "/".to_string()
    } else {
        normalize_path(raw_path)
    };
    let query = raw_query.map(str::to_string);

    build_parsed_url(scheme, host, port, path, query, limits)
}

fn parse_file_url(after_slashes: &str, limits: &ResourceLimits) -> Result<ParsedUrl, LumenError> {
    let split_idx = after_slashes
        .find(['/', '?'])
        .unwrap_or(after_slashes.len());
    let authority = &after_slashes[..split_idx];
    let suffix = &after_slashes[split_idx..];

    if authority.contains('@') {
        let host_part = authority.rsplit_once('@').map_or("", |(_, h)| h);
        return Err(record(
            ErrorTier::High,
            Subsystem::Net,
            "URL_CREDENTIALS_REJECTED",
            format!("embedded URL credentials rejected for file://[REDACTED]@{host_part}"),
        ));
    }

    if authority.contains('\\') || suffix.contains('\\') {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "file:// URL must use forward slashes",
        ));
    }

    let host = if authority.is_empty() {
        String::new()
    } else if authority.eq_ignore_ascii_case("localhost") {
        "localhost".to_string()
    } else {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "file:// URL authority must be empty or 'localhost'",
        ));
    };

    if suffix.is_empty() {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "file:// URL is missing a path",
        ));
    }

    let (raw_path, raw_query) = split_path_query(suffix);
    let path = if raw_path.is_empty() {
        "/".to_string()
    } else {
        normalize_path(raw_path)
    };
    let query = raw_query.map(str::to_string);

    build_parsed_url(UrlScheme::File, host, None, path, query, limits)
}

fn parse_authority_host_port(authority: &str) -> Result<(String, Option<u16>), LumenError> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close_rel) = after_open.find(']') else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "INVALID_URL",
                "unclosed IPv6 literal in URL authority",
            ));
        };
        let ipv6_str = &after_open[..close_rel];
        let ipv6: Ipv6Addr = ipv6_str.parse().map_err(|_| {
            record(
                ErrorTier::Medium,
                Subsystem::Net,
                "INVALID_URL",
                "invalid IPv6 address in URL authority",
            )
        })?;
        let remainder = &after_open[close_rel + 1..];
        let port = if remainder.is_empty() {
            None
        } else if let Some(port_str) = remainder.strip_prefix(':') {
            Some(parse_port(port_str)?)
        } else {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "INVALID_URL",
                "unexpected trailing characters after IPv6 literal",
            ));
        };
        return Ok((format!("[{ipv6}]"), port));
    }

    if authority.contains(['[', ']']) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "unexpected bracket in URL authority",
        ));
    }

    let (raw_host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(parse_port(p)?)),
        None => (authority, None),
    };

    let host = validate_and_normalize_host(raw_host)?;
    Ok((host, port))
}

fn parse_port(port_str: &str) -> Result<u16, LumenError> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "invalid port syntax in URL authority",
        ));
    }
    let port: u16 = port_str.parse().map_err(|_| {
        record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "port out of range in URL authority",
        )
    })?;
    if port == 0 {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "port 0 is not permitted in URL authority",
        ));
    }
    Ok(port)
}

fn validate_and_normalize_host(raw_host: &str) -> Result<String, LumenError> {
    if raw_host.is_empty() || raw_host.len() > 253 {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "INVALID_URL",
            "URL hostname length is invalid",
        ));
    }

    if let Ok(ipv4) = raw_host.parse::<Ipv4Addr>() {
        return Ok(ipv4.to_string());
    }

    // Internationalized names travel as Punycode.
    let lower = lumen_url::host_to_ascii(raw_host)
        .map_err(|error| record(ErrorTier::Medium, Subsystem::Net, "INVALID_URL", error.0))?;
    for label in lower.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "INVALID_URL",
                "invalid hostname label in URL",
            ));
        }
    }

    Ok(lower)
}

fn split_path_query(input: &str) -> (&str, Option<&str>) {
    match input.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (input, None),
    }
}

/// Resolves `.` and `..` segments of an absolute path as the URL Standard does (its path
/// state); empty segments (`a//b`) are kept, since servers may treat them as meaningful.
fn normalize_path(raw: &str) -> String {
    let body = raw.strip_prefix('/').unwrap_or(raw);
    let segments: Vec<&str> = body.split('/').collect();
    let last = segments.len() - 1;
    let mut out: Vec<&str> = Vec::with_capacity(segments.len());
    for (index, segment) in segments.iter().enumerate() {
        let is_last = index == last;
        if is_single_dot(segment) {
            if is_last {
                out.push("");
            }
        } else if is_double_dot(segment) {
            out.pop();
            if is_last {
                out.push("");
            }
        } else {
            out.push(segment);
        }
    }
    let mut path = String::with_capacity(raw.len().max(1));
    path.push('/');
    path.push_str(&out.join("/"));
    path
}

fn is_single_dot(segment: &str) -> bool {
    segment == "." || segment.eq_ignore_ascii_case("%2e")
}

fn is_double_dot(segment: &str) -> bool {
    matches!(
        segment.to_ascii_lowercase().as_str(),
        ".." | ".%2e" | "%2e." | "%2e%2e"
    )
}

fn build_parsed_url(
    scheme: UrlScheme,
    host: String,
    port: Option<u16>,
    path: String,
    query: Option<String>,
    limits: &ResourceLimits,
) -> Result<ParsedUrl, LumenError> {
    // Only ASCII travels in a request; what is already escaped stays as it is.
    let path = percent_encode(&path, Component::Path);
    let query = query.map(|query| percent_encode(&query, Component::SpecialQuery));
    let mut canonical = String::with_capacity(
        scheme.as_str().len()
            + 3
            + host.len()
            + 6
            + path.len()
            + query.as_ref().map_or(0, |q| q.len() + 1),
    );
    canonical.push_str(scheme.as_str());
    canonical.push_str("://");
    canonical.push_str(&host);
    if let Some(p) = port {
        use std::fmt::Write as _;
        let _ = write!(canonical, ":{p}");
    }
    let path_and_query_start = canonical.len();
    canonical.push_str(&path);
    if let Some(q) = &query {
        canonical.push('?');
        canonical.push_str(q);
    }

    check_url_len(canonical.len(), limits)?;

    Ok(ParsedUrl {
        scheme,
        host,
        port,
        path,
        query,
        canonical,
        path_and_query_start,
    })
}

fn percent_decode_utf8(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = *bytes.get(i + 1)?;
            let lo = *bytes.get(i + 2)?;
            let val = (hex_nibble(hi)? << 4) | hex_nibble(lo)?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(windows)]
fn file_path_to_windows_pathbuf(decoded: &str) -> Option<PathBuf> {
    let trimmed = decoded.strip_prefix('/')?;
    let mut chars = trimmed.chars();
    let drive = chars.next()?;
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    let sep = chars.next()?;
    if sep != ':' && sep != '|' {
        return None;
    }
    let rest = chars.as_str();
    if !rest.is_empty() && !rest.starts_with('/') {
        return None;
    }

    let mut win_path = String::with_capacity(trimmed.len() + 1);
    win_path.push(drive.to_ascii_uppercase());
    win_path.push(':');
    if rest.is_empty() {
        win_path.push('\\');
    } else {
        for ch in rest.chars() {
            if ch == '/' {
                win_path.push('\\');
            } else {
                win_path.push(ch);
            }
        }
    }
    Some(PathBuf::from(win_path))
}
