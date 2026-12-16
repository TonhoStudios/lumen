use lumen_webview::{initialize, KeyCode, LumenError, LumenWebView, WindowBackend, WindowEvent};
use lumen_window::{NativeWindow, WindowConfig};
use std::time::{Duration, Instant};

fn main() -> Result<(), LumenError> {
    initialize();
    let mut window = NativeWindow::open(WindowConfig {
        title: "Lumen WebView | Esc closes the view, Enter reopens it".into(),
        ..WindowConfig::default()
    })?;
    let mut view = LumenWebView::builder().build(&window)?;
    view.load_html(include_str!("demo.html"))?;
    let smoke = std::env::args().any(|arg| arg == "--smoke-test");
    let mut last = Instant::now();
    while window.is_open() {
        for event in window.poll_events()? {
            match event {
                WindowEvent::CloseRequested => return view.close(),
                WindowEvent::KeyDown {
                    key: KeyCode::Escape,
                    ..
                } => {
                    view.close()?;
                    let (w, h) = window.size();
                    if w > 0 && h > 0 {
                        let blank = lumen_display::Framebuffer::new_rgba8(
                            w,
                            h,
                            lumen_display::Color {
                                r: 16,
                                g: 24,
                                b: 42,
                                a: 255,
                            },
                            &lumen_limits::ResourceLimits::default(),
                        )?;
                        window.present(&blank)?;
                    }
                }
                WindowEvent::KeyDown {
                    key: KeyCode::Enter,
                    ..
                } if view.is_closed() => {
                    view = LumenWebView::builder().build(&window)?;
                    view.load_html(include_str!("demo.html"))?;
                }
                WindowEvent::Resize { width: 0, .. } | WindowEvent::Resize { height: 0, .. } => {}
                _ if !view.is_closed() => view.handle_event(event)?,
                _ => {}
            }
        }
        let now = Instant::now();
        if !view.is_closed() && window.is_open() {
            view.tick(now.duration_since(last).as_millis() as u64)?;
            if view.needs_redraw() {
                view.present(&mut window)?;
                if smoke {
                    view.close()?;
                    assert!(window.is_open());
                    return Ok(());
                }
            }
        }
        last = now;
        std::thread::sleep(Duration::from_millis(16));
    }
    view.close()
}
