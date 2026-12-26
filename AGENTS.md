# Project rules

RECS is an ECS language. The compiler is written in Rust and compiles a closed-world program to LLVM IR, then to a native ELF executable with LLVM and LLD.

| Path | Contents |
| --- | --- |
| `src/source/` | Source files, spans, diagnostics, local `use` imports |
| `src/syntax/` | Lexer, parser, AST. `engine.ecs` declares the built-in engine API |
| `src/semantic/` | Name resolution, types, initial world. `analysis/` covers effects, scheduling and borrows |
| `src/ir.rs`, `src/ir/` | Typed HIR and verifier |
| `src/native/` | Lowering, storage and binding plans |
| `src/native/codegen/`, `src/native/runtime/` | LLVM emission, precompiled runtime and shaders |
| `cli/` | CLI (`recs check`, `recs build`, `recs run`) and its end-to-end tests. Embeds the runtime archives |
| `native-runtime/`, `native-llvm/` | Build of the embedded C runtime, parallel LLVM backend that merges it with the program |
| `lsp/`, `editors/` | Language server, Tree-sitter grammar and Zed extension |
| `examples/`, `scenes/port-soleil/` | Small programs and the demo scene |
| `docs/rfc.md` | Language specification |
| [Dynamic meshes](docs/dynamic-meshes.md) | Design, handoff and next steps of meshes written at run time |
| [Development guide](docs/development.md) | Focused checks by subsystem and resuming interrupted work |
| [Performance guide](docs/performance.md) | Profiling, compiled plans and comparable measurements |

## Working

- Do only what was asked, then stop and report briefly.
- Write in English. Update the RFC when the language contract changes.
- One implementation per behavior: no toggles, experimental modes or compatibility paths.
- Generated LLVM IR: resolve at compile time what is known, keep runtime work proportional to the data touched.
- After any scene geometry change, run `python3 tools/recs-surfaces.py <scene>/main.ecs` and fix every overlapping surface you introduced. Read `.agents/skills/recs-game-dev/SKILL.md` before writing `.ecs` scenes.
- See a scene without opening a window: `recs run <file> --ticks N --screenshot out.png`, with `--input` to play and `--state` to print components.
- Start at the affected symbols. Reuse existing tests, diagnostics and measurements. Choose the smallest check that exercises the changed behavior.
- Track the requested outcomes and finish every unblocked item. When a task may span sessions, record what works, what was verified and the next action in the existing plan or session handoff.

POUR PARLER A L'UTILISATEUR C'EST EN FRANCAIS !
