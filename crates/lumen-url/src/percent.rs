//! Percent-encoding with the sets of the URL Standard.

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Where a piece of text goes in a URL, which decides what has to be escaped in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Component {
    /// Paths of URLs without a hierarchy (`data:`, `mailto:`).
    Opaque,
    Fragment,
    Query,
    /// The query of `http`, `https`, `ws`, `wss`, `ftp` and `file` URLs.
    SpecialQuery,
    Path,
    UserInfo,
}

impl Component {
    fn escapes(self, byte: u8) -> bool {
        let set: &[u8] = match self {
            Self::Opaque => b"",
            Self::Fragment => b" \"<>`",
            Self::Query => b" \"#<>",
            Self::SpecialQuery => b" \"#<>'",
            Self::Path => b" \"#<>?^`{}",
            Self::UserInfo => b" \"#<>?^`{}/:;=@[\\]|",
        };
        byte <= 0x1F || byte >= 0x7F || set.contains(&byte)
    }
}

/// Escapes what `component` cannot hold. Escapes already in `text` are kept.
#[must_use]
pub fn percent_encode(text: &str, component: Component) -> String {
    let mut out = String::with_capacity(text.len());
    for &byte in text.as_bytes() {
        if component.escapes(byte) {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0F)]));
        } else {
            out.push(char::from(byte));
        }
    }
    out
}

/// Replaces `%XX` escapes with their bytes; malformed escapes stay as they are.
#[must_use]
pub fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let nibble = |at: usize| {
        bytes
            .get(at)
            .and_then(|&b| char::from(b).to_digit(16))
            .and_then(|digit| u8::try_from(digit).ok())
    };
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            if let (Some(high), Some(low)) = (nibble(at + 1), nibble(at + 2)) {
                out.push((high << 4) | low);
                at += 3;
                continue;
            }
        }
        out.push(bytes[at]);
        at += 1;
    }
    out
}
