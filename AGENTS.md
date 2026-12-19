# Project rules

RECS is an ECS language. The compiler is written in Rust and compiles a closed-world program to C, then to a native binary with GCC.

| Path | Contents |
| --- | --- |
| `src/source/` | Source files, spans, diagnostics, local `use` imports |
| `src/syntax/` | Lexer, parser, AST. `engine.ecs` declares the built-in engine API |
| `src/semantic/` | Name resolution, types, initial world. `analysis/` covers effects, scheduling and borrows |
| `src/ir.rs`, `src/ir/` | Typed HIR and verifier |
| `src/native/` | Lowering, storage and binding plans |
| `src/native/codegen/`, `src/native/runtime/` | C emission and inlined C and GLSL runtime |
| `src/main.rs` | CLI: `recs check`, `recs build`, `recs run` |
| `lsp/`, `editors/` | Language server, Tree-sitter grammar and Zed extension |
| `examples/`, `scenes/port-soleil/` | Small programs and the demo scene |
| `docs/rfc.md`, `docs/roadmap.md` | Language specification, implementation status |

## Working

- Do only what was asked, then stop and report briefly.
- Verify with `make check` for Rust or `recs check` for `.ecs`. Nothing more unless asked.
- Write in English. Update the RFC when the language contract changes.
- One implementation per behavior: no toggles, experimental modes or compatibility paths.
- Generated C: resolve at compile time what is known, keep runtime work proportional to the data touched.
