use super::*;
#[test]
fn worker_entry() {
    initialize();
}

#[test]
fn pixels() {
    initialize();
    let mut view = LumenWebView::builder()
        .with_size(64, 48)
        .build_offscreen()
        .unwrap();
    view.load_html("<style>body{margin:0;background:#123456}</style><body> </body>")
        .unwrap();
    assert!(view.needs_redraw());
    let frame = view.frame().unwrap();
    assert_eq!(
        (frame.width, frame.height, frame.stride, frame.format),
        (64, 48, 256, PixelFormat::Rgba8)
    );
    assert_eq!(frame.pixels, [18, 52, 86, 255].repeat(64 * 48));
    assert!(!view.needs_redraw());
    view.tick(16).unwrap();
    assert!(!view.needs_redraw());
    view.resize(41, 22).unwrap();
    assert!(view.needs_redraw());
    assert_eq!(view.frame().unwrap().pixels.len(), 41 * 22 * 4);
}

use lumen_error::ScopedThreadLogDir;
use lumen_window::{HeadlessWindow, WindowConfig};

fn view() -> LumenWebView {
    initialize();
    LumenWebView::builder()
        .with_size(240, 120)
        .build_offscreen()
        .unwrap()
}

#[test]
fn host_keeps_its_window() {
    let _logs = ScopedThreadLogDir::new_temp("view_window");
    initialize();
    let mut window = HeadlessWindow::new(WindowConfig {
        width: 220,
        height: 110,
        ..Default::default()
    })
    .unwrap();
    let mut v = LumenWebView::builder().build(&window).unwrap();
    assert_eq!(v.frame().unwrap_err().code, "WEBVIEW_NO_DOCUMENT");
    v.load_html("<p>unclosed <b>text").unwrap();
    v.present(&mut window).unwrap();
    assert_eq!(window.last_framebuffer().unwrap().width, 220);
    assert!(!v.needs_redraw());
    v.handle_event(WindowEvent::CloseRequested).unwrap();
    v.close().unwrap();
    assert!(v.is_closed() && window.is_open());
    assert_eq!(v.load_html("later").unwrap_err().code, "WEBVIEW_CLOSED");
    assert_eq!(v.frame().unwrap_err().code, "WEBVIEW_CLOSED");
}

#[test]
fn rejects_invalid_sizes_and_excess_html_without_losing_frame() {
    let _logs = ScopedThreadLogDir::new_temp("view_limits");
    let mut v = view();
    v.resize(80, 50).unwrap();
    v.load_html("ok").unwrap();
    assert!(v.resize(0, 1).is_err());
    assert!(v.resize(u32::MAX, u32::MAX).is_err());
    assert_eq!(
        v.load_html(&"a".repeat(ResourceLimits::default().max_html_bytes + 1))
            .unwrap_err()
            .code,
        "HTML_BYTES"
    );
    assert_eq!(v.frame().unwrap().width, 80);
}

#[test]
fn input_and_focus() {
    let mut v = view();
    v.load_html("<style>body{margin:0}input{width:140px;height:35px}input:focus{background:red}</style><input type=text>").unwrap();
    let initial = v.frame().unwrap().pixels.to_vec();
    v.handle_event(WindowEvent::MouseDown {
        x: 12.,
        y: 12.,
        button: MouseButton::Left,
    })
    .unwrap();
    v.handle_event(WindowEvent::MouseUp {
        x: 12.,
        y: 12.,
        button: MouseButton::Left,
    })
    .unwrap();
    let focused = v.frame().unwrap().pixels.to_vec();
    assert!(initial != focused);
    v.handle_event(WindowEvent::TextInput { ch: 'A' }).unwrap();
    assert!(v.frame().unwrap().pixels != focused);
    v.handle_event(WindowEvent::KeyDown {
        key: KeyCode::Backspace,
        alt: false,
    })
    .unwrap();
    assert!(v.frame().unwrap().pixels == focused);
    v.handle_event(WindowEvent::FocusChanged { focused: false })
        .unwrap();
    assert!(v.frame().unwrap().pixels == initial);
}

#[test]
fn isolated_storage_and_timers() {
    let mut a = view();
    let mut b = view();
    assert_ne!(
        a.worker.as_ref().unwrap().worker_pid(),
        b.worker.as_ref().unwrap().worker_pid()
    );
    a.load_html("<script>localStorage.setItem('k','yes')</script>")
        .unwrap();
    let check="<body style='margin:0;background:red'><script>if(location.origin==='null' && !localStorage.getItem('k')){document.body.style.background='blue';setTimeout(function(){document.body.style.background='green'},100)}</script>";
    for v in [&mut a, &mut b] {
        v.load_html(check).unwrap();
        assert_eq!(&v.frame().unwrap().pixels[..4], &[0, 0, 255, 255]);
        v.tick(100).unwrap();
        assert_eq!(&v.frame().unwrap().pixels[..4], &[0, 128, 0, 255]);
    }
    a.close().unwrap();
    assert!(b.frame().is_ok());
}

