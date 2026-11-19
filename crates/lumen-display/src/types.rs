#![forbid(unsafe_code)]

//! Core display-list geometry, primitives, framebuffer, and backend traits.

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::{check_limit, LimitKind, ResourceLimits};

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
        rgba_pixels: Vec<u8>,
    },
}

/// Flat, self-contained display list ready for CPU rasterization or IPC transport.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayList {
    pub width: u32,
    pub height: u32,
    pub background: Color,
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

        let mut pixels = vec![0u8; byte_len];
        if fill != Color::TRANSPARENT {
            let rgba = [fill.r, fill.g, fill.b, fill.a];
            for px in pixels.chunks_exact_mut(4) {
                px.copy_from_slice(&rgba);
            }
        }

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
