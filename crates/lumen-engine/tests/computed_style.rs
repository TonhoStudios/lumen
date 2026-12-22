//! `getComputedStyle` and `display: contents` as pages read and use them.
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;

fn session(html: &str) -> NavigatorSession {
    let mut session = NavigatorSession::new(RenderOptions {
        width: 200,
        height: 120,
        ..Default::default()
    });
    session
        .load_html_with_images(html, Default::default())
        .unwrap();
    session
}

fn eval(session: &mut NavigatorSession, script: &str) -> String {
    match session.eval_script(script).unwrap() {
        ScriptValue::String(text) => text.to_string(),
        other => format!("{other:?}"),
    }
}

#[test]
fn computed_styles_give_resolved_values() {
    let _logs = ScopedThreadLogDir::new_temp("computed_style_values");
    let mut page = session(
        r#"<html><head><style>
          body { margin: 0; color: rgb(10, 20, 30); font-size: 20px; --gap: 4px }
          #box { width: 100px; padding: 0 10px; border: 2px solid; display: inline-flex;
                 background-color: rgba(0, 0, 255, 0.5); position: relative; z-index: 3;
                 flex-flow: column-reverse wrap-reverse; justify-content: space-between;
                 align-items: center }
          li { display: list-item }
          #wrap { display: contents }
          #hidden { display: none; width: 50% }
        </style></head><body>
          <div id="box">x</div><ul><li id="item">a</li></ul>
          <div id="wrap"><span id="inner">y</span></div><div id="hidden"></div>
        </body></html>"#,
    );
    let read = |page: &mut NavigatorSession, id: &str, property: &str| {
        eval(
            page,
            &format!("getComputedStyle(document.getElementById('{id}')).{property}"),
        )
    };
    assert_eq!(read(&mut page, "box", "display"), "inline-flex");
    assert_eq!(read(&mut page, "item", "display"), "list-item");
    assert_eq!(read(&mut page, "wrap", "display"), "contents");
    assert_eq!(read(&mut page, "hidden", "display"), "none");
    // Inherited values, as the parent computes them.
    assert_eq!(read(&mut page, "inner", "color"), "rgb(10, 20, 30)");
    assert_eq!(read(&mut page, "inner", "fontSize"), "20px");
    assert_eq!(
        read(&mut page, "box", "backgroundColor"),
        "rgba(0, 0, 255, 0.5)"
    );
    assert_eq!(read(&mut page, "box", "zIndex"), "3");
    assert_eq!(read(&mut page, "box", "flexDirection"), "column-reverse");
    assert_eq!(read(&mut page, "box", "flexWrap"), "wrap-reverse");
    assert_eq!(read(&mut page, "box", "justifyContent"), "space-between");
    assert_eq!(read(&mut page, "box", "alignItems"), "center");
    assert_eq!(read(&mut page, "item", "flexDirection"), "row");
    assert_eq!(read(&mut page, "item", "alignSelf"), "auto");
    assert_eq!(read(&mut page, "item", "zIndex"), "auto");
    // The used width of the content box once laid out; the specified one without a box.
    assert_eq!(read(&mut page, "box", "width"), "100px");
    assert_eq!(read(&mut page, "hidden", "width"), "50%");
    assert_eq!(
        eval(
            &mut page,
            "getComputedStyle(document.getElementById('box')).getPropertyValue('padding-left')"
        ),
        "10px"
    );
    assert_eq!(
        eval(
            &mut page,
            "getComputedStyle(document.body).getPropertyValue('--gap').trim()"
        ),
        "4px"
    );
    // Styles follow changes made by scripts.
    assert_eq!(
        eval(
            &mut page,
            "var b = document.getElementById('box'); b.style.display = 'block'; \
             b.style.color = 'red'; [getComputedStyle(b).display, getComputedStyle(b).color].join()"
        ),
        "block,rgb(255, 0, 0)"
    );
    // An element outside the document has the initial values.
    assert_eq!(
        eval(
            &mut page,
            "getComputedStyle(document.createElement('div')).display"
        ),
        "inline"
    );
}

#[test]
fn display_contents_lifts_children_into_the_parent_box() {
    let _logs = ScopedThreadLogDir::new_temp("display_contents");
    let mut page = session(
        r#"<html><head><style>
          body { margin: 0 }
          #row { display: flex }
          #wrap { display: contents; background: red; padding: 30px; border: 5px solid red }
          .cell { width: 50px; height: 40px; background: rgb(0, 128, 0) }
        </style></head><body>
          <div id="row"><div id="wrap"><div class="cell" id="a"></div><div class="cell" id="b"></div></div></div>
        </body></html>"#,
    );
    let output = page.last_output().unwrap();
    // The two cells are flex items of the row, side by side.
    assert_eq!(output.framebuffer.pixel(25, 20), Some([0, 128, 0, 255]));
    assert_eq!(output.framebuffer.pixel(75, 20), Some([0, 128, 0, 255]));
    // The wrapper has no box: none of its background, padding or border is drawn.
    assert_eq!(
        output.framebuffer.pixel(150, 20),
        Some([255, 255, 255, 255])
    );
    assert_eq!(output.framebuffer.pixel(25, 60), Some([255, 255, 255, 255]));
    assert_eq!(
        eval(
            &mut page,
            "[document.getElementById('b').getBoundingClientRect().left, \
              document.getElementById('wrap').getClientRects().length].join()"
        ),
        "50,0"
    );
}

