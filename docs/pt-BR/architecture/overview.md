# Visão Geral da Arquitetura do Lumen

O Lumen é estruturado como um motor de renderização web modular e seguro por construção, escrito em Rust (`Edition 2021`, `Apache-2.0`). Quinze dos dezesseis crates do workspace aplicam `#![forbid(unsafe_code)]`; todos os `15` crates não ligados à rede declaram `0` dependências externas, enquanto **`lumen-net`** isola criptografia TLS auditada (`rustls` + `webpki-roots`, integralmente atribuída em [`DEPENDENCIES.md`](../../../DEPENDENCIES.md)) atrás da fronteira de rede. Todo código `unsafe` escrito pelo Lumen fica isolado estritamente no backend FFI Win32 de `lumen-window` e auditado em [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md) (enquanto o backend X11 no Linux executa em Rust 100% seguro sobre `UnixStream`). Todas as alocações passam pelos limites de `lumen-limits`, mantendo o processamento de conteúdo não confiável estritamente separado da renderização privilegiada no host e do transporte de rede.

---

## 1. Pipeline de Renderização Ponta a Ponta

```text
  URL HTTP / HTTPS  ──▶ [ lumen-net ] (HTTP/1.1 + rustls + isolamento de origem)
                             │  (bytes limitados de HTML, CSS e imagens)
                             ▼
  Bytes HTML   ──▶ [ lumen-html ]  ──▶ DOM em Arena (índices u32) ──┐
                    (<style>, <link>, controles de formulário)       ▼
  Bytes CSS    ──▶ [ lumen-css ]   ──▶ Cascata, Seletores e Estilo┐ │
                                                                   ▼ ▼
  Bytes Fonte  ──▶ [ lumen-font ]  ──▶ Métricas e Contornos ───────┼─┼─▶ [ lumen-layout ] ──▶ DisplayList
                                                                   ▲ │    (Block/Flex/Grid/Table/Positioned,
  Bytes Imagem ──▶ [ lumen-image ] ──▶ Buffers RGBA8 Decodificados ┘ │     z-index, formulários, build_accessibility_tree)
                                                                     │
                                  Fronteira CPU -> GPU / Host        │
                                  (DisplayList tipada e serializável)▼
                                                               PaintBackend
                                                            (lumen-raster-cpu)
                                                                     │
                                              ┌──────────────────────┴──────────────────────┐
                                              ▼                                             ▼
                                     PNG / Executor Reftest WPT                      [ lumen-window ]
                                      (lumen-cli render / wpt)               Win32 Nativo / X11 Seguro / HeadlessWindow
                                                                                     (lumen-cli open)
```

### Estágios do Pipeline

1. **Rede Limitada e Política de Origem (`lumen-net`):**
   - Executa HTTP/1.1 (suportando métodos, cabeçalhos e corpos personalizados) e TLS 1.2/1.3 fail-closed (`rustls` `0.23.46` com âncoras raiz CA da Mozilla via `webpki-roots` `1.0.11`) sob orquestração em Rust com `#![forbid(unsafe_code)]`.
   - Impõe limites de tamanho de URL (`max_url_bytes`), quantidade de linhas de cabeçalho (`max_http_headers`), total de bytes de cabeçalho (`max_http_header_bytes`), validação de cabeçalhos (`INVALID_HTTP_HEADER`), teto do corpo HTTP (`max_http_body_bytes`), profundidade de redirecionamento (`max_redirects`) e timeouts de conexão/leitura (`net_connect_timeout_ms`, `net_read_timeout_ms`) antes da ingestão pelo conteúdo.
   - Impõe verificações fail-closed de preflight CORS `OPTIONS` (`CORS_PREFLIGHT_DENIED`), mantém um `CookieJar` em memória isolado por origem (`max_cookies_per_origin`, `max_cookie_bytes`, isolamento `HttpOnly`) e retém entradas em memória no `HttpCache` (`max_http_cache_entries`, `max_http_cache_bytes`) respeitando `Cache-Control` e revalidação `ETag` / `304 Not Modified`.
   - Descomprime respostas `gzip` e `deflate` com teto estrito usando os utilitários DEFLATE em Rust puro de `lumen-image` (`inflate_zlib_bounded`, `inflate_raw_deflate_bounded`) limitados por `max_http_body_bytes`.
   - Impõe isolamento de origem e esquema: origens remotas `http://` e `https://` não podem carregar subrecursos nem navegar para URLs `file://`.
