# Modelo de Segurança: Limites de Recursos e Log de Erros em Quatro Níveis

O Lumen trata todas as entradas de documentos, folhas de estilos, scripts, fontes, imagens, respostas de rede e quadros entre processos como não confiáveis. A segurança apoia-se em três pilares integrados: segurança de memória com `unsafe` estritamente isolado na fronteira do SO (`15` de `16` crates com `#![forbid(unsafe_code)]`, auditado em [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md)), orçamentos explícitos de recursos (`lumen-limits`) e persistência sanitizada de erros em quatro níveis (`lumen-error`).

---

## 1. Política de Isolamento de `unsafe` e `UNSAFE_AUDIT.md`

- `[workspace.lints.rust]` define `unsafe_code = "forbid"` em `Cargo.toml`.
- **`15` dos `16` crates do workspace** aplicam `#![forbid(unsafe_code)]` na raiz do crate: `lumen-limits`, `lumen-error`, `lumen-dom`, `lumen-html`, `lumen-css`, `lumen-script`, `lumen-font`, `lumen-image`, `lumen-layout`, `lumen-display`, `lumen-raster-cpu`, `lumen-ipc`, `lumen-net`, `lumen-engine` e `lumen-cli`.
- Leitura de tabelas binárias (`lumen-font`), decodificação de imagens (`lumen-image`), tokenização HTML/CSS (`lumen-html`, `lumen-css`), avaliação limitada de scripts (`lumen-script`), indexação em arena (`lumen-dom`), rasterização (`lumen-raster-cpu`), enquadramento HTTP/1.1 e política de URL/origem (`lumen-net`) e enquadramento IPC (`lumen-ipc`) utilizam exclusivamente slices seguros verificados em limites e aritmética checada.
- Todo código `unsafe` escrito no repositório pelo Lumen fica confinado exclusivamente ao **backend FFI Win32 de `lumen-window`** (que define `#![deny(unsafe_code)]` na raiz do crate e exige comentários explícitos de segurança em cada bloco), sendo registrado e auditado em [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md).
- No Linux, o backend X11 de `lumen-window` comunica-se por `std::os::unix::net::UnixStream` em **Rust 100% seguro** (`0` blocos `unsafe`), assim como `HeadlessWindow` também é 100% Rust seguro.
- Primitivas criptográficas TLS externas (`ring` via `rustls` e `webpki-roots`) permanecem estritamente atrás da fronteira de rede de `lumen-net` e nunca são vinculadas aos crates centrais de conteúdo (`lumen-html`, `lumen-dom`, `lumen-css`, `lumen-script`, `lumen-font`, `lumen-image`, `lumen-layout`).

---

## 2. Orçamentos Nativos Rígidos (`lumen-limits`)

`lumen-limits` previne exaustão de memória, estouro de pilha, overflow em multiplicação de inteiros, bombas de descompressão, travamentos por leitura lenta ou redirecionamento infinito e negação de serviço algorítmica verificando cada teto com `ResourceLimits`, `check_limit` e `BudgetCounter` antes de alocar, conectar ou iterar.

### Tetos Configurados (`ResourceLimits`)

