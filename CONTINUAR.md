# Continuar: rodada de compatibilidade com sites reais

Passagem de trabalho para uma sessão nova, em outro computador, sem o contexto da conversa anterior.
Estado de 2026-12-22. Arquivo temporário: apague-o quando a rodada terminar.

## Objetivo

Renderizar um lote de sites reais, agrupar as falhas por causa raiz e corrigir cada causa **no motor**,
com um teste local mínimo e determinístico. Nada de casos especiais por site.

## Regras de trabalho

- Leia `AGENTS.md` primeiro; ele é obrigatório.
- Responda ao usuário em português (pt-BR).
- Commit só quando o usuário pedir, no branch atual (`main`), sem criar branch.
- Não construa nada para passar por proteção anti-robô. No lote, w3c, reuters e imdb ficaram de fora por isso.
- Toda mudança perceptível entra em `changelog/0.16.3/en.md` e `pt-BR.md`, na mesma alteração.

## Confira o código antes de começar

A primeira parte da rodada está no commit `ed1ba81`; a segunda, descrita abaixo, está em `cceab36`. Confirme que estes arquivos existem:

- `crates/lumen-layout/src/document_order.rs`
- `crates/lumen-net/src/referrer.rs`
- `crates/lumen-engine/tests/stacking_order.rs`

Se faltarem, atualize o repositório (`git pull`) antes de começar.

## Já feito (segunda parte)

| Mudança | Onde |
| --- | --- |
| Caixas posicionadas do mesmo nível são pintadas na ordem do documento (com `order` em flex/grid) | `lumen-layout`: `document_order.rs`, `collect_stacking_children` em `paint.rs`, `retained.rs` |
| Scripts não definem cabeçalhos proibidos pelo Fetch | `is_forbidden_request_header` em `lumen-net/src/http.rs`; filtro em `build_fetch_resolver` (`lumen-engine/src/net_loader.rs`) |
| `Referrer-Policy` e `<meta name="referrer">` | `lumen-net/src/referrer.rs`; `ImageState::referrer_policy` em `lumen-engine/src/net_loader/live_images.rs` |
| `getComputedStyle`: `background-image`, `mask-image`, `object-fit` | `lumen-script/src/computed_style.rs` |
| `render --settle` desenha até quatro quadros no caminho | `settle_with_frames` em `lumen-cli/src/main.rs` |

Última verificação completa no Windows: fmt, clippy e build OK; 1195 testes passaram, nenhum falhou.
Depois dela só mudaram documentação e este arquivo. A ordem de documento custou cerca de 0,4 ms por layout
em uma página de 40 mil nós (relayout de 13 a 16 ms).

## Já feito (terceira parte, no Linux, ainda sem commit)

| Mudança | Onde |
| --- | --- |
| `var()` em atributos de apresentação do SVG (logotipo do Guardian) | `lumen-css/src/hints.rs` |
| Conteúdo de `<details>` fechado fica escondido com qualquer `display` (menu da Cloudflare) | `shown_children` em `lumen-layout/src/tree.rs`; `lumen-css/src/ua.rs`; `lumen-engine/tests/closed_details.rs` |
| No Linux, o limite do processo isolado mede a memória privada (com swap), sem as páginas do executável; 7 reftests falhavam por isso | `private_memory_bytes` em `lumen-window/src/process_memory.rs` |
| `<mask>` de SVG | `lumen-layout/src/svg/masks.rs` |
| `::placeholder` (cor e opacidade) | `PseudoElement::Placeholder` em `lumen-css`; `placeholder_color` em `lumen-layout/src/tree.rs` |
| `<summary>` abre e fecha o `<details>` (clique, teclado, `toggle`, `name`) | `lumen-engine/src/session/details.rs` |
| `<text>`/`<tspan>` de SVG (botão "Sign in" da Stripe) | `lumen-layout/src/svg/text.rs`; `lumen-font/src/outline.rs`; atributos de fonte em `lumen-css/src/hints.rs` |
| `light-dark()` em `fill`/`stroke` (logotipo da MDN) | fim de `resolve_element_style` em `lumen-css/src/cascade.rs` |
| Altura automática dos campos de texto (busca do docs.rs) | `resolve_form_control_intrinsic_border_size` em `lumen-layout/src/tree.rs` |

