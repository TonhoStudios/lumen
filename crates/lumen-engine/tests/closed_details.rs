//! A closed `<details>` shows only its first `<summary>`, which opens and closes it.

use std::collections::HashMap;

use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;
use lumen_window::{HeadlessWindow, KeyCode, WindowConfig, WindowEvent};

fn has_box(session: &mut NavigatorSession, id: &str) -> bool {
    let script = format!("document.getElementById('{id}')");
    let ScriptValue::Element(node) = session.eval_script(&script).unwrap() else {
        panic!("no element {id}");
    };
    let output = session.last_output().unwrap();
    output.layout_tree.find_by_node(node).is_some()
}

fn load(details: &str) -> NavigatorSession {
    let mut session = NavigatorSession::new(RenderOptions::default());
    let html = format!(
        "<!doctype html><style>.menu{{display:flex}}</style>\
         <details id=d {details}><summary id=first>Language</summary>\
         <section id=menu class=menu style='position:absolute'>English</section>\
         <summary id=second>Second</summary></details><p id=after>After</p>"
    );
    session
        .load_html_with_images(&html, HashMap::new())
        .unwrap();
    session
}

#[test]
fn display_does_not_show_the_content_of_closed_details() {
    let _logs = ScopedThreadLogDir::new_temp("closed_details");
    let mut session = load("");
    assert!(has_box(&mut session, "first"));
    assert!(!has_box(&mut session, "menu"));
    assert!(!has_box(&mut session, "second"));
    assert!(has_box(&mut session, "after"));
}

#[test]
fn details_without_a_box_of_their_own_hide_their_content_too() {
    let _logs = ScopedThreadLogDir::new_temp("closed_details_contents");
    let mut session = load("style='display:contents'");
    assert!(has_box(&mut session, "first"));
    assert!(!has_box(&mut session, "menu"));
}

#[test]
fn the_open_attribute_shows_and_hides_the_content() {
    let _logs = ScopedThreadLogDir::new_temp("closed_details_toggle");
    let mut session = load("");
    session
        .eval_script("document.getElementById('d').setAttribute('open', '')")
        .unwrap();
    assert!(has_box(&mut session, "menu"));
    assert!(has_box(&mut session, "second"));
    session
        .eval_script("document.getElementById('d').removeAttribute('open')")
        .unwrap();
    assert!(!has_box(&mut session, "menu"));
}

fn open_session(body: &str) -> NavigatorSession {
    let mut session = NavigatorSession::new(RenderOptions::default());
    let html = format!("<!doctype html>{body}");
    session
        .load_html_with_images(&html, HashMap::new())
        .unwrap();
    session
}

fn click(session: &mut NavigatorSession, id: &str) {
    let script = format!("document.getElementById('{id}')");
    let ScriptValue::Element(node) = session.eval_script(&script).unwrap() else {
        panic!("no element {id}");
    };
    let tree = &session.last_output().unwrap().layout_tree;
    let rect = tree.find_by_node(node).unwrap().geometry.border_rect;
    session.handle_click(rect.x + 3.0, rect.y + 3.0).unwrap();
}

fn text(session: &mut NavigatorSession, script: &str) -> String {
    session.eval_script(script).unwrap().to_js_string()
}

#[test]
fn clicking_the_summary_opens_and_closes_the_details() {
    let _logs = ScopedThreadLogDir::new_temp("details_click");
    let mut session = open_session(
        "<details id=d><summary id=s><b id=b>Title</b></summary><p id=p>Text</p></details>\
         <script>var seen=[];var d=document.getElementById('d');\
         d.addEventListener('toggle',()=>seen.push('d'+d.open));\
         document.body.addEventListener('toggle',()=>seen.push('body'));</script>",
    );
    click(&mut session, "b");
    assert!(has_box(&mut session, "p"));
    click(&mut session, "p");
    assert!(has_box(&mut session, "p"), "only the summary closes it");
    click(&mut session, "s");
    assert!(!has_box(&mut session, "p"));
    assert_eq!(text(&mut session, "seen.join()"), "dtrue,dfalse");
}

#[test]
fn pages_and_controls_can_keep_the_details_closed() {
    let _logs = ScopedThreadLogDir::new_temp("details_prevented");
    let mut session = open_session(
        "<details id=d><summary id=s>Title <button id=k>Key</button></summary></details>\
         <details id=e><summary id=t>Other</summary></details>\
         <script>document.getElementById('t').addEventListener('click',e=>e.preventDefault())\
         </script>",
    );
    click(&mut session, "k");
    click(&mut session, "t");
    let script = "document.getElementById('d').open+','+document.getElementById('e').open";
    assert_eq!(text(&mut session, script), "false,false");
}

#[test]
fn opening_one_of_a_group_closes_the_others() {
    let _logs = ScopedThreadLogDir::new_temp("details_group");
    let mut session = open_session(
        "<details id=a name=g open><summary>A</summary></details>\
         <details id=b name=g><summary id=s>B</summary></details>\
         <details id=c name=h open><summary>C</summary></details>",
    );
    click(&mut session, "s");
    let script = "['a','b','c'].map(i=>document.getElementById(i).open).join()";
    assert_eq!(text(&mut session, script), "false,true,true");
}

#[test]
fn the_keyboard_opens_the_details() {
    let _logs = ScopedThreadLogDir::new_temp("details_keyboard");
    let mut session =
        open_session("<details id=d><summary>Title</summary><p id=p>Text</p></details>");
    let mut window = HeadlessWindow::new(WindowConfig::default()).unwrap();
    window.push_events(
        [KeyCode::Tab, KeyCode::Enter].map(|key| WindowEvent::KeyDown { key, alt: false }),
    );
    session.drive_window(&mut window).unwrap();
    assert!(has_box(&mut session, "p"));
}

#[test]
fn the_open_property_reflects_the_attribute() {
    let _logs = ScopedThreadLogDir::new_temp("details_property");
    let mut session = load("");
    session
        .eval_script("document.getElementById('d').open = true")
        .unwrap();
    assert!(has_box(&mut session, "menu"));
    let script = "document.getElementById('d').hasAttribute('open')";
    assert_eq!(text(&mut session, script), "true");
}
