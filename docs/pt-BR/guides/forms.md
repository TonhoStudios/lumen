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

O motor envia os controles com nome em ordem de documento, incluindo o botão ativado. Ele preserva nomes repetidos e normaliza quebras de linha para CRLF na codificação `application/x-www-form-urlencoded`. O evento `submit` pode cancelar a navegação com `preventDefault()`. O exemplo usa HTTP local e dispensa acesso à internet.
