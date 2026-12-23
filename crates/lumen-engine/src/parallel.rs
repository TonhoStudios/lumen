//! Runs independent jobs of a page load, such as its downloads, at the same time.
//!
//! Inside the content sandbox no thread is started and the jobs run one after another.
//!
//! Jobs that decode images do not add up their memory: `lumen-image` bounds what the decodes
//! of the process hold together, so photos wait for each other while downloads and small images
//! overlap.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

/// How many jobs run at once, the calling thread included.
const MAX_WORKERS: usize = 8;

/// Stack of each worker. Decoding an SVG image walks its tree recursively.
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Runs `work` for every item of `jobs` and returns the results in the order of `jobs`.
///
/// The calling thread takes jobs too, so all of them finish even when no worker can start.
pub(crate) fn run_in_parallel<J, T, F>(jobs: &[J], work: F) -> Vec<T>
where
    J: Sync,
    T: Send,
    F: Fn(&J) -> T + Sync,
{
    if jobs.len() < 2 || crate::sandbox::is_content_sandbox_active() {
        return jobs.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, T)>> = Mutex::new(Vec::with_capacity(jobs.len()));
    let take_jobs = || loop {
        let index = next.fetch_add(1, Ordering::Relaxed);
        let Some(job) = jobs.get(index) else {
            break;
        };
        let result = work(job);
        results
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((index, result));
    };
    // Errors written by a worker go where the caller's errors go.
    let log_dir = lumen_error::thread_log_dir_override();
    std::thread::scope(|scope| {
        for _ in 1..MAX_WORKERS.min(jobs.len()) {
            let log_dir = log_dir.clone();
            let take_jobs = &take_jobs;
            let worker = std::thread::Builder::new()
                .name("lumen-loader".into())
                .stack_size(WORKER_STACK_BYTES)
                .spawn_scoped(scope, move || {
                    lumen_error::set_thread_log_dir_override(log_dir);
                    take_jobs();
                });
            if worker.is_err() {
                break;
            }
        }
        take_jobs();
    });
    let mut results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    results.sort_unstable_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn jobs_overlap_and_results_keep_their_order() {
        // Every job waits for all the others: this ends only when they run at the same time.
        let barrier = Barrier::new(MAX_WORKERS);
        let jobs: Vec<usize> = (0..MAX_WORKERS).collect();
        let results = run_in_parallel(&jobs, |job| {
            barrier.wait();
            job * 10
        });
        assert_eq!(results, [0, 10, 20, 30, 40, 50, 60, 70]);
    }

    #[test]
    fn more_jobs_than_workers_all_finish() {
        let jobs: Vec<usize> = (0..100).collect();
        assert_eq!(run_in_parallel(&jobs, |job| *job), jobs);
        assert!(run_in_parallel(&[] as &[usize], |job| *job).is_empty());
    }
}
