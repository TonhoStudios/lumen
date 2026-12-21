//! URL backgrounds and solid fills with alpha masks.
use super::{
    emit_background_pixels, validate_raster_buffer, DisplayList, ErrorTier, LumenError, PaintCtx,
    PaintStyle, Rect, Subsystem,
};
use crate::tree::resolve_dimension;
use lumen_css::{TilePlacement, TileSize};

fn tile_rect(area: Rect, tile: TilePlacement, w: f32, h: f32) -> Option<Rect> {
    let (width, height) = match tile.size {
        TileSize::Explicit(x, y) => match (
            resolve_dimension(x, Some(area.width)),
            resolve_dimension(y, Some(area.height)),
        ) {
            (None, None) => (w, h),
            (Some(a), None) => (a, a * h / w),
            (None, Some(b)) => (b * w / h, b),
            (Some(a), Some(b)) => (a, b),
        },
        TileSize::Cover | TileSize::Contain => {
            let (sx, sy) = (area.width / w, area.height / h);
            let scale = if tile.size == TileSize::Cover {
                sx.max(sy)
            } else {
                sx.min(sy)
            };
            (w * scale, h * scale)
        }
    };
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    // Percentage positions use the space left over after sizing, even if negative.
    let x = area.x + resolve_dimension(tile.position.0, Some(area.width - width))?;
    let y = area.y + resolve_dimension(tile.position.1, Some(area.height - height))?;
    Some(Rect {
        x,
        y,
        width,
        height,
    })
}

fn coordinate(delta: f32, extent: f32, count: u32, repeat: bool) -> Option<usize> {
    let offset = if repeat {
        delta.rem_euclid(extent)
    } else {
        delta
    };
    if !(0.0..extent).contains(&offset) {
        return None;
    }
    Some(((offset / extent * count as f32) as usize).min(count as usize - 1))
}

pub(super) fn emit(
    ctx: &mut PaintCtx<'_>,
    src: &str,
    paint: &PaintStyle,
    rect: Rect,
    mask: bool,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    let Some(image) = ctx.images.get(src) else {
        // Log enough to identify the affected box without recording a URL,
        // query string, fragment identifier or embedded image payload.
        let source = if src.starts_with('#') {
            "document fragment"
        } else if src
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
        {
            "embedded data"
        } else if src.starts_with("//")
            || src.split_once(':').is_some_and(|(scheme, _)| {
                scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
            })
        {
            "web URL"
        } else {
            "relative or local reference"
        };
        let _ = lumen_error::record(
            ErrorTier::Low,
            Subsystem::Layout,
            if mask {
                "MASK_IMAGE_MISSING"
            } else {
                "BACKGROUND_IMAGE_MISSING"
            },
            format!(
                "CSS layer missing from decoded images ({source}, box {:.0}x{:.0} at {:.0},{:.0})",
                rect.width, rect.height, rect.x, rect.y
            ),
        );
        return Ok(());
    };
    let Some(len) = validate_raster_buffer(ctx.limits, image.width, image.height) else {
        return Ok(());
    };
    // Tiles sample the image at its natural size.
    let image_pixels = image.rgba_pixels();
    let Some(image_pixels) = image_pixels.filter(|px| len != 0 && px.len() == len) else {
        let _ = lumen_error::record(
            ErrorTier::Medium,
            Subsystem::Layout,
            if mask {
                "MASK_IMAGE_INVALID"
            } else {
                "BACKGROUND_IMAGE_INVALID"
            },
            "invalid CSS layer pixel buffer length",
        );
        return Ok(());
    };
    let placement = if mask {
        paint.mask_tile
    } else {
        paint.background_tile
    };
    let area = if mask {
        rect
    } else {
        let b = paint.border_widths;
        Rect::new(
            rect.x + b.left,
            rect.y + b.top,
            (rect.width - b.left - b.right).max(0.0),
            (rect.height - b.top - b.bottom).max(0.0),
        )
    };
    let Some(tile) = tile_rect(area, placement, image.width as f32, image.height as f32) else {
        return Ok(());
    };
    // Sample visible pixels rather than allocating one image per repetition.
    // Keep the original tile origin when the viewport cuts through a tile.
    let mut left = rect.x.max(0.0);
    let mut top = rect.y.max(0.0);
    let mut right = (rect.x + rect.width).min(ctx.vp_w);
    let mut bottom = (rect.y + rect.height).min(ctx.vp_h);
    if !placement.repeat.0 {
        left = left.max(tile.x);
        right = right.min(tile.x + tile.width);
    }
    if !placement.repeat.1 {
        top = top.max(tile.y);
        bottom = bottom.min(tile.y + tile.height);
    }
    let width = (right - left).max(0.0);
    let height = (bottom - top).max(0.0);
    if width == 0.0 || height == 0.0 {
        return Ok(());
    }
    let (w, h) = (width.ceil() as u32, height.ceil() as u32);
    let Some(bytes) = validate_raster_buffer(ctx.limits, w, h) else {
        return Ok(());
    };
    if !reserve(ctx, bytes) {
        return Ok(());
    }
    let mut pixels = vec![0; bytes];
    let color = paint.background_color;
    for y in 0..h {
        let dy = top - tile.y + (y as f32 + 0.5) * height / h as f32;
        let Some(sy) = coordinate(dy, tile.height, image.height, placement.repeat.1) else {
            continue;
        };
        for x in 0..w {
            let dx = left - tile.x + (x as f32 + 0.5) * width / w as f32;
            let Some(sx) = coordinate(dx, tile.width, image.width, placement.repeat.0) else {
                continue;
            };
            let i = (sy * image.width as usize + sx) * 4;
            let j = (y as usize * w as usize + x as usize) * 4;
            let src = &image_pixels[i..i + 4];
            if mask {
                let a = ((u16::from(src[3]) * u16::from(color.a) + 127) / 255) as u8;
                pixels[j..j + 4].copy_from_slice(&[color.r, color.g, color.b, a]);
            } else {
                pixels[j..j + 4].copy_from_slice(src);
            }
        }
    }
    let visible = Rect {
        x: left,
        y: top,
        width,
        height,
    };
    emit_background_pixels(
        visible,
        rect,
        paint.border_radii,
        w,
        h,
        pixels,
        ctx.limits,
        list,
    )
}

