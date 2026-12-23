# `unsafe` Code Audit

## AVIF images: AV1 decoder boundary

`crates/lumen-av1` decodes the AV1 frames of AVIF images through the external crate `heifer-av1-dec` (`1.9.0`, pinned exactly). No `unsafe` code enters the workspace: `lumen-av1` keeps the workspace `unsafe_code = "forbid"` lint, and `heifer-av1-dec` forbids `unsafe` itself, has no dependencies and no build script, and uses no file, network, process or environment API. The compiler enforces the lint on every build. The boundary exists because the decoder runs in the content process on hostile input and was not written by this project.

| Risk | Handling |
| --- | --- |
| Oversized pictures | `lumen-av1` parses the headers first and checks the picture against the caller's pixel limit before it decodes. It also bounds the coded size, the frames and the units of a stream. |
| Panic on malformed data | A panic would end the sandboxed content process, not corrupt memory. Before adoption, 120,000 mutated streams were decoded with overflow checks and debug assertions on without a panic. |
| Wrong pixels | The planes of 404 public conformance and sample pictures were identical to those of an independent decoder. Tests keep checksums of synthetic streams for every sample layout and bit depth. |
| Update of the crate | Repeat the checks above and look for `unsafe`, a build script and new dependencies before changing the pinned version. |

## Runtime 0.16.3: content process memory limit

The operating system now holds every sandboxed content process to `max_sandbox_memory_bytes` through `lumen_window::ChildMemoryLimit` (`crates/lumen-window/src/process_memory.rs`, which keeps `#![forbid(unsafe_code)]`). On Linux the host reads the child's `VmRSS` from `/proc/<pid>/status` with safe Rust and kills a child over its limit. On Windows the new `MemoryJob` in `win32.rs` puts the child in a job object with `JOB_OBJECT_LIMIT_PROCESS_MEMORY`, `JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION` and `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, and associates a completion port so the host learns exactly when the child hits the limit (`JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT`). This adds seven FFI declarations from `kernel32` (`CreateJobObjectW`, `SetInformationJobObject`, `QueryInformationJobObject`, `AssignProcessToJobObject`, `CreateIoCompletionPort`, `GetQueuedCompletionStatus`, `CloseHandle`), four `#[repr(C)]` structs (`JOBOBJECT_BASIC_LIMIT_INFORMATION`, `IO_COUNTERS`, `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`, `JOBOBJECT_ASSOCIATE_COMPLETION_PORT`), `unsafe impl Send` and `unsafe impl Sync` for `MemoryJob`, and the `unsafe` blocks listed in section 4. Only the host holds the job and port handles; the child never receives them, so it cannot lift its own limit. Each handle is created by `MemoryJob::limit`, owned by one `MemoryJob` and closed exactly once in its `Drop` (or, for the job handle, right away when creating the port fails). The process handle passed to `AssignProcessToJobObject` comes from `std::process::Child::as_raw_handle` and is borrowed from a live `Child` for the length of the call.

## Runtime 0.16.3: peak memory query

`lumen-cli render --report-memory` and the memory budget tests read the peak memory of the process through `lumen_window::peak_memory_bytes`. On Linux `system_memory.rs` reads `VmHWM` from `/proc/self/status` with safe Rust. On Windows it calls the new function `peak_working_set` in `win32.rs`, which adds two FFI declarations from `kernel32` (`GetCurrentProcess` and `K32GetProcessMemoryInfo`), one `#[repr(C)]` struct (`PROCESS_MEMORY_COUNTERS`) and one `unsafe` block. `GetCurrentProcess` returns a pseudo handle that is valid for the whole process and needs no closing. The block passes a pointer to a live, writable stack `PROCESS_MEMORY_COUNTERS` whose `cb` field and size argument both hold its size; the call writes only inside it and keeps no pointer to it. A failed call returns `None`.

## Runtime 0.16.3: device memory query

