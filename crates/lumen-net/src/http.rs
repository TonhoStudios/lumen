#![forbid(unsafe_code)]

//! Bounded HTTP/1.1 client, response parser, chunked transfer decoder, and gzip/deflate/Brotli
//! decoding.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lumen_compress::deflate::{
    decompress_deflate_raw as inflate_raw_deflate_bounded, decompress_zlib as inflate_zlib_bounded,
};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, BudgetCounter, LimitKind, ResourceLimits};

use crate::referrer::Referrer;
use crate::tls::connect_tls;
use crate::url::{ParsedUrl, UrlScheme};

const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(25);
const GZIP_FLAG_FTEXT: u8 = 0x01;
const GZIP_FLAG_FHCRC: u8 = 0x02;
const GZIP_FLAG_FEXTRA: u8 = 0x04;
const GZIP_FLAG_FNAME: u8 = 0x08;
const GZIP_FLAG_FCOMMENT: u8 = 0x10;
const GZIP_FLAG_RESERVED_MASK: u8 = 0xE0;

/// Cooperative cancellation token checked across connect, TLS handshake, header, and body reads.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    cancelled: Arc<AtomicBool>,
}

impl CancellationToken {
    /// Creates a new uncancelled token.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Signals cancellation to any active request observing this token.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    /// Returns `true` if [`CancellationToken::cancel`] has been called.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// HTTP/1.1 request methods supported by [`HttpClient`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HttpMethod {
    #[default]
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

impl HttpMethod {
    /// Returns the uppercase wire token for this HTTP method.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
        }
    }

    /// Parses an ASCII case-insensitive HTTP method token.
    #[must_use]
    pub fn from_str_ci(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("GET") {
            Some(Self::Get)
        } else if trimmed.eq_ignore_ascii_case("POST") {
            Some(Self::Post)
        } else if trimmed.eq_ignore_ascii_case("PUT") {
            Some(Self::Put)
        } else if trimmed.eq_ignore_ascii_case("PATCH") {
            Some(Self::Patch)
        } else if trimmed.eq_ignore_ascii_case("DELETE") {
            Some(Self::Delete)
        } else if trimmed.eq_ignore_ascii_case("HEAD") {
            Some(Self::Head)
        } else if trimmed.eq_ignore_ascii_case("OPTIONS") {
            Some(Self::Options)
        } else {
            None
        }
    }
}

/// Request method, headers, and optional body for [`HttpClient::request`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HttpRequestOptions {
    pub method: HttpMethod,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// Who makes the request. The client writes the `Referer` header from it, again for each
    /// redirect.
    pub referrer: Option<Referrer>,
}

/// Decoded HTTP/1.1 response returned by [`HttpClient`] and response parsers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub final_url: ParsedUrl,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The `Referer` sent to `final_url`.
    pub referrer: Option<String>,
}

impl HttpResponse {
    /// Returns the first header value matching `name` (ASCII case-insensitive).
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }

    /// Returns the `Content-Type` header value, if present.
    #[must_use]
    pub fn content_type(&self) -> Option<&str> {
        self.header("content-type")
    }
}

/// Validates fail-closed Same-Origin Policy and CORS (`Access-Control-Allow-Origin`) access
/// for a scripted `fetch()` response from `document_origin`.
pub fn validate_cors_access(
    document_origin: &str,
    response: &HttpResponse,
) -> Result<(), LumenError> {
    let target_origin = response.final_url.origin_string();
    let doc_origin = document_origin.trim();
    if doc_origin != "null" && doc_origin == target_origin {
        return Ok(());
    }
    if let Some(acao) = response.header("access-control-allow-origin") {
        let trimmed = acao.trim();
        if trimmed == "*" || (doc_origin != "null" && trimmed == doc_origin) {
            return Ok(());
        }
    }
    Err(record(
        ErrorTier::Medium,
        Subsystem::Net,
        "CORS_ORIGIN_DENIED",
        format!(
            "blocked cross-origin response from {} for document origin {}",
            target_origin,
            if doc_origin.is_empty() {
                "null"
            } else {
                doc_origin
            }
        ),
    ))
}

/// Returns `true` if a cross-origin request with `method` and `headers` requires a CORS preflight (`OPTIONS`).
#[must_use]
pub fn requires_cors_preflight(method: HttpMethod, headers: &[(String, String)]) -> bool {
    let is_simple_method = matches!(
        method,
        HttpMethod::Get | HttpMethod::Head | HttpMethod::Post
    );
    if !is_simple_method {
        return true;
    }
    headers
        .iter()
        .any(|(name, value)| !is_cors_safelisted_header(name, value))
}

/// Whether only the engine may set the request header `name` (the forbidden request-headers of
/// the Fetch standard): a script that could set them would forge its origin or cookies, or
/// change how the message is framed.
#[must_use]
pub fn is_forbidden_request_header(name: &str, value: &str) -> bool {
    const FORBIDDEN: [&str; 21] = [
        "accept-charset",
        "accept-encoding",
        "access-control-request-headers",
        "access-control-request-method",
        "connection",
        "content-length",
        "cookie",
        "cookie2",
        "date",
        "dnt",
        "expect",
        "host",
        "keep-alive",
        "origin",
        "referer",
        "set-cookie",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "via",
    ];
    let name = name.trim().to_ascii_lowercase();
    if FORBIDDEN.contains(&name.as_str()) || name.starts_with("proxy-") || name.starts_with("sec-")
    {
        return true;
    }
    matches!(
        name.as_str(),
        "x-http-method" | "x-http-method-override" | "x-method-override"
    ) && value.split(',').any(|method| {
        let method = method.trim();
        ["connect", "trace", "track"]
            .iter()
            .any(|forbidden| method.eq_ignore_ascii_case(forbidden))
    })
}

fn is_cors_safelisted_header(name: &str, value: &str) -> bool {
    if name.eq_ignore_ascii_case("accept")
        || name.eq_ignore_ascii_case("accept-language")
        || name.eq_ignore_ascii_case("content-language")
    {
        return true;
    }
    if name.eq_ignore_ascii_case("content-type") {
        let media_type = value.split(';').next().unwrap_or("").trim();
        return media_type.eq_ignore_ascii_case("application/x-www-form-urlencoded")
            || media_type.eq_ignore_ascii_case("multipart/form-data")
            || media_type.eq_ignore_ascii_case("text/plain");
    }
    false
}

/// Validates a CORS preflight (`OPTIONS`) response for `document_origin`, `requested_method`,
/// and `requested_headers`.
pub fn validate_cors_preflight(
    document_origin: &str,
    requested_method: HttpMethod,
    requested_headers: &[(String, String)],
    preflight_response: &HttpResponse,
) -> Result<(), LumenError> {
    if !(200..300).contains(&preflight_response.status) {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "CORS_PREFLIGHT_DENIED",
            format!(
                "CORS preflight failed with HTTP status {}",
                preflight_response.status
            ),
        ));
    }

    let doc_origin = document_origin.trim();
    let origin_allowed = preflight_response
        .headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("access-control-allow-origin"))
        .any(|(_, v)| {
            let trimmed = v.trim();
            trimmed == "*"
                || (!doc_origin.is_empty() && doc_origin != "null" && trimmed == doc_origin)
        });
    if !origin_allowed {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "CORS_PREFLIGHT_DENIED",
            "CORS preflight response missing matching Access-Control-Allow-Origin",
        ));
    }

    let method_str = requested_method.as_str();
    let is_safelisted_method = matches!(
        requested_method,
        HttpMethod::Get | HttpMethod::Head | HttpMethod::Post
    );
    let method_allowed = is_safelisted_method
        || header_token_list(&preflight_response.headers, "access-control-allow-methods")
            .any(|token| token == "*" || token.eq_ignore_ascii_case(method_str));
    if !method_allowed {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Net,
            "CORS_PREFLIGHT_DENIED",
            format!("CORS preflight denied requested method {method_str}"),
        ));
    }

    let non_simple_headers: Vec<&str> = requested_headers
        .iter()
        .filter(|(name, value)| !is_cors_safelisted_header(name, value))
        .map(|(name, _)| name.as_str())
        .collect();
    if !non_simple_headers.is_empty() {
        let allowed_headers: Vec<&str> =
            header_token_list(&preflight_response.headers, "access-control-allow-headers")
                .collect();
        let wildcard = allowed_headers.contains(&"*");
        if !wildcard {
            for req_name in non_simple_headers {
                if !allowed_headers
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(req_name))
                {
                    return Err(record(
                        ErrorTier::Medium,
                        Subsystem::Net,
                        "CORS_PREFLIGHT_DENIED",
                        "CORS preflight denied requested non-simple header",
                    ));
                }
            }
        }
    }

    Ok(())
}

