//! RFC 1950 (Zlib) and RFC 1951 (DEFLATE) decompression with strict decompression-bomb
//! protection, plus fixed and dynamic Huffman Zlib compression helpers for test image encoding.

use std::sync::OnceLock;

use lumen_error::LumenError;

use crate::compress_error;

const MOD_ADLER: u32 = 65_521;
const MAX_CODE_BITS: usize = 15;
const ROOT_BITS: usize = 9;
const ROOT_SIZE: usize = 1 << ROOT_BITS;
const ROOT_MASK: usize = ROOT_SIZE - 1;
const SUBTABLE_FLAG: u32 = 0x8000_0000;

const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];

const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];

const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];

const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_buf: u64,
    bit_cnt: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    fn ensure_bits(&mut self, needed: u8) {
        while self.bit_cnt < needed && self.byte_pos < self.data.len() {
            self.bit_buf |= u64::from(self.data[self.byte_pos]) << self.bit_cnt;
            self.byte_pos += 1;
            self.bit_cnt += 8;
        }
    }

    fn read_bits(&mut self, n: u8) -> Result<u32, LumenError> {
        if n == 0 {
            return Ok(0);
        }
        self.ensure_bits(n);
        if self.bit_cnt < n {
            return Err(compress_error(
                "DEFLATE_TRUNCATED",
                "unexpected end of DEFLATE bit stream",
            ));
        }
        let mask = (1u64 << n) - 1;
        let val = (self.bit_buf & mask) as u32;
        self.bit_buf >>= n;
        self.bit_cnt -= n;
        Ok(val)
    }

    fn consume_bits(&mut self, n: u8) {
        self.bit_buf >>= n;
        self.bit_cnt -= n;
    }

    fn align_to_byte(&mut self) {
        let discard = self.bit_cnt % 8;
        self.bit_buf >>= discard;
        self.bit_cnt -= discard;
        let unread_whole_bytes = usize::from(self.bit_cnt / 8);
        self.byte_pos -= unread_whole_bytes;
        self.bit_buf = 0;
        self.bit_cnt = 0;
    }

    fn read_aligned_bytes(&mut self, count: usize) -> Result<&'a [u8], LumenError> {
        let Some(end) = self.byte_pos.checked_add(count) else {
            return Err(compress_error(
                "DEFLATE_TRUNCATED",
                "DEFLATE byte offset overflow",
            ));
        };
        let Some(slice) = self.data.get(self.byte_pos..end) else {
            return Err(compress_error(
                "DEFLATE_TRUNCATED",
                "unexpected end of stored DEFLATE block",
            ));
        };
        self.byte_pos = end;
        Ok(slice)
    }

    fn aligned_position(&mut self) -> usize {
        self.align_to_byte();
        self.byte_pos
    }
}

#[derive(Debug, Clone)]
struct HuffmanTree {
    root: [u32; ROOT_SIZE],
    subtable: Vec<u32>,
}