2. **Ingestão de HTML e Execução de Scripts (`lumen-html` -> `lumen-dom` -> `lumen-script`):**
   - Valida o tamanho em bytes da entrada contra `ResourceLimits::max_html_bytes`.
   - Tokeniza fluxos HTML5 e constrói uma árvore DOM plana em arena (`lumen-dom`), coletando blocos `<style>` embutidos, referências `<link rel="stylesheet" href="...">` (`StylesheetSource`), blocos `<script>` embutidos e `<script src="...">` externos (`ScriptSource`, limitado por `max_external_scripts`), superfícies `<canvas>`, subárvores inline `<svg>`, `<img>`, `<a href>`, `<table>` e controles de formulário (incluindo `<select>`/`<option>` e grupos mutuamente exclusivos de `<input type="radio">`).
   - Executa blocos `<script>` ordenados deterministicamente por meio de `lumen-script` (`#![forbid(unsafe_code)]`, `0` dependências externas, usando o crate interno `lumen-html` para parsing limitado de `innerHTML` com remoção de `<script>`) sob tetos de combustível (`max_script_steps`), bytes (`max_script_bytes`), microtarefas (`max_microtasks`), scripts externos (`max_external_scripts`), cookies (`max_cookies_per_origin`, `max_cookie_bytes`), recursão JSON (`max_json_depth`), operações canvas (`max_canvas_ops_per_frame`), armazenamento (`max_storage_entries`, `max_storage_bytes`), observadores de mutação (`max_mutation_observers`, `max_mutation_records`), timers (`max_pending_timers`), recursão (`max_script_call_depth`) e heap (`max_script_heap_bytes`) antes de drenar microtarefas de `Promise` e callbacks de `MutationObserver`, timers de `0 ms` e folhas pós-mutação (`collect_stylesheet_sources`). Expõe `class`/`extends`/`super`/`this`, `switch`, desestruturação, spread (`...`), `Map`, `Set`, construtor `new`, `try`/`catch`/`finally`/`throw`, `Error`, `Promise` (`resolve`, `reject`, `.then`, `.catch`, `.finally`), `async`/`await`, `Event` / `CustomEvent` + `dispatchEvent()`, `AbortController` / `AbortSignal`, `Headers`, `Response.headers`, `document.cookie`, `URL` e `URLSearchParams`, `window` (`innerWidth`, `innerHeight`, `location`, `history` restrito à mesma origem), `MutationObserver`, `<canvas>` 2D, `localStorage`/`sessionStorage` isolados por origem, `element.dataset`, travessia, `getBoundingClientRect()`, `Math`, `JSON.parse`/`JSON.stringify` e `fetch()` real via IPC com validação CORS (métodos/cabeçalhos/corpo personalizados, `validate_cors_access`, `CORS_ORIGIN_DENIED` e `CORS_PREFLIGHT_DENIED`), além de `data:` e respostas offline registradas.
   - Fora da sandbox de conteúdo, documentos com scripts de pelo menos 32 KiB executam o lote inicial em uma thread com pilha de 64 MiB. O documento compartilha a mesma máquina virtual entre scripts e mantém os limites de execução, profundidade de chamadas e memória.
   - A máquina virtual usa UTC para os campos de data locais e UTC. `setInterval` compartilha o limite de temporizadores pendentes com `setTimeout`. O relógio virtual agrupa intervalos perdidos e impõe um intervalo mínimo de 1 ms. O aplicativo avança o relógio por meio de `tick_timers`.
   - O perfil de navegação permite 256 KiB de `innerHTML` no total, respeitando o limite do documento. Cada nó de texto e atributo mantém o limite de 64 KiB. Os outros perfis usam `max_string_bytes` quando `max_inner_html_bytes` não está definido.
   - Modelos criados com `document.createElement` armazenam o conteúdo em um fragmento separado. A inserção de um fragmento move seus filhos. O registro resolve as promessas pendentes de `whenDefined` ao receber o construtor. A atualização automática de elementos personalizados e as chamadas de conexão continuam incompletas.
   - Temporizadores criados por outro temporizador com nível de aninhamento acima de cinco aguardam pelo menos 4 ms. Os limites de tarefas pendentes e de chamadas por avanço do relógio continuam ativos.
   - Antes de executar uma função, a máquina virtual coleta declarações `var` em seu fluxo de controle, excluindo funções internas. Erros de sintaxe de `JSON.parse` chegam aos tratadores do script. Os limites de recursos ainda interrompem a execução.
   - Elementos de mídia expõem um estado vazio. Sem decodificador, `canPlayType` retorna uma string vazia e `play` rejeita a promessa com `NotSupportedError`. Esses métodos não baixam nem decodificam fluxos de mídia.
   - As consultas em elementos partem do nó que recebeu a chamada, inclusive em árvores fora do documento. `matches()` verifica o próprio elemento e `closest()` percorre os ancestrais a partir dele. Ambos propagam erros de limite de seletores.
   - Objetos JavaScript comuns usam referências mantidas pelo contexto de execução. Atribuições e chamadas de função preservam a identidade do objeto, de modo que alterações por uma referência ficam visíveis onde o mesmo objeto é usado. O armazenamento dos objetos conta para o limite de heap dos scripts. Esse limite acompanha a memória que continua ocupada: sobrescrever uma variável, propriedade ou campo de objeto devolve a parte do valor antigo, e as variáveis locais de uma função devolvem a sua quando nenhum frame em execução ou closure consegue mais alcançá-las. Variáveis capturadas por uma closure continuam contadas enquanto a closure existir. O histórico de navegação mantém uma cópia independente do estado, sujeita aos limites de memória e profundidade. Closures mantêm ativas as variáveis do escopo léxico entre chamadas. Métodos de arrays atualizam a propriedade ou o índice já avaliado sem percorrer o caminho novamente. Elementos do DOM encontram métodos instalados em `Element.prototype`.
   - Strings (nomes de tags, chaves/valores de atributos e payloads de texto) são deduplicadas por um internador de strings limitado por `max_string_bytes`, enquanto `camel_to_kebab` preserva nomes `--*` literalmente.
