#![forbid(unsafe_code)]

//! Core display-list geometry, primitives, framebuffer, and backend traits.

use std::fmt;
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use crate::Affine;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

static NEXT_PIXELS_ID: AtomicU64 = AtomicU64::new(1);

/// Immutable RGBA8 pixel buffer shared by images, display lists and frames.
///
/// Cloning copies a pointer, not the pixels. Every buffer gets an identifier unique within the
/// process, so a frame can refer to pixels another process already received.
#[derive(Clone)]
pub struct SharedPixels {
    id: u64,
    inner: Arc<PixelBuffer>,
}

struct PixelBuffer {
    bytes: Box<[u8]>,
    digest: OnceLock<u64>,
}

impl SharedPixels {
    /// Takes ownership of `bytes` and gives them a new identifier.
    #[must_use]
    pub fn new(bytes: Vec<u8>) -> Self {
        Self {
            id: NEXT_PIXELS_ID.fetch_add(1, Ordering::Relaxed),
            inner: Arc::new(PixelBuffer {
                bytes: bytes.into_boxed_slice(),
                digest: OnceLock::new(),
            }),
        }
    }

    /// Identifier of this buffer, unique within the process and shared by its clones.
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// The pixel bytes.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        &self.inner.bytes
    }

    /// 64-bit FNV-1a digest of the pixels, computed once per buffer. Equal pixels give equal
    /// digests, so caches can compare frames without reading the pixels again.
    #[must_use]
    pub fn digest(&self) -> u64 {
        *self.inner.digest.get_or_init(|| {
            self.inner
                .bytes
                .iter()
                .fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
                    (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
                })
        })
    }
}

impl Default for SharedPixels {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl From<Vec<u8>> for SharedPixels {
    fn from(bytes: Vec<u8>) -> Self {
        Self::new(bytes)
    }
}

impl Deref for SharedPixels {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.inner.bytes
    }
}

impl PartialEq for SharedPixels {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id || self.inner.bytes == other.inner.bytes
    }
}

impl Eq for SharedPixels {}

impl PartialEq<Vec<u8>> for SharedPixels {
    fn eq(&self, other: &Vec<u8>) -> bool {
        *self.inner.bytes == **other
    }
}

impl fmt::Debug for SharedPixels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedPixels")
            .field("id", &self.id)
            .field("len", &self.inner.bytes.len())
            .finish()
    }
}

/// 8-bit straight RGBA color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    /// Fully transparent black (`rgba(0, 0, 0, 0)`).
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);
    /// Solid opaque black (`rgba(0, 0, 0, 255)`).
    pub const BLACK: Self = Self::rgba(0, 0, 0, 255);
    /// Solid opaque white (`rgba(255, 255, 255, 255)`).
    pub const WHITE: Self = Self::rgba(255, 255, 255, 255);

    /// Constructs a color from red, green, blue, and alpha components.
    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

/// Axis-aligned rectangle in CSS/device-independent pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    /// Creates a new rectangle at `(x, y)` with dimensions `(width, height)`.
    #[must_use]
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Per-corner border radii in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BorderRadii {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl BorderRadii {
    /// Zero radii on all four corners.
    pub const ZERO: Self = Self::uniform(0.0);

    /// Creates uniform corner radii on all four corners.
    #[must_use]
    pub const fn uniform(radius: f32) -> Self {
        Self {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }
}

/// Per-edge border widths in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BorderWidths {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl BorderWidths {
    /// Zero width on all four sides.
    pub const ZERO: Self = Self::uniform(0.0);

    /// Creates uniform border width on all four sides.
    #[must_use]
    pub const fn uniform(width: f32) -> Self {
        Self {
            top: width,
            right: width,
            bottom: width,
            left: width,
        }
    }
}

/// Pre-rasterized glyph bitmap and baseline positioning metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct PositionedGlyph {
    pub glyph_id: u16,
    pub codepoint: char,
    pub x: f32,
    pub y: f32,
    pub font_size_px: f32,
    pub width: u32,
    pub height: u32,
    pub bearing_x: i32,
    pub bearing_y: i32,
    pub coverage: Vec<u8>,
}

/// Atomic, serializable drawing command emitted by layout.
#[derive(Debug, Clone, PartialEq)]
pub enum DisplayItem {
    PushClip {
        rect: Rect,
        radii: BorderRadii,
    },
    PopClip,
    PushOpacity {
        opacity: f32,
    },
    PopOpacity,
    /// Draws what follows, up to the matching [`DisplayItem::PopTransform`], through `matrix`:
    /// it gives where each point goes in the coordinates around the item. Clips keep the place
    /// they had when they were pushed. A matrix without an inverse draws nothing.
    PushTransform {
        matrix: Affine,
    },
    PopTransform,
    FillRect {
        rect: Rect,
        color: Color,
        radii: BorderRadii,
    },
    StrokeBorder {
        rect: Rect,
        widths: BorderWidths,
        color: Color,
        radii: BorderRadii,
    },
    DrawGlyphRun {
        glyph_start: u32,
        glyph_count: u32,
        color: Color,
    },
    DrawImage {
        rect: Rect,
        width: u32,
        height: u32,
        rgba_pixels: SharedPixels,
    },
}

