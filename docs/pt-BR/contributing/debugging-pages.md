# Depurando como uma página é renderizada

Estas variáveis de ambiente ajudam a descobrir por que uma página real é renderizada de forma
diferente de um navegador. Todas vêm desligadas. Elas só escrevem na saída de erro ou em
caminhos que você escolher, e nunca enviam nada pela rede.

## Renderizando uma página

```sh
cargo run --release -p lumen-cli -- render https://example.org/ out.png --width 1280 --height 900 --settle 1500
```

`--settle` roda timers, transições e animações por essa quantidade de milissegundos virtuais
antes de capturar o quadro final, com até quatro quadros no caminho para que animações de
entrada comecem quando o conteúdo aparece. `--report-memory` mostra o pico de memória da renderização
como `Peak memory: N bytes` (o pico do working set no Windows, `VmHWM` no Linux), ou
`Peak memory: unknown` onde o sistema não o informa.

### Investigando travamentos e conteúdo ausente

No `lumen-cli open`, a janela nativa coleta eventos enquanto outra thread processa cada atualização da página. Os eventos aguardam a próxima atualização, então uma janela que responde pode continuar mostrando o quadro anterior. Em `medium.jsonl`, `WINDOW_SLOW_FRAME` identifica a primeira atualização ainda pendente após um segundo. `WINDOW_INPUT_LIMIT` indica que a fila de entrada encheu e os eventos excedentes foram descartados. Pedidos de fechamento têm prioridade mesmo com a fila cheia.

Consulte dois diagnósticos em `medium.jsonl` quando uma página para de atualizar ou posiciona elementos incorretamente.

- `SCRIPT_SLOW_TIMER` registra o primeiro callback por contexto de script que leva pelo menos um segundo de tempo real, incluindo as microtarefas e os observadores seguintes. Quando disponível, o número do script corresponde ao prefixo numérico em `LUMEN_DUMP_SCRIPTS`. O deslocamento em bytes localiza o corpo da função. O tempo pode incluir a espera por recursos.
- `SCRIPT_LAYOUT_BUDGET` registra o primeiro layout síncrono pulado por contexto de layout. Os scripts podem ler retângulos desatualizados temporariamente. O cálculo volta a ocorrer conforme o orçamento de tempo se recupera.

Se a tela parecer vazia, procure `CLI_POSSIBLE_BLANK_FRAME` em `low.jsonl`. Uma contagem de zero itens de desenho indica que o quadro ficou sem comandos de desenho. Quando há comandos, as contagens de glifos e de grupos com opacidade zero ajudam a identificar conteúdo oculto. Essas contagens sozinhas não confirmam a causa.

O mesmo aviso lista contagens como `SCRIPT_TYPE_IN_TRY=12` quando um script gerou diagnósticos em um bloco `try`. Procure o código no registro de nível baixo da mesma renderização. A página pode provocar esses erros de propósito ao verificar recursos do navegador. As contagens abrangem as threads da renderização atual e não aumentam o total de avisos.

Use `LUMEN_TRACE` para comparar os quadros. Um PNG gerado com sucesso pode mostrar só a estrutura vazia da aplicação. Confira a imagem e verifique se houve falhas HTTP antes de atribuir a falta de conteúdo ao layout.

### Como verificar fundos desfocados

Consulte `getComputedStyle(element, '::after').filter` quando uma forma decorativa cobrir o texto. Um único `blur()` afeta o fundo de cor sólida de uma caixa sem máscara, inclusive os cantos arredondados. A implementação ainda não abrange texto, imagens, descendentes ou sequências de filtros. O motor usa uma resolução menor para desfoques amplos e limita o buffer à área visível com a margem do filtro. Também aplica os limites de bytes de imagem e de quadro. Se o raio ultrapassar `max_shadow_blur_px`, o motor reduz o valor ao limite e registra `SHADOW_BLUR_PX`. Consulte `CSS_FILTER_UNSUPPORTED` para identificar filtros inválidos ou sem suporte.

### Como reproduzir falhas de script

Para reproduzir `SCRIPT_HEAP_BYTES` durante a leitura de um fluxo, preserve o tamanho do bloco, o deslocamento da visão e a quantidade de registros no teste local. Um script que procura cada separador com `Uint8Array.indexOf` deve reutilizar o mesmo buffer. A busca consome um passo de script por bloco de até 256 bytes examinados. Uma busca longa pode atingir `SCRIPT_STEPS` mesmo com baixo uso de memória. O contador de memória do JavaScript e o pico do processo informado por `--report-memory` medem coisas diferentes.

Se o conteúdo aparece por meio de `IntersectionObserver`, aguarde um avanço dos temporizadores para medir o layout e outro para executar o callback. Chamar `takeRecords()` antes disso esvazia a fila. O motor compara o retângulo do elemento com a área visível da janela ou com uma raiz explícita, incluindo `rootMargin`. Recortes de contêineres intermediários e oclusão ainda não são considerados. O limite de observadores de interseção ativos usa o valor de `max_mutation_observers`, com contagem independente. Exceder esse limite gera `SCRIPT_INTERSECTION_LIMIT`.

Ao reduzir uma entrada que gera `SCRIPT_REGEX_LIMIT`, mantenha as opções da expressão e as quebras de linha originais. Uma verificação antecipada gulosa como `(?=.*palavra)` pode reaproveitar a última posição correspondente na linha atual. Com a opção `s`, a varredura pode atravessar linhas. Capturas e referências a grupos usam o algoritmo geral. O limite de passos por busca continua valendo.

