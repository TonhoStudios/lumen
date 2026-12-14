//! Brotli (RFC 7932) decompression.
//!
//! A straightforward, bounded decoder: the whole output is kept in one buffer (backward
//! references index into it), whose size never exceeds the caller's `max_output`. Every
//! malformed stream (bad prefix codes, distances before the start of the output, lengths that
//! overrun a meta-block, truncated input) fails with a format error; nothing panics.
//!
//! The static dictionary (`dictionary.bin`, RFC 7932 Appendix A) comes from the Brotli
//! project (MIT license, see `DEPENDENCIES.md`); its CRC-32 is checked by a test.

mod bits;
mod dictionary;
mod prefix;
mod tables;

use lumen_error::LumenError;

use crate::compress_error;
use bits::BitReader;
use prefix::{read_prefix_code, PrefixCode};
use tables::{
    Transform, BLOCK_COUNT, COPY_LENGTH, INSERT_LENGTH, LUT0, LUT1, LUT2, NDBITS, TRANSFORMS,
};

pub(crate) type BrotliResult<T> = Result<T, LumenError>;

pub(crate) fn format_error(detail: &str) -> LumenError {
    compress_error(
        "BROTLI_FORMAT_ERROR",
        format!("invalid Brotli stream: {detail}"),
    )
}

/// Decompresses the Brotli stream `input`. Fails when the output would exceed `max_output`
/// bytes or the stream is malformed or truncated.
pub fn decompress(input: &[u8], max_output: usize) -> Result<Vec<u8>, LumenError> {
    Decoder::new(input, max_output).run()
}

/// A block category's state (literals, insert-and-copy commands, distances; section 6).
struct BlockCategory {
    types: usize,
    type_code: Option<PrefixCode>,
    count_code: Option<PrefixCode>,
    /// Block type ring: second-to-last, last.
    ring: [usize; 2],
    count: u32,
}

impl BlockCategory {
    fn read(br: &mut BitReader<'_>) -> BrotliResult<Self> {
        let types = read_var_u8(br);
        let mut category = Self {
            types,
            type_code: None,
            count_code: None,
            ring: [1, 0],
            count: 0,
        };
        if types >= 2 {
            category.type_code = Some(read_prefix_code(br, types + 2)?);
            let count_code = read_prefix_code(br, 26)?;
            category.count = read_block_count(br, &count_code)?;
            category.count_code = Some(count_code);
        }
        Ok(category)
    }

    fn current(&self) -> usize {
        self.ring[1]
    }

    /// Counts one symbol of this category, switching blocks when the current one is done.
    fn step(&mut self, br: &mut BitReader<'_>) -> BrotliResult<()> {
        if self.types < 2 {
            return Ok(());
        }
        if self.count == 0 {
            let (Some(type_code), Some(count_code)) = (&self.type_code, &self.count_code) else {
                return Err(format_error(
                    "block switch in a category with one block type",
                ));
            };
            let symbol = usize::from(type_code.decode(br)?);
            let mut block_type = match symbol {
                0 => self.ring[0],
                1 => self.ring[1] + 1,
                n => n - 2,
            };
            if block_type >= self.types {
                block_type -= self.types;
            }
            self.ring = [self.ring[1], block_type];
            self.count = read_block_count(br, count_code)?;
        }
        self.count -= 1;
        Ok(())
    }
}

fn read_block_count(br: &mut BitReader<'_>, code: &PrefixCode) -> BrotliResult<u32> {
    let symbol = usize::from(code.decode(br)?);
    let (extra, base) = BLOCK_COUNT
        .get(symbol)
        .copied()
        .ok_or_else(|| format_error("block count symbol out of range"))?;
    Ok(base + br.read(u32::from(extra)))
}

/// The variable-length count of block types and of prefix trees (section 9.2): 1..=256.
fn read_var_u8(br: &mut BitReader<'_>) -> usize {
    if br.read(1) == 0 {
        return 1;
    }
    let n = br.read(3);
    if n == 0 {
        return 2;
    }
    (1usize << n) + br.read(n) as usize + 1
}

