# Architecture

How a program goes through the compiler, and which files to open for a change. Every module starts with a comment that says what it holds: `head -3 src/semantic/*.rs` is a quick index.

## From source to executable

```text
.ecs files
  │  src/source/      link the imported files into one source
  ▼
AST                   src/syntax/
  │  parser/          parse, then expand scenes, prefabs, machines
  │                   and persistence into ordinary declarations
  ▼
HIR                   src/ir.rs, written by src/semantic/
  │  collect, declarations, body, expr    names, types and flow
  │  analysis/                            effects, schedule, borrows
  │  src/ir/verify/                       check the result
  ▼
Low-level IR          src/native/low.rs, written by src/native/lower.rs
  │  world, publication, execution        storage, notifications, parallel work
  │  verify.rs                            only a `Verified` module goes on
  ▼
LLVM IR               src/native/codegen/llvm/
  │  native-llvm/     merge with the runtime, optimize
  ▼
ELF executable        src/native/codegen/llvm/artifact.rs links with LLD
```

`with_program` in `src/native/mod.rs` runs these stages in order. Two rules hold everywhere:

- A stage reads only the result of the one before it. LLVM emission never looks at the AST to decide something.
- The parser expands convenient syntax. The later stages see structs, systems, handlers and entities, so most new syntax needs no change after the parser.

`src/native/oracle.rs` executes the HIR directly. Tests compare it with native code.

## Where things are

| Subject | Files |
| --- | --- |
| Built-in declarations | `src/syntax/*.ecs`: `engine.ecs`, `ui.ecs`, `surface.ecs`, `persist.ecs` |
| Standard library | `std/*.ecs`, listed in `STD` of `src/source/imports.rs` |
| Scene expansion | `src/syntax/parser/scene/expand.rs`: `prefabs` prepares, `instance` merges layers, `instantiate` places, `items` walks loops |
| Names and types | `src/semantic/collect.rs`, `types.rs`, `declarations.rs` |
| Statements and expressions | `src/semantic/body.rs`, `src/semantic/expr/` |
| Constant evaluation | `src/semantic/eval/`, `constants.rs`, `numeric.rs` |
| Meshes of the program | `src/geometry/` |
| Program-defined surfaces | `src/surface.rs` compiles their code to SPIR-V |
| LLVM emission | `src/native/codegen/llvm/`: `engine/`, `query/`, `relations/`, `rows/`, `world/`, `host/`. `cg.rs` holds the building blocks |
| Commands that observe a program | `src/inspect/`: `play`, `surfaces`, `mesh`, `--control` |

The same subject keeps the same name from one stage to the next. Persistence is `parser/persist.rs`, `semantic/persist.rs`, `native/persist.rs`, `codegen/llvm/persist.rs` and `runtime/persist/`.

## The C runtime

`src/native/runtime/` is compiled once by `native-runtime/build.rs` and embedded in `recs`. Generated code calls it.

| Folder | Contents |
| --- | --- |
| `core/` | What any program can use: storage, events, text, timers, workers. `core.c` includes most files, each `*_unit.c` is a unit of its own |
| `engine/` | Windows, simulation side and renderer. `engine.c` is the only unit and lists every file in order |
| `ui/` | Interface, part of the engine unit when `ENG_UI` is set |
| `meshes/`, `audio/`, `persist/` | Mesh tools and queries, sound, saves |
| `shaders/` | GLSL sources |
| `generated/` | Written by `tools/build-engine-shaders.py` and `tools/build-ui-icons.py`. Never edit |

The simulation thread fills a packet (`engine/packet.c`). The render thread replays it (`engine/replay.c`) and draws (`engine/frame.c`). The renderer never reads the state of the simulation. An include that crosses a folder starts at `src/native/runtime/`.

The engine has eight variants: bloom, compact motion and interface, each on or off. Every other feature is a value in `eng_scene`.

## Where to make a change

| To add | Files, in order |
| --- | --- |
| A built-in function such as `tan` | One row of `src/ir/builtin.rs`: name, types, cost, evaluation, LLVM intrinsic and editor text. A function that is not an intrinsic also needs an arm in `src/native/codegen/llvm/scalar.rs` and `src/semantic/numeric.rs` |
| An engine component such as `ContactShadow` | `src/syntax/engine.ecs`, with a comment above it that the editor shows, a row of `Known` in `src/ir/engine.rs` with what it makes the renderer rebuild, checks in `src/semantic/engine.rs`, then `engine/packet.c`, `engine/replay.c` and the file that draws it |
| A native function of the engine | Its declaration in a library of `src/syntax/`, a row of `functions!` in `src/ir/engine.rs`, then the arm that Rust asks for in `src/native/codegen/llvm/engine/calls.rs` |
| Syntax that expands | A file of `src/syntax/parser/`, called by `parse_selected` in `parser/mod.rs` |
| A statement | `Stmt` in `src/syntax/ast.rs`, `parser/stmt.rs`, `src/semantic/body.rs`, `lsp/src/index/statements.rs` |
| An operation | `Operation` in `src/ir.rs`, `src/ir/verify/values.rs`, `src/semantic/analysis/effects.rs`, `src/native/lower.rs`, `src/native/oracle.rs` |
| A shader | `src/native/runtime/shaders/`, `tools/build-engine-shaders.py`, `engine/pipelines.c` |
| A diagnostic | `Diagnostic::new` with a code: `E` for the language, `N` for native code, `R` at run time |

After a change of the language, update the [specification](rfc.md), the grammar in `editors/` and the skill in `.agents/`. The [development guide](development.md) gives the check that matches each area.

## Tools around the compiler

- `cli/` is the `recs` command. It embeds the runtime archives, so it is the crate to build after a change of the runtime.
- `lsp/` walks the same AST and HIR as the compiler (`lsp/src/index.rs`). It builds the compiler without the `native` feature.
- `agent/` is Forge. Its [specification](agent.md) is separate.
