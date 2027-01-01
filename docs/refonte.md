# Language redesign, steps 1 to 4

Status: steps 1 and 2 and the syntax of step 3 are implemented. The native
transitions of step 3 and step 4 are not. Each step is a breaking change: all `.ecs` files, the RFC, the LSP, the grammar and the
skill change with it, and the old form is removed.

## Principles

1. One idea, one syntax.
2. The parser only reads. Features are typed as written, then reduced once to a
   small core. Errors and the LSP speak about the source.
3. What the compiler knows is free at run time: the closed world picks the
   storage, not the programmer.
4. A change of syntax alone must produce the same native code.

## Facts from the repository

| Fact | Consequence |
| --- | --- |
| `resource Name(...)` already exists and no `.ecs` file uses it | Step 1 promotes it, it does not invent it |
| About 315 top-level `mut`, 81 of them buffers | Step 1 is mostly a mechanical rewrite |
| `parser/resource.rs` already turns each field into a global | Step 1 has no run-time cost |
| `bind ... for` (projection) appears once in the examples | Cheap to remove |
| Query `local` columns are used about 38 times, mostly by physics | They stay: they are dense and indexed, components are not |

## Step 1: `resource` is the only mutable global

Before:

```recs
mut score: u32 = 0;
mut message = "Space to launch";
private mut kit_balls: Buffer<KitBall> = [];
```

After:

```recs
resource Match(score: u32 = 0, message: string = "Space to launch")
private resource Contacts(balls: Buffer<KitBall>)
```

- Access is `Match.score`. `Match.reset()` stays. `const` is unchanged.
- Generic resources replace generic globals: `private resource Seen<K>(...)`.
- A resource is not an entity. Each field keeps a fixed address.
- A local `mut` inside a body is unchanged.
- The reader always sees that a name is shared state.
- Compiler: a real declaration in the AST and HIR replaces the parser rewrite.

## Step 2: two ways to run code, one derived value

`system` runs every tick. `on` runs because something happened.

| Today | After |
| --- | --- |
| `on Event(e)` | unchanged |
| `on enter Q(id)`, `on exit Q(id)` | unchanged: starts or stops matching |
| `system S when changed (a, b)` | `on changed(a, b) as S` |
| `for x: changed C` | unchanged: a filter of a loop |
| `bind name = expr;` | a bound resource field |
| `bind View for (...) { }` | bound fields of a component |

Before:

```recs
bind Title = "Score: {score}";
system FormatTitle when changed Title after Award { label = Title; }
```

After:

```recs
resource Hud(title: string = bind "Score: {Match.score}", label: string = "")
on changed(Hud.title) as FormatTitle after Award { Hud.label = copy(Hud.title); }
```

- `on changed` also runs once at the start, as `when changed` does today.
- `when` only means a condition.
- `bind` is always written `field: bind expr`.

## Step 3: a state is an enum value

Before, two mechanisms:

```recs
resource enum Round { Ready, Playing, Finished }
system Launch when Round.Ready { transition Round.Playing; }

enum Trip { Home, Eating(meal: duration) }
transition id -> Trip.Eating {4s};
```

After, one:

```recs
enum Round { Ready, Playing, Finished }
resource Match(round: Round = Ready)
system Launch when Match.round == Ready { transition Match.round -> Playing; }
on enter Match.round.Playing { }

enum Trip { Home, Eating(meal: duration) }
transition customer[Trip] -> Eating {4s};
on enter Trip.Eating(id, e) { }
```

- `=` writes an enum immediately. `transition` is applied at publication and
  runs the hooks. An enum that has hooks or reads `.age` accepts only
  `transition`; `=` is a compile error that says so.
- Requests are served in the order they were made, for resources and entities.
  This drops today's error for two destinations in one wave on a resource.
- The wave cap stays.
- Storage stays one tag byte in a column. A transition never moves the entity
  to another archetype.
- Entry time and serial number are stored only if the program reads them.
- `when Match.round == V` keeps the grouped dispatch of
  `native/execution/state_dispatch.rs`.
- Compiler: transitions become a native publication step. This removes
  `parser/machine.rs` (about 1,500 lines) and `machine.ecs`, including the
  `__Pump` state that only serves to wake the request queue.

