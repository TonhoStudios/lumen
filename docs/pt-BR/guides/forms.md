# Envio de formulários

Na raiz do repositório, inicie o servidor do exemplo com Python 3. No Linux, use `python3` se necessário.

```bash
python examples/forms/server.py
```

Em outro terminal, abra o formulário.

```bash
cargo run -p lumen-cli -- open http://127.0.0.1:8000/
```

1. Clique em **Search guides** com os campos vazios. O foco vai para **Topic**. Digite “ação” e pressione Enter. O foco passa para **Region**.
2. Digite “sul” e pressione Enter. O servidor mostra os campos recebidos por GET.
3. Volte com Alt + Esquerda, preencha **Notes** em duas linhas e clique em **Send request**. O servidor mostra os campos recebidos no corpo do POST.

O motor envia os controles com nome em ordem de documento, incluindo o botão ativado. Ele preserva nomes repetidos e normaliza quebras de linha para CRLF. Um listener de `submit` pode cancelar a navegação com `preventDefault()`, e um de `formdata` pode mudar o que é enviado. O exemplo usa HTTP local e dispensa acesso à internet.

## Codificações

`enctype` (ou `formenctype` no botão) define como um formulário POST é enviado: `application/x-www-form-urlencoded` (o padrão), `multipart/form-data` ou `text/plain`. Um formulário GET põe os campos na query do endereço. `method="dialog"` fecha o `<dialog>` em volta do formulário. Os corpos são limitados por `max_http_body_bytes` e os endereços por `max_url_bytes`.

## Cliques e envios feitos por scripts

Um clique do usuário, `element.click()` e `dispatchEvent(new MouseEvent("click"))` executam os mesmos passos (`ScriptContext::click` e `vm/activation.rs`, com as regras do documento em `lumen_script::forms`). Um checkbox ou botão de opção muda antes de os listeners rodarem e volta atrás quando um deles cancela o evento; links, botões de envio e de limpeza, labels e `<summary>` agem depois dos listeners. Um `Event` que não é um `MouseEvent` não ativa nada.

| Chamada | Validação | Evento `submit` | Botão de envio |
|---------|-----------|-----------------|----------------|
| `form.submit()` | Não | Não | Nenhum |
| `form.requestSubmit(button)` | Sim | Sim | `button`, se informado |
| Clique em um botão de envio, do usuário ou de um script | Sim | Sim | O botão |

A página pede a navegação e a sessão a atende quando a tarefa termina (`session/activation.rs`); vale o último pedido. Duas regras limitam páginas que agem sozinhas:

- Sem um clique ou tecla do usuário, scripts carregam no máximo 20 páginas seguidas (`SCRIPT_NAVIGATION_LIMIT`).
- Um link ou formulário com `target="_blank"` ou outro nome de janela só funciona até 5 segundos depois de um clique ou tecla do usuário (`POPUP_BLOCKED`), e a página dele substitui a atual.

## Limites atuais

- `location.href = "..."`, `location.assign()` e `location.replace()` não carregam uma página.
- Campos de arquivo enviam um arquivo vazio, porque não há seletor de arquivos.
- Uma view embutida em outro programa segue links e formulários GET por meio do host; seus formulários POST são recusados (`WEBVIEW_NAVIGATION_BLOCKED`).
- Um link ou formulário dirigido a um frame é ignorado (`FRAME_NAVIGATION_UNSUPPORTED`), assim como um link com `download` (`DOWNLOAD_UNSUPPORTED`).
