# Project Rules & Engineering Standards (`AGENTS.MD`)

These rules are mandatory for all development, file operations, documentation, and version control tasks in this repository (**Lumen** web rendering engine).

---

## 1. Security & Sensitive Files (Zero-Leak Policy)

- Never commit or upload sensitive files to Git/GitHub (e.g., `.env`, `.env.*`, API keys, tokens, private keys `*.pem`/`*.key`/`*.p12`/`*.pfx`, credentials, local user databases `*.db`/`*.sqlite`, signing certificates, or build secrets).
- **Mandatory Final Verification:** At the end of every workflow, feature implementation, or before any Git commit/push operation, explicitly verify (`git status`, `git diff`, and `.gitignore` check) that no sensitive data, hardcoded secrets, or temporary credentials are staged or exposed.

---

## 2. Impeccable Project Organization

- Always maintain a clean, modular, and scalable folder and file structure.
- Proactively create dedicated directories, subdirectories, and separate modules/crates whenever a file grows too large or mixes concerns (e.g., separating HTML parsing, DOM, CSS, layout, fonts, images, display list, rasterization, networking, IPC, and OS sandboxing).
- Keep the project root clean; only essential configuration files belong at the root level.

---

## 3. Modular & Impeccable Documentation

- Documentation must always be kept up-to-date, well-formatted, and thoroughly organized alongside code changes.
- **Split files and use subfolders:** Never dump all documentation into a single monolithic file. Organize documentation by domain into clear subdirectories (e.g., `architecture/`, `decisions/`, `roadmap/`, `contributing/`, `security/`).

---

## 4. Bilingual Documentation Standard (EN Primary + PT-BR Translation)

- **Primary Language:** All primary documentation (including the root `README.md` and `docs/en/`) must be written in English.
- **Portuguese Translation:** Every documentation file in `docs/en/` must have a corresponding, synchronized Portuguese (`pt-BR`) translation under `docs/pt-BR/` mirroring the exact same folder and file structure.

---

## 5. Strict User Authorization (No Unprompted Actions)

- Never start coding, modifying files, or executing actions without explicit user request.
- If the user asks a question, seeks clarification, or discusses an idea, only answer the question or discuss. Never preemptively edit code or execute changes unless the user explicitly tells you to proceed or make the change.

---

## 6. Dual Platform Support (Windows & Linux)

- The engine and its tooling must support and run seamlessly on both **Windows** and **Linux**.
- Architecture choices and implementations must preserve cross-platform compatibility across both operating systems (using conditional compilation `#[cfg(...)]` or clean platform abstractions where appropriate).
- **Testing Flexibility:** Executing automated/native tests on both operating systems simultaneously is not mandatory for each development run or environment.

---

## 7. Best-Option Mindset (Difficulty Is Never a Constraint)

- Difficulty, time, or effort is never a reason to reject an approach, feature, or project. Nothing is "too hard" or "too long."
- Never burden the user with warnings about how difficult, slow, or costly a task is. Cost estimates are for internal planning only — not for debate or discouragement.
- Always evaluate options by technical merit and quality, then present the single best option as the default and execute it.
- If trade-offs genuinely exist, state them factually and briefly; never use them to stall decisions or talk the user out of a direction.
- The user decides when work starts or stops (see Rule 5); once authorized, proceed with the best solution fully, without hedging or second-guessing scope.

---

## 8. Native Tests, Lints & Regression Prevention

- Add or update meaningful automated tests for new or changed behavior and for each bug fix, covering relevant success and failure cases (including untrusted/malformed input and resource limits). Tests must verify observable behavior and avoid reliance on personal files or external network services.
- Before completing a code change, run:
  - `cargo fmt --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace`
  - `cargo build --workspace` (when build validation is applicable)
- Do not claim success when a required check fails or was not run; report real outputs and errors.
- Use isolated temporary test data and preserve Windows and Linux compatibility. Testing both operating systems in the same run is not required.
- Document-only or configuration-only changes need tests only when they change executable behavior. If a test or manual UI/GPU check cannot be performed, report the reason and the affected platform explicitly.

---

## 9. Changelog for Every Release

- Version `0.1.0` is the initial release and has no changelog. Every later version must have one.
- Changelogs live in the root `changelog/` folder, one subfolder per version named exactly like the version (for example `changelog/0.2.0/`). Each subfolder contains one file per language: `en.md` (English) and `pt-BR.md` (Portuguese), kept in sync.
- Every changelog is split into three categories, in this order:
  - **English:** `New features`, `Improvements`, `Fixes`
  - **Portuguese:** `Novas funcionalidades`, `Melhorias`, `Correções`
  - Omit any category that has no entries.
- Keep the changelog up to date as you work: any change a user can notice (new behavior, better behavior, or a bug fix) must add an entry to the changelog of the version in progress, in both languages, in the same change. Changelogs of already released versions are never rewritten.

---

## 10. Four-Tier Error Logging

