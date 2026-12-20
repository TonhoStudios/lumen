//! Dedicated child process. Never start a second host in this executable.

// Allocation goes through mimalloc, as in every Lumen executable.
use lumen_alloc as _;

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("LumenContent {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if std::env::var("LUMEN_CONTENT_VERSION").as_deref() != Ok(env!("CARGO_PKG_VERSION")) {
        std::process::exit(3)
    }
    std::env::remove_var("LUMEN_CONTENT_VERSION");
    lumen_engine::maybe_run_sandbox_worker_from_env();
    std::process::exit(2);
}
