//! A limit on the memory that short-lived work on several threads holds together.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// Bounds the bytes that concurrent pieces of work hold at once.
///
/// Each piece of work reserves its peak before it allocates and gives it back when it ends.
/// Reservations are granted in the order they are asked for, so none waits forever behind
/// smaller ones. One larger than the whole gate is granted when nothing else holds memory: such
/// work runs alone, and the peak is then its own.
///
/// A thread must not ask for a reservation while it holds another one of the same gate: two
/// threads doing so could wait for each other.
#[derive(Debug)]
pub struct MemoryGate {
    capacity: usize,
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Debug)]
struct GateState {
    /// Bytes reserved now.
    held: usize,
    /// Reservations alive now.
    holders: usize,
    /// The place in line of the next to ask.
    next_ticket: u64,
    /// The place in line that is served now.
    serving: u64,
}

impl MemoryGate {
    /// A gate that lets `capacity` bytes be held at once.
    #[must_use]
    pub const fn new(capacity: usize) -> Self {
        Self {
            capacity,
            state: Mutex::new(GateState {
                held: 0,
                holders: 0,
                next_ticket: 0,
                serving: 0,
            }),
            changed: Condvar::new(),
        }
    }

    /// Waits until `bytes` more may be held, and holds them until the result is dropped.
    #[must_use]
    pub fn reserve(&self, bytes: usize) -> MemoryReservation<'_> {
        let mut state = self.lock();
        let ticket = state.next_ticket;
        state.next_ticket = state.next_ticket.wrapping_add(1);
        if !self.admits(&state, ticket, bytes) {
            // Waiting for other threads is not time this one spends.
            state = crate::waiting(|| {
                while !self.admits(&state, ticket, bytes) {
                    state = self
                        .changed
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                state
            });
        }
        state.serving = state.serving.wrapping_add(1);
        state.holders += 1;
        state.held = state.held.saturating_add(bytes);
        drop(state);
        // The next in line may fit as well.
        self.changed.notify_all();
        MemoryReservation { gate: self, bytes }
    }

    fn admits(&self, state: &GateState, ticket: u64, bytes: usize) -> bool {
        state.serving == ticket
            && (state.holders == 0
                || state
                    .held
                    .checked_add(bytes)
                    .is_some_and(|total| total <= self.capacity))
    }

    /// Bytes reserved now.
    #[must_use]
    pub fn held(&self) -> usize {
        self.lock().held
    }

    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Memory held under a [`MemoryGate`], given back when dropped.
#[derive(Debug)]
pub struct MemoryReservation<'a> {
    gate: &'a MemoryGate,
    bytes: usize,
}

impl MemoryReservation<'_> {
    /// Gives back all but `bytes`, once the work holds less than at its peak.
    pub fn shrink_to(&mut self, bytes: usize) {
        let bytes = bytes.min(self.bytes);
        {
            let mut state = self.gate.lock();
            state.held = state.held.saturating_sub(self.bytes - bytes);
        }
        self.bytes = bytes;
        self.gate.changed.notify_all();
    }

    /// Bytes this reservation holds.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Drop for MemoryReservation<'_> {
    fn drop(&mut self) {
        {
            let mut state = self.gate.lock();
            state.held = state.held.saturating_sub(self.bytes);
            state.holders = state.holders.saturating_sub(1);
        }
        self.gate.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;
    use std::time::Duration;

    /// Runs `works` (the bytes each holds) on a thread each and returns the most bytes and the
    /// most threads that held memory together.
    fn peak(gate: &MemoryGate, works: &[usize]) -> (usize, usize) {
        let (held, running) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let (most_held, most_running) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for &bytes in works {
                let (held, running) = (&held, &running);
                let (most_held, most_running) = (&most_held, &most_running);
                scope.spawn(move || {
                    let _memory = gate.reserve(bytes);
                    let now = held.fetch_add(bytes, Ordering::SeqCst) + bytes;
                    most_held.fetch_max(now, Ordering::SeqCst);
                    let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                    most_running.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(1));
                    held.fetch_sub(bytes, Ordering::SeqCst);
                    running.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        (most_held.into_inner(), most_running.into_inner())
    }

    #[test]
    fn concurrent_work_never_holds_more_than_the_gate() {
        let gate = MemoryGate::new(100);
        let works: Vec<usize> = (0..64).map(|i| 20 + i % 30).collect();
        let (held, _) = peak(&gate, &works);
        assert!(held <= 100, "{held} bytes held at once");
        assert_eq!(gate.held(), 0);
    }

    #[test]
    fn work_larger_than_the_gate_runs_alone_and_ends() {
        let gate = MemoryGate::new(100);
        let (_, running) = peak(&gate, &[500; 8]);
        assert_eq!(running, 1);
        // Among others, too, and sizes that overflow when added.
        peak(&gate, &[500, 10, usize::MAX, 10, 100, usize::MAX, 0, 60]);
        assert_eq!(gate.held(), 0);
    }

    #[test]
    fn work_that_fits_overlaps() {
        let gate = MemoryGate::new(80);
        // Each waits for all the others while holding memory: this ends only if they overlap.
        let barrier = Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let _memory = gate.reserve(10);
                    barrier.wait();
                });
            }
        });
    }

    #[test]
    fn shrinking_lets_the_next_in() {
        let gate = MemoryGate::new(100);
        let mut first = gate.reserve(90);
        first.shrink_to(20);
        // Would wait forever otherwise.
        let second = std::thread::scope(|scope| {
            scope
                .spawn(|| gate.reserve(80).bytes())
                .join()
                .unwrap_or_default()
        });
        assert_eq!(second, 80);
        first.shrink_to(1000);
        assert_eq!((first.bytes(), gate.held()), (20, 20));
    }

    #[test]
    fn a_panic_gives_the_memory_back() {
        let gate = MemoryGate::new(100);
        let result = std::panic::catch_unwind(|| {
            let _memory = gate.reserve(100);
            panic!("the work failed");
        });
        assert!(result.is_err());
        assert_eq!(gate.reserve(100).bytes(), 100);
    }
}
