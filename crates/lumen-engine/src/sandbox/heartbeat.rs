//! Liveness signal from a content process to its host.
//!
//! The host waits `worker_timeout_ms` for each answer. A page can legitimately work longer
//! than that (a framework hydrating a large page runs for seconds), so while a request is in
//! progress a watchdog thread sends [`ContentToHost::Busy`] whenever the process advanced since
//! the last signal. The host restarts its wait on each signal. Work that stops advancing sends
//! nothing, and the host's timeout still applies; work that keeps advancing is bounded by the
//! content process's own limits, such as `max_script_task_ms`.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use lumen_ipc::{write_lipc_frame, ContentToHost};
use lumen_limits::{progress_marker, ResourceLimits};

/// A writer shared by the request loop and the watchdog. Each frame is written under one lock,
/// so frames from the two threads never interleave.
pub(super) struct SharedWriter<W>(Arc<Mutex<W>>);

impl<W> Clone for SharedWriter<W> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<W: Write> SharedWriter<W> {
    pub(super) fn new(writer: W) -> Self {
        Self(Arc::new(Mutex::new(writer)))
    }

    fn with<T>(&self, f: impl FnOnce(&mut W) -> io::Result<T>) -> io::Result<T> {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl<W: Write> Write for SharedWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.with(|w| w.write(buf))
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.with(|w| w.write_all(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.with(Write::flush)
    }
}

/// Marks when the content process is working on a request.
#[derive(Clone, Default)]
pub(super) struct BusyFlag(Arc<AtomicBool>);

impl BusyFlag {
    pub(super) fn set(&self, busy: bool) {
        self.0.store(busy, Ordering::Release);
    }

    fn get(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// The watchdog thread. Dropping it stops the thread.
pub(super) struct Heartbeat {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// How often the watchdog looks: a quarter of the host's timeout, so a signal always arrives
/// well before the host gives up, but never more often than every 20 ms.
fn interval(limits: &ResourceLimits) -> Duration {
    Duration::from_millis((limits.worker_timeout_ms / 4).max(20))
}

impl Heartbeat {
    pub(super) fn start<W: Write + Send + 'static>(
        writer: SharedWriter<W>,
        busy: BusyFlag,
        limits: ResourceLimits,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("lumen-heartbeat".into())
            .spawn(move || {
                let mut writer = writer;
                let mut last = progress_marker();
                while !stopped.load(Ordering::Acquire) {
                    std::thread::sleep(interval(&limits));
                    let now = progress_marker();
                    if busy.get() && now != last {
                        // A failed write means the host is gone; the request loop sees that too.
                        if write_lipc_frame(&mut writer, &ContentToHost::Busy, &limits).is_err() {
                            return;
                        }
                    }
                    last = now;
                }
            })
            .ok();
        Self { stop, thread }
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_ipc::{read_lipc_frame, IpcMessage};

    /// A writer whose bytes the test can read back.
    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn frames(sink: &Sink, limits: &ResourceLimits) -> Vec<ContentToHost> {
        let bytes = sink.0.lock().unwrap().clone();
        let mut reader = &bytes[..];
        let mut out = Vec::new();
        while !reader.is_empty() {
            let frame = read_lipc_frame(&mut reader, limits).unwrap();
            out.push(ContentToHost::decode_ipc(&frame, limits).unwrap());
        }
        out
    }

    #[test]
    fn signals_only_while_busy_and_advancing() {
        let limits = ResourceLimits {
            worker_timeout_ms: 80,
            ..ResourceLimits::strict_for_tests()
        };
        let sink = Sink::default();
        let busy = BusyFlag::default();
        let beat = Heartbeat::start(SharedWriter::new(sink.clone()), busy.clone(), limits);

        // Advancing while idle sends nothing.
        for _ in 0..5 {
            lumen_limits::note_progress();
            std::thread::sleep(Duration::from_millis(20));
        }
        // Advancing while busy sends signals.
        busy.set(true);
        for _ in 0..10 {
            lumen_limits::note_progress();
            std::thread::sleep(Duration::from_millis(20));
        }
        busy.set(false);
        drop(beat);
        let sent = frames(&sink, &limits);
        assert!(!sent.is_empty());
        assert!(sent.iter().all(|m| *m == ContentToHost::Busy));
    }

    #[test]
    fn frames_from_both_threads_stay_whole() {
        let limits = ResourceLimits {
            worker_timeout_ms: 80,
            ..ResourceLimits::strict_for_tests()
        };
        let sink = Sink::default();
        let shared = SharedWriter::new(sink.clone());
        let busy = BusyFlag::default();
        busy.set(true);
        let beat = Heartbeat::start(shared.clone(), busy, limits);
        let mut writer = shared;
        let message = ContentToHost::Navigate {
            url: "x".repeat(4096),
        };
        for _ in 0..50 {
            lumen_limits::note_progress();
            write_lipc_frame(&mut writer, &message, &limits).unwrap();
        }
        drop(beat);
        let sent = frames(&sink, &limits);
        assert_eq!(sent.iter().filter(|m| **m == message).count(), 50);
        assert!(sent
            .iter()
            .all(|m| *m == message || *m == ContentToHost::Busy));
    }
}

#[cfg(test)]
mod host_wait_tests {
    use super::super::recv_with_timeout;
    use lumen_ipc::{os_ipc_pair, ContentToHost, HostToContent, IpcChannel};
    use lumen_limits::ResourceLimits;
    use std::time::{Duration, Instant};

    #[test]
    fn the_host_keeps_waiting_while_the_content_process_signals_progress() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("host_busy_wait");
        let limits = ResourceLimits::strict_for_tests();
        let (host, content) = os_ipc_pair::<HostToContent, ContentToHost>(limits).unwrap();
        let worker = std::thread::spawn(move || {
            // Six times the host's timeout of work, with a signal every third of it.
            for _ in 0..18 {
                std::thread::sleep(Duration::from_millis(40));
                content.send(&ContentToHost::Busy).unwrap();
            }
            content
                .send(&ContentToHost::Navigate { url: "done".into() })
                .unwrap();
            // Then silence: the next wait must time out.
            std::thread::sleep(Duration::from_millis(600));
            drop(content);
        });
        let started = Instant::now();
        let answer = recv_with_timeout(&host, 7, 120, None).unwrap();
        assert_eq!(answer, ContentToHost::Navigate { url: "done".into() });
        assert!(started.elapsed() >= Duration::from_millis(600));
        let err = recv_with_timeout(&host, 7, 120, None).unwrap_err();
        assert_eq!(err.code, "WORKER_IPC_TIMEOUT");
        worker.join().unwrap();
    }
}
