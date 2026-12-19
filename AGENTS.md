# Project rules

RECS is an ECS language. The compiler is written in Rust and compiles a closed-world program to C, then to a native binary with GCC.

## Repository map

Start with the affected file or symbol. Read the matching RFC section for a language contract and the roadmap for implementation status.
When resuming work, look for the latest decisions and what remains.

| Path | Contents |
| --- | --- |
| `src/source/` | Source files, spans, diagnostics, local `use` imports |
| `src/syntax/` | Lexer, parser, AST. `engine.ecs` declares the built-in engine API |
| `src/semantic/` | Name resolution, types, initial world. `analysis/` covers effects, scheduling and borrows |
| `src/ir.rs`, `src/ir/` | Typed HIR and verifier |
| `src/native/` | Lowering, storage and binding plans, verifier and test oracle |
| `src/native/codegen/`, `src/native/runtime/` | C emission and inlined C and GLSL runtime |
| `src/main.rs` | CLI: `recs check`, `recs build`, `recs run` |
| `lsp/`, `editors/` | Language server, Tree-sitter grammar and Zed extension |
| `tests/` | Integration tests and GCC acceptance under `tests/support/` |
| `examples/`, `scenes/port-soleil/` | Small programs and the demo scene |
| `docs/rfc.md` | The language specification |
| `docs/roadmap.md` | The implementation plan and status |

## Working

- Keep edits and formatting scoped to the task. Put temporary files in `target/scratch/`.
- Write code, diagnostics, tests and docs in English. Update the RFC when the language contract changes and the roadmap when implementation status changes. Keep RFC examples valid.
- Add scripts, benchmarks or new docs only when the task calls for them.
- Keep one implementation for each behavior in development, tests and production. Do not add experimental modes, feature toggles or legacy compatibility paths. Replace superseded code and let the compiler select optimizations automatically from program data.

## Tests

- Pick the cheapest check that covers the change. Use `make check` for Rust compilation, an existing focused test for a behavior change, or `recs check` for an `.ecs` edit. Documentation edits usually need only a diff and link check.
- Prefer debug builds for local checks. Leave full suites to CI. Use release builds locally for release-specific behavior, performance measurements or when requested.
- Add at most one regression case per fix when existing coverage misses an observable behavior. Prefer extending an existing test.

## Native code generation and runtime

- Resolve closed-world identities, layouts, lifecycle work, hook routes and fixed dependencies at compile time. Emit constants, typed operations and direct calls. Preserve observable order, errors and effects.
- Keep runtime work proportional to the data touched. Resolve query columns and invariant predicates outside row loops. Favor contiguous tables and omit unused runtime services.
- Inspect the affected generated C when changing a hot path. Benchmark a release build when claiming a performance gain.