/// Reads a context map of `size` entries over `trees` prefix trees (section 7.3).
fn read_context_map(br: &mut BitReader<'_>, size: usize, trees: usize) -> BrotliResult<Vec<u8>> {
    let mut map = vec![0u8; size];
    if trees < 2 {
        return Ok(map);
    }
    let rle_max = if br.read(1) == 1 {
        br.read(4) as usize + 1
    } else {
        0
    };
    let code = read_prefix_code(br, trees + rle_max)?;
    let mut i = 0;
    while i < size {
        if br.overrun() {
            return Err(format_error("stream ends inside a context map"));
        }
        let symbol = usize::from(code.decode(br)?);
        if symbol == 0 {
            map[i] = 0;
            i += 1;
        } else if symbol <= rle_max {
            let run = (1usize << symbol) + br.read(symbol as u32) as usize;
            if i + run > size {
                return Err(format_error("context map run is too long"));
            }
            i += run;
        } else {
            map[i] = (symbol - rle_max) as u8;
            i += 1;
        }
    }
    if br.read(1) == 1 {
        // Inverse move-to-front transform.
        let mut mtf: [u8; 256] = std::array::from_fn(|i| i as u8);
        for value in &mut map {
            let index = usize::from(*value);
            let symbol = mtf[index];
            *value = symbol;
            mtf.copy_within(0..index, 1);
            mtf[0] = symbol;
        }
    }
    Ok(map)
}

struct Decoder<'a> {
    br: BitReader<'a>,
    out: Vec<u8>,
    max_output: usize,
    max_backward: usize,
    dist_ring: [i64; 4],
    dist_index: usize,
}

impl<'a> Decoder<'a> {
    fn new(input: &'a [u8], max_output: usize) -> Self {
        Self {
            br: BitReader::new(input),
            out: Vec::new(),
            max_output,
            max_backward: 0,
            dist_ring: [16, 15, 11, 4],
            dist_index: 0,
        }
    }

    fn run(mut self) -> BrotliResult<Vec<u8>> {
        let wbits = self.read_window_bits()?;
        self.max_backward = (1usize << wbits) - 16;
        loop {
            let is_last = self.meta_block()?;
            if self.br.overrun() {
                return Err(format_error("stream is truncated"));
            }
            if is_last {
                return Ok(self.out);
            }
        }
    }

    /// WBITS of the stream header (section 9.1).
    fn read_window_bits(&mut self) -> BrotliResult<u32> {
        if self.br.read(1) == 0 {
            return Ok(16);
        }
        let n = self.br.read(3);
        if n != 0 {
            return Ok(17 + n);
        }
        let m = self.br.read(3);
        match m {
            0 => Ok(17),
            1 => Err(format_error("large-window streams are not supported")),
            m => Ok(8 + m),
        }
    }

    fn push(&mut self, byte: u8) -> BrotliResult<()> {
        if self.out.len() >= self.max_output {
            return Err(compress_error(
                "BROTLI_OUTPUT_LIMIT",
                format!(
                    "Brotli output exceeds the limit of {} bytes",
                    self.max_output
                ),
            ));
        }
        self.out.push(byte);
        Ok(())
    }

    fn reserve(&mut self, len: usize) -> BrotliResult<()> {
        if self.out.len().saturating_add(len) > self.max_output {
            return Err(compress_error(
                "BROTLI_OUTPUT_LIMIT",
                format!(
                    "Brotli output exceeds the limit of {} bytes",
                    self.max_output
                ),
            ));
        }
        Ok(())
    }

    /// Decodes one meta-block; returns whether it was the last.
    fn meta_block(&mut self) -> BrotliResult<bool> {
        let br = &mut self.br;
        let is_last = br.read(1) == 1;
        if is_last && br.read(1) == 1 {
            return Ok(true); // ISLASTEMPTY
        }
        let nibbles = match br.read(2) {
            3 => 0,
            n => n + 4,
        };
        if nibbles == 0 {
            // Metadata: skipped.
            if br.read(1) != 0 {
                return Err(format_error("reserved bit set"));
            }
            let skip_bytes = br.read(2);
            let mut skip_len = 0usize;
            for i in 0..skip_bytes {
                let byte = br.read(8) as usize;
                if i + 1 == skip_bytes && skip_bytes > 1 && byte == 0 {
                    return Err(format_error("metadata length has a needless zero byte"));
                }
                skip_len |= byte << (8 * i);
            }
            if skip_bytes > 0 {
                skip_len += 1;
            }
            if br.align_to_byte() != 0 {
                return Err(format_error("non-zero padding bits"));
            }
            for _ in 0..skip_len {
                br.read(8);
            }
            return Ok(is_last);
        }
        let mut mlen = 0usize;
        for i in 0..nibbles {
            let nibble = br.read(4) as usize;
            if i + 1 == nibbles && nibbles > 4 && nibble == 0 {
                return Err(format_error("meta-block length has a needless zero nibble"));
            }
            mlen |= nibble << (4 * i);
        }
        mlen += 1;
        if !is_last && br.read(1) == 1 {
            // Uncompressed meta-block.
            if br.align_to_byte() != 0 {
                return Err(format_error("non-zero padding bits"));
            }
            self.reserve(mlen)?;
            for _ in 0..mlen {
                let byte = self.br.read(8) as u8;
                self.out.push(byte);
            }
            return Ok(false);
        }
        self.compressed_meta_block(mlen)?;
        Ok(is_last)
    }