#[test]
fn block_external_links() {
    let logs = ScopedThreadLogDir::new_temp("view_navigation");
    let mut v = view();
    for url in ["https://example.invalid/", "file:///missing"] {
        v.load_html(&format!("<style>body{{margin:0}}a{{display:block;width:200px;height:60px}}</style><a href='{url}'>Link</a>")).unwrap();
        v.handle_event(WindowEvent::MouseMove { x: 5., y: 5. })
            .unwrap();
        assert_eq!(v.cursor(), CursorIcon::Pointer);
        let e = v
            .handle_event(WindowEvent::MouseDown {
                x: 5.,
                y: 5.,
                button: MouseButton::Left,
            })
            .unwrap_err();
        assert_eq!(e.code, "WEBVIEW_NAVIGATION_BLOCKED");
        assert!(v.frame().is_ok());
    }
    let log = std::fs::read_to_string(logs.path().join("high.jsonl")).unwrap();
    assert!(log.contains("WEBVIEW_NAVIGATION_BLOCKED"));
    assert!(!log.contains("example.invalid") && !log.contains("file:///missing"));
}

#[test]
fn example_click_changes_message() {
    let mut v = view();
    v.resize(800, 480).unwrap();
    v.load_html(include_str!("../examples/demo.html")).unwrap();
    let before = v.frame().unwrap().pixels.to_vec();
    for event in [
        WindowEvent::MouseDown {
            x: 342.,
            y: 300.,
            button: MouseButton::Left,
        },
        WindowEvent::MouseUp {
            x: 342.,
            y: 300.,
            button: MouseButton::Left,
        },
    ] {
        v.handle_event(event).unwrap();
    }
    let message = 330 * 800 * 4..364 * 800 * 4;
    assert!(v.frame().unwrap().pixels[message.clone()] != before[message]);
}

#[test]
fn lost_session_fails_closed() {
    let _logs = ScopedThreadLogDir::new_temp("view_crash");
    let mut v = view();
    v.load_html("<h1>page</h1>").unwrap();
    v.worker.as_mut().unwrap().simulate_worker_crash().unwrap();
    assert!(v.tick(16).is_err());
    assert!(v.is_closed());
}

#[test]
fn scroll_changes_pixels() {
    let mut v = view();
    v.load_html("<style>body{margin:0}div{height:150px;background:blue}</style><div></div><div style='background:red'></div>").unwrap();
    assert_eq!(&v.frame().unwrap().pixels[..4], &[0, 0, 255, 255]);
    v.handle_event(WindowEvent::Scroll {
        delta_x: 0.,
        delta_y: 170.,
    })
    .unwrap();
    assert_eq!(&v.frame().unwrap().pixels[..4], &[255, 0, 0, 255]);
}

#[test]
fn scripts_permissions_and_isolated_profiles() {
    let _logs = ScopedThreadLogDir::new_temp("view_profiles");
    let mut v = view();
    v.load_html("<title>One</title>").unwrap();
    assert_eq!(v.title(), "One");
    assert_eq!(v.evaluate("1+2").unwrap(), "3");
    assert!(v.allow_messages("https://example.invalid").is_err());
    v.set_permissions("inline").unwrap();
    assert_eq!(
        v.load_url("https://example.invalid").unwrap_err().code,
        "WEBVIEW_NETWORK_DENIED"
    );
    assert_eq!(
        v.load_file("blocked.html").unwrap_err().code,
        "WEBVIEW_FILE_DENIED"
    );
    assert!(v.select_profile("../outside").is_err());
    v.select_profile("isolated").unwrap();
    assert_eq!(v.title(), "");
    assert!(!v.can_go_back());
    assert!(v.send_message("test").is_err());
}

#[test]
fn cancelled_navigation_preserves_page() {
    let _logs = ScopedThreadLogDir::new_temp("view_cancel");
    let mut v = view();
    v.load_html("<title>Before</title>").unwrap();
    let token = CancellationToken::new();
    token.cancel();
    assert!(v
        .load_url_with_cancel("http://127.0.0.1:1/", &token)
        .is_err());
    assert_eq!(v.title(), "Before");
}
