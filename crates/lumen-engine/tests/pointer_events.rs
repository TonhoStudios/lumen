//! Hit targets under overlapping boxes, including live CSS changes.
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;

fn page() -> NavigatorSession {
    let mut session = NavigatorSession::new(RenderOptions {
        width: 160,
        height: 100,
        ..Default::default()
    });
    session.load_html_with_images(r#"
        <html><head><style>
          body {margin:0}
          #under, #cover {position:absolute; top:0; left:0; width:150px; height:80px}
          #cover {background-color:red; pointer-events:none; z-index:2}
          #pass, #active {display:block; width:60px; height:30px}
          #pass {pointer-events:unset}
          #active {pointer-events:auto}
        </style></head><body>
          <a id="under" href="under.html"></a>
          <div id="cover"><a id="pass" href="pass.html"></a><a id="active" href="active.html"></a></div>
        </body></html>"#, Default::default()).unwrap();
    session
}

#[test]
fn pointer_events_preserve_paint_and_allow_descendant_clicks_to_bubble() {
    let _logs = ScopedThreadLogDir::new_temp("pointer_bubble");
    let mut session = page();
    assert_eq!(
        session.last_output().unwrap().framebuffer.pixel(10, 10),
        Some([255, 0, 0, 255])
    );
    assert_eq!(
        session
            .handle_pointer_move(10.0, 10.0)
            .unwrap()
            .link_href
            .as_deref(),
        Some("under.html")
    );
    assert_eq!(
        session
            .handle_pointer_move(10.0, 45.0)
            .unwrap()
            .link_href
            .as_deref(),
        Some("active.html")
    );
    session
        .eval_script(
            r#"
        var clicks = '';
        document.getElementById('under').addEventListener('click', function(e) {
            e.preventDefault(); clicks += 'under';
        });
        document.getElementById('cover').addEventListener('click', function(e) {
            e.preventDefault(); clicks += ':' + e.target.id;
        });
    "#,
        )
        .unwrap();
    session.handle_click(10.0, 10.0).unwrap();
    session.handle_click(10.0, 45.0).unwrap();
    assert_eq!(
        session.eval_script("clicks").unwrap(),
        ScriptValue::String("under:active".into())
    );
}

#[test]
fn pointer_events_update_script_and_native_targets_without_exposing_bad_values() {
    let logs = ScopedThreadLogDir::new_temp("pointer_live");
    let mut session = page();
    let query = "document.elementFromPoint(10,10).id";
    assert_eq!(
        session
            .eval_script("getComputedStyle(document.getElementById('pass')).pointerEvents")
            .unwrap(),
        ScriptValue::String("none".into())
    );
    assert_eq!(
        session.eval_script(query).unwrap(),
        ScriptValue::String("under".into())
    );
    session.eval_script("document.getElementById('pass').setAttribute('style','pointer-events:initial; pointer-events:invalid-probe')").unwrap();
    assert_eq!(
        session.eval_script(query).unwrap(),
        ScriptValue::String("pass".into())
    );
    assert_eq!(
        session
            .handle_pointer_move(10.0, 10.0)
            .unwrap()
            .link_href
            .as_deref(),
        Some("pass.html")
    );
    session
        .eval_script("document.getElementById('pass').style.visibility = 'hidden'")
        .unwrap();
    assert_eq!(
        session.eval_script(query).unwrap(),
        ScriptValue::String("under".into())
    );
    assert_eq!(
        session
            .handle_pointer_move(10.0, 10.0)
            .unwrap()
            .link_href
            .as_deref(),
        Some("under.html")
    );
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("CSS_POINTER_EVENTS_UNSUPPORTED"));
    assert!(!low.contains("invalid-probe"));
}
