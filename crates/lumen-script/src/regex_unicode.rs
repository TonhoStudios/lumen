//! Unicode properties for `\p{...}` in regular expressions.
//!
//! General categories are read from the standard library's character tables where it has them;
//! scripts and emoji use the code point blocks that hold their characters.

/// A property `\p{...}` can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnicodeProperty {
    Any,
    Ascii,
    Letter,
    Uppercase,
    Lowercase,
    Mark,
    Number,
    DecimalNumber,
    Punctuation,
    Symbol,
    Separator,
    Control,
    Alphanumeric,
    IdContinue,
    WhiteSpace,
    Emoji,
    /// Emoji without the digits, `#` and `*` that only keycap sequences use.
    Pictographic,
    /// A script or block, as inclusive ranges.
    Ranges(&'static [(u32, u32)]),
}

type Ranges = &'static [(u32, u32)];

const LATIN: Ranges = &[
    (0x41, 0x5A),
    (0x61, 0x7A),
    (0xAA, 0xAA),
    (0xBA, 0xBA),
    (0xC0, 0xD6),
    (0xD8, 0xF6),
    (0xF8, 0x2B8),
    (0x1D00, 0x1DBF),
    (0x1E00, 0x1EFF),
    (0x2C60, 0x2C7F),
    (0xA722, 0xA7FF),
    (0xAB30, 0xAB6F),
    (0xFB00, 0xFB06),
    (0xFF21, 0xFF3A),
    (0xFF41, 0xFF5A),
];
const GREEK: Ranges = &[(0x370, 0x3FF), (0x1F00, 0x1FFF)];
const CYRILLIC: Ranges = &[
    (0x400, 0x52F),
    (0x1C80, 0x1C8F),
    (0x2DE0, 0x2DFF),
    (0xA640, 0xA69F),
];
const HEBREW: Ranges = &[(0x591, 0x5F4), (0xFB1D, 0xFB4F)];
const ARABIC: Ranges = &[
    (0x600, 0x6FF),
    (0x750, 0x77F),
    (0x8A0, 0x8FF),
    (0xFB50, 0xFDFF),
    (0xFE70, 0xFEFC),
];
const DEVANAGARI: Ranges = &[(0x900, 0x97F), (0xA8E0, 0xA8FF)];
const BENGALI: Ranges = &[(0x980, 0x9FE)];
const THAI: Ranges = &[(0xE01, 0xE5B)];
const HANGUL: Ranges = &[(0x1100, 0x11FF), (0x3130, 0x318F), (0xAC00, 0xD7A3)];
const HIRAGANA: Ranges = &[(0x3041, 0x309F)];
const KATAKANA: Ranges = &[(0x30A1, 0x30FF), (0x31F0, 0x31FF), (0xFF66, 0xFF9D)];
const HAN: Ranges = &[
    (0x2E80, 0x2FD5),
    (0x3005, 0x3007),
    (0x3021, 0x3029),
    (0x3400, 0x4DBF),
    (0x4E00, 0x9FFF),
    (0xF900, 0xFAD9),
    (0x2_0000, 0x3_23AF),
];
const ARMENIAN: Ranges = &[(0x531, 0x58F), (0xFB13, 0xFB17)];
const GEORGIAN: Ranges = &[(0x10A0, 0x10FF), (0x1C90, 0x1CBF), (0x2D00, 0x2D2D)];

