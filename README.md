# RECS

RECS is an ECS language. The compiler checks a whole program, emits native Linux x86-64 objects directly through LLVM and links them with LLD. It includes a small native game engine (SDL3) and a language server.

## Toolchain

Build the compiler with Rust, LLVM 23.1 development files including `llvm-config`, Clang with `clang++`, `llvm-ar` and LLD. For graphics, install `pkg-config` and SDL3 3.2 or newer before building RECS. UI support also uses Pango/Cairo, ATK, ATK Bridge, GdkPixbuf and GIO. The compiler embeds the fixed runtime archives. Games need the selected system libraries at runtime.

## Quick start

```sh
cargo build --release
target/release/recs check examples/score-title.ecs
target/release/recs run examples/native-host.ecs --ticks 3
make scene        # the Port Soleil demo scene
```

## Commands

```
recs check <file> [--emit=ast|--emit=hir]
recs build <file> [-o PATH] [--emit=llvm-ir|obj] [-O0|-O1|-O3] [--explain PATH]
recs run   <file> [-O0|-O1|-O3] [--ticks N] [--tick-period D] [--profile PATH]
```

Use `--emit=llvm-ir` to inspect the verified LLVM module (`.ll`). Binary tables of 4 KiB or more appear as external symbols. Use `--emit=obj` for a relocatable ELF object (`.o`) including the tables and runtime code. Large programs compile in parallel partitions. At `-O3` LLD performs ThinLTO across the program and runtime.

For example, link a console object with `clang -fuse-ld=lld -pie game.o -lm -o game`. For graphics add `$(pkg-config --libs sdl3)`. For UI add `$(pkg-config --libs pangocairo atk atk-bridge-2.0 gdk-pixbuf-2.0 gio-2.0)` as well.

## Development

| Command | Purpose |
| --- | --- |
| `make check` | Check Rust compilation for the compiler and LSP |
| `make test` | Full test suite |
| `make lsp` | Build the language server |
| `make install-zed` | Install the Zed extension |

## Documentation

- [Language specification](docs/rfc.md)
- [Roadmap](docs/roadmap.md)
- [Contributor and agent rules](AGENTS.md)
