# 0.16.5

## Melhorias

- Reutiliza o pool de folhas de estilo já analisadas entre atualizações de layout disparadas por scripts em `ScriptLayout` e reutiliza o buffer de candidatos com caminho rápido de bucket único no índice de seletores do `lumen-css`, reduzindo o custo de recálculo de estilos em páginas grandes.
- Melhora os diagnósticos de `TypeError` de receptor inválido em `HTMLSlotElement.prototype.assignedNodes` / `assignedElements` e `Boolean.prototype.valueOf` / `toString`, informando o tipo ou a tag recebida.
- Omite chaves internas da VM (`__lumen_*`) da prévia `own keys` nos diagnósticos de `TypeError` de método ausente.

- Formata diagnósticos de `TypeError` de método ausente com nome computado vazio como `label[""]` em vez de ponto pendente `label.`.

## Correções

- Move `assignedNodes` e `assignedElements` de `Element.prototype` para `HTMLSlotElement.prototype`, fazendo verificações de recurso e chamadas opcionais em elementos que não são `<slot>` (como `el.assignedElements?.()`) resultarem em `undefined` em vez de lançar erro.
- Expõe os descritores nativos de acesso `state` e `length` e os métodos nativos em `History.prototype`, para que scripts que consultam `Object.getOwnPropertyDescriptor(History.prototype, "state")` recebam o getter nativo.
- Preserva `this` em chamadas opcionais de métodos de `super` (`super.metodo?.()` e `super[chave]?.()`) no `lumen-script`.
- Implementa `Boolean.prototype.valueOf` e `Boolean.prototype.toString` (incluindo receptores encaixotados e subclasses via `Reflect.construct`) e propaga `newTarget` em `Reflect.construct` ao construir superclasses de custom elements, corrigindo a detecção `_isNativeReflectConstruct` do Babel e o upgrade de custom elements transpilados.
- Consulta propriedades herdadas da cadeia de protótipos no operador `in` e em `Reflect.has` para `Array`, `NodeList`, `HTMLCollection` e views binárias (TypedArrays), fazendo verificações como `Symbol.iterator in Object(nodeList)` retornarem `true`.
- Corrige a igualdade frouxa (`==` / `!=`) no `lumen-script` para que `null` e `undefined` só coincidam entre si e nunca sejam iguais a `false`, `0`, `""` ou arrays (corrigindo checagens `x == null` como o validador de tipos do Bootstrap 5).
- Faz `Object.getPrototypeOf` retornar o protótipo nativo real para todos os objetos host (`Map`, `Set`, `WeakMap`, `WeakSet`, `Date`, `RegExp`, `URL`, `Headers`, etc., mantendo `Object.prototype` para `Math` e `JSON`) e para primitivos `Boolean` e `Symbol`, corrigindo bibliotecas como `@hapi/hoek` que clonam coleções com `new (Object.getPrototypeOf(x).constructor)()`.
- Encerra a decodificação de chunks PNG no `lumen-image` ao encontrar um chunk `IEND` vazio válido, evitando falhar com `PNG_TRUNCATED` quando há bytes extras após o `IEND`.
- Remove propriedades próprias armazenadas em `document` e em objetos host singleton (`history`, `performance`, `customElements`, `Math`, `JSON`) ao executar `delete`, permitindo que scripts que encapsulam e removem temporariamente métodos como `document.createElement` restaurem o método herdado do protótipo.
- Suporta decodificação forgiving-base64 da WHATWG (aceitando omissão de padding `=` quando `len % 4` é 2 ou 3) em `atob` e em URLs `data:`, limitando também a alocação do buffer limpo ao teto de bytes configurado.
- Honra a atribuição de `__proto__` em views binárias (TypedArrays e buffers, `ScriptValue::Binary`), corrigindo herança de protótipo em `Uint8Array` e verificações de recurso como `Buffer.TYPED_ARRAY_SUPPORT` do Webpack.
- Implementa `toString`, `toLocaleString` e `valueOf` em nós de elemento DOM no `lumen-script`, retornando a etiqueta padrão `[object <ClassName>]` em vez de lançar erro de método desconhecido.
- Suporta os inicializadores legados de eventos DOM (`initUIEvent`, `initMouseEvent` e `initKeyboardEvent`) em objetos `script_event`, além de `initEvent` e `initCustomEvent`.
- Substitui os stubs de construtor ilegal de `AudioContext` e `webkitAudioContext` em `prelude/web.js` por stubs construtíveis da Web Audio API (além de `OfflineAudioContext`) com `destination`, `createGain`, `createOscillator`, `createBufferSource`, `decodeAudioData`, `resume`, `suspend` e `close`.
- Consulta `Window.prototype` e o `constructor` da classe host (`window.constructor === Window`) antes de cair em `EventTarget.prototype` / `Object.prototype` nas leituras de propriedades de `window`, corrigindo frameworks como Angular/Zone.js que inspecionam `target.constructor.name`.
- Aceita alvos de atribuição arbitrários no lado esquerdo (como `for (obj.k in src)` e `for (arr[i] of src)`) em laços `for..in` e `for..of` no parser do `lumen-script`.
- Mantém as propriedades estáticas legadas de `RegExp` (`RegExp.$1`–`$9`, `input`/`$_`, `lastMatch`/`$&`, `lastParen`/`$+`, `leftContext`/`$\``, `rightContext`/`$'`) limitadas por `max_string_bytes`, retornando string vazia por padrão em vez de `undefined`.
- Inicializa as propriedades globais padrão de handlers de eventos de `window` (`onload`, `onerror`, `onresize`, `onscroll`, `onhashchange`, `onmessage`, etc.) como `null` para que leituras globais diretas não lancem `ReferenceError`.
- Permite que métodos nativos de array apelidados em `Array.prototype` (como `Array.prototype._each = Array.prototype.forEach` do Prototype.js) sejam despachados via `Array.prototype` e resolvidos em leituras de propriedade em vez de falhar com `unknown array method`.
- Consulta expandos antes do campo interno `detail` em objetos `script_event`, garantindo que atribuições `event.detail = ...` em eventos criados via `document.createEvent("Event")` (como no lazysizes) permaneçam legíveis.
- Segue links vivos de re-exportação de módulos ES de forma transitiva em múltiplos saltos (limitado a 16 saltos contra ciclos) em `Scope::get` e `Scope::get_slotted`, corrigindo `ReferenceError` em bindings re-exportados de bundles ESM do Vite/Rolldown.
- Deduplica a contabilização de heap de strings grandes compartilhadas (`JsStr` / `Arc<str>`, `>= 4096` bytes) por identidade de alocação no `lumen-script` (tanto em execução quanto na marcação do GC) e libera imediatamente strings grandes únicas substituídas, evitando que copiar a mesma string em muitas instâncias multiplique `SCRIPT_HEAP_BYTES` sem enfraquecer o limite para alocações distintas.
- Preserva a fatia de código-fonte original de cada função de script (via `Arc<str>` compartilhado por script) em `Function.prototype.toString()` e `String(fn)`, corrigindo scripts que inspecionam ou decodificam o código-fonte de funções.
- Expõe `length`, índices numéricos (`0..length-1`), `item(index)` e aliases padrão com prefixo WebKit (`-webkit-transform`, `-webkit-box-sizing`, `-webkit-appearance`) nos objetos retornados por `getComputedStyle()`, permitindo que `Array.prototype.slice.call(getComputedStyle(el))` retorne a lista de propriedades CSS.
- Marca getters, setters e métodos com nome computado de protótipo em `class` como não-enumeráveis conforme o ES6 (`ClassDefinitionEvaluation`), impedindo que `for..in` e `Object.keys` (como `jQuery.each(this, ...)` durante `super()`) disparem getters de subclasses prematuramente.
- Implementa `attributeFilter`, `attributeOldValue` e `MutationRecord.oldValue` em `MutationObserver`, evitando que observadores filtrados por atributo (como `attributeFilter: ["class"]`) entrem em laço infinito ao mutar atributos não observados como `style`.
