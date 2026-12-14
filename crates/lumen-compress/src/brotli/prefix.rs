//! Prefix (canonical Huffman) codes of RFC 7932 sections 3.2 to 3.5: reading their
//! descriptions from the stream and decoding symbols with them.

use super::bits::BitReader;
use super::{format_error, BrotliResult};

const MAX_LENGTH: usize = 15;
/// Bits resolved by one table lookup; longer codes are finished bit by bit.
const FAST_BITS: u32 = 8;

/// Order in which the code lengths of the code length alphabet are stored (section 3.5).
const CODE_LENGTH_ORDER: [usize; 18] =
    [1, 2, 3, 4, 0, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14, 15];

/// The static prefix code that stores those code lengths, indexed by the next 4 bits:
/// (bits used, code length).
const CODE_LENGTH_CODE: [(u8, u8); 16] = [
    (2, 0),
    (2, 4),
    (2, 3),
    (3, 2),
    (2, 0),
    (2, 4),
    (2, 3),
    (4, 1),
    (2, 0),
    (2, 4),
    (2, 3),
    (3, 2),
    (2, 0),
    (2, 4),
    (2, 3),
    (4, 5),
];

/// A canonical prefix code ready for decoding.
pub(super) struct PrefixCode {
    /// The only symbol of a one-symbol code, which takes no bits.
    single: Option<u16>,
    /// Entries for the next `FAST_BITS` bits: `symbol << 4 | length`, or 0 when the code is
    /// longer than `FAST_BITS`.
    fast: Vec<u32>,
    /// Number of codes of each length.
    counts: [u16; MAX_LENGTH + 1],
    /// Symbols ordered by code length, then symbol value.
    symbols: Vec<u16>,
}

impl PrefixCode {
    /// Builds the canonical code of `lengths` (0 = unused symbol). The lengths must form a
    /// complete code, or a single symbol.
    fn from_lengths(lengths: &[u8]) -> BrotliResult<Self> {
        let mut counts = [0u16; MAX_LENGTH + 1];
        for &len in lengths {
            counts[usize::from(len)] += 1;
        }
        counts[0] = 0;
        let used: usize = counts.iter().map(|&c| usize::from(c)).sum();
        if used == 0 {
            return Err(format_error("prefix code has no symbols"));
        }
        if used == 1 {
            let symbol = lengths.iter().position(|&l| l != 0).unwrap_or(0);
            return Ok(Self::single(symbol as u16));
        }
        // Kraft sum must be exactly one.
        let mut left: i64 = 1;
        for &count in &counts[1..] {
            left = left * 2 - i64::from(count);
            if left < 0 {
                return Err(format_error("prefix code is over-subscribed"));
            }
        }
        if left != 0 {
            return Err(format_error("prefix code is incomplete"));
        }
        let mut offsets = [0usize; MAX_LENGTH + 2];
        for len in 1..=MAX_LENGTH {
            offsets[len + 1] = offsets[len] + usize::from(counts[len]);
        }
        let mut symbols = vec![0u16; used];
        for (symbol, &len) in lengths.iter().enumerate() {
            if len != 0 {
                symbols[offsets[usize::from(len)]] = symbol as u16;
                offsets[usize::from(len)] += 1;
            }
        }
        let mut fast = vec![0u32; 1 << FAST_BITS];
        let mut code: u32 = 0;
        let mut index = 0usize;
        for len in 1..=MAX_LENGTH as u32 {
            for _ in 0..counts[len as usize] {
                if len <= FAST_BITS {
                    // The first bit read is the code's most significant bit.
                    let reversed = code.reverse_bits() >> (32 - len);
                    let entry = (u32::from(symbols[index]) << 4) | len;
                    let mut fill = reversed;
                    while fill < (1 << FAST_BITS) {
                        fast[fill as usize] = entry;
                        fill += 1 << len;
                    }
                }
                code += 1;
                index += 1;
            }
            code <<= 1;
        }
        Ok(Self {
            single: None,
            fast,
            counts,
            symbols,
        })
    }

    fn single(symbol: u16) -> Self {
        Self {
            single: Some(symbol),
            fast: Vec::new(),
            counts: [0; MAX_LENGTH + 1],
            symbols: Vec::new(),
        }
    }