| Campo | Código `LimitKind` | Teto Padrão | `strict_for_tests()` |
| :--- | :--- | ---: | ---: |
| `max_html_bytes` | `HTML_BYTES` | 4 MiB (`4.194.304`) | 64 KiB (`65.536`) |
| `max_css_bytes` | `CSS_BYTES` | 2 MiB (`2.097.152`) | 32 KiB (`32.768`) |
| `max_font_bytes` | `FONT_BYTES` | 8 MiB (`8.388.608`) | 256 KiB (`262.144`) |
| `max_dom_nodes` | `DOM_NODES` | `10.000` | `256` |
| `max_dom_depth` | `DOM_DEPTH` | `256` | `32` |
| `max_attributes_per_element` | `ATTRIBUTES_PER_ELEMENT` | `128` | `16` |
| `max_string_bytes` | `STRING_BYTES` | `65.536` | `4.096` |
| `max_css_rules` | `CSS_RULES` | `8.192` | `256` |
| `max_selectors_per_rule` | `SELECTORS_PER_RULE` | `64` | `16` |
| `max_declarations_per_rule` | `DECLARATIONS_PER_RULE` | `128` | `32` |
| `max_font_glyphs` | `FONT_GLYPHS` | `16.384` | `1.024` |
| `max_glyph_contours` | `GLYPH_CONTOURS` | `128` | `32` |
| `max_glyph_points` | `GLYPH_POINTS` | `2.048` | `512` |
| `max_composite_glyph_depth` | `COMPOSITE_GLYPH_DEPTH` | `16` | `4` |
| `max_layout_boxes` | `LAYOUT_BOXES` | `20.000` | `512` |
| `max_layout_steps` | `LAYOUT_STEPS` | `100.000` | `4.096` |
| `max_display_items` | `DISPLAY_ITEMS` | `50.000` | `2.048` |
| `max_positioned_glyphs` | `POSITIONED_GLYPHS` | `100.000` | `4.096` |
| `max_framebuffer_width` | `FRAMEBUFFER_WIDTH` | `4.096` px | `1.024` px |
| `max_framebuffer_height` | `FRAMEBUFFER_HEIGHT` | `4.096` px | `1.024` px |
| `max_framebuffer_bytes` | `FRAMEBUFFER_BYTES` | 64 MiB (`67.108.864`) | 4 MiB (`4.194.304`) |
| `max_clip_stack_depth` | `CLIP_STACK_DEPTH` | `64` | `16` |
| `max_opacity_stack_depth` | `OPACITY_STACK_DEPTH` | `64` | `16` |
| `max_transform_stack_depth` | `TRANSFORM_STACK_DEPTH` | `64` | `16` |
| `max_ipc_frame_bytes` | `IPC_FRAME_BYTES` | 16 MiB (`16.777.216`) | 1 MiB (`1.048.576`) |
| `max_image_width` | `IMAGE_WIDTH` | `4.096` px | `1.024` px |
| `max_image_height` | `IMAGE_HEIGHT` | `4.096` px | `1.024` px |
| `max_image_bytes` | `IMAGE_BYTES` | 64 MiB (`67.108.864`) | 4 MiB (`4.194.304`) |
| `max_images_per_document` | `IMAGES_PER_DOCUMENT` | `128` | `16` |
| `max_history_entries` | `HISTORY_ENTRIES` | `64` | `16` |
| `max_url_bytes` | `URL_BYTES` | `4.096` | `512` |
| `max_http_header_bytes` | `HTTP_HEADER_BYTES` | 64 KiB (`65.536`) | 8 KiB (`8.192`) |
| `max_http_headers` | `HTTP_HEADERS` | `128` | `32` |
| `max_http_body_bytes` | `HTTP_BODY_BYTES` | 8 MiB (`8.388.608`) | 128 KiB (`131.072`) |
| `max_redirects` | `HTTP_REDIRECTS` | `5` | `3` |
| `max_subresources_per_document` | `SUBRESOURCES_PER_DOCUMENT` | `128` | `16` |
| `net_connect_timeout_ms` | *— (timeout)* | `5.000` ms | `500` ms |
| `net_read_timeout_ms` | *— (timeout)* | `10.000` ms | `500` ms |
| `max_grid_tracks` | `GRID_TRACKS` | `256` | `32` |
| `max_accessibility_nodes` | `ACCESSIBILITY_NODES` | `10.000` | `256` |
| `max_form_text_bytes` | `FORM_TEXT_BYTES` | `4.096` | `256` |
| `max_worker_restarts` | `WORKER_RESTARTS` | `4` | `2` |
| `worker_timeout_ms` | *— (timeout)* | `5.000` ms | `1.000` ms |
| `max_sandbox_memory_bytes` | `SANDBOX_MEMORY_BYTES` | 48 MiB (`50.331.648`) | 16 MiB (`16.777.216`) |
| `max_script_bytes` | `SCRIPT_BYTES` | 512 KiB (`524.288`) | 16 KiB (`16.384`) |
| `max_script_steps` | `SCRIPT_STEPS` | `50.000` | `4.096` |
| `max_script_task_ms` | `SCRIPT_TIME` | `0` (desligado) | `0` (desligado) |
| `max_script_call_depth` | `SCRIPT_CALL_DEPTH` | `64` | `16` |
| `max_script_heap_bytes` | `SCRIPT_HEAP_BYTES` | 8 MiB (`8.388.608`) | 256 KiB (`262.144`) |
| `max_css_custom_properties` | `CSS_CUSTOM_PROPERTIES` | `256` | `32` |
| `max_css_var_depth` | `CSS_VAR_DEPTH` | `16` | `8` |
| `max_pending_timers` | `PENDING_TIMERS` | `256` | `32` |
| `max_compositor_tiles` | `COMPOSITOR_TILES` | `4.096` | `256` |
| `max_css_math_depth` | `CSS_MATH_DEPTH` | `16` | `8` |
| `max_canvas_elements` | `CANVAS_ELEMENTS` | `64` | `8` |
| `max_canvas_ops_per_frame` | `CANVAS_OPS_PER_FRAME` | `10.000` | `512` |
| `max_json_depth` | `JSON_DEPTH` | `32` | `8` |
| `max_svg_elements` | `SVG_ELEMENTS` | `64` | `8` |
| `max_svg_path_segments` | `SVG_PATH_SEGMENTS` | `4.096` | `256` |
| `max_active_transitions` | `ACTIVE_TRANSITIONS` | `128` | `16` |
| `max_storage_entries` | `STORAGE_ENTRIES` | `256` | `32` |
| `max_storage_bytes` | `STORAGE_BYTES` | 512 KiB (`524.288`) | 16 KiB (`16.384`) |
| `max_keyframes_rules` | `KEYFRAMES_RULES` | `64` | `8` |
| `max_keyframes_stops` | `KEYFRAMES_STOPS` | `16` | `4` |
| `max_active_animations` | `ACTIVE_ANIMATIONS` | `128` | `16` |
| `max_shadow_blur_px` | `SHADOW_BLUR_PX` | `64` px | `16` px |
| `max_mutation_observers` | `MUTATION_OBSERVERS` | `32` | `8` |
| `max_mutation_records` | `MUTATION_RECORDS` | `256` | `32` |
| `max_external_scripts` | `EXTERNAL_SCRIPTS` | `32` | `4` |
| `max_microtasks` | `MICROTASKS` | `512` | `64` |
| `max_web_fonts` | `WEB_FONTS` | `16` | `2` |
| `max_cookies_per_origin` | `COOKIES_PER_ORIGIN` | `64` | `8` |
| `max_cookie_bytes` | `COOKIE_BYTES` | `4.096` | `512` |
| `max_http_cache_entries` | `HTTP_CACHE_ENTRIES` | `64` | `8` |
| `max_http_cache_bytes` | `HTTP_CACHE_BYTES` | 4 MiB (`4.194.304`) | 256 KiB (`262.144`) |
| `max_selector_nesting_depth` | `SELECTOR_NESTING_DEPTH` | `8` | `4` |