Para testar um script que consulta dados de arrastar e soltar, crie um `DataTransfer` na página. As coleções `items` e `files` acompanham as mudanças dos itens. Aguarde um avanço dos temporizadores para `getAsString()`. Isso testa apenas dados criados pelo script e não cobre o arraste de arquivos do sistema operacional.

## Variáveis

| Variável | Efeito |
| --- | --- |
| `LUMEN_LOG_DIR` | Diretório dos quatro arquivos de log de erros (veja [limites e logs](../security/limits-and-logging.md)). |
| `LUMEN_TRACE` | Mostra cada script ao rodar (`exec external script #N`), quanto tempo levou e quanto tempo levou cada quadro de timers. Para cada quadro, mostra também as fases: se as folhas foram interpretadas de novo, se os estilos base foram mantidos ou para quantos elementos foram recalculados (`frame styles (N elements computed)`, `(all computed)`), e os tempos de layout e pintura. Mostra também cada pedido feito por um script, com tipo, host, tempo e resultado, sem o caminho nem os parâmetros. |
| `LUMEN_EVAL` | Uma expressão JavaScript avaliada depois que a página assenta; o valor é mostrado como `EVAL: ...`. Use para inspecionar o DOM, estilos computados ou caixas de layout. |
| `LUMEN_DUMP_BODY` | Mostra as mensagens do console e o `document.body.innerHTML` final. |
| `LUMEN_DUMP_SCRIPTS` | Diretório onde cada script executado é salvo como `NNNN-nome.js`, para achar os deslocamentos em bytes das mensagens de erro no código que realmente rodou. |
| `LUMEN_SCRIPT_OVERRIDES` | Diretório de scripts substitutos: um script cuja URL termina num nome de arquivo presente ali roda esse arquivo no lugar, para adicionar logs ao código da própria página. |
| `LUMEN_TRACE_ERRORS` | Imprime todo objeto de erro que os scripts criam, inclusive os que a página captura e guarda para si. Use quando uma página falha em silêncio. |
| `LUMEN_JS_PROFILE` | Arquivo em que o profiler de scripts escreve quando o contexto de script da página termina (veja abaixo). |
| `LUMEN_TRACE_DOM` | Mostra cada método do DOM que um script chama, com uma descrição curta do primeiro argumento. |

## Sondas locais

Alguns testes ficam ignorados por padrão e só rodam quando pedidos. Eles leem a entrada de uma
variável de ambiente e mostram o que encontram:

| Variável | Teste | Efeito |
| --- | --- | --- |
| `LUMEN_PARSE_PROBE` | `cargo test -p lumen-script --lib probe_parse_dir -- --ignored --nocapture` | Analisa todo arquivo `.js` do diretório e mostra o primeiro erro de sintaxe de cada um, com o código ao redor. |
| `LUMEN_EVAL_PROBE` | `cargo test -p lumen-script --lib probe_eval -- --ignored --nocapture` | Roda o script dado num documento vazio e mostra o resultado e a saída do console. |
| `LUMEN_PROBE_URL`, `LUMEN_PROBE_JS` | `cargo test -p lumen-engine --test probe_session -- --ignored --nocapture` | Carrega a página numa sessão de navegação e depois roda nela o script opcional. |
| `LUMEN_PROBE_SCROLL` | `cargo test --release -p lumen-engine --test probe_session probe_scroll -- --ignored --nocapture` | Carrega cada página (URLs separadas por espaços), rola 40 passos e imprime a mediana, o percentil 90 e o pior tempo de quadro, quantos tiles do compositor um quadro pinta de novo (mediana) e qual dos 40 quadros foi o mais lento. Com `LUMEN_TRACE=1`, as etapas de cada quadro vêm em seguida, então a linha desse quadro mostra para onde foi o seu tempo. |
| `LUMEN_PROBE_DIFF` | `cargo test --release -p lumen-engine --test probe_session probe_scroll_diff -- --ignored --nocapture` | Carrega a página, rola duas vezes 40 pixels e imprime, em coordenadas da página, os itens do segundo quadro que o primeiro não desenhou do mesmo jeito (`NEW`, `GONE`), depois uma linha `FIXED` para cada faixa de itens desenhada onde está na tela (conteúdo fixo e caixas sticky presas, que o compositor desenha sobre os tiles da página), com a profundidade de recortes e de opacidade no seu início (`0` quando a faixa pode ser uma camada própria). Itens que mudam enquanto a página só rola são o que faz o compositor pintar tiles de novo. |
| `LUMEN_KEEP_MEMORY_PAGES` | `cargo test -p lumen-cli --test memory_budget` | Mantém as páginas geradas do teste de orçamento de memória em vez de apagá-las, para renderizá-las à mão. |

## Encontrando scripts lentos

Scripts têm um orçamento de passos (`max_script_steps`) e, no perfil de navegação, um orçamento
de tempo por tarefa (`max_script_task_ms`, erro `SCRIPT_TIME`). Quando uma página atinge qualquer
um deles, o aviso
indica a função que estava rodando, por exemplo *in the function whose body starts at byte 8867
of external script #34*. Para ver para onde vão os passos no geral, faça o profiling da página:

```sh
LUMEN_JS_PROFILE=profile.txt LUMEN_DUMP_SCRIPTS=scripts cargo run --release -p lumen-cli -- render https://example.org/ out.png
```

A cada mil passos, um é atribuído à função em execução e a quem a chamou. O relatório primeiro
ordena as funções pela fatia das amostras, depois ordena os pares de função e chamador. Cada
função aparece como `<número> <nome do script> @<deslocamento>`. O número é o do nome do arquivo
em que `LUMEN_DUMP_SCRIPTS` salvou o script (`0032` é `0032-...js`), e o deslocamento é onde o
corpo da função começa nesse arquivo.
