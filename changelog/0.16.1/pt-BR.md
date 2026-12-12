# 0.16.1

## Novas funcionalidades

- Scripts podem usar `document.createTreeWalker`, `document.createNodeIterator`, `document.implementation`, `document.head`, `document.dispatchEvent` e propriedades padrão do documento (`readyState`, `visibilityState`, `defaultView`, `location`, `nodeType`, `nodeName`).
- Elementos expõem `cloneNode`, `querySelector`/`querySelectorAll`, `getElementsByTagName`/`getElementsByClassName`, `matches`, `closest`, `replaceChild`, `getRootNode`, `attachShadow`, `dispatchEvent`, `template.content`, `ownerDocument` e propriedades de navegação entre filhos e irmãos.
- Adicionados built-ins globais de JavaScript: `Number` (`MAX_SAFE_INTEGER`, `MIN_SAFE_INTEGER`, `isFinite`, `isNaN`, `isInteger`, `isSafeInteger`, `parseInt`, `parseFloat`), `encodeURI`/`decodeURI`, `encodeURIComponent`/`decodeURIComponent`, `atob`/`btoa`, `String.fromCharCode`/`fromCodePoint`, `Math.random` e demais métodos de `Math`, `MessageChannel`, `DOMParser`, `DataView` e construtores padrão de eventos DOM (`MouseEvent`, `KeyboardEvent`, `PointerEvent`, etc.).
- Suporte a `[Symbol.iterator]` em `Set`, `Map`, `Array`, `String` e iteradores, além de `set`/`subarray` para TypedArrays e métodos adicionais em `String.prototype` (`codePointAt`, `padStart`, `padEnd`, `trimStart`/`trimEnd`, `at`, `concat`, `localeCompare`, `normalize`).
- Novo preset `ResourceLimits::browsing()` com limites maiores para páginas reais. Agora é o padrão de `RenderOptions` e da CLI.

## Melhorias

- `lumen-cli render` imprime cada aviso, em vez de apenas a contagem.

- Os avisos de JavaScript identificam o script do documento que falhou e trazem mais detalhes quando uma chamada a um método ou função falha.
- Quando um script externo da página não pode ser carregado, o log de erros agora registra que ele foi pulado e não rodou.

## Correções

- Corrigidas a perda do receptor em chamadas como `objeto[chave]()` e a recursão após a substituição de métodos estáticos nativos. `Array.from` agora lê objetos com índices e comprimento e chama a função de transformação com o índice e o receptor.
- Gravações em listas aninhadas agora persistem, inclusive em filas com índices esparsos. Construtores vinculados preservam o protótipo e os argumentos originais.
- Scripts podem clonar o conteúdo de modelos dinâmicos e inserir fragmentos na ordem correta. `customElements.whenDefined` aguarda o construtor correspondente. O perfil de navegação aceita fragmentos HTML maiores. `Object.getPrototypeOf` agora encontra o pai direto dos protótipos de classes derivadas.
- Links relativos usam o endereço do documento como base. Scripts podem manipular atributos com namespaces XLink e XML. Temporizadores aninhados em sequência agora aguardam o avanço do relógio do navegador.
- Chamadas indiretas como `(0, fn)(valor)` agora executam a função selecionada. Chamadas recursivas mantêm suas próprias variáveis `var` mesmo quando o ramo da declaração não é executado. Scripts podem capturar erros de JSON como `SyntaxError`.
- Elementos de áudio e vídeo agora expõem métodos básicos de carregamento, estado de pausa e consulta de formatos. A reprodução continua indisponível.
- A construção com uma função vinculada por `bind` agora cria uma instância do construtor original. Scripts grandes recebem mais espaço de pilha no carregamento do documento. O JavaScript agora decodifica escapes hexadecimais e Unicode, retorna grupos numerados em `exec` e `match` sem a opção global, expõe métodos de leitura de datas em UTC e aceita temporizadores periódicos.
- Scripts podem encontrar elementos em componentes antes de inseri-los na página. As consultas em elementos agora percorrem apenas a subárvore relevante.
- `this` no escopo global resolve para `window`, funções vinculam `arguments`, declarações `var` têm escopo de função (não de bloco) e objetos comuns recorrem a `Object.prototype.toString`/`hasOwnProperty`.
- Métodos estáticos de `Object`, `Number` e `Array`, assim como métodos de protótipo de `String`, `RegExp`, `Function`, `Element` e `Document`, podem ser lidos e chamados como funções; métodos de `Array.prototype` aceitam objetos array-like e strings; `Array.raw` é exposto para tagged template literals.
- `Object.defineProperties` aplica descritores (incluindo getters estáticos de classe), `Object.getPrototypeOf` percorre a cadeia de protótipos corretamente (corrigindo `isPlainObject` do Redux) e `Object.create`/`goog.inherits` preservam cadeias vivas de protótipos entre subclasses.
- Objetos JavaScript preservam propriedades e métodos quando são compartilhados entre funções. Isso corrige scripts que registram métodos em um objeto compartilhado e os chamam depois.
- Closures preservam as variáveis do escopo em que foram declaradas, mesmo quando quem as chama usa variáveis com os mesmos nomes.
- Métodos de arrays como `push` preservam alterações quando o array está em uma propriedade de objeto ou em um índice aninhado.
- Elementos do DOM podem chamar métodos instalados em `Element.prototype` por scripts de compatibilidade.
- Scripts podem ler e passar adiante métodos de `Math` implementados pelo motor, como `Math.abs`, como valores de função.
- Nós do DOM preservam propriedades atribuídas pelos scripts da página, e documentos, fragmentos e nós de texto podem chamar métodos dos respectivos protótipos.
- Literais de array podem ter posições vazias. Leituras por índice, enumeração e callbacks tratam essas posições de forma diferente de valores `undefined` explícitos.
- Funções preservam as propriedades atribuídas a elas quando outra parte do script chama a mesma função ou lê essas propriedades.
- Scripts do DOM podem inserir ou mover um filho antes de um irmão e usar os métodos nativos de Node em funções que os substituem no protótipo.
- Métodos de array podem ser lidos como funções e usados com call ou apply, inclusive para alterar arrays guardados em propriedades aninhadas.
- Scripts podem ler propriedades CSS computadas pelo motor com getComputedStyle e guardar ou vincular o método nativo contains.
- Scripts podem usar as funções globais isNaN e isFinite para conferir a conversão numérica.
- Scripts de longa duração não esgotam mais por engano o orçamento de memória de scripts. A memória agora é devolvida quando uma variável, propriedade ou campo de objeto é sobrescrito e quando as variáveis locais de uma função deixam de ser alcançáveis. Antes, cada atribuição era contada para sempre, e aplicações grandes, como o bundle principal do YouTube, paravam no meio.
- `JSON.parse` e `JSON.stringify` podem ser guardados e chamados como valores de função (por exemplo, `var stringify = window.JSON.stringify`). Antes, lidos dessa forma, eles eram `undefined`.
- Laços `for (início; teste; passo)` comuns não gravam mais erros de sintaxe falsos no log de erros.
