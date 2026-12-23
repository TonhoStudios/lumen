//! CSS transforms as pages see them: pixels, `getBoundingClientRect`, `getComputedStyle`,
//! clicks, transitions and animations.

use lumen_engine::{NavigatorSession, RenderOptions, ScriptValue};
use lumen_error::ScopedThreadLogDir;

fn session(css: &str, body: &str) -> NavigatorSession {
    let mut session = NavigatorSession::new(RenderOptions {
        width: 200,
        height: 200,
        ..Default::default()
    });
    let html = format!("<!doctype html><style>body {{ margin: 0 }} {css}</style>{body}");
    session
        .load_html_with_images(&html, Default::default())
        .unwrap();
    session
}

fn eval(session: &mut NavigatorSession, script: &str) -> String {
    match session.eval_script(script).unwrap() {
        ScriptValue::String(text) => text.to_string(),
        other => format!("{other:?}"),
    }
}

/// `x y width height` of the element's bounding rectangle, rounded.
fn bounds(session: &mut NavigatorSession, id: &str) -> String {
    let script = format!(
        "var r = document.getElementById('{id}').getBoundingClientRect();
         [r.left, r.top, r.width, r.height].map(Math.round).join(' ')"
    );
    eval(session, &script)
}

fn pixel(session: &mut NavigatorSession, x: u32, y: u32) -> [u8; 4] {
    let output = session.last_output().unwrap();
    output.framebuffer.pixel(x, y).unwrap()
}

const RED: [u8; 4] = [255, 0, 0, 255];
const WHITE: [u8; 4] = [255; 4];
const BAR: &str = "#a { position: absolute; left: 50px; top: 90px; width: 100px; \
                   height: 20px; background: red }";

#[test]
fn a_turned_box_shows_turned_and_tells_scripts_so() {
    let _logs = ScopedThreadLogDir::new_temp("transform_turned");
    let css = format!("{BAR} #a {{ transform: rotate(90deg) }}");
    let mut page = session(&css, "<div id=a><b id=in></b></div>");
    assert_eq!(pixel(&mut page, 100, 55), RED);
    assert_eq!(pixel(&mut page, 60, 100), WHITE);
    assert_eq!(bounds(&mut page, "a"), "90 50 20 100");
    // The layout size is that of the box itself.
    let size = "var a = document.getElementById('a'); a.offsetWidth + ' ' + a.offsetHeight + \
                ' ' + getComputedStyle(a).width";
    assert_eq!(eval(&mut page, size), "100 20 100px");
    // A script that changes the transform reads the new rectangle at once.
    let straighten = "document.getElementById('a').style.transform = 'none'; 1";
    eval(&mut page, straighten);
    assert_eq!(bounds(&mut page, "a"), "50 90 100 20");
    let halved = "document.getElementById('a').style.transform = 'scale(0.5)'; 1";
    eval(&mut page, halved);
    assert_eq!(bounds(&mut page, "a"), "75 95 50 10");
}

#[test]
fn computed_transforms_are_matrices() {
    let _logs = ScopedThreadLogDir::new_temp("transform_computed");
    let mut page = session(
        "div { width: 100px; height: 50px }
         #turn { transform: rotate(90deg) } #half { transform: translate(-50%, 10px) }
         #skew { transform: skewX(45deg) scale(2) ; transform-origin: right 10px }
         #back { transform: rotate(-30deg) } #bad { transform: rotate(3px) }",
        "<div id=turn></div><div id=half></div><div id=skew></div><div id=back></div>
         <div id=bad></div>",
    );
    let mut read = |id: &str, name: &str| {
        let script = format!("getComputedStyle(document.getElementById('{id}')).{name}");
        eval(&mut page, &script)
    };
    assert_eq!(read("turn", "transform"), "matrix(0, 1, -1, 0, 0, 0)");
    assert_eq!(read("half", "transform"), "matrix(1, 0, 0, 1, -50, 10)");
    assert_eq!(read("skew", "transform"), "matrix(2, 0, 2, 2, 0, 0)");
    assert_eq!(
        read("back", "transform"),
        "matrix(0.866025, -0.5, 0.5, 0.866025, 0, 0)"
    );
    assert_eq!(read("bad", "transform"), "none");
    assert_eq!(read("turn", "transformOrigin"), "50px 25px");
    assert_eq!(read("skew", "transformOrigin"), "100px 10px");
}

#[test]
fn clicks_reach_a_box_where_it_shows() {
    let _logs = ScopedThreadLogDir::new_temp("transform_click");
    let css = format!("{BAR} #a {{ transform: rotate(90deg) }}");
    let mut page = session(
        &css,
        "<div id=a></div><script>var hits = 0;
         document.getElementById('a').addEventListener('click', () => hits++);</script>",
    );
    page.handle_click(60.0, 100.0).unwrap();
    assert_eq!(eval(&mut page, "String(hits)"), "0");
    page.handle_click(100.0, 55.0).unwrap();
    assert_eq!(eval(&mut page, "String(hits)"), "1");
}

