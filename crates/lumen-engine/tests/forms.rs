use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use lumen_dom::NodeId;
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;
use lumen_window::{HeadlessWindow, KeyCode, WindowConfig, WindowEvent};

const PAGE: &str = include_str!("../../../examples/forms/index.html");

fn node(session: &mut NavigatorSession, id: &str) -> NodeId {
    match session
        .eval_script(&format!("document.getElementById('{id}')"))
        .unwrap()
    {
        ScriptValue::Element(node) => node,
        other => panic!("missing node {id}: {other:?}"),
    }
}

fn click(session: &mut NavigatorSession, id: &str) -> Result<bool, lumen_error::LumenError> {
    let id = node(session, id);
    let rect = session
        .last_output()
        .unwrap()
        .layout_tree
        .find_by_node(id)
        .unwrap()
        .geometry
        .border_rect;
    session.handle_click(rect.x + 2.0, rect.y + 2.0)
}

fn enter(session: &mut NavigatorSession, window: &mut HeadlessWindow) {
    window.push_event(WindowEvent::KeyDown {
        key: KeyCode::Enter,
        alt: false,
    });
    session.drive_window(window).unwrap();
}

fn type_text(session: &mut NavigatorSession, window: &mut HeadlessWindow, text: &str) {
    window.push_events(text.chars().map(|ch| WindowEvent::TextInput { ch }));
    session.drive_window(window).unwrap();
}

/// The request line, the headers in lower case and the body.
type Received = (String, String, Vec<u8>);

fn request(stream: &TcpStream) -> Received {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let mut headers = String::new();
    let mut length = 0;
    loop {
        let mut header = String::new();
        assert!(reader.read_line(&mut header).unwrap() > 0);
        if header == "\r\n" {
            break;
        }
        let lower = header.to_ascii_lowercase();
        if let Some(size) = lower.strip_prefix("content-length:") {
            length = size.trim().parse().unwrap();
        }
        headers.push_str(&lower);
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (line.trim().to_owned(), headers, body)
}

#[test]
fn required_focus_and_real_get_and_post_navigation() {
    let _logs = ScopedThreadLogDir::new_temp("m15_forms");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let destination = TcpListener::bind("127.0.0.1:0").unwrap();
    let receipt_url = format!("http://{}/receipt", destination.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut requests = Vec::new();
        for index in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            requests.push(request(&stream));
            if index == 2 {
                write!(stream,"HTTP/1.1 303 See Other\r\nLocation: {receipt_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                drop(stream);
                let (mut receipt, _) = destination.accept().unwrap();
                requests.push(request(&receipt));
                receipt
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndone",
                    )
                    .unwrap();
                continue;
            }
            let cookie = if index == 0 {
                "Set-Cookie: catalog=forest; Path=/\r\n"
            } else {
                ""
            };
            let body = if index == 0 {
                PAGE
            } else {
                "<p id='receipt'>Received</p>"
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        requests
    });
    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_url(&url).unwrap();
    let mut window = HeadlessWindow::new(WindowConfig::default()).unwrap();
    click(&mut session, "send").unwrap();
    let topic = node(&mut session, "topic");
    assert_eq!(session.focused_node(), Some(topic));
    type_text(&mut session, &mut window, "ação &+");
    enter(&mut session, &mut window);
    let region = node(&mut session, "region");
    assert_eq!(session.focused_node(), Some(region));
    click(&mut session, "topic-label").unwrap();
    assert_eq!(session.focused_node(), Some(topic));
    session.focus_node(Some(region)).unwrap();
    type_text(&mut session, &mut window, "sul");
    enter(&mut session, &mut window);
    assert_eq!(
        session
            .eval_script("document.getElementById('receipt').textContent")
            .unwrap(),
        ScriptValue::String("Received".into())
    );
    window.push_event(WindowEvent::NavigateBack);
    session.drive_window(&mut window).unwrap();
    let notes = node(&mut session, "notes");
    session.focus_node(Some(notes)).unwrap();
    type_text(&mut session, &mut window, "um");
    enter(&mut session, &mut window);
    type_text(&mut session, &mut window, "dois");
    click(&mut session, "send").unwrap();
    let requests = server.join().unwrap();
    assert_eq!(
        requests[1].0,
        "GET /search?topic=a%C3%A7%C3%A3o+%26%2B&region=sul&notes=&mode=search HTTP/1.1"
    );
    assert!(requests[1].2.is_empty());
    assert_eq!(requests[2].0, "POST /requests HTTP/1.1");
    assert!(requests[2].1.contains("cookie: catalog=forest"));
    assert_eq!(requests[3].0, "GET /receipt HTTP/1.1");
    assert!(!requests[3].1.contains("cookie:"));
    assert!(requests[3].2.is_empty());
    assert!(requests[2]
        .1
        .contains("content-type: application/x-www-form-urlencoded\r\n"));
    assert_eq!(
        requests[2].2,
        b"topic=a%C3%A7%C3%A3o+%26%2B&region=sul&notes=um%0D%0Adois&mode=request"
    );
}

#[test]
fn radio_validation_and_label_activation_respect_form_ownership() {
    let _logs = ScopedThreadLogDir::new_temp("m15_radio");
    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_html_with_images(
        "<form><input type='radio' name='group' id='other' checked></form>
         <form><input type='radio' id='first' name='group'><input type='radio' id='second' name='group' required>
         <label id='pick' for='second' style='display:block'>Second</label><button id='go'>Go</button></form>",
        Default::default(),
    ).unwrap();
    click(&mut session, "go").unwrap();
    let first = node(&mut session, "first");
    assert_eq!(session.focused_node(), Some(first));
    click(&mut session, "pick").unwrap();
    let second = node(&mut session, "second");
    let other = node(&mut session, "other");
    assert!(session.is_radio_checked(second));
    assert!(session.is_radio_checked(other));
}

#[test]
fn cancelled_blocked_and_over_budget_submissions_preserve_document() {
    let _logs = ScopedThreadLogDir::new_temp("m15_errors");
    let mut options = RenderOptions::default();
    options.limits.max_http_body_bytes = 4;
    let mut session = NavigatorSession::new(options);
    for (action,script,code) in [
        ("http://127.0.0.1/", "document.getElementById('f').addEventListener('submit', e => { e.preventDefault(); });",None),
        ("file:///outside", "",Some("FORM_ACTION_UNSUPPORTED")),
        ("http://127.0.0.1/","",Some("HTTP_BODY_BYTES")),
    ] {
        let html=format!("<form id='f' action='{action}' method='post'><input name='q' value='é'><input id='send' type='submit'></form>");
        session.load_html_with_images(&html,Default::default()).unwrap();
        if !script.is_empty() {session.eval_script(script).unwrap();}
        let before=session.back_len();
        let error=click(&mut session,"send").err();
        assert_eq!(error.as_ref().map(|e|e.code),code);
        assert_eq!(session.back_len(),before);
        assert!(matches!(session.eval_script("document.getElementById('f')").unwrap(),ScriptValue::Element(_)));
    }
}

/// Serves `pages` in order, one connection each, and gives back the requests.
fn serve(pages: Vec<String>) -> (String, thread::JoinHandle<Vec<Received>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        pages
            .iter()
            .map(|page| {
                let (mut stream, _) = listener.accept().unwrap();
                let received = request(&stream);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                    page.len()
                )
                .unwrap();
                received
            })
            .collect()
    });
    (url, server)
}

