# Como incorporar o Lumen WebView

Para o cliente distribuído e o runtime, consulte [distribuição](distribution.md). Os exemplos abaixo usam a API interna do motor.

Adicione a crate `lumen-webview` do workspace como dependência por caminho. Para janelas nativas, use também `lumen-window`. Execute os comandos na raiz do workspace.

```sh
cargo run -p lumen-webview --example windowed
cargo run -p lumen-webview --example offscreen
cargo test -p lumen-webview
```

O [exemplo em janela](../../../crates/lumen-webview/examples/windowed.rs) abre um formulário. Pressione Esc para fechar apenas o WebView e Enter para reabri-lo. O [exemplo fora da tela](../../../crates/lumen-webview/examples/offscreen.rs) salva a mesma página em `target/webview.png`.

## Inicialização e controle dos processos

Chame `initialize()` no início de `main`, antes de interpretar argumentos ou criar janelas. Cada WebView inicia o próprio executável como processo de conteúdo. No processo filho, a inicialização executa o ciclo do sandbox e encerra o processo. O executável precisa estar disponível para uma nova execução. Não é necessário distribuir outro binário.

```rust
use lumen_webview::{initialize, LumenError, LumenWebView};

fn main() -> Result<(), LumenError> {
    initialize();
    let mut view = LumenWebView::builder()
        .with_size(640, 360)
        .build_offscreen()?;
    view.load_html("<h1>Lumen</h1>")?;
    let frame = view.frame()?;
    assert_eq!(frame.pixels.len(), frame.stride * frame.height as usize);
    view.close()
}
```

## Ciclo de eventos e quadros

- Na thread da interface, use `LumenWebView::builder().build(&window)?` para iniciar com o tamanho da janela. Um tamanho explícito em `with_size` tem prioridade. Fora da tela, o padrão é 800 × 600. Use pixels físicos e ignore dimensões nulas durante a minimização.
- A aplicação coleta os eventos. Encaminhe valores de `WindowEvent` com `handle_event` e chame `tick(elapsed_ms)` uma vez por iteração. As chamadas são síncronas e retornam erros diretamente. Não há callbacks para a aplicação. Encaminhar `CloseRequested` fecha apenas o WebView.
- Quando `needs_redraw()` retornar verdadeiro, chame `present(&mut window)` para a superfície inteira ou `frame()` para compor um retângulo ou carregar uma textura. Ambos confirmam o redesenho. A aplicação converte as coordenadas do ponteiro para o retângulo e direciona o foco.
- O quadro empresta pixels RGBA8 contíguos de cima para baixo. O espaçamento entre linhas é de `width * 4` bytes. Copie os pixels antes de modificar o WebView se precisar preservá-los além do empréstimo. A aplicação rasteriza a lista de exibição validada.
- `close()` é idempotente. Descartar o WebView também encerra o processo auxiliar. A janela da aplicação permanece aberta em ambos os casos.

## Isolamento e falhas

Cada `load_html` cria um documento com armazenamento privado, origem opaca serializada como `null` e sem carregador de rede ou arquivos. Estilos e scripts embutidos são processados localmente. Links externos e navegação por formulários são bloqueados. Use `load_url` para HTTP(S) ou `load_file` para um arquivo local escolhido explicitamente. A aplicação resolve os recursos. `with_content_executable` aceita o caminho absoluto do processo auxiliar e dispensa reiniciar a aplicação.

O WebView carrega páginas com o perfil de recursos de navegação (`ResourceLimits::browsing`), no host e no worker de conteúdo, para que páginas reais caibam e os scripts sejam limitados por tempo, e não por uma contagem pequena de passos. Dimensões inválidas e HTML excessivo são rejeitados antes de substituir o quadro. Navegação bloqueada retorna `WEBVIEW_NAVIGATION_BLOCKED` e mantém o WebView utilizável. Erros de avaliação de scripts também mantêm o WebView utilizável. Falhas de transporte encerram o WebView. Crie outro e recarregue o HTML. Os diagnósticos usam [registro com sanitização](../security/limits-and-logging.md).

## Como uma página chega ao worker

- O host baixa a página e os subrecursos, mas nunca interpreta formatos de imagem não confiáveis: as imagens viajam codificadas e o worker de conteúdo as decodifica. Uma imagem que não decodifica fica de fora com um aviso; a página carrega mesmo assim.
- Cada subrecurso viaja no próprio quadro IPC (`ViewRequest::Asset`) antes do documento, para que nenhum quadro precise conter a página inteira. O worker limita o que guarda por `max_subresources_per_document` e `max_sandbox_memory_bytes`.
- O worker envia os pixels de cada imagem uma única vez (`ContentToHost::ImageData`), identificados por um resumo do conteúdo. Os quadros (`ContentToHost::ViewFrame`) passam a se referir às imagens por esse resumo, então rolar ou repintar não reenvia pixels. Depois de cada quadro o host guarda só as imagens que aquele quadro desenha, e o worker supõe exatamente isso, de modo que os dois lados ficam sincronizados. Uma imagem maior que um quadro IPC fica fora do quadro, com um diagnóstico `medium`.
- Enquanto trata um pedido, o worker envia `ContentToHost::Busy` sempre que avançou desde o último sinal. O host reinicia a espera de `worker_timeout_ms` a cada sinal, então uma página que hidrata por mais tempo que esse limite continua funcionando, enquanto um worker que para de avançar ainda expira com `WORKER_IPC_TIMEOUT`. O trabalho que continua avançando é limitado pelos limites do próprio worker, como `max_script_task_ms`.
- O worker não tem acesso à rede. Os pedidos que uma página faz depois de carregar (`fetch()`, `XMLHttpRequest`, scripts e imagens adicionados por scripts) vão ao host como `ContentToHost::Fetch`. O host os busca com o pote de cookies do WebView, adiciona e guarda os cookies ele mesmo, remove cabeçalhos que controla (como `Cookie` e `Host`), conta cada pedido em `max_subresources_per_document` e responde com `HostToContent::FetchResponse` ou `FetchFailed`. Páginas de `load_html`, arquivos locais e WebViews cujas permissões desligam a rede são recusados com `FETCH_NETWORK_DENIED`. Vários pedidos podem aguardar ao mesmo tempo, e cancelar uma tarefa de script encerra a espera.
- O host decide o que os servidores ficam sabendo do endereço da página. O cabeçalho `Referrer-Policy` da página e o referrer dela viajam com o documento (`ViewDocument`), e cada `Fetch` diz o referrer e a política que quer. O host descarta qualquer cabeçalho `Referer` vindo do worker e só aceita um referrer da própria origem do documento; qualquer outro pedido segue sem referrer e é registrado como `FETCH_REFERRER_DENIED`. Ao seguir um link, o worker informa apenas a política do link: o endereço vem do host. As entradas do histórico recarregam com o referrer que tinham.
- Os scripts no processo de conteúdo rodam na pilha grande de scripts desse processo, então código de framework muito aninhado não para com `SCRIPT_CALL_DEPTH` dentro de um WebView.