The browsing profile sizes the script heap to the device's memory (`ResourceLimits::browsing_for_device`). `lumen_window::physical_memory_bytes` reads it once per process. On Linux the new module `crates/lumen-window/src/system_memory.rs` reads `/proc/meminfo` and the cgroup memory limit with safe Rust and keeps `#![forbid(unsafe_code)]`. On Windows it calls the new function `total_physical_memory` in `win32.rs`, which adds one FFI declaration (`GlobalMemoryStatusEx` from `kernel32`), one `#[repr(C)]` struct (`MEMORYSTATUSEX`) and one `unsafe` block. The block passes a pointer to a live, writable stack `MEMORYSTATUSEX` whose `dw_length` holds its size, as the call requires; the call writes only inside it and keeps no pointer to it. A failed call returns `None`, and the profile falls back to its smallest heap.

## Runtime 0.16.2: process allocator boundary

`crates/lumen-alloc` registers mimalloc as the global allocator of the executables `LumenRuntime`, `LumenContent` and `lumen-cli`. The crate itself contains no `unsafe` code: it keeps the workspace `unsafe_code = "forbid"` lint and only declares `#[global_allocator] static GLOBAL: mimalloc::MiMalloc`. The `unsafe` `GlobalAlloc` implementation and the FFI calls live in the external crates `mimalloc` (`0.1.52`) and `libmimalloc-sys` (`0.1.49`), which compile and link the vendored mimalloc C library (`2.3.2`, Microsoft). Library crates never depend on `lumen-alloc`, so embedders keep their own allocator; CI checks that only the three executables link it. See [`DEPENDENCIES.md`](DEPENDENCIES.md) for versions, authors and licenses.

## Runtime preview 0.16.3

The native SDK adds a second audited boundary in `crates/lumen-ffi`. The content pipeline still forbids unsafe code. The Win32 backend passes an optional caller-provided parent HWND to the operating system as an opaque handle without dereferencing it.

| Boundary | Caller obligation | Implementation |
| --- | --- | --- |
| `lumen_open`, `lumen_call` | A nonempty buffer must remain readable and immutable for its byte length until return. | Validate null, length and UTF-8 before use. The raw slice exists only for the synchronous call. |
| Reply callback | Supply a valid C callback, copy reply bytes during the callback and never unwind through C. | Rust owns the reply. The callback receives no ownership and runs after the handle table borrow ends. |
| Handle lifetime | Use the creating thread and close exactly once. | Thread-local map with numeric IDs. No foreign pointer is cast to a Rust object. Invalid IDs return an error. |

The earlier milestone inventory below describes its original release.

## Historical inventory

Lumen isolates memory-unsafe system boundaries from all parsing, scripting, timers, `MutationObserver` microtasks, `URL`/`window.history`, `Promise`/`async`/`await`, `class`/`Map`/`Set`/`innerHTML`/`CustomEvent`, `CookieJar`/`HttpCache`/CORS preflight, canvas drawing, inline `<svg>` rasterization, `box-shadow`/`text-shadow`, 2D `transform`/`transition`/`@keyframes` evaluation, Web Storage, JSON parsing, styling, layout, form handling (`<select>`, `<input type="radio">`), accessibility export, rasterization, tile compositing, networking policy, WPT testing, multi-process sandboxing, and IPC logic. Across the **16** workspace crates, **15 crates enforce `#![forbid(unsafe_code)]`**, and all repository-authored `unsafe` code resides exclusively inside **`crates/lumen-window/src/win32.rs`** (compiled only under `#[cfg(target_os = "windows")]`). External TLS cryptographic primitives (`ring`) introduced in Milestone 3 are confined strictly behind the `lumen-net` network boundary and are never linked into core content parsers. Milestone 12 (`v0.12.0`) introduces **`0` new `unsafe` blocks** and **`0` new FFI declarations** across the entire workspace.

---

## 1. Workspace Crate Isolation Matrix

