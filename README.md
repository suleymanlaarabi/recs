# RECS

RECS is a language for games and simulations built on entities, components and systems. The compiler knows the whole program: it plans storage, schedule and parallel work ahead of time and writes a native executable, with its own renderer, interface, audio and saves.

```sh
cargo build --release
target/release/recs run examples/dodge.ecs
```

`recs check` reports errors, `recs build` writes an executable, `recs run` builds and starts one.

## Requirements

Linux on x86-64, a nightly Rust toolchain, and LLVM 23 with clang and LLD. Graphics needs SDL3 and Vulkan, the interface Pango and ATK. Emscripten is optional and enables `--target=web`. A missing library disables only the programs that use it.

## Find your way

| To | Read |
| --- | --- |
| Write a program | [Examples](examples), [language specification](docs/rfc.md), [`kit` library](scenes/libs/kit/README.md) |
| Change the compiler or the runtime | [Architecture](docs/architecture.md), [development guide](docs/development.md) |
| Measure a program | [Performance guide](docs/performance.md) |
| Work on Forge, the app that builds games with an agent | [Specification](docs/agent.md) |
| Work here as an AI agent | [AGENTS.md](AGENTS.md) |

`make` lists the common commands.
