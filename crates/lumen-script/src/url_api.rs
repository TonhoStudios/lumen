//! The components scripts read and write on `URL` and `location`, over `lumen-url`.

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind};
use lumen_url::Url;

/// A URL with its components as scripts see them.
#[derive(Debug, Clone)]
pub(crate) struct ParsedUrl {
    url: Url,
    pub(crate) origin: String,
    pub(crate) href: String,
}

impl ParsedUrl {
    fn new(url: Url, max_url_bytes: usize) -> Result<Self, LumenError> {
        let href = url.href();
        check_url_bytes_limit(href.len(), max_url_bytes)?;
        // Documents without an address live at `local://document`, which is their origin.
        let origin = if url.scheme() == "local" {
            format!("local://{}", url.host_and_port())
        } else {
            url.origin()
        };
        Ok(Self { url, origin, href })
    }

    pub(crate) fn protocol(&self) -> String {
        format!("{}:", self.url.scheme())
    }

    pub(crate) fn pathname(&self) -> &str {
        self.url.path()
    }

    pub(crate) fn search(&self) -> String {
        self.url.search()
    }

    /// The component a script reads with this name.
    pub(crate) fn component(&self, name: &str) -> Option<String> {
        Some(match name {
            "href" => self.href.clone(),
            "origin" => self.origin.clone(),
            "protocol" => self.protocol(),
            "username" => self.url.username().to_owned(),
            "password" => self.url.password().to_owned(),
            "host" => self.url.host_and_port(),
            "hostname" => self.url.host().to_owned(),
            "port" => self
                .url
                .port()
                .map_or_else(String::new, |port| port.to_string()),
            "pathname" => self.pathname().to_owned(),
            "search" => self.search(),
            "hash" => self.url.hash(),
            _ => return None,
        })
    }

    /// The URL after a script assigned `value` to a component other than `href`. Values the
    /// component cannot have leave the URL as it was.
    pub(crate) fn with_component(
        &self,
        name: &str,
        value: &str,
        max_url_bytes: usize,
    ) -> Result<Self, LumenError> {
        check_url_bytes_limit(value.len(), max_url_bytes)?;
        let mut url = self.url.clone();
        match name {
            "protocol" => url.set_scheme(value),
            "username" => url.set_username(value),
            "password" => url.set_password(value),
            "host" => url.set_host(value),
            "hostname" => url.set_hostname(value),
            "port" => url.set_port(value),
            "pathname" => url.set_path(value),
            "search" => url.set_search(value),
            "hash" => url.set_hash(value),
            _ => {}
        }
        Self::new(url, max_url_bytes)
    }
}

fn invalid_url_error(message: &str) -> LumenError {
    record(ErrorTier::Medium, Subsystem::Script, "INVALID_URL", message)
}

pub(crate) fn check_url_bytes_limit(len: usize, max_url_bytes: usize) -> Result<(), LumenError> {
    check_limit(LimitKind::UrlBytes, len, max_url_bytes).map_err(|violation| {
        record(
            ErrorTier::Medium,
            Subsystem::Script,
            violation.kind.as_str(),
            violation.to_string(),
        )
    })
}

/// `Url::parse` with what Lumen refuses on top of the standard: schemes whose URLs are code,
/// and control characters inside the URL.
fn parse_checked(raw: &str, base: Option<&Url>) -> Result<Url, &'static str> {
    let is_dropped = |c: char| matches!(c, '\t' | '\n' | '\r');
    if raw
        .trim_matches(|c: char| c <= ' ')
        .chars()
        .any(|c| c.is_control() && !is_dropped(c))
    {
        return Err("URL contains control characters");
    }
    let url = Url::parse(raw, base).map_err(|error| error.0)?;
    if matches!(url.scheme(), "javascript" | "vbscript") {
        return Err("disallowed or unsupported URL scheme");
    }
    Ok(url)
}