| Crate | `unsafe` Policy | `unsafe` Blocks | Notes |
| :--- | :--- | :---: | :--- |
| `lumen-limits` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | Hard resource ceilings (`max_cookies_per_origin`, `max_cookie_bytes`, `max_http_cache_entries`, `max_http_cache_bytes`, `max_selector_nesting_depth`, `max_external_scripts`, `max_microtasks`, `max_web_fonts`, `max_keyframes_rules`, `max_keyframes_stops`, `max_active_animations`, `max_shadow_blur_px`, `max_mutation_observers`, `max_mutation_records`, `max_svg_elements`, `max_svg_path_segments`, `max_active_transitions`, `max_storage_entries`, `max_storage_bytes`, `max_css_math_depth`, `max_canvas_elements`, `max_canvas_ops_per_frame`, `max_json_depth`, `max_css_custom_properties`, `max_css_var_depth`, `max_pending_timers`, `max_compositor_tiles`, `max_script_*`, `max_worker_restarts`, `worker_timeout_ms`, `max_sandbox_memory_bytes`, `max_grid_tracks`, `max_accessibility_nodes`, `max_form_text_bytes`, etc.) and checked integer bounds (`0` `unsafe` in M12) |
| `lumen-error` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | Four-tier JSONL logging (`Subsystem::Script`, `Subsystem::Net`, etc.), sandbox disk-sink toggle, and credential/cookie redaction |
| `lumen-dom` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | Flat `u32` arena DOM, string interning, safe mutation & traversal helpers (`classList`, `dataset`, `children`, `layout_rect_or_estimate`, inline styles with verbatim `--*`, attributes), radio/select state helpers, and bounded `<canvas>` `CanvasSurface` 2D bitmaps (`0` `unsafe` in M12) |
| `lumen-html` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | HTML5 tokenizer and tree builder supporting `<select>`/`<option>`, `<input type="radio">`, inline `<svg>` and SVG void shape tags (`rect`, `circle`, `line`, `polyline`, `polygon`, `path`) (`0` `unsafe` in M12) |
| `lumen-css` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | CSS tokenizer, `@media` viewport evaluator, `@font-face` & `@keyframes` / `animation` rules, expanded selector matcher (`:not(...)`, `:is(...)`, `:nth-child(...)`, `:active`, `::before`/`::after`), `svg { display: inline-block; }` UA rule, cascade with `--*`/`var()`, bounded `calc`/`min`/`max`/`clamp` math, `linear-gradient()` & `radial-gradient()`, `object-fit`, `box-shadow`/`text-shadow`, 2D `transform`/`transition`, and Grid/table/positioning styles (`0` `unsafe` in M12) |
| `lumen-script` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | Safe fuel-, depth-, timer-, microtask-, observer-, and heap-bounded AST interpreter (`class`/`extends`/`super`/`this`, `switch`, destructuring, spread, `Map`/`Set`, `innerHTML` with `<script>` stripping via internal `lumen-html`, `Event`/`CustomEvent` + `dispatchEvent()`, `AbortController`/`AbortSignal`, `document.cookie`, `Promise`/`async`/`await`, `try`/`catch`/`finally`/`throw`, `Error`, `Headers`/`Response.headers`, `new`, `URL`/`URLSearchParams`, `window`, `MutationObserver`, DOM/style/`classList`/`dataset`/`getBoundingClientRect()`, `localStorage`/`sessionStorage`, `<canvas>` 2D, `JSON`, `Math`, bounded `fetch()`, timers, and event bubbling) (`0` `unsafe` in M12) |
| `lumen-font` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | Pure-Rust bounds-checked TrueType/OpenType parser and `FontRegistry` |
| `lumen-layout` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | Block, inline, flexbox, CSS Grid, `<table>`, positioned/`z-index`, `::before`/`::after` pseudo boxes, `object-fit` sizing, `radial-gradient()` & `linear-gradient()` emission, inline `<svg>` sizing & rasterization, `box-shadow`/`text-shadow`, 2D `transform`/`transition`/`@keyframes` geometry, `<canvas>`, `<select>`/`<option>` & exclusive `<input type="radio">` form controls, and accessibility tree layout engine (`0` `unsafe` in M12) |
| `lumen-display` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | Flat `DisplayList` (including shadow primitives), binary codec, and `Framebuffer` (`0` `unsafe` in M12) |
| `lumen-raster-cpu` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | Deterministic CPU 2D RGBA8 rasterizer (including bounded shadow blur), `TileCompositor` (`64x64` dirty-tile caching), and PNG encoder (`0` `unsafe` in M12) |
| `lumen-ipc` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | Typed bounded `LIPC` framing (`HostToNet::FetchRequest`, `PingSandbox`, `SimulateCrash`, `SandboxStatus`), `OsIpcChannel` (`UnixStream::pair` / loopback `TcpStream`), and `InProcessChannel` (`0` `unsafe` in M12) |
| `lumen-image` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | Bounded image decoding and Zlib/DEFLATE inflation |
| `lumen-net` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | Bounded HTTP/1.1 (methods/headers/body, header validation) + `rustls` TLS transport, fail-closed CORS `OPTIONS` preflight, origin-isolated `CookieJar` (`HttpOnly`), bounded `HttpCache` (`Cache-Control`, `ETag`/`304`), and URL/origin policy; all Lumen-authored Rust code has `0` `unsafe` blocks (external `ring` crypto lives behind this boundary; see Section 5) (`0` `unsafe` in M12) |
| `lumen-engine` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | End-to-end `OsIpcChannel` pipeline orchestration, `SandboxSupervisor` process isolation and crash recovery (`sandbox.rs`), live CORS `fetch()` (`HostToNet::FetchRequest`, `CookieJar`, `HttpCache`, `OPTIONS` preflight), `@font-face`, `@media` viewport wiring, persistent `TileCompositor`, virtual-clock `transition`, `@keyframes` `animation` & timer progression (`tick_timers` / `drive_window`), origin-isolated `NavigatorSession` Web Storage, `window.history`, `getBoundingClientRect()`, form/focus session handling (`<select>`, `radio`), accessibility export, and WPT reftest comparison (`0` `unsafe` in M12) |
| `lumen-cli` | `#![forbid(unsafe_code)]` (workspace lint + crate root) | `0` | CLI driver (`render`, `open`, `bench`, `wpt`, and `worker`) |
| `lumen-window` | `#![deny(unsafe_code)]` at crate root; isolated in `win32.rs` | Win32 only | See module breakdown below; M4 focus/text/key extensions add `0` `unsafe` blocks |

