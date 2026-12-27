# Bugs encontrados no Lumen (2026-12-25)

Levantamento feito a partir do lote de 17 sites (`C:\Users\Admin\AppData\Local\Temp\lumen-batch-20261225`, commit base `00c5119`) e da investigação da Twitch.
As duas frentes implementadas hoje (fontes variáveis `fvar`/`gvar`/`avar`/`HVAR` e compilador de bytecode JS) já foram commitadas na `main` em `084022c`.

## Situação na `main` (`d96f165`)

- **Resolvidos na `main` no commit `63e5ff5` (`changelog/0.16.4/`):** bugs #2 (`Storage`), #3 (`fetch` com `mode: "no-cors"`), #4 (SVGs grandes > 4096 px), #5 (`PerformanceEntry.prototype.toJSON`) e #6 (preflight CORS para `POST`). O mesmo commit também corrigiu o `for..in` em `Object.create(null)`, mas isso **não** resolveu o bug #1 da Twitch.
- **Corrigido (ainda não commitado):** bug #1 (menu lateral vazio da Twitch, `reading 'id' of e.node`). A causa apontada originalmente (`for..in` em `Object.create(null)`) foi descartada: esse caso funciona isoladamente. A causa real era `Set.prototype.forEach` iterar sobre uma cópia da coleção, e a correção está na árvore de trabalho (ver bug #1).

Ao corrigir cada item abaixo, seguir `AGENTS.MD`:
- Corrigir a causa raiz no motor (sem hack por site).
- Adicionar teste mínimo local e determinístico reproduzindo o bug.
- Atualizar `changelog/0.16.4/en.md` e `changelog/0.16.4/pt-BR.md` na mesma mudança.
- Rodar `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` e `cargo build --workspace`.

---

## 1. Menu lateral vazio na Twitch — `cannot read properties of undefined (reading 'id' of e.node)` — **CORRIGIDO na árvore de trabalho (ainda não commitado)**

- **Crate:** `crates/lumen-script`
- **Sintoma:** Na `main` (`d96f165`), a Twitch lança `TypeError: cannot read properties of undefined (reading 'id' of e.node)` em `nl=e=>{let n={};return e?.sideNav?.sections?.edges&&e.sideNav.sections.edges.forEach(e=>{e&&(n[e.node.id]=nd(e))}),n}` (byte 117844 do bundle `b9a0fa0b0b7a04ab`), e o menu lateral fica vazio.
- **O que se sabe:**
  - O GraphQL `sideNav` devolve os `ShelfEdge` completos (`__typename`, `cursor`, `node`).
  - No cache normalizado do Apollo (bundle `7710a664667590a2`), cada `ShelfEdge` **está** armazenado com as chaves `__typename|cursor|node` (objeto com protótipo nulo, `protoNull=true`, `node.__ref = "Shelf:provider-side-nav-recommended-streams-1"`).
  - Porém, quando o Apollo lê `sideNav.sections.edges` de volta para o componente React (`SideNavContext`), cada `ShelfEdge` chega como `{ __typename: "ShelfEdge" }` (`protoNull=false`, **sem** `cursor` e **sem** `node`).
- **Causa apontada originalmente (descartada):** `for..in` retornando vazio em objetos criados com `Object.create(null)`. Esse caso funciona isoladamente no Lumen (foi corrigido em `63e5ff5`), e a reprodução mínima abaixo não reproduz mais o problema:
  ```js
  var n = Object.create(null);
  n.a = 1;
  n.b = 2;
  var r = [];
  for (var k in n) r.push(k);
  // Lumen atual: r = ["a", "b"] (correto)
  ```
- **Causa real:** a perda de `cursor` e `node` acontece dentro da leitura/merge do cache do Apollo na Twitch: o `ShelfEdge` sai da normalização com protótipo nulo e chaves `__typename|cursor|node`, mas chega a `sideNav.sections.edges.forEach` apenas como `{ __typename: "ShelfEdge" }`. Os pontos inspecionados foram: `executeSelectionSet` / `executeSubSelectedArray` / `diffQueryAgainstStore` / `readField` / `shallowCopyForMerge` / `merge` do Apollo, e o comportamento do motor nesses caminhos.
- **Detalhe da causa real:** `Set.prototype.forEach` (e `Map.prototype.forEach`) iterava sobre uma **cópia** da coleção feita no início (`s.to_vec()`), enquanto a especificação exige iteração ao vivo (valores adicionados durante a iteração são visitados). Na leitura do cache, o Apollo Client (`execSelectionSetImpl`) faz:
  ```js
  var b = new Set(n.selections);
  b.forEach(function (e) {
    // ...
    // fragment spread: adiciona as seleções do fragmento ao próprio Set
    S && u.fragmentMatches(S, d) && S.selectionSet.selections.forEach(b.add, b);
  });
  ```
  Na consulta `SideNav`, `edges { ...sideNavSection }` só tem o fragment spread `...sideNavSection` como seleção direta, e `cursor`/`node` estão dentro do fragmento `sideNavSection on ShelfEdge`. Com a cópia, as seleções adicionadas pelo spread nunca eram visitadas, então o resultado da leitura ficava só com o `__typename` que o Apollo adiciona sozinho: `{ __typename: "ShelfEdge" }`, sem `cursor` e sem `node`.
