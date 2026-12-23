#![forbid(unsafe_code)]

//! Deterministic, bounds-checked binary codec for [`DisplayList`].

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

use crate::types::{
    validate_glyph_coverage, validate_rgba_buffer, BorderRadii, BorderWidths, Color, DisplayItem,
    DisplayList, PositionedGlyph, Rect, SharedPixels,
};
use crate::Affine;

const MAGIC: [u8; 4] = *b"LDIS";
const FORMAT_VERSION: u16 = 4;
const HEADER_BYTES: usize = 36;
const MIN_GLYPH_BYTES: usize = 38;

const TAG_PUSH_CLIP: u8 = 0;
const TAG_POP_CLIP: u8 = 1;
const TAG_PUSH_OPACITY: u8 = 2;
const TAG_POP_OPACITY: u8 = 3;
const TAG_FILL_RECT: u8 = 4;
const TAG_STROKE_BORDER: u8 = 5;
const TAG_DRAW_GLYPH_RUN: u8 = 6;
const TAG_DRAW_IMAGE: u8 = 7;
const TAG_DRAW_IMAGE_REF: u8 = 8;
const TAG_PUSH_TRANSFORM: u8 = 9;
const TAG_POP_TRANSFORM: u8 = 10;

/// Header flag: images are written as references to pixels the receiver already holds.
const FLAG_IMAGE_REFS: u16 = 1;

/// Looks up the pixels of an image reference while decoding.
type ResolveImage<'a> = &'a mut dyn FnMut(u64) -> Option<SharedPixels>;

impl DisplayList {
    /// Serializes this display list to a bounded binary buffer (`LDIS` format v1).
    pub fn encode_binary(&self, limits: &ResourceLimits) -> Result<Vec<u8>, LumenError> {
        self.encode(limits, false)
    }

    /// Serializes this display list with each image written as the content digest of its
    /// [`SharedPixels`] ([`SharedPixels::digest`]) instead of its pixels. The receiver must
    /// already hold those pixels; it decodes the list with
    /// [`DisplayList::decode_binary_with_image_refs`]. Images with equal pixels share one
    /// reference, so pixels a page paints again need not travel again.
    pub fn encode_binary_with_image_refs(
        &self,
        limits: &ResourceLimits,
    ) -> Result<Vec<u8>, LumenError> {
        self.encode(limits, true)
    }