### `lumen-window` Module Breakdown

| Module | `unsafe` Policy | `unsafe` Blocks | Purpose |
| :--- | :--- | :---: | :--- |
| `crates/lumen-window/src/lib.rs` | `#![deny(unsafe_code)]` | `0` | Public traits/types (`KeyCode`, `WindowEvent` including `TextInput` and `FocusChanged`), `NativeWindow` dispatch, framebuffer validation |
| `crates/lumen-window/src/headless.rs` | `#![forbid(unsafe_code)]` | `0` | In-memory headless window backend for tests |
| `crates/lumen-window/src/x11_proto.rs` | `#![forbid(unsafe_code)]` | `0` | Pure-Rust X11 wire-protocol parser, encoder, and event decoder (including `FocusIn`/`FocusOut` and keyboard/printable character translation) |
| `crates/lumen-window/src/system_memory.rs` | `#![forbid(unsafe_code)]` | `0` | Device memory size for the browsing profile: `/proc/meminfo` and cgroup limits on Linux, the audited `win32.rs` query on Windows |
| `crates/lumen-window/src/process_memory.rs` | `#![forbid(unsafe_code)]` | `0` | `ChildMemoryLimit`: the memory limit the system holds a child process to; `/proc/<pid>/status` on Linux, the audited `win32.rs` job object on Windows |
| `crates/lumen-window/src/x11.rs` | `#![forbid(unsafe_code)]` | `0` | Linux X11 client directly over `std::os::unix::net::UnixStream` |
| `crates/lumen-window/src/win32.rs` | `#![allow(unsafe_code)]` (`#[cfg(target_os = "windows")]`) | Audited below | Windows Win32 `HWND` windowing and GDI `StretchDIBits` blitting, memory queries and the content process job object (`MemoryJob`); M4 `WM_SETFOCUS`/`WM_KILLFOCUS`/`WM_CHAR` and `VK_TAB`/`VK_RETURN`/`VK_SPACE` handlers are 100% safe Rust (`0` new `unsafe` blocks or FFI imports) |

