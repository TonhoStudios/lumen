# 0.16.2

## Novas funcionalidades

- Elementos `<img>` disparam `load` quando a imagem é decodificada e `error` quando a origem não pode ser baixada ou decodificada, inclusive quando um script muda o `src`. `complete`, `naturalWidth` e `naturalHeight` informam a imagem real. Páginas que escondem um placeholder no `onLoad` agora podem mostrar a foto.
- Desenvolvedores podem definir `LUMEN_JS_PROFILE` com o caminho de um arquivo para registrar quais funções de script usam mais passos de execução. O relatório lista as funções com quem as chamou, usando os mesmos números de script e deslocamentos em bytes das mensagens de erro e de `LUMEN_DUMP_SCRIPTS`.
- Comprimentos CSS aceitam as unidades de viewport `vw`, `vh`, `vi`, `vb`, `vmin` e `vmax`, com suas variantes `s`, `l` e `d`, também dentro de `calc()`, `min()`, `max()` e `clamp()`. `getComputedStyle()` informa o valor em pixels. O cabeçalho, a barra lateral e o artigo da MDN agora mantêm as margens laterais.
- O padding aceita porcentagens e `calc()` que mistura comprimentos e porcentagens, resolvidos pela largura do bloco de contenção nos quatro lados. O padrão de proporção `padding-top: 56.25%` agora reserva espaço para vídeos e imagens, como na manchete do UOL.
- O seletor `::part()` estiliza elementos que uma árvore shadow expõe com o atributo `part`. O botão de login da MDN mostra só o ícone, como esperado.
- `color-scheme` escolhe o esquema claro ou escuro de um elemento e seus descendentes. `light-dark()` e as cores do sistema, como `Canvas` e `LinkText`, seguem essa escolha, e `@supports` agora verifica se um valor de cor é válido.
- As cores CSS aceitam `hsl()`, `hwb()`, `lab()`, `lch()`, `oklab()`, `oklch()`, `color()` com espaços predefinidos como `display-p3` e `color-mix()`. Cores fora do sRGB são ajustadas sem mudar o matiz, e declarações com essas cores deixaram de ser descartadas. As bordas, painéis e fundos de código do MDN agora aparecem.
- Recortes retangulares CSS agora afetam a pintura e os cliques. O Lumen aceita `clip: rect(...)` em elementos absolutos e fixos, além de `clip-path: inset(...)` e da variante com prefixo.
- Listas aceitam imagens por `list-style-image` ou `list-style: url(...)`. Marcadores internos e externos usam as dimensões da imagem decodificada e recorrem ao tipo de marcador escolhido quando a imagem está indisponível.
- Listas agora exibem marcadores, números decimais, letras e algarismos romanos. O motor aceita `display: list-item`, marcadores internos e externos, `list-style: none` e os atributos HTML `type`, `start`, `reversed` e `value`.
- Os contornos CSS agora aceitam `solid`, `auto` e `none`, cores e espessuras personalizadas e valores positivos ou negativos de `outline-offset`. Links e controles recuperam o indicador de foco nativo com `outline: revert`.
- A propriedade CSS `vertical-align` agora posiciona textos em linha, imagens, controles e blocos em linha com palavras-chave, comprimentos, porcentagens e `calc()`. Scripts podem consultar o resultado por `getComputedStyle().verticalAlign`.
- Adicionado suporte à propriedade CSS herdada `word-break` com `normal`, `break-all`, `keep-all` e `break-word`, incluindo o dimensionamento em flex e a consulta por `getComputedStyle().wordBreak`.

