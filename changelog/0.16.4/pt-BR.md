# 0.16.4

## Novas funcionalidades

- Scripts agora podem navegar para outra página ao definir `location.href`, `window.location`, `location.pathname` ou `location.search`, ou ao chamar `location.assign()`, `location.replace()` ou `location.reload()`. `location.replace()` substitui a entrada atual do histórico em vez de empilhar uma entrada nova, navegações entre origens funcionam sem alterar a origem ou o endereço do documento atual, e mudanças apenas de `#fragmento` rolam na mesma página sem recarregar.
- Escrever em `media.mediaText` (ou chamar `appendMedium()` / `deleteMedium()`) na folha de um `<style>`/`<link>` ou numa regra `@media` agora atualiza a folha e redesenha a página.
- As regras de folhas criadas com `new CSSStyleSheet()` (`sheet.cssRules[i].style`, `selectorText`, `media.mediaText` e `sheet.disabled`) agora são vivas e atualizam a página quando adotadas em `document.adoptedStyleSheets` ou em uma shadow root.
- `<text>` e `<tspan>` em SVG agora suportam listas de posição por caractere (`x`, `y`, `dx`, `dy` e `rotate`), `<textPath>` (com caminhos/formas referenciados por `#id`, atributo `path` inline, `startOffset`, `text-anchor` e `side="right"`) e `<text>` em arquivos SVG usados como imagem (`<img>`, `background-image`).
- As palavras-chave de tamanho intrínseco `min-content`, `max-content` e `fit-content` agora funcionam em `width`, `min-width`, `max-width`, `height`, `min-height` e `max-height` (incluindo prefixos `-webkit-`/`-moz-`), e são reportadas pelo `getComputedStyle`. Contêineres grid horizontais com `width: max-content` (como os cartões de estatísticas do GitHub) não comprimem mais itens com `overflow-wrap: anywhere` para uma letra por linha.

## Melhorias

- Pedidos assíncronos de `XMLHttpRequest` agora rodam em threads limitadas em segundo plano quando o modo interativo está ativo (assim como `fetch()`), e `lumen-cli render --settle` ativa `fetch()` e `XMLHttpRequest` assíncrono não bloqueantes para que pedidos lentos ou simultâneos não travem a captura da página.
- `lumen-net` agora usa HTTP/1.1 `Connection: keep-alive` com um pool limitado de conexões ociosas por `(esquema, host, porta)` (no máximo 32 conexões no total, 6 por host, TTL de 25 s, com retentativa silenciosa em sockets expirados para pedidos idempotentes e `TCP_NODELAY`), eliminando handshakes TCP/TLS repetidos em páginas que carregam dezenas de módulos do mesmo host.
- Sondagens de recurso que lançam `TypeError` ou `RangeError` dentro de `try`/`catch` (construtores/métodos de typed arrays, `Reflect`, `Array.prototype.sort`/`with`, `String.prototype.startsWith`/`includes`/`endsWith`, `Number.prototype.toFixed`/`toPrecision`) agora são registradas como diagnósticos de baixa gravidade (`SCRIPT_TYPE_IN_TRY` / `SCRIPT_RANGE_IN_TRY`) em vez de erros de gravidade média, mantendo erros não capturados na gravidade média.
- Pedidos em segundo plano de `fetch()` e `XMLHttpRequest` assíncrono agora compartilham um pool limitado de workers (até 8 threads com fila limitada por `max_subresources_per_document`), então páginas que disparam mais de 8 pedidos simultâneos (como `python.org` e `docker.com`) enfileiram sem falhar com `FETCH_BUSY`.
- Erros de sintaxe JavaScript agora incluem um resumo higienizado do token inesperado (sem registrar literais de string) para facilitar o diagnóstico.

## Correções

- Web fonts (`@font-face`) e imagens CSS (`background-image`, `mask-image`, `list-style-image`) carregadas a partir de uma folha de estilo externa agora enviam o endereço da própria folha como `Referer`, em vez do endereço da página.
- Depois de `history.pushState()`, `history.replaceState()` ou `history.go()`, os pedidos seguintes de `fetch()`, `XMLHttpRequest`, imagens e navegações passam a usar o endereço atualizado do documento como `Referer`, em vez do endereço em que a página foi carregada.
- Elementos `<style>` dentro de `ShadowRoot`s (conectados ou desconectados) agora expõem `.sheet` vivo, corrigindo a adoção de `new CSSStyleSheet()` em múltiplas shadow roots em páginas com web components (como Microsoft e MDN).
- Quadros GIF sem tabela de cores global ou local (como GIFs espaçadores transparentes de 1×1) agora decodificam com uma paleta padrão conforme o GIF89a em vez de falhar com `IMAGE_INVALID_GIF`.
- `yield*` e `yield` seguidos de um identificador chamado `of` (como `yield* of(...)` minificado no `nodejs.org`) agora são analisados corretamente em vez de falhar com erro de sintaxe.
- Atribuições a `super.prop` e `super[key]` (como em subclasses ES6 no `docker.com`) agora funcionam em vez de falhar com `invalid left-hand side in assignment expression`.
- Adicionadas as interfaces DOM `SVGAnimatedString` (e `SVGAnimated*` relacionadas), corrigindo `ReferenceError: SVGAnimatedString is not defined` em aplicações Vue 3 (como `vuejs.org`).
- Sockets keep-alive encerrados pelo servidor sem `close_notify` do TLS agora são retentados silenciosamente sem registrar `HTTP_READ_FAILED` falso, e respostas TLS delimitadas pelo fechamento que terminam com `UnexpectedEof` concluem normalmente (corrigindo erros em `go.dev` e `docker.com`).