---

## 2. Win32 FFI Declarations (`crates/lumen-window/src/win32.rs`)

All foreign symbols are linked directly from standard Windows system libraries (`user32`, `gdi32`, `kernel32`) using the `"system"` ABI and `#[repr(C)]` structs matching the Win32 ABI (`POINT`, `RECT`, `MSG`, `PAINTSTRUCT`, `CREATESTRUCTW`, `WNDCLASSEXW`, `BITMAPINFOHEADER`, `RGBQUAD`, `BITMAPINFO`, `MEMORYSTATUSEX`, `PROCESS_MEMORY_COUNTERS`, `JOBOBJECT_BASIC_LIMIT_INFORMATION`, `IO_COUNTERS`, `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`, `JOBOBJECT_ASSOCIATE_COMPLETION_PORT`).

| System Library | Declared Foreign Functions |
| :--- | :--- |
| `user32` | `RegisterClassExW`, `CreateWindowExW`, `DestroyWindow`, `DefWindowProcW`, `PeekMessageW`, `TranslateMessage`, `DispatchMessageW`, `ShowWindow`, `SetWindowTextW`, `LoadCursorW`, `SetCursor`, `GetDC`, `ReleaseDC`, `BeginPaint`, `EndPaint`, `AdjustWindowRectEx`, `GetKeyState`, `GetCursorPos`, `ScreenToClient`, `GetClientRect`, `SetWindowLongPtrW`/`GetWindowLongPtrW` (`64-bit`), `SetWindowLongW`/`GetWindowLongW` (`32-bit`) |
| `gdi32` | `StretchDIBits` |
| `kernel32` | `GetModuleHandleW`, `GetLastError`, `GlobalMemoryStatusEx`, `GetCurrentProcess`, `K32GetProcessMemoryInfo`, `CreateJobObjectW`, `SetInformationJobObject`, `QueryInformationJobObject`, `AssignProcessToJobObject`, `CreateIoCompletionPort`, `GetQueuedCompletionStatus`, `CloseHandle` |

---

## 3. Window State Ownership & Lifetime Protocol (`Box::into_raw` / `GWLP_USERDATA`)

To avoid use-after-free, double-free, and `&mut` aliasing across Win32 message callbacks:

1. **Allocation (`Win32Window::open`):** State is heap-allocated inside `Box::new(RefCell::new(Win32State { ... }))` and converted via `Box::into_raw`, then passed as `lpParam` to `CreateWindowExW`.
2. **Association (`WM_NCCREATE`):** `wnd_proc_inner` reads `CREATESTRUCTW::lp_create_params` and stores the pointer in `GWLP_USERDATA`.
3. **Scoped Access (`with_hwnd_state` + `RefCell`):**
   - `Win32Window` methods never hold a `Ref` or `RefMut` borrow across any Win32 API call that can re-enter `wnd_proc` (`CreateWindowExW`, `PeekMessageW`, `TranslateMessage`, `DispatchMessageW`, `SetWindowTextW`, `DestroyWindow`).
   - `wnd_proc_inner` accesses `Win32State` exclusively through `with_hwnd_state` (a closure-scoped lookup that prevents the reference from escaping) and `try_borrow()` / `try_borrow_mut()`.