- `ResourceLimits::validate_framebuffer_dimensions(width, height)` usa multiplicação verificada (`checked_mul`) antes de validar `max_framebuffer_bytes`, evitando que dimensões forjadas causem overflow em `usize`.
- `ResourceLimits::validate_image_dimensions(width, height)` rejeita dimensões nulas (`ImageWidth` / `ImageHeight`), valida contra `max_image_width` e `max_image_height` e checa `width * height * 4` via `checked_mul` contra `max_image_bytes` antes de alocar buffers RGBA de imagem.
- Os decodificadores de imagem reservam seu pico de memória em um orçamento comum de 256 MiB (`MAX_CONCURRENT_DECODE_BYTES`, por meio de `lumen_limits::MemoryGate`) depois de ler o cabeçalho e antes de alocar, e esperam em ordem de chegada quando ele está cheio. Uma imagem maior que o orçamento é decodificada sozinha.
- `BudgetCounter` rastreia o consumo incremental (como `LayoutSteps`, `GridTracks`, `AccessibilityNodes`, `ScriptSteps`, cabeçalhos/corpos HTTP e subrecursos de documento) com `saturating_add`, retornando `LimitViolation` sem overflow e sem avançar o estado além do teto.
- `max_grid_tracks` limita definições de trilhas CSS Grid por eixo (`grid-template-columns` / `grid-template-rows`), `max_accessibility_nodes` limita os nós semânticos exportados por `build_accessibility_tree` e `max_form_text_bytes` limita buffers UTF-8 em controles interativos de formulário e edições via `HostToContent::TextInput`.
- `max_worker_restarts` limita reinicializações automáticas de workers em sandbox após quedas no `SandboxSupervisor`, `worker_timeout_ms` limita inicialização e espera de quadros IPC e `max_sandbox_memory_bytes` limita os orçamentos dos workers isolados em conjunto com `set_sandbox_log_sink_enabled(false)`.
- O sistema operacional segura cada processo de conteúdo isolado em `max_sandbox_memory_bytes` (`lumen_window::ChildMemoryLimit`), aplicado pelo `SandboxSupervisor` logo depois que o processo inicia e antes que ele se conecte, portanto antes que veja qualquer conteúdo. No Windows o processo roda num job object que limita sua memória comprometida: uma alocação além do limite falha dentro do processo, o que o encerra, e o job informa o motivo ao host; fechar o job (ou o host terminar) mata o processo. No Linux o host confere a memória privada do processo (`RssAnon`, `RssShmem` e `VmSwap` em `/proc/<pid>/status`, que deixam de fora as páginas do próprio programa; `VmRSS` e `VmSwap` em kernels sem eles) a cada 10 ms enquanto espera por ele, e o mata quando passa do limite. Nos dois casos o host registra `SANDBOX_MEMORY_BYTES` (alta), com o limite e o pico, devolve esse erro em vez de tentar o documento de novo e inicia um processo de conteúdo novo dentro de `max_worker_restarts`. O host também observa o processo enquanto espera que ele se conecte: um processo parado no limite durante a inicialização dá `SANDBOX_MEMORY_BYTES` na hora, e um que termina por outro motivo dá `SANDBOX_WORKER_EXITED` (crítica) em vez de esperar `SANDBOX_INIT_TIMEOUT`. Quando o limite não pode ser aplicado, nenhum processo de conteúdo roda (`PROCESS_MEMORY_LIMIT_FAILED`, crítica); sistemas que não sejam Windows e Linux não conseguem aplicá-lo.
- `max_script_bytes`, `max_script_steps`, `max_script_call_depth`, `max_script_heap_bytes`, `max_pending_timers` e `max_json_depth` impõem tetos fail-closed de tamanho de código-fonte, passos de execução (fuel), profundidade de recursão/AST, alocações dinâmicas da VM, timers pendentes (`setTimeout`/`requestAnimationFrame`) e profundidade em `JSON.parse`/`JSON.stringify` em `lumen-script`, enquanto `fetch()` em scripts aplica `UrlBytes`, `HttpBodyBytes`, `SubresourcesPerDocument` e isolamento sanitizado de origem/esquema (`FETCH_ORIGIN_DENIED`, `FETCH_NOT_FOUND`, `FETCH_INVALID_DATA_URL`).
- O perfil de navegação eleva `max_ipc_frame_bytes` para `80 MiB`, para que um quadro comporte o maior script (`64 MiB`) ou uma imagem decodificada de `4096 x 4096`. `worker_timeout_ms` limita cada espera por um worker de conteúdo; um worker que ainda está avançando envia um sinal de vida que reinicia a espera.
- O perfil de navegação limita cada tarefa de script (um script, o callback de um timer ou o despacho de um evento) por tempo: `max_script_task_ms` vale `30.000` ms, perto de quando os navegadores marcam uma página como sem resposta, e `max_script_steps` vale `2.000.000.000`, como último limite. O relógio é lido uma vez a cada 4.096 passos. O tempo que a tarefa espera pela rede (scripts e folhas de estilo que ela insere, `XMLHttpRequest`, `fetch()`) não conta, até mais `max_script_task_ms`, então uma tarefa nunca dura mais que o dobro do limite. Uma tarefa que esgota o tempo para com `SCRIPT_TIME` (nível `medium`), que `try`/`catch` não captura, então nem blocos `catch` nem `finally` rodam. O valor `0` desliga o limite de tempo.
- O perfil de navegação (`ResourceLimits::browsing`) eleva `max_script_call_depth` para `10.000`, perto do que os navegadores permitem. As chamadas também param com `SCRIPT_CALL_DEPTH` quando a pilha nativa que usam passa do orçamento de pilha da thread em execução, então recursão funda falha com um erro em vez de derrubar o processo; o motor roda os scripts da página numa thread com pilha de 256 MiB.
- O perfil de navegação eleva `max_json_depth` para `512`: árvores de componentes serializadas aninham mais de 32 níveis, e os navegadores limitam JSON só pela pilha. A interpretação recorre a poucos quadros pequenos por nível, bem abaixo do que `max_script_call_depth` já permite.
- O perfil de navegação também eleva `max_mutation_records` para `65.536`. Os registros só chegam aos observers no fim de uma tarefa, e uma única renderização de um framework de componentes muda milhares de nós. Cada registro na fila é cobrado do heap de scripts até ser entregue, e o erro de limite diz qual script estava rodando.
- `max_script_heap_bytes` conta o que os scripts ainda guardam: o coletor de lixo mede o heap de novo depois de cada coleta, então a memória que a página não alcança mais não conta para o limite. Uma coleta que deixa mais de três quartos do limite em uso é registrada como `SCRIPT_HEAP_PRESSURE` (baixa), e os erros de limite dizem qual script estava rodando. Os erros `SCRIPT_STEPS` também dizem qual função estava rodando quando o orçamento de passos acabou.
- As coletas liberam memória só entre tarefas, porque os valores que uma tarefa em execução guarda na pilha nativa são invisíveis para o coletor. Quando a carga do heap passa de sete oitavos do limite no meio de uma tarefa, o motor mede o que o contexto ainda alcança, incluindo os escopos dos chamadores que esperam uma chamada retornar, e troca a carga por essa medida; nada é liberado até a próxima coleta. A medição só roda de novo depois que o heap cresceu mais um oitavo do limite, então uma tarefa que realmente enche o heap ainda para com `SCRIPT_HEAP_BYTES` em vez de ser medida a cada instrução. O lixo que uma medição deixa de contar continua alocado até a tarefa terminar, então as medições descontam no máximo o equivalente a um limite entre duas coletas (o heap de scripts nunca guarda mais que o dobro do limite), e a próxima fronteira de tarefa sempre roda uma coleta. Uma medição que deixa mais de três quartos do limite em uso é registrada como `SCRIPT_HEAP_PRESSURE` (baixa).
- O perfil de navegação dimensiona o heap de scripts pelo dispositivo: `ResourceLimits::browsing_for_device` dá um dezesseis avos da memória física, arredondado para baixo a uma potência de dois entre `128 MiB` e `2 GiB` (`256 MiB` em 32 bits), e `max_sandbox_memory_bytes` continua sendo quatro vezes o heap. `ResourceLimits::browsing` é o menor degrau (heap de `128 MiB`, sandbox de `512 MiB`), igual em toda máquina, para testes e benchmarks. O `lumen-cli` (`render`, `open`, `worker`) e o `lumen-webview` usam o perfil do dispositivo; `lumen_window::physical_memory_bytes` lê a memória (Linux: `/proc/meminfo` e o limite do cgroup, o que for menor; Windows: `GlobalMemoryStatusEx`). Quando ela não pode ser lida, o perfil usa o menor heap e registra `SYSTEM_MEMORY_UNKNOWN` (baixa). Um processo de conteúdo isolado recebe seu perfil por `LUMEN_SANDBOX_PROFILE` (`strict`, `browsing`, ou o perfil padrão quando ausente) e o degrau do heap por `LUMEN_SANDBOX_SCRIPT_HEAP_MIB`, que ele arredonda de volta para a faixa do perfil; o host define as duas ao iniciar o processo.
- O perfil de navegação eleva `max_dom_nodes` para `100.000`: a página de vídeo de uma aplicação grande mantém mais de dez mil nós, contando os conteúdos dos templates dos componentes. O limite conta os nós em uso; os nós liberados pelo coletor de lixo não contam.
- O perfil de navegação é dimensionado para aplicações de desktop e páginas longas: `512` scripts externos (`64 MiB` cada), `2.048` subrecursos e `1.024` imagens por documento, `1.024` seletores e `16.384` declarações por regra, `256` paradas de keyframes, `512` web fonts de até `65.535` glifos com até `65.535` pontos e `4.096` contornos cada (o que as fontes do sistema podem usar), `200.000` caixas de layout (`2.000.000` passos de layout, `500.000` itens de exibição, `1.000.000` glifos), `100.000` nós de acessibilidade, profundidade de DOM `512`, `16.384` elementos SVG embutidos, `1.024` mutation observers, `4.096` timers, `4.096` entradas de storage (`5 MiB`), `180` cookies por origem, `20` redirecionamentos, URLs de `64 KiB`, cache HTTP de `1.024` entradas (`64 MiB`) e `512 KiB` de texto de formulário. Todos os valores continuam finitos.
- Uma regra CSS que quebra um limite próprio (`SELECTORS_PER_RULE`, `DECLARATIONS_PER_RULE`, `KEYFRAMES_STOPS`, `STRING_BYTES`, `SELECTOR_NESTING_DEPTH`), e uma regra `@keyframes` ou `@font-face` além de `KEYFRAMES_RULES` ou `WEB_FONTS`, é descartada sozinha, como os navegadores ignoram regras que não conseguem usar; o resto da folha continua valendo. A violação vai para o log e para `Stylesheet::dropped_rules`, e o motor a inclui nos avisos da renderização. `CSS_BYTES` e `CSS_RULES` ainda rejeitam a folha.
- Queries de contêiner também são limitadas: uma folha guarda no máximo `max_css_rules` condições `@container`, cada uma com no máximo `max_string_bytes` e aninhada em no máximo 32 parênteses (`CSS_MEDIA_DEPTH`); uma query percorre no máximo 4.096 ancestrais; o processo guarda no máximo 4.096 listas distintas de `container-name` com no máximo 16 nomes (uma maior ou além disso é descartada como inutilizável); e acertar as regras de um quadro roda no máximo três layouts.
- `max_css_custom_properties`, `max_css_var_depth` e `max_css_math_depth` limitam variáveis `--*` herdadas por elemento, expansão recursiva `var()` e aninhamento de `calc()`/`min()`/`max()`/`clamp()` em `lumen-css`, enquanto `max_canvas_elements` / `max_canvas_ops_per_frame` limitam superfícies `<canvas>` (`CanvasSurface`) e `max_compositor_tiles` limita a grade de tiles `64x64` alocada pelo `TileCompositor` em `lumen-raster-cpu`.
- `max_svg_elements` (`SVG_ELEMENTS`) e `max_svg_path_segments` (`SVG_PATH_SEGMENTS`) limitam a quantidade de elementos raiz `<svg>` inline por documento e segmentos de comandos de forma/caminho (`rect`, `circle`, `line`, `polyline`, `polygon`, `<path d="M L H V Z">`) antes da rasterização limitada em `lumen-layout`.
- `max_active_transitions` (`ACTIVE_TRANSITIONS`) limita interpolações simultâneas de `transition` CSS (`opacity`, `background-color`, `color`, `width`, `height`, `transform`) avançadas ao longo do relógio virtual (`tick_timers`) em `lumen-engine`.
- `max_storage_entries` (`STORAGE_ENTRIES`) e `max_storage_bytes` (`STORAGE_BYTES`) limitam a quantidade de entradas e o total acumulado em bytes UTF-8 de chave+valor de `localStorage` e `sessionStorage` particionados por origem em memória dentro de `lumen-script` / `NavigatorSession`, sem escrita direta em disco por workers em sandbox.
- `max_keyframes_rules` (`KEYFRAMES_RULES`), `max_keyframes_stops` (`KEYFRAMES_STOPS`), `max_active_animations` (`ACTIVE_ANIMATIONS`) e `max_shadow_blur_px` (`SHADOW_BLUR_PX`) limitam at-rules `@keyframes` e paradas de keyframe por folha de estilos, animações simultâneas no relógio virtual (`tick_timers` / `drive_window`) e raios de desfoque de `box-shadow`/`text-shadow` antes da rasterização.
- `max_mutation_observers` (`MUTATION_OBSERVERS`) e `max_mutation_records` (`MUTATION_RECORDS`) limitam instâncias ativas de `MutationObserver` e registros `MutationRecord` enfileirados em microtarefas no `lumen-script`, enquanto `URL`/`URLSearchParams` e `window.history` (`pushState`, `replaceState`, `back`, `forward`) impõem validação sanitizada de URL (`INVALID_URL`) e isolamento de mesma origem (`HISTORY_ORIGIN_DENIED`) registrados sob `Subsystem::Script`.
- `max_external_scripts` (`EXTERNAL_SCRIPTS`), `max_microtasks` (`MICROTASKS`) e `max_web_fonts` (`WEB_FONTS`) limitam inclusões externas de `<script src="...">` por documento, filas encadeadas de microtarefas `Promise` / `async`/`await` em `lumen-script` e registros de regras `@font-face` em `FontRegistry` entre `lumen-css`, `lumen-font` e `lumen-engine`, enquanto `fetch()` ao vivo via `OsIpcChannel` -> `lumen-net` aplica Política de Mesma Origem e CORS fail-closed (`validate_cors_access`, registrando `CORS_ORIGIN_DENIED` sob `Subsystem::Net` e mantendo-se bloqueado para workers de conteúdo em sandbox).
- `max_cookies_per_origin` (`COOKIES_PER_ORIGIN`), `max_cookie_bytes` (`COOKIE_BYTES`), `max_http_cache_entries` (`HTTP_CACHE_ENTRIES`), `max_http_cache_bytes` (`HTTP_CACHE_BYTES`) e `max_selector_nesting_depth` (`SELECTOR_NESTING_DEPTH`) limitam o armazenamento isolado por origem em `CookieJar` e escritas em `document.cookie`, a retenção limitada em memória de `HttpCache` (`Cache-Control` / `ETag` `304`) e o aninhamento de seletores CSS funcionais (`:not()`, `:is()`). Rejeições fail-closed de preflight CORS `OPTIONS` (`CORS_PREFLIGHT_DENIED`) e cabeçalhos HTTP inválidos ou proibidos (`INVALID_HTTP_HEADER`) são registradas via `lumen-error` sem vazar valores de cookies.
- `max_http_body_bytes` limita tanto payloads HTTP comprimidos brutos quanto os bytes descomprimidos via `gzip`/`deflate` em `lumen-net`.

