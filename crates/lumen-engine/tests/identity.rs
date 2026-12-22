//! The browser identity Lumen sends over HTTP matches what scripts see.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_net::identity::{ACCEPT_LANGUAGE, PLATFORM_TOKEN, USER_AGENT};
use lumen_script::identity::{NAVIGATOR_PLATFORM, NAVIGATOR_USER_AGENT};
use lumen_script::ScriptValue;

fn text(session: &mut NavigatorSession, expression: &str) -> String {
    match session.eval_script(expression).unwrap() {
        ScriptValue::String(value) => value.to_string(),
        other => panic!("{expression} gave {other:?}"),
    }
}

#[test]
fn http_and_navigator_identity_agree() {
    assert_eq!(USER_AGENT, NAVIGATOR_USER_AGENT);
    assert!(USER_AGENT.contains(PLATFORM_TOKEN));
    let expected_platform = if cfg!(target_os = "windows") {
        "Win32"
    } else {
        "Linux x86_64"
    };
    assert_eq!(NAVIGATOR_PLATFORM, expected_platform);
}

#[test]
fn document_requests_send_the_browser_identity_and_scripts_read_it() {
    let _logs = ScopedThreadLogDir::new_temp("identity_headers");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(&stream);
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            headers.push(line.trim_end().to_owned());
        }
        let body = "<p>identity</p>";
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        headers
    });

    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_url(&url).unwrap();
    let headers = server.join().unwrap();

    let header = |name: &str| {
        headers
            .iter()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_owned())
            })
            .unwrap_or_else(|| panic!("request had no {name} header: {headers:?}"))
    };
    assert_eq!(header("user-agent"), USER_AGENT);
    assert_eq!(header("accept-language"), ACCEPT_LANGUAGE);
    assert_eq!(header("sec-fetch-dest"), "document");
    assert_eq!(header("sec-fetch-mode"), "navigate");
    assert_eq!(header("sec-fetch-site"), "none");
    assert_eq!(header("sec-fetch-user"), "?1");
    assert!(header("accept").starts_with("text/html"));

    assert_eq!(text(&mut session, "navigator.userAgent"), USER_AGENT);
    assert_eq!(text(&mut session, "navigator.platform"), NAVIGATOR_PLATFORM);
    assert_eq!(
        format!("Mozilla/{}", text(&mut session, "navigator.appVersion")),
        USER_AGENT
    );
    assert_eq!(text(&mut session, "navigator.vendor"), "Google Inc.");
    assert_eq!(
        text(&mut session, "navigator.language"),
        ACCEPT_LANGUAGE.split(',').next().unwrap()
    );
}

/// Reads one request's header lines from `stream`, then answers it with `body`.
fn answer(stream: &mut std::net::TcpStream, content_type: &str, body: &str) -> Vec<String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(&*stream);
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        headers.push(line.trim_end().to_owned());
    }
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    headers
}

fn referer(headers: &[String]) -> Option<String> {
    headers.iter().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case("referer")
            .then(|| value.trim().to_owned())
    })
}

#[test]
fn subresources_send_the_page_as_their_referrer() {
    let _logs = ScopedThreadLogDir::new_temp("identity_referrer");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let page = format!("{origin}/page?id=3#part");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let document = answer(
            &mut stream,
            "text/html",
            "<link rel=\"stylesheet\" href=\"/style.css\"><p>referrer</p>",
        );
        let (mut stream, _) = listener.accept().unwrap();
        let style = answer(&mut stream, "text/css", "p { color: red }");
        (document, style)
    });

    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_url(&page).unwrap();
    let (document, style) = server.join().unwrap();

    assert_eq!(
        referer(&document),
        None,
        "typed navigations have no referrer"
    );
    assert_eq!(
        referer(&style).as_deref(),
        Some(format!("{origin}/page?id=3").as_str())
    );
}

#[test]
fn scripts_cannot_replace_the_headers_the_browser_controls() {
    let _logs = ScopedThreadLogDir::new_temp("identity_forbidden_headers");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let page = format!("{origin}/page");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        answer(
            &mut stream,
            "text/html",
            "<script>fetch('/data', { method: 'POST', body: 'x', headers: {\
             'Cookie': 'forged=1', 'Origin': 'https://forged.test',\
             'Referer': 'https://forged.test/', 'Host': 'forged.test',\
             'Sec-Fetch-Site': 'forged', 'X-Custom': 'kept' } });</script>",
        );
        let (mut stream, _) = listener.accept().unwrap();
        answer(&mut stream, "text/plain", "ok")
    });

    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_url(&page).unwrap();
    session.settle_timers(200, 16).unwrap();
    let headers = server.join().unwrap();

    assert_eq!(referer(&headers).as_deref(), Some(page.as_str()));
    let text = headers.join("\n").to_ascii_lowercase();
    assert!(!text.contains("forged"), "{text}");
    assert!(text.contains("x-custom: kept"), "{text}");
}

/// The `Referer` of the script's `fetch` of a page served with `extra_headers`.
fn fetch_referer(extra_headers: &str, head: &str) -> (String, Option<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let content_type = format!("text/html{extra_headers}");
    let body = format!("{head}<script>fetch('/data')</script>");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        answer(&mut stream, &content_type, &body);
        let (mut stream, _) = listener.accept().unwrap();
        answer(&mut stream, "text/plain", "ok")
    });
    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_url(&format!("{origin}/page")).unwrap();
    session.settle_timers(200, 16).unwrap();
    (origin, referer(&server.join().unwrap()))
}

#[test]
fn pages_choose_their_referrer_policy() {
    let _logs = ScopedThreadLogDir::new_temp("identity_referrer_policy");
    let header = "\r\nReferrer-Policy: no-referrer";
    assert_eq!(fetch_referer(header, "").1, None);
    let (origin, sent) = fetch_referer("", "<meta name=referrer content=origin>");
    assert_eq!(sent, Some(format!("{origin}/")));
    // The document's own policy wins over the header.
    let (origin, sent) = fetch_referer(header, "<meta name=referrer content=same-origin>");
    assert_eq!(sent, Some(format!("{origin}/page")));
}
