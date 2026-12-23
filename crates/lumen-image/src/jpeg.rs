#![forbid(unsafe_code)]

//! Safe pure-Rust Baseline Sequential JPEG (ITU-T T.81 `SOF0`) decoder and 4:4:4 test encoder.

use std::sync::OnceLock;

use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

use crate::{image_error, limit_to_image_error, DecodeMemory, DecodedImage, ImageFormat, JPEG_SOI};

const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

// Standard ITU-T T.81 Annex K.1 luminance & chrominance quantization tables (row-major).
const STD_QT_LUM: [u16; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

const STD_QT_CHR: [u16; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

// Standard ITU-T T.81 Annex K.3 Huffman tables.
const STD_DC_LUM_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const STD_DC_LUM_VAL: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const STD_DC_CHR_BITS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const STD_DC_CHR_VAL: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const STD_AC_LUM_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125];
const STD_AC_LUM_VAL: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

const STD_AC_CHR_BITS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 119];
const STD_AC_CHR_VAL: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

fn cos_table() -> &'static [[f64; 8]; 8] {
    static TABLE: OnceLock<[[f64; 8]; 8]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [[0.0f64; 8]; 8];
        let inv_sqrt2 = core::f64::consts::FRAC_1_SQRT_2;
        for (x, row) in t.iter_mut().enumerate() {
            for (u, cell) in row.iter_mut().enumerate() {
                let c_u = if u == 0 { inv_sqrt2 } else { 1.0 };
                *cell = 0.5
                    * c_u
                    * (((2 * x + 1) as f64) * (u as f64) * core::f64::consts::PI / 16.0).cos();
            }
        }
        t
    })
}

#[derive(Debug, Clone)]
struct JpegHuffmanTable {
    lut: [(u8, u8); 256],
    mincode: [i32; 17],
    maxcode: [i32; 17],
    valptr: [usize; 17],
    symbols: Vec<u8>,
}

impl JpegHuffmanTable {
    fn build(counts: &[u8; 16], symbols: &[u8]) -> Result<Self, LumenError> {
        let mut left = 1i32;
        for &c in counts {
            left = (left << 1) - i32::from(c);
            if left < 0 {
                return Err(image_error(
                    "JPEG_INVALID_HUFFMAN",
                    "oversubscribed JPEG Huffman table",
                ));
            }
        }

        let mut lut = [(0u8, 0u8); 256];
        let mut mincode = [0i32; 17];
        let mut maxcode = [-1i32; 17];
        let mut valptr = [0usize; 17];

        let mut code = 0u32;
        let mut sym_idx = 0usize;
        for len in 1..=16 {
            let count = usize::from(counts[len - 1]);
            mincode[len] = code as i32;
            valptr[len] = sym_idx;
            for _ in 0..count {
                let sym = symbols[sym_idx];
                if len <= 8 {
                    let shift = 8 - len;
                    let base = (code << shift) as usize;
                    let fill = 1usize << shift;
                    for entry in &mut lut[base..base + fill] {
                        *entry = (sym, len as u8);
                    }
                }
                code += 1;
                sym_idx += 1;
            }
            if count > 0 {
                maxcode[len] = (code - 1) as i32;
            }
            code <<= 1;
        }

        Ok(Self {
            lut,
            mincode,
            maxcode,
            valptr,
            symbols: symbols.to_vec(),
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct FrameComponent {
    id: u8,
    h: usize,
    v: usize,
    qt_id: usize,
}

#[derive(Debug, Clone)]
struct FrameHeader {
    width: u32,
    height: u32,
    components: Vec<FrameComponent>,
    max_h: usize,
    max_v: usize,
    mcu_cols: usize,
    mcu_rows: usize,
    rgba_byte_len: usize,
}

struct EntropyBitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u32,
    bit_cnt: u8,
    last_byte_raw_len: usize,
    hit_marker: Option<u8>,
}

impl<'a> EntropyBitReader<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Self {
            data,
            pos,
            bit_buf: 0,
            bit_cnt: 0,
            last_byte_raw_len: 0,
            hit_marker: None,
        }
    }

    fn fill_byte(&mut self) -> bool {
        if self.hit_marker.is_some() || self.pos >= self.data.len() {
            return false;
        }
        let b = self.data[self.pos];
        if b != 0xFF {
            self.bit_buf = (self.bit_buf << 8) | u32::from(b);
            self.bit_cnt += 8;
            self.pos += 1;
            self.last_byte_raw_len = 1;
            return true;
        }

        let mut ff_pos = self.pos;
        while ff_pos + 1 < self.data.len() && self.data[ff_pos + 1] == 0xFF {
            ff_pos += 1;
        }
        if ff_pos + 1 >= self.data.len() {
            return false;
        }
        let next = self.data[ff_pos + 1];
        if ff_pos == self.pos && next == 0x00 {
            self.bit_buf = (self.bit_buf << 8) | 0xFF;
            self.bit_cnt += 8;
            self.pos += 2;
            self.last_byte_raw_len = 2;
            return true;
        }
        self.pos = ff_pos;
        self.hit_marker = Some(next);
        false
    }

    fn read_bit(&mut self) -> Result<i32, LumenError> {
        if self.bit_cnt == 0 && !self.fill_byte() {
            return Err(self.eof_or_marker_error());
        }
        self.bit_cnt -= 1;
        Ok(((self.bit_buf >> self.bit_cnt) & 1) as i32)
    }

    fn read_bits(&mut self, n: u8) -> Result<i32, LumenError> {
        if n == 0 {
            return Ok(0);
        }
        while self.bit_cnt < n {
            if !self.fill_byte() {
                return Err(self.eof_or_marker_error());
            }
        }
        self.bit_cnt -= n;
        let mask = (1u32 << n) - 1;
        Ok(((self.bit_buf >> self.bit_cnt) & mask) as i32)
    }

    fn decode_huffman(&mut self, table: &JpegHuffmanTable) -> Result<u8, LumenError> {
        while self.bit_cnt < 8 && self.fill_byte() {}
        if self.bit_cnt == 0 {
            return Err(self.eof_or_marker_error());
        }

        if self.bit_cnt >= 8 {
            let peek8 = ((self.bit_buf >> (self.bit_cnt - 8)) & 0xFF) as usize;
            let (sym, len) = table.lut[peek8];
            if len > 0 {
                self.bit_cnt -= len;
                return Ok(sym);
            }

            self.bit_cnt -= 8;
            let mut code = peek8 as i32;
            for len in 9..=16 {
                let bit = self.read_bit()?;
                code = (code << 1) | bit;
                if table.maxcode[len] >= 0 && code <= table.maxcode[len] {
                    let idx = table.valptr[len] + (code - table.mincode[len]) as usize;
                    return table.symbols.get(idx).copied().ok_or_else(|| {
                        image_error(
                            "JPEG_INVALID_HUFFMAN",
                            "JPEG Huffman symbol index out of range",
                        )
                    });
                }
            }
            return Err(image_error(
                "JPEG_INVALID_HUFFMAN",
                "invalid JPEG Huffman bit sequence",
            ));
        }

        let peek8 = ((self.bit_buf << (8 - self.bit_cnt)) & 0xFF) as usize;
        let (sym, len) = table.lut[peek8];
        if len > 0 && len <= self.bit_cnt {
            self.bit_cnt -= len;
            return Ok(sym);
        }
        Err(self.eof_or_marker_error())
    }

    fn finish_segment(&mut self) -> usize {
        if self.bit_cnt >= 8 {
            self.pos -= self.last_byte_raw_len;
        }
        self.bit_buf = 0;
        self.bit_cnt = 0;
        self.hit_marker = None;
        self.pos
    }

    fn eof_or_marker_error(&self) -> LumenError {
        if let Some(m) = self.hit_marker {
            image_error(
                "JPEG_UNEXPECTED_MARKER",
                format!("unexpected JPEG marker 0xFF{m:02X} inside entropy scan"),
            )
        } else {
            image_error("JPEG_TRUNCATED", "unexpected end of JPEG entropy scan")
        }
    }
}

