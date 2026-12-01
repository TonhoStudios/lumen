# Edição de texto

Abra o editor local a partir da raiz do repositório.

```bash
cargo run -p lumen-cli -- open examples/editor/index.html
```

Pressione Tab, digite **ação**, pressione Enter e digite **café**. Com o cursor após o último caractere, pressione Ctrl + Shift + Esquerda. A palavra **café** aparece selecionada. Digite **chá**. O campo deve mostrar **ação** na primeira linha e **chá** na segunda.

As setas esquerda e direita movem o cursor por caracteres Unicode. Cima e Baixo navegam entre linhas delimitadas por Enter. Home e End vão ao início e ao fim da linha. Segure Shift para estender a seleção. Backspace e Delete removem a seleção ou, com ela vazia, o caractere anterior ou seguinte. O limite de texto considera o tamanho final em bytes UTF-8.
