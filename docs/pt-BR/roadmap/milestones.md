# Roadmap e Marcos do Lumen (M1–M22)

O Lumen avança por marcos com escopo rigoroso. Todo marco preserva os invariantes centrais (`#![forbid(unsafe_code)]` em todos os crates de conteúdo e scripting, `ResourceLimits` explícitos, log em quatro níveis com `lumen-error`, separação CPU -> GPU / Host via `DisplayList` e suporte duplo a Windows e Linux).

---

## Marcos planejados (M17–M22)

A partir do M13, medir o desempenho com o mesmo catálogo e conjunto de dados para estabelecer uma referência para o M20. Registrar os resultados dos testes a cada marco para que a matriz do M22 mostre a evolução da cobertura.

| Versão | Foco | Critérios de aceite |
| --- | --- | --- |
| 0.17.0 | Módulos JavaScript | Separar dados, filtros e interface do catálogo em módulos com `import` e `export`. Uma dependência compartilhada é executada uma única vez. Uma importação ausente gera um erro identificável. |
| 0.18.0 | Layout responsivo | Redimensionar a mesma página entre janelas estreitas e largas, com títulos longos, imagens de proporções diferentes e listas vazias. Conferir as quebras de linha e verificar que os controles continuam visíveis e clicáveis. |
| 0.19.0 | Acessibilidade nativa | Expor a árvore de acessibilidade via UI Automation no Windows e AT-SPI no Linux. Em cada plataforma, um leitor de tela anuncia o nome do campo, seu estado e a mudança de foco após um erro de validação. |
| 0.20.0 | Estilo, layout e pintura incrementais | Alterar a linha selecionada em uma lista longa e comparar o resultado pixel a pixel com uma renderização completa. Registrar quantos nós exigiram recálculo de estilo ou layout e quantos blocos foram repintados. |
| 0.21.0 | Sessões persistentes | Fechar e reabrir o Lumen e recuperar as preferências do `localStorage`. Verificar que uma segunda origem não consegue lê-las e que limpar os dados de uma origem preserva os da outra. |
| 0.22.0 | Matriz de compatibilidade | Publicar resultados por recurso, indicando casos aprovados, parciais e pendentes. Incluir cenários completos de catálogo, formulário e editor, reproduzíveis offline, com resultados registrados para Windows e Linux. |

---

## Matriz Geral (M1–M16)

