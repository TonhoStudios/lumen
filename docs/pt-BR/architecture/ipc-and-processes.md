# Protocolo IPC e Arquitetura de Processos

O Lumen incorpora o isolamento de processos desde o Marco 1 por meio do crate `lumen-ipc`, mesmo enquanto os Marcos 1 a 4 executam em um único processo do sistema operacional para validação rápida e determinística.

---

## 1. Fronteira Arquitetural: Conteúdo, Rede e Host

O Lumen divide responsabilidades entre três domínios de confiança distintos:

- **Domínio de Conteúdo Não Confiável:** Faz parsing de payloads brutos de HTML, CSS, fontes e imagens (`lumen-image`), constrói o DOM, executa cascata e layout (CSS Grid, `<table>`, posicionamento/`z-index`, controles de formulário, `ViewportScroll`, hit-testing sobre caixas `<a href>` e controles interativos, além de `build_accessibility_tree`) e emite uma `DisplayList` validada. Os crates de conteúdo (`lumen-html`, `lumen-dom`, `lumen-css`, `lumen-font`, `lumen-image`, `lumen-layout`) nunca acessam sockets, credenciais TLS ou handles de janela do SO.
- **Domínio de Rede (`lumen-net`, Marco 3):** Isola sockets TCP/DNS, enquadramento HTTP/1.1, TLS fail-closed (`rustls` + `webpki-roots`), descompressão limitada de `gzip`/`deflate`, orçamentos de redirecionamento e política de origem/esquema (páginas `http://` e `https://` são impedidas de buscar subrecursos ou navegar para `file://`). Todos os payloads de rede são validados contra `lumen-limits` antes de alcançarem os parsers de conteúdo.
- **Domínio Privilegiado do Host:** Detém os recursos do sistema operacional — superfícies nativas de janela e loops de entrada via `lumen-window` (FFI Win32 no Windows, X11 100% seguro sobre `UnixStream` no Linux, ou `HeadlessWindow`), arquivos de saída do rasterizador `PaintBackend`, armazenamento persistente de configuração/logs, resolução de arquivos locais e coordenação entre os domínios de Conteúdo e Rede.

Fronteiras estritas entre crates reforçam essa separação:

- **`lumen-engine` (`#![forbid(unsafe_code)]`)** permanece desacoplado de handles de janela do SO em `lumen-window` e de sockets brutos de `rustls`; ele coordena carregamento de documentos, carregamento de subrecursos (`<link rel="stylesheet">` e `<img>`), histórico limitado de navegação (`max_history_entries`), estado de `ViewportScroll`, interação com formulários/foco e exportação de snapshots de acessibilidade.
- **`lumen-net` (`#![forbid(unsafe_code)]`)** isola as dependências TLS externas (`rustls` e `webpki-roots`) estritamente fora dos crates de parsing de conteúdo e de apresentação de janela no host.
- **`lumen-window`** reside exclusivamente no lado de apresentação do host (usado por `lumen-cli open` ou integradores host), recebe pixels RGBA8 renderizados em `Framebuffer` e traduz eventos do SO de redimensionamento, rolagem, ponteiro, navegação de histórico, teclado (`KeyDown` incluindo `Tab`, `Enter`, `Space`), entrada de texto por caractere (`WindowEvent::TextInput { ch }`) e foco da janela (`WindowEvent::FocusChanged { focused }`) em requisições tipadas sem acessar estruturas internas de DOM, CSS ou TLS.

Nenhum ponteiro interno de DOM, objeto de folha de estilos, chave TLS ou descritor de arquivo bruto atravessa a fronteira. Toda interação entre domínios trafega como mensagens tipadas, explícitas e com tamanho limitado definidas em `lumen-ipc`.

---

## 2. Protocolo Tipado e Orçamentos de Quadro

Toda mensagem enviada por `lumen-ipc` segue invariantes estritos:

