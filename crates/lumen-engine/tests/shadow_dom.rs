//! Shadow DOM end to end: a shadow tree attached by a script is styled with its own sheets
//! and rendered in place of the host's children, with light children shown through slots.
use lumen_dom::NodeId;
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;

fn node(session: &mut NavigatorSession, expr: &str) -> NodeId {
    match session.eval_script(expr).unwrap() {
        ScriptValue::Element(node) => node,
        other => panic!("{expr} gave {other:?}"),
    }
}

fn width(session: &NavigatorSession, node: NodeId) -> Option<f32> {
    session
        .last_output()
        .unwrap()
        .layout_tree
        .find_by_node(node)
        .map(|b| b.geometry.border_rect.width)
}

#[test]
fn shadow_tree_renders_with_scoped_styles_and_slotted_light_children() {
    let _logs = ScopedThreadLogDir::new_temp("shadow_dom_render");
    let mut session = NavigatorSession::new(RenderOptions::default());
    session
        .load_html_with_images(
            "<style>p { width: 50px } .card { width: 80px }</style>\
             <div id='host'><p id='light' slot='title'>Slotted</p>\
             <p id='unassigned' slot='nowhere'>Hidden</p></div>\
             <p id='outside'>Outside</p>",
            Default::default(),
        )
        .unwrap();
    session
        .eval_script(
            "const root = document.getElementById('host').attachShadow({ mode: 'open' });\
             root.innerHTML = '<style>p { width: 120px } :host { width: 300px }</style>' +\
               '<p id=\"inner\" class=\"card\">Inner</p><slot name=\"title\"></slot>';",
        )
        .unwrap();
    let host = node(&mut session, "document.getElementById('host')");
    let inner = node(
        &mut session,
        "document.getElementById('host').shadowRoot.querySelector('#inner')",
    );
    let light = node(&mut session, "document.getElementById('light')");
    let unassigned = node(&mut session, "document.getElementById('unassigned')");
    let outside = node(&mut session, "document.getElementById('outside')");

    assert_eq!(
        width(&session, host),
        Some(300.0),
        "`:host` rule reaches the host"
    );
    assert_eq!(
        width(&session, inner),
        Some(120.0),
        "shadow sheet applies inside, the page's `p` and `.card` rules do not"
    );
    assert_eq!(
        width(&session, light),
        Some(50.0),
        "slotted child keeps page styles"
    );
    assert_eq!(
        width(&session, outside),
        Some(50.0),
        "shadow sheet stays inside"
    );
    assert_eq!(
        width(&session, unassigned),
        None,
        "unassigned light child is not rendered"
    );
}