fn header_token_list<'a>(
    headers: &'a [(String, String)],
    header_name: &'static str,
) -> impl Iterator<Item = &'a str> {
    headers
        .iter()
        .filter(move |(k, _)| k.eq_ignore_ascii_case(header_name))
        .flat_map(|(_, v)| v.split(',').map(str::trim).filter(|s| !s.is_empty()))
}

/// Bounded HTTP/1.1 + fail-closed HTTPS client enforcing [`ResourceLimits`].
#[derive(Debug, Clone)]
pub struct HttpClient {
    limits: ResourceLimits,
}

impl HttpClient {
    /// Constructs a new client configured with `limits`.
    #[must_use]
    pub const fn new(limits: ResourceLimits) -> Self {
        Self { limits }
    }

    /// Returns the resource limits enforced by this client.
    #[must_use]
    pub const fn limits(&self) -> &ResourceLimits {
        &self.limits
    }

    /// Fetches `url` over HTTP or HTTPS with redirect following and limit enforcement.
    pub fn get(&self, url: &str) -> Result<HttpResponse, LumenError> {
        self.get_with_cancel(url, None)
    }

    /// Fetches `url` over HTTP or HTTPS while observing an optional [`CancellationToken`].
    pub fn get_with_cancel(
        &self,
        url: &str,
        cancel: Option<&CancellationToken>,
    ) -> Result<HttpResponse, LumenError> {
        check_cancelled(cancel)?;
        let parsed = ParsedUrl::parse(url, &self.limits)?;
        self.get_parsed(&parsed, cancel)
    }

    /// Fetches an already-parsed HTTP or HTTPS URL while observing an optional [`CancellationToken`].
    pub fn get_parsed(
        &self,
        url: &ParsedUrl,
        cancel: Option<&CancellationToken>,
    ) -> Result<HttpResponse, LumenError> {
        self.request_parsed(url, &HttpRequestOptions::default(), cancel)
    }

    /// Executes an HTTP or HTTPS request configured by `opts` while enforcing [`ResourceLimits`],
    /// header injection checks, and optional cancellation.
    pub fn request(
        &self,
        url: &str,
        opts: &HttpRequestOptions,
        cancel: Option<&CancellationToken>,
    ) -> Result<HttpResponse, LumenError> {
        check_cancelled(cancel)?;
        validate_request_options(opts, &self.limits)?;
        let parsed = ParsedUrl::parse(url, &self.limits)?;
        self.request_parsed(&parsed, opts, cancel)
    }

    /// Executes an already-parsed HTTP or HTTPS request configured by `opts`.
    pub fn request_parsed(
        &self,
        url: &ParsedUrl,
        opts: &HttpRequestOptions,
        cancel: Option<&CancellationToken>,
    ) -> Result<HttpResponse, LumenError> {
        check_cancelled(cancel)?;
        validate_request_options(opts, &self.limits)?;

        let mut current_url = url.clone();
        let mut current_opts = opts.clone();
        let mut redirects_followed = 0usize;
        let mut redirect_cookies = crate::cookies::CookieJar::new();
        let mut has_redirect_cookies = false;

        loop {
            check_cancelled(cancel)?;
            if current_url.scheme() == UrlScheme::File {
                return Err(net_error(
                    ErrorTier::Medium,
                    "FILE_URL_REQUIRES_LOCAL_READER",
                    "file:// URLs must be opened by the local file reader, not HttpClient",
                ));
            }

            let sent_referrer = current_opts
                .referrer
                .as_ref()
                .and_then(|referrer| referrer.header_for(&current_url));
            if opts.referrer.is_some() {
                set_referer(&mut current_opts.headers, sent_referrer.as_deref());
            }

            match self.fetch_once(&current_url, &current_opts, cancel)? {
                FetchOutcome::Complete(mut resp) => {
                    resp.referrer = sent_referrer;
                    return Ok(resp);
                }
                FetchOutcome::Redirect {
                    status,
                    location,
                    headers,
                } => {
                    if redirects_followed >= self.limits.max_redirects {
                        return Err(limit_error(
                            LimitKind::HttpRedirects,
                            redirects_followed + 1,
                            self.limits.max_redirects,
                        ));
                    }
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                    for (name, value) in &headers {
                        if name.eq_ignore_ascii_case("set-cookie")
                            && redirect_cookies
                                .set_cookie_header(&current_url, value, now_ms, &self.limits)
                                .is_ok()
                        {
                            has_redirect_cookies = true;
                        }
                    }
                    let next_url = current_url.resolve(&location, &self.limits)?;
                    current_url.validate_redirect_target(&next_url)?;
                    let cross_origin = current_url.origin_string() != next_url.origin_string();
                    if cross_origin {
                        current_opts.headers.retain(|(name, _)| {
                            !name.eq_ignore_ascii_case("cookie")
                                && !name.eq_ignore_ascii_case("authorization")
                                && !name.eq_ignore_ascii_case("referer")
                        });
                    }
                    if has_redirect_cookies {
                        let next_cookie =
                            if matches!(current_opts.method, HttpMethod::Get | HttpMethod::Head) {
                                redirect_cookies.navigation_cookie_header(
                                    &next_url,
                                    cross_origin,
                                    now_ms,
                                )
                            } else {
                                redirect_cookies.request_cookie_header(
                                    &next_url,
                                    cross_origin,
                                    now_ms,
                                )
                            };
                        if let Some(jar_hdr) = next_cookie {
                            merge_cookie_header(&mut current_opts.headers, &jar_hdr);
                        }
                    }
                    current_opts.referrer = current_opts.referrer.and_then(|referrer| {
                        referrer.after_redirect(sent_referrer.as_deref(), &headers, &self.limits)
                    });
                    if status == 303
                        || (matches!(status, 301 | 302) && current_opts.method == HttpMethod::Post)
                    {
                        current_opts.method = HttpMethod::Get;
                        current_opts.body = None;
                        current_opts
                            .headers
                            .retain(|(name, _)| !name.eq_ignore_ascii_case("content-type"));
                    }
                    current_url = next_url;
                    redirects_followed += 1;
                }
            }
        }
    }