---

## 3. Log de Erros em Quatro Níveis (`lumen-error`)

Um nome JavaScript ausente dentro de um `try` síncrono com `catch` ativo gera `SCRIPT_REFERENCE_IN_TRY` de gravidade baixa. Isso indica que há um tratador disponível, sem prever se ele relançará a exceção. Fora desse escopo, a consulta gera `SCRIPT_REFERENCE_ERROR` de gravidade média. Ambos os caminhos lançam o mesmo `ReferenceError` em JavaScript.

Documentos sem scripts chegam ao estado `complete` sem analisar a biblioteca interna na pilha de quem iniciou a carga. A primeira tarefa de script inicializa a biblioteca. Os objetos que envolvem valores primitivos mantêm as propriedades compartilhadas na memória gerenciada do interpretador, sujeita aos limites de alocação e à coleta de lixo.

`URL.canParse()` aplica as mesmas regras de sintaxe e de esquema do construtor. Um endereço inválido retorna falso sem registrar uma exceção. Exceder o limite de bytes ainda gera `URL_BYTES`.

Quando `new URL()` falha ao interpretar a entrada ou a base, `INVALID_URL` registra qual argumento falhou e onde o script chamou o construtor. Os valores dos dois argumentos ficam de fora. O carregador de imagens encaminha SVG diretamente ao renderizador de SVG, evitando erros de formato de bitmap quando a renderização funciona. A ausência do elemento SVG gera `SVG_MISSING_ROOT` e imagens grandes demais preservam o código do limite atingido.

