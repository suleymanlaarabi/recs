# Project rules

RECS is an ECS language. The compiler is written in Rust and compiles a closed-world program to C, then to a native binary with GCC.

## Repository map

Read only what the task needs. Start from this map instead of scanning the tree.

| Path | Contents |
| --- | --- |
| `src/source/` | Source files, spans, diagnostics, local `use` imports |
| `src/syntax/` | Lexer, parser, AST. `engine.ecs` declares the built-in engine API |
| `src/semantic/` | Name resolution, types, initial world. `analysis/` covers effects, scheduling and borrows |
| `src/ir.rs`, `src/ir/` | Typed HIR tables, dump and verifier |
| `src/native/` | Lowering to ECS IR (`lower.rs`, `low.rs`), storage and binding plans (`world`, `publication`, `commands`, `relations`), verifier, `oracle` for differential tests |
| `src/native/codegen/` | C emission, one file per feature |
| `src/native/runtime/` | C and GLSL runtime pieces that codegen inlines with `include_str!` |
| `src/main.rs` | CLI: `recs check`, `recs build`, `recs run` |
| `lsp/` | Language server built on the compiler front-end |
| `editors/` | Tree-sitter grammar and Zed extension |
| `tests/` | Integration tests: `syntax.rs` (parser), `semantic.rs` (names, types, constants), `analysis.rs` (loans, effects, schedule, transitions), `frontend.rs` (verifier, diagnostic spans), `cli.rs`, `native_cli.rs`. `tests/support/` has helpers and the clean GCC acceptance script |
| `examples/` | Small `.ecs` programs used by tests and docs |
| `scenes/port-soleil/` | The large demo scene (`main.ecs` and its modules) |
| `tools/` | Maintenance scripts, such as the shader generator |
| `docs/rfc.md` | The language specification |
| `docs/syntax.md` | The grammar summary |
| `docs/roadmap.md` | The implementation plan and status |
| `docs/conformance.md` | Contracts and acceptance scenarios, and the tests that check them |

Which doc to read:

- Language behavior: the matching section of `docs/rfc.md`. Do not read the whole file.
- Grammar or editor work: `docs/syntax.md`.
- Implementation status: `docs/roadmap.md`.

## Working

- Make the smallest correct change for the task. Fix the cause, not the symptom.
- Do not refactor, rename or reformat code outside the task. If you see a deeper problem, report it and propose a fix.
- Do not run `cargo fmt` on the whole workspace. Format only the files you changed (`rustfmt --edition 2024 <file>`).
- Put temporary files in `target/scratch/`. Never create files at the repository root.
- Do not add scripts, benchmarks or docs unless the task asks for them.
- Update the RFC, the roadmap or `docs/conformance.md` only when the change alters a contract or a status.

## Tests

- While working, run only the tests you need: `cargo test --release --test <file> <name>`, or `cargo test --release -p recs-lsp` for the LSP.
- Run the full suite (`make test`) once, at the end.
- Add a test only for a new contract or a concrete regression. Add at most one test per fix. A refactoring needs no new test.
- Extend an existing test or table before you create a new one. Assert a specific observable result: output, diagnostic code and location. Do not snapshot internal structures.
- `tests/syntax.rs` and `tests/semantic.rs` compile every `ecs` block of `docs/rfc.md`. Keep RFC examples valid.

## Language and documentation

- Write code, identifiers, comments, diagnostics, tests and docs in English. Use short sentences and scannable lists.
- The RFC describes the final language. Every feature it presents has defined syntax and behavior. Resolve design questions before you add a feature. Keep version splits and speculative extensions out of the RFC.
- The roadmap describes the full implementation in four phases. Keep language guarantees separate from implementation status.

## Design

- Weigh ergonomics, ease of learning and performance together. Prefer simple, predictable rules that avoid implicit work, allocation and traversal.
- Consider diagnostic quality and costs at small and large scale. Reflect the chosen contract in the RFC and its validation in the roadmap.

## Native code generation and runtime

These rules apply to changes in `src/native/`.

- Each RECS executable is a closed world. Resolve component, tag and relation identities, layouts, lifecycle operations, hook routes and fixed dependencies at compile time. Emit constants, typed operations and direct calls. Never require a runtime type registry, reflection, or a lookup of a known type's size, alignment or behavior.
- Lower assignments, component access, `spawn`, `add`, `remove` and `despawn` to code specialized on known facts. Bind copy, move, drop, hook and notification work during lowering. Omit work proved unnecessary. Preserve observable order, errors and effects.
- Keep dynamic work proportional to the data touched. Precompute table layouts and transitions. Resolve query columns and invariant predicates outside row loops. Omit runtime services the program does not use.
- Favor contiguous tables, typed IDs and slices. Avoid pointer chasing, per-item allocation and redundant copies. Keep diagnostics and formatting in cold paths.
- When a change alters generated hot-path code, inspect the generated C (`recs build file.ecs --emit=c`) and check for leftover branches, calls, lookups, copies and allocations. Measure in release builds only when the change claims a performance gain, and report measured results separately from expectations.
