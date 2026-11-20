# Changelog — 0.6.0

## Novas funcionalidades

- Adicionado o crate `lumen-script` (`crates/lumen-script`, `#![forbid(unsafe_code)]`, `0` dependências externas), um interpretador AST determinístico e isolado para um subconjunto seguro de JavaScript (variáveis, funções, arrow functions, closures, arrays, objetos, template literals, controle de fluxo e laços) com orçamento por passos (fuel), teto de recursão e rastreamento de memória heap.
- Expostos bindings seguros de DOM e eventos em `lumen-script`: `document` (`getElementById`, `querySelector`, `querySelectorAll`, `getElementsByTagName`, `createElement`, `createTextNode`, `body`, `documentElement`, `title`), propriedades e métodos de `Element` (`textContent`, `className`, `classList.{add,remove,toggle,contains}`, `style`, `getAttribute`, `setAttribute`, `removeAttribute`, `hasAttribute`, `appendChild`, `removeChild`, `remove`, `addEventListener`), `console`, `Math` e propagação por bubbling de `event` (`preventDefault`, `stopPropagation`).
- Estendido `Document` em `lumen-dom` com helpers seguros voltados a scripts (`collect_script_texts`, `text_content`, `set_text_content`, `get_attribute`, `set_attribute`, `remove_attribute`, `remove_child`, `has_class`, `add_class`, `remove_class`, `toggle_class`, `get_inline_style_property` e `set_inline_style_property`).
- Adicionados os limites do Marco 6 em `lumen-limits`: `max_script_bytes` (`512 KiB` padrão / `16 KiB` estrito), `max_script_steps` (`50.000` / `4.096`), `max_script_call_depth` (`64` / `16`) e `max_script_heap_bytes` (`8 MiB` / `256 KiB`), juntamente com `LimitKind::{ScriptBytes, ScriptSteps, ScriptCallDepth, ScriptHeapBytes}`.
- Adicionada a variante `Subsystem::Script` (`"script"`) em `lumen-error` para registrar falhas de sintaxe, runtime, tipo e orçamento de scripts com sanitização sem derrubar o host ou o worker.
- Integrado `lumen-script` em `lumen-engine` (`render_document_pipeline_with_state`, `sandbox::render_worker_display_list` e `NavigatorSession`) com re-renderização viva da árvore DOM mutada, despacho reativo de eventos (`click`, `input`, `change`, `focus`, `keydown`) e novas APIs de sessão (`eval_script`, `dispatch_dom_event`, `console_logs`).
- Expandido o corpus offline de conformidade WPT com `dom-script` (`dom/nodes`, `5` pares HTML+referência em `tests/wpt/suites/dom-script/`), elevando a suíte verificada para `30/30` casos, além do Reftest 18 e de `fuzz_script_lexer_parser_vm_and_dom_bindings_smoke`.

## Melhorias

- Atualizado `NavigatorSession::render_current` para re-renderizar o `Document` vivo via `render_existing_document_with_state`, preservando mutações de DOM provocadas por scripts e eventos após rolagem, redimensionamento, foco e interação com formulários.
- Atualizados todos os `16` crates do workspace para `0.6.0` com `0` dependências externas adicionais em `Cargo.lock` (`15` dos `16` crates permanecem apenas com `std`/internos; `rustls` `0.23.46` e `webpki-roots` `1.0.11` seguem isolados em `lumen-net`), mantendo `#![forbid(unsafe_code)]` em `15` dos `16` crates (`UNSAFE_AUDIT.md`).
- Atualizados `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, `tests/wpt/dashboard.{json,md}`, `.github/workflows/ci.yml` e a documentação bilíngue sincronizada (`docs/en/` e `docs/pt-BR/`) para o Marco 6 (`0.6.0`).