    /// Each distinct image drawn by this list (by content digest), with its dimensions, in
    /// drawing order.
    #[must_use]
    pub fn images(&self) -> Vec<(u32, u32, &SharedPixels)> {
        let mut seen = std::collections::HashSet::new();
        self.items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::DrawImage {
                    width,
                    height,
                    rgba_pixels,
                    ..
                } if seen.insert(rgba_pixels.digest()) => Some((*width, *height, rgba_pixels)),
                _ => None,
            })
            .collect()
    }

    fn encode(&self, limits: &ResourceLimits, image_refs: bool) -> Result<Vec<u8>, LumenError> {
        if let Err(violation) = check_limit(
            LimitKind::DisplayItems,
            self.items.len(),
            limits.max_display_items,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Display,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        if let Err(violation) = check_limit(
            LimitKind::PositionedGlyphs,
            self.glyphs.len(),
            limits.max_positioned_glyphs,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Display,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        let item_count = u32::try_from(self.items.len()).map_err(|_| {
            record(
                ErrorTier::Medium,
                Subsystem::Display,
                LimitKind::DisplayItems.as_str(),
                "display item count overflows u32",
            )
        })?;
        let glyph_count = u32::try_from(self.glyphs.len()).map_err(|_| {
            record(
                ErrorTier::Medium,
                Subsystem::Display,
                LimitKind::PositionedGlyphs.as_str(),
                "positioned glyph count overflows u32",
            )
        })?;

        let mut writer = ByteWriter::new(limits.max_ipc_frame_bytes);
        writer.reserve_check(HEADER_BYTES)?;
        writer.write_bytes(&MAGIC)?;
        writer.write_u16(FORMAT_VERSION)?;
        writer.write_u16(if image_refs { FLAG_IMAGE_REFS } else { 0 })?;
        writer.write_u32(self.width)?;
        writer.write_u32(self.height)?;
        writer.write_color(self.background)?;
        writer.write_i32(self.page_origin.0)?;
        writer.write_i32(self.page_origin.1)?;
        writer.write_u32(item_count)?;
        writer.write_u32(glyph_count)?;

        for item in &self.items {
            encode_item(&mut writer, item, image_refs)?;
        }

        for glyph in &self.glyphs {
            encode_glyph(&mut writer, glyph)?;
        }

        check_fixed_ranges(&self.fixed_ranges, self.items.len())?;
        let range_count = u32::try_from(self.fixed_ranges.len())
            .map_err(|_| corrupt_display("too many fixed ranges"))?;
        writer.write_u32(range_count)?;
        for &(start, end) in &self.fixed_ranges {
            writer.write_u32(start)?;
            writer.write_u32(end)?;
        }

        Ok(writer.into_vec())
    }

    /// Deserializes a display list from binary `bytes`, validating headers, tags,
    /// pixel/coverage lengths, and all configured [`ResourceLimits`].
    pub fn decode_binary(bytes: &[u8], limits: &ResourceLimits) -> Result<Self, LumenError> {
        Self::decode(bytes, limits, None)
    }

    /// Deserializes a list written by [`DisplayList::encode_binary_with_image_refs`], asking
    /// `resolve` for the pixels of each image digest. A digest `resolve` does not know, or
    /// pixels that do not match the image dimensions, fail the whole list.
    pub fn decode_binary_with_image_refs(
        bytes: &[u8],
        limits: &ResourceLimits,
        resolve: &mut dyn FnMut(u64) -> Option<SharedPixels>,
    ) -> Result<Self, LumenError> {
        Self::decode(bytes, limits, Some(resolve))
    }

    fn decode(
        bytes: &[u8],
        limits: &ResourceLimits,
        mut resolve: Option<ResolveImage<'_>>,
    ) -> Result<Self, LumenError> {
        if let Err(violation) = check_limit(
            LimitKind::IpcFrameBytes,
            bytes.len(),
            limits.max_ipc_frame_bytes,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Display,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        let mut reader = ByteReader::new(bytes);
        if reader.remaining() < HEADER_BYTES {
            return Err(corrupt_display("display list header truncated"));
        }

        let magic = reader.read_array::<4>()?;
        if magic != MAGIC {
            return Err(corrupt_display("invalid display list magic bytes"));
        }

        let version = reader.read_u16()?;
        if version != FORMAT_VERSION {
            return Err(corrupt_display(format!(
                "unsupported display list version {version}"
            )));
        }

        let flags = reader.read_u16()?;
        let expected_flags = if resolve.is_some() {
            FLAG_IMAGE_REFS
        } else {
            0
        };
        if flags != expected_flags {
            return Err(corrupt_display(format!(
                "unsupported display list flags {flags}"
            )));
        }

        let width = reader.read_u32()?;
        let height = reader.read_u32()?;
        let background = reader.read_color()?;
        let page_origin = (reader.read_i32()?, reader.read_i32()?);
        let item_count = reader.read_u32()? as usize;
        let glyph_count = reader.read_u32()? as usize;

        if let Err(violation) = check_limit(
            LimitKind::DisplayItems,
            item_count,
            limits.max_display_items,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Display,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        if let Err(violation) = check_limit(
            LimitKind::PositionedGlyphs,
            glyph_count,
            limits.max_positioned_glyphs,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Display,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        if item_count > reader.remaining() {
            return Err(corrupt_display(
                "display item count exceeds remaining payload bytes",
            ));
        }
        let min_glyph_payload = glyph_count.saturating_mul(MIN_GLYPH_BYTES);
        if min_glyph_payload > reader.remaining().saturating_sub(item_count) {
            return Err(corrupt_display(
                "positioned glyph count exceeds remaining payload bytes",
            ));
        }

        let mut items = Vec::with_capacity(item_count.min(4096));
        for _ in 0..item_count {
            items.push(decode_item(&mut reader, &mut resolve)?);
        }

        let mut glyphs = Vec::with_capacity(glyph_count.min(4096));
        for _ in 0..glyph_count {
            glyphs.push(decode_glyph(&mut reader)?);
        }

        let range_count = reader.read_u32()? as usize;
        // Each range holds at least one item and takes 8 bytes.
        if range_count > items.len() || range_count.saturating_mul(8) > reader.remaining() {
            return Err(corrupt_display(
                "fixed range count exceeds the display list",
            ));
        }
        let mut fixed_ranges = Vec::with_capacity(range_count);
        for _ in 0..range_count {
            fixed_ranges.push((reader.read_u32()?, reader.read_u32()?));
        }
        check_fixed_ranges(&fixed_ranges, items.len())?;

        if reader.remaining() != 0 {
            return Err(corrupt_display(format!(
                "trailing {} bytes after display list payload",
                reader.remaining()
            )));
        }

        Ok(Self {
            width,
            height,
            background,
            page_origin,
            fixed_ranges,
            items,
            glyphs,
        })
    }
}

/// Checks that `ranges` are non-empty, in order, apart and within `item_count` items.
fn check_fixed_ranges(ranges: &[(u32, u32)], item_count: usize) -> Result<(), LumenError> {
    let mut previous_end = 0u32;
    for &(start, end) in ranges {
        if start < previous_end || start >= end || end as usize > item_count {
            return Err(corrupt_display(format!(
                "invalid fixed range {start}..{end} in a list of {item_count} items"
            )));
        }
        previous_end = end;
    }
    Ok(())
}

fn encode_item(
    writer: &mut ByteWriter,
    item: &DisplayItem,
    image_refs: bool,
) -> Result<(), LumenError> {
    match item {
        DisplayItem::PushClip { rect, radii } => {
            writer.write_u8(TAG_PUSH_CLIP)?;
            writer.write_rect(*rect)?;
            writer.write_radii(*radii)?;
        }
        DisplayItem::PopClip => {
            writer.write_u8(TAG_POP_CLIP)?;
        }
        DisplayItem::PushOpacity { opacity } => {
            writer.write_u8(TAG_PUSH_OPACITY)?;
            writer.write_f32(*opacity)?;
        }
        DisplayItem::PopOpacity => {
            writer.write_u8(TAG_POP_OPACITY)?;
        }
        DisplayItem::PushTransform { matrix } => {
            writer.write_u8(TAG_PUSH_TRANSFORM)?;
            for value in [matrix.a, matrix.b, matrix.c, matrix.d, matrix.e, matrix.f] {
                writer.write_u64(value.to_bits())?;
            }
        }
        DisplayItem::PopTransform => {
            writer.write_u8(TAG_POP_TRANSFORM)?;
        }
        DisplayItem::FillRect { rect, color, radii } => {
            writer.write_u8(TAG_FILL_RECT)?;
            writer.write_rect(*rect)?;
            writer.write_color(*color)?;
            writer.write_radii(*radii)?;
        }
        DisplayItem::StrokeBorder {
            rect,
            widths,
            color,
            radii,
        } => {
            writer.write_u8(TAG_STROKE_BORDER)?;
            writer.write_rect(*rect)?;
            writer.write_widths(*widths)?;
            writer.write_color(*color)?;
            writer.write_radii(*radii)?;
        }
        DisplayItem::DrawGlyphRun {
            glyph_start,
            glyph_count,
            color,
        } => {
            writer.write_u8(TAG_DRAW_GLYPH_RUN)?;
            writer.write_u32(*glyph_start)?;
            writer.write_u32(*glyph_count)?;
            writer.write_color(*color)?;
        }
        DisplayItem::DrawImage {
            rect,
            width,
            height,
            rgba_pixels,
        } => {
            validate_rgba_buffer(*width, *height, rgba_pixels.len())?;
            if image_refs {
                writer.write_u8(TAG_DRAW_IMAGE_REF)?;
                writer.write_rect(*rect)?;
                writer.write_u32(*width)?;
                writer.write_u32(*height)?;
                writer.write_u64(rgba_pixels.digest())?;
                return Ok(());
            }
            let pixel_len = u32::try_from(rgba_pixels.len()).map_err(|_| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Display,
                    LimitKind::IpcFrameBytes.as_str(),
                    "image pixel buffer length overflows u32",
                )
            })?;
            writer.write_u8(TAG_DRAW_IMAGE)?;
            writer.write_rect(*rect)?;
            writer.write_u32(*width)?;
            writer.write_u32(*height)?;
            writer.write_u32(pixel_len)?;
            writer.write_bytes(rgba_pixels)?;
        }
    }
    Ok(())
}

fn decode_item(
    reader: &mut ByteReader<'_>,
    resolve: &mut Option<ResolveImage<'_>>,
) -> Result<DisplayItem, LumenError> {
    let tag = reader.read_u8()?;
    match tag {
        TAG_DRAW_IMAGE_REF => {
            let Some(resolve) = resolve.as_mut() else {
                return Err(corrupt_display("image reference in a self-contained list"));
            };
            let rect = reader.read_rect()?;
            let width = reader.read_u32()?;
            let height = reader.read_u32()?;
            let id = reader.read_u64()?;
            let rgba_pixels =
                resolve(id).ok_or_else(|| corrupt_display("unknown image reference"))?;
            validate_rgba_buffer(width, height, rgba_pixels.len())?;
            Ok(DisplayItem::DrawImage {
                rect,
                width,
                height,
                rgba_pixels,
            })
        }
        TAG_PUSH_CLIP => Ok(DisplayItem::PushClip {
            rect: reader.read_rect()?,
            radii: reader.read_radii()?,
        }),
        TAG_POP_CLIP => Ok(DisplayItem::PopClip),
        TAG_PUSH_OPACITY => Ok(DisplayItem::PushOpacity {
            opacity: reader.read_f32()?,
        }),
        TAG_POP_OPACITY => Ok(DisplayItem::PopOpacity),
        TAG_PUSH_TRANSFORM => {
            let mut numbers = [0.0; 6];
            for number in &mut numbers {
                *number = f64::from_bits(reader.read_u64()?);
                if !number.is_finite() {
                    return Err(corrupt_display("transform matrix is not finite"));
                }
            }
            Ok(DisplayItem::PushTransform {
                matrix: Affine::new(numbers),
            })
        }
        TAG_POP_TRANSFORM => Ok(DisplayItem::PopTransform),
        TAG_FILL_RECT => Ok(DisplayItem::FillRect {
            rect: reader.read_rect()?,
            color: reader.read_color()?,
            radii: reader.read_radii()?,
        }),
        TAG_STROKE_BORDER => Ok(DisplayItem::StrokeBorder {
            rect: reader.read_rect()?,
            widths: reader.read_widths()?,
            color: reader.read_color()?,
            radii: reader.read_radii()?,
        }),
        TAG_DRAW_GLYPH_RUN => Ok(DisplayItem::DrawGlyphRun {
            glyph_start: reader.read_u32()?,
            glyph_count: reader.read_u32()?,
            color: reader.read_color()?,
        }),
        TAG_DRAW_IMAGE => {
            let rect = reader.read_rect()?;
            let width = reader.read_u32()?;
            let height = reader.read_u32()?;
            let pixel_len = reader.read_u32()? as usize;
            if pixel_len > reader.remaining() {
                return Err(corrupt_display(
                    "image pixel length exceeds remaining payload bytes",
                ));
            }
            validate_rgba_buffer(width, height, pixel_len)?;
            let rgba_pixels = reader.read_bytes(pixel_len)?.to_vec();
            Ok(DisplayItem::DrawImage {
                rect,
                width,
                height,
                rgba_pixels: rgba_pixels.into(),
            })
        }
        other => Err(corrupt_display(format!("unknown display item tag {other}"))),
    }
}

fn encode_glyph(writer: &mut ByteWriter, glyph: &PositionedGlyph) -> Result<(), LumenError> {
    validate_glyph_coverage(glyph.width, glyph.height, glyph.coverage.len())?;
    let cov_len = u32::try_from(glyph.coverage.len()).map_err(|_| {
        record(
            ErrorTier::Medium,
            Subsystem::Display,
            LimitKind::IpcFrameBytes.as_str(),
            "glyph coverage buffer length overflows u32",
        )
    })?;

    writer.write_u16(glyph.glyph_id)?;
    writer.write_u32(u32::from(glyph.codepoint))?;
    writer.write_f32(glyph.x)?;
    writer.write_f32(glyph.y)?;
    writer.write_f32(glyph.font_size_px)?;
    writer.write_u32(glyph.width)?;
    writer.write_u32(glyph.height)?;
    writer.write_i32(glyph.bearing_x)?;
    writer.write_i32(glyph.bearing_y)?;
    writer.write_u32(cov_len)?;
    writer.write_bytes(&glyph.coverage)?;
    Ok(())
}

fn decode_glyph(reader: &mut ByteReader<'_>) -> Result<PositionedGlyph, LumenError> {
    let glyph_id = reader.read_u16()?;
    let codepoint_raw = reader.read_u32()?;
    let codepoint = char::from_u32(codepoint_raw).ok_or_else(|| {
        corrupt_display(format!(
            "invalid Unicode scalar value 0x{codepoint_raw:08x} in glyph"
        ))
    })?;
    let x = reader.read_f32()?;
    let y = reader.read_f32()?;
    let font_size_px = reader.read_f32()?;
    let width = reader.read_u32()?;
    let height = reader.read_u32()?;
    let bearing_x = reader.read_i32()?;
    let bearing_y = reader.read_i32()?;
    let cov_len = reader.read_u32()? as usize;

    if cov_len > reader.remaining() {
        return Err(corrupt_display(
            "glyph coverage length exceeds remaining payload bytes",
        ));
    }
    validate_glyph_coverage(width, height, cov_len)?;
    let coverage = reader.read_bytes(cov_len)?.to_vec();

    Ok(PositionedGlyph {
        glyph_id,
        codepoint,
        x,
        y,
        font_size_px,
        width,
        height,
        bearing_x,
        bearing_y,
        coverage,
    })
}

fn corrupt_display(detail: impl AsRef<str>) -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Display,
        "DISPLAY_LIST_CORRUPT",
        detail,
    )
}

