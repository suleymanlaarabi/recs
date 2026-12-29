# Language plan: game logic

Status: steps 0 to 2 and most of step 3 are implemented, see the handoff. Syntax here is a proposal until its step moves it to the [RFC](rfc.md), which then wins. Delete this page when the last step lands.

Scenes and rendering are in good shape. Game logic is not: scenes rebuild relations, state machines, searches and timers by hand. This plan closes those gaps.

## Rules

1. **One idea, one spelling.** A new form replaces the old pattern in every scene of its step. No alias, no toggle.
2. **Pay for what is used.** A program that does not use a feature keeps the same generated code.
3. **Work follows the result, not the world.** Asking for the children of a shop costs its children. An idle timer costs nothing.
4. **Closed world first.** What the compiler can list (targets, places, variants, durations) becomes a table or a constant, never a runtime registry.
5. **Same run, same result**, for any number of threads. Every choice between equals has a stated winner.
6. **A refused program says what to write.** Each new error has a help line with the corrected form.

## Baseline

Measured on 2026-12-28 with `target/release/recs`, `-O3`, 600 virtual ticks of 16 ms, no window. Counters cover the 536 steady ticks.

| Scene | Candidate rows per tick | Yielded | Point probes |
| --- | --- | --- | --- |
| `pizza` | 15,606 | 8,906 | 4,876 |
| `port-soleil` | 42,866 | 23,826 | 8,952 |

The largest costs in these profiles are poses, vehicles and physics, not the searches below. In the current scenes the gain is therefore mostly shorter code. The speed gain appears when the world grows, so step 1 adds a benchmark that grows it.

Source patterns, over 114 `.ecs` files in `scenes/`: 267 `if let`, 37 search variables such as `mut best`, 329 `as f32`, 45 hand-written values of pi, 55 `smoothstep` or `pulse`, 41 `see(...)`.

## Step 1. Queries that answer the question

### 1a. Targets known at run time

```ecs
for id, line: Conveyor, a: Asset, (ChildOf, = home) { ... }
```

- `= expr` accepts any `entity` expression, evaluated once before the loop. A dead target gives no row. Static targets keep their current code.
- **Code**: `QueryTarget::Fixed(Name)` takes an expression, `Match::Pair.target` a value, `PairTerm.target` a static handle or a local. The driver in `codegen/llvm/pair_queries.rs` already walks `recs_pair_first(graph, 1, target)`: it only needs the handle from a register. `relations.rs` must request the `TARGET` index for these scans, also for `direct` relations.
- **Not in** named queries, projections and per-entity systems: they have no caller to give the value. Use `where` below.
- **Cost**: the pairs of the target, then one table lookup per component read.

### 1b. `where`

```ecs
for id, g, t, place in Guests where place == home && g.ticket < 0 { ... }
```

- A pure `bool` expression over the bindings and outer variables. It replaces a leading `if !cond { continue; }`.
- When a `&&` term compares a relation target with a value that does not depend on the row, the compiler uses the index of 1a. This is what makes named queries fast without a second declaration.
- A row that fails is not borrowed mutably and marks no change. The filter runs inside the row kernel, so it keeps automatic parallelism.

### 1c. `first`, `any`, `count`

```ecs
if let id, &mut g = first Guests where g.ticket < 0 by distance(to_xz(t.position), door) { ... }
let ready = any Tills where q.step == Task.Wait;
let open  = count Tills where a.owned;
```

- `by` takes the smallest key; `by -x` the largest. Equal keys: the lowest entity handle wins. A NaN key never wins. Without `by`, the lowest handle wins.
- `(key, handle)` is a total order, so splitting the scan over workers gives the same answer as one thread.
- `any` and a `first` without `by` over a single static table stop at the first match.
- The result is an optional group: same `if let`, `else` and `let else` as `e[A, B]`.

**Scenes**: `machine`, `freeTable`, `Staff`, `CallGuests`, `Browse`, `Manage` in pizza; `FocusInteraction`; `SelectTile` in tower-defense.
**Done when**: no `if place != home { continue; }` remains, output of `--state` is unchanged on the same scripted runs, and a new benchmark `tools/benchmarks/ecs/children.ecs` (fixed children per parent, parents from 10 to 10,000) shows a constant cost per parent.

## Step 2. Short optional access

```ecs
if let q = g.till[Till] && q.step == Task.Wait { ... }
let q = g.till[Till] else { return; }
if e.has(Pin) { ... }
let turn = e[Hole].turn ?? 0;
```

- `&&` chains conditions and further `let`, left to right, with the names of the earlier ones in scope. `||` next to a `let` is an error.
- The `else` block of `let else` must leave the scope. Its borrow follows the ordinary non-lexical rule.
- `has` reads presence only, so a `bind` that uses it does not depend on the fields. Tags count.
- `??` is only for an optional access, evaluates its right side when needed, and copies a plain value. It is not a general null.
- All four lower to the present-block exit that `if let` uses. No new runtime.

