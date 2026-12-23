//! The HEIF container of an AVIF file (ISO/IEC 14496-12 and 23008-12): the items of its `meta`
//! box, their properties, and how they refer to each other.
//!
//! Everything read here borrows from the file. Counts and offsets come from the file too, so
//! each is checked against the bytes that are there before it is used.

use std::borrow::Cow;
use std::collections::BTreeMap;

use lumen_error::LumenError;

use super::avif_error;

/// Items a file may hold: the tiles of two grids (colors and alpha) and more.
const MAX_ITEMS: usize = 16 * 1024;
/// Properties a file may hold.
const MAX_PROPERTIES: usize = 4096;
/// Properties one item may have.
const MAX_ITEM_PROPERTIES: usize = 64;
/// Parts the data of one item may be split into.
const MAX_EXTENTS: usize = 1024;

/// The type of a box and its payload.
type RawBox<'a> = ([u8; 4], &'a [u8]);

/// A cursor over the payload of a box.
struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], LumenError> {
        let (head, rest) = self
            .data
            .split_at_checked(len)
            .ok_or_else(|| avif_error("a box is truncated"))?;
        self.data = rest;
        Ok(head)
    }

    /// Reads a big-endian number of `len` bytes, at most 8.
    fn uint(&mut self, len: usize) -> Result<u64, LumenError> {
        Ok(self
            .take(len)?
            .iter()
            .fold(0, |value, &byte| value << 8 | u64::from(byte)))
    }

    fn u8(&mut self) -> Result<u8, LumenError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, LumenError> {
        Ok(self.uint(2)? as u16)
    }

    fn u32(&mut self) -> Result<u32, LumenError> {
        Ok(self.uint(4)? as u32)
    }

    fn four_cc(&mut self) -> Result<[u8; 4], LumenError> {
        Ok(self.u32()?.to_be_bytes())
    }

    /// Reads an item number, of 16 or 32 bits.
    fn item_id(&mut self, wide: bool) -> Result<u32, LumenError> {
        if wide {
            self.u32()
        } else {
            self.u16().map(u32::from)
        }
    }

    /// Reads the version and flags that start a "full" box.
    fn version_and_flags(&mut self) -> Result<(u8, u32), LumenError> {
        let word = self.u32()?;
        Ok(((word >> 24) as u8, word & 0x00FF_FFFF))
    }

    /// The next box: its type and payload. `None` at the end.
    fn next_box(&mut self) -> Result<Option<RawBox<'a>>, LumenError> {
        if self.data.is_empty() {
            return Ok(None);
        }
        let size = self.u32()?;
        let kind = self.four_cc()?;
        let payload = match size {
            // To the end of the file.
            0 => self.data.len(),
            1 => usize::try_from(self.uint(8)?)
                .ok()
                .and_then(|size| size.checked_sub(16))
                .ok_or_else(|| avif_error("a box has an impossible size"))?,
            _ => (size as usize)
                .checked_sub(8)
                .ok_or_else(|| avif_error("a box has an impossible size"))?,
        };
        Ok(Some((kind, self.take(payload)?)))
    }
}

/// `clap`: the part of the image to show, as fractions `(numerator, denominator)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CleanAperture {
    pub width: (u32, u32),
    pub height: (u32, u32),
    /// Offsets of the part's center from the image's.
    pub offset_x: (i32, u32),
    pub offset_y: (i32, u32),
}

/// `nclx` colors: code points of ITU-T H.273.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Nclx {
    pub primaries: u16,
    pub matrix: u16,
    pub full_range: bool,
}

/// A property of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Property<'a> {
    /// `av1C`: OBUs stored apart from the coded data.
    Av1Config(&'a [u8]),
    /// `ispe`: width and height.
    Size(u32, u32),
    Colors(Nclx),
    /// `auxC`: whether the auxiliary image is an alpha plane.
    Auxiliary {
        alpha: bool,
    },
    Crop(CleanAperture),
    /// `irot`: quarter turns, anti-clockwise.
    Rotate(u8),
    /// `imir`: whether left and right change places, else top and bottom do.
    Mirror {
        horizontal: bool,
    },
    /// `lsel`: the spatial layer to show.
    Layer(u16),
    /// `a1op`: the AV1 operating point to decode.
    OperatingPoint(u8),
    /// Carries nothing the decoder needs.
    Informative,
    Unknown([u8; 4]),
}

