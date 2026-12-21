//! `::before` and `::after` boxes take part in the layout of their container.
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;

#[test]
fn pseudo_elements_of_a_grid_are_grid_items() {
    let _logs = ScopedThreadLogDir::new_temp("grid_pseudo_items");
    let mut session = NavigatorSession::new(RenderOptions {
        width: 240,
        height: 160,
        ..Default::default()
    });
    let out = session
        .load_html_with_images(
            r#"<html><head><style>
              body { margin: 0 }
              #grid { display: grid; grid-template-columns: 100px 100px; grid-auto-rows: 50px;
                      position: relative; width: 200px }
              #grid::before { content: ""; background: rgb(255, 0, 0) }
              #grid::after { content: ""; background: rgb(0, 128, 0); grid-column: 2 }
              #child { background: rgb(0, 0, 255) }
              #pinned { display: grid; position: relative; width: 200px; height: 20px }
              #pinned::after { content: ""; position: absolute; right: 0; top: 0;
                               width: 10px; height: 10px; background: rgb(255, 255, 0) }
            </style></head><body>
              <div id="grid"><div id="child"></div></div><div id="pinned"></div>
            </body></html>"#,
            Default::default(),
        )
        .unwrap();
    let fb = &out.framebuffer;
    // ::before fills the first cell, the child the second, ::after the second
    // column of the next row.
    assert_eq!(fb.pixel(50, 25), Some([255, 0, 0, 255]), "::before");
    assert_eq!(fb.pixel(150, 25), Some([0, 0, 255, 255]), "child");
    assert_eq!(fb.pixel(150, 75), Some([0, 128, 0, 255]), "::after");
    assert_eq!(fb.pixel(50, 75), Some([255, 255, 255, 255]), "empty cell");
    // A positioned pseudo-element leaves the grid's flow.
    assert_eq!(
        fb.pixel(195, 105),
        Some([255, 255, 0, 255]),
        "positioned ::after"
    );
    let child = session
        .eval_script(
            "var r = document.getElementById('child').getBoundingClientRect(); \
             r.left + ',' + r.top + ' ' + document.getElementById('grid').getBoundingClientRect().height",
        )
        .unwrap();
    assert_eq!(child, ScriptValue::String("100,0 100".into()));
}
