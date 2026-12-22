#![allow(unsafe_code)]
#![allow(clippy::upper_case_acronyms)]

//! Win32 FFI window backend for Windows (`user32` / `gdi32` / `kernel32`).
//!
//! All `unsafe` code in the window crate is isolated exclusively to this module.
//! Every `unsafe` block carries an inline `// SAFETY: ...` justification and is audited
//! in `UNSAFE_AUDIT.md`.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};

use lumen_display::Framebuffer;
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_limits::ResourceLimits;

use crate::{
    validate_framebuffer, write_rgba_as_bgra, CursorIcon, KeyCode, MouseButton, WindowBackend,
    WindowConfig, WindowEvent,
};

type HWND = *mut c_void;
type HDC = *mut c_void;
type HINSTANCE = *mut c_void;
type HICON = *mut c_void;
type HCURSOR = *mut c_void;
type HBRUSH = *mut c_void;
type HMENU = *mut c_void;
type LPARAM = isize;
type WPARAM = usize;
type LRESULT = isize;
type ATOM = u16;
type BOOL = i32;
type UINT = u32;
type DWORD = u32;
type LONG = i32;
type WORD = u16;
type HANDLE = *mut c_void;
type WNDPROC = Option<unsafe extern "system" fn(HWND, UINT, WPARAM, LPARAM) -> LRESULT>;

const GWLP_USERDATA: i32 = -21;
const CS_VREDRAW: u32 = 0x0001;
const CS_HREDRAW: u32 = 0x0002;
const CW_USEDEFAULT: i32 = -0x8000_0000;
const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
const SW_SHOW: i32 = 5;
const PM_REMOVE: u32 = 0x0001;
const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;

const WM_DESTROY: u32 = 0x0002;
const WM_SIZE: u32 = 0x0005;
const WM_SETFOCUS: u32 = 0x0007;
const WM_KILLFOCUS: u32 = 0x0008;
const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETCURSOR: u32 = 0x0020;
const WM_NCCREATE: u32 = 0x0081;
const WM_NCDESTROY: u32 = 0x0082;
const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_RBUTTONDOWN: u32 = 0x0204;
const WM_RBUTTONUP: u32 = 0x0205;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_MBUTTONUP: u32 = 0x0208;
const WM_MOUSEWHEEL: u32 = 0x020A;
const WM_XBUTTONDOWN: u32 = 0x020B;
const WM_MOUSEHWHEEL: u32 = 0x020E;

const HTCLIENT: u16 = 1;
const XBUTTON1: u16 = 0x0001;
const XBUTTON2: u16 = 0x0002;

const VK_BACK: usize = 0x08;
const VK_TAB: usize = 0x09;
const VK_RETURN: usize = 0x0D;
const VK_MENU: i32 = 0x12;
const VK_ESCAPE: usize = 0x1B;
const VK_SPACE: usize = 0x20;
const VK_PRIOR: usize = 0x21;
const VK_NEXT: usize = 0x22;
const VK_END: usize = 0x23;
const VK_HOME: usize = 0x24;
const VK_LEFT: usize = 0x25;
const VK_UP: usize = 0x26;
const VK_RIGHT: usize = 0x27;
const VK_DOWN: usize = 0x28;

const IDC_ARROW: *const u16 = 32512usize as *const u16;
const IDC_HAND: *const u16 = 32649usize as *const u16;

const BI_RGB: u32 = 0;
const DIB_RGB_COLORS: u32 = 0;
const SRCCOPY: u32 = 0x00CC_0020;

