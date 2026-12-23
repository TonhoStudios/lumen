use super::*;
use crate::NavigatorSession;
use lumen_display::{DisplayItem, DisplayList, Framebuffer, SharedPixels};
use lumen_ipc::protocol::{ViewAsset, ViewRequest};
use lumen_window::{CursorIcon, WindowEvent};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

const MAX_DIAGNOSTICS: usize = 256;
/// Room an image frame needs besides its pixels: frame header, tag, id and dimensions.
const IMAGE_FRAME_OVERHEAD: usize = 64;

/// The content-process side of an embedded document.
#[derive(Default)]
pub(super) struct WorkerView {
    session: Option<NavigatorSession>,
    warnings: usize,
    /// Subresources received for the next document, each in its own frame.
    staged: Vec<(String, ViewAsset)>,
    staged_bytes: usize,
    /// A staged subresource broke a limit; the next document fails with this error.
    staged_error: Option<LumenError>,
    /// Digests of the images the host holds: exactly the ones the last frame drew.
    host_images: HashSet<u64>,
}

fn missing_document() -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Engine,
        "WEBVIEW_NO_DOCUMENT",
        "no embedded document",
    )
}

fn asset_bytes(key: &str, asset: &ViewAsset) -> usize {
    key.len()
        + match asset {
            ViewAsset::Style(text) | ViewAsset::Script(text) => text.len(),
            ViewAsset::Font(bytes) | ViewAsset::Image(bytes) => bytes.len(),
        }
}

impl WorkerView {
    /// Keeps a subresource for the next document. Nothing is sent back: a broken limit is
    /// reported when the document arrives.
    fn stage(&mut self, key: String, asset: ViewAsset, limits: &ResourceLimits) {
        if self.staged_error.is_some() {
            return;
        }
        lumen_limits::note_progress();
        let bytes = self.staged_bytes.saturating_add(asset_bytes(&key, &asset));
        let fits = check_limit(
            LimitKind::SubresourcesPerDocument,
            self.staged.len().saturating_add(1),
            limits.max_subresources_per_document,
        )
        .and_then(|()| {
            check_limit(
                LimitKind::SandboxMemoryBytes,
                bytes,
                limits.max_sandbox_memory_bytes,
            )
        });
        match fits {
            Ok(()) => {
                self.staged.push((key, asset));
                self.staged_bytes = bytes;
            }
            Err(violation) => {
                self.staged.clear();
                self.staged_bytes = 0;
                self.staged_error = Some(LumenError::from_limit(
                    ErrorTier::High,
                    Subsystem::Limits,
                    violation,
                ));
            }
        }
    }

    /// Takes the staged subresources for a new document.
    fn take_staged(&mut self) -> Result<Vec<(String, ViewAsset)>, LumenError> {
        self.staged_bytes = 0;
        let staged = std::mem::take(&mut self.staged);
        match self.staged_error.take() {
            Some(err) => Err(err),
            None => Ok(staged),
        }
    }