pub(super) fn reserve(ctx: &mut PaintCtx<'_>, bytes: usize) -> bool {
    // The display list holds every layer until the frame is serialized.
    let total = ctx.tile_bytes.saturating_add(bytes);
    if total > ctx.limits.max_ipc_frame_bytes {
        if !ctx.tile_limit_logged {
            ctx.tile_limit_logged = true;
            let _ = lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Layout,
                "CSS_TILE_BYTES",
                format!(
                    "CSS image layers require {total} bytes, frame limit {}",
                    ctx.limits.max_ipc_frame_bytes
                ),
            );
        }
        return false;
    }
    ctx.tile_bytes = total;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_css::Dimension::{Auto, Percent, Px};

    #[test]
    fn tile_size_preserves_aspect_and_positions_in_remaining_space() {
        let area = Rect::new(4.0, 6.0, 100.0, 100.0);
        let resolve = |size| {
            tile_rect(
                area,
                TilePlacement {
                    size,
                    position: (Percent(50.0), Percent(50.0)),
                    ..Default::default()
                },
                40.0,
                20.0,
            )
        };
        assert_eq!(
            resolve(TileSize::Contain),
            Some(Rect::new(4.0, 31.0, 100.0, 50.0))
        );
        assert_eq!(
            resolve(TileSize::Cover),
            Some(Rect::new(-46.0, 6.0, 200.0, 100.0))
        );
        assert_eq!(
            resolve(TileSize::Explicit(Auto, Percent(20.0))),
            Some(Rect::new(34.0, 46.0, 40.0, 20.0))
        );
        assert_eq!(resolve(TileSize::Explicit(Px(0.0), Auto)), None);
        assert_eq!(resolve(TileSize::Explicit(Px(-1.0), Auto)), None);
        assert_eq!(coordinate(-0.5, 4.0, 4, true), Some(3));
        assert_eq!(coordinate(-0.5, 4.0, 4, false), None);
    }
}