fn text(session: &mut NavigatorSession, script: &str) -> String {
    session.eval_script(script).unwrap().to_js_string()
}

const POST_FORM: &str = "<form id=f method=post action=/save enctype='ENCTYPE'>\
    <input name=q value='a b'><select id=s name=s><option>one<option>two</select>\
    <button id=b name=go value=1>send</button></form>";

#[test]
fn scripts_submit_post_forms_in_every_way() {
    let _logs = ScopedThreadLogDir::new_temp("script_submit");
    let urlencoded = POST_FORM.replace("ENCTYPE", "");
    for (script, body) in [
        ("f.submit(); 0", "q=a+b&s=two"),
        ("f.requestSubmit(); 0", "q=a+b&s=two"),
        ("f.requestSubmit(b); 0", "q=a+b&s=two&go=1"),
        (
            "b.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true })); 0",
            "q=a+b&s=two&go=1",
        ),
    ] {
        let (url, server) = serve(vec![urlencoded.clone(), "<p id=done>saved</p>".into()]);
        let mut session = NavigatorSession::new(RenderOptions::default());
        session.load_url(&url).unwrap();
        // The choice of a script counts too.
        session.eval_script("s.value = 'two'").unwrap();
        session.eval_script(script).unwrap();
        assert_eq!(text(&mut session, "done.textContent"), "saved", "{script}");
        let requests = server.join().unwrap();
        assert_eq!(requests[1].0, "POST /save HTTP/1.1", "{script}");
        assert!(requests[1]
            .1
            .contains("content-type: application/x-www-form-urlencoded\r\n"));
        assert_eq!(String::from_utf8_lossy(&requests[1].2), body, "{script}");
    }
}