    pub(super) fn update<W: Write>(
        &mut self,
        request: ViewRequest,
        writer: &mut W,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        let mut value = String::new();
        let redraw = match request {
            ViewRequest::Asset(key, asset) => {
                self.stage(key, asset, limits);
                return Ok(());
            }
            ViewRequest::Document(mut doc) => {
                let mut assets = self.take_staged()?;
                assets.append(&mut doc.assets);
                doc.assets = assets;
                self.session = Some(NavigatorSession::embedded_document(doc, *limits)?);
                self.warnings = 0;
                true
            }
            ViewRequest::Evaluate(source) => {
                use crate::ScriptValue;
                let session = self.session.as_mut().ok_or_else(missing_document)?;
                value = match session.eval_script(&source).map_err(|_| {
                    record(
                        ErrorTier::Medium,
                        Subsystem::Script,
                        "WEBVIEW_SCRIPT_ERROR",
                        "evaluation failed",
                    )
                })? {
                    ScriptValue::String(s) => s.to_string(),
                    ScriptValue::Bool(b) => b.to_string(),
                    ScriptValue::Number(n) => n.to_string(),
                    ScriptValue::Null => "null".to_owned(),
                    _ => String::new(),
                };
                true
            }
            ViewRequest::Load {
                html,
                width,
                height,
            } => {
                self.take_staged()?;
                let options = RenderOptions {
                    width,
                    height,
                    limits: *limits,
                };
                crate::validate_render_options(&options)?;
                check_limit(
                    LimitKind::SandboxMemoryBytes,
                    html.len(),
                    limits.max_sandbox_memory_bytes,
                )
                .map_err(|e| LumenError::from_limit(ErrorTier::High, Subsystem::Limits, e))?;
                self.session = Some(NavigatorSession::embedded(options, &html)?);
                self.warnings = 0;
                true
            }
            ViewRequest::Event(event) => {
                if let WindowEvent::Resize { width, height } = event {
                    crate::validate_render_options(&RenderOptions {
                        width,
                        height,
                        limits: *limits,
                    })?;
                }
                self.session
                    .as_mut()
                    .ok_or_else(missing_document)?
                    .embedded_update(Some(event), 0)?
            }
            ViewRequest::Tick(ms) => self
                .session
                .as_mut()
                .ok_or_else(missing_document)?
                .embedded_update(None, ms)?,
        };
        let session = self.session.as_mut().ok_or_else(missing_document)?;
        let info = session.view_info(value);
        let pointer = session.embedded_pointer();
        let output = session.last_output().ok_or_else(missing_document)?;
        for warning in output
            .warnings
            .iter()
            .skip(self.warnings)
            .take(MAX_DIAGNOSTICS)
        {
            write_lipc_frame(
                writer,
                &ContentToHost::ErrorEvent {
                    tier: warning.tier,
                    code: "WEBVIEW_WARNING".into(),
                    message: String::new(),
                },
                limits,
            )?;
        }
        self.warnings = output.warnings.len();
        write_lipc_frame(
            writer,
            &ContentToHost::ViewAck {
                redraw,
                pointer,
                info,
            },
            limits,
        )?;
        if redraw {
            let list = output.display_list.clone();
            self.send_frame(&list, writer, limits)?;
        }
        Ok(())
    }

    /// Sends the pixels of each image the host does not hold yet, one frame each, then the
    /// display list with its images as references. Afterwards the host holds exactly the
    /// images of this frame, and so does `host_images`.
    fn send_frame<W: Write>(
        &mut self,
        list: &DisplayList,
        writer: &mut W,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        let room = limits
            .max_ipc_frame_bytes
            .saturating_sub(IMAGE_FRAME_OVERHEAD);
        let mut oversized = HashSet::new();
        for (width, height, pixels) in list.images() {
            if pixels.len() > room {
                oversized.insert(pixels.digest());
            } else if !self.host_images.contains(&pixels.digest()) {
                lumen_limits::note_progress();
                write_lipc_frame(
                    writer,
                    &ContentToHost::ImageData {
                        id: pixels.digest(),
                        width,
                        height,
                        pixels: pixels.to_vec(),
                    },
                    limits,
                )?;
            }
        }
        let trimmed;
        let list = if oversized.is_empty() {
            list
        } else {
            let _ = record(
                ErrorTier::Medium,
                Subsystem::Ipc,
                LimitKind::IpcFrameBytes.as_str(),
                format!(
                    "{} image(s) larger than one IPC frame were left out of the frame",
                    oversized.len()
                ),
            );
            let mut copy = list.clone();
            copy.items.retain(|item| {
                !matches!(item, DisplayItem::DrawImage { rgba_pixels, .. }
                    if oversized.contains(&rgba_pixels.digest()))
            });
            trimmed = copy;
            &trimmed
        };
        write_lipc_frame(
            writer,
            &ContentToHost::ViewFrame(list.encode_binary_with_image_refs(limits)?),
            limits,
        )?;
        self.host_images = list.images().iter().map(|(_, _, p)| p.digest()).collect();
        Ok(())
    }
}

fn unexpected() -> LumenError {
    record(
        ErrorTier::High,
        Subsystem::Ipc,
        "WEBVIEW_PROTOCOL",
        "unexpected response from content process",
    )
}

/// The host side of the images a content process sent: pixels by content digest, kept while
/// frames still draw them.
#[derive(Default)]
pub(super) struct ViewImages {
    pixels: HashMap<u64, SharedPixels>,
    bytes: usize,
}

impl ViewImages {
    fn insert(
        &mut self,
        id: u64,
        pixels: Vec<u8>,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        let bytes = self.bytes.saturating_add(pixels.len());
        check_limit(
            LimitKind::SandboxMemoryBytes,
            bytes,
            limits.max_sandbox_memory_bytes,
        )
        .and_then(|()| {
            // Every image a frame keeps is drawn by at least one display item.
            check_limit(
                LimitKind::DisplayItems,
                self.pixels.len().saturating_add(1),
                limits.max_display_items,
            )
        })
        .map_err(|v| LumenError::from_limit(ErrorTier::High, Subsystem::Ipc, v))?;
        if let Some(old) = self.pixels.insert(id, SharedPixels::new(pixels)) {
            self.bytes = self.bytes.saturating_sub(old.len());
        }
        self.bytes = bytes;
        Ok(())
    }

