//! Local probe, ignored by default: loads `LUMEN_PROBE_URL` and runs `LUMEN_PROBE_JS` in it
//! (see `docs/en/contributing/debugging-pages.md`).
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_limits::ResourceLimits;
use lumen_window::{HeadlessWindow, WindowConfig, WindowEvent};
use std::time::Instant;

#[test]
#[ignore = "local probe"]
fn probe_session() {
    let Ok(url) = std::env::var("LUMEN_PROBE_URL") else {
        return;
    };
    let script = std::env::var("LUMEN_PROBE_JS").unwrap_or_default();
    let handle = std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(move || {
            let mut session = NavigatorSession::new(RenderOptions {
                width: 1280,
                height: 800,
                limits: ResourceLimits::browsing(),
            });
            session.load_url(&url).unwrap();
            for _ in 0..200 {
                let _ = session.tick_timers(16);
            }
            println!("TIMERS {}", session.pending_timer_count());
            println!("RESULT {:?}", session.eval_script(&script));
            for line in session.console_logs().iter().take(40) {
                println!("CONSOLE {line}");
            }
        })
        .unwrap();
    handle.join().unwrap();
}

/// Loads each page of `LUMEN_PROBE_SCROLL` (separated by spaces) and prints how long the
/// frames of a scroll take.
#[test]
#[ignore = "local probe"]
fn probe_scroll() {
    let Ok(urls) = std::env::var("LUMEN_PROBE_SCROLL") else {
        return;
    };
    let handle = std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(move || {
            for url in urls.split_whitespace() {
                let options = RenderOptions {
                    width: 1280,
                    height: 800,
                    limits: ResourceLimits::browsing(),
                };
                let mut session = NavigatorSession::new(options);
                if let Err(err) = session.load_url(url) {
                    println!("{url}: {err}");
                    continue;
                }
                for _ in 0..100 {
                    let _ = session.tick_timers(16);
                }
                let mut window = HeadlessWindow::new(WindowConfig {
                    title: String::new(),
                    width: options.width,
                    height: options.height,
                    limits: options.limits,
                })
                .unwrap();
                let _ = session.drive_window(&mut window);
                let mut frames: Vec<(f64, usize)> = (0..40)
                    .map(|_| {
                        window.push_event(WindowEvent::Scroll {
                            delta_x: 0.0,
                            delta_y: 40.0,
                        });
                        let start = Instant::now();
                        session.drive_window(&mut window).unwrap();
                        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                        (elapsed, session.compositor_stats().dirty_tiles)
                    })
                    .collect();
                let total_tiles = session.compositor_stats().total_tiles;
                let slowest = frames
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1 .0.total_cmp(&b.1 .0))
                    .map_or(0, |(index, _)| index);
                let mut tiles: Vec<usize> = frames.iter().map(|f| f.1).collect();
                tiles.sort_unstable();
                frames.sort_by(|a, b| a.0.total_cmp(&b.0));
                let times: Vec<f64> = frames.iter().map(|f| f.0).collect();
                println!(
                    "SCROLL {url}: median {:.1} ms, p90 {:.1} ms, worst {:.1} ms, at y={}; \
                     tiles painted again: median {} of {total_tiles}; slowest frame: #{slowest}",
                    times[times.len() / 2],
                    times[times.len() * 9 / 10],
                    times[times.len() - 1],
                    session.scroll().scroll_y,
                    tiles[tiles.len() / 2],
                );
            }
        })
        .unwrap();
    handle.join().unwrap();
}

/// Loads `LUMEN_PROBE_DIFF`, scrolls it twice by 40 pixels and prints the items of the second
/// frame, in page coordinates, that the first frame did not draw the same way although they
/// lie where both frames show the page. Such items make the compositor paint tiles again.
#[test]
#[ignore = "local probe"]
fn probe_scroll_diff() {
    use lumen_display::{DisplayItem, DisplayList};
    use std::collections::HashSet;
    let Ok(url) = std::env::var("LUMEN_PROBE_DIFF") else {
        return;
    };
    fn keys(list: &DisplayList) -> Vec<(String, f32, f32)> {
        let (ox, oy) = (list.page_origin.0 as f32, list.page_origin.1 as f32);
        let r = |x: f32| (x * 4.0).round() / 4.0;
        list.items
            .iter()
            .filter_map(|item| match item {
                DisplayItem::FillRect { rect, color, radii } => Some((
                    format!(
                        "fill {} {} {}x{} {color:?} {radii:?}",
                        r(rect.x + ox),
                        r(rect.y + oy),
                        rect.width,
                        rect.height
                    ),
                    rect.y,
                    rect.height,
                )),
                DisplayItem::StrokeBorder { rect, color, .. } => Some((
                    format!(
                        "border {} {} {}x{} {color:?}",
                        r(rect.x + ox),
                        r(rect.y + oy),
                        rect.width,
                        rect.height
                    ),
                    rect.y,
                    rect.height,
                )),
                DisplayItem::DrawImage {
                    rect,
                    width,
                    height,
                    rgba_pixels,
                } => Some((
                    format!(
                        "image {} {} {}x{} ({width}x{height} #{:x})",
                        r(rect.x + ox),
                        r(rect.y + oy),
                        rect.width,
                        rect.height,
                        rgba_pixels.digest()
                    ),
                    rect.y,
                    rect.height,
                )),
                DisplayItem::PushClip { rect, .. } => Some((
                    format!(
                        "clip {} {} {}x{}",
                        r(rect.x + ox),
                        r(rect.y + oy),
                        rect.width,
                        rect.height
                    ),
                    rect.y,
                    rect.height,
                )),
                _ => None,
            })
            .collect()
    }
    let handle = std::thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(move || {
            let mut session = NavigatorSession::new(RenderOptions {
                width: 1280,
                height: 800,
                limits: ResourceLimits::browsing(),
            });
            session.load_url(&url).unwrap();
            for _ in 0..100 {
                let _ = session.tick_timers(16);
            }
            session.scroll_by(0.0, 400.0).unwrap();
            let first = keys(&session.last_output().unwrap().display_list);
            let before: HashSet<&String> = first.iter().map(|k| &k.0).collect();
            session.scroll_by(0.0, 40.0).unwrap();
            let second = keys(&session.last_output().unwrap().display_list);
            let mut shown = 0;
            for (key, y, height) in &second {
                // Only items inside the part of the viewport both frames show.
                let overlaps = *y < 760.0 && y + height > 0.0;
                if overlaps && !before.contains(key) && shown < 60 {
                    shown += 1;
                    println!("NEW {key}");
                }
            }
            let after: HashSet<&String> = second.iter().map(|k| &k.0).collect();
            for (key, y, height) in &first {
                let overlaps = *y > 40.0 && y + height > 40.0 && *y < 800.0;
                if overlaps && !after.contains(key) {
                    println!("GONE {key}");
                }
            }
            let list = &session.last_output().unwrap().display_list;
            for &(start, end) in &list.fixed_ranges {
                let depth = list.items[..start as usize]
                    .iter()
                    .fold(0i32, |d, item| match item {
                        DisplayItem::PushClip { .. } | DisplayItem::PushOpacity { .. } => d + 1,
                        DisplayItem::PopClip | DisplayItem::PopOpacity => d - 1,
                        _ => d,
                    });
                println!("FIXED items {start}..{end}, clip and opacity depth there {depth}");
            }
            println!("DIFF {shown} new items shown, {} items", second.len());
        })
        .unwrap();
    handle.join().unwrap();
}
