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

## 7. `template.innerHTML` descartava elementos `<script>` inertes (2 erros `medium` — NYTimes) — **RESOLVIDO na `v0.16.4` (`ef4fd38`, `changelog/0.16.4/`)**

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

## 8. `Date.now()` e `new Date()` retornavam milissegundos fracionários (2 erros `medium` — Linear) — **RESOLVIDO na `v0.16.4` (`ef4fd38`, `changelog/0.16.4/`)**

- **Causa raiz:** `current_epoch_ms()` em `crates/lumen-script/src/vm/globals.rs` retornava `d.as_secs_f64() * 1000.0` (float com fração sub-milissegundo), fazendo `Number.isInteger(Date.now())` retornar `false` em desacordo com ECMA-262 §21.4.1.1 / §21.4.3.1 (e expondo precisão sub-milissegundo em `Date.now()`). Na Linear, o gerador UUIDv7 (`fromFieldsV7`) validava `Number.isInteger(Date.now())`, lançava `RangeError: invalid field value` e quebrava o `import('./BA1sHnex.js')`.
- **Correção aplicada:** adicionada `current_epoch_ms_int()` (`d.as_millis() as f64`) para `Date.now()`, `Date()` e `new Date()`, mantendo `current_epoch_ms()` para `performance.now()`. Teste determinístico `date_now_and_new_date_return_integer_milliseconds` adicionado em `runtime_builtins_tests.rs`. Re-teste na Linear caiu de `med=2` para `med=0`.

## 9. `Promise.prototype.then`/`catch`/`finally` ignoravam `Symbol.species` (11 erros `medium` — The Verge e G1) — **RESOLVIDO na `v0.16.4` (`ef4fd38`, `changelog/0.16.4/`)**

- **Causa raiz:** `Promise.prototype.then` sempre alocava um `arena_promise` nativo sem executar `SpeciesConstructor(this, %Promise%)` (ECMA-262 §27.2.5.4). Com isso, o teste de conformidade do `core-js` (`(t.constructor = {})[Symbol.species] = e; t.then(() => {}) instanceof e`) falhava e o `core-js` substituía `window.Promise` por um polyfill em JS mais lento e sem `Promise.allSettled`, causando `_.allSettled is not a function` (7x no The Verge) e `D.allSettled is not a function` (4x no G1), além de quebrar subclasses `class Sub extends Promise`.
- **Correção aplicada:** implementado `promise_reaction_with_species` em `crates/lumen-script/src/vm/promises.rs` (com caminho rápido sem alocação extra para `Promise` nativo sem override de `constructor`), captura transitória `HostBuiltin::PromiseCapabilityCapture` rastreada no GC (`vm/gc.rs`) e suporte direto a subclasses em `vm/object_methods.rs` e `vm/calls.rs`. Teste determinístico `promise_then_honors_symbol_species_and_subclasses` adicionado em `runtime_builtins_tests.rs`. Re-teste eliminou todos os erros de `allSettled` no The Verge (`med` 29→23) e no G1 (`med` 11→10).

## Melhoria de diagnóstico: desestruturação de `null`/`undefined` agora nomeia a propriedade — **APLICADA na `v0.16.4` (`ef4fd38`, `changelog/0.16.4/`)**

- **Antes:** `cannot destructure property of undefined` (230x em `try` no The Verge e 1 `medium` no Reddit) sem informar qual propriedade estava sendo desestruturada.
- **Depois:** `crates/lumen-script/src/vm/bindings.rs` inclui o primeiro identificador estático do padrão (`cannot destructure property '<chave>' of undefined|null`), sem expor valores de runtime. Teste `destructuring_null_or_undefined_names_property` adicionado em `runtime_builtins_tests.rs`.

## 10. Reddit — `assignedElements` em `<span>`/`<rpl-tooltip>`, `connectedCallback` de `<auth-flow-sso-buttons>` e `History.prototype.state` — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`, com ressalva de limite de profundidade)**

- **Causas raiz:**
  1. `assignedNodes` e `assignedElements` estavam em `ELEMENT_PROTOTYPE_METHODS` (`Element.prototype`) em vez de `HTMLSlotElement.prototype`, fazendo `el.assignedElements?.()` / `if (el.assignedElements)` em `<span>` e `<rpl-tooltip>` enxergar uma função e lançar erro ao invocar (10 `medium`).
  2. `Expr::OptionalCall` em `crates/lumen-script/src/vm/eval.rs` não tratava `Expr::SuperMember` / `Expr::SuperIndex`, chamando `super.connectedCallback?.()` sem `this` (`this === undefined`, 1 `medium` em `<auth-flow-sso-buttons>`).
  3. `History.prototype` não expunha descritores nativos de acesso (`state`, `length`) nem seus métodos (`pushState`, `replaceState`, `back`, `forward`, `go`), fazendo `Object.getOwnPropertyDescriptor(History.prototype, "state")` retornar `undefined` no polyfill `@virtualstate/navigation`.
- **Correções aplicadas:** movidos `assignedNodes`/`assignedElements` para `SLOT_PROTOTYPE_METHODS` em `HTMLSlotElement.prototype` (com `TypeError` claro para receptor não-`<slot>`); adicionados descritores nativos de `History.prototype` (`state`/`length` + métodos); adicionado suporte a `super.metodo?.()` e `super[chave]?.()` em `Expr::OptionalCall`. Testes: `slot_assigned_methods_live_on_html_slot_element_prototype_only`, `history_prototype_state_accessor_allows_safe_patching` e `optional_super_method_call_preserves_this` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Reddit caiu de `16 medium` para `7 medium` (10→0 erros de `assignedElements`, 1→0 erro de `connectedCallback`). Os 2 `SCRIPT_CALL_DEPTH` restantes vêm de um padrão do próprio `@virtualstate/navigation` (`e.originalState ?? n()` quando `history.state === null`, contando em capturar `RangeError` em `try { return e.state } catch {}`), enquanto o Lumen mantém `SCRIPT_CALL_DEPTH` fail-closed como limite de recurso.

## 11. Mercado Livre — `Class constructor 'fe' cannot be invoked without 'new' (calling t.apply)` em `<andes-modal>` (2 erros `medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `Boolean.prototype` não tinha `valueOf`/`toString` próprios (herdava `Object.prototype.valueOf`, que devolvia o objeto truthy). Com isso, o teste `_isNativeReflectConstruct` do Babel (`!Boolean.prototype.valueOf.call(Reflect.construct(Boolean, [], function(){}))`) retornava `false` e fazia o helper de superclasse cair em `t.apply(e, n)` sobre a classe ES6 `fe` (`LitElement`). Além disso, `Reflect.construct` não propagava `newTarget` ao construir superclasses `class` de custom elements.
- **Correção aplicada:** implementados `HostBuiltin::BooleanMethod("valueOf" | "toString")` em `Boolean.prototype` (integrado a `native_base::reads_contents`, com diagnóstico claro para receptor inválido) e propagação de `newTarget` / elemento em upgrade em `vm/reflect.rs`. Teste: `boolean_prototype_value_of_and_reflect_construct_subclass_custom_element`.
- **Verificação (`--release`):** Mercado Livre caiu de `4 medium` para `2 medium` (0 erros de `<andes-modal>`; restam apenas os 2 erros externos de HTTP 404 em `/gz/bases.min.js`).

## 12. The Verge — `Invalid attempt to spread non-iterable instance` (2 erros `medium`) e NYTimes — performance de estilos — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causas raiz:**
  1. Em `crates/lumen-script/src/vm/operators.rs`, `has_property` e `BinaryOp::In` para `ScriptValue::Array` (que representa `Array`, `NodeList` e `HTMLCollection`) e `ScriptValue::Binary` (TypedArrays) não consultavam a cadeia de protótipos (`fn_prototype_raw_property`), fazendo `Symbol.iterator in Object(document.querySelectorAll(...))` retornar `false` no `concert-concierge` do The Verge.
  2. No NYTimes (`LUMEN_TRACE=1`), `ScriptLayout::update_sheets` criava um `SheetPool::new()` vazio a cada `<style>` injetado por scripts e `RuleIndex::selector_candidates` alocava um `Vec<u32>` novo e rodava `sort_unstable`/`dedup` a cada par nó×folha (~235 mil vezes por recálculo).
- **Correções aplicadas:** `has_property` e `BinaryOp::In` agora consultam `fn_prototype_raw_property` para `Array`/`NodeList`/`HTMLCollection` e `Binary` (teste `in_operator_and_reflect_has_check_array_nodelist_and_typed_array_prototypes`); `ScriptLayout` agora mantém seu `SheetPool` persistente; e `RuleIndex::selector_candidates_into` reutiliza buffer scratch com caminho rápido sem ordenação quando no máximo um bucket contribui.
- **Verificação (`--release`):** The Verge caiu de `23 medium` (47,6 s) para `21 medium` (34,1 s) com 0 erros de spread; NYTimes isolado caiu de `83,6 s` para `67,8 s` (~19% mais rápido, exit 0).

