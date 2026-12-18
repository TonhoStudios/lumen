//! Image references added after the initial resource scan.
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use lumen_engine::{render_html_to_png, NavigatorSession, RenderOptions, RenderOutput};
use lumen_error::ScopedThreadLogDir;

fn options() -> RenderOptions {
    RenderOptions {
        width: 64,
        height: 40,
        ..RenderOptions::default()
    }
}

fn pixel(out: &RenderOutput) -> &[u8] {
    let start = (10 * out.framebuffer.width as usize + 10) * 4;
    &out.framebuffer.pixels[start..start + 4]
}

const RED: &str = "data:image/svg+xml,%3Csvg%20width='2'%20height='2'%3E%3Crect%20width='2'%20height='2'%20fill='red'/%3E%3C/svg%3E";

#[test]
fn script_injected_image_is_ready_for_first_paint_and_live_updates() {
    let _logs = ScopedThreadLogDir::new_temp("script_image");
    let html = "<body style='margin:0'><img id='icon' width='24' height='24'>";
    let script = format!(r#"document.getElementById('icon').setAttribute('src',"{RED}");"#);
    let out = render_html_to_png(&format!("{html}<script>{script}</script>"), &options()).unwrap();
    assert_eq!(pixel(&out), &[255, 0, 0, 255]);
    let mut session = NavigatorSession::new(options());
    session
        .load_html_with_images(html, Default::default())
        .unwrap();
    session.eval_script(&script).unwrap();
    assert_eq!(pixel(session.last_output().unwrap()), &[255, 0, 0, 255]);
    session.eval_script(&script.replace("red", "blue")).unwrap();
    assert_eq!(pixel(session.last_output().unwrap()), &[0, 0, 255, 255]);
}

#[test]
fn media_change_loads_a_background_once_and_preserves_it_in_history() {
    let _logs = ScopedThreadLogDir::new_temp("responsive_images");
    let mut opts = options();
    opts.limits.max_subresources_per_document = 1;
    let mut session = NavigatorSession::new(opts);
    let html = format!(
        r#"<style>body{{margin:0;background:white}}div{{height:24px}}
        @media (min-width: 80px) {{ div {{background-image:url("{RED}")}} }}
        </style><div></div>"#
    );
    let out = session
        .load_html_with_images(&html, Default::default())
        .unwrap();
    assert_eq!(pixel(out), &[255; 4]);
    assert_eq!(pixel(session.resize(96, 40).unwrap()), &[255, 0, 0, 255]);
    session
        .load_html_with_images("<div></div>", Default::default())
        .unwrap();
    assert!(session.back().unwrap());
    let restored = session.last_output().unwrap();
    assert_eq!(pixel(restored), &[255, 0, 0, 255]);
    assert!(restored.warnings.is_empty());
}

#[test]
fn failed_images_are_not_retried_and_session_budgets_survive_resize() {
    let _logs = ScopedThreadLogDir::new_temp("image_budget");
    let mut opts = options();
    opts.limits.max_subresources_per_document = 1;
    let mut session = NavigatorSession::new(opts);
    session
        .load_html_with_images(
            "<img id='i' src='data:image/png;base64,!!!'>",
            Default::default(),
        )
        .unwrap();
    let out = session.resize(72, 48).unwrap();
    assert_eq!(
        out.warnings
            .iter()
            .filter(|w| w.code == "DATA_URL_INVALID")
            .count(),
        1
    );
    assert!(!out
        .warnings
        .iter()
        .any(|w| w.code == "SUBRESOURCES_PER_DOCUMENT"));
    session
        .eval_script(&format!(
            r#"document.getElementById('i').setAttribute('src',"{RED}");"#
        ))
        .unwrap();
    assert!(session
        .last_output()
        .unwrap()
        .warnings
        .iter()
        .any(|w| w.code == "SUBRESOURCES_PER_DOCUMENT"));
}

#[test]
fn network_styles_and_no_content_probes_share_the_page_budget() {
    let _logs = ScopedThreadLogDir::new_temp("live_css");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut paths = Vec::new();
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut lines = BufReader::new(&stream).lines();
            let line = lines.next().unwrap().unwrap();
            let path = line.split_ascii_whitespace().nth(1).unwrap();
            for header in lines {
                if header.unwrap().is_empty() {
                    break;
                }
            }
            let (status, mime, body) = match path {
                "/" => (
                    "200 OK",
                    "text/html",
                    r#"<body style="margin:0"><div id="box"></div><img src="/probe"><script>document.getElementById('box').setAttribute('style','width:24px;height:24px;background-image:url(/red.svg)');</script>"#,
                ),
                "/probe" => ("204 No Content", "image/png", ""),
                "/red.svg" => (
                    "200 OK",
                    "image/svg+xml",
                    r#"<svg width="2" height="2"><rect width="2" height="2" fill="red"/></svg>"#,
                ),
                _ => panic!("unexpected request"),
            };
            paths.push(path.to_owned());
            write!(stream,"HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
        paths
    });
    let mut opts = options();
    opts.limits.max_subresources_per_document = 2;
    let mut session = NavigatorSession::new(opts);
    let out = session.load_url(&url).unwrap();
    assert_eq!(pixel(out), &[255, 0, 0, 255]);
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    assert_eq!(server.join().unwrap(), ["/", "/probe", "/red.svg"]);
    assert!(session.resize(72, 48).unwrap().warnings.is_empty());
}
