# 0.16.0

## Novas funcionalidades

- Caderno local com inserção, edição e remoção de notas sem recarregar a página. Cada nota atualiza sua própria contagem de caracteres.
- Scripts podem consultar `node.isConnected` e `node.contains(other)` para verificar a posição de um nó na árvore.

## Correções

- Remover o controle focado libera o foco. Atualizar outra linha preserva o rascunho e a seleção do editor ativo. Mutações concluídas antes de um erro de script aparecem na janela.
- Cliques sobre texto chegam ao elemento correspondente. Após `stopPropagation()`, os demais ouvintes no mesmo nó ainda recebem o evento.