---

## Segundo lote paralelo de 30 novos sites em `--release` (27/12/2026)

- **Resumo do lote:** 30 sites reais inéditos em relação ao primeiro lote (ondas paralelas de 6, timeout 90s, `--settle 2000`, 170,5s total): **21/30** com exit `0` e screenshot renderizado (`0 critical`, `0 high`; 12 sites com `0` avisos), **5/30** falharam por bloqueio HTTP/DNS externo (`arstechnica.com` 405 AWS ELB, `tabnews.com.br` 403 Cloudflare, `magazineluiza.com.br` 403, `ebay.com` 403 Akamai, `www.folha.uol.com.br` DNS), e **4/30** deram timeout de 90s sob carga paralela (`cnbc.com`, `aljazeera.com`, `estadao.com.br`, `tecmundo.com.br`).

## 13. Kubernetes — `false == null` avaliava como `true` na igualdade frouxa (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `loose_eq` em `crates/lumen-script/src/vm/operators.rs` caía no braço `(ScriptValue::Bool(_), _)` antes de descartar `Null`/`Undefined`, convertendo ambos para número (`0.0 == 0.0`) e fazendo `false == null` retornar `true`. No Bootstrap 5 (`Gr = e => e == null ? String(e) : ...`), `Gr(false)` devolvia `"false"` em vez de `"boolean"`, lançando `TypeError: TOOLTIP: Option "html" provided type "false" but expected type "boolean"`.
- **Correção aplicada:** adicionada guarda ECMA-262 no topo de `loose_eq` para que `Null`/`Undefined`/`ArrayHole` só coincidam entre si. Teste determinístico `loose_equality_null_and_undefined_never_equal_booleans_or_numbers` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Kubernetes caiu de `1 medium` para `0 warnings` (2,6 s, exit `0`).

## 14. Wired — `Object.getPrototypeOf` retornava `Object.prototype` para `Map`/`Set` e demais objetos host (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `prototype_of` em `crates/lumen-script/src/vm/prototypes.rs` só consultava `host_class` para `"boxed" | "iterator" | "generator" | "async_generator"`, devolvendo `Object.prototype` para `Map`, `Set`, `Date`, `RegExp`, `URL`, etc. No `@hapi/hoek` (`clone()`), `new (Object.getPrototypeOf(map).constructor)()` criava `{}` em vez de `Map`, falhando em `c.set(...)` (e expondo a chave interna `__lumen_proto_fn_id` em `own keys`).
- **Correção aplicada:** `prototype_of` agora consulta `host_class` para todos os objetos host (mantendo `Object.prototype` para `Math` e `JSON` e respeitando `__lumen_proto_fn_id`); `Object.getPrototypeOf` em `object_statics.rs` passou a cobrir `Boolean` e `Symbol` via `boxed_class`; e `object_methods.rs` filtra chaves internas `__lumen_*` da prévia `own keys` nos diagnósticos. Teste `get_prototype_of_returns_builtin_prototypes_for_host_objects_and_primitives`.
- **Verificação (`--release`):** Wired caiu de `1 medium` (65,0 s, 2820 nós) para `0 warnings` (31,0 s, 5446 nós, exit `0`).

## 15. Steam — `PNG_TRUNCATED` em PNG válido com bytes após `IEND` (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `decode_png` em `crates/lumen-image/src/png.rs` continuava lendo chunks após encontrar um `IEND` vazio válido; o `header_logo.png` da Steam possui 26 bytes extras após o `IEND` (aceito por todos os navegadores), disparando `PNG_TRUNCATED`.
- **Correção aplicada:** encerrado o loop de leitura de chunks imediatamente ao validar `IEND` vazio (`break`). Teste `decodes_valid_png_with_trailing_bytes_after_iend` em `crates/lumen-image/src/png.rs`.
- **Verificação (`--release`):** Steam caiu de `1 medium` para `0 warnings` (31,0 s, exit `0`).

## 16. KaBuM — `delete document.createElement` não removia propriedade própria de `document` (`9 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `delete_property` em `crates/lumen-script/src/vm/property_ops.rs` não tratava `Some("document")` (nem singletons host `history`, `performance`, `custom_elements`, `math`, `json`), caindo no braço genérico por valor e retornando `true` sem remover a entrada em `self.node_properties[doc.root()]`. No KaBuM, o GoAdopt (`adoptScript64`) sobrescrevia temporariamente `document.createElement` com um stub que retornava `<meta>` e tentava restaurá-lo com `delete document.createElement`; como a remoção era no-op, o Stitches recebia `<meta>.sheet === undefined` (`reading 'cssRules' of l`, 1 `medium`) e o GTM recebia `<meta>.pathname === undefined` (`reading '0' of d`, 8 `medium`).
- **Correção aplicada:** `delete_property` agora remove propriedades próprias de `document` em `self.node_properties[doc.root()]` (limpando também `onreadystatechange` e event handlers) e remove propriedades próprias de `history`, `performance`, `custom_elements`, `math` e `json` em `self.fn_prototypes`. Teste `delete_own_property_on_document_and_host_singletons_restores_prototype_methods` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** KaBuM caiu de `9 medium` (773 nós, 380 caixas) para `0 medium` / `0 script warnings` (1.153 nós, 458 caixas, exit `0`).

## 17. Airbnb — `atob` rejeitava base64 sem padding `=` (`12 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `decode_base64_bounded` em `crates/lumen-script/src/vm/encoding.rs` exigia `cleaned.len() % 4 == 0`, fazendo `atob("Y2VpbA")` retornar `""` em vez de `"ceil"`. No `tags.js` do Airbnb, todas as chamadas `a(...)` passavam base64 sem padding, provocando 11x `method '' not found on object (receiver host object 'math')` e impedindo a inicialização de `wt` (`'wt' is not a function`).
- **Correção aplicada:** implementada decodificação WHATWG forgiving-base64 em `decode_base64_bounded` (aceitando `len % 4` igual a 2 ou 3 sem `=` e limitando o buffer limpo a `max_body_bytes`), além de melhorar o diagnóstico em `method_calls.rs` para formatar método vazio como `label[""]` em vez de `label.`. Testes `atob_decodes_unpadded_forgiving_base64_and_rejects_invalid_length` e `empty_method_name_diagnostic_uses_bracket_notation` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Airbnb caiu de `12 medium` (14,6 s) para `0 warnings` (3,72 s, exit `0`).

## 18. Al Jazeera (e carga paralela) — `TypedArray.__proto__` falhava e desligava `TYPED_ARRAY_SUPPORT` (`SCRIPT_TIME` 30 s / timeout de 90 s) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `write_property` em `crates/lumen-script/src/vm/property_ops.rs` omitia `ScriptValue::Binary(_)` na guarda de `key == "__proto__"`, fazendo `new Uint8Array(1).__proto__ = ...` gravar uma propriedade comum em vez de chamar `set_binary_prototype`. Com isso, o polyfill `buffer` do Webpack avaliava `u.TYPED_ARRAY_SUPPORT = false` e caía em um loop JS lento que atingia o limite `SCRIPT_TIME` (30.000 ms) no Al Jazeera.
- **Correção aplicada:** incluído `ScriptValue::Binary(_)` na atribuição de `__proto__` em `property_ops.rs`. Teste `typed_array_proto_assignment_enables_prototype_inheritance_and_methods` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Al Jazeera caiu de `34,01 s` isolado / `1 medium` (`SCRIPT_TIME` 30.066 ms; timeout 90 s em lote paralelo) para `7,58 s` e `0 warnings` (~4,5x mais rápido, 1.968 nós, exit `0`). Nos demais sites lentos isolados, `estadao.com.br` completou em 10,58 s, `tecmundo.com.br` em 11,82 s e `cnbc.com` em 27,54 s (maior parte do tempo em requisições de rede sequenciais de scripts: 67 requisições / 9,9 s no CNBC).

## Observações abertas / não-bug
- **Observações não-bug (limites/segurança/externos):** `svelte.dev` e `pypi.org` atingiram o limite intencional `IMAGE_WIDTH` (4096 px); `vuejs.org` chamou `new URL('javascript:;', ...)` sem `try/catch` (rejeição intencional de segurança); `dev.to` teve DNS falhando em `assets.dev.to`.
---

## Terceiro lote paralelo de 100 sites reais em `--release` (28/12/2026)