Todo erro em tempo de execução, violação de limite, degradação de subsistema e panic não tratado passa por `lumen-error` (`LumenError`, `record`, `report_error`, `install_panic_hook`) e é persistido em formato JSON Lines (`ErrorLogEntry`) em quatro arquivos separados por severidade.

Quando um script do documento retorna um erro, o aviso de renderização e um registro adicional no log identificam o script pela posição entre os scripts executáveis do documento, a partir de 1. Scripts externos também recebem um identificador calculado a partir de `src` sem a consulta ou o fragmento. O diagnóstico não inclui a URL nem o código-fonte do script. Em falhas de busca de métodos em objetos, ele inclui a categoria do receptor e os tipos dos valores encontrados nas buscas em propriedades do motor, do protótipo e do objeto.

Um `TypeError` de script gerado pelo motor diz o que falhou e onde. Ler uma propriedade de `null` ou `undefined` informa a propriedade e a expressão que era nula (`a.b.c`; chaves calculadas são omitidas), e todo erro desse tipo informa a posição em bytes do corpo da função em execução e o nome do script a que ela pertence (`inline script #3`, ou `external script #40 (source …)` com o mesmo identificador de origem dos outros registros de script, nunca a URL), com até duas funções que a chamaram, ou diz que aconteceu no nível de cima de um script. Os erros "unknown element method", "unknown array method" e de sintaxe JSON dão a mesma localização; erros de JSON nunca citam a entrada. Nomes de propriedades são cortados em 64 caracteres. Esses erros são gravados quando surgem, mesmo que a página os capture.

