#![forbid(unsafe_code)]

//! AV1 still pictures, the coded form of AVIF images.
//!
//! This crate is the only one that depends on an AV1 decoder
//! ([heifer-av1-dec](https://github.com/HarpeLm/Heifer), safe Rust without dependencies). It
//! gives the rest of Lumen a narrow interface: [`Av1Stream::open`] reads the headers of a
//! stream and refuses it when its frames are larger or more numerous than allowed, before any
//! picture is allocated, and [`Av1Stream::decode`] returns the picture's planes. Decoding runs
//! on the calling thread only: the content sandbox starts no threads.

use std::fmt;

use heifer_av1_dec::{
    decode_frame_native, frames, obus, CodedFrame, Decoder, NativePicture, ObuType,
};

/// Frames a still picture may hold. One is usual; layered (progressive) images have up to four
/// spatial layers, each possibly with frames that only serve as references.
const MAX_FRAMES: usize = 16;
/// Pixels all the frames of a picture may add up to, as a multiple of the largest frame allowed.
const MAX_FRAME_PIXELS_FACTOR: u64 = 4;
/// OBUs a picture may hold. A frame has at most 4096 tiles, each in a tile group of its own at
/// worst.
const MAX_OBUS: usize = 8192;

/// What the decoder keeps of a frame while it decodes it, next to its planes, for each pixel.
/// Measured over the pictures of the AVIF conformance files: 0.7 to 2.8 bytes.
const WORKING_BYTES_PER_PIXEL: usize = 3;
/// What it keeps whatever the size: probability tables, a superblock's buffers.
const WORKING_BYTES: usize = 1024 * 1024;

/// Why a stream was not decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Av1Error {
    /// The data is malformed or truncated.
    Invalid(String),
    /// The data is valid but outside what this crate decodes or the caller allows.
    Unsupported(String),
}

impl fmt::Display for Av1Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(detail) | Self::Unsupported(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for Av1Error {}

impl From<heifer_av1_dec::Error> for Av1Error {
    fn from(error: heifer_av1_dec::Error) -> Self {
        match error {
            heifer_av1_dec::Error::Unsupported(_) => Self::Unsupported(error.to_string()),
            _ => Self::Invalid(error.to_string()),
        }
    }
}

/// How the samples of a picture are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleFormat {
    /// Bits per sample: 8, 10 or 12.
    pub bit_depth: u8,
    /// Luma only.
    pub monochrome: bool,
    /// Chroma has half the luma width.
    pub subsampling_x: bool,
    /// Chroma has half the luma height.
    pub subsampling_y: bool,
}

impl SampleFormat {
    /// Bytes one stored sample takes.
    #[must_use]
    pub fn sample_bytes(&self) -> usize {
        if self.bit_depth > 8 {
            2
        } else {
            1
        }
    }

    /// Size of a chroma plane of a `width` x `height` picture; zero for a monochrome one.
    #[must_use]
    pub fn chroma_size(&self, width: usize, height: usize) -> (usize, usize) {
        let halve = |size: usize, half: bool| if half { size.div_ceil(2) } else { size };
        if self.monochrome {
            (0, 0)
        } else {
            (
                halve(width, self.subsampling_x),
                halve(height, self.subsampling_y),
            )
        }
    }

    /// Samples in all the planes of a `width` x `height` picture.
    #[must_use]
    pub fn sample_count(&self, width: usize, height: usize) -> usize {
        let (chroma_w, chroma_h) = self.chroma_size(width, height);
        width
            .saturating_mul(height)
            .saturating_add(chroma_w.saturating_mul(chroma_h).saturating_mul(2))
    }
}

/// How the samples of a picture stand for colors: code points of ITU-T H.273.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorInfo {
    pub primaries: u16,
    pub matrix: u16,
    pub full_range: bool,
}

/// What the headers of a stream say about its picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamInfo {
    pub width: u32,
    pub height: u32,
    pub format: SampleFormat,
    pub color: ColorInfo,
}

/// The samples of a plane, row after row without padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SamplePlanes {
    U8(Vec<Vec<u8>>),
    U16(Vec<Vec<u16>>),
}

/// A decoded picture: a luma plane, then two chroma planes unless it is monochrome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub format: SampleFormat,
    pub planes: SamplePlanes,
}

/// Which layers of a layered (progressive) picture to decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LayerSelection {
    /// The operating point, the stream's own list of layer sets; 0 is the most complete.
    pub operating_point: u8,
    /// The highest spatial layer to decode; all of them when `None`.
    pub max_layer: Option<u8>,
}

/// A stream whose headers were read and accepted, ready to decode.
#[derive(Debug)]
pub struct Av1Stream<'a> {
    frames: Vec<CodedFrame<'a>>,
    info: StreamInfo,
}

