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

Aplicam-se os limites de recursos padrão. Dimensões inválidas e HTML excessivo são rejeitados antes de substituir o quadro. Navegação bloqueada retorna `WEBVIEW_NAVIGATION_BLOCKED` e mantém o WebView utilizável. Erros de avaliação de scripts também mantêm o WebView utilizável. Falhas de transporte encerram o WebView. Crie outro e recarregue o HTML. Os diagnósticos usam [registro com sanitização](../security/limits-and-logging.md).
