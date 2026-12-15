//! Host names: internationalized names (Punycode), IPv4 and IPv6 literals.

use std::net::{Ipv4Addr, Ipv6Addr};

use crate::percent::percent_decode;
use crate::UrlError;

/// The host of a `http`-like URL as it is sent on the network: lowercase ASCII, with
/// non-ASCII labels in their `xn--` form, or a normalized IP address (IPv6 in brackets).
pub fn parse_host(raw: &str) -> Result<String, UrlError> {
    if let Some(inner) = raw.strip_prefix('[') {
        return inner
            .strip_suffix(']')
            .and_then(|text| text.parse::<Ipv6Addr>().ok())
            .map(|address| format!("[{address}]"))
            .ok_or(UrlError("invalid IPv6 address"));
    }
    let decoded =
        String::from_utf8(percent_decode(raw)).map_err(|_| UrlError("host is not valid text"))?;
    let host = host_to_ascii(&decoded)?;
    if host.is_empty() {
        return Err(UrlError("host is empty"));
    }
    if host
        .bytes()
        .any(|b| b <= 0x20 || b == 0x7F || b"#/:<>?@[\\]^|%".contains(&b))
    {
        return Err(UrlError("host has a character hosts cannot have"));
    }
    if ends_in_number(&host) {
        return parse_ipv4(&host)
            .map(|address| address.to_string())
            .ok_or(UrlError("invalid IPv4 address"));
    }
    Ok(host)
}

/// Lowercases a host name and converts its non-ASCII labels to Punycode.
pub fn host_to_ascii(host: &str) -> Result<String, UrlError> {
    if host.is_ascii() {
        return Ok(host.to_ascii_lowercase());
    }
    let mapped: String = host
        .chars()
        // Soft hyphens and zero-width characters are left out.
        .filter(|c| !matches!(c, '\u{AD}' | '\u{200B}' | '\u{2060}' | '\u{FEFF}'))
        .map(|c| match c {
            // Full stops of East Asian text separate labels too.
            '\u{3002}' | '\u{FF61}' => '.',
            // Fullwidth forms of ASCII.
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(c) - 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .flat_map(char::to_lowercase)
        .collect();
    let mut labels = Vec::new();
    for label in mapped.split('.') {
        if label.is_ascii() {
            labels.push(label.to_owned());
            continue;
        }
        let encoded = punycode(label)
            .map(|text| format!("xn--{text}"))
            .filter(|text| text.len() <= 63)
            .ok_or(UrlError("host label is too long"))?;
        labels.push(encoded);
    }
    Ok(labels.join("."))
}

fn ends_in_number(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let last = host.rsplit('.').next().unwrap_or(host);
    let is_hex = |hex: &str| hex.bytes().all(|b| b.is_ascii_hexdigit());
    !last.is_empty()
        && (last.bytes().all(|b| b.is_ascii_digit()) || last.strip_prefix("0x").is_some_and(is_hex))
}

/// IPv4 with one to four parts, each decimal, octal (`0…`) or hexadecimal (`0x…`).
fn parse_ipv4(host: &str) -> Option<Ipv4Addr> {
    let host = host.strip_suffix('.').unwrap_or(host);
    let mut parts = Vec::with_capacity(4);
    for part in host.split('.') {
        if parts.len() == 4 {
            return None;
        }
        parts.push(match part.strip_prefix("0x") {
            Some("") => 0,
            Some(hex) => u64::from_str_radix(hex, 16).ok()?,
            None if part.len() > 1 && part.starts_with('0') => {
                u64::from_str_radix(&part[1..], 8).ok()?
            }
            None => part.parse().ok()?,
        });
    }
    let last = parts.pop()?;
    let mut address = 0u64;
    for (index, part) in parts.iter().enumerate() {
        if *part > 255 {
            return None;
        }
        address |= part << (8 * (3 - index));
    }
    if last >= 1 << (8 * (4 - parts.len())) {
        return None;
    }
    u32::try_from(address | last).ok().map(Ipv4Addr::from)
}

/// RFC 3492. `None` when the label is too long for a host name.
fn punycode(label: &str) -> Option<String> {
    const BASE: u32 = 36;
    const T_MIN: u32 = 1;
    const T_MAX: u32 = 26;
    if label.chars().count() > 63 {
        return None;
    }
    let points: Vec<u32> = label.chars().map(u32::from).collect();
    let mut out: String = label.chars().filter(char::is_ascii).collect();
    let basic = u32::try_from(out.len()).ok()?;
    let total = u32::try_from(points.len()).ok()?;
    let mut handled = basic;
    if basic > 0 {
        out.push('-');
    }
    let digit = |value: u32| {
        let value = u8::try_from(value).ok()?;
        Some(char::from(if value < 26 {
            b'a' + value
        } else {
            b'0' + value - 26
        }))
    };
    let (mut next, mut delta, mut bias) = (128u32, 0u32, 72u32);
    while handled < total {
        let smallest = points.iter().copied().filter(|&p| p >= next).min()?;
        delta = delta.checked_add((smallest - next).checked_mul(handled + 1)?)?;
        next = smallest;
        for &point in &points {
            if point < next {
                delta = delta.checked_add(1)?;
            }
            if point != next {
                continue;
            }
            let mut rest = delta;
            let mut k = BASE;
            loop {
                let threshold = k.saturating_sub(bias).clamp(T_MIN, T_MAX);
                if rest < threshold {
                    break;
                }
                let above = rest - threshold;
                out.push(digit(threshold + above % (BASE - threshold))?);
                rest = above / (BASE - threshold);
                k += BASE;
            }
            out.push(digit(rest)?);
            // Bias adaptation.
            let mut scaled = if handled == basic {
                delta / 700
            } else {
                delta / 2
            };
            scaled += scaled / (handled + 1);
            let mut k = 0;
            while scaled > ((BASE - T_MIN) * T_MAX) / 2 {
                scaled /= BASE - T_MIN;
                k += BASE;
            }
            bias = k + (BASE - T_MIN + 1) * scaled / (scaled + 38);
            delta = 0;
            handled += 1;
        }
        delta = delta.checked_add(1)?;
        next = next.checked_add(1)?;
    }
    Some(out)
}
