# RECS

RECS is an ECS language. The compiler checks a whole program, compiles it to C and builds a native binary with GCC. It includes a small native game engine (SDL3) and a language server.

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
recs build <file> [-o PATH] [--emit=c|obj] [-O0|-O1|-O3]
recs run   <file> [-O0|-O1|-O3] [--ticks N] [--tick-period D]
```

## Development

| Command | Purpose |
| --- | --- |
| `make check` | Fast front-end and LSP tests |
| `make test` | Full test suite |
| `make lsp` | Build the language server |
| `make install-zed` | Install the Zed extension |

## Documentation

- [Language specification](docs/rfc.md)
- [Syntax](docs/syntax.md)
- [Roadmap](docs/roadmap.md)
- [Conformance](docs/conformance.md)
- [Contributor and agent rules](AGENTS.md)
