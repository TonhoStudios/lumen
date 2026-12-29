//! Images introduced by scripts, style changes and media queries.
use super::*;
use lumen_css::ComputedStyle;
use std::borrow::Cow;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Debug, Default)]
pub(crate) struct ImageState {
    // Only the network loader, or a host serving a content process's requests, grants this
    // capability. A document address alone never does.
    pub(super) network: Option<ParsedUrl>,
    /// The policy of the `Referrer-Policy` header the document came with.
    pub(super) header_policy: Option<ReferrerPolicy>,
    /// The `Referer` the server got when it sent the document, which `document.referrer` says.
    pub(super) referrer: String,
    /// Stylesheet URL that referenced each CSS image URL, used as its `Referer`.
    pub(super) style_referrers: HashMap<String, ParsedUrl>,
    pub(super) started: usize,
    attempted: HashSet<u64>,
    exhausted: bool,
}

impl ImageState {
    /// Images of a page in a content process whose host serves its requests: they load through
    /// the host. `None` when no host does, so the page loads no images by address.
    pub(crate) fn through_host(
        base_url: Option<&ParsedUrl>,
        started: usize,
        header_policy: Option<ReferrerPolicy>,
        referrer: String,
    ) -> Self {
        Self {
            network: base_url
                .filter(|_| crate::sandbox::broker::available())
                .cloned(),
            started,
            header_policy,
            referrer,
            ..Self::default()
        }
    }
}

fn fingerprint(src: &str) -> u64 {
    let mut hash = DefaultHasher::new();
    src.hash(&mut hash);
    hash.finish()
}

impl ImageState {
    /// The referrer policy of `doc`: that of its last valid `<meta name="referrer">`, or of the
    /// response that brought it.
    pub(crate) fn referrer_policy(&self, doc: &Document) -> ReferrerPolicy {
        doc.elements_by_tag_name("meta")
            .into_iter()
            .filter(|&meta| {
                doc.get_attribute(meta, "name")
                    .is_some_and(|name| name.trim().eq_ignore_ascii_case("referrer"))
            })
            .filter_map(|meta| ReferrerPolicy::from_meta(doc.get_attribute(meta, "content")?))
            .next_back()
            .or(self.header_policy)
            .unwrap_or_default()
    }

    /// The policy of the header the document came with, and its referrer.
    pub(crate) fn into_referrer(self) -> (Option<ReferrerPolicy>, String) {
        (self.header_policy, self.referrer)
    }

    /// Whether loading `src` (an image source as written, trimmed) has been tried.
    pub(crate) fn was_attempted(&self, src: &str) -> bool {
        self.attempted.contains(&fingerprint(src))
    }

    /// Updates the document URL used as referrer when `history.pushState`/`replaceState`
    /// changes `location.href` within the same origin.
    pub(crate) fn sync_document_url(&mut self, location_href: &str, limits: &ResourceLimits) {
        let Some(current) = self.network.as_ref() else {
            return;
        };
        if current.as_str() == location_href || !has_http_scheme(location_href) {
            return;
        }
        if let Ok(parsed) = ParsedUrl::parse(location_href, limits) {
            if parsed.origin_string() == current.origin_string() {
                self.network = Some(parsed);
            }
        }
    }

    /// Records the stylesheet URL that referenced each `url(...)` in an external sheet.
    pub(crate) fn remember_style_referrers(
        &mut self,
        css: &str,
        sheet_url: &ParsedUrl,
        limits: &ResourceLimits,
    ) {
        let max_refs = limits.max_subresources_per_document;
        for reference in crate::css_urls::extract_css_urls(css, max_refs) {
            if self.style_referrers.len() >= max_refs
                && !self.style_referrers.contains_key(&reference)
            {
                break;
            }
            self.style_referrers.insert(reference, sheet_url.clone());
        }
    }

    pub(super) fn remember<'a>(
        &mut self,
        sources: impl Iterator<Item = &'a str>,
        limits: &ResourceLimits,
    ) {
        for src in sources {
            if self.attempted.len() >= limits.max_subresources_per_document {
                break;
            }
            self.attempted.insert(fingerprint(src));
        }
    }
}

pub(crate) enum FrameImages<'a> {
    Fixed(&'a HashMap<String, LayoutImage>),
    Live {
        images: &'a mut HashMap<String, LayoutImage>,
        state: &'a mut ImageState,
        cancel: &'a CancellationToken,
        next_id: &'a mut u64,
    },
}

