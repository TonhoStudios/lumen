use crate::{invalid, number};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_webview::{CancellationToken, LumenWebView, MouseButton, WindowBackend, WindowEvent};
use lumen_window::{NativeWindow, Placement, WindowConfig};
use std::collections::VecDeque;
use std::time::Instant;

pub struct Host {
    view: LumenWebView,
    placement: Option<Placement>,
    window: Option<NativeWindow>,
    size: (u32, u32),
    last: Instant,
    loaded: bool,
    permissions: String,
    recoveries: u8,
    events: VecDeque<String>,
    title: String,
    address: String,
}

impl Host {
    pub fn new(size: (u32, u32)) -> Result<Self, LumenError> {
        let exe = std::env::current_exe().map_err(|_| {
            record(
                ErrorTier::Critical,
                Subsystem::Engine,
                "RUNTIME_LOCATION",
                "runtime path unavailable",
            )
        })?;
        let path = exe.with_file_name(if cfg!(windows) {
            "LumenContent.exe"
        } else {
            "lumen-content"
        });
        #[cfg(target_os = "linux")]
        let path = if !path.exists() && exe.file_name().is_some_and(|s| s == "LumenRuntime") {
            exe.with_file_name("LumenContent")
        } else {
            path
        };
        let view = LumenWebView::builder()
            .with_size(size.0, size.1)
            .with_content_executable(path)
            .build_offscreen()?;
        Ok(Self {
            view,
            placement: None,
            window: None,
            size,
            last: Instant::now(),
            loaded: false,
            permissions: "all".into(),
            recoveries: 0,
            events: VecDeque::new(),
            title: String::new(),
            address: String::new(),
        })
    }
    pub fn notify(&mut self, event: String) {
        if self.events.len() >= 128 {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }
    pub fn show(&mut self, placement: Placement) -> Result<(), LumenError> {
        let mut window = NativeWindow::open_at(
            WindowConfig {
                title: self.view.title().into(),
                width: self.size.0,
                height: self.size.1,
                ..Default::default()
            },
            placement,
        )?;
        if self.loaded {
            self.view.present(&mut window)?;
        }
        self.placement = Some(placement);
        self.window = Some(window);
        self.last = Instant::now();
        Ok(())
    }
    pub fn worker_lost(&self) -> bool {
        self.view.is_closed()
    }
    pub fn recover(&mut self) -> Result<(), LumenError> {
        if self.view.is_closed() {
            if self.recoveries >= 3 {
                return Err(record(
                    ErrorTier::High,
                    Subsystem::Engine,
                    "RECOVERY_LIMIT",
                    "worker recovery budget exhausted",
                ));
            }
            self.recoveries += 1;
            let mut fresh = Self::new(self.size)?.view;
            fresh.set_permissions(&self.permissions)?;
            self.view = fresh;
            self.loaded = false;
            self.title.clear();
            self.address.clear();
            self.notify("recovered".into());
        }
        Ok(())
    }
    pub fn visible(&self) -> bool {
        self.window.is_some()
    }
    pub fn pump(&mut self) -> Result<bool, LumenError> {
        if let Some(window) = &mut self.window {
            for event in window.poll_events()? {
                match event {
                    WindowEvent::CloseRequested => return Ok(false),
                    WindowEvent::Resize { width, height } => {
                        if width == 0 || height == 0 {
                            continue;
                        }
                        self.view.resize(width, height)?;
                        self.size = (width, height);
                    }
                    _ if self.loaded => {
                        if let Err(err) = self.view.handle_event(event) {
                            if self.view.is_closed() {
                                return Err(err);
                            }
                        }
                    }
                    _ => {}
                }
            }
            if !window.is_open() {
                return Ok(false);
            }
            if self.loaded {
                let ms = self.last.elapsed().as_millis() as u64;
                if ms >= 16 {
                    self.last = Instant::now();
                    self.view.tick(ms)?;
                }
                if self.view.needs_redraw() {
                    self.view.present(window)?;
                }
                if self.title != self.view.title() {
                    window.set_title(self.view.title())?;
                }
            }
        }
        if self.title != self.view.title() {
            self.title = self.view.title().into();
            self.notify(format!("title {}", self.title));
        }
        if self.address != self.view.url() {
            self.address = self.view.url().into();
            self.notify(format!("url {}", self.address));
        }
        Ok(true)
    }
    pub fn execute(
        &mut self,
        op: &str,
        arg: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, LumenError> {
        let mut fields = arg.split_ascii_whitespace();
        let navigation = matches!(op, "html" | "file" | "url" | "reload" | "back" | "forward");
        if navigation {
            self.notify("loading".into());
        }
        match op {
            "version" => return Ok(concat!("1 ", env!("CARGO_PKG_VERSION")).as_bytes().to_vec()),
            "html" => self.view.load_html(arg)?,
            "file" => self.view.load_file(arg)?,
            "url" => self.view.load_url_with_cancel(arg, cancel)?,
            "back" | "forward" if !self.loaded => return Err(invalid()),
            "back" => self.view.back()?,
            "forward" => self.view.forward()?,
            "reload" => self.view.reload()?,
            "history" => {
                return Ok(
                    format!("{} {}", self.view.can_go_back(), self.view.can_go_forward())
                        .into_bytes(),
                )
            }
            "address" => return Ok(self.view.url().as_bytes().to_vec()),
            "title" => return Ok(self.view.title().as_bytes().to_vec()),
            "event" => return Ok(self.events.pop_front().unwrap_or_default().into_bytes()),
            "eval" => return Ok(self.view.evaluate(arg)?.into_bytes()),
            "allow" => self.view.allow_messages(arg)?,
            "send" => self.view.send_message(arg)?,
            "receive" => return Ok(self.view.receive_message()?.into_bytes()),
            "clear-cookies" => self.view.clear_cookies(),
            "profile" => {
                self.view.select_profile(arg)?;
                self.loaded = true;
            }
            "clear-storage" => {
                self.view.clear_storage()?;
                self.loaded = true;
            }
            "permissions" => {
                self.view.set_permissions(arg)?;
                self.permissions = arg.into();
            }
            "key" => {
                use lumen_webview::KeyCode::*;
                let key = match arg {
                    "Tab" => Tab,
                    "Enter" => Enter,
                    "Backspace" => Backspace,
                    "Escape" => Escape,
                    "Space" => Space,
                    "Left" => Left,
                    "Right" => Right,
                    "Up" => Up,
                    "Down" => Down,
                    "Home" => Home,
                    "End" => End,
                    "PageUp" => PageUp,
                    "PageDown" => PageDown,
                    "Delete" => Delete,
                    _ => return Err(invalid()),
                };
                self.view
                    .handle_event(WindowEvent::KeyDown { key, alt: false })?;
            }
            "tick" => self.view.tick(number(fields.next())?)?,
            "resize" => {
                let size = (number(fields.next())?, number(fields.next())?);
                self.view.resize(size.0, size.1)?;
                self.size = size;
                if let Some(placement) = self.placement {
                    self.show(placement)?;
                }
            }
            "click" | "hover" | "scroll" => {
                let x: f32 = number(fields.next())?;
                let y: f32 = number(fields.next())?;
                if !x.is_finite() || !y.is_finite() {
                    return Err(invalid());
                }
                match op {
                    "click" => {
                        self.view.handle_event(WindowEvent::MouseDown {
                            x,
                            y,
                            button: MouseButton::Left,
                        })?;
                        self.view.handle_event(WindowEvent::MouseUp {
                            x,
                            y,
                            button: MouseButton::Left,
                        })?;
                    }
                    "hover" => self.view.handle_event(WindowEvent::MouseMove { x, y })?,
                    _ => self.view.handle_event(WindowEvent::Scroll {
                        delta_x: x,
                        delta_y: y,
                    })?,
                }
            }
            "text" => {
                if arg.len() > 1024 {
                    return Err(invalid());
                }
                for ch in arg.chars() {
                    self.view.handle_event(WindowEvent::TextInput { ch })?;
                }
            }
            "focus" => self.view.handle_event(WindowEvent::FocusChanged {
                focused: number(fields.next())?,
            })?,
            "frame" | "png" => {
                let frame = self.view.frame()?;
                if op == "png" {
                    return lumen_raster_cpu::encode_png(&lumen_display::Framebuffer {
                        width: frame.width,
                        height: frame.height,
                        pixels: frame.pixels.to_vec(),
                    });
                }
                let mut data = Vec::with_capacity(frame.pixels.len() + 8);
                data.extend(frame.width.to_le_bytes());
                data.extend(frame.height.to_le_bytes());
                data.extend_from_slice(frame.pixels);
                return Ok(data);
            }
            "show" => self.show(Placement::default())?,
            "attach" => {
                let parent = number(fields.next())?;
                if parent == 0 {
                    return Err(invalid());
                }
                self.show(Placement {
                    parent,
                    x: number(fields.next())?,
                    y: number(fields.next())?,
                    frameless: false,
                })?
            }
            "close" => self.view.close()?,
            "stop" => {}
            _ => return Err(invalid()),
        }
        if navigation {
            self.loaded = true;
            self.notify("loaded".into());
        }
        Ok(Vec::new())
    }
}
