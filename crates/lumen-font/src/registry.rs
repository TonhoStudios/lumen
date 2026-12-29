//! Choosing a font for text: `font-family` lists, weights, slopes and `unicode-range`.
//!
//! [`FontRegistry::resolve`] turns a [`FontRequest`] into one [`Font`] made of every face that
//! may draw a character of the text, in order of preference, with the built-in font last.

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex};

use lumen_error::{ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;

use crate::deferred::{DeferredFamily, FontDecodeCache, FontSource, LazyFamily, LazyTail};
use crate::ttf::font_error;
use crate::variations::WGHT;
use crate::{Font, FontLink};

/// Weight from which text counts as bold.
const BOLD: u16 = 600;
/// Distinct requests kept resolved; one page rarely uses more than a few dozen.
const MAX_RESOLVED: usize = 1024;

/// What a page asks of a font: the computed `font-family`, `font-weight` and `font-style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontRequest<'a> {
    /// The `font-family` list as written; `None` for the default font.
    pub family: Option<&'a str>,
    pub weight: u16,
    pub italic: bool,
}

impl<'a> FontRequest<'a> {
    /// Upright text of weight 400.
    #[must_use]
    pub const fn regular(family: Option<&'a str>) -> Self {
        Self {
            family,
            weight: 400,
            italic: false,
        }
    }
}

/// The descriptors of an `@font-face` rule that decide when its file is used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaceDescriptors {
    /// Weights the file covers: one, or a range for a variable font.
    pub weights: RangeInclusive<u16>,
    pub italic: bool,
    /// Code points the face may draw (`unicode-range`); empty for all of them.
    pub unicode_ranges: Vec<RangeInclusive<u32>>,
}

