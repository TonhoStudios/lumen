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
        Ok(ScriptValue::String(text))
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

/// The name of the encoding a `TextDecoder` label stands for; `None` when Lumen has no decoder.
pub(super) fn text_encoding(label: &str) -> Option<&'static str> {
    Some(match label.trim().to_ascii_lowercase().as_str() {
        "utf-8" | "utf8" | "unicode-1-1-utf-8" => "utf-8",
        "utf-16" | "utf-16le" | "ucs-2" | "unicode" => "utf-16le",
        "utf-16be" | "unicodefffe" => "utf-16be",
        "ascii" | "us-ascii" | "latin1" | "iso-8859-1" | "iso8859-1" | "l1" | "cp1252"
        | "windows-1252" => "windows-1252",
        _ => return None,
    })
}

/// Decodes `bytes`; the flag is `false` when some of them stand for no character.
fn decode_bytes(bytes: &[u8], encoding: &str) -> (String, bool) {
    /// What windows-1252 has where Latin-1 has control characters, from 0x80.
    const WINDOWS_1252: [char; 32] = [
        '\u{20ac}', '\u{81}', '\u{201a}', '\u{192}', '\u{201e}', '\u{2026}', '\u{2020}',
        '\u{2021}', '\u{2c6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', '\u{8d}', '\u{17d}',
        '\u{8f}', '\u{90}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}',
        '\u{2014}', '\u{2dc}', '\u{2122}', '\u{161}', '\u{203a}', '\u{153}', '\u{9d}', '\u{17e}',
        '\u{178}',
    ];
    match encoding {
        "windows-1252" => {
            let text = bytes
                .iter()
                .map(|&byte| match byte {
                    0x80..=0x9f => WINDOWS_1252[usize::from(byte - 0x80)],
                    _ => char::from(byte),
                })
                .collect();
            (text, true)
        }
        "utf-16le" | "utf-16be" => {
            let units = bytes.chunks_exact(2).map(|pair| {
                let pair = [pair[0], pair[1]];
                if encoding == "utf-16le" {
                    u16::from_le_bytes(pair)
                } else {
                    u16::from_be_bytes(pair)
                }
            });
            let mut valid = bytes.len() % 2 == 0;
            let text = char::decode_utf16(units)
                .map(|unit| {
                    unit.unwrap_or_else(|_| {
                        valid = false;
                        char::REPLACEMENT_CHARACTER
                    })
                })
                .collect();
            (text, valid)
        }
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => (text.to_owned(), true),
            Err(_) => (String::from_utf8_lossy(bytes).into_owned(), false),
        },
    }
}

pub(super) fn decode_fetch_data_url(
    url: &str,
    max_body_bytes: usize,
) -> Result<(u16, String), (&'static str, String)> {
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
    let decoded = if is_base64 {
        decode_base64_bounded(payload, max_body_bytes)?
    } else {
        decode_percent_bounded(payload, max_body_bytes)?
    };
    let text = String::from_utf8(decoded).map_err(|_| {
        (
            "FETCH_INVALID_DATA_URL",
            "data: URL payload is not valid UTF-8".to_owned(),
        )
    })?;
    Ok((200, text))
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

pub(super) fn decode_base64_bounded(
    input: &str,
    max_body_bytes: usize,
) -> Result<Vec<u8>, (&'static str, String)> {
    let mut cleaned = Vec::new();
    for &b in input.as_bytes() {
        if !b.is_ascii_whitespace() {
            cleaned.push(b);
        }
    }
    if cleaned.len() % 4 != 0 {
        return Err((
            "FETCH_INVALID_DATA_URL",
            "invalid base64 padding length in data: URL".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4 * 3).min(max_body_bytes));
    for chunk in cleaned.as_chunks::<4>().0 {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &c) in chunk.iter().enumerate() {
            if c == b'=' {
                pad += 1;
                vals[i] = 0;
            } else if pad > 0 {
                return Err((
                    "FETCH_INVALID_DATA_URL",
                    "unexpected base64 character after padding".to_owned(),
                ));
            } else {
                vals[i] = match c {
                    b'A'..=b'Z' => c - b'A',
                    b'a'..=b'z' => c - b'a' + 26,
                    b'0'..=b'9' => c - b'0' + 52,
                    b'+' | b'-' => 62,
                    b'/' | b'_' => 63,
                    _ => {
                        return Err((
                            "FETCH_INVALID_DATA_URL",
                            "invalid base64 character in data: URL".to_owned(),
                        ))
                    }
                };
            }
        }
        if pad > 2 {
            return Err((
                "FETCH_INVALID_DATA_URL",
                "invalid base64 padding count in data: URL".to_owned(),
            ));
        }
        let emitted = [
            (vals[0] << 2) | (vals[1] >> 4),
            (vals[1] << 4) | (vals[2] >> 2),
            (vals[2] << 6) | vals[3],
        ];
        let keep = 3 - pad;
        if out.len().saturating_add(keep) > max_body_bytes {
            let violation = LimitViolation {
                kind: LimitKind::HttpBodyBytes,
                limit: max_body_bytes,
                attempted: out.len().saturating_add(keep),
            };
            return Err((LimitKind::HttpBodyBytes.as_str(), violation.to_string()));
        }
        out.extend_from_slice(&emitted[..keep]);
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