impl HuffmanTree {
    fn build(lengths: &[u8], allow_empty: bool) -> Result<Option<Self>, LumenError> {
        let mut bl_count = [0u32; MAX_CODE_BITS + 1];
        let mut non_zero = 0usize;
        let mut single_len = 0u8;
        for &len in lengths {
            if usize::from(len) > MAX_CODE_BITS {
                return Err(compress_error(
                    "DEFLATE_INVALID_HUFFMAN",
                    "DEFLATE Huffman code length exceeds 15 bits",
                ));
            }
            if len > 0 {
                bl_count[usize::from(len)] += 1;
                non_zero += 1;
                single_len = len;
            }
        }

        if non_zero == 0 {
            return if allow_empty {
                Ok(None)
            } else {
                Err(compress_error(
                    "DEFLATE_INVALID_HUFFMAN",
                    "DEFLATE Huffman tree has no symbols",
                ))
            };
        }

        let mut left = 1i32;
        for &cnt in &bl_count[1..=MAX_CODE_BITS] {
            left = (left << 1) - (cnt as i32);
            if left < 0 {
                return Err(compress_error(
                    "DEFLATE_INVALID_HUFFMAN",
                    "oversubscribed DEFLATE Huffman code lengths",
                ));
            }
        }
        if non_zero == 1 {
            if single_len != 1 {
                return Err(compress_error(
                    "DEFLATE_INVALID_HUFFMAN",
                    "single-symbol DEFLATE Huffman tree must have length 1",
                ));
            }
        } else if left != 0 {
            return Err(compress_error(
                "DEFLATE_INVALID_HUFFMAN",
                "incomplete DEFLATE Huffman code lengths",
            ));
        }

        let mut next_code = [0u32; MAX_CODE_BITS + 1];
        let mut code = 0u32;
        for bits in 1..=MAX_CODE_BITS {
            code = (code + bl_count[bits - 1]) << 1;
            next_code[bits] = code;
        }

        let mut codes = Vec::with_capacity(non_zero);
        let mut sub_max_len = [0u8; ROOT_SIZE];
        for (sym, &len) in lengths.iter().enumerate() {
            if len == 0 {
                continue;
            }
            let len_usize = usize::from(len);
            let msb_code = next_code[len_usize];
            next_code[len_usize] += 1;
            let rev = reverse_bits(msb_code, len);
            if len_usize > ROOT_BITS {
                let root_idx = (rev as usize) & ROOT_MASK;
                if len > sub_max_len[root_idx] {
                    sub_max_len[root_idx] = len;
                }
            }
            codes.push((sym as u16, len, rev));
        }

        let mut root = [0u32; ROOT_SIZE];
        let mut subtable = Vec::new();
        for (root_idx, &max_len) in sub_max_len.iter().enumerate() {
            if max_len > ROOT_BITS as u8 {
                let sub_bits = usize::from(max_len) - ROOT_BITS;
                let offset = subtable.len();
                subtable.resize(offset + (1usize << sub_bits), 0);
                root[root_idx] = SUBTABLE_FLAG | ((offset as u32) << 8) | (sub_bits as u32);
            }
        }

        for &(sym, len, rev) in &codes {
            let entry = (u32::from(sym) << 8) | u32::from(len);
            let len_usize = usize::from(len);
            if len_usize <= ROOT_BITS {
                let step = 1usize << len_usize;
                let mut idx = rev as usize;
                while idx < ROOT_SIZE {
                    root[idx] = entry;
                    idx += step;
                }
            } else {
                let root_idx = (rev as usize) & ROOT_MASK;
                let root_entry = root[root_idx];
                let sub_bits = (root_entry & 0xFF) as usize;
                let offset = ((root_entry & !SUBTABLE_FLAG) >> 8) as usize;
                let rem_len = len_usize - ROOT_BITS;
                let step = 1usize << rem_len;
                let sub_size = 1usize << sub_bits;
                let mut sub_idx = (rev as usize) >> ROOT_BITS;
                while sub_idx < sub_size {
                    subtable[offset + sub_idx] = entry;
                    sub_idx += step;
                }
            }
        }

        Ok(Some(Self { root, subtable }))
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, LumenError> {
        reader.ensure_bits(MAX_CODE_BITS as u8);
        let avail = reader.bit_cnt;
        if avail == 0 {
            return Err(compress_error(
                "DEFLATE_TRUNCATED",
                "unexpected end of DEFLATE Huffman stream",
            ));
        }

        let peek = (reader.bit_buf & 0x7FFF) as usize;
        let root_entry = self.root[peek & ROOT_MASK];
        if root_entry == 0 {
            return Err(compress_error(
                "DEFLATE_INVALID_HUFFMAN",
                "invalid DEFLATE Huffman prefix code",
            ));
        }

        if (root_entry & SUBTABLE_FLAG) == 0 {
            let len = (root_entry & 0xFF) as u8;
            if len > avail {
                return Err(compress_error(
                    "DEFLATE_TRUNCATED",
                    "truncated DEFLATE Huffman symbol",
                ));
            }
            reader.consume_bits(len);
            return Ok(((root_entry >> 8) & 0xFFFF) as u16);
        }

        if usize::from(avail) <= ROOT_BITS {
            return Err(compress_error(
                "DEFLATE_TRUNCATED",
                "truncated long DEFLATE Huffman symbol",
            ));
        }

        let sub_bits = (root_entry & 0xFF) as usize;
        let offset = ((root_entry & !SUBTABLE_FLAG) >> 8) as usize;
        let sub_mask = (1usize << sub_bits) - 1;
        let sub_entry = self.subtable[offset + ((peek >> ROOT_BITS) & sub_mask)];
        if sub_entry == 0 {
            return Err(compress_error(
                "DEFLATE_INVALID_HUFFMAN",
                "invalid DEFLATE extended Huffman code",
            ));
        }
        let len = (sub_entry & 0xFF) as u8;
        if len > avail {
            return Err(compress_error(
                "DEFLATE_TRUNCATED",
                "truncated DEFLATE extended Huffman symbol",
            ));
        }
        reader.consume_bits(len);
        Ok(((sub_entry >> 8) & 0xFFFF) as u16)
    }
}

#[derive(Debug, Clone)]
struct FixedTrees {
    lit: HuffmanTree,
    dist: HuffmanTree,
}

fn fixed_trees() -> &'static FixedTrees {
    static FIXED: OnceLock<FixedTrees> = OnceLock::new();
    FIXED.get_or_init(|| {
        let (lit_lengths, dist_lengths) = fixed_huffman_lengths();
        let lit = HuffmanTree::build(&lit_lengths, false)
            .ok()
            .flatten()
            .expect("fixed literal Huffman lengths are valid");
        let dist = HuffmanTree::build(&dist_lengths, false)
            .ok()
            .flatten()
            .expect("fixed distance Huffman lengths are valid");
        FixedTrees { lit, dist }
    })
}

fn fixed_huffman_lengths() -> ([u8; 288], [u8; 32]) {
    let mut lit = [0u8; 288];
    lit[..=143].fill(8);
    lit[144..=255].fill(9);
    lit[256..=279].fill(7);
    lit[280..=287].fill(8);
    let dist = [5u8; 32];
    (lit, dist)
}

/// Decompresses a Zlib (RFC 1950) stream containing RFC 1951 DEFLATE blocks
/// (`stored`, `fixed Huffman`, `dynamic Huffman`), enforcing `max_decompressed_bytes`
/// before every output insertion to prevent decompression bombs.
pub fn decompress_zlib(zlib: &[u8], max_decompressed_bytes: usize) -> Result<Vec<u8>, LumenError> {
    decompress_zlib_with(zlib, max_decompressed_bytes, decompress_deflate_raw)
}

/// Decompresses a zlib stream that should hold `expected_bytes`, and never more. The output is
/// allocated once at that size, or less when the stream is too short to fill it, instead of
/// growing: growing takes up to three times the memory for a moment.
pub fn decompress_zlib_sized(zlib: &[u8], expected_bytes: usize) -> Result<Vec<u8>, LumenError> {
    decompress_zlib_with(zlib, expected_bytes, |deflate_bytes, max| {
        // A bit pair codes at most a 258-byte match, so DEFLATE expands at most 1032 times.
        let capacity = deflate_bytes.len().saturating_mul(1032).min(max);
        decompress_deflate_into(deflate_bytes, max, Vec::with_capacity(capacity))
    })
}

