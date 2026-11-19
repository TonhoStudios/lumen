#![forbid(unsafe_code)]

//! Sanitization helpers ensuring secrets and raw user content never reach error logs.

const MAX_SANITIZED_BYTES: usize = 512;
const REDACTED: &str = "[REDACTED]";

const SENSITIVE_KEYS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "api_key",
    "apikey",
    "access_token",
    "refresh_token",
    "auth_token",
    "session_id",
    "token",
    "password",
    "passwd",
    "secret",
    "client_secret",
    "private_key",
    "access_key",
    "credential",
    "credentials",
    "cookie",
    "set-cookie",
];

/// Sanitizes an error message by redacting credentials, tokens, and auth headers,
/// stripping control characters, and bounding output length.
#[must_use]
pub fn sanitize_message(raw: &str) -> String {
    let normalized = normalize_control_chars(raw);
    let url_redacted = redact_url_credentials(&normalized);
    let bearer_redacted = redact_bearer_tokens(&url_redacted);
    let kv_redacted = redact_sensitive_key_values(&bearer_redacted);
    let token_redacted = redact_known_token_shapes(&kv_redacted);
    truncate_utf8(&token_redacted, MAX_SANITIZED_BYTES)
}

fn normalize_control_chars(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(MAX_SANITIZED_BYTES * 2));
    let mut prev_space = false;
    for ch in input.chars() {
        let mapped = if ch.is_control() { ' ' } else { ch };
        if mapped == ' ' {
            if !prev_space {
                out.push(' ');
            }
            prev_space = true;
        } else {
            prev_space = false;
            out.push(mapped);
        }
    }
    out.trim().to_string()
}

fn redact_url_credentials(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;

    while let Some(rel_scheme) = input[idx..].find("://") {
        let scheme_end = idx + rel_scheme + 3;
        out.push_str(&input[idx..scheme_end]);

        let rest = &input[scheme_end..];
        let authority_end = rest
            .find(['/', '?', '#', ' ', '"', '\''])
            .unwrap_or(rest.len());
        let authority = &rest[..authority_end];

        if let Some(at_pos) = authority.rfind('@') {
            out.push_str(REDACTED);
            out.push('@');
            out.push_str(&authority[at_pos + 1..]);
            idx = scheme_end + authority_end;
        } else {
            idx = scheme_end;
        }
    }

    out.push_str(&input[idx..]);
    out
}

fn redact_bearer_tokens(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;

    while let Some(rel) = lower[idx..].find("bearer ") {
        let match_start = idx + rel;
        let is_boundary = match_start == 0
            || !input[..match_start]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
        if !is_boundary {
            let step = match_start + "bearer ".len();
            out.push_str(&input[idx..step]);
            idx = step;
            continue;
        }

        let prefix_end = match_start + "bearer ".len();
        out.push_str(&input[idx..prefix_end]);

        let rest = &input[prefix_end..];
        let token_len = rest
            .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '"' | '\'' | ')'))
            .unwrap_or(rest.len());
        if token_len > 0 {
            out.push_str(REDACTED);
            idx = prefix_end + token_len;
        } else {
            idx = prefix_end;
        }
    }

    out.push_str(&input[idx..]);
    out
}