- O CSS `text-overflow: ellipsis` pode mostrar reticências no fim do texto que ultrapassa blocos com `overflow: hidden` ou `clip`. O texto completo permanece no DOM. Se a fonte não tiver o glifo de reticências, o motor usa três pontos.
- A propriedade CSS `text-indent` aceita comprimentos positivos e negativos, porcentagens e `calc()`. Use `hanging` para recuar as linhas seguintes, `each-line` para reiniciar o recuo após quebras explícitas ou combine ambos para recuar apenas as continuações automáticas. Scripts podem consultar o valor calculado com `getComputedStyle()`.
- O texto em linha aceita `letter-spacing` e `word-spacing` com comprimentos CSS e `normal`. Quebras de linha, sublinhados e sombras acompanham as novas posições dos caracteres.
- As propriedades CSS `overflow-wrap` e `word-wrap` permitem quebrar links e palavras longas em colunas estreitas. Os valores `anywhere` e `break-word` priorizam as quebras entre palavras. Apenas `anywhere` reduz a largura mínima do conteúdo.
- Com `pointer-events: none`, os cliques chegam aos links e controles atrás de camadas visíveis. Descendentes podem voltar a receber cliques com `auto`. Os scripts podem consultar o valor com `getComputedStyle()`.
- A propriedade CSS `isolation: isolate` agora cria um novo contexto de empilhamento, e elementos `position: sticky` também criam contextos de empilhamento mesmo sem um `z-index` explícito.
- As páginas podem definir a espessura das linhas com `text-decoration-thickness` ou `text-decoration` e reposicionar o sublinhado com `text-underline-offset`. O sublinhado mantém o alinhamento quando o tamanho da fonte muda dentro de um link.
- O CSS agora permite sublinhar, riscar e traçar linhas acima do texto com traços contínuos e cores personalizadas. Links, `<u>`, `<ins>`, `<s>`, `<strike>` e `<del>` têm decorações padrão que os estilos da página podem alterar.
- Fundos CSS podem exibir uma imagem indicada por URL. O portal da Wikipédia agora mostra a marca e os ícones dos projetos, e a IANA exibe seu logotipo.
- Fundos de cor sólida aceitam uma máscara de transparência CSS com imagem externa ou embutida. Os ícones de menu, pesquisa e opções da Wikipédia agora aparecem com o formato correto.
- O índice de mudanças destaca a última versão publicada e as versões em desenvolvimento, com links para os dois idiomas em ordem decrescente de versão.

## Melhorias

- Os executáveis do Lumen (`LumenRuntime`, `LumenContent`, `lumen-cli`) alocam memória pelo mimalloc, que atende as muitas alocações pequenas do interpretador mais rápido que o heap do sistema: a hidratação da página da BBC leva cerca de 5% menos tempo, somando-se às outras melhorias de scripts. Bibliotecas e embedders mantêm o próprio alocador.
- Scripts rodam mais rápido. Copiar um valor de string ou de objeto interno não copia mais o conteúdo: strings compartilham o texto, e objetos internos só copiam as propriedades quando são alterados. Os vínculos de escopo usam um hash mais rápido e nomes compartilhados, literais de string e nomes de parâmetros não são copiados a cada uso, e ler uma variável comum não constrói mais o objeto `window`. Blocos, laços e `try` que não declaram nada não abrem mais um escopo, chamadas de função compartilham os escopos capturados em vez de copiá-los, inteiros viram texto sem cópias extras, e as tabelas internas de ids do motor usam o hash mais rápido. Variáveis ficam em listas curtas na ordem de declaração em vez de tabelas hash, nomes lidos de um mesmo script compartilham uma única cópia, e cada identificador lembra onde foi achado da última vez no escopo mais interno. Chamadas de função reaproveitam listas de argumentos e frames que nenhum closure guardou, frames pequenos guardam os primeiros vínculos no próprio ambiente, e `typeof`, chamadas de métodos de string e de objetos internos, acesso indexado a propriedades, escrita de campos de instâncias e o `this` do modo não estrito não copiam mais suas strings ou objetos. Buscas de variáveis, campos de instâncias e chaves de objetos internos descartam a maioria dos nomes diferentes pelo primeiro byte, em vez de compará-los por inteiro. Carregar a página da BBC faz 55% menos alocações, e a hidratação leva cerca de 46% menos tempo.
- A fonte interna agora desenha 20 símbolos de navegação e listas, incluindo triângulos direcionais, setas, marcadores vazados e um sinal de verificação. Seletores básicos de variação deixaram de gerar quadrados ou espaços extras. Caracteres sem glifo nas fontes disponíveis geram um resumo por quadro afetado.
- Controles de formulário agora respeitam o espaçamento entre letras e palavras definido no CSS. Botões de envio e listas suspensas ajustam a largura ao texto, e áreas de texto usam o mesmo espaçamento nas quebras de linha, na seleção e no posicionamento do cursor.
- Quando a leitura de `href` ou `src` exige um valor alternativo, o log registra um único aviso de baixa severidade por atributo e motivo em cada contexto de script.
- Os logs de script identificam chamadas em `null` ou `undefined` e métodos ausentes de arrays tipados dentro de um `try` síncrono com `catch`.
- As páginas carregam imagens, fundos CSS e máscaras adicionados por scripts ou ativados ao redimensionar a janela. A marca da busca agora aparece na página inicial da IANA.
- Imagens de fundo e máscaras de transparência respeitam tamanho, posição e repetição por eixo. A repetição mantém o alinhamento durante a rolagem, e o motor aloca apenas os pixels visíveis.
- O diagnóstico de imagens CSS ausentes agora informa o tipo de origem, as dimensões e a posição da caixa sem expor a URL ou os dados da imagem.
- O carregador de imagens decodifica imagens `data:` em memória e identifica dados inválidos ou grandes demais sem registrar seu conteúdo.
- Os diagnósticos distinguem nomes ausentes dentro de um `try` síncrono com `catch` de consultas sem esse tratamento. Isso identifica verificações como a de `process` no GitHub.
- Para argumentos inválidos de `new URL()`, o registro de erros identifica a entrada ou a base e o script que fez a chamada, mesmo quando ele captura a exceção.
- `ScriptContext` agora oferece orçamento adaptativo opcional de passos de execução `SCRIPT_STEPS` (desativado por padrão), com verificação de progresso real, tetos absolutos por execução e compartilhados por documento, bloqueio por pressão de recursos, diagnóstico de baixa severidade (`SCRIPT_STEP_BUDGET_EXTENDED`) e código de motivo nos erros `SCRIPT_STEPS`.
- O `TileCompositor` agora oferece rastreamento explícito e limitado de regiões sujas (`mark_dirty_rect` / `mark_all_dirty`) alimentado por hover, foco, edições de formulário, transições e animações no `NavigatorSession`, e deixou de incluir o índice global do item no hash dos tiles para que inserir um item em um tile mantenha os demais em cache.

