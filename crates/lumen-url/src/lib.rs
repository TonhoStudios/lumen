//! URLs as web pages see them: the parser, serializer and setters of the URL Standard.
//!
//! This crate only understands URLs. Which schemes and hosts may be loaded is decided where
//! resources are fetched (`lumen-net`).

mod host;
mod path;
mod percent;
mod referrer;
#[cfg(test)]
mod tests;

pub use host::{host_to_ascii, parse_host};
pub use percent::{percent_decode, percent_encode, Component};
pub use referrer::ReferrerPolicy;

/// Why a URL could not be parsed. The text never repeats the URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UrlError(pub &'static str);

impl std::fmt::Display for UrlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for UrlError {}

/// A parsed URL. Every component is stored as it is serialized.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Url {
    scheme: String,
    username: String,
    password: String,
    host: Option<String>,
    port: Option<u16>,
    path: String,
    /// The path is one opaque text (`mailto:someone@example.com`), not a list of segments.
    opaque: bool,
    query: Option<String>,
    fragment: Option<String>,
}

fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

/// `scheme` and what follows the colon, when `text` starts with a scheme.
fn split_scheme(text: &str) -> Option<(String, &str)> {
    let (scheme, rest) = text.split_once(':')?;
    let mut bytes = scheme.bytes();
    let valid = bytes.next()?.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
    valid.then(|| (scheme.to_ascii_lowercase(), rest))
}

fn parse_port(text: &str, scheme: &str) -> Result<Option<u16>, UrlError> {
    if text.is_empty() {
        return Ok(None);
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(UrlError("invalid port"));
    }
    let port: u16 = text.parse().map_err(|_| UrlError("port out of range"))?;
    Ok((default_port(scheme) != Some(port)).then_some(port))
}

impl Url {
    /// Parses `input`, against `base` when it is relative.
    pub fn parse(input: &str, base: Option<&Self>) -> Result<Self, UrlError> {
        let input: String = input
            .trim_matches(|c: char| c <= ' ')
            .chars()
            .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
            .collect();
        let (text, fragment) = match input.split_once('#') {
            Some((text, fragment)) => (text, Some(fragment)),
            None => (input.as_str(), None),
        };
        let mut url = match split_scheme(text) {
            Some((scheme, rest)) => {
                let same = base.filter(|base| {
                    base.scheme == scheme && base.is_special() && !rest.starts_with(['/', '\\'])
                });
                match same {
                    // `https:page` is relative to a base of the same scheme.
                    Some(base) => base.join(rest)?,
                    None => Self::parse_after_scheme(scheme, rest)?,
                }
            }
            None => {
                let base = base.ok_or(UrlError("relative URL without a base"))?;
                if base.opaque && !(text.is_empty() && fragment.is_some()) {
                    return Err(UrlError("the base URL has no hierarchy to resolve against"));
                }
                base.join(text)?
            }
        };
        url.fragment = fragment.map(|text| percent_encode(text, Component::Fragment));
        Ok(url)
    }

    /// Whether the scheme is one the standard treats specially.
    #[must_use]
    pub fn is_special(&self) -> bool {
        self.scheme == "file" || default_port(&self.scheme).is_some()
    }