struct ByteWriter {
    buf: Vec<u8>,
    max_bytes: usize,
}

impl ByteWriter {
    fn new(max_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            max_bytes,
        }
    }

    fn reserve_check(&mut self, additional: usize) -> Result<(), LumenError> {
        let next = self.buf.len().saturating_add(additional);
        if let Err(violation) = check_limit(LimitKind::IpcFrameBytes, next, self.max_bytes) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Display,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        Ok(())
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), LumenError> {
        self.reserve_check(bytes.len())?;
        self.buf.extend_from_slice(bytes);
        Ok(())
    }

    fn write_u8(&mut self, v: u8) -> Result<(), LumenError> {
        self.reserve_check(1)?;
        self.buf.push(v);
        Ok(())
    }

    fn write_u16(&mut self, v: u16) -> Result<(), LumenError> {
        self.write_bytes(&v.to_le_bytes())
    }

    fn write_u32(&mut self, v: u32) -> Result<(), LumenError> {
        self.write_bytes(&v.to_le_bytes())
    }

    fn write_u64(&mut self, v: u64) -> Result<(), LumenError> {
        self.write_bytes(&v.to_le_bytes())
    }

    fn write_i32(&mut self, v: i32) -> Result<(), LumenError> {
        self.write_bytes(&v.to_le_bytes())
    }

    fn write_f32(&mut self, v: f32) -> Result<(), LumenError> {
        self.write_bytes(&v.to_le_bytes())
    }

    fn write_color(&mut self, c: Color) -> Result<(), LumenError> {
        self.write_bytes(&[c.r, c.g, c.b, c.a])
    }

    fn write_rect(&mut self, r: Rect) -> Result<(), LumenError> {
        self.write_f32(r.x)?;
        self.write_f32(r.y)?;
        self.write_f32(r.width)?;
        self.write_f32(r.height)
    }

    fn write_radii(&mut self, r: BorderRadii) -> Result<(), LumenError> {
        self.write_f32(r.top_left)?;
        self.write_f32(r.top_right)?;
        self.write_f32(r.bottom_right)?;
        self.write_f32(r.bottom_left)
    }

    fn write_widths(&mut self, w: BorderWidths) -> Result<(), LumenError> {
        self.write_f32(w.top)?;
        self.write_f32(w.right)?;
        self.write_f32(w.bottom)?;
        self.write_f32(w.left)
    }

    fn into_vec(self) -> Vec<u8> {
        self.buf
    }
}