- **Resumo do lote:** 100 sites públicos diversos (8 workers paralelos, timeout 65s, `--settle 1500`, 251,5s total): **89/100** com exit `0` e screenshot renderizado (`0` panics, `0 critical`, `0 high`; **59/89** com `0` avisos totais e **65/89** com `0` avisos `medium+`), **6/100** falharam por bloqueio HTTP/timeout externo (`economist.com` 403 Cloudflare, `stackoverflow.com` 403 Cloudflare challenge, `tripadvisor.com` 403 DataDome, `nature.com` 503 Varnish, `expedia.com` 429, `gov.br` timeout de cabeçalhos), e **5/100** atingiram o timeout de 65s sob carga paralela (`apnews.com`, `npr.org`, `uol.com.br`, `netlify.com`, `b3.com.br` — requisições sequenciais de rede/anúncios; `uol.com.br` concluiu com exit `0` isolado).

## 19. CoinGecko — `Element.prototype.toString` / `valueOf` ausentes em nós DOM (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `call_element_method` em `crates/lumen-script/src/dom_api.rs` não tratava `toString`, `toLocaleString` nem `valueOf`, lançando `unknown element method 'toString' called on <div>` no script externo `#35` do CoinGecko.
- **Correção aplicada:** `builtin_class_name` foi exposto como `pub(crate)` em `vm/coercion.rs` e `call_element_method` passou a responder `toString`/`toLocaleString` com `[object <ClassName>]` e `valueOf` com o próprio elemento. Teste `element_to_string_and_value_of_follow_dom_class_names` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** trace do CoinGecko confirmou que o script externo `#35` passou sem erro `toString`.

## 20. Samsung BR — `initUIEvent` ausente em `script_event` (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `call_host_object_method` para `script_event` em `crates/lumen-script/src/dom_api.rs` só tratava `initEvent` e `initCustomEvent`, lançando erro de método ausente para `h.initUIEvent(...)` na Samsung BR.
- **Correção aplicada:** adicionados `initUIEvent`, `initMouseEvent` e `initKeyboardEvent` em `dom_api.rs`. Teste `legacy_ui_mouse_and_keyboard_event_initializers_work` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Samsung BR caiu de `2 medium` para `0` avisos de script (restando apenas falha externa de DNS em `p.adsymptotic.com`).

## 21. Lichess — `AudioContext` registrado como construtor ilegal (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `crates/lumen-script/src/prelude/web.js` listava `AudioContext` e `webkitAudioContext` em `interfaces(...)`, que gera construtores que lançam `TypeError: Illegal constructor`; o Lichess chama `new AudioContext({ latencyHint: 'interactive' })`.
- **Correção aplicada:** removidos de `interfaces(...)` e substituídos por stubs construtíveis de `AudioContext` (com alias `webkitAudioContext`) e `OfflineAudioContext` estendendo `EventTarget`. Teste `audio_context_and_offline_audio_context_are_constructible` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Lichess caiu de `1 medium` para **0 warnings** (860 nós, 467 caixas, exit `0`).

## 22. Banco Central (BCB) — `window.constructor` retornava `undefined` (`2 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `get_host_object_property` para `"window"` em `crates/lumen-script/src/dom_api.rs` retornava `Ok(Some(...unwrap_or(ScriptValue::Undefined)))` sem consultar `ctx.host_class_member(pairs, prop)`, bloqueando `window.constructor` (`Window`) e `Window.prototype`. No Zone.js/Angular (`polyfills-ZVNQFFHS.js`), `fe.constructor.name` falhava com `TypeError`.
- **Correção aplicada:** incluído `ctx.host_class_member(pairs, prop)` na cadeia de busca de `"window"` antes de `EventTarget.prototype` e `Object.prototype`. Teste `window_constructor_exposes_window_class_and_prototype_members` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** ambos os erros `reading 'name' of fe.constructor` no BCB desapareceram (o Angular avançou e expôs um item separado de consumo de heap `SCRIPT_HEAP_BYTES` em `polyfills-ZVNQFFHS.js`, documentado abaixo).

## 23. NBA — `for (obj.k in ...)` / `for (arr[i] of ...)` rejeitado pelo parser (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `parse_for` em `crates/lumen-script/src/parser.rs` só aceitava `parse_binding_pattern()` antes de `in`/`of`, falhando em expressões de membro ou índice (`for (obj.prop in x)`) e caindo em `expected ';' in for initializer (found ')')` no script externo `#35` da NBA.
- **Correção aplicada:** adicionada tentativa especulativa de `parse_postfix()` + `expr_to_assign_target` quando não há declaração `var`/`let`/`const`, dessugarizando para `Stmt::ForIn`/`Stmt::ForOf` com atribuição ao alvo. Teste `for_in_and_for_of_accept_member_and_index_assignment_targets` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** `SCRIPT_SYNTAX_ERROR` na NBA eliminado completamente (avisos caíram de 6 para 5).

## 24. Wikipedia PT — `RegExp.$1` retornava `undefined` (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** o construtor `RegExp` em `crates/lumen-script/src/vm/members.rs` não expunha as propriedades estáticas legadas `$1`–`$9`, `input`/`$_`, `lastMatch`/`$&`, `lastParen`/`$+`, `leftContext`/`$\`` e `rightContext`/`$'`, fazendo `RegExp.$1.length` lançar `TypeError` no MediaWiki/Wikipedia PT.
- **Correção aplicada:** adicionado `RegExpMatchState` em `ScriptContext` (limitado por `max_string_bytes`), atualizado em `vm/regexp.rs::match_array` e exposto em `vm/members.rs`. Teste `regexp_legacy_static_capture_and_context_properties_update_on_match` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Wikipedia PT caiu de `1 medium` para **0 warnings** (31.854 nós, 12.401 caixas, exit `0`).

## 25. Tecnoblog — `onload` global não definido (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** propriedades globais de handlers de eventos de `window` (`onload`, `onerror`, `onresize`, etc.) não eram inicializadas no escopo global em `crates/lumen-script/src/vm/setup.rs`, lançando `ReferenceError: onload is not defined` no script inserido `#1` do Tecnoblog.
- **Correção aplicada:** inicializados os handlers globais padrão de `window` como `ScriptValue::Null` em `vm/setup.rs`. Teste `global_window_event_handler_identifiers_default_to_null` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Tecnoblog caiu de `1 medium` para **0 warnings** (3.175 nós, 934 caixas, exit `0`).

## 26. Goodreads — aliases de métodos nativos em `Array.prototype` ignorados (`4 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `array_receiver_method` em `crates/lumen-script/src/vm/primitive_methods.rs` filtrava qualquer `CallableFn::Host(HostBuiltin::ArrayMethod(_))` encontrado em `Array.prototype`, e `get_member_value` em `crates/lumen-script/src/vm/members.rs` não consultava `Array.prototype` para arrays. Quando o Prototype.js criava o alias `Array.prototype._each = Array.prototype.forEach`, `this.responders._each(...)` caía em `unknown array method '_each'`, abortando o script antes de definir `Element.addMethods` e `ReactStores`.
- **Correção aplicada:** o filtro em `primitive_methods.rs` agora ignora `HostBuiltin::ArrayMethod(native)` apenas quando `*native == method` (evitando recursão sem bloquear aliases), e `members.rs` consulta `fn_prototype_raw_property(self.host_fns.array, prop)` antes do fallback nativo. Teste `array_prototype_aliased_native_methods_and_property_lookup_work` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Goodreads caiu de `4 medium` para **0 warnings** (1.438 nós, 318 caixas, exit `0`).

## 27. Harvard & Allrecipes — `event.detail` gravado em `Event` comum retornava `undefined` (`1 medium` cada) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** em `crates/lumen-script/src/dom_api.rs`, `set_host_object_property` para `"script_event"` gravava `"detail"` em `ev.expandos`, mas `get_host_object_property` lia `"detail"` apenas de `ev.detail` (`None` em eventos criados com `document.createEvent("Event")`). No `lazysizes`, `s.detail = i` ficava invisível e `x(e, "lazyunveilread").detail` retornava `undefined` (`reading 'firesLoad' of t/e`).
- **Correção aplicada:** `get_host_object_property` agora consulta `ev.expandos` para `"detail"` antes de cair em `ev.detail`. Teste `script_event_expando_detail_is_readable_on_plain_event` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Harvard caiu de `1 medium` para **0 `medium` / 0 avisos de script** (3.323 nós, 1.248 caixas; resta só pixel externo vazio `low`); Allrecipes caiu de `1 medium` para **0 `medium` / 0 avisos de script** (6.259 nós, 1.366 caixas; resta só pixel externo vazio `low`).

