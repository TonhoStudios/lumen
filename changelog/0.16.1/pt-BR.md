# 0.16.1

## Novas funcionalidades

- Scripts podem usar `document.createTreeWalker`, `document.createNodeIterator`, `document.implementation`, `document.head`, `document.dispatchEvent` e propriedades padrão do documento (`readyState`, `visibilityState`, `defaultView`, `location`, `nodeType`, `nodeName`).
- Elementos expõem `cloneNode`, `querySelector`/`querySelectorAll`, `getElementsByTagName`/`getElementsByClassName`, `matches`, `closest`, `replaceChild`, `getRootNode`, `attachShadow`, `dispatchEvent`, `template.content`, `ownerDocument` e propriedades de navegação entre filhos e irmãos.
- Adicionados built-ins globais de JavaScript: `Number` (`MAX_SAFE_INTEGER`, `MIN_SAFE_INTEGER`, `isFinite`, `isNaN`, `isInteger`, `isSafeInteger`, `parseInt`, `parseFloat`), `encodeURI`/`decodeURI`, `encodeURIComponent`/`decodeURIComponent`, `atob`/`btoa`, `String.fromCharCode`/`fromCodePoint`, `Math.random` e demais métodos de `Math`, `MessageChannel`, `DOMParser`, `DataView` e construtores padrão de eventos DOM (`MouseEvent`, `KeyboardEvent`, `PointerEvent`, etc.).
- Suporte a `[Symbol.iterator]` em `Set`, `Map`, `Array`, `String` e iteradores, além de `set`/`subarray` para TypedArrays e métodos adicionais em `String.prototype` (`codePointAt`, `padStart`, `padEnd`, `trimStart`/`trimEnd`, `at`, `concat`, `localeCompare`, `normalize`).
- Shadow DOM: `attachShadow` cria uma shadow root de verdade, desenhada no lugar dos filhos do host. Os filhos normais aparecem pelos elementos `<slot>` (pelo nome em `slot`, com conteúdo alternativo), `<style>` dentro de uma shadow root vale só para a árvore dela, `:host` e `:host(...)` estilizam o host, e os estilos herdam do host para a shadow tree. Scripts ganham `shadowRoot` (`null` em raízes fechadas), `ShadowRoot.host` e `mode`, `getRootNode({ composed })`, `assignedSlot`, `slot.assignedNodes()`/`assignedElements()` e `instanceof ShadowRoot`. Eventos da página saem da shadow tree pelo host.
- Adicionados `Intl.NumberFormat` (`format`, `resolvedOptions`; separador de milhares, mínimo de dígitos inteiros, casas decimais) e `Intl.DateTimeFormat` (`format`, `resolvedOptions`), formatando em inglês e em UTC.
- `new Request(input, init)` cria um pedido de verdade (`url`, `method`, `headers`, `credentials`, `mode` e outros), e `fetch(request)` envia a URL, o método, os cabeçalhos e o corpo dele.
- Novo preset `ResourceLimits::browsing()` com limites maiores para páginas reais. Agora é o padrão de `RenderOptions` e da CLI.

## Melhorias

- `lumen-cli render` imprime cada aviso, em vez de apenas a contagem.
- Os avisos de JavaScript identificam o script do documento que falhou e trazem mais detalhes quando uma chamada a um método ou função falha.
- Quando um script externo da página não pode ser carregado, o log de erros agora registra que ele foi pulado e não rodou.
- O log de erros agora registra, uma vez por membro, quando uma página lê um membro padrão do DOM que o Lumen não oferece (por exemplo, um método de `Element.prototype`). Páginas que leem um membro assim recebem `undefined` e muitas vezes passam a usar um polyfill, e antes a causa ficava invisível.
- Os erros de tipo em scripts agora dizem onde aconteceram: a expressão que era `null` ou `undefined` e a posição em bytes da função em execução no script, com as duas funções que a chamaram. Erros de "método de elemento desconhecido" informam o elemento.
- Erros de JSON informam a posição e o tamanho da entrada, em vez de só falhar, e erros de métodos em objetos do motor informam o tipo de objeto.
- Erros de script agora dizem de qual script vem cada função (`inline script #3`, `external script #40 (source …)`), e os erros "unknown element method", "unknown array method" e de sintaxe JSON dizem onde aconteceram.
- Pedidos que uma página abre com `XMLHttpRequest`, que o Lumen não envia, são anotados no log de erros com o método, a origem e o caminho.
- Bundles grandes de script rodam cerca de quatro vezes mais rápido: os arrays não são mais copiados a cada atribuição e chamada.