/// Scroll pixels per standard Win32 `WHEEL_DELTA` (120) notch.
const SCROLL_STEP_PX: f32 = 40.0;
const MAX_MESSAGES_PER_POLL: usize = 4096;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct POINT {
    x: LONG,
    y: LONG,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct RECT {
    left: LONG,
    top: LONG,
    right: LONG,
    bottom: LONG,
}

#[repr(C)]
struct MSG {
    hwnd: HWND,
    message: UINT,
    w_param: WPARAM,
    l_param: LPARAM,
    time: DWORD,
    pt: POINT,
    l_private: DWORD,
}

impl Default for MSG {
    fn default() -> Self {
        Self {
            hwnd: null_mut(),
            message: 0,
            w_param: 0,
            l_param: 0,
            time: 0,
            pt: POINT::default(),
            l_private: 0,
        }
    }
}

#[repr(C)]
struct PAINTSTRUCT {
    hdc: HDC,
    f_erase: BOOL,
    rc_paint: RECT,
    f_restore: BOOL,
    f_inc_update: BOOL,
    rgb_reserved: [u8; 32],
}

impl Default for PAINTSTRUCT {
    fn default() -> Self {
        Self {
            hdc: null_mut(),
            f_erase: 0,
            rc_paint: RECT::default(),
            f_restore: 0,
            f_inc_update: 0,
            rgb_reserved: [0; 32],
        }
    }
}

#[repr(C)]
struct CREATESTRUCTW {
    lp_create_params: *mut c_void,
    h_instance: HINSTANCE,
    h_menu: HMENU,
    hwnd_parent: HWND,
    cy: i32,
    cx: i32,
    y: i32,
    x: i32,
    style: LONG,
    lpsz_name: *const u16,
    lpsz_class: *const u16,
    dw_ex_style: DWORD,
}

#[repr(C)]
struct WNDCLASSEXW {
    cb_size: UINT,
    style: UINT,
    lpfn_wnd_proc: WNDPROC,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: HINSTANCE,
    h_icon: HICON,
    h_cursor: HCURSOR,
    h_br_background: HBRUSH,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: HICON,
}

#[repr(C)]
#[derive(Default)]
struct BITMAPINFOHEADER {
    bi_size: DWORD,
    bi_width: LONG,
    bi_height: LONG,
    bi_planes: WORD,
    bi_bit_count: WORD,
    bi_compression: DWORD,
    bi_size_image: DWORD,
    bi_x_pels_per_meter: LONG,
    bi_y_pels_per_meter: LONG,
    bi_clr_used: DWORD,
    bi_clr_important: DWORD,
}

#[repr(C)]
#[derive(Default)]
struct RGBQUAD {
    rgb_blue: u8,
    rgb_green: u8,
    rgb_red: u8,
    rgb_reserved: u8,
}

#[repr(C)]
#[derive(Default)]
struct BITMAPINFO {
    bmi_header: BITMAPINFOHEADER,
    bmi_colors: [RGBQUAD; 1],
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> ATOM;
    fn CreateWindowExW(
        dw_ex_style: DWORD,
        lp_class_name: *const u16,
        lp_window_name: *const u16,
        dw_style: DWORD,
        x: i32,
        y: i32,
        n_width: i32,
        n_height: i32,
        h_wnd_parent: HWND,
        h_menu: HMENU,
        h_instance: HINSTANCE,
        lp_param: *mut c_void,
    ) -> HWND;
    fn DestroyWindow(h_wnd: HWND) -> BOOL;
    fn DefWindowProcW(h_wnd: HWND, msg: UINT, w_param: WPARAM, l_param: LPARAM) -> LRESULT;
    fn PeekMessageW(
        lp_msg: *mut MSG,
        h_wnd: HWND,
        w_msg_filter_min: UINT,
        w_msg_filter_max: UINT,
        w_remove_msg: UINT,
    ) -> BOOL;
    fn TranslateMessage(lp_msg: *const MSG) -> BOOL;
    fn DispatchMessageW(lp_msg: *const MSG) -> LRESULT;
    fn ShowWindow(h_wnd: HWND, n_cmd_show: i32) -> BOOL;
    fn SetWindowTextW(h_wnd: HWND, lp_string: *const u16) -> BOOL;
    fn LoadCursorW(h_instance: HINSTANCE, lp_cursor_name: *const u16) -> HCURSOR;
    fn SetCursor(h_cursor: HCURSOR) -> HCURSOR;
    fn GetDC(h_wnd: HWND) -> HDC;
    fn ReleaseDC(h_wnd: HWND, h_dc: HDC) -> i32;
    fn BeginPaint(h_wnd: HWND, lp_paint: *mut PAINTSTRUCT) -> HDC;
    fn EndPaint(h_wnd: HWND, lp_paint: *const PAINTSTRUCT) -> BOOL;
    fn AdjustWindowRectEx(
        lp_rect: *mut RECT,
        dw_style: DWORD,
        b_menu: BOOL,
        dw_ex_style: DWORD,
    ) -> BOOL;
    fn GetKeyState(n_virt_key: i32) -> i16;
    fn GetCursorPos(lp_point: *mut POINT) -> BOOL;
    fn ScreenToClient(h_wnd: HWND, lp_point: *mut POINT) -> BOOL;
    fn GetClientRect(h_wnd: HWND, lp_rect: *mut RECT) -> BOOL;

    #[cfg(target_pointer_width = "64")]
    fn SetWindowLongPtrW(h_wnd: HWND, n_index: i32, dw_new_long: isize) -> isize;
    #[cfg(target_pointer_width = "64")]
    fn GetWindowLongPtrW(h_wnd: HWND, n_index: i32) -> isize;

    #[cfg(target_pointer_width = "32")]
    fn SetWindowLongW(h_wnd: HWND, n_index: i32, dw_new_long: i32) -> i32;
    #[cfg(target_pointer_width = "32")]
    fn GetWindowLongW(h_wnd: HWND, n_index: i32) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn StretchDIBits(
        hdc: HDC,
        x_dest: i32,
        y_dest: i32,
        dest_width: i32,
        dest_height: i32,
        x_src: i32,
        y_src: i32,
        src_width: i32,
        src_height: i32,
        lp_bits: *const c_void,
        lpbmi: *const BITMAPINFO,
        i_usage: UINT,
        rop: DWORD,
    ) -> i32;
}

/// `MEMORYSTATUSEX` of the Win32 API.
#[repr(C)]
#[derive(Default)]
struct MEMORYSTATUSEX {
    dw_length: DWORD,
    dw_memory_load: DWORD,
    ull_total_phys: u64,
    ull_avail_phys: u64,
    ull_total_page_file: u64,
    ull_avail_page_file: u64,
    ull_total_virtual: u64,
    ull_avail_virtual: u64,
    ull_avail_extended_virtual: u64,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(lp_module_name: *const u16) -> HINSTANCE;
    fn GetLastError() -> DWORD;
    fn GlobalMemoryStatusEx(lp_buffer: *mut MEMORYSTATUSEX) -> BOOL;
    fn GetCurrentProcess() -> HANDLE;
    fn K32GetProcessMemoryInfo(
        process: HANDLE,
        counters: *mut PROCESS_MEMORY_COUNTERS,
        cb: DWORD,
    ) -> BOOL;
    fn CreateJobObjectW(job_attributes: *mut c_void, name: *const u16) -> HANDLE;
    fn SetInformationJobObject(
        job: HANDLE,
        info_class: i32,
        info: *mut c_void,
        info_length: DWORD,
    ) -> BOOL;
    fn QueryInformationJobObject(
        job: HANDLE,
        info_class: i32,
        info: *mut c_void,
        info_length: DWORD,
        return_length: *mut DWORD,
    ) -> BOOL;
    fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> BOOL;
    fn CreateIoCompletionPort(
        file: HANDLE,
        existing_port: HANDLE,
        completion_key: usize,
        concurrent_threads: DWORD,
    ) -> HANDLE;
    fn GetQueuedCompletionStatus(
        port: HANDLE,
        bytes_transferred: *mut DWORD,
        completion_key: *mut usize,
        overlapped: *mut *mut c_void,
        milliseconds: DWORD,
    ) -> BOOL;
    fn CloseHandle(handle: HANDLE) -> BOOL;
}

const JOB_OBJECT_ASSOCIATE_COMPLETION_PORT_INFORMATION: i32 = 7;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
const JOB_OBJECT_LIMIT_PROCESS_MEMORY: DWORD = 0x0000_0100;
const JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION: DWORD = 0x0000_0400;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: DWORD = 0x0000_2000;
const JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT: DWORD = 9;
/// Job messages that say the process in the job has ended.
const JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO: DWORD = 4;
const JOB_OBJECT_MSG_EXIT_PROCESS: DWORD = 7;
const JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS: DWORD = 8;
/// `INVALID_HANDLE_VALUE`, which asks `CreateIoCompletionPort` for a port with no file.
const INVALID_HANDLE_VALUE: HANDLE = std::ptr::without_provenance_mut(usize::MAX);

/// `JOBOBJECT_BASIC_LIMIT_INFORMATION` of the Win32 API.
#[repr(C)]
#[derive(Default)]
struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: DWORD,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: DWORD,
    affinity: usize,
    priority_class: DWORD,
    scheduling_class: DWORD,
}

/// `IO_COUNTERS` of the Win32 API.
#[repr(C)]
#[derive(Default)]
struct IO_COUNTERS {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

/// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` of the Win32 API.
#[repr(C)]
#[derive(Default)]
struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    basic_limit_information: JOBOBJECT_BASIC_LIMIT_INFORMATION,
    io_info: IO_COUNTERS,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

/// `JOBOBJECT_ASSOCIATE_COMPLETION_PORT` of the Win32 API.
#[repr(C)]
struct JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
    completion_key: *mut c_void,
    completion_port: HANDLE,
}

/// `PROCESS_MEMORY_COUNTERS` of the Win32 API.
#[repr(C)]
#[derive(Default)]
struct PROCESS_MEMORY_COUNTERS {
    cb: DWORD,
    page_fault_count: DWORD,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
}

