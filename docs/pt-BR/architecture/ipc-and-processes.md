# Protocolo IPC e Arquitetura de Processos

O Lumen incorpora o isolamento de processos desde o Marco 1 por meio do crate `lumen-ipc`, migrando no Marco 5 (`v0.5.0`) para IPC em streaming apoiado pelo SO (`OsIpcChannel`), processos trabalhadores de conteúdo em sandbox (`SandboxSupervisor`) e contenção de falhas.

---

## 1. Fronteira Arquitetural: Conteúdo, Rede e Host

O Lumen divide responsabilidades entre três domínios de confiança distintos:

- **Domínio de Conteúdo Não Confiável:** Faz parsing de payloads brutos de HTML, CSS, scripts, fontes e imagens (`lumen-image`), constrói o DOM, executa lógica limitada de `<script>` e listeners de eventos DOM (`lumen-script`), executa cascata e layout (CSS Grid, `<table>`, posicionamento/`z-index`, controles de formulário, `ViewportScroll`, hit-testing sobre caixas `<a href>` e controles interativos, além de `build_accessibility_tree`) e emite uma `DisplayList` validada. Os crates de conteúdo (`lumen-html`, `lumen-dom`, `lumen-script`, `lumen-css`, `lumen-font`, `lumen-image`, `lumen-layout`) nunca acessam sockets, credenciais TLS ou handles de janela do SO.
- **Domínio de Rede (`lumen-net`, Marco 3):** Isola sockets TCP/DNS, enquadramento HTTP/1.1, TLS fail-closed (`rustls` + `webpki-roots`), descompressão limitada de `gzip`/`deflate`, orçamentos de redirecionamento e política de origem/esquema (páginas `http://` e `https://` são impedidas de buscar subrecursos ou navegar para `file://`). Todos os payloads de rede são validados contra `lumen-limits` antes de alcançarem os parsers de conteúdo. Os endereços dos hosts são guardados por 60 segundos, para no máximo 256 hosts (`dns.rs`).
- **Domínio Privilegiado do Host:** Detém os recursos do sistema operacional — superfícies nativas de janela e loops de entrada via `lumen-window` (FFI Win32 no Windows, X11 100% seguro sobre `UnixStream` no Linux, ou `HeadlessWindow`), arquivos de saída do rasterizador `PaintBackend`, armazenamento persistente de configuração/logs, resolução de arquivos locais e coordenação entre os domínios de Conteúdo e Rede.

Fronteiras estritas entre crates reforçam essa separação:

- **`lumen-engine` (`#![forbid(unsafe_code)]`)** permanece desacoplado de handles de janela do SO em `lumen-window` e de sockets brutos de `rustls`; ele coordena carregamento de documentos, carregamento de subrecursos (`<link rel="stylesheet">` e `<img>`), histórico limitado de navegação (`max_history_entries`), estado de `ViewportScroll`, interação com formulários/foco e exportação de snapshots de acessibilidade.
- **`lumen-net` (`#![forbid(unsafe_code)]`)** isola as dependências TLS externas (`rustls` e `webpki-roots`) estritamente fora dos crates de parsing de conteúdo e de apresentação de janela no host.
- **`lumen-window`** reside exclusivamente no lado de apresentação do host (usado por `lumen-cli open` ou integradores host), recebe pixels RGBA8 renderizados em `Framebuffer` e traduz eventos do SO de redimensionamento, rolagem, ponteiro, navegação de histórico, teclado (`KeyDown` incluindo `Tab`, `Enter`, `Space`), entrada de texto por caractere (`WindowEvent::TextInput { ch }`) e foco da janela (`WindowEvent::FocusChanged { focused }`) em requisições tipadas sem acessar estruturas internas de DOM, CSS ou TLS.

Nenhum ponteiro interno de DOM, objeto de folha de estilos, chave TLS ou descritor de arquivo bruto atravessa a fronteira. Toda interação entre domínios trafega como mensagens tipadas, explícitas e com tamanho limitado definidas em `lumen-ipc`.

---

## 2. Protocolo Tipado e Orçamentos de Quadro

Toda mensagem enviada por `lumen-ipc` segue invariantes estritos:

