//! Scripted page navigation via `location.href = ...`, `location.assign(...)`, and
//! `location.replace(...)`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;

type Routes = Box<dyn Fn(&str) -> String + Send>;
type Log = Mutex<Vec<(String, Vec<String>)>>;

struct Server {
    origin: String,
    seen: Arc<Log>,
}

impl Server {
    fn start(routes: Routes) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                answer(stream, &routes, &log);
            }
        });
        Self { origin, seen }
    }

    fn referer(&self, path: &str) -> Option<String> {
        let seen = self.seen.lock().unwrap();
        let requests: Vec<_> = seen.iter().filter(|(p, _)| p == path).collect();
        assert_eq!(requests.len(), 1, "requests for {path} in {seen:?}");
        requests[0].1.iter().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("referer")
                .then(|| value.trim().to_owned())
        })
    }
}

fn answer(mut stream: TcpStream, routes: &Routes, log: &Log) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut head = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        head.push(line.trim_end().to_owned());
    }
    let length = head
        .iter()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")?
                .trim()
                .parse()
                .ok()
        })
        .unwrap_or(0);
    let _ = reader.read_exact(&mut vec![0; length]);
    let path = head[0].split(' ').nth(1).unwrap_or_default().to_owned();
    log.lock().unwrap().push((path.clone(), head));
    let body = routes(&path);
    let status = if path.starts_with("/missing") {
        "404 Not Found"
    } else {
        "200 OK"
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn eval_string(session: &mut NavigatorSession, expr: &str) -> String {
    match session.eval_script(expr).unwrap() {
        ScriptValue::String(s) => s.to_string(),
        other => panic!("{expr} gave {other:?}"),
    }
}

#[test]
fn location_href_assign_and_replace_load_target_pages() {
    let _logs = ScopedThreadLogDir::new_temp("location_navigation");
    let other = Server::start(Box::new(|path| match path {
        "/external" => "<title>External</title><p id='msg'>arrived-external</p>".to_owned(),
        _ => String::new(),
    }));
    let other_origin = other.origin.clone();
    let site = Server::start(Box::new(move |path| match path {
        "/bounce" => "<script>location.href = '/home';</script>".to_owned(),
        "/home" => r#"<style>body{margin:0}button{display:block;width:100px;height:40px}</style>
            <button id="go" onclick="location.assign('/assigned')">go</button>"#
            .to_owned(),
        "/assigned" => {
            r#"<style>body{margin:0}button{display:block;width:100px;height:40px}</style>
            <button id="rep" onclick="location.replace('/replaced')">rep</button>"#
                .to_owned()
        }
        "/replaced" => format!(
            r#"<style>body{{margin:0}}button{{display:block;width:100px;height:40px}}</style>
            <button id="ext" onclick="location.href = '{other_origin}/external'">ext</button>"#
        ),
        _ => String::new(),
    }));

    let mut session = NavigatorSession::new(RenderOptions::default());
    session
        .load_url(&format!("{}/bounce", site.origin))
        .unwrap();
    // Initial inline `location.href = '/home'` automatically loaded `/home` without leaving
    // `/bounce` in back history.
    assert_eq!(eval_string(&mut session, "location.pathname"), "/home");
    assert_eq!(
        site.referer("/home").as_deref(),
        Some(format!("{}/bounce", site.origin).as_str())
    );
    assert_eq!(session.back_len(), 0);

    // Clicking button triggers `location.assign('/assigned')`, which pushes `/home` onto back history.
    assert!(session.handle_click(10.0, 10.0).unwrap());
    assert_eq!(eval_string(&mut session, "location.pathname"), "/assigned");
    assert_eq!(
        site.referer("/assigned").as_deref(),
        Some(format!("{}/home", site.origin).as_str())
    );
    assert_eq!(session.back_len(), 1);

    // Clicking button triggers `location.replace('/replaced')`, replacing `/assigned` so going back
    // returns directly to `/home`.
    assert!(session.handle_click(10.0, 10.0).unwrap());
    assert_eq!(eval_string(&mut session, "location.pathname"), "/replaced");
    assert_eq!(session.back_len(), 1);

    // Cross-origin `location.href = ...` loads the other origin.
    assert!(session.handle_click(10.0, 10.0).unwrap());
    assert_eq!(
        eval_string(&mut session, "document.getElementById('msg').textContent"),
        "arrived-external"
    );

    // Going back skips `/assigned` (replaced by `/replaced`).
    assert!(session.back().unwrap());
    assert_eq!(eval_string(&mut session, "location.pathname"), "/replaced");
    assert!(session.back().unwrap());
    assert_eq!(eval_string(&mut session, "location.pathname"), "/home");
}

#[test]
fn session_storage_survives_reloads_and_failed_targets_are_not_retried() {
    let _logs = ScopedThreadLogDir::new_temp("location_navigation_session");
    let site = Server::start(Box::new(|path| match path {
        "/app" => r#"<script>
            var loads = Number(sessionStorage.getItem('loads') || 0) + 1;
            sessionStorage.setItem('loads', String(loads));
            if (loads < 3) {
                location.href = '/missing';
                setTimeout(function () { location.reload(); }, 10);
            }
        </script>"#
            .to_owned(),
        _ => String::new(),
    }));
    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_url(&format!("{}/app", site.origin)).unwrap();
    session.settle_timers(500, 10).unwrap();
    assert_eq!(eval_string(&mut session, "location.pathname"), "/app");
    assert_eq!(
        eval_string(&mut session, "String(sessionStorage.getItem('loads'))"),
        "3"
    );
    let seen = site.seen.lock().unwrap();
    let count = |path: &str| seen.iter().filter(|(p, _)| p == path).count();
    assert_eq!(count("/missing"), 1, "{seen:?}");
    assert_eq!(count("/app"), 3, "{seen:?}");
}
