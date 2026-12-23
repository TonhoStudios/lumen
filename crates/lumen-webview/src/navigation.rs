use super::*;
use lumen_engine::{RenderOptions, ViewLoader};
use lumen_net::referrer::Referrer;
use lumen_net::ParsedUrl;
use std::path::{Path, PathBuf};

#[derive(Clone)]
enum Page {
    Html(std::sync::Arc<str>),
    File(PathBuf),
    /// A web address, and the page whose link led to it.
    Web(String, Option<Referrer>),
}

#[derive(Default)]
pub(super) struct Navigation {
    loader: ViewLoader,
    profiles: std::collections::HashMap<String, ViewLoader>,
    profile: String,
    offline: bool,
    no_files: bool,
    pages: Vec<Page>,
    position: usize,
    url: String,
    bridge: Option<String>,
}

impl Navigation {
    pub(super) fn web_document(&self) -> bool {
        !self.url.is_empty()
    }

    /// The cookie jar a page's later requests use, or `None` when the network is disabled.
    pub(super) fn network(&self) -> Option<std::sync::Arc<std::sync::Mutex<lumen_net::CookieJar>>> {
        (!self.offline).then(|| self.loader.cookie_jar())
    }
}

impl LumenWebView {
    fn navigate(
        &mut self,
        page: Page,
        position: Option<usize>,
        cancel: &CancellationToken,
    ) -> Result<(), LumenError> {
        self.ensure_open()?;
        let options = RenderOptions {
            width: self.size.0,
            height: self.size.1,
            limits: limits(),
        };
        let mut url = String::new();
        let request = match &page {
            Page::Html(html) => ViewRequest::Load {
                html: html.to_string(),
                width: self.size.0,
                height: self.size.1,
            },
            Page::File(_) if self.navigation.no_files => {
                return Err(error("WEBVIEW_FILE_DENIED", "local files disabled"))
            }
            Page::Web(..) if self.navigation.offline => {
                return Err(error("WEBVIEW_NETWORK_DENIED", "network disabled"))
            }
            Page::File(path) => {
                ViewRequest::Document(self.navigation.loader.file(path, options, cancel)?)
            }
            Page::Web(address, from) => {
                let doc = self
                    .navigation
                    .loader
                    .url(address, from.as_ref(), options, cancel)?;
                url = doc.url.clone();
                ViewRequest::Document(doc)
            }
        };
        if cancel.is_cancelled() {
            return Err(error("WEBVIEW_CANCELLED", "navigation cancelled"));
        }
        self.update(request)?;
        let nav = &mut self.navigation;
        nav.url = url;
        nav.bridge = None;
        if let Some(index) = position {
            nav.position = index;
        } else {
            nav.pages.truncate(nav.position + 1);
            if matches!(page, Page::Html(_)) {
                nav.pages.clear();
            }
            nav.pages.push(page);
            if nav.pages.len() > options.limits.max_history_entries {
                nav.pages.remove(0);
            }
            nav.position = nav.pages.len() - 1;
        }
        Ok(())
    }
    pub(super) fn load_inline(&mut self, html: &str) -> Result<(), LumenError> {
        self.navigate(Page::Html(html.into()), None, &CancellationToken::new())
    }
    pub fn load_file(&mut self, path: impl AsRef<Path>) -> Result<(), LumenError> {
        self.navigate(
            Page::File(path.as_ref().to_owned()),
            None,
            &CancellationToken::new(),
        )
    }
    pub fn load_url(&mut self, url: &str) -> Result<(), LumenError> {
        self.load_url_with_cancel(url, &CancellationToken::new())
    }
    pub fn load_url_with_cancel(
        &mut self,
        url: &str,
        cancel: &CancellationToken,
    ) -> Result<(), LumenError> {
        self.navigate(Page::Web(url.to_owned(), None), None, cancel)
    }
    /// Follows a link of the current page. Its address comes from the host, never from the
    /// content process.
    pub(super) fn follow_link(
        &mut self,
        url: &str,
        policy: lumen_net::referrer::ReferrerPolicy,
    ) -> Result<(), LumenError> {
        let source = ParsedUrl::parse(self.url(), &limits())?;
        self.navigate(
            Page::Web(url.to_owned(), Some(Referrer { source, policy })),
            None,
            &CancellationToken::new(),
        )
    }
    pub fn can_go_back(&self) -> bool {
        self.navigation.position > 0
    }
    pub fn can_go_forward(&self) -> bool {
        self.navigation.position + 1 < self.navigation.pages.len()
    }
    pub fn back(&mut self) -> Result<(), LumenError> {
        if !self.can_go_back() {
            return self.ensure_open();
        }
        self.visit(self.navigation.position - 1)
    }
    pub fn forward(&mut self) -> Result<(), LumenError> {
        if !self.can_go_forward() {
            return self.ensure_open();
        }
        self.visit(self.navigation.position + 1)
    }
    pub fn reload(&mut self) -> Result<(), LumenError> {
        self.visit(self.navigation.position)
    }
    fn visit(&mut self, index: usize) -> Result<(), LumenError> {
        self.buffer()?;
        self.navigate(
            self.navigation.pages[index].clone(),
            Some(index),
            &CancellationToken::new(),
        )
    }
    pub fn title(&self) -> &str {
        self.worker
            .as_ref()
            .map(|w| w.view_info().title.as_str())
            .unwrap_or_default()
    }
    pub fn url(&self) -> &str {
        &self.navigation.url
    }
    /// Switch an in-memory cookie profile, replacing the document and history.
    pub fn select_profile(&mut self, name: &str) -> Result<(), LumenError> {
        if name.len() > 64
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        {
            return Err(error("WEBVIEW_PROFILE", "invalid profile name"));
        }
        if self.navigation.profiles.len() >= 16
            && !self.navigation.profiles.contains_key(name)
            && name != self.navigation.profile
        {
            return Err(error("WEBVIEW_PROFILE", "profile limit exceeded"));
        }
        self.load_html("")?;
        let nav = &mut self.navigation;
        if nav.profile != name {
            let next = nav.profiles.remove(name).unwrap_or_default();
            let previous = std::mem::replace(&mut nav.loader, next);
            nav.profiles
                .insert(std::mem::replace(&mut nav.profile, name.into()), previous);
        }
        Ok(())
    }
    pub fn clear_storage(&mut self) -> Result<(), LumenError> {
        self.clear_cookies();
        self.load_html("")
    }
    /// Host policy for future top-level navigations.
    pub fn set_permissions(&mut self, policy: &str) -> Result<(), LumenError> {
        let (offline, no_files) = match policy {
            "all" => (false, false),
            "inline" => (true, true),
            "web" => (false, true),
            "local" => (true, false),
            _ => return Err(error("WEBVIEW_POLICY", "unknown permissions policy")),
        };
        self.navigation.offline = offline;
        self.navigation.no_files = no_files;
        self.navigation.bridge = None;
        Ok(())
    }
    pub fn clear_cookies(&mut self) {
        self.navigation.loader.clear_cookies();
    }
    /// Evaluate trusted host-supplied code. Primitive values are returned as UTF-8.
    pub fn evaluate(&mut self, source: &str) -> Result<String, LumenError> {
        self.buffer()?;
        if source.len() > limits().max_script_bytes {
            return Err(error("WEBVIEW_SCRIPT_LIMIT", "script too large"));
        }
        self.update(ViewRequest::Evaluate(source.to_owned()))?;
        Ok(self
            .worker
            .as_ref()
            .ok_or_else(|| error("WEBVIEW_CLOSED", "closed"))?
            .view_info()
            .value
            .clone())
    }
    /// Enable the text bridge for the exact current HTTP(S) origin until navigation.
    pub fn allow_messages(&mut self, origin: &str) -> Result<(), LumenError> {
        if self.url().is_empty()
            || ParsedUrl::parse(self.url(), &limits())?.origin_string() != origin
        {
            return Err(record(
                ErrorTier::High,
                Subsystem::Engine,
                "WEBVIEW_ORIGIN",
                "bridge origin denied",
            ));
        }
        self.evaluate(
            "window.lumen={outbox:[],postMessage:function(s){this.outbox.push(String(s));}};",
        )?;
        self.navigation.bridge = Some(origin.into());
        Ok(())
    }
    pub fn send_message(&mut self, message: &str) -> Result<(), LumenError> {
        self.require_bridge()?;
        if message.len() > 32768 {
            return Err(error("WEBVIEW_MESSAGE_LIMIT", "message too large"));
        }
        use std::fmt::Write;
        let mut quoted = String::new();
        for unit in message.encode_utf16() {
            let _ = write!(quoted, "\\u{unit:04x}");
        }
        self.evaluate(&format!(
            "if(typeof window.lumen.onmessage==='function') window.lumen.onmessage('{quoted}');"
        ))?;
        Ok(())
    }
    pub fn receive_message(&mut self) -> Result<String, LumenError> {
        self.require_bridge()?;
        self.evaluate("window.lumen.outbox.shift()")
    }
    fn require_bridge(&self) -> Result<(), LumenError> {
        if self.navigation.bridge.is_none() {
            return Err(record(
                ErrorTier::High,
                Subsystem::Engine,
                "WEBVIEW_ORIGIN",
                "bridge disabled",
            ));
        }
        Ok(())
    }
}