#[test]
fn min_max_and_clamp_resolve_percentages_against_their_container() {
    let _logs = ScopedThreadLogDir::new_temp("bounded_lengths");
    let mut page = session(
        r#"<html><head><style>
          body { margin: 0 }
          #outer { width: 200px; font-size: 10px }
          #min { width: min(50%, 300px); height: 4px }
          #max { width: max(10%, 3em); height: 4px }
          #clamp { width: clamp(20px, 30%, 50px); height: 4px }
          #em { width: min(2em, 300px); height: 4px }
          #pad { padding-left: max(5%, 15px); height: 4px }
          #three { width: min(90%, 150px, 120px); height: 4px }
          #margin { margin-left: max(10%, 40px); max-width: min(100%, 60px); height: 4px }
        </style></head><body><div id="outer">
          <div id="min"></div><div id="max"></div><div id="clamp"></div>
          <div id="em"></div><div id="pad"></div><div id="three"></div><div id="margin"></div>
        </div></body></html>"#,
    );
    let width = |page: &mut NavigatorSession, id: &str| {
        eval(
            page,
            &format!("String(document.getElementById('{id}').getBoundingClientRect().width)"),
        )
    };
    assert_eq!(width(&mut page, "min"), "100");
    assert_eq!(width(&mut page, "max"), "30");
    assert_eq!(width(&mut page, "clamp"), "50");
    // Lengths in ems use the element's font size, not a guess.
    assert_eq!(width(&mut page, "em"), "20");
    assert_eq!(
        eval(
            &mut page,
            "getComputedStyle(document.getElementById('pad')).paddingLeft"
        ),
        "15px"
    );
    assert_eq!(width(&mut page, "three"), "120");
    assert_eq!(width(&mut page, "margin"), "60");
    assert_eq!(
        eval(
            &mut page,
            "String(document.getElementById('margin').getBoundingClientRect().left)"
        ),
        "40"
    );
}

#[test]
fn relative_colors_resolve_through_custom_properties() {
    let _logs = ScopedThreadLogDir::new_temp("computed_style_relative_color");
    let mut page = session(
        r#"<html><head><style>
          :root { --brand: rgb(200 100 50) }
          #a { color: rgb(from var(--brand) r g b / 50%);
               background-color: hsl(from var(--brand) h s calc(l + 100)) }
        </style></head><body><p id="a">x</p></body></html>"#,
    );
    assert_eq!(
        eval(
            &mut page,
            "var s = getComputedStyle(document.getElementById('a')); s.color + '|' + s.backgroundColor"
        ),
        "rgba(200, 100, 50, 0.5)|rgb(255, 255, 255)"
    );
}

#[test]
fn pseudo_elements_have_their_own_computed_style() {
    let _logs = ScopedThreadLogDir::new_temp("computed_style_pseudo");
    let mut page = session(
        r#"<html><head><style>
          #badge { color: rgb(1, 2, 3); font-size: 10px }
          #badge::before { content: "say \"hi\""; color: rgb(200, 0, 0); display: block }
          #badge:after { content: none }
          #plain::after { width: 7px }
        </style></head><body>
          <span id="badge">x</span><span id="plain">y</span>
        </body></html>"#,
    );
    let read = |page: &mut NavigatorSession, id: &str, pseudo: &str, property: &str| {
        eval(
            page,
            &format!("getComputedStyle(document.getElementById('{id}'), {pseudo}).{property}"),
        )
    };
    assert_eq!(
        read(&mut page, "badge", "'::before'", "content"),
        r#""say \"hi\"""#
    );
    assert_eq!(
        read(&mut page, "badge", "':before'", "color"),
        "rgb(200, 0, 0)"
    );
    assert_eq!(read(&mut page, "badge", "'::BEFORE'", "display"), "block");
    // Inherited from the element.
    assert_eq!(read(&mut page, "badge", "'::before'", "fontSize"), "10px");
    assert_eq!(read(&mut page, "badge", "'::after'", "content"), "none");
    assert_eq!(
        read(&mut page, "badge", "'::after'", "color"),
        "rgb(1, 2, 3)"
    );
    assert_eq!(read(&mut page, "plain", "'::after'", "content"), "none");
    // The element itself, and names that are not a pseudo-element.
    assert_eq!(read(&mut page, "badge", "null", "content"), "normal");
    assert_eq!(
        read(&mut page, "badge", "'before'", "color"),
        "rgb(1, 2, 3)"
    );
    assert_eq!(
        read(&mut page, "badge", "':::before'", "color"),
        "rgb(1, 2, 3)"
    );
}

#[test]
fn computed_images_are_serialized() {
    let _logs = ScopedThreadLogDir::new_temp("computed_style_images");
    let mut page = session(
        r#"<style>
          #g { background-image: linear-gradient(90deg, #f00 0%, rgba(0,0,0,0) 100%) }
          #d { background: linear-gradient(red, blue) }
          #o { object-fit: cover }
        </style><div id="g"></div><div id="d"></div><img id="o"><p id="n"></p>"#,
    );
    let mut read = |id: &str, property: &str| {
        eval(
            &mut page,
            &format!("getComputedStyle(document.getElementById('{id}')).{property}"),
        )
    };
    assert_eq!(
        read("g", "backgroundImage"),
        "linear-gradient(90deg, rgb(255, 0, 0) 0%, rgba(0, 0, 0, 0) 100%)"
    );
    assert_eq!(
        read("d", "backgroundImage"),
        "linear-gradient(rgb(255, 0, 0) 0%, rgb(0, 0, 255) 100%)"
    );
    assert_eq!(read("n", "backgroundImage"), "none");
    assert_eq!(read("n", "maskImage"), "none");
    assert_eq!(read("o", "objectFit"), "cover");
    assert_eq!(read("n", "objectFit"), "fill");
}