    fn compressed_meta_block(&mut self, mlen: usize) -> BrotliResult<()> {
        self.reserve(mlen)?;
        let br = &mut self.br;
        let mut literal_blocks = BlockCategory::read(br)?;
        let mut command_blocks = BlockCategory::read(br)?;
        let mut distance_blocks = BlockCategory::read(br)?;
        let npostfix = br.read(2);
        let ndirect = (br.read(4) << npostfix) as i64;
        let context_modes: Vec<u8> = (0..literal_blocks.types)
            .map(|_| br.read(2) as u8)
            .collect();
        let literal_trees = read_var_u8(br);
        let literal_map = read_context_map(br, 64 * literal_blocks.types, literal_trees)?;
        let distance_trees = read_var_u8(br);
        let distance_map = read_context_map(br, 4 * distance_blocks.types, distance_trees)?;
        let literal_codes = (0..literal_trees)
            .map(|_| read_prefix_code(br, 256))
            .collect::<BrotliResult<Vec<_>>>()?;
        let command_codes = (0..command_blocks.types)
            .map(|_| read_prefix_code(br, 704))
            .collect::<BrotliResult<Vec<_>>>()?;
        let distance_alphabet = 16 + ndirect as usize + (48 << npostfix);
        let distance_codes = (0..distance_trees)
            .map(|_| read_prefix_code(br, distance_alphabet))
            .collect::<BrotliResult<Vec<_>>>()?;
        if br.overrun() {
            return Err(format_error("stream ends inside a meta-block header"));
        }

        let mut remaining = mlen;
        while remaining > 0 {
            if self.br.overrun() {
                return Err(format_error("stream ends inside a meta-block"));
            }
            command_blocks.step(&mut self.br)?;
            let command = command_codes[command_blocks.current()].decode(&mut self.br)?;
            let (insert_code, copy_code, implicit_zero) = split_command(command);
            let (insert_extra, insert_base) = INSERT_LENGTH[insert_code];
            let insert_len = (insert_base + self.br.read(u32::from(insert_extra))) as usize;
            let (copy_extra, copy_base) = COPY_LENGTH[copy_code];
            let copy_len = (copy_base + self.br.read(u32::from(copy_extra))) as usize;
            if insert_len > remaining {
                return Err(format_error("insert length overruns the meta-block"));
            }
            for _ in 0..insert_len {
                literal_blocks.step(&mut self.br)?;
                let block_type = literal_blocks.current();
                let p1 = self.out.last().copied().unwrap_or(0);
                let p2 = self.out.len().checked_sub(2).map_or(0, |i| self.out[i]);
                let context = literal_context(context_modes[block_type], p1, p2);
                let tree = usize::from(literal_map[64 * block_type + context]);
                let literal = literal_codes[tree].decode(&mut self.br)? as u8;
                self.push(literal)?;
            }
            remaining -= insert_len;
            if remaining == 0 {
                break;
            }

            let distance_code = if implicit_zero {
                0
            } else {
                distance_blocks.step(&mut self.br)?;
                let context = match copy_len {
                    2 => 0,
                    3 => 1,
                    4 => 2,
                    _ => 3,
                };
                let tree = usize::from(distance_map[4 * distance_blocks.current() + context]);
                i64::from(distance_codes[tree].decode(&mut self.br)?)
            };
            let distance = self.translate_distance(distance_code, npostfix, ndirect)?;
            let max_distance = self.max_backward.min(self.out.len()) as i64;
            if distance > max_distance {
                let written = self.dictionary_word(distance - max_distance - 1, copy_len)?;
                if written > remaining {
                    return Err(format_error("dictionary word overruns the meta-block"));
                }
                remaining -= written;
            } else {
                self.dist_ring[self.dist_index & 3] = distance;
                self.dist_index = self.dist_index.wrapping_add(1);
                if copy_len > remaining {
                    return Err(format_error("copy length overruns the meta-block"));
                }
                let start = self.out.len() - distance as usize;
                for i in 0..copy_len {
                    let byte = self.out[start + i];
                    self.out.push(byte);
                }
                remaining -= copy_len;
            }
        }
        Ok(())
    }

