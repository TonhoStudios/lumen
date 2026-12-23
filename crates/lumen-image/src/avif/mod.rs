//! AVIF decoding: AV1 still pictures in a HEIF container, alone or as the tiles of a grid, with
//! an optional alpha plane, then cropped, turned and mirrored as the file asks. Of an animated
//! or layered file, the primary image at its highest quality is shown.
//!
//! AV1 itself is decoded by `lumen-av1`. Sizes come from the file and are checked against
//! `ResourceLimits` before anything is allocated.

mod boxes;
mod color;

use lumen_av1::{Av1Stream, ColorInfo, LayerSelection, Picture, SampleFormat, SamplePlanes};
use lumen_error::LumenError;
use lumen_limits::ResourceLimits;

use crate::{image_error, limit_to_image_error, DecodeMemory, DecodedImage, ImageFormat};
use boxes::{CleanAperture, Container, Item, Property};

pub(crate) use boxes::is_avif;

/// Smallest side of a grid's tiles (ISO/IEC 23000-22, 7.3.11.4.2). It bounds their number.
const MIN_TILE_SIDE: u32 = 64;

pub(crate) fn avif_error(detail: impl AsRef<str>) -> LumenError {
    image_error("IMAGE_INVALID_AVIF", detail)
}

/// An image of the file: one coded picture, or a grid of them.
struct Source<'c, 'a> {
    container: &'c Container<'a>,
    /// The coded pictures, in rows.
    tiles: Vec<u32>,
    columns: usize,
    rows: usize,
    /// Size of each tile, and of the image they make together.
    tile_size: (u32, u32),
    size: (u32, u32),
    /// The most memory decoding a tile takes, its planes included.
    tile_peak: usize,
    format: SampleFormat,
    color: ColorInfo,
}

