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

## Pendências, na ordem sugerida

1. **Outros defeitos visuais:** texto do "Sign up" do GitHub que parece escuro na captura (o estilo computado é
   branco), AVIF sem suporte. Em SVG faltam `textPath`, uma posição por caractere e texto em arquivos usados
   como imagem.
2. **Scripts:** rejeição não tratada na Twitch (leitura de propriedade de `undefined`); `document.referrer`
   sempre vazio.
   O `SCRIPT_TIME` da Cloudflare e do The New York Times era espera de rede (DNS lento, pedidos em fila) e foi
   corrigido em `lumen-limits` (`waiting`), `lumen-script/src/vm/parallel_loads.rs` e `lumen-net/src/dns.rs`.
   Falta: na captura (`render`), `XMLHttpRequest` e `fetch()` ainda bloqueiam, um por vez; o `SCRIPT_CALL_DEPTH`
   do The New York Times era `class extends String` (corrigido em `vm/native_base.rs`). Um quadro dele ainda leva
   uns 35 s, em grande parte interpretando a hidratação do React (perfil: hash de estilos com `charCodeAt`, visita da AST do
   GraphQL). O interpretador ganhou índice em objetos, `Map` e `Set` grandes (`key_index.rs`), máscara de nomes
   por ambiente e atalhos para números e folhas: 3x menos no benchmark local, mas só uns 3% no The New York Times
   (54,5 s para 52,8 s de CPU, os mesmos 231 milhões de passos). Lá o custo é espalhado por passo (~0,2 µs), sem
   ponto quente; ganho grande pede outra execução (compilar a árvore para bytecode com variáveis já resolvidas).
   Ao comparar, confira o número de nós (~16.300 na página completa) e de passos: com falha de rede a página
   monta pela metade e parece 4x mais rápida. Lote de 17 sites repetido depois disso: 17 renderizam, sem
   `SCRIPT_TIME` nem `SCRIPT_CALL_DEPTH`; npm, Guardian, GitHub e Mozilla dão o mesmo resultado no binário anterior
   e no novo. A bandeira animada da Mozilla só aparece em alguns instantes da captura (não comparado com um
   navegador). A coluna estreita da
   manchete era `array.raw` respondendo em todo array (o Emotion descartava estilos), corrigido em
   `vm/members.rs`. O véu do aviso de privacidade ficava atrás das setas
   do menu e das fotos: caixas fixas perdiam o `z-index` do pai, corrigido em `lumen-layout/src/stacking.rs`.
   Falta: uma caixa que escapa do recorte (`overflow`) de um pai no caminho ainda usa a ordem antiga.
   ESPN: a foto do destaque saía cinza porque `srcset` e `<picture>` não eram lidos; feito em
   `lumen-css/src/image_source.rs`.
   Os botões sobre os cartões de vídeo (floats dentro de itens flex) e o ícone de play fora do
   centro (`translateZ`) também foram corrigidos. Medir um elemento criado no mesmo script dava
   0, e o slick da ESPN gravava `width: 0px`; feito em `lumen-engine/src/script_layout.rs`. Limites:
   a medida não conta animações em curso, e esgotado o tempo (2 s mais 1/4 do decorrido) vale o
   último layout. No NYT cada layout leva perto de 1 s.
   `cssRules` agora lista as regras de `<style>`
   e `<link>` (`dom_api/cssom.rs`, `lumen-css/src/rule_text.rs`); escrever em `rule.style`, `selectorText` e
   `keyText` muda a folha (`lumen-css/src/rule_edit.rs`), mas não `media.mediaText` nem as regras de um
   `new CSSStyleSheet()`, que não têm `style`. Tratadores `on...` (propriedades e
   atributos) e `elemento.click()` funcionam (`lumen-script/src/vm/event_handlers.rs`); faltam `window.onerror`,
   a ação padrão em `dispatchEvent(new MouseEvent('click'))` e enviar por script um formulário POST. **Teste instável:** `memory_budget`
   (fotos) passa de 100 MiB em parte das rodadas no Linux, também no commit `6100bf8` (96 a 113 MiB): as fotos
   são decodificadas ao mesmo tempo em `parallel.rs`. Folhas de outra
   origem com `crossorigin` devolvem lista vazia porque não são carregadas com CORS. `Object.keys` de uma instância de
   subclasse de `String` não lista os índices dos caracteres.
3. **Lacunas da política de referrer:** atributo `referrerpolicy` nos elementos, `fetch(url, { referrerPolicy })`,
   `same-origin` em redirecionamento para outra origem (hoje envia a origem) e política vinda só do cabeçalho
   dentro de processos de conteúdo isolados (lá só o `<meta>` vale).
4. **`transform`:** `skew` e `rotate` são ignorados em caixas HTML; a pintura só conhece translação e escala
   (`CssTransform2D`). É uma etapa própria.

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
