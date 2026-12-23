//! Handlers written in the page (`onclick="..."`) or assigned (`element.onclick = f`).
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;

fn load(html: &str) -> NavigatorSession {
    let mut session = NavigatorSession::new(RenderOptions::default());
    session
        .load_html_with_images(html, Default::default())
        .unwrap();
    session
}

fn text(session: &mut NavigatorSession, script: &str) -> String {
    session.eval_script(script).unwrap().to_js_string()
}

#[test]
fn a_page_without_scripts_runs_its_inline_handlers() {
    let _logs = ScopedThreadLogDir::new_temp("inline_handlers");
    let mut session = load(
        "<!doctype html><style>body { margin: 0 } div { height: 20px; background: #f00 }</style>\
         <body onload=\"title = 'loaded'\">\
         <div onclick=\"this.style.background = '#00f'\"></div></body>",
    );
    let pixel = |session: &NavigatorSession| session.last_output().unwrap().framebuffer.pixel(5, 5);
    assert_eq!(pixel(&session), Some([255, 0, 0, 255]));
    assert!(session.handle_click(5.0, 5.0).unwrap());
    assert_eq!(pixel(&session), Some([0, 0, 255, 255]));
    assert_eq!(text(&mut session, "document.title"), "loaded");
}

#[test]
fn clicks_run_assigned_handlers_which_can_cancel_them() {
    let _logs = ScopedThreadLogDir::new_temp("assigned_handlers");
    let mut session = load(
        "<!doctype html><style>body { margin: 0 } a, label { display: block; height: 20px }</style>\
         <a id=a href='https://example.invalid/'>go</a>\
         <label onclick='seen.push(\"label\")'><input id=c type=checkbox onchange='seen.push(checked)'>x</label>\
         <script>var seen = []; document.getElementById('a').onclick = function (e) {\
           seen.push(e.type); return false; };</script>",
    );
    // Following the link would fail: the address does not exist.
    session.handle_click(5.0, 5.0).unwrap();
    session.handle_click(60.0, 30.0).unwrap();
    assert_eq!(text(&mut session, "seen.join()"), "click,label,label,true");
    // `click()` runs the same handlers.
    assert_eq!(
        text(
            &mut session,
            "seen = []; document.getElementById('a').click(); document.getElementById('c').click(); seen.join()"
        ),
        "click,label,false"
    );
}
