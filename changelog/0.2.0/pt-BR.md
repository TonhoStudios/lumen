# Changelog — 0.2.0

## Novas funcionalidades

- Adicionado `lumen-image`: decodificador PNG em Rust puro (`#![forbid(unsafe_code)]`, `0` dependências externas, com suporte a DEFLATE Huffman fixo e dinâmico) e decodificador JPEG baseline com validação de dimensões antes da alocação.
- Adicionado `lumen-window`: crate de janela nativa multiplataforma (`0` dependências externas) com backend FFI Win32 isolado no Windows, cliente X11 em Rust 100% seguro sobre `UnixStream` no Linux e `HeadlessWindow` para testes determinísticos.
- Adicionado suporte a elementos `<img>` em HTML, layout e `DisplayList::DrawImage` para imagens locais PNG e JPEG.
- Adicionada rolagem de viewport (`ViewportScroll`), hit-testing para links locais `<a href>` e histórico limitado de navegação.
- Adicionado o subcomando `lumen-cli open <input.html>` para abrir e navegar documentos HTML locais em uma janela nativa.
- Adicionados tetos de imagem e histórico em `lumen-limits` (`max_image_width`, `max_image_height`, `max_image_bytes`, `max_images_per_document`, `max_history_entries` e `ResourceLimits::validate_image_dimensions`).
- Adicionadas as variantes `Subsystem::Image` e `Subsystem::Window` em `lumen-error` para registro estruturado de erros em quatro níveis.
- Adicionado `UNSAFE_AUDIT.md` documentando e auditando a fronteira `unsafe` isolada do backend Win32 em `lumen-window`, mantendo `13` dos `14` crates do workspace com `#![forbid(unsafe_code)]`.

## Melhorias

- Estendido `lumen-ipc` (`HostToContent::NavigateBack`, `HostToContent::NavigateForward`) e preservado o desacoplamento completo entre `lumen-engine` seguro (`#![forbid(unsafe_code)]`) e a apresentação no host em `lumen-window`.
- Atualizados `README.md`, `DEPENDENCIES.md` e a documentação bilíngue (`docs/en/` e `docs/pt-BR/`) para o Marco 2 (`0.2.0`), mantendo `0` dependências externas (apenas `std`).