/// Peak working set of this process, in bytes, as `K32GetProcessMemoryInfo` reports it.
pub(crate) fn peak_working_set() -> Option<u64> {
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: DWORD::try_from(size_of::<PROCESS_MEMORY_COUNTERS>()).ok()?,
        ..PROCESS_MEMORY_COUNTERS::default()
    };
    let size = counters.cb;
    // SAFETY: `GetCurrentProcess` returns a pseudo handle that needs no closing and is valid
    // for the whole process. `counters` is a live, writable `PROCESS_MEMORY_COUNTERS` whose
    // `cb` and the `cb` argument hold its size; the call writes only inside it and keeps no
    // pointer to it.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    (ok != 0)
        .then(|| u64::try_from(counters.peak_working_set_size).ok())
        .flatten()
}

/// A job object that caps the committed memory of the process put in it, and kills that
/// process when the job is closed. Only the host holds the handles; the process in the job
/// never sees them, so it cannot lift its own limit.
pub(crate) struct MemoryJob {
    job: HANDLE,
    /// Receives the job's messages, among them the one sent when the process hits its limit.
    port: HANDLE,
    /// Set once the job has reported that its process ended.
    exited: std::sync::atomic::AtomicBool,
}

// SAFETY: a job object handle and a completion port handle are kernel handles that any
// thread may use; `MemoryJob` owns both and closes them only in `drop`, which needs `&mut`.
unsafe impl Send for MemoryJob {}
// SAFETY: every method taking `&self` only passes the handles to thread-safe kernel calls
// (`QueryInformationJobObject`, `GetQueuedCompletionStatus`); the only state it changes is
// the atomic `exited` flag.
unsafe impl Sync for MemoryJob {}

