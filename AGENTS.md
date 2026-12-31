# Project rules

RECS is an ECS language. The compiler is written in Rust and compiles a closed-world program to LLVM IR, then to a native ELF executable with LLVM and LLD.

Start with the [architecture](docs/architecture.md): it follows a program through the compiler and lists the files to change for each kind of addition.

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
| `std/` | Standard library in RECS, embedded in the compiler: motion, order of buffers, components with an end. `use std;` |
| `scenes/libs/` | Shared libraries. [`kit`](scenes/libs/kit/README.md) has the bricks of motion, contact, life, routes and boards |
| `examples/`, `scenes/port-soleil/` | Small programs and the demo scene |
| `agent/` | Forge, the desktop app that builds RECS games with an AI agent. [Specification](docs/agent.md) |
| `docs/rfc.md` | Language specification |
| [Dynamic meshes](docs/dynamic-meshes.md) | Design, handoff and next steps of meshes written at run time |
| [Development guide](docs/development.md) | Focused checks by subsystem and resuming interrupted work |
| [Performance guide](docs/performance.md) | Profiling, compiled plans and comparable measurements |

## Working

- Do only what was asked, then stop and report briefly.
- Write in English. Update the RFC when the language contract changes.
- One implementation per behavior: no toggles, experimental modes or compatibility paths.
- Nothing here is in production. Never preserve legacy code, old formats, saves or existing projects: no migration, fallback or compatibility layer. Always dare a breaking change when it is justified, update every use of it in the repository, and reset the local data that no longer fits.
- Editors never limit or frustrate the user, who is the designer. The ends of a slider are only the usual range: the user can always go past them. Keep a bound only where the math has no answer (order of the points of a curve, a color channel), never as a matter of taste, and make extreme values work instead of refusing them.
- RECS code is ECS first, in libraries, scenes, tests, benchmarks and examples alike. Read "Think in ECS" of `.agents/skills/recs-game-dev/SKILL.md` before writing `.ecs`, and apply it.
- RECS and Forge make any kind of game. A bad generated game is never a reason to add a brick, card, guide, prompt, example, template or check for its genre: that improves one case and no other.
  - Look for the cause that would hurt a puzzle, a driving game and a story as much, and fix that one: language, diagnostics, tools, the way the agent works.
  - The examples in the prompts and cards of `agent/` end up copied into the games. Keep them neutral, and remove what aims at one genre.
  - Judge a change of Forge on several genres. Drop it when it helps only one.
- When RECS lacks something or has a bug that forces a detour, fix RECS (compiler, runtime or library). Do not work around it in the scene.
- A brick of a shared library that runs every tick is measured with 1,000 and 10,000 entities before it stays.
- A module holds one subject and starts with a comment that says which. When a file gathers several, or a `match` branch grows long, move the part to a file or a function with a name.
- Never edit `src/native/runtime/generated/`: run the tool that writes it.
- Generated LLVM IR: resolve at compile time what is known, keep runtime work proportional to the data touched.
- After any scene geometry change, run `recs surfaces <scene>/main.ecs` and fix every overlapping surface you introduced.
- See a scene without opening a window: `recs run <file> --ticks N --screenshot out.png`, with `--input` to play and `--state` to print components.
- Start at the affected symbols. Spend the time on the feature, not on tests:
  - Run one check at the end, the smallest that exercises the change: `recs check`, a short headless run or one named test. Run it again only after a fix.
  - Never run a whole suite unless the user asks for it.
  - Add a test only for a bug of the compiler or runtime that could silently come back. Extend an existing test first. Never test internal details, wording or the shape of generated code, and delete a test that only blocks a change.
- Memory: one build or test command at a time, always in debug, started with `tools/capped`, which stops it before it fills the machine. The games of Forge count in the same limit. Never raise the limits of `.cargo/config.toml`.
- Track the requested outcomes and finish every unblocked item. When a task may span sessions, record what works, what was verified and the next action in the existing plan or session handoff.

POUR PARLER A L'UTILISATEUR C'EST EN FRANCAIS !