/// Decodes a baseline sequential JPEG (`SOF0`) stream into RGBA8 while enforcing `limits`.
pub(crate) fn decode_jpeg(
    bytes: &[u8],
    limits: &ResourceLimits,
    memory: &mut DecodeMemory,
) -> Result<DecodedImage, LumenError> {
    if !bytes.starts_with(&JPEG_SOI) {
        return Err(image_error(
            "JPEG_BAD_SIGNATURE",
            "invalid JPEG SOI signature",
        ));
    }

    let mut pos = 2usize;
    let mut qt_tables: [Option<[i32; 64]>; 4] = [None, None, None, None];
    let mut dc_tables: [Option<JpegHuffmanTable>; 4] = [None, None, None, None];
    let mut ac_tables: [Option<JpegHuffmanTable>; 4] = [None, None, None, None];
    let mut frame: Option<FrameHeader> = None;
    let mut is_progressive = false;
    let mut planes: Vec<Vec<u8>> = Vec::new();
    let mut prog_coeffs: Vec<Vec<[i16; 64]>> = Vec::new();
    let mut restart_interval = 0usize;
    let mut seen_sos = false;
    let mut seen_eoi = false;

    while pos < bytes.len() {
        if bytes[pos] != 0xFF {
            return Err(image_error(
                "JPEG_CORRUPT_MARKER",
                format!(
                    "expected JPEG marker prefix 0xFF at offset {pos}, got 0x{:02X}",
                    bytes[pos]
                ),
            ));
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            return Err(image_error("JPEG_TRUNCATED", "truncated JPEG marker"));
        }
        let marker = bytes[pos];
        pos += 1;

        match marker {
            0x00 => {
                return Err(image_error(
                    "JPEG_CORRUPT_MARKER",
                    "unexpected stuffed zero marker 0xFF00 outside scan",
                ));
            }
            0xD8 => {
                return Err(image_error("JPEG_CORRUPT_MARKER", "duplicate SOI marker"));
            }
            0xD9 => {
                seen_eoi = true;
                break;
            }
            0x01 | 0xD0..=0xD7 => {
                // Standalone TEM / RST markers carry no length field.
            }
            0xC0 | 0xC2 => {
                if frame.is_some() {
                    return Err(image_error(
                        "JPEG_DUPLICATE_SOF",
                        "duplicate JPEG SOF marker",
                    ));
                }
                is_progressive = marker == 0xC2;
                let payload = read_marker_payload(bytes, &mut pos)?;
                let parsed = parse_sof0(payload, limits)?;
                memory.reserve(peak_bytes(&parsed, is_progressive));
                planes = allocate_component_planes(&parsed)?;
                if is_progressive {
                    prog_coeffs = parsed
                        .components
                        .iter()
                        .map(|comp| {
                            let blocks = parsed.mcu_cols * comp.h * parsed.mcu_rows * comp.v;
                            vec![[0i16; 64]; blocks]
                        })
                        .collect();
                }
                frame = Some(parsed);
            }
            0xC1 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                return Err(image_error(
                    "JPEG_UNSUPPORTED_SOF",
                    format!(
                        "unsupported JPEG frame marker 0xFF{marker:02X} (only SOF0 and SOF2 are supported)"
                    ),
                ));
            }
            0xC4 => {
                let payload = read_marker_payload(bytes, &mut pos)?;
                parse_dht(payload, &mut dc_tables, &mut ac_tables)?;
            }
            0xDB => {
                let payload = read_marker_payload(bytes, &mut pos)?;
                parse_dqt(payload, &mut qt_tables)?;
            }
            0xDD => {
                let payload = read_marker_payload(bytes, &mut pos)?;
                if payload.len() != 2 {
                    return Err(image_error(
                        "JPEG_INVALID_DRI",
                        "DRI payload must be 2 bytes",
                    ));
                }
                restart_interval = usize::from(u16::from_be_bytes([payload[0], payload[1]]));
            }
            0xDA => {
                let payload = read_marker_payload(bytes, &mut pos)?;
                let Some(ref frame_hdr) = frame else {
                    return Err(image_error(
                        "JPEG_SOS_BEFORE_SOF",
                        "JPEG SOS marker encountered before SOF0",
                    ));
                };
                if is_progressive {
                    pos = decode_progressive_scan(
                        bytes,
                        pos,
                        payload,
                        frame_hdr,
                        &dc_tables,
                        &ac_tables,
                        restart_interval,
                        &mut prog_coeffs,
                    )?;
                } else {
                    pos = decode_scan(
                        bytes,
                        pos,
                        payload,
                        frame_hdr,
                        &qt_tables,
                        &dc_tables,
                        &ac_tables,
                        restart_interval,
                        &mut planes,
                    )?;
                }
                seen_sos = true;
            }
            0xE0..=0xEF | 0xFE => {
                let _ = read_marker_payload(bytes, &mut pos)?;
            }
            other => {
                return Err(image_error(
                    "JPEG_UNSUPPORTED_MARKER",
                    format!("unsupported JPEG marker 0xFF{other:02X}"),
                ));
            }
        }
    }

    let Some(frame_hdr) = frame else {
        return Err(image_error(
            "JPEG_TRUNCATED",
            "JPEG stream missing SOF0 header",
        ));
    };
    if !seen_sos || !seen_eoi {
        return Err(image_error(
            "JPEG_TRUNCATED",
            "JPEG stream missing SOS or EOI marker",
        ));
    }

    if is_progressive {
        finalize_progressive_planes(&frame_hdr, &qt_tables, &prog_coeffs, &mut planes)?;
        drop(prog_coeffs);
    }

    let rgba_pixels = assemble_rgba(&frame_hdr, &planes);
    Ok(DecodedImage {
        width: frame_hdr.width,
        height: frame_hdr.height,
        format: ImageFormat::Jpeg,
        rgba_pixels,
    })
}

fn read_marker_payload<'a>(bytes: &'a [u8], pos: &mut usize) -> Result<&'a [u8], LumenError> {
    let Some(len_end) = pos.checked_add(2) else {
        return Err(image_error("JPEG_TRUNCATED", "JPEG marker offset overflow"));
    };
    let Some(len_bytes) = bytes.get(*pos..len_end) else {
        return Err(image_error(
            "JPEG_TRUNCATED",
            "truncated JPEG marker length",
        ));
    };
    let len = usize::from(u16::from_be_bytes([len_bytes[0], len_bytes[1]]));
    if len < 2 {
        return Err(image_error(
            "JPEG_CORRUPT_MARKER",
            "JPEG marker length cannot be less than 2",
        ));
    }
    let Some(payload_end) = pos.checked_add(len) else {
        return Err(image_error(
            "JPEG_TRUNCATED",
            "JPEG payload offset overflow",
        ));
    };
    let Some(payload) = bytes.get(len_end..payload_end) else {
        return Err(image_error(
            "JPEG_TRUNCATED",
            "truncated JPEG marker payload",
        ));
    };
    *pos = payload_end;
    Ok(payload)
}

fn parse_sof0(payload: &[u8], limits: &ResourceLimits) -> Result<FrameHeader, LumenError> {
    if payload.len() < 6 {
        return Err(image_error("JPEG_INVALID_SOF", "SOF0 header too short"));
    }
    let precision = payload[0];
    if precision != 8 {
        return Err(image_error(
            "JPEG_UNSUPPORTED_PRECISION",
            format!("unsupported JPEG sample precision {precision} (expected 8)"),
        ));
    }
    let height = u32::from(u16::from_be_bytes([payload[1], payload[2]]));
    let width = u32::from(u16::from_be_bytes([payload[3], payload[4]]));
    let num_components = usize::from(payload[5]);

    if payload.len() != 6 + 3 * num_components {
        return Err(image_error(
            "JPEG_INVALID_SOF",
            "SOF0 payload length does not match component count",
        ));
    }
    if num_components != 1 && num_components != 3 {
        return Err(image_error(
            "JPEG_UNSUPPORTED_COMPONENTS",
            format!("unsupported JPEG component count {num_components} (expected 1 or 3)"),
        ));
    }

    let rgba_byte_len = limits
        .validate_image_dimensions(width, height)
        .map_err(limit_to_image_error)?;

    let mut components = Vec::with_capacity(num_components);
    let mut max_h = 1usize;
    let mut max_v = 1usize;
    let mut blocks_per_mcu = 0usize;

    for i in 0..num_components {
        let base = 6 + i * 3;
        let id = payload[base];
        if components.iter().any(|c: &FrameComponent| c.id == id) {
            return Err(image_error(
                "JPEG_INVALID_SOF",
                "duplicate SOF0 component ID",
            ));
        }
        let sampling = payload[base + 1];
        let h = usize::from(sampling >> 4);
        let v = usize::from(sampling & 0x0F);
        let qt_id = usize::from(payload[base + 2]);
        if !(1..=4).contains(&h) || !(1..=4).contains(&v) || qt_id >= 4 {
            return Err(image_error(
                "JPEG_INVALID_SAMPLING",
                format!("invalid JPEG sampling factor ({h}x{v}) or quantization id {qt_id}"),
            ));
        }
        max_h = max_h.max(h);
        max_v = max_v.max(v);
        blocks_per_mcu += h * v;
        components.push(FrameComponent { id, h, v, qt_id });
    }

    if blocks_per_mcu > 10 {
        return Err(image_error(
            "JPEG_INVALID_SAMPLING",
            format!("JPEG MCU block count {blocks_per_mcu} exceeds baseline limit 10"),
        ));
    }

    let mcu_width_px = max_h * 8;
    let mcu_height_px = max_v * 8;
    let mcu_cols = (width as usize).div_ceil(mcu_width_px);
    let mcu_rows = (height as usize).div_ceil(mcu_height_px);

    Ok(FrameHeader {
        width,
        height,
        components,
        max_h,
        max_v,
        mcu_cols,
        mcu_rows,
        rgba_byte_len,
    })
}

/// The most memory decoding `frame` takes: the sample planes with, next to them, the RGBA
/// pixels or, before those, the coefficients of a progressive image.
fn peak_bytes(frame: &FrameHeader, progressive: bool) -> usize {
    let samples: usize = frame
        .components
        .iter()
        .map(|comp| {
            [comp.h, comp.v, 64]
                .iter()
                .fold(frame.mcu_cols.saturating_mul(frame.mcu_rows), |a, &b| {
                    a.saturating_mul(b)
                })
        })
        .fold(0, usize::saturating_add);
    let coefficients = if progressive {
        samples.saturating_mul(std::mem::size_of::<i16>())
    } else {
        0
    };
    samples.saturating_add(coefficients.max(frame.rgba_byte_len))
}

fn allocate_component_planes(frame: &FrameHeader) -> Result<Vec<Vec<u8>>, LumenError> {
    let mut planes = Vec::with_capacity(frame.components.len());
    for comp in &frame.components {
        let stride = frame
            .mcu_cols
            .checked_mul(comp.h)
            .and_then(|v| v.checked_mul(8))
            .ok_or_else(|| image_error("JPEG_INVALID_DIMENSIONS", "plane stride overflow"))?;
        let height = frame
            .mcu_rows
            .checked_mul(comp.v)
            .and_then(|v| v.checked_mul(8))
            .ok_or_else(|| image_error("JPEG_INVALID_DIMENSIONS", "plane height overflow"))?;
        let total = stride
            .checked_mul(height)
            .ok_or_else(|| image_error("JPEG_INVALID_DIMENSIONS", "plane buffer overflow"))?;
        planes.push(vec![0u8; total]);
    }
    Ok(planes)
}

fn parse_dqt(payload: &[u8], qt_tables: &mut [Option<[i32; 64]>; 4]) -> Result<(), LumenError> {
    let mut offset = 0usize;
    if payload.is_empty() {
        return Err(image_error("JPEG_INVALID_DQT", "empty DQT marker"));
    }
    while offset < payload.len() {
        let pq_tq = payload[offset];
        offset += 1;
        let pq = pq_tq >> 4;
        let tq = usize::from(pq_tq & 0x0F);
        if pq > 1 || tq >= 4 {
            return Err(image_error(
                "JPEG_INVALID_DQT",
                format!("invalid DQT precision {pq} or table id {tq}"),
            ));
        }
        let elem_bytes = if pq == 0 { 1 } else { 2 };
        let needed = 64 * elem_bytes;
        if offset + needed > payload.len() {
            return Err(image_error("JPEG_TRUNCATED", "truncated DQT table payload"));
        }
        let mut table = [0i32; 64];
        if pq == 0 {
            for (dst, &b) in table.iter_mut().zip(&payload[offset..offset + 64]) {
                *dst = i32::from(b);
            }
        } else {
            for (i, dst) in table.iter_mut().enumerate() {
                let p = offset + i * 2;
                *dst = i32::from(u16::from_be_bytes([payload[p], payload[p + 1]]));
            }
        }
        offset += needed;
        qt_tables[tq] = Some(table);
    }
    Ok(())
}

