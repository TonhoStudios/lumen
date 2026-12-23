//! Addresses of hosts, kept for a short time.
//!
//! A page asks the same few hosts for hundreds of files. Looking a name up for each of them
//! costs little while the resolver answers from its own cache, but every lookup is one more
//! chance to wait seconds for a lost answer. As browsers do, a found address is used again for
//! a minute, and requests that need the same name at once share one lookup. Failures are only
//! shared with the requests that were already waiting, so the next request tries again.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long an address is used without asking for it again.
const LIFETIME: Duration = Duration::from_secs(60);

/// The most hosts kept.
const MAX_HOSTS: usize = 256;

type Key = (String, u16);
type Found = Result<Vec<SocketAddr>, (io::ErrorKind, String)>;

/// The last lookup of a host and when it ended. Locked while a lookup runs.
type Slot = Arc<Mutex<Option<(Instant, Found)>>>;

#[derive(Default)]
struct Cache(Mutex<HashMap<Key, (Instant, Slot)>>);

static CACHE: LazyLock<Cache> = LazyLock::new(Cache::default);

/// The addresses of `host`, from the cache or the system's resolver.
pub(crate) fn lookup(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    if host.parse::<IpAddr>().is_ok() {
        return Ok((host, port).to_socket_addrs()?.collect());
    }
    CACHE.lookup(host, port, LIFETIME, || {
        Ok((host, port).to_socket_addrs()?.collect())
    })
}

/// Forgets the addresses of `host`: none of them could be reached, so they may be outdated.
pub(crate) fn forget(host: &str, port: u16) {
    CACHE.forget(host, port);
}

impl Cache {
    fn lookup(
        &self,
        host: &str,
        port: u16,
        lifetime: Duration,
        resolve: impl FnOnce() -> io::Result<Vec<SocketAddr>>,
    ) -> io::Result<Vec<SocketAddr>> {
        let asked = Instant::now();
        let slot = self.slot((host.to_ascii_lowercase(), port), asked);
        let mut last = slot.lock().unwrap_or_else(PoisonError::into_inner);
        let usable = last.as_ref().filter(|(ended, found)| match found {
            Ok(_) => ended.elapsed() < lifetime,
            Err(_) => *ended >= asked,
        });
        let found = match usable {
            Some((_, found)) => found.clone(),
            None => {
                let found = resolve()
                    .map_err(|err| (err.kind(), err.to_string()))
                    // A name without addresses is asked for again next time.
                    .and_then(|addresses| match addresses.is_empty() {
                        true => Err((io::ErrorKind::NotFound, "no addresses".to_string())),
                        false => Ok(addresses),
                    });
                *last = Some((Instant::now(), found.clone()));
                found
            }
        };
        found.map_err(|(kind, message)| io::Error::new(kind, message))
    }

    /// The slot of `key`. When the cache is full, the host asked for longest ago leaves.
    fn slot(&self, key: Key, now: Instant) -> Slot {
        let mut hosts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !hosts.contains_key(&key) && hosts.len() >= MAX_HOSTS {
            let oldest = hosts
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                hosts.remove(&oldest);
            }
        }
        let (used, slot) = hosts.entry(key).or_insert_with(|| (now, Slot::default()));
        *used = now;
        Arc::clone(slot)
    }

    fn forget(&self, host: &str, port: u16) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(host.to_ascii_lowercase(), port));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn address(last: u8) -> Vec<SocketAddr> {
        vec![SocketAddr::from(([192, 0, 2, last], 443))]
    }

    #[test]
    fn found_addresses_are_used_until_they_expire_or_are_forgotten() {
        let cache = Cache::default();
        let ask = |lifetime, last| {
            cache
                .lookup("Example.test", 443, lifetime, || Ok(address(last)))
                .unwrap()
        };
        assert_eq!(ask(LIFETIME, 1), address(1));
        assert_eq!(ask(LIFETIME, 2), address(1));
        assert_eq!(ask(Duration::ZERO, 3), address(3));
        cache.forget("example.TEST", 443);
        assert_eq!(ask(LIFETIME, 4), address(4));
        // Another port is another entry.
        let other = cache.lookup("example.test", 80, LIFETIME, || Ok(address(5)));
        assert_eq!(other.unwrap(), address(5));
    }

    #[test]
    fn failures_are_tried_again() {
        let cache = Cache::default();
        let failed = cache.lookup("a.test", 443, LIFETIME, || {
            Err(io::Error::new(io::ErrorKind::TimedOut, "no answer"))
        });
        assert_eq!(failed.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(cache
            .lookup("a.test", 443, LIFETIME, || Ok(Vec::new()))
            .is_err());
        let found = cache.lookup("a.test", 443, LIFETIME, || Ok(address(1)));
        assert_eq!(found.unwrap(), address(1));
    }

    #[test]
    fn requests_at_the_same_time_share_one_lookup() {
        let cache = Cache::default();
        let (waiting, lookups) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    waiting.fetch_add(1, Ordering::SeqCst);
                    let found = cache.lookup("a.test", 443, LIFETIME, || {
                        lookups.fetch_add(1, Ordering::SeqCst);
                        while waiting.load(Ordering::SeqCst) < 4 {
                            std::thread::yield_now();
                        }
                        Ok(address(1))
                    });
                    assert_eq!(found.unwrap(), address(1));
                });
            }
        });
        assert_eq!(lookups.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_cache_stays_bounded() {
        let cache = Cache::default();
        for host in 0..MAX_HOSTS + 10 {
            let name = format!("h{host}.test");
            cache
                .lookup(&name, 443, LIFETIME, || Ok(address(1)))
                .unwrap();
        }
        assert_eq!(cache.0.lock().unwrap().len(), MAX_HOSTS);
    }
}