    fn fetch_once(
        &self,
        url: &ParsedUrl,
        opts: &HttpRequestOptions,
        cancel: Option<&CancellationToken>,
    ) -> Result<FetchOutcome, LumenError> {
        if url.scheme() == UrlScheme::File {
            return Err(net_error(
                ErrorTier::Medium,
                "FILE_URL_REQUIRES_LOCAL_READER",
                "file:// URLs must be opened by the local file reader, not HttpClient",
            ));
        }

        let transfer_timeout = Duration::from_millis(self.limits.net_read_timeout_ms);
        let pool_key = crate::pool::PoolKey::for_url(url);
        let idempotent = matches!(
            opts.method,
            HttpMethod::Get | HttpMethod::Head | HttpMethod::Options
        );

        // Try a pooled keep-alive connection only for idempotent requests (when the caller did
        // not ask for `Connection: close`). Non-idempotent requests (e.g. POST) open a fresh
        // connection so an idle socket closed by the peer without TLS `close_notify` never
        // causes a spurious read error or an unsafe retry.
        if idempotent && !crate::pool::connection_header_closes(&opts.headers) {
            if let Some(pooled) = crate::pool::take(&pool_key) {
                let deadline = Instant::now() + transfer_timeout;
                match self.execute_http_exchange(
                    pooled,
                    url,
                    opts,
                    deadline,
                    cancel,
                    Some(&pool_key),
                    true,
                ) {
                    Ok(outcome) => return Ok(outcome),
                    Err(ExchangeError::StalePooled) => {
                        // Server closed the idle socket; fall through silently to a fresh dial.
                    }
                    Err(ExchangeError::Fatal(err)) => return Err(err),
                }
            }
        }

        let stream = connect_tcp_bounded(url, &self.limits, cancel)?;
        let _ = stream.set_nodelay(true);
        let deadline = Instant::now() + transfer_timeout;
        let initial_io_timeout = transfer_timeout.max(Duration::from_millis(1));
        let _ = stream.set_read_timeout(Some(initial_io_timeout));
        let _ = stream.set_write_timeout(Some(initial_io_timeout));

        let transport = match url.scheme() {
            UrlScheme::Http => crate::pool::PooledStream::Plain(stream),
            UrlScheme::Https => {
                let tls_stream = connect_tls(stream, url.host())?;
                check_cancelled(cancel)?;
                crate::pool::PooledStream::Tls(Box::new(tls_stream))
            }
            UrlScheme::File => unreachable!(),
        };

        self.execute_http_exchange(
            transport,
            url,
            opts,
            deadline,
            cancel,
            Some(&pool_key),
            false,
        )
        .map_err(|err| match err {
            ExchangeError::Fatal(e) => e,
            ExchangeError::StalePooled => net_error(
                ErrorTier::Medium,
                "NET_READ_FAILED",
                "connection closed unexpectedly",
            ),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_http_exchange(
        &self,
        mut stream: crate::pool::PooledStream,
        url: &ParsedUrl,
        opts: &HttpRequestOptions,
        deadline: Instant,
        cancel: Option<&CancellationToken>,
        pool_key: Option<&crate::pool::PoolKey>,
        retry_on_stale: bool,
    ) -> Result<FetchOutcome, ExchangeError> {
        if let Err(err) = write_http_request(&mut stream, url, opts, deadline, cancel) {
            if retry_on_stale && err.code == "NET_WRITE_FAILED" {
                return Err(ExchangeError::StalePooled);
            }
            return Err(ExchangeError::Fatal(err));
        }

        let mut timed = TimedCancelStream {
            inner: stream,
            deadline,
            cancel,
        };
        let head = parse_http_headers_from_stream_checked(
            &mut timed,
            url.host(),
            &self.limits,
            cancel,
            retry_on_stale,
        )?;

        if is_redirect_status(head.status) {
            if let Some(location) = find_header(&head.headers, "location") {
                if location.is_empty() {
                    return Err(ExchangeError::Fatal(net_error(
                        ErrorTier::Medium,
                        "HTTP_MALFORMED_RESPONSE",
                        "HTTP redirect response has empty Location header",
                    )));
                }
                return Ok(FetchOutcome::Redirect {
                    status: head.status,
                    location: location.to_string(),
                    headers: head.headers,
                });
            }
        }

        let (response, reusable) = finish_http_response_body_with_keepalive(
            &mut timed,
            url.clone(),
            head,
            opts.method,
            &self.limits,
            cancel,
        )
        .map_err(ExchangeError::Fatal)?;

        if reusable
            && !crate::pool::connection_header_closes(&opts.headers)
            && !crate::pool::connection_header_closes(&response.headers)
        {
            if let Some(key) = pool_key {
                crate::pool::put(key.clone(), timed.inner);
            }
        }

        Ok(FetchOutcome::Complete(response))
    }
}

enum ExchangeError {
    StalePooled,
    Fatal(LumenError),
}

enum FetchOutcome {
    Complete(HttpResponse),
    Redirect {
        status: u16,
        location: String,
        headers: Vec<(String, String)>,
    },
}

/// Replaces the `Referer` of `headers` with `referrer`, or removes it.
fn set_referer(headers: &mut Vec<(String, String)>, referrer: Option<&str>) {
    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("referer"));
    headers.extend(referrer.map(|value| ("Referer".to_string(), value.to_string())));
}

/// Parses a complete bounded HTTP/1.1 response from an arbitrary [`Read`] stream.
pub fn parse_http_response_stream<R: Read>(
    reader: R,
    final_url: ParsedUrl,
    limits: &ResourceLimits,
) -> Result<HttpResponse, LumenError> {
    parse_http_response_stream_with_cancel(reader, final_url, limits, None)
}

/// Parses a complete bounded HTTP/1.1 response from `reader` while checking `cancel`.
pub fn parse_http_response_stream_with_cancel<R: Read>(
    mut reader: R,
    final_url: ParsedUrl,
    limits: &ResourceLimits,
    cancel: Option<&CancellationToken>,
) -> Result<HttpResponse, LumenError> {
    let head = parse_http_headers_from_stream(&mut reader, final_url.host(), limits, cancel)?;
    finish_http_response_body(&mut reader, final_url, head, limits, cancel)
}

/// Parses a complete bounded HTTP/1.1 response from an in-memory byte slice.
pub fn parse_http_response_bytes(
    bytes: &[u8],
    final_url: ParsedUrl,
    limits: &ResourceLimits,
) -> Result<HttpResponse, LumenError> {
    parse_http_response_stream(bytes, final_url, limits)
}

/// Decompresses an RFC 1952 gzip payload (including concatenated members and
/// `Z_SYNC_FLUSH`-terminated HTTP responses) while enforcing `max_output` against gzip bombs.
pub fn decode_gzip_bounded(compressed: &[u8], max_output: usize) -> Result<Vec<u8>, LumenError> {
    let mut output = Vec::new();
    let mut member_start = 0usize;

    loop {
        let member = &compressed[member_start..];
        let ends_with_sync_flush =
            member.len() >= 15 && member.ends_with(&[0x00, 0x00, 0xFF, 0xFF]);
        if member.len() < 18 && !ends_with_sync_flush {
            return Err(net_error(
                ErrorTier::Medium,
                "GZIP_INVALID",
                "gzip stream is shorter than minimum 18-byte RFC 1952 envelope",
            ));
        }
        if member[0] != 0x1F || member[1] != 0x8B {
            return Err(net_error(
                ErrorTier::Medium,
                "GZIP_INVALID",
                "invalid gzip magic header bytes",
            ));
        }
        if member[2] != 8 {
            return Err(net_error(
                ErrorTier::Medium,
                "GZIP_INVALID",
                format!("unsupported gzip compression method {}", member[2]),
            ));
        }

        let flags = member[3];
        if (flags & GZIP_FLAG_RESERVED_MASK) != 0 {
            return Err(net_error(
                ErrorTier::Medium,
                "GZIP_INVALID",
                "invalid reserved gzip header flags set",
            ));
        }

        let _ftext = (flags & GZIP_FLAG_FTEXT) != 0;
        let header_limit = if ends_with_sync_flush {
            member.len()
        } else {
            member.len() - 8
        };
        let mut pos = 10usize;

        if (flags & GZIP_FLAG_FEXTRA) != 0 {
            if pos + 2 > header_limit {
                return Err(net_error(
                    ErrorTier::Medium,
                    "GZIP_INVALID",
                    "truncated gzip FEXTRA length",
                ));
            }
            let xlen = u16::from_le_bytes([member[pos], member[pos + 1]]) as usize;
            pos += 2;
            let Some(next) = pos.checked_add(xlen) else {
                return Err(net_error(
                    ErrorTier::Medium,
                    "GZIP_INVALID",
                    "gzip FEXTRA length overflow",
                ));
            };
            if next > header_limit {
                return Err(net_error(
                    ErrorTier::Medium,
                    "GZIP_INVALID",
                    "truncated gzip FEXTRA payload",
                ));
            }
            pos = next;
        }

        if (flags & GZIP_FLAG_FNAME) != 0 {
            pos = skip_gzip_c_string(member, pos, header_limit, "FNAME")?;
        }

        if (flags & GZIP_FLAG_FCOMMENT) != 0 {
            pos = skip_gzip_c_string(member, pos, header_limit, "FCOMMENT")?;
        }

        if (flags & GZIP_FLAG_FHCRC) != 0 {
            if pos + 2 > header_limit {
                return Err(net_error(
                    ErrorTier::Medium,
                    "GZIP_INVALID",
                    "truncated gzip FHCRC field",
                ));
            }
            let expected_hcrc = u16::from_le_bytes([member[pos], member[pos + 1]]);
            let actual_hcrc = (ieee_crc32(&member[..pos]) & 0xFFFF) as u16;
            if actual_hcrc != expected_hcrc {
                return Err(net_error(
                    ErrorTier::Medium,
                    "GZIP_INVALID",
                    format!(
                        "gzip header CRC16 mismatch: expected 0x{expected_hcrc:04x}, got 0x{actual_hcrc:04x}"
                    ),
                ));
            }
            pos += 2;
        }

        let remaining_output = max_output.saturating_sub(output.len());
        let outcome = lumen_compress::deflate::decompress_deflate_gzip_stream(
            &member[pos..],
            remaining_output,
        )
        .map_err(|err| {
            if err.code == "DEFLATE_BOMB_GUARD" {
                net_error(
                    ErrorTier::Medium,
                    LimitKind::HttpBodyBytes.as_str(),
                    format!("decompressed gzip body exceeds HTTP body limit ({max_output} bytes)"),
                )
            } else {
                net_error(
                    ErrorTier::Medium,
                    "GZIP_DEFLATE_FAILED",
                    format!("gzip DEFLATE stream failed: {}", err.message),
                )
            }
        })?;

        match outcome {
            lumen_compress::deflate::DeflateStreamOutcome::Finished { data, consumed } => {
                let trailer_start = pos + consumed;
                if trailer_start.saturating_add(8) > member.len() {
                    return Err(net_error(
                        ErrorTier::Medium,
                        "GZIP_INVALID",
                        "truncated gzip CRC32/ISIZE trailer",
                    ));
                }
                let expected_crc = u32::from_le_bytes([
                    member[trailer_start],
                    member[trailer_start + 1],
                    member[trailer_start + 2],
                    member[trailer_start + 3],
                ]);
                let actual_crc = ieee_crc32(&data);
                if actual_crc != expected_crc {
                    return Err(net_error(
                        ErrorTier::Medium,
                        "GZIP_CRC_MISMATCH",
                        format!(
                            "gzip CRC32 mismatch: expected 0x{expected_crc:08x}, got 0x{actual_crc:08x}"
                        ),
                    ));
                }

                let expected_isize = u32::from_le_bytes([
                    member[trailer_start + 4],
                    member[trailer_start + 5],
                    member[trailer_start + 6],
                    member[trailer_start + 7],
                ]);
                let actual_isize = (data.len() & 0xFFFF_FFFF) as u32;
                if actual_isize != expected_isize {
                    return Err(net_error(
                        ErrorTier::Medium,
                        "GZIP_ISIZE_MISMATCH",
                        format!(
                            "gzip ISIZE mismatch: expected {expected_isize}, got {actual_isize}"
                        ),
                    ));
                }

                if output.is_empty() {
                    output = data;
                } else {
                    output.extend_from_slice(&data);
                }

                member_start += trailer_start + 8;
                if member_start == compressed.len() {
                    break;
                }
            }
            lumen_compress::deflate::DeflateStreamOutcome::SyncFlushEof { data } => {
                if output.is_empty() {
                    output = data;
                } else {
                    output.extend_from_slice(&data);
                }
                break;
            }
        }
    }

    Ok(output)
}

fn skip_gzip_c_string(
    data: &[u8],
    start: usize,
    limit: usize,
    field: &'static str,
) -> Result<usize, LumenError> {
    let slice = &data[start..limit];
    let Some(nul_rel) = slice.iter().position(|&b| b == 0) else {
        return Err(net_error(
            ErrorTier::Medium,
            "GZIP_INVALID",
            format!("unterminated gzip {field} header string"),
        ));
    };
    Ok(start + nul_rel + 1)
}

fn decode_deflate_bounded(compressed: &[u8], max_output: usize) -> Result<Vec<u8>, LumenError> {
    match inflate_zlib_bounded(compressed, max_output) {
        Ok(out) => Ok(out),
        Err(zlib_err) if zlib_err.code == "DEFLATE_BOMB_GUARD" => Err(net_error(
            ErrorTier::Medium,
            LimitKind::HttpBodyBytes.as_str(),
            format!("decompressed deflate body exceeds HTTP body limit ({max_output} bytes)"),
        )),
        Err(_) => inflate_raw_deflate_bounded(compressed, max_output).map_err(|raw_err| {
            if raw_err.code == "DEFLATE_BOMB_GUARD" {
                net_error(
                    ErrorTier::Medium,
                    LimitKind::HttpBodyBytes.as_str(),
                    format!(
                        "decompressed deflate body exceeds HTTP body limit ({max_output} bytes)"
                    ),
                )
            } else {
                net_error(
                    ErrorTier::Medium,
                    "DEFLATE_ERROR",
                    format!("HTTP deflate decompression failed: {}", raw_err.message),
                )
            }
        }),
    }
}

/// Decompresses an RFC 7932 Brotli body (`Content-Encoding: br`) within `max_output` bytes.
pub fn decode_brotli_bounded(compressed: &[u8], max_output: usize) -> Result<Vec<u8>, LumenError> {
    lumen_compress::brotli::decompress(compressed, max_output).map_err(|err| {
        if err.code == "BROTLI_OUTPUT_LIMIT" {
            net_error(
                ErrorTier::Medium,
                LimitKind::HttpBodyBytes.as_str(),
                format!("decompressed Brotli body exceeds HTTP body limit ({max_output} bytes)"),
            )
        } else {
            net_error(
                ErrorTier::Medium,
                "BROTLI_ERROR",
                format!("HTTP Brotli decompression failed: {}", err.message),
            )
        }
    })
}

fn ieee_crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

pub(crate) trait TimeoutControl {
    fn set_io_timeouts(&mut self, read: Option<Duration>, write: Option<Duration>);
}

impl TimeoutControl for TcpStream {
    fn set_io_timeouts(&mut self, read: Option<Duration>, write: Option<Duration>) {
        let _ = TcpStream::set_read_timeout(self, read);
        let _ = TcpStream::set_write_timeout(self, write);
    }
}

impl TimeoutControl for rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
    fn set_io_timeouts(&mut self, read: Option<Duration>, write: Option<Duration>) {
        let _ = self.sock.set_read_timeout(read);
        let _ = self.sock.set_write_timeout(write);
    }
}

struct TimedCancelStream<'a, S> {
    inner: S,
    deadline: Instant,
    cancel: Option<&'a CancellationToken>,
}

