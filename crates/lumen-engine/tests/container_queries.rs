//! `@container` rules follow the size the layout gives their container.
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;

const PAGE: &str = r#"<html><head><style>
  body { margin: 0 }
  .wrap { container-type: inline-size }
  #narrow { width: 200px } #wide { width: 500px }
  .card { height: 20px; background: rgb(255, 0, 0) }
  @container (min-width: 400px) {
    .card { background: rgb(0, 0, 255); height: 40px }
  }
  #sized { container: box / size; width: 120px; height: 80px }
  @container box (orientation: landscape) and (height >= 80px) {
    #inner { width: 50%; height: 10px; background: rgb(0, 128, 0) }
  }
  #shrink { display: inline-block; container-type: inline-size }
</style></head><body>
  <div class="wrap" id="narrow"><div class="card" id="a"></div></div>
  <div class="wrap" id="wide"><div class="card" id="b"></div></div>
  <div id="sized"><div id="inner"></div></div>
  <div id="shrink"><span>text that would widen it</span></div>
</body></html>"#;

fn session(width: u32) -> NavigatorSession {
    let mut session = NavigatorSession::new(RenderOptions {
        width,
        height: 300,
        ..Default::default()
    });
    session
        .load_html_with_images(PAGE, Default::default())
        .unwrap();
    session
}

fn eval(session: &mut NavigatorSession, script: &str) -> String {
    match session.eval_script(script).unwrap() {
        ScriptValue::String(text) => text.to_string(),
        other => format!("{other:?}"),
    }
}

const READ: &str = "['a', 'b', 'inner', 'shrink'].map(function (id) { \
    var e = document.getElementById(id), r = e.getBoundingClientRect(); \
    return getComputedStyle(e).backgroundColor + ' ' + Math.round(r.width) + 'x' + Math.round(r.height); \
}).join(' | ')";

#[test]
fn container_rules_follow_their_container_size() {
    let _logs = ScopedThreadLogDir::new_temp("container_queries_engine");
    let mut page = session(600);
    // The narrow card stays red, the wide one turns blue; the named size container answers
    // orientation and height; an inline-block container is as wide as if it were empty, so
    // each word of its text takes a line of its own.
    assert_eq!(
        eval(&mut page, READ),
        "rgb(255, 0, 0) 200x20 | rgb(0, 0, 255) 500x40 | rgb(0, 128, 0) 60x10 | rgba(0, 0, 0, 0) 0x100"
    );
    let out = page.last_output().unwrap();
    assert_eq!(
        out.framebuffer.pixel(10, 10),
        Some([255, 0, 0, 255]),
        "narrow card"
    );
    assert_eq!(
        out.framebuffer.pixel(10, 30),
        Some([0, 0, 255, 255]),
        "wide card"
    );
}

#[test]
fn container_rules_follow_a_resized_container() {
    let _logs = ScopedThreadLogDir::new_temp("container_queries_resize");
    let mut page = session(600);
    eval(
        &mut page,
        "document.getElementById('narrow').style.width = '450px'; ''",
    );
    page.resize(601, 300).unwrap();
    assert!(
        eval(&mut page, READ).starts_with("rgb(0, 0, 255) 450x40 |"),
        "{}",
        eval(&mut page, READ)
    );
}
