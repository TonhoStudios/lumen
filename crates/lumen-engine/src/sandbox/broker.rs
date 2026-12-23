//! Network access for a sandboxed content process, made by its host.
//!
//! A content process has no network access of its own. When its page needs a resource after
//! it loads (`fetch()`, a script or image a script adds), the request goes to the host as
//! [`ContentToHost::Fetch`]; the host makes it with its own cookies and network process and
//! answers with [`HostToContent::FetchResponse`] or [`HostToContent::FetchFailed`].
//!
//! Requests can come from several threads at once (background `fetch()`, parallel image
//! downloads), so one reader thread owns the stream from the host. It hands each answer to the
//! request waiting for it and every other message to the request loop.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_ipc::{read_lipc_frame, write_lipc_frame, ContentToHost, HostToContent, IpcMessage};
use lumen_limits::ResourceLimits;
use lumen_net::referrer::Referrer;
use lumen_net::{CancellationToken, HttpMethod, HttpResponse, ParsedUrl};

static BROKER: OnceLock<Arc<Broker>> = OnceLock::new();

/// How often a waiting request checks whether it was cancelled.
const CANCEL_POLL: Duration = Duration::from_millis(50);

type Reply = Result<HttpResponse, LumenError>;

/// What the host answers to one request.
enum Answer {
    Fetch(Reply),
    SystemFont(Option<Vec<u8>>),
}

pub(super) struct Broker {
    writer: Mutex<Box<dyn Write + Send>>,
    limits: ResourceLimits,
    next_id: AtomicU64,
    waiting: Mutex<HashMap<u64, mpsc::Sender<Answer>>>,
    closed: AtomicBool,
}

fn channel_closed() -> LumenError {
    record(
        ErrorTier::High,
        Subsystem::Ipc,
        "IPC_CHANNEL_CLOSED",
        "the host closed the content process channel",
    )
}