impl MemoryJob {
    /// Puts the process behind `process` in a new job that lets it commit at most
    /// `limit_bytes`. `process` must stay a live process handle for the length of the call.
    pub(crate) fn limit(process: HANDLE, limit_bytes: usize) -> Result<Self, LumenError> {
        // SAFETY: null attributes and a null name ask for an unnamed job with default
        // security; the call keeps neither pointer.
        let job = unsafe { CreateJobObjectW(null_mut(), null()) };
        if job.is_null() {
            return Err(job_error("CreateJobObjectW"));
        }
        // SAFETY: `INVALID_HANDLE_VALUE` with a null existing port asks for a new port that
        // is tied to no file; the call keeps no pointer from us.
        let port = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1) };
        if port.is_null() {
            let err = job_error("CreateIoCompletionPort");
            close_handle(job);
            return Err(err);
        }
        // From here on, `drop` closes both handles on every early return.
        let created = Self {
            job,
            port,
            exited: std::sync::atomic::AtomicBool::new(false),
        };
        let mut association = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            completion_key: null_mut(),
            completion_port: port,
        };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
            | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        limits.process_memory_limit = limit_bytes;
        let association_size = DWORD::try_from(size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>())
            .map_err(|_| job_error("JOBOBJECT_ASSOCIATE_COMPLETION_PORT size"))?;
        let limits_size = DWORD::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>())
            .map_err(|_| job_error("JOBOBJECT_EXTENDED_LIMIT_INFORMATION size"))?;
        // SAFETY: `job` is the live job handle created above; `association` is a live,
        // initialised `JOBOBJECT_ASSOCIATE_COMPLETION_PORT` of `association_size` bytes that
        // the call only reads and does not keep.
        let associated = unsafe {
            SetInformationJobObject(
                job,
                JOB_OBJECT_ASSOCIATE_COMPLETION_PORT_INFORMATION,
                (&raw mut association).cast(),
                association_size,
            )
        };
        if associated == 0 {
            return Err(job_error("SetInformationJobObject(completion port)"));
        }
        // SAFETY: as above, with a live `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` of
        // `limits_size` bytes that the call only reads and does not keep.
        let limited = unsafe {
            SetInformationJobObject(
                job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                (&raw mut limits).cast(),
                limits_size,
            )
        };
        if limited == 0 {
            return Err(job_error("SetInformationJobObject(memory limit)"));
        }
        // SAFETY: `job` is live, and the caller guarantees that `process` is a live process
        // handle for the length of this call; the job keeps its own reference to the process.
        if unsafe { AssignProcessToJobObject(job, process) } == 0 {
            return Err(job_error("AssignProcessToJobObject"));
        }
        Ok(created)
    }

    /// Whether the process has tried to commit more than its limit since the last call:
    /// reads, without waiting, the messages the job has posted.
    pub(crate) fn limit_hit(&self) -> bool {
        self.read_messages(0)
    }

    /// For a process that has exited: waits up to `wait_ms` for the job to report the exit
    /// and tells whether it reported the limit before. The job posts its messages in order,
    /// so a limit that stopped the process is never missed for arriving late.
    pub(crate) fn limit_hit_before_exit(&self, wait_ms: u32) -> bool {
        use std::sync::atomic::Ordering;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms.into());
        let mut hit = false;
        while !self.exited.load(Ordering::Relaxed) {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            let wait = DWORD::try_from(left.as_millis())
                .unwrap_or(DWORD::MAX)
                .max(1);
            hit |= self.read_messages(wait);
        }
        hit | self.read_messages(0)
    }

    /// Reads the messages the job has posted, waiting up to `first_wait_ms` for the first;
    /// returns whether one was the memory limit, and notes an exit.
    fn read_messages(&self, first_wait_ms: DWORD) -> bool {
        let mut hit = false;
        let mut wait = first_wait_ms;
        loop {
            let mut message: DWORD = 0;
            let mut key: usize = 0;
            let mut overlapped: *mut c_void = null_mut();
            // SAFETY: `self.port` is the live completion port this struct owns; the three out
            // pointers name live, writable locals, and the call returns after at most `wait`
            // milliseconds (at once when it is zero).
            let got = unsafe {
                GetQueuedCompletionStatus(
                    self.port,
                    &raw mut message,
                    &raw mut key,
                    &raw mut overlapped,
                    wait,
                )
            };
            if got == 0 {
                return hit;
            }
            wait = 0;
            hit |= message == JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT;
            if matches!(
                message,
                JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO
                    | JOB_OBJECT_MSG_EXIT_PROCESS
                    | JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS
            ) {
                self.exited
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    /// The most memory the process in the job has committed, in bytes.
    pub(crate) fn peak_bytes(&self) -> Option<u64> {
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        let size = DWORD::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).ok()?;
        // SAFETY: `self.job` is the live job handle this struct owns; `info` is a live,
        // writable `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` of `size` bytes that the call fills
        // and does not keep; a null return length is allowed.
        let ok = unsafe {
            QueryInformationJobObject(
                self.job,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                (&raw mut info).cast(),
                size,
                null_mut(),
            )
        };
        (ok != 0)
            .then(|| u64::try_from(info.peak_process_memory_used).ok())
            .flatten()
    }
}

impl Drop for MemoryJob {
    fn drop(&mut self) {
        // Closing the job kills a process still in it (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
        close_handle(self.port);
        close_handle(self.job);
    }
}

fn close_handle(handle: HANDLE) {
    // SAFETY: `handle` is a live handle created by this module and closed exactly once,
    // by its owner.
    let _closed = unsafe { CloseHandle(handle) };
}

fn job_error(step: &str) -> LumenError {
    // SAFETY: `GetLastError` only reads the calling thread's last-error value.
    let code = unsafe { GetLastError() };
    record(
        ErrorTier::Critical,
        Subsystem::Window,
        "PROCESS_MEMORY_LIMIT_FAILED",
        format!("could not limit the memory of the content process: {step} failed (error {code})"),
    )
}

/// Physical memory of the machine, in bytes, as `GlobalMemoryStatusEx` reports it.
pub(crate) fn total_physical_memory() -> Option<u64> {
    let mut status = MEMORYSTATUSEX {
        dw_length: DWORD::try_from(size_of::<MEMORYSTATUSEX>()).ok()?,
        ..MEMORYSTATUSEX::default()
    };
    // SAFETY: `status` is a live, writable `MEMORYSTATUSEX` whose `dw_length` holds its size,
    // as the call requires; the call only writes inside it and keeps no pointer to it.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    (ok != 0 && status.ull_total_phys > 0).then_some(status.ull_total_phys)
}

struct Win32State {
    width: u32,
    height: u32,
    open: bool,
    destroyed: bool,
    cursor: CursorIcon,
    events: Vec<WindowEvent>,
    high_surrogate: Option<u16>,
    bgra: Vec<u8>,
    fb_width: u32,
    fb_height: u32,
    arrow_cursor: HCURSOR,
    hand_cursor: HCURSOR,
}

/// Native Win32 window backed by `HWND` and GDI `StretchDIBits` presentation.
pub(crate) struct Win32Window {
    hwnd: HWND,
    state: *mut RefCell<Win32State>,
    limits: ResourceLimits,
}

impl Win32Window {
    pub(crate) fn open(
        config: WindowConfig,
        placement: crate::Placement,
    ) -> Result<Self, LumenError> {
        let req_w = i32::try_from(config.width).map_err(|_| {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                "WIN32_DIMENSION_OVERFLOW",
                "window width exceeds Win32 i32 limit",
            )
        })?;
        let req_h = i32::try_from(config.height).map_err(|_| {
            record(
                ErrorTier::Critical,
                Subsystem::Window,
                "WIN32_DIMENSION_OVERFLOW",
                "window height exceeds Win32 i32 limit",
            )
        })?;

        // SAFETY: Passing null returns the HMODULE/HINSTANCE of the current executable.
        let hinstance = unsafe { GetModuleHandleW(null()) };
        if hinstance.is_null() {
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "WIN32_HINSTANCE_FAILED",
                "GetModuleHandleW returned null",
            ));
        }

        // SAFETY: Passing NULL hInstance with Win32 predefined cursor resource IDs loads shared system cursors.
        let arrow_cursor = unsafe { LoadCursorW(null_mut(), IDC_ARROW) };
        // SAFETY: Passing NULL hInstance with Win32 predefined cursor resource IDs loads shared system cursors.
        let hand_cursor = unsafe { LoadCursorW(null_mut(), IDC_HAND) };

        let class_name = encode_wide_null("LumenWindowClass");
        let wnd_class = WNDCLASSEXW {
            cb_size: size_of::<WNDCLASSEXW>() as UINT,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfn_wnd_proc: Some(wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinstance,
            h_icon: null_mut(),
            h_cursor: arrow_cursor,
            h_br_background: null_mut(),
            lpsz_menu_name: null(),
            lpsz_class_name: class_name.as_ptr(),
            h_icon_sm: null_mut(),
        };

        // SAFETY: `wnd_class` has `cb_size` initialized and points to null-terminated static class name.
        let atom = unsafe { RegisterClassExW(&wnd_class) };
        if atom == 0 {
            // SAFETY: `GetLastError` reads thread-local Win32 error code with no pointer preconditions.
            let err_code = unsafe { GetLastError() };
            if err_code != ERROR_CLASS_ALREADY_EXISTS {
                return Err(record(
                    ErrorTier::Critical,
                    Subsystem::Window,
                    "WIN32_REGISTER_CLASS_FAILED",
                    format!("RegisterClassExW failed with error {err_code}"),
                ));
            }
        }

        let child = placement.parent != 0;
        let style = if child {
            0x40000000 | 0x04000000
        } else if placement.frameless {
            0x80000000
        } else {
            WS_OVERLAPPEDWINDOW
        };
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: req_w,
            bottom: req_h,
        };
        // SAFETY: `rect` is a valid stack-allocated `RECT` passed to `AdjustWindowRectEx`.
        let adjusted = unsafe { AdjustWindowRectEx(&mut rect, style, 0, 0) };
        let (outer_w, outer_h) = if adjusted != 0 {
            (
                rect.right.saturating_sub(rect.left),
                rect.bottom.saturating_sub(rect.top),
            )
        } else {
            (req_w, req_h)
        };

        let title_wide = encode_wide_null(&config.title);
        let state_ptr = Box::into_raw(Box::new(RefCell::new(Win32State {
            width: config.width,
            height: config.height,
            open: true,
            destroyed: false,
            cursor: CursorIcon::Default,
            events: Vec::new(),
            high_surrogate: None,
            bgra: Vec::new(),
            fb_width: 0,
            fb_height: 0,
            arrow_cursor,
            hand_cursor,
        })));

        // SAFETY: `class_name` and `title_wide` are valid UTF-16 null-terminated buffers for the
        // duration of `CreateWindowExW`, and `state_ptr` is uniquely owned by `Box::into_raw`
        // until reclaimed on failure below or in `Drop` after `DestroyWindow`.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                title_wide.as_ptr(),
                style,
                if child {
                    i32::from(placement.x)
                } else {
                    CW_USEDEFAULT
                },
                if child {
                    i32::from(placement.y)
                } else {
                    CW_USEDEFAULT
                },
                outer_w,
                outer_h,
                placement.parent as HWND,
                null_mut(),
                hinstance,
                state_ptr.cast::<c_void>(),
            )
        };

        if hwnd.is_null() {
            // SAFETY: `GetLastError` reads thread-local Win32 error code.
            let err_code = unsafe { GetLastError() };
            // SAFETY: `CreateWindowExW` returned null and `WM_NCDESTROY` never frees `state_ptr`,
            // so `state_ptr` has no remaining aliases and can be reclaimed safely here.
            unsafe { drop(Box::from_raw(state_ptr)) };
            return Err(record(
                ErrorTier::Critical,
                Subsystem::Window,
                "WIN32_CREATE_WINDOW_FAILED",
                format!("CreateWindowExW failed with error {err_code}"),
            ));
        }

        // SAFETY: `hwnd` is a valid newly created window handle on this thread.
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
        }

        Ok(Self {
            hwnd,
            state: state_ptr,
            limits: config.limits,
        })
    }

    fn state_cell(&self) -> &RefCell<Win32State> {
        // SAFETY: `self.state` originates from `Box::into_raw` in `open` and remains valid and
        // non-null until `Win32Window::drop` destroys the HWND and frees the allocation.
        unsafe { &*self.state }
    }
}

