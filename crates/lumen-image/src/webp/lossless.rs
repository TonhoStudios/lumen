//! Lossless WebP (VP8L, RFC 9649 section 3): prefix-coded ARGB pixels with LZ77 backward
//! references and a color cache, under up to four inverse transforms.

use lumen_limits::ResourceLimits;

use super::{webp_error, WebpResult};
use crate::limit_to_image_error;

/// First byte of a VP8L stream.
pub(super) const SIGNATURE: u8 = 0x2F;

/// A decoded VP8L image: ARGB pixels, row-major.
pub(super) struct ArgbImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

/// Decodes a complete `VP8L` chunk payload. `reserve` is called with the bytes its pixels take,
/// before they are allocated.
pub(super) fn decode(
    data: &[u8],
    limits: &ResourceLimits,
    reserve: impl FnOnce(usize),
) -> WebpResult<ArgbImage> {
    let mut br = BitReader::new(data);
    if br.read(8) != u32::from(SIGNATURE) {
        return Err(webp_error("bad VP8L signature"));
    }
    let width = br.read(14) + 1;
    let height = br.read(14) + 1;
    let _alpha_is_used = br.read(1);
    if br.read(3) != 0 {
        return Err(webp_error("unknown VP8L version"));
    }
    let rgba_len = limits
        .validate_image_dimensions(width, height)
        .map_err(limit_to_image_error)?;
    reserve(rgba_len);
    let mut decoder = Decoder::new(limits);
    let pixels = decoder.image_stream(&mut br, width as usize, height as usize, true)?;
    if br.overrun() {
        return Err(webp_error("VP8L data is truncated"));
    }
    Ok(ArgbImage {
        width,
        height,
        pixels,
    })
}

/// Decodes a headerless VP8L image stream of `width` x `height` (the compressed form of an
/// `ALPH` chunk) and returns its pixels.
pub(super) fn decode_headerless(
    data: &[u8],
    width: usize,
    height: usize,
    limits: &ResourceLimits,
) -> WebpResult<Vec<u32>> {
    let mut br = BitReader::new(data);
    let mut decoder = Decoder::new(limits);
    let pixels = decoder.image_stream(&mut br, width, height, true)?;
    if br.overrun() {
        return Err(webp_error("VP8L alpha data is truncated"));
    }
    Ok(pixels)
}

// ---------------------------------------------------------------------------------------------
// Bit reader
// ---------------------------------------------------------------------------------------------

/// LSB-first bit reader; reading past the end yields zero bits and marks the reader overrun.
struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    count: u32,
    overrun_bits: u64,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            buf: 0,
            count: 0,
            overrun_bits: 0,
        }
    }

    fn fill(&mut self) {
        while self.count <= 56 {
            let byte = match self.data.get(self.pos) {
                Some(&byte) => byte,
                None => {
                    self.overrun_bits += 8;
                    0
                }
            };
            self.pos += 1;
            self.buf |= u64::from(byte) << self.count;
            self.count += 8;
        }
    }

    fn peek(&mut self, n: u32) -> u32 {
        if self.count < n {
            self.fill();
        }
        (self.buf & ((1u64 << n) - 1)) as u32
    }

    fn skip(&mut self, n: u32) {
        self.buf >>= n;
        self.count -= n;
    }

    fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let value = self.peek(n);
        self.skip(n);
        value
    }

    /// Whether bits beyond the end of the data were consumed.
    fn overrun(&self) -> bool {
        self.overrun_bits > u64::from(self.count)
    }
}

// ---------------------------------------------------------------------------------------------
// Prefix codes
// ---------------------------------------------------------------------------------------------

const FAST_BITS: u32 = 8;
const MAX_CODE_LENGTH: usize = 15;

/// A canonical prefix code: an 8-bit lookup table for short codes and the canonical
/// counting decoder for longer ones.
struct PrefixCode {
    /// The only symbol of a one-symbol code (decoded from zero bits).
    single: Option<u16>,
    /// `symbol << 4 | length` by the next 8 (bit-reversed) bits; length 0 = slow path.
    fast: Vec<u32>,
    counts: [u16; MAX_CODE_LENGTH + 1],
    sorted: Vec<u16>,
}