fn decompress_zlib_with(
    zlib: &[u8],
    max_decompressed_bytes: usize,
    inflate: impl FnOnce(&[u8], usize) -> Result<Vec<u8>, LumenError>,
) -> Result<Vec<u8>, LumenError> {
    if zlib.len() < 6 {
        return Err(compress_error("ZLIB_TRUNCATED", "zlib stream is truncated"));
    }

    let cmf = zlib[0];
    let flg = zlib[1];
    if (cmf & 0x0F) != 8 {
        return Err(compress_error(
            "ZLIB_UNSUPPORTED_METHOD",
            format!("unsupported zlib compression method {}", cmf & 0x0F),
        ));
    }
    if (cmf >> 4) > 7 {
        return Err(compress_error(
            "ZLIB_INVALID_WINDOW",
            format!("invalid zlib window size info {}", cmf >> 4),
        ));
    }
    if !(u16::from(cmf) * 256 + u16::from(flg)).is_multiple_of(31) {
        return Err(compress_error(
            "ZLIB_BAD_HEADER",
            "zlib header FCHECK modulo-31 check failed",
        ));
    }
    if (flg & 0x20) != 0 {
        return Err(compress_error(
            "ZLIB_UNSUPPORTED_DICT",
            "zlib preset dictionary (FDICT) is not supported",
        ));
    }

    let trailer_pos = zlib.len() - 4;
    let deflate_bytes = &zlib[2..trailer_pos];
    let out = inflate(deflate_bytes, max_decompressed_bytes)?;

    let expected_adler = u32::from_be_bytes([
        zlib[trailer_pos],
        zlib[trailer_pos + 1],
        zlib[trailer_pos + 2],
        zlib[trailer_pos + 3],
    ]);
    let actual_adler = adler32(&out);
    if actual_adler != expected_adler {
        return Err(compress_error(
            "ZLIB_BAD_ADLER32",
            format!(
                "zlib Adler-32 mismatch: expected 0x{expected_adler:08x}, got 0x{actual_adler:08x}"
            ),
        ));
    }

    Ok(out)
}

/// Decompresses a raw RFC 1951 DEFLATE stream (`stored`, `fixed Huffman`, `dynamic Huffman`),
/// enforcing `max_decompressed_bytes` before every output insertion to prevent decompression bombs.
pub fn decompress_deflate_raw(
    deflate_bytes: &[u8],
    max_decompressed_bytes: usize,
) -> Result<Vec<u8>, LumenError> {
    let initial_cap = deflate_bytes
        .len()
        .saturating_mul(2)
        .min(max_decompressed_bytes)
        .min(256 * 1024);
    decompress_deflate_into(
        deflate_bytes,
        max_decompressed_bytes,
        Vec::with_capacity(initial_cap),
    )
}

/// Outcome of decoding one DEFLATE stream inside an HTTP `gzip` member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeflateStreamOutcome {
    /// Reached a final (`BFINAL=1`) DEFLATE block after consuming `consumed` bytes.
    Finished { data: Vec<u8>, consumed: usize },
    /// Reached exact EOF immediately after a `Z_SYNC_FLUSH` empty stored block
    /// (`00 00 FF FF`), as emitted by some CDNs that omit the final empty block and
    /// gzip trailer.
    SyncFlushEof { data: Vec<u8> },
}

/// Decompresses a DEFLATE stream inside a gzip member, returning the exact byte
/// position after `BFINAL=1` (so the caller can validate the 8-byte gzip trailer
/// and any concatenated gzip members) or `SyncFlushEof` when the stream ends
/// cleanly on a `Z_SYNC_FLUSH` boundary at exact EOF.
pub fn decompress_deflate_gzip_stream(
    deflate_bytes: &[u8],
    max_decompressed_bytes: usize,
) -> Result<DeflateStreamOutcome, LumenError> {
    let initial_cap = deflate_bytes
        .len()
        .saturating_mul(2)
        .min(max_decompressed_bytes)
        .min(64 * 1024);
    let mut out = Vec::with_capacity(initial_cap);
    let mut reader = BitReader::new(deflate_bytes);

    loop {
        let is_final = reader.read_bits(1)? == 1;
        let btype = reader.read_bits(2)?;

        let mut is_empty_stored = false;
        match btype {
            0 => {
                let block_len = decode_stored_block(&mut reader, &mut out, max_decompressed_bytes)?;
                is_empty_stored = block_len == 0;
            }
            1 => {
                let fixed = fixed_trees();
                decode_huffman_block(
                    &mut reader,
                    &fixed.lit,
                    Some(&fixed.dist),
                    &mut out,
                    max_decompressed_bytes,
                )?;
            }
            2 => {
                let (lit_tree, dist_tree) = read_dynamic_trees(&mut reader)?;
                decode_huffman_block(
                    &mut reader,
                    &lit_tree,
                    dist_tree.as_ref(),
                    &mut out,
                    max_decompressed_bytes,
                )?;
            }
            _ => {
                return Err(compress_error(
                    "DEFLATE_INVALID_BTYPE",
                    format!("invalid DEFLATE block type {btype}"),
                ));
            }
        }

        if is_final {
            return Ok(DeflateStreamOutcome::Finished {
                data: out,
                consumed: reader.aligned_position(),
            });
        }

        if is_empty_stored && reader.aligned_position() == deflate_bytes.len() {
            return Ok(DeflateStreamOutcome::SyncFlushEof { data: out });
        }
    }
}

/// Decompresses into `out`, which starts empty.
fn decompress_deflate_into(
    deflate_bytes: &[u8],
    max_decompressed_bytes: usize,
    mut out: Vec<u8>,
) -> Result<Vec<u8>, LumenError> {
    let mut reader = BitReader::new(deflate_bytes);

    loop {
        let is_final = reader.read_bits(1)? == 1;
        let btype = reader.read_bits(2)?;

        match btype {
            0 => {
                decode_stored_block(&mut reader, &mut out, max_decompressed_bytes)?;
            }
            1 => {
                let fixed = fixed_trees();
                decode_huffman_block(
                    &mut reader,
                    &fixed.lit,
                    Some(&fixed.dist),
                    &mut out,
                    max_decompressed_bytes,
                )?;
            }
            2 => {
                let (lit_tree, dist_tree) = read_dynamic_trees(&mut reader)?;
                decode_huffman_block(
                    &mut reader,
                    &lit_tree,
                    dist_tree.as_ref(),
                    &mut out,
                    max_decompressed_bytes,
                )?;
            }
            _ => {
                return Err(compress_error(
                    "DEFLATE_INVALID_BTYPE",
                    format!("invalid DEFLATE block type {btype}"),
                ));
            }
        }

        if is_final {
            break;
        }
    }

    if reader.aligned_position() != deflate_bytes.len() {
        return Err(compress_error(
            "DEFLATE_TRAILING_DATA",
            "unexpected trailing bytes after final DEFLATE block",
        ));
    }

    Ok(out)
}

