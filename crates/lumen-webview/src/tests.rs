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
        v.load_html(&"a".repeat(super::limits().max_html_bytes + 1))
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

/// Paths and `Cookie` headers of the requests a test server received.
type SeenRequests = std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>;

/// Serves a page that fetches `/data` and adds an image once it loaded, recording each
/// request's path and `Cookie` header.
fn serve_late_requests() -> (String, SeenRequests) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = std::sync::Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut lines = BufReader::new(&stream).lines();
            let Some(Ok(line)) = lines.next() else {
                continue;
            };
            let path = line
                .split_ascii_whitespace()
                .nth(1)
                .unwrap_or("")
                .to_owned();
            let mut cookie = String::new();
            for header in lines.map_while(Result::ok) {
                if header.is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("cookie") {
                        cookie = value.trim().to_owned();
                    }
                }
            }
            log.lock().unwrap().push((path.clone(), cookie.clone()));
            let (mime, extra, body) = match path.as_str() {
                "/" => (
                    "text/html",
                    "Set-Cookie: session=abc\r\n",
                    r#"<title>start</title><body style="margin:0"><script>
                    fetch('/data').then(r => r.text()).then(t => {
                        document.title = t;
                        var i = document.createElement('img');
                        i.src = '/red.svg'; i.width = 24; i.height = 24;
                        document.body.appendChild(i);
                    });
                    </script>"#
                        .to_owned(),
                ),
                "/data" => ("text/plain", "", format!("cookie:{cookie}")),
                "/red.svg" => (
                    "image/svg+xml",
                    "",
                    r#"<svg width="2" height="2"><rect width="2" height="2" fill="red"/></svg>"#
                        .to_owned(),
                ),
                _ => ("text/plain", "", String::new()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, seen)
}

#[test]
fn late_requests_go_through_the_host_with_its_cookies() {
    let _logs = ScopedThreadLogDir::new_temp("view_late_requests");
    let (url, seen) = serve_late_requests();
    let mut v = view();
    v.load_url(&url).unwrap();
    for _ in 0..20 {
        if v.title() != "start" {
            break;
        }
        v.tick(16).unwrap();
    }
    // The content process has no network: the host fetched `/data` with its own cookie jar,
    // then the image the script added.
    assert_eq!(v.title(), "cookie:session=abc");
    v.tick(16).unwrap();
    let frame = v.frame().unwrap();
    let at = (10 * frame.width as usize + 10) * 4;
    assert_eq!(&frame.pixels[at..at + 4], &[255, 0, 0, 255]);
    let paths: Vec<_> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|(p, _)| p.clone())
        .collect();
    assert_eq!(paths, ["/", "/data", "/red.svg"]);

    // With the network turned off, the page's requests are refused and nothing is sent.
    v.set_permissions("local").unwrap();
    v.evaluate(
        "fetch('/data').then(() => { document.title = 'fetched' }, () => { document.title = 'refused' }); 0",
    )
    .unwrap();
    v.tick(16).unwrap();
    assert_eq!(v.title(), "refused");
    assert_eq!(seen.lock().unwrap().len(), 3);
}

/// Serves pages with a `Referrer-Policy` header, recording each request's path and `Referer`.
fn serve_referrer_pages() -> (String, SeenRequests) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let seen = SeenRequests::default();
    let log = std::sync::Arc::clone(&seen);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().map_while(Result::ok) {
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
            let Some(line) = lines.next() else { continue };
            let path = line.split(' ').nth(1).unwrap_or("").to_owned();
            let mut referrer = String::new();
            for header in lines.take_while(|line| !line.is_empty()) {
                if let Some((name, value)) = header.split_once(':') {
                    if name.eq_ignore_ascii_case("referer") {
                        referrer = value.trim().to_owned();
                    }
                }
            }
            log.lock().unwrap().push((path.clone(), referrer));
            let link = |to: &str, more: &str| {
                format!(
                    "<style>body{{margin:0}}a{{display:block;height:50px}}</style>\
                     <a href='{to}' {more}>go</a>\
                     <script>fetch('{path}/data');\
                     fetch('{path}/open', {{ referrerPolicy: 'unsafe-url' }});</script>"
                )
            };
            let (status, extra, body) = match path.as_str() {
                "/a" => (
                    "200 OK",
                    "Referrer-Policy: no-referrer\r\n",
                    link("/moved", "referrerpolicy=unsafe-url"),
                ),
                "/moved" => (
                    "302 Found",
                    "Location: /b\r\nReferrer-Policy: origin\r\n",
                    String::new(),
                ),
                "/b" => ("200 OK", "", link("/c", "rel=noreferrer")),
                _ => ("200 OK", "", String::new()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (origin, seen)
}

#[test]
fn isolated_pages_follow_header_policies_and_know_their_referrer() {
    let _logs = ScopedThreadLogDir::new_temp("view_referrer");
    let (origin, seen) = serve_referrer_pages();
    let mut v = view();
    let referrer_of = |path: &str| {
        let seen = seen.lock().unwrap();
        let found: Vec<_> = seen.iter().filter(|(p, _)| p == path).collect();
        assert!(!found.is_empty(), "no request for {path} in {seen:?}");
        found[found.len() - 1].1.clone()
    };
    let click = |v: &mut LumenWebView| {
        v.handle_event(WindowEvent::MouseDown {
            x: 5.,
            y: 5.,
            button: MouseButton::Left,
        })
        .unwrap();
    };
    v.load_url(&format!("{origin}/a")).unwrap();
    v.tick(16).unwrap();
    assert_eq!(v.evaluate("document.referrer").unwrap(), "");
    assert_eq!(referrer_of("/a/data"), "", "the header's policy");
    assert_eq!(referrer_of("/a/open"), format!("{origin}/a"));

    click(&mut v);
    assert_eq!(v.url(), format!("{origin}/b"));
    assert_eq!(referrer_of("/moved"), format!("{origin}/a"));
    assert_eq!(
        referrer_of("/b"),
        format!("{origin}/"),
        "the redirect's policy"
    );
    let said = v.evaluate("document.referrer").unwrap();
    assert_eq!(said, format!("{origin}/"));
    v.tick(16).unwrap();
    assert_eq!(referrer_of("/b/data"), format!("{origin}/b"));

    click(&mut v);
    assert_eq!(v.url(), format!("{origin}/c"));
    assert_eq!(referrer_of("/c"), "");
    assert_eq!(v.evaluate("document.referrer").unwrap(), "");

    // History entries load again with the referrer they had.
    v.back().unwrap();
    assert_eq!(v.evaluate("document.referrer").unwrap(), said);
}
