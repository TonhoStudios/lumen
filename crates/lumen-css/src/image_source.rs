//! Which image an `<img>` shows: its `src`, one of its `srcset`, or one of the `<source>`s of
//! the `<picture>` around it (HTML, "Updating the source set" and "Selecting an image source").
//!
//! Lumen draws one device pixel per CSS pixel, so of the images on offer it takes the smallest
//! that is not blurred at that density.

use lumen_dom::{Document, NodeId};

use crate::cascade::viewport_units;
use crate::media::{media_query_matches, split_top_level};
use crate::parser::{parse_length, CssLength};
use crate::types::MediaContext;

/// The most candidates read from one `srcset`.
const MAX_CANDIDATES: usize = 256;
/// The font size `em` and `rem` refer to in `sizes`, which no style sheet affects.
const DEFAULT_FONT_SIZE: f32 = 16.0;

/// The image an `<img>` shows.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageSource {
    /// The address as the document gives it, trimmed.
    pub url: String,
    /// How many of the image's pixels make one CSS pixel of its natural size.
    pub density: f32,
}

impl ImageSource {
    /// The natural size in CSS pixels of the image, whose size in pixels is given.
    #[must_use]
    pub fn natural_size(&self, width: u32, height: u32) -> (f32, f32) {
        if self.density == 1.0 {
            return (width as f32, height as f32);
        }
        (width as f32 / self.density, height as f32 / self.density)
    }
}

/// The image `img` shows for `media`, `None` when it is not an `<img>` or names no image.
#[must_use]
pub fn image_source(doc: &Document, img: NodeId, media: &MediaContext) -> Option<ImageSource> {
    if !has_tag(doc, img, "img") {
        return None;
    }
    if let Some(picture) = doc
        .parent_element(img)
        .filter(|&p| has_tag(doc, p, "picture"))
    {
        let sources = doc
            .children(picture)
            .into_iter()
            .take_while(|&child| child != img)
            .filter(|&child| has_tag(doc, child, "source"));
        for source in sources {
            let attribute = |name: &str| doc.get_attribute(source, name);
            let applies = attribute("media").is_none_or(|query| media_query_matches(query, media))
                && attribute("type").is_none_or(is_supported_type);
            if !applies {
                continue;
            }
            let candidates = parse_srcset(attribute("srcset").unwrap_or_default());
            if let Some(found) = select(candidates, None, attribute("sizes"), media) {
                return Some(found);
            }
        }
    }
    let src = doc
        .get_attribute(img, "src")
        .map(str::trim)
        .filter(|src| !src.is_empty());
    match doc.get_attribute(img, "srcset") {
        Some(srcset) => select(
            parse_srcset(srcset),
            src,
            doc.get_attribute(img, "sizes"),
            media,
        ),
        None => src.map(|src| ImageSource {
            url: src.to_owned(),
            density: 1.0,
        }),
    }
}

/// The addresses of the images that the `<img>` elements of `doc` show, in document order.
#[must_use]
pub fn image_sources(doc: &Document, media: &MediaContext) -> Vec<String> {
    doc.descendants(doc.root())
        .into_iter()
        .filter_map(|id| image_source(doc, id, media))
        .map(|source| source.url)
        .collect()
}

fn has_tag(doc: &Document, node: NodeId, name: &str) -> bool {
    doc.tag_name(node)
        .is_some_and(|tag| tag.eq_ignore_ascii_case(name))
}