impl FrameImages<'_> {
    pub(crate) fn get(&self) -> &HashMap<String, LayoutImage> {
        match self {
            Self::Fixed(images) => images,
            Self::Live { images, .. } => images,
        }
    }

    /// The referrer policy of `doc`, the page these images belong to.
    pub(crate) fn referrer_policy(&self, doc: &Document) -> ReferrerPolicy {
        match self {
            Self::Fixed(_) => ImageState::default().referrer_policy(doc),
            Self::Live { state, .. } => state.referrer_policy(doc),
        }
    }

    /// What `document.referrer` says.
    pub(crate) fn referrer(&self) -> &str {
        match self {
            Self::Fixed(_) => "",
            Self::Live { state, .. } => &state.referrer,
        }
    }

    /// Updates the document URL used as referrer when scripts change `location.href` via
    /// `history.pushState`/`replaceState`.
    pub(crate) fn sync_document_url(&mut self, location_href: &str, limits: &ResourceLimits) {
        if let Self::Live { state, .. } = self {
            state.sync_document_url(location_href, limits);
        }
    }

    /// Makes the `url()`s of a sheet that a script inserted absolute, as the loader does for
    /// the sheets of the page.
    pub(crate) fn rebase_inserted_sheet(
        &mut self,
        href: &str,
        css: String,
        location_href: &str,
        limits: &ResourceLimits,
    ) -> String {
        if !has_http_scheme(location_href) {
            return css;
        }
        let Ok(sheet_url) =
            ParsedUrl::parse(location_href, limits).and_then(|base| base.resolve(href, limits))
        else {
            return css;
        };
        let rebased = crate::css_urls::rebase_css_urls(&css, &sheet_url, limits);
        if let Self::Live { state, .. } = self {
            state.remember_style_referrers(&rebased, &sheet_url, limits);
        }
        rebased
    }

    pub(crate) fn refresh(
        &mut self,
        doc: &Document,
        styles: &[ComputedStyle],
        layout: &LayoutInteractionState,
        options: &RenderOptions,
        cookies: Option<&Arc<Mutex<CookieJar>>>,
        warnings: &mut Vec<LumenError>,
    ) -> Result<(), LumenError> {
        let Self::Live {
            images,
            state,
            cancel,
            next_id,
        } = self
        else {
            return Ok(());
        };
        if state.exhausted {
            return Ok(());
        }
        let limits = &options.limits;
        let mut pending = Vec::new();
        let media = MediaContext::new(options.width, options.height);
        let sources = styles
            .iter()
            .enumerate()
            .flat_map(|(i, style)| {
                let id = lumen_dom::NodeId(i as u32);
                let shown = lumen_css::image_source(doc, id, &media)
                    .map(|source| (Cow::Owned(source.url), Some(id)));
                shown
                    .into_iter()
                    .chain(style_urls(style).map(|src| (Cow::Borrowed(src), None)))
            })
            .chain(
                layout
                    .pseudo_styles
                    .values()
                    .flat_map(style_urls)
                    .map(|src| (Cow::Borrowed(src), None)),
            );
        for (src, img) in sources {
            let src = src.trim();
            if src.is_empty()
                || src.starts_with('#')
                || images.contains_key(src)
                || (state.network.is_none() && !crate::data_url::is_data_url(src))
            {
                continue;
            }
            let key = fingerprint(src);
            if state.attempted.contains(&key) {
                continue;
            }
            if state.started.saturating_add(pending.len()) >= limits.max_subresources_per_document {
                let mut count = state.started.saturating_add(pending.len());
                consume_subresource_slot(&mut count, limits, warnings);
                state.exhausted = true;
                break;
            }
            if images.len() >= limits.max_images_per_document {
                warnings.push(record(
                    ErrorTier::Medium,
                    Subsystem::Engine,
                    LimitKind::ImagesPerDocument.as_str(),
                    "document image limit reached while loading newly referenced images",
                ));
                state.exhausted = true;
                break;
            }
            state.attempted.insert(key);
            let req = match img {
                Some(img) => Requested::from_page(src.to_owned(), element_policy(doc, img)),
                None => {
                    Requested::from_sheet(src.to_owned(), state.style_referrers.get(src).cloned())
                }
            };
            pending.push(req);
        }
        if pending.is_empty() {
            return Ok(());
        }
        if let Some(base_url) = &state.network {
            let mut loader = SubresourceLoader {
                base_url,
                referrer_policy: state.referrer_policy(doc),
                cancel,
                next_request_id: next_id,
                options,
                cookie_jar: cookies,
                started: state.started,
                warnings: Vec::new(),
            };
            let result = load_network_images(&mut loader, pending, images.len());
            state.started = loader.started;
            warnings.append(&mut loader.warnings);
            images.extend(result?);
        } else {
            for req in pending {
                let src = req.url;
                if images.len() >= limits.max_images_per_document {
                    warnings.push(record(
                        ErrorTier::Medium,
                        Subsystem::Engine,
                        LimitKind::ImagesPerDocument.as_str(),
                        "document image limit reached while loading embedded images",
                    ));
                    state.exhausted = true;
                    break;
                }
                state.started += 1;
                if let Some(bytes) = embedded_image_bytes(&src, limits.max_image_bytes, warnings) {
                    match decode_image_or_svg(&bytes, limits) {
                        Ok(image) => {
                            images.insert(src, image);
                        }
                        Err(err) => {
                            let label = src
                                .split_once(',')
                                .map_or("data:...", |(meta, _)| &meta[..meta.len().min(64)]);
                            warnings.push(err.with_context(format!("embedded image {label}")));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

pub(super) fn style_urls(style: &ComputedStyle) -> impl Iterator<Item = &str> {
    let visible = style.display != lumen_css::Display::None;
    [
        style.background_url.as_deref(),
        style
            .list_style_image
            .as_deref()
            .filter(|_| style.list_item),
        style
            .mask_image
            .as_deref()
            .filter(|_| style.background_color.a != 0),
    ]
    .into_iter()
    .flatten()
    .filter(move |_| visible)
}
