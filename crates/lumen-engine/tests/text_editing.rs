use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;
use lumen_window::{HeadlessWindow, KeyCode, WindowConfig, WindowEvent};

fn press(key: KeyCode) -> WindowEvent {
    WindowEvent::KeyDown { key, alt: false }
}

fn modified(key: KeyCode, shift: bool, control: bool) -> WindowEvent {
    WindowEvent::ModifiedKeyDown {
        key,
        shift,
        control,
    }
}

fn drive(
    session: &mut NavigatorSession,
    window: &mut HeadlessWindow,
    events: impl IntoIterator<Item = WindowEvent>,
) {
    for event in events {
        window.push_event(event);
    }
    session.drive_window(window).unwrap();
}

fn typing(text: &str) -> impl Iterator<Item = WindowEvent> + '_ {
    text.chars().map(|ch| WindowEvent::TextInput { ch })
}

#[test]
fn edit_accented_word_across_keyboard_render_and_dom() {
    let _logs = ScopedThreadLogDir::new_temp("m14_edit");
    let mut session = NavigatorSession::new(RenderOptions::default());
    let mut window = HeadlessWindow::new(WindowConfig::default()).unwrap();
    session
        .load_html_with_images(
            "<textarea id='editor'></textarea><button>Next</button>",
            Default::default(),
        )
        .unwrap();
    drive(&mut session, &mut window, [press(KeyCode::Tab)]);
    let id = session.focused_node().unwrap();
    drive(
        &mut session,
        &mut window,
        typing("ação")
            .chain([press(KeyCode::Enter)])
            .chain(typing("café")),
    );
    assert_eq!(session.input_value(id).as_deref(), Some("ação\ncafé"));
    drive(
        &mut session,
        &mut window,
        [
            press(KeyCode::Up),
            press(KeyCode::End),
            modified(KeyCode::Left, true, true),
        ],
    );
    let pixels = &session.last_output().unwrap().framebuffer.pixels;
    assert!(
        pixels.as_chunks::<4>().0.contains(&[176, 210, 252, 255]),
        "selection must be painted"
    );
    drive(&mut session, &mut window, typing("edição"));
    assert_eq!(
        session
            .eval_script("document.getElementById('editor').value")
            .unwrap(),
        ScriptValue::String("edição\ncafé".into())
    );
    drive(&mut session, &mut window, [press(KeyCode::Delete)]);
    assert_eq!(session.input_value(id).as_deref(), Some("ediçãocafé"));
    drive(&mut session, &mut window, [press(KeyCode::Backspace)]);
    assert_eq!(session.input_value(id).as_deref(), Some("ediçãcafé"));
    session
        .eval_script("document.getElementById('editor').value = 'a';")
        .unwrap();
    drive(&mut session, &mut window, typing("ã"));
    assert_eq!(
        session
            .eval_script("document.getElementById('editor').value")
            .unwrap(),
        ScriptValue::String("aã".into())
    );
}

#[test]
fn rejected_replacement_preserves_selection_and_readonly_text() {
    let _logs = ScopedThreadLogDir::new_temp("m14_limit");
    let mut options = RenderOptions::default();
    options.limits.max_form_text_bytes = 4;
    let mut session = NavigatorSession::new(options);
    let mut window = HeadlessWindow::new(WindowConfig::default()).unwrap();
    session
        .load_html_with_images(
            "<textarea>abcç</textarea><textarea readonly>fixo</textarea>",
            Default::default(),
        )
        .unwrap();
    drive(
        &mut session,
        &mut window,
        [press(KeyCode::Tab), modified(KeyCode::Left, true, false)],
    );
    let id = session.focused_node().unwrap();
    drive(&mut session, &mut window, typing("🦀"));
    assert_eq!(session.input_value(id).as_deref(), Some("abcç"));
    drive(&mut session, &mut window, typing("z"));
    assert_eq!(session.input_value(id).as_deref(), Some("abcz"));
    drive(
        &mut session,
        &mut window,
        [press(KeyCode::Tab), press(KeyCode::Backspace)]
            .into_iter()
            .chain(typing("x")),
    );
    assert_eq!(
        session
            .input_value(session.focused_node().unwrap())
            .as_deref(),
        Some("fixo")
    );
}
