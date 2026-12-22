//! Local probe, ignored by default: loads `LUMEN_PROBE_URL` and runs `LUMEN_PROBE_JS` in it
//! (see `docs/en/contributing/debugging-pages.md`).
use lumen_engine::{NavigatorSession, RenderOptions};
use lumen_limits::ResourceLimits;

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
