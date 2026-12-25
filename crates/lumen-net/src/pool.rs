//! Bounded HTTP/1.1 keep-alive connection pool keyed strictly by `(scheme, host, port)`.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::http::TimeoutControl;
use crate::url::{ParsedUrl, UrlScheme};

/// Maximum idle connections kept across all hosts.
const MAX_IDLE_TOTAL: usize = 32;
/// Maximum idle connections kept for any single `(scheme, host, port)`.
const MAX_IDLE_PER_HOST: usize = 6;
/// Idle connections older than this are dropped before reuse.
const IDLE_TTL: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PoolKey {
    scheme: UrlScheme,
    host: String,
    port: u16,
}

impl PoolKey {
    pub(crate) fn for_url(url: &ParsedUrl) -> Self {
        Self {
            scheme: url.scheme(),
            host: url.host().to_ascii_lowercase(),
            port: url.port().unwrap_or(match url.scheme() {
                UrlScheme::Https => 443,
                _ => 80,
            }),
        }
    }
}

pub(crate) enum PooledStream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<rustls::ClientConnection, TcpStream>>),
}

impl Read for PooledStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}

impl Write for PooledStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}

impl TimeoutControl for PooledStream {
    fn set_io_timeouts(&mut self, read: Option<Duration>, write: Option<Duration>) {
        match self {
            Self::Plain(s) => s.set_io_timeouts(read, write),
            Self::Tls(s) => s.set_io_timeouts(read, write),
        }
    }
}

struct IdleEntry {
    stream: PooledStream,
    stored_at: Instant,
}

#[derive(Default)]
struct ConnectionPool {
    buckets: HashMap<PoolKey, Vec<IdleEntry>>,
    total: usize,
}

impl ConnectionPool {
    fn prune_expired(&mut self, now: Instant) {
        let mut removed = 0usize;
        self.buckets.retain(|_, list| {
            let before = list.len();
            list.retain(|entry| now.saturating_duration_since(entry.stored_at) < IDLE_TTL);
            removed += before - list.len();
            !list.is_empty()
        });
        self.total = self.total.saturating_sub(removed);
    }

    fn take(&mut self, key: &PoolKey) -> Option<PooledStream> {
        let now = Instant::now();
        self.prune_expired(now);
        let list = self.buckets.get_mut(key)?;
        let entry = list.pop()?;
        self.total = self.total.saturating_sub(1);
        if list.is_empty() {
            self.buckets.remove(key);
        }
        Some(entry.stream)
    }

    fn put(&mut self, key: PoolKey, stream: PooledStream) {
        let now = Instant::now();
        self.prune_expired(now);
        if self.buckets.get(&key).map_or(0, Vec::len) >= MAX_IDLE_PER_HOST {
            return;
        }
        if self.total >= MAX_IDLE_TOTAL {
            self.evict_oldest();
        }
        if self.total >= MAX_IDLE_TOTAL {
            return;
        }
        self.buckets.entry(key).or_default().push(IdleEntry {
            stream,
            stored_at: now,
        });
        self.total += 1;
    }

    fn evict_oldest(&mut self) {
        let oldest_key = self
            .buckets
            .iter()
            .filter_map(|(k, v)| v.first().map(|e| (k.clone(), e.stored_at)))
            .min_by_key(|(_, ts)| *ts)
            .map(|(k, _)| k);
        if let Some(key) = oldest_key {
            if let Some(list) = self.buckets.get_mut(&key) {
                if !list.is_empty() {
                    list.remove(0);
                    self.total = self.total.saturating_sub(1);
                }
                if list.is_empty() {
                    self.buckets.remove(&key);
                }
            }
        }
    }
}

fn global_pool() -> &'static Mutex<ConnectionPool> {
    static POOL: OnceLock<Mutex<ConnectionPool>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(ConnectionPool::default()))
}

pub(crate) fn take(key: &PoolKey) -> Option<PooledStream> {
    global_pool().lock().ok()?.take(key)
}

pub(crate) fn put(key: PoolKey, stream: PooledStream) {
    if let Ok(mut pool) = global_pool().lock() {
        pool.put(key, stream);
    }
}

/// Returns whether a `Connection` header list asks to close the connection.
pub(crate) fn connection_header_closes(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(name, value)| {
        name.eq_ignore_ascii_case("connection")
            && value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("close"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{HttpClient, HttpRequestOptions};
    use lumen_limits::ResourceLimits;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn reuses_keep_alive_tcp_connection_and_retries_stale_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_server = Arc::clone(&accepts);

        std::thread::spawn(move || {
            // First connection serves 2 keep-alive requests, then closes.
            let (stream, _) = listener.accept().unwrap();
            accepts_server.fetch_add(1, Ordering::SeqCst);
            let mut writer = stream.try_clone().unwrap();
            let mut reader = BufReader::new(stream);
            for i in 1..=2 {
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                let body = format!("resp-{i}");
                let _ = write!(
                    writer,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                    body.len()
                );
                let _ = writer.flush();
            }
            drop(writer);
            drop(reader);

            // Second connection handles the 3rd request after the stale pooled socket closed.
            let (stream2, _) = listener.accept().unwrap();
            accepts_server.fetch_add(1, Ordering::SeqCst);
            let mut writer2 = stream2.try_clone().unwrap();
            let mut reader2 = BufReader::new(stream2);
            let mut line = String::new();
            while reader2.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let body = "resp-3";
            let _ = write!(
                writer2,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = writer2.flush();
        });

        let limits = ResourceLimits::strict_for_tests();
        let client = HttpClient::new(limits);
        let url1 = ParsedUrl::parse(&format!("http://{addr}/1"), &limits).unwrap();
        let url2 = ParsedUrl::parse(&format!("http://{addr}/2"), &limits).unwrap();
        let url3 = ParsedUrl::parse(&format!("http://{addr}/3"), &limits).unwrap();

        let r1 = client
            .request_parsed(&url1, &HttpRequestOptions::default(), None)
            .unwrap();
        let r2 = client
            .request_parsed(&url2, &HttpRequestOptions::default(), None)
            .unwrap();
        assert_eq!(r1.body, b"resp-1");
        assert_eq!(r2.body, b"resp-2");
        assert_eq!(
            accepts.load(Ordering::SeqCst),
            1,
            "second request must reuse the pooled keep-alive TCP connection"
        );

        // Give the server a moment to close socket 1, then request 3 must silently retry on a fresh socket.
        std::thread::sleep(Duration::from_millis(30));
        let r3 = client
            .request_parsed(&url3, &HttpRequestOptions::default(), None)
            .unwrap();
        assert_eq!(r3.body, b"resp-3");
        assert_eq!(accepts.load(Ordering::SeqCst), 2);
    }
}
