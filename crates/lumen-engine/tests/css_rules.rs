//! What scripts read from `sheet.cssRules` of the sheets a page loads.
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;

/// Answers `requests` requests with what `answer` gives for their path: extra headers with the
/// status line, and the body.
fn serve(
    requests: usize,
    answer: impl Fn(&str) -> (String, String) + Send + 'static,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        for _ in 0..requests {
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
            let (head, body) = answer(&path);
            write!(
                stream,
                "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (origin, server)
}

const READ: &str = "[...document.styleSheets].map(function (sheet) { \
     try { return [...sheet.cssRules].map(function (r) { return r.selectorText; }).join(); } \
     catch (e) { return e.name; } }).join('|')";

#[test]
fn linked_rules_are_listed_and_changed_but_not_across_origins() {
    let _logs = ScopedThreadLogDir::new_temp("css_rules");
    let css = || "200 OK\r\nContent-Type: text/css".to_owned();
    let (other, other_server) = serve(3, move |_| (css(), ".secret { color: red }".to_owned()));
    let elsewhere = other.clone();
    let (origin, server) = serve(4, move |path| match path {
        "/" => (
            "200 OK\r\nContent-Type: text/html".to_owned(),
            format!(
                "<head><link rel=stylesheet href=own.css><link rel=stylesheet href=moved.css>\
                 <link rel=stylesheet href='{elsewhere}/a.css'><style>.text {{}}</style></head>\
                 <body><div class=box></div><script>\
                 var early = {READ};\
                 document.styleSheets[0].insertRule('.box {{ width: 30px }}', 1);\
                 var link = document.createElement('link'), late;\
                 link.rel = 'stylesheet'; link.href = 'late.css';\
                 link.onload = function () {{ late = {READ}; }};\
                 document.head.appendChild(link);</script></body>"
            ),
        ),
        "/own.css" => (css(), ".box { width: 10px } .last {}".to_owned()),
        "/moved.css" | "/late.css" => (
            format!("302 Found\r\nLocation: {elsewhere}{path}"),
            String::new(),
        ),
        _ => panic!("unexpected request {path}"),
    });
    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_url(&format!("{origin}/")).unwrap();
    server.join().unwrap();
    other_server.join().unwrap();
    let mut read = |script: &str| match session.eval_script(script).unwrap() {
        ScriptValue::String(text) => text.to_string(),
        other => panic!("not text: {other:?}"),
    };
    assert_eq!(
        read("early"),
        ".box,.last|SecurityError|SecurityError|.text"
    );
    let after = ".box,.box,.last|SecurityError|SecurityError|.text|SecurityError";
    assert_eq!(read("late"), after);
    assert_eq!(read(READ), after);
    // The inserted rule styles the page.
    let width = "getComputedStyle(document.querySelector('.box')).width";
    assert_eq!(read(width), "30px");
}

#[test]
fn writing_to_a_rule_paints_the_page_again() {
    let _logs = ScopedThreadLogDir::new_temp("css_rule_writes");
    let mut session = NavigatorSession::new(RenderOptions::default());
    session
        .load_html_with_images(
            "<!doctype html><style>body { margin: 0 } \
             @media screen { .box { width: 10px; height: 10px; background: #f00 } }</style>\
             <div class=box></div><p class=other></p><script>\
             var sheet = document.styleSheets[0], rule = sheet.cssRules[1].cssRules[0];\
             var box = document.querySelector('.box'), other = document.querySelector('.other');\
             function read() { return box.offsetWidth + ' ' + getComputedStyle(box).backgroundColor; }\
             box.addEventListener('click', function () { sheet.insertRule('.box { height: 30px }', 2); });\
             var first = read(); rule.style.width = '20px'; first += '|' + read();</script>",
            Default::default(),
        )
        .unwrap();
    let mut read = |script: &str| session.eval_script(script).unwrap().to_js_string();
    assert_eq!(read("first"), "10 rgb(255, 0, 0)|20 rgb(255, 0, 0)");
    let ScriptValue::Element(node) = session
        .eval_script("rule.style.backgroundColor = '#00f'; rule.style.width = '40px'; box")
        .unwrap()
    else {
        panic!("no box");
    };
    let size = |session: &NavigatorSession| {
        let tree = &session.last_output().unwrap().layout_tree;
        let rect = tree.find_by_node(node).unwrap().geometry.border_rect;
        (rect.width, rect.height)
    };
    // The next frame is laid out and painted with the new rule.
    assert_eq!(size(&session), (40.0, 10.0));
    let image = &session.last_output().unwrap().framebuffer;
    assert_eq!(image.pixel(35, 5), Some([0, 0, 255, 255]));
    // A handler that only inserts a rule also changes the page.
    session.handle_click(5.0, 5.0).unwrap();
    assert_eq!(size(&session), (40.0, 30.0));
    // Another selector moves the rule to another element.
    session
        .eval_script("rule.selectorText = '.other'; 0")
        .unwrap();
    assert_eq!(size(&session).1, 30.0);
    let color = "getComputedStyle(box).backgroundColor + getComputedStyle(other).width";
    assert_eq!(
        session.eval_script(color).unwrap().to_js_string(),
        "rgba(0, 0, 0, 0)40px"
    );
}
