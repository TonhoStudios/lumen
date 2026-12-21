# 0.16.3

## Novas funcionalidades

- Caracteres que nenhuma fonte da página consegue desenhar, como texto em chinês, japonês e coreano e emojis, agora são desenhados com as fontes instaladas no sistema em vez de quadrados vazios, no `lumen-cli render` e `open` e nas webviews, cujo processo de conteúdo isolado recebe as fontes do host. Os emojis por enquanto são monocromáticos. Coleções TrueType (`.ttc`) agora carregam.
- Fontes com contornos PostScript (fontes OpenType `.otf`, versão sfnt `OTTO`, inclusive as com chave CID) agora carregam e são desenhadas. Antes o Lumen as rejeitava com `TTF_UNSUPPORTED_CFF` e desenhava o texto na fonte reserva; a web font condensada da MDN, por exemplo, agora carrega.
- O sistema operacional agora segura cada processo de conteúdo isolado no seu orçamento de memória (`max_sandbox_memory_bytes`). No Windows o processo roda num job object que limita sua memória e é encerrado se o host terminar; no Linux o host vigia a memória residente dele e o para quando passa do limite. Uma página que precisa de mais que o orçamento é informada com `SANDBOX_MEMORY_BYTES` e um processo de conteúdo novo assume, em vez de a página tirar memória do resto do sistema.
- `lumen-cli render --report-memory` mostra o pico de memória da renderização. Testes automáticos agora renderizam páginas locais fixas e pesadas e falham quando o pico de memória passa de um orçamento, então uma mudança que faça o Lumen guardar memória de que não precisa é pega antes do lançamento.

## Melhorias

- Carregar uma fonte verifica os glifos um de cada vez, em vez de guardar todos os contornos ao mesmo tempo, então fontes grandes carregam com muito menos memória (uma fonte CJK do sistema: cerca de 120 MB a menos no pico).
- As páginas usam muito menos memória. As imagens só são decodificadas quando chegam à área visível, no tamanho em que são desenhadas, e devolvem os pixels quando saem dela; os bytes comprimidos ficam guardados para decodificar de novo. As árvores de sintaxe do JavaScript ocupam cerca de um terço da memória de antes, e os corpos de funções async e geradores não são mais guardados duas vezes. As fontes guardam só os contornos de glifos que as páginas usam. Na página inicial do The New York Times, as imagens decodificadas foram de cerca de 155 MB para menos de 1 MB, as árvores de sintaxe de cerca de 270 MB para cerca de 60 MB e as fontes de cerca de 21 MB para cerca de 8 MB.
- O heap de scripts agora acompanha a memória do dispositivo. O Lumen dá às páginas um dezesseis avos da memória física (entre 128 MiB e 2 GiB), então páginas carregadas de scripts que mantêm perto de 128 MiB vivos não param mais com `SCRIPT_HEAP_BYTES` em máquinas com memória sobrando. O orçamento de memória do processo de conteúdo cresce junto. No Linux, os limites de memória de contêiner (cgroup) também são respeitados.
- Uma tarefa longa de script que vive descartando o que aloca não fica mais sem heap: quando o heap se aproxima do limite no meio de uma tarefa, o Lumen mede o que os scripts ainda alcançam em vez de parar a página. Uma tarefa que realmente enche o heap ainda para no limite.
- O orçamento adaptativo opcional de `SCRIPT_STEPS`, que não era usado, foi removido; os scripts continuam limitados pelo tempo de 30 segundos por tarefa. Os erros `SCRIPT_STEPS` não terminam mais com um código `[reason ...]`.
- Páginas com milhares de propriedades personalizadas de CSS usam muito menos memória e calculam os estilos mais rápido. Cada elemento agora guarda só as propriedades personalizadas que muda e compartilha o resto com o pai, e elementos que declaram os mesmos valores sobre o mesmo pai compartilham um único conjunto. Na página inicial do The New York Times, o pico de memória caiu de cerca de 2,9 GB para menos de 0,9 GB e o cálculo de estilos de 5,5 s para cerca de 1 s.
- Páginas com muitas declarações CSS que o Lumen não consegue usar carregam mais rápido: cada aviso distinto é registrado uma vez por cálculo de estilos em vez de uma vez por elemento, e o log de erros não consulta mais o sistema de arquivos sobre a pasta a cada registro. O The New York Times passou de cerca de 21.800 linhas de log de baixa gravidade para cerca de 700.
- Um `new Proxy()` de um valor que não pode ter proxy, que bibliotecas de validação tentam dentro de `try`/`catch`, é registrado como diagnóstico de baixa gravidade em vez de erro de gravidade média. As mensagens de erro de proxies e da desestruturação de `undefined` ou `null` agora dizem em que ponto do script aconteceram.

## Correções

- `WeakMap` e `WeakSet` são tipos próprios em vez de apelidos de `Map` e `Set`. `instanceof`, `Object.prototype.toString`, `WeakMap.prototype` e `WeakSet.prototype` os informam corretamente, eles aceitam só objetos como chaves e têm só os próprios métodos. O código que empacotadores geram para campos privados de classes agora funciona, o que traz de volta os componentes de vídeo do The New York Times.
- Propriedades que scripts guardam em um `Map` ou `Set`, inclusive um substituto para um dos seus métodos, são mantidas. A biblioteca de eventos do The New York Times não para mais na inicialização.
- Arrays podem chamar métodos que herdam, como `array.constructor(length)` na cópia profunda do lodash. O módulo da página inicial do The New York Times agora carrega.
- Uma expressão regular logo depois de uma chamada opcional, como em `text?.replace?.(/re/, "x")`, não falha mais na análise.
- `textTracks`, `audioTracks` e `videoTracks` de elementos de mídia são listas vazias que scripts podem percorrer com `for...of` e escutar, como os players de vídeo esperam.
- `new Proxy()` aceita elementos do DOM como alvo.
- Uma propriedade personalizada definida como `unset` mantém o valor herdado, como a especificação de CSS exige, em vez de perdê-lo.