impl PrefixCode {
    fn from_lengths(lengths: &[u8]) -> WebpResult<Self> {
        let used: Vec<usize> = (0..lengths.len()).filter(|&i| lengths[i] != 0).collect();
        match used.len() {
            0 => return Err(webp_error("prefix code without symbols")),
            1 => {
                return Ok(Self {
                    single: Some(used[0] as u16),
                    fast: Vec::new(),
                    counts: [0; MAX_CODE_LENGTH + 1],
                    sorted: Vec::new(),
                })
            }
            _ => {}
        }
        let mut counts = [0u16; MAX_CODE_LENGTH + 1];
        for &symbol in &used {
            counts[usize::from(lengths[symbol])] += 1;
        }
        let mut left: i32 = 1;
        for &count in &counts[1..] {
            left = (left << 1) - i32::from(count);
            if left < 0 {
                return Err(webp_error("over-subscribed prefix code"));
            }
        }
        if left != 0 {
            return Err(webp_error("incomplete prefix code"));
        }
        let mut offsets = [0u16; MAX_CODE_LENGTH + 2];
        for len in 1..=MAX_CODE_LENGTH {
            offsets[len + 1] = offsets[len] + counts[len];
        }
        let mut sorted = vec![0u16; used.len()];
        for &symbol in &used {
            let len = usize::from(lengths[symbol]);
            sorted[usize::from(offsets[len])] = symbol as u16;
            offsets[len] += 1;
        }
        // Canonical codes in (length, symbol) order, entered bit-reversed into the table.
        let mut fast = vec![0u32; 1 << FAST_BITS];
        let mut code: u32 = 0;
        let mut index = 0usize;
        for len in 1..=MAX_CODE_LENGTH as u32 {
            for _ in 0..counts[len as usize] {
                if len <= FAST_BITS {
                    let reversed = code.reverse_bits() >> (32 - len);
                    let entry = (u32::from(sorted[index]) << 4) | len;
                    let mut slot = reversed;
                    while slot < (1 << FAST_BITS) {
                        fast[slot as usize] = entry;
                        slot += 1 << len;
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
            sorted,
        })
    }

    fn decode(&self, br: &mut BitReader<'_>) -> WebpResult<u16> {
        if let Some(symbol) = self.single {
            return Ok(symbol);
        }
        let entry = self.fast[br.peek(FAST_BITS) as usize];
        if entry & 0xF != 0 {
            br.skip(entry & 0xF);
            return Ok((entry >> 4) as u16);
        }
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..=MAX_CODE_LENGTH {
            code |= br.read(1) as i32;
            let count = i32::from(self.counts[len]);
            if code - first < count {
                return Ok(self.sorted[(index + code - first) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(webp_error("invalid prefix code"))
    }
}

const CODE_LENGTH_ORDER: [usize; 19] = [
    17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];

/// Reads one prefix code over `alphabet_size` symbols (section 3.7.2.1).
fn read_prefix_code(br: &mut BitReader<'_>, alphabet_size: usize) -> WebpResult<PrefixCode> {
    let mut lengths = vec![0u8; alphabet_size];
    if br.read(1) == 1 {
        // Simple code: one or two symbols.
        let two = br.read(1) == 1;
        let first_bits = if br.read(1) == 1 { 8 } else { 1 };
        let first = br.read(first_bits) as usize;
        let mut set = |symbol: usize| -> WebpResult<()> {
            *lengths
                .get_mut(symbol)
                .ok_or_else(|| webp_error("prefix code symbol out of range"))? = 1;
            Ok(())
        };
        set(first)?;
        if two {
            set(br.read(8) as usize)?;
        }
        return PrefixCode::from_lengths(&lengths);
    }

    let mut code_length_lengths = [0u8; 19];
    let count = br.read(4) as usize + 4;
    for &symbol in &CODE_LENGTH_ORDER[..count] {
        code_length_lengths[symbol] = br.read(3) as u8;
    }
    let length_code = PrefixCode::from_lengths(&code_length_lengths)?;
    let mut max_symbol = if br.read(1) == 1 {
        let bits = 2 + 2 * br.read(3);
        let max = 2 + br.read(bits) as usize;
        if max > alphabet_size {
            return Err(webp_error("prefix code max_symbol exceeds its alphabet"));
        }
        max
    } else {
        alphabet_size
    };
    let mut symbol = 0usize;
    let mut previous = 8u8;
    while symbol < alphabet_size {
        if max_symbol == 0 {
            break;
        }
        max_symbol -= 1;
        if br.overrun() {
            return Err(webp_error("VP8L data ends inside a prefix code"));
        }
        let code = length_code.decode(br)?;
        match code {
            0..=15 => {
                lengths[symbol] = code as u8;
                symbol += 1;
                if code != 0 {
                    previous = code as u8;
                }
            }
            _ => {
                let (value, repeat) = match code {
                    16 => (previous, 3 + br.read(2) as usize),
                    17 => (0, 3 + br.read(3) as usize),
                    _ => (0, 11 + br.read(7) as usize),
                };
                if symbol + repeat > alphabet_size {
                    return Err(webp_error("prefix code length run is too long"));
                }
                lengths[symbol..symbol + repeat].fill(value);
                symbol += repeat;
            }
        }
    }
    PrefixCode::from_lengths(&lengths)
}

// ---------------------------------------------------------------------------------------------
// Image streams
// ---------------------------------------------------------------------------------------------

enum Transform {
    Predictor {
        bits: u32,
        data: Vec<u32>,
        width: usize,
    },
    Color {
        bits: u32,
        data: Vec<u32>,
        width: usize,
    },
    SubtractGreen,
    ColorIndexing {
        table: Vec<u32>,
        width_bits: u32,
        width: usize,
    },
}

/// A group of five prefix codes: green/length/cache, red, blue, alpha, distance.
struct Group {
    codes: [PrefixCode; 5],
}

struct Decoder {
    /// Bytes of prefix-code tables still allowed (bounds hostile group counts).
    table_budget: usize,
}

fn div_round_up(value: usize, bits: u32) -> usize {
    (value + (1 << bits) - 1) >> bits
}

impl Decoder {
    fn new(limits: &ResourceLimits) -> Self {
        Self {
            table_budget: limits.max_image_bytes.max(1 << 20),
        }
    }

    /// Decodes an image stream (section 3.8); level-0 streams may carry transforms and an
    /// entropy image.
    fn image_stream(
        &mut self,
        br: &mut BitReader<'_>,
        width: usize,
        height: usize,
        level0: bool,
    ) -> WebpResult<Vec<u32>> {
        let mut transforms = Vec::new();
        let mut coded_width = width;
        if level0 {
            let mut seen = 0u8;
            while br.read(1) == 1 {
                let kind = br.read(2);
                if seen & (1 << kind) != 0 {
                    return Err(webp_error("a VP8L transform is repeated"));
                }
                seen |= 1 << kind;
                let transform = match kind {
                    0 | 1 => {
                        let bits = br.read(3) + 2;
                        let data = self.image_stream(
                            br,
                            div_round_up(coded_width, bits),
                            div_round_up(height, bits),
                            false,
                        )?;
                        if kind == 0 {
                            Transform::Predictor {
                                bits,
                                data,
                                width: coded_width,
                            }
                        } else {
                            Transform::Color {
                                bits,
                                data,
                                width: coded_width,
                            }
                        }
                    }
                    2 => Transform::SubtractGreen,
                    _ => {
                        let size = br.read(8) as usize + 1;
                        let mut table = self.image_stream(br, size, 1, false)?;
                        for i in 1..table.len() {
                            table[i] = add_pixels(table[i], table[i - 1]);
                        }
                        let width_bits = match size {
                            0..=2 => 3,
                            3..=4 => 2,
                            5..=16 => 1,
                            _ => 0,
                        };
                        let transform = Transform::ColorIndexing {
                            table,
                            width_bits,
                            width: coded_width,
                        };
                        coded_width = div_round_up(coded_width, width_bits);
                        transform
                    }
                };
                transforms.push(transform);
            }
        }

        let cache_bits = if br.read(1) == 1 {
            let bits = br.read(4);
            if !(1..=11).contains(&bits) {
                return Err(webp_error("invalid color cache size"));
            }
            bits
        } else {
            0
        };

        let mut entropy_bits = 0;
        let mut entropy = Vec::new();
        let mut entropy_width = 0;
        let mut group_count = 1;
        if level0 && br.read(1) == 1 {
            entropy_bits = br.read(3) + 2;
            entropy_width = div_round_up(coded_width, entropy_bits);
            let image =
                self.image_stream(br, entropy_width, div_round_up(height, entropy_bits), false)?;
            entropy = image
                .iter()
                .map(|&pixel| ((pixel >> 8) & 0xFFFF) as usize)
                .collect();
            group_count = entropy.iter().copied().max().unwrap_or(0) + 1;
        }

        // Only groups the entropy image uses are kept; the others are read and dropped.
        let mut used = vec![entropy.is_empty(); group_count];
        for &group in &entropy {
            used[group] = true;
        }
        let cache_size = if cache_bits > 0 {
            1usize << cache_bits
        } else {
            0
        };
        let alphabets = [256 + 24 + cache_size, 256, 256, 256, 40];
        let mut groups: Vec<Option<Group>> = Vec::with_capacity(group_count);
        for keep in used {
            let codes = [
                read_prefix_code(br, alphabets[0])?,
                read_prefix_code(br, alphabets[1])?,
                read_prefix_code(br, alphabets[2])?,
                read_prefix_code(br, alphabets[3])?,
                read_prefix_code(br, alphabets[4])?,
            ];
            if br.overrun() {
                return Err(webp_error("VP8L data ends inside the prefix codes"));
            }
            if keep {
                let cost = 5 * (4 << FAST_BITS) + 4096;
                self.table_budget = self
                    .table_budget
                    .checked_sub(cost)
                    .ok_or_else(|| webp_error("too many VP8L prefix code groups"))?;
                groups.push(Some(Group { codes }));
            } else {
                groups.push(None);
            }
        }

        let total = coded_width
            .checked_mul(height)
            .ok_or_else(|| webp_error("image size overflows"))?;
        let mut pixels = vec![0u32; total];
        let mut cache = vec![0u32; cache_size];
        let cache_shift = 32 - cache_bits;
        let insert = |cache: &mut [u32], argb: u32| {
            if !cache.is_empty() {
                cache[(0x1E35_A7BDu32.wrapping_mul(argb) >> cache_shift) as usize] = argb;
            }
        };
        let group_at = |x: usize, y: usize| -> usize {
            if entropy_bits == 0 {
                0
            } else {
                entropy[(y >> entropy_bits) * entropy_width + (x >> entropy_bits)]
            }
        };

        let mut pos = 0usize;
        let (mut x, mut y) = (0usize, 0usize);
        while pos < total {
            if br.overrun() {
                return Err(webp_error("VP8L pixel data is truncated"));
            }
            let Some(group) = groups[group_at(x, y)].as_ref() else {
                return Err(webp_error("entropy image refers to a missing group"));
            };
            let symbol = usize::from(group.codes[0].decode(br)?);
            if symbol < 256 {
                let red = u32::from(group.codes[1].decode(br)?);
                let blue = u32::from(group.codes[2].decode(br)?);
                let alpha = u32::from(group.codes[3].decode(br)?);
                let argb = (alpha << 24) | (red << 16) | ((symbol as u32) << 8) | blue;
                pixels[pos] = argb;
                insert(&mut cache, argb);
                pos += 1;
                x += 1;
                if x == coded_width {
                    x = 0;
                    y += 1;
                }
            } else if symbol < 256 + 24 {
                let length = prefix_value(br, (symbol - 256) as u32);
                let distance_symbol = u32::from(group.codes[4].decode(br)?);
                let distance_code = prefix_value(br, distance_symbol);
                let distance = plane_distance(distance_code, coded_width);
                if distance > pos || length > total - pos {
                    return Err(webp_error("backward reference outside the image"));
                }
                for _ in 0..length {
                    let argb = pixels[pos - distance];
                    pixels[pos] = argb;
                    insert(&mut cache, argb);
                    pos += 1;
                }
                x += length;
                while x >= coded_width {
                    x -= coded_width;
                    y += 1;
                }
            } else {
                let index = symbol - 256 - 24;
                let Some(&argb) = cache.get(index) else {
                    return Err(webp_error("color cache index out of range"));
                };
                pixels[pos] = argb;
                insert(&mut cache, argb);
                pos += 1;
                x += 1;
                if x == coded_width {
                    x = 0;
                    y += 1;
                }
            }
        }

        for transform in transforms.into_iter().rev() {
            pixels = apply_inverse(transform, pixels, height);
        }
        Ok(pixels)
    }
}

/// The value of an LZ77 length or distance prefix symbol (section 3.6.1).
fn prefix_value(br: &mut BitReader<'_>, symbol: u32) -> usize {
    if symbol < 4 {
        return symbol as usize + 1;
    }
    let extra = (symbol - 2) >> 1;
    let offset = (2 + (symbol & 1)) << extra;
    (offset + br.read(extra)) as usize + 1
}

/// Maps a distance code to a pixel distance (section 3.6.2.2).
fn plane_distance(code: usize, width: usize) -> usize {
    if code > 120 {
        return code - 120;
    }
    let (dx, dy) = DISTANCE_MAP[code - 1];
    let distance = i64::from(dx) + i64::from(dy) * width as i64;
    distance.max(1) as usize
}

// ---------------------------------------------------------------------------------------------
// Transforms
// ---------------------------------------------------------------------------------------------

fn add_pixels(a: u32, b: u32) -> u32 {
    let alpha_green = (a & 0xFF00_FF00).wrapping_add(b & 0xFF00_FF00) & 0xFF00_FF00;
    let red_blue = (a & 0x00FF_00FF).wrapping_add(b & 0x00FF_00FF) & 0x00FF_00FF;
    alpha_green | red_blue
}

fn channel(pixel: u32, shift: u32) -> i32 {
    ((pixel >> shift) & 0xFF) as i32
}

fn average2(a: u32, b: u32) -> u32 {
    (((a ^ b) & 0xFEFE_FEFE) >> 1) + (a & b)
}

fn select(left: u32, top: u32, top_left: u32) -> u32 {
    let mut distance_left = 0;
    let mut distance_top = 0;
    for shift in [24, 16, 8, 0] {
        let predicted = channel(left, shift) + channel(top, shift) - channel(top_left, shift);
        distance_left += (predicted - channel(left, shift)).abs();
        distance_top += (predicted - channel(top, shift)).abs();
    }
    if distance_left < distance_top {
        left
    } else {
        top
    }
}

fn clamped_add_subtract_full(a: u32, b: u32, c: u32) -> u32 {
    let mut out = 0;
    for shift in [24, 16, 8, 0] {
        let value = (channel(a, shift) + channel(b, shift) - channel(c, shift)).clamp(0, 255);
        out |= (value as u32) << shift;
    }
    out
}

fn clamped_add_subtract_half(a: u32, b: u32) -> u32 {
    let mut out = 0;
    for shift in [24, 16, 8, 0] {
        let (x, y) = (channel(a, shift), channel(b, shift));
        let value = (x + (x - y) / 2).clamp(0, 255);
        out |= (value as u32) << shift;
    }
    out
}

fn predict(mode: u32, left: u32, top: u32, top_right: u32, top_left: u32) -> u32 {
    match mode {
        1 => left,
        2 => top,
        3 => top_right,
        4 => top_left,
        5 => average2(average2(left, top_right), top),
        6 => average2(left, top_left),
        7 => average2(left, top),
        8 => average2(top_left, top),
        9 => average2(top, top_right),
        10 => average2(average2(left, top_left), average2(top, top_right)),
        11 => select(left, top, top_left),
        12 => clamped_add_subtract_full(left, top, top_left),
        13 => clamped_add_subtract_half(average2(left, top), top_left),
        _ => 0xFF00_0000,
    }
}

fn color_delta(transform: u8, color: u8) -> i32 {
    (i32::from(transform as i8) * i32::from(color as i8)) >> 5
}

fn apply_inverse(transform: Transform, mut pixels: Vec<u32>, height: usize) -> Vec<u32> {
    match transform {
        Transform::Predictor { bits, data, width } => {
            let blocks_per_row = div_round_up(width, bits);
            for y in 0..height {
                for x in 0..width {
                    let pos = y * width + x;
                    let predicted = if y == 0 {
                        if x == 0 {
                            0xFF00_0000
                        } else {
                            pixels[pos - 1]
                        }
                    } else if x == 0 {
                        pixels[pos - width]
                    } else {
                        let mode = (data[(y >> bits) * blocks_per_row + (x >> bits)] >> 8) & 0xF;
                        // For the last column, `pos - width + 1` is the row's first pixel, as
                        // the format specifies for the top-right neighbour.
                        predict(
                            mode,
                            pixels[pos - 1],
                            pixels[pos - width],
                            pixels[pos - width + 1],
                            pixels[pos - width - 1],
                        )
                    };
                    pixels[pos] = add_pixels(pixels[pos], predicted);
                }
            }
            pixels
        }
        Transform::Color { bits, data, width } => {
            let blocks_per_row = div_round_up(width, bits);
            for y in 0..height {
                for x in 0..width {
                    let element = data[(y >> bits) * blocks_per_row + (x >> bits)];
                    let green_to_red = element as u8;
                    let green_to_blue = (element >> 8) as u8;
                    let red_to_blue = (element >> 16) as u8;
                    let pixel = &mut pixels[y * width + x];
                    let green = (*pixel >> 8) as u8;
                    let red =
                        ((*pixel >> 16) as u8 as i32 + color_delta(green_to_red, green)) as u8;
                    let blue = (*pixel as u8 as i32
                        + color_delta(green_to_blue, green)
                        + color_delta(red_to_blue, red)) as u8;
                    *pixel = (*pixel & 0xFF00_FF00) | (u32::from(red) << 16) | u32::from(blue);
                }
            }
            pixels
        }
        Transform::SubtractGreen => {
            for pixel in &mut pixels {
                let green = (*pixel >> 8) & 0xFF;
                let red_blue = ((*pixel & 0x00FF_00FF) + ((green << 16) | green)) & 0x00FF_00FF;
                *pixel = (*pixel & 0xFF00_FF00) | red_blue;
            }
            pixels
        }
        Transform::ColorIndexing {
            table,
            width_bits,
            width,
        } => {
            let packed_width = div_round_up(width, width_bits);
            let bits_per_pixel = 8 >> width_bits;
            let mask = (1u32 << bits_per_pixel) - 1;
            let mut out = vec![0u32; width * height];
            for y in 0..height {
                for x in 0..width {
                    let packed = pixels[y * packed_width + (x >> width_bits)];
                    let shift = (x as u32 & ((1 << width_bits) - 1)) * bits_per_pixel;
                    let index = ((packed >> 8) >> shift) & mask;
                    out[y * width + x] = table.get(index as usize).copied().unwrap_or(0);
                }
            }
            out
        }
    }
}

/// (dx, dy) of the 120 short distance codes (RFC 9649 section 3.6.2.2).
const DISTANCE_MAP: [(i8, i8); 120] = [
    (0, 1),
    (1, 0),
    (1, 1),
    (-1, 1),
    (0, 2),
    (2, 0),
    (1, 2),
    (-1, 2),
    (2, 1),
    (-2, 1),
    (2, 2),
    (-2, 2),
    (0, 3),
    (3, 0),
    (1, 3),
    (-1, 3),
    (3, 1),
    (-3, 1),
    (2, 3),
    (-2, 3),
    (3, 2),
    (-3, 2),
    (0, 4),
    (4, 0),
    (1, 4),
    (-1, 4),
    (4, 1),
    (-4, 1),
    (3, 3),
    (-3, 3),
    (2, 4),
    (-2, 4),
    (4, 2),
    (-4, 2),
    (0, 5),
    (3, 4),
    (-3, 4),
    (4, 3),
    (-4, 3),
    (5, 0),
    (1, 5),
    (-1, 5),
    (5, 1),
    (-5, 1),
    (2, 5),
    (-2, 5),
    (5, 2),
    (-5, 2),
    (4, 4),
    (-4, 4),
    (3, 5),
    (-3, 5),
    (5, 3),
    (-5, 3),
    (0, 6),
    (6, 0),
    (1, 6),
    (-1, 6),
    (6, 1),
    (-6, 1),
    (2, 6),
    (-2, 6),
    (6, 2),
    (-6, 2),
    (4, 5),
    (-4, 5),
    (5, 4),
    (-5, 4),
    (3, 6),
    (-3, 6),
    (6, 3),
    (-6, 3),
    (0, 7),
    (7, 0),
    (1, 7),
    (-1, 7),
    (5, 5),
    (-5, 5),
    (7, 1),
    (-7, 1),
    (4, 6),
    (-4, 6),
    (6, 4),
    (-6, 4),
    (2, 7),
    (-2, 7),
    (7, 2),
    (-7, 2),
    (3, 7),
    (-3, 7),
    (7, 3),
    (-7, 3),
    (5, 6),
    (-5, 6),
    (6, 5),
    (-6, 5),
    (8, 0),
    (4, 7),
    (-4, 7),
    (7, 4),
    (-7, 4),
    (8, 1),
    (8, 2),
    (6, 6),
    (-6, 6),
    (8, 3),
    (5, 7),
    (-5, 7),
    (7, 5),
    (-7, 5),
    (8, 4),
    (6, 7),
    (-6, 7),
    (7, 6),
    (-7, 6),
    (8, 5),
    (7, 7),
    (-7, 7),
    (8, 6),
    (8, 7),
];
