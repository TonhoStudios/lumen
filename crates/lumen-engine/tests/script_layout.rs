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
fn intersection_observers_reveal_content_and_stop_when_idle() {
    let _logs = ScopedThreadLogDir::new_temp("intersections");
    let mut session = load(
        r#"<div id="pad" style="height:90px"></div><div id="target"
        style="height:20px;opacity:0">hello</div><script>
      var seen=[], observer = new IntersectionObserver(function(entries, source) {
        var e = entries[0];
        seen.push([entries.length, e instanceof IntersectionObserverEntry,
          source === observer, e.target.id, e.isIntersecting, e.intersectionRatio].join());
        if (e.isIntersecting) e.target.style.opacity = '1';
      }, {threshold:[1, .5, 0]});
      observer.observe(id('target')); observer.observe(id('target'));
    </script>"#,
    );
    assert_eq!(eval(&mut session, "seen.length"), "0");
    assert!(session.settle_timers(80, 16).unwrap().is_empty());
    assert_eq!(
        eval(&mut session, "seen.join()"),
        "1,true,true,target,true,0.5"
    );
    assert_eq!(
        eval(&mut session, "getComputedStyle(id('target')).opacity"),
        "1"
    );
    assert_eq!(session.pending_timer_count(), 0);
    eval(&mut session, "id('pad').style.height='101px'");
    assert!(session.settle_timers(48, 16).unwrap().is_empty());
    assert_eq!(eval(&mut session, "seen[1]"), "1,true,true,target,false,0");
    eval(
        &mut session,
        "observer.unobserve(id('target')); id('pad').style.height='0px'",
    );
    assert!(session.settle_timers(48, 16).unwrap().is_empty());
    assert_eq!(eval(&mut session, "seen.length"), "2");
}

#[test]
fn intersection_margins_and_draining_records_respect_visibility() {
    let _logs = ScopedThreadLogDir::new_temp("intersections_margin");
    let mut session = load(
        r#"<div style="height:105px"></div><div id="target" style="height:10px"></div>
        <div id="hidden" style="display:none"></div><script>
        var calls=0, io=new IntersectionObserver(()=>calls++, {rootMargin:'0px 0px 10% 0px'});
        io.observe(id('target')); io.observe(id('hidden'));
        </script>"#,
    );
    session.tick_timers(16).unwrap();
    assert_eq!(
        eval(
            &mut session,
            "io.takeRecords().map(e=>e.isIntersecting).join()"
        ),
        "true,false"
    );
    session.tick_timers(16).unwrap();
    assert_eq!(eval(&mut session, "calls"), "0");
    assert_eq!(eval(&mut session, "let errors=[]; for(const f of [()=>io.observe(null),()=>new IntersectionObserver(()=>{}, {threshold:2}),()=>new IntersectionObserver(()=>{}, {rootMargin:'bad'})]) { try { f() } catch(e){ errors.push(e.name) } } errors.join()"),"TypeError,RangeError,SyntaxError");
}

#[test]
fn viewport_scroll_and_resize_resample_observed_targets() {
    let _logs = ScopedThreadLogDir::new_temp("intersection_scroll");
    let mut session = load(
        r#"<div style="height:140px"></div><div id="target" style="height:30px"></div>
        <div style="height:300px"></div><script>
        var hits=[], io=new IntersectionObserver(entries=>hits.push(entries[0].isIntersecting));
        io.observe(id('target'));</script>"#,
    );
    session.settle_timers(48, 16).unwrap();
    session.scroll_by(0.0, 60.0).unwrap();
    session.settle_timers(48, 16).unwrap();
    session.resize(200, 50).unwrap();
    session.settle_timers(48, 16).unwrap();
    assert_eq!(eval(&mut session, "hits.join()"), "false,true,false");
}

#[test]
fn intersection_registration_limit_is_released_on_disconnect() {
    let logs = ScopedThreadLogDir::new_temp("intersection_limit");
    let mut options = RenderOptions::default();
    options.limits.max_mutation_observers = 1;
    let mut session = NavigatorSession::new(options);
    session
        .load_html_with_images("<body>ok</body>", Default::default())
        .unwrap();
    assert_eq!(eval(&mut session, "var a = new IntersectionObserver(()=>{}), b = new IntersectionObserver(()=>{}), error = ''; \
             a.observe(document.body); try { b.observe(document.body); } catch(e) { error = e.name; } \
             a.disconnect(); b.observe(document.body); error;"), "RangeError");
    let log = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
    assert_eq!(log.matches("SCRIPT_INTERSECTION_LIMIT").count(), 1);
}

#[test]
fn consuming_the_session_preserves_the_final_pixel_buffers() {
    let _logs = ScopedThreadLogDir::new_temp("transfer_last_frame");
    assert!(NavigatorSession::new(RenderOptions::default())
        .into_last_output()
        .is_none());
    let session = load("<p>last frame</p>");
    let previous = session.last_output().unwrap();
    let pixels = previous.framebuffer.pixels.as_ptr();
    let png = previous.png_data.as_ptr();
    let output = session.into_last_output().unwrap();
    assert_eq!(output.framebuffer.pixels.as_ptr(), pixels);
    assert_eq!(output.png_data.as_ptr(), png);
    assert!(!output.png_data.is_empty());
}

#[test]
fn settling_keeps_frame_order_microtasks_and_partial_final_steps() {
    let _logs = ScopedThreadLogDir::new_temp("settle_frames");
    let mut session = load(
        r#"<script>
        var order = [];
        requestAnimationFrame(t => {
            order.push(t);
            Promise.resolve().then(() => order.push('micro'));
            requestAnimationFrame(t => order.push(t));
        });
        setTimeout(() => order.push('last'), 35);
        setTimeout(() => order.push('later'), 36);
    </script>"#,
    );
    assert!(session.settle_timers(35, 16).unwrap().is_empty());
    assert_eq!(eval(&mut session, "order.join()"), "16,micro,32,last");
    session.settle_timers(1, 0).unwrap();
    assert_eq!(eval(&mut session, "order.join()"), "16,micro,32,last,later");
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
