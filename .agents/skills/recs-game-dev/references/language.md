# Language, queries and schedule

## Language essentials

```ecs
use engine;                      // or `use ui;` (UI + engine), `use physique;` (physics + engine). Sibling: `use "./rules.ecs";`
struct Health(value: u32 = 100, max: u32 = 100)   // component/record; fields without defaults are required
tag Player()                                      // zero-size marker
enum Mode { Idle, Chase, Flee }                   // 1 byte; `Mode.Chase`, checked `as` casts
event Impact(a: entity, b: entity, speed: f32)    // pair event (supports component filters)
event Hit(target: entity, amount: u32)            // `target: entity` enables per-entity handlers
relation DrivenBy() exclusive                     // exclusive = one target; `acyclic` forbids cycles
exclusive(Idle, Moving);                          // one at most per entity: `add` replaces the other
relation Carries(count: u32 = 1)                  // pair with data
relation Claims() exclusive unique                // one target each, one source per target: a new claim takes it
enum GameState { Title, Playing, Paused, Over }
resource Game(state: GameState = Title)       // starts in first variant
const SPECS: [f32; Mode] = [0, 4, 7];             // enum-indexed array
const RING: [Vec3; 8] = [for i in 0..8 { Vec3 {sin(i as f32 * 45deg), 0, cos(i as f32 * 45deg)} }];
```

- Types: `bool i8..i64 u8..u64 f32 f64 f32x4 f32x8 string duration entity`, enums, `[T; N]`, `[T; Enum]`, `Buffer<T>` (resource field or local, `&`/`&mut` parameter, struct field), structs. Literals: `0u32`, `1.5`, `16ms`, `2s`, `30deg` (`f32` radians), `#ff8040` (`Color`), `#00000080` (`UiPaint`).
- Untyped literals are `i32`/`f64`. No implicit numeric conversions: annotate `mut t: f32 = 0;`, compare counts with `0u32`, cast with checked `x as f32`.
- Bitwise operators (integers only): `~ & | ^ << >>` and `&= |= ^= <<= >>=` (higher precedence than comparisons, so `mask & bit != 0` needs no parens; shift count `< 0` or `>= bits` traps with `N101`; `>>` is arithmetic on signed, logical on unsigned). Bit counts: `trailing_zeros(x)`, `leading_zeros(x)`, `count_ones(x) -> u32`.
- SIMD (`x86-64-v3` AVX2 + FMA, 16B/32B aligned): `f32x4(x)` / `f32x8(x)` splat or 4/8-arg constructors, unary `-`, element-wise `+ - * /` (`+= -= *= /=`), `== !=`, lane indexing `v[i]` (read/write, `i` must be in range), and lane-wise `fma(a, b, c)`, `select(cond, yes, no)` (`yes` where `cond > 0`), `min`, `max`, `clamp`, `abs`, `sqrt`, `floor`, `fract`.
- `if c { a } else { b }` and `match m { A | B => x, _ => y }` are expressions. Body loops use `while`, `for i in start..end` (`u32`, bounds read once), `for v in items` / `for &mut v in items` / `for i, v in items` (buffer or array; elements in place; changing its length inside is `E320`), query `for`, or `parallel for k in start..end { ... }` (u32 range; `break`/`return`/side effects/outer-local or non-indexed resource writes are forbidden; direct `buf[k]` writes have 0 overhead; indirect buffer writes are guarded by atomic generation stamps trapping `N105` on cross-iteration conflict). `return` is functions-only.
- Strings: `"Score: {score}"`, `{d.seconds()}`, `copy(s)`. Built-ins: `min max abs clamp sqrt sin cos tan atan2 floor fract fma select trailing_zeros leading_zeros count_ones hash(u32 | entity)->u32 rand01(u32)->f32 copy print println`.
- One global namespace across systems, events, components, entities, derives, engine, and UI. Initializers and `const` cannot read the world, time, or resource fields.
- Pure math extension: `inline const operator + (a: V, b: V) -> V { ... }` enables `+=`; `inline const fn` runs at compile time and inlines natively.

## Queries, mutations & publication

```ecs
query Movers(id: entity, pos: Transform3d, vel: Velocity, !Frozen, hp: ?Health)
query Members(id: entity, (Member, = team))       // fixed static target
query Targets(src: entity, w: (Aim, as dst))      // one row per pair
query Owned(id: entity, inv: Inventory of Owner)  // component of pair target; skips if absent
query Loners(id: entity, !(Member, _))            // `_` = any target
query Dirty(id: entity, pos: changed Transform3d) // changed since this consumer last ran
```

