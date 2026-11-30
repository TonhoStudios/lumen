# 0.13.0

## Novas funcionalidades

- Catálogo de quatro guias de campo servido por HTTP local, com filtro por teclado, recuperação de falhas e retorno ao item com categoria, foco e rolagem preservados.

## Melhorias

- A janela processa filtros concorrentes com `fetch().then(...)`. O catálogo descarta respostas antigas quando a categoria muda.

## Correções

- Enter e Espaço disparam o evento `click` em botões HTML focados.