## Correções

- `Number.prototype.toString(radix)` mantém os dígitos da fração, então `(0.5).toString(36)` retorna `"0.i"` como nos outros motores. Ids gerados com `Math.random().toString(36)` não ficam mais vazios, e os nomes de propriedade gerados pelo React recebem seu sufixo aleatório. `toString(undefined)` usa base 10.
- `position: sticky` só move a caixa quando a rolagem a levaria além do recuo `top`, `right`, `bottom` ou `left`, e a mantém dentro do bloco de contenção. Antes funcionava como `position: relative`, o que empurrava a barra de navegação da BBC sobre as primeiras manchetes.
- Caixas com posicionamento absoluto ou com `overflow: hidden` colocadas acima do topo da página mantêm a altura do conteúdo. Links de acessibilidade como os da Globo deixam de invadir a página como barras azuis.
- Porcentagens em itens de grid agora se resolvem pela área do grid, e não pelo grid inteiro.
- Expressões regulares reconhecem todos os scripts Unicode em `\p{Script=...}` e `\p{Script_Extensions=...}`, com dados exatos do Unicode 18.0 no lugar de blocos aproximados. As páginas de repositório do GitHub carregam em vez de mostrar "Unable to load page".
- Caixas `::before` e `::after` com posicionamento absoluto deixam de ocupar espaço na linha ou no bloco que as contém e são posicionadas em relação ao seu bloco de contenção. Contêineres flex agora fazem o layout dos seus `::before` e `::after`. O botão de favoritos da Wikipedia mantém a altura e as abas selecionadas mostram o sublinhado.
- Valores de `border-radius` em porcentagem agora arredondam os cantos conforme o tamanho da caixa. `border-radius: 50%` desenha círculos, como os botões de opção da Wikipedia.
- Sombras externas de caixa não são mais pintadas sob o próprio elemento, então um elemento transparente mostra só a parte fora da borda. O sumário do MDN mostra a linha lateral em vez de blocos cinza.
- Cada lado da borda mantém a própria cor. `border-bottom: none` não deixa mais os outros lados pretos, `border-left-color` afeta só o lado esquerdo e `border-color` aceita até quatro cores. Isso remove as molduras pretas das abas do MDN e do menu do UOL.
- Corrigido o desaparecimento de textos em links em linha com posicionamento CSS. O motor agora pinta fundos e bordas atrás do texto de cada linha e aplica a opacidade uma única vez ao conjunto.
- Um elemento flutuante no fim do bloco pode dividir a linha com o conteúdo anterior quando ambos cabem. Contêineres com largura ajustada ao conteúdo reservam espaço para os dois, evitando sobreposições entre links e barras de busca no cabeçalho.
- O texto pré-formatado agora trata um retorno de carro isolado como quebra de linha e mantém o par CRLF como uma única quebra.
- Áreas de texto mantêm acentos combinantes comuns e sequências de emojis unidos ao quebrar palavras longas em campos estreitos.
- Com `white-space: pre-wrap`, espaços consecutivos entre palavras agora ocupam toda a largura medida ao desenhar o texto.
- Caixas ocultas por `visibility` deixaram de interceptar o ponteiro e de aparecer nos resultados de `elementFromPoint()` e `elementsFromPoint()`.
- Caixas posicionadas e contextos de empilhamento com `z-index` efetivo `0` agora são pintados e testados para cliques acima de irmãos posteriores no fluxo normal, mantendo descendentes com `z-index` maior livres para escapar de pais posicionados que não criam contexto de empilhamento.
- Os métodos JavaScript `reduce` e `reduceRight` agora observam alterações nos próximos elementos e funcionam quando emprestados a arrays tipados e objetos semelhantes a arrays. Callbacks inválidos e reduções vazias sem valor inicial lançam `TypeError`.
- As dimensões de SVG aceitam valores fracionários e unidades como pontos. A ilustração do rodapé do FreeBSD agora cabe nos limites de imagem mesmo com coordenadas de desenho de milhares de unidades.
- Respostas HTTP 204 a solicitações de imagens deixam de gerar erro de formato.
- Scripts que verificam métodos de elementos em nós de texto ou comentário deixam de gerar avisos falsos sobre recursos do DOM sem suporte.
- Sombras desfocadas em páginas altas continuam visíveis quando a sombra inteira ultrapassa o limite de tamanho de imagem. O Lumen aloca pixels para a região visível e mantém o desfoque alinhado durante a rolagem.
- A renderização em tela respeita o atributo `media` das folhas de estilo externas e internas. No site do GNU, as regras de impressão deixaram de esconder a navegação e inserir texto ao lado dos links.
- Os parágrafos contornam barras laterais com `float` e voltam a usar a largura toda abaixo delas. Isso evita que o texto se sobreponha aos links na página inicial do SQLite.
- Fontes antigas em EOT e SVG deixam de gerar aviso quando uma alternativa equivalente carrega com sucesso, como no Python.org.
- Páginas vazias ou sem scripts terminam de carregar sem estourar a pilha da thread principal no Windows. A biblioteca JavaScript interna é carregada no primeiro uso.
- Propriedades adicionadas ao objeto que envolve um valor primitivo em JavaScript ficam visíveis pelas demais referências ao mesmo objeto. Isso permite que o código de seletores do Python.org termine de processar seus tokens.
- `URL.canParse()` retorna falso para endereços inválidos sem criar objetos URL nem registrar falha do construtor. Os limites de tamanho de URL continuam valendo.
- Uma tabela diretamente dentro de `<center>` fica centralizada sem centralizar o texto das células comuns. Isso corrige o alinhamento dos títulos no Hacker News.
- Imagens SVG válidas deixam de gerar avisos de formato incompatível. O diagnóstico de rejeição indica a ausência do elemento SVG ou o limite de tamanho atingido.
- A restauração do manifesto do SDK Rust agora remove o arquivo reservado que impedia a publicação da crate pelo Cargo.
- O conteúdo gerado por CSS interpreta escapes Unicode e combina textos adjacentes. O ícone de download do PostgreSQL aparece no lugar da sequência de escape.
- Declarações que dependem de variáveis CSS cíclicas agora podem usar valores alternativos. Um diagnóstico próprio distingue ciclos de aninhamento excessivo em páginas como a Wikipédia.
- As dimensões percentuais de imagens HTML agora seguem o bloco que as contém. O logotipo do Lua deixa de cobrir os links de navegação.
- Documentos HTML recebidos pela rede agora respeitam a marca de ordem dos bytes e a codificação indicada no cabeçalho HTTP ou no início do HTML. Páginas em Latin-1 exibem os acentos corretamente, e textos UTF-16 truncados terminam com um caractere de substituição.