fn parse_property<'a>(kind: [u8; 4], payload: &'a [u8]) -> Result<Property<'a>, LumenError> {
    let mut r = Reader { data: payload };
    Ok(match &kind {
        b"av1C" => {
            let head = r.take(4)?;
            if head[0] != 0x81 {
                return Err(avif_error("unknown av1C version"));
            }
            Property::Av1Config(r.data)
        }
        b"ispe" => {
            r.version_and_flags()?;
            Property::Size(r.u32()?, r.u32()?)
        }
        b"colr" => {
            if &r.four_cc()? == b"nclx" {
                let primaries = r.u16()?;
                let _transfer = r.u16()?;
                Property::Colors(Nclx {
                    primaries,
                    matrix: r.u16()?,
                    full_range: r.u8()? & 0x80 != 0,
                })
            } else {
                // An ICC profile; the engine does not manage colors for other formats either.
                Property::Informative
            }
        }
        b"auxC" => {
            r.version_and_flags()?;
            let urn = r.data.split(|&byte| byte == 0).next().unwrap_or_default();
            Property::Auxiliary {
                alpha: urn == b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha"
                    || urn == b"urn:mpeg:hevc:2015:auxid:1",
            }
        }
        b"clap" => Property::Crop(CleanAperture {
            width: (r.u32()?, r.u32()?),
            height: (r.u32()?, r.u32()?),
            offset_x: (r.u32()? as i32, r.u32()?),
            offset_y: (r.u32()? as i32, r.u32()?),
        }),
        b"irot" => Property::Rotate(r.u8()? & 3),
        b"imir" => Property::Mirror {
            horizontal: r.u8()? & 1 == 1,
        },
        b"lsel" => Property::Layer(r.u16()?),
        b"a1op" => Property::OperatingPoint(r.u8()?),
        b"pixi" | b"pasp" | b"a1lx" | b"clli" | b"mdcv" | b"cclv" | b"amve" | b"free" | b"skip"
        | b"rloc" | b"cdsc" | b"altt" | b"udes" => Property::Informative,
        _ => Property::Unknown(kind),
    })
}

/// Where the data of an item is: in the file or in the `idat` box.
#[derive(Debug, Clone, Default)]
struct Location {
    in_idat: bool,
    /// Offset and length of each part. No length means the rest of the source.
    extents: Vec<(u64, u64)>,
}

/// One item: a coded image, a grid of others, or metadata.
#[derive(Debug, Clone, Default)]
pub(super) struct Item {
    pub kind: [u8; 4],
    location: Location,
    /// Indices into the file's properties, from 1, and whether each is essential.
    properties: Vec<(u16, bool)>,
}

/// The items of a file.
#[derive(Debug)]
pub(super) struct Container<'a> {
    file: &'a [u8],
    idat: &'a [u8],
    primary: u32,
    items: BTreeMap<u32, Item>,
    properties: Vec<Property<'a>>,
    /// The images a grid is made of, in order.
    tiles: BTreeMap<u32, Vec<u32>>,
    /// The auxiliary images of an image.
    auxiliaries: BTreeMap<u32, Vec<u32>>,
    /// The alpha planes that the colors of an image were multiplied by.
    premultiplied_by: BTreeMap<u32, Vec<u32>>,
}

/// Whether `bytes` start with an `ftyp` box that names an AVIF brand.
pub(crate) fn is_avif(bytes: &[u8]) -> bool {
    let Some(b"ftyp") = bytes.get(4..8) else {
        return false;
    };
    let size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    // The major brand, a version, then compatible brands. Longer lists are not searched whole.
    let brands = &bytes[8..size.clamp(8, 512).min(bytes.len())];
    brands
        .as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .any(|(i, brand)| i != 1 && (brand == b"avif" || brand == b"avis"))
}