## 28. Chess.com — re-exports ESM transitivos falhavam com `ReferenceError` (`3 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `Scope::get` e `Scope::get_slotted` em `crates/lumen-script/src/scope.rs` seguiam apenas 1 salto em `live_links` via `target_scope.get_direct(&target_name)`. Nos bundles ESM Vite/Rolldown do Chess.com (`chunk -> vue.r9wS4AHXHk.js -> web-index / landing-page / navigation-logged-out`), bindings importados e re-exportados em 2 saltos (`We`, `j`, `F`) retornavam `None` (`ReferenceError`).
- **Correção aplicada:** adicionado `Scope::get_live_link` seguindo `live_links` iterativamente até o limite de 16 saltos (proteção contra ciclos) e usado em `Scope::get` e `Scope::get_slotted`. Teste `esm_transitive_reexports_resolve_through_multiple_live_links` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Chess.com caiu de `3 medium` (1.424 nós, 201 caixas) para **0 warnings** (1.521 nós, 279 caixas, exit `0`).

## 29. Banco Central (BCB) — contagem multiplicada de `JsStr` compartilhado estourava `SCRIPT_HEAP_BYTES` (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `estimate_value_bytes` em `crates/lumen-script/src/vm/heap.rs` cobrava `s.len()` integralmente a cada referência armazenada de `ScriptValue::String(JsStr)`, embora `JsStr` seja `Arc<str>` imutável e compartilhado. No lexer HTML do Angular (`polyfills-ZVNQFFHS.js`, `Qc.prototype.clone()`), copiar `this.input = e.input` milhares de vezes multiplicava a contabilização para `1,07 GB` (`SCRIPT_HEAP_BYTES`) com apenas `285 MB` de RSS real.
- **Correção aplicada:** adicionados `JsStr::identity`, `JsStr::downgrade` e `JsStr::strong_count` em `crates/lumen-script/src/js_string.rs`; `ScriptContext` agora rastreia strings grandes (`>= 4096` bytes) uma única vez por identidade de alocação em `large_strings`, libera imediatamente o `Weak<str>` e a cobrança quando uma string única é substituída (evitando retenção do buffer de `ArcInner` em loops `e += ch`), poda entradas mortas sob pressão de heap e deduplica na marcação do GC (`crates/lumen-script/src/vm/gc.rs`). Teste `shared_large_strings_are_charged_once_and_released_on_replacement` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** BCB caiu de `1 medium` (`SCRIPT_HEAP_BYTES`) para **0 warnings** (104 nós, 7 caixas, pico de 444 MB com `--report-memory`, 18,6 s, exit `0`).

## 30. Britannica & Yahoo Finance — `Function.prototype.toString()` retornava assinatura sintética sem o corpo da função (`1 medium` cada) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `function_text` em `crates/lumen-script/src/vm/prototypes.rs` não preservava o código-fonte original das funções de script e sintetizava apenas `function name(params) { }`. Nos scripts dinâmicos (Assertive Yield na Britannica e bundle de anúncios no Yahoo Finance), `Un = String(function(){ ... }).replace(...); $n = atob((Un + "==").substr(Un.indexOf("c3")))` produzia `$n = ""` e `Pn = ""`, disparando `unknown string method '' (str len 0) (calling $n[""])`.
- **Correção aplicada:** adicionado `SourceSlice` em `crates/lumen-script/src/ast.rs` (compartilhando um único `Arc<str>` por script sem duplicação), capturando `start..end` no parser (`crates/lumen-script/src/parser.rs`, `vm/scripts.rs`, `vm/modules.rs`) e retornando o trecho original em `function_text`. Teste `function_to_string_preserves_original_source_text` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** Britannica caiu de `1 medium` para **0 warnings** (2.473 nós, 795 caixas, 14,2 s, exit `0`); Yahoo Finance caiu de `1 medium` para **0 warnings** (4.656 nós, 1.158 caixas, 14,3 s, exit `0`).

