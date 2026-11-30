//! Bounded live requests. Only the document thread settles promises and runs script.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use lumen_error::{record, ErrorTier, LumenError, Subsystem};

use crate::{FetchResolver, ScriptFetchRequest, ScriptFetchResponse};

const MAX_WORKERS: usize = 4;
static WORKERS: AtomicUsize = AtomicUsize::new(0);

struct Permit;

impl Drop for Permit {
    fn drop(&mut self) {
        WORKERS.fetch_sub(1, Ordering::Relaxed);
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
        if queued >= limit.min(MAX_WORKERS)
            || WORKERS
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    (n < MAX_WORKERS).then_some(n + 1)
                })
                .is_err()
        {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Script,
                "FETCH_BUSY",
                "interactive request limit reached",
            ));
        }
        let permit = Permit;
        let result = Arc::new(OnceLock::new());
        let output = Arc::clone(&result);
        std::thread::Builder::new()
            .name("lumen-fetch".into())
            .spawn(move || {
                let _permit = permit;
                let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    resolver(&origin, &request)
                }))
                .unwrap_or_else(|_| {
                    Err(record(
                        ErrorTier::High,
                        Subsystem::Net,
                        "FETCH_WORKER_FAILED",
                        "interactive request worker failed",
                    ))
                });
                let _ = output.set(response);
            })
            .map_err(|_| {
                record(
                    ErrorTier::Medium,
                    Subsystem::Net,
                    "FETCH_WORKER_START",
                    "could not start interactive request worker",
                )
            })?;
        Ok(Self {
            promise,
            signal,
            result,
        })
    }
}