impl Default for FaceDescriptors {
    fn default() -> Self {
        Self {
            weights: 400..=400,
            italic: false,
            unicode_ranges: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Face<F = Font> {
    pub(crate) font: F,
    pub(crate) weights: RangeInclusive<u16>,
    pub(crate) italic: bool,
    pub(crate) ranges: Arc<[RangeInclusive<u32>]>,
}

impl<F> Face<F> {
    /// How far the face is from `wanted`, smaller being better, in the order of CSS Fonts 4
    /// §5.2: the weight itself, then the direction the standard searches first.
    fn weight_distance(&self, wanted: u16) -> (u8, u16) {
        let (low, high) = (*self.weights.start(), *self.weights.end());
        if self.weights.contains(&wanted) {
            return (0, 0);
        }
        let lighter = high < wanted;
        let distance = if lighter { wanted - high } else { low - wanted };
        let first = match wanted {
            400..=500 => !lighter && low <= 500,
            0..=399 => lighter,
            _ => !lighter,
        };
        let second = (400..=500).contains(&wanted) && lighter;
        let rank = if first {
            1
        } else if second {
            2
        } else {
            3
        };
        (rank, distance)
    }
}

impl Face {
    pub(crate) fn link(&self, request: &FontRequest<'_>) -> FontLink {
        let primary = self.font.primary();
        // A variable font is drawn at the weight asked for, within what the rule and the
        // `wght` axis cover (CSS Fonts 4 §7.2).
        let ruled = request
            .weight
            .clamp(*self.weights.start(), *self.weights.end());
        let wght = primary.inner.weight_value(ruled);
        let instance = wght.and_then(|value| primary.inner.instance(&[(WGHT, value)]));
        let covers_bold = wght.map_or(*self.weights.start() >= BOLD, |value| {
            value >= f32::from(BOLD)
        });
        FontLink {
            inner: Arc::clone(&primary.inner),
            ranges: Arc::clone(&self.ranges),
            bold: request.weight >= BOLD && !covers_bold,
            oblique: request.italic && !self.italic,
            instance,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ResolvedKey {
    family: String,
    weight: u16,
    italic: bool,
}

/// Thread-safe registry mapping CSS `font-family` names to parsed [`Font`] faces, with a
/// built-in fallback font.
#[derive(Debug)]
pub struct FontRegistry {
    fallback: Font,
    families: HashMap<String, Vec<Face>>,
    /// Families whose files are decoded when a request needs them.
    deferred: HashMap<String, Arc<DeferredFamily>>,
    cache: Option<FontDecodeCache>,
    resolved: Mutex<HashMap<ResolvedKey, Font>>,
}

impl Clone for FontRegistry {
    fn clone(&self) -> Self {
        Self {
            fallback: self.fallback.clone(),
            families: self.families.clone(),
            deferred: self.deferred.clone(),
            cache: self.cache.clone(),
            resolved: Mutex::default(),
        }
    }
}

impl FontRegistry {
    /// Creates a registry backed by `fallback` when no requested web font matches.
    #[must_use]
    pub fn new(fallback: Font) -> Self {
        Self {
            fallback,
            families: HashMap::new(),
            deferred: HashMap::new(),
            cache: None,
            resolved: Mutex::default(),
        }
    }

    /// Registers an already-parsed [`Font`] as the regular face of `family`.
    pub fn register_font(&mut self, family: &str, font: Font) {
        self.add_face(family, font, &FaceDescriptors::default());
    }

    /// Parses and registers a font file as the regular face of `family`.
    pub fn register_ttf_bytes(
        &mut self,
        family: &str,
        bytes: &[u8],
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        self.register_face(family, bytes, &FaceDescriptors::default(), limits)
    }

    /// Parses and registers a font file as a face of `family`, enforcing
    /// `limits.max_web_fonts` (`LimitKind::WebFonts`) and `limits.max_font_bytes`.
    pub fn register_face(
        &mut self,
        family: &str,
        bytes: &[u8],
        descriptors: &FaceDescriptors,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        self.check_room(family, limits)?;
        let font = Font::from_ttf_bytes(bytes, limits)?;
        self.add_face(family, font, descriptors);
        Ok(())
    }

    /// Registers a face of `family` whose file is decoded now, unless `source` already was.
    pub fn register_source(
        &mut self,
        family: &str,
        source: &FontSource,
        descriptors: &FaceDescriptors,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        self.check_room(family, limits)?;
        let font = source.decode().clone()?;
        self.add_face(family, font, descriptors);
        Ok(())
    }

    /// Registers a face of `family` whose file is decoded only when a request picks it.
    pub fn defer_face(
        &mut self,
        family: &str,
        source: Arc<FontSource>,
        descriptors: &FaceDescriptors,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        self.check_room(family, limits)?;
        let faces = self
            .deferred
            .entry(normalize_font_family_key(family))
            .or_default();
        Arc::make_mut(faces).push(source, descriptors);
        self.resolved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        Ok(())
    }

    /// Keeps the cache the files of this registry come from, for the next registry of the page.
    pub fn set_decode_cache(&mut self, cache: FontDecodeCache) {
        self.cache = Some(cache);
    }

    /// The cache given to [`Self::set_decode_cache`].
    #[must_use]
    pub const fn decode_cache(&self) -> Option<&FontDecodeCache> {
        self.cache.as_ref()
    }

    fn check_room(&self, family: &str, limits: &ResourceLimits) -> Result<(), LumenError> {
        if normalize_font_family_key(family).is_empty() {
            return Err(font_error(
                "INVALID_FONT_FAMILY",
                "web font family name must not be empty",
            ));
        }
        if let Err(violation) = lumen_limits::check_limit(
            lumen_limits::LimitKind::WebFonts,
            self.len().saturating_add(1),
            limits.max_web_fonts,
        ) {
            return Err(lumen_error::record(
                ErrorTier::Medium,
                Subsystem::Font,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }
        Ok(())
    }

    fn add_face(&mut self, family: &str, font: Font, descriptors: &FaceDescriptors) {
        let key = normalize_font_family_key(family);
        if key.is_empty() {
            return;
        }
        let face = Face {
            font,
            weights: descriptors.weights.clone(),
            italic: descriptors.italic,
            ranges: descriptors.unicode_ranges.as_slice().into(),
        };
        let faces = self.families.entry(key).or_default();
        // A later rule with the same descriptors replaces the earlier one.
        faces.retain(|old| {
            old.weights != face.weights || old.italic != face.italic || old.ranges != face.ranges
        });
        faces.push(face);
        self.resolved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// The font for `request`: the faces of every listed family that is registered, best match
    /// first, then the built-in font. Equal requests give the same font.
    #[must_use]
    pub fn resolve(&self, request: &FontRequest<'_>) -> Font {
        let key = ResolvedKey {
            family: request.family.unwrap_or_default().to_owned(),
            weight: request.weight,
            italic: request.italic,
        };
        let mut resolved = self
            .resolved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(font) = resolved.get(&key) {
            return font.clone();
        }
        let mut chain: Vec<FontLink> = Vec::new();
        let mut later: Vec<LazyFamily> = Vec::new();
        for part in key.family.split(',') {
            let name = normalize_font_family_key(part);
            if let Some(faces) = self.families.get(&name) {
                // Families kept for later must come before this one.
                for family in later.drain(..) {
                    chain.extend(family.into_links());
                }
                chain.extend(best_faces(faces, request).map(|face| face.link(request)));
            }
            if let Some(family) = self.deferred.get(&name) {
                if chain.is_empty() {
                    chain.extend(family.links(request));
                } else {
                    later.push(LazyFamily::new(Arc::clone(family), request));
                }
            }
        }
        let synthetic = request.weight >= BOLD || request.italic;
        let font = if chain.is_empty() && !synthetic {
            self.fallback.clone()
        } else {
            let built_in = self.fallback.primary();
            let last = FontLink {
                inner: Arc::clone(&built_in.inner),
                ranges: Arc::from([]),
                bold: request.weight >= BOLD,
                oblique: request.italic,
                instance: None,
            };
            if later.is_empty() {
                chain.push(last);
                Font::from_chain(chain)
            } else {
                Font::from_chain_with_tail(
                    chain,
                    LazyTail {
                        families: later,
                        last,
                    },
                )
            }
        };
        if resolved.len() >= MAX_RESOLVED {
            resolved.clear();
        }
        resolved.insert(key, font.clone());
        font
    }

    /// Returns the fallback [`Font`].
    #[must_use]
    pub const fn fallback(&self) -> &Font {
        &self.fallback
    }

    /// Returns the number of registered web font faces.
    #[must_use]
    pub fn len(&self) -> usize {
        let ready: usize = self.families.values().map(Vec::len).sum();
        ready
            + self
                .deferred
                .values()
                .map(|family| family.len())
                .sum::<usize>()
    }

    /// Returns `true` when no custom web fonts are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.families.is_empty() && self.deferred.is_empty()
    }
}

/// The faces of one family that match `request` best: those of the wanted slope when there are
/// any, then those of the nearest weight. Later rules come first.
pub(crate) fn best_faces<'a, F>(
    faces: &'a [Face<F>],
    request: &FontRequest<'_>,
) -> impl Iterator<Item = &'a Face<F>> + use<'a, F> {
    let italic = if faces.iter().any(|face| face.italic == request.italic) {
        request.italic
    } else {
        !request.italic
    };
    let weight = request.weight;
    let best = faces
        .iter()
        .filter(|face| face.italic == italic)
        .map(|face| face.weight_distance(weight))
        .min();
    faces
        .iter()
        .rev()
        .filter(move |face| face.italic == italic && Some(face.weight_distance(weight)) == best)
}

/// Normalizes a single CSS font-family token by trimming whitespace and surrounding quotes and
/// converting ASCII letters to lowercase.
#[must_use]
pub fn normalize_font_family_key(raw: &str) -> String {
    let t = raw.trim();
    let unquoted = if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    };
    unquoted.trim().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(weights: RangeInclusive<u16>, ranges: &[RangeInclusive<u32>]) -> FaceDescriptors {
        FaceDescriptors {
            weights,
            italic: false,
            unicode_ranges: ranges.to_vec(),
        }
    }

    fn registry(faces: &[FaceDescriptors]) -> FontRegistry {
        let mut registry = FontRegistry::new(Font::builtin_test_font());
        let bytes = Font::builtin_test_font_bytes();
        for descriptors in faces {
            registry
                .register_face("Web", &bytes, descriptors, &ResourceLimits::default())
                .unwrap();
        }
        registry
    }

    fn bold(family: &str) -> FontRequest<'_> {
        FontRequest {
            weight: 700,
            ..FontRequest::regular(Some(family))
        }
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)] // One range per face is what is tested.
    fn a_character_outside_the_unicode_range_of_a_face_uses_the_next_font() {
        // Google Fonts splits a family by script; the last rule is not the one for Latin.
        let registry = registry(&[
            face(400..=400, &[0x0..=0xff]),
            face(400..=400, &[0x400..=0x45f]),
        ]);
        let font = registry.resolve(&FontRequest::regular(Some("web, sans-serif")));
        assert_eq!(font.chain_len(), 3);
        assert_eq!(font.link_index('a'), 1, "the Latin face");
        assert_eq!(font.link_index('\u{2014}'), 2, "the built-in font");
        assert!(font.measure_text("abc", 16.0) > 0.0);
        assert!(!font.rasterize_char('a', 16.0).unwrap().coverage.is_empty());
    }

    #[test]
    fn the_nearest_weight_is_chosen_in_the_order_of_the_standard() {
        let all = registry(&[
            face(300..=300, &[]),
            face(500..=500, &[]),
            face(800..=800, &[]),
        ]);
        let faces = &all.families["web"];
        let chosen = |weight| {
            let request = FontRequest {
                weight,
                ..FontRequest::regular(None)
            };
            let picked: Vec<u16> = best_faces(faces, &request)
                .map(|f| *f.weights.start())
                .collect();
            picked
        };
        assert_eq!(chosen(400), [500]);
        assert_eq!(chosen(100), [300]);
        assert_eq!(chosen(350), [300]);
        assert_eq!(chosen(600), [800]);
        assert_eq!(chosen(900), [800]);
    }

    #[test]
    fn bold_is_drawn_thicker_only_without_a_bold_face() {
        let ink = |font: &Font| -> u32 {
            let glyph = font.rasterize_char('l', 32.0).unwrap();
            glyph.coverage.iter().map(|&c| u32::from(c)).sum()
        };
        let regular = registry(&[face(400..=400, &[])]);
        let thin = ink(&regular.resolve(&FontRequest::regular(Some("web"))));
        assert!(ink(&regular.resolve(&bold("web"))) > thin);
        let both = registry(&[face(400..=400, &[]), face(700..=700, &[])]);
        assert_eq!(ink(&both.resolve(&bold("web"))), thin, "drawn as it is");
        assert!(ink(&both.resolve(&bold("missing"))) > thin);
    }

    #[test]
    fn equal_requests_give_the_same_font_and_faces_count_towards_the_limit() {
        let mut registry = registry(&[face(400..=400, &[])]);
        let request = bold("web");
        assert!(registry.resolve(&request) == registry.resolve(&request));
        let bytes = Font::builtin_test_font_bytes();
        let strict = ResourceLimits::strict_for_tests();
        registry
            .register_face("web", &bytes, &face(700..=700, &[]), &strict)
            .unwrap();
        let err = registry
            .register_face("web", &bytes, &face(900..=900, &[]), &strict)
            .unwrap_err();
        assert_eq!(err.code, lumen_limits::LimitKind::WebFonts.as_str());
    }
}
