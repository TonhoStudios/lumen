//! `load` and `error` events of `<img>` elements, fired once the engine knows how an image's
//! source turned out.
use lumen_engine::{NavigatorSession, RenderOptions, RenderOutput};
use lumen_error::ScopedThreadLogDir;

fn options() -> RenderOptions {
    RenderOptions {
        width: 64,
        height: 40,
        ..RenderOptions::default()
    }
}

fn pixel(out: &RenderOutput) -> &[u8] {
    let start = (10 * out.framebuffer.width as usize + 10) * 4;
    &out.framebuffer.pixels[start..start + 4]
}

const RED: &str = "data:image/svg+xml,%3Csvg%20width='2'%20height='3'%3E%3Crect%20width='2'%20height='3'%20fill='red'/%3E%3C/svg%3E";
const BROKEN: &str = "data:image/png;base64,!!!";

fn eval(session: &mut NavigatorSession, source: &str) -> String {
    session.eval_script(source).unwrap().to_js_string()
}

#[test]
fn load_hides_a_placeholder_drawn_over_the_image() {
    let _logs = ScopedThreadLogDir::new_temp("image_load_event");
    let html = format!(
        r#"<body style="margin:0">
        <div id="cover" style="position:absolute;left:0;top:0;width:64px;height:40px;background:#888"></div>
        <img id="pic" src="{RED}" style="display:block;width:64px;height:40px">
        <script>
          var pic = document.getElementById("pic");
          window.loads = 0;
          pic.addEventListener("load", function (event) {{
            window.loads++;
            window.bubbles = event.bubbles;
            document.getElementById("cover").remove();
          }});
        </script>"#
    );
    let mut session = NavigatorSession::new(options());
    let out = session
        .load_html_with_images(&html, Default::default())
        .unwrap();
    assert_eq!(pixel(out), &[255, 0, 0, 255]);
    assert_eq!(eval(&mut session, "String(window.loads)"), "1");
    assert_eq!(eval(&mut session, "String(window.bubbles)"), "false");
    assert_eq!(
        eval(
            &mut session,
            "[pic.complete, pic.naturalWidth, pic.naturalHeight].join()"
        ),
        "true,2,3"
    );
    // Later renders do not tell the element again about the same source.
    session.resize(72, 48).unwrap();
    session.settle_timers(50, 16).unwrap();
    assert_eq!(eval(&mut session, "String(window.loads)"), "1");
}

#[test]
fn a_source_that_cannot_be_decoded_fires_error_and_reports_no_size() {
    let _logs = ScopedThreadLogDir::new_temp("image_error_event");
    let html = format!(
        r#"<img id="pic" src="{BROKEN}">
        <script>
          var pic = document.getElementById("pic");
          window.seen = [];
          pic.onload = function () {{ window.seen.push("load"); }};
          pic.onerror = function () {{ window.seen.push("error"); }};
        </script>"#
    );
    let mut session = NavigatorSession::new(options());
    session
        .load_html_with_images(&html, Default::default())
        .unwrap();
    assert_eq!(eval(&mut session, "window.seen.join()"), "error");
    assert_eq!(
        eval(&mut session, "[pic.complete, pic.naturalWidth].join()"),
        "true,0"
    );
}

#[test]
fn a_source_set_by_script_fires_load_for_the_new_image() {
    let _logs = ScopedThreadLogDir::new_temp("image_src_event");
    let mut session = NavigatorSession::new(options());
    session
        .load_html_with_images(
            r#"<img id="pic"><script>
              window.loaded = [];
              document.getElementById("pic").addEventListener("load", function () {
                window.loaded.push(this.naturalWidth);
              });
            </script>"#,
            Default::default(),
        )
        .unwrap();
    assert_eq!(eval(&mut session, "window.loaded.join()"), "");
    session
        .eval_script(&format!(r#"document.getElementById("pic").src = "{RED}";"#))
        .unwrap();
    assert_eq!(eval(&mut session, "window.loaded.join()"), "2");
}
