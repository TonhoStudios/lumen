//! `<link rel="stylesheet">` elements that scripts insert, as bundles load the CSS of a chunk.
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use lumen_engine::{NavigatorSession, RenderOptions, RenderOutput};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;

fn pixel(out: &RenderOutput, x: usize, y: usize) -> &[u8] {
    let start = (y * out.framebuffer.width as usize + x) * 4;
    &out.framebuffer.pixels[start..start + 4]
}

#[test]
fn inserted_stylesheets_load_style_the_page_and_fire_their_events() {
    let _logs = ScopedThreadLogDir::new_temp("inserted_stylesheets");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/app/", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut paths = Vec::new();
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut lines = BufReader::new(&stream).lines();
            let line = lines.next().unwrap().unwrap();
            let path = line.split_ascii_whitespace().nth(1).unwrap().to_owned();
            for header in lines {
                if header.unwrap().is_empty() {
                    break;
                }
            }
            let (status, mime, body) = match path.as_str() {
                "/app/" => (
                    "200 OK",
                    "text/html",
                    r#"<body style="margin:0"><script>
                      var events = [];
                      function add(href) {
                        var link = document.createElement('link');
                        link.rel = 'stylesheet';
                        link.href = href;
                        link.onload = function () {
                          events.push('load ' + href);
                          if (href === 'chunk.css') {
                            var box = document.createElement('div');
                            box.className = 'box';
                            document.body.appendChild(box);
                          }
                        };
                        link.onerror = function () { events.push('error ' + href); };
                        document.head.appendChild(link);
                      }
                      add('chunk.css');
                      add('/missing.css');
                    </script>"#,
                ),
                // The image is relative to the sheet, not to the page.
                "/app/chunk.css" => (
                    "200 OK",
                    "text/css",
                    ".box{width:20px;height:20px;background:url(img/red.svg)}",
                ),
                "/app/img/red.svg" => (
                    "200 OK",
                    "image/svg+xml",
                    r#"<svg width="2" height="2"><rect width="2" height="2" fill="red"/></svg>"#,
                ),
                "/missing.css" => ("404 Not Found", "text/css", ""),
                _ => panic!("unexpected request {path}"),
            };
            paths.push(path);
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        paths
    });
    let mut session = NavigatorSession::new(RenderOptions {
        width: 64,
        height: 40,
        ..RenderOptions::default()
    });
    session.load_url(&url).unwrap();
    session.settle_timers(32, 16).unwrap();
    let out = session.last_output().unwrap();
    assert_eq!(pixel(out, 10, 10), &[255, 0, 0, 255]);
    assert_eq!(pixel(out, 30, 10), &[255, 255, 255, 255]);
    let events = match session.eval_script("events.join()").unwrap() {
        ScriptValue::String(text) => text.to_string(),
        other => format!("{other:?}"),
    };
    assert_eq!(events, "load chunk.css,error /missing.css");
    let mut paths = server.join().unwrap();
    paths.sort();
    assert_eq!(
        paths,
        [
            "/app/",
            "/app/chunk.css",
            "/app/img/red.svg",
            "/missing.css"
        ]
    );
}

#[test]
fn inserted_stylesheets_style_a_one_shot_render() {
    let _logs = ScopedThreadLogDir::new_temp("inserted_stylesheets_one_shot");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut lines = BufReader::new(&stream).lines();
            let line = lines.next().unwrap().unwrap();
            let path = line.split_ascii_whitespace().nth(1).unwrap().to_owned();
            for header in lines {
                if header.unwrap().is_empty() {
                    break;
                }
            }
            let (mime, body) = match path.as_str() {
                "/" => (
                    "text/html",
                    r#"<body style="margin:0"><div class="box"></div><script>
                      var link = document.createElement('link');
                      link.rel = 'stylesheet';
                      link.href = 'late.css';
                      document.head.appendChild(link);
                    </script>"#,
                ),
                "/late.css" => ("text/css", ".box{width:20px;height:20px;background:red}"),
                _ => panic!("unexpected request {path}"),
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let out = lumen_engine::render_url_to_png(
        &url,
        &RenderOptions {
            width: 64,
            height: 40,
            ..RenderOptions::default()
        },
    )
    .unwrap();
    assert_eq!(pixel(&out, 10, 10), &[255, 0, 0, 255]);
    server.join().unwrap();
}
