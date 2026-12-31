# Core language: a small ECS kernel and a library

Goal: the compiler keeps what only it can do, and the rest is RECS code in `std`. A concept replaces several special syntaxes, everything is resolved at compile time, and an old form is deleted in the step that replaces it.

## Target

| Concept | Replaces |
| --- | --- |
| Generics over a type, a field or a variant | `place`, `tween`, `animation`, `track`, `sort_by`, `push_min`, `pop_min`, `add ... for`, `after ... in`, and their templates copied by the parser |
| One `enum`, with fields in its variants | `state`, `machine` |
| `resource`: a component with one holder, stored statically | `mut` globals, groups, `scope` |
| One query form, each term with its source: `hp: Health of foe` | `of Rel`, `of B of A`, `from e`, `= x`, `e[A, B]`, `first`, `any` |
| One reaction: `on Event`, `on added`, `on removed`, `on changed` | `on enter`, `on exit`, `on leave`, `when changed` |
| One followed value: `bind` | `derive`, `derive ... for` |
| `{}` for every construction, commands as methods | `emit E(...)`, prefab arguments, `expose`, `despawn id`, `tag X()`, `surface` |

The kernel keeps storage, queries, relations, events, systems, phases, cadences, order, borrows, `parallel for`, prefabs and `mesh`. The C runtime keeps rendering, text, audio and files.

## Steps

1. **Generics** (types and fields done), then `std` and the end of the templates.
2. `enum` with fields, `resource`.
3. One query form.
4. One reaction and one followed value. This is the risky step: it changes when things run.
5. Construction, prefabs, `surface`.

Each step updates the scenes, the RFC, the language server, the grammar and the cards of Forge.

## State

- **Done**: several parameters for each declaration, nested instances, fields as arguments, `F.Type`, `id[F]`, fields as query terms, `on<K>`, a default that follows a required field. Instances are made on demand: `src/syntax/parser/names.rs`. Fields share the path of variants: `Tagged` in `src/syntax/parser/machine.rs`. Test: `a_generic_declaration_takes_types_and_fields`.
- **Measured**: `Tween<Transform3d.position>` in RECS against the native `tween`, best of 3 at `-O3`, in µs per tick. Without a tween the program costs 0.5.

  | Case | Entities | Native | RECS |
  | --- | --- | --- | --- |
  | All running | 1,000 | 6.8 | 7.0 |
  | All running | 10,000 | 67.8 | 70.1 |
  | Started again every 200 ms | 1,000 | 6.9 | 7.3 |
  | Started again every 200 ms | 10,000 | 67.7 | 70.6 |

- **Not measured**: a `Color` tween. The native one is computed by the graphics card, so compare it with a window before removing it.
- **Next**: embed `std` as a library (`src/source/imports.rs`), with `Tween<F>`: curves, delay, repetition, sequences. Move the uses of `tween` and `animation`, then delete `src/syntax/tween.ecs`, `src/syntax/parser/tween.rs`, `src/native/codegen/llvm/tween.rs` and `src/native/runtime/core/tween*.c`.
- **Known limits**: arguments of a generic function are not inferred. A profile names an instance `Tweens<F>`, without its argument. Variants are not arguments yet.
