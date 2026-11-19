# Roadmap e Marcos do Lumen (M1–M5)

O Lumen avança por cinco marcos com escopo rigoroso. Todo marco preserva os invariantes centrais (`#![forbid(unsafe_code)]` nos crates de núcleo, `ResourceLimits` explícitos, log em quatro níveis com `lumen-error`, separação CPU -> GPU via `DisplayList` e suporte duplo a Windows e Linux).

---

## Matriz Geral

| Marco | Foco | Modo IPC | Backend de Pintura | Metas Mensuráveis |
| :--- | :--- | :--- | :--- | :--- |
| **M1** (`0.1.0`) | Núcleo Estático e Pipeline CPU | `InProcessChannel` | `lumen-raster-cpu` | `0` deps externas, `0` unsafe, `0` panics, `lumen-cli` `< 2 MB`, RSS `< 32 MiB`, primeira pintura `< 15 ms` |
| **M2** | Janela Nativa e Backend GPU | `InProcessChannel` | `PaintBackend` GPU | `0` unsafe no núcleo, `60+` FPS (`< 16,6 ms`/quadro), primeira pintura `< 30 ms`, RSS `< 64 MiB` |
| **M3** | Rede, TLS e Carregamento de Recursos | `InProcessChannel` | `PaintBackend` CPU + GPU | TLS auditado, `0` credenciais vazadas em logs, limites aplicados antes da decodificação |
| **M4** | Layout Rico, Formulários e Interação | `InProcessChannel` | `PaintBackend` CPU + GPU | `0` panics em fuzzing de layout/hit-test, entrada-até-pintura `< 16 ms`, reflow limitado |
| **M5** | Isolamento Multi-Processo e Sandbox do SO | `OsIpcChannel` | GPU Isolada no Host | Zero privilégios ambientais em workers de conteúdo, recuperação de queda sem abortar o host, RSS/aba `< 48 MiB` |

---

## M1 — Núcleo Estático e Pipeline CPU Determinístico (`v0.1.0`)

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

## M2 — Janela Nativa e `PaintBackend` em GPU

### Escopo

- Implementar um `PaintBackend` acelerado por hardware em um crate dedicado na fronteira host/GPU consumindo exatamente o mesmo contrato `DisplayList` de `lumen-display`.
- Criação de superfície nativa de janela e integração de loop de eventos para **Windows** e **Linux**.
- Diff incremental de display list / regiões sujas e cache de glifos/superfícies.
- Quaisquer bindings mínimos de janela do SO ou driver de GPU necessários na fronteira do host são avaliados estritamente conforme [`DEPENDENCIES.md`](../../../DEPENDENCIES.md) e isolados fora dos crates de conteúdo.

### Critérios de Aceitação e Metas

- **Pureza do Núcleo:** `0` `unsafe` em todos os crates de processamento de conteúdo (`lumen-dom`, `lumen-html`, `lumen-css`, `lumen-font`, `lumen-layout`, `lumen-display`, `lumen-limits`, `lumen-error`).
- **Ritmo de Quadros:** sustentação `>= 60 FPS` (orçamento `< 16,6 ms` por quadro) em layouts estáticos com rolagem de referência.
- **Primeira Pintura e Memória:** `< 30 ms` incluindo inicialização de superfície + primeira pintura; RSS de pico no host `< 64 MiB`.

---

## M3 — Rede, TLS Auditado e Carregamento de Recursos

### Escopo

- Transporte HTTP/HTTPS e carregador de recursos no lado privilegiado do host.
- Adoção de criptografia TLS auditada, avaliada e registrada em [`DEPENDENCIES.md`](../../../DEPENDENCIES.md) quando incorporada, com validação estrita de certificados habilitada por padrão.
- Limites de bytes em streaming e descompressão aplicados via `lumen-limits` antes da ingestão pelo conteúdo.
- Pipeline de carregamento de subrecursos (folhas de estilos externas, fontes web e imagens decodificadas limitadas por tetos de framebuffer/pixels).

### Critérios de Aceitação e Metas

- **Higiene de Credenciais:** `0` vazamentos de tokens, cookies, cabeçalhos de autorização ou credenciais em URLs em qualquer nível de log de `lumen-error`.
- **Orçamento Pré-Parsing:** payloads de rede acima do limite ou malformados rejeitados na fronteira de stream antes de alocar DOM/CSS/fontes.
- **TLS Fail-Closed:** certificados não confiáveis ou inválidos rejeitados e registrados em `ErrorTier::High`.

---

## M4 — Layout Rico, Formulários, Acessibilidade e Interação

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
