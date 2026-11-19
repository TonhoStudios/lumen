# Visão Geral da Arquitetura do Lumen

O Lumen é estruturado como um motor de renderização web modular e seguro por construção, escrito em Rust (`Edition 2021`, `Apache-2.0`). Todos os crates aplicam `#![forbid(unsafe_code)]`, limitam alocações por meio de `lumen-limits` e separam o processamento de conteúdo não confiável da renderização privilegiada no host.

---

## 1. Pipeline de Renderização Ponta a Ponta

```text
  Bytes HTML  ──▶ [ lumen-html ] ──▶ DOM em Arena (índices u32) ──┐
                                                                  ▼
  Bytes CSS   ──▶ [ lumen-css ]  ──▶ Cascata e Estilo Computado ──┼──▶ [ lumen-layout ] ──▶ DisplayList
                                                                  ▲
  Bytes Fonte ──▶ [ lumen-font ] ──▶ Métricas e Contornos ────────┘
                                                                          │
                                    Fronteira CPU -> GPU / Backend        │
                                    (DisplayList tipada e serializável)   ▼
                                                                   PaintBackend
                                                                 (lumen-raster-cpu)
                                                                          │
                                                                          ▼
                                                                 Framebuffer RGBA8 / PNG
```

### Estágios do Pipeline

1. **Ingestão de HTML (`lumen-html` -> `lumen-dom`):**
   - Valida o tamanho em bytes da entrada contra `ResourceLimits::max_html_bytes`.
   - Tokeniza fluxos HTML5 e constrói uma árvore DOM plana apoiada em arena (`lumen-dom`).
   - Strings (nomes de tags, chaves/valores de atributos e payloads de texto) são deduplicadas por um internador de strings limitado por `max_string_bytes`.
2. **Estilização e Cascata (`lumen-css`):**
   - Valida tamanho da folha de estilos (`max_css_bytes`), quantidade de regras (`max_css_rules`), seletores por regra (`max_selectors_per_rule`) e declarações por regra (`max_declarations_per_rule`).
   - Avalia seletores sobre os nós de `lumen-dom`, resolve herança/cascata e produz estilos computados compactos.
3. **Tipografia e Extração de Glifos (`lumen-font`):**
   - Lê tabelas TrueType/OpenType com segurança em Rust puro (`#![forbid(unsafe_code)]`), sem aritmética de ponteiros nem conversões de memória bruta.
   - Impõe tetos para tamanho da fonte (`max_font_bytes`), número de glifos (`max_font_glyphs`), contornos (`max_glyph_contours`), pontos de contorno (`max_glyph_points`) e profundidade de recursão de glifos compostos (`max_composite_glyph_depth`).
   - Fornece métricas para o layout e rasterização analítica de glifos para backends em CPU.
4. **Layout (`lumen-layout`):**
   - Calcula geometria de blocos, fluxo inline e flexbox a partir do DOM estilizado e das métricas de fonte.
   - Limita a geração de caixas (`max_layout_boxes`) e os passos iterativos de layout (`max_layout_steps`) para impedir reflow exponencial ou estouro de pilha em documentos patológicos.
   - Emite uma `DisplayList` plana e resolvida (`lumen-display`).
5. **Display List e Contrato de Backend (`lumen-display` -> `PaintBackend`):**
   - `DisplayList` é uma sequência autocontida e serializável de comandos de desenho (retângulos sólidos, bordas, recortes arredondados, camadas de opacidade, glifos posicionados), limitada por `max_display_items` e `max_positioned_glyphs`.
   - `PaintBackend` define a interface estreita implementada pelos renderizadores.
6. **Rasterização e Saída (`lumen-raster-cpu`):**
   - O Marco 1 (M1) fornece um rasterizador CPU 2D RGBA8 determinístico e um codificador PNG em Rust puro.
   - Valida largura, altura e tamanho total em bytes do framebuffer (`width * height * 4`) via `ResourceLimits::validate_framebuffer_dimensions`, além das profundidades das pilhas de recorte (`max_clip_stack_depth`) e opacidade (`max_opacity_stack_depth`).
