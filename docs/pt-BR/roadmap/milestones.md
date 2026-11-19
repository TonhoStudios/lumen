# Roadmap e Marcos do Lumen (M1–M5)

O Lumen avança por cinco marcos com escopo rigoroso. Todo marco preserva os invariantes centrais (`#![forbid(unsafe_code)]` em todos os crates de conteúdo, `ResourceLimits` explícitos, log em quatro níveis com `lumen-error`, separação CPU -> GPU / Host via `DisplayList` e suporte duplo a Windows e Linux).

---

## Matriz Geral

| Marco | Status | Foco | Modo IPC | Pintura e Apresentação | Metas Mensuráveis |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **M1** (`0.1.0`) | **Entregue** | Núcleo Estático e Pipeline CPU | `InProcessChannel` | `lumen-raster-cpu` | `0` deps externas, `0` unsafe, `0` panics, `lumen-cli` `< 2 MB`, RSS `< 32 MiB`, primeira pintura `< 15 ms` |
| **M2** (`0.2.0`) | **Entregue** | Janela Nativa, Imagens, Rolagem e Links Locais | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` | `0` deps externas (apenas `std`), `13/14` crates `#![forbid(unsafe_code)]`, `unsafe` Win32 auditado em `UNSAFE_AUDIT.md`, X11 seguro sobre `UnixStream`, decodificação PNG/JPEG |
| **M3** (`0.3.0`) | **Entregue** | Rede, TLS Auditado (`rustls`) e Carregamento de Recursos | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` | `rustls` + `webpki-roots` isolados em `lumen-net`, `14/15` crates `#![forbid(unsafe_code)]`, `14/15` crates com `0` deps externas, `lumen-cli` `< 8 MB`, `0` credenciais vazadas, limites pré-parsing na rede/stream |
| **M4** (`0.4.0`) | **Entregue** | Layout Rico, Formulários, Acessibilidade e Medição Automatizada WPT | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` (pronto para `PaintBackend` GPU) | `0` deps externas extras (`14/15` crates com `0` deps), `14/15` crates `#![forbid(unsafe_code)]`, `0` panics em fuzzing de layout/hit-test/formulários, tetos para Grid/a11y/formulários, medição WPT automatizada (`lumen-cli wpt`, `tests/wpt/dashboard.{json,md}`) |
| **M5** | Planejado | Isolamento Multi-Processo e Sandbox do SO | `OsIpcChannel` | Backend/GPU Isolado no Host | Zero privilégios ambientais em workers de conteúdo, recuperação de queda sem abortar o host, RSS/aba `< 48 MiB` |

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

## M5 — Isolamento Multi-Processo (`OsIpcChannel`) e Sandbox do SO

**Status:** Planejado

### Escopo

- Substituir `InProcessChannel` por `OsIpcChannel` apoiado em pipes, sockets ou memória compartilhada nativos do SO entre o processo privilegiado host/GPU, processos trabalhadores de conteúdo isolados e o processo dedicado de rede.
- Sandboxing em nível de sistema operacional no **Linux** e no **Windows**, removendo acesso a sistema de arquivos, rede e handles diretos de GPU/janela dos workers de conteúdo.
- Supervisão de processos e recuperação de falhas: quedas de workers de conteúdo registram diagnósticos `ErrorTier::Critical` / `ErrorTier::High` e são recuperadas com limpeza sem derrubar a janela do host.

### Critérios de Aceitação e Metas

- **Separação de Privilégios:** processos de conteúdo executam com zero acesso ambiental a sistema de arquivos, rede ou dispositivos de GPU.
- **Robustez de IPC:** `0` panics ou picos de memória no host sob fluxos de fuzzing malformados/superdimensionados em `OsIpcChannel` (`max_ipc_frame_bytes` aplicado).
- **Contenção de Falhas:** encerramento abrupto simulado de worker de conteúdo é contido e recuperado sem encerramento do host.
- **Eficiência de Recursos:** inicialização de worker em sandbox `< 20 ms`; RSS base por processo de conteúdo `< 48 MiB`.

---

## Pós-M5 — Camada de Scripting Isolada (Avaliação Futura)

- Somente após o isolamento multi-processo e o sandboxing de SO do **M5** estarem verificados o Lumen avaliará adicionar uma camada opcional de scripting.
- Qualquer subsistema futuro de scripting executará dentro de uma fronteira dedicada em sandbox, com orçamentos estritos de tempo e memória via `lumen-limits` e mensagens tipadas de IPC/DOM, mantendo o pipeline central de renderização seguro e determinístico.