## Já feito (quarta parte, no Windows)

| Mudança | Onde |
| --- | --- |
| `rotate`, `skew`, `matrix`, `transform-origin` em caixas HTML e SVG; propriedades `translate`, `rotate`, `scale` | `lumen-css/src/transform.rs`, `lumen-layout/src/transforms.rs`, `lumen-raster-cpu/src/raster/transformed.rs` |
| `@property` (valor inicial e `inherits`; `syntax` não é verificada) | `Registered` em `lumen-css/src/custom_properties.rs` |
| `referrerpolicy`, `rel="noreferrer"`, opções do `fetch`, redirecionamentos, processos isolados, `document.referrer` | `lumen-url/src/referrer.rs`, `lumen-net`, `lumen-engine` |
| `window.onerror`, rejeições, cliques sintéticos, formulários POST por script | `lumen-script/src/vm/{error_events,activation}.rs`, `lumen-engine/src/session/activation.rs` |
| AVIF e orçamento comum de memória para decodificar imagens | `lumen-av1`, `lumen-image/src/{avif,memory.rs}`, `lumen-limits/src/memory_gate.rs` |

Verificação no Windows: fmt, clippy e build OK; 1405 testes passaram. No CI, os testes também passaram no Linux.
O `lumen-cli` tem 9.716.736 bytes no Windows e 10.625.872 no Linux (limite do CI: 20.971.520) e é todo compilado para velocidade.

## Já feito (quinta parte, no Windows, ainda sem commit)

| Mudança | Onde |
| --- | --- |
| Fontes e imagens de folhas externas usam o endereço da folha como `Referer`; `history.pushState`/`replaceState`/`go` atualizam o `Referer` de `fetch`, `XHR`, imagens e navegações | `lumen-engine/src/{css_urls,net_loader,session}.rs`, `net_loader/live_images.rs`; `lumen-script/src/vm.rs`; `lumen-engine/tests/referrer.rs` |
| `location.href = ...`, `assign`, `replace`, `reload`, `pathname` e `search` carregam a página (com suporte a `replace` no histórico e navegação entre origens) | `lumen-script/src/{dom_api.rs,vm/activation.rs}`; `lumen-engine/src/session{,/activation}.rs`; `lumen-engine/tests/location_navigation.rs` |
| `media.mediaText` (`appendMedium`/`deleteMedium`) em folhas e `@media`, e regras vivas em `new CSSStyleSheet()` (`style`, `selectorText`, `media`, `disabled`) | `lumen-script/src/{dom_api/cssom.rs,dom_api.rs,prelude/dom.js}`; `lumen-engine/tests/css_rules.rs` |
| `XMLHttpRequest` assíncrono e `fetch()` em segundo plano sem bloquear a captura (`lumen-cli render --settle`) | `lumen-script/src/{background_fetch.rs,vm/xhr.rs,vm/fetch.rs}`; `lumen-engine/src/session.rs`; `lumen-cli/src/main.rs` |
| SVG `<text>`/`<tspan>`: listas de `x`/`y`/`dx`/`dy`/`rotate` por caractere, `<textPath>` (`href`, `path`, `startOffset`, `text-anchor`, `side`), e `<text>` em arquivos SVG usados como imagem | `lumen-layout/src/{svg/text.rs,paint.rs,svg/tests.rs}` |
| `min-content`, `max-content` e `fit-content` em `width`/`height`/`min-*`/`max-*` (corrige números dos cartões do GitHub saindo uma letra por linha) | `lumen-css/src/{types,parser,cascade}.rs`; `lumen-layout/src/{tree,block,grid,table}.rs`; `lumen-script/src/computed_style.rs`; `lumen-layout/tests/intrinsic_keywords.rs` |
| `<style>` dentro de `ShadowRoot` expõe `.sheet` vivo (elimina 496 erros em Microsoft e MDN) | `lumen-script/src/dom_api/cssom.rs`; `lumen-engine/tests/css_rules.rs` |
| Quadros GIF sem tabela de cores usam paleta padrão GIF89a (elimina erro na Apple) | `lumen-image/src/gif.rs` |
| Pool limitado de conexões HTTP/1.1 `keep-alive` (`lumen-net/src/pool.rs`, 32 conexões / 6 por host / TTL 25 s / `TCP_NODELAY`) | `lumen-net/src/{pool,http,lib}.rs` |
| Sondagens `TypeError`/`RangeError` em `try`/`catch` registradas em `low.jsonl` (`SCRIPT_TYPE_IN_TRY`/`SCRIPT_RANGE_IN_TRY`) | `lumen-script/src/vm/{errors,binaries,reflect,array_methods,primitive_methods,calls,object_statics,object_methods}.rs` |

