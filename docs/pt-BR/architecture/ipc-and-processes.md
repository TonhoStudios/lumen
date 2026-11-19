# Protocolo IPC e Arquitetura de Processos

O Lumen incorpora o isolamento de processos desde o Marco 1 por meio do crate `lumen-ipc`, mesmo enquanto os Marcos 1 a 4 executam em um único processo do sistema operacional para validação rápida e determinística.

---

## 1. Fronteira Arquitetural: Conteúdo vs. Host

O Lumen divide responsabilidades entre dois domínios de confiança distintos:

- **Domínio de Conteúdo Não Confiável:** Faz parsing de payloads brutos de HTML, CSS e fontes, constrói o DOM, executa cascata e layout e emite uma `DisplayList` validada.
- **Domínio Privilegiado do Host:** Detém os recursos do sistema operacional (superfícies de janela, `PaintBackend` GPU / arquivos de saída do rasterizador CPU, armazenamento persistente de configuração/logs e futuro transporte de rede no M3).

Nenhum ponteiro interno de DOM, objeto de folha de estilos ou descritor de arquivo bruto atravessa a fronteira. Toda interação entre domínios trafega como mensagens tipadas, explícitas e com tamanho limitado definidas em `lumen-ipc`.

---

## 2. Protocolo Tipado e Orçamentos de Quadro

Toda mensagem enviada por `lumen-ipc` segue invariantes estritos:

1. **Tamanho de Quadro Limitado:** Todo quadro serializado é verificado contra `ResourceLimits::max_ipc_frame_bytes` (padrão: `16 MiB`; `1 MiB` em `ResourceLimits::strict_for_tests()`) antes da alocação ou decodificação.
2. **Variantes Tipadas de Mensagem:** Requisições (como renderizar um documento com dimensões de viewport e `ResourceLimits`) e respostas (como `DisplayList` serializada, resumos estruturados de `LumenError` ou telemetria de quadro) usam tipos explicitamente marcados em vez de blobs arbitrários sem estrutura.
3. **Decodificação Fail-Closed:** Cabeçalhos corrompidos, payloads truncados, discriminantes de enum fora do intervalo ou quadros acima do limite são rejeitados de forma segura e registrados via `lumen-error` no nível `ErrorTier::High` (`Subsystem::Ipc`), sem causar panics nem alocações ilimitadas.

---

## 3. Abstração de Canal: `InProcessChannel` -> `OsIpcChannel`

`lumen-ipc` desacopla a semântica das mensagens do transporte subjacente por meio de uma abstração de canal:

### Marcos M1–M4: `InProcessChannel`

- Opera sobre filas seguras em memória dentro de um único processo.
- Preserva exatamente as mesmas etapas de serialização, validação e verificação de `max_ipc_frame_bytes` do transporte entre processos, garantindo que falhas de serialização e violações de orçamento sejam detectadas já nos testes unitários e no CI.
- Permite execução headless determinística (`lumen-cli render`) sem sobrecarga de inicialização de IPC do SO.

### Marco M5: `OsIpcChannel` e Sandbox do SO

- Substitui `InProcessChannel` em tempo de execução entre o processo host privilegiado e processos trabalhadores de conteúdo isolados por `OsIpcChannel`, apoiado em primitivas nativas de IPC do SO (pipes, sockets de domínio ou anéis de memória compartilhada) no **Windows** e no **Linux**.
- Processos trabalhadores de conteúdo descartam privilégios ambientais do SO (sistema de arquivos, rede e acesso direto a GPU/janelas) dentro de um sandbox do SO antes de processar qualquer byte não confiável.
- Como `lumen-engine`, `lumen-layout` e `lumen-display` já se comunicam estritamente por mensagens tipadas de `lumen-ipc` e quadros `DisplayList`, migrar de `InProcessChannel` para `OsIpcChannel` não exige reescrever a lógica de HTML, CSS, fontes ou layout.

---

## 4. Semântica de Falha e Recuperação

- **Panic Não Tratado ou Queda de Worker:** Se um processo de conteúdo isolado abortar ou falhar na inicialização do sandbox/IPC, o host registra uma entrada `ErrorTier::Critical` (`critical.jsonl`) e isola a falha à sessão do documento afetado sem derrubar a aplicação host.
- **Quadro Corrompido:** Um quadro IPC malformado ou acima do limite gera um registro `ErrorTier::High` (`high.jsonl`), encerra o canal/sessão não confiável com segurança e preserva a estabilidade do host.
- **Diagnósticos Sanitizados:** Payloads de erro trocados via IPC passam por `lumen-error::sanitize_message` antes da persistência para que conteúdo não confiável não forje linhas de log nem exponha credenciais.
