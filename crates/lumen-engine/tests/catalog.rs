use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;
use lumen_window::{HeadlessWindow, KeyCode, WindowConfig, WindowEvent};

const PAGE: &str = include_str!("../../../examples/catalog/index.html");
const FOREST: &str = include_str!("../../../examples/catalog/forest.json");
const COAST: &str = include_str!("../../../examples/catalog/coast.json");
const DETAIL: &str = include_str!("../../../examples/catalog/tide.html");

fn respond(mut stream: TcpStream, status: &str, body: &str) {
    write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
}

fn key(session: &mut NavigatorSession, window: &mut HeadlessWindow, key: KeyCode) {
    window.push_event(WindowEvent::KeyDown { key, alt: false });
    session.drive_window(window).unwrap();
}

fn status(session: &mut NavigatorSession) -> String {
    match session
        .eval_script("document.getElementById('status').textContent")
        .unwrap()
    {
        ScriptValue::String(value) => value.to_string(),
        other => panic!("unexpected status {other:?}"),
    }
}

fn wait_for(session: &mut NavigatorSession, window: &mut HeadlessWindow, expected: &str) {
    let start = Instant::now();
    loop {
        session.drive_window(window).unwrap();
        let actual = status(session);
        if actual.starts_with(expected) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "expected {expected}, saw {actual}, warnings {:?}",
            session.last_output().unwrap().warnings
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn catalog_keyboard_race_retry_and_history() {
    let _logs = ScopedThreadLogDir::new_temp("catalog_m13");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/index.html", listener.local_addr().unwrap());
    let (delayed, held) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let mut forest = 0;
        let mut coast = 0;
        for connection in listener.incoming().take(9) {
            let stream = connection.unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            match line.split_whitespace().nth(1).unwrap() {
                "/index.html" => respond(stream, "200 OK", PAGE),
                "/tide.html" => respond(stream, "200 OK", DETAIL),
                "/dune.html" => respond(
                    stream,
                    "200 OK",
                    include_str!("../../../examples/catalog/dune.html"),
                ),
                "/forest.json" => {
                    forest += 1;
                    if forest == 2 {
                        delayed.send(stream).unwrap();
                    } else {
                        respond(stream, "200 OK", FOREST);
                    }
                }
                "/coast.json" => {
                    coast += 1;
                    if coast == 1 {
                        respond(stream, "503 Unavailable", "");
                    } else if coast == 2 {
                        respond(stream, "200 OK", "[");
                    } else {
                        respond(stream, "200 OK", COAST);
                    }
                }
                path => panic!("unexpected request {path}"),
            }
        }
    });
    let options = RenderOptions {
        width: 360,
        height: 140,
        ..RenderOptions::default()
    };
    let mut window = HeadlessWindow::new(WindowConfig {
        width: options.width,
        height: options.height,
        ..WindowConfig::default()
    })
    .unwrap();
    let mut session = NavigatorSession::new(options);
    let start = Instant::now();
    session.load_url(&url).unwrap();
    assert_eq!(status(&mut session), "forest");
    let first_render = start.elapsed();
    key(&mut session, &mut window, KeyCode::Tab);
    key(&mut session, &mut window, KeyCode::Enter);
    let slow = held.recv_timeout(Duration::from_secs(3)).unwrap();
    key(&mut session, &mut window, KeyCode::Tab);
    key(&mut session, &mut window, KeyCode::Enter);
    wait_for(&mut session, &mut window, "Could not load coast");
    key(&mut session, &mut window, KeyCode::Enter);
    wait_for(&mut session, &mut window, "Could not load coast");
    let retry = Instant::now();
    key(&mut session, &mut window, KeyCode::Space);
    wait_for(&mut session, &mut window, "coast");
    let filter = retry.elapsed();
    respond(slow, "200 OK", FOREST);
    let deadline = Instant::now() + Duration::from_secs(5);
    while session.has_pending_fetches() {
        assert!(Instant::now() < deadline);
        session.drive_window(&mut window).unwrap();
        std::thread::yield_now();
    }
    assert_eq!(status(&mut session), "coast");
    key(&mut session, &mut window, KeyCode::Tab);
    key(&mut session, &mut window, KeyCode::End);
    let focus = session.focused_node().unwrap();
    let scroll = session.scroll();
    assert!(scroll.scroll_y > 0.0);
    key(&mut session, &mut window, KeyCode::Enter);
    assert!(session.current_label().ends_with("/tide.html"));
    window.push_event(WindowEvent::NavigateBack);
    session.drive_window(&mut window).unwrap();
    assert_eq!(session.focused_node(), Some(focus));
    assert_eq!(session.scroll(), scroll);
    assert_eq!(status(&mut session), "coast");
    key(&mut session, &mut window, KeyCode::Tab);
    assert_ne!(session.focused_node(), Some(focus));
    key(&mut session, &mut window, KeyCode::Enter);
    assert!(session.current_label().ends_with("/dune.html"));
    server.join().unwrap();
    println!(
        "Catalog 360x140: initial render {first_render:?}, successful keyboard filter {filter:?}"
    );
}