7. **Orquestração e Ferramentas (`lumen-ipc`, `lumen-engine`, `lumen-cli`):**
   - `lumen-ipc` define mensagens tipadas e abstrações de canal separando o trabalho de conteúdo da execução do host.
   - `lumen-engine` orquestra o pipeline para integradores.
   - `lumen-cli` expõe renderização headless (`render <input.html> <output.png>`) e benchmarks reproduzíveis.

---

## 2. Modelo de Dados em Arena (Índices `u32`)

Em vez de árvores baseadas em ponteiros com contagem de referências (`Rc`/`Arc`) que fragmentam memória e arriscam destruição recursiva profunda:

- **Armazenamento Contíguo:** Nós DOM, caixas de layout e comandos de exibição residem em arenas planas apoiadas em `Vec`, indexadas por identificadores compactos `u32`.
- **Destruição Determinística:** Descartar uma arena libera um buffer contíguo em operações $O(1)$ do alocador, sem travessia recursiva na pilha.
- **Localidade de Cache e Serializabilidade:** Índices `u32` mantêm os cabeçalhos dos nós compactos, melhoram o uso de cache da CPU durante cascata e layout e atravessam fronteiras de serialização/IPC de forma direta.
- **Capacidade Limitada:** Todos os índices e comprimentos são verificados contra os tetos de `lumen-limits` antes da alocação.

---

## 3. Separação Estrita CPU -> GPU

Um invariante fundamental do Lumen é a **fronteira unidirecional CPU -> GPU** ancorada em `lumen-display`:

| Camada | Conhecimento Permitido | Conhecimento Proibido |
| :--- | :--- | :--- |
| **Núcleo de Conteúdo** (`lumen-dom`, `lumen-html`, `lumen-css`, `lumen-layout`, `lumen-font`) | Bytes, handles `u32` em arena, `ResourceLimits`, comandos de `DisplayList` | APIs de GPU, handles de janela do SO, contextos de driver, shaders, texturas brutas |
| **Contrato de Fronteira** (`lumen-display`, `lumen-ipc`) | `DisplayList` plana, trait `PaintBackend`, quadros IPC limitados | Ponteiros DOM, ASTs CSS, handles de arquivo de fonte |
| **Backend / Host** (`lumen-raster-cpu`, futuro `PaintBackend` GPU no M2) | Pixels de framebuffer ou buffers de comando GPU implementando `PaintBackend` | Estado de parsing HTML/CSS ou árvores DOM mutáveis |

Por que essa separação importa:

- **Segurança:** Conteúdo web não confiável nunca obtém acesso direto a drivers gráficos ou primitivas de janelas do SO.
- **Determinismo e Testabilidade:** Toda alteração de layout pode ser verificada inspecionando a `DisplayList` serializada ou renderizando de modo determinístico com `lumen-raster-cpu` em CI headless, sem depender de driver GPU.
- **Evolução Contínua no M2:** Adicionar renderização acelerada por hardware no Marco 2 exige apenas implementar `PaintBackend` em um processo host/GPU, mantendo `lumen-html`, `lumen-css`, `lumen-layout` e `lumen-display` intactos.

---

## 4. Crates Transversais de Infraestrutura

- **`lumen-limits`:** Fonte única de verdade para `ResourceLimits`, `LimitKind`, `LimitViolation` e `BudgetCounter`. Cada crate recebe os limites explicitamente em vez de embutir constantes mágicas.
- **`lumen-error`:** Centraliza o modelo de erro em quatro níveis (`Critical`, `High`, `Medium`, `Low`), sanitização de segredos (`sanitize_message`), instalação de panic hook (`install_panic_hook`) e persistência JSONL (`ErrorLogger`).
