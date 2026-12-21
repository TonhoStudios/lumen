# Depurando como uma página é renderizada

Estas variáveis de ambiente ajudam a descobrir por que uma página real é renderizada de forma
diferente de um navegador. Todas vêm desligadas. Elas só escrevem na saída de erro ou em
caminhos que você escolher, e nunca enviam nada pela rede.

## Renderizando uma página

```sh
cargo run --release -p lumen-cli -- render https://example.org/ out.png --width 1280 --height 900 --settle 1500
```

`--settle` roda timers, transições e animações por essa quantidade de milissegundos virtuais
antes de capturar o quadro final. `--report-memory` mostra o pico de memória da renderização
como `Peak memory: N bytes` (o pico do working set no Windows, `VmHWM` no Linux), ou
`Peak memory: unknown` onde o sistema não o informa.

## Variáveis

| Variável | Efeito |
| --- | --- |
| `LUMEN_LOG_DIR` | Diretório dos quatro arquivos de log de erros (veja [limites e logs](../security/limits-and-logging.md)). |
| `LUMEN_TRACE` | Mostra cada script ao rodar (`exec external script #N`), quanto tempo levou e quanto tempo levou cada quadro de timers. |
| `LUMEN_EVAL` | Uma expressão JavaScript avaliada depois que a página assenta; o valor é mostrado como `EVAL: ...`. Use para inspecionar o DOM, estilos computados ou caixas de layout. |
| `LUMEN_DUMP_BODY` | Mostra as mensagens do console e o `document.body.innerHTML` final. |
| `LUMEN_DUMP_SCRIPTS` | Diretório onde cada script executado é salvo como `NNNN-nome.js`, para achar os deslocamentos em bytes das mensagens de erro no código que realmente rodou. |
| `LUMEN_SCRIPT_OVERRIDES` | Diretório de scripts substitutos: um script cuja URL termina num nome de arquivo presente ali roda esse arquivo no lugar, para adicionar logs ao código da própria página. |
| `LUMEN_TRACE_ERRORS` | Imprime todo objeto de erro que os scripts criam, inclusive os que a página captura e guarda para si. Use quando uma página falha em silêncio. |
| `LUMEN_JS_PROFILE` | Arquivo em que o profiler de scripts escreve quando o contexto de script da página termina (veja abaixo). |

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