    /// Decodes a frame and keeps only the images it draws, as the content process expects.
    fn decode_frame(
        &mut self,
        bytes: &[u8],
        limits: &ResourceLimits,
    ) -> Result<DisplayList, LumenError> {
        let mut used = HashSet::new();
        let list = DisplayList::decode_binary_with_image_refs(bytes, limits, &mut |id| {
            used.insert(id);
            self.pixels.get(&id).cloned()
        })?;
        self.pixels.retain(|id, _| used.contains(id));
        self.bytes = self.pixels.values().map(|p| p.len()).sum();
        Ok(list)
    }

    pub(super) fn clear(&mut self) {
        self.pixels.clear();
        self.bytes = 0;
    }
}

impl SandboxSupervisor {
    pub fn view_info(&self) -> &lumen_ipc::protocol::ViewInfo {
        &self.view_info
    }

    /// Lets the content process fetch resources for documents with a web address, using
    /// `cookies`, or forbids all fetches with `None`. The host makes every request; the content
    /// process never touches the network itself.
    pub fn set_network(&mut self, cookies: Option<Arc<Mutex<lumen_net::CookieJar>>>) {
        self.network.cookies = cookies;
    }

    /// Processes one synchronous embedded document command. A missing frame
    /// means the host can reuse its current pixels.
    pub fn update_view(
        &mut self,
        request: ViewRequest,
    ) -> Result<(Option<Framebuffer>, CursorIcon), LumenError> {
        let worker = self.active.as_ref().ok_or_else(unexpected)?;
        let limits = self.options.limits;
        let (width, height) = match &request {
            ViewRequest::Document(doc) => (doc.width, doc.height),
            ViewRequest::Load { width, height, .. }
            | ViewRequest::Event(WindowEvent::Resize { width, height }) => (*width, *height),
            _ => (self.options.width, self.options.height),
        };
        match &request {
            ViewRequest::Document(doc) => {
                self.network.document =
                    lumen_net::ParsedUrl::parse(&doc.url, &limits)
                        .ok()
                        .filter(|url| {
                            matches!(
                                url.scheme(),
                                lumen_net::UrlScheme::Http | lumen_net::UrlScheme::Https
                            )
                        });
            }
            ViewRequest::Load { .. } => self.network.document = None,
            _ => {}
        }
        // Each subresource travels in its own frame, so no frame has to hold a whole page.
        let request = match request {
            ViewRequest::Document(mut doc) => {
                for (key, asset) in std::mem::take(&mut doc.assets) {
                    worker
                        .channel
                        .send(&HostToContent::View(ViewRequest::Asset(key, asset)))?;
                }
                ViewRequest::Document(doc)
            }
            ViewRequest::Asset(..) => return Err(unexpected()),
            other => other,
        };
        worker.channel.send(&HostToContent::View(request))?;
        let mut cursor = None;
        let mut diagnostics = 0usize;
        let mut fetches = 0usize;
        loop {
            match worker.recv(limits.worker_timeout_ms)? {
                ContentToHost::ViewAck {
                    redraw,
                    pointer,
                    info,
                } if cursor.is_none() => {
                    self.view_info = info;
                    let icon = if pointer {
                        CursorIcon::Pointer
                    } else {
                        CursorIcon::Default
                    };
                    if !redraw {
                        return Ok((None, icon));
                    }
                    cursor = Some(icon);
                }
                ContentToHost::ImageData {
                    id,
                    width: _,
                    height: _,
                    pixels,
                } if cursor.is_some() => self.view_images.insert(id, pixels, &limits)?,
                ContentToHost::ViewFrame(bytes) => {
                    let icon = cursor.ok_or_else(unexpected)?;
                    let list = self.view_images.decode_frame(&bytes, &limits)?;
                    if list.width != width || list.height != height {
                        return Err(unexpected());
                    }
                    let frame = CpuRasterizer::new().paint(&list, &limits)?;
                    self.options.width = width;
                    self.options.height = height;
                    return Ok((Some(frame), icon));
                }
                ContentToHost::Fetch {
                    request_id,
                    url,
                    method,
                    headers,
                    body,
                    referrer,
                } => {
                    fetches += 1;
                    check_limit(
                        LimitKind::SubresourcesPerDocument,
                        fetches,
                        limits.max_subresources_per_document,
                    )
                    .map_err(|v| LumenError::from_limit(ErrorTier::Medium, Subsystem::Net, v))?;
                    let reply = match self
                        .network
                        .serve(&url, &method, headers, body, referrer, &limits)
                    {
                        Ok(response) => HostToContent::FetchResponse {
                            request_id,
                            status: response.status,
                            final_url: response.final_url.as_str().to_owned(),
                            headers: response.headers,
                            body: response.body,
                        },
                        Err(err) => HostToContent::FetchFailed {
                            request_id,
                            tier: err.tier,
                            code: err.code.to_string(),
                        },
                    };
                    worker.channel.send(&reply)?;
                }
                ContentToHost::SystemFont { request_id, name } => {
                    worker
                        .channel
                        .send(&self.served_fonts.answer(request_id, name))?;
                }
                ContentToHost::ErrorEvent { tier, code, .. } if code == "WEBVIEW_WARNING" => {
                    diagnostics += 1;
                    if diagnostics > MAX_DIAGNOSTICS {
                        return Err(unexpected());
                    }
                    let _ = record(
                        tier,
                        Subsystem::Engine,
                        "WEBVIEW_WARNING",
                        "embedded document reported a warning",
                    );
                }
                ContentToHost::ErrorEvent { tier, code, .. } => {
                    let reason = match code.as_str() {
                        "WEBVIEW_NAVIGATION_BLOCKED" => "WEBVIEW_NAVIGATION_BLOCKED",
                        "IPC_FRAME_BYTES" => "IPC_FRAME_BYTES",
                        "HTML_BYTES" => "HTML_BYTES",
                        "WEBVIEW_SCRIPT_ERROR" => "WEBVIEW_SCRIPT_ERROR",
                        "SUBRESOURCES_PER_DOCUMENT" => "SUBRESOURCES_PER_DOCUMENT",
                        "SANDBOX_MEMORY_BYTES" => "SANDBOX_MEMORY_BYTES",
                        _ => "WEBVIEW_CONTENT_ERROR",
                    };
                    return Err(record(
                        tier,
                        Subsystem::Engine,
                        reason,
                        "embedded document command failed",
                    ));
                }
                _ => return Err(unexpected()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_ipc::protocol::ViewDocument;
    use lumen_ipc::{read_lipc_frame, IpcMessage};

    fn png(width: u32, height: u32) -> Vec<u8> {
        encode_png(&Framebuffer {
            width,
            height,
            pixels: [200, 10, 10, 255].repeat((width * height) as usize),
        })
        .unwrap()
    }

    fn document(html: &str) -> ViewRequest {
        ViewRequest::Document(ViewDocument {
            html: html.into(),
            url: String::new(),
            referrer: String::new(),
            referrer_policy: None,
            width: 64,
            height: 64,
            assets: Vec::new(),
        })
    }

    /// Runs one request in the content process and returns what it sent.
    fn send(
        view: &mut WorkerView,
        request: ViewRequest,
        limits: &ResourceLimits,
    ) -> Result<Vec<ContentToHost>, LumenError> {
        let mut out = Vec::new();
        view.update(request, &mut out, limits)?;
        let mut reader = &out[..];
        let mut sent = Vec::new();
        while !reader.is_empty() {
            let frame = read_lipc_frame(&mut reader, limits)?;
            sent.push(ContentToHost::decode_ipc(&frame, limits)?);
        }
        Ok(sent)
    }

    /// Feeds what the content process sent to the host cache, returning the decoded frame.
    fn receive(
        images: &mut ViewImages,
        sent: Vec<ContentToHost>,
        limits: &ResourceLimits,
    ) -> (usize, Option<DisplayList>) {
        let (mut uploads, mut frame) = (0, None);
        for msg in sent {
            match msg {
                ContentToHost::ImageData { id, pixels, .. } => {
                    uploads += 1;
                    images.insert(id, pixels, limits).unwrap();
                }
                ContentToHost::ViewFrame(bytes) => {
                    frame = Some(images.decode_frame(&bytes, limits).unwrap());
                }
                _ => {}
            }
        }
        (uploads, frame)
    }

    fn drawn_images(list: &DisplayList) -> usize {
        list.items
            .iter()
            .filter(|item| matches!(item, DisplayItem::DrawImage { .. }))
            .count()
    }

    #[test]
    fn images_are_decoded_in_the_content_process_and_sent_once() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("view_images_once");
        let limits = ResourceLimits::default();
        let mut view = WorkerView::default();
        let mut images = ViewImages::default();

        // Subresources arrive one per frame and get no answer.
        for (key, bytes) in [
            ("a.png", png(2, 2)),
            ("broken.png", b"not an image".to_vec()),
        ] {
            let sent = send(
                &mut view,
                ViewRequest::Asset(key.into(), ViewAsset::Image(bytes)),
                &limits,
            )
            .unwrap();
            assert!(sent.is_empty());
        }
        // The broken image is left out with a warning; the page still loads.
        let sent = send(
            &mut view,
            document(
                "<img src='a.png' style='width:20px;height:20px'>\
                 <img src='a.png' style='width:10px;height:10px'>\
                 <img src='broken.png'>",
            ),
            &limits,
        )
        .unwrap();
        assert!(sent.iter().any(|m| matches!(
            m,
            ContentToHost::ErrorEvent { code, .. } if code == "WEBVIEW_WARNING"
        )));
        let (uploads, frame) = receive(&mut images, sent, &limits);
        assert_eq!(uploads, 1, "two draws of one image upload it once");
        let frame = frame.expect("a frame");
        assert_eq!(drawn_images(&frame), 2);
        let DisplayItem::DrawImage { rgba_pixels, .. } = frame
            .items
            .iter()
            .find(|i| matches!(i, DisplayItem::DrawImage { .. }))
            .unwrap()
        else {
            unreachable!()
        };
        assert_eq!(&rgba_pixels[..4], &[200, 10, 10, 255]);

        // A later frame refers to the pixels the host already holds.
        let sent = send(&mut view, ViewRequest::Evaluate("1".into()), &limits).unwrap();
        let (uploads, frame) = receive(&mut images, sent, &limits);
        assert_eq!(uploads, 0);
        assert_eq!(drawn_images(&frame.unwrap()), 2);
        assert_eq!(images.pixels.len(), 1);

        // Once no frame draws an image, both sides forget it.
        let sent = send(
            &mut view,
            ViewRequest::Evaluate(
                "document.querySelectorAll('img').forEach(i => i.remove())".into(),
            ),
            &limits,
        )
        .unwrap();
        let (_, frame) = receive(&mut images, sent, &limits);
        assert_eq!(drawn_images(&frame.unwrap()), 0);
        assert!(images.pixels.is_empty());
        assert!(view.host_images.is_empty());
    }

    #[test]
    fn frames_with_unknown_images_fail_and_the_host_bounds_its_cache() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("view_images_host");
        let limits = ResourceLimits::default();
        let mut list = DisplayList::new(8, 8, lumen_display::Color::WHITE);
        list.push_item(
            DisplayItem::DrawImage {
                rect: lumen_display::Rect::new(0.0, 0.0, 1.0, 1.0),
                width: 1,
                height: 1,
                rgba_pixels: SharedPixels::new(vec![1, 2, 3, 4]),
            },
            &limits,
        )
        .unwrap();
        let bytes = list.encode_binary_with_image_refs(&limits).unwrap();
        let mut images = ViewImages::default();
        assert!(images.decode_frame(&bytes, &limits).is_err());

        let small = ResourceLimits {
            max_sandbox_memory_bytes: 8,
            ..limits
        };
        images.insert(1, vec![0; 4], &small).unwrap();
        images.insert(2, vec![0; 4], &small).unwrap();
        let err = images.insert(3, vec![0; 4], &small).unwrap_err();
        assert_eq!(err.code, LimitKind::SandboxMemoryBytes.as_str());
    }

    #[test]
    fn too_many_staged_subresources_fail_the_next_document_only() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("view_staged_limit");
        let limits = ResourceLimits {
            max_subresources_per_document: 1,
            ..ResourceLimits::default()
        };
        let mut view = WorkerView::default();
        for key in ["a.css", "b.css"] {
            let asset = ViewAsset::Style("p{color:red}".into());
            assert!(
                send(&mut view, ViewRequest::Asset(key.into(), asset), &limits)
                    .unwrap()
                    .is_empty()
            );
        }
        let err = send(&mut view, document("<p>x</p>"), &limits).unwrap_err();
        assert_eq!(err.code, LimitKind::SubresourcesPerDocument.as_str());
        assert!(send(&mut view, document("<p>x</p>"), &limits).is_ok());
    }
}
