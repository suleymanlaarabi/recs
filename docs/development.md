# Development workflow

Start with the command, error, or behavior in the request. Find its entry point and the nearest existing test or example. Read callers and adjacent code when you need to resolve a specific dependency. Use the same entry point to verify the change.

## Choose a focused check

| Area | Where to start | Check that matches the change |
| --- | --- | --- |
| Parser, semantic analysis, HIR | `src/syntax/`, `src/semantic/`, `src/ir/` | Run an existing Rust test with `cargo test -p recs --lib <test_name>` or run `recs check` on a small ECS program that exercises the changed rule. Use the current compiler build. |
| Native lowering, runtime, physics | `src/native/`, `scenes/libs/physique/`, `cli/tests/` | Run an existing case with `cargo test -p recs-cli --test native_diagnostics <test_name>` or `cargo test -p recs-cli --test physics_primitives <test_name>`. For a behavior change that only appears in a scene, run that scene. |
| Custom meshes | `src/geometry/`, `src/syntax/parser/scene/expand/meshes.rs`, `src/inspect/mesh.rs` | Run `cargo test -p recs --lib geometry`, `cargo test -p recs --lib tests::meshes` and `cargo test -p recs-cli --test meshes`. Look at `recs mesh examples/meshes.ecs -o sheet.png`. |
| Surfaces | `src/syntax/surface.ecs`, `src/surface.rs`, `src/native/runtime/engine_material.glsl` | Run `cargo test -p recs --lib surface` (needs `spirv-val`) and `cargo test -p recs-cli --test headless`. After a shader edit, run `python3 tools/build-engine-shaders.py`, which also writes the templates of `src/native/runtime/surfaces/`. |
| Web target | `src/native/runtime/engine_gpu_web.c`, `src/native/runtime/page.html`, `check_web` in `src/native/mod.rs` | Run `cargo test -p recs-cli --test web` (needs Emscripten and Node). `tools/build-engine-shaders.py` also writes the WGSL shaders and needs `naga` (or its path in `NAGA`). Before accepting another effect in `check_web`, compare a page in Chromium with `--screenshot` on Linux. |
| `play`, `surfaces`, `check --json`, `--control` | `src/inspect/`, `cli/src/play.rs`, `cli/src/surfaces.rs`, `src/native/runtime/engine_control.c` | Run `cargo test -p recs-cli --test play`. |
| Forge, the app that builds games with an agent | `agent/`, [specification](agent.md) | Run `cargo test --release -p forge` with `recs` on `PATH`. No test calls the real model or opens a window. `FORGE_SHOTS=folder cargo test --release -p forge --test app` leaves pictures of the app, drawn by the graphics card. `cargo test --release -p forge --test app -- --ignored --nocapture` prints the time of a frame. |
| LSP and editor support | `lsp/src/`, `lsp/tests/`, `editors/` | Run the relevant request or session test with `cargo test -p recs-lsp <test_name>`. Check grammar rules, snippets and highlighting in the affected editor when an LSP test cannot cover them. |
| Scenes and rendering | Affected scene, prefab or rendering system | Run `recs surfaces <file>` after geometry changes. Use `recs check <file>` for language errors, a headless run for simulation behavior, and `--input`, `--state` and `--screenshot` for input and visual changes. Keep the windowed entry point for feel, window management and frame rate. Measure frame intervals with rendering when FPS is the requested outcome. |

`make check` checks workspace compilation. `make test` runs the full release suite. Use broader checks when the change crosses subsystem boundaries or a focused check leaves a specific risk unresolved. An expensive rerun should test a new hypothesis or confirm a meaningful edit. Keep large logs and generated IR on disk and inspect the relevant failure or symbol. While a command runs, do independent work or wait for its result.

For changes between two builds, reuse the same workload and keep a reference result. See the [performance workflow](performance.md) for the profiler, compiled plans and available benchmarks.

## Finish and resume work

For a multi-part request, track each requested outcome and its verification. Before finishing, compare the list with the request and do any remaining work you can do. If a blocker remains, identify the affected outcome, the specific failure and what would let work resume.

For work that spans sessions, leave three lines in the active plan if one exists, or in the session handoff.

- **Done** — implemented behavior and the key files or symbols.
- **Verified** — the check and result, including anything material still unverified.
- **Next** — the next concrete edit or check, with any blocker.

On resume, read that handoff and inspect the current diff around the named files. Reuse completed checks while their inputs still match. Small fixes can keep their status in the conversation.

## Evaluate this workflow on real tasks

Use the next real compiler, editor and runtime or scene changes. In their existing handoffs, note whether the full request was completed without a reminder, where time went into repeated checks or setup and the reported Codex usage when available. Change the workflow where these cases expose recurring work.
