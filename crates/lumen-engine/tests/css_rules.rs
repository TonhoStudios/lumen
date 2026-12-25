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

#[test]
fn media_text_and_constructed_stylesheets_update_rendering() {
    let _logs = ScopedThreadLogDir::new_temp("css_media_and_constructed");
    let mut session = NavigatorSession::new(RenderOptions::default());
    session
        .load_html_with_images(
            "<!doctype html>\
             <style id='s1' media='print'>.a { width: 50px; height: 20px; background: #0f0; }</style>\
             <style id='s2'>@media print { .b { width: 60px; height: 20px; background: #00f; } }</style>\
             <div class='a'></div><div class='b'></div><div class='c'></div>",
            Default::default(),
        )
        .unwrap();

    // Initially `media="print"` does not apply on screen.
    assert_eq!(
        session
            .eval_script("getComputedStyle(document.querySelector('.a')).width")
            .unwrap()
            .to_js_string(),
        "784px"
    );
    assert_eq!(
        session
            .eval_script("getComputedStyle(document.querySelector('.b')).width")
            .unwrap()
            .to_js_string(),
        "784px"
    );

    // Changing `sheet.media.mediaText` activates the sheet.
    session
        .eval_script("document.getElementById('s1').sheet.media.mediaText = 'screen';")
        .unwrap();
    assert_eq!(
        session
            .eval_script("getComputedStyle(document.querySelector('.a')).width")
            .unwrap()
            .to_js_string(),
        "50px"
    );
    assert_eq!(
        session
            .eval_script("document.getElementById('s1').sheet.media.mediaText")
            .unwrap()
            .to_js_string(),
        "screen"
    );

    // Changing `@media` rule's `media.mediaText` activates the rule.
    session
        .eval_script("document.getElementById('s2').sheet.cssRules[0].media.mediaText = 'screen';")
        .unwrap();
    assert_eq!(
        session
            .eval_script("getComputedStyle(document.querySelector('.b')).width")
            .unwrap()
            .to_js_string(),
        "60px"
    );

    // Constructed `new CSSStyleSheet()` rules, `style`, `selectorText`, `media.mediaText`, and
    // `disabled` all live-update the document.
    session
        .eval_script(
            "window.cs = new CSSStyleSheet();\
             cs.replaceSync('.c { width: 70px; height: 20px; background: #f00; }');\
             document.adoptedStyleSheets = [cs];",
        )
        .unwrap();
    assert_eq!(
        session
            .eval_script("getComputedStyle(document.querySelector('.c')).width")
            .unwrap()
            .to_js_string(),
        "70px"
    );

    // Mutate rule.style on the constructed stylesheet.
    session
        .eval_script("cs.cssRules[0].style.width = '90px';")
        .unwrap();
    assert_eq!(
        session
            .eval_script("getComputedStyle(document.querySelector('.c')).width")
            .unwrap()
            .to_js_string(),
        "90px"
    );

    // Toggle `cs.media.mediaText` to `print` and back to `screen`.
    session
        .eval_script("cs.media.mediaText = 'print';")
        .unwrap();
    assert_eq!(
        session
            .eval_script("getComputedStyle(document.querySelector('.c')).width")
            .unwrap()
            .to_js_string(),
        "784px"
    );
    session
        .eval_script("cs.media.mediaText = 'screen';")
        .unwrap();
    assert_eq!(
        session
            .eval_script("getComputedStyle(document.querySelector('.c')).width")
            .unwrap()
            .to_js_string(),
        "90px"
    );

    // Toggle `cs.disabled`.
    session.eval_script("cs.disabled = true;").unwrap();
    assert_eq!(
        session
            .eval_script("getComputedStyle(document.querySelector('.c')).width")
            .unwrap()
            .to_js_string(),
        "784px"
    );
    session.eval_script("cs.disabled = false;").unwrap();
    assert_eq!(
        session
            .eval_script("getComputedStyle(document.querySelector('.c')).width")
            .unwrap()
            .to_js_string(),
        "90px"
    );

    // Adopting one `CSSStyleSheet` into multiple detached and connected shadow roots must not
    // fail (web components on MDN and Microsoft do this in `connectedCallback`).
    let shadow_ok = session
        .eval_script(
            "const shared = new CSSStyleSheet();\
             shared.replaceSync('.part { width: 42px; }');\
             const h1 = document.createElement('div');\
             const s1 = h1.attachShadow({ mode: 'open' });\
             s1.adoptedStyleSheets = [shared];\
             const h2 = document.createElement('div');\
             const s2 = h2.attachShadow({ mode: 'open' });\
             s2.adoptedStyleSheets = [shared];\
             document.body.appendChild(h1);\
             document.body.appendChild(h2);\
             shared.cssRules.length;",
        )
        .unwrap()
        .to_js_string();
    assert_eq!(shadow_ok, "1");
}
