//! Percent, base64 and `data:` URL decoding and encoding.

use super::*;

impl ScriptContext {
    /// `decoder.decode(bytes)`.
    pub(super) fn decode_text(
        &mut self,
        decoder: &[(String, ScriptValue)],
        args: &[ScriptValue],
    ) -> Result<ScriptValue, EvalAbort> {
        let bytes = args
            .first()
            .and_then(|value| self.bytes_of(value))
            .unwrap_or_default();
        let field = |name: &str| decoder.iter().find(|(key, _)| key == name).map(|(_, v)| v);
        let encoding = field("encoding").map_or_else(String::new, ScriptValue::to_js_string);
        let flag = |name: &str| field(name).is_some_and(ScriptValue::is_truthy);
        let (text, valid) = decode_bytes(&bytes, &encoding);
        if !valid && flag("fatal") {
            return Err(EvalAbort::Lumen(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "SCRIPT_TYPE_ERROR",
                format!("The encoded data was not valid {encoding}"),
            )));
        }
        let text = match text.strip_prefix('\u{feff}') {
            Some(rest) if !flag("ignoreBOM") => rest.to_owned(),
            _ => text,
        };
        self.ensure_heap_room(text.len())?;
        Ok(ScriptValue::String(text.into()))
    }

    /// `encoder.encodeInto(text, view)`: writes whole characters while they fit.
    pub(super) fn encode_into(&mut self, args: &[ScriptValue]) -> Result<ScriptValue, EvalAbort> {
        let text = args
            .first()
            .map_or_else(String::new, ScriptValue::to_js_string);
        let target = match args.get(1) {
            Some(ScriptValue::Binary(target)) => target.clone(),
            other => match other.and_then(|value| self.native_base(value)) {
                Some(ScriptValue::Binary(target)) => target,
                _ => {
                    return Err(EvalAbort::Lumen(record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "SCRIPT_TYPE_ERROR",
                        "TextEncoder.encodeInto: the second argument is not a Uint8Array",
                    )))
                }
            },
        };
        let mut end = text.len().min(target.byte_len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        target.write_bytes(0, &text.as_bytes()[..end]);
        let read = text[..end].encode_utf16().count();
        Ok(self.alloc_plain_object(vec![
            ("read".to_string(), ScriptValue::Number(read as f64)),
            ("written".to_string(), ScriptValue::Number(end as f64)),
        ])?)
    }
}

use lumen_html::encoding::decode_bytes;
pub(super) use lumen_html::encoding::text_encoding;

pub(super) fn decode_fetch_data_url(
    url: &str,
    max_body_bytes: usize,
) -> Result<(u16, String), (&'static str, String)> {
    let decoded = decode_data_url_bytes(url, max_body_bytes)?;
    let text = String::from_utf8(decoded).map_err(|_| {
        (
            "FETCH_INVALID_DATA_URL",
            "data: URL payload is not valid UTF-8".to_owned(),
        )
    })?;
    Ok((200, text))
}

/// The bytes a `data:` URL holds.
pub(super) fn decode_data_url_bytes(
    url: &str,
    max_body_bytes: usize,
) -> Result<Vec<u8>, (&'static str, String)> {
    let rest = url.get(5..).ok_or((
        "FETCH_INVALID_DATA_URL",
        "malformed data: URL prefix".to_owned(),
    ))?;
    let (meta, payload) = rest.split_once(',').ok_or((
        "FETCH_INVALID_DATA_URL",
        "data: URL missing ',' delimiter".to_owned(),
    ))?;
    let is_base64 = meta
        .split(';')
        .any(|part| part.trim().eq_ignore_ascii_case("base64"));
    if is_base64 {
        decode_base64_bounded(payload, max_body_bytes)
    } else {
        decode_percent_bounded(payload, max_body_bytes)
    }
}

fn decode_percent_bounded(
    input: &str,
    max_body_bytes: usize,
) -> Result<Vec<u8>, (&'static str, String)> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len().min(max_body_bytes));
    let mut idx = 0usize;
    while idx < bytes.len() {
        let byte = if bytes[idx] == b'%' {
            if idx + 2 >= bytes.len() {
                return Err((
                    "FETCH_INVALID_DATA_URL",
                    "truncated percent escape in data: URL".to_owned(),
                ));
            }
            let hi = hex_nibble(bytes[idx + 1]).ok_or((
                "FETCH_INVALID_DATA_URL",
                "invalid hex escape in data: URL".to_owned(),
            ))?;
            let lo = hex_nibble(bytes[idx + 2]).ok_or((
                "FETCH_INVALID_DATA_URL",
                "invalid hex escape in data: URL".to_owned(),
            ))?;
            idx += 3;
            (hi << 4) | lo
        } else {
            idx += 1;
            bytes[idx - 1]
        };
        if out.len() >= max_body_bytes {
            let violation = LimitViolation {
                kind: LimitKind::HttpBodyBytes,
                limit: max_body_bytes,
                attempted: out.len().saturating_add(1),
            };
            return Err((LimitKind::HttpBodyBytes.as_str(), violation.to_string()));
        }
        out.push(byte);
    }
    Ok(out)
}

