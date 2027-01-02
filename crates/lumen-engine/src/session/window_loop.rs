//! Keep the native event queue moving while scripts and layout run on the page worker.
use super::*;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::Duration;

#[cfg(test)]
mod tests;

const POLL: Duration = Duration::from_millis(8);
type Work = (Box<NavigatorSession>, Vec<WindowEvent>);
type Frame = (Box<NavigatorSession>, Result<(bool, bool), LumenError>);

fn worker_error() -> LumenError {
    record(
        ErrorTier::High,
        Subsystem::Window,
        "WINDOW_WORKER_FAILED",
        "the page worker could not start or stopped unexpectedly",
    )
}

impl NavigatorSession {
    pub(super) fn window_idle(&self) -> bool {
        self.active_transitions.is_empty()
            && self.active_animation_count() == 0
            && !self.pending_frame_work()
            && !self.has_page_requests()
    }

    /// Drive an already presented native window until it closes. Only the owner
    /// thread touches the window. One session moves between threads, so the
    /// worker cannot run ahead or accumulate copies of the framebuffer.
    pub fn run_window(
        self,
        window: impl WindowBackend,
        warn: impl FnMut(LumenError),
    ) -> Result<(), LumenError> {
        crate::sandbox::enforce_sandbox_gpu_window_access("native event loop")?;
        std::thread::scope(move |scope| {
            let (send, jobs) = sync_channel::<Work>(1);
            let (ready, frames) = sync_channel::<Frame>(1);
            let worker = crate::script_thread::spawn_worker(scope, move || {
                while let Ok((mut session, events)) = jobs.recv() {
                    let changes = session.window_step(events);
                    if ready.send((session, changes)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| worker_error())?;
            // Drop the native window and disconnect the channels before joining,
            // including on close while the page is still finishing a task.
            let result = pump(Box::new(self), window, warn, send, frames);
            if worker.join().is_err() && result.is_ok() {
                return Err(worker_error());
            }
            result
        })
    }
}

fn pump(
    mut session: Box<NavigatorSession>,
    mut window: impl WindowBackend,
    mut warn: impl FnMut(LumenError),
    send: SyncSender<Work>,
    frames: Receiver<Frame>,
) -> Result<(), LumenError> {
    // At most one native message batch and never more than one frame's byte budget.
    let limit = (session.options.limits.max_ipc_frame_bytes / size_of::<WindowEvent>()).min(4096);
    let mut input = Vec::new();
    let mut reported = false;
    while window.is_open() && !session.close_requested() {
        if !poll(&mut window, &mut input, limit)? {
            break;
        }
        let idle = input.is_empty();
        if idle && session.window_idle() {
            std::thread::sleep(POLL);
            continue;
        }
        let cancel = session.active_cancellation_token();
        let started = Instant::now();
        send.send((session, std::mem::take(&mut input)))
            .map_err(|_| worker_error())?;
        let (next, changes) = loop {
            match frames.recv_timeout(POLL) {
                Ok(frame) => break frame,
                Err(RecvTimeoutError::Disconnected) => return Err(worker_error()),
                Err(RecvTimeoutError::Timeout) => {
                    if !reported && started.elapsed() >= Duration::from_secs(1) {
                        reported = true;
                        let _ = record(
                            ErrorTier::Medium,
                            Subsystem::Window,
                            "WINDOW_SLOW_FRAME",
                            "page processing still pending after one second",
                        );
                    }
                    if !poll(&mut window, &mut input, limit)? {
                        cancel.cancel();
                        return Ok(());
                    }
                }
            }
        };
        session = next;
        match changes {
            Ok((dirty, cursor)) => session.present_changes(&mut window, dirty, cursor)?,
            Err(err) if err.subsystem == Subsystem::Window => return Err(err),
            Err(err) => warn(err),
        }
        if idle && input.is_empty() {
            std::thread::sleep(POLL);
        }
    }
    Ok(())
}

fn poll(
    window: &mut impl WindowBackend,
    input: &mut Vec<WindowEvent>,
    limit: usize,
) -> Result<bool, LumenError> {
    let events = window.poll_events()?;
    if !window.is_open() || events.contains(&WindowEvent::CloseRequested) {
        return Ok(false);
    }
    for event in events {
        let full = input.len() >= limit;
        match (input.last_mut(), &event) {
            (Some(last @ WindowEvent::MouseMove { .. }), WindowEvent::MouseMove { .. })
            | (Some(last @ WindowEvent::Resize { .. }), WindowEvent::Resize { .. }) => {
                *last = event
            }
            _ if full => {
                let _ = record(
                    ErrorTier::Medium,
                    Subsystem::Window,
                    "WINDOW_INPUT_LIMIT",
                    "too many pending window events",
                );
                break;
            }
            _ => input.push(event),
        }
    }
    Ok(true)
}
