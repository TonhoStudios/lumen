//! Scripts that change the page and measure it in the same task read the size after the change.
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;

fn load(html: &str) -> NavigatorSession {
    let mut session = NavigatorSession::new(RenderOptions {
        width: 200,
        height: 100,
        ..RenderOptions::default()
    });
    let html = format!(
        "<!doctype html><style>body {{ margin: 0 }} .wide {{ width: 150px; height: 10px }}</style>
         <script>
           function size(e) {{ var r = e.getBoundingClientRect(); return r.width + 'x' + r.height; }}
           function id(name) {{ return document.getElementById(name); }}
         </script>{html}"
    );
    session
        .load_html_with_images(&html, Default::default())
        .unwrap();
    session
}

fn eval(session: &mut NavigatorSession, source: &str) -> String {
    session.eval_script(source).unwrap().to_js_string()
}

#[test]
fn a_new_element_is_measured_in_the_script_that_makes_it() {
    let _logs = ScopedThreadLogDir::new_temp("script_layout_new");
    let mut session = load(
        r#"<div id="host" style="width:120px"></div>
        <script>
          var list = document.createElement("div"), detached = size(list);
          list.innerHTML = "<p style='margin:0;height:20px'></p>";
          id("host").appendChild(list);
          var seen = [detached, size(list), list.offsetWidth, list["clientHeight"],
                      getComputedStyle(list).width, id("host").offsetHeight];
          list.className = "wide";
          seen.push(size(list), list.offsetHeight);
          list.style.display = "none";
          seen.push(size(list), id("host").offsetHeight);
        </script>"#,
    );
    assert_eq!(
        eval(&mut session, "seen.join()"),
        "0x0,120x20,120,20,120px,20,150x10,10,0x0,0"
    );
}

#[test]
fn timers_events_and_new_rules_measure_the_page_as_it_is() {
    let _logs = ScopedThreadLogDir::new_temp("script_layout_later");
    let mut session = load(
        r##"<div id="box">x</div><div id="next" style="height:5px"></div>
        <script>
          var seen = [];
          setTimeout(function () {
            id("box").style.height = "40px";
            seen.push(id("next").offsetTop);
            var sheet = document.createElement("style");
            sheet.textContent = "#box { width: 30px } #box::before { content: ''; display: block; height: 7px }";
            document.head.appendChild(sheet);
            id("box").style.height = "";
            id("box").textContent = "";
            seen.push(size(id("box")), id("next").offsetTop);
          }, 5);
        </script>"##,
    );
    session.settle_timers(50, 16).unwrap();
    assert_eq!(eval(&mut session, "seen.join()"), "40,30x7,7");
    // Between frames too, and after the window changed.
    assert_eq!(
        eval(
            &mut session,
            "id('box').className = 'wide'; id('box').style.width = '50%'; size(id('box'))"
        ),
        "100x10"
    );
    session.resize(300, 100).unwrap();
    assert_eq!(eval(&mut session, "size(id('box'))"), "150x10");
    assert_eq!(
        eval(
            &mut session,
            "id('box').style.width = '10%'; id('box').offsetWidth"
        ),
        "30"
    );
}

#[test]
fn the_page_a_script_measures_uses_its_container_queries() {
    let _logs = ScopedThreadLogDir::new_temp("script_layout_containers");
    let mut session = load(
        r#"<style>#outer { container-type: inline-size; width: 180px }
          #inner { height: 10px } @container (max-width: 100px) { #inner { height: 30px } }</style>
        <div id="outer"><div id="inner"></div></div>
        <script>
          var seen = [id("inner").offsetHeight];
          id("outer").style.width = "90px";
          seen.push(id("inner").offsetHeight, getComputedStyle(id("inner")).height);
        </script>"#,
    );
    assert_eq!(eval(&mut session, "seen.join()"), "10,30,30px");
}