impl<S: Read + TimeoutControl> Read for TimedCancelStream<'_, S> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(std::io::Error::new(
                    ErrorKind::ConnectionAborted,
                    "fetch cancelled",
                ));
            }

            let now = Instant::now();
            if now >= self.deadline {
                return Err(std::io::Error::new(
                    ErrorKind::TimedOut,
                    "transfer deadline exceeded",
                ));
            }

            let remaining = self.deadline.saturating_duration_since(now);
            let slice = if self.cancel.is_some() {
                remaining.min(CANCEL_POLL_INTERVAL)
            } else {
                remaining
            };
            let timeout = slice.max(Duration::from_millis(1));
            self.inner.set_io_timeouts(Some(timeout), None);

            match self.inner.read(buf) {
                Ok(n) => {
                    if self.cancel.is_some_and(CancellationToken::is_cancelled) {
                        return Err(std::io::Error::new(
                            ErrorKind::ConnectionAborted,
                            "fetch cancelled",
                        ));
                    }
                    if Instant::now() >= self.deadline {
                        return Err(std::io::Error::new(
                            ErrorKind::TimedOut,
                            "transfer deadline exceeded",
                        ));
                    }
                    return Ok(n);
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

fn connect_tcp_bounded(
    url: &ParsedUrl,
    limits: &ResourceLimits,
    cancel: Option<&CancellationToken>,
) -> Result<TcpStream, LumenError> {
    check_cancelled(cancel)?;
    let port = url.effective_port().ok_or_else(|| {
        net_error(
            ErrorTier::Medium,
            "FILE_URL_REQUIRES_LOCAL_READER",
            "network fetch requires an HTTP or HTTPS port",
        )
    })?;

    let addrs = crate::dns::lookup(url.socket_host(), port).map_err(|err| {
        net_error(
            ErrorTier::Medium,
            "NET_DNS_FAILED",
            format!("DNS resolution failed for '{}': {err}", url.host()),
        )
    })?;

    if addrs.is_empty() {
        return Err(net_error(
            ErrorTier::Medium,
            "NET_DNS_FAILED",
            format!("DNS resolution returned no addresses for '{}'", url.host()),
        ));
    }

    let deadline = Instant::now() + Duration::from_millis(limits.net_connect_timeout_ms);
    let mut saw_timeout = false;
    let mut last_err = None;

    let addrs = crate::connect::order_addresses(addrs);
    let count = addrs.len();
    for (index, addr) in addrs.into_iter().enumerate() {
        check_cancelled(cancel)?;
        let now = Instant::now();
        if now >= deadline {
            saw_timeout = true;
            break;
        }
        let remaining = deadline.saturating_duration_since(now);
        let timeout = crate::connect::attempt_timeout(remaining, count - index);
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => {
                check_cancelled(cancel)?;
                return Ok(stream);
            }
            Err(err) => {
                if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) {
                    saw_timeout = true;
                    crate::connect::note_timeout(&addr);
                }
                last_err = Some(err);
            }
        }
    }

    check_cancelled(cancel)?;
    crate::dns::forget(url.socket_host(), port);
    if saw_timeout {
        return Err(net_error(
            ErrorTier::Medium,
            "NET_TIMEOUT",
            format!("TCP connection timed out for '{}'", url.host()),
        ));
    }

    let detail = last_err
        .map(|e| e.to_string())
        .unwrap_or_else(|| "no reachable address".to_string());
    Err(net_error(
        ErrorTier::Medium,
        "NET_CONNECT_FAILED",
        format!("TCP connection failed for '{}': {detail}", url.host()),
    ))
}