/// Flat, self-contained display list ready for CPU rasterization or IPC transport.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayList {
    pub width: u32,
    pub height: u32,
    pub background: Color,
    /// Where the viewport's top-left corner is on the page, in whole pixels: the scroll
    /// offset the list was laid out for, rounded. A compositor compares it between frames
    /// to reuse the pixels of content that only scrolled.
    pub page_origin: (i32, i32),
    /// The items drawn where they are in the viewport rather than on the page (fixed boxes
    /// and sticky boxes stuck to the viewport), as `(start, end)` index ranges, in order and
    /// apart. They stay in place while the page scrolls under them, so a compositor may keep
    /// the pixels of the page without them and draw them on top each frame, where nothing
    /// drawn after them covers them.
    pub fixed_ranges: Vec<(u32, u32)>,
    pub items: Vec<DisplayItem>,
    pub glyphs: Vec<PositionedGlyph>,
}

impl DisplayList {
    /// Creates an empty display list with the given viewport size and background fill.
    #[must_use]
    pub fn new(width: u32, height: u32, background: Color) -> Self {
        Self {
            width,
            height,
            background,
            page_origin: (0, 0),
            fixed_ranges: Vec::new(),
            items: Vec::new(),
            glyphs: Vec::new(),
        }
    }

    /// Appends a [`DisplayItem`] while enforcing [`ResourceLimits::max_display_items`]
    /// and pixel buffer invariants.
    pub fn push_item(
        &mut self,
        item: DisplayItem,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        let next_len = self.items.len().saturating_add(1);
        if let Err(violation) =
            check_limit(LimitKind::DisplayItems, next_len, limits.max_display_items)
        {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Display,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        if let DisplayItem::DrawImage {
            width,
            height,
            rgba_pixels,
            ..
        } = &item
        {
            validate_rgba_buffer(*width, *height, rgba_pixels.len())?;
        }

        self.items.push(item);
        Ok(())
    }

    /// Appends a [`PositionedGlyph`] while enforcing [`ResourceLimits::max_positioned_glyphs`]
    /// and coverage mask length invariants, returning its index.
    pub fn push_glyph(
        &mut self,
        glyph: PositionedGlyph,
        limits: &ResourceLimits,
    ) -> Result<u32, LumenError> {
        let next_len = self.glyphs.len().saturating_add(1);
        if let Err(violation) = check_limit(
            LimitKind::PositionedGlyphs,
            next_len,
            limits.max_positioned_glyphs,
        ) {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Display,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        validate_glyph_coverage(glyph.width, glyph.height, glyph.coverage.len())?;

        let index = u32::try_from(self.glyphs.len()).map_err(|_| {
            record(
                ErrorTier::Medium,
                Subsystem::Display,
                LimitKind::PositionedGlyphs.as_str(),
                "positioned glyph index overflows u32",
            )
        })?;

        self.glyphs.push(glyph);
        Ok(index)
    }
}

pub(crate) fn validate_rgba_buffer(
    width: u32,
    height: u32,
    actual_len: usize,
) -> Result<(), LumenError> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4));
    match expected {
        Some(len) if len == actual_len => Ok(()),
        Some(len) => Err(record(
            ErrorTier::Medium,
            Subsystem::Display,
            "INVALID_IMAGE_PIXELS",
            format!(
                "image buffer length mismatch for {width}x{height} RGBA: expected {len}, got {actual_len}"
            ),
        )),
        None => Err(record(
            ErrorTier::Medium,
            Subsystem::Display,
            "INVALID_IMAGE_PIXELS",
            format!("image dimensions {width}x{height} overflow byte count"),
        )),
    }
}

pub(crate) fn validate_glyph_coverage(
    width: u32,
    height: u32,
    actual_len: usize,
) -> Result<(), LumenError> {
    let expected = (width as usize).checked_mul(height as usize);
    match expected {
        Some(len) if len == actual_len => Ok(()),
        Some(len) => Err(record(
            ErrorTier::Medium,
            Subsystem::Display,
            "INVALID_GLYPH_COVERAGE",
            format!(
                "glyph coverage length mismatch for {width}x{height}: expected {len}, got {actual_len}"
            ),
        )),
        None => Err(record(
            ErrorTier::Medium,
            Subsystem::Display,
            "INVALID_GLYPH_COVERAGE",
            format!("glyph dimensions {width}x{height} overflow byte count"),
        )),
    }
}

/// CPU-accessible RGBA8 pixel framebuffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Framebuffer {
    /// Allocates an RGBA8 framebuffer filled with `fill`, validating dimensions and byte budget.
    pub fn new_rgba8(
        width: u32,
        height: u32,
        fill: Color,
        limits: &ResourceLimits,
    ) -> Result<Self, LumenError> {
        let byte_len = limits
            .validate_framebuffer_dimensions(width, height)
            .map_err(|violation| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Display,
                    violation.kind.as_str(),
                    violation.to_string(),
                )
            })?;

        let pixels = if fill.r == fill.g && fill.g == fill.b && fill.b == fill.a {
            vec![fill.r; byte_len]
        } else {
            [fill.r, fill.g, fill.b, fill.a].repeat(byte_len / 4)
        };

        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Reads the RGBA pixel at `(x, y)`, or returns `None` if out of bounds.
    #[must_use]
    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let offset = (y as usize)
            .checked_mul(self.width as usize)?
            .checked_add(x as usize)?
            .checked_mul(4)?;
        let slice = self.pixels.get(offset..offset.checked_add(4)?)?;
        Some([slice[0], slice[1], slice[2], slice[3]])
    }
}

/// Backend contract implemented by CPU and GPU rasterizers.
pub trait PaintBackend {
    /// Renders `list` into a freshly allocated RGBA8 [`Framebuffer`].
    fn paint(
        &mut self,
        list: &DisplayList,
        limits: &ResourceLimits,
    ) -> Result<Framebuffer, LumenError>;
}