/// The property `pick` finds, if `properties` have it.
fn find<'a, T>(
    properties: &[Property<'a>],
    pick: impl Fn(&Property<'a>) -> Option<T>,
) -> Option<T> {
    properties.iter().find_map(pick)
}

/// The colors a file states for an image, over those of the AV1 stream.
fn stated_colors(properties: &[Property<'_>]) -> Option<ColorInfo> {
    find(properties, |property| match property {
        Property::Colors(nclx) => Some(ColorInfo {
            primaries: nclx.primaries,
            matrix: nclx.matrix,
            full_range: nclx.full_range,
        }),
        _ => None,
    })
}

/// Opens the coded picture `item` and calls `use_stream` with it.
fn with_stream<T>(
    container: &Container<'_>,
    item: &Item,
    limits: &ResourceLimits,
    use_stream: impl FnOnce(Av1Stream<'_>) -> Result<T, LumenError>,
) -> Result<T, LumenError> {
    if &item.kind != b"av01" {
        return Err(avif_error(format!(
            "the image is coded as '{}', not AV1",
            item.kind.escape_ascii()
        )));
    }
    let properties = container.properties(item)?;
    let config = find(&properties, |property| match property {
        Property::Av1Config(config) => Some(*config),
        _ => None,
    })
    .ok_or_else(|| avif_error("an AV1 image has no av1C property"))?;
    let layers = LayerSelection {
        operating_point: find(&properties, |property| match property {
            Property::OperatingPoint(point) => Some(*point),
            _ => None,
        })
        .unwrap_or(0),
        // 0xFFFF asks for every layer.
        max_layer: find(&properties, |property| match property {
            Property::Layer(layer) => u8::try_from(*layer).ok(),
            _ => None,
        }),
    };
    let data = container.data(item)?;
    let max_pixels = (limits.max_image_bytes / 4) as u64;
    let stream = Av1Stream::open(&data, config, layers, max_pixels)
        .map_err(|error| avif_error(error.to_string()))?;
    use_stream(stream)
}

impl<'c, 'a> Source<'c, 'a> {
    /// Reads the headers of image `id`.
    fn open(
        container: &'c Container<'a>,
        id: u32,
        limits: &ResourceLimits,
    ) -> Result<Self, LumenError> {
        let item = container.item(id)?;
        if &item.kind == b"grid" {
            let data = container.data(item)?;
            Self::open_grid(container, id, item, &data, limits)
        } else {
            Self::open_tiles(container, vec![id], (1, 1), None, limits)
        }
    }

    fn open_grid(
        container: &'c Container<'a>,
        id: u32,
        item: &Item,
        data: &[u8],
        limits: &ResourceLimits,
    ) -> Result<Self, LumenError> {
        let size = match *data {
            [0, flags, _, _, w0, w1, h0, h1, ..] if flags & 1 == 0 => (
                u32::from(u16::from_be_bytes([w0, w1])),
                u32::from(u16::from_be_bytes([h0, h1])),
            ),
            [0, _, _, _, w0, w1, w2, w3, h0, h1, h2, h3, ..] => (
                u32::from_be_bytes([w0, w1, w2, w3]),
                u32::from_be_bytes([h0, h1, h2, h3]),
            ),
            _ => return Err(avif_error("the image grid is malformed")),
        };
        let (rows, columns) = (usize::from(data[2]) + 1, usize::from(data[3]) + 1);
        let tiles = container.tiles(id);
        if tiles.len() != rows * columns {
            return Err(avif_error(format!(
                "the image grid needs {} tiles but has {}",
                rows * columns,
                tiles.len()
            )));
        }
        let mut source = Self::open_tiles(
            container,
            tiles.to_vec(),
            (columns, rows),
            Some(size),
            limits,
        )?;
        if let Some(color) = stated_colors(&container.properties(item)?) {
            source.color = color;
        }
        Ok(source)
    }

    /// An image of `tiles`, all like the first one, cropped to `size` when it is given.
    fn open_tiles(
        container: &'c Container<'a>,
        tiles: Vec<u32>,
        (columns, rows): (usize, usize),
        size: Option<(u32, u32)>,
        limits: &ResourceLimits,
    ) -> Result<Self, LumenError> {
        let first = container.item(tiles[0])?;
        let (info, tile_peak) = with_stream(container, first, limits, |stream| {
            Ok((stream.info(), stream.peak_bytes()))
        })?;
        let tile_size = (info.width, info.height);
        let size = size.unwrap_or(tile_size);
        for (width, height) in [tile_size, size] {
            limits
                .validate_image_dimensions(width, height)
                .map_err(limit_to_image_error)?;
        }
        if tiles.len() > 1 {
            // Every tile shows: the last row and column may stick out, not lie outside.
            let covers = |tile: u32, count: usize, size: u32| {
                let (tile, count, size) = (u64::from(tile), count as u64, u64::from(size));
                tile * count >= size && tile * (count - 1) < size
            };
            let halved = |tile: u32, half: bool| half && !tile.is_multiple_of(2);
            if tile_size.0.min(tile_size.1) < MIN_TILE_SIDE
                || !covers(tile_size.0, columns, size.0)
                || !covers(tile_size.1, rows, size.1)
                || halved(tile_size.0, info.format.subsampling_x)
                || halved(tile_size.1, info.format.subsampling_y)
            {
                return Err(avif_error("the tiles do not fit the image grid"));
            }
        }
        let color = stated_colors(&container.properties(first)?).unwrap_or(info.color);
        Ok(Self {
            container,
            tiles,
            columns,
            rows,
            tile_size,
            size,
            tile_peak,
            format: info.format,
            color,
        })
    }

    /// The most memory [`decode`](Self::decode) takes, its result included.
    fn peak(&self) -> usize {
        if self.tiles.len() == 1 {
            self.tile_peak
        } else {
            self.tile_peak.saturating_add(self.planes_len())
        }
    }

    /// Bytes the planes of the whole image take.
    fn planes_len(&self) -> usize {
        self.format
            .sample_count(self.size.0 as usize, self.size.1 as usize)
            .saturating_mul(self.format.sample_bytes())
    }

    /// Decodes the image: its tiles, put together.
    fn decode(&self, limits: &ResourceLimits) -> Result<Picture, LumenError> {
        let decode_tile = |id: u32| {
            // Lets the watchdog tell a large image from a decoder that hangs.
            lumen_limits::note_progress();
            with_stream(self.container, self.container.item(id)?, limits, |stream| {
                let info = stream.info();
                if (info.width, info.height) != self.tile_size || info.format != self.format {
                    return Err(avif_error("the tiles of the image grid differ"));
                }
                stream
                    .decode()
                    .map_err(|error| avif_error(error.to_string()))
            })
        };
        if let [only] = self.tiles[..] {
            return decode_tile(only);
        }
        let (width, height) = (self.size.0 as usize, self.size.1 as usize);
        let chroma = self.format.chroma_size(width, height);
        let sizes: &[(usize, usize)] = if self.format.monochrome {
            &[(width, height)]
        } else {
            &[(width, height), chroma, chroma]
        };
        let tile = (self.tile_size.0 as usize, self.tile_size.1 as usize);
        let tile_chroma = self.format.chroma_size(tile.0, tile.1);
        let tile_sizes = [tile, tile_chroma, tile_chroma];
        let mut planes = if self.format.sample_bytes() == 1 {
            SamplePlanes::U8(sizes.iter().map(|&(w, h)| vec![0; w * h]).collect())
        } else {
            SamplePlanes::U16(sizes.iter().map(|&(w, h)| vec![0; w * h]).collect())
        };
        for (index, &id) in self.tiles.iter().enumerate() {
            let place = (index % self.columns, index / self.columns);
            debug_assert!(place.1 < self.rows);
            let picture = decode_tile(id)?;
            match (&mut planes, &picture.planes) {
                (SamplePlanes::U8(into), SamplePlanes::U8(from)) => {
                    copy_tile(into, sizes, from, &tile_sizes, place);
                }
                (SamplePlanes::U16(into), SamplePlanes::U16(from)) => {
                    copy_tile(into, sizes, from, &tile_sizes, place);
                }
                _ => return Err(avif_error("the tiles of the image grid differ")),
            }
        }
        Ok(Picture {
            width: self.size.0,
            height: self.size.1,
            format: self.format,
            planes,
        })
    }
}

/// Copies the planes of the tile at `(column, row)` to their place in the planes of the image,
/// without what sticks out.
fn copy_tile<S: Copy>(
    into: &mut [Vec<S>],
    sizes: &[(usize, usize)],
    from: &[Vec<S>],
    tile_sizes: &[(usize, usize)],
    (column, row): (usize, usize),
) {
    for (((into, &(width, height)), from), &(tile_w, tile_h)) in
        into.iter_mut().zip(sizes).zip(from).zip(tile_sizes)
    {
        let (left, top) = (column * tile_w, row * tile_h);
        let shown = tile_w.min(width.saturating_sub(left));
        for (y, source) in from
            .chunks_exact(tile_w)
            .enumerate()
            .take(height.saturating_sub(top))
        {
            let start = (top + y) * width + left;
            into[start..start + shown].copy_from_slice(&source[..shown]);
        }
    }
}

/// The alpha plane of `image`: an image of its own, or one for each tile of a grid.
fn open_alpha<'c, 'a>(
    container: &'c Container<'a>,
    image: &Source<'c, 'a>,
    limits: &ResourceLimits,
) -> Result<Option<(Source<'c, 'a>, bool)>, LumenError> {
    let id = container.primary();
    if let Some(alpha) = container.alpha_of(id) {
        let premultiplied = container.is_premultiplied(id, alpha);
        return Source::open(container, alpha, limits).map(|alpha| Some((alpha, premultiplied)));
    }
    let tiles: Option<Vec<u32>> = image
        .tiles
        .iter()
        .map(|&tile| container.alpha_of(tile))
        .collect();
    let Some(tiles) = tiles.filter(|tiles| tiles.len() > 1) else {
        return Ok(None);
    };
    let premultiplied = container.is_premultiplied(image.tiles[0], tiles[0]);
    let grid = (image.columns, image.rows);
    Source::open_tiles(container, tiles, grid, Some(image.size), limits)
        .map(|alpha| Some((alpha, premultiplied)))
}

/// Decodes an AVIF file into RGBA8 while enforcing `limits`.
pub(crate) fn decode_avif(
    bytes: &[u8],
    limits: &ResourceLimits,
    memory: &mut DecodeMemory,
) -> Result<DecodedImage, LumenError> {
    let container = Container::parse(bytes)?;
    let primary = container.item(container.primary())?;
    let properties = container.properties(primary)?;
    let image = Source::open(&container, container.primary(), limits)?;
    let alpha = open_alpha(&container, &image, limits)?;

    let size = (image.size.0 as usize, image.size.1 as usize);
    let rgba_len = size.0 * size.1 * 4;
    let alpha_peak = alpha.as_ref().map_or(0, |(alpha, _)| alpha.peak());
    let turned = properties
        .iter()
        .any(|property| matches!(property, Property::Rotate(turns) if turns % 2 == 1));
    // In turn: the color planes being decoded; those planes with the pixels; the pixels with
    // the alpha plane, then with their turned copy.
    memory.reserve(
        image.peak().max(
            rgba_len.saturating_add(image.planes_len().max(alpha_peak).max(if turned {
                rgba_len
            } else {
                0
            })),
        ),
    );

    let picture = image.decode(limits)?;
    let mut rgba = color::to_rgba(&picture, image.color)?;
    drop(picture);
    if let Some((alpha, premultiplied)) = alpha {
        let plane = alpha.decode(limits)?;
        color::apply_alpha(&mut rgba, size, &plane, alpha.color)?;
        if premultiplied {
            color::unpremultiply(&mut rgba);
        }
    }

    let mut pixels = Pixels { size, rgba };
    for property in &properties {
        match property {
            Property::Crop(aperture) => pixels.crop(aperture)?,
            Property::Rotate(turns) => pixels.rotate(*turns),
            Property::Mirror { horizontal } => pixels.mirror(*horizontal),
            _ => {}
        }
    }
    Ok(DecodedImage {
        width: pixels.size.0 as u32,
        height: pixels.size.1 as u32,
        format: ImageFormat::Avif,
        rgba_pixels: pixels.rgba,
    })
}

/// RGBA8 pixels and the transformations a file applies to them.
struct Pixels {
    size: (usize, usize),
    rgba: Vec<u8>,
}

/// Where a part of `size` pixels starts and how many it has, along one side of an image.
fn aperture_span(
    side: usize,
    (size, size_unit): (u32, u32),
    (offset, offset_unit): (i32, u32),
) -> Option<(usize, usize)> {
    if size_unit == 0 || offset_unit == 0 {
        return None;
    }
    let length = usize::try_from(size / size_unit).ok()?;
    // offset + (side - size) / 2, over a common denominator.
    let (size, size_unit) = (i128::from(size), i128::from(size_unit));
    let (offset, offset_unit) = (i128::from(offset), i128::from(offset_unit));
    let start = (2 * offset * size_unit + (side as i128 * size_unit - size) * offset_unit)
        .div_euclid(2 * offset_unit * size_unit);
    let start = usize::try_from(start).ok()?;
    (length > 0 && start.checked_add(length)? <= side).then_some((start, length))
}

impl Pixels {
    fn crop(&mut self, aperture: &CleanAperture) -> Result<(), LumenError> {
        let (width, height) = self.size;
        let spans = aperture_span(width, aperture.width, aperture.offset_x).zip(aperture_span(
            height,
            aperture.height,
            aperture.offset_y,
        ));
        let Some(((left, new_width), (top, new_height))) = spans else {
            return Err(avif_error(
                "the image is cropped to a part it does not have",
            ));
        };
        for y in 0..new_height {
            let from = ((top + y) * width + left) * 4;
            self.rgba
                .copy_within(from..from + new_width * 4, y * new_width * 4);
        }
        self.rgba.truncate(new_width * new_height * 4);
        self.rgba.shrink_to_fit();
        self.size = (new_width, new_height);
        Ok(())
    }

    /// Turns the image `turns` quarters anti-clockwise.
    fn rotate(&mut self, turns: u8) {
        if turns >= 2 {
            // Half a turn: the pixels in reverse order.
            self.rgba.as_chunks_mut::<4>().0.reverse();
        }
        if turns % 2 == 1 {
            let (width, height) = self.size;
            let source = self.rgba.as_chunks::<4>().0;
            let mut turned = Vec::with_capacity(self.rgba.len());
            for x in (0..width).rev() {
                for y in 0..height {
                    turned.extend_from_slice(&source[y * width + x]);
                }
            }
            self.rgba = turned;
            self.size = (height, width);
        }
    }

    /// Swaps left and right when `horizontal`, else top and bottom.
    fn mirror(&mut self, horizontal: bool) {
        let (width, height) = self.size;
        let pixels = self.rgba.as_chunks_mut::<4>().0;
        if horizontal {
            for row in pixels.chunks_exact_mut(width) {
                row.reverse();
            }
        } else {
            for y in 0..height / 2 {
                let (top, bottom) = pixels.split_at_mut((height - 1 - y) * width);
                top[y * width..(y + 1) * width].swap_with_slice(&mut bottom[..width]);
            }
        }
    }
}

#[cfg(test)]
mod tests;