O `XMLHttpRequest` do Lumen não envia pedidos. Cada pedido que uma página abre grava um registro `SCRIPT_XHR_NOT_SENT` com o método e a origem e o caminho da URL; a query string e o fragmento ficam de fora, porque podem conter chaves ou dados pessoais. Uma URL `data:` passada para `fetch` é limitada por `max_http_body_bytes` em vez de `max_url_bytes`, porque leva o corpo junto. Da mesma forma, uma URL `data:` no `src` de um `@font-face` é limitada por `max_font_bytes`, não por `max_url_bytes`; ela precisa ser base64 (senão `FONT_DATA_URL_UNSUPPORTED`; base64 malformado gera `FONT_DATA_URL_INVALID`, ambos de severidade média).

Quando um script lê um membro padrão do DOM que o Lumen não oferece (em um elemento ou em `Element.prototype`/`HTMLElement.prototype`), um registro `SCRIPT_UNSUPPORTED_DOM_MEMBER` é gravado uma vez por membro e contexto de script. A página recebe `undefined`, e bibliotecas costumam passar a usar um polyfill quando isso acontece, então esse registro aponta a causa de falhas posteriores. Membros que a própria página gravou no elemento e fragmentos de documento nunca são informados.

A cascata CSS registra `CSS_VAR_CYCLE` com severidade baixa uma vez por cálculo de estilos. Ela descarta as propriedades cíclicas antes da substituição para que as declarações dependentes possam usar valores alternativos. Exceder a profundidade de substituição ainda gera `CSS_VAR_DEPTH` com severidade média.

Ao carregar HTML pela rede, o motor verifica a marca de ordem dos bytes, a codificação do cabeçalho HTTP e, em seguida, os primeiros 1.024 bytes em busca de uma declaração meta compatível. O padrão é UTF-8. Sequências inválidas geram caracteres de substituição e um registro `HTML_INVALID_ENCODING` de severidade média com o nome da codificação, sem o texto do documento.

O carregador coleta a primeira imagem de fundo indicada por URL e uma máscara de transparência dos estilos calculados de elementos e pseudoelementos. Ambas compartilham os limites de imagens e sub-recursos do documento. Imagens `data:` são decodificadas em memória. O motor aceita tamanhos explícitos, `contain`, `cover`, posições com um ou dois valores e repetição por eixo. A máscara afeta apenas o preenchimento sólido. Ainda não há suporte a várias camadas com URL, `space`, `round` ou máscaras sobre descendentes.

Imagens ausentes geram `BACKGROUND_IMAGE_MISSING` ou `MASK_IMAGE_MISSING` com severidade baixa. Buffers de pixels inválidos geram `BACKGROUND_IMAGE_INVALID` ou `MASK_IMAGE_INVALID` com severidade média. Se a imagem de fundo falhar, o preenchimento permanece visível. Se a máscara falhar, o preenchimento fica transparente. O motor rasteriza apenas a parte visível de cada camada. Quando a soma dos buffers de pixels excederia `max_ipc_frame_bytes`, o motor ignora a camada excedente e registra `CSS_TILE_BYTES` uma vez por lista de exibição com severidade média.

Antes do layout, a página verifica de novo as fontes de imagens e as URLs calculadas de fundos e máscaras. Novas solicitações compartilham os limites de imagens e sub-recursos do documento original. A entrada do histórico mantém as imagens decodificadas e um registro das fontes já tentadas para evitar que uma falha se repita a cada quadro. Uma resposta HTTP 204 consome uma solicitação e não envia imagem ao decodificador.

Apenas páginas carregadas pela rede podem buscar novas imagens pela rede. HTML em memória e WebViews incorporadas podem usar imagens fornecidas e decodificar dados embutidos sem abrir acesso à rede ou ao sistema de arquivos. Um endereço HTTP fornecido como metadado da WebView não concede permissão para baixar imagens.

O motor converte as dimensões do SVG em pixels CSS antes de verificar os limites de imagem. Quando apenas uma dimensão é especificada, um `viewBox` válido fornece a proporção.

Quando um script lê uma URL do DOM que não pode ser resolvida, `DOM_URL_FALLBACK` registra o atributo e o motivo uma vez por combinação em cada contexto de script, com baixa severidade. O atributo original continua disponível ao script e seu conteúdo fica fora do log. As verificações do construtor de URL e da rede permanecem inalteradas.

Para chamadas em `null` ou `undefined`, métodos ausentes de arrays tipados e reduções inválidas, um `try` síncrono com `catch` envolvendo a chamada gera um registro `SCRIPT_TYPE_IN_TRY` de baixa severidade. O script ainda recebe um `TypeError`. Um bloco `finally` sozinho mantém o registro original `SCRIPT_TYPE_ERROR` com severidade média.

As decorações de texto com traços contínuos usam até três retângulos por trecho visível de texto, cada um contabilizado em `max_display_items`. O elemento que inicia a linha determina sua espessura e posição. As porcentagens usam o tamanho da fonte desse elemento. A espessura é arredondada para pelo menos um pixel, e `from-font` usa o cálculo automático por enquanto. A propriedade herdada `text-underline-offset` aceita distâncias negativas e move apenas o sublinhado.

Espessuras e deslocamentos inválidos, combinações inválidas na propriedade abreviada e estilos de linha sem suporte preservam as declarações anteriores. O aviso de baixa severidade `CSS_TEXT_DECORATION_UNSUPPORTED` identifica a propriedade e omite o valor fornecido.

Para identificar o alvo do ponteiro, o motor mantém um indicador por caixa de layout, respeitando `max_layout_boxes`. A propriedade CSS herdada `pointer-events` aceita `auto` e `none`. Valores sem suporte preservam as declarações anteriores e geram um registro de baixa severidade `CSS_POINTER_EVENTS_UNSUPPORTED` sem o valor fornecido. Ignorar uma caixa preserva o recorte dos ancestrais e a propagação de eventos dos descendentes que recebem cliques.