    /// Decodes one symbol.
    pub(super) fn decode(&self, br: &mut BitReader<'_>) -> BrotliResult<u16> {
        if let Some(symbol) = self.single {
            return Ok(symbol);
        }
        let entry = self.fast[br.peek(FAST_BITS) as usize];
        if entry != 0 {
            br.skip(entry & 0xf);
            return Ok((entry >> 4) as u16);
        }
        // Longer code: canonical decoding one bit at a time.
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..=MAX_LENGTH {
            code |= br.read(1) as i32;
            let count = i32::from(self.counts[len]);
            if code - first < count {
                return Ok(self.symbols[(index + code - first) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(format_error("invalid prefix code in stream"))
    }
}

/// Bits needed to write any symbol of an alphabet of `size` symbols.
fn alphabet_bits(size: usize) -> u32 {
    let mut bits = 0;
    while (1usize << bits) < size {
        bits += 1;
    }
    bits
}

/// Reads a prefix code description (section 3.2) for an alphabet of `alphabet_size` symbols.
pub(super) fn read_prefix_code(
    br: &mut BitReader<'_>,
    alphabet_size: usize,
) -> BrotliResult<PrefixCode> {
    let hskip = br.read(2);
    if hskip == 1 {
        return read_simple_code(br, alphabet_size);
    }
    // Complex code: first the code lengths of the code length alphabet.
    let mut cl_lengths = [0u8; 18];
    let mut space: i32 = 32;
    let mut num_codes = 0;
    for &symbol in &CODE_LENGTH_ORDER[hskip as usize..] {
        let (bits, len) = CODE_LENGTH_CODE[br.peek(4) as usize];
        br.skip(u32::from(bits));
        cl_lengths[symbol] = len;
        if len != 0 {
            space -= 32 >> len;
            num_codes += 1;
            if space <= 0 {
                break;
            }
        }
    }
    if !(num_codes == 1 || space == 0) {
        return Err(format_error("invalid code length code"));
    }
    let cl_code = PrefixCode::from_lengths(&cl_lengths)?;

    let mut lengths = vec![0u8; alphabet_size];
    let mut symbol = 0usize;
    let mut prev_len: u8 = 8;
    let mut repeat: usize = 0;
    let mut repeat_len: u8 = 0;
    let mut space: i64 = 32768;
    while symbol < alphabet_size && space > 0 {
        if br.overrun() {
            return Err(format_error("stream ends inside a prefix code"));
        }
        let code = cl_code.decode(br)?;
        if code < 16 {
            repeat = 0;
            lengths[symbol] = code as u8;
            if code != 0 {
                prev_len = code as u8;
                space -= 32768 >> code;
            }
            symbol += 1;
            continue;
        }
        let (extra_bits, new_len) = if code == 16 { (2, prev_len) } else { (3, 0) };
        if repeat_len != new_len {
            repeat = 0;
            repeat_len = new_len;
        }
        let old_repeat = repeat;
        if repeat > 0 {
            repeat -= 2;
            repeat <<= extra_bits;
        }
        repeat += br.read(extra_bits) as usize + 3;
        let delta = repeat - old_repeat;
        if symbol + delta > alphabet_size {
            return Err(format_error("code length repeat runs past the alphabet"));
        }
        for slot in &mut lengths[symbol..symbol + delta] {
            *slot = repeat_len;
        }
        symbol += delta;
        if repeat_len != 0 {
            space -= (delta as i64) * (32768 >> repeat_len);
        }
    }
    if space != 0 {
        return Err(format_error(
            "prefix code lengths do not form a complete code",
        ));
    }
    PrefixCode::from_lengths(&lengths)
}

fn read_simple_code(br: &mut BitReader<'_>, alphabet_size: usize) -> BrotliResult<PrefixCode> {
    let count = br.read(2) as usize + 1;
    let bits = alphabet_bits(alphabet_size);
    let mut symbols = [0u16; 4];
    for i in 0..count {
        let symbol = br.read(bits) as usize;
        if symbol >= alphabet_size {
            return Err(format_error(
                "simple prefix code symbol outside its alphabet",
            ));
        }
        if symbols[..i].contains(&(symbol as u16)) {
            return Err(format_error("simple prefix code repeats a symbol"));
        }
        symbols[i] = symbol as u16;
    }
    if count == 1 {
        return Ok(PrefixCode::single(symbols[0]));
    }
    let code_lengths: &[u8] = match count {
        2 => &[1, 1],
        3 => &[1, 2, 2],
        _ => {
            if br.read(1) == 0 {
                &[2, 2, 2, 2]
            } else {
                &[1, 2, 3, 3]
            }
        }
    };
    let mut lengths = vec![0u8; alphabet_size];
    for (i, &len) in code_lengths.iter().enumerate() {
        lengths[usize::from(symbols[i])] = len;
    }
    PrefixCode::from_lengths(&lengths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_codes_decode_short_and_long_symbols() {
        // Lengths 1, 2, 3, ..., 14, 15, 15: a complete code with codes past the fast table.
        let mut lengths: Vec<u8> = (1..=15).collect();
        lengths.push(15);
        let code = PrefixCode::from_lengths(&lengths).unwrap();
        // Symbol 0 is code "0"; symbol 9 is nine 1-bits then a 0 (read first to last).
        let mut r = BitReader::new(&[0b0000_0000]);
        assert_eq!(code.decode(&mut r).unwrap(), 0);
        let mut r = BitReader::new(&[0xff, 0b0000_0001]);
        assert_eq!(code.decode(&mut r).unwrap(), 9);
        let mut r = BitReader::new(&[0xff, 0xff]);
        assert_eq!(code.decode(&mut r).unwrap(), 15);
    }

    #[test]
    fn incomplete_and_oversubscribed_codes_are_rejected() {
        assert!(PrefixCode::from_lengths(&[1, 2]).is_err());
        assert!(PrefixCode::from_lengths(&[1, 1, 1]).is_err());
        assert!(PrefixCode::from_lengths(&[0, 0]).is_err());
        assert!(
            PrefixCode::from_lengths(&[0, 3, 0]).is_ok(),
            "one symbol takes no bits"
        );
    }
}
