# Changelog — 0.5.0

## Novas funcionalidades

- Adicionado o canal IPC em streaming apoiado pelo sistema operacional (`OsIpcChannel`, `os_ipc_pair`, `read_lipc_frame`, `write_lipc_frame`) em `lumen-ipc`, utilizando `UnixStream::pair` em Unix/Linux e `TcpStream` em loopback (`127.0.0.1`) no Windows, com validação antecipada de assinatura mágica `LIPC` e `max_ipc_frame_bytes` no cabeçalho antes da alocação do payload.
- Estendido `HostToContent` com `PingSandbox` e `SimulateCrash`, e estendido `ContentToHost` com `SandboxStatus { pid, sandboxed, fs_blocked, net_blocked, gpu_blocked, estimated_mem_bytes }`.
- Implementados sandboxing e supervisão multi-processo de workers de conteúdo isolados em `crates/lumen-engine/src/sandbox.rs` (`SandboxPolicy`, `enter_content_sandbox`, `ScopedSandboxGuard`, `SandboxSupervisor`, `run_content_worker_over_streams`, `maybe_run_sandbox_worker_from_env`) aplicando portões fail-closed para sistema de arquivos, rede e janela/GPU, remoção de variáveis ambientais (`HOME`, `USERPROFILE`, `APPDATA`, `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`), diretórios jail temporários somente leitura e recuperação automática após quedas limitada por `max_worker_restarts`.
- Adicionados os limites do Marco 5 em `lumen-limits`: `max_worker_restarts` (`4` padrão / `2` estrito), `worker_timeout_ms` (`5.000` ms / `1.000` ms) e `max_sandbox_memory_bytes` (`48 MiB` / `8 MiB`), juntamente com `LimitKind::WorkerRestarts` (`WORKER_RESTARTS`) e `LimitKind::SandboxMemoryBytes` (`SANDBOX_MEMORY_BYTES`).
- Adicionados `set_sandbox_log_sink_enabled` e `is_sandbox_log_sink_enabled` em `lumen-error` para que workers de conteúdo em sandbox suprimam gravações diretas em disco mantendo a sanitização de mensagens e o encaminhamento ao host via `ContentToHost::ErrorEvent`.
- Adicionado o subcomando `lumen-cli worker` e o hook de entrada `maybe_run_sandbox_worker_from_env()` em `lumen-cli`.

## Melhorias

- Migrados os pipelines de renderização de documento, controle e rede em `lumen-engine` (`render_document_pipeline_with_state`, `NavigatorSession::dispatch_ipc_control`, `fetch_url_via_ipc`) de filas em memória para endpoints `OsIpcChannel` em cache (`os_ipc_pair`).
- Atualizados todos os `15` crates do workspace para `0.5.0` com `0` dependências externas adicionais em `Cargo.lock` (`14` dos `15` crates permanecem apenas com `std`; `rustls` `0.23.46` e `webpki-roots` `1.0.11` seguem isolados em `lumen-net`).
- Mantido `#![forbid(unsafe_code)]` em `14` dos `15` crates do workspace, com `0` novos blocos `unsafe` ou declarações FFI em todas as adições do Marco 5 em `OsIpcChannel`, sandbox, supervisor e worker.
- Atualizados `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, `tests/wpt/dashboard.{json,md}` e a documentação bilíngue sincronizada (`docs/en/` e `docs/pt-BR/`) para o Marco 5 (`0.5.0`).