| Marco | Status | Foco | Modo IPC | Pintura e Apresentação | Metas Mensuráveis |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **M1** (`0.1.0`) | **Entregue** | Núcleo Estático e Pipeline CPU | `InProcessChannel` | `lumen-raster-cpu` | `0` deps externas, `0` unsafe, `0` panics, `lumen-cli` `< 2 MB`, RSS `< 32 MiB`, primeira pintura `< 15 ms` |
| **M2** (`0.2.0`) | **Entregue** | Janela Nativa, Imagens, Rolagem e Links Locais | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` | `0` deps externas (apenas `std`), `13/14` crates `#![forbid(unsafe_code)]`, `unsafe` Win32 auditado em `UNSAFE_AUDIT.md`, X11 seguro sobre `UnixStream`, decodificação PNG/JPEG |
| **M3** (`0.3.0`) | **Entregue** | Rede, TLS Auditado (`rustls`) e Carregamento de Recursos | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` | `rustls` + `webpki-roots` isolados em `lumen-net`, `14/15` crates `#![forbid(unsafe_code)]`, `14/15` crates com `0` deps externas, `lumen-cli` `< 8 MB`, `0` credenciais vazadas, limites pré-parsing na rede/stream |
| **M4** (`0.4.0`) | **Entregue** | Layout Rico, Formulários, Acessibilidade e Medição Automatizada WPT | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` (pronto para `PaintBackend` GPU) | `0` deps externas extras (`14/15` crates com `0` deps), `14/15` crates `#![forbid(unsafe_code)]`, `0` panics em fuzzing de layout/hit-test/formulários, tetos para Grid/a11y/formulários, medição WPT automatizada (`lumen-cli wpt`, `tests/wpt/dashboard.{json,md}`) |
| **M5** (`0.5.0`) | **Entregue** | Isolamento Multi-Processo e Sandbox do SO | `OsIpcChannel` | `lumen-raster-cpu` + `lumen-window` (pronto para `PaintBackend` GPU) | `0` deps externas extras (`14/15` crates `0` deps), `14/15` crates `#![forbid(unsafe_code)]`, workers em jail somente leitura e ambiente limpo, portões fail-closed FS/rede/GPU, recuperação limitada por `max_worker_restarts`, `max_sandbox_memory_bytes` (`48 MiB`) |
| **M6** (`0.6.0`) | **Entregue** | Scripting Isolado (`lumen-script`), DOM Seguro e Eventos Reativos | `OsIpcChannel` | `lumen-raster-cpu` + `lumen-window` (pronto para `PaintBackend` GPU) | `0` deps externas extras (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, VM limitada por passos (`max_script_steps`), tetos de recursão e heap, despacho reativo `click`/`input`/`change`, `30/30` casos WPT (incluindo `dom/nodes`) |
| **M7** (`0.7.0`) | **Entregue** | Compositor em Tiles, CSS Responsivo (`@media` e Custom Properties) e Timers | `OsIpcChannel` | `TileCompositor` (`PaintBackend`) + `lumen-window` | `0` deps externas extras (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, cache de tiles `64x64` sujos (`max_compositor_tiles`), `var(--*)` + `@media` com limites de ciclo/orçamento, loop de eventos limitado com `setTimeout` / `requestAnimationFrame`, `35/35` casos WPT, Reftest 19 |
| **M8** (`0.8.0`) | **Entregue** | Canvas 2D, Matemática e Gradientes CSS, `JSON` e `fetch()` Limitado | `OsIpcChannel` | `TileCompositor` + `DrawImage` `<canvas>`/`linear-gradient()` | `0` deps externas extras (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, `calc()`/`min()`/`max()`/`clamp()`, `<canvas>` 2D (`CanvasSurface`), `JSON.{parse,stringify}`, `Math` estendido, `fetch()` offline isolado por origem, `40/40` casos WPT, Reftest 20 |
| **M9** (`0.9.0`) | **Entregue** | `<svg>` Inline, `transform`/`transition` CSS 2D, Web Storage e Geometria DOM | `OsIpcChannel` | `TileCompositor` + `<svg>` Vetorial e Camadas Transformadas | `0` deps externas extras (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, formas/caminhos `<svg>` (`max_svg_elements`, `max_svg_path_segments`), `transform` 2D e `transition` no relógio virtual, `localStorage`/`sessionStorage` isolados por origem, `getBoundingClientRect()`, `45/45` casos WPT, Reftest 21 |
| **M10** (`0.10.0`) | **Entregue** | Animações CSS `@keyframes`, Sombras, `URL`/`history` e `MutationObserver` | `OsIpcChannel` | `TileCompositor` + Sombras e Camadas Animadas | `0` deps externas extras (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, `@keyframes` + `box-shadow`/`text-shadow` (`max_keyframes_rules`, `max_keyframes_stops`, `max_active_animations`, `max_shadow_blur_px`), `new` / `URL` / `URLSearchParams` / `window.{location,history}` / `MutationObserver` (`max_mutation_observers`, `max_mutation_records`), `50/50` casos WPT, Reftest 22 |
| **M11** (`0.11.0`) | **Entregue** | Interatividade Web Real: `<script src>` Externo, `fetch()` Real com CORS, `async`/`await`, `@font-face` e Pseudo-Seletores Dinâmicos | `OsIpcChannel` | `TileCompositor` + Web Fonts e Pseudo-Elementos Dinâmicos | `0` deps externas extras (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, `<script src>` externo + `fetch()` real via `OsIpcChannel` -> `lumen-net` com SOP/CORS fail-closed, fila de microtarefas `Promise`/`async`/`await`/`try`/`catch` (`max_microtasks`, `max_external_scripts`, `max_web_fonts`), `@font-face`, `:hover`/`:focus`/`:active` e `::before`/`::after`, `55/55` casos WPT, Reftest 23 |
| **M12** (`0.12.0`) | **Entregue** | HTTP Interativo, JS/DOM Moderno (`class`, `Map`/`Set`, `innerHTML`, `CustomEvent`) e CSS/Formulários Modernos | `OsIpcChannel` | `TileCompositor` + `radial-gradient()`, `object-fit` e Controles `<select>`/`radio` | `0` deps externas extras (`15/16` crates `0` deps), `15/16` crates `#![forbid(unsafe_code)]`, métodos/cabeçalhos/corpo em `fetch()` + `AbortController`/`AbortSignal`, preflight CORS `OPTIONS`, `CookieJar` isolado por origem + `HttpCache` (`Cache-Control`, `ETag`/`304`), `HostToNet::FetchRequest`, `class`/`extends`/`switch`/desestruturação/spread/`Map`/`Set`/`innerHTML`/`CustomEvent`, `:not()`/`:is()`/`:nth-child()`, `60/60` WPT em `12` áreas, Reftest 24, 16º fuzz smoke |
| **M13** (0.13.0) | **Entregue** | [Catálogo interativo](../guides/catalog.md) | HTTP local via IPC | Janela nativa e headless | Filtro por teclado, respostas fora de ordem, nova tentativa e restauração de foco e rolagem |
| **M14** (0.14.0) | **Entregue** | [Edição de texto](../guides/text-editing.md) | Entrada de teclado da janela | Cursor e seleção na lista de exibição | Substituição de palavra acentuada, quebras de linha e limite em bytes UTF-8 |
| **M15** (0.15.0) | **Entregue** | [Envio de formulários](../guides/forms.md) | Navegação HTTP via IPC | Janela nativa e headless | Foco no primeiro campo obrigatório inválido e valores verificados no servidor local por GET e POST |
| **M16** (0.16.0) | **Entregue** | [Lista editável](../guides/live-list.md) | Eventos de entrada na sessão | Janela nativa e headless | Inserção, edição e remoção com eventos no contêiner. A atualização de uma nota preserva foco, seleção e rascunho em outra |

---

## M1 — Núcleo Estático e Pipeline CPU Determinístico (`v0.1.0`)

**Status:** Entregue (`0.1.0`)

### Escopo

- Base do workspace (`12` crates `lumen-*`) com `0` dependências externas (apenas `std`).
- `lumen-limits`: aplicação completa de `ResourceLimits`, `LimitKind` e `BudgetCounter` em todos os subsistemas.
- `lumen-error`: persistência JSONL em quatro níveis (`critical.jsonl`, `high.jsonl`, `medium.jsonl`, `low.jsonl`), panic hook e sanitização de credenciais.
- `lumen-dom` e `lumen-html`: tokenizador/construtor HTML5 produzindo DOM em arena indexada por `u32`.
- `lumen-css`: tokenizador CSS3, casamento de seletores, cascata e resolução de estilo computado.
- `lumen-font`: leitor seguro de tabelas TrueType/OpenType e rasterizador analítico de glifos.
- `lumen-layout`: motor de geometria block, inline e flexbox emitindo `DisplayList`s.
- `lumen-display` e `lumen-raster-cpu`: `DisplayList` plana, trait `PaintBackend`, rasterizador CPU RGBA8 determinístico e codificador PNG em Rust puro.
- `lumen-ipc`, `lumen-engine` e `lumen-cli`: orquestração tipada com `InProcessChannel` e CLI headless `render <input.html> <output.png>`.

### Critérios de Aceitação e Metas

- **Dependências Externas:** `0` crates externos (`Cargo.lock` e `cargo metadata` verificados no CI).
- **Segurança de Memória:** `0` blocos `unsafe` em todo o workspace (`#![forbid(unsafe_code)]`).
- **Estabilidade:** `0` panics não tratados em testes de borda e fuzzing de HTML, CSS, fontes e IPC.
- **Tamanho do Binário Release:** binário `lumen-cli` em release estritamente `< 2 MB` (`2.097.152` bytes) no Windows e no Linux.
- **Desempenho e Memória:** primeira pintura headless `< 15 ms` e RSS de pico `< 32 MiB` em documentos estáticos de referência dentro dos limites.

---

## M2 — Janela Nativa, Decodificação de Imagens, Rolagem e Navegação Local (`v0.2.0`)

**Status:** Entregue (`0.2.0`)

### Escopo Entregue

- **`lumen-image` (`#![forbid(unsafe_code)]`, `0` deps externas):** decodificador PNG em Rust puro (suportando DEFLATE Huffman fixo e dinâmico) e decodificador JPEG baseline, com `ResourceLimits::validate_image_dimensions` aplicado antes de alocar buffers de pixels RGBA.
- **`lumen-window` (`0` deps externas, apenas `std`):** criação de janela nativa multiplataforma, loop de eventos e apresentação de framebuffer para **Windows** (bindings FFI Win32 isolados e auditados em [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md)) e **Linux** (cliente do protocolo X11 em Rust 100% seguro sobre `UnixStream`), além de `HeadlessWindow` determinístico para testes automatizados e CI.
- **Pipeline de `<img>` Embutido:** suporte em HTML, layout e `DisplayList::DrawImage` para imagens locais PNG e JPEG limitadas por `max_images_per_document`, `max_image_width`, `max_image_height` e `max_image_bytes`.
- **Rolagem, Links Locais e Histórico:** rolagem limitada de viewport (`ViewportScroll`), hit-testing sobre links locais `<a href>`, histórico limitado de navegação (`max_history_entries`) e mensagens `NavigateBack` / `NavigateForward` em `lumen-ipc`.
- **CLI e Observabilidade:** subcomando interativo `lumen-cli open <input.html>`, novos limites de imagem/histórico em `lumen-limits` e registros `Subsystem::Image` / `Subsystem::Window` em `lumen-error`.
- **Separação Motor/Host:** `lumen-engine` permanece `100%` seguro (`#![forbid(unsafe_code)]`) e completamente desacoplado de handles de janela do SO em `lumen-window`.

### Critérios de Aceitação e Garantias de Segurança

- **Zero Dependências Externas:** `0` crates externos nos `14` crates do workspace (apenas `std`, verificado via `Cargo.lock` e `cargo metadata`).
- **Pureza do Núcleo e `unsafe` Isolado:** `13` de `14` crates aplicam `#![forbid(unsafe_code)]`; todo código `unsafe` fica isolado estritamente no backend Win32 de `lumen-window` e documentado em [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md), enquanto o backend X11 no Linux utiliza Rust 100% seguro.
- **Navegação Local Interativa:** rolagem fluida de viewport, navegação por `<a href>` local com histórico voltar/avançar e renderização de `<img>` PNG/JPEG no Windows, Linux e `HeadlessWindow`.
- **Compatibilidade Futura com Backend GPU:** `DisplayList` e `PaintBackend` permanecem inalterados para que um futuro `PaintBackend` acelerado por GPU se integre na fronteira do host sem alterar os crates de conteúdo.

---

## M3 — Rede, TLS Auditado e Carregamento de Recursos (`v0.3.0`)

**Status:** Entregue (`0.3.0`)

### Escopo Entregue

- **`lumen-net` (`#![forbid(unsafe_code)]`):** cliente HTTP/1.1 + TLS 1.2/1.3 fail-closed (`rustls` `0.23.46` + `webpki-roots` `1.0.11`) com validação estrita de certificados habilitada por padrão, descompressão limitada de respostas `gzip`/`deflate` (`lumen-image::inflate_zlib_bounded` / `inflate_raw_deflate_bounded`), limite de redirecionamentos (`max_redirects`), timeouts de conexão/leitura e isolamento de URL/origem (bloqueando buscas e redirecionamentos `file://` a partir de origens `http://`/`https://`).
- **Orçamentos de Rede (`lumen-limits`):** adicionados `max_url_bytes`, `max_http_header_bytes`, `max_http_headers`, `max_http_body_bytes`, `max_redirects`, `max_subresources_per_document`, `net_connect_timeout_ms` e `net_read_timeout_ms` com as respectivas variantes de `LimitKind`.
- **Observabilidade de Rede (`lumen-error`):** adicionada a variante `Subsystem::Net` (`"net"`) com sanitização obrigatória de userinfo em URL, cabeçalhos de autorização/cookie e tokens secretos.
- **Extensões de IPC (`lumen-ipc`):** adicionados `HostToNet::CancelFetch` e `NetToHost::FetchError` com serialização limitada em quadros `LIPC` e testes de roundtrip.
- **Integração de Subrecursos e CLI:** adicionada extração de `<link rel="stylesheet">` (`StylesheetSource` em `lumen-dom` / `lumen-html`), carregamento remoto de folhas de estilo e `<img src>` em `lumen-engine` limitado por `max_subresources_per_document`, e suporte a URLs `http://`/`https://` em `lumen-cli render` e `lumen-cli open`.
- **Atribuição, Auditoria e Portões de CI:** registrados todos os pacotes diretos, transitivos e de build em [`DEPENDENCIES.md`](../../../DEPENDENCIES.md), atualizado [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md) (`14` de `15` crates com `#![forbid(unsafe_code)]`) e atualizados os portões de CI (`.github/workflows/ci.yml`) para isolamento de dependências em `lumen-net` e binário release `< 8 MB`.

### Critérios de Aceitação e Garantias

- **Dependências Isoladas na Fronteira:** todos os outros `14` crates do workspace declaram `0` dependências externas; os crates de núcleo/conteúdo/IPC/janela têm `0` dependências externas transitivas, e crates TLS externos entram estritamente por `lumen-net`.
- **Higiene de Credenciais:** `0` vazamentos de tokens, cookies, cabeçalhos de autorização ou credenciais em URLs em qualquer nível de log de `lumen-error`.
- **Orçamento Pré-Parsing:** payloads de rede, cabeçalhos, redirecionamentos e corpos comprimidos acima do limite ou malformados são rejeitados na fronteira de stream antes de alocar DOM/CSS/imagens.
- **TLS Fail-Closed:** certificados não confiáveis, expirados ou divergentes são rejeitados com segurança e registrados em `ErrorTier::High` (`Subsystem::Net`).
- **Tamanho do Binário Release:** executável de release `lumen-cli` estritamente `< 8 MB` (`8.388.608` bytes) no Windows e no Linux.

---

## M4 — Layout Rico, Formulários, Acessibilidade e Medição Automatizada WPT (`v0.4.0`)

**Status:** Entregue (`0.4.0`)

### Escopo Entregue

- **Layout Rico e Cobertura CSS (`lumen-css`, `lumen-layout`):** adicionados CSS Grid (`display: grid`, `grid-template-columns`, `grid-template-rows`, spans de coluna/linha, `GridTrackSize::{Auto, Px, Percent, Fr}` limitado por `max_grid_tracks`), layout `<table>` / `table-row` / `table-cell`, elementos posicionados (`position: static|relative|absolute|fixed|sticky`) com deslocamentos (`top`, `right`, `bottom`, `left`) e ordenação `z-index`, contêineres `overflow: scroll|auto` e suporte expandido a seletores CSS.
- **Controles Nativos de Formulário e Navegação de Foco:** adicionados layout e renderização de controles de formulário HTML (`<input>`, `<textarea>`, `<button>`, `<label>`), entrada textual limitada (`max_form_text_bytes`), hit-testing determinístico e gerenciamento de teclado/foco sobre nós em arena.
- **Exportação da Árvore de Acessibilidade (`build_accessibility_tree`):** adicionada construção limitada da árvore semântica de acessibilidade em `lumen-layout` / `lumen-engine` com teto `max_accessibility_nodes` (`ACCESSIBILITY_NODES`) no Windows e no Linux sem FFI `unsafe` específico de plataforma.
- **IPC Interativo Tipado e Eventos de Janela (`lumen-ipc`, `lumen-window`):** estendido `HostToContent` com `KeyInput`, `TextInput` e `FocusNode`; estendido `lumen-window` com `KeyCode::{Tab, Enter, Space}` e `WindowEvent::{TextInput, FocusChanged}` em `Win32Window` (`WM_SETFOCUS`, `WM_KILLFOCUS`, `WM_CHAR`) e X11 em Rust puro (`FocusIn`/`FocusOut`, `XK_TAB`, `XK_RETURN`, `XK_SPACE`) com `0` novos blocos `unsafe`.
- **Orçamentos de Recursos do Marco 4 (`lumen-limits`):** adicionados `max_grid_tracks` (`256` padrão / `32` estrito), `max_accessibility_nodes` (`10.000` / `256`) e `max_form_text_bytes` (`4.096` / `256`) juntamente com `LimitKind::{GridTracks, AccessibilityNodes, FormTextBytes}`.
- **Medição Automatizada de Reftests WPT (`lumen-engine`, `lumen-cli wpt`):** integrados corpus automatizado de reftests Web Platform Tests (WPT) e executor de comparação em `tests/wpt/`, executados via `cargo run -p lumen-cli -- wpt` com geração de relatórios legíveis por máquina e humanos (`tests/wpt/dashboard.json` e `tests/wpt/dashboard.md`).

### Critérios de Aceitação e Garantias

- **Zero Dependências Externas Adicionais:** `0` novos crates externos introduzidos na versão `0.4.0`; `14` de `15` crates do workspace mantêm `0` dependências externas (apenas `std`) e `rustls` + `webpki-roots` seguem isolados em `lumen-net` ([`DEPENDENCIES.md`](../../../DEPENDENCIES.md)).
- **Fronteira `unsafe` Isolada Mantida:** `14` de `15` crates aplicam `#![forbid(unsafe_code)]`; o Marco 4 adiciona `0` novos blocos `unsafe` em todo o workspace ([`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md)).
- **Estabilidade e Reflow Limitado:** `0` panics e `0` laços ilimitados de reflow/alocação sobre trilhas Grid (`max_grid_tracks`), passos de layout (`max_layout_steps`), buffers de texto de formulário (`max_form_text_bytes`) e snapshots de acessibilidade (`max_accessibility_nodes`).
- **Medição Reproduzível WPT:** `lumen-cli wpt` executa de forma determinística os reftests em `tests/wpt/` e gera `tests/wpt/dashboard.json` e `tests/wpt/dashboard.md` para acompanhamento contínuo de conformidade com padrões web.

---

## M5 — Isolamento Multi-Processo (`OsIpcChannel`) e Sandbox do SO (`v0.5.0`)

**Status:** Entregue (`0.5.0`)

### Escopo Entregue

- **`OsIpcChannel` e Enquadramento Pré-Alocação (`lumen-ipc`):** adicionados `OsIpcChannel`, `os_ipc_pair` (`UnixStream::pair` em Unix/Linux e `TcpStream` em loopback `127.0.0.1` no Windows), `read_lipc_frame` e `write_lipc_frame` validando o cabeçalho `"LIPC"` e `max_ipc_frame_bytes` antes de alocar o payload, além de `PingSandbox`, `SimulateCrash` e `SandboxStatus`.
- **Isolamento de Worker em Sandbox (`lumen-engine`, `lumen-error`, `lumen-cli`):** implementados `SandboxPolicy`, `enter_content_sandbox`, `ScopedSandboxGuard`, `run_content_worker_over_streams`, `maybe_run_sandbox_worker_from_env` e `lumen-cli worker` com portões fail-closed bloqueando acesso ambiental a sistema de arquivos, rede e GPU/janela, variáveis de ambiente removidas, diretório de trabalho jail somente leitura e supressão de escrita direta de logs em disco (`set_sandbox_log_sink_enabled(false)`).
- **Supervisão de Processos e Contenção de Falhas (`SandboxSupervisor`):** inicialização de subprocessos isolados de conteúdo via `OsIpcChannel`, registro de quedas em `ErrorTier::Critical` (`"CONTENT_WORKER_CRASHED"`) e recuperação automática limitada por `max_worker_restarts` (`worker_timeout_ms`, `max_sandbox_memory_bytes`).
- **Migração dos Pipelines em Runtime (`lumen-engine`):** `render_document_pipeline_with_state`, `NavigatorSession::dispatch_ipc_control` e `fetch_url_via_ipc` passaram a utilizar sockets `OsIpcChannel` em cache.

### Critérios de Aceitação e Garantias

- **Separação de Privilégios:** workers de conteúdo executam em ambiente limpo com portões fail-closed bloqueando sistema de arquivos (`SANDBOX_FILESYSTEM_DENIED`), rede (`SANDBOX_NETWORK_DENIED`) e GPU/janela (`SANDBOX_WINDOW_DENIED`).
- **Robustez de IPC:** `0` panics ou picos de alocação sob fluxos de fuzzing malformados/superdimensionados em `OsIpcChannel` (`read_lipc_frame` aplica `max_ipc_frame_bytes` antes de alocar o payload).
- **Contenção de Falhas:** encerramento simulado de worker de conteúdo é contido, registrado (`critical.jsonl` / `high.jsonl`) e recuperado sem derrubar o processo host até `max_worker_restarts`.
- **Zero Dependências Adicionais e Fronteira `unsafe` Inalterada:** `0` novos crates externos em `Cargo.lock` e `0` novos blocos `unsafe` (`14` de `15` crates com `#![forbid(unsafe_code)]`).

---

## M6 — Camada de Scripting Isolada (`lumen-script`), Bindings Seguros de DOM e Despacho Reativo (`v0.6.0`)

**Status:** Entregue (`0.6.0`)

### Escopo Entregue

- **`lumen-script` (`#![forbid(unsafe_code)]`, `0` deps externas):** implementado um interpretador AST determinístico limitado por combustível (fuel) para um subconjunto seguro de JavaScript (variáveis, funções, arrow functions, closures, arrays, objetos, template literals, controle de fluxo e laços) sem crates externos.
- **Bindings Seguros de DOM e Helpers de Mutação em `Document` (`lumen-dom`, `lumen-script`):** adicionados `collect_script_texts`, `text_content`/`set_text_content`, `get_attribute`/`set_attribute`/`remove_attribute`, `remove_child`, `classList` e estilos inline em `Document`, expondo APIs de `document`, `Element`, `classList`, `style`, `console`, `Math` e propagação por bubbling de `event` (`preventDefault`, `stopPropagation`).
- **Orçamentos de Scripting e Diagnóstico de Erros (`lumen-limits`, `lumen-error`):** adicionados `max_script_bytes` (`512 KiB` padrão / `16 KiB` estrito), `max_script_steps` (`50.000` / `4.096`), `max_script_call_depth` (`64` / `16`) e `max_script_heap_bytes` (`8 MiB` / `256 KiB`), além de `LimitKind::Script*` e `Subsystem::Script` (`"script"`).
- **Integração Reativa no Motor e Re-renderização Viva (`lumen-engine`):** integrada a execução de `<script>` em `render_document_pipeline_with_state` e `sandbox::render_worker_display_list`, preservada a árvore `Document` viva em `NavigatorSession::render_current`, adicionado despacho de eventos `click`/`input`/`change`/`focus`/`keydown` e expostos `eval_script`, `dispatch_dom_event` e `console_logs`.
- **Cobertura de Conformidade e Estabilidade:** adicionados testes WPT em `dom-script` (`dom/nodes`) elevando a conformidade WPT para `30/30` casos (`tests/wpt/dashboard.{json,md}`), além do Reftest 18 e de `fuzz_script_lexer_parser_vm_and_dom_bindings_smoke`.

### Critérios de Aceitação e Garantias

- **Contenção Estrita de Orçamentos:** laços infinitos (`SCRIPT_STEPS`), estouros de pilha (`SCRIPT_CALL_DEPTH`), scripts acima do limite (`SCRIPT_BYTES`) e bombas de alocação (`SCRIPT_HEAP_BYTES`) falham de modo fail-closed em `ErrorTier::Medium` (`Subsystem::Script`) sem derrubar o host ou workers isolados.
- **Paridade no Worker:** workers de conteúdo em sandbox executam `<script>` e produzem saídas PNG idênticas bit a bit ao pipeline em processo.
- **Zero Dependências Adicionais e Fronteira `unsafe` Inalterada:** `0` novos crates externos em `Cargo.lock` e `0` novos blocos `unsafe` (`15` de `16` crates com `#![forbid(unsafe_code)]`).

---

## M7 — Compositor em Tiles, CSS Responsivo (`@media` e Custom Properties), Timers Determinísticos e Expansão WPT (`v0.7.0`)

**Status:** Entregue (`0.7.0`)

### Escopo Entregue

- **Compositor de Tiles e Regiões Sujas no `PaintBackend` (`lumen-raster-cpu`, `lumen-limits`, `lumen-engine`):** adicionado `TileCompositor` (`TILE_SIZE = 64`, `CompositorStats`) atrás do contrato `PaintBackend` sobre `paint_display_list_region` e `validate_display_list_limits`, mantendo cache de tiles `64x64` inalterados entre quadros, impondo `max_compositor_tiles` (`4.096` padrão / `256` estrito), com igualdade bit a bit em relação ao `CpuRasterizer` e persistência em `NavigatorSession::render_entry` / `render_current`.
- **Queries Responsivas `@media` e CSS Custom Properties (`lumen-css`, `lumen-dom`, `lumen-limits`, `lumen-engine`):** implementados `MediaContext` e `parse_stylesheet_with_media` (`min-width`, `max-width`, `width`, `min-height`, `max-height`, `height`, `orientation: landscape|portrait`, `prefers-color-scheme: light|dark`, `not`/`only`/`and` e disjunções separadas por vírgula) conectados a `lumen-engine` e workers em sandbox, ao lado de variáveis herdadas `--*` (com preservação literal em `lumen-dom::camel_to_kebab`) e expansão `var(--nome, fallback)` limitada por `max_css_custom_properties` (`256` / `32`) e `max_css_var_depth` (`16` / `8`).
- **Timers Assíncronos Limitados (`lumen-script`, `lumen-limits`, `lumen-engine`):** adicionados `setTimeout`, `clearTimeout`, `requestAnimationFrame` e `cancelAnimationFrame` sob o teto `max_pending_timers` (`256` / `32`), expondo `pending_timer_count`, `virtual_time_ms`, avanço determinístico em `tick_timers`, drenagem de timers de `0 ms` no carregamento e ticks de `16 ms` em `NavigatorSession::drive_window`.
- **Expansão WPT e Cobertura Adversarial:** ampliado o corpus offline WPT com `css-media-vars` (`css/media-vars`, `5` pares HTML+referência em `tests/wpt/suites/css-media-vars/`), elevando a conformidade verificada para `35/35` casos, além do Reftest 19 (`19_compositor_media_vars_and_timers.html`) e de `fuzz_media_queries_css_vars_timers_and_compositor_smoke`.

### Critérios de Aceitação e Garantias

- **Contenção Estrita de Orçamentos CSS e de Compositor:** excesso de custom properties (`CSS_CUSTOM_PROPERTIES`), ciclos/cadeias profundas de `var()` (`CSS_VAR_DEPTH`), enxurradas de timers (`PENDING_TIMERS`) e grades de tiles acima do limite (`COMPOSITOR_TILES`) falham de modo controlado via `lumen-error` sem panics ou alocações ilimitadas.
- **Paridade Bit a Bit do Compositor e do Worker:** `TileCompositor` produz saída idêntica bit a bit à rasterização completa por `CpuRasterizer` mantendo cache de tiles limpos, e workers em sandbox correspondem exatamente ao pipeline em processo para `@media`, `var()` e timers.
- **Zero Dependências Adicionais e Fronteira `unsafe` Inalterada:** `0` novos crates externos em `Cargo.lock` e `0` novos blocos `unsafe` (`15` de `16` crates com `#![forbid(unsafe_code)]`).

---

## M8 — Renderização `<canvas>` 2D, Matemática e Gradientes CSS, `JSON`, `Math` Estendido e `fetch()` Offline Limitado (`v0.8.0`)

**Status:** Entregue (`0.8.0`)

### Escopo Entregue

- **Superfícies Bitmap Canvas 2D e Emissão de Layout (`lumen-dom`, `lumen-layout`, `lumen-limits`, `lumen-script`):** adicionada `CanvasSurface` (`fillRect`, `strokeRect`, `clearRect`, `beginPath`, `moveTo`, `lineTo`, `arc`, `fill`, `stroke`, `fillText`) em `lumen-dom::Document` protegida por `max_canvas_elements` (`64` padrão / `8` estrito), `max_canvas_ops_per_frame` (`10.000` / `512`) e `validate_image_dimensions`, dimensionamento intrínseco de `<canvas>` + emissão `DrawImage` na display list em `lumen-layout` e bindings `<canvas>` / `getContext("2d")` em `lumen-script`.
- **Expressões Matemáticas CSS e Gradientes Lineares (`lumen-css`, `lumen-layout`, `lumen-limits`):** implementada avaliação limitada de `calc()`, `min()`, `max()` e `clamp()` (`CssLength::Calc`, limitada por `max_css_math_depth`: `16` / `8`), leitura e cascata de `linear-gradient(...)` (`GradientStop`, `LinearGradient`, `ComputedStyle::background_gradient`, `background-image`, shorthand `background`), exportação de `parse_css_color`, regra UA `img, canvas { display: inline-block; }` e emissão `DrawImage` rasterizada em `lumen-layout`.
- **Biblioteca Padrão de Script Estendida e `fetch()` Limitado (`lumen-script`, `lumen-engine`, `lumen-limits`):** estendido `Math` (`PI`, `E`, `sin`, `cos`, `sqrt`, `pow`), adicionados `JSON.parse`/`JSON.stringify` com teto de profundidade (`max_json_depth`: `32` / `8`, `StringBytes`) e implementado `fetch()` offline limitado (decodificação `data:` UTF-8/%XX/base64 mais respostas registradas no host via `NavigatorSession::register_fetch_response`) retornando promises `.then()`/`.catch()` e bloqueando esquemas inseguros (`file:`, `javascript:`, `ftp:`, `vbscript:` ou segmentos `..`) com logs sanitizados `FETCH_ORIGIN_DENIED`.
- **Expansão WPT e Cobertura Adversarial:** adicionada a área `canvas-css-math` (`css/canvas-math`, `5` pares HTML+referência em `tests/wpt/suites/canvas-css-math/`), elevando a conformidade WPT verificada para `40/40` casos, além do Reftest 20 (`20_canvas_gradients_math_and_fetch.html`) e de `fuzz_css_math_gradients_canvas_json_and_fetch_smoke`.

### Critérios de Aceitação e Garantias

- **Contenção Estrita de Matemática, Canvas, JSON e Fetch:** expressões `calc()`/`min()`/`max()`/`clamp()` acima de `CSS_MATH_DEPTH`, JSON profundo acima de `JSON_DEPTH`, excesso de elementos `<canvas>` (`CANVAS_ELEMENTS`) ou operações por quadro (`CANVAS_OPS_PER_FRAME`), payloads excessivos (`HttpBodyBytes`/`UrlBytes`) e esquemas bloqueados em `fetch()` (`FETCH_ORIGIN_DENIED`) falham de modo controlado via `lumen-error` sem panics ou vazamento de segredos.
- **Paridade Pixel-Exact em WPT e Determinismo de Renderização:** todos os `40/40` pares offline WPT coincidem com `0` pixels divergentes e os workers em sandbox preservam saídas PNG idênticas.
- **Zero Dependências Adicionais e Fronteira `unsafe` Inalterada:** `0` novos crates externos em `Cargo.lock` e `0` novos blocos `unsafe` (`15` de `16` crates com `#![forbid(unsafe_code)]`).

---

## M9 — `<svg>` Vetorial Inline, `transform` e `transition` CSS 2D, Web Storage Isolado por Origem e Geometria DOM (`v0.9.0`)

**Status:** Entregue (`0.9.0`)

### Escopo Entregue

- **Gráficos Vetoriais Inline `<svg>` (`lumen-html`, `lumen-css`, `lumen-dom`, `lumen-layout`, `lumen-limits`):** adicionado suporte a elementos `<svg width height viewBox>` com tags void de formas SVG em HTML (`rect`, `circle`, `line`, `polyline`, `polygon`, `path`) em `lumen-html`, regra UA `svg { display: inline-block; }` em `lumen-css` e dimensionamento intrínseco mais rasterização SVG limitada (`fill`, `stroke`, `stroke-width`, `opacity`, `viewBox`, `<path d="M L H V Z">`) em `lumen-layout` sob os tetos `max_svg_elements` (`64` padrão / `8` estrito) e `max_svg_path_segments` (`4.096` / `256`).
- **`transform` 2D e `transition` Determinística CSS (`lumen-css`, `lumen-layout`, `lumen-limits`, `lumen-engine`):** adicionada leitura e aplicação de funções 2D de `transform` (`translate(x, y)`, `translateX(x)`, `translateY(y)`, `scale(sx, sy)`, `scaleX(sx)`, `scaleY(sy)`) na geometria de layout e nas display lists, além de interpolação determinística de `transition` (`opacity`, `background-color`, `color`, `width`, `height`, `transform`) avançada pelo relógio virtual via `tick_timers` sob o teto `max_active_transitions` (`128` / `16`).
- **Web Storage Isolado por Origem e Geometria DOM (`lumen-dom`, `lumen-script`, `lumen-limits`, `lumen-engine`):** expostos `localStorage` e `sessionStorage` em memória (`getItem`, `setItem`, `removeItem`, `clear`, `length`) particionados por origem e persistidos em `NavigatorSession` (sem escrita direta em disco por workers em sandbox) sob `max_storage_entries` (`256` / `32`) e `max_storage_bytes` (`512 KiB` / `16 KiB`), além de `element.getBoundingClientRect()` (apoiado por `Document::layout_rect_or_estimate`), `element.children`, `firstElementChild`, `lastElementChild`, `parentElement` e `element.dataset` (`camelCase` <-> `data-*`).
- **Expansão WPT e Cobertura Adversarial:** adicionada a área `svg-transforms-storage` (`5` pares HTML+referência em `tests/wpt/suites/svg-transforms-storage/`), elevando o total da suíte para `45/45` casos (`tests/wpt/dashboard.{json,md}`), além do Reftest 21 (`21_svg_transforms_transitions_and_storage.html`) e de `fuzz_svg_transforms_transitions_and_storage_smoke`.

### Critérios de Aceitação e Garantias

- **Contenção Estrita de SVG, Transições e Storage:** excessos de segmentos de caminho (`max_svg_path_segments`), elementos SVG (`max_svg_elements`), transições simultâneas (`max_active_transitions`) e entradas/bytes em storage (`max_storage_entries` / `max_storage_bytes`) falham de modo controlado via `lumen-error` sem panics ou escape do sandbox.
- **Transições Determinísticas por Relógio Virtual e Paridade WPT:** transições em múltiplos passos avançam identicamente sob `tick_timers`, e todos os `45/45` pares offline WPT coincidem pixel a pixel.
- **Zero Dependências Adicionais e Fronteira `unsafe` Inalterada:** `0` novos crates externos em `Cargo.lock` e `0` novos blocos `unsafe` (`15` de `16` crates com `#![forbid(unsafe_code)]`).

---

## M10 — Animações CSS `@keyframes`, Sombras, `URL`/`history` e `MutationObserver` (`v0.10.0`)

**Status:** Entregue (`0.10.0`)

### Escopo Entregue

- **CSS `@keyframes` e `animation` no Relógio Virtual (`lumen-css`, `lumen-layout`, `lumen-limits`, `lumen-engine`):** adicionada leitura de at-rules `@keyframes` e declarações `animation` (`animation-name`, `animation-duration`, `animation-iteration-count`, `animation-direction`) avaliadas deterministicamente ao longo do relógio virtual (`tick_timers` / `drive_window`) sobre `opacity`, `width`, `height`, `background-color`, `color`, `transform` 2D, `box-shadow` e `text-shadow`, limitadas por `max_keyframes_rules` (`64` padrão / `8` estrito), `max_keyframes_stops` (`16` / `4`) e `max_active_animations` (`128` / `16`).
- **Sombras Visuais (`lumen-css`, `lumen-layout`, `lumen-display`, `lumen-raster-cpu`, `lumen-limits`):** adicionados parsing, emissão em layout, primitivas na `DisplayList` e rasterização determinística em CPU para `box-shadow` (com spread e blur) e `text-shadow` (com blur), com raio de desfoque limitado por `max_shadow_blur_px` (`64` px / `16` px).
- **Construtores `new`, `URL`/`history` e `MutationObserver` Limitado (`lumen-script`, `lumen-dom`, `lumen-engine`, `lumen-limits`, `lumen-error`):** adicionados sintaxe de construtor `new` em JavaScript, `URL` e `URLSearchParams`, `window` (`innerWidth`, `innerHeight`, `location`, `history` com `pushState`/`replaceState`/`back`/`forward` impondo proteção de mesma origem via `HISTORY_ORIGIN_DENIED` e validação de URL via `INVALID_URL` em `Subsystem::Script`) e entrega limitada de microtarefas do `MutationObserver` (`observe`, `disconnect`, `takeRecords`) sob os tetos `max_mutation_observers` (`32` / `8`) e `max_mutation_records` (`256` / `32`).
- **Expansão WPT e Cobertura Adversarial:** adicionada a área `animations-shadows-dom` (`css/animations-shadows-dom`), elevando a conformidade total WPT para `50/50` casos em `10` áreas de especificação, além do Reftest 22 e do 14º teste de fuzz smoke.

### Critérios de Aceitação e Garantias

- **Contenção Estrita de Animações, Sombras, Origem e Observadores:** excesso de declarações `@keyframes` (`KEYFRAMES_RULES` / `KEYFRAMES_STOPS`), enxurradas de animações ativas (`ACTIVE_ANIMATIONS`), desfoques excessivos (`SHADOW_BLUR_PX`), estouros de observadores/registros (`MUTATION_OBSERVERS` / `MUTATION_RECORDS`), URLs inválidas (`INVALID_URL`) e mutações cross-origin em `history` (`HISTORY_ORIGIN_DENIED`) falham de modo controlado via `lumen-error` sem panics nem vazamento de estado entre origens.
- **Animações Determinísticas no Relógio Virtual, Microtarefas e Paridade WPT:** animações `@keyframes` em múltiplos quadros avançam identicamente sob `tick_timers` / `drive_window`, microtarefas do `MutationObserver` executam deterministicamente antes do layout e todos os `50/50` pares offline WPT coincidem pixel a pixel em `10` áreas com paridade nos workers.
- **Zero Dependências Adicionais e Fronteira `unsafe` Inalterada:** `0` novos crates externos em `Cargo.lock` e `0` novos blocos `unsafe` (`15` de `16` crates com `#![forbid(unsafe_code)]`).

---

## M11 — Interatividade Web Real: `<script src>` Externo, `fetch()` Real com CORS, `async`/`await`, `@font-face` e Pseudo-Seletores Dinâmicos (`v0.11.0`)

**Status:** Entregue (`0.11.0`)

### Escopo Entregue

- **`<script src="...">` Externo e `fetch()` Real Roteado por IPC (`lumen-dom`, `lumen-html`, `lumen-ipc`, `lumen-net`, `lumen-engine`, `lumen-script`, `lumen-limits`, `lumen-error`):**
  - Extraídos descritores externos `<script src="...">` em ordem de documento (`ScriptSource`, `Document::collect_script_sources`) junto aos blocos `<script>` embutidos, carregados pela fronteira host/rede (`lumen-net` ou origem local para documentos `file://`) e limitados por `max_external_scripts` (`32` padrão / `4` estrito), `max_script_bytes` e `max_subresources_per_document`.
  - Roteadas requisições `fetch()` reais `http://`/`https://` de `lumen-script` através de `OsIpcChannel` -> `lumen-net` (`FetchResolver`) sem jamais expor sockets a workers de conteúdo em sandbox, impondo validação fail-closed de Política de Mesma Origem (SOP) e CORS (`Access-Control-Allow-Origin`, `validate_cors_access`, registrando `CORS_ORIGIN_DENIED` em `ErrorTier::Medium` sob `Subsystem::Net`), além de `Headers` (`get`, `has`) e `Response.headers`, preservando `data:` e respostas offline registradas no host.
- **Execução Assíncrona Determinística e Tratamento de Erros (`lumen-script`, `lumen-limits`):**
  - Adicionada uma fila determinística limitada de microtarefas (`max_microtasks`: `512` padrão / `64` estrito) suportando `Promise.resolve`/`Promise.reject`/`new Promise`/`.then()`/`.catch()`/`.finally()`, funções e arrow functions `async`/`await`, construtor `Error` e controle de fluxo `try`/`catch`/`finally`/`throw` sob os tetos existentes de combustível (`max_script_steps`), recursão (`max_script_call_depth`) e heap (`max_script_heap_bytes`).
- **Web Fonts via `@font-face` (`lumen-css`, `lumen-font`, `lumen-layout`, `lumen-engine`, `lumen-limits`):**
  - Processadas regras `@font-face` (`font-family`, `src: url(...)`) em `lumen-css`, carregadas fontes TrueType/OpenType inline `data:font/ttf;base64,...`, `file://` locais e `http(s)://` remotas limitadas por `max_web_fonts` (`16` padrão / `2` estrito) e `max_font_bytes`, e vinculadas as fontes resolvidas em `FontRegistry` e `lumen-layout` com fallback seguro para a fonte embutida em caso de erro ou estouro de orçamento.
- **Pseudo-Classes e Pseudo-Elementos CSS Interativos (`lumen-css`, `lumen-layout`, `lumen-engine`):**
  - Suportadas pseudo-classes dinâmicas `:hover`, `:focus` e `:active` acionadas por hit-testing de ponteiro, estado pressionado (`MouseDown`/`MouseUp`) e foco de teclado em `NavigatorSession` / `lumen-layout`, além de caixas de conteúdo gerado `::before` e `::after` (`content`, `compute_pseudo_styles_with_state`) limitadas pelos tetos existentes `max_layout_boxes` e `max_string_bytes`.
- **Expansão WPT e Cobertura Adversarial:**
  - Adicionada a 11ª área offline da suíte WPT `live-web-interactivity` (`web/live-interactivity`), elevando a conformidade verificada para **`55/55`** casos em `11` áreas (`tests/wpt/dashboard.{json,md}`), além do **Reftest 23** (`reftest_23_live_web_interactivity`) e do **15º teste de fuzz smoke** (`fuzz_m11_async_microtasks_cors_font_face_and_pseudos_smoke`).

### Critérios de Aceitação e Garantias

- **Contenção Estrita de SOP/CORS, Microtarefas e Web Fonts:** chamadas `fetch()` cross-origin sem CORS válido (`CORS_ORIGIN_DENIED`), enxurradas de scripts externos (`EXTERNAL_SCRIPTS`), bombas de microtarefas (`MICROTASKS`) e payloads `@font-face` acima do limite ou malformados (`WEB_FONTS` / `FONT_BYTES`) falham de modo fail-closed via `lumen-error` sem panics, travamentos nem vazamento de credenciais ou estado entre origens.
- **Paridade no Worker em Sandbox:** workers de conteúdo em sandbox nunca abrem sockets de rede diretamente; scripts externos, payloads `@font-face` e chamadas `fetch()` reais atravessam `OsIpcChannel` de forma limpa e produzem saídas determinísticas idênticas ao pipeline em processo.
- **Paridade Pixel-Exact em WPT e Renderização Determinística:** todos os `55/55` pares offline WPT coincidem com `0` pixels divergentes, e microtarefas `async`/`await` drenam deterministicamente antes de layout e pintura.
- **Zero Dependências Adicionais e Fronteira `unsafe` Inalterada:** `0` novos crates externos em `Cargo.lock` e `0` novos blocos `unsafe` (`15` de `16` crates com `#![forbid(unsafe_code)]`), com validação completa via `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, documentação bilíngue (`docs/en/` + `docs/pt-BR/`) e `changelog/0.11.0/{en,pt-BR}.md`.

---

## M12 — HTTP Interativo, JS/DOM Moderno e CSS/Formulários Modernos (`v0.12.0`)

**Status:** Entregue (`0.12.0`)

### Escopo Entregue

- **Rede HTTP Interativa, Preflight CORS, `CookieJar` e `HttpCache` (`lumen-net`, `lumen-ipc`, `lumen-engine`, `lumen-script`, `lumen-limits`, `lumen-error`):**
  - Estendido `fetch()` para suportar métodos HTTP, cabeçalhos e corpos de requisição personalizados roteados via `HostToNet::FetchRequest` através de `OsIpcChannel` -> `lumen-net` (sem jamais expor sockets a workers em sandbox), além de cancelamento via `AbortController` / `AbortSignal` (`signal`, `abort()`).
  - Aplicada validação fail-closed de preflight CORS `OPTIONS` (`CORS_PREFLIGHT_DENIED`) e validação de cabeçalhos HTTP (`INVALID_HTTP_HEADER`) sob `Subsystem::Net` / `Subsystem::Script`.
  - Adicionados `CookieJar` em memória isolado por origem (persistido por sessão em `NavigatorSession` / `lumen-net`) e bindings `document.cookie` com isolamento estrito `HttpOnly` (inacessíveis a scripts) e sanitização zero-leak em logs (`sanitize_message`), limitados por `max_cookies_per_origin` (`64` padrão / `8` estrito) e `max_cookie_bytes` (`4.096` / `512`).
  - Adicionado `HttpCache` em memória limitado respeitando diretivas `Cache-Control` (`no-store`, `no-cache`, `max-age`) e revalidação condicional `ETag` / `If-None-Match` (`304 Not Modified`), limitado por `max_http_cache_entries` (`64` / `8`) e `max_http_cache_bytes` (`4 MiB` / `256 KiB`).
- **JavaScript Moderno e APIs DOM (`lumen-script`, `lumen-html`, `lumen-dom`):**
  - Adicionados declarações/expressões `class`, `extends`, `super` e `this`, comandos `switch`/`case`/`default`, desestruturação de arrays e objetos, sintaxe spread (`...`) e coleções `Map` e `Set` em `lumen-script` (adicionando `lumen-html` como dependência interna de workspace com `0` crates externos extras).
  - Adicionados leitura/escrita de `element.innerHTML` com parsing limitado de fragmentos via `lumen-html` e remoção automática de `<script>`, além dos construtores `Event` / `CustomEvent` e `dispatchEvent()` em nós do DOM.
- **Seletores CSS Modernos, Propriedades Visuais e Controles de Formulário (`lumen-css`, `lumen-html`, `lumen-dom`, `lumen-layout`, `lumen-engine`, `lumen-limits`):**
  - Adicionados seletores funcionais e estruturais `:not(...)`, `:is(...)` e `:nth-child(...)` limitados por `max_selector_nesting_depth` (`8` padrão / `4` estrito).
  - Adicionados parsing e rasterização de fundos `radial-gradient(...)` e dimensionamento `object-fit: fill | contain | cover` para elementos substituídos em `lumen-css` e `lumen-layout`.
  - Adicionados controles interativos `<select>` / `<option>` e grupos mutuamente exclusivos de `<input type="radio">` entre `lumen-html`, `lumen-dom`, `lumen-layout` e `lumen-engine`.
- **Expansão WPT e Cobertura Adversarial:**
  - Adicionada a 12ª área offline da suíte WPT `web/modern-apps` (`modern-apps`), elevando a conformidade verificada para **`60/60`** casos em `12` áreas (`tests/wpt/dashboard.{json,md}`), além do **Reftest 24** e do **16º teste de fuzz smoke**.

### Critérios de Aceitação e Garantias

- **Contenção Estrita de Cookies, Cache, Seletores e Preflight CORS:** enxurradas de cookies (`COOKIES_PER_ORIGIN` / `COOKIE_BYTES`), estouros de cache (`HTTP_CACHE_ENTRIES` / `HTTP_CACHE_BYTES`), seletores `:not()`/`:is()` profundamente aninhados (`SELECTOR_NESTING_DEPTH`), cabeçalhos HTTP inválidos (`INVALID_HTTP_HEADER`) e preflights CORS bloqueados (`CORS_PREFLIGHT_DENIED`) falham de modo fail-closed via `lumen-error` sem panics, travamentos nem vazamento de cookies `HttpOnly` ou credenciais.
- **Isolamento de Worker em Sandbox e por Origem:** workers em sandbox continuam isolados de sockets brutos (`HostToNet::FetchRequest` executa atrás da fronteira host/rede), `CookieJar` particiona o estado estritamente por origem e `innerHTML` remove tags `<script>` deterministicamente.
- **Paridade Pixel-Exact em WPT e Renderização Determinística:** todos os `60/60` pares offline WPT coincidem com `0` pixels divergentes em `12` áreas (`tests/wpt/dashboard.{json,md}`).
- **Zero Dependências Adicionais e Fronteira `unsafe` Inalterada:** `0` novos crates externos em `Cargo.lock` (`lumen-script` usa apenas o crate interno `lumen-html`; `15` de `16` crates mantêm `0` dependências externas) e `0` novos blocos `unsafe` (`15` de `16` crates com `#![forbid(unsafe_code)]`).
