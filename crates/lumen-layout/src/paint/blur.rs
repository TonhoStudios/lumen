//! Gaussian blur for solid backgrounds. Each tile holds the shape mask,
//! horizontal pass and final alpha in separate channels of one RGBA buffer.
use super::*;

// Wide filters need only a few samples per standard deviation. The image
// sampler interpolates the result. Keep three standard deviations on each side.
const RADIUS: usize = 9;

pub(super) fn emit(
    ctx: &mut PaintCtx<'_>,
    paint: &PaintStyle,
    rect: Rect,
    list: &mut DisplayList,
) -> Result<(), LumenError> {
    let sigma = clamp_shadow_blur(ctx, paint.filter_blur);
    if sigma <= 0.0 || rect.width <= 0.0 || rect.height <= 0.0 {
        return Ok(());
    }
    let step = (sigma / 3.0).max(1.0);
    let margin = (3.0 * sigma).ceil() + step;
    let view = ctx.view;
    // Include input just outside the viewport so the visible edge has a
    // complete kernel, without allocating the full page-sized source.
    let x = (rect.x.max(view.x) - margin).floor();
    let y = (rect.y.max(view.y) - margin).floor();
    let right = (rect.x + rect.width).min(view.x + view.width) + margin;
    let bottom = (rect.y + rect.height).min(view.y + view.height) + margin;
    let w = ((right - x) / step).ceil() as u32;
    let h = ((bottom - y) / step).ceil() as u32;
    let area = Rect::new(x, y, w as f32 * step, h as f32 * step);
    if !ctx.shows(area) {
        return Ok(());
    }
    let Some(bytes) = validate_raster_buffer(ctx.limits, w, h) else {
        return Ok(());
    };
    if !tiles::reserve(ctx, bytes) {
        return Ok(());
    }
    let r = clamp_rounded_rect_radii(paint.border_radii, rect.width, rect.height);
    let c = paint.background_color;
    let local = Rect::new(rect.x - x, rect.y - y, rect.width, rect.height);
    let key = KeyBuilder::new(RasterKind::BlurredFill)
        .ints(&[w, h])
        .color([c.r, c.g, c.b, c.a])
        .floats(&[
            sigma,
            local.x,
            local.y,
            local.width,
            local.height,
            r.top_left,
            r.top_right,
            r.bottom_left,
            r.bottom_right,
        ])
        .build();
    let pixels = ctx.cache.get_or_compute(key, || {
        let mut data = vec![0; bytes];
        // Weight partial cells so narrow shapes survive downsampling.
        for (i, pixel) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x = (i % w as usize) as f32 * step;
            let y = (i / w as usize) as f32 * step;
            let left = x.max(local.x);
            let top = y.max(local.y);
            let right = (x + step).min(local.x + local.width);
            let bottom = (y + step).min(local.y + local.height);
            if left >= right || top >= bottom {
                continue;
            }
            let d = distance_outside_rounded_rect(
                (left + right) * 0.5,
                (top + bottom) * 0.5,
                local.x,
                local.y,
                local.x + local.width,
                local.y + local.height,
                r,
            );
            if d == 0.0 {
                let coverage = ((right - left) / step) * ((bottom - top) / step);
                pixel[0] = (coverage * 255.0).round() as u8;
            }
        }
        convolve(&mut data, w as usize, sigma / step, c);
        Some(data)
    });
    if let Some(rgba_pixels) = pixels {
        list.push_item(
            DisplayItem::DrawImage {
                rect: area,
                width: w,
                height: h,
                rgba_pixels,
            },
            ctx.limits,
        )?;
    }
    Ok(())
}

fn convolve(data: &mut [u8], width: usize, sigma: f32, color: Color) {
    let radius = ((sigma * 3.0).ceil() as usize).min(RADIUS);
    let mut weights = [0.0; 2 * RADIUS + 1];
    let kernel = &mut weights[..=radius * 2];
    for (i, w) in kernel.iter_mut().enumerate() {
        let distance = i.abs_diff(radius) as f32 / sigma;
        *w = (-0.5 * distance * distance).exp();
    }
    let sum: f32 = kernel.iter().sum();
    for w in kernel.iter_mut() {
        *w /= sum;
    }
    let height = data.len() / 4 / width;
    for (pass, stride, len) in [(0, 1, width), (1, width, height)] {
        for i in 0..width * height {
            let at = if pass == 0 { i % width } else { i / width };
            let first = radius.saturating_sub(at);
            let last = kernel.len().min(len - at + radius);
            let base = i - radius.min(at) * stride;
            let mut value = 0.0;
            for (j, weight) in kernel[first..last].iter().enumerate() {
                value += *weight * f32::from(data[(base + j * stride) * 4 + pass]);
            }
            if pass == 0 {
                data[4 * i + 1] = value.round() as u8;
            } else {
                data[4 * i + 3] = (value * f32::from(color.a) / 255.0).round() as u8;
            }
        }
    }
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel[..3].copy_from_slice(&[color.r, color.g, color.b]);
    }
}
