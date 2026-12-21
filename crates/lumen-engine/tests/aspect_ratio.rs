//! `aspect-ratio` sizes boxes from one dimension and their preferred ratio.
use std::collections::HashMap;

use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_layout::LayoutImage;
use lumen_script::ScriptValue;

fn sizes(html: &str, ids: &[&str]) -> String {
    sizes_with_images(html, ids, HashMap::new())
}

fn sizes_with_images(html: &str, ids: &[&str], images: HashMap<String, LayoutImage>) -> String {
    let mut session = NavigatorSession::new(RenderOptions {
        width: 400,
        height: 300,
        ..Default::default()
    });
    session.load_html_with_images(html, images).unwrap();
    let list = ids
        .iter()
        .map(|id| format!("'{id}'"))
        .collect::<Vec<_>>()
        .join(",");
    let script = format!(
        "[{list}].map(function (id) {{ var r = document.getElementById(id).getBoundingClientRect(); \
         return Math.round(r.width) + 'x' + Math.round(r.height); }}).join(' ')"
    );
    match session.eval_script(&script).unwrap() {
        ScriptValue::String(text) => text.to_string(),
        other => format!("{other:?}"),
    }
}

#[test]
fn aspect_ratio_derives_the_missing_dimension() {
    let _logs = ScopedThreadLogDir::new_temp("aspect_ratio_dimension");
    let got = sizes(
        r#"<html><head><style>
          body { margin: 0; width: 320px }
          div { display: block }
          #wide { aspect-ratio: 16 / 9 }
          #square { aspect-ratio: 1; width: 50px; padding: 5px }
          #border { aspect-ratio: 2; width: 100px; padding: 10px; box-sizing: border-box }
          #tall { aspect-ratio: 1 / 2; height: 60px }
          #fixed { aspect-ratio: 4; width: 40px; height: 30px }
          #inline { display: inline-block; aspect-ratio: 3 / 1; height: 20px }
          #off { aspect-ratio: 0 / 1; width: 10px }
          #inner { height: 100% }
        </style></head><body>
          <div id="wide"><div id="inner"></div></div>
          <div id="square"></div><div id="border"></div><div id="tall"></div>
          <div id="fixed"></div><span id="inline"></span><div id="off"></div>
        </body></html>"#,
        &[
            "wide", "inner", "square", "border", "tall", "fixed", "inline", "off",
        ],
    );
    assert_eq!(
        got, "320x180 320x180 60x60 100x50 30x60 40x30 60x20 10x0",
        "derived sizes"
    );
}

#[test]
fn aspect_ratio_boxes_grow_to_fit_their_content_unless_clipped() {
    let _logs = ScopedThreadLogDir::new_temp("aspect_ratio_content");
    let got = sizes(
        r#"<html><head><style>
          body { margin: 0; width: 100px }
          .r { aspect-ratio: 4 }
          .tall { height: 80px }
          #clipped { overflow: hidden }
        </style></head><body>
          <div id="grows" class="r"><div class="tall"></div></div>
          <div id="clipped" class="r"><div class="tall"></div></div>
          <div id="short" class="r"><div style="height: 5px"></div></div>
        </body></html>"#,
        &["grows", "clipped", "short"],
    );
    assert_eq!(got, "100x80 100x25 100x25");
}

#[test]
fn aspect_ratio_reshapes_replaced_elements() {
    let _logs = ScopedThreadLogDir::new_temp("aspect_ratio_replaced");
    // A 200x100 image: its natural ratio is 2.
    let images = HashMap::from([(
        "wide.png".to_string(),
        LayoutImage::new(200, 100, vec![0; 200 * 100 * 4]),
    )]);
    let got = sizes_with_images(
        r#"<html><head><style>
          body { margin: 0 }
          img { display: block; width: 100px }
          #over { aspect-ratio: 1 }
          #auto { aspect-ratio: auto 1 }
          #fallback { aspect-ratio: auto 4 }
        </style></head><body>
          <img id="natural" src="wide.png"><img id="over" src="wide.png">
          <img id="auto" src="wide.png"><img id="fallback">
        </body></html>"#,
        &["natural", "over", "auto", "fallback"],
        images,
    );
    assert_eq!(got, "100x50 100x100 100x50 100x25");
}

#[test]
fn aspect_ratio_sizes_grid_and_flex_items() {
    let _logs = ScopedThreadLogDir::new_temp("aspect_ratio_items");
    let got = sizes(
        r#"<html><head><style>
          body { margin: 0 }
          #grid { display: grid; grid-template-columns: 100px 60px; width: 160px }
          #grid > div { aspect-ratio: 1 }
          #flex { display: flex; width: 300px }
          #flex > div { width: 80px; aspect-ratio: 2 }
        </style></head><body>
          <div id="grid"><div id="g1"></div><div id="g2"></div></div>
          <div id="flex"><div id="f1"></div></div>
        </body></html>"#,
        &["g1", "g2", "grid", "f1", "flex"],
    );
    assert_eq!(got, "100x100 60x60 160x100 80x40 300x40");
}

#[test]
fn computed_aspect_ratio_is_serialized() {
    let _logs = ScopedThreadLogDir::new_temp("aspect_ratio_computed");
    let mut session = NavigatorSession::new(RenderOptions {
        width: 200,
        height: 100,
        ..Default::default()
    });
    session
        .load_html_with_images(
            r#"<div id="a" style="aspect-ratio: 2 / 1"></div><div id="b" style="aspect-ratio: auto 4"></div><div id="c"></div>"#,
            HashMap::new(),
        )
        .unwrap();
    let got = session
        .eval_script(
            "['a','b','c'].map(function (id) { return getComputedStyle(document.getElementById(id)).aspectRatio; }).join('|')",
        )
        .unwrap();
    assert_eq!(got, ScriptValue::String("2 / 1|auto 4 / 1|auto".into()));
}