fn parse_dht(
    payload: &[u8],
    dc_tables: &mut [Option<JpegHuffmanTable>; 4],
    ac_tables: &mut [Option<JpegHuffmanTable>; 4],
) -> Result<(), LumenError> {
    let mut offset = 0usize;
    if payload.is_empty() {
        return Err(image_error("JPEG_INVALID_DHT", "empty DHT marker"));
    }
    while offset < payload.len() {
        let tc_th = payload[offset];
        offset += 1;
        let tc = tc_th >> 4;
        let th = usize::from(tc_th & 0x0F);
        if tc > 1 || th >= 4 {
            return Err(image_error(
                "JPEG_INVALID_DHT",
                format!("invalid DHT class {tc} or table id {th}"),
            ));
        }
        let Some(counts_slice) = payload.get(offset..offset + 16) else {
            return Err(image_error("JPEG_TRUNCATED", "truncated DHT bit counts"));
        };
        offset += 16;
        let mut counts = [0u8; 16];
        counts.copy_from_slice(counts_slice);
        let total_syms: usize = counts.iter().map(|&c| usize::from(c)).sum();
        if total_syms > 256 {
            return Err(image_error(
                "JPEG_INVALID_DHT",
                "DHT symbol count exceeds 256",
            ));
        }
        let Some(symbols) = payload.get(offset..offset + total_syms) else {
            return Err(image_error("JPEG_TRUNCATED", "truncated DHT symbol table"));
        };
        offset += total_syms;

        if tc == 0 && symbols.iter().any(|&s| s > 15) {
            return Err(image_error(
                "JPEG_INVALID_DHT",
                "JPEG DC Huffman category exceeds 15",
            ));
        }

        let table = JpegHuffmanTable::build(&counts, symbols)?;
        if tc == 0 {
            dc_tables[th] = Some(table);
        } else {
            ac_tables[th] = Some(table);
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct ScanComp<'a> {
    frame_idx: usize,
    dc_table: &'a JpegHuffmanTable,
    ac_table: &'a JpegHuffmanTable,
    qt_table: &'a [i32; 64],
}

#[allow(clippy::too_many_arguments)]
fn decode_scan(
    bytes: &[u8],
    start_pos: usize,
    payload: &[u8],
    frame: &FrameHeader,
    qt_tables: &[Option<[i32; 64]>; 4],
    dc_tables: &[Option<JpegHuffmanTable>; 4],
    ac_tables: &[Option<JpegHuffmanTable>; 4],
    restart_interval: usize,
    planes: &mut [Vec<u8>],
) -> Result<usize, LumenError> {
    if payload.is_empty() {
        return Err(image_error("JPEG_INVALID_SOS", "empty SOS header"));
    }
    let ns = usize::from(payload[0]);
    if ns == 0 || ns > frame.components.len() || payload.len() != 4 + 2 * ns {
        return Err(image_error(
            "JPEG_INVALID_SOS",
            "invalid SOS component count or length",
        ));
    }
    let ss = payload[1 + 2 * ns];
    let se = payload[2 + 2 * ns];
    let ah_al = payload[3 + 2 * ns];
    if ss != 0 || se != 63 || ah_al != 0 {
        return Err(image_error(
            "JPEG_UNSUPPORTED_PROGRESSIVE_SCAN",
            format!("unsupported JPEG scan parameters Ss={ss}, Se={se}, AhAl=0x{ah_al:02X}"),
        ));
    }

    let mut scan_comps = Vec::with_capacity(ns);
    for j in 0..ns {
        let cs = payload[1 + 2 * j];
        let td_ta = payload[2 + 2 * j];
        let td = usize::from(td_ta >> 4);
        let ta = usize::from(td_ta & 0x0F);
        let Some(frame_idx) = frame.components.iter().position(|c| c.id == cs) else {
            return Err(image_error(
                "JPEG_INVALID_SOS",
                format!("SOS references unknown component ID {cs}"),
            ));
        };
        if scan_comps
            .iter()
            .any(|sc: &ScanComp<'_>| sc.frame_idx == frame_idx)
        {
            return Err(image_error(
                "JPEG_INVALID_SOS",
                "duplicate component in SOS header",
            ));
        }
        if td >= 4 || ta >= 4 {
            return Err(image_error(
                "JPEG_INVALID_SOS",
                "SOS Huffman table index out of range",
            ));
        }
        let dc_table = dc_tables[td].as_ref().ok_or_else(|| {
            image_error("JPEG_MISSING_DHT", format!("missing DC Huffman table {td}"))
        })?;
        let ac_table = ac_tables[ta].as_ref().ok_or_else(|| {
            image_error("JPEG_MISSING_DHT", format!("missing AC Huffman table {ta}"))
        })?;
        let qt_id = frame.components[frame_idx].qt_id;
        let qt_table = qt_tables[qt_id].as_ref().ok_or_else(|| {
            image_error(
                "JPEG_MISSING_DQT",
                format!("missing quantization table {qt_id}"),
            )
        })?;
        scan_comps.push(ScanComp {
            frame_idx,
            dc_table,
            ac_table,
            qt_table,
        });
    }

    let mut reader = EntropyBitReader::new(bytes, start_pos);
    let mut dc_pred = [0i32; 4];
    let mut rst_seq = 0usize;

    if ns == 1 {
        let sc = scan_comps[0];
        let comp = frame.components[sc.frame_idx];
        let plane_stride = frame.mcu_cols * comp.h * 8;
        let comp_valid_w = (frame.width as usize * comp.h).div_ceil(frame.max_h);
        let comp_valid_h = (frame.height as usize * comp.v).div_ceil(frame.max_v);
        let blocks_x = comp_valid_w.div_ceil(8);
        let blocks_y = comp_valid_h.div_ceil(8);
        let total_blocks = blocks_x * blocks_y;

        for block_idx in 0..total_blocks {
            if restart_interval > 0 && block_idx > 0 && block_idx.is_multiple_of(restart_interval) {
                reader = handle_restart_marker(bytes, reader, &mut rst_seq, &mut dc_pred)?;
            }
            let bx = block_idx % blocks_x;
            let by = block_idx / blocks_x;
            let block = decode_block(
                &mut reader,
                sc.dc_table,
                sc.ac_table,
                sc.qt_table,
                &mut dc_pred[sc.frame_idx],
            )?;
            idct_8x8_into(
                &block,
                &mut planes[sc.frame_idx],
                plane_stride,
                bx * 8,
                by * 8,
            );
        }
    } else {
        let total_mcus = frame.mcu_cols * frame.mcu_rows;
        for mcu_idx in 0..total_mcus {
            if restart_interval > 0 && mcu_idx > 0 && mcu_idx.is_multiple_of(restart_interval) {
                reader = handle_restart_marker(bytes, reader, &mut rst_seq, &mut dc_pred)?;
            }
            let mcu_x = mcu_idx % frame.mcu_cols;
            let mcu_y = mcu_idx / frame.mcu_cols;

            for &sc in &scan_comps {
                let comp = frame.components[sc.frame_idx];
                let plane_stride = frame.mcu_cols * comp.h * 8;
                for vy in 0..comp.v {
                    for hx in 0..comp.h {
                        let block = decode_block(
                            &mut reader,
                            sc.dc_table,
                            sc.ac_table,
                            sc.qt_table,
                            &mut dc_pred[sc.frame_idx],
                        )?;
                        let dst_x = (mcu_x * comp.h + hx) * 8;
                        let dst_y = (mcu_y * comp.v + vy) * 8;
                        idct_8x8_into(
                            &block,
                            &mut planes[sc.frame_idx],
                            plane_stride,
                            dst_x,
                            dst_y,
                        );
                    }
                }
            }
        }
    }

    Ok(reader.finish_segment())
}

#[allow(clippy::too_many_arguments)]
fn decode_progressive_scan(
    bytes: &[u8],
    start_pos: usize,
    payload: &[u8],
    frame: &FrameHeader,
    dc_tables: &[Option<JpegHuffmanTable>; 4],
    ac_tables: &[Option<JpegHuffmanTable>; 4],
    restart_interval: usize,
    prog_coeffs: &mut [Vec<[i16; 64]>],
) -> Result<usize, LumenError> {
    if payload.is_empty() {
        return Err(image_error("JPEG_INVALID_SOS", "empty SOS header"));
    }
    let ns = usize::from(payload[0]);
    if ns == 0 || ns > frame.components.len() || payload.len() != 4 + 2 * ns {
        return Err(image_error(
            "JPEG_INVALID_SOS",
            "invalid SOS component count or length",
        ));
    }
    let ss = usize::from(payload[1 + 2 * ns]);
    let se = usize::from(payload[2 + 2 * ns]);
    let ah_al = payload[3 + 2 * ns];
    let ah = ah_al >> 4;
    let al = ah_al & 0x0F;
    if ss > se || se >= 64 || (ss == 0 && se != 0) || (ss > 0 && ns != 1) || al > 13 {
        return Err(image_error(
            "JPEG_INVALID_SOS",
            format!("invalid progressive SOS parameters Ss={ss}, Se={se}, Ah={ah}, Al={al}"),
        ));
    }

    let mut scan_comps: Vec<(usize, usize, usize)> = Vec::with_capacity(ns);
    for j in 0..ns {
        let cs = payload[1 + 2 * j];
        let td_ta = payload[2 + 2 * j];
        let td = usize::from(td_ta >> 4);
        let ta = usize::from(td_ta & 0x0F);
        let Some(frame_idx) = frame.components.iter().position(|c| c.id == cs) else {
            return Err(image_error(
                "JPEG_INVALID_SOS",
                format!("SOS references unknown component ID {cs}"),
            ));
        };
        if scan_comps.iter().any(|&(idx, _, _)| idx == frame_idx) {
            return Err(image_error(
                "JPEG_INVALID_SOS",
                "duplicate component in SOS header",
            ));
        }
        if td >= 4 || ta >= 4 {
            return Err(image_error(
                "JPEG_INVALID_SOS",
                "SOS Huffman table index out of range",
            ));
        }
        if ss == 0 && ah == 0 && dc_tables[td].is_none() {
            return Err(image_error(
                "JPEG_MISSING_DHT",
                format!("missing DC Huffman table {td}"),
            ));
        }
        if ss > 0 && ac_tables[ta].is_none() {
            return Err(image_error(
                "JPEG_MISSING_DHT",
                format!("missing AC Huffman table {ta}"),
            ));
        }
        scan_comps.push((frame_idx, td, ta));
    }

    let mut reader = EntropyBitReader::new(bytes, start_pos);
    let mut dc_pred = [0i32; 4];
    let mut rst_seq = 0usize;
    let mut eob_run = 0u32;

    if ss == 0 {
        // DC scan (first pass ah == 0, or successive approximation ah > 0)
        if ns == 1 {
            let (frame_idx, td, _) = scan_comps[0];
            let comp = frame.components[frame_idx];
            let block_stride = frame.mcu_cols * comp.h;
            let comp_valid_w = (frame.width as usize * comp.h).div_ceil(frame.max_h);
            let comp_valid_h = (frame.height as usize * comp.v).div_ceil(frame.max_v);
            let blocks_x = comp_valid_w.div_ceil(8);
            let blocks_y = comp_valid_h.div_ceil(8);
            let total_blocks = blocks_x * blocks_y;
            for block_idx in 0..total_blocks {
                if restart_interval > 0
                    && block_idx > 0
                    && block_idx.is_multiple_of(restart_interval)
                {
                    reader = handle_restart_marker(bytes, reader, &mut rst_seq, &mut dc_pred)?;
                }
                let bx = block_idx % blocks_x;
                let by = block_idx / blocks_x;
                let block = &mut prog_coeffs[frame_idx][by * block_stride + bx];
                if ah == 0 {
                    let dc_table = dc_tables[td].as_ref().ok_or_else(|| {
                        image_error("JPEG_MISSING_DHT", format!("missing DC Huffman table {td}"))
                    })?;
                    let dc_cat = reader.decode_huffman(dc_table)?;
                    if dc_cat > 11 {
                        return Err(image_error(
                            "JPEG_INVALID_DC_CATEGORY",
                            format!("invalid JPEG DC category {dc_cat}"),
                        ));
                    }
                    let dc_bits = reader.read_bits(dc_cat)?;
                    let dc_diff = extend_sign(dc_bits, dc_cat);
                    dc_pred[frame_idx] = dc_pred[frame_idx].wrapping_add(dc_diff);
                    block[0] = (dc_pred[frame_idx].wrapping_shl(u32::from(al))) as i16;
                } else {
                    let bit = reader.read_bits(1)?;
                    if bit != 0 {
                        block[0] |= 1i16 << al;
                    }
                }
            }
        } else {
            let total_mcus = frame.mcu_cols * frame.mcu_rows;
            for mcu_idx in 0..total_mcus {
                if restart_interval > 0 && mcu_idx > 0 && mcu_idx.is_multiple_of(restart_interval) {
                    reader = handle_restart_marker(bytes, reader, &mut rst_seq, &mut dc_pred)?;
                }
                let mcu_x = mcu_idx % frame.mcu_cols;
                let mcu_y = mcu_idx / frame.mcu_cols;
                for &(frame_idx, td, _) in &scan_comps {
                    let comp = frame.components[frame_idx];
                    let block_stride = frame.mcu_cols * comp.h;
                    for vy in 0..comp.v {
                        for hx in 0..comp.h {
                            let bx = mcu_x * comp.h + hx;
                            let by = mcu_y * comp.v + vy;
                            let block = &mut prog_coeffs[frame_idx][by * block_stride + bx];
                            if ah == 0 {
                                let dc_table = dc_tables[td].as_ref().ok_or_else(|| {
                                    image_error(
                                        "JPEG_MISSING_DHT",
                                        format!("missing DC Huffman table {td}"),
                                    )
                                })?;
                                let dc_cat = reader.decode_huffman(dc_table)?;
                                if dc_cat > 11 {
                                    return Err(image_error(
                                        "JPEG_INVALID_DC_CATEGORY",
                                        format!("invalid JPEG DC category {dc_cat}"),
                                    ));
                                }
                                let dc_bits = reader.read_bits(dc_cat)?;
                                let dc_diff = extend_sign(dc_bits, dc_cat);
                                dc_pred[frame_idx] = dc_pred[frame_idx].wrapping_add(dc_diff);
                                block[0] = (dc_pred[frame_idx].wrapping_shl(u32::from(al))) as i16;
                            } else {
                                let bit = reader.read_bits(1)?;
                                if bit != 0 {
                                    block[0] |= 1i16 << al;
                                }
                            }
                        }
                    }
                }
            }
        }
    } else {
        // AC scan (always single-component)
        let (frame_idx, _, ta) = scan_comps[0];
        let ac_table = ac_tables[ta].as_ref().ok_or_else(|| {
            image_error("JPEG_MISSING_DHT", format!("missing AC Huffman table {ta}"))
        })?;
        let comp = frame.components[frame_idx];
        let block_stride = frame.mcu_cols * comp.h;
        let comp_valid_w = (frame.width as usize * comp.h).div_ceil(frame.max_h);
        let comp_valid_h = (frame.height as usize * comp.v).div_ceil(frame.max_v);
        let blocks_x = comp_valid_w.div_ceil(8);
        let blocks_y = comp_valid_h.div_ceil(8);
        let total_blocks = blocks_x * blocks_y;
        let plus = 1i16 << al;
        let minus = -(1i16 << al);

        for block_idx in 0..total_blocks {
            if restart_interval > 0 && block_idx > 0 && block_idx.is_multiple_of(restart_interval) {
                reader = handle_restart_marker(bytes, reader, &mut rst_seq, &mut dc_pred)?;
                eob_run = 0;
            }
            let bx = block_idx % blocks_x;
            let by = block_idx / blocks_x;
            let block = &mut prog_coeffs[frame_idx][by * block_stride + bx];

            if ah == 0 {
                if eob_run > 0 {
                    eob_run -= 1;
                    continue;
                }
                let mut k = ss;
                while k <= se {
                    let rs = reader.decode_huffman(ac_table)?;
                    let run = usize::from(rs >> 4);
                    let size = rs & 0x0F;
                    if size == 0 {
                        if run == 15 {
                            k += 16;
                            continue;
                        }
                        let extra = reader.read_bits(run as u8)? as u32;
                        eob_run = (1u32 << run) + extra - 1;
                        break;
                    }
                    if size > 11 {
                        return Err(image_error(
                            "JPEG_INVALID_AC_CATEGORY",
                            format!("invalid JPEG AC magnitude category {size}"),
                        ));
                    }
                    k += run;
                    if k > se {
                        return Err(image_error(
                            "JPEG_INVALID_AC_RUN",
                            "JPEG progressive AC zero-run overflows spectral band",
                        ));
                    }
                    let ac_bits = reader.read_bits(size)?;
                    let val = extend_sign(ac_bits, size);
                    block[k] = (val.wrapping_shl(u32::from(al))) as i16;
                    k += 1;
                }
            } else {
                let mut k = ss;
                if eob_run == 0 {
                    while k <= se {
                        let rs = reader.decode_huffman(ac_table)?;
                        let mut run = usize::from(rs >> 4);
                        let size = rs & 0x0F;
                        if size == 0 {
                            if run == 15 {
                                let mut zeros_to_skip = 16usize;
                                while k <= se {
                                    if block[k] != 0 {
                                        refine_nonzero(&mut reader, &mut block[k], plus, minus)?;
                                    } else {
                                        if zeros_to_skip == 1 {
                                            k += 1;
                                            break;
                                        }
                                        zeros_to_skip -= 1;
                                    }
                                    k += 1;
                                }
                                continue;
                            }
                            let extra = reader.read_bits(run as u8)? as u32;
                            eob_run = (1u32 << run) + extra;
                            break;
                        }
                        if size != 1 {
                            return Err(image_error(
                                "JPEG_INVALID_AC_SYMBOL",
                                format!("invalid progressive AC refine symbol 0x{rs:02X}"),
                            ));
                        }
                        let sign_bit = reader.read_bits(1)?;
                        let new_val = if sign_bit != 0 { plus } else { minus };
                        while k <= se {
                            if block[k] != 0 {
                                refine_nonzero(&mut reader, &mut block[k], plus, minus)?;
                            } else if run == 0 {
                                block[k] = new_val;
                                k += 1;
                                break;
                            } else {
                                run -= 1;
                            }
                            k += 1;
                        }
                    }
                }
                if eob_run > 0 {
                    while k <= se {
                        if block[k] != 0 {
                            refine_nonzero(&mut reader, &mut block[k], plus, minus)?;
                        }
                        k += 1;
                    }
                    eob_run -= 1;
                }
            }
        }
    }

    Ok(reader.finish_segment())
}

#[inline]
fn refine_nonzero(
    reader: &mut EntropyBitReader<'_>,
    coeff: &mut i16,
    plus: i16,
    minus: i16,
) -> Result<(), LumenError> {
    let bit = reader.read_bits(1)?;
    if bit != 0 && (coeff.unsigned_abs() & (plus as u16)) == 0 {
        *coeff = coeff.wrapping_add(if *coeff >= 0 { plus } else { minus });
    }
    Ok(())
}

fn finalize_progressive_planes(
    frame: &FrameHeader,
    qt_tables: &[Option<[i32; 64]>; 4],
    prog_coeffs: &[Vec<[i16; 64]>],
    planes: &mut [Vec<u8>],
) -> Result<(), LumenError> {
    for (comp_idx, comp) in frame.components.iter().enumerate() {
        let qt = qt_tables[comp.qt_id].as_ref().ok_or_else(|| {
            image_error(
                "JPEG_MISSING_DQT",
                format!("missing quantization table {}", comp.qt_id),
            )
        })?;
        let block_stride = frame.mcu_cols * comp.h;
        let block_rows = frame.mcu_rows * comp.v;
        let plane_stride = block_stride * 8;
        let coeffs = &prog_coeffs[comp_idx];
        for by in 0..block_rows {
            for bx in 0..block_stride {
                let block = &coeffs[by * block_stride + bx];
                let mut dequant = [0i32; 64];
                for idx in 0..64 {
                    dequant[usize::from(ZIGZAG[idx])] = i32::from(block[idx]).wrapping_mul(qt[idx]);
                }
                idct_8x8_into(
                    &dequant,
                    &mut planes[comp_idx],
                    plane_stride,
                    bx * 8,
                    by * 8,
                );
            }
        }
    }
    Ok(())
}

fn handle_restart_marker<'a>(
    bytes: &'a [u8],
    mut reader: EntropyBitReader<'a>,
    rst_seq: &mut usize,
    dc_pred: &mut [i32; 4],
) -> Result<EntropyBitReader<'a>, LumenError> {
    let mut pos = reader.finish_segment();
    if bytes.get(pos) != Some(&0xFF) {
        return Err(image_error(
            "JPEG_BAD_RST_MARKER",
            "expected JPEG restart marker",
        ));
    }
    while pos + 1 < bytes.len() && bytes[pos + 1] == 0xFF {
        pos += 1;
    }
    let Some(&marker) = bytes.get(pos + 1) else {
        return Err(image_error(
            "JPEG_TRUNCATED",
            "truncated JPEG restart marker",
        ));
    };
    let expected = 0xD0 + ((*rst_seq & 7) as u8);
    if marker != expected {
        return Err(image_error(
            "JPEG_BAD_RST_MARKER",
            format!(
                "expected JPEG RST{} (0x{expected:02X}), got 0x{marker:02X}",
                *rst_seq & 7
            ),
        ));
    }
    *rst_seq += 1;
    *dc_pred = [0i32; 4];
    Ok(EntropyBitReader::new(bytes, pos + 2))
}

#[inline]
fn extend_sign(val: i32, nbits: u8) -> i32 {
    if nbits == 0 {
        return 0;
    }
    let threshold = 1i32 << (nbits - 1);
    if val < threshold {
        val - ((1i32 << nbits) - 1)
    } else {
        val
    }
}

fn decode_block(
    reader: &mut EntropyBitReader<'_>,
    dc_table: &JpegHuffmanTable,
    ac_table: &JpegHuffmanTable,
    qt: &[i32; 64],
    dc_pred: &mut i32,
) -> Result<[i32; 64], LumenError> {
    let mut coeffs_zz = [0i32; 64];

    let dc_cat = reader.decode_huffman(dc_table)?;
    if dc_cat > 11 {
        return Err(image_error(
            "JPEG_INVALID_DC_CATEGORY",
            format!("invalid JPEG DC category {dc_cat}"),
        ));
    }
    let dc_bits = reader.read_bits(dc_cat)?;
    let dc_diff = extend_sign(dc_bits, dc_cat);
    *dc_pred = dc_pred.wrapping_add(dc_diff);
    coeffs_zz[0] = *dc_pred;

    let mut k = 1usize;
    while k < 64 {
        let rs = reader.decode_huffman(ac_table)?;
        if rs == 0x00 {
            break;
        }
        let run = usize::from(rs >> 4);
        let size = rs & 0x0F;
        if size == 0 {
            if run == 15 {
                k += 16;
                if k > 64 {
                    return Err(image_error(
                        "JPEG_INVALID_AC_RUN",
                        "JPEG AC ZRL run overflows 8x8 block",
                    ));
                }
                continue;
            }
            return Err(image_error(
                "JPEG_INVALID_AC_SYMBOL",
                format!("invalid JPEG AC symbol 0x{rs:02X}"),
            ));
        }
        if size > 11 {
            return Err(image_error(
                "JPEG_INVALID_AC_CATEGORY",
                format!("invalid JPEG AC magnitude category {size}"),
            ));
        }
        k += run;
        if k >= 64 {
            return Err(image_error(
                "JPEG_INVALID_AC_RUN",
                "JPEG AC zero-run overflows 8x8 block",
            ));
        }
        let ac_bits = reader.read_bits(size)?;
        coeffs_zz[k] = extend_sign(ac_bits, size);
        k += 1;
    }

    let mut dequant = [0i32; 64];
    for idx in 0..64 {
        dequant[usize::from(ZIGZAG[idx])] = coeffs_zz[idx].wrapping_mul(qt[idx]);
    }
    Ok(dequant)
}

fn idct_8x8_into(
    block: &[i32; 64],
    out_plane: &mut [u8],
    stride: usize,
    dst_x: usize,
    dst_y: usize,
) {
    let t = cos_table();
    let mut tmp = [0.0f64; 64];

    for v in 0..8 {
        let row = v * 8;
        for x in 0..8 {
            let mut sum = 0.0f64;
            for u in 0..8 {
                sum += f64::from(block[row + u]) * t[x][u];
            }
            tmp[row + x] = sum;
        }
    }

    for (y, t_row) in t.iter().enumerate() {
        let out_row = (dst_y + y) * stride + dst_x;
        for x in 0..8 {
            let mut sum = 0.0f64;
            for v in 0..8 {
                sum += tmp[v * 8 + x] * t_row[v];
            }
            out_plane[out_row + x] = (sum + 128.0).round().clamp(0.0, 255.0) as u8;
        }
    }
}

struct PlaneView<'a> {
    data: &'a [u8],
    stride: usize,
    valid_w: usize,
    valid_h: usize,
    h: usize,
    v: usize,
}

