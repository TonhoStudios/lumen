//! Font files decoded once and only when text needs them.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use lumen_error::{report_error, LumenError};
use lumen_limits::ResourceLimits;

use crate::registry::{best_faces, Face, FaceDescriptors, FontRequest};
use crate::{Font, FontLink};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug)]
struct Shared {
    limits: ResourceLimits,
    decodes: AtomicUsize,
    failures: Mutex<Vec<LumenError>>,
}

/// A font file that is decoded at most once, the first time it is needed.
#[derive(Debug)]
pub struct FontSource {
    bytes: Mutex<Option<Box<[u8]>>>,
    decoded: OnceLock<Result<Font, LumenError>>,
    context: String,
    shared: Arc<Shared>,
}

impl FontSource {
    /// The decoded font, or why the file could not be decoded. A failure is logged once, with
    /// the context the source was made with.
    pub fn decode(&self) -> &Result<Font, LumenError> {
        self.decoded.get_or_init(|| {
            let bytes = lock(&self.bytes).take().unwrap_or_default();
            self.shared.decodes.fetch_add(1, Ordering::Relaxed);
            Font::from_ttf_bytes(&bytes, &self.shared.limits).map_err(|err| {
                let err = err.with_context(&self.context);
                report_error(&err);
                let mut failures = lock(&self.shared.failures);
                if failures.len() < self.shared.limits.max_web_fonts.max(1) {
                    failures.push(err.clone());
                }
                err
            })
        })
    }

    /// Whether the file was decoded and failed.
    #[must_use]
    pub fn failed(&self) -> bool {
        matches!(self.decoded.get(), Some(Err(_)))
    }

    /// The outcome of the decode, once the file has been decoded.
    #[must_use]
    pub fn decoded(&self) -> Option<&Result<Font, LumenError>> {
        self.decoded.get()
    }
}

type Fingerprint = (usize, u64, u64);

fn fingerprint(bytes: &[u8]) -> Fingerprint {
    let mut first = DefaultHasher::new();
    bytes.hash(&mut first);
    let mut second = DefaultHasher::new();
    0x9e37_79b9_7f4a_7c15_u64.hash(&mut second);
    bytes.hash(&mut second);
    (bytes.len(), first.finish(), second.finish())
}

/// The font files of a page, by their content: the same bytes give the same [`FontSource`],
/// so each file is decoded once however many rules or registries use it. Holds at most
/// `max_web_fonts` files.
#[derive(Debug, Clone)]
pub struct FontDecodeCache {
    sources: Arc<Mutex<HashMap<Fingerprint, Arc<FontSource>>>>,
    shared: Arc<Shared>,
}

impl FontDecodeCache {
    #[must_use]
    pub fn new(limits: &ResourceLimits) -> Self {
        Self {
            sources: Arc::default(),
            shared: Arc::new(Shared {
                limits: *limits,
                decodes: AtomicUsize::new(0),
                failures: Mutex::default(),
            }),
        }
    }

    /// The limits the files are decoded with.
    #[must_use]
    pub fn limits(&self) -> &ResourceLimits {
        &self.shared.limits
    }

    /// The source of `bytes`; `context` names it in the error of a failed decode.
    pub fn source(&self, bytes: &[u8], context: impl FnOnce() -> String) -> Arc<FontSource> {
        let key = fingerprint(bytes);
        let mut sources = lock(&self.sources);
        if let Some(found) = sources.get(&key) {
            return Arc::clone(found);
        }
        let source = Arc::new(FontSource {
            bytes: Mutex::new(Some(bytes.into())),
            decoded: OnceLock::new(),
            context: context(),
            shared: Arc::clone(&self.shared),
        });
        let most = self.shared.limits.max_web_fonts;
        if sources.len() >= most {
            // Files no registry uses any more make room.
            sources.retain(|_, kept| Arc::strong_count(kept) > 1);
        }
        if sources.len() < most {
            sources.insert(key, Arc::clone(&source));
        }
        source
    }

