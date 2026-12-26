# Bugs encontrados no Lumen (2026-12-25)

Levantamento feito a partir do lote de 17 sites (`C:\Users\Admin\AppData\Local\Temp\lumen-batch-20261225`, commit base `00c5119`) e da investigação da Twitch.
As duas frentes implementadas hoje (fontes variáveis `fvar`/`gvar`/`avar`/`HVAR` e compilador de bytecode JS) já foram commitadas na `main` em `084022c`.

Ao corrigir cada item abaixo, seguir `AGENTS.MD`:
- Corrigir a causa raiz no motor (sem hack por site).
- Adicionar teste mínimo local e determinístico reproduzindo o bug.
- Atualizar `changelog/0.16.3/en.md` e `changelog/0.16.3/pt-BR.md` na mesma mudança.
- Rodar `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` e `cargo build --workspace`.

---

## 1. `for..in` retorna vazio em `Object.create(null)` (causa do menu lateral vazio na Twitch)

- **Crate:** `crates/lumen-script`
- **Impacto:** O GraphQL `sideNav` da Twitch devolve os `ShelfEdge` completos (`__typename`, `cursor`, `node`). O Apollo normaliza cada `ShelfEdge` em um objeto com protótipo nulo (`Object.create(null)`) com todas as chaves enumeráveis. Ao iterar/copiar esse objeto com `for..in`, `cursor` e `node` somem e sobra apenas `{ __typename: "ShelfEdge" }`, disparando `cannot read properties of undefined (reading 'id' of e.node)` e deixando o menu lateral vazio.
- **Reprodução mínima:**
  ```js
  var n = Object.create(null);
  n.a = 1;
  n.b = 2;
  var r = [];
  for (var k in n) r.push(k);
  // Atual no Lumen: r = []
  // Esperado: r = ["a", "b"]
  ```
- **Observação:** `Object.keys(n)` e `Object.assign({}, n)` enxergam `["a", "b"]` normalmente, e `{ __proto__: null, c: 3 }` funciona no `for..in`.
- **Onde olhar:** execução de `Stmt::ForIn` / `enumerable_keys` (`crates/lumen-script/src/vm/exec.rs`), `own_enumerable_keys` (`crates/lumen-script/src/vm/objects.rs`) e criação de objetos com protótipo nulo em `Object.create(null)`.

---

## 2. Métodos de `Storage` inacessíveis como propriedade (10 erros `medium` — BBC e Guardian)

- **Crate:** `crates/lumen-script` (`crates/lumen-script/src/dom_api.rs`, linhas 2478–2486)
- **Impacto:** O getter de propriedades de `Storage` (`localStorage` / `sessionStorage`) retorna `undefined` para qualquer chave que não seja `length` (ou chaves armazenadas), fazendo scripts que acessam métodos dinamicamente — como `localStorage[method].apply(...)` no script de consentimento da Sourcepoint (BBC e Guardian) — falharem.
- **O que corrigir:** Expor os métodos da interface `Storage` (`getItem`, `setItem`, `removeItem`, `clear`, `key`) quando lidos como propriedade no objeto `Storage` (ou via protótipo `Storage.prototype`), preservando a precedência padrão da especificação Web Storage.
- **Reprodução mínima:**
  ```js
  typeof localStorage.getItem === "function"
  typeof localStorage["setItem"] === "function"
  localStorage["setItem"].apply(localStorage, ["k", "v"]);
  localStorage["getItem"].apply(localStorage, ["k"]) === "v";
  ```

---

## 3. `fetch()` ignora `mode: "no-cors"` (16 erros `medium` — Guardian)

- **Crate:** `crates/lumen-script` / camada de rede (`fetch`)
- **Impacto:** Requisições `fetch(url, { mode: "no-cors" })` (como a telemetria `ophan.theguardian.com` no Guardian) são rejeitadas por checagem de CORS como se fossem `mode: "cors"`.
- **O que corrigir:** Respeitar `mode: "no-cors"` segundo a Fetch Standard: enviar a requisição sem exigir cabeçalhos CORS na resposta e retornar uma resposta opaca (`type: "opaque"`, `status: 0`, `ok: false`, corpo e cabeçalhos inacessíveis ao script).
- **Reprodução mínima:** teste local com servidor HTTP de teste sem cabeçalho `Access-Control-Allow-Origin` verificando que `fetch(url, { mode: "no-cors" })` resolve com resposta opaca em vez de rejeitar.

---

## 4. SVGs grandes recusados pelo limite de 4096 px de bitmap (23 erros `medium` — Cloudflare)

- **Crate:** decodificação/rasterização de imagem SVG (`lumen-image` / `lumen-layout` / `lumen-render`)
- **Impacto:** SVGs cujo `viewBox` ou tamanho intrínseco ultrapassa 4096 px em alguma dimensão são rejeitados com erro pelo limite de bitmap de 4096 px, mesmo quando renderizados em caixas pequenas na página (23 erros na Cloudflare).
- **O que corrigir:** Manter o limite de 4096 px para dimensões de bitmap (`ResourceLimits`, que é intencional), mas rasterizar SVGs no tamanho exibido/alvo (respeitando o limite máximo de 4096 px na saída rasterizada) em vez de recusar o SVG por causa do tamanho intrínseco/viewBox.
- **Reprodução mínima:** SVG com `viewBox="0 0 8000 8000"` desenhado em um `<img>` de `200x200` deve renderizar sem erro e sem exceder o teto de 4096 px.

---

## 5. `PerformanceEntry.prototype.toJSON` ausente (2 erros `medium` — BBC)

- **Crate:** `crates/lumen-script` (Performance API)
- **Impacto:** Chamadas a `entry.toJSON()` em entradas de performance (como `PerformanceNavigationTiming` no SpeedCurve LUX da BBC) falham porque `toJSON` não existe no protótipo/objeto da entrada.
- **O que corrigir:** Implementar `toJSON()` em `PerformanceEntry` (e subtipos como `PerformanceNavigationTiming` / `PerformanceResourceTiming`), retornando um objeto plano serializável com os campos padrão (`name`, `entryType`, `startTime`, `duration` e campos específicos do subtipo).
- **Reprodução mínima:**
  ```js
  var nav = performance.getEntriesByType("navigation")[0];
  typeof nav.toJSON === "function" && typeof JSON.stringify(nav.toJSON()) === "string";
  ```

---

## 6. Preflight CORS rejeita `POST` quando `Access-Control-Allow-Methods` está ausente (2 erros `medium` — Microsoft)

- **Crate:** camada de rede / validação de CORS
- **Impacto:** Requisições `POST` com preflight (ex.: `browser.events.data.microsoft.com`) são rejeitadas quando a resposta do `OPTIONS` não inclui `Access-Control-Allow-Methods`, mesmo `POST` sendo um método CORS-safelisted segundo a Fetch Standard.
- **O que corrigir:** Na verificação de preflight CORS, aceitar métodos CORS-safelisted (`GET`, `HEAD`, `POST`) mesmo quando `Access-Control-Allow-Methods` estiver ausente na resposta do preflight (mantendo a exigência para métodos fora dessa lista, como `PUT`/`DELETE`/`PATCH`, e mantendo todas as demais verificações de origem e cabeçalhos).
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