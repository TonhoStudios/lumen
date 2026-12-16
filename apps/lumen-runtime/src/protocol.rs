//! Private inherited pipes. Each request is a little-endian u32 length and
//! UTF-8 command. Each reply is framed identically, with a leading status byte.
use crate::{invalid, Host};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_webview::CancellationToken;
use std::{
    io::{Read, Write},
    sync::{mpsc, Arc, Mutex},
    time::Duration,
};

fn io_error(_: std::io::Error) -> LumenError {
    record(
        ErrorTier::High,
        Subsystem::Ipc,
        "RUNTIME_PIPE",
        "runtime pipe failed",
    )
}

fn read_request(reader: &mut impl Read) -> Result<Option<String>, LumenError> {
    let mut header = [0; 4];
    if reader.read(&mut header[..1]).map_err(io_error)? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).map_err(io_error)?;
    let len = u32::from_le_bytes(header) as usize;
    if !(1..=4 * 1024 * 1024 + 32).contains(&len) {
        return Err(record(
            ErrorTier::High,
            Subsystem::Ipc,
            "RUNTIME_LENGTH",
            "invalid request length",
        ));
    }
    let mut data = vec![0; len];
    reader.read_exact(&mut data).map_err(io_error)?;
    String::from_utf8(data).map(Some).map_err(|_| invalid())
}
fn reply(status: u8, data: &[u8]) -> Result<(), LumenError> {
    let mut out = std::io::stdout().lock();
    out.write_all(&((data.len() + 1) as u32).to_le_bytes())
        .and_then(|_| out.write_all(&[status]))
        .and_then(|_| out.write_all(data))
        .and_then(|_| out.flush())
        .map_err(io_error)
}
pub fn serve() -> Result<(), LumenError> {
    let mut host = Host::new((800, 600))?;
    let (tx, rx) = mpsc::sync_channel(2);
    let token = Arc::new(Mutex::new(CancellationToken::new()));
    let reader_token = token.clone();
    std::thread::spawn(move || {
        let mut reader = std::io::stdin().lock();
        while let Ok(Some(request)) = read_request(&mut reader) {
            let op = request.split(' ').next().unwrap_or_default();
            let close = op == "close";
            let token = {
                let mut active = reader_token.lock().unwrap_or_else(|p| p.into_inner());
                if op == "url" {
                    *active = CancellationToken::new();
                }
                if close || op == "stop" {
                    active.cancel();
                }
                active.clone()
            };
            if tx.send((request, token)).is_err() || close {
                break;
            }
        }
    });
    loop {
        let next = if host.visible() {
            rx.recv_timeout(Duration::from_millis(12))
        } else {
            rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
        };
        match next {
            Ok((request, cancel)) => {
                let (op, arg) = request.split_once(' ').unwrap_or((&request, ""));
                match host.execute(op, arg, &cancel) {
                    Ok(data) => reply(0, &data)?,
                    Err(err) => {
                        host.notify(format!("error {}", err.code));
                        reply(1, err.code.as_bytes())?;
                        host.recover()?;
                    }
                }
                if op == "close" {
                    return Ok(());
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        match host.pump() {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(err) if host.worker_lost() => {
                host.notify(format!("error {}", err.code));
                host.recover()?;
            }
            Err(err) => return Err(err),
        }
    }
}