- Loop: `for id, &mut pos, &vel, hp in Movers { ... }` or indexed `for i, id in Movers`. Local query: `for id: entity, &mut v: Velocity, Player { ... }`.
- `X of Rel` works in loops only (not `system ... for (...)`).
- `unique` relations read from the target: `for id: entity, Job, !(Claims, from _)` (free jobs), `(Claims, from worker)` (its holder), `?(Claims, from worker)`.
- A prefab is a value: `struct Plan(makes: prefab<Building> = Building)`, `spawn plan.makes { position: p }` for any prefab derived from `Building`.
- `Q.count` (`u32`) and `Q.nth(i)` require a named query with no `changed`, pair, or `of` terms.
- **Dense query locals & membership hooks:** `query Bodies(id: entity, b: RigidBody) { local vel: Vec3 = Vec3 {}; }` attaches contiguous columns (32B aligned for `f32x8`) retained across migrations. Access via `Bodies.vel[row]`, `Bodies.index(id)` (`u32::MAX` if absent), or loop bindings `for id, b, row: index, v: vel in Bodies`. Subscribe to structural entry/exit deltas with `on enter Bodies(id) as Reg ...` / `on exit Bodies(id) as Unreg ...` (an entity keeps its row while it is a member, so store the row to name it; `on exit Bodies(id, row)` still reads its locals; `0..Bodies.rows` covers free rows too). `on exit Comp(id, old)` also gives the last value of a plain-data component.
- **Growable buffers:** `resource Level(buf: Buffer<T> = [])`, or a local `mut buf`, for plain data (up to 32B aligned for `f32x8`). Methods: `.count`, `.capacity`, `.reserve(n)`, `.push(v)`, `.clear()`, `.truncate(n)`, `.append(&other)`, `.insert(i, v)`, `.remove(i)`, `.swap_remove(i)`, `.resize(n, v)`, `.fill(v)`, `let end = buf.checked_end(n);` (`-O0` checks `n <= .count`). Indices must be in range: only `-O0` checks them (`N111`), so run with it to find a mistake. Distinct multi-element borrows work in calls: `solve(&mut buf[i], &mut buf[j])` (traps `N105` if `i == j`). A local buffer allocates at each run: a hot path keeps a resource field and calls `.clear()`.
- Point access fails silently on dead/missing: `if let &mut p, &v = e[Transform3d, Velocity] { ... }`, `if let d = src[(Aim, dst)] { d.weight = 2; }`.
- `changed` has one cursor per consumer (first pass sees all rows; equal writes are not changes). Traversal order is unspecified.
- **Publication:** value writes are immediate; `spawn`, `add`, `remove`, `despawn`, `transition`, and `emit` apply at the end of the current system or event batch. `spawn` returns the handle immediately (not readable until published). Stale handles never alias new entities.
- `id.despawn();` detaches children. Call `id.despawn_tree();` to despawn an entity and its descendants.

## Schedule, states, derives & events

```ecs
phase Physics every 8ms after Update              // fixed step; member systems inherit it and take no `every`
phase Substep 4 times in Physics after Prepare    // its systems (`in Substep`) run 4 times in a row
system Name in Phase for (row bindings) every 100ms when Cond after X before Y { ... }  // strict clause order
system Setup in Startup { ... }                   // also `in Shutdown`
```

- `time.delta`: frame duration; `time.step`: cadence period (periodic only); `time.elapsed`: simulation clock; `time.since(Target)`: time since periodic system or periodic phase `Target` last stepped (e.g. `time.since(Physics)` for 240 fps interpolation). Catch-up runs up to 8 steps/frame.
- Computed durations: `1s * x`, `4s / rate` with any number.
- `time.scale = 0;` pauses everything that follows the time (cadences, `time.dt`, delays, libraries), `0.5` slows it down. Input, interface and `on changed` still run.
- `resource Match(score: u32 = 0, lives: u32 = 3)` is the only global data: `Match.score += 1;`, and `Match.reset();` gives every field its first value. A derived value is a field, read only: `resource Match(score: u32 = 0, label: string = bind "Score {Match.score}")`.
- `on changed(Match.score, Match.lives) as Name when Game.state == Playing { }` runs when one changes, and once at the start. A handler cannot write what it watches. Per row, take changed rows: `for (h: changed Health)`.
- `for need: (Needs, as kind) from recipe { ... }`: only the pairs of one source. `any` and `count` take it too.
- `recs guide <file> [library]` prints what the imported libraries offer. Read it, not their code.
- Input edges (`key_pressed`) repeat on every catch-up step: latch one-shot input in `Update` and consume it in the fixed step.
- `when` accepts any bool expr: `Game.state == Playing && !paused`, `Foes.count > 0u32`.
- States: `transition Game.state -> Over;` publishes at wave end. Hooks: `on enter Game.state.Playing as Build after Other { ... }` / `on exit ...`. Initial-state entry hooks run at startup. Hooks must clean up explicitly; conflicting transitions in one wave halt the program.
- The stage of an entity is an `enum` it has as a component: `transition id[Trip] -> Home;`, `trip.age`, `on enter Trip.Home(id)`.

**Derived values** are `bind` fields (pure, lazy, notify only on value change; cannot mutate or emit):
```ecs
resource Hud(alive: bool = bind hp_of(player) > 0)
struct Bar(frac: f32 = 0, low: bool = false)
prefab Mob : Cube { Health Bar: {frac: bind Health.value as f32 / Health.max as f32, low: bind Health.value < 20} }
system Flash for (c: Color, b: changed Bar) {
    c = if b.low { #ff0000 } else { #ffffff };
}
```

**Events, filtered pair events & `Event.subscribed`:**
```ecs
event Impact(a: entity, b: entity, speed: f32)
// Only fires when published pair matches (either order; equal filters run forward only).
on Impact(hit, charge: Charge, other: RigidBody) as Detonate in Physics {
    if hit.speed > 3 { /* handle charge */ }
}
// Compile-time bool: true if ANY handler exists (global, filtered, or entity-scoped).
system TrackImpacts {
    if Impact.subscribed { /* skip work completely when nobody listens */ }
}
```
- Batches run in emission order; commands/emissions publish after the batch. Prefab `on Event(e)` handlers run before instance handlers and cannot carry scheduling clauses.