3. **Estilização e Cascata (`lumen-css`):**
   - Valida tamanho da folha de estilos (`max_css_bytes`), quantidade de regras (`max_css_rules`), seletores por regra (`max_selectors_per_rule`), profundidade de aninhamento de seletores (`max_selector_nesting_depth` para `:not(...)` e `:is(...)`), declarações por regra (`max_declarations_per_rule`), regras `@keyframes` (`max_keyframes_rules`) e paradas (`max_keyframes_stops`), custom properties por elemento (`max_css_custom_properties`), profundidade de expansão `var()` (`max_css_var_depth`), aninhamento matemático CSS (`max_css_math_depth` para `calc()`/`min()`/`max()`/`clamp()`) e trilhas CSS Grid (`max_grid_tracks`).
   - Avalia queries responsivas `@media` (`MediaContext`) e seletores CSS expandidos (incluindo `:not(...)`, `:is(...)`, `:nth-child(...)`, `:active`, `:hover`, `:focus`, `::before`, `::after` e a regra UA `svg { display: inline-block; }`) sobre folhas `<style>` embutidas e `<link rel="stylesheet">` carregadas em ordem no documento, processa at-rules `@font-face` (`font-family`, `src: url(...)`, limitadas por `max_web_fonts`) e `@keyframes`, resolve variáveis `--*` + `var(--nome, fallback)`, `font-family`/`content` (`compute_pseudo_styles_with_state`), expressões matemáticas CSS, `linear-gradient(...)` e `radial-gradient(...)`, `object-fit: fill | contain | cover`, `transform` 2D, `box-shadow` / `text-shadow`, `animation` e `transition`, produzindo estilos computados para contêineres de bloco, inline, flex, grid, tabela, posicionados e com rolagem.
4. **Tipografia, Web Fonts e Extração de Glifos (`lumen-font`):**
   - Lê tabelas TrueType/OpenType com segurança em Rust puro (`#![forbid(unsafe_code)]`), sem aritmética de ponteiros nem conversões de memória bruta.
   - Gerencia web fonts nomeadas em `FontRegistry` (`normalize_font_family_key`) com fallback seguro para a fonte embutida, impondo tetos para quantidade de web fonts (`max_web_fonts`), tamanho da fonte (`max_font_bytes`), número de glifos (`max_font_glyphs`), contornos (`max_glyph_contours`), pontos (`max_glyph_points`) e profundidade de glifos compostos (`max_composite_glyph_depth`).
   - Fornece métricas para o layout e rasterização analítica de glifos para backends em CPU.