struct ByteReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], LumenError> {
        let Some(end) = self.pos.checked_add(len) else {
            return Err(corrupt_display("display list offset overflow"));
        };
        let Some(slice) = self.data.get(self.pos..end) else {
            return Err(corrupt_display("unexpected end of display list buffer"));
        };
        self.pos = end;
        Ok(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], LumenError> {
        let slice = self.read_bytes(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(slice);
        Ok(arr)
    }

    fn read_u8(&mut self) -> Result<u8, LumenError> {
        Ok(self.read_array::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, LumenError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, LumenError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, LumenError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_i32(&mut self) -> Result<i32, LumenError> {
        Ok(i32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_f32(&mut self) -> Result<f32, LumenError> {
        Ok(f32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_color(&mut self) -> Result<Color, LumenError> {
        let [r, g, b, a] = self.read_array::<4>()?;
        Ok(Color::rgba(r, g, b, a))
    }

    fn read_rect(&mut self) -> Result<Rect, LumenError> {
        Ok(Rect {
            x: self.read_f32()?,
            y: self.read_f32()?,
            width: self.read_f32()?,
            height: self.read_f32()?,
        })
    }

    fn read_radii(&mut self) -> Result<BorderRadii, LumenError> {
        Ok(BorderRadii {
            top_left: self.read_f32()?,
            top_right: self.read_f32()?,
            bottom_right: self.read_f32()?,
            bottom_left: self.read_f32()?,
        })
    }

    fn read_widths(&mut self) -> Result<BorderWidths, LumenError> {
        Ok(BorderWidths {
            top: self.read_f32()?,
            right: self.read_f32()?,
            bottom: self.read_f32()?,
            left: self.read_f32()?,
        })
    }
}
