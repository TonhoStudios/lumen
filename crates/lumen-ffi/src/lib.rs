#![allow(non_snake_case)]
//! Thread-affine numeric handles. No Rust-owned pointer escapes a call.
use lumen_error::{record, ErrorTier, Subsystem};
use lumen_runtime_client::WebView;
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(1);
thread_local! {static VIEWS:RefCell<HashMap<u64,WebView>>=RefCell::new(HashMap::new());}
type Receiver = extern "C" fn(*const u8, usize, usize);

fn failure(code: &'static str) -> i32 {
    let _ = record(
        ErrorTier::Medium,
        Subsystem::Engine,
        code,
        "native SDK call failed",
    );
    -1
}

#[no_mangle]
pub extern "C" fn lumen_abi_version() -> u32 {
    1
}

/// # Safety
/// For nonzero len, ptr must point to len readable bytes for the call.
#[no_mangle]
pub unsafe extern "C" fn lumen_open(ptr: *const u8, len: usize) -> u64 {
    let result = if len == 0 {
        WebView::new()
    } else {
        // SAFETY: the caller supplies an immutable path for this call.
        let Some(path) = (unsafe { input(ptr, len) }) else {
            failure("ABI_PATH");
            return 0;
        };
        WebView::open(path)
    };
    let Ok(view) = result else {
        failure("ABI_OPEN");
        return 0;
    };
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    VIEWS.with(|map| map.borrow_mut().insert(id, view));
    id
}

unsafe fn input<'a>(ptr: *const u8, len: usize) -> Option<&'a str> {
    if ptr.is_null() || len == 0 || len > 4 * 1024 * 1024 + 32 {
        return None;
    }
    // SAFETY: public entry points require a valid input region through return.
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(ptr, len) }).ok()
}

/// # Safety
/// ptr must cover len bytes. The callback must copy data before returning and
/// must never throw across this ABI. Use handles on their creating thread.
#[no_mangle]
pub unsafe extern "C" fn lumen_call(
    id: u64,
    ptr: *const u8,
    len: usize,
    receiver: Option<Receiver>,
    context: usize,
) -> i32 {
    // SAFETY: the input is used synchronously before invoking the callback.
    let Some(op) = (unsafe { input(ptr, len) }) else {
        return failure("ABI_INPUT");
    };
    if op.split(' ').next() == Some("close") {
        return failure("ABI_CLOSE");
    }
    let Some(result) = VIEWS.with(|m| m.borrow_mut().get_mut(&id).map(|v| v.command(op))) else {
        return failure("ABI_HANDLE");
    };
    let (status, data) = match result {
        Ok(bytes) => (0, bytes),
        Err(err) => {
            let _ = failure("ABI_COMMAND");
            (1, err.to_string().into_bytes())
        }
    };
    if let Some(cb) = receiver {
        cb(data.as_ptr(), data.len(), context);
    }
    status
}

#[no_mangle]
pub extern "C" fn lumen_close(id: u64) -> i32 {
    match VIEWS.with(|map| map.borrow_mut().remove(&id)) {
        Some(v) => {
            if v.close().is_ok() {
                0
            } else {
                failure("ABI_CLOSE")
            }
        }
        _ => failure("ABI_CLOSE"),
    }
}
