#![forbid(unsafe_code)]
// Allocation goes through mimalloc, as in every Lumen executable.
use lumen_alloc as _;
mod host;
mod protocol;
use host::Host;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_window::Placement;

fn invalid() -> LumenError {
    record(
        ErrorTier::Medium,
        Subsystem::Engine,
        "INVALID_ARGUMENT",
        "invalid runtime command or argument",
    )
}
fn number<T: std::str::FromStr>(value: Option<&str>) -> Result<T, LumenError> {
    value.ok_or_else(invalid)?.parse().map_err(|_| invalid())
}

fn run() -> Result<(), LumenError> {
    let mut args = std::env::args().skip(1);
    let mut size = (800, 600);
    let mut placement = Placement::default();
    let mut page = None;
    let mut output = None;
    let mut smoke = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--version" => {
                println!("LumenWebView {} ABI 1", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" => {
                println!("LumenWebView [--file PATH | --url URL] [--width N --height N] [--parent HANDLE --x X --y Y] [--frameless] [--png PATH]");
                return Ok(());
            }
            "--stdio" => return protocol::serve(),
            "--file" | "--url" if page.is_none() => {
                page = Some((arg, args.next().ok_or_else(invalid)?))
            }
            "--width" => size.0 = number(args.next().as_deref())?,
            "--height" => size.1 = number(args.next().as_deref())?,
            "--parent" => placement.parent = number(args.next().as_deref())?,
            "--x" => placement.x = number(args.next().as_deref())?,
            "--y" => placement.y = number(args.next().as_deref())?,
            "--frameless" => placement.frameless = true,
            "--png" => output = Some(args.next().ok_or_else(invalid)?),
            "--smoke-test" => smoke = true,
            _ => return Err(invalid()),
        }
    }
    let mut host = Host::new(size)?;
    if let Some((op, arg)) = page {
        host.execute(&op[2..], &arg, &Default::default())?;
    } else {
        host.execute(
            "html",
            include_str!("../../../crates/lumen-webview/examples/demo.html"),
            &Default::default(),
        )?;
    }
    if let Some(path) = output {
        let png = host.execute("png", "", &Default::default())?;
        return std::fs::write(path, png).map_err(|_| {
            record(
                ErrorTier::Medium,
                Subsystem::Engine,
                "PNG_WRITE",
                "cannot write image",
            )
        });
    }
    host.show(placement)?;
    while host.pump()? && !smoke {
        std::thread::sleep(std::time::Duration::from_millis(12));
    }
    Ok(())
}
fn main() {
    lumen_error::install_panic_hook();
    if let Err(err) = run() {
        eprintln!("LumenWebView: {}", err.code);
        std::process::exit(1)
    }
}