## Step 4: generics and reflection, then `std`

Language additions, both resolved at compile time:

- Inferred arguments for generic functions: `sort(&mut list)` where possible.
- Annotations, and a loop over the fields of a type, unrolled by the compiler:
  `for f in fields<R> where f.has(setting) { ... }`.

No macros, no run-time type information.

### Persistence

Before:

```recs
settings Preferences { volume: f32 = 0.75 range(0.0, 1.0) step(0.05) label("Volume"), }
profile Player { opened: u32 = 0 }
struct Chest(opened: bool = false)
save Adventure { gems: u32 = 0, persist Chest.opened; }
```

After:

```recs
resource Preferences(@setting(min: 0.0, max: 1.0, step: 0.05, label: "Volume") volume: f32 = 0.75)
resource Player(@profile opened: u32 = 0)
struct Chest(@save opened: bool = false)
resource Adventure(@save gems: u32 = 0)
```

The group syntax and `persist X;` disappear. The C codec and the storage plan
stay native. `std` takes the declarations, events and the settings panel. To
decide while writing it: how `persist Prefab;` is marked (`@save prefab`).

### Tracks

Before:

```recs
track Lift(cycle: 50s) -> f32 { 5s: 0, 12s: -1 ease Smooth }
let y = Lift(time.elapsed);
```

After:

```recs
const LIFT: [Key<f32>; _] = [{5s, 0}, {12s, -1, Smooth}];
let y = track(&LIFT, time.elapsed, cycle: 50s);
```

This is slightly longer to write, and has no special syntax. It needs an
inferred array length. The sampling must fold to the same code as today.

## Performance gates

Measure before each step and compare after, headless, `-O3`:

| Program | What it guards |
| --- | --- |
| `scenes/port-soleil` | whole frame, states, tracks |
| `scenes/libs/physique` benchmark | query columns, parallel loops |
| kit `Touch`, `Stat` at 1,000 and 10,000 | resources, changes |
| `scenes/pizza` | entity states and persistence |

A step is kept only if tick time is not worse beyond measurement noise. Steps 1
and the syntax part of 2 should give identical native code.

## Order and checks

| Step | Content | Check |
| --- | --- | --- |
| 1 | `resource` first class, remove top-level `mut` | `recs check` of every program, one headless run |
| 2 | `on changed`, bound fields only | the reactive examples |
| 3 | one `transition`, native queue | breakout and pizza runs with `--input` |
| 4a | annotations, field loop, inference | one compile test per feature |
| 4b | persistence and tracks in `std` | the persistence example, port-soleil |

## Handoff (2027-01-01)

- **Done**: steps 1 and 2. Of step 3, the syntax: `enum` plus
  `resource Match(round: Round = Ready)`, `transition Match.round -> Playing`,
  `transition entity[Trip] -> Home`, `on enter Match.round.Playing`, bare
  variants where the enum is expected. `resource enum` is gone. Any variant can
  be the first one. Updated: `.ecs` programs, LSP, Forge, cards, skill, RFC and
  tests.
- **Verified**: compiler, CLI, LSP and Forge tests pass (the last three Forge
  failures were fixed and rerun alone); `recs check` of every program as before
  (3 miss a dependency). No screenshot, no timing.
- **Not done**: the native queue of transitions. `parser/machine.rs` and
  `machine.ecs` remain, so two different destinations of one resource state in
  a wave still stop the program.
- **To decide**: reading `machine.rs`, most of it handles the source forms of
  variants with fields (patterns, payload views, tests, values). A native queue
  replaces the template and about 400 lines around it, not the 1,500 lines
  announced above.
- **Grammar**: `parser.c` is regenerated (`tree-sitter generate`, CLI 0.25 in
  `~/.local`). It reads 158 of 200 `.ecs` files (151 before steps 1 to 3); the
  other 42 were already unread.
- **Known**: A bound field settles after
  `Update`. A query declaration cannot target `Match.entity` (E209). Forge
  addresses a resource, not its fields.
- The baseline compiler and scripts are in `~/.cache/recs-refonte/`.
