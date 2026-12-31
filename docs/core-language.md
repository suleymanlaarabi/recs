# Core language: a small ECS kernel and a library

Goal: the compiler keeps what only it can do, and the rest is RECS code in `std`. A concept replaces several special syntaxes, everything is resolved at compile time, and an old form is deleted in the step that replaces it.

## Target

| Concept | Replaces |
| --- | --- |
| Generics over a type, a field or a variant | `place`, `track`, `sort_by`, `push_min`, `pop_min`, `add ... for`, `after ... in`, and their templates copied by the parser |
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
- **Done**: `use std;` with `Tween`, `Play`, `Settled` and `Ease` (`std/motion.ecs`). The native `tween`, `animation`, `keyframes` and `play` are deleted, with their C and LLVM parts. A track gives any type with a `lerp`. Tests: `a_motion_of_std_moves_any_field_and_the_newest_wins`, `a_track_is_a_function_of_time`.
- **Done**: `src/native/world/sources.rs` finds the tables of the entities that a handle can name, through parameters, fields and events. Without it, one `add` on a parameter made every entity of a scene count as moving, which loses the merged boxes and the fixed mesh runs.
- **Measured**: native then `std`, best of 3 at `-O3`, in µs per tick, without a window.

  | Case | Entities | Native | `std` |
  | --- | --- | --- | --- |
  | Position, all running | 1,000 | 7.7 | 2.6 |
  | Position, all running | 10,000 | 74.5 | 27.6 |
  | Position, started again every 200 ms | 1,000 | 7.1 | 4.4 |
  | Position, started again every 200 ms | 10,000 | 71.4 | 45.3 |
  | Color, all running | 1,000 | 24.7 | 17.9 |
  | Color, all running | 10,000 | 194.9 | 177.3 |
  | Color, started again every 200 ms | 1,000 | 28.8 | 16.8 |
  | Color, started again every 200 ms | 10,000 | 287.5 | 167.6 |

  Port Soleil with four switches between day and night, 2,500 ticks at `-O3`, best of 5: 1.32 s native, 1.34 s `std`. A motion adds and removes components, about 50,000 commands in this run.

- **Not measured**: the time of the graphics card with a window. The native color tween was computed there, the one of `std` writes the color again at each tick.
- **Next**: move `track`, `sort_by` and the heaps, `place`, and the timed components (`add ... for`, `after ... in`) to `std`. The curves of a track are written twice until then: `src/syntax/track.ecs` and `std/motion.ecs`.
- **Known limits**: arguments of a generic function are not inferred. A profile names an instance `Tweens<F>`, without its argument. Variants are not arguments yet.