    /// Turns a distance code into a distance (section 4), using and updating the ring of
    /// recent distances as the reference decoder does.
    fn translate_distance(&mut self, code: i64, npostfix: u32, ndirect: i64) -> BrotliResult<i64> {
        let ring_values = self.dist_ring;
        let ring = |index: usize| ring_values[index & 3];
        let distance = match code {
            0 => {
                // Taken back off the ring: a regular copy puts it back, a dictionary
                // reference does not (as in the reference decoder).
                self.dist_index = self.dist_index.wrapping_sub(1);
                self.dist_ring[self.dist_index & 3]
            }
            1..=3 => ring(self.dist_index.wrapping_sub(code as usize + 1)),
            4..=9 => {
                const DELTA: [i64; 6] = [-1, 1, -2, 2, -3, 3];
                ring(self.dist_index.wrapping_sub(1)) + DELTA[(code - 4) as usize]
            }
            10..=15 => {
                const DELTA: [i64; 6] = [-1, 1, -2, 2, -3, 3];
                ring(self.dist_index.wrapping_sub(2)) + DELTA[(code - 10) as usize]
            }
            c if c < 16 + ndirect => c - 15,
            c => {
                let x = c - ndirect - 16;
                let ndistbits = 1 + (x >> (npostfix + 1));
                if ndistbits > 24 {
                    return Err(format_error("distance code out of range"));
                }
                let hcode = x >> npostfix;
                let lcode = x & ((1 << npostfix) - 1);
                let offset = ((2 + (hcode & 1)) << ndistbits) - 4;
                let extra = i64::from(self.br.read(ndistbits as u32));
                ((offset + extra) << npostfix) + lcode + ndirect + 1
            }
        };
        if distance <= 0 {
            return Err(format_error("distance before the start of the output"));
        }
        Ok(distance)
    }

    /// Appends the static dictionary word `word_id` of length `len`, transformed (section 8),
    /// and returns the number of bytes written.
    fn dictionary_word(&mut self, word_id: i64, len: usize) -> BrotliResult<usize> {
        if !(4..=24).contains(&len) {
            return Err(format_error("dictionary reference with an invalid length"));
        }
        let ndbits = u32::from(NDBITS[len]);
        let index = (word_id & ((1 << ndbits) - 1)) as usize;
        let transform_id = (word_id >> ndbits) as usize;
        let Some(&(prefix, transform, suffix)) = TRANSFORMS.get(transform_id) else {
            return Err(format_error(
                "dictionary reference with an invalid transform",
            ));
        };
        let offset = dictionary_offset(len) + index * len;
        let word = &dictionary::DICTIONARY[offset..offset + len];
        let mut buf: Vec<u8> = Vec::with_capacity(prefix.len() + len + suffix.len());
        buf.extend_from_slice(prefix);
        let word = match transform {
            Transform::OmitFirst(n) => &word[usize::from(n).min(len)..],
            Transform::OmitLast(n) => &word[..len - usize::from(n).min(len)],
            _ => word,
        };
        let start = buf.len();
        buf.extend_from_slice(word);
        match transform {
            Transform::FermentFirst if buf.len() > start => {
                ferment(&mut buf[start..]);
            }
            Transform::FermentAll => {
                let mut i = start;
                while i < buf.len() {
                    i += ferment(&mut buf[i..]);
                }
            }
            _ => {}
        }
        buf.extend_from_slice(suffix);
        self.reserve(buf.len())?;
        self.out.extend_from_slice(&buf);
        Ok(buf.len())
    }
}

/// Offset in the dictionary of the first word of length `len` (4..=24).
fn dictionary_offset(len: usize) -> usize {
    (4..len).map(|l| l << NDBITS[l]).sum()
}

/// Upper-cases the UTF-8 sequence at the start of `word` as RFC 7932 does; returns its
/// length in bytes.
fn ferment(word: &mut [u8]) -> usize {
    if word[0] < 192 {
        if word[0].is_ascii_lowercase() {
            word[0] ^= 32;
        }
        1
    } else if word[0] < 224 {
        if word.len() > 1 {
            word[1] ^= 32;
        }
        2
    } else {
        if word.len() > 2 {
            word[2] ^= 5;
        }
        3
    }
}

/// Splits an insert-and-copy symbol into insert code, copy code and whether the distance
/// is implicitly the last one (section 5).
fn split_command(command: u16) -> (usize, usize, bool) {
    let command = usize::from(command);
    let (insert_base, copy_base) = match command >> 6 {
        0 => (0, 0),
        1 => (0, 8),
        2 => (0, 0),
        3 => (0, 8),
        4 => (8, 0),
        5 => (8, 8),
        6 => (0, 16),
        7 => (16, 0),
        8 => (8, 16),
        9 => (16, 8),
        _ => (16, 16),
    };
    (
        insert_base + ((command >> 3) & 7),
        copy_base + (command & 7),
        command < 128,
    )
}

/// The literal context ID of section 7.1.
fn literal_context(mode: u8, p1: u8, p2: u8) -> usize {
    match mode {
        0 => usize::from(p1 & 0x3f),
        1 => usize::from(p1 >> 2),
        2 => usize::from(LUT0[usize::from(p1)] | LUT1[usize::from(p2)]),
        _ => usize::from((LUT2[usize::from(p1)] << 3) | LUT2[usize::from(p2)]),
    }
}

#[cfg(test)]
mod tests;
