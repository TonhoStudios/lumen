//! Normative tables of RFC 7932 (Brotli), extracted from the RFC text and checked against
//! the CRC-32 values the RFC gives for them (see the tests of this module).

/// `Lut0` of RFC 7932 section 7.1 (literal context lookup).
pub(super) const LUT0: [u8; 256] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    8, 12, 16, 12, 12, 20, 12, 16, 24, 28, 12, 12, 32, 12, 36, 12, 44, 44, 44, 44, 44, 44, 44, 44,
    44, 44, 32, 32, 24, 40, 28, 12, 12, 48, 52, 52, 52, 48, 52, 52, 52, 48, 52, 52, 52, 52, 52, 48,
    52, 52, 52, 52, 52, 48, 52, 52, 52, 52, 52, 24, 12, 28, 12, 12, 12, 56, 60, 60, 60, 56, 60, 60,
    60, 56, 60, 60, 60, 60, 60, 56, 60, 60, 60, 60, 60, 56, 60, 60, 60, 60, 60, 24, 12, 28, 12, 0,
    0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1,
    0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1,
    2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3,
    2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3, 2, 3,
];

/// `Lut1` of RFC 7932 section 7.1 (literal context lookup).
pub(super) const LUT1: [u8; 256] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1,
    1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1,
    1, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 1, 1, 1, 1, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
];

/// `Lut2` of RFC 7932 section 7.1 (literal context lookup).
pub(super) const LUT2: [u8; 256] = [
    0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3,
    3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3,
    4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4,
    4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4,
    5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5,
    5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 5, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 6, 7,
];

/// A word transform of RFC 7932 Appendix B.
#[derive(Clone, Copy)]
pub(super) enum Transform {
    Identity,
    FermentFirst,
    FermentAll,
    OmitFirst(u8),
    OmitLast(u8),
}

