# Protocolo IPC e Arquitetura de Processos

O Lumen incorpora o isolamento de processos desde o Marco 1 por meio do crate `lumen-ipc`, mesmo enquanto os Marcos 1 a 4 executam em um único processo do sistema operacional para validação rápida e determinística.

---

## 1. Fronteira Arquitetural: Conteúdo vs. Host (`lumen-engine` vs. `lumen-window`)

O Lumen divide responsabilidades entre dois domínios de confiança distintos:

- **Domínio de Conteúdo Não Confiável:** Faz parsing de payloads brutos de HTML, CSS, fontes e imagens (`lumen-image`), constrói o DOM, executa cascata e layout (aplicando `ViewportScroll` e hit-testing sobre caixas `<a href>`) e emite uma `DisplayList` validada.
- **Domínio Privilegiado do Host:** Detém os recursos do sistema operacional — superfícies nativas de janela e loops de entrada via `lumen-window` (FFI Win32 no Windows, X11 100% seguro sobre `UnixStream` no Linux, ou `HeadlessWindow`), arquivos de saída do rasterizador `PaintBackend`, armazenamento persistente de configuração/logs, resolução de arquivos locais e futuro transporte de rede no M3.

Uma fronteira central do Marco 2 impõe separação estrita entre **`lumen-engine`** e **`lumen-window`**:

- **`lumen-engine` (`#![forbid(unsafe_code)]`)** tem zero dependência de `lumen-window` ou handles de janela do SO. Ele coordena o pipeline de conteúdo, o histórico limitado de navegação (`max_history_entries`), a resolução de links locais `<a href>` e o estado de `ViewportScroll` via `lumen-ipc`.
- **`lumen-window`** reside exclusivamente no lado de apresentação do host (usado por `lumen-cli open` ou integradores host), recebe pixels RGBA8 renderizados em `Framebuffer` e traduz eventos do SO de redimensionamento, rolagem, ponteiro e navegação de histórico em requisições tipadas sem acessar estruturas internas de DOM ou parsing.

Nenhum ponteiro interno de DOM, objeto de folha de estilos ou descritor de arquivo bruto atravessa a fronteira. Toda interação entre domínios trafega como mensagens tipadas, explícitas e com tamanho limitado definidas em `lumen-ipc`.

---

## 2. Protocolo Tipado e Orçamentos de Quadro

Toda mensagem enviada por `lumen-ipc` segue invariantes estritos:

1. **Tamanho de Quadro Limitado:** Todo quadro serializado é verificado contra `ResourceLimits::max_ipc_frame_bytes` (padrão: `16 MiB`; `1 MiB` em `ResourceLimits::strict_for_tests()`) antes da alocação ou decodificação.
2. **Variantes Tipadas de Mensagem:** A comunicação utiliza variantes de enum explicitamente marcadas em vez de blobs arbitrários sem estrutura:
   - **`HostToContent`:** `LoadDocument`, `Resize`, `Scroll`, `PointerEvent`, **`NavigateBack`**, **`NavigateForward`** e `Shutdown`.
   - **`ContentToHost`:** `FrameReady(DisplayList)`, `RequestResource { url }`, `Navigate { url }` e `ErrorEvent { tier, code, message }`.
   - **`HostToNet` / `NetToHost` (reservadas para rede no M3):** `Fetch`, `ResponseChunk` e `ResponseEnd`.
   - No Marco 2, `Scroll` atualiza os deslocamentos `ViewportScroll`, `PointerEvent` dispara hit-testing sobre links `<a href>` (emitindo `ContentToHost::Navigate` de volta ao host), e `NavigateBack` / `NavigateForward` percorrem o histórico limitado da sessão (`ResourceLimits::max_history_entries`).
3. **Decodificação Fail-Closed:** Cabeçalhos corrompidos, payloads truncados, discriminantes de enum fora do intervalo ou quadros acima do limite são rejeitados de forma segura e registrados via `lumen-error` no nível `ErrorTier::High` (`Subsystem::Ipc`), sem causar panics nem alocações ilimitadas.

---

## 3. Abstração de Canal: `InProcessChannel` -> `OsIpcChannel`

`lumen-ipc` desacopla a semântica das mensagens do transporte subjacente por meio de uma abstração de canal:

### Marcos M1–M4: `InProcessChannel`

- Opera sobre filas seguras em memória (`std::sync::mpsc`) dentro de um único processo.
- Preserva exatamente as mesmas etapas de serialização, validação e verificação de `max_ipc_frame_bytes` do transporte entre processos, garantindo que falhas de serialização e violações de orçamento sejam detectadas já nos testes unitários e no CI.
- Permite execução headless determinística (`lumen-cli render`, `HeadlessWindow`) e navegação interativa local (`lumen-cli open`) sem sobrecarga de inicialização de IPC do SO.

### Marco M5: `OsIpcChannel` e Sandbox do SO

- Substitui `InProcessChannel` em tempo de execução entre o processo host privilegiado e processos trabalhadores de conteúdo isolados por `OsIpcChannel`, apoiado em primitivas nativas de IPC do SO (pipes, sockets de domínio ou anéis de memória compartilhada) no **Windows** e no **Linux**.
- Processos trabalhadores de conteúdo descartam privilégios ambientais do SO (sistema de arquivos, rede e acesso direto a GPU/janelas) dentro de um sandbox do SO antes de processar qualquer byte não confiável.
- Como `lumen-engine`, `lumen-layout`, `lumen-image` e `lumen-display` já se comunicam estritamente por mensagens tipadas de `lumen-ipc` e quadros `DisplayList`, migrar de `InProcessChannel` para `OsIpcChannel` não exige reescrever a lógica de HTML, CSS, fontes, imagens ou layout.

---

## 4. Semântica de Falha e Recuperação

- **Panic Não Tratado ou Queda de Worker:** Se um processo de conteúdo isolado abortar ou falhar na inicialização do sandbox/IPC, o host registra uma entrada `ErrorTier::Critical` (`critical.jsonl`) e isola a falha à sessão do documento afetado sem derrubar a aplicação host.
- **Quadro Corrompido:** Um quadro IPC malformado ou acima do limite gera um registro `ErrorTier::High` (`high.jsonl`), encerra o canal/sessão não confiável com segurança e preserva a estabilidade do host.
- **Diagnósticos Sanitizados:** Payloads de erro trocados via IPC passam por `lumen-error::sanitize_message` antes da persistência para que conteúdo não confiável não forje linhas de log nem exponha credenciais.