5. **Decodificação de Imagens e Descompressão Limitada (`lumen-image`):**
   - Decodifica fluxos PNG (incluindo DEFLATE Huffman fixo e dinâmico) e imagens JPEG baseline em Rust puro e seguro (`#![forbid(unsafe_code)]`, `0` dependências externas), além de expor primitivas limitadas de Zlib/DEFLATE reutilizadas por `lumen-net`.
   - Valida dimensões e orçamentos de bytes de pixels (`max_image_width`, `max_image_height`, `max_image_bytes`) por meio de `ResourceLimits::validate_image_dimensions` antes de alocar buffers RGBA, respeitando também `max_images_per_document`.
6. **Layout Rico, Formulários, Rolagem, Hit-Testing e Acessibilidade (`lumen-layout`):**
   - Calcula geometria de blocos, fluxo inline, flexbox, **CSS Grid** (`grid-template-columns`, `grid-template-rows`, trilhas `fr`/`px`/`%`/`auto` limitadas por `max_grid_tracks`), **`<table>` (`table`, `table-row`, `table-cell`)**, **elementos posicionados (`relative`, `absolute`, `fixed`, `sticky`) com ordenação por `z-index`**, caixas sintéticas `::before` e `::after`, medição e rasterização de glifos de web fonts em `FontRegistry`, contêineres com rolagem `overflow` (`scroll`/`auto`), elementos substituídos `<img>` e `<canvas>` intrínseco (incluindo `object-fit: fill | contain | cover`), dimensionamento intrínseco e rasterização vetorial limitada de `<svg>` inline (`fill`, `stroke`, `stroke-width`, `opacity`, `viewBox`, `<path d="M L H V Z">` protegidos por `max_svg_elements` e `max_svg_path_segments`), `box-shadow` (spread/blur) e `text-shadow` (blur) limitados por `max_shadow_blur_px`, geometria CSS 2D `transform` (`translate*`, `scale*`) e estados interpolados de `transition` / `animation` `@keyframes`, imagens de fundo `linear-gradient()` e `radial-gradient()` e **controles nativos de formulário** (incluindo dropdowns `<select>`/`<option>`, grupos mutuamente exclusivos de `<input type="radio">` e valores de texto limitados por `max_form_text_bytes`), registrando os retângulos de layout para `Document::layout_rect_or_estimate` / `getBoundingClientRect()`.
   - Aplica deslocamentos `ViewportScroll` e executa hit-testing determinístico e navegação de foco sobre caixas de links `<a href>` e controles interativos de formulário.
   - Exporta uma **árvore semântica de acessibilidade (`build_accessibility_tree`)** limitada por `max_accessibility_nodes` para inspeção no host/plataforma sem código `unsafe` específico de plataforma dentro do layout.
   - Limita a geração de caixas (`max_layout_boxes`) e os passos iterativos de layout (`max_layout_steps`) para impedir reflow exponencial ou estouro de pilha em documentos patológicos.
   - Emite uma `DisplayList` plana e resolvida (`lumen-display`).
7. **Display List e Contrato de Backend (`lumen-display` -> `PaintBackend`):**
   - `DisplayList` é uma sequência autocontida e serializável de comandos de desenho (retângulos sólidos, bordas, primitivas de `box-shadow`/`text-shadow`, recortes arredondados, camadas de opacidade, glifos posicionados e bitmaps `DrawImage`), limitada por `max_display_items` e `max_positioned_glyphs`.
   - `PaintBackend` define a interface estreita implementada pelos renderizadores.
8. **Rasterização, Composição por Tiles e Apresentação em Janela no Host (`lumen-raster-cpu`, `lumen-window`):**
   - `lumen-raster-cpu` fornece um rasterizador CPU 2D RGBA8 determinístico (`CpuRasterizer` com blur de sombra limitado por `max_shadow_blur_px`), o compositor com cache de regiões sujas **`TileCompositor`** (`64x64`, implementando `PaintBackend` sob `max_compositor_tiles`) e um codificador PNG em Rust puro.
   - Valida largura, altura e tamanho total em bytes do framebuffer (`width * height * 4`) via `ResourceLimits::validate_framebuffer_dimensions`, além das profundidades das pilhas de recorte (`max_clip_stack_depth`) e opacidade (`max_opacity_stack_depth`).
   - `lumen-window` apresenta framebuffers RGBA8 renderizados na superfície do host via FFI Win32 no **Windows** (auditado em [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md)), cliente X11 em Rust 100% seguro sobre `UnixStream` no **Linux**, ou `HeadlessWindow` determinístico em testes/CI, retornando eventos de redimensionamento, rolagem, ponteiro, teclado (`KeyDown` incluindo `Tab`, `Enter`, `Space`), `TextInput` e `FocusChanged` para o loop do host.