fn validate_request_options(
    opts: &HttpRequestOptions,
    limits: &ResourceLimits,
) -> Result<(), LumenError> {
    check_limit(
        LimitKind::HttpHeaders,
        opts.headers.len(),
        limits.max_http_headers,
    )
    .map_err(|violation| {
        record(
            ErrorTier::Medium,
            Subsystem::Net,
            violation.kind.as_str(),
            violation.to_string(),
        )
    })?;

    let mut total_header_bytes = 0usize;
    for (name, value) in &opts.headers {
        if name.is_empty()
            || !name.bytes().all(is_valid_header_name_byte)
            || name.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
            || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
        {
            return Err(record(
                ErrorTier::High,
                Subsystem::Net,
                "INVALID_HTTP_HEADER",
                "HTTP request header contains invalid characters or forbidden control bytes",
            ));
        }
        total_header_bytes = total_header_bytes
            .saturating_add(name.len())
            .saturating_add(value.len());
    }

    check_limit(
        LimitKind::HttpHeaderBytes,
        total_header_bytes,
        limits.max_http_header_bytes,
    )
    .map_err(|violation| {
        record(
            ErrorTier::Medium,
            Subsystem::Net,
            violation.kind.as_str(),
            violation.to_string(),
        )
    })?;

    if let Some(body) = &opts.body {
        check_limit(
            LimitKind::HttpBodyBytes,
            body.len(),
            limits.max_http_body_bytes,
        )
        .map_err(|violation| {
            record(
                ErrorTier::Medium,
                Subsystem::Net,
                violation.kind.as_str(),
                violation.to_string(),
            )
        })?;
    }

    Ok(())
}

fn write_http_request<S: Write + TimeoutControl>(
    stream: &mut S,
    url: &ParsedUrl,
    opts: &HttpRequestOptions,
    deadline: Instant,
    cancel: Option<&CancellationToken>,
) -> Result<(), LumenError> {
    use std::fmt::Write as _;

    check_cancelled(cancel)?;
    let now = Instant::now();
    if now >= deadline {
        return Err(net_error(
            ErrorTier::Medium,
            "NET_TIMEOUT",
            format!(
                "HTTP request deadline exceeded before sending request for '{}'",
                url.host()
            ),
        ));
    }
    let remaining = deadline
        .saturating_duration_since(now)
        .max(Duration::from_millis(1));
    stream.set_io_timeouts(None, Some(remaining));

    let mut head = String::new();
    let _ = write!(
        head,
        "{} {} HTTP/1.1\r\nHost: {}\r\n",
        opts.method.as_str(),
        url.path_and_query(),
        url.http_host_header()
    );
    if find_header(&opts.headers, "user-agent").is_none() {
        let _ = write!(head, "User-Agent: {}\r\n", crate::identity::USER_AGENT);
    }
    if find_header(&opts.headers, "accept").is_none() {
        head.push_str("Accept: */*\r\n");
    }
    if find_header(&opts.headers, "accept-language").is_none() {
        let _ = write!(
            head,
            "Accept-Language: {}\r\n",
            crate::identity::ACCEPT_LANGUAGE
        );
    }
    if find_header(&opts.headers, "accept-encoding").is_none() {
        head.push_str("Accept-Encoding: gzip, deflate, br\r\n");
    }
    if find_header(&opts.headers, "connection").is_none() {
        head.push_str("Connection: keep-alive\r\n");
    }

    for (name, value) in &opts.headers {
        if name.eq_ignore_ascii_case("host")
            || name.eq_ignore_ascii_case("content-length")
            || name.eq_ignore_ascii_case("transfer-encoding")
        {
            continue;
        }
        let _ = write!(head, "{name}: {value}\r\n");
    }

    if let Some(body) = &opts.body {
        let _ = write!(head, "Content-Length: {}\r\n", body.len());
    }
    head.push_str("\r\n");

    let write_res = match &opts.body {
        Some(body) if !body.is_empty() && body.len() <= 64 * 1024 => {
            let mut packet = Vec::with_capacity(head.len() + body.len());
            packet.extend_from_slice(head.as_bytes());
            packet.extend_from_slice(body);
            stream.write_all(&packet).and_then(|()| stream.flush())
        }
        Some(body) if !body.is_empty() => stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(body))
            .and_then(|()| stream.flush()),
        _ => stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.flush()),
    };
    if let Err(err) = write_res {
        check_cancelled(cancel)?;
        if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) {
            return Err(net_error(
                ErrorTier::Medium,
                "NET_TIMEOUT",
                format!("HTTP request write timed out for '{}'", url.host()),
            ));
        }
        return Err(net_error(
            ErrorTier::Medium,
            "NET_WRITE_FAILED",
            format!("failed writing HTTP request: {err}"),
        ));
    }

    check_cancelled(cancel)?;
    Ok(())
}

struct ParsedHead {
    status: u16,
    headers: Vec<(String, String)>,
    leftover: Vec<u8>,
}

fn parse_http_headers_from_stream<R: Read>(
    reader: &mut R,
    host: &str,
    limits: &ResourceLimits,
    cancel: Option<&CancellationToken>,
) -> Result<ParsedHead, LumenError> {
    parse_http_headers_from_stream_checked(reader, host, limits, cancel, false).map_err(|err| {
        match err {
            ExchangeError::Fatal(e) => e,
            ExchangeError::StalePooled => net_error(
                ErrorTier::Medium,
                "HTTP_MALFORMED_RESPONSE",
                "unexpected EOF while reading HTTP response headers",
            ),
        }
    })
}

fn parse_http_headers_from_stream_checked<R: Read>(
    reader: &mut R,
    host: &str,
    limits: &ResourceLimits,
    cancel: Option<&CancellationToken>,
    retry_on_stale: bool,
) -> Result<ParsedHead, ExchangeError> {
    let max_header_bytes = limits.max_http_header_bytes;
    let mut buf = Vec::with_capacity(max_header_bytes.min(4096));
    let mut scratch = [0u8; 4096];

    let (head_end, header_bytes_used) = loop {
        check_cancelled(cancel).map_err(ExchangeError::Fatal)?;
        if let Some(pos) = find_crlf_crlf(&buf) {
            let total_head_bytes = pos + 4;
            if total_head_bytes > max_header_bytes {
                return Err(ExchangeError::Fatal(limit_error(
                    LimitKind::HttpHeaderBytes,
                    total_head_bytes,
                    max_header_bytes,
                )));
            }
            break (pos, total_head_bytes);
        }

        if buf.len() > max_header_bytes {
            return Err(ExchangeError::Fatal(limit_error(
                LimitKind::HttpHeaderBytes,
                buf.len(),
                max_header_bytes,
            )));
        }

        let to_read = (max_header_bytes + 1)
            .saturating_sub(buf.len())
            .min(scratch.len())
            .max(1);
        let n = if retry_on_stale && buf.is_empty() {
            match read_stream_chunk_quiet(reader, &mut scratch[..to_read], host, "headers", cancel)
            {
                Ok(n) => n,
                Err(QuietReadErr::Stale) => return Err(ExchangeError::StalePooled),
                Err(QuietReadErr::Fatal(err)) => return Err(ExchangeError::Fatal(err)),
            }
        } else {
            read_stream_chunk(reader, &mut scratch[..to_read], host, "headers", cancel)
                .map_err(ExchangeError::Fatal)?
        };
        if n == 0 {
            if retry_on_stale && buf.is_empty() {
                return Err(ExchangeError::StalePooled);
            }
            return Err(ExchangeError::Fatal(net_error(
                ErrorTier::Medium,
                "HTTP_MALFORMED_RESPONSE",
                "unexpected EOF while reading HTTP response headers",
            )));
        }
        buf.extend_from_slice(&scratch[..n]);
    };

    let leftover = buf.split_off(header_bytes_used);
    buf.truncate(head_end);

    let head_str = std::str::from_utf8(&buf).map_err(|_| {
        ExchangeError::Fatal(net_error(
            ErrorTier::Medium,
            "HTTP_MALFORMED_RESPONSE",
            "HTTP response headers are not valid UTF-8",
        ))
    })?;

    let mut lines = head_str.split("\r\n");
    let status_line = lines.next().ok_or_else(|| {
        ExchangeError::Fatal(net_error(
            ErrorTier::Medium,
            "HTTP_MALFORMED_RESPONSE",
            "missing HTTP status line",
        ))
    })?;
    let status = parse_status_line(status_line).map_err(ExchangeError::Fatal)?;

    let mut header_count = BudgetCounter::new(LimitKind::HttpHeaders, limits.max_http_headers);
    let mut headers = Vec::new();
    for line in lines {
        header_count.step().map_err(|violation| {
            ExchangeError::Fatal(record(
                ErrorTier::Medium,
                Subsystem::Net,
                violation.kind.as_str(),
                violation.to_string(),
            ))
        })?;
        let (name, value) = parse_header_line(line).map_err(ExchangeError::Fatal)?;
        headers.push((name, value));
    }

    Ok(ParsedHead {
        status,
        headers,
        leftover,
    })
}