impl Broker {
    pub(super) fn new(writer: Box<dyn Write + Send>, limits: ResourceLimits) -> Self {
        Self {
            writer: Mutex::new(writer),
            limits,
            next_id: AtomicU64::new(1),
            waiting: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        }
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<u64, mpsc::Sender<Answer>>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks the host for `url` and waits for its answer, or for `cancel`.
    pub(super) fn fetch(
        &self,
        url: &ParsedUrl,
        method: HttpMethod,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        referrer: Option<&Referrer>,
        cancel: Option<&CancellationToken>,
    ) -> Reply {
        if self.closed.load(Ordering::Acquire) {
            return Err(channel_closed());
        }
        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.waiting().insert(request_id, tx);
        let request = ContentToHost::Fetch {
            request_id,
            url: url.as_str().to_owned(),
            method: method.as_str().to_owned(),
            headers: headers.to_vec(),
            body: body.map(<[u8]>::to_vec),
            referrer: referrer.map(crate::net_loader::referrer_message),
        };
        let sent = write_lipc_frame(
            &mut *self.writer.lock().unwrap_or_else(PoisonError::into_inner),
            &request,
            &self.limits,
        );
        if let Err(err) = sent {
            self.waiting().remove(&request_id);
            return Err(err);
        }
        loop {
            match rx.recv_timeout(CANCEL_POLL) {
                Ok(Answer::Fetch(reply)) => return reply,
                Ok(Answer::SystemFont(_)) => return Err(channel_closed()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if cancel.is_some_and(CancellationToken::is_cancelled) {
                        // The host still answers; with no one waiting, the answer is dropped.
                        self.waiting().remove(&request_id);
                        return Err(record(
                            ErrorTier::Medium,
                            Subsystem::Net,
                            "FETCH_CANCELLED",
                            "request cancelled while the host was fetching it",
                        ));
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(channel_closed()),
            }
        }
    }

    /// Asks the host for the system font `name` and waits for it. `None` when the host has
    /// none, shares none, or is gone.
    pub(super) fn system_font(&self, name: &str) -> Option<Vec<u8>> {
        if self.closed.load(Ordering::Acquire) {
            return None;
        }
        let request_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.waiting().insert(request_id, tx);
        let request = ContentToHost::SystemFont {
            request_id,
            name: name.to_owned(),
        };
        let sent = write_lipc_frame(
            &mut *self.writer.lock().unwrap_or_else(PoisonError::into_inner),
            &request,
            &self.limits,
        );
        if sent.is_err() {
            self.waiting().remove(&request_id);
            return None;
        }
        match rx.recv() {
            Ok(Answer::SystemFont(bytes)) => bytes,
            _ => None,
        }
    }

    /// Hands an answer to the request waiting for it. Returns every other message.
    pub(super) fn deliver(&self, msg: HostToContent) -> Option<HostToContent> {
        if let HostToContent::SystemFontData { request_id, bytes } = msg {
            if let Some(waiter) = self.waiting().remove(&request_id) {
                let _ = waiter.send(Answer::SystemFont(bytes));
            }
            return None;
        }
        let (request_id, reply) = match msg {
            HostToContent::FetchResponse {
                request_id,
                status,
                final_url,
                headers,
                body,
            } => (
                request_id,
                ParsedUrl::parse(&final_url, &self.limits).map(|final_url| HttpResponse {
                    final_url,
                    status,
                    headers,
                    body,
                    referrer: None,
                }),
            ),
            HostToContent::FetchFailed {
                request_id,
                tier,
                code,
            } => (
                request_id,
                Err(record(
                    tier,
                    Subsystem::Net,
                    "FETCH_FAILED",
                    format!("the host could not fetch the resource ({code})"),
                )),
            ),
            other => return Some(other),
        };
        if let Some(waiter) = self.waiting().remove(&request_id) {
            let _ = waiter.send(Answer::Fetch(reply));
        }
        None
    }

    /// The host is gone: every waiting request fails.
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        for (_, waiter) in self.waiting().drain() {
            let _ = waiter.send(Answer::Fetch(Err(channel_closed())));
        }
    }
}

/// Installs the broker for this process and starts the thread that reads from the host.
/// Returns the messages meant for the request loop, in order.
pub(super) fn start<R: Read + Send + 'static>(
    mut reader: R,
    writer: Box<dyn Write + Send>,
    limits: ResourceLimits,
) -> mpsc::Receiver<Result<HostToContent, LumenError>> {
    let broker = Arc::new(Broker::new(writer, limits));
    let _ = BROKER.set(Arc::clone(&broker));
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("lumen-host-reader".into())
        .spawn(move || loop {
            let msg = read_lipc_frame(&mut reader, &limits)
                .and_then(|frame| HostToContent::decode_ipc(&frame, &limits));
            match msg {
                Ok(msg) => {
                    if let Some(other) = broker.deliver(msg) {
                        if tx.send(Ok(other)).is_err() {
                            break;
                        }
                    }
                }
                Err(err) => {
                    broker.close();
                    let _ = tx.send(Err(err));
                    break;
                }
            }
        });
    if spawned.is_err() {
        let _ = record(
            ErrorTier::Critical,
            Subsystem::Ipc,
            "SANDBOX_IPC_READER_FAILED",
            "cannot start the thread that reads from the host",
        );
    }
    rx
}

/// Fetches through the host when this process has a broker, which only a content process
/// started by a host does. `None` means there is none and the caller decides.
pub(crate) fn fetch(
    url: &ParsedUrl,
    method: HttpMethod,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    referrer: Option<&Referrer>,
    cancel: Option<&CancellationToken>,
) -> Option<Reply> {
    BROKER
        .get()
        .map(|broker| broker.fetch(url, method, headers, body, referrer, cancel))
}

/// The system font `name`, asked of the host; `None` without a broker.
pub(crate) fn system_font(name: &str) -> Option<Vec<u8>> {
    BROKER.get()?.system_font(name)
}

/// Whether this process reaches the network through its host.
pub(crate) fn available() -> bool {
    BROKER.get().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Sink {
        /// The requests written so far.
        fn requests(&self, limits: &ResourceLimits) -> Vec<ContentToHost> {
            let bytes = self.0.lock().unwrap().clone();
            let mut reader = &bytes[..];
            let mut out = Vec::new();
            while !reader.is_empty() {
                let frame = read_lipc_frame(&mut reader, limits).unwrap();
                out.push(ContentToHost::decode_ipc(&frame, limits).unwrap());
            }
            out
        }
    }

    fn wait_for_requests(sink: &Sink, limits: &ResourceLimits, n: usize) -> Vec<ContentToHost> {
        for _ in 0..200 {
            let requests = sink.requests(limits);
            if requests.len() >= n {
                return requests;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the requests never arrived");
    }

    fn request_id(msg: &ContentToHost) -> u64 {
        match msg {
            ContentToHost::Fetch { request_id, .. } => *request_id,
            other => panic!("not a fetch: {other:?}"),
        }
    }

    #[test]
    fn concurrent_requests_get_their_own_answers() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("broker_answers");
        let limits = ResourceLimits::strict_for_tests();
        let sink = Sink::default();
        let broker = Arc::new(Broker::new(Box::new(sink.clone()), limits));
        let workers: Vec<_> = ["https://a.test/1", "https://a.test/2"]
            .into_iter()
            .map(|url| {
                let broker = Arc::clone(&broker);
                std::thread::spawn(move || {
                    let url = ParsedUrl::parse(url, &limits).unwrap();
                    broker.fetch(&url, HttpMethod::Get, &[], None, None, None)
                })
            })
            .collect();
        let requests = wait_for_requests(&sink, &limits, 2);
        // Answer in reverse order; each request still gets the answer for its own URL.
        for msg in requests.iter().rev() {
            let ContentToHost::Fetch {
                request_id, url, ..
            } = msg
            else {
                unreachable!()
            };
            assert!(broker
                .deliver(HostToContent::FetchResponse {
                    request_id: *request_id,
                    status: 200,
                    final_url: url.clone(),
                    headers: vec![("x-url".into(), url.clone())],
                    body: url.clone().into_bytes(),
                })
                .is_none());
        }
        let mut answers: Vec<_> = workers
            .into_iter()
            .map(|w| String::from_utf8(w.join().unwrap().unwrap().body).unwrap())
            .collect();
        answers.sort();
        assert_eq!(answers, ["https://a.test/1", "https://a.test/2"]);

        // Messages that are not answers go back to the request loop untouched.
        assert_eq!(
            broker.deliver(HostToContent::Shutdown),
            Some(HostToContent::Shutdown)
        );
    }

    #[test]
    fn system_fonts_are_asked_of_the_host_by_name() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("broker_fonts");
        let limits = ResourceLimits::strict_for_tests();
        let sink = Sink::default();
        let broker = Arc::new(Broker::new(Box::new(sink.clone()), limits));
        let asking = {
            let broker = Arc::clone(&broker);
            std::thread::spawn(move || broker.system_font("msyh.ttc"))
        };
        let requests = wait_for_requests(&sink, &limits, 1);
        let ContentToHost::SystemFont { request_id, name } = &requests[0] else {
            panic!("not a system font request: {:?}", requests[0]);
        };
        assert_eq!(name, "msyh.ttc");
        assert!(broker
            .deliver(HostToContent::SystemFontData {
                request_id: *request_id,
                bytes: Some(vec![7; 3]),
            })
            .is_none());
        assert_eq!(asking.join().unwrap(), Some(vec![7; 3]));

        // A host that has none answers with nothing; a closed host gives nothing.
        let asking = {
            let broker = Arc::clone(&broker);
            std::thread::spawn(move || broker.system_font("seguiemj.ttf"))
        };
        let requests = wait_for_requests(&sink, &limits, 2);
        let ContentToHost::SystemFont { request_id, .. } = &requests[1] else {
            panic!("not a system font request");
        };
        broker.deliver(HostToContent::SystemFontData {
            request_id: *request_id,
            bytes: None,
        });
        assert_eq!(asking.join().unwrap(), None);
        broker.close();
        assert_eq!(broker.system_font("malgun.ttf"), None);
    }

    #[test]
    fn failures_cancellation_and_a_closed_host_end_the_wait() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("broker_failures");
        let limits = ResourceLimits::strict_for_tests();
        let sink = Sink::default();
        let broker = Arc::new(Broker::new(Box::new(sink.clone()), limits));
        let url = ParsedUrl::parse("https://a.test/", &limits).unwrap();

        let waiting = {
            let (broker, url) = (Arc::clone(&broker), url.clone());
            std::thread::spawn(move || broker.fetch(&url, HttpMethod::Get, &[], None, None, None))
        };
        let id = request_id(&wait_for_requests(&sink, &limits, 1)[0]);
        broker.deliver(HostToContent::FetchFailed {
            request_id: id,
            tier: ErrorTier::Medium,
            code: "NET_TIMEOUT".into(),
        });
        assert_eq!(waiting.join().unwrap().unwrap_err().code, "FETCH_FAILED");

        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = broker
            .fetch(&url, HttpMethod::Get, &[], None, None, Some(&cancel))
            .unwrap_err();
        assert_eq!(err.code, "FETCH_CANCELLED");
        // A late answer for the cancelled request is dropped.
        let late = request_id(&wait_for_requests(&sink, &limits, 2)[1]);
        assert!(broker
            .deliver(HostToContent::FetchFailed {
                request_id: late,
                tier: ErrorTier::Medium,
                code: "LATE".into(),
            })
            .is_none());

        let waiting = {
            let (broker, url) = (Arc::clone(&broker), url.clone());
            std::thread::spawn(move || broker.fetch(&url, HttpMethod::Get, &[], None, None, None))
        };
        wait_for_requests(&sink, &limits, 3);
        broker.close();
        assert_eq!(
            waiting.join().unwrap().unwrap_err().code,
            "IPC_CHANNEL_CLOSED"
        );
        assert_eq!(
            broker
                .fetch(&url, HttpMethod::Get, &[], None, None, None)
                .unwrap_err()
                .code,
            "IPC_CHANNEL_CLOSED"
        );
    }
}