9. **Orquestração, Isolamento em Processos e Ferramentas (`lumen-ipc`, `lumen-engine`, `lumen-cli`):**
   - `lumen-ipc` define mensagens tipadas `LIPC` (`HostToContent` incluindo `KeyInput`, `TextInput`, `FocusNode`, `PingSandbox`, `SimulateCrash`; `ContentToHost` incluindo `SandboxStatus`; `HostToNet` incluindo `FetchRequest`; `NetToHost`), validação antecipada de cabeçalho (`read_lipc_frame`, `write_lipc_frame`) e os transportes `OsIpcChannel` (`UnixStream::pair` / `TcpStream` em loopback) e `InProcessChannel`.
   - `lumen-engine` (`#![forbid(unsafe_code)]`) orquestra carregamento de documentos via `OsIpcChannel`, sandboxing em múltiplos processos e recuperação automática de falhas de workers (`sandbox::SandboxSupervisor`, `SandboxPolicy`, `enter_content_sandbox`, portões fail-closed de sistema de arquivos/rede/GPU), `TileCompositor` persistente, execução ordenada de `<script src>`, `fetch()` real com validação CORS (métodos/cabeçalhos/corpo personalizados, `AbortController`/`AbortSignal` e preflight CORS `OPTIONS`) via `OsIpcChannel` (`HostToNet::FetchRequest`), `CookieJar` isolado por origem (`document.cookie` com isolamento `HttpOnly`) e `HttpCache` em memória limitado (`Cache-Control`, `ETag`/`304`), web fonts `@font-face` (`data:`, `file://`, `http(s)://`), atualizações interativas de `:hover`/`:active`/`:focus` e `::before`/`::after`, interpolação determinística de `transition` (`max_active_transitions`) e `animation` `@keyframes` (`max_active_animations`) por relógio virtual + ticks de `16 ms` (`tick_timers` / `drive_window`), `localStorage`/`sessionStorage` em memória isolados por origem e `window.history` de mesma origem persistidos em `NavigatorSession` (sem acesso direto a disco pelos workers em sandbox), reavaliação responsiva de `@media`, resolução de subrecursos `<link rel="stylesheet">` e `<img>` locais e remotos (limitada por `max_subresources_per_document`), `ViewportScroll`, hit-testing de links, formulários/foco (incluindo `<select>`/`<option>` e `<input type="radio">`), sincronização da geometria de layout para `getBoundingClientRect()`, exportação de acessibilidade (`build_accessibility_tree`), comparação WPT (`60/60` em `12` áreas incluindo `web/modern-apps`) e histórico limitado (`max_history_entries`) sem depender de detalhes internos ou handles de janela do SO.
   - `lumen-cli` expõe renderização headless para PNG (`render <input.html|url> <output.png>`), benchmarks reproduzíveis (`bench`), janela nativa interativa (`open <input.html|url>`), o executor automatizado WPT (`wpt`) gerando `tests/wpt/dashboard.json` e `tests/wpt/dashboard.md`, e o modo trabalhador isolado (`worker`).

---

## 2. Modelo de Dados em Arena (Índices `u32`)

Em vez de árvores baseadas em ponteiros com contagem de referências (`Rc`/`Arc`) que fragmentam memória e arriscam destruição recursiva profunda:

- **Armazenamento Contíguo:** Nós DOM, caixas de layout e comandos de exibição residem em arenas planas apoiadas em `Vec`, indexadas por identificadores compactos `u32`.
- **Destruição Determinística:** Descartar uma arena libera um buffer contíguo em operações $O(1)$ do alocador, sem travessia recursiva na pilha.
- **Localidade de Cache e Serializabilidade:** Índices `u32` mantêm os cabeçalhos dos nós compactos, melhoram o uso de cache da CPU durante cascata e layout e atravessam fronteiras de serialização/IPC de forma direta.
- **Capacidade Limitada:** Todos os índices e comprimentos são verificados contra os tetos de `lumen-limits` antes da alocação.

