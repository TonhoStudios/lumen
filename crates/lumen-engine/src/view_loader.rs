//! Host-side resource broker. Only the host resolves URLs or touches files.
use crate::{net_loader::*, RenderOptions};
use lumen_error::{record, report_error, ErrorTier, LumenError, Subsystem};
use lumen_ipc::protocol::{ViewAsset, ViewDocument};
use lumen_net::referrer::Referrer;
use lumen_net::{CancellationToken, CookieJar, ParsedUrl, UrlScheme};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub struct ViewLoader {
    cookies: Arc<Mutex<CookieJar>>,
    request_id: u64,
}

impl ViewLoader {
    /// The cookie jar of this loader, shared with the requests its pages make later.
    pub fn cookie_jar(&self) -> Arc<Mutex<CookieJar>> {
        Arc::clone(&self.cookies)
    }

    pub fn clear_cookies(&mut self) {
        self.cookies = Arc::new(Mutex::new(CookieJar::new()));
    }

    /// Loads the page at `url`. `from` is the page whose link was followed, `None` when the user
    /// or the host gave the address.
    pub fn url(
        &mut self,
        url: &str,
        from: Option<&Referrer>,
        options: RenderOptions,
        cancel: &CancellationToken,
    ) -> Result<ViewDocument, LumenError> {
        let target = ParsedUrl::parse(url, &options.limits)?;
        if !matches!(target.scheme(), UrlScheme::Http | UrlScheme::Https) {
            return Err(record(
                ErrorTier::High,
                Subsystem::Engine,
                "WEBVIEW_NAVIGATION_BLOCKED",
                "only web URLs are allowed",
            ));
        }
        let assets = load_assets_for_parsed_url_with_cookies(
            &target,
            NavigationRequest {
                images: ImageMode::KeepEncoded,
                initiator: from.map(|from| from.source.origin_string()),
                user_activated: from.is_some(),
                referrer: from.cloned(),
                post_body: None,
                post_type: None,
            },
            None,
            cancel,
            &mut self.request_id,
            &options,
            Some(&self.cookies),
        )?;
        Ok(Self::document(assets, options))
    }

    pub fn file(
        &mut self,
        path: &Path,
        options: RenderOptions,
        cancel: &CancellationToken,
    ) -> Result<ViewDocument, LumenError> {
        let assets = load_assets_from_local_path(
            path,
            None,
            cancel,
            &mut self.request_id,
            &options,
            ImageMode::KeepEncoded,
        )?;
        Ok(Self::document(assets, options))
    }

    fn document(page: LoadedPageAssets, options: RenderOptions) -> ViewDocument {
        let mut assets = Vec::new();
        for warning in &page.subresource_warnings {
            report_error(warning);
        }
        for (key, text) in page.external_stylesheets {
            assets.push((key, ViewAsset::Style(text)))
        }
        for (key, text) in page.external_scripts {
            assets.push((key, ViewAsset::Script(text)))
        }
        for (key, bytes) in page.web_fonts {
            assets.push((key, ViewAsset::Font(bytes)))
        }
        // The loader keeps images encoded; the content process decodes them.
        for (key, bytes) in page.encoded_images {
            assets.push((key, ViewAsset::Image(bytes)))
        }
        let url = page
            .base_url
            .filter(|url| matches!(url.scheme(), UrlScheme::Http | UrlScheme::Https))
            .map(|url| url.as_str().to_owned())
            .unwrap_or_default();
        let (referrer_policy, referrer) = page.image_state.into_referrer();
        ViewDocument {
            html: page.html,
            url,
            referrer,
            referrer_policy,
            width: options.width,
            height: options.height,
            assets,
        }
    }
}
