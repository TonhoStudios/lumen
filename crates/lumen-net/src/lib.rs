#![forbid(unsafe_code)]

//! Bounded HTTP/1.1 + fail-closed TLS (`rustls`) networking client and URL/origin policy for Lumen.

pub mod http;
pub mod tls;
pub mod url;

pub use http::{
    decode_gzip_bounded, parse_http_response_bytes, parse_http_response_stream,
    parse_http_response_stream_with_cancel, validate_cors_access, CancellationToken, HttpClient,
    HttpResponse,
};
pub use tls::connect_tls;
pub use url::{ParsedUrl, UrlScheme};
