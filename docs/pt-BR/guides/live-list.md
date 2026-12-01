# Lista editável

Abra o caderno a partir da raiz do repositório.

```bash
cargo run -p lumen-cli -- open examples/live-list/index.html
```

1. Use **Add note** para inserir uma nota e digite no campo. A contagem de caracteres muda após uma pausa na digitação.
2. Edite uma nota e passe para outra antes da atualização da contagem. Continue digitando. A primeira contagem muda e o cursor permanece na segunda nota.
3. Use **Remove** para excluir uma nota. Os demais campos conservam seu conteúdo. As notas duram enquanto a página estiver aberta.

O contêiner trata os eventos `input` e `click` que sobem dos itens, inclusive os adicionados depois da abertura. Cada nota tem seu próprio temporizador. Excluir a nota cancela a atualização pendente.

O teste abaixo usa o relógio virtual para atualizar a primeira contagem enquanto há texto selecionado em outra nota. Ele verifica o destaque na imagem e digita um caractere para confirmar que a seleção é substituída no campo correto.

```bash
cargo test -p lumen-engine --test live_list
```