fn redact_sensitive_key_values(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;

    while idx < input.len() {
        let mut best_match: Option<(usize, usize, char)> = None;

        for &key in SENSITIVE_KEYS {
            if let Some(rel) = lower[idx..].find(key) {
                let start = idx + rel;
                let before_ok = start == 0
                    || !lower[..start]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
                let after_key = start + key.len();
                if before_ok && after_key < lower.len() {
                    let rest_after = &lower[after_key..];
                    let trimmed = rest_after.trim_start_matches(' ');
                    let ws_len = rest_after.len() - trimmed.len();
                    if let Some(sep) = trimmed.chars().next().filter(|&c| c == '=' || c == ':') {
                        let sep_pos = after_key + ws_len;
                        let candidate = (start, sep_pos, sep);
                        if best_match.is_none_or(|b| candidate.0 < b.0) {
                            best_match = Some(candidate);
                        }
                    }
                }
            }
        }

        let Some((_key_start, sep_pos, sep)) = best_match else {
            out.push_str(&input[idx..]);
            break;
        };

        let val_start = sep_pos + 1;
        out.push_str(&input[idx..val_start]);

        let rest = &input[val_start..];
        let leading_ws = rest.len() - rest.trim_start_matches(' ').len();
        out.push_str(&rest[..leading_ws]);
        let after_ws = &rest[leading_ws..];

        let val_len = if let Some(after_quote) = after_ws.strip_prefix('"') {
            after_quote.find('"').map_or(after_ws.len(), |q| q + 2)
        } else if let Some(after_quote) = after_ws.strip_prefix('\'') {
            after_quote.find('\'').map_or(after_ws.len(), |q| q + 2)
        } else if sep == ':' {
            let after_lower = after_ws.to_ascii_lowercase();
            if after_lower.starts_with("bearer ") {
                after_ws.find([',', ';', ')']).unwrap_or(after_ws.len())
            } else {
                after_ws
                    .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '&' | ')'))
                    .unwrap_or(after_ws.len())
            }
        } else {
            after_ws
                .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '&' | ')'))
                .unwrap_or(after_ws.len())
        };

        if val_len > 0 {
            out.push_str(REDACTED);
        }
        idx = val_start + leading_ws + val_len;
    }

    out
}

fn redact_known_token_shapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut first = true;
    for token in input.split(' ') {
        if !first {
            out.push(' ');
        }
        first = false;
        if looks_like_secret_token(token) {
            out.push_str(REDACTED);
        } else {
            out.push_str(token);
        }
    }
    out
}

fn looks_like_secret_token(word: &str) -> bool {
    let trimmed = word.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | ')' | '('));
    if trimmed.starts_with("eyJ") && trimmed.matches('.').count() == 2 && trimmed.len() >= 24 {
        return true;
    }
    if (trimmed.starts_with("sk_") || trimmed.starts_with("ghp_") || trimmed.starts_with("gho_"))
        && trimmed.len() >= 16
    {
        return true;
    }
    false
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let target = max_bytes.saturating_sub(3);
    let mut end = 0;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > target {
            break;
        }
        end = next;
    }
    let mut truncated = input[..end].to_string();
    truncated.push_str("...");
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_bearer_and_authorization_header() {
        let sanitized = sanitize_message(
            "request failed with Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.aaa.bbb on endpoint",
        );
        assert!(!sanitized.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(sanitized.contains(REDACTED));
    }

    #[test]
    fn redacts_query_parameters_and_passwords() {
        let sanitized = sanitize_message(
            "failed login password=\"s3cr3t\" api_key=abc12345&token=xyz987 secret: mysecret",
        );
        assert!(!sanitized.contains("s3cr3t"));
        assert!(!sanitized.contains("abc12345"));
        assert!(!sanitized.contains("xyz987"));
        assert!(!sanitized.contains("mysecret"));
        assert_eq!(sanitized.matches(REDACTED).count(), 4);
    }

    #[test]
    fn redacts_url_embedded_credentials() {
        let sanitized = sanitize_message("fetch failed for https://alice:hunter2@example.com/path");
        assert!(!sanitized.contains("alice"));
        assert!(!sanitized.contains("hunter2"));
        assert!(sanitized.contains("https://[REDACTED]@example.com/path"));
    }

    #[test]
    fn strips_control_chars_and_bounds_utf8_length() {
        let long = format!("erro\ncom\r\t{}", "á".repeat(400));
        let sanitized = sanitize_message(&long);
        assert!(!sanitized.contains('\n'));
        assert!(!sanitized.contains('\r'));
        assert!(!sanitized.contains('\t'));
        assert!(sanitized.len() <= MAX_SANITIZED_BYTES);
        assert!(sanitized.ends_with("..."));
    }
}