- **Reprodução mínima (JS puro):**
  ```js
  var selections = new Set(["spread"]);
  var visited = [];
  selections.forEach(function (selection) {
    visited.push(selection);
    if (selection === "spread") { selections.add("cursor"); selections.add("node"); }
  });
  // Antes no Lumen: visited = ["spread"]
  // Esperado (V8/Node): visited = ["spread", "cursor", "node"]
  ```
- **Correção aplicada:** cada entrada de `Map`/`Set` recebe um serial de inserção crescente e nunca reutilizado (`map_serials`/`set_serials` em `crates/lumen-script/src/vm.rs`, mantidos em `crates/lumen-script/src/vm/collections.rs`). O `forEach` (`crates/lumen-script/src/vm/object_methods.rs`) avança pelo próximo serial ainda não visitado, então visita entradas adicionadas durante a iteração e pula entradas removidas antes de serem visitadas, mesmo quando remoções deslocam as entradas seguintes. Testes: `set_and_map_for_each_visit_entries_added_while_iterating` e `set_and_map_for_each_follow_live_deletions_and_reinsertions` em `crates/lumen-script/src/runtime_builtins_tests.rs`.
- **Verificação:** no `lumen-cli` `--release`, a página local da Twitch (`twitch-local.html`) não registra mais `cannot read properties of undefined (reading 'id' of e.node)`, e o menu lateral renderiza as seções com os canais (`/kennzy`, `/rodil`, `/faturetosl`, ...).
- **Iteradores:** os iteradores de `Set`/`Map` (`for..of`, `values()`, `keys()`, `entries()`, `[Symbol.iterator]()`, spread, `Array.from`, `new Set(set)`, `new Map(map)`) agora também iteram ao vivo, com o mesmo serial de inserção do `forEach`: entradas adicionadas durante a iteração são visitadas, entradas removidas antes de serem visitadas são puladas e um iterador já esgotado continua esgotado. Um iterador ao vivo mantém a coleção viva no GC até ser esgotado. Ainda não commitado.
- **Onde foi olhado:** bundle do Apollo salvo em `C:\Users\Admin\AppData\Local\Temp\lumen-twitch-debug\scripts1\0036-external_script__37__source_7710a664667590a2_.js` (região ~650000–725000 bytes) e a implementação correspondente no motor (`crates/lumen-script`).

---

## 2. Métodos de `Storage` inacessíveis como propriedade (10 erros `medium` — BBC e Guardian) — **RESOLVIDO na `main` no commit `63e5ff5` (`changelog/0.16.4/`)**

- **Crate:** `crates/lumen-script` (`crates/lumen-script/src/dom_api.rs`, linhas 2478–2486)
- **Impacto:** O getter de propriedades de `Storage` (`localStorage` / `sessionStorage`) retorna `undefined` para qualquer chave que não seja `length` (ou chaves armazenadas), fazendo scripts que acessam métodos dinamicamente — como `localStorage[method].apply(...)` no script de consentimento da Sourcepoint (BBC e Guardian) — falharem.
- **Correção aplicada:** `Storage` (`localStorage`/`sessionStorage`) agora expõe seus métodos de interface (`getItem`, `setItem`, `removeItem`, `clear`, `key`) e chaves armazenadas em leituras de propriedade, preservando a precedência padrão da especificação Web Storage.
- **Reprodução mínima:**
  ```js
  typeof localStorage.getItem === "function"
  typeof localStorage["setItem"] === "function"
  localStorage["setItem"].apply(localStorage, ["k", "v"]);
  localStorage["getItem"].apply(localStorage, ["k"]) === "v";
  ```

---

## 3. `fetch()` ignora `mode: "no-cors"` (16 erros `medium` — Guardian) — **RESOLVIDO na `main` no commit `63e5ff5` (`changelog/0.16.4/`)**