fn find_crlf_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_status_line(line: &str) -> Result<u16, LumenError> {
    let rest = line
        .strip_prefix("HTTP/1.1 ")
        .or_else(|| line.strip_prefix("HTTP/1.0 "))
        .ok_or_else(|| {
            net_error(
                ErrorTier::Medium,
                "HTTP_MALFORMED_RESPONSE",
                "invalid or unsupported HTTP response version",
            )
        })?;

    let code_str = rest.split(' ').next().unwrap_or("");
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(net_error(
            ErrorTier::Medium,
            "HTTP_MALFORMED_RESPONSE",
            "invalid HTTP status code",
        ));
    }

    let status: u16 = code_str.parse().map_err(|_| {
        net_error(
            ErrorTier::Medium,
            "HTTP_MALFORMED_RESPONSE",
            "failed to parse HTTP status code",
        )
    })?;
    if !(100..=599).contains(&status) {
        return Err(net_error(
            ErrorTier::Medium,
            "HTTP_MALFORMED_RESPONSE",
            format!("HTTP status code {status} out of range"),
        ));
    }
    Ok(status)
}

fn parse_header_line(line: &str) -> Result<(String, String), LumenError> {
    let Some((raw_name, raw_value)) = line.split_once(':') else {
        return Err(net_error(
            ErrorTier::Medium,
            "HTTP_MALFORMED_RESPONSE",
            "malformed HTTP header line missing ':'",
        ));
    };

    if raw_name.is_empty() || !raw_name.bytes().all(is_valid_header_name_byte) {
        return Err(net_error(
            ErrorTier::Medium,
            "HTTP_MALFORMED_RESPONSE",
            "invalid HTTP header name",
        ));
    }

    let value = raw_value.trim_matches(|c| c == ' ' || c == '\t');
    if value.bytes().any(|b| b == 0 || b == b'\r' || b == b'\n') {
        let label = if is_sensitive_header(raw_name) {
            format!("{raw_name}: [REDACTED]")
        } else {
            raw_name.to_string()
        };
        return Err(net_error(
            ErrorTier::Medium,
            "HTTP_MALFORMED_RESPONSE",
            format!("invalid control byte in HTTP header '{label}'"),
        ));
    }

    Ok((raw_name.to_string(), value.to_string()))
}

const fn is_valid_header_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn is_sensitive_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("cookie")
        || name.eq_ignore_ascii_case("set-cookie")
        || name.eq_ignore_ascii_case("proxy-authorization")
}

fn finish_http_response_body<R: Read>(
    reader: &mut R,
    final_url: ParsedUrl,
    head: ParsedHead,
    limits: &ResourceLimits,
    cancel: Option<&CancellationToken>,
) -> Result<HttpResponse, LumenError> {
    finish_http_response_body_with_method(reader, final_url, head, HttpMethod::Get, limits, cancel)
}

fn finish_http_response_body_with_method<R: Read>(
    reader: &mut R,
    final_url: ParsedUrl,
    head: ParsedHead,
    method: HttpMethod,
    limits: &ResourceLimits,
    cancel: Option<&CancellationToken>,
) -> Result<HttpResponse, LumenError> {
    finish_http_response_body_with_keepalive(reader, final_url, head, method, limits, cancel)
        .map(|(resp, _)| resp)
}

fn finish_http_response_body_with_keepalive<R: Read>(
    reader: &mut R,
    final_url: ParsedUrl,
    head: ParsedHead,
    method: HttpMethod,
    limits: &ResourceLimits,
    cancel: Option<&CancellationToken>,
) -> Result<(HttpResponse, bool), LumenError> {
    let body_encoding = determine_body_framing(method, head.status, &head.headers, limits)?;
    let framed = !matches!(body_encoding, BodyFraming::UntilEof);
    let host = final_url.host().to_string();
    let mut body_reader = BufferedBodyReader {
        buf: head.leftover,
        pos: 0,
        reader,
        host: &host,
        cancel,
    };

    let raw_body = match body_encoding {
        BodyFraming::Empty => {
            let reusable = framed && body_reader.pos == body_reader.buf.len();
            return Ok((
                HttpResponse {
                    final_url,
                    status: head.status,
                    headers: head.headers,
                    body: Vec::new(),
                    referrer: None,
                },
                reusable,
            ));
        }
        BodyFraming::Chunked => read_chunked_body(&mut body_reader, limits, head.headers.len())?,
        BodyFraming::ContentLength(len) => body_reader.read_exact_bounded(len)?,
        BodyFraming::UntilEof => body_reader.read_to_end_bounded(limits.max_http_body_bytes)?,
    };

    let reusable = framed && body_reader.pos == body_reader.buf.len();
    let decoded_body = apply_content_encoding(&head.headers, raw_body, limits.max_http_body_bytes)?;

    Ok((
        HttpResponse {
            final_url,
            status: head.status,
            headers: head.headers,
            body: decoded_body,
            referrer: None,
        },
        reusable,
    ))
}

enum BodyFraming {
    Empty,
    Chunked,
    ContentLength(usize),
    UntilEof,
}

fn determine_body_framing(
    method: HttpMethod,
    status: u16,
    headers: &[(String, String)],
    limits: &ResourceLimits,
) -> Result<BodyFraming, LumenError> {
    if method == HttpMethod::Head || status == 204 || status == 304 || (100..=199).contains(&status)
    {
        return Ok(BodyFraming::Empty);
    }

    let mut is_chunked = false;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("transfer-encoding") {
            let codings: Vec<&str> = value
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if codings.len() != 1 || !codings[0].eq_ignore_ascii_case("chunked") {
                return Err(net_error(
                    ErrorTier::Medium,
                    "HTTP_UNSUPPORTED_TRANSFER_ENCODING",
                    "unsupported HTTP Transfer-Encoding",
                ));
            }
            is_chunked = true;
        }
    }

    if is_chunked {
        return Ok(BodyFraming::Chunked);
    }

    let mut content_length: Option<usize> = None;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-length") {
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(net_error(
                    ErrorTier::Medium,
                    "HTTP_MALFORMED_RESPONSE",
                    "invalid Content-Length header",
                ));
            }
            let parsed = value.parse::<usize>().map_err(|_| {
                limit_error(
                    LimitKind::HttpBodyBytes,
                    usize::MAX,
                    limits.max_http_body_bytes,
                )
            })?;
            if let Some(prev) = content_length {
                if prev != parsed {
                    return Err(net_error(
                        ErrorTier::Medium,
                        "HTTP_MALFORMED_RESPONSE",
                        "conflicting Content-Length headers in response",
                    ));
                }
            }
            content_length = Some(parsed);
        }
    }

    if let Some(len) = content_length {
        check_limit(LimitKind::HttpBodyBytes, len, limits.max_http_body_bytes).map_err(
            |violation| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Net,
                    violation.kind.as_str(),
                    violation.to_string(),
                )
            },
        )?;
        return Ok(BodyFraming::ContentLength(len));
    }

    Ok(BodyFraming::UntilEof)
}