Cada linha extra criada para dividir uma palavra longa consome um passo de layout. O motor percorre a palavra sem armazenar uma tabela de posições dos caracteres. Ele agrupa acentos combinantes comuns, pares que formam bandeiras e sequências de emojis unidos, com cobertura parcial de Unicode. A propriedade herdada `overflow-wrap` e seu nome alternativo `word-wrap` respeitam `white-space: nowrap` e `pre`. Valores sem suporte preservam a declaração anterior e geram um registro de baixa severidade `CSS_OVERFLOW_WRAP_UNSUPPORTED` sem o texto fornecido.

A medição e o desenho do texto em linha usam os mesmos avanços para `letter-spacing` e `word-spacing`. O espaçamento negativo pode reduzir um avanço até zero. O motor aplica o espaçamento entre letras após cada grupo de caracteres reconhecido e o espaçamento entre palavras aos espaços comuns e inseparáveis. Valores sem suporte preservam as declarações anteriores e geram um registro de baixa severidade `CSS_TEXT_SPACING_UNSUPPORTED` que identifica apenas a propriedade.

Os controles de formulário aplicam `max_form_text_bytes` antes de medir rótulos com espaçamento ou quebrar linhas. As áreas de texto ajustam os limites da seleção às posições válidas de UTF-8 no texto exibido. A quebra de linha preserva as posições originais em bytes dos grupos de caracteres reconhecidos para que o cursor e a seleção acompanhem o texto desenhado.

A propriedade herdada `text-indent` aceita um comprimento, uma porcentagem ou um cálculo, além dos modificadores opcionais `hanging` e `each-line` em qualquer ordem. As porcentagens usam a largura do conteúdo do bloco. O motor desloca as linhas selecionadas sem inserir espaços nem alocar memória proporcional ao recuo. Valores inválidos e modificadores repetidos preservam as declarações anteriores e geram um registro de baixa severidade `CSS_TEXT_INDENT_UNSUPPORTED` sem o valor CSS.

Em linhas com recorte, `text-overflow: ellipsis` reserva espaço para um único marcador, mesmo quando o texto tem vários estilos. O marcador respeita os limites de glifos e itens da lista de exibição. O motor mantém o recorte comum quando uma caixa em linha, como um ícone, ocupa o espaço do marcador ou quando o primeiro grupo de caracteres e o marcador não cabem juntos. Valores diferentes de `clip` e `ellipsis` preservam a declaração anterior e geram um registro de baixa severidade `CSS_TEXT_OVERFLOW_UNSUPPORTED` sem o valor fornecido.

A propriedade herdada `word-break` usa os mesmos grupos de caracteres e o mesmo limite de passos de layout. Com `break-all`, uma palavra pode começar no espaço restante da linha. Com `break-word`, o motor primeiro tenta acomodar a palavra inteira na linha seguinte. Em `normal`, sequências contínuas de caracteres han, kana e hangul permitem quebras entre caracteres. O valor `keep-all` evita essas quebras comuns. A cobertura é parcial para misturas de sistemas de escrita e pontuação. Tanto `nowrap` quanto `pre` impedem quebras automáticas. Valores sem suporte preservam a declaração anterior e geram um registro de baixa severidade `CSS_WORD_BREAK_UNSUPPORTED` sem o valor fornecido.

O layout em linha calcula as porcentagens de `vertical-align` com base na altura de linha do próprio elemento. Deslocamentos positivos elevam o elemento. O motor posiciona os itens nas linhas existentes sem uma segunda etapa de layout. Deslocamentos grandes podem sobrepor linhas vizinhas. Blocos em linha continuam usando a borda inferior como referência de linha de base. Esta implementação não cobre o alinhamento de células de tabela. Valores sem suporte preservam a declaração anterior e geram um registro de baixa severidade `CSS_VERTICAL_ALIGN_UNSUPPORTED` sem o valor fornecido.

Quando um único trecho em linha precede um elemento flutuante com `clear: none`, o motor mede a largura disponível respeitando o limite de passos de layout. Uma quebra de linha forçada ou uma largura insuficiente mantém o elemento flutuante abaixo do conteúdo anterior.

Elementos em linha posicionados e contextos de empilhamento em linha mantêm o texto e o conteúdo aninhado no mesmo grupo de pintura do fundo. Cada fragmento de linha registrado consome um passo de layout. O motor usa os retângulos dos fragmentos para pintar e a união deles para calcular a geometria da caixa. Fundos, bordas e sequências de glifos compartilham o limite de itens de exibição existente.

Os contornos CSS consomem um traço de borda do limite de itens de exibição e preservam o layout e a área de interação. O motor desenha `auto` com traço contínuo. Deslocamentos negativos param no centro de cada eixo. Um elemento em linha que ocupa várias linhas recebe um contorno ao redor da união dos fragmentos. A declaração abreviada `outline` preserva `outline-offset`. Declarações sem suporte mantêm os valores anteriores e geram um registro de baixa severidade `CSS_OUTLINE_UNSUPPORTED` que identifica a propriedade sem armazenar o valor.

A numeração de listas percorre cada grupo de irmãos numerados uma vez por layout. Cada irmão visitado consome um passo de layout. Os contadores param nos limites de inteiros de 32 bits com sinal. Algarismos romanos fora de 1 a 3999 e índices alfabéticos menores que 1 usam a representação decimal. Marcadores externos consomem itens de exibição. Marcadores internos de texto dependem dos glifos disponíveis. Declarações de marcador sem suporte preservam os valores anteriores e geram um registro de baixa severidade `CSS_LIST_STYLE_UNSUPPORTED` sem o valor recebido.

Os itens de lista usam o carregador de imagens CSS para obter a URL de `list-style-image` selecionada pela cascata. Imagens ausentes, dados RGBA inválidos e imagens acima dos limites fazem o motor recorrer a `list-style-type`. Cada cópia visível compartilha o limite de bytes do quadro com fundos e máscaras CSS. Se outra cópia ultrapassar o limite, o motor a omite e registra `CSS_TILE_BYTES` uma vez por quadro.