1. **Tamanho de Quadro Limitado:** Todo quadro serializado é verificado contra `ResourceLimits::max_ipc_frame_bytes` (padrão: `16 MiB`; `1 MiB` em `ResourceLimits::strict_for_tests()`) antes da alocação ou decodificação.
2. **Variantes Tipadas de Mensagem:** A comunicação utiliza variantes de enum explicitamente marcadas em vez de blobs arbitrários sem estrutura:
   - **`HostToContent`:**
     - Núcleo e navegação (M1–M3): `LoadDocument`, `Resize`, `Scroll`, `PointerEvent`, `Shutdown`, `NavigateBack` e `NavigateForward`.
     - Extensões de entrada e foco (Marco 4):
       - **`KeyInput { key_code, shift, alt }`** — despacha entrada tipada de controle por teclado (como navegação por `Tab`, `Enter`, `Space`, setas e teclas de edição) através da fronteira de IPC.
       - **`TextInput { text }`** — entrega entrada textual UTF-8 (originada de `WindowEvent::TextInput { ch }`) ao controle de formulário em foco, limitada por `max_form_text_bytes` e `max_ipc_frame_bytes`.
       - **`FocusNode { node_id }`** (`Option<u32>`) — foca explicitamente um nó alvo na arena do DOM (`Some(id)`) ou limpa o foco ativo (`None`), sincronizando com transições de foco no host (`WindowEvent::FocusChanged`).
   - **`ContentToHost`:** `FrameReady(DisplayList)`, `RequestResource { url }`, `Navigate { url }` e `ErrorEvent { tier, code, message }`.
   - **`HostToNet` (Separação de Rede do Marco 3):**
     - `Fetch { request_id, url }` — solicita uma busca HTTP/HTTPS limitada ao domínio de rede.
     - **`CancelFetch { request_id }`** — cancela com segurança uma busca em andamento ou na fila ao navegar para outra página, encerrar uma sessão ou atingir limites de subrecursos.
   - **`NetToHost` (Separação de Rede do Marco 3):**
     - `ResponseChunk { request_id, data }` — transmite bytes limitados da resposta de volta ao host.
     - `ResponseEnd { request_id, status }` — sinaliza conclusão limpa da resposta com o código de status HTTP.
     - **`FetchError { request_id, tier, code, message }`** — reporta falhas sanitizadas de TLS, política de origem, timeout, redirecionamento ou orçamento HTTP via IPC com `ErrorTier` estruturado (`High` para violações de política TLS/segurança, `Medium` para timeouts e rejeições por limites).
3. **Decodificação Fail-Closed:** Cabeçalhos corrompidos, payloads truncados, discriminantes de enum fora do intervalo, strings UTF-8 inválidas ou quadros acima do limite são rejeitados de forma segura e registrados via `lumen-error` no nível `ErrorTier::High` (`Subsystem::Ipc`), sem causar panics nem alocações ilimitadas.

---

## 3. Abstração de Canal: `InProcessChannel` -> `OsIpcChannel`

`lumen-ipc` desacopla a semântica das mensagens do transporte subjacente por meio de uma abstração de canal:

### Marcos M1–M4: `InProcessChannel`

- Opera sobre filas seguras em memória (`std::sync::mpsc`) dentro de um único processo.
- Preserva exatamente as mesmas etapas de serialização, validação e verificação de `max_ipc_frame_bytes` para `HostToContent` (incluindo `KeyInput`, `TextInput` e `FocusNode`), `ContentToHost`, `HostToNet` (incluindo `CancelFetch`) e `NetToHost` (incluindo `FetchError`), garantindo que falhas de serialização e violações de orçamento sejam detectadas já nos testes unitários e no CI.
- Permite execução headless determinística (`lumen-cli render`, `HeadlessWindow`) e navegação interativa local/remota (`lumen-cli open`) sem sobrecarga de inicialização de IPC do SO.

### Marco M5: `OsIpcChannel` e Sandbox do SO

- Substitui `InProcessChannel` em tempo de execução entre o processo host privilegiado, processos trabalhadores de conteúdo isolados e o processo dedicado de rede por `OsIpcChannel`, apoiado em primitivas nativas de IPC do SO (pipes, sockets de domínio ou anéis de memória compartilhada) no **Windows** e no **Linux**.
- Processos trabalhadores de conteúdo descartam privilégios ambientais do SO (sistema de arquivos, rede e acesso direto a GPU/janelas) dentro de um sandbox do SO antes de processar qualquer byte não confiável.
- Como `lumen-engine`, `lumen-layout`, `lumen-image`, `lumen-net` e `lumen-display` já se comunicam estritamente por mensagens tipadas de `lumen-ipc` (`HostToContent`, `ContentToHost`, `HostToNet`, `NetToHost`) e quadros `DisplayList`, migrar de `InProcessChannel` para `OsIpcChannel` não exige reescrever a lógica de HTML, CSS, fontes, imagens, layout ou rede.

---

## 4. Semântica de Falha e Recuperação

- **Panic Não Tratado ou Queda de Worker:** Se um processo isolado de conteúdo ou rede abortar ou falhar na inicialização do sandbox/IPC, o host registra uma entrada `ErrorTier::Critical` (`critical.jsonl`) e isola a falha à sessão do documento afetado sem derrubar a aplicação host.
- **Quadro Corrompido:** Um quadro IPC malformado ou acima do limite gera um registro `ErrorTier::High` (`high.jsonl`), encerra o canal/sessão não confiável com segurança e preserva a estabilidade do host.
- **Diagnósticos Sanitizados:** Payloads de erro trocados via IPC (`ContentToHost::ErrorEvent` e `NetToHost::FetchError`) passam por `lumen-error::sanitize_message` antes da persistência para que conteúdo não confiável ou servidores remotos não forjem linhas de log nem exponham credenciais.
