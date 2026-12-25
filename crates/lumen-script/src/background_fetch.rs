//! Bounded live requests on a shared worker pool. Only the document thread settles promises
//! and runs script.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use lumen_error::{record, ErrorTier, LumenError, Subsystem};

use crate::{FetchResolver, ScriptFetchRequest, ScriptFetchResponse};

/// Maximum concurrent OS worker threads across the process.
const MAX_WORKERS: usize = 8;
/// Maximum queued jobs waiting for a worker thread, so a hostile process cannot grow memory
/// without bound.
const MAX_QUEUED_JOBS: usize = 256;

struct FetchJob {
    resolver: FetchResolver,
    origin: String,
    request: ScriptFetchRequest,
    output: Arc<OnceLock<Result<ScriptFetchResponse, LumenError>>>,
}

struct WorkerPool {
    state: Mutex<PoolState>,
    wake: Condvar,
}

#[derive(Default)]
struct PoolState {
    queue: VecDeque<FetchJob>,
    workers: usize,
}

fn worker_pool() -> &'static Arc<WorkerPool> {
    static POOL: OnceLock<Arc<WorkerPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        Arc::new(WorkerPool {
            state: Mutex::new(PoolState::default()),
            wake: Condvar::new(),
        })
    })
}

fn spawn_worker(
    resolver: FetchResolver,
    origin: String,
    request: ScriptFetchRequest,
    queued: usize,
    limit: usize,
) -> Result<Arc<OnceLock<Result<ScriptFetchResponse, LumenError>>>, LumenError> {
    if queued >= limit {
        return Err(record(
            ErrorTier::Medium,
            Subsystem::Script,
            "FETCH_BUSY",
            "interactive request limit reached",
        ));
    }
    let pool = worker_pool();
    let result = Arc::new(OnceLock::new());
    let job = FetchJob {
        resolver,
        origin,
        request,
        output: Arc::clone(&result),
    };
    let should_spawn = {
        let mut state = pool.state.lock().map_err(|_| {
            record(
                ErrorTier::High,
                Subsystem::Net,
                "FETCH_WORKER_START",
                "interactive request queue lock poisoned",
            )
        })?;
        if state.queue.len() >= MAX_QUEUED_JOBS {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "FETCH_BUSY",
                "interactive request limit reached",
            ));
        }
        state.queue.push_back(job);
        if state.workers < MAX_WORKERS {
            state.workers += 1;
            true
        } else {
            false
        }
    };
    if should_spawn {
        let pool_ref = Arc::clone(pool);
        if std::thread::Builder::new()
            .name("lumen-fetch".into())
            .spawn(move || run_worker_loop(&pool_ref))
            .is_err()
        {
            if let Ok(mut state) = pool.state.lock() {
                state.workers = state.workers.saturating_sub(1);
            }
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Net,
                "FETCH_WORKER_START",
                "could not start interactive request worker",
            ));
        }
    } else {
        pool.wake.notify_one();
    }
    Ok(result)
}

fn run_worker_loop(pool: &WorkerPool) {
    loop {
        let job = {
            let Ok(mut state) = pool.state.lock() else {
                return;
            };
            while state.queue.is_empty() {
                let (next_state, wait_res) = match pool
                    .wake
                    .wait_timeout(state, std::time::Duration::from_secs(10))
                {
                    Ok(pair) => pair,
                    Err(_) => return,
                };
                state = next_state;
                if state.queue.is_empty() && wait_res.timed_out() {
                    state.workers = state.workers.saturating_sub(1);
                    return;
                }
            }
            state.queue.pop_front()
        };
        let Some(job) = job else {
            continue;
        };
        let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (job.resolver)(&job.origin, &job.request)
        }))
        .unwrap_or_else(|_| {
            Err(record(
                ErrorTier::High,
                Subsystem::Net,
                "FETCH_WORKER_FAILED",
                "interactive request worker failed",
            ))
        });
        let _ = job.output.set(response);
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PendingFetch {
    pub promise: usize,
    pub signal: Option<usize>,
    pub result: Arc<OnceLock<Result<ScriptFetchResponse, LumenError>>>,
}

impl PendingFetch {
    pub fn start(
        promise: usize,
        signal: Option<usize>,
        resolver: FetchResolver,
        origin: String,
        request: ScriptFetchRequest,
        queued: usize,
        limit: usize,
    ) -> Result<Self, LumenError> {
        let result = spawn_worker(resolver, origin, request, queued, limit)?;
        Ok(Self {
            promise,
            signal,
            result,
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PendingXhr {
    pub xhr: crate::ScriptValue,
    pub method: String,
    pub url: String,
    pub target: String,
    pub result: Arc<OnceLock<Result<ScriptFetchResponse, LumenError>>>,
}

impl PendingXhr {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        xhr: crate::ScriptValue,
        method: String,
        url: String,
        target: String,
        resolver: FetchResolver,
        origin: String,
        request: ScriptFetchRequest,
        queued: usize,
        limit: usize,
    ) -> Result<Self, LumenError> {
        let result = spawn_worker(resolver, origin, request, queued, limit)?;
        Ok(Self {
            xhr,
            method,
            url,
            target,
            result,
        })
    }
}