1. **Tamanho de Quadro Limitado:** Todo quadro serializado é verificado contra `ResourceLimits::max_ipc_frame_bytes` (padrão: `16 MiB`; `80 MiB` em `ResourceLimits::browsing()`, o suficiente para o maior script ou imagem decodificada; `1 MiB` em `ResourceLimits::strict_for_tests()`) antes da alocação ou decodificação.
2. **Variantes Tipadas de Mensagem:** A comunicação utiliza variantes de enum explicitamente marcadas em vez de blobs arbitrários sem estrutura:
   - **`HostToContent`:**
     - Núcleo e navegação (M1–M3): `LoadDocument`, `Resize`, `Scroll`, `PointerEvent`, `Shutdown`, `NavigateBack` e `NavigateForward`.
     - Extensões de entrada, foco e sandbox (Marcos 4–5):
       - **`KeyInput { key_code, shift, alt }`** — despacha entrada tipada de controle por teclado (como navegação por `Tab`, `Enter`, `Space`, setas e teclas de edição) através da fronteira de IPC.
       - **`TextInput { text }`** — entrega entrada textual UTF-8 (originada de `WindowEvent::TextInput { ch }`) ao controle de formulário em foco, limitada por `max_form_text_bytes` e `max_ipc_frame_bytes`.
       - **`FocusNode { node_id }`** (`Option<u32>`) — foca explicitamente um nó alvo na arena do DOM (`Some(id)`) ou limpa o foco ativo (`None`), sincronizando com transições de foco no host (`WindowEvent::FocusChanged`).
       - **`PingSandbox` / `SimulateCrash`** (Marco 5) — consulta o isolamento de privilégios do worker (`SandboxStatus`) ou provoca encerramento controlado do worker em testes de recuperação.
     - Intermediário de recursos: **`FetchResponse { request_id, status, final_url, headers, body }`** e **`FetchFailed { request_id, tier, code }`** respondem a um `ContentToHost::Fetch` com o mesmo id.
     - Fontes do sistema: **`SystemFontData { request_id, bytes }`** responde a um `ContentToHost::SystemFont { request_id, name }`: o arquivo da fonte (no máximo 64 MiB), ou `None`. Um nome é um nome de arquivo simples de até 64 bytes (letras ASCII, dígitos e `-_.[]`, sem começar com ponto); qualquer outra coisa é um quadro corrompido. O host só envia um arquivo quando ele mesmo usa fontes reserva do sistema, o nome é um dos candidatos fixos e ele ainda não enviou esse nome a este processo de conteúdo.
   - **`ContentToHost`:** `FrameReady(DisplayList)`, `ImageData { id, width, height, pixels }` e `ViewFrame(bytes)` (quadros de documentos embutidos cujas imagens se referem a pixels enviados uma vez, por resumo do conteúdo), `Busy` (sinal de vida que reinicia a espera de `worker_timeout_ms` do host), `Fetch { request_id, url, method, headers, body, referrer }` (um pedido que a página fez depois de carregar, que o host busca para o worker isolado; `referrer` é um endereço de até `max_url_bytes` e o número de uma política, e um número desconhecido é um quadro corrompido), `RequestResource { url }`, `Navigate { url }`, `ErrorEvent { tier, code, message }` e **`SandboxStatus { pid, sandboxed, fs_blocked, net_blocked, gpu_blocked, estimated_mem_bytes }`** (Marco 5).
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

### Marco M5 (Entregue em `0.5.0`): `OsIpcChannel` e Sandbox do SO

- Migra os pipelines em `lumen-engine` (`render_document_pipeline_with_state`, `NavigatorSession::dispatch_ipc_control`, `fetch_url_via_ipc`) para endpoints **`OsIpcChannel`** (`os_ipc_pair`) em cache apoiados em sockets do SO (`std::os::unix::net::UnixStream::pair` em Unix/Linux e `TcpStream` em loopback `127.0.0.1` no Windows).
- `read_lipc_frame` valida o cabeçalho mágico de 8 bytes `"LIPC"` e `max_ipc_frame_bytes` **antes** de alocar qualquer buffer de payload, eliminando picos de alocação em cabeçalhos forjados.
- **`SandboxSupervisor` e Scripting no Worker:** `lumen-engine` executa blocos `<script>` tanto em `render_worker_display_list` quanto em `render_document_pipeline_with_state`, mantendo falhas de combustível (`max_script_steps`), profundidade (`max_script_call_depth`) e heap (`max_script_heap_bytes`) confinadas ao domínio de conteúdo não confiável e encaminhadas via `ContentToHost::ErrorEvent` quando executam em workers isolados.
- `SandboxSupervisor` inicializa processos filhos isolados de conteúdo (`lumen-cli worker` / `maybe_run_sandbox_worker_from_env`) com `.env_clear()` (removendo `HOME`, `USERPROFILE`, `APPDATA`, `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY`), diretório jail temporário vazio somente leitura como `current_dir`, gravação direta de logs em disco desativada (`set_sandbox_log_sink_enabled(false)`) e portões `SandboxPolicy` fail-closed bloqueando acesso ambiental a sistema de arquivos, rede e GPU/janela.
- Ao detectar encerramento do worker (`SimulateCrash` ou `IPC_CHANNEL_CLOSED` inesperado), `SandboxSupervisor` registra `ErrorTier::Critical` (`"CONTENT_WORKER_CRASHED"`) e reinicia automaticamente um novo worker isolado até o teto `ResourceLimits::max_worker_restarts` (`ErrorTier::High` `"WORKER_RESTARTS"` ao esgotar o limite).

---

## 4. Semântica de Falha e Recuperação

- **Panic Não Tratado ou Queda de Worker:** Se um processo isolado de conteúdo ou rede abortar ou falhar na inicialização do sandbox/IPC, o host registra uma entrada `ErrorTier::Critical` (`critical.jsonl`) e isola a falha à sessão do documento afetado sem derrubar a aplicação host.
- **Quadro Corrompido:** Um quadro IPC malformado ou acima do limite gera um registro `ErrorTier::High` (`high.jsonl`), encerra o canal/sessão não confiável com segurança e preserva a estabilidade do host.
- **Diagnósticos Sanitizados:** Payloads de erro trocados via IPC (`ContentToHost::ErrorEvent` e `NetToHost::FetchError`) passam por `lumen-error::sanitize_message` antes da persistência para que conteúdo não confiável ou servidores remotos não forjem linhas de log nem exponham credenciais.
