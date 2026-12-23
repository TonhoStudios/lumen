#![deny(unsafe_code)]

//! Cross-platform native window backend (Win32 FFI / safe X11 / headless) for Lumen.
//!
//! All `unsafe` code in this crate is strictly isolated
//! inside `#[cfg(target_os = "windows")] mod win32;`. The crate root denies `unsafe_code`, while
//! `headless`, `system_memory`, `x11_proto`, and `x11` enforce `#![forbid(unsafe_code)]`.

pub mod headless;
mod process_memory;
mod system_memory;
mod x11_proto;

#[cfg(target_os = "linux")]
mod x11;

#[cfg(target_os = "windows")]
mod win32;

use lumen_display::Framebuffer;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;

pub use headless::HeadlessWindow;
pub use process_memory::{private_memory_bytes, ChildMemoryLimit};
pub use system_memory::{peak_memory_bytes, physical_memory_bytes};

/// Configuration used when opening a [`HeadlessWindow`] or [`NativeWindow`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowConfig {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub limits: ResourceLimits,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: String::from("Lumen"),
            width: 800,
            height: 600,
            limits: ResourceLimits::default(),
        }
    }
}

/// Cursor shapes exposed across window backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorIcon {
    Default,
    Pointer,
}

/// Mouse buttons reported by [`WindowEvent::MouseDown`] and [`WindowEvent::MouseUp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

/// Navigation and control keys reported by [`WindowEvent::KeyDown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Backspace,
    Delete,
    Escape,
    Tab,
    Enter,
    Space,
}

/// Input and lifecycle events emitted by a [`WindowBackend`].
///
/// Scroll convention: positive `delta_y` scrolls downward (increases `scroll_y`);
/// negative `delta_y` scrolls upward. Positive `delta_x` scrolls rightward.
#[derive(Debug, Clone, PartialEq)]
pub enum WindowEvent {
    Resize {
        width: u32,
        height: u32,
    },
    Scroll {
        delta_x: f32,
        delta_y: f32,
    },
    MouseMove {
        x: f32,
        y: f32,
    },
    MouseDown {
        x: f32,
        y: f32,
        button: MouseButton,
    },
    MouseUp {
        x: f32,
        y: f32,
        button: MouseButton,
    },
    KeyDown {
        key: KeyCode,
        alt: bool,
    },
    ModifiedKeyDown {
        key: KeyCode,
        shift: bool,
        control: bool,
    },
    TextInput {
        ch: char,
    },
    FocusChanged {
        focused: bool,
    },
    NavigateBack,
    NavigateForward,
    CloseRequested,
}

/// Common window surface and event-loop contract implemented by native and headless backends.
pub trait WindowBackend {
    fn poll_events(&mut self) -> Result<Vec<WindowEvent>, LumenError>;
    fn present(&mut self, fb: &Framebuffer) -> Result<(), LumenError>;
    fn set_cursor(&mut self, cursor: CursorIcon) -> Result<(), LumenError>;
    fn set_title(&mut self, title: &str) -> Result<(), LumenError>;
    fn size(&self) -> (u32, u32);
    fn is_open(&self) -> bool;
}

/// Native OS window backend (`Win32Window` on Windows, safe `X11Window` on Linux).
pub struct NativeWindow {
    #[cfg(target_os = "windows")]
    inner: win32::Win32Window,
    #[cfg(target_os = "linux")]
    inner: x11::X11Window,
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    _unsupported: (),
}

/// Parent window handle (HWND or XID) and client-area position in physical pixels.
#[derive(Clone, Copy, Default)]
pub struct Placement {
    pub parent: usize,
    pub x: i16,
    pub y: i16,
    pub frameless: bool,
}

impl NativeWindow {
    /// Opens a native OS window with the requested dimensions, title, and resource limits.
    ///
    /// Records an [`ErrorTier::Critical`] diagnostic under [`Subsystem::Window`] if dimensions
    /// are invalid, no display server is reachable, or native window creation fails.
    pub fn open(config: WindowConfig) -> Result<Self, LumenError> {
        Self::open_at(config, Placement::default())
    }
    pub fn open_at(config: WindowConfig, placement: Placement) -> Result<Self, LumenError> {
        if config.width == 0 || config.height == 0 {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "INVALID_WINDOW_DIMENSIONS",
                format!(
                    "window dimensions must be non-zero, got {}x{}",
                    config.width, config.height
                ),
            ));
        }

        if let Err(violation) = config
            .limits
            .validate_framebuffer_dimensions(config.width, config.height)
        {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                violation.kind.as_str(),
                violation.to_string(),
            ));
        }

        #[cfg(target_os = "windows")]
        {
            let inner = win32::Win32Window::open(config, placement)?;
            Ok(Self { inner })
        }

        #[cfg(target_os = "linux")]
        {
            let inner = x11::X11Window::open(config, placement)?;
            Ok(Self { inner })
        }

        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            let _ = config;
            Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "UNSUPPORTED_WINDOW_PLATFORM",
                "native windowing is only implemented for Windows and Linux X11",
            ))
        }
    }
}