- **Crate:** `crates/lumen-script` / camada de rede (`fetch`)
- **Impacto:** Requisições `fetch(url, { mode: "no-cors" })` (como a telemetria `ophan.theguardian.com` no Guardian) são rejeitadas por checagem de CORS como se fossem `mode: "cors"`.
- **Correção aplicada:** `fetch(url, { mode: "no-cors" })` respeita `no-cors` conforme a Fetch Standard, dispensando preflight e checagem CORS da resposta e retornando uma resposta opaca (`type: "opaque"`, `status: 0`, `ok: false`, corpo e cabeçalhos vazios) para origens distintas.
- **Reprodução mínima:** teste local com servidor HTTP de teste sem cabeçalho `Access-Control-Allow-Origin` verificando que `fetch(url, { mode: "no-cors" })` resolve com resposta opaca em vez de rejeitar.

---

## 4. SVGs grandes recusados pelo limite de 4096 px de bitmap (23 erros `medium` — Cloudflare) — **RESOLVIDO na `main` no commit `63e5ff5` (`changelog/0.16.4/`)**

- **Crate:** decodificação/rasterização de imagem SVG (`lumen-image` / `lumen-layout` / `lumen-render`)
- **Impacto:** SVGs cujo `viewBox` ou tamanho intrínseco ultrapassa 4096 px em alguma dimensão são rejeitados com erro pelo limite de bitmap de 4096 px, mesmo quando renderizados em caixas pequenas na página (23 erros na Cloudflare).
- **Correção aplicada:** `clamp_svg_raster_dimensions` em `crates/lumen-layout/src/paint.rs` escala proporcionalmente imagens SVG standalone e elementos `<svg>` inline cujo tamanho intrínseco, `viewBox` ou caixa desenhada excede `max_image_width`/`max_image_height`, mantendo o teto estrito de 4096 px para bitmaps.
- **Testes extras:** foram adicionados 2 testes de regressão de SVG (ainda não commitados) em `crates/lumen-engine/src/net_loader.rs`: `large_svg_viewbox_draws_in_a_small_box_within_the_bitmap_limit` (cobre `viewBox="0 0 8000 8000"` desenhado em caixa `200x200`, tanto em `<img>` quanto em `<svg>` inline) e `degenerate_and_malformed_svg_images_fail_closed_within_limits`.
- **Observação:** um SVG `8000x8000` ainda é rasterizado como bitmap `4096x4096` (~64 MiB) mesmo desenhado em `200x200`; rasterizar sob demanda no tamanho exibido economizaria memória, mas não é necessário para corrigir o bug.
- **Reprodução mínima:** SVG com `viewBox="0 0 8000 8000"` desenhado em um `<img>` de `200x200` deve renderizar sem erro e sem exceder o teto de 4096 px.

---

## 5. `PerformanceEntry.prototype.toJSON` ausente (2 erros `medium` — BBC) — **RESOLVIDO na `main` no commit `63e5ff5` (`changelog/0.16.4/`)**

- **Crate:** `crates/lumen-script` (Performance API)
- **Impacto:** Chamadas a `entry.toJSON()` em entradas de performance (como `PerformanceNavigationTiming` no SpeedCurve LUX da BBC) falham porque `toJSON` não existe no protótipo/objeto da entrada.
- **Correção aplicada:** objetos `PerformanceEntry` (`PerformanceNavigationTiming`, `PerformanceMark`, `PerformanceMeasure`) agora implementam `toJSON()`, retornando um objeto plano serializável.
- **Reprodução mínima:**
  ```js
  var nav = performance.getEntriesByType("navigation")[0];
  typeof nav.toJSON === "function" && typeof JSON.stringify(nav.toJSON()) === "string";
  ```

---

## 6. Preflight CORS rejeita `POST` quando `Access-Control-Allow-Methods` está ausente (2 erros `medium` — Microsoft) — **RESOLVIDO na `main` no commit `63e5ff5` (`changelog/0.16.4/`)**

