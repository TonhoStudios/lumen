# Roadmap e Marcos do Lumen (M1–M5)

O Lumen avança por cinco marcos com escopo rigoroso. Todo marco preserva os invariantes centrais (`#![forbid(unsafe_code)]` em todos os crates de conteúdo, `ResourceLimits` explícitos, log em quatro níveis com `lumen-error`, separação CPU -> GPU / Host via `DisplayList` e suporte duplo a Windows e Linux).

---

## Matriz Geral

| Marco | Status | Foco | Modo IPC | Pintura e Apresentação | Metas Mensuráveis |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **M1** (`0.1.0`) | **Entregue** | Núcleo Estático e Pipeline CPU | `InProcessChannel` | `lumen-raster-cpu` | `0` deps externas, `0` unsafe, `0` panics, `lumen-cli` `< 2 MB`, RSS `< 32 MiB`, primeira pintura `< 15 ms` |
| **M2** (`0.2.0`) | **Entregue** | Janela Nativa, Imagens, Rolagem e Links Locais | `InProcessChannel` | `lumen-raster-cpu` + `lumen-window` | `0` deps externas (apenas `std`), `13/14` crates `#![forbid(unsafe_code)]`, `unsafe` Win32 auditado em `UNSAFE_AUDIT.md`, X11 seguro sobre `UnixStream`, decodificação PNG/JPEG |
| **M3** | Planejado | Rede, TLS e Carregamento de Recursos | `InProcessChannel` | CPU + futuro `PaintBackend` GPU | TLS auditado, `0` credenciais vazadas em logs, limites aplicados antes da decodificação |
| **M4** | Planejado | Layout Rico, Formulários e Interação | `InProcessChannel` | CPU + futuro `PaintBackend` GPU | `0` panics em fuzzing de layout/hit-test, entrada-até-pintura `< 16 ms`, reflow limitado |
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

## M3 — Rede, TLS Auditado e Carregamento de Recursos

**Status:** Planejado

### Escopo

- Transporte HTTP/HTTPS e carregador de recursos no lado privilegiado do host.
- Adoção de criptografia TLS auditada, avaliada e registrada em [`DEPENDENCIES.md`](../../../DEPENDENCIES.md) quando incorporada, com validação estrita de certificados habilitada por padrão.
- Limites de bytes em streaming e descompressão aplicados via `lumen-limits` antes da ingestão pelo conteúdo.
- Pipeline de carregamento de subrecursos (folhas de estilos externas, fontes web e imagens decodificadas limitadas por tetos de framebuffer/pixels).

### Critérios de Aceitação e Metas

- **Higiene de Credenciais:** `0` vazamentos de tokens, cookies, cabeçalhos de autorização ou credenciais em URLs em qualquer nível de log de `lumen-error`.
- **Orçamento Pré-Parsing:** payloads de rede acima do limite ou malformados rejeitados na fronteira de stream antes de alocar DOM/CSS/fontes/imagens.
- **TLS Fail-Closed:** certificados não confiáveis ou inválidos rejeitados e registrados em `ErrorTier::High`.

---

## M4 — Layout Rico, Formulários, Acessibilidade e Interação

**Status:** Planejado

### Escopo

- Expansão de cobertura de layout: CSS Grid, elementos posicionados (`relative`, `absolute`, `fixed`, `sticky`), tabelas e contêineres com rolagem (`overflow`).
- Hit testing determinístico e gerenciamento de foco sobre as caixas em arena.
- Eventos interativos tipados (ponteiro, teclado, rolagem, foco) trafegando por `lumen-ipc`.
- Controles básicos de formulário e ganchos de exportação para árvore de acessibilidade no Windows e Linux.

### Critérios de Aceitação e Metas

- **Estabilidade:** `0` panics e `0` laços de reflow ilimitados (aplicação de `BudgetCounter` sobre `max_layout_steps`).
- **Responsividade:** latência de entrada até `DisplayList` atualizada `< 16 ms` em documentos interativos de referência.

---

## M5 — Isolamento Multi-Processo (`OsIpcChannel`) e Sandbox do SO

**Status:** Planejado

### Escopo

- Substituir `InProcessChannel` por `OsIpcChannel` apoiado em pipes, sockets ou memória compartilhada nativos do SO entre o processo privilegiado host/GPU e processos trabalhadores de conteúdo isolados.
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