fn read_chunked_body<R: Read>(
    reader: &mut BufferedBodyReader<'_, R>,
    limits: &ResourceLimits,
    initial_header_count: usize,
) -> Result<Vec<u8>, LumenError> {
    let mut body = Vec::new();
    let mut body_budget = BudgetCounter::new(LimitKind::HttpBodyBytes, limits.max_http_body_bytes);
    let max_line_bytes = limits.max_http_header_bytes.min(4096);

    loop {
        check_cancelled(reader.cancel)?;
        let size_line = reader.read_crlf_line_bounded(max_line_bytes)?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(net_error(
                ErrorTier::Medium,
                "HTTP_MALFORMED_CHUNK",
                "invalid HTTP chunk size line",
            ));
        }
        let chunk_size = usize::from_str_radix(hex_part, 16).map_err(|_| {
            limit_error(
                LimitKind::HttpBodyBytes,
                usize::MAX,
                limits.max_http_body_bytes,
            )
        })?;

        if chunk_size == 0 {
            let mut trailer_bytes = 0usize;
            let mut trailer_count = initial_header_count;
            loop {
                check_cancelled(reader.cancel)?;
                let remaining_bytes = limits.max_http_header_bytes.saturating_sub(trailer_bytes);
                let line = reader
                    .read_crlf_line_bounded(remaining_bytes)
                    .map_err(|err| {
                        if err.code == "HTTP_MALFORMED_CHUNK" {
                            limit_error(
                                LimitKind::HttpHeaderBytes,
                                limits.max_http_header_bytes.saturating_add(1),
                                limits.max_http_header_bytes,
                            )
                        } else {
                            err
                        }
                    })?;
                if line.is_empty() {
                    break;
                }
                trailer_bytes = trailer_bytes.saturating_add(line.len() + 2);
                if trailer_bytes > limits.max_http_header_bytes {
                    return Err(limit_error(
                        LimitKind::HttpHeaderBytes,
                        trailer_bytes,
                        limits.max_http_header_bytes,
                    ));
                }
                trailer_count += 1;
                if trailer_count > limits.max_http_headers {
                    return Err(limit_error(
                        LimitKind::HttpHeaders,
                        trailer_count,
                        limits.max_http_headers,
                    ));
                }
                let _ = parse_header_line(&line)?;
            }
            break;
        }

        body_budget.consume(chunk_size).map_err(|violation| {
            record(
                ErrorTier::Medium,
                Subsystem::Net,
                violation.kind.as_str(),
                violation.to_string(),
            )
        })?;

        reader.append_exact_into(&mut body, chunk_size)?;
        reader.expect_crlf()?;
    }

    Ok(body)
}

fn apply_content_encoding(
    headers: &[(String, String)],
    mut data: Vec<u8>,
    max_body_bytes: usize,
) -> Result<Vec<u8>, LumenError> {
    let mut encodings = Vec::new();
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-encoding") {
            for part in value.split(',') {
                let token = part.trim().to_ascii_lowercase();
                if !token.is_empty() && token != "identity" {
                    encodings.push(token);
                }
            }
        }
    }

    // An empty body has nothing to decode, whatever encoding it claims: browsers give it as
    // empty (servers send `Content-Encoding: gzip` on empty error responses).
    if data.is_empty() {
        return Ok(data);
    }
    for enc in encodings.into_iter().rev() {
        data = match enc.as_str() {
            "gzip" | "x-gzip" => decode_gzip_bounded(&data, max_body_bytes)?,
            "deflate" => decode_deflate_bounded(&data, max_body_bytes)?,
            "br" => decode_brotli_bounded(&data, max_body_bytes)?,
            // Per Fetch / browser behavior, unknown Content-Encoding tokens that were not
            // advertised in Accept-Encoding (for example CDNs sending `Content-Encoding: base64`
            // on raw JPEG bytes) are ignored and passed through as identity.
            _ => data,
        };
    }

    Ok(data)
}

struct BufferedBodyReader<'a, R> {
    buf: Vec<u8>,
    pos: usize,
    reader: &'a mut R,
    host: &'a str,
    cancel: Option<&'a CancellationToken>,
}

impl<R: Read> BufferedBodyReader<'_, R> {
    fn remaining_buffered(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    fn read_exact_bounded(&mut self, len: usize) -> Result<Vec<u8>, LumenError> {
        let mut out = Vec::with_capacity(len.min(64 * 1024));
        self.append_exact_into(&mut out, len)?;
        Ok(out)
    }

    fn append_exact_into(
        &mut self,
        dst: &mut Vec<u8>,
        mut needed: usize,
    ) -> Result<(), LumenError> {
        let avail = self.remaining_buffered().len();
        if avail > 0 {
            let take = avail.min(needed);
            dst.extend_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
            needed -= take;
        }

        let mut scratch = [0u8; 8192];
        while needed > 0 {
            check_cancelled(self.cancel)?;
            let want = needed.min(scratch.len());
            let n = read_stream_chunk(
                self.reader,
                &mut scratch[..want],
                self.host,
                "body",
                self.cancel,
            )?;
            if n == 0 {
                return Err(net_error(
                    ErrorTier::Medium,
                    "HTTP_TRUNCATED_BODY",
                    "unexpected EOF before receiving full HTTP body",
                ));
            }
            dst.extend_from_slice(&scratch[..n]);
            needed -= n;
        }
        Ok(())
    }

    fn read_to_end_bounded(&mut self, max_bytes: usize) -> Result<Vec<u8>, LumenError> {
        let buffered = self.remaining_buffered();
        if buffered.len() > max_bytes {
            return Err(limit_error(
                LimitKind::HttpBodyBytes,
                buffered.len(),
                max_bytes,
            ));
        }

        let mut out = Vec::with_capacity(buffered.len().min(64 * 1024));
        out.extend_from_slice(buffered);
        self.pos = self.buf.len();

        let mut scratch = [0u8; 8192];
        loop {
            check_cancelled(self.cancel)?;
            let n = read_stream_chunk_eof_ok(
                self.reader,
                &mut scratch,
                self.host,
                "body",
                self.cancel,
            )?;
            if n == 0 {
                break;
            }
            let next_len = out.len().saturating_add(n);
            if next_len > max_bytes {
                return Err(limit_error(LimitKind::HttpBodyBytes, next_len, max_bytes));
            }
            out.extend_from_slice(&scratch[..n]);
        }

        Ok(out)
    }

    fn read_crlf_line_bounded(&mut self, max_line_bytes: usize) -> Result<String, LumenError> {
        let mut scratch = [0u8; 1024];
        loop {
            check_cancelled(self.cancel)?;
            let slice = self.remaining_buffered();
            if let Some(crlf_rel) = slice.windows(2).position(|w| w == b"\r\n") {
                if crlf_rel > max_line_bytes {
                    return Err(net_error(
                        ErrorTier::Medium,
                        "HTTP_MALFORMED_CHUNK",
                        "HTTP chunk line exceeds maximum bound",
                    ));
                }
                let line_bytes = &self.buf[self.pos..self.pos + crlf_rel];
                let line = std::str::from_utf8(line_bytes)
                    .map_err(|_| {
                        net_error(
                            ErrorTier::Medium,
                            "HTTP_MALFORMED_CHUNK",
                            "HTTP chunk line is not valid UTF-8",
                        )
                    })?
                    .to_string();
                self.pos += crlf_rel + 2;
                return Ok(line);
            }

            if slice.len() > max_line_bytes {
                return Err(net_error(
                    ErrorTier::Medium,
                    "HTTP_MALFORMED_CHUNK",
                    "HTTP chunk line exceeds maximum bound",
                ));
            }

            if self.pos > 0 {
                self.buf.drain(..self.pos);
                self.pos = 0;
            }

            let max_read = (max_line_bytes + 2)
                .saturating_sub(self.buf.len())
                .min(scratch.len())
                .max(1);
            let n = read_stream_chunk(
                self.reader,
                &mut scratch[..max_read],
                self.host,
                "body",
                self.cancel,
            )?;
            if n == 0 {
                return Err(net_error(
                    ErrorTier::Medium,
                    "HTTP_TRUNCATED_BODY",
                    "unexpected EOF inside chunked HTTP body",
                ));
            }
            self.buf.extend_from_slice(&scratch[..n]);
        }
    }

    fn expect_crlf(&mut self) -> Result<(), LumenError> {
        let mut crlf = Vec::with_capacity(2);
        self.append_exact_into(&mut crlf, 2)?;
        if crlf.as_slice() != b"\r\n" {
            return Err(net_error(
                ErrorTier::Medium,
                "HTTP_MALFORMED_CHUNK",
                "missing CRLF terminator after HTTP chunk payload",
            ));
        }
        Ok(())
    }
}

enum QuietReadErr {
    Stale,
    Fatal(LumenError),
}

/// Reads the first chunk on a reused keep-alive socket without recording a medium-tier error
/// when the peer closed the idle connection (including TLS without `close_notify`).
fn read_stream_chunk_quiet<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    host: &str,
    phase: &str,
    cancel: Option<&CancellationToken>,
) -> Result<usize, QuietReadErr> {
    loop {
        check_cancelled(cancel).map_err(QuietReadErr::Fatal)?;
        match reader.read(buf) {
            Ok(n) => {
                check_cancelled(cancel).map_err(QuietReadErr::Fatal)?;
                return Ok(n);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => {
                check_cancelled(cancel).map_err(QuietReadErr::Fatal)?;
                if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) {
                    return Err(QuietReadErr::Fatal(net_error(
                        ErrorTier::Medium,
                        "NET_TIMEOUT",
                        format!("HTTP response {phase} read timed out for '{host}'"),
                    )));
                }
                return Err(QuietReadErr::Stale);
            }
        }
    }
}