impl WindowBackend for Win32Window {
    fn poll_events(&mut self) -> Result<Vec<WindowEvent>, LumenError> {
        let mut msg = MSG::default();
        for _ in 0..MAX_MESSAGES_PER_POLL {
            // SAFETY: `msg` is a valid stack-allocated `MSG`; pumping thread messages with null HWND
            // delivers events to `wnd_proc` while no `RefCell` borrow of `Win32State` is held.
            let has_msg = unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) };
            if has_msg == 0 {
                break;
            }
            // SAFETY: `msg` was populated by `PeekMessageW` and no Rust borrow of `Win32State` is active.
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let mut state = self.state_cell().borrow_mut();
        Ok(std::mem::take(&mut state.events))
    }

    fn present(&mut self, fb: &Framebuffer) -> Result<(), LumenError> {
        let expected_bytes = validate_framebuffer(fb, &self.limits)?;
        if fb.width == 0 || fb.height == 0 {
            return Ok(());
        }
        if i32::try_from(fb.width).is_err() || i32::try_from(fb.height).is_err() {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Window,
                "WIN32_DIMENSION_OVERFLOW",
                "framebuffer dimensions exceed Win32 i32 limit",
            ));
        }

        let (win_w, win_h, destroyed) = {
            let mut state = self.state_cell().borrow_mut();
            state.bgra.resize(expected_bytes, 0);
            write_rgba_as_bgra(&fb.pixels[..expected_bytes], &mut state.bgra, false);
            state.fb_width = fb.width;
            state.fb_height = fb.height;
            (state.width, state.height, state.destroyed)
        };

        if destroyed {
            return Err(record(
                ErrorTier::High,
                Subsystem::Window,
                "WIN32_WINDOW_DESTROYED",
                "cannot present framebuffer to a destroyed Win32 window",
            ));
        }
        if win_w == 0 || win_h == 0 {
            return Ok(());
        }

        // SAFETY: `self.hwnd` is non-destroyed and valid on this thread.
        let hdc = unsafe { GetDC(self.hwnd) };
        if hdc.is_null() {
            return Err(record(
                ErrorTier::High,
                Subsystem::Window,
                "WIN32_GET_DC_FAILED",
                "GetDC returned null during present",
            ));
        }

        let blit_result = {
            let state = self.state_cell().borrow();
            blit_bgra_to_hdc(hdc, win_w, win_h, fb.width, fb.height, &state.bgra)
        };

        // SAFETY: `hdc` was obtained from `GetDC(self.hwnd)` and is released unconditionally.
        unsafe { ReleaseDC(self.hwnd, hdc) };

        if !blit_result {
            return Err(record(
                ErrorTier::High,
                Subsystem::Window,
                "WIN32_STRETCH_DIBITS_FAILED",
                "StretchDIBits failed while presenting framebuffer",
            ));
        }

        Ok(())
    }

    fn set_cursor(&mut self, cursor: CursorIcon) -> Result<(), LumenError> {
        let (hcursor, destroyed) = {
            let mut state = self.state_cell().borrow_mut();
            state.cursor = cursor;
            let h = match cursor {
                CursorIcon::Default => state.arrow_cursor,
                CursorIcon::Pointer => state.hand_cursor,
            };
            (h, state.destroyed)
        };

        if !destroyed && !hcursor.is_null() && cursor_in_client_area(self.hwnd) {
            // SAFETY: `hcursor` is a valid shared Win32 system cursor loaded via `LoadCursorW`.
            unsafe {
                SetCursor(hcursor);
            }
        }
        Ok(())
    }

    fn set_title(&mut self, title: &str) -> Result<(), LumenError> {
        if self.state_cell().borrow().destroyed {
            return Err(record(
                ErrorTier::High,
                Subsystem::Window,
                "WIN32_WINDOW_DESTROYED",
                "cannot set title on a destroyed Win32 window",
            ));
        }
        let wide = encode_wide_null(title);
        // SAFETY: `self.hwnd` is non-destroyed and `wide` is null-terminated UTF-16; no `RefCell`
        // borrow is held across `SetWindowTextW`.
        let ok = unsafe { SetWindowTextW(self.hwnd, wide.as_ptr()) };
        if ok == 0 {
            return Err(record(
                ErrorTier::Medium,
                Subsystem::Window,
                "WIN32_SET_TITLE_FAILED",
                "SetWindowTextW returned false",
            ));
        }
        Ok(())
    }

    fn size(&self) -> (u32, u32) {
        let state = self.state_cell().borrow();
        (state.width, state.height)
    }

    fn is_open(&self) -> bool {
        self.state_cell().borrow().open
    }
}

impl Drop for Win32Window {
    fn drop(&mut self) {
        let already_destroyed = self.state_cell().borrow().destroyed;
        if !already_destroyed && !self.hwnd.is_null() {
            // SAFETY: `self.hwnd` is still alive and owned by this thread; `DestroyWindow`
            // synchronously dispatches `WM_DESTROY` and `WM_NCDESTROY` (which zeroes `GWLP_USERDATA`)
            // while `self.state` remains allocated. No `RefCell` borrow is held across this call.
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }

        if !self.state.is_null() {
            // SAFETY: `DestroyWindow` has already completed (or `WM_DESTROY` already ran earlier),
            // so `GWLP_USERDATA` is zeroed and `wnd_proc` can no longer dereference `self.state`.
            unsafe {
                drop(Box::from_raw(self.state));
            }
            self.state = null_mut();
        }
        self.hwnd = null_mut();
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wnd_proc_inner(hwnd, msg, wparam, lparam)
    }));
    match result {
        Ok(res) => res,
        Err(_) => {
            let _ = record(
                ErrorTier::Critical,
                Subsystem::Window,
                "WIN32_WNDPROC_PANIC",
                "panic caught at Win32 wnd_proc FFI boundary",
            );
            0
        }
    }
}