    /// How many files have been decoded.
    #[must_use]
    pub fn decode_count(&self) -> usize {
        self.shared.decodes.load(Ordering::Relaxed)
    }

    /// The failures of decodes since the last call.
    #[must_use]
    pub fn take_failures(&self) -> Vec<LumenError> {
        std::mem::take(&mut *lock(&self.shared.failures))
    }
}

#[derive(Debug, Clone)]
struct DeferredFace {
    source: Arc<FontSource>,
    weights: RangeInclusive<u16>,
    italic: bool,
    ranges: Arc<[RangeInclusive<u32>]>,
}

/// The faces of a family whose files are decoded when a request picks them.
#[derive(Debug, Clone, Default)]
pub(crate) struct DeferredFamily {
    faces: Vec<DeferredFace>,
}

impl DeferredFamily {
    pub(crate) fn push(&mut self, source: Arc<FontSource>, descriptors: &FaceDescriptors) {
        self.faces.push(DeferredFace {
            source,
            weights: descriptors.weights.clone(),
            italic: descriptors.italic,
            ranges: descriptors.unicode_ranges.as_slice().into(),
        });
    }

    pub(crate) fn len(&self) -> usize {
        self.faces.len()
    }

    /// The links of the faces that match `request` best, as if every file had been decoded:
    /// a file that fails leaves its place to the next best face.
    pub(crate) fn links(&self, request: &FontRequest<'_>) -> Vec<FontLink> {
        loop {
            // A later rule with the same descriptors replaces the earlier one.
            let mut live: Vec<Face<usize>> = Vec::with_capacity(self.faces.len());
            for (index, face) in self.faces.iter().enumerate() {
                if face.source.failed() {
                    continue;
                }
                live.retain(|old| {
                    old.weights != face.weights
                        || old.italic != face.italic
                        || old.ranges != face.ranges
                });
                live.push(Face {
                    font: index,
                    weights: face.weights.clone(),
                    italic: face.italic,
                    ranges: Arc::clone(&face.ranges),
                });
            }
            let mut links = Vec::new();
            let mut failed = false;
            for picked in best_faces(&live, request) {
                let face = &self.faces[picked.font];
                match face.source.decode() {
                    Ok(font) => links.push(
                        Face {
                            font: font.clone(),
                            weights: face.weights.clone(),
                            italic: face.italic,
                            ranges: Arc::clone(&face.ranges),
                        }
                        .link(request),
                    ),
                    Err(_) => {
                        failed = true;
                        break;
                    }
                }
            }
            if !failed {
                return links;
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct LazyFamily {
    family: Arc<DeferredFamily>,
    weight: u16,
    italic: bool,
    links: OnceLock<Vec<FontLink>>,
}

impl LazyFamily {
    pub(crate) fn new(family: Arc<DeferredFamily>, request: &FontRequest<'_>) -> Self {
        Self {
            family,
            weight: request.weight,
            italic: request.italic,
            links: OnceLock::new(),
        }
    }

    pub(crate) fn into_links(self) -> Vec<FontLink> {
        self.links();
        self.links.into_inner().unwrap_or_default()
    }

    fn links(&self) -> &[FontLink] {
        self.links.get_or_init(|| {
            self.family.links(&FontRequest {
                family: None,
                weight: self.weight,
                italic: self.italic,
            })
        })
    }
}

/// The fallback families after the first links of a [`Font`], decoded when a character is
/// not drawn by the links before them, and the built-in font last.
#[derive(Debug)]
pub(crate) struct LazyTail {
    pub(crate) families: Vec<LazyFamily>,
    pub(crate) last: FontLink,
}

impl LazyTail {
    pub(crate) fn links(&self) -> impl Iterator<Item = &FontLink> {
        self.families
            .iter()
            .flat_map(|family| family.links().iter())
            .chain(std::iter::once(&self.last))
    }
}
