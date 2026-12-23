//! `srcset` and `<picture>`: the image shown, its natural size and what scripts read of it.
use lumen_engine::{NavigatorSession, RenderOptions, RenderOutput};
use lumen_error::ScopedThreadLogDir;

/// An image of 20x10 pixels in one color, with no spaces or commas in its address.
fn image(color: &str) -> String {
    format!(
        "data:image/svg+xml;charset=utf-8,%3Csvg%20width='20'%20height='10'%3E\
         %3Crect%20width='20'%20height='10'%20fill='{color}'/%3E%3C/svg%3E"
    )
}

fn load(html: &str) -> NavigatorSession {
    let mut session = NavigatorSession::new(RenderOptions {
        width: 64,
        height: 40,
        ..RenderOptions::default()
    });
    let html = format!("<!doctype html><style>body{{margin:0}}img{{display:block}}</style>{html}");
    session
        .load_html_with_images(&html, Default::default())
        .unwrap();
    session
}

fn pixel(out: &RenderOutput) -> [u8; 3] {
    let start = (3 * out.framebuffer.width as usize + 3) * 4;
    let pixel = &out.framebuffer.pixels[start..start + 3];
    [pixel[0], pixel[1], pixel[2]]
}

fn eval(session: &mut NavigatorSession, source: &str) -> String {
    session.eval_script(source).unwrap().to_js_string()
}

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

#[test]
fn a_lazy_picture_shows_the_source_a_script_gives_it() {
    let _logs = ScopedThreadLogDir::new_temp("lazy_picture");
    let red = image("red");
    let mut session = load(&format!(
        r#"<picture><source media="(max-width: 10px)" srcset="nothing.png">
        <source media="(min-width: 11px)" data-srcset="{red}, other.png 2x"><img></picture>
        <script>
          var seen = [], img = document.querySelector("img");
          img.onload = function () {{ seen.push(img.naturalWidth + "x" + img.naturalHeight); }};
          seen.push(img.complete, img.currentSrc === "");
          setTimeout(function () {{
            var source = document.querySelectorAll("source")[1];
            source.srcset = source.dataset.srcset;
          }}, 5);
        </script>"#
    ));
    session.settle_timers(100, 16).unwrap();
    assert_eq!(pixel(session.last_output().unwrap()), RED);
    assert_eq!(eval(&mut session, "seen.join()"), "true,true,20x10");
    assert_eq!(
        eval(
            &mut session,
            "String(img.currentSrc.startsWith('data:image/svg'))"
        ),
        "true"
    );
}

#[test]
fn the_natural_size_counts_the_density_and_the_choice_follows_the_viewport() {
    let _logs = ScopedThreadLogDir::new_temp("srcset_density");
    let (red, blue) = (image("red"), image("blue"));
    let mut session = load(&format!("<img srcset=\"{red} 2x\">"));
    let size =
        "var r = document.querySelector('img').getBoundingClientRect(); r.width + 'x' + r.height";
    assert_eq!(eval(&mut session, size), "10x5");
    assert_eq!(
        eval(
            &mut session,
            "String(document.querySelector('img').naturalWidth)"
        ),
        "10"
    );

    let mut session = load(&format!(
        "<picture><source media='(min-width: 100px)' srcset=\"{blue}\"><img src=\"{red}\"></picture>"
    ));
    assert_eq!(pixel(session.last_output().unwrap()), RED);
    session.resize(120, 40).unwrap();
    assert_eq!(pixel(session.last_output().unwrap()), BLUE);
}
