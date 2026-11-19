# Guia de Contribuição e Desenvolvimento

Este guia documenta os padrões de engenharia, verificações obrigatórias, fluxo de changelog e regras de documentação bilíngue exigidos para todas as contribuições ao **Lumen**.

---

## 1. Toolchain Local e Verificações Obrigatórias

O Lumen tem como alvo **Windows** e **Linux** utilizando Rust stable (`Edition 2021`). Antes de concluir qualquer alteração de código, execute a suíte completa de verificação:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

### Política de Integração Contínua (`.github/workflows/ci.yml`)

As execuções manuais de CI (`workflow_dispatch`) rodam em `ubuntu-latest` e `windows-latest`, validando:

1. Formatação (`cargo fmt --check`)
2. Zero avisos sob `cargo clippy --workspace --all-targets -- -D warnings`
3. Aprovação nos testes unitários e de integração (`cargo test --workspace`)
4. **Portão de Dependências do Marco 1:** `0` dependências externas em `Cargo.lock` e `cargo metadata --format-version 1 --locked`
5. **Portão de Tamanho do Binário Release:** executável de release `lumen-cli` estritamente `< 2 MB` (`2.097.152` bytes) no Linux e no Windows

---

## 2. Padrões de Testes e Registro de Erros

- **Dados de Teste Isolados e Temporários:** Testes nunca devem ler nem depender de diretórios pessoais do usuário ou serviços externos de rede.
- **Isolamento de Logs de Erro:** Sempre que testar fluxos que emitem registros de `lumen-error`, redirecione os logs da thread para um diretório temporário autolimpante com `lumen_error::ScopedThreadLogDir::new_temp("...")` e utilize `lumen_limits::ResourceLimits::strict_for_tests()` quando aplicável.
- **Cobertura de Entradas Não Confiáveis:** Toda correção de bug e novo recurso de parser/layout/IPC deve incluir testes cobrindo entradas válidas, entradas malformadas e rejeições por limites de recursos.
- **Conformidade com Log em Quatro Níveis:** Todo caminho de erro novo ou modificado deve registrar falhas via `lumen-error` no `ErrorTier` apropriado (`Critical`, `High`, `Medium`, `Low`), sem expor segredos não sanitizados.

---

## 3. Organização de Código e Compatibilidade Multiplataforma

- Mantenha a raiz do repositório limpa; organize os módulos de implementação dentro dos crates dedicados em `crates/`.
- Aplique `#![forbid(unsafe_code)]` em todos os crates do núcleo.
- Preserve compatibilidade contínua entre **Windows** e **Linux** na manipulação de caminhos, resolução de variáveis de ambiente e blocos condicionais `#[cfg(...)]`.

---

## 4. Padrão de Documentação Bilíngue

- **Idioma Primário:** Toda documentação oficial em inglês fica em `docs/en/` (além de `README.md` e `DEPENDENCIES.md` na raiz).
- **Espelho Exato em Português (`pt-BR`):** Todo arquivo em `docs/en/` deve possuir uma tradução sincronizada em português brasileiro em `docs/pt-BR/`, espelhando exatamente a mesma estrutura de pastas e nomes de arquivos.
- Nunca concentre toda a documentação em um arquivo monolítico; mantenha os tópicos modulares por domínio (`architecture/`, `roadmap/`, `security/`, `contributing/`).

---

## 5. Política de Changelog (A Partir da Versão `0.2.0`)

- **Versão Inicial (`0.1.0`):** A versão `0.1.0` é a entrega inicial e **não possui changelog**.
- **Versões Posteriores (`0.2.0+`):** Cada versão seguinte deve manter sua própria pasta em `changelog/<versao>/` (por exemplo, `changelog/0.2.0/`) contendo dois arquivos sincronizados:
  - `changelog/<versao>/en.md` (inglês)
  - `changelog/<versao>/pt-BR.md` (português brasileiro)
- **Ordem Obrigatória das Categorias:**
  - Inglês (`en.md`): `New features`, `Improvements`, `Fixes`
  - Português (`pt-BR.md`): `Novas funcionalidades`, `Melhorias`, `Correções`
- Omita qualquer categoria que não possua entradas.
- Atualize o changelog da versão em andamento nos dois idiomas na mesma alteração sempre que houver mudança visível ao usuário ou correção de bug. Changelogs de versões já lançadas nunca são reescritos.

---

## 6. Atribuição de Terceiros e Verificação Zero-Leak

- **Disciplina Estrita de Dependências e Citações:** Siga [`DEPENDENCIES.md`](../../../DEPENDENCIES.md). Nunca cite, liste ou referencie bibliotecas, motores, ferramentas ou assets de terceiros não adotados em documentação, comentários ou código. Qualquer dependência adotada deve incluir créditos exatos aos autores, licença e avisos de copyright.
- **Verificação Final Zero-Leak:** Nunca prepare ou faça commit de `.env`, `.env.*`, chaves (`*.pem`, `*.key`, `*.p12`, `*.pfx`), bancos locais (`*.db`, `*.sqlite`) ou arquivos de log (`*.log`, `*.jsonl`). Antes de qualquer commit, verifique `git status`, `git diff` e `.gitignore`.
