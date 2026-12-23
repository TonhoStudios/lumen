# Crates do Workspace

O Lumen é um workspace Cargo de crates pequenas, cada uma com uma única responsabilidade. Para ver como elas se encaixam em tempo de execução, consulte a [visão geral da arquitetura](overview.md) e [IPC e isolamento de processos](ipc-and-processes.md).

## Fundação

| Crate | Responsabilidade |
| :--- | :--- |
| `lumen-limits` | Orçamentos de recursos (`ResourceLimits`, `LimitKind`, `BudgetCounter`) para cada etapa: parsing, CSS, scripts, imagens, fontes, layout, IPC, workers em sandbox e rede. Inclui o preset maior `ResourceLimits::browsing()` para páginas do mundo real e o `MemoryGate`, um orçamento de bytes compartilhado entre threads. |
| `lumen-error` | Log de erros em quatro níveis de severidade (`ErrorTier`), tags de `Subsystem`, sanitização de mensagens (`sanitize_message`), hook de panic e chave do sink de log em sandbox. |
| `lumen-url` | URLs como as páginas as veem: o parser, o serializador e os setters do URL Standard do WHATWG, compartilhados por `lumen-script` (`URL`, `location`, links) e `lumen-net`, e os nomes das políticas de referrer. Ele só entende URLs; quais podem ser carregadas é decidido em `lumen-net`. |
| `lumen-compress` | Descompressores limitados compartilhados por imagens, fontes e rede: Zlib/DEFLATE (RFC 1950/1951) e Brotli (RFC 7932). Falham de forma fechada diante de entrada malformada. |

## Pipeline de conteúdo

| Crate | Responsabilidade |
| :--- | :--- |
| `lumen-dom` | Árvore DOM em arena, internador de strings, auxiliares de travessia e mutação, estilos inline, bitmaps limitados de `<canvas>` e descritores de fontes de script/folha de estilo. |
| `lumen-html` | Tokenizador e construtor de árvore HTML5: `<style>`, `<link>`, `<script>`, `<canvas>`, `<svg>` inline, `<template>` e controles de formulário. |
| `lumen-css` | Tokenizador CSS, casador de seletores, cascata com propriedades customizadas e `var()`, funções matemáticas, `@media`, `@container`, `@font-face`, `@keyframes`, transições, transformações 2D, gradientes, sombras e o motor de estilo computado. |
| `lumen-script` | Interpretador JavaScript limitado (`#![forbid(unsafe_code)]`, sem dependências externas): classes, geradores, módulos ES, `Promise`/`async`/`await`, `Proxy`, expressões regulares (com as categorias gerais, propriedades binárias e scripts do Unicode Character Database para `\p{...}`), `Intl`, bindings de DOM e CSSOM, eventos, `MutationObserver`, Web Storage, `fetch`, timers, contagem de combustível, limites de profundidade e contabilidade de heap. |
| `lumen-font` | Leitor TrueType/OpenType (inclusive tabelas de emoji colorido), registro de fontes web e rasterizador analítico de glifos. |
| `lumen-image` | Decodificadores PNG, JPEG (baseline e progressivo), GIF, WebP e AVIF. Limita a memória que decodificações simultâneas ocupam juntas. |
| `lumen-av1` | Fronteira em volta do decodificador AV1 externo (`heifer-av1-dec`) que o `lumen-image` usa nas imagens AVIF: uma imagem estática por chamada, conferida com um limite de pixels antes de decodificar. |
| `lumen-layout` | Layout de bloco, inline, flexbox, grid, tabelas, posicionado e com float, rolagem de overflow, pseudo-elementos, imagens, canvas, SVG inline, sombras, transformações, gradientes, controles de formulário, hit testing e árvore de acessibilidade. Emite uma `DisplayList`. |
| `lumen-display` | A `DisplayList` plana e serializável e o contrato `PaintBackend` entre conteúdo e host. |
| `lumen-raster-cpu` | Rasterizador RGBA8 em CPU determinístico, `TileCompositor` de regiões sujas e codificador PNG. |

## Rede, isolamento e host

| Crate | Responsabilidade |
| :--- | :--- |
| `lumen-net` | Cliente HTTP/1.1 limitado com TLS fail-closed (`rustls` + `webpki-roots`), decodificação de conteúdo, redirecionamentos, o `Referer` de cada pedido e redirecionamento, validação de mesma origem e CORS com preflight, jar de cookies e cache HTTP isolados por origem. |
| `lumen-ipc` | Protocolo `LIPC` tipado entre host, conteúdo e rede, enquadramento de stream com cabeçalho primeiro e os transportes `OsIpcChannel` / `InProcessChannel`. |
| `lumen-window` | Backend de janela nativa: Win32 (FFI auditado, veja [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md)), X11 sobre `UnixStream` e uma `HeadlessWindow`. Emite eventos de redimensionamento, rolagem, ponteiro, teclado, entrada de texto e foco. Também informa a memória do dispositivo (`physical_memory_bytes`), que dimensiona o heap de scripts do perfil de navegação. |
| `lumen-engine` | API de incorporação de alto nível: orquestra os pipelines de IPC, o isolamento de processos do `SandboxSupervisor` com recuperação de falhas, sessões de navegação, execução de scripts, `fetch()` ao vivo, fontes web, animações, carregamento de subrecursos, snapshots de acessibilidade e avaliação WPT. |
| [`lumen-webview`](webview.md) | API Rust experimental para HTML autocontido, entrada e renderização em janela ou fora da tela. |
| `lumen-cli` | Front end de linha de comando: `render`, `open`, `bench`, `wpt` e o `worker` em sandbox. |
| `lumen-runtime`, `lumen-content` | Runtime e executável de conteúdo dedicado. |
| `lumen-alloc` | Alocador de processo dos executáveis (`lumen-cli`, `lumen-runtime`, `lumen-content`): direciona as alocações para o mimalloc. Bibliotecas nunca dependem dele. |
| `lumen-runtime-client`, `lumen-ffi` | Cliente do processo e ABI C vinculada à thread. |
| `lumen-updater` | Verificação, instalação e reversão de atualizações assinadas offline. |