impl<'a> Av1Stream<'a> {
    /// Reads the headers of `data`, the coded picture. `config` holds the OBUs stored apart from
    /// it (`configOBUs` of `av1C`), if any; `layers` says which layers of a layered picture
    /// count. Refuses pictures whose frames have more than `max_pixels` pixels.
    pub fn open(
        data: &'a [u8],
        config: &[u8],
        layers: LayerSelection,
        max_pixels: u64,
    ) -> Result<Self, Av1Error> {
        // Each frame header takes far more memory than the few bytes that code it, so the
        // frames are counted before any is parsed.
        for part in [config, data] {
            let (mut total, mut coded_frames) = (0usize, 0usize);
            for obu in obus(part) {
                total += 1;
                if matches!(obu?.obu_type, ObuType::Frame | ObuType::FrameHeader) {
                    coded_frames += 1;
                }
                if total > MAX_OBUS || coded_frames > MAX_FRAMES {
                    return Err(Av1Error::Unsupported(
                        "too many frames for a still picture".into(),
                    ));
                }
            }
        }
        let mut frames = frames(data, config)?;
        let point = usize::from(layers.operating_point);
        let mut known_point = true;
        frames.retain(|frame| {
            let idc = frame.sequence.operating_point_idc.get(point).copied();
            known_point &= idc.is_some();
            // An operating point without a layer mask holds every layer.
            let idc = idc.filter(|&idc| idc != 0).unwrap_or(u16::MAX);
            idc >> (frame.spatial_id + 8) & 1 == 1
                && layers.max_layer.is_none_or(|max| frame.spatial_id <= max)
        });
        if !known_point {
            return Err(Av1Error::Invalid(
                "the stream lacks the operating point the image asks for".into(),
            ));
        }
        let mut coded_pixels = 0u64;
        for frame in &frames {
            let header = &frame.header;
            let pixels = u64::from(header.upscaled_width) * u64::from(header.frame_height);
            coded_pixels = coded_pixels.saturating_add(pixels);
            if pixels == 0
                || pixels > max_pixels
                || coded_pixels > max_pixels.saturating_mul(MAX_FRAME_PIXELS_FACTOR)
            {
                return Err(Av1Error::Unsupported(format!(
                    "AV1 frame of {} x {} pixels is over the limit of {max_pixels} pixels",
                    header.upscaled_width, header.frame_height
                )));
            }
        }
        // The picture is the last frame shown.
        let shown = frames
            .iter()
            .rposition(|frame| frame.header.show_frame)
            .ok_or_else(|| Av1Error::Invalid("no AV1 frame is shown".into()))?;
        frames.truncate(shown + 1);
        let frame = &frames[shown];
        let color = &frame.sequence.color;
        let info = StreamInfo {
            width: frame.header.upscaled_width,
            height: frame.header.frame_height,
            format: SampleFormat {
                bit_depth: color.bit_depth,
                monochrome: color.monochrome,
                subsampling_x: color.subsampling_x,
                subsampling_y: color.subsampling_y,
            },
            color: ColorInfo {
                primaries: u16::from(color.color_primaries),
                matrix: u16::from(color.matrix_coefficients),
                full_range: color.full_range,
            },
        };
        Ok(Self { frames, info })
    }

    /// What the headers say about the picture.
    #[must_use]
    pub fn info(&self) -> StreamInfo {
        self.info
    }

    /// The most memory [`decode`](Self::decode) takes, the picture included: an estimate, on
    /// the high side.
    #[must_use]
    pub fn peak_bytes(&self) -> usize {
        let (width, height) = (self.info.width as usize, self.info.height as usize);
        let pixels = width.saturating_mul(height);
        let planes = self
            .info
            .format
            .sample_count(width, height)
            .saturating_mul(self.info.format.sample_bytes());
        // Frames before the last stay as references: their planes and motion vectors.
        let references = (self.frames.len() - 1).min(8);
        planes
            .saturating_add(pixels.saturating_mul(WORKING_BYTES_PER_PIXEL))
            .saturating_add(planes.saturating_add(pixels).saturating_mul(references))
            .saturating_add(WORKING_BYTES)
    }

    /// Decodes the picture. Its size and format are those of [`info`](Self::info).
    pub fn decode(self) -> Result<Picture, Av1Error> {
        let picture = match self.frames.as_slice() {
            // On its own a frame leaves no copy in the decoder's reference slots.
            [frame]
                if matches!(
                    frame.header.frame_type,
                    heifer_av1_dec::FrameType::Key | heifer_av1_dec::FrameType::IntraOnly
                ) && frame.header.show_existing_frame.is_none() =>
            {
                Some(decode_frame_native(frame)?)
            }
            frames => {
                let mut decoder = Decoder::new();
                let mut last = None;
                for frame in frames {
                    // Frees the picture shown before, if any, ahead of the next one.
                    drop(last.take());
                    last = decoder.decode_native(frame)?;
                }
                last
            }
        };
        let picture = picture.ok_or_else(|| Av1Error::Invalid("no AV1 frame is shown".into()))?;
        checked(picture, &self.info)
    }
}

/// `picture` in this crate's types, once its planes are known to have the sizes `info` implies:
/// callers index them by those sizes.
fn checked(picture: NativePicture, info: &StreamInfo) -> Result<Picture, Av1Error> {
    let (width, height) = (info.width as usize, info.height as usize);
    let (chroma_w, chroma_h) = info.format.chroma_size(width, height);
    let mut sizes = vec![width * height];
    if !info.format.monochrome {
        sizes.extend([chroma_w * chroma_h; 2]);
    }
    let same_sizes = match &picture.planes {
        heifer_av1_dec::SamplePlanes::U8(planes) => {
            info.format.bit_depth == 8 && planes.iter().map(Vec::len).eq(sizes)
        }
        heifer_av1_dec::SamplePlanes::U16(planes) => {
            info.format.bit_depth > 8 && planes.iter().map(Vec::len).eq(sizes)
        }
    };
    if !same_sizes || (picture.width, picture.height) != (info.width, info.height) {
        return Err(Av1Error::Invalid(
            "the AV1 picture does not match its headers".into(),
        ));
    }
    Ok(Picture {
        width: info.width,
        height: info.height,
        format: info.format,
        planes: match picture.planes {
            heifer_av1_dec::SamplePlanes::U8(planes) => SamplePlanes::U8(planes),
            heifer_av1_dec::SamplePlanes::U16(planes) => SamplePlanes::U16(planes),
        },
    })
}

#[cfg(test)]
mod tests;