/// The 121 word transforms of RFC 7932 Appendix B: prefix, transform, suffix.
pub(super) const TRANSFORMS: [(&[u8], Transform, &[u8]); 121] = [
    (b"", Transform::Identity, b""),
    (b"", Transform::Identity, b" "),
    (b" ", Transform::Identity, b" "),
    (b"", Transform::OmitFirst(1), b""),
    (b"", Transform::FermentFirst, b" "),
    (b"", Transform::Identity, b" the "),
    (b" ", Transform::Identity, b""),
    (b"s ", Transform::Identity, b" "),
    (b"", Transform::Identity, b" of "),
    (b"", Transform::FermentFirst, b""),
    (b"", Transform::Identity, b" and "),
    (b"", Transform::OmitFirst(2), b""),
    (b"", Transform::OmitLast(1), b""),
    (b", ", Transform::Identity, b" "),
    (b"", Transform::Identity, b", "),
    (b" ", Transform::FermentFirst, b" "),
    (b"", Transform::Identity, b" in "),
    (b"", Transform::Identity, b" to "),
    (b"e ", Transform::Identity, b" "),
    (b"", Transform::Identity, b"\x22"),
    (b"", Transform::Identity, b"."),
    (b"", Transform::Identity, b"\x22>"),
    (b"", Transform::Identity, b"\x0a"),
    (b"", Transform::OmitLast(3), b""),
    (b"", Transform::Identity, b"]"),
    (b"", Transform::Identity, b" for "),
    (b"", Transform::OmitFirst(3), b""),
    (b"", Transform::OmitLast(2), b""),
    (b"", Transform::Identity, b" a "),
    (b"", Transform::Identity, b" that "),
    (b" ", Transform::FermentFirst, b""),
    (b"", Transform::Identity, b". "),
    (b".", Transform::Identity, b""),
    (b" ", Transform::Identity, b", "),
    (b"", Transform::OmitFirst(4), b""),
    (b"", Transform::Identity, b" with "),
    (b"", Transform::Identity, b"'"),
    (b"", Transform::Identity, b" from "),
    (b"", Transform::Identity, b" by "),
    (b"", Transform::OmitFirst(5), b""),
    (b"", Transform::OmitFirst(6), b""),
    (b" the ", Transform::Identity, b""),
    (b"", Transform::OmitLast(4), b""),
    (b"", Transform::Identity, b". The "),
    (b"", Transform::FermentAll, b""),
    (b"", Transform::Identity, b" on "),
    (b"", Transform::Identity, b" as "),
    (b"", Transform::Identity, b" is "),
    (b"", Transform::OmitLast(7), b""),
    (b"", Transform::OmitLast(1), b"ing "),
    (b"", Transform::Identity, b"\x0a\x09"),
    (b"", Transform::Identity, b":"),
    (b" ", Transform::Identity, b". "),
    (b"", Transform::Identity, b"ed "),
    (b"", Transform::OmitFirst(9), b""),
    (b"", Transform::OmitFirst(7), b""),
    (b"", Transform::OmitLast(6), b""),
    (b"", Transform::Identity, b"("),
    (b"", Transform::FermentFirst, b", "),
    (b"", Transform::OmitLast(8), b""),
    (b"", Transform::Identity, b" at "),
    (b"", Transform::Identity, b"ly "),
    (b" the ", Transform::Identity, b" of "),
    (b"", Transform::OmitLast(5), b""),
    (b"", Transform::OmitLast(9), b""),
    (b" ", Transform::FermentFirst, b", "),
    (b"", Transform::FermentFirst, b"\x22"),
    (b".", Transform::Identity, b"("),
    (b"", Transform::FermentAll, b" "),
    (b"", Transform::FermentFirst, b"\x22>"),
    (b"", Transform::Identity, b"=\x22"),
    (b" ", Transform::Identity, b"."),
    (b".com/", Transform::Identity, b""),
    (b" the ", Transform::Identity, b" of the "),
    (b"", Transform::FermentFirst, b"'"),
    (b"", Transform::Identity, b". This "),
    (b"", Transform::Identity, b","),
    (b".", Transform::Identity, b" "),
    (b"", Transform::FermentFirst, b"("),
    (b"", Transform::FermentFirst, b"."),
    (b"", Transform::Identity, b" not "),
    (b" ", Transform::Identity, b"=\x22"),
    (b"", Transform::Identity, b"er "),
    (b" ", Transform::FermentAll, b" "),
    (b"", Transform::Identity, b"al "),
    (b" ", Transform::FermentAll, b""),
    (b"", Transform::Identity, b"='"),
    (b"", Transform::FermentAll, b"\x22"),
    (b"", Transform::FermentFirst, b". "),
    (b" ", Transform::Identity, b"("),
    (b"", Transform::Identity, b"ful "),
    (b" ", Transform::FermentFirst, b". "),
    (b"", Transform::Identity, b"ive "),
    (b"", Transform::Identity, b"less "),
    (b"", Transform::FermentAll, b"'"),
    (b"", Transform::Identity, b"est "),
    (b" ", Transform::FermentFirst, b"."),
    (b"", Transform::FermentAll, b"\x22>"),
    (b" ", Transform::Identity, b"='"),
    (b"", Transform::FermentFirst, b","),
    (b"", Transform::Identity, b"ize "),
    (b"", Transform::FermentAll, b"."),
    (b"\xc2\xa0", Transform::Identity, b""),
    (b" ", Transform::Identity, b","),
    (b"", Transform::FermentFirst, b"=\x22"),
    (b"", Transform::FermentAll, b"=\x22"),
    (b"", Transform::Identity, b"ous "),
    (b"", Transform::FermentAll, b", "),
    (b"", Transform::FermentFirst, b"='"),
    (b" ", Transform::FermentFirst, b","),
    (b" ", Transform::FermentAll, b"=\x22"),
    (b" ", Transform::FermentAll, b", "),
    (b"", Transform::FermentAll, b","),
    (b"", Transform::FermentAll, b"("),
    (b"", Transform::FermentAll, b". "),
    (b" ", Transform::FermentAll, b"."),
    (b"", Transform::FermentAll, b"='"),
    (b" ", Transform::FermentAll, b". "),
    (b" ", Transform::FermentFirst, b"=\x22"),
    (b" ", Transform::FermentAll, b"='"),
    (b" ", Transform::FermentFirst, b"='"),
];