fn sample_component_bilinear(
    view: &PlaneView<'_>,
    max_h: usize,
    max_v: usize,
    x: usize,
    y: usize,
) -> f64 {
    if view.h == max_h && view.v == max_v {
        return f64::from(view.data[y * view.stride + x]);
    }

    let src_x = ((x as f64 + 0.5) * (view.h as f64 / max_h as f64) - 0.5)
        .clamp(0.0, view.valid_w.saturating_sub(1) as f64);
    let src_y = ((y as f64 + 0.5) * (view.v as f64 / max_v as f64) - 0.5)
        .clamp(0.0, view.valid_h.saturating_sub(1) as f64);

    let x0 = src_x.floor() as usize;
    let y0 = src_y.floor() as usize;
    let x1 = (x0 + 1).min(view.valid_w - 1);
    let y1 = (y0 + 1).min(view.valid_h - 1);
    let fx = src_x - (x0 as f64);
    let fy = src_y - (y0 as f64);

    let s00 = f64::from(view.data[y0 * view.stride + x0]);
    let s10 = f64::from(view.data[y0 * view.stride + x1]);
    let s01 = f64::from(view.data[y1 * view.stride + x0]);
    let s11 = f64::from(view.data[y1 * view.stride + x1]);

    let top = s00 + (s10 - s00) * fx;
    let bot = s01 + (s11 - s01) * fx;
    top + (bot - top) * fy
}

