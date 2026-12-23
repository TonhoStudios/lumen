//! `::placeholder` styles the hint text of empty fields.

use lumen_engine::{render_html_to_png, RenderOptions};
use lumen_error::ScopedThreadLogDir;

/// The colours of the pixels that are not white in a field with a placeholder.
fn ink(css: &str, field: &str) -> Vec<[u8; 3]> {
    let _logs = ScopedThreadLogDir::new_temp("placeholder");
    let html = format!(
        "<!doctype html><style>body{{margin:0}}input,textarea{{border:0;outline:0;\
         background:#fff;color:#00f;font-size:20px;padding:4px}}{css}</style>{field}"
    );
    let options = RenderOptions {
        width: 200,
        height: 60,
        ..RenderOptions::default()
    };
    let frame = render_html_to_png(&html, &options).unwrap().framebuffer;
    frame
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pixel| [pixel[0], pixel[1], pixel[2]])
        .filter(|pixel| *pixel != [255; 3])
        .collect()
}

const FIELD: &str = "<input placeholder=HHHH>";

#[test]
fn rules_color_the_placeholder() {
    for selector in ["::placeholder", "input::-webkit-input-placeholder"] {
        let ink = ink(&format!("{selector}{{color:#f00}}"), FIELD);
        assert!(ink.contains(&[255, 0, 0]), "{selector}");
    }
    let area = "<textarea placeholder=HHHH></textarea>";
    assert!(ink("::placeholder{color:#f00}", area).contains(&[255, 0, 0]));
    assert!(ink("::placeholder{color:inherit}", FIELD).contains(&[0, 0, 255]));
}

#[test]
fn placeholders_are_gray_unless_colored() {
    for css in ["", "::placeholder{font-style:normal}"] {
        assert!(ink(css, FIELD).contains(&[100, 116, 139]), "{css}");
    }
}

#[test]
fn transparent_placeholders_do_not_show() {
    assert!(!ink("", FIELD).is_empty());
    for css in ["opacity:0", "color:transparent", "visibility:hidden"] {
        let ink = ink(&format!("::placeholder{{{css}}}"), FIELD);
        assert!(ink.is_empty(), "{css}");
    }
}

#[test]
fn the_text_of_a_field_is_not_a_placeholder() {
    let ink = ink(
        "::placeholder{color:#f00}",
        "<input placeholder=HHHH value=HHHH>",
    );
    assert!(ink.contains(&[0, 0, 255]));
    assert!(!ink.contains(&[255, 0, 0]));
}
