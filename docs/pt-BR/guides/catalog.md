# Catálogo interativo

Na raiz do repositório, sirva os quatro guias de campo com Python 3. No Linux, use `python3` se necessário.

```bash
python -m http.server 8000 --bind 127.0.0.1 --directory examples/catalog
```

Em outro terminal, abra o catálogo.

```bash
cargo run -p lumen-cli -- open http://127.0.0.1:8000/index.html
```

Use Tab para focar **Coast** e Enter ou Espaço para filtrar. Pressione Tab e Enter para abrir **Tide pools**. Volte com Alt + Esquerda. O catálogo restaura a categoria, a rolagem e o foco em **Tide pools**. O próximo Tab seleciona **Dune grass**. Em caso de falha, ative o botão da categoria novamente.

## Teste e referência de desempenho

```bash
cargo test -p lumen-engine --test catalog -- --nocapture
```

O teste serve os mesmos arquivos por HTTP local em uma porta efêmera. Ele retém a primeira resposta, injeta um erro HTTP e um JSON inválido na segunda categoria e só libera a resposta antiga após a recuperação. Verifica a categoria visível e o percurso de teclado até o segundo guia.

Referência da 0.13.0 no Windows, perfil de teste sem otimizações, janela headless de 360 × 140 e mediana de cinco execuções consecutivas. A carga inicial até a leitura da categoria levou **65,91 ms**. A ativação do filtro pelo teclado até a leitura da categoria atualizada levou **4,84 ms**. Para comparar com o M20, repita o comando com o mesmo perfil, dados e dimensões.