- **Crate:** camada de rede / validação de CORS
- **Impacto:** Requisições `POST` com preflight (ex.: `browser.events.data.microsoft.com`) são rejeitadas quando a resposta do `OPTIONS` não inclui `Access-Control-Allow-Methods`, mesmo `POST` sendo um método CORS-safelisted segundo a Fetch Standard.
- **Correção aplicada:** a validação de preflight CORS aceita métodos CORS-safelisted (`GET`, `HEAD`, `POST`) mesmo quando `Access-Control-Allow-Methods` está ausente na resposta do preflight, mantendo a exigência explícita para métodos não-safelisted como `PUT`/`DELETE`/`PATCH` e as demais verificações de origem e cabeçalhos.
- **Reprodução mínima:** teste determinístico de preflight CORS para `POST` com `Access-Control-Allow-Origin` válido e sem `Access-Control-Allow-Methods` (deve passar), e para `DELETE` na mesma condição (deve falhar).

---

## Itens que NÃO são bugs do motor (apenas referência da triagem)

- **Limites intencionais / recursos ainda não suportados (7 `medium`):**
  - Cloudflare: limite intencional de 128 animações ativas (4).
  - Guardian: reprodução de mídia (1).
  - ESPN: Service Workers (2).
- **Problemas de site/rede no lote (8 `medium`):**
  - BBC: `getConfig` (1) e timeout do `requirejs` (1).
  - Microsoft: `disconnect` em `undefined` (1).
  - NYTimes: timeouts de rede (2).
  - Twitch: erros secundários do lote (3 — incluindo o sintoma do bug #1 acima).

---

## 7. `template.innerHTML` descartava elementos `<script>` inertes (2 erros `medium` — NYTimes) — **RESOLVIDO na `main` (sem commit, `changelog/0.16.4/`)**

- **Crate:** `lumen-script` (`crates/lumen-script/src/dom_api.rs`)
- **Sintoma:** `Unhandled Promise Rejection: TypeError: cannot read properties of undefined (reading 'attributes' of e)` em `util-D9lsfsv5.js` no The New York Times (2 ocorrências `medium`).
- **Causa raiz:** `set_element_inner_html` removia todas as subárvores `<script>` mesmo quando o destino era o fragmento inerte `template.content`. O NYTimes analisa marcações de script via `const t = document.createElement('template'); t.innerHTML = html; t.content.children[0]` e recebia `undefined`.
- **Correção aplicada:** `set_element_inner_html` preserva elementos `<script>` quando o destino é um fragmento de `<template>` (incluindo `<template>` aninhados) e marca cada `<script>` criado como já iniciado (`mark_scripts_started`), garantindo que nunca execute automaticamente mesmo se movido para o DOM vivo; `innerHTML` em elementos comuns continua removendo `<script>`.
- **Melhorias de diagnóstico aplicadas na mesma rodada (2026-12-27):**
  - `NET_TIMEOUT` e `HTTP_READ_FAILED` em `lumen-net` agora incluem o host (sem caminho/query) e a fase (`headers`, `body`, escrita ou prazo).
  - Chamadas de método em `null` em `lumen-script` agora informam `non-object value (null)` em vez de `(object)` (`ScriptValue::diagnostic_type_name`), preservando `typeof null === "object"`.
  - `CSS_VAR_CYCLE` em `lumen-css` agora lista até 6 nomes ordenados das propriedades `--*` em ciclo (limitados a 64 caracteres cada).
- **Verificação:** no `lumen-cli` em `--release`, o NYTimes caiu de 3 para 1 erro `medium` (as 2 rejeições de `attributes` sumiram); o `CSS_VAR_CYCLE` da Microsoft passou a listar `--ds-icon-svg-height, --ds-icon-svg-position, --ds-icon-svg-top-pos`; e o `SCRIPT_TYPE_IN_TRY` da Apple passou a relatar `(null)`.
- **Pendências observadas no lote de 2026-12-27 para a próxima rodada:**
  - NYTimes: 1 erro `medium` restante (`Minified React error #418`, divergência de hidratação) e lentidão (~30 s isolado, ~95 s no lote paralelo de 4 sites; `frame styles (all computed)` ~1 s x2 e `layout for a script` ~1,3 s).
  - Guardian: 1 `CONSOLE_ERROR` `medium` (`ERROR in messagingWithoutDetection: Error: invalid bit length`).
  - Windows `lumen-net`: `HTTP_READ_FAILED` com `os error 997` (`ERROR_IO_PENDING`) observado esporadicamente em `cdn-dynmedia-1.microsoft.com`.
---

## Lote paralelo de 30 sites em `--release` (27/12/2026)

- **Resumo do lote:** 30 sites reais (ondas paralelas de 6, timeout 90s, 157,1s total): 27 com exit 0, 2 com exit 1 por resposta HTTP externa (Wikipedia 429 Varnish, StackOverflow 403 Cloudflare challenge), 1 timeout (NYTimes 90s sob carga paralela). Totais de erros: `critical=0`, `high=0`, `medium=83`, `low=10.559`.

## 8. `Date.now()` e `new Date()` retornavam milissegundos fracionários (2 erros `medium` — Linear) — **RESOLVIDO na `main` (sem commit, `changelog/0.16.4/`)**

- **Causa raiz:** `current_epoch_ms()` em `crates/lumen-script/src/vm/globals.rs` retornava `d.as_secs_f64() * 1000.0` (float com fração sub-milissegundo), fazendo `Number.isInteger(Date.now())` retornar `false` em desacordo com ECMA-262 §21.4.1.1 / §21.4.3.1 (e expondo precisão sub-milissegundo em `Date.now()`). Na Linear, o gerador UUIDv7 (`fromFieldsV7`) validava `Number.isInteger(Date.now())`, lançava `RangeError: invalid field value` e quebrava o `import('./BA1sHnex.js')`.
- **Correção aplicada:** adicionada `current_epoch_ms_int()` (`d.as_millis() as f64`) para `Date.now()`, `Date()` e `new Date()`, mantendo `current_epoch_ms()` para `performance.now()`. Teste determinístico `date_now_and_new_date_return_integer_milliseconds` adicionado em `runtime_builtins_tests.rs`. Re-teste na Linear caiu de `med=2` para `med=0`.

## 9. `Promise.prototype.then`/`catch`/`finally` ignoravam `Symbol.species` (11 erros `medium` — The Verge e G1) — **RESOLVIDO na `main` (sem commit, `changelog/0.16.4/`)**

- **Causa raiz:** `Promise.prototype.then` sempre alocava um `arena_promise` nativo sem executar `SpeciesConstructor(this, %Promise%)` (ECMA-262 §27.2.5.4). Com isso, o teste de conformidade do `core-js` (`(t.constructor = {})[Symbol.species] = e; t.then(() => {}) instanceof e`) falhava e o `core-js` substituía `window.Promise` por um polyfill em JS mais lento e sem `Promise.allSettled`, causando `_.allSettled is not a function` (7x no The Verge) e `D.allSettled is not a function` (4x no G1), além de quebrar subclasses `class Sub extends Promise`.
- **Correção aplicada:** implementado `promise_reaction_with_species` em `crates/lumen-script/src/vm/promises.rs` (com caminho rápido sem alocação extra para `Promise` nativo sem override de `constructor`), captura transitória `HostBuiltin::PromiseCapabilityCapture` rastreada no GC (`vm/gc.rs`) e suporte direto a subclasses em `vm/object_methods.rs` e `vm/calls.rs`. Teste determinístico `promise_then_honors_symbol_species_and_subclasses` adicionado em `runtime_builtins_tests.rs`. Re-teste eliminou todos os erros de `allSettled` no The Verge (`med` 29→23) e no G1 (`med` 11→10).

## Melhoria de diagnóstico: desestruturação de `null`/`undefined` agora nomeia a propriedade — **APLICADA na `main` (sem commit, `changelog/0.16.4/`)**

- **Antes:** `cannot destructure property of undefined` (230x em `try` no The Verge e 1 `medium` no Reddit) sem informar qual propriedade estava sendo desestruturada.
- **Depois:** `crates/lumen-script/src/vm/bindings.rs` inclui o primeiro identificador estático do padrão (`cannot destructure property '<chave>' of undefined|null`), sem expor valores de runtime. Teste `destructuring_null_or_undefined_names_property` adicionado em `runtime_builtins_tests.rs`.

## Bugs abertos do lote de 30 sites (próximo ciclo)

- **10. Reddit — `assignedElements` em `<span>` / `<rpl-tooltip>` (10 `medium`), `SCRIPT_CALL_DEPTH` (2 `medium`) e `connectedCallback` de `<auth-flow-sso-buttons>` (1 `medium`)**: investigar por que o componente Lit recebe `<span>`/`<rpl-tooltip>` em vez de `<slot>` e a profundidade de chamada recursiva.
- **11. Mercado Livre — `Class constructor 'fe' cannot be invoked without 'new' (calling t.apply)` (2 `medium`)**: no upgrade do custom element `<andes-modal>`, investigar por que o helper de superclasse invocou `t.apply` sobre um construtor `class`.
- **12. The Verge — `TypeError: Invalid attempt to spread non-iterable instance` (2 `medium`) e NYTimes — timeout de 90s sob carga paralela**: investigar qual objeto falhou na iteração de spread e o gargalo de CPU/rede no NYTimes em carga paralela.

