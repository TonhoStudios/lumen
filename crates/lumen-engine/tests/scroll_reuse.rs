//! A frame that only scrolls draws the last frame's layout again; it must draw what a fresh
//! layout at the same offset draws, and lay the page out again once anything else changes.

use std::collections::HashMap;

use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_error::ScopedThreadLogDir;
use lumen_layout::LayoutImage;
use lumen_limits::ResourceLimits;

const PAGE: &str = r#"<!doctype html>
<style>
  body { margin: 0; background: linear-gradient(#fafafa, #d0e0f0); }
  header { position: sticky; top: 0; height: 30px; background: #224; color: white; }
  .fixed { position: fixed; right: 8px; bottom: 8px; width: 40px; height: 40px;
           background: #c33; box-shadow: 0 0 12px #000; }
  .tiles { height: 300px; background-image: url(tile.png); }
  .card { margin: 20px; height: 120px; border-radius: 12px; box-shadow: 0 4px 16px #0006;
          background: white; }
  .box { overflow: scroll; height: 80px; }
  .box div { height: 400px; background: linear-gradient(red, blue); }
  section { position: relative; }
  section h2 { position: sticky; top: 30px; margin: 0; background: #ffd; }
</style>
<header>Title</header>
<div class="fixed"></div>
<div class="tiles"></div>
<section><h2>One</h2><div class="card">First card</div><div class="card">Second</div></section>
<div class="box"><div></div></div>
<section><h2>Two</h2><div class="card">Third card</div><div class="card" id="last">Last</div></section>
<div style="height: 900px"></div>
"#;

fn options() -> RenderOptions {
    RenderOptions {
        width: 240,
        height: 200,
        limits: ResourceLimits::browsing(),
    }
}

fn images() -> HashMap<String, LayoutImage> {
    let mut pixels = Vec::new();
    for i in 0..8 * 8 {
        let on = (i % 8 + i / 8) % 2 == 0;
        pixels.extend_from_slice(if on {
            &[40, 160, 90, 255]
        } else {
            &[250, 250, 250, 255]
        });
    }
    HashMap::from([("tile.png".to_string(), LayoutImage::new(8, 8, pixels))])
}

fn loaded() -> NavigatorSession {
    let mut session = NavigatorSession::new(options());
    session.load_html_with_images(PAGE, images()).unwrap();
    session
}

/// The pixels a session that lays the page out once at `y` draws.
fn fresh_pixels_at(y: f32) -> Vec<u8> {
    let mut session = loaded();
    let output = session.scroll_by(0.0, y).unwrap();
    assert!(!output.metrics.layout_reused, "the first scroll lays out");
    output.framebuffer.pixels.clone()
}

#[test]
fn scrolled_frames_match_a_fresh_layout() {
    let _logs = ScopedThreadLogDir::new_temp("scroll_reuse_match");
    let mut session = loaded();
    let mut y = 0.0;
    for step in 0..12 {
        let delta = if step % 4 == 3 { -25.0 } else { 37.0 };
        y += delta;
        let output = session.scroll_by(0.0, delta).unwrap();
        assert_eq!(
            output.metrics.layout_reused,
            step > 0,
            "step {step}: only the first scroll lays out"
        );
        let pixels = output.framebuffer.pixels.clone();
        assert_eq!(session.scroll().scroll_y, y);
        assert!(pixels == fresh_pixels_at(y), "step {step} at y={y}");
    }
}

/// Whether the last frame `session` drew reused the layout of the one before.
fn last_reused(session: &NavigatorSession) -> bool {
    session.last_output().unwrap().metrics.layout_reused
}

#[test]
fn a_changed_document_is_laid_out_again() {
    let _logs = ScopedThreadLogDir::new_temp("scroll_reuse_change");
    let change = "document.getElementById('last').style.height = '300px'";
    let mut session = loaded();
    session.scroll_by(0.0, 40.0).unwrap();
    assert!(session.scroll_by(0.0, 40.0).unwrap().metrics.layout_reused);

    session.eval_script(change).unwrap();
    assert!(!last_reused(&session), "the document changed");
    let output = session.scroll_by(0.0, 40.0).unwrap();
    assert!(output.metrics.layout_reused);
    let pixels = output.framebuffer.pixels.clone();

    let mut fresh = loaded();
    fresh.eval_script(change).unwrap();
    let expected = fresh
        .scroll_by(0.0, 120.0)
        .unwrap()
        .framebuffer
        .pixels
        .clone();
    assert!(pixels == expected, "the new layout is the one drawn again");
}

#[test]
fn a_resized_viewport_is_laid_out_again() {
    let _logs = ScopedThreadLogDir::new_temp("scroll_reuse_resize");
    let mut session = loaded();
    session.scroll_by(0.0, 40.0).unwrap();
    session.scroll_by(0.0, 40.0).unwrap();
    session.resize(200, 200).unwrap();
    assert!(!last_reused(&session));
    assert!(session.scroll_by(0.0, 40.0).unwrap().metrics.layout_reused);
}

#[test]
fn running_animations_lay_out_each_changed_frame() {
    let _logs = ScopedThreadLogDir::new_temp("scroll_reuse_animation");
    let page = r#"<style>
        @keyframes grow { from { width: 10px } to { width: 200px } }
        .a { height: 20px; background: red; animation: grow 1s linear infinite; }
        .b { height: 20px; background: blue; animation: grow 1s linear paused; }
        </style><div class="a"></div><div class="b"></div><div style="height: 2000px"></div>"#;
    let mut session = NavigatorSession::new(options());
    session.load_html_with_images(page, HashMap::new()).unwrap();
    session.tick_timers(100).unwrap();
    session.scroll_by(0.0, 10.0).unwrap();
    session.tick_timers(100).unwrap();
    assert!(!last_reused(&session), "the width changed");
    assert!(
        session.scroll_by(0.0, 10.0).unwrap().metrics.layout_reused,
        "no time passed since"
    );

    // Once only the paused animation is left, its values stop changing.
    session
        .eval_script("document.querySelector('.a').remove()")
        .unwrap();
    assert!(!last_reused(&session));
    session.tick_timers(100).unwrap();
    assert!(session.scroll_by(0.0, 10.0).unwrap().metrics.layout_reused);
}

const FADE: &str = r#"<style>
    @keyframes fade { from { opacity: 0.1 } to { opacity: 1 } }
    .fade { height: 40px; background: #c33; animation: fade 1s linear; }
    .fade p { margin: 0; background: #33c; height: 10px; }
    .under { position: relative; height: 30px; background: #3c3; }
    </style><div class="fade"><p></p></div><div class="under">x</div>
    <div style="height: 2000px"></div>"#;

/// A session showing `page` after `ticks` steps of 100 ms, scrolled by 10 px after the first.
fn faded(page: &str, ticks: u32) -> NavigatorSession {
    let mut session = NavigatorSession::new(options());
    session.load_html_with_images(page, HashMap::new()).unwrap();
    session.tick_timers(100).unwrap();
    session.scroll_by(0.0, 10.0).unwrap();
    for _ in 0..ticks {
        session.tick_timers(100).unwrap();
    }
    session
}

#[test]
fn fades_draw_the_kept_layout_with_their_opacity() {
    let _logs = ScopedThreadLogDir::new_temp("scroll_reuse_fade");
    let mut session = faded(FADE, 0);
    for step in 1..=4 {
        session.tick_timers(100).unwrap();
        assert!(
            last_reused(&session),
            "step {step}: only the opacity changed"
        );
        let pixels = session.last_output().unwrap().framebuffer.pixels.clone();
        // A session that lays the page out at the same time and offset: a viewport resized
        // and back lays it out again.
        let mut fresh = NavigatorSession::new(options());
        fresh.load_html_with_images(FADE, HashMap::new()).unwrap();
        fresh.tick_timers(100 * (step + 1)).unwrap();
        fresh.scroll_by(0.0, 10.0).unwrap();
        fresh.resize(241, 200).unwrap();
        let output = fresh.resize(240, 200).unwrap();
        assert!(!output.metrics.layout_reused);
        assert!(output.framebuffer.pixels == pixels, "step {step}");
    }
}

#[test]
fn fades_of_inline_elements_and_other_animations_lay_out() {
    let _logs = ScopedThreadLogDir::new_temp("scroll_reuse_fade_inline");
    let inline = FADE
        .replace(".fade p {", "span.fade { display: inline } .fade p {")
        .replace(
            "<div class=\"under\">x</div>",
            "<div class=\"under\"><span class=\"fade\">x</span></div>",
        );
    let mut session = faded(&inline, 1);
    assert!(!last_reused(&session), "an inline fade is part of its line");
    session.tick_timers(100).unwrap();
    assert!(!last_reused(&session));

    let moving = FADE.replace("to { opacity: 1 }", "to { opacity: 1; margin-left: 20px }");
    let mut session = faded(&moving, 1);
    session.tick_timers(100).unwrap();
    assert!(!last_reused(&session), "the margin changed");
}
