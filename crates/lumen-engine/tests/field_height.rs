//! The automatic height of a text field holds its padding and a line of its text.

use std::collections::HashMap;

use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_script::ScriptValue;

fn height(style: &str) -> f32 {
    let _logs = ScopedThreadLogDir::new_temp("field_height");
    let mut session = NavigatorSession::new(RenderOptions::default());
    let html = format!("<!doctype html><input id=i style='border:1px solid;{style}'>");
    session
        .load_html_with_images(&html, HashMap::new())
        .unwrap();
    let ScriptValue::Element(node) = session.eval_script("document.getElementById('i')").unwrap()
    else {
        panic!("no field");
    };
    let tree = &session.last_output().unwrap().layout_tree;
    tree.find_by_node(node).unwrap().geometry.border_rect.height
}

#[test]
fn padding_adds_to_the_line_of_a_field() {
    let line = "font-size:16px;line-height:20px;";
    for sizing in ["border-box", "content-box"] {
        let tall = height(&format!("{line}box-sizing:{sizing};padding:10px"));
        assert!((tall - 42.0).abs() < 0.01, "{sizing}: {tall}");
    }
    let given = height(&format!(
        "{line}box-sizing:border-box;padding:10px;height:30px"
    ));
    assert!((given - 30.0).abs() < 0.01, "{given}");
}