fn wnd_proc_inner(hwnd: HWND, msg: UINT, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lparam as *const CREATESTRUCTW;
        if !cs.is_null() {
            // SAFETY: For `WM_NCCREATE`, Win32 passes a valid `CREATESTRUCTW` pointer in `lparam`.
            let create_params = unsafe { (*cs).lp_create_params };
            if !create_params.is_null() {
                set_window_user_data(hwnd, create_params as isize);
            }
        }
        // SAFETY: Forwarding `WM_NCCREATE` to `DefWindowProcW` completes window creation.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    if msg == WM_NCDESTROY {
        set_window_user_data(hwnd, 0);
        // SAFETY: Forwarding `WM_NCDESTROY` with cleared user data finishes teardown safely.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    match msg {
        WM_CLOSE => {
            with_hwnd_state(hwnd, |cell| {
                if let Ok(mut state) = cell.try_borrow_mut() {
                    state.open = false;
                    state.events.push(WindowEvent::CloseRequested);
                }
            });
            0
        }
        WM_DESTROY => {
            with_hwnd_state(hwnd, |cell| {
                if let Ok(mut state) = cell.try_borrow_mut() {
                    state.open = false;
                    state.destroyed = true;
                }
            });
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: `hwnd` is valid in `WM_PAINT` and `ps` is stack-allocated.
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            if !hdc.is_null() {
                with_hwnd_state(hwnd, |cell| {
                    if let Ok(state) = cell.try_borrow() {
                        if !state.bgra.is_empty()
                            && state.fb_width > 0
                            && state.fb_height > 0
                            && state.width > 0
                            && state.height > 0
                        {
                            let _ = blit_bgra_to_hdc(
                                hdc,
                                state.width,
                                state.height,
                                state.fb_width,
                                state.fb_height,
                                &state.bgra,
                            );
                        }
                    }
                });
                // SAFETY: `hdc` and `ps` match the preceding `BeginPaint` call.
                unsafe { EndPaint(hwnd, &ps) };
            }
            0
        }
        WM_SIZE => {
            let width = (lparam & 0xFFFF) as u32;
            let height = ((lparam >> 16) & 0xFFFF) as u32;
            if width > 0 && height > 0 {
                with_hwnd_state(hwnd, |cell| {
                    if let Ok(mut state) = cell.try_borrow_mut() {
                        if width != state.width || height != state.height {
                            state.width = width;
                            state.height = height;
                            state.events.push(WindowEvent::Resize { width, height });
                        }
                    }
                });
            }
            0
        }
        WM_MOUSEWHEEL => {
            let wheel_delta = ((wparam >> 16) & 0xFFFF) as u16 as i16;
            let delta_y = wheel_delta_to_scroll(wheel_delta);
            push_event_for_hwnd(
                hwnd,
                WindowEvent::Scroll {
                    delta_x: 0.0,
                    delta_y,
                },
            );
            0
        }
        WM_MOUSEHWHEEL => {
            let wheel_delta = ((wparam >> 16) & 0xFFFF) as u16 as i16;
            let delta_x = hwheel_delta_to_scroll(wheel_delta);
            push_event_for_hwnd(
                hwnd,
                WindowEvent::Scroll {
                    delta_x,
                    delta_y: 0.0,
                },
            );
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = unpack_signed_coords(lparam);
            push_event_for_hwnd(hwnd, WindowEvent::MouseMove { x, y });
            0
        }
        WM_LBUTTONDOWN => {
            let (x, y) = unpack_signed_coords(lparam);
            push_event_for_hwnd(
                hwnd,
                WindowEvent::MouseDown {
                    x,
                    y,
                    button: MouseButton::Left,
                },
            );
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = unpack_signed_coords(lparam);
            push_event_for_hwnd(
                hwnd,
                WindowEvent::MouseUp {
                    x,
                    y,
                    button: MouseButton::Left,
                },
            );
            0
        }
        WM_RBUTTONDOWN => {
            let (x, y) = unpack_signed_coords(lparam);
            push_event_for_hwnd(
                hwnd,
                WindowEvent::MouseDown {
                    x,
                    y,
                    button: MouseButton::Right,
                },
            );
            0
        }
        WM_RBUTTONUP => {
            let (x, y) = unpack_signed_coords(lparam);
            push_event_for_hwnd(
                hwnd,
                WindowEvent::MouseUp {
                    x,
                    y,
                    button: MouseButton::Right,
                },
            );
            0
        }
        WM_MBUTTONDOWN => {
            let (x, y) = unpack_signed_coords(lparam);
            push_event_for_hwnd(
                hwnd,
                WindowEvent::MouseDown {
                    x,
                    y,
                    button: MouseButton::Middle,
                },
            );
            0
        }
        WM_MBUTTONUP => {
            let (x, y) = unpack_signed_coords(lparam);
            push_event_for_hwnd(
                hwnd,
                WindowEvent::MouseUp {
                    x,
                    y,
                    button: MouseButton::Middle,
                },
            );
            0
        }
        WM_XBUTTONDOWN => {
            let xbutton = ((wparam >> 16) & 0xFFFF) as u16;
            match xbutton {
                XBUTTON1 => push_event_for_hwnd(hwnd, WindowEvent::NavigateBack),
                XBUTTON2 => push_event_for_hwnd(hwnd, WindowEvent::NavigateForward),
                _ => {}
            }
            1
        }
        WM_SETFOCUS => {
            push_event_for_hwnd(hwnd, WindowEvent::FocusChanged { focused: true });
            0
        }
        WM_KILLFOCUS => {
            with_hwnd_state(hwnd, |cell| {
                if let Ok(mut state) = cell.try_borrow_mut() {
                    state.high_surrogate = None;
                }
            });
            push_event_for_hwnd(hwnd, WindowEvent::FocusChanged { focused: false });
            0
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            // SAFETY: `GetKeyState` queries the current thread's keyboard state without pointers.
            let (menu, shift, control) = unsafe {
                (
                    GetKeyState(VK_MENU),
                    GetKeyState(0x10) < 0,
                    GetKeyState(0x11) < 0,
                )
            };
            let alt = (lparam & (1 << 29)) != 0 || menu < 0;
            if let Some(mut ev) = translate_virtual_key(wparam, alt) {
                if let WindowEvent::KeyDown { key, alt: false } = ev {
                    if shift || control {
                        ev = WindowEvent::ModifiedKeyDown {
                            key,
                            shift,
                            control,
                        };
                    }
                }
                push_event_for_hwnd(hwnd, ev);
                0
            } else {
                // SAFETY: Unhandled system/key messages (such as Alt+F4) must pass to `DefWindowProcW`.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_CHAR => {
            with_hwnd_state(hwnd, |cell| {
                if let Ok(mut state) = cell.try_borrow_mut() {
                    if let Some(ev) = decode_wm_char(&mut state.high_surrogate, wparam) {
                        state.events.push(ev);
                    }
                }
            });
            0
        }
        WM_SETCURSOR => {
            let hit_test = (lparam & 0xFFFF) as u16;
            if hit_test == HTCLIENT {
                let handled = with_hwnd_state(hwnd, |cell| {
                    if let Ok(state) = cell.try_borrow() {
                        let hcursor = match state.cursor {
                            CursorIcon::Default => state.arrow_cursor,
                            CursorIcon::Pointer => state.hand_cursor,
                        };
                        if !hcursor.is_null() {
                            // SAFETY: `hcursor` is a valid shared Win32 system cursor.
                            unsafe {
                                SetCursor(hcursor);
                            }
                            return true;
                        }
                    }
                    false
                });
                if handled == Some(true) {
                    return 1;
                }
            }
            // SAFETY: Non-client areas (titlebar/resize borders) use default OS cursor behavior.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        // SAFETY: All unhandled Win32 messages are forwarded to `DefWindowProcW`.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn push_event_for_hwnd(hwnd: HWND, event: WindowEvent) {
    with_hwnd_state(hwnd, |cell| {
        if let Ok(mut state) = cell.try_borrow_mut() {
            state.events.push(event);
        }
    });
}

fn with_hwnd_state<R>(hwnd: HWND, f: impl FnOnce(&RefCell<Win32State>) -> R) -> Option<R> {
    let raw = get_window_user_data(hwnd);
    if raw == 0 {
        return None;
    }
    let ptr = raw as *const RefCell<Win32State>;
    // SAFETY: `GWLP_USERDATA` is set only in `WM_NCCREATE` to `Box::into_raw(state)` and is
    // zeroed in `WM_NCDESTROY` before `Drop` frees the allocation. The reference cannot escape `f`.
    let cell = unsafe { &*ptr };
    Some(f(cell))
}

fn set_window_user_data(hwnd: HWND, value: isize) {
    #[cfg(target_pointer_width = "64")]
    // SAFETY: `hwnd` is a valid window handle and `GWLP_USERDATA` stores a pointer-sized integer.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, value);
    }

    #[cfg(target_pointer_width = "32")]
    // SAFETY: `hwnd` is a valid window handle and `GWLP_USERDATA` stores a 32-bit pointer value.
    unsafe {
        SetWindowLongW(hwnd, GWLP_USERDATA, value as i32);
    }
}

fn get_window_user_data(hwnd: HWND) -> isize {
    #[cfg(target_pointer_width = "64")]
    // SAFETY: `hwnd` is a valid window handle and `GWLP_USERDATA` returns the stored `isize`.
    unsafe {
        GetWindowLongPtrW(hwnd, GWLP_USERDATA)
    }

    #[cfg(target_pointer_width = "32")]
    // SAFETY: `hwnd` is a valid window handle and `GWLP_USERDATA` returns the stored `i32`.
    unsafe {
        GetWindowLongW(hwnd, GWLP_USERDATA) as isize
    }
}

fn cursor_in_client_area(hwnd: HWND) -> bool {
    let mut pt = POINT::default();
    let mut rect = RECT::default();
    // SAFETY: `pt` and `rect` are valid stack-allocated structs and `hwnd` is an active window.
    unsafe {
        if GetCursorPos(&mut pt) == 0 {
            return false;
        }
        if ScreenToClient(hwnd, &mut pt) == 0 {
            return false;
        }
        if GetClientRect(hwnd, &mut rect) == 0 {
            return false;
        }
    }
    pt.x >= rect.left && pt.x < rect.right && pt.y >= rect.top && pt.y < rect.bottom
}

fn blit_bgra_to_hdc(
    hdc: HDC,
    dest_w: u32,
    dest_h: u32,
    src_w: u32,
    src_h: u32,
    bgra: &[u8],
) -> bool {
    let expected = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|p| p.checked_mul(4));
    if expected != Some(bgra.len()) {
        return false;
    }
    let Ok(dest_w_i32) = i32::try_from(dest_w) else {
        return false;
    };
    let Ok(dest_h_i32) = i32::try_from(dest_h) else {
        return false;
    };
    let Ok(src_w_i32) = i32::try_from(src_w) else {
        return false;
    };
    let Ok(src_h_i32) = i32::try_from(src_h) else {
        return false;
    };

    let bmi = BITMAPINFO {
        bmi_header: BITMAPINFOHEADER {
            bi_size: size_of::<BITMAPINFOHEADER>() as DWORD,
            bi_width: src_w_i32,
            // Negative biHeight specifies a top-down DIB matching Lumen's top-to-bottom framebuffer.
            bi_height: -src_h_i32,
            bi_planes: 1,
            bi_bit_count: 32,
            bi_compression: BI_RGB,
            bi_size_image: 0,
            bi_x_pels_per_meter: 0,
            bi_y_pels_per_meter: 0,
            bi_clr_used: 0,
            bi_clr_important: 0,
        },
        bmi_colors: [RGBQUAD::default()],
    };

    // SAFETY: `hdc` is a valid device context, `bmi` describes a 32-bpp top-down DIB whose byte
    // length `src_w * src_h * 4` matches `bgra.len()`, so `StretchDIBits` only reads inside `bgra`.
    let scanlines = unsafe {
        StretchDIBits(
            hdc,
            0,
            0,
            dest_w_i32,
            dest_h_i32,
            0,
            0,
            src_w_i32,
            src_h_i32,
            bgra.as_ptr().cast::<c_void>(),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        )
    };
    scanlines > 0
}