impl WindowBackend for NativeWindow {
    fn poll_events(&mut self) -> Result<Vec<WindowEvent>, LumenError> {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            self.inner.poll_events()
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "UNSUPPORTED_WINDOW_PLATFORM",
                "native windowing is unsupported on this platform",
            ))
        }
    }

    fn present(&mut self, fb: &Framebuffer) -> Result<(), LumenError> {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            self.inner.present(fb)
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            let _ = fb;
            Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "UNSUPPORTED_WINDOW_PLATFORM",
                "native windowing is unsupported on this platform",
            ))
        }
    }

    fn set_cursor(&mut self, cursor: CursorIcon) -> Result<(), LumenError> {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            self.inner.set_cursor(cursor)
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            let _ = cursor;
            Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "UNSUPPORTED_WINDOW_PLATFORM",
                "native windowing is unsupported on this platform",
            ))
        }
    }

    fn set_title(&mut self, title: &str) -> Result<(), LumenError> {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            self.inner.set_title(title)
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            let _ = title;
            Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "UNSUPPORTED_WINDOW_PLATFORM",
                "native windowing is unsupported on this platform",
            ))
        }
    }

    fn size(&self) -> (u32, u32) {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            self.inner.size()
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            (0, 0)
        }
    }

    fn is_open(&self) -> bool {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            self.inner.is_open()
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            false
        }
    }
}

pub(crate) fn validate_framebuffer(
    fb: &Framebuffer,
    limits: &ResourceLimits,
) -> Result<usize, LumenError> {
    let expected_bytes = limits
        .validate_framebuffer_dimensions(fb.width, fb.height)
        .map_err(|violation| {
            record(
                ErrorTier::Medium,
                Subsystem::Window,
                violation.kind.as_str(),
                violation.to_string(),
            )
        })?;

    if fb.pixels.len() != expected_bytes {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Window,
            "INVALID_FRAMEBUFFER_LENGTH",
            format!(
                "framebuffer byte length mismatch for {}x{} RGBA8: expected {}, got {}",
                fb.width,
                fb.height,
                expected_bytes,
                fb.pixels.len()
            ),
        ));
    }

    Ok(expected_bytes)
}

pub(crate) fn write_rgba_as_bgra(src_rgba: &[u8], dst_bgra: &mut [u8], zero_alpha: bool) {
    for (src, dst) in src_rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst_bgra.as_chunks_mut::<4>().0.iter_mut())
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = if zero_alpha { 0 } else { src[3] };
    }
}

#[cfg(test)]
mod tests {
    use lumen_display::Color;
    use lumen_error::ScopedThreadLogDir;

    use super::*;

    #[test]
    fn window_config_defaults_match_contract() {
        let cfg = WindowConfig::default();
        assert_eq!(cfg.title, "Lumen");
        assert_eq!(cfg.width, 800);
        assert_eq!(cfg.height, 600);
        assert_eq!(cfg.limits, ResourceLimits::default());
    }

    #[test]
    fn headless_window_validates_initial_dimensions_against_limits() {
        let scope = ScopedThreadLogDir::new_temp("win_headless_limits");
        let limits = ResourceLimits::strict_for_tests();

        let err = HeadlessWindow::new(WindowConfig {
            title: "TooWide".to_string(),
            width: limits.max_framebuffer_width + 1,
            height: 100,
            limits,
        })
        .unwrap_err();
        assert_eq!(err.tier, ErrorTier::Medium);
        assert_eq!(err.subsystem, Subsystem::Window);

        let log = std::fs::read_to_string(scope.path().join("medium.jsonl")).unwrap();
        assert!(log.contains("FRAMEBUFFER_WIDTH"));
    }

