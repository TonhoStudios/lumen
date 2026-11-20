# Changelog — 0.6.0

## New features

- Added `lumen-script` (`crates/lumen-script`, `#![forbid(unsafe_code)]`, `0` external dependencies), an isolated deterministic AST interpreter supporting a safe subset of JavaScript (variables, functions, arrows, closures, arrays, objects, template literals, control flow, and loops) with fuel stepping, recursion caps, and tracked heap budgets.
- Exposed safe DOM and event bindings in `lumen-script`: `document` (`getElementById`, `querySelector`, `querySelectorAll`, `getElementsByTagName`, `createElement`, `createTextNode`, `body`, `documentElement`, `title`), `Element` properties and methods (`textContent`, `className`, `classList.{add,remove,toggle,contains}`, `style`, `getAttribute`, `setAttribute`, `removeAttribute`, `hasAttribute`, `appendChild`, `removeChild`, `remove`, `addEventListener`), `console`, `Math`, and bubbling `event` dispatch (`preventDefault`, `stopPropagation`).
- Extended `Document` in `lumen-dom` with safe script-facing helpers (`collect_script_texts`, `text_content`, `set_text_content`, `get_attribute`, `set_attribute`, `remove_attribute`, `remove_child`, `has_class`, `add_class`, `remove_class`, `toggle_class`, `get_inline_style_property`, and `set_inline_style_property`).
- Added Milestone 6 resource ceilings in `lumen-limits`: `max_script_bytes` (`512 KiB` default / `16 KiB` strict), `max_script_steps` (`50,000` / `4,096`), `max_script_call_depth` (`64` / `16`), and `max_script_heap_bytes` (`8 MiB` / `256 KiB`), alongside `LimitKind::{ScriptBytes, ScriptSteps, ScriptCallDepth, ScriptHeapBytes}`.
- Added `Subsystem::Script` (`"script"`) in `lumen-error` so syntax, runtime, type, and script budget failures record structured sanitized diagnostics without crashing the host or worker.
- Integrated `lumen-script` into `lumen-engine` (`render_document_pipeline_with_state`, `sandbox::render_worker_display_list`, and `NavigatorSession`) with live re-rendering of mutated DOM trees, reactive event dispatch (`click`, `input`, `change`, `focus`, `keydown`), and new session APIs (`eval_script`, `dispatch_dom_event`, `console_logs`).
- Expanded the offline WPT conformance corpus with `dom-script` (`dom/nodes`, `5` HTML+reference pairs under `tests/wpt/suites/dom-script/`), raising total verified WPT coverage to `30/30` cases, alongside Reftest 18 and `fuzz_script_lexer_parser_vm_and_dom_bindings_smoke`.

## Improvements

- Updated `NavigatorSession::render_current` to re-render the live mutated `Document` via `render_existing_document_with_state`, preserving script and event-driven DOM mutations across scroll, resize, focus, and form interaction passes.
- Bumped all `16` workspace crates to `0.6.0` with `0` additional external dependencies in `Cargo.lock` (`15` of `16` crates remain `std`/internal-only; `rustls` `0.23.46` and `webpki-roots` `1.0.11` remain isolated inside `lumen-net`) and preserved `#![forbid(unsafe_code)]` across `15` of `16` crates (`UNSAFE_AUDIT.md`).
- Updated `README.md`, `DEPENDENCIES.md`, `UNSAFE_AUDIT.md`, `tests/wpt/dashboard.{json,md}`, `.github/workflows/ci.yml`, and synchronized bilingual documentation (`docs/en/` and `docs/pt-BR/`) for Milestone 6 (`0.6.0`).