/// Whether Lumen decodes images of the media type `kind`. An empty type says nothing.
fn is_supported_type(kind: &str) -> bool {
    let kind = kind.split(';').next().unwrap_or_default().trim();
    kind.is_empty()
        || [
            "image/png",
            "image/apng",
            "image/jpeg",
            "image/jpg",
            "image/gif",
            "image/webp",
            "image/avif",
            "image/svg+xml",
        ]
        .iter()
        .any(|known| kind.eq_ignore_ascii_case(known))
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Descriptor {
    Density(f32),
    Width(f32),
}

/// The images of a `srcset`. Those with descriptors that make no sense are left out.
fn parse_srcset(srcset: &str) -> Vec<(&str, Descriptor)> {
    let mut candidates = Vec::new();
    let mut rest = srcset;
    while candidates.len() < MAX_CANDIDATES {
        rest = rest.trim_start_matches(|ch: char| ch.is_ascii_whitespace() || ch == ',');
        if rest.is_empty() {
            break;
        }
        // An address may hold commas, as `data:` ones do; only those at its end divide.
        let end = rest
            .find(|ch: char| ch.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let (written, after) = rest.split_at(end);
        let url = written.trim_end_matches(',');
        let mut descriptors = "";
        rest = after;
        if url.len() == written.len() {
            descriptors = split_top_level(after, ',').first().copied().unwrap_or("");
            rest = after.get(descriptors.len()..).unwrap_or_default();
        }
        if let Some(descriptor) = parse_descriptors(descriptors) {
            candidates.push((url, descriptor));
        }
    }
    candidates
}

fn parse_descriptors(text: &str) -> Option<Descriptor> {
    let mut found = None;
    let mut has_height = false;
    for token in text.split_ascii_whitespace() {
        let unit = token.chars().next_back()?;
        let number = token.strip_suffix(unit)?;
        let descriptor = match unit {
            'w' => Descriptor::Width(positive_integer(number)?),
            'x' => Descriptor::Density(
                number
                    .parse::<f32>()
                    .ok()
                    .filter(|density| density.is_finite() && *density >= 0.0)?,
            ),
            // The height only says how the image is shaped.
            'h' if !has_height => {
                positive_integer(number)?;
                has_height = true;
                continue;
            }
            _ => return None,
        };
        if found.replace(descriptor).is_some() {
            return None;
        }
    }
    match found {
        None if has_height => None,
        found => Some(found.unwrap_or(Descriptor::Density(1.0))),
    }
}

fn positive_integer(text: &str) -> Option<f32> {
    text.parse::<u32>()
        .ok()
        .filter(|&number| number > 0)
        .map(|number| number as f32)
}

/// The best of `candidates` and of `src`, which counts as `1x` where nothing else does.
fn select(
    candidates: Vec<(&str, Descriptor)>,
    src: Option<&str>,
    sizes: Option<&str>,
    media: &MediaContext,
) -> Option<ImageSource> {
    let has_widths = candidates
        .iter()
        .any(|(_, descriptor)| matches!(descriptor, Descriptor::Width(_)));
    let shown_width = if has_widths {
        source_size(sizes.unwrap_or_default(), media)
    } else {
        0.0
    };
    let mut offers: Vec<(&str, f32)> = candidates
        .into_iter()
        .map(|(url, descriptor)| match descriptor {
            Descriptor::Density(density) => (url, density),
            // An image shown at no width at all is as sharp as can be.
            Descriptor::Width(width) => (url, width / shown_width.max(1e-3)),
        })
        .collect();
    if let Some(src) = src {
        if !has_widths && !offers.iter().any(|(_, density)| *density == 1.0) {
            offers.push((src, 1.0));
        }
    }
    let mut best: Option<(&str, f32)> = None;
    for (url, density) in offers {
        let better = best.is_none_or(|(_, chosen)| {
            if chosen < 1.0 {
                density > chosen
            } else {
                density >= 1.0 && density < chosen
            }
        });
        if better {
            best = Some((url, density));
        }
    }
    best.map(|(url, density)| ImageSource {
        url: url.to_owned(),
        density: if density > 0.0 { density } else { 1.0 },
    })
}

/// The width in CSS pixels that `sizes` says the image is shown at: the first size whose
/// condition matches, or the width of the viewport.
fn source_size(sizes: &str, media: &MediaContext) -> f32 {
    split_top_level(sizes, ',')
        .into_iter()
        .find_map(|entry| {
            let (condition, size) = split_size(entry.trim());
            if size.is_empty() || !media_query_matches(condition, media) {
                return None;
            }
            size_in_pixels(size, media)
        })
        .unwrap_or(media.viewport_width as f32)
}

/// Splits an entry of `sizes` into its condition and the size after it.
fn split_size(entry: &str) -> (&str, &str) {
    let mut depth = 0usize;
    for (at, ch) in entry.char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' => depth = depth.saturating_sub(1),
            _ if depth == 0 && ch.is_whitespace() => {
                return (entry[..at].trim_end(), entry[at..].trim_start());
            }
            _ => {}
        }
    }
    ("", entry)
}

