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
                let mut times: Vec<f64> = (0..40)
                    .map(|_| {
                        window.push_event(WindowEvent::Scroll {
                            delta_x: 0.0,
                            delta_y: 40.0,
                        });
                        let start = Instant::now();
                        session.drive_window(&mut window).unwrap();
                        start.elapsed().as_secs_f64() * 1000.0
                    })
                    .collect();
                times.sort_by(f64::total_cmp);
                println!(
                    "SCROLL {url}: median {:.1} ms, p90 {:.1} ms, worst {:.1} ms, at y={}",
                    times[times.len() / 2],
                    times[times.len() * 9 / 10],
                    times[times.len() - 1],
                    session.scroll().scroll_y
                );
            }
        })
        .unwrap();
    handle.join().unwrap();
}
