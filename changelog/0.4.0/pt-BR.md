# Changelog — 0.4.0

## Novas funcionalidades

- Adicionados suporte de estilo e layout CSS Grid (`display: grid`, `grid-template-columns`, `grid-template-rows`, `GridTrackSize::{Auto, Px, Percent, Fr}`, spans de coluna/linha limitados por `max_grid_tracks`), layout `<table>` (`table`, `table-row`, `table-cell`), elementos posicionados (`position: static|relative|absolute|fixed|sticky` com deslocamentos `top`/`right`/`bottom`/`left` e ordenação `z-index`), contêineres `overflow: scroll|auto` e seletores CSS expandidos em `lumen-css` e `lumen-layout`.
- Adicionados renderização nativa de controles de formulário HTML (`<input>`, `<textarea>`, `<button>`, `<label>`), estado textual de formulário limitado por `max_form_text_bytes` e navegação determinística de foco entre nós do DOM em arena em `lumen-layout` e `lumen-engine`.
- Adicionada exportação limitada da árvore semântica de acessibilidade (`build_accessibility_tree`) com teto `max_accessibility_nodes` no Windows e no Linux sem FFI `unsafe` específico de plataforma.
- Adicionado corpus automatizado de reftests Web Platform Tests (WPT) em `tests/wpt/` e o subcomando `lumen-cli wpt` para executar reftests de forma determinística e gerar `tests/wpt/dashboard.json` e `tests/wpt/dashboard.md`.
- Estendido `lumen-ipc` com `HostToContent::KeyInput`, `HostToContent::TextInput` e `HostToContent::FocusNode`, e estendido `lumen-window` com `KeyCode::{Tab, Enter, Space}`, `WindowEvent::TextInput` e `WindowEvent::FocusChanged` tanto no `Win32Window` (`WM_SETFOCUS`, `WM_KILLFOCUS`, `WM_CHAR`) quanto no backend X11 seguro (`FocusIn`/`FocusOut`, `XK_TAB`, `XK_RETURN`, `XK_SPACE`).
- Adicionados tetos de recursos do Marco 4 em `lumen-limits`: `max_grid_tracks` (`256` padrão / `32` estrito), `max_accessibility_nodes` (`10.000` / `256`) e `max_form_text_bytes` (`4.096` / `256`), juntamente com `LimitKind::GridTracks` (`GRID_TRACKS`), `LimitKind::AccessibilityNodes` (`ACCESSIBILITY_NODES`) e `LimitKind::FormTextBytes` (`FORM_TEXT_BYTES`).

## Melhorias

- Atualizados todos os `15` crates do workspace para `0.4.0` com `0` dependências externas adicionais em `Cargo.lock`, preservando `0` dependências externas (apenas `std`) em `14` dos `15` crates e mantendo `rustls` (`0.23.46`) e `webpki-roots` (`1.0.11`) estritamente isolados em `lumen-net`.
- Mantido `#![forbid(unsafe_code)]` em `14` dos `15` crates do workspace e introduzidos `0` novos blocos `unsafe` ou declarações FFI em todas as adições do Marco 4 em layout, CSS, controles de formulário, acessibilidade, WPT, IPC e entrada Win32/X11.
- Atualizados `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md` e a documentação bilíngue sincronizada (`docs/en/` e `docs/pt-BR/`) para o Marco 4 (`0.4.0`).