fn assemble_rgba(frame: &FrameHeader, planes: &[Vec<u8>]) -> Vec<u8> {
    let width = frame.width as usize;
    let height = frame.height as usize;
    let mut rgba = Vec::with_capacity(frame.rgba_byte_len);

    if frame.components.len() == 1 {
        let comp = frame.components[0];
        let stride = frame.mcu_cols * comp.h * 8;
        let plane = &planes[0];
        for y in 0..height {
            let row = &plane[y * stride..y * stride + width];
            for &g in row {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
        return rgba;
    }

    let c0 = frame.components[0];
    let c1 = frame.components[1];
    let c2 = frame.components[2];

    let s0 = frame.mcu_cols * c0.h * 8;
    let s1 = frame.mcu_cols * c1.h * 8;
    let s2 = frame.mcu_cols * c2.h * 8;

    let fast_444 = c0.h == frame.max_h
        && c0.v == frame.max_v
        && c1.h == frame.max_h
        && c1.v == frame.max_v
        && c2.h == frame.max_h
        && c2.v == frame.max_v;

    if fast_444 {
        for y in 0..height {
            let off0 = y * s0;
            let off1 = y * s1;
            let off2 = y * s2;
            for x in 0..width {
                let y_val = f64::from(planes[0][off0 + x]);
                let cb = f64::from(planes[1][off1 + x]) - 128.0;
                let cr = f64::from(planes[2][off2 + x]) - 128.0;
                let r = (y_val + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
                let g = (y_val - 0.344_136 * cb - 0.714_136 * cr)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let b = (y_val + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        return rgba;
    }

    let v0 = PlaneView {
        data: &planes[0],
        stride: s0,
        valid_w: (width * c0.h).div_ceil(frame.max_h),
        valid_h: (height * c0.v).div_ceil(frame.max_v),
        h: c0.h,
        v: c0.v,
    };
    let v1 = PlaneView {
        data: &planes[1],
        stride: s1,
        valid_w: (width * c1.h).div_ceil(frame.max_h),
        valid_h: (height * c1.v).div_ceil(frame.max_v),
        h: c1.h,
        v: c1.v,
    };
    let v2 = PlaneView {
        data: &planes[2],
        stride: s2,
        valid_w: (width * c2.h).div_ceil(frame.max_h),
        valid_h: (height * c2.v).div_ceil(frame.max_v),
        h: c2.h,
        v: c2.v,
    };

    for y in 0..height {
        for x in 0..width {
            let y_val = sample_component_bilinear(&v0, frame.max_h, frame.max_v, x, y);
            let cb = sample_component_bilinear(&v1, frame.max_h, frame.max_v, x, y) - 128.0;
            let cr = sample_component_bilinear(&v2, frame.max_h, frame.max_v, x, y) - 128.0;

            let r = (y_val + 1.402 * cr).round().clamp(0.0, 255.0) as u8;
            let g = (y_val - 0.344_136 * cb - 0.714_136 * cr)
                .round()
                .clamp(0.0, 255.0) as u8;
            let b = (y_val + 1.772 * cb).round().clamp(0.0, 255.0) as u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    rgba
}

// ---------------------------------------------------------------------------
// Baseline 4:4:4 JPEG test encoder (ITU-T T.81 + JFIF APP0)
// ---------------------------------------------------------------------------

struct EncodeHuffmanTable {
    codes: [u16; 256],
    lengths: [u8; 256],
}

impl EncodeHuffmanTable {
    fn from_spec(counts: &[u8; 16], symbols: &[u8]) -> Self {
        let mut codes = [0u16; 256];
        let mut lengths = [0u8; 256];
        let mut code = 0u32;
        let mut idx = 0usize;
        for (len_minus_1, &cnt) in counts.iter().enumerate() {
            let len = (len_minus_1 + 1) as u8;
            for _ in 0..cnt {
                let sym = usize::from(symbols[idx]);
                codes[sym] = code as u16;
                lengths[sym] = len;
                code += 1;
                idx += 1;
            }
            code <<= 1;
        }
        Self { codes, lengths }
    }
}

struct JpegBitWriter {
    out: Vec<u8>,
    bit_buf: u32,
    bit_cnt: u8,
}

impl JpegBitWriter {
    fn new(capacity: usize) -> Self {
        Self {
            out: Vec::with_capacity(capacity),
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    fn write_bits(&mut self, bits: u16, len: u8) {
        if len == 0 {
            return;
        }
        let mask = (1u32 << len) - 1;
        self.bit_buf = (self.bit_buf << len) | (u32::from(bits) & mask);
        self.bit_cnt += len;
        while self.bit_cnt >= 8 {
            self.bit_cnt -= 8;
            let byte = ((self.bit_buf >> self.bit_cnt) & 0xFF) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0x00);
            }
        }
    }

    fn flush_with_ones(&mut self) {
        if self.bit_cnt > 0 {
            let pad_bits = 8 - self.bit_cnt;
            let pad_val = (1u16 << pad_bits) - 1;
            self.write_bits(pad_val, pad_bits);
        }
    }
}

fn bit_category_and_value(val: i32) -> (u8, u16) {
    if val == 0 {
        return (0, 0);
    }
    let abs = val.unsigned_abs();
    let nbits = (32 - abs.leading_zeros()) as u8;
    let encoded = if val > 0 {
        val as u16
    } else {
        (((1i32 << nbits) - 1) + val) as u16
    };
    (nbits, encoded)
}

fn fdct_8x8(block: &[f64; 64]) -> [f64; 64] {
    let t = cos_table();
    let mut tmp = [0.0f64; 64];
    let mut out = [0.0f64; 64];

    for y in 0..8 {
        let row = y * 8;
        for u in 0..8 {
            let mut sum = 0.0f64;
            for x in 0..8 {
                sum += block[row + x] * t[x][u];
            }
            tmp[row + u] = sum;
        }
    }

    for v in 0..8 {
        for u in 0..8 {
            let mut sum = 0.0f64;
            for y in 0..8 {
                sum += tmp[y * 8 + u] * t[y][v];
            }
            out[v * 8 + u] = sum;
        }
    }
    out
}

fn scale_qt_for_test(base: &[u16; 64]) -> [u8; 64] {
    let mut out = [0u8; 64];
    for (i, &val) in base.iter().enumerate() {
        // High quality (~95) keeps entries >= 2 so DC/AC categories stay well inside baseline bounds.
        let scaled = ((u32::from(val) * 10 + 50) / 100).clamp(2, 255);
        out[i] = scaled as u8;
    }
    out
}

fn encode_8x8_block(
    bw: &mut JpegBitWriter,
    samples: &[f64; 64],
    qt_row_major: &[u8; 64],
    dc_table: &EncodeHuffmanTable,
    ac_table: &EncodeHuffmanTable,
    dc_pred: &mut i32,
) {
    let dct = fdct_8x8(samples);
    let mut coeffs_zz = [0i32; 64];
    for (k, &zz_idx) in ZIGZAG.iter().enumerate() {
        let idx = usize::from(zz_idx);
        coeffs_zz[k] = (dct[idx] / f64::from(qt_row_major[idx])).round() as i32;
    }

    let dc_diff = coeffs_zz[0] - *dc_pred;
    *dc_pred = coeffs_zz[0];
    let (dc_cat, dc_bits) = bit_category_and_value(dc_diff);
    let dc_idx = usize::from(dc_cat);
    bw.write_bits(dc_table.codes[dc_idx], dc_table.lengths[dc_idx]);
    if dc_cat > 0 {
        bw.write_bits(dc_bits, dc_cat);
    }

    let mut last_nonzero = 63usize;
    while last_nonzero > 0 && coeffs_zz[last_nonzero] == 0 {
        last_nonzero -= 1;
    }

    let mut zero_run = 0usize;
    for &coeff in &coeffs_zz[1..=last_nonzero] {
        if coeff == 0 {
            zero_run += 1;
            if zero_run == 16 {
                bw.write_bits(ac_table.codes[0xF0], ac_table.lengths[0xF0]);
                zero_run = 0;
            }
            continue;
        }
        let (size, bits) = bit_category_and_value(coeff);
        let sym = (zero_run << 4) | usize::from(size);
        bw.write_bits(ac_table.codes[sym], ac_table.lengths[sym]);
        bw.write_bits(bits, size);
        zero_run = 0;
    }

    if last_nonzero < 63 {
        bw.write_bits(ac_table.codes[0x00], ac_table.lengths[0x00]);
    }
}

fn write_dqt_segment(out: &mut Vec<u8>, id: u8, qt_row_major: &[u8; 64]) {
    out.extend_from_slice(&[0xFF, 0xDB, 0x00, 67, id & 0x0F]);
    for &zz in &ZIGZAG {
        out.push(qt_row_major[usize::from(zz)]);
    }
}

fn write_dht_segment(out: &mut Vec<u8>, class: u8, id: u8, counts: &[u8; 16], symbols: &[u8]) {
    let seg_len = (2 + 1 + 16 + symbols.len()) as u16;
    out.extend_from_slice(&[0xFF, 0xC4]);
    out.extend_from_slice(&seg_len.to_be_bytes());
    out.push(((class & 0x0F) << 4) | (id & 0x0F));
    out.extend_from_slice(counts);
    out.extend_from_slice(symbols);
}

/// Encodes an RGBA8 image into a valid baseline 4:4:4 JPEG (`SOF0`) byte stream.
pub(crate) fn encode_test_jpeg(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert!(
        width > 0 && height > 0 && width <= 65_535 && height <= 65_535,
        "JPEG test encoder requires 1..=65535 dimensions"
    );
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
        .expect("rgba length overflow");
    assert_eq!(
        rgba.len(),
        expected_len,
        "rgba buffer length must match width * height * 4"
    );

    let w = width as usize;
    let h = height as usize;
    let mut y_plane = vec![0.0f64; w * h];
    let mut cb_plane = vec![0.0f64; w * h];
    let mut cr_plane = vec![0.0f64; w * h];

    for (i, px) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let r = f64::from(px[0]);
        let g = f64::from(px[1]);
        let b = f64::from(px[2]);
        y_plane[i] = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
        cb_plane[i] = -0.168_736 * r - 0.331_264 * g + 0.5 * b;
        cr_plane[i] = 0.5 * r - 0.418_688 * g - 0.081_312 * b;
    }

    let qt_lum = scale_qt_for_test(&STD_QT_LUM);
    let qt_chr = scale_qt_for_test(&STD_QT_CHR);
    let dc_lum = EncodeHuffmanTable::from_spec(&STD_DC_LUM_BITS, &STD_DC_LUM_VAL);
    let dc_chr = EncodeHuffmanTable::from_spec(&STD_DC_CHR_BITS, &STD_DC_CHR_VAL);
    let ac_lum = EncodeHuffmanTable::from_spec(&STD_AC_LUM_BITS, &STD_AC_LUM_VAL);
    let ac_chr = EncodeHuffmanTable::from_spec(&STD_AC_CHR_BITS, &STD_AC_CHR_VAL);

    let mut bw = JpegBitWriter::new(w * h + 1024);

    // SOI
    bw.out.extend_from_slice(&JPEG_SOI);
    // APP0 (JFIF 1.01)
    bw.out.extend_from_slice(&[
        0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00,
        0x01, 0x00, 0x00,
    ]);
    // DQT
    write_dqt_segment(&mut bw.out, 0, &qt_lum);
    write_dqt_segment(&mut bw.out, 1, &qt_chr);
    // SOF0 (4:4:4)
    bw.out.extend_from_slice(&[0xFF, 0xC0, 0x00, 17, 8]);
    bw.out.extend_from_slice(&(height as u16).to_be_bytes());
    bw.out.extend_from_slice(&(width as u16).to_be_bytes());
    bw.out
        .extend_from_slice(&[3, 1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);
    // DHT
    write_dht_segment(&mut bw.out, 0, 0, &STD_DC_LUM_BITS, &STD_DC_LUM_VAL);
    write_dht_segment(&mut bw.out, 1, 0, &STD_AC_LUM_BITS, &STD_AC_LUM_VAL);
    write_dht_segment(&mut bw.out, 0, 1, &STD_DC_CHR_BITS, &STD_DC_CHR_VAL);
    write_dht_segment(&mut bw.out, 1, 1, &STD_AC_CHR_BITS, &STD_AC_CHR_VAL);
    // SOS
    bw.out.extend_from_slice(&[
        0xFF, 0xDA, 0x00, 12, 3, 1, 0x00, 2, 0x11, 3, 0x11, 0x00, 0x3F, 0x00,
    ]);

    let mcu_cols = w.div_ceil(8);
    let mcu_rows = h.div_ceil(8);
    let mut dc_y = 0i32;
    let mut dc_cb = 0i32;
    let mut dc_cr = 0i32;

    let mut block_y = [0.0f64; 64];
    let mut block_cb = [0.0f64; 64];
    let mut block_cr = [0.0f64; 64];

    for my in 0..mcu_rows {
        for mx in 0..mcu_cols {
            for sy in 0..8 {
                let py = (my * 8 + sy).min(h - 1);
                for sx in 0..8 {
                    let px = (mx * 8 + sx).min(w - 1);
                    let p_idx = py * w + px;
                    let b_idx = sy * 8 + sx;
                    block_y[b_idx] = y_plane[p_idx];
                    block_cb[b_idx] = cb_plane[p_idx];
                    block_cr[b_idx] = cr_plane[p_idx];
                }
            }
            encode_8x8_block(&mut bw, &block_y, &qt_lum, &dc_lum, &ac_lum, &mut dc_y);
            encode_8x8_block(&mut bw, &block_cb, &qt_chr, &dc_chr, &ac_chr, &mut dc_cb);
            encode_8x8_block(&mut bw, &block_cr, &qt_chr, &dc_chr, &ac_chr, &mut dc_cr);
        }
    }

    bw.flush_with_ones();
    bw.out.extend_from_slice(&[0xFF, 0xD9]);
    bw.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_jpeg;
    use lumen_error::{ErrorTier, ScopedThreadLogDir, Subsystem};

    #[test]
    fn standard_huffman_tables_have_valid_kraft_sums_and_complete_symbols() {
        for (counts, syms) in [
            (&STD_DC_LUM_BITS, STD_DC_LUM_VAL.as_slice()),
            (&STD_DC_CHR_BITS, STD_DC_CHR_VAL.as_slice()),
            (&STD_AC_LUM_BITS, STD_AC_LUM_VAL.as_slice()),
            (&STD_AC_CHR_BITS, STD_AC_CHR_VAL.as_slice()),
        ] {
            let total: usize = counts.iter().map(|&c| usize::from(c)).sum();
            assert_eq!(total, syms.len());
            let _ = JpegHuffmanTable::build(counts, syms).expect("standard DHT must be valid");
        }
        // Verify AC tables cover EOB, ZRL, and all (run 0..=15, size 1..=10).
        for ac in [&STD_AC_LUM_VAL, &STD_AC_CHR_VAL] {
            assert!(ac.contains(&0x00));
            assert!(ac.contains(&0xF0));
            for run in 0..=15u8 {
                for size in 1..=10u8 {
                    let sym = (run << 4) | size;
                    assert!(ac.contains(&sym), "missing AC symbol 0x{sym:02X}");
                }
            }
        }
    }

    #[test]
    fn fdct_and_idct_are_exact_inverses() {
        let mut block = [0.0f64; 64];
        for (i, cell) in block.iter_mut().enumerate() {
            *cell = ((i * 37) % 255) as f64 - 128.0;
        }
        let dct = fdct_8x8(&block);
        let mut coeffs = [0i32; 64];
        for i in 0..64 {
            coeffs[i] = dct[i].round() as i32;
        }
        let mut out = [0u8; 64];
        idct_8x8_into(&coeffs, &mut out, 8, 0, 0);
        for i in 0..64 {
            let expected = (block[i] + 128.0) as u8;
            assert!(
                out[i].abs_diff(expected) <= 1,
                "idx {i}: expected {expected}, got {}",
                out[i]
            );
        }
    }

    #[test]
    fn roundtrip_jpeg_multiple_and_non_multiple_of_eight_dimensions() {
        let limits = ResourceLimits::strict_for_tests();
        for (w, h) in [(1, 1), (8, 8), (13, 9), (24, 16)] {
            let mut rgba = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h {
                for x in 0..w {
                    let r = ((x * 200 / w.max(1) + y * 55 / h.max(1)) % 256) as u8;
                    let g = ((y * 200 / h.max(1) + x * 45 / w.max(1)) % 256) as u8;
                    let b = (255usize.saturating_sub((x * 160 / w.max(1)) as usize)) as u8;
                    rgba.extend_from_slice(&[r, g, b, 255]);
                }
            }

            let jpg = encode_test_jpeg(w, h, &rgba);
            let decoded = decode_jpeg(&jpg, &limits).expect("jpeg roundtrip decode must succeed");
            assert_eq!(decoded.width, w);
            assert_eq!(decoded.height, h);
            assert_eq!(decoded.format, ImageFormat::Jpeg);
            assert_eq!(decoded.rgba_pixels.len(), rgba.len());

            for (i, (orig, dec)) in rgba
                .as_chunks::<4>()
                .0
                .iter()
                .zip(decoded.rgba_pixels.as_chunks::<4>().0.iter())
                .enumerate()
            {
                assert_eq!(dec[3], 255, "alpha must be opaque at pixel {i}");
                let dr = orig[0].abs_diff(dec[0]);
                let dg = orig[1].abs_diff(dec[1]);
                let db = orig[2].abs_diff(dec[2]);
                assert!(
                    dr <= 12 && dg <= 12 && db <= 12,
                    "pixel {i} ({w}x{h}) color error too high: orig={orig:?}, dec={dec:?}"
                );
            }
        }
    }

    #[test]
    fn decodes_subsampled_420_grayscale_and_restart_interval_jpegs() {
        let limits = ResourceLimits::strict_for_tests();

        // Build a valid 1-component (grayscale) 16x8 JPEG with DRI=1 (RST0 between the two blocks)
        let qt = scale_qt_for_test(&STD_QT_LUM);
        let dc_tbl = EncodeHuffmanTable::from_spec(&STD_DC_LUM_BITS, &STD_DC_LUM_VAL);
        let ac_tbl = EncodeHuffmanTable::from_spec(&STD_AC_LUM_BITS, &STD_AC_LUM_VAL);

        let mut bw = JpegBitWriter::new(256);
        bw.out.extend_from_slice(&JPEG_SOI);
        write_dqt_segment(&mut bw.out, 0, &qt);
        // SOF0: 16x8, 1 component (id=1, 1x1, qt=0)
        bw.out
            .extend_from_slice(&[0xFF, 0xC0, 0x00, 11, 8, 0, 8, 0, 16, 1, 1, 0x11, 0]);
        write_dht_segment(&mut bw.out, 0, 0, &STD_DC_LUM_BITS, &STD_DC_LUM_VAL);
        write_dht_segment(&mut bw.out, 1, 0, &STD_AC_LUM_BITS, &STD_AC_LUM_VAL);
        // DRI = 1
        bw.out.extend_from_slice(&[0xFF, 0xDD, 0x00, 4, 0, 1]);
        // SOS: 1 component
        bw.out
            .extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 1, 0x00, 0x00, 0x3F, 0x00]);

        let block_a = [-40.0f64; 64];
        let block_b = [40.0f64; 64];
        let mut pred = 0i32;
        encode_8x8_block(&mut bw, &block_a, &qt, &dc_tbl, &ac_tbl, &mut pred);
        bw.flush_with_ones();
        bw.out.extend_from_slice(&[0xFF, 0xD0]); // RST0
        pred = 0; // Reset predictor on restart interval
        encode_8x8_block(&mut bw, &block_b, &qt, &dc_tbl, &ac_tbl, &mut pred);
        bw.flush_with_ones();
        bw.out.extend_from_slice(&[0xFF, 0xD9]);

        let dec_gray = decode_jpeg(&bw.out, &limits).expect("grayscale+DRI JPEG must decode");
        assert_eq!(dec_gray.width, 16);
        assert_eq!(dec_gray.height, 8);
        // Left half ~88, right half ~168
        assert!(dec_gray.rgba_pixels[0].abs_diff(88) <= 4);
        assert!(dec_gray.rgba_pixels[8 * 4].abs_diff(168) <= 4);

        // Build a valid 4:2:0 (Y=2x2, Cb=1x1, Cr=1x1) 16x16 JPEG
        let qt_c = scale_qt_for_test(&STD_QT_CHR);
        let dc_c = EncodeHuffmanTable::from_spec(&STD_DC_CHR_BITS, &STD_DC_CHR_VAL);
        let ac_c = EncodeHuffmanTable::from_spec(&STD_AC_CHR_BITS, &STD_AC_CHR_VAL);

        let mut bw420 = JpegBitWriter::new(512);
        bw420.out.extend_from_slice(&JPEG_SOI);
        write_dqt_segment(&mut bw420.out, 0, &qt);
        write_dqt_segment(&mut bw420.out, 1, &qt_c);
        // SOF0: 16x16, Y(0x22), Cb(0x11), Cr(0x11)
        bw420.out.extend_from_slice(&[
            0xFF, 0xC0, 0x00, 17, 8, 0, 16, 0, 16, 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1,
        ]);
        write_dht_segment(&mut bw420.out, 0, 0, &STD_DC_LUM_BITS, &STD_DC_LUM_VAL);
        write_dht_segment(&mut bw420.out, 1, 0, &STD_AC_LUM_BITS, &STD_AC_LUM_VAL);
        write_dht_segment(&mut bw420.out, 0, 1, &STD_DC_CHR_BITS, &STD_DC_CHR_VAL);
        write_dht_segment(&mut bw420.out, 1, 1, &STD_AC_CHR_BITS, &STD_AC_CHR_VAL);
        bw420.out.extend_from_slice(&[
            0xFF, 0xDA, 0x00, 12, 3, 1, 0x00, 2, 0x11, 3, 0x11, 0x00, 0x3F, 0x00,
        ]);

        let y_flat = [0.0f64; 64]; // Y=128
        let cb_flat = [-60.0f64; 64];
        let cr_flat = [60.0f64; 64];
        let (mut py, mut pcb, mut pcr) = (0, 0, 0);
        for _ in 0..4 {
            encode_8x8_block(&mut bw420, &y_flat, &qt, &dc_tbl, &ac_tbl, &mut py);
        }
        encode_8x8_block(&mut bw420, &cb_flat, &qt_c, &dc_c, &ac_c, &mut pcb);
        encode_8x8_block(&mut bw420, &cr_flat, &qt_c, &dc_c, &ac_c, &mut pcr);
        bw420.flush_with_ones();
        bw420.out.extend_from_slice(&[0xFF, 0xD9]);

        let dec_420 = decode_jpeg(&bw420.out, &limits).expect("4:2:0 JPEG must decode");
        assert_eq!(dec_420.width, 16);
        assert_eq!(dec_420.height, 16);
        // Y=128, Cb=-60, Cr=+60 -> R≈212, G≈106, B≈22
        assert!(dec_420.rgba_pixels[0].abs_diff(212) <= 6);
        assert!(dec_420.rgba_pixels[1].abs_diff(106) <= 6);
        assert!(dec_420.rgba_pixels[2].abs_diff(22) <= 6);
    }

    #[test]
    fn rejects_progressive_oversized_truncated_and_corrupt_jpegs_without_panic() {
        let _log_scope = ScopedThreadLogDir::new_temp("jpeg_errors");
        let limits = ResourceLimits::strict_for_tests();

        // Differential SOF1 rejected cleanly
        let diff = [
            0xFF, 0xD8, 0xFF, 0xC1, 0x00, 0x0B, 8, 0, 8, 0, 8, 1, 1, 0x11, 0, 0xFF, 0xD9,
        ];
        let err_prog = decode_jpeg(&diff, &limits).expect_err("SOF1 must be rejected");
        assert_eq!(err_prog.tier, ErrorTier::Medium);
        assert_eq!(err_prog.subsystem, Subsystem::Image);
        assert_eq!(err_prog.code, "JPEG_UNSUPPORTED_SOF");

        // Oversized dimensions in SOF0 (50000x50000) blocked before allocation
        let oversized = [
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 8, 0xC3, 0x50, 0xC3, 0x50, 1, 1, 0x11, 0, 0xFF,
            0xD9,
        ];
        let err_dim = decode_jpeg(&oversized, &limits).expect_err("50000x50000 must fail");
        assert_eq!(err_dim.tier, ErrorTier::Medium);
        assert_eq!(err_dim.subsystem, Subsystem::Image);
        assert_eq!(err_dim.code, "IMAGE_WIDTH");

        // Bad signature
        assert_eq!(
            decode_jpeg(b"NOTAJPEG", &limits).unwrap_err().code,
            "JPEG_BAD_SIGNATURE"
        );

        // Truncated at every prefix of a valid encoded JPEG
        let valid = encode_test_jpeg(8, 8, &[128; 8 * 8 * 4]);
        for cut in 0..valid.len() {
            assert!(
                decode_jpeg(&valid[..cut], &limits).is_err(),
                "prefix {cut} must fail cleanly"
            );
        }

        // Oversubscribed DHT rejected
        let bad_dht = [
            0xFF, 0xD8, 0xFF, 0xC4, 0x00, 23, 0x00, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 1, 2, 3, 0xFF, 0xD9,
        ];
        assert_eq!(
            decode_jpeg(&bad_dht, &limits).unwrap_err().code,
            "JPEG_INVALID_HUFFMAN"
        );
    }

    #[test]
    fn handles_byte_stuffing_zrl_and_non_interleaved_scans() {
        let limits = ResourceLimits::strict_for_tests();

        // High-contrast 64x64 pattern forces long entropy runs including 0xFF00 byte stuffing and ZRLs.
        let (w, h) = (64u32, 64u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        let mut seed = 0x9E37_79B9u32;
        for y in 0..h {
            for x in 0..w {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let checker = if ((x / 3) + (y / 5)) % 2 == 0 {
                    230
                } else {
                    20
                };
                let r = checker ^ ((seed >> 24) as u8 & 0x3F);
                let g = (255 - checker) ^ ((seed >> 16) as u8 & 0x3F);
                let b = ((x * 17 + y * 31) & 0xFF) as u8;
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        let jpg = encode_test_jpeg(w, h, &rgba);
        assert!(
            jpg.windows(2).any(|pair| pair == [0xFF, 0x00]),
            "test image should exercise 0xFF00 byte stuffing in SOS"
        );
        let dec = decode_jpeg(&jpg, &limits).expect("byte-stuffed JPEG must decode");
        assert_eq!(dec.width, w);
        assert_eq!(dec.height, h);
        assert_eq!(dec.rgba_pixels.len(), rgba.len());

        // Also test a 1-component 8x8 JPEG exercising AC ZRL (0xF0) + 17th AC coefficient.
        let qt_u8 = [2u8; 64];
        let dc_tbl = EncodeHuffmanTable::from_spec(&STD_DC_LUM_BITS, &STD_DC_LUM_VAL);
        let ac_tbl = EncodeHuffmanTable::from_spec(&STD_AC_LUM_BITS, &STD_AC_LUM_VAL);
        let mut bw = JpegBitWriter::new(128);
        bw.out.extend_from_slice(&JPEG_SOI);
        write_dqt_segment(&mut bw.out, 0, &qt_u8);
        bw.out
            .extend_from_slice(&[0xFF, 0xC0, 0x00, 11, 8, 0, 8, 0, 8, 1, 1, 0x11, 0]);
        write_dht_segment(&mut bw.out, 0, 0, &STD_DC_LUM_BITS, &STD_DC_LUM_VAL);
        write_dht_segment(&mut bw.out, 1, 0, &STD_AC_LUM_BITS, &STD_AC_LUM_VAL);
        bw.out
            .extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 1, 0x00, 0x00, 0x3F, 0x00]);
        // DC = 0 -> cat 0; then ZRL (0xF0 = 16 zeros); then (run=1, size=2, val=+2); then EOB (0x00)
        bw.write_bits(dc_tbl.codes[0], dc_tbl.lengths[0]);
        bw.write_bits(ac_tbl.codes[0xF0], ac_tbl.lengths[0xF0]);
        bw.write_bits(ac_tbl.codes[0x12], ac_tbl.lengths[0x12]);
        bw.write_bits(2, 2);
        bw.write_bits(ac_tbl.codes[0x00], ac_tbl.lengths[0x00]);
        bw.flush_with_ones();
        bw.out.extend_from_slice(&[0xFF, 0xD9]);

        let dec_zrl = decode_jpeg(&bw.out, &limits).expect("ZRL JPEG must decode");
        assert_eq!(dec_zrl.width, 8);
        assert_eq!(dec_zrl.height, 8);

        // Also test a 3-component non-interleaved baseline JPEG (3 separate SOS scans).
        let qt_c = [2u8; 64];
        let dc_c = EncodeHuffmanTable::from_spec(&STD_DC_CHR_BITS, &STD_DC_CHR_VAL);
        let ac_c = EncodeHuffmanTable::from_spec(&STD_AC_CHR_BITS, &STD_AC_CHR_VAL);
        let mut bw_ni = JpegBitWriter::new(256);
        bw_ni.out.extend_from_slice(&JPEG_SOI);
        write_dqt_segment(&mut bw_ni.out, 0, &qt_u8);
        write_dqt_segment(&mut bw_ni.out, 1, &qt_c);
        bw_ni.out.extend_from_slice(&[
            0xFF, 0xC0, 0x00, 17, 8, 0, 8, 0, 8, 3, 1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1,
        ]);
        write_dht_segment(&mut bw_ni.out, 0, 0, &STD_DC_LUM_BITS, &STD_DC_LUM_VAL);
        write_dht_segment(&mut bw_ni.out, 1, 0, &STD_AC_LUM_BITS, &STD_AC_LUM_VAL);
        write_dht_segment(&mut bw_ni.out, 0, 1, &STD_DC_CHR_BITS, &STD_DC_CHR_VAL);
        write_dht_segment(&mut bw_ni.out, 1, 1, &STD_AC_CHR_BITS, &STD_AC_CHR_VAL);

        let mut p = 0;
        bw_ni
            .out
            .extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 1, 0x00, 0x00, 0x3F, 0x00]);
        encode_8x8_block(&mut bw_ni, &[0.0f64; 64], &qt_u8, &dc_tbl, &ac_tbl, &mut p);
        bw_ni.flush_with_ones();

        p = 0;
        bw_ni
            .out
            .extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 2, 0x11, 0x00, 0x3F, 0x00]);
        encode_8x8_block(&mut bw_ni, &[-40.0f64; 64], &qt_c, &dc_c, &ac_c, &mut p);
        bw_ni.flush_with_ones();

        p = 0;
        bw_ni
            .out
            .extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 3, 0x11, 0x00, 0x3F, 0x00]);
        encode_8x8_block(&mut bw_ni, &[40.0f64; 64], &qt_c, &dc_c, &ac_c, &mut p);
        bw_ni.flush_with_ones();

        bw_ni.out.extend_from_slice(&[0xFF, 0xD9]);
        let dec_ni = decode_jpeg(&bw_ni.out, &limits).expect("non-interleaved JPEG must decode");
        assert_eq!(dec_ni.width, 8);
        assert_eq!(dec_ni.height, 8);
        assert!(dec_ni.rgba_pixels[0].abs_diff(184) <= 4);
        assert!(dec_ni.rgba_pixels[1].abs_diff(113) <= 4);
        assert!(dec_ni.rgba_pixels[2].abs_diff(57) <= 4);
    }

    #[test]
    fn decodes_progressive_sof2_jpeg_with_dc_and_ac_scans() {
        let _log_scope = ScopedThreadLogDir::new_temp("jpeg_progressive");
        let limits = ResourceLimits::strict_for_tests();
        let qt_u8 = [16u8; 64];
        let dc_tbl = EncodeHuffmanTable::from_spec(&STD_DC_LUM_BITS, &STD_DC_LUM_VAL);
        let ac_tbl = EncodeHuffmanTable::from_spec(&STD_AC_LUM_BITS, &STD_AC_LUM_VAL);

        let mut bw = JpegBitWriter::new(256);
        bw.out.extend_from_slice(&JPEG_SOI);
        write_dqt_segment(&mut bw.out, 0, &qt_u8);
        // SOF2 (0xC2): 8x8 grayscale, 1 component
        bw.out
            .extend_from_slice(&[0xFF, 0xC2, 0x00, 11, 8, 0, 8, 0, 8, 1, 1, 0x11, 0]);
        write_dht_segment(&mut bw.out, 0, 0, &STD_DC_LUM_BITS, &STD_DC_LUM_VAL);
        write_dht_segment(&mut bw.out, 1, 0, &STD_AC_LUM_BITS, &STD_AC_LUM_VAL);

        // Scan 1: DC only (Ss=0, Se=0, Ah=0, Al=1), DC quantized value = 20 -> shifted << 1 = 40
        bw.out
            .extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 1, 0x00, 0x00, 0x00, 0x01]);
        bw.write_bits(dc_tbl.codes[5], dc_tbl.lengths[5]);
        bw.write_bits(20, 5);
        bw.flush_with_ones();

        // Scan 2: DC refine (Ss=0, Se=0, Ah=1, Al=0), bit = 1 -> 40 | 1 = 41
        bw.out
            .extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 1, 0x00, 0x00, 0x00, 0x10]);
        bw.write_bits(1, 1);
        bw.flush_with_ones();

        // Scan 3: AC EOB (Ss=1, Se=63, Ah=0, Al=0)
        bw.out
            .extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 1, 0x00, 0x01, 0x3F, 0x00]);
        bw.write_bits(ac_tbl.codes[0x00], ac_tbl.lengths[0x00]);
        bw.flush_with_ones();

        bw.out.extend_from_slice(&[0xFF, 0xD9]);
        let decoded = decode_jpeg(&bw.out, &limits).expect("SOF2 progressive JPEG must decode");
        assert_eq!(decoded.width, 8);
        assert_eq!(decoded.height, 8);
        // 41 * 16 / 8 + 128 = 82 + 128 = 210
        assert!(
            decoded.rgba_pixels[0].abs_diff(210) <= 2,
            "expected ~210, got {}",
            decoded.rgba_pixels[0]
        );
    }
}