fn decode_stored_block(
    reader: &mut BitReader<'_>,
    out: &mut Vec<u8>,
    max_decompressed_bytes: usize,
) -> Result<usize, LumenError> {
    reader.align_to_byte();
    let header = reader.read_aligned_bytes(4)?;
    let len = u16::from_le_bytes([header[0], header[1]]);
    let nlen = u16::from_le_bytes([header[2], header[3]]);
    if len != !nlen {
        return Err(compress_error(
            "DEFLATE_BAD_STORED_LEN",
            "stored DEFLATE block LEN/NLEN mismatch",
        ));
    }
    let block_len = usize::from(len);
    if out.len().saturating_add(block_len) > max_decompressed_bytes {
        return Err(compress_error(
            "DEFLATE_BOMB_GUARD",
            format!(
                "decompressed stored DEFLATE block ({} bytes) exceeds limit ({max_decompressed_bytes} bytes)",
                out.len().saturating_add(block_len)
            ),
        ));
    }
    let payload = reader.read_aligned_bytes(block_len)?;
    out.extend_from_slice(payload);
    Ok(block_len)
}

fn read_dynamic_trees(
    reader: &mut BitReader<'_>,
) -> Result<(HuffmanTree, Option<HuffmanTree>), LumenError> {
    let hlit = reader.read_bits(5)? as usize;
    if hlit > 29 {
        return Err(compress_error(
            "DEFLATE_INVALID_HEADER",
            format!("DEFLATE HLIT out of range: {}", hlit + 257),
        ));
    }
    let nlit = hlit + 257;
    let ndist = (reader.read_bits(5)? as usize) + 1;
    let hclen = (reader.read_bits(4)? as usize) + 4;

    let mut cl_lengths = [0u8; 19];
    for &idx in &CODE_LENGTH_ORDER[..hclen] {
        cl_lengths[idx] = reader.read_bits(3)? as u8;
    }

    let cl_tree = HuffmanTree::build(&cl_lengths, false)?.ok_or_else(|| {
        compress_error(
            "DEFLATE_INVALID_HUFFMAN",
            "missing DEFLATE code length Huffman tree",
        )
    })?;

    let total_codes = nlit + ndist;
    let mut lengths = Vec::with_capacity(total_codes);
    while lengths.len() < total_codes {
        let sym = cl_tree.decode(reader)?;
        match sym {
            0..=15 => lengths.push(sym as u8),
            16 => {
                let Some(&prev) = lengths.last() else {
                    return Err(compress_error(
                        "DEFLATE_INVALID_RLE",
                        "DEFLATE code length repeat 16 with no preceding length",
                    ));
                };
                let repeat = 3 + (reader.read_bits(2)? as usize);
                if lengths.len() + repeat > total_codes {
                    return Err(compress_error(
                        "DEFLATE_INVALID_RLE",
                        "DEFLATE code length repeat 16 overflows table",
                    ));
                }
                lengths.resize(lengths.len() + repeat, prev);
            }
            17 => {
                let repeat = 3 + (reader.read_bits(3)? as usize);
                if lengths.len() + repeat > total_codes {
                    return Err(compress_error(
                        "DEFLATE_INVALID_RLE",
                        "DEFLATE code length repeat 17 overflows table",
                    ));
                }
                lengths.resize(lengths.len() + repeat, 0);
            }
            18 => {
                let repeat = 11 + (reader.read_bits(7)? as usize);
                if lengths.len() + repeat > total_codes {
                    return Err(compress_error(
                        "DEFLATE_INVALID_RLE",
                        "DEFLATE code length repeat 18 overflows table",
                    ));
                }
                lengths.resize(lengths.len() + repeat, 0);
            }
            other => {
                return Err(compress_error(
                    "DEFLATE_INVALID_RLE",
                    format!("unexpected DEFLATE code length symbol {other}"),
                ));
            }
        }
    }

    let (lit_lengths, dist_lengths) = lengths.split_at(nlit);
    if lit_lengths[256] == 0 {
        return Err(compress_error(
            "DEFLATE_INVALID_HUFFMAN",
            "DEFLATE dynamic literal tree missing end-of-block symbol 256",
        ));
    }

    let lit_tree = HuffmanTree::build(lit_lengths, false)?.ok_or_else(|| {
        compress_error(
            "DEFLATE_INVALID_HUFFMAN",
            "empty DEFLATE literal/length tree",
        )
    })?;
    let dist_tree = HuffmanTree::build(dist_lengths, true)?;
    Ok((lit_tree, dist_tree))
}

fn decode_huffman_block(
    reader: &mut BitReader<'_>,
    lit_tree: &HuffmanTree,
    dist_tree: Option<&HuffmanTree>,
    out: &mut Vec<u8>,
    max_decompressed_bytes: usize,
) -> Result<(), LumenError> {
    loop {
        let sym = lit_tree.decode(reader)?;
        if sym < 256 {
            if out.len() >= max_decompressed_bytes {
                return Err(compress_error(
                    "DEFLATE_BOMB_GUARD",
                    format!(
                        "decompressed DEFLATE output exceeds limit ({max_decompressed_bytes} bytes)"
                    ),
                ));
            }
            out.push(sym as u8);
        } else if sym == 256 {
            break;
        } else {
            let len_idx = usize::from(sym - 257);
            if len_idx >= LENGTH_BASE.len() {
                return Err(compress_error(
                    "DEFLATE_INVALID_SYMBOL",
                    format!("invalid DEFLATE length symbol {sym}"),
                ));
            }
            let extra_len = reader.read_bits(LENGTH_EXTRA[len_idx])? as usize;
            let copy_len = usize::from(LENGTH_BASE[len_idx]) + extra_len;

            let Some(dist_tree) = dist_tree else {
                return Err(compress_error(
                    "DEFLATE_INVALID_DISTANCE",
                    "DEFLATE back-reference encountered without distance codes",
                ));
            };
            let dist_sym = usize::from(dist_tree.decode(reader)?);
            if dist_sym >= DIST_BASE.len() {
                return Err(compress_error(
                    "DEFLATE_INVALID_DISTANCE",
                    format!("invalid DEFLATE distance symbol {dist_sym}"),
                ));
            }
            let extra_dist = reader.read_bits(DIST_EXTRA[dist_sym])? as usize;
            let distance = usize::from(DIST_BASE[dist_sym]) + extra_dist;
            if distance == 0 || distance > out.len() || distance > 32_768 {
                return Err(compress_error(
                    "DEFLATE_INVALID_DISTANCE",
                    format!(
                        "invalid DEFLATE back-reference distance {distance} at output size {}",
                        out.len()
                    ),
                ));
            }
            if out.len().saturating_add(copy_len) > max_decompressed_bytes {
                return Err(compress_error(
                    "DEFLATE_BOMB_GUARD",
                    format!(
                        "decompressed DEFLATE match ({copy_len} bytes) exceeds limit ({max_decompressed_bytes} bytes)"
                    ),
                ));
            }

            out.reserve(copy_len);
            if distance == 1 {
                let b = out[out.len() - 1];
                out.resize(out.len() + copy_len, b);
            } else if distance >= copy_len {
                let start = out.len() - distance;
                out.extend_from_within(start..start + copy_len);
            } else {
                for _ in 0..copy_len {
                    let b = out[out.len() - distance];
                    out.push(b);
                }
            }
        }
    }
    Ok(())
}