4. **Panic Containment (`wnd_proc`):** `unsafe extern "system" fn wnd_proc` wraps `wnd_proc_inner` in `std::panic::catch_unwind` so Rust panics never unwind across the `"system"` FFI boundary (recording `ErrorTier::Critical` if triggered).
5. **Teardown (`WM_NCDESTROY` & `Win32Window::drop`):**
   - `WM_NCDESTROY` zeroes `GWLP_USERDATA` (`set_window_user_data(hwnd, 0)`) **without** freeing the `Box`.
   - If `CreateWindowExW` returns `NULL`, `Win32Window::open` immediately reclaims `Box::from_raw(state_ptr)` once.
   - Otherwise, `Win32Window::drop` checks `state.destroyed`: if still alive, it calls `DestroyWindow(self.hwnd)` (which synchronously runs `WM_DESTROY` and `WM_NCDESTROY` while `self.state` is still allocated), and only **after** `DestroyWindow` returns does `Drop` reclaim `Box::from_raw(self.state)` and null out both pointers.
   - `Win32Window` contains raw pointers (`HWND`, `*mut RefCell<Win32State>`), making it `!Send` and `!Sync`, matching Win32 window-thread affinity.

---

## 4. Per-Block `unsafe` Inventory (`crates/lumen-window/src/win32.rs`)