## Correções

- `fetch(request)` buscava a URL `[object Object]` em vez da URL do pedido. Agora usa a URL com que o pedido foi criado, mesmo quando a página redefine `request.url`, e URLs `data:` maiores que o limite de tamanho de URL são aceitas até o limite de corpo da resposta.
- `"open" in xhr` e os outros membros de `XMLHttpRequest` agora respondem `true`; o YouTube descartava seus objetos de pedido e depois falhava ao chamar `abort()` em `null`.
- Nós aceitam um novo protótipo por `node.__proto__ = …` e `Object.setPrototypeOf`, então o ShadyDOM consegue transformar um fragmento de documento na classe de shadow root dele.
- Nós e `window` agora herdam o que scripts instalam em `EventTarget.prototype` (no Lumen, `Object.prototype`), como o `__shady_dispatchEvent` do ShadyDOM.
- `childNodes`, os resultados de `querySelectorAll` e `attributes` aceitam `item(índice)`, e `attributes.getNamedItem(nome)` funciona.
- `Object.defineProperty` com `get: undefined` (ou `set: undefined`) agora remove essa metade de um accessor existente em vez de deixá-lo igual, e uma metade que não aparece no descritor mantém a função atual. Páginas feitas com o decorator `@computed` do Polymer, como o YouTube, não executam mais um getter computado no protótipo da classe nem falham com `TypeError` ao registrar o elemento.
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
- Ler uma propriedade de `null` ou `undefined` agora lança um `TypeError` que pode ser capturado, como nos navegadores. Antes, a leitura devolvia `undefined` em silêncio e o script seguia com um valor errado.
- O operador `in` agora enxerga acessores estáticos de funções e classes (inclusive herdados por `Object.setPrototypeOf`), membros de elementos e os membros que todo objeto herda de `Object.prototype`, como `constructor`. `{}.constructor` agora é `Object`. Isso corrige elementos Polymer que perdiam o template e a classe.
- Expressões de função com nome podem chamar a si mesmas pelo próprio nome (`var f = function g() { return g; }`).
- Scripts podem usar os objetos de interface `SVGElement`, `Text`, `Comment`, `CDATASection`, `ProcessingInstruction`, `ShadowRoot`, `Window`, `AbortSignal`, `HTMLTemplateElement`, `HTMLCanvasElement`, `HTMLMediaElement`, `HTMLUnknownElement`, `History`, `CSSStyleSheet` e `File` e os respectivos protótipos, além das constantes de `NodeFilter`.
- Elementos expõem `clientWidth`, `clientHeight`, `offsetWidth`, `offsetHeight`, `offsetLeft`, `offsetTop`, `scrollWidth`, `scrollHeight`, `clientTop` e `clientLeft`. No elemento raiz, o tamanho de cliente é o da área de visualização. `window.screen` e `devicePixelRatio` estão disponíveis.
- Propriedades de `window` podem ser usadas como nomes globais, por exemplo `innerWidth` sem `window.`.
- Arrays são compartilhados por referência: alterações feitas por outra variável ou dentro de uma função são mantidas, e um array é igual (`===`) a si mesmo. `sort` usa a função de comparação recebida, e atribuir `length` encurta ou estende o array.
- Expressões regulares com a opção `g` ou `y` avançam `lastIndex`, então laços com `exec` terminam. Lookahead (`(?=...)`, `(?!...)`) e retrorreferências (`\1`) funcionam, e padrões com retrocesso catastrófico param no orçamento de busca.
- Um erro lançado dentro de um callback de `then` ou do executor de uma promise agora rejeita a promise, em vez de interromper o script inteiro.