---

## 3. Separação Estrita CPU -> GPU / Host e Rede

Um invariante fundamental do Lumen é a **separação estrita entre Conteúdo Não Confiável, Transporte de Rede e Apresentação no Host** ancorada em `lumen-display`, `lumen-ipc` e `lumen-net`:

| Camada | Conhecimento Permitido | Conhecimento Proibido |
| :--- | :--- | :--- |
| **Núcleo de Conteúdo** (`lumen-dom`, `lumen-html`, `lumen-script`, `lumen-css`, `lumen-font`, `lumen-image`, `lumen-layout`) | Bytes, handles `u32` em arena, `ResourceLimits`, scripts AST limitados, listeners de eventos, buffers RGBA decodificados, `ViewportScroll`, estado de formulários/foco, snapshots de `build_accessibility_tree`, comandos de `DisplayList` | Sockets, estado TLS, APIs de GPU, handles de janela do SO, contextos de driver, FFI de plataforma |
| **Fronteira de Rede** (`lumen-net`) | Políticas de URL/origem, enquadramento HTTP/1.1, verificação TLS `rustls` + `webpki-roots`, orçamentos de rede de `ResourceLimits` | Árvores DOM mutáveis, estado de cascata CSS, APIs de GPU, handles de janela do SO |
| **Contrato de Fronteira e Orquestração Segura** (`lumen-display`, `lumen-ipc`, `lumen-engine`) | `DisplayList` plana, trait `PaintBackend`, quadros IPC limitados (`HostToContent` / `ContentToHost` / `HostToNet` / `NetToHost`), histórico de navegação, snapshots de acessibilidade, resultados de comparação WPT | Ponteiros DOM brutos, handles de janela do SO, FFI direto de gráfico/janela |
| **Backend / Apresentação no Host** (`lumen-raster-cpu`, `lumen-window`, futuro `PaintBackend` GPU) | Pixels de framebuffer implementando `PaintBackend`, superfícies Win32/X11, `HeadlessWindow`, eventos de entrada/foco do SO (`KeyDown`, `TextInput`, `FocusChanged`) | Estado de parsing HTML/CSS, decodificação de imagem, chaves TLS, árvores DOM mutáveis |

Por que essa separação importa:

- **Segurança e Contenção de `unsafe`:** Conteúdo web não confiável (`lumen-html`, `lumen-dom`, `lumen-script`, `lumen-css`, `lumen-font`, `lumen-image`, `lumen-layout`) nunca acessa sockets, criptografia TLS (`ring`), drivers gráficos ou primitivas de janelas do SO; todo código `unsafe` escrito no Lumen fica confinado exclusivamente ao backend Win32 de `lumen-window`, enquanto `ring` permanece isolado atrás de `lumen-net`.
- **Determinismo e Testabilidade:** Toda alteração de layout, scripting, formulários, acessibilidade ou composição de imagem pode ser verificada inspecionando a `DisplayList` serializada, executando `lumen-raster-cpu`, dirigindo `HeadlessWindow` ou executando `lumen-cli wpt` sobre `tests/wpt/` em CI headless, sem depender de driver GPU, servidor gráfico ou acesso externo à internet.
- **Evolução Contínua para GPU Futura:** Adicionar um `PaintBackend` acelerado por GPU exigirá apenas implementar `PaintBackend` na fronteira host/GPU, mantendo `lumen-html`, `lumen-script`, `lumen-css`, `lumen-image`, `lumen-layout`, `lumen-display`, `lumen-net` e `lumen-engine` intactos.

---

## 4. Crates Transversais de Infraestrutura

- **`lumen-limits`:** Fonte única de verdade para `ResourceLimits`, `LimitKind`, `LimitViolation` e `BudgetCounter`. Cada crate recebe os limites explicitamente em vez de embutir constantes mágicas.
- **`lumen-error`:** Centraliza o modelo de erro em quatro níveis (`Critical`, `High`, `Medium`, `Low`), identificadores `Subsystem` (incluindo `Image`, `Window`, `Net` e `Script`), sanitização de segredos (`sanitize_message`), instalação de panic hook (`install_panic_hook`) e persistência JSONL (`ErrorLogger`).