| Location / Function | `unsafe` Construct | Safety Invariants Verified |
| :--- | :--- | :--- |
| `WNDPROC` type alias | `unsafe extern "system" fn` signature | Matches Win32 callback ABI required by `WNDCLASSEXW::lpfn_wnd_proc`. |
| `Win32Window::open` | `GetModuleHandleW(null())` | Null `lpModuleName` is defined by Win32 to return the current module `HINSTANCE`; return checked for null. |
| `Win32Window::open` | `LoadCursorW(null_mut(), IDC_ARROW / IDC_HAND)` | Null `hInstance` with predefined integer resource IDs loads shared system cursors (never destroyed via `DestroyCursor`). |
| `Win32Window::open` | `RegisterClassExW(&wnd_class)` | `WNDCLASSEXW::cb_size` is set to `size_of::<WNDCLASSEXW>()`; `lpsz_class_name` points to a valid null-terminated UTF-16 `Vec<u16>`. |
| `Win32Window::open` | `GetLastError()` (on `RegisterClassExW` / `CreateWindowExW` failure) | Thread-local Win32 error query with no pointer arguments. |
| `Win32Window::open` | `AdjustWindowRectEx(&mut rect, ...)` | Valid stack-allocated `RECT` mutable reference, `b_menu = 0`. |
| `Win32Window::open` | `CreateWindowExW(...)` | `class_name` and `title_wide` are null-terminated UTF-16 buffers valid for the entire call; `state_ptr` is uniquely owned from `Box::into_raw`. |
| `Win32Window::open` | `drop(Box::from_raw(state_ptr))` | Executed only when `CreateWindowExW` returns null; `WM_NCDESTROY` never frees `state_ptr`, preventing double-free. |
| `Win32Window::open` | `ShowWindow(hwnd, SW_SHOW)` | `hwnd` verified non-null on the creating thread. |
| `Win32Window::state_cell` | `&*self.state` | `self.state` originates from `Box::into_raw` in `open` and remains allocated until `Drop` finishes `DestroyWindow`. |
| `Win32Window::poll_events` | `PeekMessageW`, `TranslateMessage`, `DispatchMessageW` | `msg` is a valid stack `MSG`; no `RefCell` borrow is held across message pump or dispatch calls. |
| `Win32Window::present` | `GetDC(self.hwnd)` / `ReleaseDC(self.hwnd, hdc)` | `self.hwnd` verified non-destroyed; acquired `HDC` is checked non-null and unconditionally released before returning. |
| `Win32Window::set_cursor` | `SetCursor(hcursor)` | `hcursor` is a valid non-null shared cursor handle from `LoadCursorW`. |
| `Win32Window::set_title` | `SetWindowTextW(self.hwnd, wide.as_ptr())` | `self.hwnd` verified non-destroyed; `wide` is null-terminated UTF-16; no `RefCell` borrow is held across the call. |
| `Win32Window::drop` | `DestroyWindow(self.hwnd)` | Invoked only if `!state.destroyed` and `!hwnd.is_null()`, with no active `RefCell` borrow, while `self.state` is still allocated. |
| `Win32Window::drop` | `drop(Box::from_raw(self.state))` | Invoked only after `DestroyWindow` completes (or `WM_DESTROY` previously marked `destroyed`), ensuring `GWLP_USERDATA` is already zeroed. |
| `wnd_proc` | `unsafe extern "system" fn` | Invoked only by Win32 on the window thread; body wrapped in `std::panic::catch_unwind` to prevent unwinding across FFI. |
| `wnd_proc_inner` (`WM_NCCREATE`) | `(*cs).lp_create_params` | Win32 guarantees `lparam` points to a valid `CREATESTRUCTW` during `WM_NCCREATE`; checked non-null before dereferencing. |
| `wnd_proc_inner` (`WM_NCCREATE`, `WM_NCDESTROY`, `WM_KEYDOWN`, `WM_SYSKEYDOWN`, `WM_SETCURSOR`, `_`) | `DefWindowProcW(hwnd, msg, wparam, lparam)` | Standard Win32 default message handler for valid `hwnd` within active `wnd_proc` invocation. |
| `wnd_proc_inner` (`WM_PAINT`) | `BeginPaint(hwnd, &mut ps)` / `EndPaint(hwnd, &ps)` | Stack-allocated `PAINTSTRUCT`; `EndPaint` called with matching `ps` only when `BeginPaint` succeeds. |
| `wnd_proc_inner` (`WM_KEYDOWN` / `WM_SYSKEYDOWN`) | `GetKeyState` for Alt, Shift and Ctrl | Queries thread virtual key state with no pointer arguments. |
| `wnd_proc_inner` (`WM_SETCURSOR`) | `SetCursor(hcursor)` | `hcursor` is a valid non-null shared cursor handle stored in `Win32State`. |
| `with_hwnd_state` | `&*ptr` from `GetWindowLongPtrW`/`GetWindowLongW` | Zero check guards null/uninitialized user data; `GWLP_USERDATA` is written only in `WM_NCCREATE` and cleared in `WM_NCDESTROY` before `Drop` frees the box; reference never escapes closure `f`. |
| `set_window_user_data` / `get_window_user_data` | `SetWindowLongPtrW` / `GetWindowLongPtrW` (`64-bit`), `SetWindowLongW` / `GetWindowLongW` (`32-bit`) | Valid `hwnd` with `GWLP_USERDATA` slot storing pointer-sized `Win32State` address. |
| `cursor_in_client_area` | `GetCursorPos`, `ScreenToClient`, `GetClientRect` | Valid stack-allocated `POINT` and `RECT` out-parameters and active `hwnd`. |
| `total_physical_memory` | `GlobalMemoryStatusEx(&mut status)` | `status` is a live, writable stack `MEMORYSTATUSEX` whose `dw_length` is set to `size_of::<MEMORYSTATUSEX>()`; the call writes only inside it and keeps no pointer; a zero return or zero total yields `None`. |
| `peak_working_set` | `K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size)` | `GetCurrentProcess` returns a pseudo handle valid for the whole process that needs no closing; `counters` is a live, writable stack `PROCESS_MEMORY_COUNTERS` whose `cb` and the `size` argument equal `size_of::<PROCESS_MEMORY_COUNTERS>()`; the call writes only inside it and keeps no pointer; a zero return yields `None`. |
| `MemoryJob` | `unsafe impl Send` / `unsafe impl Sync` | Job object and completion port handles are kernel handles usable from any thread; `&self` methods only pass them to thread-safe kernel queries, and only `Drop` (which needs `&mut`) closes them. |
| `MemoryJob::limit` | `CreateJobObjectW(null_mut(), null())` | Null attributes and name create an unnamed job with default security; the call keeps no pointer; a null return is an error. |
| `MemoryJob::limit` | `CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1)` | Creates a port tied to no file; a null return closes the job and is an error. |
| `MemoryJob::limit` | `SetInformationJobObject(job, 7 / 9, &raw mut info, size)` | `job` is the live job just created; `info` is a live, initialised `JOBOBJECT_ASSOCIATE_COMPLETION_PORT` or `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` whose exact size is passed; the call only reads it. A zero return drops the `MemoryJob`, closing both handles. |
| `MemoryJob::limit` | `AssignProcessToJobObject(job, process)` | `job` is live; `process` is the raw handle of a `Child` the caller borrows for the whole call; the job takes its own reference to the process. |
| `MemoryJob::read_messages` (through `limit_hit` and `limit_hit_before_exit`) | `GetQueuedCompletionStatus(port, ..., wait)` | `port` is the live port this `MemoryJob` owns; the three out-pointers name live, writable locals; the call returns after at most `wait` milliseconds (`limit_hit` passes zero, `limit_hit_before_exit` a wait bounded by its deadline, and later reads of the same loop zero), and a zero return ends the loop. Exit messages only set the atomic `exited` flag, so `MemoryJob` stays `Sync`. |
| `MemoryJob::peak_bytes` | `QueryInformationJobObject(job, 9, &raw mut info, size, null_mut())` | `job` is live; `info` is a live, writable `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` of exactly `size` bytes; a null return length is allowed; a zero return yields `None`. |
| `close_handle` | `CloseHandle(handle)` | Called only by the handle's owner (`MemoryJob::drop`, or `MemoryJob::limit` before a `MemoryJob` exists), exactly once per handle. |
| `job_error` | `GetLastError()` | Reads the calling thread's last-error value; no pointer arguments. |
| `blit_bgra_to_hdc` | `StretchDIBits(...)` | `fb` dimensions are checked against `ResourceLimits` and `i32::try_from`; `bgra.len() == src_w * src_h * 4` is verified immediately before passing `bgra.as_ptr()` with negative `bi_height` top-down `BITMAPINFO`. |

