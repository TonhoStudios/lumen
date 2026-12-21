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
                 background-color: rgba(0, 0, 255, 0.5); position: relative; z-index: 3 }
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
