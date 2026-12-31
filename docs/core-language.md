# Core language: a small ECS kernel and a library

Goal: the compiler keeps what only it can do, and the rest is RECS code in `std`. A concept replaces several special syntaxes, everything is resolved at compile time, and an old form is deleted in the step that replaces it.

## Target

| Concept | Replaces |
| --- | --- |
| Generics over a type, a field or a variant | `tween`, `sort_by`, `push_min`, `pop_min`, `add ... for`, `place`, and their templates copied by the parser |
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
- **Done**: `std/order.ecs` (`sort`, `sort_down`, `push_min`, `pop_min`) and `std/time.ecs` (`Expires`, `Expired`, `Paused`). The forms `sort_by`, `add ... for ... when` and `id.left(C)` are deleted, with their templates. `track` stays a declaration, a function written as a table, and its curves are `Ease` of `std`. `F.Owner` and `v.F` let a function read a field of any struct. Tests: `a_buffer_sorts_and_holds_a_heap`, `a_component_ends_by_itself`.
- **Done**: a `&Buffer` parameter is `noalias`: its length and address are read once in a loop that writes another buffer.
- **Measured**: old form then `std`, best of 10 alternated runs at `-O3`, in µs per tick, on one core of a busy machine.

  | Case | Entities | Old | `std` |
  | --- | --- | --- | --- |
  | Ends, all waiting | 1,000 | 0.04 | 0.37 |
  | Ends, all waiting | 10,000 | 0.14 | 3.6 |
  | Ends of 200 to 300 ms, added again | 1,000 | 3.7 | 2.6 |
  | Ends of 200 to 300 ms, added again | 10,000 | 42.6 | 26.5 |
  | Sort elements of 20 bytes | 1,000 | 52.7 | 44.7 |
  | Sort elements of 20 bytes | 10,000 | 790 | 695 |
  | Heap, all pushed then popped | 1,000 | 54.3 | 57.4 |
  | Heap, all pushed then popped | 10,000 | 738 | 732 |

  An entity that waits now costs about 0.4 ns per tick, where the old heap cost nothing.
- **Next**: step 2. `place` and `after ... in` leave with it: a place names a global, which becomes a field of a `resource`, and `after` waits in a variant, which becomes an argument of a generic declaration (`Expires` in a variant).
- **Known limits**: arguments of a generic function are not inferred. A profile names an instance `Tweens<F>`, without its argument. Variants are not arguments yet.
