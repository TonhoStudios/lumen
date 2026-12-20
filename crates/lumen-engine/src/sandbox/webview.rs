use super::*;
use crate::NavigatorSession;
use lumen_display::Framebuffer;
use lumen_ipc::protocol::ViewRequest;
use lumen_window::{CursorIcon, WindowEvent};

const MAX_DIAGNOSTICS: usize = 256;

#[derive(Default)]
pub(super) struct WorkerView {
    session: Option<NavigatorSession>,
    warnings: usize,
}

fn missing_document() -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Engine,
        "WEBVIEW_NO_DOCUMENT",
        "no embedded document",
    )
}

impl WorkerView {
    pub(super) fn update<W: Write>(
        &mut self,
        request: ViewRequest,
        writer: &mut W,
        limits: &ResourceLimits,
    ) -> Result<(), LumenError> {
        let mut value = String::new();
        let redraw = match request {
            ViewRequest::Document(doc) => {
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
                pointer: session.embedded_pointer(),
                info,
            },
            limits,
        )?;
        if redraw {
            write_lipc_frame(
                writer,
                &ContentToHost::FrameReady(output.display_list.clone()),
                limits,
            )?;
        }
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

impl SandboxSupervisor {
    pub fn view_info(&self) -> &lumen_ipc::protocol::ViewInfo {
        &self.view_info
    }

    /// Processes one synchronous embedded document command. A missing frame
    /// means the host can reuse its current pixels.
    pub fn update_view(
        &mut self,
        request: ViewRequest,
    ) -> Result<(Option<Framebuffer>, CursorIcon), LumenError> {
        let worker = self.active.as_ref().ok_or_else(unexpected)?;
        let limits = &self.options.limits;
        let (width, height) = match &request {
            ViewRequest::Document(doc) => (doc.width, doc.height),
            ViewRequest::Load { width, height, .. }
            | ViewRequest::Event(WindowEvent::Resize { width, height }) => (*width, *height),
            _ => (self.options.width, self.options.height),
        };
        worker.channel.send(&HostToContent::View(request))?;
        let mut cursor = None;
        // A bounded number of diagnostics, one acknowledgement and at most one frame.
        for _ in 0..MAX_DIAGNOSTICS + 2 {
            match recv_with_timeout(&worker.channel, worker.worker_pid, limits.worker_timeout_ms)? {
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
                ContentToHost::FrameReady(list) if list.width == width && list.height == height => {
                    let icon = cursor.ok_or_else(unexpected)?;
                    let frame = CpuRasterizer::new().paint(&list, limits)?;
                    self.options.width = width;
                    self.options.height = height;
                    return Ok((Some(frame), icon));
                }
                ContentToHost::ErrorEvent { tier, code, .. } if code == "WEBVIEW_WARNING" => {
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
        Err(unexpected())
    }
}
