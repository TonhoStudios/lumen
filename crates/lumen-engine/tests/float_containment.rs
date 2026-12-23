//! Boxes that hold the floats inside them: items of flex and grid containers and `flow-root`.
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;

#[test]
fn flex_items_grid_items_and_flow_roots_hold_their_floats() {
    let _logs = ScopedThreadLogDir::new_temp("float_containment");
    let html = r#"<!doctype html><style>
          body { margin: 0 }
          .row { display: flex } .column { display: flex; flex-direction: column }
          .grid { display: grid } .root { display: flow-root } .none { display: contents }
          b { float: left; width: 30px; height: 50px }
        </style>
        <div id="row" class="row"><div id="in-row"><b></b></div></div>
        <div id="column" class="column"><div><b></b></div></div>
        <div id="grid" class="grid"><div><b></b></div></div>
        <div id="boxless" class="row"><div class="none"><div><b></b></div></div></div>
        <div id="root" class="root"><b></b></div>
        <div id="shadow" class="row"></div>
        <div id="nested" class="row"><div><div id="plain"><b></b></div></div></div>
        <div id="after">x</div>
        <script>
          var host = document.createElement("div");
          host.innerHTML = "<div><b></b></div>";
          document.getElementById("shadow").appendChild(host);
          host.attachShadow({ mode: "open" }).innerHTML =
            "<div style='display:flex'><slot></slot></div>";
        </script>"#;
    let mut session = NavigatorSession::new(RenderOptions {
        width: 200,
        height: 100,
        ..RenderOptions::default()
    });
    session
        .load_html_with_images(html, Default::default())
        .unwrap();
    let measured = session
        .eval_script(
            r#"["row", "in-row", "column", "grid", "boxless", "root", "shadow", "nested", "plain"]
            .map(function (id) {
              return id + " " + document.getElementById(id).getBoundingClientRect().height;
            }).join(", ") + ", after " + document.getElementById("after").getBoundingClientRect().top
            + ", " + getComputedStyle(document.getElementById("root")).display"#,
        )
        .unwrap()
        .to_js_string();
    // A plain block inside an item still does not hold its floats.
    assert_eq!(
        measured,
        "row 50, in-row 50, column 50, grid 50, boxless 50, root 50, shadow 50, nested 50, \
         plain 0, after 350, flow-root"
    );
}