const DECIMAL_DIGITS: Ranges = &[
    (0x30, 0x39),
    (0x660, 0x669),
    (0x6F0, 0x6F9),
    (0x7C0, 0x7C9),
    (0x966, 0x96F),
    (0x9E6, 0x9EF),
    (0xE50, 0xE59),
    (0xFF10, 0xFF19),
];
const FORMAT: Ranges = &[
    (0xAD, 0xAD),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x2064),
    (0xFEFF, 0xFEFF),
];
const EMOJI_MODIFIER: Ranges = &[(0x1_F3FB, 0x1_F3FF)];
const REGIONAL_INDICATOR: Ranges = &[(0x1_F1E6, 0x1_F1FF)];
const MARKS: Ranges = &[
    (0x300, 0x36F),
    (0x483, 0x489),
    (0x591, 0x5BD),
    (0x5BF, 0x5BF),
    (0x5C1, 0x5C2),
    (0x5C4, 0x5C5),
    (0x610, 0x61A),
    (0x64B, 0x65F),
    (0x670, 0x670),
    (0x6D6, 0x6DC),
    (0x900, 0x903),
    (0x93A, 0x93C),
    (0x93E, 0x94F),
    (0x981, 0x983),
    (0x9BC, 0x9BC),
    (0x9BE, 0x9CD),
    (0xE31, 0xE31),
    (0xE34, 0xE3A),
    (0xE47, 0xE4E),
    (0x1AB0, 0x1ACE),
    (0x1DC0, 0x1DFF),
    (0x20D0, 0x20F0),
    (0x3099, 0x309A),
    (0xFE00, 0xFE0F),
    (0xFE20, 0xFE2F),
    (0xE_0100, 0xE_01EF),
];
const PUNCTUATION: Ranges = &[
    (0x21, 0x23),
    (0x25, 0x2A),
    (0x2C, 0x2F),
    (0x3A, 0x3B),
    (0x3F, 0x40),
    (0x5B, 0x5D),
    (0x5F, 0x5F),
    (0x7B, 0x7B),
    (0x7D, 0x7D),
    (0xA1, 0xA1),
    (0xA7, 0xA7),
    (0xAB, 0xAB),
    (0xB6, 0xB7),
    (0xBB, 0xBB),
    (0xBF, 0xBF),
    (0x37E, 0x37E),
    (0x55A, 0x55F),
    (0x589, 0x58A),
    (0x5BE, 0x5BE),
    (0x5F3, 0x5F4),
    (0x60C, 0x60D),
    (0x61B, 0x61F),
    (0x66A, 0x66D),
    (0x6D4, 0x6D4),
    (0x964, 0x965),
    (0xE4F, 0xE4F),
    (0xE5A, 0xE5B),
    (0x2010, 0x2027),
    (0x2030, 0x2043),
    (0x2045, 0x2051),
    (0x2053, 0x205E),
    (0x2308, 0x230B),
    (0x2329, 0x232A),
    (0x2768, 0x2775),
    (0x27E6, 0x27EF),
    (0x2983, 0x2998),
    (0x2E00, 0x2E5D),
    (0x3001, 0x3003),
    (0x3008, 0x3011),
    (0x3014, 0x301F),
    (0x3030, 0x3030),
    (0x30FB, 0x30FB),
    (0xFE30, 0xFE52),
    (0xFF01, 0xFF03),
    (0xFF05, 0xFF0A),
    (0xFF0C, 0xFF0F),
    (0xFF1A, 0xFF1B),
    (0xFF1F, 0xFF20),
    (0xFF3B, 0xFF3D),
    (0xFF5B, 0xFF5B),
    (0xFF5D, 0xFF5D),
    (0xFF5F, 0xFF65),
];
const SYMBOLS: Ranges = &[
    (0x24, 0x24),
    (0x2B, 0x2B),
    (0x3C, 0x3E),
    (0x5E, 0x5E),
    (0x60, 0x60),
    (0x7C, 0x7C),
    (0x7E, 0x7E),
    (0xA2, 0xA6),
    (0xA8, 0xA9),
    (0xAC, 0xAC),
    (0xAE, 0xB1),
    (0xB4, 0xB4),
    (0xB8, 0xB8),
    (0xD7, 0xD7),
    (0xF7, 0xF7),
    (0x2C2, 0x2C5),
    (0x2D2, 0x2DF),
    (0x2044, 0x2044),
    (0x2052, 0x2052),
    (0x207A, 0x207C),
    (0x208A, 0x208C),
    (0x20A0, 0x20C0),
    (0x2100, 0x2101),
    (0x2103, 0x2106),
    (0x2108, 0x2109),
    (0x2114, 0x2114),
    (0x2116, 0x2118),
    (0x211E, 0x2123),
    (0x2190, 0x2307),
    (0x230C, 0x2328),
    (0x232B, 0x2426),
    (0x2440, 0x244A),
    (0x249C, 0x24E9),
    (0x2500, 0x2767),
    (0x2794, 0x27C4),
    (0x27C7, 0x27E5),
    (0x27F0, 0x2982),
    (0x2999, 0x2BFF),
    (0x3012, 0x3013),
    (0x3020, 0x3020),
    (0xFF04, 0xFF04),
    (0xFF0B, 0xFF0B),
    (0xFF1C, 0xFF1E),
    (0xFFE0, 0xFFE6),
    (0x1_F000, 0x1_FAFF),
];
/// Emoji shown as pictures by default.
const EMOJI_PRESENTATION: Ranges = &[
    (0x231A, 0x231B),
    (0x23E9, 0x23EC),
    (0x23F0, 0x23F0),
    (0x23F3, 0x23F3),
    (0x25FD, 0x25FE),
    (0x2614, 0x2615),
    (0x2648, 0x2653),
    (0x267F, 0x267F),
    (0x2693, 0x2693),
    (0x26A1, 0x26A1),
    (0x26AA, 0x26AB),
    (0x26BD, 0x26BE),
    (0x26C4, 0x26C5),
    (0x26CE, 0x26CE),
    (0x26D4, 0x26D4),
    (0x26EA, 0x26EA),
    (0x26F2, 0x26F3),
    (0x26F5, 0x26F5),
    (0x26FA, 0x26FA),
    (0x26FD, 0x26FD),
    (0x2705, 0x2705),
    (0x270A, 0x270B),
    (0x2728, 0x2728),
    (0x274C, 0x274C),
    (0x274E, 0x274E),
    (0x2753, 0x2755),
    (0x2757, 0x2757),
    (0x2795, 0x2797),
    (0x27B0, 0x27B0),
    (0x27BF, 0x27BF),
    (0x2B1B, 0x2B1C),
    (0x2B50, 0x2B50),
    (0x2B55, 0x2B55),
    (0x1_F004, 0x1_F004),
    (0x1_F0CF, 0x1_F0CF),
    (0x1_F18E, 0x1_F18E),
    (0x1_F191, 0x1_F19A),
    (0x1_F1E6, 0x1_F1FF),
    (0x1_F201, 0x1_F201),
    (0x1_F21A, 0x1_F21A),
    (0x1_F22F, 0x1_F22F),
    (0x1_F232, 0x1_F236),
    (0x1_F238, 0x1_F23A),
    (0x1_F250, 0x1_F251),
    (0x1_F300, 0x1_F64F),
    (0x1_F680, 0x1_F6FF),
    (0x1_F7E0, 0x1_F7EB),
    (0x1_F90C, 0x1_F9FF),
    (0x1_FA70, 0x1_FAFF),
];
/// Characters with an emoji form that are shown as text by default.
const EMOJI_TEXT: Ranges = &[
    (0xA9, 0xA9),
    (0xAE, 0xAE),
    (0x203C, 0x203C),
    (0x2049, 0x2049),
    (0x2122, 0x2122),
    (0x2139, 0x2139),
    (0x2194, 0x2199),
    (0x21A9, 0x21AA),
    (0x2328, 0x2328),
    (0x23CF, 0x23CF),
    (0x23ED, 0x23F3),
    (0x23F8, 0x23FA),
    (0x24C2, 0x24C2),
    (0x25AA, 0x25AB),
    (0x25B6, 0x25B6),
    (0x25C0, 0x25C0),
    (0x25FB, 0x25FE),
    (0x2600, 0x27BF),
    (0x2934, 0x2935),
    (0x2B05, 0x2B07),
    (0x3030, 0x3030),
    (0x303D, 0x303D),
    (0x3297, 0x3297),
    (0x3299, 0x3299),
    (0x1_F170, 0x1_F171),
    (0x1_F17E, 0x1_F17F),
];
/// Characters that stay invisible in text.
const DEFAULT_IGNORABLE: Ranges = &[
    (0xAD, 0xAD),
    (0x34F, 0x34F),
    (0x61C, 0x61C),
    (0x115F, 0x1160),
    (0x17B4, 0x17B5),
    (0x180B, 0x180F),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x206F),
    (0x3164, 0x3164),
    (0xFE00, 0xFE0F),
    (0xFEFF, 0xFEFF),
    (0xFFA0, 0xFFA0),
    (0xFFF0, 0xFFF8),
    (0x1_BCA0, 0x1_BCA3),
    (0x1_D173, 0x1_D17A),
    (0xE_0000, 0xE_0FFF),
];
const PATTERN_SYNTAX: Ranges = &[
    (0x21, 0x2F),
    (0x3A, 0x40),
    (0x5B, 0x5E),
    (0x60, 0x60),
    (0x7B, 0x7E),
    (0xA1, 0xA7),
    (0xA9, 0xA9),
    (0xAB, 0xAC),
    (0xAE, 0xAE),
    (0xB0, 0xB1),
    (0xB6, 0xB6),
    (0xBB, 0xBB),
    (0xBF, 0xBF),
    (0xD7, 0xD7),
    (0xF7, 0xF7),
    (0x2010, 0x2027),
    (0x2030, 0x203E),
    (0x2041, 0x2053),
    (0x2055, 0x205E),
    (0x2190, 0x245F),
    (0x2500, 0x2775),
    (0x2794, 0x2BFF),
    (0x2E00, 0x2E7F),
    (0x3001, 0x3003),
    (0x3008, 0x3020),
    (0x3030, 0x3030),
    (0xFD3E, 0xFD3F),
    (0xFE45, 0xFE46),
];
const PATTERN_WHITE_SPACE: Ranges = &[
    (0x9, 0xD),
    (0x20, 0x20),
    (0x85, 0x85),
    (0x200E, 0x200F),
    (0x2028, 0x2029),
];
const CURRENCY: Ranges = &[
    (0x24, 0x24),
    (0xA2, 0xA5),
    (0x58F, 0x58F),
    (0x60B, 0x60B),
    (0x9F2, 0x9F3),
    (0x9FB, 0x9FB),
    (0xAF1, 0xAF1),
    (0xBF9, 0xBF9),
    (0xE3F, 0xE3F),
    (0x17DB, 0x17DB),
    (0x20A0, 0x20C0),
    (0xA838, 0xA838),
    (0xFDFC, 0xFDFC),
    (0xFE69, 0xFE69),
    (0xFF04, 0xFF04),
    (0xFFE0, 0xFFE1),
    (0xFFE5, 0xFFE6),
];
const EMOJI_COMPONENT: Ranges = &[
    (0x23, 0x23),
    (0x2A, 0x2A),
    (0x30, 0x39),
    (0x200D, 0x200D),
    (0x20E3, 0x20E3),
    (0xFE0F, 0xFE0F),
    (0x1_F1E6, 0x1_F1FF),
    (0x1_F3FB, 0x1_F3FF),
    (0x1_F9B0, 0x1_F9B3),
    (0xE_0020, 0xE_007F),
];
const EMOJI_MODIFIER_BASE: Ranges = &[
    (0x261D, 0x261D),
    (0x26F9, 0x26F9),
    (0x270A, 0x270D),
    (0x1_F385, 0x1_F385),
    (0x1_F3C2, 0x1_F3C4),
    (0x1_F3C7, 0x1_F3C7),
    (0x1_F3CA, 0x1_F3CC),
    (0x1_F442, 0x1_F443),
    (0x1_F446, 0x1_F450),
    (0x1_F466, 0x1_F478),
    (0x1_F47C, 0x1_F47C),
    (0x1_F481, 0x1_F483),
    (0x1_F485, 0x1_F487),
    (0x1_F48F, 0x1_F48F),
    (0x1_F491, 0x1_F491),
    (0x1_F4AA, 0x1_F4AA),
    (0x1_F574, 0x1_F575),
    (0x1_F57A, 0x1_F57A),
    (0x1_F590, 0x1_F590),
    (0x1_F595, 0x1_F596),
    (0x1_F645, 0x1_F647),
    (0x1_F64B, 0x1_F64F),
    (0x1_F6A3, 0x1_F6A3),
    (0x1_F6B4, 0x1_F6B6),
    (0x1_F6C0, 0x1_F6C0),
    (0x1_F6CC, 0x1_F6CC),
    (0x1_F90C, 0x1_F90C),
    (0x1_F90F, 0x1_F90F),
    (0x1_F918, 0x1_F91F),
    (0x1_F926, 0x1_F926),
    (0x1_F930, 0x1_F939),
    (0x1_F93C, 0x1_F93E),
    (0x1_F977, 0x1_F977),
    (0x1_F9B5, 0x1_F9B6),
    (0x1_F9B8, 0x1_F9B9),
    (0x1_F9BB, 0x1_F9BB),
    (0x1_F9CD, 0x1_F9CF),
    (0x1_F9D1, 0x1_F9DD),
    (0x1_FAC3, 0x1_FAC5),
    (0x1_FAF0, 0x1_FAF8),
];
const VARIATION_SELECTOR: Ranges = &[
    (0x180B, 0x180D),
    (0x180F, 0x180F),
    (0xFE00, 0xFE0F),
    (0xE_0100, 0xE_01EF),
];
const DASH: Ranges = &[
    (0x2D, 0x2D),
    (0x58A, 0x58A),
    (0x5BE, 0x5BE),
    (0x1400, 0x1400),
    (0x1806, 0x1806),
    (0x2010, 0x2015),
    (0x2E17, 0x2E17),
    (0x2E1A, 0x2E1A),
    (0x2E3A, 0x2E3B),
    (0x2E40, 0x2E40),
    (0x301C, 0x301C),
    (0x3030, 0x3030),
    (0x30A0, 0x30A0),
    (0xFE31, 0xFE32),
    (0xFE58, 0xFE58),
    (0xFE63, 0xFE63),
    (0xFF0D, 0xFF0D),
];
const ASCII_HEX_DIGIT: Ranges = &[(0x30, 0x39), (0x41, 0x46), (0x61, 0x66)];
const HEX_DIGIT: Ranges = &[
    (0x30, 0x39),
    (0x41, 0x46),
    (0x61, 0x66),
    (0xFF10, 0xFF19),
    (0xFF21, 0xFF26),
    (0xFF41, 0xFF46),
];
const TAMIL: Ranges = &[(0xB82, 0xBFA)];
const TELUGU: Ranges = &[(0xC00, 0xC7F)];
const KANNADA: Ranges = &[(0xC80, 0xCF3)];
const MALAYALAM: Ranges = &[(0xD00, 0xD7F)];
const GUJARATI: Ranges = &[(0xA81, 0xAFF)];
const GURMUKHI: Ranges = &[(0xA01, 0xA76)];
const ORIYA: Ranges = &[(0xB01, 0xB77)];
const SINHALA: Ranges = &[(0xD81, 0xDF4)];
const LAO: Ranges = &[(0xE81, 0xEDF)];
const TIBETAN: Ranges = &[(0xF00, 0xFDA)];
const MYANMAR: Ranges = &[(0x1000, 0x109F), (0xA9E0, 0xA9FE), (0xAA60, 0xAA7F)];
const KHMER: Ranges = &[(0x1780, 0x17F9), (0x19E0, 0x19FF)];
const MONGOLIAN: Ranges = &[(0x1800, 0x18AA)];
const ETHIOPIC: Ranges = &[(0x1200, 0x139F), (0x2D80, 0x2DDE), (0xAB01, 0xAB2E)];
const BOPOMOFO: Ranges = &[(0x2EA, 0x2EB), (0x3105, 0x312F), (0x31A0, 0x31BF)];
const THAANA: Ranges = &[(0x780, 0x7B1)];
const SYRIAC: Ranges = &[(0x700, 0x74F), (0x860, 0x86A)];
const CHEROKEE: Ranges = &[(0x13A0, 0x13FD), (0xAB70, 0xABBF)];