fn size_in_pixels(size: &str, media: &MediaContext) -> Option<f32> {
    let resolved = viewport_units::substitute(size, media);
    let pixels = match parse_length(resolved.as_deref().unwrap_or(size), false)? {
        CssLength::Px(px) => px,
        CssLength::Em(em) | CssLength::Rem(em) => em * DEFAULT_FONT_SIZE,
        CssLength::Calc {
            px,
            em,
            rem,
            percent: 0.0,
        } => px + (em + rem) * DEFAULT_FONT_SIZE,
        length => {
            let (bounds, uses_percent) = length.bounded(DEFAULT_FONT_SIZE, DEFAULT_FONT_SIZE)?;
            if uses_percent {
                return None;
            }
            bounds.resolve(0.0)
        }
    };
    (pixels.is_finite() && pixels >= 0.0).then_some(pixels)
}

#[cfg(test)]
mod tests {
    use lumen_limits::ResourceLimits;

    use super::*;

    /// The image and density chosen for the last `<img>` of `html` in a viewport this wide.
    fn chosen(html: &str, width: u32) -> Option<(String, f32)> {
        let doc = lumen_html::parse_html(html, &ResourceLimits::strict_for_tests())
            .expect("parse")
            .document;
        let img = *doc.elements_by_tag_name("img").last().expect("img");
        image_source(&doc, img, &MediaContext::new(width, 600))
            .map(|source| (source.url, source.density))
    }

    fn url(html: &str, width: u32) -> String {
        chosen(html, width).map_or_else(|| "none".into(), |(url, _)| url)
    }

    #[test]
    fn the_first_source_that_applies_wins() {
        let picture = "<picture><source srcset='a.jxl' type='image/jxl'>\
             <source srcset='small.webp' type='image/webp' media='(max-width: 500px)'>\
             <source media='(min-width: 900px)'><source srcset='wide.jpg' media='(min-width: 900px)'>\
             <img src=plain.png><source srcset=late.png></picture>";
        assert_eq!(url(picture, 400), "small.webp");
        assert_eq!(url(picture, 700), "plain.png");
        let avif = "<picture><source srcset=a.avif type='image/avif'><img src=a.jpg></picture>";
        assert_eq!(url(avif, 700), "a.avif");
        assert_eq!(url(picture, 1000), "wide.jpg");
        assert_eq!(
            url(
                "<picture><source srcset='a.jpg, b.jpg 2x'><img></picture>",
                800
            ),
            "a.jpg"
        );
    }

    #[test]
    fn densities_prefer_the_smallest_sharp_image() {
        assert_eq!(
            url("<img src=a.png srcset='b.png 2x, c.png 3x'>", 800),
            "a.png"
        );
        assert_eq!(url("<img src=a.png srcset='b.png 1x'>", 800), "b.png");
        assert_eq!(
            chosen("<img srcset='b.png 3x, c.png 2x'>", 800),
            Some(("c.png".into(), 2.0))
        );
        assert_eq!(url("<img srcset='b.png .5x, c.png .7x'>", 800), "c.png");
        assert_eq!(chosen("<img src='  '>", 800), None);
        assert_eq!(url("<img src=a.png srcset=''>", 800), "a.png");
    }

    #[test]
    fn widths_follow_the_sizes() {
        let img = |sizes: &str| {
            format!(
                "<img src=no.png srcset='s.png 200w, m.png 400w 9h, l.png 800w' sizes='{sizes}'>"
            )
        };
        assert_eq!(chosen(&img("400px"), 1000), Some(("m.png".into(), 1.0)));
        assert_eq!(chosen(&img("100px"), 1000), Some(("s.png".into(), 2.0)));
        assert_eq!(url(&img(""), 1000), "l.png");
        assert_eq!(url(&img("(max-width: 600px) 50vw, 300px"), 400), "s.png");
        assert_eq!(url(&img("(max-width: 600px) 50vw, 300px"), 1000), "m.png");
        assert_eq!(url(&img("calc(50vw - 100px)"), 600), "s.png");
        assert_eq!(url(&img("min(25rem, 100vw)"), 1000), "m.png");
        assert_eq!(url(&img("auto, 50%, 150px"), 1000), "s.png");
    }

    #[test]
    fn a_srcset_keeps_commas_of_addresses_and_drops_bad_descriptors() {
        let found = parse_srcset(
            "data:image/png;base64,AA== 2x, a,b.png,c.png 1x 2x, d.png 10w 2x, e.png -1x, \
             f.png 0w, g.png foo(1, 2), h.png 5h, ,i.png",
        );
        assert_eq!(
            found,
            [
                ("data:image/png;base64,AA==", Descriptor::Density(2.0)),
                ("i.png", Descriptor::Density(1.0)),
            ]
        );
    }
}
