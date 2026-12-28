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