pub fn adler32(data: &[u8]) -> u32 {
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for chunk in data.chunks(5552) {
        for &b in chunk {
            s1 += u32::from(b);
            s2 += s1;
        }
        s1 %= MOD_ADLER;
        s2 %= MOD_ADLER;
    }
    (s2 << 16) | s1
}

#[inline]
const fn reverse_bits(mut code: u32, len: u8) -> u16 {
    let mut rev = 0u32;
    let mut i = 0;
    while i < len {
        rev = (rev << 1) | (code & 1);
        code >>= 1;
        i += 1;
    }
    rev as u16
}

// ---------------------------------------------------------------------------
// Zlib / DEFLATE compression helpers (fixed & dynamic Huffman) for test PNGs
// ---------------------------------------------------------------------------

struct BitWriter {
    out: Vec<u8>,
    bit_buf: u64,
    bit_cnt: u8,
}

impl BitWriter {
    fn new(capacity: usize) -> Self {
        Self {
            out: Vec::with_capacity(capacity),
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    fn write_bits_lsb(&mut self, value: u32, bits: u8) {
        if bits == 0 {
            return;
        }
        let mask = (1u64 << bits) - 1;
        self.bit_buf |= (u64::from(value) & mask) << self.bit_cnt;
        self.bit_cnt += bits;
        while self.bit_cnt >= 8 {
            self.out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bit_cnt -= 8;
        }
    }

    fn write_huffman_msb(&mut self, msb_code: u16, len: u8) {
        let rev = reverse_bits(u32::from(msb_code), len);
        self.write_bits_lsb(u32::from(rev), len);
    }

    fn finish_byte(&mut self) {
        if self.bit_cnt > 0 {
            self.out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf = 0;
            self.bit_cnt = 0;
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum LzToken {
    Literal(u8),
    Match { len: u16, dist: u16 },
}

fn tokenize_lz77(input: &[u8]) -> Vec<LzToken> {
    const HASH_BITS: usize = 12;
    const HASH_SIZE: usize = 1 << HASH_BITS;
    const MAX_CHAIN: usize = 16;

    let mut tokens = Vec::with_capacity(input.len() / 2 + 16);
    if input.len() < 3 {
        for &b in input {
            tokens.push(LzToken::Literal(b));
        }
        return tokens;
    }

    let mut head = vec![-1i32; HASH_SIZE];
    let mut prev = vec![-1i32; input.len()];
    let mut pos = 0usize;

    let hash3 = |s: &[u8]| -> usize {
        let h = (usize::from(s[0]) << 8) ^ (usize::from(s[1]) << 4) ^ usize::from(s[2]);
        h & (HASH_SIZE - 1)
    };

    while pos < input.len() {
        if pos + 3 <= input.len() {
            let h = hash3(&input[pos..]);
            let mut candidate = head[h];
            prev[pos] = candidate;
            head[h] = pos as i32;

            let mut best_len = 0usize;
            let mut best_dist = 0usize;
            let max_len = (input.len() - pos).min(258);
            let min_pos = pos.saturating_sub(32_768);

            let mut steps = 0usize;
            while candidate >= 0 && (candidate as usize) >= min_pos && steps < MAX_CHAIN {
                let cpos = candidate as usize;
                let dist = pos - cpos;
                if (1..=32_768).contains(&dist) && input[cpos] == input[pos] {
                    let mut mlen = 1usize;
                    while mlen < max_len && input[cpos + mlen] == input[pos + mlen] {
                        mlen += 1;
                    }
                    if mlen >= 3 && mlen > best_len {
                        best_len = mlen;
                        best_dist = dist;
                        if best_len == max_len {
                            break;
                        }
                    }
                }
                candidate = prev[cpos];
                steps += 1;
            }

            if best_len >= 3 {
                tokens.push(LzToken::Match {
                    len: best_len as u16,
                    dist: best_dist as u16,
                });
                let end = pos + best_len;
                pos += 1;
                while pos < end {
                    if pos + 3 <= input.len() {
                        let ch = hash3(&input[pos..]);
                        prev[pos] = head[ch];
                        head[ch] = pos as i32;
                    }
                    pos += 1;
                }
                continue;
            }
        }
        tokens.push(LzToken::Literal(input[pos]));
        pos += 1;
    }

    tokens
}

fn encode_length(len: u16) -> (usize, u8, u32) {
    for i in (0..LENGTH_BASE.len()).rev() {
        if len >= LENGTH_BASE[i] {
            return (257 + i, LENGTH_EXTRA[i], u32::from(len - LENGTH_BASE[i]));
        }
    }
    (257, 0, 0)
}

fn encode_distance(dist: u16) -> (usize, u8, u32) {
    for i in (0..DIST_BASE.len()).rev() {
        if dist >= DIST_BASE[i] {
            return (i, DIST_EXTRA[i], u32::from(dist - DIST_BASE[i]));
        }
    }
    (0, 0, 0)
}

fn canonical_codes_from_lengths(lengths: &[u8]) -> Vec<u16> {
    let max_len = lengths.iter().copied().max().unwrap_or(0) as usize;
    let mut bl_count = vec![0u32; max_len + 1];
    for &len in lengths {
        if len > 0 {
            bl_count[usize::from(len)] += 1;
        }
    }
    let mut next_code = vec![0u32; max_len + 1];
    let mut code = 0u32;
    for bits in 1..=max_len {
        code = (code + bl_count[bits - 1]) << 1;
        next_code[bits] = code;
    }
    lengths
        .iter()
        .map(|&len| {
            if len == 0 {
                0
            } else {
                let c = next_code[usize::from(len)];
                next_code[usize::from(len)] += 1;
                c as u16
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
enum PackageNode {
    Leaf(usize),
    Pair(usize, usize),
}

fn build_limited_code_lengths(freqs: &[u64], max_bits: usize) -> Vec<u8> {
    let mut lengths = vec![0u8; freqs.len()];
    let mut active: Vec<(u64, usize)> = freqs
        .iter()
        .enumerate()
        .filter(|(_, &f)| f > 0)
        .map(|(sym, &f)| (f, sym))
        .collect();

    if active.is_empty() {
        return lengths;
    }
    if active.len() == 1 {
        lengths[active[0].1] = 1;
        return lengths;
    }

    active.sort_unstable();
    let n = active.len();

    let mut nodes = Vec::with_capacity(n * max_bits);
    let mut leaves = Vec::with_capacity(n);
    for &(freq, sym) in &active {
        let idx = nodes.len();
        nodes.push(PackageNode::Leaf(sym));
        leaves.push((freq, idx));
    }

    let mut prev_packages: Vec<(u64, usize)> = Vec::new();
    let mut current = Vec::with_capacity(n * 2);

    for level in 0..max_bits {
        current.clear();
        let mut li = 0usize;
        let mut pi = 0usize;
        while li < leaves.len() && pi < prev_packages.len() {
            if leaves[li].0 <= prev_packages[pi].0 {
                current.push(leaves[li]);
                li += 1;
            } else {
                current.push(prev_packages[pi]);
                pi += 1;
            }
        }
        current.extend_from_slice(&leaves[li..]);
        current.extend_from_slice(&prev_packages[pi..]);

        if level + 1 == max_bits {
            break;
        }

        prev_packages.clear();
        for pair in current.as_chunks::<2>().0 {
            let idx = nodes.len();
            nodes.push(PackageNode::Pair(pair[0].1, pair[1].1));
            prev_packages.push((pair[0].0.saturating_add(pair[1].0), idx));
        }
    }

    let take_count = (2 * n - 2).min(current.len());
    let mut stack = Vec::with_capacity(n * 2);
    for &(_, node_idx) in &current[..take_count] {
        stack.push(node_idx);
        while let Some(idx) = stack.pop() {
            match nodes[idx] {
                PackageNode::Leaf(sym) => lengths[sym] += 1,
                PackageNode::Pair(a, b) => {
                    stack.push(a);
                    stack.push(b);
                }
            }
        }
    }

    lengths
}

/// Compresses `data` into a raw RFC 1951 DEFLATE stream using fixed Huffman (`BTYPE=01`).
pub fn compress_raw_deflate_fixed(data: &[u8]) -> Vec<u8> {
    let mut bw = BitWriter::new(data.len() + 32);
    write_fixed_deflate_payload(&mut bw, data);
    bw.out
}

/// Compresses `data` into a valid Zlib stream using a fixed Huffman DEFLATE block (`BTYPE=01`).
pub fn compress_zlib_fixed_huffman(data: &[u8]) -> Vec<u8> {
    let mut bw = BitWriter::new(data.len() + 38);
    bw.out.push(0x78);
    bw.out.push(0x9C);
    write_fixed_deflate_payload(&mut bw, data);
    bw.out.extend_from_slice(&adler32(data).to_be_bytes());
    bw.out
}

fn write_fixed_deflate_payload(bw: &mut BitWriter, data: &[u8]) {
    let (lit_lengths, dist_lengths) = fixed_huffman_lengths();
    let lit_codes = canonical_codes_from_lengths(&lit_lengths);
    let dist_codes = canonical_codes_from_lengths(&dist_lengths);
    let tokens = tokenize_lz77(data);

    bw.write_bits_lsb(1, 1); // BFINAL = 1
    bw.write_bits_lsb(1, 2); // BTYPE = 01 (fixed Huffman)

    for token in tokens {
        match token {
            LzToken::Literal(b) => {
                let idx = usize::from(b);
                bw.write_huffman_msb(lit_codes[idx], lit_lengths[idx]);
            }
            LzToken::Match { len, dist } => {
                let (lsym, lextra_bits, lextra_val) = encode_length(len);
                bw.write_huffman_msb(lit_codes[lsym], lit_lengths[lsym]);
                bw.write_bits_lsb(lextra_val, lextra_bits);

                let (dsym, dextra_bits, dextra_val) = encode_distance(dist);
                bw.write_huffman_msb(dist_codes[dsym], dist_lengths[dsym]);
                bw.write_bits_lsb(dextra_val, dextra_bits);
            }
        }
    }

    bw.write_huffman_msb(lit_codes[256], lit_lengths[256]);
    bw.finish_byte();
}

/// Compresses `data` into a valid Zlib stream using a dynamic Huffman DEFLATE block (`BTYPE=10`).
pub fn compress_zlib_dynamic_huffman(data: &[u8]) -> Vec<u8> {
    let tokens = tokenize_lz77(data);

    let mut lit_freqs = [0u64; 286];
    let mut dist_freqs = [0u64; 30];
    lit_freqs[256] = 1;

    for &token in &tokens {
        match token {
            LzToken::Literal(b) => lit_freqs[usize::from(b)] += 1,
            LzToken::Match { len, dist } => {
                let (lsym, _, _) = encode_length(len);
                let (dsym, _, _) = encode_distance(dist);
                lit_freqs[lsym] += 1;
                dist_freqs[dsym] += 1;
            }
        }
    }

    let lit_lengths = build_limited_code_lengths(&lit_freqs, MAX_CODE_BITS);
    let dist_lengths = build_limited_code_lengths(&dist_freqs, MAX_CODE_BITS);
    let lit_codes = canonical_codes_from_lengths(&lit_lengths);
    let dist_codes = canonical_codes_from_lengths(&dist_lengths);

    let mut nlit = 286usize;
    while nlit > 257 && lit_lengths[nlit - 1] == 0 {
        nlit -= 1;
    }
    let mut ndist = 30usize;
    while ndist > 1 && dist_lengths[ndist - 1] == 0 {
        ndist -= 1;
    }

    let mut combined_lengths = Vec::with_capacity(nlit + ndist);
    combined_lengths.extend_from_slice(&lit_lengths[..nlit]);
    combined_lengths.extend_from_slice(&dist_lengths[..ndist]);

    let mut rle_items: Vec<(u8, u8, u8)> = Vec::with_capacity(combined_lengths.len());
    let mut cl_freqs = [0u64; 19];
    let mut i = 0usize;
    while i < combined_lengths.len() {
        let val = combined_lengths[i];
        let mut run = 1usize;
        while i + run < combined_lengths.len() && combined_lengths[i + run] == val {
            run += 1;
        }
        if val == 0 {
            let mut rem = run;
            while rem >= 3 {
                if rem >= 11 {
                    let take = rem.min(138);
                    rle_items.push((18, 7, (take - 11) as u8));
                    cl_freqs[18] += 1;
                    rem -= take;
                } else {
                    let take = rem.min(10);
                    rle_items.push((17, 3, (take - 3) as u8));
                    cl_freqs[17] += 1;
                    rem -= take;
                }
            }
            for _ in 0..rem {
                rle_items.push((0, 0, 0));
                cl_freqs[0] += 1;
            }
        } else {
            rle_items.push((val, 0, 0));
            cl_freqs[usize::from(val)] += 1;
            let mut rem = run - 1;
            while rem >= 3 {
                let take = rem.min(6);
                rle_items.push((16, 2, (take - 3) as u8));
                cl_freqs[16] += 1;
                rem -= take;
            }
            for _ in 0..rem {
                rle_items.push((val, 0, 0));
                cl_freqs[usize::from(val)] += 1;
            }
        }
        i += run;
    }

    let cl_lengths = build_limited_code_lengths(&cl_freqs, 7);
    let cl_codes = canonical_codes_from_lengths(&cl_lengths);

    let mut hclen = 19usize;
    while hclen > 4 && cl_lengths[CODE_LENGTH_ORDER[hclen - 1]] == 0 {
        hclen -= 1;
    }

    let mut bw = BitWriter::new(data.len() + 128);
    bw.out.push(0x78);
    bw.out.push(0x9C);
    bw.write_bits_lsb(1, 1); // BFINAL = 1
    bw.write_bits_lsb(2, 2); // BTYPE = 10 (dynamic Huffman)
    bw.write_bits_lsb((nlit - 257) as u32, 5);
    bw.write_bits_lsb((ndist - 1) as u32, 5);
    bw.write_bits_lsb((hclen - 4) as u32, 4);

    for &idx in &CODE_LENGTH_ORDER[..hclen] {
        bw.write_bits_lsb(u32::from(cl_lengths[idx]), 3);
    }

    for &(sym, extra_bits, extra_val) in &rle_items {
        let idx = usize::from(sym);
        bw.write_huffman_msb(cl_codes[idx], cl_lengths[idx]);
        if extra_bits > 0 {
            bw.write_bits_lsb(u32::from(extra_val), extra_bits);
        }
    }

    for token in tokens {
        match token {
            LzToken::Literal(b) => {
                let idx = usize::from(b);
                bw.write_huffman_msb(lit_codes[idx], lit_lengths[idx]);
            }
            LzToken::Match { len, dist } => {
                let (lsym, lextra_bits, lextra_val) = encode_length(len);
                bw.write_huffman_msb(lit_codes[lsym], lit_lengths[lsym]);
                bw.write_bits_lsb(lextra_val, lextra_bits);

                let (dsym, dextra_bits, dextra_val) = encode_distance(dist);
                bw.write_huffman_msb(dist_codes[dsym], dist_lengths[dsym]);
                bw.write_bits_lsb(dextra_val, dextra_bits);
            }
        }
    }

    bw.write_huffman_msb(lit_codes[256], lit_lengths[256]);
    bw.finish_byte();
    bw.out.extend_from_slice(&adler32(data).to_be_bytes());
    bw.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_error::{ErrorTier, ScopedThreadLogDir, Subsystem};

    fn wrap_zlib_stored_single(data: &[u8]) -> Vec<u8> {
        assert!(data.len() <= 65_535);
        let mut zlib = Vec::with_capacity(2 + 5 + data.len() + 4);
        zlib.push(0x78);
        zlib.push(0x01);
        zlib.push(0x01); // BFINAL=1, BTYPE=00
        let len = data.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(data);
        zlib.extend_from_slice(&adler32(data).to_be_bytes());
        zlib
    }

    #[test]
    fn roundtrip_stored_fixed_and_dynamic_deflate() {
        let mut payload = Vec::new();
        for i in 0..4096u32 {
            payload.push(((i * 7 + (i >> 3)) & 0xFF) as u8);
            if i % 19 == 0 {
                payload.extend_from_slice(b"LUMEN_REPEAT_SEGMENT_1234567890_");
            }
        }

        let stored = wrap_zlib_stored_single(&payload);
        assert_eq!(
            decompress_zlib(&stored, payload.len()).expect("stored zlib"),
            payload
        );

        let fixed = compress_zlib_fixed_huffman(&payload);
        assert_eq!(
            decompress_zlib(&fixed, payload.len()).expect("fixed zlib"),
            payload
        );

        let dynamic = compress_zlib_dynamic_huffman(&payload);
        assert_eq!(
            decompress_zlib(&dynamic, payload.len()).expect("dynamic zlib"),
            payload
        );
    }

    #[test]
    fn decompression_bomb_is_stopped_immediately_without_full_allocation() {
        let _log_scope = ScopedThreadLogDir::new_temp("deflate_bomb");
        let bomb_payload = vec![0xAA; 256 * 1024];
        let compressed = compress_zlib_dynamic_huffman(&bomb_payload);
        assert!(compressed.len() < 2048);

        let err = decompress_zlib(&compressed, 1024).expect_err("must reject decompression bomb");
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Compress);
        assert_eq!(err.code, "DEFLATE_BOMB_GUARD");

        let log_content = std::fs::read_to_string(_log_scope.path().join("medium.jsonl"))
            .expect("medium.jsonl must exist");
        assert!(log_content.contains("DEFLATE_BOMB_GUARD"));
    }

    #[test]
    fn rejects_invalid_zlib_headers_fdict_adler_and_huffman() {
        let _log_scope = ScopedThreadLogDir::new_temp("deflate_invalid");

        // Bad FCHECK
        assert_eq!(
            decompress_zlib(&[0x78, 0x00, 0x01, 0, 0, 0xFF, 0xFF, 0, 0, 0, 1], 64)
                .unwrap_err()
                .code,
            "ZLIB_BAD_HEADER"
        );

        // FDICT set (0x78 0xBB -> (0x78*256 + 0xBB) = 30907, 30907 % 31 == 0)
        assert_eq!(
            decompress_zlib(&[0x78, 0xBB, 0, 0, 0, 0, 0, 0, 0, 1], 64)
                .unwrap_err()
                .code,
            "ZLIB_UNSUPPORTED_DICT"
        );

        // Bad Adler-32
        let mut stored = wrap_zlib_stored_single(b"hello");
        let last = stored.len() - 1;
        stored[last] ^= 0x01;
        assert_eq!(
            decompress_zlib(&stored, 64).unwrap_err().code,
            "ZLIB_BAD_ADLER32"
        );

        // Invalid BTYPE = 3 (BFINAL=1, BTYPE=11 -> 0b0000_0111 = 0x07)
        let bad_btype = [0x78, 0x01, 0x07, 0, 0, 0, 1];
        assert_eq!(
            decompress_zlib(&bad_btype, 64).unwrap_err().code,
            "DEFLATE_INVALID_BTYPE"
        );

        // Truncated stream
        assert_eq!(
            decompress_zlib(&[0x78, 0x9C], 64).unwrap_err().code,
            "ZLIB_TRUNCATED"
        );

        // Corrupt dynamic Huffman header (oversubscribed code lengths)
        // BFINAL=1, BTYPE=10 (0b101 = 5), HLIT=0 (5 bits), HDIST=0 (5 bits), HCLEN=0 (4 bits -> 4 codes)
        // Followed by 4x 3-bit code lengths = 1,1,1,1 (4 codes of length 1 -> oversubscribed!)
        let mut bw = BitWriter::new(16);
        bw.out.push(0x78);
        bw.out.push(0x9C);
        bw.write_bits_lsb(1, 1);
        bw.write_bits_lsb(2, 2);
        bw.write_bits_lsb(0, 5);
        bw.write_bits_lsb(0, 5);
        bw.write_bits_lsb(0, 4);
        bw.write_bits_lsb(1, 3);
        bw.write_bits_lsb(1, 3);
        bw.write_bits_lsb(1, 3);
        bw.write_bits_lsb(1, 3);
        bw.finish_byte();
        bw.out.extend_from_slice(&[0, 0, 0, 1]);
        assert_eq!(
            decompress_zlib(&bw.out, 64).unwrap_err().code,
            "DEFLATE_INVALID_HUFFMAN"
        );
    }

    #[test]
    fn dynamic_huffman_handles_empty_and_single_byte_inputs() {
        for sample in [b"".as_slice(), b"A".as_slice(), b"AB".as_slice()] {
            let compressed = compress_zlib_dynamic_huffman(sample);
            let out = decompress_zlib(&compressed, 1024).expect("decode dynamic small");
            assert_eq!(out, sample);
        }
    }

    #[test]
    fn gzip_deflate_stream_reports_consumed_and_handles_sync_flush_eof() {
        // Non-final stored block ("hello") + Z_SYNC_FLUSH empty stored block (00 00 FF FF).
        let mut sync_stream = Vec::new();
        sync_stream.push(0x00);
        sync_stream.extend_from_slice(&5u16.to_le_bytes());
        sync_stream.extend_from_slice(&(!5u16).to_le_bytes());
        sync_stream.extend_from_slice(b"hello");
        sync_stream.push(0x00);
        sync_stream.extend_from_slice(&[0x00, 0x00, 0xFF, 0xFF]);

        let outcome = decompress_deflate_gzip_stream(&sync_stream, 64).expect("sync flush eof");
        assert_eq!(
            outcome,
            DeflateStreamOutcome::SyncFlushEof {
                data: b"hello".to_vec()
            }
        );

        // Truncating before the sync flush marker still fails closed.
        let err = decompress_deflate_gzip_stream(&sync_stream[..sync_stream.len() - 2], 64)
            .expect_err("truncated stream must fail");
        assert_eq!(err.code, "DEFLATE_TRUNCATED");

        // Final block followed by trailing trailer bytes reports exact consumed offset.
        let mut final_with_trailer = Vec::new();
        final_with_trailer.push(0x01);
        final_with_trailer.extend_from_slice(&2u16.to_le_bytes());
        final_with_trailer.extend_from_slice(&(!2u16).to_le_bytes());
        final_with_trailer.extend_from_slice(b"ok");
        let deflate_len = final_with_trailer.len();
        final_with_trailer.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 2, 0, 0, 0]);
        let outcome =
            decompress_deflate_gzip_stream(&final_with_trailer, 64).expect("finished with trailer");
        assert_eq!(
            outcome,
            DeflateStreamOutcome::Finished {
                data: b"ok".to_vec(),
                consumed: deflate_len,
            }
        );
    }
}
