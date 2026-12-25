#![forbid(unsafe_code)]

//! Bounded HTTP/1.1 + fail-closed TLS (`rustls`) networking client and URL/origin policy for Lumen.

pub mod cache;
mod connect;
pub mod cookies;
mod dns;
pub mod http;
pub mod identity;
mod pool;
pub mod referrer;
pub mod tls;
pub mod url;

pub use cache::{CacheEntryMeta, HttpCache};
pub use cookies::{CookieJar, SameSitePolicy, StoredCookie};
pub use http::{
    decode_brotli_bounded, decode_gzip_bounded, is_forbidden_request_header,
    parse_http_response_bytes, parse_http_response_stream, parse_http_response_stream_with_cancel,
    requires_cors_preflight, validate_cors_access, validate_cors_preflight, CancellationToken,
    HttpClient, HttpMethod, HttpRequestOptions, HttpResponse,
};
pub use tls::connect_tls;
pub use url::{ParsedUrl, UrlScheme};