**Scenes**: the `is_pin`, `has_ruffles` helpers of the studio, and nested pairs of `if let`.
**Done when**: the optimized code of a chained form equals that of the nested form.

## Step 3. Small frictions

| Change | Rule |
| --- | --- |
| Loop index with a float | `i * 0.5` works for the index of a range loop when its end is proven at most 2^24, so the conversion is exact. Otherwise the current error stays and proposes `as f32`. Count how many of the 329 casts this removes before writing it. |
| `Look {..look, hem: 3}` | Copies the other fields. The source is plain data or `copy(x)`. |
| `PI`, `TAU` | `f32` constants of `engine`. Angles keep `deg`. |
| `time.dt` | `f32` seconds of `time.step` in a cadence, else of `time.delta`. |
| `shown: bind cond` on UI nodes | `bool`, collapses when false. Replaces `see(...)`; `visibility` stays for `Hidden`. |
| `private fn`, `struct`, ... | Visible in its file only, by renaming at link time. Libraries drop `phy`, `nav`, `pick` prefixes from their internals. `use x as y` waits until `private` proves insufficient. |
| `buf.sort_by(field)`, `push_min(v, field)`, `pop_min(field)` | Stable sort, and a binary heap in the buffer. Enough to drop the hand-written heap of `navigation` without general generics. |

## Step 4. Watching a buffer

```ecs
system Redraw when changed (Design.added, cords.count) { ... }
Text { value: bind "{bag.count} items" }
```

- `buf.count` is an ordinary value: equal means no notification.
- The contents use a version. A write or a structural operation raises it, even with an equal value: comparing would cost the length. The RFC must state this exception.
- The version exists only for buffers that something watches. A loop raises it once, after it ends. A `parallel for` raises it once, at the join.
- A `derive` still cannot return a buffer.

**Scenes**: `cord_edits`, `added_edits`, `edges_moved` in the studio, `revision` in the office.

## Step 5. Machines on entities

The largest change, and the most valuable. Today `Guest` holds `till`, `ticket`, `table` and `until` in every state, although each means something in only one or two.

```ecs
machine Trip {
    Home, Stroll,
    Waiting(till: entity, ticket: i32),
    Eating(table: entity),
}
prefab Shopper : Person { Trip: Home  Visible: {bind Trip != Home} }

system Seat for (id: entity, trip: Trip, n: Navigator) {
    match trip {
        Waiting(w) => { if n.arrived { transition id -> Trip.Eating {table}; } }
        _ => {}
    }
}
after 12s in Trip.Eating(id, e) { transition id -> Trip.Home; }
on exit Trip.Eating(id, e) { if let &mut t = e.table[Dining] { t.taken = false; } }
```

- A machine is a component: one tag byte, the time of entry, and room for the largest payload. Changing state never moves the entity to another table.
- A payload exists only inside its `match` arm, `if let w = id[Trip.Waiting]`, or hook. Reading `ticket` while eating does not compile.
- `match` must cover every variant or have `_`. Comparing with a bare variant compares the tag.
- `transition` is deferred to publication, like `state`. Order: exit hooks with the old payload, switch, entry hooks with the new one. The last request of a publication wins for one entity if both come from the same body; from two unordered bodies it is a runtime error.
- Entering the active variant again is a restart: it runs both hooks and resets the clock. Global `state` ignores such a request, but here the payload would be lost.
- A despawn runs the exit hook, so what an entity holds is always released.
- `trip.age` is the simulated time since entry.
- `for id, w: Trip.Waiting` filters on the tag inside the scan.

**Timers cost nothing while they wait.** All entries of one `after` have the same constant delay, so they expire in the order they were made. The compiler keeps one ring per `after`: push on entry, look at the head each tick. An entry records the serial of its state and is dropped when it no longer matches. No scan, no heap.

**Order of work**: payload enums as plain values with `match`; then the component and transitions; then hooks; then `after`; then `persist`, the inspector and `--state`.

**Scenes**: `Guest`, `Server`, `ParkingTrip`. **Done when** their `since` and `until` fields are gone, and 100,000 waiting entities add no measurable time per tick.

### Components with an end

```ecs
target.add(Slowed, {factor: 0.5}) for 2200ms;
```

Uses the same rings. Adding again replaces the value and the end; `remove` cancels it. This covers poison, slow and stun of tower-defense, so there is no `effects` library.

## Step 6. Places as values

`&mut Design.front` already works as an argument. It fails when the callee also reads `Design`, which is what the grips of the studio do, and it cannot sit in a table.