fn base64_sextet(c: u8) -> Result<u8, (&'static str, String)> {
    match c {
        b'A'..=b'Z' => Ok(c - b'A'),
        b'a'..=b'z' => Ok(c - b'a' + 26),
        b'0'..=b'9' => Ok(c - b'0' + 52),
        b'+' | b'-' => Ok(62),
        b'/' | b'_' => Ok(63),
        b'=' => Err((
            "FETCH_INVALID_DATA_URL",
            "unexpected base64 character after padding".to_owned(),
        )),
        _ => Err((
            "FETCH_INVALID_DATA_URL",
            "invalid base64 character in data: URL".to_owned(),
        )),
    }
}

/// WHATWG forgiving-base64 decode (accepts omitted trailing `=` padding when `len % 4` is 2 or 3).
pub(super) fn decode_base64_bounded(
    input: &str,
    max_body_bytes: usize,
) -> Result<Vec<u8>, (&'static str, String)> {
    // Bound the cleaned buffer so untrusted base64 cannot allocate past `max_body_bytes`.
    let max_cleaned = (max_body_bytes / 3).saturating_add(2).saturating_mul(4);
    let mut cleaned = Vec::new();
    for &b in input.as_bytes() {
        if !b.is_ascii_whitespace() {
            if cleaned.len() >= max_cleaned {
                let violation = LimitViolation {
                    kind: LimitKind::HttpBodyBytes,
                    limit: max_body_bytes,
                    attempted: max_body_bytes.saturating_add(1),
                };
                return Err((LimitKind::HttpBodyBytes.as_str(), violation.to_string()));
            }
            cleaned.push(b);
        }
    }
    // Per WHATWG Infra forgiving-base64: if length % 4 == 0, strip at most two trailing `=`.
    if cleaned.len().is_multiple_of(4) {
        let mut stripped = 0usize;
        while stripped < 2 && cleaned.last() == Some(&b'=') {
            cleaned.pop();
            stripped += 1;
        }
    }
    if cleaned.len() % 4 == 1 {
        return Err((
            "FETCH_INVALID_DATA_URL",
            "invalid base64 padding length in data: URL".to_owned(),
        ));
    }
    let expected_bytes = (cleaned.len() / 4) * 3
        + match cleaned.len() % 4 {
            2 => 1,
            3 => 2,
            _ => 0,
        };
    if expected_bytes > max_body_bytes {
        let violation = LimitViolation {
            kind: LimitKind::HttpBodyBytes,
            limit: max_body_bytes,
            attempted: expected_bytes,
        };
        return Err((LimitKind::HttpBodyBytes.as_str(), violation.to_string()));
    }
    let mut out = Vec::with_capacity(expected_bytes);
    let (chunks, rem) = cleaned.as_chunks::<4>();
    for chunk in chunks {
        let v0 = base64_sextet(chunk[0])?;
        let v1 = base64_sextet(chunk[1])?;
        let v2 = base64_sextet(chunk[2])?;
        let v3 = base64_sextet(chunk[3])?;
        out.push((v0 << 2) | (v1 >> 4));
        out.push((v1 << 4) | (v2 >> 2));
        out.push((v2 << 6) | v3);
    }
    match rem {
        [a, b] => {
            let v0 = base64_sextet(*a)?;
            let v1 = base64_sextet(*b)?;
            out.push((v0 << 2) | (v1 >> 4));
        }
        [a, b, c] => {
            let v0 = base64_sextet(*a)?;
            let v1 = base64_sextet(*b)?;
            let v2 = base64_sextet(*c)?;
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
        }
        _ => {}
    }
    Ok(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub(super) fn percent_encode_uri(input: &str, preserve_reserved: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let unescaped = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
            || (preserve_reserved
                && matches!(
                    b,
                    b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#'
                ));
        if unescaped {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

pub(super) fn percent_decode_uri(input: &str, preserve_reserved: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                let decoded = (hi << 4) | lo;
                let keep_encoded = preserve_reserved
                    && matches!(
                        decoded,
                        b';' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b',' | b'#'
                    );
                if keep_encoded {
                    out.extend_from_slice(&bytes[i..i + 3]);
                } else {
                    out.push(decoded);
                }
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub(super) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}
