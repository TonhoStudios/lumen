# Guia de Contribuição e Desenvolvimento

Este guia documenta os padrões de engenharia, verificações obrigatórias, regras de auditoria de `unsafe`, fluxo de changelog e normas de documentação bilíngue exigidos para todas as contribuições ao **Lumen**.

---

## 1. Toolchain Local e Verificações Obrigatórias

O Lumen tem como alvo **Windows** e **Linux** utilizando Rust stable (`Edition 2021`). Antes de concluir qualquer alteração de código, execute a suíte completa de verificação:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

Ao alterar estágios de layout, CSS, HTML, controles de formulário ou renderização, execute também o executor automatizado de reftests Web Platform Tests (WPT) via `lumen-cli wpt` para avaliar as fixtures em `tests/wpt/` e atualizar/verificar `tests/wpt/dashboard.json` e `tests/wpt/dashboard.md`:

```bash
cargo run -p lumen-cli -- wpt
```

### Política de Integração Contínua (`.github/workflows/ci.yml`)

As execuções manuais de CI (`workflow_dispatch`) rodam em `ubuntu-latest` e `windows-latest`, validando:

1. Formatação (`cargo fmt --check`)
2. Zero avisos sob `cargo clippy --workspace --all-targets -- -D warnings`
3. Aprovação nos testes unitários e de integração (`cargo test --workspace`)
4. **Portão de Isolamento de Dependências (M3–M12):** `cargo metadata --format-version 1 --locked` e `Cargo.lock` verificam que todos os membros do workspace, exceto `lumen-net`, `lumen-av1` e `lumen-alloc`, declaram `0` dependências externas diretas, os crates de núcleo/conteúdo/script/IPC/janela têm `0` dependências externas transitivas além do decodificador AV1 descrito abaixo e os crates TLS externos (`rustls` e `webpki-roots` com seu grafo transitivo travado) entram estritamente por `lumen-net`. Desde a `0.16.2`, uma segunda fronteira, `lumen-alloc`, é o único crate que pode depender do `mimalloc`, e só os executáveis `lumen-cli`, `lumen-runtime` e `lumen-content` podem depender de `lumen-alloc`. Uma terceira fronteira, `lumen-av1`, é o único crate que pode depender do `heifer-av1-dec` e não pode alcançar nenhum outro crate externo; só o `lumen-image` pode depender de `lumen-av1`.
5. **Portão de Tamanho do Binário Release:** executável de release `lumen-cli` estritamente `< 8 MB` (`8.388.608` bytes) no Linux e no Windows. O decodificador AV1 e os crates cuja velocidade não aparece no tempo de carregamento são compilados para tamanho (`[profile.release.package.*]` no `Cargo.toml`).

---

## 2. Padrões de Testes e Registro de Erros

- **Dados de Teste Isolados e Temporários:** Testes nunca devem ler nem depender de diretórios pessoais do usuário ou serviços externos na internet. Testes de rede devem executar estritamente contra listeners locais em loopback ou fixtures determinísticas em memória. Tanto `tests/reftests/` quanto `tests/wpt/` (`lumen-cli wpt`) operam de forma determinística sobre fixtures locais do repositório sem acesso externo à rede.
- **Isolamento de Logs de Erro:** Sempre que testar fluxos que emitem registros de `lumen-error`, redirecione os logs da thread para um diretório temporário autolimpante com `lumen_error::ScopedThreadLogDir::new_temp("...")` e utilize `lumen_limits::ResourceLimits::strict_for_tests()` quando aplicável.
- **Testes de Janela em Modo Headless:** Testes automatizados que exercitam loops de janela no host devem usar `lumen_window::HeadlessWindow` em vez de exigir um servidor gráfico ativo.
- **Orçamentos de Memória:** `crates/lumen-cli/tests/memory_budget.rs` gera páginas locais fixas e pesadas (fotos abaixo da área visível, um script grande com milhares de propriedades personalizadas), renderiza cada uma com `lumen-cli render --report-memory` e falha quando o pico de memória passa do orçamento. Um orçamento é o pico medido quando foi definido mais uma folga para diferenças entre plataformas. Quando uma mudança reduz a memória de vez, reduza o orçamento junto; nunca aumente um sem um motivo declarado e medido.
- **Cobertura de Entradas Não Confiáveis:** Toda correção de bug e novo recurso de parser/decodificador/layout/rede/IPC deve incluir testes cobrindo entradas válidas, entradas malformadas e rejeições por limites de recursos.
- **Conformidade com Log em Quatro Níveis:** Todo caminho de erro novo ou modificado deve registrar falhas via `lumen-error` no `ErrorTier` (`Critical`, `High`, `Medium`, `Low`) e `Subsystem` apropriados (incluindo `Image`, `Window`, `Net` e `Script`), sem expor segredos, tokens, cookies ou credenciais de URL não sanitizados.

---

## 3. Organização de Código, Auditoria de `unsafe` e Compatibilidade Multiplataforma