/// Converts Win32 `WM_MOUSEWHEEL` signed delta to Lumen vertical scroll pixels.
/// Rolling the wheel down (`wheel_delta < 0`) yields positive `delta_y` to increase `scroll_y`.
#[must_use]
fn wheel_delta_to_scroll(wheel_delta: i16) -> f32 {
    if wheel_delta == 0 {
        0.0
    } else {
        -(f32::from(wheel_delta) / 120.0) * SCROLL_STEP_PX
    }
}

/// Converts Win32 `WM_MOUSEHWHEEL` signed delta to Lumen horizontal scroll pixels.
#[must_use]
fn hwheel_delta_to_scroll(wheel_delta: i16) -> f32 {
    if wheel_delta == 0 {
        0.0
    } else {
        (f32::from(wheel_delta) / 120.0) * SCROLL_STEP_PX
    }
}

#[must_use]
fn unpack_signed_coords(lparam: LPARAM) -> (f32, f32) {
    let x = (lparam & 0xFFFF) as u16 as i16;
    let y = ((lparam >> 16) & 0xFFFF) as u16 as i16;
    (f32::from(x), f32::from(y))
}

#[must_use]
fn translate_virtual_key(vk: WPARAM, alt: bool) -> Option<WindowEvent> {
    match vk {
        VK_UP => Some(WindowEvent::KeyDown {
            key: KeyCode::Up,
            alt,
        }),
        VK_DOWN => Some(WindowEvent::KeyDown {
            key: KeyCode::Down,
            alt,
        }),
        VK_LEFT => {
            if alt {
                Some(WindowEvent::NavigateBack)
            } else {
                Some(WindowEvent::KeyDown {
                    key: KeyCode::Left,
                    alt: false,
                })
            }
        }
        VK_RIGHT => {
            if alt {
                Some(WindowEvent::NavigateForward)
            } else {
                Some(WindowEvent::KeyDown {
                    key: KeyCode::Right,
                    alt: false,
                })
            }
        }
        VK_PRIOR => Some(WindowEvent::KeyDown {
            key: KeyCode::PageUp,
            alt,
        }),
        VK_NEXT => Some(WindowEvent::KeyDown {
            key: KeyCode::PageDown,
            alt,
        }),
        VK_HOME => Some(WindowEvent::KeyDown {
            key: KeyCode::Home,
            alt,
        }),
        VK_END => Some(WindowEvent::KeyDown {
            key: KeyCode::End,
            alt,
        }),
        0x2e => Some(WindowEvent::KeyDown {
            key: KeyCode::Delete,
            alt,
        }),
        VK_BACK => Some(WindowEvent::KeyDown {
            key: KeyCode::Backspace,
            alt,
        }),
        VK_TAB => Some(WindowEvent::KeyDown {
            key: KeyCode::Tab,
            alt,
        }),
        VK_RETURN => Some(WindowEvent::KeyDown {
            key: KeyCode::Enter,
            alt,
        }),
        VK_SPACE => Some(WindowEvent::KeyDown {
            key: KeyCode::Space,
            alt,
        }),
        VK_ESCAPE => Some(WindowEvent::CloseRequested),
        _ => None,
    }
}