---

## 5. External Network Cryptography Boundary (`lumen-net` / `rustls` / `ring`)

- **100% Safe Lumen Network Code:** `crates/lumen-net` enforces `#![forbid(unsafe_code)]` via both `[workspace.lints.rust]` and its crate root. Lumen's own URL parsing, origin/scheme enforcement, HTTP/1.1 framing, redirect limiting, header/body budget checks, timeout handling, and `rustls` session integration contain **`0` `unsafe` blocks**.
- **Isolated Cryptographic Primitives (`ring`):** `lumen-net` enables `rustls` (`0.23.46`) with `default-features = false, features = ["ring", "std", "tls12"]` and `webpki-roots` (`1.0.11`). Low-level assembly/C/FFI cryptographic routines inside transitive crate `ring` (`0.17.14`) and its OS entropy/platform bindings (`libc`, `windows-sys`) reside **exclusively behind the `lumen-net` network boundary**.
- **Zero Exposure in Content Parsers:** Core untrusted-content crates (`lumen-html`, `lumen-dom`, `lumen-css`, `lumen-script`, `lumen-font`, `lumen-image`, `lumen-layout`) as well as `lumen-limits`, `lumen-error`, `lumen-display`, `lumen-raster-cpu`, `lumen-ipc`, and `lumen-window` never depend on `lumen-net`, `rustls`, or `ring` — verified on CI via `cargo metadata --format-version 1 --locked`. See [`DEPENDENCIES.md`](DEPENDENCIES.md) for the complete locked package and license inventory.