O motor calcula a interseção de `clip: rect(...)` e `clip-path: inset(...)` usando a caixa de borda como referência. A pintura e a detecção de cliques usam a região resultante. Uma região vazia impede a pintura e os cliques na subárvore, preservando o conteúdo do DOM e a geometria do layout. Regiões visíveis consomem um par de comandos de recorte do limite de itens de exibição. Declarações sem suporte preservam os valores anteriores e geram `CSS_CLIP_UNSUPPORTED` ou `CSS_CLIP_PATH_UNSUPPORTED` com baixa severidade, sem registrar a entrada. Limites não finitos geram `CSS_CLIP_BOUNDS` com severidade média e uma região vazia.

Quando nenhuma fonte disponível oferece um glifo para o caractere, o motor mantém o símbolo de substituição. Ele registra no máximo uma ocorrência de baixa severidade `FONT_GLYPH_MISSING` por lista de exibição afetada. Três indicadores identificam caracteres de uso privado, símbolos e outros glifos ausentes. O diagnóstico omite o texto, os pontos de código e os nomes das fontes. A fonte interna trata os seletores de variação de U+FE00 a U+FE0F como caracteres invisíveis de largura zero.

### Níveis de Severidade e Arquivos

| `ErrorTier` | Arquivo de Log | Falhas Esperadas |
| :--- | :--- | :--- |
| `Critical` | `critical.jsonl` | Quedas de processo, panics não tratados (`install_panic_hook`), falhas de inicialização de sandbox/IPC, falhas de inicialização de GPU/janela (`window`), erros irrecuperáveis de inicialização |
| `High` | `high.jsonl` | Falhas centrais de pipeline: quadros IPC corrompidos ou acima do limite (`ipc`), falha de recuperação de queda de processo de conteúdo, violações de política de certificado TLS ou de origem (`net`), violações críticas de limite de recurso |
| `Medium` | `medium.jsonl` | Degradação recuperável de subsistema: HTML/CSS/fonte/imagem malformado rejeitado pelos limites (`image`), rejeições de sintaxe, runtime ou orçamento de script (`script`), degradação de apresentação/eventos de janela (`window`), timeout HTTP, teto de redirecionamentos ou rejeição por orçamento de cabeçalho/corpo (`net`), fallback não fatal de renderização |
| `Low` | `low.jsonl` | Eventos menores não críticos: propriedades ou regras CSS desconhecidas ignoradas, membros padrão do DOM lidos por um script e ausentes no Lumen, pedidos `XMLHttpRequest` que não foram enviados, scripts externos pulados, falha em metadados opcionais, falha silenciosa em verificação em segundo plano |

### Locais de Armazenamento (`default_log_dir`)

Os logs são gravados em `<app_config_dir>/logs/errors/` conforme o sistema operacional:

- **Windows:** `%APPDATA%\Lumen\logs\errors\` (fallback: `%USERPROFILE%\AppData\Roaming\Lumen\logs\errors\`)
- **Linux:** `$XDG_CONFIG_HOME/lumen/logs/errors/` (fallback: `$HOME/.config/lumen/logs/errors/`)
- **Sobrescrita Explícita:** variável de ambiente `LUMEN_LOG_DIR`, `set_log_dir_override(...)` ou `ScopedThreadLogDir::new_temp(...)` por thread para testes automatizados isolados.
- **Fallback:** `<system_temp_dir>/lumen/logs/errors/` quando nenhuma variável de diretório de configuração do usuário estiver definida.

### Esquema JSONL

Cada registro escrito por `ErrorLogger::write_error` é um objeto JSON compacto em uma única linha encerrada por `\n`:

```json
{"timestamp_ms":1700000000000,"tier":"high","subsystem":"ipc","code":"IPC_FRAME_BYTES","message":"resource limit IPC_FRAME_BYTES exceeded: attempted 20971520 (limit 16777216)"}
```

Identificadores válidos de `Subsystem`: `limits`, `dom`, `html`, `css`, `script`, `font`, `layout`, `display`, `raster_cpu`, `ipc`, `image`, `window`, `net`, `engine`, `cli`.

---

## 4. Sanitização Obrigatória de Logs e Higiene de Credenciais de Rede (`sanitize_message`)

`LumenError::new` e `ErrorLogEntry::to_json_line` sempre sanitizam o texto de erro antes da gravação — incluindo todo diagnóstico de `Subsystem::Net` e payload `NetToHost::FetchError` — para impedir que segredos, cabeçalhos HTTP ou conteúdo bruto do usuário cheguem ao disco:

1. **Normalização de Caracteres de Controle:** Converte e colapsa caracteres de controle (`\n`, `\r`, `\t`, etc.) em espaços simples, prevenindo injeção de linhas no JSONL.
2. **Redação de Credenciais em URL:** Substitui userinfo embutido em URLs (`esquema://usuario:senha@host/...`) por `esquema://[REDACTED]@host/...`.
3. **Redação de Tokens Bearer:** Substitui payloads `Bearer <token>` por `Bearer [REDACTED]`.
4. **Redação de Pares Chave-Valor Sensíveis:** Mascara valores associados a chaves sensíveis (`authorization`, `proxy-authorization`, `x-api-key`, `api_key`, `apikey`, `access_token`, `refresh_token`, `auth_token`, `session_id`, `token`, `password`, `passwd`, `secret`, `client_secret`, `private_key`, `access_key`, `credential`, `credentials`, `cookie`, `set-cookie`) para `[REDACTED]`. Além disso, `CookieJar` mantém cookies `HttpOnly` estritamente isolados do acesso via `document.cookie` e nunca grava payloads brutos de `Cookie` ou `Set-Cookie` nos logs em disco.
5. **Padrões Conhecidos de Tokens:** Mascara tokens reconhecíveis (como JWTs iniciados em `eyJ` ou chaves prefixadas como `sk_`, `ghp_`, `gho_`) para `[REDACTED]`.
6. **Limite de Tamanho UTF-8:** Trunca mensagens sanitizadas com segurança em fronteiras de caracteres UTF-8 até no máximo `512` bytes.