impl<'a> Container<'a> {
    /// Reads the `meta` box of `file`.
    pub(super) fn parse(file: &'a [u8]) -> Result<Self, LumenError> {
        let mut boxes = Reader { data: file };
        let meta = loop {
            match boxes.next_box()? {
                Some((kind, payload)) if &kind == b"meta" => break payload,
                Some(_) => {}
                None => return Err(avif_error("the file has no meta box")),
            }
        };
        let mut container = Self {
            file,
            idat: &[],
            primary: 0,
            items: BTreeMap::new(),
            properties: Vec::new(),
            tiles: BTreeMap::new(),
            auxiliaries: BTreeMap::new(),
            premultiplied_by: BTreeMap::new(),
        };
        let mut r = Reader { data: meta };
        r.version_and_flags()?;
        let mut primary = None;
        while let Some((kind, payload)) = r.next_box()? {
            let mut r = Reader { data: payload };
            match &kind {
                b"pitm" => {
                    let (version, _) = r.version_and_flags()?;
                    primary = Some(r.item_id(version != 0)?);
                }
                b"iinf" => container.read_item_infos(r)?,
                b"iloc" => container.read_locations(r)?,
                b"iref" => container.read_references(r)?,
                b"iprp" => container.read_properties(r)?,
                b"idat" => container.idat = payload,
                _ => {}
            }
        }
        container.primary = primary.ok_or_else(|| avif_error("the file has no primary image"))?;
        Ok(container)
    }

    /// The item numbered `id`, added if the file has not named it yet.
    fn item_mut(&mut self, id: u32) -> Result<&mut Item, LumenError> {
        if self.items.len() >= MAX_ITEMS && !self.items.contains_key(&id) {
            return Err(avif_error("the file has too many items"));
        }
        Ok(self.items.entry(id).or_default())
    }

    fn read_item_infos(&mut self, mut r: Reader<'a>) -> Result<(), LumenError> {
        let (version, _) = r.version_and_flags()?;
        let count = r.item_id(version != 0)?;
        for _ in 0..count {
            let Some((kind, payload)) = r.next_box()? else {
                return Err(avif_error("the item list is truncated"));
            };
            if &kind != b"infe" {
                continue;
            }
            let mut r = Reader { data: payload };
            let (version, _) = r.version_and_flags()?;
            if version < 2 {
                // Older entries describe files, not images.
                continue;
            }
            let id = r.item_id(version > 2)?;
            let _protection = r.u16()?;
            self.item_mut(id)?.kind = r.four_cc()?;
        }
        Ok(())
    }

    fn read_locations(&mut self, mut r: Reader<'a>) -> Result<(), LumenError> {
        let (version, _) = r.version_and_flags()?;
        if version > 2 {
            return Err(avif_error("unknown iloc version"));
        }
        let sizes = r.u16()?;
        let [offset_size, length_size, base_size, index_size] =
            [12, 8, 4, 0].map(|shift| usize::from(sizes >> shift & 0xF));
        let index_size = if version == 0 { 0 } else { index_size };
        if [offset_size, length_size, base_size, index_size]
            .iter()
            .any(|size| !matches!(size, 0 | 4 | 8))
        {
            return Err(avif_error("iloc has an impossible field size"));
        }
        let count = r.item_id(version == 2)?;
        for _ in 0..count {
            let id = r.item_id(version == 2)?;
            let construction = if version == 0 { 0 } else { r.u16()? & 0xF };
            let data_reference = r.u16()?;
            let base = r.uint(base_size)?;
            let extent_count = usize::from(r.u16()?);
            if extent_count > MAX_EXTENTS {
                return Err(avif_error("an item is split into too many parts"));
            }
            let mut extents = Vec::with_capacity(extent_count);
            for _ in 0..extent_count {
                r.uint(index_size)?;
                let offset = r.uint(offset_size)?.saturating_add(base);
                extents.push((offset, r.uint(length_size)?));
            }
            if construction > 1 || data_reference != 0 {
                // Data in other items or files: left without a location, an error if needed.
                extents.clear();
            }
            self.item_mut(id)?.location = Location {
                in_idat: construction == 1,
                extents,
            };
        }
        Ok(())
    }