## 31. USP (#16) — `getComputedStyle()` sem propriedades indexadas (`length`/`0..N-1`) nem aliases `-webkit-*` (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `computed_style::read_property` em `crates/lumen-script/src/computed_style.rs` não implementava `length`, índices numéricos nem `item(i)`, e `for_element` não expunha aliases padrão com prefixo `-webkit-*`. O detector de prefixo no script externo `#16` da USP (`Array.prototype.slice.call(window.getComputedStyle(document.documentElement, "")).join("").match(/-(moz|webkit|ms)-/)[1]`) recebia array vazio e lia `[1]` de `null`.
- **Correção aplicada:** adicionados `length`, acesso por índice numérico (`0..N-1`) e aliases padrão `-webkit-transform`, `-webkit-box-sizing` e `-webkit-appearance` em `crates/lumen-script/src/computed_style.rs`, além do método `item(i)` em `crates/lumen-script/src/dom_api.rs`. Teste `get_computed_style_exposes_indexed_names_length_and_webkit_aliases` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** erro do script `#16` eliminado (USP fechou com **0 warnings** junto do bug #32).

## 32. USP (#49) — getters/setters e métodos computados de `class` eram enumeráveis em `for..in` (`1 medium`) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** `is_enumerable_own` em `crates/lumen-script/src/vm/objects.rs` marcava como não-enumeráveis apenas métodos simples listados em `ClassDef::methods`, deixando de fora getters, setters e métodos com chave computada instalados via `install_class_member` em `crates/lumen-script/src/vm/classes.rs`. Na USP (Elementor `class Frontend extends elementorModules.ViewModule`), `jQuery.each(this, ...)` executado dentro de `super()` enumerava `get Module()`, disparando `this.isEditMode()` antes de `this.config = elementorFrontendConfig` (`reading 'environmentMode' of this.config`).
- **Correção aplicada:** adicionado `non_enumerable_proto` em `ClassDef` (`crates/lumen-script/src/vm.rs`), preenchido em `install_class_member` (`crates/lumen-script/src/vm/classes.rs`) e consultado em `is_enumerable_own` (`crates/lumen-script/src/vm/objects.rs`). Teste `class_prototype_getters_setters_and_computed_methods_are_non_enumerable` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** USP caiu de `2 medium` para **0 warnings** (3.558 nós, 1.386 caixas, 12,5 s, exit `0`).

## 33. CoinGecko — `MutationObserver` ignorava `attributeFilter` e omitia `oldValue`, causando laço infinito (`4 medium` `SCRIPT_TIME`, 179 s) — **RESOLVIDO na árvore de trabalho (`changelog/0.16.5/`)**

- **Causa raiz:** perfilamento com `LUMEN_JS_PROFILE` (629.248 amostras) revelou >85% do tempo nos `MutationObserver` e `Proxy` traps do Alpine.js (`external script #25`) e no observador `new MutationObserver(() => this.positionPill()).observe(this.$el, { subtree: true, attributes: true, attributeFilter: ["class"] })` (`external script #32`). Como `MutationObserverOptions` em `crates/lumen-script/src/dom_api.rs` e `record_mutation` em `crates/lumen-script/src/vm/mutations.rs` ignoravam `attributeFilter` e não emitiam `MutationRecord.oldValue`, `positionPill()` ao alterar `style` re-disparava a si mesmo em laço infinito de microtasks, estourando `SCRIPT_TIME` (30 s) nos scripts `#35`–`#38`.
- **Correção aplicada:** implementados `attributeFilter`, `attributeOldValue` e `MutationRecord.oldValue` em `crates/lumen-script/src/dom_api.rs` e `crates/lumen-script/src/vm/mutations.rs`. Teste `mutation_observer_respects_attribute_filter_and_attribute_old_value` em `runtime_builtins_tests.rs`.
- **Verificação (`--release`):** CoinGecko caiu de `4 medium` (`SCRIPT_TIME`, **179,0 s**) para **0 warnings em 16,2 s** (11× mais rápido; 17.738 nós, 3.845 caixas, exit `0`).

## Itens avaliados e confirmados como externos / não-bug (lote de 100 sites)

- **NASA (`nasa.gov` — 3 erros de script + 1 `IMAGE_WIDTH`):** os scripts de dependência `jquery` (`script #3`) e `wp-i18n-js` (`script #17`) possuem o atributo `defer` no HTML do site, enquanto seus dependentes `wp-i18n-js-after` (inline `#16`), `gravity-config-display.min.js` (`#28`) e `jquery-ui-core-js-before` (inline `#29`) não têm `defer`. Pela especificação HTML5, scripts clássicos sem `defer` executam antes dos `defer`; erro de configuração do próprio site.
- **InfoMoney (`infomoney.com.br` — `reading 'useLayoutEffect' of E`):** `wp-element-js` (`script #16`) possui `defer` no HTML, mas `wp-compose-js` (`script #21`, que lê `const E = window.wp.element`) não possui `defer`. Mesma má configuração de ordem `defer` do WordPress conforme HTML5.
- **Poder360 (`poder360.com.br` — `calling list.querySelectorAll` em `null`):** a classe `.tabs-dropdown__list` aparece apenas em regras CSS (`<style>`) e na chamada `document.querySelector('.tabs-dropdown__list')` do script inline `#28`; nenhum elemento no HTML nem nenhum script cria esse nó, e o script do site não checa `if (list)`.
- **NBA (`nba.com` — `#40`/`#41` Akamai Bot Manager + 403 externo):** os scripts `#40` e `#41` são payloads anti-bot dinamicamente randomizados/ofuscados do Akamai (nomes e hashes mudam a cada requisição; `calling BJ(...).wp` / `j9(...).Yk` em `iterator`), acompanhados de HTTP 403 externo em imagem da CDN.
- **Merriam-Webster (0 avisos de script; 18 `medium` HTTP 404):** `document.cookie.match` não reproduziu mais; restam 18 imagens com URLs UUID retornando HTTP 404 na raiz do domínio.
- **B3 (`b3.com.br`):** fechou isolado em `--release` com **0 warnings** em 56,6 ms (timeout anterior ocorreu apenas sob carga paralela do lote).
- **Observações não-bug (limites/rede externos):** `IMAGE_WIDTH` (4096 px) em `ziglang.org`, `nasa.gov` e `nba.com`; subrecursos HTTP 404/401/403/451 externos em `vite.dev`, `esa.int`, `slack.com`, `reddit.com`, `nba.com`; DNS externo `p.adsymptotic.com` na `samsung.com/br/`; timeout de fetch no `deno.com`.


---

## Quarto lote paralelo de 100 sites reais inéditos em `--release` (28/12/2026)

- **Configuração:** 100 sites públicos inéditos (zero sobreposição de URL/domínio com os lotes de 25/12, 27/12 e com o terceiro lote de 100 sites de 28/12; conferido contra `C:\Users\Admin\AppData\Local\Temp\lumen-batch-*`, `BUGS_ENCONTRADOS.md` e `CONTINUAR.md`), 8 workers paralelos, timeout de 65 s por site, `--settle 1500`, binário `target\release\lumen-cli.exe` recompilado às 11:24 (posterior às últimas edições de `ast.rs`). Saída em `C:\Users\Admin\AppData\Local\Temp\lumen-batch-100b-20261228` (`sites.txt`, `summary.json`, `<site>.out.txt`). Tempo total de parede: **171,5 s**.
- **Resumo do lote (avisos impressos pelo CLI, mesma metodologia do lote anterior):** **93/100** com exit `0` e screenshot (`0` panics, `0 critical`, `0 high`; **52/93** com `0` avisos totais e **60/93** com `0` avisos `medium+`), **6/100** falharam por erro de rede/HTTP (`caixa.gov.br` limite `HTTP_REDIRECTS`, `unesp.br` e `fiocruz.br` timeout de cabeçalhos, `fsf.org` falha de handshake TLS, `kotaku.com` e `etymonline.com` HTTP 403 com desafio Cloudflare) e **1/100** atingiu o timeout de 65 s (`atptour.com`).
- **Lacuna de diagnóstico encontrada:** uma segunda passada com `LUMEN_LOG_DIR` (165,4 s) mostrou que vários erros `medium` registrados nos `.jsonl` **não aparecem** no resumo `Warnings:` do CLI: `CONSOLE_ERROR` (gravado como `medium`), `SCRIPT_UNHANDLED_REJECTION`, `SCRIPT_LISTENER_ERROR`, `MEDIA_NOT_SUPPORTED`, `JSON_SYNTAX_ERROR`, `SCRIPT_SYNTAX_ERROR`, `SCRIPT_REGEX_LIMIT` e `INSERTED_SCRIPT_HTTP_STATUS` (que às vezes sai como `low`). Por isso páginas totalmente brancas saíram com "0 avisos": `nintendo.com` (11.864 nós, 7 caixas), `rollingstone.com`, `variety.com` e `hollywoodreporter.com` (5–7 caixas). `unesp.br` falhou por timeout na primeira passada e renderizou (exit `0`) na segunda.
- **Páginas brancas ou quase vazias com exit `0`:** `nintendo.com`, `rollingstone.com`, `variety.com`, `hollywoodreporter.com` (totalmente brancas); `mlb.com` (tela "Application error: a client-side exception has occurred"); `bb.com.br` (página de `<meta http-equiv="refresh" content="0;url=/site">` + desafio Cloudflare; `/site` responde 403); `tomshardware.com` e `pcgamer.com` (tela "Please enable JavaScript / Allow Ads to Continue", 101 nós); `lance.com.br` (o próprio site devolveu "Erro 500").

### Grupos de erros candidatos a causa raiz no motor (prioridade para o próximo ciclo)

| # | Assinatura | Sites | Exemplos | Causa provável / observação |
| --- | --- | --- | --- | --- |
| 1 | Página branca: `ReferenceError: KeyframeEffect is not defined` (console) + `reading 'cookies' of t.req` | 1 | Nintendo | `KeyframeEffect` (Web Animations) ausente derruba a hidratação do Next.js; `t.req` indefinido sugere objeto de requisição ausente no runtime do cliente. |
| 2 | `TypeError: body stream already read` em `fetch` (ATS, `inserted script` de anúncios) | 6 | AdoroCinema, Billboard, Correio Braziliense, MarketWatch, Rolling Stone, Variety | `Response`/`ReadableStream` possivelmente marcado como consumido indevidamente (ou `clone()`/`tee()` incorreto). Coincide com as páginas brancas da PMC (Rolling Stone, Variety). |
| 3 | `'bt' is not a function (binding type string)` e `reading 'util' of e` no mesmo script inserido | 4 | Billboard, Hollywood Reporter, Rolling Stone, Variety | Mesmo script (`inserted script`, fonte comum) da plataforma PMC; parece ligação incorreta de função/namespace. |
| 4 | `MutationObserver.observe expects a DOM node target` | 5 | Correio Braziliense, Nintendo, PC Gamer, Smithsonian, Tom's Hardware | Alvo não reconhecido como nó (talvez `Document`, `ShadowRoot` ou nó de outro documento). |
| 5 | `__webpack_require__ is not defined at the top level of eval code` | 3 | Omelete, PC Gamer, Tom's Hardware | `eval` indireto/direto com escopo de módulo webpack; `devtool: eval` depende do escopo léxico do chamador. |
| 6 | `cannot call method 'call'/'apply' on non-object value (undefined)` (`x(...)[...].call`) | 3 | Bradesco, Casas Bahia, Correio Braziliense | Método de protótipo ausente ou lookup de propriedade computada retornando `undefined`. |
| 7 | `cannot call method 'getVoices' on non-object value (undefined)` (x93) | 1 | Americanas | `speechSynthesis` ausente (`window.speechSynthesis` `undefined`). |
| 8 | `property 'extend' is not a function` (`InteractionType.extend`) | 3 | CBC, GameSpot, Pitchfork | `extend` de biblioteca (provável protótipo/herança) ausente ou sobrescrito. |
| 9 | `method 'initializeSegments' not found on object` | 5 | MarketWatch, Tom's Hardware, PC Gamer, CNET, ZDNet | Método ausente em instância; aparece também em rejeições não tratadas. |
| 10 | `new target (undefined) (undefined) is not a constructor` | 2 | Casas Bahia, CBC | `new.target`/`Reflect.construct` com construtor indefinido; diagnóstico pouco claro. |
| 11 | `unexpected end of JSON input at byte 0 of 0` | 7 | Billboard, CBC, Dictionary, GSMArena, Investopedia, Letras, Olhar Digital | `JSON.parse` de corpo vazio (resposta vazia/bloqueada ou corpo já consumido — ver #2). |
| 12 | `SCRIPT_CALL_DEPTH` (10.001) / `SCRIPT_TIME` (30 s) | 6 | ATP Tour (86.828 registros de profundidade, timeout de 65 s), Swift, NFL, Billboard, Hollywood Reporter, Variety | Recursão excessiva; ATP Tour também tem `unknown string method 'getAttribute'`. |
| 13 | `caixa.gov.br`: `HTTP_REDIRECTS` 21 > 20 | 1 | Caixa | O servidor responde 302 para si mesmo com `Set-Cookie: security=true`; com cookie, `curl` conclui em 2 redirecionamentos. Verificar se o cookie é reenviado nos redirecionamentos. |
| 14 | `unexpected character 'U+FFFD' at byte 0` | 1 | AdoroCinema | Script inserido começando com caractere de substituição: possível problema de decodificação/BOM. |
| 15 | `PNG_BAD_CRC` em imagem embutida | 1 | Letras | Decodificador PNG rejeita CRC; confirmar se o arquivo é realmente inválido. |
| 16 | APIs ausentes pontuais | 1 cada | Casas Bahia (`__lookupSetter__`, `window.toString`), UEFA (`Iterator.from`), CBC (`WebAssembly`), FIFA (`String.prototype.toLocaleString`), Itaú (`Class constructor 'Ip' cannot be invoked without 'new'`), Quanta (`arguments.callee`), Scientific American (`reading 'configurable'`) | Verificar caso a caso. |
| 17 | `IMAGE_UNSUPPORTED_FORMAT` com assinatura `52 30 6c 47` ("R0lG" = base64 de "GIF") | 1 | Shopify | Possível `data:` URL em base64 não decodificada antes da detecção de formato. |

### Mensagens pouco claras (melhorar diagnóstico)
- O resumo `Warnings:` do CLI omite `medium` que só aparecem em `LUMEN_LOG_DIR` (ver acima); páginas brancas deveriam gerar um aviso explícito.
- `new target (undefined) (undefined) is not a constructor`: não diz qual expressão foi usada como construtor.
- `'bt' is not a function (binding type string)` / `'cr' is not a function (binding type boolean)` / `'d' is not a function`: nomes minificados sem indicar o objeto dono.
- `IMAGE_UNSUPPORTED_FORMAT: unknown signature ...` não informa a URL quando é imagem embutida nem se o conteúdo parece HTML/base64.
- `cannot call method 'call' on non-object value (undefined)`: não informa a expressão cujo resultado é `undefined`.

### Itens externos / não-bug e limites
- **HTTP/TLS/anti-bot:** `kotaku.com` e `etymonline.com` 403 (Cloudflare challenge); `fsf.org` `TLS_HANDSHAKE_FAILED`; `bb.com.br` desafio Cloudflare + meta refresh; `unesp.br`/`fiocruz.br` timeout de cabeçalhos (rede).
- **Subrecursos externos:** HTTP 404/403/451/502/503 em imagens, fontes e scripts (Bradesco, Prisma, Quanta, Lonely Planet, Spiegel, Embraer, Corriere, Variety, Itaú etc.); `INSERTED_SCRIPT_HTTP_STATUS` 403/404/502/503; preflight CORS 403/404.
- **Limites intencionais:** `IMAGE_WIDTH` 4096 px (NFL, Nubank, R7, Unesp), `WEB_FONTS` 512 (MarketWatch, Smithsonian), `SELECTORS_PER_RULE` 1024 (Ubuntu), `SHADOW_BLUR_PX` 64, `MEDIA_NOT_SUPPORTED` (`play()` sem fonte suportada, 19 sites), Service Workers e IndexedDB não suportados, `pushManager` ausente (IGN).
- **Erros do próprio site / terceiros:** `lance.com.br` "Erro 500"; `mlb.com` "Application error"; telas anti-adblock de Tom's Hardware/PC Gamer; `smithsonianmag.com` `$ is not defined`; `suno.com.br` `gtag is not defined`; `bradesco` `textobusca`/`Swiper` não definidos; `petrobras` `classList` de `input` nulo; `engadget` `button.addEventListener` em `null`; `spiegel` `_x_teleportBack` em `null`; FIFA/Casas Bahia métodos aleatórios em `iterator` (padrão de anti-bot, como NBA no lote anterior).

## Correções aplicadas — Onda 1 do 4º lote (2026-12-28)

### Bug #34 — Lacuna de visibilidade de erros `medium+` no `lumen-cli` e nota de página branca
- **Causa raiz:** `lumen-cli` exibia apenas `RenderOutput.warnings`, omitindo erros `medium+` gravados diretamente via `lumen_error::record(...)` (como `CONSOLE_ERROR`, `SCRIPT_UNHANDLED_REJECTION`, `SCRIPT_LISTENER_ERROR`, `SCRIPT_SYNTAX_ERROR`, `JSON_SYNTAX_ERROR` e erros em threads worker).
- **Correção:** Adicionado `ScopedErrorCapture` em `crates/lumen-error/src/logger.rs` (exportado em `crates/lumen-error/src/lib.rs`), integrado a `run_render` com deduplicação `merge_captured_errors` e nota de possível página em branco (`>= 100` nós DOM e `<= 10` caixas) em `crates/lumen-cli/src/main.rs`, além de contexto sanitizado `embedded image data:...` em `crates/lumen-engine/src/net_loader/live_images.rs`.
- **Verificação (`--release`):** `variety.com` passou de `Warnings: 3` (ocultando 15 erros `medium` do `.jsonl`) para `Warnings: 18 (16 unique)` + nota explícita de página em branco (`7176 nodes, 7 boxes`).

### Bug #35 — Nintendo: `KeyframeEffect is not defined` / página branca
- **Causa raiz:** `KeyframeEffect`, `DocumentTimeline` e `document.timeline` não existiam e `Animation`/`AnimationEffect` eram stubs de construtor ilegal em `prelude/web.js`.
- **Correção:** Implementados `DocumentTimeline`, `AnimationEffect`, `KeyframeEffect` e `Animation` construtíveis em `crates/lumen-script/src/prelude/dom.js` (removendo os stubs de `crates/lumen-script/src/prelude/web.js`) e conectado `Element.prototype.animate`.
- **Verificação (`--release`):** `nintendo.com` saiu de página em branco (`11.864 nós / 7 caixas`, 10+ `CONSOLE_ERROR` de `KeyframeEffect` e `client-side-exception`) para **página completa renderizada (`12.198 nós / 4.262 caixas`, 12,1 s, 0 erros de `KeyframeEffect`)**.

### Bug #36 — `fetch` / `Response`: `body stream already read` (6 sites)
- **Causa raiz:** O getter `body` em `crates/lumen-script/src/prelude/web.js` marcava `owner.__lib_used = true` dentro de `start(controller)` ao apenas inspecionar `response.body`, fazendo chamadas subsequentes a `.text()`/`.json()`/`.clone()` rejeitarem.
- **Correção:** Removido `owner.__lib_used = true` de `get body()`, passando a marcar uso somente quando o stream é efetivamente perturbado (`getReader()` / `cancel()` / `tee()` / `pipeTo()`), e adicionado `tee()` em `Response.prototype.clone()`.
- **Verificação (`--release`):** `body stream already read` zerado em `variety.com`, `rollingstone.com` e `correiobraziliense.com.br`.

### Bug #37 — `MutationObserver.observe expects a DOM node target` (5 sites)
- **Causa raiz:** `call_mutation_observer_method` em `crates/lumen-script/src/dom_api.rs` aceitava apenas `ScriptValue::Element` e `ScriptValue::Object` com tag `document`, rejeitando documentos criados por script (`DOMParser`, `createHTMLDocument`, `iframe.contentDocument`) armazenados em `ObjectRef` com `__lib_holder`.
- **Correção:** Estendido `MutationObserver.observe` para resolver `Object`/`ObjectRef` com tag `document` ou propriedade `__lib_holder`.
- **Verificação (`--release`):** `MutationObserver.observe expects a DOM node target` zerado em `pcgamer.com`, `correiobraziliense.com.br` e `nintendo.com`.

### Bug #38 — Americanas: `speechSynthesis.getVoices` em `undefined` (×93)
- **Causa raiz:** `SpeechSynthesisUtterance` existia em `prelude/web.js`, mas `SpeechSynthesis` e `window.speechSynthesis` não estavam expostos.
- **Correção:** Implementado `SpeechSynthesis` e exposto `window.speechSynthesis` em `crates/lumen-script/src/prelude/web.js`.
- **Verificação (`--release`):** `americanas.com.br` caiu de **98 avisos (93× `getVoices`)** para **0 avisos** (`793 nós / 330 caixas`, 3,9 s).

### Bug #39 — Caixa (`caixa.gov.br`): `HTTP_REDIRECTS` 21 > 20 com `Set-Cookie: security=true`
- **Causa raiz:** `HttpClient::request_parsed` em `crates/lumen-net/src/http.rs` descartava cabeçalhos `Set-Cookie` retornados em respostas `30x` durante o laço de redirecionamento.
- **Correção:** Mantido um `CookieJar` por cadeia de redirecionamento em `HttpClient::request_parsed` que armazena `Set-Cookie` de cada salto `30x` e reenvia os cookies elegíveis no salto seguinte via `merge_cookie_header` (respeitando integralmente regras de domínio, caminho, `Secure`, `SameSite`, origem cruzada e `ResourceLimits`).
- **Verificação (`--release`):** `caixa.gov.br` saiu de **falha `HTTP_REDIRECTS` (21 > 20)** para **exit `0`, `4.668 nós / 1.299 caixas` em 5,5 s**.

### Bug #40 — Webpack `eval`: `__webpack_require__ is not defined` (3 sites)
- **Causa raiz:** Toda chamada `eval(...)` em `lumen-script` era despachada como `indirect_eval` (`run_in_global_scope`), ignorando o escopo léxico da função chamadora.
- **Correção:** Implementado `direct_eval` em `crates/lumen-script/src/vm/scripts.rs`, despachado em `call_named` (`crates/lumen-script/src/vm/eval.rs`) quando `eval(...)` é chamado diretamente, e adicionado bailout no compilador de bytecode (`crates/lumen-script/src/bytecode/compiler.rs`) para funções com `eval(...)` direto.
- **Verificação (`--release`):** `__webpack_require__ is not defined` zerado em `omelete.com.br` (`4.069 nós / 1.063 caixas`, 0 erros de script) e `pcgamer.com`.

### Nota sobre Shopify (`IMAGE_UNSUPPORTED_FORMAT` `52 30 6c 47`)
- Confirmado nos logs `.jsonl` que a URL é o endpoint HTTP `https://gtm.shopify.com/_/set_cookie` (não uma `data:` URL): o servidor externo responde com texto base64 cru (`R0lG...`) em vez de bytes GIF binários.

## Correções da Onda 2 (4º lote) — **RESOLVIDAS na árvore de trabalho (`changelog/0.16.5/`)**

### Bug #41 — `arguments.callee` ausente em funções não-estritas (GameSpot, CBC, Pitchfork, Quanta Magazine)
- **Causa raiz:** `call_user_fn_with_this` em `crates/lumen-script/src/vm/calls.rs` criava `arguments` como `JsArray::of_kind(..., ArrayKind::Arguments)` sem definir `callee`. No Parse.ly (`i.extend = arguments.callee`), `InteractionType.extend` virava `undefined` (`property 'extend' is not a function`); no MathJax (Quanta), `arguments.callee.Init` falhava.
- **Correção:** Definida a propriedade nomeada não-enumerável `callee` apontando para `fn_id` no objeto `arguments` de funções não-estritas em `crates/lumen-script/src/vm/calls.rs`. Teste `non_strict_arguments_callee_returns_current_function_and_is_non_enumerable`.
- **Verificação (`--release`):** `pitchfork.com` caiu de **18 medium → 0 avisos** (`2.068 nós / 1.366 caixas`, 4,7 s); `gamespot.com` caiu de **4 → 2 avisos** (`4.267 nós / 1.569 caixas`, `extend` zerado); `cbc.ca` caiu de **33 → 12 avisos** (`extend` zerado); `quantamagazine.org` zerou `arguments.callee.Init`.

### Bug #42 — Atribuição `super.prop = valor` entrava em recursão infinita (`swift.org`)
- **Causa raiz:** `expr_to_assign_target` em `crates/lumen-script/src/parser.rs` convertia `Expr::SuperMember` / `Expr::SuperIndex` para `AssignTarget::Member { object: Expr::This, ... }`, fazendo `set speed(t) { super.speed = t; }` (anime.js) chamar `this.speed = t` recursivamente até estourar `SCRIPT_CALL_DEPTH` (10.001).
- **Correção:** Adicionados `AssignTarget::SuperMember` e `AssignTarget::SuperIndex` em `ast.rs`, `parser.rs`, `suspend.rs` e `bytecode/compiler.rs`, `Place::SuperProperty` em `vm/assignment.rs`, e `write_super_member` em `vm/eval.rs` invocando o setter da superclasse com `this` como receptor. Teste `super_property_assignment_invokes_superclass_setter_without_recursing`.
- **Verificação (`--release`):** `swift.org` caiu de **2 medium (`SCRIPT_CALL_DEPTH`) → 0 avisos** (`1.458 nós / 489 caixas`, 1,17 s).

### Bug #43 — `iframe.contentWindow` cross-origin retornava `undefined` em vez de `SecurityError` (`atptour.com`, timeout + 86.828 erros)
- **Causa raiz:** Em `crates/lumen-script/src/prelude/documents.js`, o proxy `contentWindow` de um `<iframe>` não-vazio (`!blank`) retornava `undefined` ao ler `.document` em vez de lançar `DOMException("SecurityError")` (HTML Living Standard §7.2.2). No `EnvironmentPurifier` do `atptour.com`, `new e(t.contentWindow.document && t.contentWindow)` recebia `undefined`, caía no default `t = window`, encontrava o mesmo `<iframe>` novamente e recursava 86.828 vezes até estourar o timeout de 35 s.
- **Correção:** Restringidas as propriedades acessíveis no proxy `contentWindow` cross-origin às permitidas pela especificação HTML §7.2.2, lançando `DOMException("SecurityError")` para propriedades restritas como `document`. Teste atualizado em `document_tests.rs` (`frames_of_other_pages_hide_their_document`).
- **Verificação (`--release`):** `atptour.com` saiu de **TIMEOUT (>35 s) com 86.828 `SCRIPT_CALL_DEPTH`** para **exit `0` em 6,70 s (`3.500 nós / 704 caixas`, 0 `SCRIPT_CALL_DEPTH`)**.

### Bug #44 — `Element.prototype.setAttributeNodeNS` / `getAttributeNodeNS` ausentes (`scientificamerican.com`)
- **Causa raiz:** `prelude/dom.js` definia `getAttributeNode`, `setAttributeNode` e `removeAttributeNode`, mas omitia `setAttributeNodeNS` e `getAttributeNodeNS`, fazendo `Object.getOwnPropertyDescriptor(Element.prototype, "setAttributeNodeNS")` retornar `undefined` (`reading 'configurable' of e`).
- **Correção:** Adicionados `getAttributeNodeNS` e `setAttributeNodeNS` em `crates/lumen-script/src/prelude/dom.js`. Teste `element_attribute_node_ns_methods_and_descriptors_exist`.
- **Verificação (`--release`):** `reading 'configurable' of e` zerado em `scientificamerican.com`.

### Bug #45 — Métodos de `IntersectionObserver` / `ResizeObserver` / `PerformanceObserver` / `ReportingObserver` ilegíveis como propriedades (`uefa.com`)
- **Causa raiz:** `HostBuiltin::NoopObserver` retornava um objeto host sem métodos de protótipo legíveis como propriedades, fazendo `u.observe.bind(u)` falhar com `cannot call method 'bind' on non-object value (undefined)`.
- **Correção:** Substituídos por classes completas em `crates/lumen-script/src/prelude/web.js` com métodos de protótipo `observe`, `unobserve`, `disconnect` e `takeRecords` (além de `PerformanceObserver.supportedEntryTypes`). Teste `observers_expose_bindable_prototype_methods`.
- **Verificação (`--release`):** `u.observe.bind` zerado em `uefa.com`, e os nós DOM subiram de `4.360` para `7.127`.

### Bug #46 — APIs padrão ausentes (`window.toString`, `__lookupGetter__`/`__lookupSetter__`, `Iterator.from`, `String.prototype.toLocaleString`) e fallback de `Object.prototype` em objetos host
- **Causa raiz:** (a) `call_host_object_method` para `"window"` em `dom_api.rs` não tratava `toString`/`toLocaleString`/`valueOf`; (b) `prelude/language.js` não expunha `Iterator.from` (ES2025) nem os métodos Annex B `Object.prototype.__lookupGetter__`/`__lookupSetter__`/`__defineGetter__`/`__defineSetter__`; (c) `vm/object_methods.rs` não consultava `object_prototype_member` para `ScriptValue::Object(pairs)` (como `XMLHttpRequest.prototype`); (d) `vm/primitive_methods.rs` e `vm/setup.rs` omitiam `toLocaleString` em `String.prototype`.
- **Correção:** Implementadas as 4 APIs e o fallback em `dom_api.rs`, `prelude/language.js`, `vm/object_methods.rs`, `vm/primitive_methods.rs` e `vm/setup.rs`. Teste `window_to_string_lookup_accessors_iterator_from_and_string_to_locale_string`.
- **Verificação (`--release`):** `casasbahia.com.br` caiu de **52 → 25 avisos** (todos os 23 `window.toString` e `XMLHttpRequest.prototype.__lookupSetter__` zerados); `uefa.com` zerou `Iterator.from is not a function`.

### Itens do 4º lote já resolvidos pela Onda 1 ou confirmados como externos / anti-bot
- **Já resolvidos pela Onda 1 (verificados em `--release`):**
  - **PMC (`rollingstone.com`, `hollywoodreporter.com`):** saíram de página branca (5–7 caixas) para **`5.799 nós / 1.223 caixas` (0 erros de script)** no Rolling Stone e **`6.846 nós / 1.584 caixas`** no Hollywood Reporter.
  - **`initializeSegments` (`cnet.com`, `zdnet.com`):** **0 avisos** em ambos (`5.312 nós / 1.327 caixas` no CNET; `3.792 nós / 1.020 caixas` no ZDNet).
  - **`unexpected end of JSON input` (`dictionary.com`):** **0 avisos** (`1.191 nós / 296 caixas`).
  - **`nfl.com`:** **0 erros de script** (`2.998 nós / 1.171 caixas`; apenas `IMAGE_WIDTH` > 4096 intencional).
  - **`adorocinema.com`:** **0 erros de script** (`3.243 nós / 1.460 caixas`; `U+FFFD` não se reproduziu, restando apenas imagem 404 externa e `MEDIA_NOT_SUPPORTED`).
- **Confirmados como anti-bot externo (Akamai Bot Manager — não contornar):**
  - `banco.bradesco` (`external script #3`, `28 nós / 2 caixas`), `casasbahia.com.br` (`external scripts #29/#30`), `fifa.com` (`external script #7`, `67 nós / 3 caixas`): todos executam payloads VM ofuscados do Akamai Bot Manager (`calling LH/J7/CR(...)[...].apply/call`).
- **Confirmado como recurso externo:**
  - `letras.mus.br` (`PNG_BAD_CRC` em imagem embutida: `expected 0x027e01e5, got 0x43748186`) — CRC corrompido no chunk `IDAT` do PNG servido pela página (além de Akamai bloquear `curl` padrão com 403).

## Correções da Onda 3 (residuais do 4º lote) — **RESOLVIDAS na árvore de trabalho (`changelog/0.16.5/`)**

### Bug #47 — `dispatchEvent()` síncrono aninhado disparava `run_inserted_scripts` antes do retorno do chamador (`scientificamerican.com`)
- **Causa raiz:** Em `crates/lumen-script/src/vm/events.rs`, o ramo aninhado de `dispatchEvent` (`call_depth > 0 || !active_origins.is_empty()`) chamava `run_queued_microtasks`, que por sua vez chamava `run_inserted_scripts(doc)` em `vm/promises.rs`. No `sciam-C9xNaySQ.js`, `document.body.appendChild(_); G("script-loadstart", u); d = ie(...)` executava o script inserido e disparava `_.onload` (`y()`) dentro de `dispatchEvent`, chamando `d()` antes de `d = ie(...)` ser atribuído.
- **Correção:** Adicionado `run_queued_microtasks_without_scripts` em `crates/lumen-script/src/vm/promises.rs` e usado no ramo aninhado de `dispatchEvent` em `crates/lumen-script/src/vm/events.rs`. Teste `nested_dispatch_event_does_not_run_inserted_scripts_synchronously`.
- **Verificação (`--release`):** todos os 6 erros/rejeições de `'d' is not a function` em `scientificamerican.com` foram zerados.

### Bug #48 — `new Date(existingDate)` retornava `NaN` e métodos desconhecidos em `Number`/`Boolean` não lançavam `TypeError` (`scientificamerican.com` / Osano)
- **Causa raiz:** (a) `HostBuiltin::Date` em `crates/lumen-script/src/vm/calls.rs` convertia `[value]` com `value.to_number()`, fazendo `new Date(existingDate)` retornar `NaN`; (b) `number_method` e `bool_method` em `crates/lumen-script/src/vm/primitive_methods.rs` retornavam `Ok((ScriptValue::Undefined, None))` para métodos desconhecidos em vez de lançar `TypeError`. No Osano (`osano.js`), `try { n = Math.round(e.getTime() / 100) } catch { n = e }` com `e` numérico recebia `undefined` em vez de entrar no `catch`, gerando `NaN` no bitstring TCF (`InvalidBitStringError`).
- **Correção:** Tratado clone de `Date` e coerção `ToPrimitive` em `HostBuiltin::Date` (`vm/calls.rs`), e alterado `number_method` e `bool_method` (`vm/primitive_methods.rs`) para lançarem `TypeError` em métodos desconhecidos. Teste `new_date_clones_date_and_primitive_unknown_methods_throw_type_error`.
- **Verificação (`--release`):** `scientificamerican.com` caiu de **12 avisos (8 únicos) → 2 avisos (2 únicos)** (`1.394 nós / 1.013 caixas`, 4,25 s), zerando todos os `InvalidBitStringError` e `'d' is not a function`.

### Bug #49 — `Error.prototype.stack` usava o rótulo redigido em vez da URL sanitizada do script (`itau.com.br` / Parcel HandTalk)
- **Causa raiz:** `error_stack` em `crates/lumen-script/src/vm/errors.rs` preenchia os quadros com `self.script_name(origin.script)` (`"external script #73 (source ...)"`) em vez da URL do script em `script_sources`. No `handtalk.min.js` (Parcel), `getBundleURL()` analisa `new Error().stack` com regex de URL `https?://...`; sem URL no stack, caía em `"/"`, requisitando `/TranslatorPanel.333332ec.js` e 7 chunks na origem `www.itau.com.br` (retornando 7× HTTP 503).
- **Correção:** Adicionado `stack_frame_location` + `sanitize_stack_url` em `crates/lumen-script/src/vm/errors.rs` (e tornado `ScriptSource::url` `pub(super)` em `vm/error_events.rs`), expondo apenas `scheme://host/path` (removendo credenciais `user:pass@`, query string e fragmento). Teste `error_stack_exposes_sanitized_script_url_without_credentials_or_query`.
- **Verificação (`--release`):** `itau.com.br` caiu de **16 avisos (10 únicos) → 1 aviso (1 único)** (`2.954 nós / 704 caixas`, 3,38 s), zerando todos os **7× HTTP 503** e o `Failed to fetch dynamically imported module: /TranslatorPanel.333332ec.js` (restando apenas erro de configuração GTM do próprio site; `Class constructor 'Ip'` não se reproduziu).

### Bug #50 — `Array.prototype.slice` e `String.prototype.slice` tratavam `end = undefined` como `0` em vez de `length` (`atptour.com` / Splide.js)
- **Causa raiz:** `slice_bounds` em `crates/lumen-script/src/vm/array_methods.rs` e `"slice"` em `crates/lumen-script/src/vm/primitive_methods.rs` usavam `args.get(1).map_or(len, |v| v.to_number() as isize)`. Quando `end` era explicitamente `undefined` (como em `Array.prototype.slice.call(arguments, 1, undefined)` no Splide.js), `Undefined.to_number()` produzia `NaN` → `0`, retornando `[]`/`""`. Isso quebrava `zh = Sh(Ch, "string")` no Splide.js, fazendo `".splide"` chegar a `e.getAttribute("aria-label")`.
- **Correção:** Tratados `None | Some(ScriptValue::Undefined)` como `0`/`len` e tratados `NaN`/`±Infinity` conforme ECMAScript em `vm/array_methods.rs` e `vm/primitive_methods.rs`. Teste `array_and_string_slice_treat_undefined_end_as_length`.

### Bug #51 — Métodos de `MediaQueryList` não eram legíveis como propriedades para `.bind()` (`atptour.com` / Splide.js)
- **Causa raiz:** Ao avançar para `this.gallery.mount()` após o Bug #50, o Splide.js executou `mql.removeListener.bind(mql)`. O objeto host `"media_query_list"` despachava `addListener`/`removeListener`/`addEventListener`/`removeEventListener`/`dispatchEvent` em `call_host_object_method`, mas não os expunha na leitura de propriedade em `vm/members.rs`.
- **Correção:** Adicionados os 5 nomes a `THIS_METHODS` (`crates/lumen-script/src/vm/natives.rs`) e resolvidos para `"media_query_list"` em `crates/lumen-script/src/vm/members.rs`. Teste `media_query_list_methods_are_readable_and_bindable`.
- **Verificação (`--release`):** `atptour.com` zerou `unknown string method 'getAttribute'` e `t.removeListener.bind`, subiu de **3.489 nós / 701 caixas → 3.913 nós / 964 caixas** (+424 nós, +263 caixas) e caiu de 10,29 s para **7,39 s**.

### Itens da Onda 3 confirmados como comportamento legítimo do site / externo / anti-bot
- **`variety.com` (`7.620 nós / 15 caixas`, 0 erros de script):** confirmado que o HTML/CSS renderiza **6.249 nós / 1.639 caixas** sem scripts; em visita sem cookies, `atlas-setup-ads.js` (`pmc-adm-v2`) verifica o cookie `pmc_adm_interstitial_ck`, adiciona `body.classList.add("interrupt-ads")` (que ativa a regra CSS `body.interrupt-ads>*{display:none}` de `_static/??-...`), exibe `#pmc-adm-interrupts-container` e inicia um `setInterval(..., 1000)` para remover o intersticial ao fim da contagem. Além disso, `variety_vip.js` retorna HTTP 404 externo e 3 scripts de terceiros retornam HTTP 403/502.
- **`cbc.ca`:**
  - `external script #30` (`https://www.cbc.ca/akam/13/1126cbcf`, 26.706 bytes, `new target (undefined) is not a constructor`): confirmado como payload ofuscado do **Akamai Bot Manager** (não contornar).
  - `external script #11` (`https://api.receptivity.io/v1/publisher/.../connector/p.js`, 24.092 bytes, `WebAssembly is not defined`): loader `wasm-bindgen` que acessa `WebAssembly.instantiateStreaming`/`WebAssembly.instantiate` sem guard `typeof WebAssembly`. Não foi adicionado stub falso de `WebAssembly` porque expor `WebAssembly` sem runtime Wasm quebraria a feature-detection padrão (`typeof WebAssembly === "object"`) de bibliotecas com fallback em JS puro.