fn decode_wm_char(pending: &mut Option<u16>, code: WPARAM) -> Option<WindowEvent> {
    let previous = pending.take();
    match u16::try_from(code).ok()? {
        high @ 0xd800..=0xdbff => {
            *pending = Some(high);
            None
        }
        low @ 0xdc00..=0xdfff => {
            let ch = char::decode_utf16([previous?, low]).next()?.ok()?;
            Some(WindowEvent::TextInput { ch })
        }
        _ => translate_wm_char(code),
    }
}

#[must_use]
fn translate_wm_char(wparam: WPARAM) -> Option<WindowEvent> {
    let code = u32::try_from(wparam).ok()?;
    if code <= 0x20 {
        return None;
    }
    let ch = char::from_u32(code)?;
    if ch.is_control() {
        return None;
    }
    Some(WindowEvent::TextInput { ch })
}

#[must_use]
fn encode_wide_null(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .map(|u| if u == 0 { u16::from(b' ') } else { u })
        .chain(Some(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_delta_convention_scrolls_down_positively_and_up_negatively() {
        // Scrolling wheel down yields negative Win32 wheel_delta -> positive delta_y.
        assert_eq!(wheel_delta_to_scroll(-120), 40.0);
        // Scrolling wheel up yields positive Win32 wheel_delta -> negative delta_y.
        assert_eq!(wheel_delta_to_scroll(120), -40.0);
        assert_eq!(wheel_delta_to_scroll(0), 0.0);
        assert!(!wheel_delta_to_scroll(0).is_sign_negative());
    }

    #[test]
    fn unpack_signed_coords_preserves_negative_coordinates() {
        let neg_x = (-25i16 as u16) as isize;
        let pos_y = (140i16 as u16) as isize;
        let lparam = neg_x | (pos_y << 16);
        assert_eq!(unpack_signed_coords(lparam), (-25.0, 140.0));
    }

    #[test]
    fn utf16_input_preserves_pairs_and_recovers_from_an_unpaired_surrogate() {
        let mut pending = None;
        assert_eq!(decode_wm_char(&mut pending, 0xd83e), None);
        assert_eq!(
            decode_wm_char(&mut pending, 0xdd80),
            Some(WindowEvent::TextInput { ch: '🦀' })
        );
        assert_eq!(decode_wm_char(&mut pending, 0xdc00), None);
        assert_eq!(decode_wm_char(&mut pending, 0xd800), None);
        assert_eq!(
            decode_wm_char(&mut pending, 0xe7),
            Some(WindowEvent::TextInput { ch: 'ç' })
        );
    }

    #[test]
    fn translate_virtual_keys_handles_navigation_and_alt_shortcuts() {
        assert_eq!(
            translate_virtual_key(VK_LEFT, true),
            Some(WindowEvent::NavigateBack)
        );
        assert_eq!(
            translate_virtual_key(VK_RIGHT, true),
            Some(WindowEvent::NavigateForward)
        );
        assert_eq!(
            translate_virtual_key(VK_LEFT, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Left,
                alt: false,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_ESCAPE, false),
            Some(WindowEvent::CloseRequested)
        );
        assert_eq!(
            translate_virtual_key(VK_BACK, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Backspace,
                alt: false,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_UP, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Up,
                alt: false,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_DOWN, true),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Down,
                alt: true,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_PRIOR, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::PageUp,
                alt: false,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_NEXT, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::PageDown,
                alt: false,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_HOME, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Home,
                alt: false,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_END, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::End,
                alt: false,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_TAB, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Tab,
                alt: false,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_RETURN, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Enter,
                alt: false,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_SPACE, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Space,
                alt: false,
            })
        );
        assert_eq!(
            translate_wm_char(b'A' as WPARAM),
            Some(WindowEvent::TextInput { ch: 'A' })
        );
        assert_eq!(translate_wm_char(b' ' as WPARAM), None);
        assert_eq!(translate_wm_char(0x08), None);
        assert_eq!(
            translate_virtual_key(VK_TAB, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Tab,
                alt: false,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_RETURN, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Enter,
                alt: false,
            })
        );
        assert_eq!(
            translate_virtual_key(VK_SPACE, false),
            Some(WindowEvent::KeyDown {
                key: KeyCode::Space,
                alt: false,
            })
        );
        assert_eq!(
            translate_wm_char(b'A' as WPARAM),
            Some(WindowEvent::TextInput { ch: 'A' })
        );
        assert_eq!(translate_wm_char(b' ' as WPARAM), None);
        assert_eq!(translate_wm_char(0x08), None);
        assert_eq!(translate_virtual_key(0x73 /* VK_F4 */, true), None);
    }

    #[test]
    fn hwheel_delta_convention_scrolls_right_positively() {
        assert_eq!(hwheel_delta_to_scroll(120), 40.0);
        assert_eq!(hwheel_delta_to_scroll(-120), -40.0);
        assert_eq!(hwheel_delta_to_scroll(0), 0.0);
    }

    #[test]
    fn encode_wide_null_terminates_and_replaces_interior_nuls() {
        let wide = encode_wide_null("Lumen\0Window");
        assert_eq!(wide.last(), Some(&0));
        assert_eq!(wide.iter().filter(|&&c| c == 0).count(), 1);
    }
}
