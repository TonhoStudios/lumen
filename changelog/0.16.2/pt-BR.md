# 0.16.2

## Novas funcionalidades

- Com `pointer-events: none`, os cliques chegam aos links e controles atrás de camadas visíveis. Descendentes podem voltar a receber cliques com `auto`. Os scripts podem consultar o valor com `getComputedStyle()`.
- As páginas podem definir a espessura das linhas com `text-decoration-thickness` ou `text-decoration` e reposicionar o sublinhado com `text-underline-offset`. O sublinhado mantém o alinhamento quando o tamanho da fonte muda dentro de um link.
- O CSS agora permite sublinhar, riscar e traçar linhas acima do texto com traços contínuos e cores personalizadas. Links, `<u>`, `<ins>`, `<s>`, `<strike>` e `<del>` têm decorações padrão que os estilos da página podem alterar.
- Fundos CSS podem exibir uma imagem indicada por URL. O portal da Wikipédia agora mostra a marca e os ícones dos projetos, e a IANA exibe seu logotipo.
- Fundos de cor sólida aceitam uma máscara de transparência CSS com imagem externa ou embutida. Os ícones de menu, pesquisa e opções da Wikipédia agora aparecem com o formato correto.
- O índice de mudanças destaca a última versão publicada e as versões em desenvolvimento, com links para os dois idiomas em ordem decrescente de versão.

## Melhorias

- Quando a leitura de `href` ou `src` exige um valor alternativo, o log registra um único aviso de baixa severidade por atributo e motivo em cada contexto de script.
- Os logs de script identificam chamadas em `null` ou `undefined` e métodos ausentes de arrays tipados dentro de um `try` síncrono com `catch`.
- As páginas carregam imagens, fundos CSS e máscaras adicionados por scripts ou ativados ao redimensionar a janela. A marca da busca agora aparece na página inicial da IANA.
- Imagens de fundo e máscaras de transparência respeitam tamanho, posição e repetição por eixo. A repetição mantém o alinhamento durante a rolagem, e o motor aloca apenas os pixels visíveis.
- O diagnóstico de imagens CSS ausentes agora informa o tipo de origem, as dimensões e a posição da caixa sem expor a URL ou os dados da imagem.
- O carregador de imagens decodifica imagens `data:` em memória e identifica dados inválidos ou grandes demais sem registrar seu conteúdo.
- Os diagnósticos distinguem nomes ausentes dentro de um `try` síncrono com `catch` de consultas sem esse tratamento. Isso identifica verificações como a de `process` no GitHub.
- Para argumentos inválidos de `new URL()`, o registro de erros identifica a entrada ou a base e o script que fez a chamada, mesmo quando ele captura a exceção.
- `ScriptContext` agora oferece orçamento adaptativo opcional de passos de execução `SCRIPT_STEPS` (desativado por padrão), com verificação de progresso real, tetos absolutos por execução e compartilhados por documento, bloqueio por pressão de recursos, diagnóstico de baixa severidade (`SCRIPT_STEP_BUDGET_EXTENDED`) e código de motivo nos erros `SCRIPT_STEPS`.

## Correções

- Caixas ocultas por `visibility` deixaram de interceptar o ponteiro e de aparecer nos resultados de `elementFromPoint()` e `elementsFromPoint()`.
- Os métodos JavaScript `reduce` e `reduceRight` agora observam alterações nos próximos elementos e funcionam quando emprestados a arrays tipados e objetos semelhantes a arrays. Callbacks inválidos e reduções vazias sem valor inicial lançam `TypeError`.
- As dimensões de SVG aceitam valores fracionários e unidades como pontos. A ilustração do rodapé do FreeBSD agora cabe nos limites de imagem mesmo com coordenadas de desenho de milhares de unidades.
- Respostas HTTP 204 a solicitações de imagens deixam de gerar erro de formato.
- Scripts que verificam métodos de elementos em nós de texto ou comentário deixam de gerar avisos falsos sobre recursos do DOM sem suporte.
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
- O conteúdo gerado por CSS interpreta escapes Unicode e combina textos adjacentes. O ícone de download do PostgreSQL aparece no lugar da sequência de escape.
- Declarações que dependem de variáveis CSS cíclicas agora podem usar valores alternativos. Um diagnóstico próprio distingue ciclos de aninhamento excessivo em páginas como a Wikipédia.
- As dimensões percentuais de imagens HTML agora seguem o bloco que as contém. O logotipo do Lua deixa de cobrir os links de navegação.
- Documentos HTML recebidos pela rede agora respeitam a marca de ordem dos bytes e a codificação indicada no cabeçalho HTTP ou no início do HTML. Páginas em Latin-1 exibem os acentos corretamente, e textos UTF-16 truncados terminam com um caractere de substituição.