    fn read_references(&mut self, mut r: Reader<'a>) -> Result<(), LumenError> {
        let (version, _) = r.version_and_flags()?;
        let wide = version != 0;
        while let Some((kind, payload)) = r.next_box()? {
            let mut r = Reader { data: payload };
            let from = r.item_id(wide)?;
            let count = r.u16()?;
            for _ in 0..count {
                let to = r.item_id(wide)?;
                match &kind {
                    b"dimg" => self.tiles.entry(from).or_default().push(to),
                    // From the auxiliary image to the image it goes with.
                    b"auxl" => self.auxiliaries.entry(to).or_default().push(from),
                    b"prem" => self.premultiplied_by.entry(from).or_default().push(to),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn read_properties(&mut self, mut r: Reader<'a>) -> Result<(), LumenError> {
        while let Some((kind, payload)) = r.next_box()? {
            let mut r = Reader { data: payload };
            match &kind {
                b"ipco" => {
                    while let Some((kind, payload)) = r.next_box()? {
                        if self.properties.len() >= MAX_PROPERTIES {
                            return Err(avif_error("the file has too many properties"));
                        }
                        self.properties.push(parse_property(kind, payload)?);
                    }
                }
                b"ipma" => {
                    let (version, flags) = r.version_and_flags()?;
                    let count = r.u32()?;
                    for _ in 0..count {
                        let id = r.item_id(version != 0)?;
                        let associations = usize::from(r.u8()?);
                        let item = self.item_mut(id)?;
                        for _ in 0..associations {
                            let (index, essential) = if flags & 1 == 1 {
                                let word = r.u16()?;
                                (word & 0x7FFF, word & 0x8000 != 0)
                            } else {
                                let byte = r.u8()?;
                                (u16::from(byte & 0x7F), byte & 0x80 != 0)
                            };
                            if item.properties.len() >= MAX_ITEM_PROPERTIES {
                                return Err(avif_error("an item has too many properties"));
                            }
                            // 0 stands for no property.
                            if index != 0 {
                                item.properties.push((index, essential));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The number of the image to show.
    pub(super) fn primary(&self) -> u32 {
        self.primary
    }

    pub(super) fn item(&self, id: u32) -> Result<&Item, LumenError> {
        self.items
            .get(&id)
            .ok_or_else(|| avif_error("the file refers to an item it does not have"))
    }

    /// The properties of `item`, in the order they apply. Fails on one that is essential to
    /// showing the image and not known here.
    pub(super) fn properties(&self, item: &Item) -> Result<Vec<Property<'a>>, LumenError> {
        item.properties
            .iter()
            .map(|&(index, essential)| {
                let property = self
                    .properties
                    .get(usize::from(index) - 1)
                    .copied()
                    .ok_or_else(|| avif_error("an item has a property the file lacks"))?;
                match property {
                    Property::Unknown(kind) if essential => Err(avif_error(format!(
                        "the image needs the unknown property '{}'",
                        kind.escape_ascii()
                    ))),
                    property => Ok(property),
                }
            })
            .collect()
    }

    /// The data of `item`, joined if it is stored in parts.
    pub(super) fn data(&self, item: &Item) -> Result<Cow<'a, [u8]>, LumenError> {
        let source = if item.location.in_idat {
            self.idat
        } else {
            self.file
        };
        let part = |&(offset, len): &(u64, u64)| -> Result<&'a [u8], LumenError> {
            let rest = usize::try_from(offset)
                .ok()
                .and_then(|offset| source.get(offset..))
                .ok_or_else(|| avif_error("an item lies outside the file"))?;
            if len == 0 {
                return Ok(rest);
            }
            usize::try_from(len)
                .ok()
                .and_then(|len| rest.get(..len))
                .ok_or_else(|| avif_error("an item lies outside the file"))
        };
        match item.location.extents.as_slice() {
            [] => Err(avif_error("an item has no data in the file")),
            [only] => part(only).map(Cow::Borrowed),
            extents => {
                let mut joined = Vec::new();
                for extent in extents {
                    let part = part(extent)?;
                    // Parts that overlap could add up to far more than the file.
                    if joined.len() + part.len() > source.len() {
                        return Err(avif_error("the parts of an item overlap"));
                    }
                    joined.extend_from_slice(part);
                }
                Ok(Cow::Owned(joined))
            }
        }
    }

    /// The images the grid `id` is made of, in order.
    pub(super) fn tiles(&self, id: u32) -> &[u32] {
        self.tiles.get(&id).map_or(&[], Vec::as_slice)
    }

    /// The alpha plane that goes with image `id`.
    pub(super) fn alpha_of(&self, id: u32) -> Option<u32> {
        self.auxiliaries.get(&id)?.iter().copied().find(|&aux| {
            self.items.get(&aux).is_some_and(|item| {
                item.properties.iter().any(|&(index, _)| {
                    matches!(
                        self.properties.get(usize::from(index) - 1),
                        Some(Property::Auxiliary { alpha: true })
                    )
                })
            })
        })
    }

    /// Whether the colors of image `id` were multiplied by the alpha plane `alpha`.
    pub(super) fn is_premultiplied(&self, id: u32, alpha: u32) -> bool {
        self.premultiplied_by
            .get(&id)
            .is_some_and(|by| by.contains(&alpha))
    }
}