## Pendências, na ordem sugerida

1. **Linux:** testes e tamanho conferidos no CI; falta usar o programa em uma máquina real.
2. **Interpretador:** o The New York Times leva perto de 50 s no lote; o custo é espalhado por passo, e ganho
   grande pede compilar a árvore para bytecode com variáveis já resolvidas.
3. **Twitch:** o menu lateral fica vazio (`e.node` indefinido em `sideNav.sections.edges`; defeito do motor ou
   resposta incompleta, não determinado). A rejeição não tratada vem de um script que parece ser detecção de
   robôs: não mexer.
4. **Fontes variáveis (`fvar`/`gvar`):** o "Sign up" do GitHub (e todo o texto da página) parece fino/escuro no
   botão preto porque a fonte variável `Mona Sans` está sendo desenhada na instância padrão `glyf` (peso 200
   ExtraLight) em vez do peso pedido (`wght` 400/500/600); a cor computada e os pixels são brancos.

Já descartado: o topo vazio do GitHub é uma animação de entrada; com `--settle 6000` ele aparece
completo; a fonte 404 da BBC é erro do próprio site; quase todos os `SCRIPT_TYPE_ERROR` do lote são
detecção de recursos de bibliotecas; o menu da ESPN que sumia era só a captura no início da animação.

## Como rodar o lote

Compile com `cargo build --release -p lumen-cli`. Salve o script abaixo **fora do repositório** e rode-o em um
terminal bash, a partir da raiz do projeto:

```bash
#!/bin/bash
# uso: OUT=/pasta/de/saida bash run.sh nome url
d="$OUT/$1"; mkdir -p "$d/logs"
bin=target/release/lumen-cli; [ -x "$bin.exe" ] && bin="$bin.exe"
LUMEN_LOG_DIR="$d/logs" timeout 180 "$bin" render "$2" "$d/shot.png" \
  --width 1280 --height 900 --settle 1500 > "$d/out.txt" 2> "$d/err.txt"
echo "$1 rc=$?"
```

No Windows, use em `OUT` um caminho com unidade (`C:/...`). Quatro sites em paralelo funcionaram bem; com isso,
o mais lento levou 67 s. Olhe `shot.png` e os `.jsonl` de `logs/`.

| Nome | URL |
| --- | --- |
| apple | https://www.apple.com/ |
| bbc | https://www.bbc.com/ |
| cloudflare | https://www.cloudflare.com/ |
| docsrs | https://docs.rs/ |
| espn | https://www.espn.com/ |
| github | https://github.com/ |
| guardian | https://www.theguardian.com/international |
| hn | https://news.ycombinator.com/ |
| mdn | https://developer.mozilla.org/en-US/ |
| microsoft | https://www.microsoft.com/en-us/ |
| mozilla | https://www.mozilla.org/en-US/ |
| npm | https://www.npmjs.com/ |
| nytimes | https://www.nytimes.com/ |
| rust | https://www.rust-lang.org/ |
| stripe | https://stripe.com/ |
| twitch | https://www.twitch.tv/ |
| vercel | https://vercel.com/ |

Para investigar uma página, `LUMEN_EVAL="<expressão JS>"` imprime o resultado como `EVAL: …` e `LUMEN_TRACE=1`
mostra os tempos. O guia está em `docs/pt-BR/contributing/debugging-pages.md`.

Em um computador com pouca RAM (menos de 8 GB), compile sem LTO e com dois jobs, e rode no máximo três sites por vez:

```bash
CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_BUILD_JOBS=2 cargo build --release -p lumen-cli
```

## Antes de encerrar

Rode as verificações da regra 8 do `AGENTS.md`, repita o lote, confira que não há dados sensíveis nas mudanças
e apague este arquivo.