pub(crate) fn parse_absolute_url(raw: &str, max_url_bytes: usize) -> Result<ParsedUrl, LumenError> {
    check_url_bytes_limit(raw.len(), max_url_bytes)?;
    let url = parse_checked(raw, None).map_err(invalid_url_error)?;
    ParsedUrl::new(url, max_url_bytes)
}

/// Resolves `raw` against `base`, or against `fallback_base` when there is none.
pub(crate) fn resolve_url(
    raw: &str,
    base: Option<&str>,
    fallback_base: &str,
    max_url_bytes: usize,
) -> Result<ParsedUrl, LumenError> {
    check_url_bytes_limit(raw.len(), max_url_bytes)?;
    let base = match base {
        Some(base) => Some(parse_absolute_url(base, max_url_bytes)?),
        None => Url::parse(fallback_base, None)
            .ok()
            .and_then(|url| ParsedUrl::new(url, max_url_bytes).ok()),
    };
    let url = parse_checked(raw, base.as_ref().map(|base| &base.url)).map_err(invalid_url_error)?;
    ParsedUrl::new(url, max_url_bytes)
}

/// Reading a URL attribute is a non-throwing probe for invalid syntax.
/// The caller retains the original value. Resource limits still fail closed.
pub(crate) fn reflected_url(
    raw: &str,
    document: &str,
    max: usize,
    on_invalid: impl FnOnce(&'static str),
) -> Result<Option<ParsedUrl>, LumenError> {
    check_url_bytes_limit(raw.len(), max)?;
    let base = Url::parse(document, None)
        .ok()
        .map(|url| ParsedUrl::new(url, max))
        .transpose()?;
    match parse_checked(raw, base.as_ref().map(|base| &base.url)) {
        Ok(url) => ParsedUrl::new(url, max).map(Some),
        Err(reason) => {
            on_invalid(reason);
            Ok(None)
        }
    }
}

enum ArgumentError {
    Invalid(&'static str, &'static str),
    Limit(LumenError),
}

impl From<LumenError> for ArgumentError {
    fn from(error: LumenError) -> Self {
        Self::Limit(error)
    }
}

// Neither URL.canParse nor new URL has an implicit document base.
fn parse_arguments(raw: &str, base: Option<&str>, max: usize) -> Result<ParsedUrl, ArgumentError> {
    check_url_bytes_limit(raw.len(), max)?;
    let base = if let Some(value) = base {
        check_url_bytes_limit(value.len(), max)?;
        let url =
            parse_checked(value, None).map_err(|reason| ArgumentError::Invalid("base", reason))?;
        Some(ParsedUrl::new(url, max)?)
    } else {
        None
    };
    let url = parse_checked(raw, base.as_ref().map(|b| &b.url))
        .map_err(|reason| ArgumentError::Invalid("input", reason))?;
    Ok(ParsedUrl::new(url, max)?)
}

/// A negative probe is an ordinary result. Budget violations still go through the logger.
pub(crate) fn can_parse(raw: &str, base: Option<&str>, max: usize) -> bool {
    parse_arguments(raw, base, max).is_ok()
}

/// Parses the arguments of `new URL(raw, base)`; `invalid` records and makes the error of
/// an address that does not parse, from its message.
pub(crate) fn constructor_url(
    raw: &str,
    base: Option<&str>,
    max: usize,
    invalid: impl FnOnce(String) -> LumenError,
) -> Result<ParsedUrl, LumenError> {
    parse_arguments(raw, base, max).map_err(|error| match error {
        ArgumentError::Limit(error) => error,
        ArgumentError::Invalid(part, reason) => {
            invalid(format!("URL constructor {part}: {reason}"))
        }
    })
}

/// The address of the page, or the one of documents without an address.
pub(crate) fn parse_location_or_fallback(href: &str) -> ParsedUrl {
    Url::parse(href, None)
        .ok()
        .and_then(|url| ParsedUrl::new(url, usize::MAX).ok())
        .unwrap_or_else(|| ParsedUrl {
            url: Url::parse("local://document/", None).unwrap_or_default(),
            origin: "local://document".to_owned(),
            href: "local://document/".to_owned(),
        })
}