#[test]
fn turns_change_over_time() {
    let _logs = ScopedThreadLogDir::new_temp("transform_time");
    let css = format!(
        "{BAR} #a {{ transition: transform 100ms linear }} #a.on {{ transform: rotate(180deg) }}"
    );
    let mut page = session(&css, "<div id=a></div>");
    assert_eq!(pixel(&mut page, 100, 55), WHITE);
    eval(
        &mut page,
        "document.getElementById('a').className = 'on'; 1",
    );
    page.tick_timers(50).unwrap();
    // Halfway the bar stands upright; at the end it lies again.
    assert_eq!(pixel(&mut page, 100, 55), RED);
    assert_eq!(pixel(&mut page, 60, 100), WHITE);
    page.tick_timers(60).unwrap();
    assert_eq!(pixel(&mut page, 100, 55), WHITE);
    assert_eq!(pixel(&mut page, 60, 100), RED);

    // A whole turn, from keyframes, goes all the way around.
    let css = format!(
        "@keyframes spin {{ from {{ transform: rotate(0deg) }} to {{ transform: rotate(360deg) }} }}
         {BAR} #a {{ animation: spin 400ms linear infinite }}"
    );
    let mut page = session(&css, "<div id=a></div>");
    page.tick_timers(100).unwrap();
    assert_eq!(pixel(&mut page, 100, 55), RED);
    page.tick_timers(100).unwrap();
    assert_eq!(pixel(&mut page, 100, 55), WHITE);
}

#[test]
fn drawings_turn_their_shapes_with_styles() {
    let _logs = ScopedThreadLogDir::new_temp("transform_svg");
    let shape = "<svg width=100 height=100 viewBox='0 0 100 100' style='display: block'>\
                 <rect id=r x=10 y=0 width=40 height=10 fill=red /></svg>";
    // Around the start of the drawing, unless an origin says otherwise.
    let mut page = session("#r { transform: rotate(90deg) translateY(-50px) }", shape);
    assert_eq!(pixel(&mut page, 45, 30), RED);
    assert_eq!(pixel(&mut page, 30, 5), WHITE);
    let css = "#r { transform: rotate(90deg); transform-origin: 50% 50% }";
    let mut page = session(css, shape);
    assert_eq!(pixel(&mut page, 95, 30), RED);
}

#[test]
fn individual_properties_move_boxes_as_utility_classes_write_them() {
    let _logs = ScopedThreadLogDir::new_temp("transform_individual");
    let css = "@property --x { syntax: '*'; inherits: false; initial-value: 0 }
        @property --y { syntax: '*'; inherits: false; initial-value: 0 }
        .half { --x: -50%; translate: var(--x) var(--y) }
        #a, #b { position: absolute; left: 50%; top: 0; width: 100%; height: 100% }
        #b { background: red; --y: 20px }
        #c { position: absolute; left: 0; top: 0; width: 40px; height: 20px; scale: 50% 1;
             rotate: 90deg; translate: 10px 10px; transform: translateX(8px) }";
    let mut page = session(
        css,
        "<div id=a class=half><div id=b class=half></div></div><div id=c></div>",
    );
    assert_eq!(bounds(&mut page, "a"), "0 0 200 200");
    assert_eq!(bounds(&mut page, "b"), "0 20 200 200");
    assert_eq!(pixel(&mut page, 5, 30), RED);
    assert_eq!(pixel(&mut page, 195, 10), WHITE);
    assert_eq!(bounds(&mut page, "c"), "20 14 20 20");
    let read = "var s = getComputedStyle(document.getElementById('c'));
        [s.translate, s.rotate, s.scale, getComputedStyle(document.getElementById('b')).translate,
         getComputedStyle(document.body).scale].join('|')";
    assert_eq!(
        eval(&mut page, read),
        "10px 10px|90deg|0.5 1|-50% 20px|none"
    );
}

#[test]
fn individual_properties_animate_and_change_over_time() {
    let _logs = ScopedThreadLogDir::new_temp("transform_individual_time");
    let css = format!(
        "{BAR} #a {{ transition: translate 1000ms }} #a.on {{ translate: 40px }}
         @keyframes grow {{ from {{ scale: 1 }} to {{ scale: 3 }} }}
         #b {{ width: 10px; height: 10px; transform-origin: 0 0; animation: grow 1000ms }}"
    );
    let mut page = session(&css, "<div id=a></div><div id=b></div>");
    eval(
        &mut page,
        "document.getElementById('a').className = 'on'; 1",
    );
    page.tick_timers(500).unwrap();
    assert_eq!(bounds(&mut page, "a"), "70 90 100 20");
    assert_eq!(bounds(&mut page, "b"), "0 0 20 20");
}
