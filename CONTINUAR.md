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

## Pendências, na ordem sugerida

1. **Cloudflare: menu de idioma desenhado aberto** sobre o topo da página. Causa desconhecida. Não foi verificado
   se a nova ordem de pintura influencia: compare primeiro com um build de `ed1ba81`. `elementFromPoint(700, 150)`
   não acha o menu, embora ele apareça na imagem. Próximo passo: achar o elemento com o texto "Language & region"
   e listar `visibility`, `opacity`, `pointer-events` e `style` dos ancestrais.
2. **GitHub: topo vazio.** O `h1` existe, mas o ancestral de classe `Intro__content__…` tem `opacity: 0`.
   Causa desconhecida. Próximo passo: ver no CSS e nos scripts o que deveria levar a opacidade a 1.
3. **Guardian: logotipo preto.** O SVG embutido usa `fill="var(--masthead-nav-link-text)"`. Hipótese ainda não
   confirmada no código: `var()` não é resolvido em atributos de apresentação. Comece por
   `crates/lumen-layout/src/svg/mod.rs` e `crates/lumen-css/src/svg_properties.rs`.
4. **Outros defeitos visuais:** botão "Sign in" da Stripe preto (`<mask>` de SVG sem suporte), texto cortado na
   busca do docs.rs, logotipo escuro do MDN, texto do "Sign up" do GitHub que parece escuro na captura
   (o estilo computado é branco), AVIF sem suporte, `transform: skew` ignorado.
5. **Scripts:** rejeição não tratada na Twitch (leitura de propriedade de `undefined`); `document.referrer`
   sempre vazio.
6. **Lacunas da política de referrer:** atributo `referrerpolicy` nos elementos, `fetch(url, { referrerPolicy })`,
   `same-origin` em redirecionamento para outra origem (hoje envia a origem) e política vinda só do cabeçalho
   dentro de processos de conteúdo isolados (lá só o `<meta>` vale).

Já descartado: a fonte 404 da BBC é erro do próprio site; quase todos os `SCRIPT_TYPE_ERROR` do lote são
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

## Antes de encerrar

Rode as verificações da regra 8 do `AGENTS.md`, repita o lote, confira que não há dados sensíveis nas mudanças
e apague este arquivo.