#[test]
fn a_multipart_form_is_sent_with_its_boundary() {
    let _logs = ScopedThreadLogDir::new_temp("multipart_submit");
    let page = POST_FORM.replace("ENCTYPE", "multipart/form-data");
    let (url, server) = serve(vec![page, "<p>saved</p>".into()]);
    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_url(&url).unwrap();
    click(&mut session, "b").unwrap();
    let requests = server.join().unwrap();
    let mark = requests[1]
        .1
        .lines()
        .find_map(|line| line.strip_prefix("content-type: multipart/form-data; boundary="))
        .unwrap()
        .to_owned();
    let body = String::from_utf8_lossy(&requests[1].2).to_lowercase();
    assert!(body.starts_with(&format!(
        "--{mark}\r\ncontent-disposition: form-data; name=\"q\"\r\n\r\na b\r\n"
    )));
    assert!(body.ends_with(&format!("\r\n--{mark}--\r\n")));
}

#[test]
fn a_page_that_submits_itself_leaves_no_step_to_go_back_to() {
    let _logs = ScopedThreadLogDir::new_temp("auto_submit");
    let page = format!(
        "{}<script>f.submit()</script>",
        POST_FORM.replace("ENCTYPE", "")
    );
    let (url, server) = serve(vec![page, "<p id=done>in</p>".into()]);
    let mut session = NavigatorSession::new(RenderOptions::default());
    session.load_url(&url).unwrap();
    session.settle_timers(16, 16).unwrap();
    assert_eq!(text(&mut session, "done.textContent"), "in");
    assert_eq!(session.back_len(), 0);
    assert_eq!(server.join().unwrap()[1].0, "POST /save HTTP/1.1");
}

#[test]
fn pages_that_load_each_other_stop_after_a_while() {
    let _logs = ScopedThreadLogDir::new_temp("navigation_loop");
    let mut session = NavigatorSession::new(RenderOptions::default());
    let page = "<a id=a href='again.html'>x</a><script>a.click()</script>";
    session.register_virtual_page("again.html", page);
    session
        .load_html_with_images(page, Default::default())
        .unwrap();
    session.settle_timers(100, 1).unwrap();
    // The loop has ended: more time asks for nothing else.
    session.eval_script("globalThis.stayed = 1").unwrap();
    session.settle_timers(50, 1).unwrap();
    assert_eq!(text(&mut session, "stayed"), "1");
}

#[test]
fn a_failed_submission_of_a_script_keeps_the_page() {
    let _logs = ScopedThreadLogDir::new_temp("script_submit_fails");
    let mut options = RenderOptions::default();
    options.limits.max_http_body_bytes = 4;
    let mut session = NavigatorSession::new(options);
    session
        .load_html_with_images(
            "<form id=f method=post action='http://127.0.0.1/'><input name=q value=long></form>",
            Default::default(),
        )
        .unwrap();
    session.eval_script("f.submit(); 0").unwrap();
    assert_eq!(text(&mut session, "f.method"), "post");
    assert_eq!(session.back_len(), 0);
}

#[test]
fn a_link_to_a_part_of_the_page_scrolls_to_it() {
    let _logs = ScopedThreadLogDir::new_temp("fragment_link");
    let mut session = NavigatorSession::new(RenderOptions::default());
    session
        .load_html_with_images(
            "<body style='margin:0'><a id=a href='#two%20b'>x</a><div style='height:3000px'></div>\
             <h2 id='two b' style='margin:0;height:3000px'>Two</h2><a id=top href='#'>up</a>",
            Default::default(),
        )
        .unwrap();
    session
        .eval_script("globalThis.kept = 'same page'")
        .unwrap();
    click(&mut session, "a").unwrap();
    assert!(session.scroll().scroll_y >= 3000.0);
    assert_eq!(text(&mut session, "kept"), "same page");
    session
        .eval_script("document.getElementById('top').click()")
        .unwrap();
    assert_eq!(session.scroll().scroll_y, 0.0);
}

#[test]
fn boxes_that_scripts_check_look_checked_after_the_user_used_them() {
    let _logs = ScopedThreadLogDir::new_temp("script_checks");
    let mut session = NavigatorSession::new(RenderOptions::default());
    session
        .load_html_with_images("<input type=checkbox id=c>", Default::default())
        .unwrap();
    click(&mut session, "c").unwrap();
    let node = node(&mut session, "c");
    assert!(session.is_checkbox_checked(node));
    session.eval_script("c.checked = false").unwrap();
    assert!(!session.is_checkbox_checked(node));
    session
        .eval_script("c.dispatchEvent(new MouseEvent('click'))")
        .unwrap();
    assert!(session.is_checkbox_checked(node));
}
