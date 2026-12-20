use std::path::Path;

use lumen_dom::NodeId;
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::{ScriptEventKind, ScriptValue};
use lumen_window::{HeadlessWindow, KeyCode, WindowConfig, WindowEvent};

fn element(session: &mut NavigatorSession, id: &str) -> NodeId {
    let value = session
        .eval_script(&format!("document.getElementById('{id}')"))
        .unwrap();
    match value {
        ScriptValue::Element(node) => node,
        other => panic!(
            "missing {id}: {other:?}, warnings {:?}",
            session.last_output().unwrap().warnings
        ),
    }
}

fn click(session: &mut NavigatorSession, id: &str) {
    let node = element(session, id);
    let rect = session
        .last_output()
        .unwrap()
        .layout_tree
        .find_by_node(node)
        .unwrap()
        .geometry
        .border_rect;
    assert!(session.handle_click(rect.x + 2.0, rect.y + 2.0).unwrap());
}

fn key(key: KeyCode) -> WindowEvent {
    WindowEvent::KeyDown { key, alt: false }
}

fn text(session: &mut NavigatorSession, id: &str) -> String {
    match session
        .eval_script(&format!("document.getElementById('{id}').textContent"))
        .unwrap()
    {
        ScriptValue::String(s) => s.to_string(),
        value => panic!("expected text, got {value:?}"),
    }
}

#[test]
fn delegated_live_list_preserves_focus_selection_and_draft_across_another_rows_update() {
    let _logs = ScopedThreadLogDir::new_temp("m16_list");
    let mut session = NavigatorSession::new(RenderOptions::default());
    session
        .load_file(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/live-list/index.html"),
        )
        .unwrap();
    let history = session.back_len();
    let mut window = HeadlessWindow::new(WindowConfig::default()).unwrap();
    click(&mut session, "add");
    let added = element(&mut session, "editor-3");
    session.focus_node(Some(added)).unwrap();
    window.push_events("ação".chars().map(|ch| WindowEvent::TextInput { ch }));
    session.drive_window(&mut window).unwrap();
    session.tick_timers(300).unwrap();
    let editor = element(&mut session, "editor-2");
    session.focus_node(Some(editor)).unwrap();
    window.push_events([
        key(KeyCode::End),
        WindowEvent::TextInput { ch: '!' },
        WindowEvent::ModifiedKeyDown {
            key: KeyCode::Left,
            shift: true,
            control: false,
        },
    ]);
    session.drive_window(&mut window).unwrap();
    session.tick_timers(300).unwrap();
    assert_eq!(text(&mut session, "count-3"), "Characters: 4");
    assert_eq!(text(&mut session, "count-2"), "Characters: 5");
    assert_eq!(session.focused_node(), Some(editor));
    assert_eq!(session.input_value(editor).as_deref(), Some("Coast!"));
    assert!(session
        .last_output()
        .unwrap()
        .framebuffer
        .pixels
        .as_chunks::<4>()
        .0
        .contains(&[176, 210, 252, 255]));
    window.push_event(WindowEvent::TextInput { ch: '?' });
    session.drive_window(&mut window).unwrap();
    assert_eq!(session.input_value(editor).as_deref(), Some("Coast?"));
    click(&mut session, "remove-2");
    session.tick_timers(1000).unwrap();
    assert_eq!(session.pending_timer_count(), 0);
    assert_eq!(session.focused_node(), None);
    assert!(!session.focus_node(Some(editor)).unwrap());
    assert!(session
        .last_output()
        .unwrap()
        .layout_tree
        .find_by_node(editor)
        .is_none());
    assert_eq!(session.input_value(added).as_deref(), Some("ação"));
    assert_eq!(session.back_len(), history);
}

#[test]
fn removing_child_during_bubbling_keeps_dispatch_path_and_remaining_sibling_listeners() {
    let _logs = ScopedThreadLogDir::new_temp("m16_bubbling");
    for scripted in [false, true] {
        let mut session = NavigatorSession::new(RenderOptions::default());
        session
            .load_html_with_images(
                "<section id='outer'><div id='list'><button id='child'>X</button></div></section>",
                Default::default(),
            )
            .unwrap();
        let child = element(&mut session, "child");
        session.focus_node(Some(child)).unwrap();
        session.eval_script(r#"
            let trace = "";
            const list = document.getElementById("list");
            const child = document.getElementById("child");
            child.addEventListener("click", () => { child.remove(); });
            list.addEventListener("click", (e) => { trace = e.target.id + "/" + e.currentTarget.id; e.stopPropagation(); });
            list.addEventListener("click", () => { trace = trace + "/second"; });
            document.getElementById("outer").addEventListener("click", () => { trace = trace + "/outer"; });
        "#).unwrap();
        if scripted {
            session
                .eval_script("child.dispatchEvent(new Event('click', {bubbles: true}));")
                .unwrap();
        } else {
            session
                .dispatch_dom_event(child, ScriptEventKind::Click, None)
                .unwrap();
        }
        assert_eq!(
            session.eval_script("trace").unwrap(),
            ScriptValue::String("child/list/second".into())
        );
        assert_eq!(
            session.eval_script("child.isConnected").unwrap(),
            ScriptValue::Bool(false)
        );
        assert_eq!(session.focused_node(), None);
    }
}

#[test]
fn partial_update_at_node_limit_clears_detached_focus_and_keeps_the_list_usable() {
    let _logs = ScopedThreadLogDir::new_temp("m16_limits");
    let mut options = RenderOptions::default();
    options.limits.max_dom_nodes = 32;
    let mut session = NavigatorSession::new(options);
    session.load_html_with_images("<ul id='list'><li><textarea id='edit'>draft</textarea></li></ul><button id='next'>Next</button>",Default::default()).unwrap();
    let detached = element(&mut session, "edit");
    session.focus_node(Some(detached)).unwrap();
    let error = session
        .eval_script(
            r#"
        const list = document.getElementById("list");
        const editor = document.getElementById("edit");
        const row = editor.parentElement;
        row.remove();
        for (let i = 0; i < 64; i++) { document.createElement("li"); }
    "#,
        )
        .unwrap_err();
    assert_eq!(error.code, "DOM_NODES");
    assert_eq!(session.focused_node(), None);
    assert!(session
        .last_output()
        .unwrap()
        .layout_tree
        .find_by_node(detached)
        .is_none());
    assert_eq!(
        session
            .eval_script("row.contains(editor) && !list.contains(editor)")
            .unwrap(),
        ScriptValue::Bool(true)
    );
    session.eval_script("list.appendChild(row)").unwrap();
    assert!(session.focus_node(Some(detached)).unwrap());
    assert_eq!(session.input_value(detached).as_deref(), Some("draft"));
}