    #[test]
    fn headless_window_handles_events_present_cursor_title_and_close() {
        let _scope = ScopedThreadLogDir::new_temp("win_headless_lifecycle");
        let limits = ResourceLimits::strict_for_tests();
        let mut win = HeadlessWindow::new(WindowConfig {
            title: "Initial".to_string(),
            width: 320,
            height: 240,
            limits,
        })
        .unwrap();

        assert!(win.is_open());
        assert_eq!(win.size(), (320, 240));
        assert_eq!(win.title(), "Initial");
        assert_eq!(win.current_cursor(), CursorIcon::Default);
        assert_eq!(win.present_count(), 0);
        assert!(win.last_framebuffer().is_none());

        win.push_event(WindowEvent::MouseMove { x: 12.0, y: 34.0 });
        win.push_events([
            WindowEvent::Resize {
                width: 640,
                height: 480,
            },
            WindowEvent::Scroll {
                delta_x: 0.0,
                delta_y: 40.0,
            },
        ]);

        let events = win.poll_events().unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(win.size(), (640, 480));
        assert!(win.poll_events().unwrap().is_empty());

        win.set_cursor(CursorIcon::Pointer).unwrap();
        assert_eq!(win.current_cursor(), CursorIcon::Pointer);

        win.set_title("Updated Title").unwrap();
        assert_eq!(win.title(), "Updated Title");

        let fb = Framebuffer::new_rgba8(8, 8, Color::rgba(10, 20, 30, 255), &limits).unwrap();
        win.present(&fb).unwrap();
        assert_eq!(win.present_count(), 1);
        assert_eq!(win.last_framebuffer(), Some(&fb));

        win.close();
        assert!(!win.is_open());
    }

    #[test]
    fn headless_window_present_rejects_mismatched_and_oversized_framebuffers() {
        let scope = ScopedThreadLogDir::new_temp("win_headless_bad_fb");
        let limits = ResourceLimits::strict_for_tests();
        let mut win = HeadlessWindow::new(WindowConfig {
            limits,
            ..WindowConfig::default()
        })
        .unwrap();

        let corrupt = Framebuffer {
            width: 4,
            height: 4,
            pixels: vec![0; 12],
        };
        let err = win.present(&corrupt).unwrap_err();
        assert_eq!(err.code, "INVALID_FRAMEBUFFER_LENGTH");
        assert_eq!(err.tier, ErrorTier::Medium);

        let oversized = Framebuffer {
            width: limits.max_framebuffer_width + 1,
            height: 1,
            pixels: vec![0; ((limits.max_framebuffer_width + 1) * 4) as usize],
        };
        let err2 = win.present(&oversized).unwrap_err();
        assert_eq!(err2.tier, ErrorTier::Medium);
        assert_eq!(win.present_count(), 0);

        let log = std::fs::read_to_string(scope.path().join("medium.jsonl")).unwrap();
        assert!(log.contains("INVALID_FRAMEBUFFER_LENGTH"));
    }

    #[test]
    fn native_window_open_rejects_invalid_dimensions_with_critical_log() {
        let scope = ScopedThreadLogDir::new_temp("win_native_invalid");
        let limits = ResourceLimits::strict_for_tests();

        let zero_err = NativeWindow::open(WindowConfig {
            title: "Zero".to_string(),
            width: 0,
            height: 600,
            limits,
        })
        .err()
        .expect("zero width must fail");
        assert_eq!(zero_err.tier, ErrorTier::Critical);
        assert_eq!(zero_err.subsystem, Subsystem::Window);

        let over_err = NativeWindow::open(WindowConfig {
            title: "TooBig".to_string(),
            width: limits.max_framebuffer_width + 10,
            height: 200,
            limits,
        })
        .err()
        .expect("oversized width must fail");
        assert_eq!(over_err.tier, ErrorTier::Critical);
        assert_eq!(over_err.subsystem, Subsystem::Window);

        let critical_log = std::fs::read_to_string(scope.path().join("critical.jsonl")).unwrap();
        assert!(critical_log.contains("INVALID_WINDOW_DIMENSIONS"));
        assert!(critical_log.contains("FRAMEBUFFER_WIDTH"));
    }

    #[test]
    fn rgba_to_bgra_conversion_preserves_and_zeros_alpha() {
        let src = [10, 20, 30, 200, 1, 2, 3, 255];
        let mut bgra = [0u8; 8];
        write_rgba_as_bgra(&src, &mut bgra, false);
        assert_eq!(bgra, [30, 20, 10, 200, 3, 2, 1, 255]);

        let mut bgrx = [0u8; 8];
        write_rgba_as_bgra(&src, &mut bgrx, true);
        assert_eq!(bgrx, [30, 20, 10, 0, 3, 2, 1, 0]);
    }
}
