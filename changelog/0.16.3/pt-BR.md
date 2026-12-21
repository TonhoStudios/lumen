# 0.16.3

## Melhorias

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