/// Bit depth of the number of static dictionary words of each length (RFC 7932 section 8).
pub(super) const NDBITS: [u8; 25] = [
    0, 0, 0, 0, 10, 10, 11, 11, 10, 10, 10, 10, 10, 9, 9, 8, 7, 7, 8, 7, 7, 6, 6, 5, 5,
];

/// Insert length codes: (extra bits, base) (RFC 7932 section 5).
pub(super) const INSERT_LENGTH: [(u8, u32); 24] = [
    (0, 0),
    (0, 1),
    (0, 2),
    (0, 3),
    (0, 4),
    (0, 5),
    (1, 6),
    (1, 8),
    (2, 10),
    (2, 14),
    (3, 18),
    (3, 26),
    (4, 34),
    (4, 50),
    (5, 66),
    (5, 98),
    (6, 130),
    (7, 194),
    (8, 322),
    (9, 578),
    (10, 1090),
    (12, 2114),
    (14, 6210),
    (24, 22594),
];

/// Copy length codes: (extra bits, base) (RFC 7932 section 5).
pub(super) const COPY_LENGTH: [(u8, u32); 24] = [
    (0, 2),
    (0, 3),
    (0, 4),
    (0, 5),
    (0, 6),
    (0, 7),
    (0, 8),
    (0, 9),
    (1, 10),
    (1, 12),
    (2, 14),
    (2, 18),
    (3, 22),
    (3, 30),
    (4, 38),
    (4, 54),
    (5, 70),
    (5, 102),
    (6, 134),
    (7, 198),
    (8, 326),
    (9, 582),
    (10, 1094),
    (24, 2118),
];

/// Block count codes: (extra bits, base) (RFC 7932 section 6).
pub(super) const BLOCK_COUNT: [(u8, u32); 26] = [
    (2, 1),
    (2, 5),
    (2, 9),
    (2, 13),
    (3, 17),
    (3, 25),
    (3, 33),
    (3, 41),
    (4, 49),
    (4, 65),
    (4, 81),
    (4, 97),
    (5, 113),
    (5, 145),
    (5, 177),
    (5, 209),
    (6, 241),
    (6, 305),
    (7, 369),
    (8, 497),
    (9, 753),
    (10, 1265),
    (11, 2289),
    (12, 4337),
    (13, 8433),
    (24, 16625),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// CRC-32 (IEEE), as RFC 7932 Appendix C defines it, for checking the tables.
    pub(crate) fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn lookup_tables_match_the_rfc_check_values() {
        assert_eq!(crc32(&LUT0), 0x8e91_efb7);
        assert_eq!(crc32(&LUT1), 0xd01a_32f4);
        assert_eq!(crc32(&LUT2), 0x0dd7_a0d6);
    }

    #[test]
    fn transforms_match_the_rfc_check_value() {
        let mut blob = Vec::new();
        for (prefix, transform, suffix) in TRANSFORMS {
            blob.extend_from_slice(prefix);
            blob.push(0);
            blob.push(match transform {
                Transform::Identity => 0,
                Transform::FermentFirst => 1,
                Transform::FermentAll => 2,
                Transform::OmitFirst(n) => 2 + n,
                Transform::OmitLast(n) => 11 + n,
            });
            blob.extend_from_slice(suffix);
            blob.push(0);
        }
        assert_eq!(blob.len(), 648);
        assert_eq!(crc32(&blob), 0x3d96_5f81);
    }

    #[test]
    fn static_dictionary_matches_the_rfc_check_value() {
        assert_eq!(super::super::dictionary::DICTIONARY.len(), 122_784);
        assert_eq!(crc32(super::super::dictionary::DICTIONARY), 0x5136_cb04);
    }
}
