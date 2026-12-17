# 0.16.2

## Novas funcionalidades

- O índice de mudanças destaca a última versão publicada e as versões em desenvolvimento, com links para os dois idiomas em ordem decrescente de versão.

## Melhorias

- Os diagnósticos distinguem nomes ausentes dentro de um `try` síncrono com `catch` de consultas sem esse tratamento. Isso identifica verificações como a de `process` no GitHub.
- Para argumentos inválidos de `new URL()`, o registro de erros identifica a entrada ou a base e o script que fez a chamada, mesmo quando ele captura a exceção.

## Correções

- Sombras desfocadas em páginas altas continuam visíveis quando a sombra inteira ultrapassa o limite de tamanho de imagem. O Lumen aloca pixels para a região visível e mantém o desfoque alinhado durante a rolagem.
- A renderização em tela respeita o atributo `media` das folhas de estilo externas e internas. No site do GNU, as regras de impressão deixaram de esconder a navegação e inserir texto ao lado dos links.
- Os parágrafos contornam barras laterais com `float` e voltam a usar a largura toda abaixo delas. Isso evita que o texto se sobreponha aos links na página inicial do SQLite.
- Fontes antigas em EOT e SVG deixam de gerar aviso quando uma alternativa equivalente carrega com sucesso, como no Python.org.
- Páginas vazias ou sem scripts terminam de carregar sem estourar a pilha da thread principal no Windows. A biblioteca JavaScript interna é carregada no primeiro uso.
- Propriedades adicionadas ao objeto que envolve um valor primitivo em JavaScript ficam visíveis pelas demais referências ao mesmo objeto. Isso permite que o código de seletores do Python.org termine de processar seus tokens.
- `URL.canParse()` retorna falso para endereços inválidos sem criar objetos URL nem registrar falha do construtor. Os limites de tamanho de URL continuam valendo.
- Uma tabela diretamente dentro de `<center>` fica centralizada sem centralizar o texto das células comuns. Isso corrige o alinhamento dos títulos no Hacker News.
- Imagens SVG válidas deixam de gerar avisos de formato incompatível. O diagnóstico de rejeição indica a ausência do elemento SVG ou o limite de tamanho atingido.
- A restauração do manifesto do SDK Rust agora remove o arquivo reservado que impedia a publicação da crate pelo Cargo.