fn in_ranges(ranges: &[(u32, u32)], code: u32) -> bool {
    ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&code))
}

impl UnicodeProperty {
    /// Reads `L`, `Letter`, `General_Category=Lu`, `Script=Latin`, `Emoji`, ...
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let (key, value) = text.split_once('=').unwrap_or(("", text));
        if matches!(key, "Script" | "sc" | "Script_Extensions" | "scx") {
            return Self::script(value);
        }
        if !matches!(key, "" | "General_Category" | "gc") {
            return None;
        }
        Some(match value {
            "Any" | "Assigned" => Self::Any,
            "ASCII" => Self::Ascii,
            "L" | "Letter" | "Alphabetic" | "Alpha" | "LC" | "Cased_Letter" | "Cased" | "Lo"
            | "Other_Letter" | "Lm" | "Modifier_Letter" | "ID_Start" | "IDS" | "XID_Start"
            | "XIDS" => Self::Letter,
            "Lu" | "Uppercase_Letter" | "Uppercase" | "Upper" | "Lt" | "Titlecase_Letter" => {
                Self::Uppercase
            }
            "Ll" | "Lowercase_Letter" | "Lowercase" | "Lower" => Self::Lowercase,
            "M" | "Mark" | "Combining_Mark" | "Mn" | "Nonspacing_Mark" | "Mc" | "Spacing_Mark"
            | "Me" | "Enclosing_Mark" => Self::Mark,
            "N" | "Number" | "Nl" | "Letter_Number" | "No" | "Other_Number" => Self::Number,
            "Nd" | "Decimal_Number" | "digit" => Self::DecimalNumber,
            "P"
            | "Punctuation"
            | "punct"
            | "Ps"
            | "Open_Punctuation"
            | "Pe"
            | "Close_Punctuation"
            | "Pc"
            | "Connector_Punctuation"
            | "Po"
            | "Other_Punctuation"
            | "Pi"
            | "Initial_Punctuation"
            | "Pf"
            | "Final_Punctuation" => Self::Punctuation,
            "S" | "Symbol" | "Sm" | "Math_Symbol" | "Sk" | "Modifier_Symbol" | "So"
            | "Other_Symbol" => Self::Symbol,
            "Z" | "Separator" | "Zs" | "Space_Separator" | "Zl" | "Zp" => Self::Separator,
            "C" | "Other" | "Cc" | "Control" | "cntrl" => Self::Control,
            "Cf" | "Format" => Self::Ranges(FORMAT),
            "Sc" | "Currency_Symbol" => Self::Ranges(CURRENCY),
            "Pd" | "Dash_Punctuation" | "Dash" => Self::Ranges(DASH),
            "Default_Ignorable_Code_Point" | "DI" => Self::Ranges(DEFAULT_IGNORABLE),
            "Pattern_Syntax" | "Pat_Syn" => Self::Ranges(PATTERN_SYNTAX),
            "Pattern_White_Space" | "Pat_WS" => Self::Ranges(PATTERN_WHITE_SPACE),
            "Emoji_Component" | "EComp" => Self::Ranges(EMOJI_COMPONENT),
            "Emoji_Modifier_Base" | "EBase" => Self::Ranges(EMOJI_MODIFIER_BASE),
            "Variation_Selector" | "VS" => Self::Ranges(VARIATION_SELECTOR),
            "ASCII_Hex_Digit" | "AHex" => Self::Ranges(ASCII_HEX_DIGIT),
            "Hex_Digit" | "Hex" => Self::Ranges(HEX_DIGIT),
            "Alphanumeric" => Self::Alphanumeric,
            "ID_Continue" | "IDC" | "XID_Continue" | "XIDC" => Self::IdContinue,
            "White_Space" | "space" => Self::WhiteSpace,
            "Emoji" => Self::Emoji,
            "Extended_Pictographic" | "ExtPict" | "RGI_Emoji" | "Basic_Emoji" => Self::Pictographic,
            "Emoji_Presentation" | "EPres" => Self::Ranges(EMOJI_PRESENTATION),
            "Emoji_Modifier" | "EMod" => Self::Ranges(EMOJI_MODIFIER),
            "Regional_Indicator" | "RI" => Self::Ranges(REGIONAL_INDICATOR),
            "Ideographic" | "Ideo" | "Unified_Ideograph" | "UIdeo" => Self::Ranges(HAN),
            _ => return None,
        })
    }

    fn script(name: &str) -> Option<Self> {
        Some(Self::Ranges(match name {
            "Latin" | "Latn" => LATIN,
            "Greek" | "Grek" => GREEK,
            "Cyrillic" | "Cyrl" => CYRILLIC,
            "Hebrew" | "Hebr" => HEBREW,
            "Arabic" | "Arab" => ARABIC,
            "Devanagari" | "Deva" => DEVANAGARI,
            "Bengali" | "Beng" => BENGALI,
            "Thai" => THAI,
            "Hangul" | "Hang" => HANGUL,
            "Hiragana" | "Hira" => HIRAGANA,
            "Katakana" | "Kana" => KATAKANA,
            "Han" | "Hani" => HAN,
            "Armenian" | "Armn" => ARMENIAN,
            "Georgian" | "Geor" => GEORGIAN,
            "Tamil" | "Taml" => TAMIL,
            "Telugu" | "Telu" => TELUGU,
            "Kannada" | "Knda" => KANNADA,
            "Malayalam" | "Mlym" => MALAYALAM,
            "Gujarati" | "Gujr" => GUJARATI,
            "Gurmukhi" | "Guru" => GURMUKHI,
            "Oriya" | "Orya" => ORIYA,
            "Sinhala" | "Sinh" => SINHALA,
            "Lao" | "Laoo" => LAO,
            "Tibetan" | "Tibt" => TIBETAN,
            "Myanmar" | "Mymr" => MYANMAR,
            "Khmer" | "Khmr" => KHMER,
            "Mongolian" | "Mong" => MONGOLIAN,
            "Ethiopic" | "Ethi" => ETHIOPIC,
            "Bopomofo" | "Bopo" => BOPOMOFO,
            "Thaana" | "Thaa" => THAANA,
            "Syriac" | "Syrc" => SYRIAC,
            "Cherokee" | "Cher" => CHEROKEE,
            _ => return None,
        }))
    }

    pub(crate) fn contains(self, ch: char) -> bool {
        let code = ch as u32;
        match self {
            Self::Any => true,
            Self::Ascii => ch.is_ascii(),
            Self::Letter => ch.is_alphabetic() && !in_ranges(MARKS, code),
            Self::Uppercase => ch.is_uppercase(),
            Self::Lowercase => ch.is_lowercase(),
            Self::Mark => in_ranges(MARKS, code),
            Self::Number => ch.is_numeric(),
            Self::DecimalNumber => in_ranges(DECIMAL_DIGITS, code),
            Self::Punctuation => in_ranges(PUNCTUATION, code),
            Self::Symbol => in_ranges(SYMBOLS, code),
            Self::Separator => ch.is_whitespace() && !ch.is_control(),
            Self::Control => ch.is_control() || in_ranges(FORMAT, code),
            Self::Alphanumeric => ch.is_alphanumeric(),
            Self::IdContinue => ch.is_alphanumeric() || ch == '_' || in_ranges(MARKS, code),
            Self::WhiteSpace => ch.is_whitespace(),
            Self::Emoji => {
                ch.is_ascii_digit() || matches!(ch, '#' | '*') || Self::Pictographic.contains(ch)
            }
            Self::Pictographic => {
                in_ranges(EMOJI_PRESENTATION, code) || in_ranges(EMOJI_TEXT, code)
            }
            Self::Ranges(ranges) => in_ranges(ranges, code),
        }
    }
}