- Mantenha a raiz do repositório limpa; organize os módulos de implementação dentro dos crates dedicados em `crates/`.
- Mantenha código `unsafe` proibido em todos os membros do workspace (`unsafe_code = "forbid"` via `[lints] workspace = true`, além de `#![forbid(unsafe_code)]` na raiz de cada crate), exceto nas fronteiras auditadas `lumen-window` e `lumen-ffi` (veja o `AGENTS.md`, regra 13).
- **Registro Obrigatório em `UNSAFE_AUDIT.md`:** Qualquer bloco `unsafe` escrito no repositório em fronteira de sistema operacional (atualmente confinado estritamente ao **backend FFI Win32 de `lumen-window`**, que define `#![deny(unsafe_code)]` na raiz do crate) deve possuir justificativa de segurança local e ser registrado e auditado em [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md) na mesma alteração. A implementação X11 no Linux deve permanecer 100% em Rust seguro sobre `UnixStream`, e as primitivas criptográficas externas (`ring`) devem permanecer isoladas atrás de `lumen-net` e auditadas em [`UNSAFE_AUDIT.md`](../../../UNSAFE_AUDIT.md) e [`DEPENDENCIES.md`](../../../DEPENDENCIES.md).
- Preserve compatibilidade contínua entre **Windows** e **Linux** na manipulação de caminhos, timeouts de socket, resolução de variáveis de ambiente e blocos condicionais `#[cfg(...)]`.

---

## 4. Padrão de Documentação Bilíngue

- **Idioma Primário:** Toda documentação oficial em inglês fica em `docs/en/` (além de `README.md`, `DEPENDENCIES.md` e `UNSAFE_AUDIT.md` na raiz).
- **Espelho Exato em Português (`pt-BR`):** Todo arquivo em `docs/en/` deve possuir uma tradução sincronizada em português brasileiro em `docs/pt-BR/`, espelhando exatamente a mesma estrutura de pastas e nomes de arquivos.
- Nunca concentre toda a documentação em um arquivo monolítico; mantenha os tópicos modulares por domínio (`architecture/`, `roadmap/`, `security/`, `contributing/`).

---

## 5. Política de Changelog (A Partir da Versão `0.2.0`)

- **Versão Inicial (`0.1.0`):** A versão `0.1.0` é a entrega inicial e **não possui changelog**.
- **Versões Posteriores (`0.2.0+`):** Cada versão seguinte mantém sua própria pasta em `changelog/<versao>/` (por exemplo [`changelog/0.12.0/en.md`](../../../changelog/0.12.0/en.md) e [`changelog/0.12.0/pt-BR.md`](../../../changelog/0.12.0/pt-BR.md)) contendo dois arquivos sincronizados:
  - `changelog/<versao>/en.md` (inglês)
  - `changelog/<versao>/pt-BR.md` (português brasileiro)
- **Ordem Obrigatória das Categorias:**
  - Inglês (`en.md`): `New features`, `Improvements`, `Fixes`
  - Português (`pt-BR.md`): `Novas funcionalidades`, `Melhorias`, `Correções`
- Omita qualquer categoria que não possua entradas.
- Atualize os dois idiomas juntos a cada alteração visível ao usuário. Nunca reescreva notas já publicadas.
- Ao adicionar uma pasta de versão, execute `python tools/distribution/changelog_index.py` e inclua o [índice](../../../changelog/README.md) na alteração. Use `--check` para conferir sem gravar. Depois de um lançamento, e quando as notas de uma versão mudam na branch padrão, o fluxo `Refresh changelog index` gera o índice na branch `automation/changelog-index` e abre um pull request, ou atualiza o que estiver aberto, porque a branch padrão só aceita mudanças por pull request. Faça o merge para publicar o índice. As configurações do repositório precisam permitir que o GitHub Actions crie pull requests.
- O índice segue a ordem numérica das versões. O fluxo atualiza o índice quando as notas chegam à branch padrão e após a publicação bem-sucedida. Apenas o fluxo de lançamento passa `--published vX.Y.Z`. Versões acima da última publicada permanecem em desenvolvimento.

---

## 6. Atribuição de Terceiros e Verificação Zero-Leak

- **Disciplina Estrita de Dependências e Citações:** Siga [`DEPENDENCIES.md`](../../../DEPENDENCIES.md). Nunca cite, liste ou referencie bibliotecas, motores, ferramentas ou assets de terceiros não adotados em documentação, comentários ou código. Qualquer dependência adotada deve incluir créditos exatos aos autores, versão, identificador SPDX de licença e avisos literais de copyright.
- **Verificação Final Zero-Leak:** Nunca prepare ou faça commit de `.env`, `.env.*`, chaves (`*.pem`, `*.key`, `*.p12`, `*.pfx`), bancos locais (`*.db`, `*.sqlite`) ou arquivos de log (`*.log`, `*.jsonl`). Antes de qualquer commit, verifique `git status`, `git diff` e `.gitignore`.