    fn slash(&self) -> &'static [char] {
        if self.is_special() {
            &['/', '\\']
        } else {
            &['/']
        }
    }

    fn parse_after_scheme(scheme: String, rest: &str) -> Result<Self, UrlError> {
        let mut url = Self {
            scheme,
            ..Self::default()
        };
        let slash = url.slash();
        if url.scheme == "file" {
            url.parse_file(rest)?;
        } else if url.is_special() {
            // Any number of slashes, of either kind, comes before the host.
            url.parse_authority_and_path(rest.trim_start_matches(slash))?;
        } else if let Some(after) = rest.strip_prefix("//") {
            url.parse_authority_and_path(after)?;
        } else if rest.starts_with('/') {
            url.set_path_and_query(rest);
        } else {
            let (path, query) = match rest.split_once('?') {
                Some((path, query)) => (path, Some(query)),
                None => (rest, None),
            };
            url.opaque = true;
            url.path = percent_encode(path, Component::Opaque);
            url.query = query.map(|query| percent_encode(query, Component::Query));
        }
        Ok(url)
    }

    fn parse_file(&mut self, rest: &str) -> Result<(), UrlError> {
        let slash = self.slash();
        self.host = Some(String::new());
        let after = rest
            .strip_prefix(slash)
            .and_then(|rest| rest.strip_prefix(slash));
        let Some(after) = after else {
            self.set_path_and_query(rest);
            return Ok(());
        };
        let end = after
            .find(|c| c == '?' || slash.contains(&c))
            .unwrap_or(after.len());
        // `file://C:/x` names a drive, not a host.
        if path::is_drive(&after[..end]) {
            self.set_path_and_query(after);
            return Ok(());
        }
        if end > 0 {
            let host = parse_host(&after[..end])?;
            if host != "localhost" {
                self.host = Some(host);
            }
        }
        self.set_path_and_query(&after[end..]);
        Ok(())
    }

    fn parse_authority_and_path(&mut self, text: &str) -> Result<(), UrlError> {
        let slash = self.slash();
        let end = text
            .find(|c| c == '?' || slash.contains(&c))
            .unwrap_or(text.len());
        let (authority, rest) = text.split_at(end);
        let host_and_port = match authority.rsplit_once('@') {
            Some((user_info, host)) => {
                let (name, password) = user_info.split_once(':').unwrap_or((user_info, ""));
                self.username = percent_encode(name, Component::UserInfo);
                self.password = percent_encode(password, Component::UserInfo);
                host
            }
            None => authority,
        };
        let (host, port) = split_port(host_and_port);
        let port = port.unwrap_or("");
        if host.is_empty() && (self.is_special() || !port.is_empty()) {
            return Err(UrlError("URL has no host"));
        }
        self.host = Some(self.read_host(host)?);
        self.port = parse_port(port, &self.scheme)?;
        self.set_path_and_query(rest);
        Ok(())
    }

    fn read_host(&self, host: &str) -> Result<String, UrlError> {
        if self.is_special() || host.starts_with('[') {
            return parse_host(host);
        }
        if host.bytes().any(|b| b"\0\t\n\r <>[\\]^|".contains(&b)) {
            return Err(UrlError("host has a character hosts cannot have"));
        }
        Ok(percent_encode(host, Component::Opaque))
    }

    fn query_component(&self) -> Component {
        if self.is_special() {
            Component::SpecialQuery
        } else {
            Component::Query
        }
    }

    /// Sets the path and query from text that starts where the host ended.
    fn set_path_and_query(&mut self, text: &str) {
        let (path, query) = match text.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (text, None),
        };
        self.path = if path.is_empty() && !self.is_special() {
            String::new()
        } else {
            path::normalize(path, self.is_special(), self.scheme == "file")
        };
        self.query = query.map(|query| percent_encode(query, self.query_component()));
    }

    /// Resolves a reference without scheme or fragment.
    fn join(&self, reference: &str) -> Result<Self, UrlError> {
        let slash = self.slash();
        let mut url = self.clone();
        url.fragment = None;
        let without_first = reference.strip_prefix(slash);
        if without_first.is_some_and(|rest| rest.starts_with(slash)) {
            return Self::parse_after_scheme(
                self.scheme.clone(),
                &format!("//{}", &reference[2..]),
            );
        }
        let is_file = self.scheme == "file";
        if without_first.is_some() {
            // A path from the root of a `file:` URL stays on the drive of the base.
            let drive = path::drive_of(&self.path)
                .filter(|_| is_file && path::drive_of(reference).is_none());
            match drive {
                Some(drive) => url.set_path_and_query(&format!("/{drive}{reference}")),
                None => url.set_path_and_query(reference),
            }
        } else if let Some(query) = reference.strip_prefix('?') {
            url.query = Some(percent_encode(query, self.query_component()));
        } else if is_file && reference.split(slash).next().is_some_and(path::is_drive) {
            url.set_path_and_query(reference);
        } else if !reference.is_empty() {
            let directory = self.path.rfind('/').map_or("/", |at| &self.path[..=at]);
            url.set_path_and_query(&format!("{directory}{reference}"));
        }
        Ok(url)
    }

    /// The whole URL as text.
    #[must_use]
    pub fn href(&self) -> String {
        let mut out = format!("{}:", self.scheme);
        if self.host.is_some() {
            out.push_str("//");
            if !self.username.is_empty() || !self.password.is_empty() {
                out.push_str(&self.username);
                if !self.password.is_empty() {
                    out.push(':');
                    out.push_str(&self.password);
                }
                out.push('@');
            }
            out.push_str(&self.host_and_port());
        } else if !self.opaque && self.path.starts_with("//") {
            out.push_str("/.");
        }
        out.push_str(&self.path);
        if let Some(query) = &self.query {
            out.push('?');
            out.push_str(query);
        }
        if let Some(fragment) = &self.fragment {
            out.push('#');
            out.push_str(fragment);
        }
        out
    }

    /// `scheme://host[:port]`, or `null` for URLs that only share an origin with themselves.
    #[must_use]
    pub fn origin(&self) -> String {
        if self.scheme == "blob" {
            return Self::parse(&self.path, None)
                .ok()
                .filter(|inner| matches!(inner.scheme.as_str(), "http" | "https"))
                .map_or_else(|| "null".to_owned(), |inner| inner.origin());
        }
        if default_port(&self.scheme).is_some() {
            format!("{}://{}", self.scheme, self.host_and_port())
        } else {
            "null".to_owned()
        }
    }

    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }

    #[must_use]
    pub fn password(&self) -> &str {
        &self.password
    }

    #[must_use]
    pub fn host(&self) -> &str {
        self.host.as_deref().unwrap_or("")
    }

    #[must_use]
    pub const fn port(&self) -> Option<u16> {
        self.port
    }

    /// The host with the port when it is not the default one of the scheme.
    #[must_use]
    pub fn host_and_port(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.host()),
            None => self.host().to_owned(),
        }
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The query with its `?`, or nothing when it is absent or empty.
    #[must_use]
    pub fn search(&self) -> String {
        match self.query.as_deref() {
            None | Some("") => String::new(),
            Some(query) => format!("?{query}"),
        }
    }

    /// The fragment with its `#`, or nothing when it is absent or empty.
    #[must_use]
    pub fn hash(&self) -> String {
        match self.fragment.as_deref() {
            None | Some("") => String::new(),
            Some(fragment) => format!("#{fragment}"),
        }
    }

    fn can_have_credentials(&self) -> bool {
        !self.host().is_empty() && self.scheme != "file"
    }

    /// Changes the scheme, between special schemes or between others. Like the setters below,
    /// a value the URL cannot have changes nothing.
    pub fn set_scheme(&mut self, value: &str) {
        let text = format!("{}:", value.split(':').next().unwrap_or(""));
        let Some((scheme, _)) = split_scheme(&text) else {
            return;
        };
        let special = scheme == "file" || default_port(&scheme).is_some();
        let has_network_parts = self.port.is_some() || !self.username.is_empty();
        if special != self.is_special()
            || (scheme == "file" && has_network_parts)
            || (self.scheme == "file" && self.host().is_empty())
        {
            return;
        }
        self.scheme = scheme;
        if self.port == default_port(&self.scheme) {
            self.port = None;
        }
    }

    pub fn set_username(&mut self, value: &str) {
        if self.can_have_credentials() {
            self.username = percent_encode(value, Component::UserInfo);
        }
    }

    pub fn set_password(&mut self, value: &str) {
        if self.can_have_credentials() {
            self.password = percent_encode(value, Component::UserInfo);
        }
    }

    /// Sets the host and, when `value` has one, the port.
    pub fn set_host(&mut self, value: &str) {
        if self.opaque {
            return;
        }
        let slash = self.slash();
        let end = value
            .find(|c| matches!(c, '?' | '#') || slash.contains(&c))
            .unwrap_or(value.len());
        let (host, port) = split_port(&value[..end]);
        if host.is_empty() && self.is_special() {
            return;
        }
        if let Ok(host) = self.read_host(host) {
            self.host = Some(host);
            if let Some(port) = port.filter(|port| !port.is_empty()) {
                self.set_port(port);
            }
        }
    }

    pub fn set_hostname(&mut self, value: &str) {
        if split_port(value).1.is_none() {
            self.set_host(value);
        }
    }

    pub fn set_port(&mut self, value: &str) {
        if !self.can_have_credentials() {
            return;
        }
        let digits = value
            .find(|c: char| !c.is_ascii_digit())
            .map_or(value, |end| &value[..end]);
        if value.is_empty() {
            self.port = None;
        } else if !digits.is_empty() {
            if let Ok(port) = parse_port(digits, &self.scheme) {
                self.port = port;
            }
        }
    }

    pub fn set_path(&mut self, value: &str) {
        if !self.opaque {
            self.path = path::normalize(value, self.is_special(), self.scheme == "file");
        }
    }

    pub fn set_search(&mut self, value: &str) {
        let value = value.strip_prefix('?').unwrap_or(value);
        self.query = (!value.is_empty()).then(|| percent_encode(value, self.query_component()));
    }

    pub fn set_hash(&mut self, value: &str) {
        let value = value.strip_prefix('#').unwrap_or(value);
        self.fragment = (!value.is_empty()).then(|| percent_encode(value, Component::Fragment));
    }
}

/// Splits `host:port`, leaving the colons inside `[…]` alone.
fn split_port(text: &str) -> (&str, Option<&str>) {
    let after_brackets = text.rfind(']').map_or(0, |at| at + 1);
    match text[after_brackets..].find(':') {
        Some(at) => (
            &text[..after_brackets + at],
            Some(&text[after_brackets + at + 1..]),
        ),
        None => (text, None),
    }
}
