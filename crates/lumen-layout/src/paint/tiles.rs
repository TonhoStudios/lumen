//! URL backgrounds and solid fills with alpha masks.
use super::{
    bands, push_rounded_clip, translate_rect, validate_raster_buffer, DisplayItem, DisplayList,
    ErrorTier, KeyBuilder, LumenError, PaintCtx, PaintStyle, RasterKind, Rect, Subsystem,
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

/// Draws the image layer `src` of a box whose border box is `rect`, in page coordinates.
pub(super) fn emit(
    ctx: &mut PaintCtx<'_>,
    src: &str,
    paint: &PaintStyle,
    rect: Rect,
    scroll: (f32, f32),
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
    // Sample pixels rather than allocating one image per repetition: those of the visible
    // columns, in bands of rows that stay the same while the page scrolls. The original tile
    // origin is kept when the viewport cuts through a tile.
    let mut left = rect.x.max(scroll.0);
    let mut top = rect.y;
    let mut right = (rect.x + rect.width).min(scroll.0 + ctx.vp_w);
    let mut bottom = rect.y + rect.height;
    if !placement.repeat.0 {
        left = left.max(tile.x);
        right = right.min(tile.x + tile.width);
    }
    if !placement.repeat.1 {
        top = top.max(tile.y);
        bottom = bottom.min(tile.y + tile.height);
    }
    let width = (right - left).max(0.0);
    if width == 0.0 || top >= bottom {
        return Ok(());
    }
    let color = paint.background_color;
    let color = mask.then_some([color.r, color.g, color.b, color.a]);
    let mut rounded = false;
    for (start, end) in bands::visible(
        (top, bottom),
        scroll.1,
        ctx.vp_h,
        ctx.limits.max_image_height,
    ) {
        let band = Rect::new(left, start, width, end - start);
        let (w, h) = (band.width.ceil() as u32, band.height.ceil() as u32);
        let Some(bytes) = validate_raster_buffer(ctx.limits, w, h) else {
            continue;
        };
        if !reserve(ctx, bytes) {
            break;
        }
        let key = KeyBuilder::new(RasterKind::Tiles)
            .long(image_pixels.id())
            .ints(&[
                u32::from(mask),
                u32::from(placement.repeat.0),
                u32::from(placement.repeat.1),
            ])
            .color(color.unwrap_or_default())
            .floats(&[left - tile.x, start - tile.y, tile.width, tile.height])
            .floats(&[band.width, band.height])
            .build();
        let size = (image.width, image.height);
        let pixels = ctx.cache.get_or_compute(key, || {
            Some(sample(
                &image_pixels,
                size,
                tile,
                placement.repeat,
                band,
                color,
                bytes,
            ))
        });
        let Some(rgba_pixels) = pixels else {
            continue;
        };
        if !rounded {
            let border = translate_rect(rect, scroll.0, scroll.1);
            rounded = push_rounded_clip(border, paint.border_radii, ctx.limits, list)?;
        }
        list.push_item(
            DisplayItem::DrawImage {
                rect: translate_rect(band, scroll.0, scroll.1),
                width: w,
                height: h,
                rgba_pixels,
            },
            ctx.limits,
        )?;
    }
    if rounded {
        list.push_item(DisplayItem::PopClip, ctx.limits)?;
    }
    Ok(())
}

/// The pixels (`bytes` of them, RGBA) of the part `area` of a layer that repeats `image` over
/// tiles like `tile`. With a `mask` color the image only gives its alpha.
fn sample(
    image: &[u8],
    (image_w, image_h): (u32, u32),
    tile: Rect,
    repeat: (bool, bool),
    area: Rect,
    mask: Option<[u8; 4]>,
    bytes: usize,
) -> Vec<u8> {
    let (w, h) = (area.width.ceil() as u32, area.height.ceil() as u32);
    let mut pixels = vec![0; bytes];
    // The column of the image each column of the area shows is the same on every row.
    let columns: Vec<Option<usize>> = (0..w)
        .map(|x| {
            let dx = area.x - tile.x + (x as f32 + 0.5) * area.width / w as f32;
            coordinate(dx, tile.width, image_w, repeat.0)
        })
        .collect();
    let rows = pixels.chunks_exact_mut(w as usize * 4);
    for (y, row) in rows.enumerate() {
        let dy = area.y - tile.y + (y as f32 + 0.5) * area.height / h as f32;
        let Some(sy) = coordinate(dy, tile.height, image_h, repeat.1) else {
            continue;
        };
        for (out, column) in row.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            let Some(sx) = column else {
                continue;
            };
            let i = (sy * image_w as usize + sx) * 4;
            let src = &image[i..i + 4];
            match mask {
                Some([r, g, b, a]) => {
                    let a = ((u16::from(src[3]) * u16::from(a) + 127) / 255) as u8;
                    *out = [r, g, b, a];
                }
                None => out.copy_from_slice(src),
            }
        }
    }
    pixels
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
