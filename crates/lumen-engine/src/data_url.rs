//! `data:` URLs (RFC 2397) used as subresources, such as `<script src="data:...;base64,...">`.
//!
//! The payload is decoded in memory: no request is made. Base64 payloads may contain ASCII
//! whitespace; other payloads are percent-decoded. The decoded size is checked against the
//! budget of the subresource kind while decoding.

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind};

/// Whether `src` is a `data:` URL.
pub(crate) fn is_data_url(src: &str) -> bool {
    src.trim_start()
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
}

fn invalid(subsystem: Subsystem, message: &'static str) -> LumenError {
    record(ErrorTier::Medium, subsystem, "DATA_URL_INVALID", message)
}

/// Decodes the payload of the `data:` URL `src`, failing once it exceeds `max_bytes` of `kind`.
pub(crate) fn decode_data_url(
    src: &str,
    subsystem: Subsystem,
    kind: LimitKind,
    max_bytes: usize,
) -> Result<Vec<u8>, LumenError> {
    let rest = src.trim().get(5..).unwrap_or_default();
    let Some((meta, body)) = rest.split_once(',') else {
        return Err(invalid(
            subsystem,
            "data: URL has no ',' before its payload",
        ));
    };
    let is_base64 = meta
        .split(';')
        .any(|part| part.trim().eq_ignore_ascii_case("base64"));
    let check = |len: usize| {
        check_limit(kind, len, max_bytes).map_err(|violation| {
            record(
                ErrorTier::Medium,
                subsystem,
                violation.kind.as_str(),
                violation.to_string(),
            )
        })
    };
    let body = percent_decode(body.as_bytes());
    if !is_base64 {
        check(body.len())?;
        return Ok(body);
    }
    let mut out = Vec::with_capacity(body.len() / 4 * 3);
    let mut acc = 0u32;
    let mut bits = 0u32;
    let mut padding = false;
    for &byte in &body {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                padding = true;
                continue;
            }
            b if b.is_ascii_whitespace() => continue,
            _ => return Err(invalid(subsystem, "invalid character in base64 data: URL")),
        };
        if padding {
            return Err(invalid(
                subsystem,
                "data after '=' padding in base64 data: URL",
            ));
        }
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
            if out.len() % 4096 == 0 {
                check(out.len())?;
            }
        }
    }
    check(out.len())?;
    Ok(out)
}

pub(crate) fn percent_decode(raw: &[u8]) -> Vec<u8> {
    let hex = |b: u8| (b as char).to_digit(16);
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let (Some(h), Some(l)) = (hex(raw[i + 1]), hex(raw[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(src: &str) -> Result<Vec<u8>, LumenError> {
        decode_data_url(src, Subsystem::Script, LimitKind::ScriptBytes, 1024)
    }

    #[test]
    fn base64_with_parameters_and_spaces_decodes() {
        assert!(is_data_url("DATA:text/javascript,x"));
        assert!(!is_data_url("https://example.com/data:x"));
        let bytes =
            decode("data:application/x-javascript; charset=utf-8;base64,dmFyIGE9MTs=").unwrap();
        assert_eq!(bytes, b"var a=1;");
    }

    #[test]
    fn plain_payloads_are_percent_decoded() {
        assert_eq!(decode("data:text/javascript,a%3D1%3B%").unwrap(), b"a=1;%");
    }

    #[test]
    fn malformed_and_oversized_payloads_fail() {
        assert_eq!(
            decode("data:text/javascript").unwrap_err().code,
            "DATA_URL_INVALID"
        );
        assert_eq!(
            decode("data:;base64,a*b").unwrap_err().code,
            "DATA_URL_INVALID"
        );
        let big = format!("data:,{}", "a".repeat(2048));
        assert_ne!(decode(&big).unwrap_err().code, "DATA_URL_INVALID");
    }
}
