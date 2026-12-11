# 0.16.1

## Melhorias

- Os avisos de JavaScript identificam o script do documento que falhou e trazem mais detalhes quando uma chamada a um método ou função falha.

## Correções

- Objetos JavaScript preservam propriedades e métodos quando são compartilhados entre funções. Isso corrige scripts que registram métodos em um objeto compartilhado e os chamam depois.
- Closures preservam as variáveis do escopo em que foram declaradas, mesmo quando quem as chama usa variáveis com os mesmos nomes.
- Métodos de arrays como `push` preservam alterações quando o array está em uma propriedade de objeto ou em um índice aninhado.
- Elementos do DOM podem chamar métodos instalados em `Element.prototype` por scripts de compatibilidade.
- Scripts podem ler e passar adiante métodos de `Math` implementados pelo motor, como `Math.abs`, como valores de função.
- Nós do DOM preservam propriedades atribuídas pelos scripts da página, e documentos, fragmentos e nós de texto podem chamar métodos dos respectivos protótipos.
- Literais de array podem ter posições vazias. Leituras por índice, enumeração e callbacks tratam essas posições de forma diferente de valores `undefined` explícitos.
- Funções preservam as propriedades atribuídas a elas quando outra parte do script chama a mesma função ou lê essas propriedades.
- Scripts do DOM podem inserir ou mover um filho antes de um irmão e usar os métodos nativos de Node em funções que os substituem no protótipo.
- Métodos de array podem ser lidos como funções e usados com call ou apply, inclusive para alterar arrays guardados em propriedades aninhadas.
- Scripts podem ler propriedades CSS computadas pelo motor com getComputedStyle e guardar ou vincular o método nativo contains.
- Scripts podem usar as funções globais isNaN e isFinite para conferir a conversão numérica.