/// Like [`read_stream_chunk`], but treats `ErrorKind::UnexpectedEof` (common when a peer closes
/// a close-delimited TLS response without `close_notify`) as EOF (`Ok(0)`).
fn read_stream_chunk_eof_ok<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    host: &str,
    phase: &str,
    cancel: Option<&CancellationToken>,
) -> Result<usize, LumenError> {
    loop {
        check_cancelled(cancel)?;
        match reader.read(buf) {
            Ok(n) => {
                check_cancelled(cancel)?;
                return Ok(n);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == ErrorKind::UnexpectedEof => return Ok(0),
            Err(err) => {
                check_cancelled(cancel)?;
                if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) {
                    return Err(net_error(
                        ErrorTier::Medium,
                        "NET_TIMEOUT",
                        format!("HTTP response {phase} read timed out for '{host}'"),
                    ));
                }
                return Err(net_error(
                    ErrorTier::Medium,
                    "HTTP_READ_FAILED",
                    format!("HTTP response {phase} stream read failed for '{host}': {err}"),
                ));
            }
        }
    }
}

fn read_stream_chunk<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    host: &str,
    phase: &str,
    cancel: Option<&CancellationToken>,
) -> Result<usize, LumenError> {
    loop {
        check_cancelled(cancel)?;
        match reader.read(buf) {
            Ok(n) => {
                check_cancelled(cancel)?;
                return Ok(n);
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => {
                check_cancelled(cancel)?;
                if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) {
                    return Err(net_error(
                        ErrorTier::Medium,
                        "NET_TIMEOUT",
                        format!("HTTP response {phase} read timed out for '{host}'"),
                    ));
                }
                return Err(net_error(
                    ErrorTier::Medium,
                    "HTTP_READ_FAILED",
                    format!("HTTP response {phase} stream read failed for '{host}': {err}"),
                ));
            }
        }
    }
}

fn check_cancelled(cancel: Option<&CancellationToken>) -> Result<(), LumenError> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(net_error(
            ErrorTier::Medium,
            "FETCH_CANCELLED",
            "HTTP fetch cancelled via cancellation token",
        ));
    }
    Ok(())
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn merge_cookie_header(headers: &mut Vec<(String, String)>, jar_cookies: &str) {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (name, value) in headers.iter() {
        if name.eq_ignore_ascii_case("cookie") {
            for part in value.split(';') {
                let trimmed = part.trim();
                if let Some((k, v)) = trimmed.split_once('=') {
                    let k = k.trim().to_string();
                    let v = v.trim().to_string();
                    if let Some(existing) = pairs.iter_mut().find(|(ek, _)| *ek == k) {
                        existing.1 = v;
                    } else {
                        pairs.push((k, v));
                    }
                }
            }
        }
    }
    for part in jar_cookies.split(';') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            let k = k.trim().to_string();
            let v = v.trim().to_string();
            if let Some(existing) = pairs.iter_mut().find(|(ek, _)| *ek == k) {
                existing.1 = v;
            } else {
                pairs.push((k, v));
            }
        }
    }
    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("cookie"));
    if !pairs.is_empty() {
        let combined = pairs
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        headers.push(("Cookie".to_string(), combined));
    }
}

const fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn net_error(tier: ErrorTier, code: &'static str, detail: impl AsRef<str>) -> LumenError {
    record(tier, Subsystem::Net, code, detail)
}

fn limit_error(kind: LimitKind, attempted: usize, limit: usize) -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Net,
        kind.as_str(),
        format!("resource limit {kind} exceeded: attempted {attempted} (limit {limit})"),
    )
}

#[cfg(test)]
mod request_header_tests {
    use super::*;

    #[test]
    fn scripts_cannot_set_the_headers_fetch_forbids() {
        for name in [
            "Cookie",
            "ORIGIN",
            " host ",
            "Referer",
            "Sec-Fetch-Site",
            "Proxy-Auth",
        ] {
            assert!(is_forbidden_request_header(name, "x"), "{name}");
        }
        for name in [
            "Authorization",
            "Content-Type",
            "X-Requested-With",
            "User-Agent",
            "secure",
        ] {
            assert!(!is_forbidden_request_header(name, "x"), "{name}");
        }
        let method = "X-HTTP-Method-Override";
        assert!(is_forbidden_request_header(method, "GET, trace"));
        assert!(!is_forbidden_request_header(method, "PATCH"));
    }

    #[test]
    fn cors_preflight_allows_safelisted_post_without_allow_methods_but_rejects_delete() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("cors_preflight_post");
        let limits = ResourceLimits::default();
        let url = ParsedUrl::parse("https://api.example.test/collect", &limits).unwrap();
        let preflight = HttpResponse {
            final_url: url,
            status: 204,
            headers: vec![
                (
                    "Access-Control-Allow-Origin".to_string(),
                    "https://app.example.test".to_string(),
                ),
                (
                    "Access-Control-Allow-Headers".to_string(),
                    "content-type".to_string(),
                ),
            ],
            body: Vec::new(),
            referrer: None,
        };
        let req_headers = vec![("Content-Type".to_string(), "application/json".to_string())];
        assert!(validate_cors_preflight(
            "https://app.example.test",
            HttpMethod::Post,
            &req_headers,
            &preflight,
        )
        .is_ok());
        let err = validate_cors_preflight(
            "https://app.example.test",
            HttpMethod::Delete,
            &req_headers,
            &preflight,
        )
        .unwrap_err();
        assert_eq!(err.code, "CORS_PREFLIGHT_DENIED");
    }

    #[test]
    fn response_read_timeout_reports_host_and_phase_without_query() {
        struct TimeoutReader {
            prefix: &'static [u8],
            pos: usize,
        }
        impl Read for TimeoutReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.pos < self.prefix.len() {
                    let n = (self.prefix.len() - self.pos).min(buf.len());
                    buf[..n].copy_from_slice(&self.prefix[self.pos..self.pos + n]);
                    self.pos += n;
                    return Ok(n);
                }
                Err(std::io::Error::new(ErrorKind::TimedOut, "timed out"))
            }
        }

        let limits = ResourceLimits::default();
        let url =
            ParsedUrl::parse("https://timeout.example/private?token=secret123", &limits).unwrap();

        let err_head = parse_http_response_stream(
            TimeoutReader {
                prefix: b"",
                pos: 0,
            },
            url.clone(),
            &limits,
        )
        .unwrap_err();
        assert_eq!(err_head.code, "NET_TIMEOUT");
        assert!(err_head.message.contains("headers"), "{}", err_head.message);
        assert!(
            err_head.message.contains("timeout.example"),
            "{}",
            err_head.message
        );
        assert!(!err_head.message.contains("private"));
        assert!(!err_head.message.contains("secret123"));

        let err_body = parse_http_response_stream(
            TimeoutReader {
                prefix: b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc",
                pos: 0,
            },
            url,
            &limits,
        )
        .unwrap_err();
        assert_eq!(err_body.code, "NET_TIMEOUT");
        assert!(err_body.message.contains("body"), "{}", err_body.message);
        assert!(
            err_body.message.contains("timeout.example"),
            "{}",
            err_body.message
        );
        assert!(!err_body.message.contains("private"));
        assert!(!err_body.message.contains("secret123"));
    }

    #[test]
    fn redirect_stores_and_forwards_set_cookie_same_origin() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            for hop in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).expect("read request");
                let req = String::from_utf8_lossy(&buf[..n]);
                if hop == 0 {
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nSet-Cookie: security=true; path=/\r\nLocation: http://{addr}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    stream.write_all(resp.as_bytes()).expect("write 302");
                } else if req.to_ascii_lowercase().contains("cookie: security=true") {
                    let resp =
                        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                    stream.write_all(resp.as_bytes()).expect("write 200");
                } else {
                    let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 7\r\nConnection: close\r\n\r\nmissing";
                    stream.write_all(resp.as_bytes()).expect("write 403");
                }
            }
        });

        let client = HttpClient::new(ResourceLimits::strict_for_tests());
        let url = format!("http://{addr}/");
        let resp = client
            .get(&url)
            .expect("redirect with Set-Cookie must succeed");
        server.join().expect("server thread");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"ok");
    }
}
