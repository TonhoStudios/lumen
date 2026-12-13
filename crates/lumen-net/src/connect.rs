//! The order in which the addresses of a host are tried, and how much time each one gets.
//!
//! A host usually resolves to IPv6 and IPv4 addresses. On networks where IPv6 is not routed,
//! a connection to an IPv6 address does not fail: it hangs until it times out. If that first
//! attempt used the whole connection deadline, the IPv4 address that would have answered at
//! once was never tried. So the addresses alternate between the two families, each attempt
//! gets an equal share of the time left, and once an IPv6 attempt has timed out the IPv4
//! addresses are tried first for the rest of the process.
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Set after an IPv6 connection timed out: IPv6 is probably not routed on this network.
static IPV6_TIMED_OUT: AtomicBool = AtomicBool::new(false);

/// The shortest time an attempt gets, so a list of many addresses still tries each one.
const MIN_ATTEMPT: Duration = Duration::from_millis(250);

/// The addresses in the order to try them: the two families alternate, starting with the one
/// the resolver listed first, or with IPv4 once IPv6 has timed out.
pub(crate) fn order_addresses(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    order_for(addrs, IPV6_TIMED_OUT.load(Ordering::Relaxed))
}

fn order_for(addrs: Vec<SocketAddr>, ipv6_timed_out: bool) -> Vec<SocketAddr> {
    let ipv6_first = addrs.first().is_some_and(SocketAddr::is_ipv6) && !ipv6_timed_out;
    let (v6, v4): (Vec<_>, Vec<_>) = addrs.into_iter().partition(SocketAddr::is_ipv6);
    let (first, second) = if ipv6_first { (v6, v4) } else { (v4, v6) };
    let mut ordered = Vec::with_capacity(first.len() + second.len());
    let mut first = first.into_iter();
    let mut second = second.into_iter();
    loop {
        match (first.next(), second.next()) {
            (None, None) => break,
            (a, b) => ordered.extend(a.into_iter().chain(b)),
        }
    }
    ordered
}

/// The time the next attempt may take: an equal share of `remaining` among the
/// `attempts_left` addresses still to try (the last one gets all of it).
pub(crate) fn attempt_timeout(remaining: Duration, attempts_left: usize) -> Duration {
    let share = remaining / u32::try_from(attempts_left.max(1)).unwrap_or(u32::MAX);
    share
        .max(MIN_ATTEMPT)
        .min(remaining)
        .max(Duration::from_millis(1))
}

/// Records that a connection to `addr` timed out.
pub(crate) fn note_timeout(addr: &SocketAddr) {
    if addr.is_ipv6() {
        IPV6_TIMED_OUT.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    #[test]
    fn families_alternate_starting_with_the_resolver_choice() {
        let ordered = order_for(
            vec![addr("[::1]:443"), addr("[::2]:443"), addr("127.0.0.1:443")],
            false,
        );
        assert_eq!(
            ordered,
            vec![addr("[::1]:443"), addr("127.0.0.1:443"), addr("[::2]:443")]
        );
        let ordered = order_for(vec![addr("127.0.0.1:443"), addr("[::1]:443")], false);
        assert_eq!(ordered, vec![addr("127.0.0.1:443"), addr("[::1]:443")]);
    }

    #[test]
    fn an_ipv6_timeout_puts_ipv4_first() {
        let ordered = order_for(vec![addr("[::1]:443"), addr("127.0.0.1:443")], true);
        assert_eq!(ordered, vec![addr("127.0.0.1:443"), addr("[::1]:443")]);
        note_timeout(&addr("[::1]:443"));
        assert!(IPV6_TIMED_OUT.load(Ordering::Relaxed));
    }

    #[test]
    fn attempts_share_the_time_left() {
        let five = Duration::from_secs(5);
        assert_eq!(attempt_timeout(five, 2), Duration::from_millis(2500));
        assert_eq!(attempt_timeout(five, 1), five);
        assert_eq!(attempt_timeout(five, 100), MIN_ATTEMPT);
        assert_eq!(
            attempt_timeout(Duration::from_millis(100), 3),
            Duration::from_millis(100)
        );
    }
}
