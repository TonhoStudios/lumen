//! The Brotli static dictionary (RFC 7932 Appendix A): 122,784 bytes of words of lengths 4
//! to 24, from the Brotli project (MIT license).

pub(super) static DICTIONARY: &[u8] = include_bytes!("dictionary.bin");