Every runtime error, unhandled panic, and subsystem failure must be persisted under `<app_config_dir>/logs/errors/` in four separate severity-level files:

- **`critical` (`critical.jsonl`) — Highest:** Process crashes, unhandled panics, sandbox/IPC initialization failures, GPU/window initialization failures, or unrecoverable startup errors.
- **`high` (`high.jsonl`) — High:** Core pipeline failures (corrupted IPC frames, content-process crash/recovery failure, TLS/security policy violation, critical resource-limit breach).
- **`medium` (`medium.jsonl`) — Medium:** Subsystem degradation where the engine continues running (malformed HTML/CSS/font/image rejected by limits, network request timeout, non-fatal rendering fallback).
- **`low` (`low.jsonl`) — Lowest:** Non-critical / minor feature failures or stalls (ignored unknown CSS property/rule, optional metadata failure, silent background check failure).

- **Security & Privacy:** Never log tokens, API keys, credentials, auth headers, or raw user content; all error messages must pass through sanitization before being written to disk.
- **Compliance:** Any new or modified error path in code must record the failure through `lumen-error` at the appropriate severity tier.

---

## 11. Third-Party References, Attribution & Licenses

- **Reference Only What Is Used:** Do not cite, list, or mention third-party libraries, tools, engines, or assets in project documentation, comments, or codebase files unless they are actually used by the project.
- **Mandatory Attribution & Licensing:** Whenever any third-party dependency, code, font, dataset, or asset is adopted and used, always provide proper credit to its authors/project and include its exact license and required copyright notices (e.g., in `DEPENDENCIES.md`, `NOTICE`, or `THIRD_PARTY_LICENSES`).


---

## 12. Resource Efficiency (Memory & CPU)

The engine must keep only what it needs in memory and spend only the work it needs:

- **No Idle Data:** Do not retain data that is no longer used or not needed yet. Decode, parse and allocate on demand, and release what leaves use.
- **Bounded & Compact:** Every cache and buffer must be bounded and justified. Prefer compact representations for data kept in large numbers (syntax trees, DOM, styles, glyphs, images).
- **Measure & Protect:** Measure the memory impact of changes to hot data structures or pipelines, and protect important gains with regression tests (size assertions or memory budgets on fixed local pages).
- **Measured Performance:** Measure hot paths (parsing, script execution, style, layout, paint, rasterization) before and after changes to them. Do not accept a measurable slowdown.
- **Speed and Memory Together:** An optimization must not make the engine measurably slower. Memory or binary-size savings that cost speed are not adopted; find an approach that keeps both. The only exception is a limit required for security or stability against hostile content, set wide enough not to slow ordinary pages.

---

## 13. `unsafe` Code Policy

- **Audited Boundaries Only:** `unsafe` code is allowed only in audited boundary crates and modules: `crates/lumen-window/src/win32.rs` (operating-system FFI) and `crates/lumen-ffi` (the native SDK interface). Every other crate keeps `unsafe_code = "forbid"`; external crates that contain `unsafe` (for example the allocator behind `lumen-alloc`) are adopted only behind such a boundary.
- **Justified Blocks:** Every `unsafe` block carries a `// SAFETY:` comment stating the invariants it relies on, and every `unsafe fn` documents the obligations of its callers.
- **Audit in the Same Change:** Any new or changed `unsafe` block, FFI declaration or boundary crate must update `UNSAFE_AUDIT.md` in the same commit.
- **No Exceptions in Content Crates:** Parsing, DOM, CSS, scripting, layout, painting, networking policy and IPC logic never use `unsafe`, not even temporarily.

---

## 14. Untrusted Input & Fail-Closed Handling

- **Hostile by Default:** All page content (HTML, CSS, JavaScript, images, fonts, network responses, URLs) and every message from another process (IPC frames) is untrusted.
- **Always Bounded:** Every parser, decoder, loop and allocation driven by such input is bounded through `ResourceLimits` (`check_limit`, `BudgetCounter`, checked arithmetic). New inputs get a limit before they ship.
- **Fail Closed:** Malformed or oversized input is rejected or degraded gracefully and recorded through `lumen-error`; it never causes a panic, an unbounded allocation, an out-of-bounds read or silent acceptance. Do not use `unwrap`/`expect` on values derived from untrusted input.
- **Tested Failure Paths:** Bounds and rejection paths are covered by tests with malformed, truncated and oversized input (see Rule 8).

---

## 15. Standards-Based Behavior (No Per-Site Hacks)

- **Follow the Specifications:** Behavior follows the relevant specifications (WHATWG HTML/DOM/Fetch, CSS, ECMAScript and related standards) and, where they leave room, the behavior of mainstream browsers.
- **Fix Root Causes:** Compatibility problems found on real websites are fixed in the engine at their root cause. Never add special cases keyed to a domain, URL, script name or other site-specific signature.
- **Sites Are Tests, Not Targets:** Real websites are used to find and verify problems; each fix is covered by a minimal, local, deterministic test that reproduces the underlying behavior without network access.