```ecs
struct Grip(edge: u32, point: u32, up: place f32)
const GRIPS = [Grip {BOTTOM_UPPER, 0, place Design.bottom.waist}, ...];
fn solve(s: place f32, ...) { let from = s.value; s.value = from + unit; }
```

- A `place T` names a field of a global or a persistent group. It holds no borrow: each `.value` is a short access.
- The compiler knows every place written in the program, so a place is a small index into a constant table of addresses, and the effects of `.value` are the union of the places of that type.
- Elements at run-time indices and components of entities stay out of the first version.

**Scenes**: `Slot`, `slot()` and `set_slot()` disappear from `studio/hands.ecs`.

## Step 7. Motion and input

**`track`** reuses the syntax and easing of `keyframes`, as a pure function of time:

```ecs
track Lift(cycle: 50s) -> f32 { 1s: 0, 4.8s: 5.2 ease Smooth, 12.4s: 5.2, 16.2s: 0 ease Smooth }
h.lift = Lift(t);
```

Keys are constants, so segments compile to stored coefficients. Works for scalars, `Vec2`, `Vec3`, `Quat` and `Color`, in row kernels and on the CPU side of surfaces. First scenes: crane, basketball, swimming.

**`input`** is a library in RECS, with no compiler work: named actions with up to four keys, `pressed(Jump)`, `axis(Move)`, and bindings kept by a `settings` group. Check what that group can store before fixing its layout. Gamepads wait for an engine input API.

**`mirror x { }` and `ring n { }`** come last. `for side in [-1, 1]` already takes one line, and a mirrored asymmetric mesh needs reversed faces. Build them only if a trial on `districts.ecs` clearly shortens it.

## Order

| Step | Depends on | Size | Why here |
| --- | --- | --- | --- |
| 0. Cleanup | none | small | `view_ray` in tower-defense and demolition, `Key` names, `for` instead of counting `while`. Makes later diffs readable. |
| 1. Queries | none | medium | The reverse index exists. Most hand-written searches go. |
| 2. Optional access | none | small | Used everywhere, no runtime. |
| 3. Frictions | none | small, independent items | Can fill gaps between larger steps. |
| 4. Buffers | none | medium | Removes a class of forgotten updates. |
| 5. Machines | 2 | large | Needs optional access and settled transition rules. |
| 6. Places | none | medium | One scene needs it today. |
| 7. Motion, input | none | medium | Best judged on scenes already shortened. |

## Each step delivers

1. The contract in `rfc.md`, written first.
2. Parser, semantics, HIR verifier, lowering, and the oracle in `src/native/oracle/`, which checks the native result.
3. Tests of behavior and of each new diagnostic, at `-O0` and `-O3`.
4. Tree-sitter grammar, language server and the `recs-game-dev` skill.
5. The scenes of the step, moved to the new form. The old pattern does not survive in them.
6. `recs check` on every scene, `make bench-ecs` against the compiler from before the step, and the baseline above. A slower case is fixed or explained here.

## Decisions to confirm

- Entering the active variant of a machine restarts it.
- A write to a watched buffer notifies even when the value is equal.
- `first` resolves ties by the lowest handle, which is stable but arbitrary to a player. Games that care add a key.

## Handoff

- **Done**: steps 0, 1 and 2 in the compiler, language server, grammar, RFC, skill, benchmark `children` and the scenes `pizza`, `tower-defense`, `demolition` and `interaction`.
- **Differs from the design**: `where` never picks an index, `(Rel, = expr)` asks for it, so the cost is visible. The right side of `??` is always evaluated. `return;` also ends a system or a handler.
- **Verified**: `native::tests::search` (every level and the oracle), 158 library tests, 23 language server tests. `pizza` gives the same state after 6,000 ticks as the old source with the same index. The aim of `demolition` differs by the last bit of a float. Cost per child: 52 instructions with 100 or 10,000 parents.
- **Careful**: a headless run of a scene with `save` writes the real save of the player. Set `XDG_DATA_HOME` and `XDG_CONFIG_HOME` to a scratch directory.
- **Step 3, done**: `time.dt`, `PI`, `TAU`, `{..value, field: x}`, `shown:`, the loop index beside a float (it needs no proof: the conversion is the one of `as`). Moved in every scene: 82 lines lose their casts. Five scenes give the same image, pixel for pixel. Tests in `native::tests::frictions`, all suites pass.
- **Step 3, left**: `private` (the renaming must leave fields, named arguments and parameters alone), `sort_by`, `push_min`, `pop_min`.
- **Next**: step 4. `Signal` and `Plan` in `src/native/publication.rs` decide what a write wakes. Buffer writes are not signals yet. `reactive.rs` (`E325`) and `trace.rs` (`E327`) refuse buffers. Start with `buf.count`, then the version for the contents. Steps 5, 6 and 7 are untouched.
