# Changelog — 0.5.0

## New features

- Added OS-backed streaming IPC channel (`OsIpcChannel`, `os_ipc_pair`, `read_lipc_frame`, `write_lipc_frame`) in `lumen-ipc` using `UnixStream::pair` on Unix/Linux and loopback `127.0.0.1` `TcpStream` on Windows, with header-first magic and `max_ipc_frame_bytes` validation prior to payload allocation.
- Extended `HostToContent` with `PingSandbox` and `SimulateCrash`, and extended `ContentToHost` with `SandboxStatus { pid, sandboxed, fs_blocked, net_blocked, gpu_blocked, estimated_mem_bytes }`.
- Implemented OS-isolated multi-process content worker supervision and sandboxing in `crates/lumen-engine/src/sandbox.rs` (`SandboxPolicy`, `enter_content_sandbox`, `ScopedSandboxGuard`, `SandboxSupervisor`, `run_content_worker_over_streams`, `maybe_run_sandbox_worker_from_env`) enforcing fail-closed capability gates for filesystem, network, and GPU/window access, stripped ambient environment variables (`HOME`, `USERPROFILE`, `APPDATA`, `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`), read-only temporary jail directories, and automatic crash recovery bounded by `max_worker_restarts`.
- Added Milestone 5 resource limits in `lumen-limits`: `max_worker_restarts` (`4` default / `2` strict), `worker_timeout_ms` (`5,000` ms / `1,000` ms), and `max_sandbox_memory_bytes` (`48 MiB` / `8 MiB`), alongside `LimitKind::WorkerRestarts` (`WORKER_RESTARTS`) and `LimitKind::SandboxMemoryBytes` (`SANDBOX_MEMORY_BYTES`).
- Added `set_sandbox_log_sink_enabled` and `is_sandbox_log_sink_enabled` in `lumen-error` so sandboxed content workers suppress direct disk log writes while preserving sanitized error construction and host-side IPC forwarding via `ContentToHost::ErrorEvent`.
- Added the `lumen-cli worker` subcommand and `maybe_run_sandbox_worker_from_env()` entrypoint hook in `lumen-cli`.

## Improvements

- Migrated runtime document, control, and network pipelines in `lumen-engine` (`render_document_pipeline_with_state`, `NavigatorSession::dispatch_ipc_control`, `fetch_url_via_ipc`) from in-process queues to cached `OsIpcChannel` endpoints (`os_ipc_pair`).
- Bumped all `15` workspace crates to `0.5.0` with `0` additional external dependencies in `Cargo.lock` (`14` of `15` crates remain `std`-only; `rustls` `0.23.46` and `webpki-roots` `1.0.11` remain isolated inside `lumen-net`).
- Preserved `#![forbid(unsafe_code)]` across `14` of `15` workspace crates with `0` new `unsafe` blocks or FFI declarations introduced across all Milestone 5 `OsIpcChannel`, sandbox, supervisor, and worker additions.
- Updated `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, `tests/wpt/dashboard.{json,md}`, and synchronized bilingual documentation (`docs/en/` and `docs/pt-BR/`) for Milestone 5 (`0.5.0`).
