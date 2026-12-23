use super::*;
use lumen_display::{DisplayList, Framebuffer, PaintBackend};

/// A worker only needs layout and a display list. Pixels are owned by the host.
pub(super) struct SessionPaint<'a>(pub(super) Option<&'a mut TileCompositor>);
impl PaintBackend for SessionPaint<'_> {
    fn paint(
        &mut self,
        list: &DisplayList,
        limits: &ResourceLimits,
    ) -> Result<Framebuffer, LumenError> {
        match self.0.as_mut() {
            Some(backend) => backend.paint(list, limits),
            None => Ok(Framebuffer {
                width: 0,
                height: 0,
                pixels: Vec::new(),
            }),
        }
    }
}

impl NavigatorSession {
    pub(crate) fn embedded(options: RenderOptions, html: &str) -> Result<Self, LumenError> {
        let mut session = Self::new(options);
        session.embedded = true;
        session.load_html_with_images(html, HashMap::new())?;
        Ok(session)
    }

    // Each load creates a fresh context with private storage and no history.
    // "null" is the serialized opaque origin, never a shared storage key.
    pub(super) fn document_origin(&self, base: Option<&ParsedUrl>) -> String {
        if self.embedded && base.is_none() {
            "null".into()
        } else {
            origin_for_url(base)
        }
    }

    pub(super) fn check_navigation_allowed(&self) -> Result<(), LumenError> {
        if self.embedded {
            Err(record(
                ErrorTier::High,
                Subsystem::Engine,
                "WEBVIEW_NAVIGATION_BLOCKED",
                "external navigation disabled for embedded HTML",
            ))
        } else {
            Ok(())
        }
    }

    pub(crate) fn embedded_update(
        &mut self,
        event: Option<WindowEvent>,
        ms: u64,
    ) -> Result<bool, LumenError> {
        self.process_events(event.into_iter().collect(), ms)
            .map(|(dirty, _)| dirty)
    }

    pub(crate) fn embedded_pointer(&self) -> bool {
        self.cursor == CursorIcon::Pointer
    }
}

use lumen_ipc::protocol::{ViewAsset, ViewDocument, ViewInfo};

#[cfg(test)]
#[test]
fn embedded_document_address_does_not_enable_image_downloads() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("embedded_image_access");
    let session = NavigatorSession::embedded_document(
        ViewDocument {
            html: "<img src='/not-provided.png'>".into(),
            url: "https://example.invalid/".into(),
            referrer: String::new(),
            referrer_policy: None,
            width: 80,
            height: 40,
            assets: Vec::new(),
        },
        ResourceLimits {
            max_subresources_per_document: 0,
            ..ResourceLimits::strict_for_tests()
        },
    )
    .unwrap();
    assert!(session.last_output().unwrap().warnings.is_empty());
    assert!(session.images.is_empty());
}

#[cfg(test)]
#[test]
fn embedded_documents_refuse_referrers_that_are_not_web_addresses() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("embedded_referrer");
    let open = |referrer: &str| {
        NavigatorSession::embedded_document(
            ViewDocument {
                html: "<p>page</p>".into(),
                url: "https://example.invalid/".into(),
                referrer: referrer.into(),
                referrer_policy: None,
                width: 80,
                height: 40,
                assets: Vec::new(),
            },
            ResourceLimits::strict_for_tests(),
        )
    };
    assert!(open("https://other.invalid/").is_ok());
    for bad in ["file:///etc/hosts", "javascript:alert(1)", "not an address"] {
        assert_eq!(open(bad).unwrap_err().code, "WEBVIEW_PROTOCOL", "{bad}");
    }
}

impl NavigatorSession {
    pub(crate) fn embedded_document(
        doc: ViewDocument,
        limits: ResourceLimits,
    ) -> Result<Self, LumenError> {
        let options = RenderOptions {
            width: doc.width,
            height: doc.height,
            limits,
        };
        crate::validate_render_options(&options)?;
        let mut session = Self::new(options);
        session.embedded = true;
        let base_url = if doc.url.is_empty() {
            None
        } else {
            let url = ParsedUrl::parse(&doc.url, &limits)?;
            if !matches!(url.scheme(), UrlScheme::Http | UrlScheme::Https) {
                return Err(record(
                    ErrorTier::High,
                    Subsystem::Engine,
                    "WEBVIEW_NAVIGATION_BLOCKED",
                    "invalid document address",
                ));
            }
            Some(url)
        };
        let is_web = |url: &ParsedUrl| matches!(url.scheme(), UrlScheme::Http | UrlScheme::Https);
        if !doc.referrer.is_empty()
            && !ParsedUrl::parse(&doc.referrer, &limits).is_ok_and(|url| is_web(&url))
        {
            return Err(record(
                ErrorTier::High,
                Subsystem::Ipc,
                "WEBVIEW_PROTOCOL",
                "invalid document referrer",
            ));
        }
        // Images a page references later load through the host, if the page has a web address.
        let image_state = ImageState::through_host(
            base_url.as_ref(),
            doc.assets.len(),
            doc.referrer_policy,
            doc.referrer,
        );
        let mut page = LoadedPageAssets {
            image_state,
            html: doc.html,
            label: doc.url,
            base_url,
            file_path: None,
            base_dir: None,
            images: HashMap::new(),
            encoded_images: Vec::new(),
            web_fonts: HashMap::new(),
            external_stylesheets: HashMap::new(),
            external_scripts: HashMap::new(),
            subresource_warnings: Vec::new(),
        };
        for (key, asset) in doc.assets {
            match asset {
                ViewAsset::Style(text) => {
                    page.external_stylesheets.insert(key, text);
                }
                ViewAsset::Script(text) => {
                    page.external_scripts.insert(key, text);
                }
                ViewAsset::Font(bytes) => {
                    page.web_fonts.insert(key, bytes);
                }
                ViewAsset::Image(bytes) => {
                    // Images are decoded here, inside the content process, never by the host.
                    // One broken image is reported and left out; the page still loads.
                    lumen_limits::note_progress();
                    match crate::net_loader::decode_image_or_svg(&bytes, &limits) {
                        Ok(image) => {
                            page.images.insert(key, image);
                        }
                        Err(err) => page.subresource_warnings.push(err),
                    }
                }
            }
        }
        session.load_entry_internal(entry_from_assets(page), false, false)?;
        Ok(session)
    }

    pub(crate) fn view_info(&mut self, value: String) -> ViewInfo {
        let title = self
            .current_doc
            .as_ref()
            .and_then(|doc| {
                doc.elements_by_tag_name("title")
                    .first()
                    .map(|id| doc.text_content(*id).chars().take(512).collect())
            })
            .unwrap_or_default();
        ViewInfo {
            value,
            title,
            navigate: std::mem::take(&mut self.pending_navigation),
            navigate_policy: self.pending_policy,
        }
    }
}
