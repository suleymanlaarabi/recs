---
name: recs-game-dev
description: Write, extend, debug or optimize games and interactive scenes in the RECS .ecs language (ECS data, queries, systems, events, states, relations, derives, prefabs, scenes, 3D engine, particles, tweens, animations, physique library, SIMD, parallel for, retained UI, profiling), design their gameplay, content and interface, and test them headlessly with scripted input, screenshots and state dumps. Use for any .ecs gameplay, scene, physics or HUD work.
---

# RECS game development

This page is enough for a small game. Read a reference only when the task needs it:

| File | Read it for |
| --- | --- |
| [references/design.md](references/design.md) | **Before creating a game or adding a mechanic or HUD**: gameplay in the world, content, interface, text budget, icon prompts |
| [references/language.md](references/language.md) | Full syntax, types, queries, `Buffer<T>`, SIMD, publication, phases, derives, event filters |
| [references/scenes.md](references/scenes.md) | Prefab composition, `expose`, driven assemblies, detailed geometry, colors, believable crowds |
| [references/meshes.md](references/meshes.md) | Custom objects: `mesh`, one recipe per part, `recs mesh` previews |
| [references/engine.md](references/engine.md) | Lights, water, particles, trails, audio, math, input codes, tweens, physics |
| [references/ui.md](references/ui.md) | Controls, layout, themes, lists, UI events |
| [references/patterns.md](references/patterns.md) | Ready code: round cleanup, fixed step, rigid bodies, waves, HUD lists, `bind` |

## Design rules

Gameplay over UI. Details and example in [references/design.md](references/design.md).

- The player goes to places and acts on real 3D objects. A menu never replaces an object that could exist in the scene.
- State shows on the object: light, movement, sound, particles, quantity.
- Interface: all that the next decision needs and nothing else, grouped in the corners, with the panels of `arcade`. The center stays free.
- Text: icons first, then a word. 5 words at most outside dialogue. Never explain what the scene shows.

## Think in ECS

Before any code, write one line per need: which entity, component or relation, and system.

| Need | In RECS | Never |
| --- | --- | --- |
| Something exists, stands somewhere, has a state: a foe, a stop of a road, a tile, a slot, an order | An entity | A row of a `Buffer` or parallel arrays |
| A behavior | One small component and one system. Combine them: `Health`, `Regen`, `Grace` | One big component with switches and unused fields |
| "Belongs to", "targets", "stands on", "comes after", "touches" | A relation, `exclusive` when there is one: `(On, tile)`. Its pairs leave with either entity | A handle in a field, checked by hand for a dead entity |
| "One each": a job per worker, a seat per guest | `relation Claims() exclusive unique`, `!(Claims, from _)` for the free ones | A `taken` flag to keep in step |
| Everything linked to one entity | `for id: entity, (On, = tile)` visits only its pairs | A scan with `if x.owner != id { continue; }` |
| Data of the linked entity | `t: Transform3d of Heads` in the loop header | `e[X]` lookups in the body |
| It is happening now | The presence of a component: `Goal` leaves on arrival. For a time: `id.add(Expires<Slowed>, {2s});` beside it | A flag and a countdown |
| One stage among several | `enum` with fields | A struct with fields that mean something in one stage |
| Every so often | `every 500ms`, or a `phase` | A clock counted by hand |
| The same behavior for several components or fields | A generic: `struct Tween<F>(to: F.Type, over: duration)` and `system Tweens<F> for (&mut v: F, &mut t: Tween<F>)`, used as `Tween<Transform3d.position>` | One copy for each |
| It happened | An event, handled by who cares | A variable that others poll |
| A value that follows from others | a `bind` field, `on changed` | Computing it again each tick |
| The nearest, the first, any | `first Q where ... by key`, `any`, `count` | A loop with `mut best` |
| Who touches whom, who is near | `Touch` of `kit`, `physique`, `spatial` | Two nested loops over all entities |
| One fact of the whole game: the score | A field of a `resource` | |

A `Buffer` is right for work inside one system, such as an open list or cells of space. It stays `private` to its brick, is filled from entities, and no caller sees it. A `fn` is right for pure math.

Check the result before you call it done: could another game use each brick alone? Does the work follow what changed or what is linked, rather than the size of the world? Does a despawn leave nothing behind? For a hot system, measure: `recs run game.ecs -O3 --ticks 300 --profile p.json`, then `python3 tools/recs-perf.py profile p.json`. `yielded_rows` far above the number of entities shows a loop that crosses too much.

## Work loop

1. `recs check game.ecs` reports every error in well under a second.
2. Play it without a window and look at the last frame:

```sh
recs run game.ecs -O1 --ticks 120 --tick-period 16ms \
  --input "5:Space 10-40:Right" --state Game.state,score,Player --screenshot /tmp/shot.png
```

3. Read the PNG, fix, repeat. Do not open a real window unless the user asks.

- `--input` steps are `TICK:ACTION` or `FIRST-LAST:ACTION`, separated by spaces. Ticks start at 1. Actions: a key (`Space`, `Left`, `A`, `LeftShift`), `MouseLeft`/`MouseMiddle`/`MouseRight` with an optional `@X,Y`, `Move@X,Y`, `Look@DX,DY` (each tick), `Wheel@DY` (each tick). Positions are logical window pixels. They reach gameplay and UI alike.
- `--state A,B` prints components, tags, states and resource fields (`Match.score`) at `Shutdown`: at most 20 rows and the total per component. Name only what you need. Prefer it to a screenshot for positions, scores and counts.
- `--screenshot` draws only the frame after the last tick. Change `--ticks` to see another moment. The same command always replays the same run.
- After any geometry change: `recs surfaces game.ecs [--ticks N] [--near X,Z]`, and fix every visible conflict you introduced. Search the printed `position:` and `scale:` in the source. For parts unlocked during play, run it on a temporary module that imports the game and unlocks them.
- Keep a behavior with a scenario: `recs play game.ecs tests/name.play`. `agent/cards/scenarios.md` shows the format. The other files of `agent/cards/` are short compiled examples, one per subject.
- Slow game: `recs run game.ecs -O3 --profile profile.json`, `recs build game.ecs -O3 --explain explain.json`, `recs check --emit=hir`.
- Deliver with `recs build game.ecs -O3 -o game`.

## A complete game

`examples/dodge.ecs`: 70 lines with a window, a HUD, states, spawning and a restart.

## Syntax traps

- `let` is constant, `mut` is variable, both inside a body only. There is no `let mut` and no global variable: write `resource Match(score: u32 = 0)` and `Match.score`.
- Untyped literals are `i32`/`f64` and nothing converts implicitly: `mut t: f32 = 0;`, `x as f32`, `Foes.count > 0u32`.
- Scene entries have no commas; record initializers do. Relation pairs come before properties.
- System clauses keep this order: `system Name in Phase for (...) every D when Cond after X before Y`.
- `for id: entity, &a: Comp, &mut b: Other, Tag, !Excluded { ... }` queries inline. `if let v = e[Comp] { ... }` reads one entity.
- Children of an entity: `for id: entity, l: Line, (ChildOf, = home) where l.open { ... }`. It visits only the pairs of `home`; `where` alone visits every row.
- Searches: `if let id, &mut q = first Tills where q.open by distance(q.at, here) { ... }`, `any Q where ...`, `count for t: Tower, (ChildOf, = home)`.
- Optional access: `if let q = e[Till] && q.open { ... }`, `let q = e[Till] else { return; };`, `e.has(Tag)`, `e[Till].lane ?? 0`.
- `time.dt` is the `f32` step of this system. `Look {..base, hem: 3}` keeps the other fields. A loop index beside a float converts (`i * 0.5`), but `i / 8` divides integers. `PI` and `TAU` exist.
- `enum Trip { Home, Waiting(till: entity), Eating(table: entity) }`: `transition id[Trip] -> Waiting {till};`, `match trip { Waiting(w) => ... }`, `if let w = id[Trip.Waiting]`, `trip.age`, `on exit Trip.Eating(id, e) { free the table }`, `system Leave for (id: entity, trip: Trip) where trip == Trip.Home && trip.age >= 12s { ... }`. The change comes at the end of the system.
- `use std;`: `id.add(Slowed, {0.5}); id.add(Expires<Slowed>, {2200ms});` removes `Slowed` at its end, then `on Expired<Slowed>(e)`. `id[Expires<Slowed>].left ?? 0ns` is the time left. The tag `Paused` stops the ends and the motions of an entity.
- Lists: `on changed(Level.cords)` and `on changed(Level.cords.count)` watch a `Buffer` field of a resource, and a `bind` can read it. With `use std;`: `sort<Item.cost>(&mut list)`, `sort_down<Item.score>(&mut list)`, `push_min<Step.cost>(&mut open, Step {cost, cell})`, `let step = pop_min<Step.cost>(&mut open);`.
- A motion that repeats, with `use std;`: `track Lift(cycle: 50s) -> f32 { 1s: 0, 4.8s: 5.2 ease Smooth, 12.4s: 5.2 }`, then `Lift(t)`. Never add and subtract `smoothstep`s.
- In a library, write `private` before everything that other files must not use.
- UI: `shown: bind cond` hides a node and frees its place.
- Value writes are immediate. `spawn`, `despawn`, `add`, `remove`, `transition` and `emit` apply when the system ends.
- `id.despawn();` detaches children. Use `id.despawn_tree();` for a subtree.
- All names share one namespace with the engine and UI (`Text`, `Color`, `Row`...).
- Integer underflow, zero-length `normalize` and division by zero halt the program: write `x -= min(x, d)`.
- No `tan`, no trailing `f` on floats. Angles accept `30deg`.

## Already provided

| Need | Use |
| --- | --- |
| Motion, projectiles, contact, life, routes, boards with ways, chance | `use kit;` ([README](../../../scenes/libs/kit/README.md)) |
| Rigid bodies, sensors, player body, stairs, building colliders | `use physique;`: `PhysicsBox`, `PhysicsBall`, `RigidBody`, `Character(at:)`, `Solid(size:)` |
| Named actions, several keys for one, rebinding | `use input;`: `const JUMP = Action {Key.Space, Key.Enter};`, `pressed(JUMP)`, `axis(ARROWS_OR_WASD)` |
| Ready models, arenas, runner road, shake, sparks, sounds, HUD, choice cards, sheets, start and end screens | `use arcade;` ([README](../../../scenes/libs/arcade/README.md)) |
| Mouse look and WASD | `use first_person;`: `FirstPerson`, `walk_input()` |
| A field that follows another (door, lamp, label, collider) | `Visible: {bind Door.open}` reads the entity or its closest ancestor. No show/hide system |
| "Press E" focus, arrow above usable objects, raycasts | `use interaction;` (`Interactable`, `UsePin`), `use picking;` |
| Walkers indoors and in streets, crossings, crowds | `use navigation;` (`NavArea`, `NavPath`, `NavGate`, `Navigator`, `NavGoal`, `NavTrip`) |
| Relief to see, walk and collide with | `use ground;`: `Ground`, `height_at` ([README](../../../scenes/libs/ground/README.md)) |
| Walkers across a relief, around walls and trees | `NavGround: {}` on the ground, `NavBlocker: {size}` on what stands there |
| Snow, rain, dust, mist | `ParticleVolume`, `ParticleShelter`, `Fog` ([engine.md](references/engine.md), Weather) |
| People | `use characters;` (`Figure`, `Stride`), or `Avatar` + `Animator` for mz2 models |
| Rock, snow, bark, lava, metal: any look | `surface Name(fields) { return Material {...}; }` ([engine.md](references/engine.md), Surfaces) |
| Any shape beyond the primitives | `mesh Name { Lathe {...} Sweep {...} }`, seen with `recs mesh game.ecs Name -o /tmp/m.png` |
| Show or hide a branch, 3D lettering, camera-facing marker | `Visible`, `Text3d`, `Billboard` |
| Recoil, pop, flash, UI pulse | `use std;`: `e.add(Tween<C.f>, {to: ..., over: ...});`, or a `track` + `e.add(Play<C.f, Track>);` |
| Smoke, wake, ribbon, glow | `ParticleEmitter`, `Trail`, `Bloom` (up to 16) |
| HUD values, live lists, tables | `bind`, `bind expr`, `for id, c in Q order by c.name` in `Column`/`VirtualList`/`Table` |
| Collision between two types | `on Event(hit, a: CompA, b: CompB)` and `Event.subscribed` |
| Gates, pistons, linked lights | `Signal` + `DrivenBy` relation (see scenes.md) |

Library modules live in `scenes/libs/` and resolve through the nearest `recs.toml`.

## Rules

1. An object of 30 fixed primitives is one `mesh` (see meshes.md). Build static scenes at compile time with prefabs, `for` and `const`. `spawn` is for runtime entities, tagged with an owner for cleanup.
2. Simulate in components, then sync `Transform3d` and `Color` in one system over `changed` terms. Filter with the tightest component or tag, above all when writing `Transform3d`.
3. Input, camera and presentation run in `Update`, physics in a fixed-step `phase`, AI and spawning `every 100ms` or more. Latch `key_pressed` in `Update` before a fixed step reads it.
4. Order every producer and consumer with `after` or `before`. Guard work done only for handlers with `Event.subscribed`.
5. Tags are for stable membership. Flags that flip often are `bool` or `enum` fields.
6. Seed randomness explicitly: `Dice` of `kit`, `rand01(seed)`, `hash(seed * K + i)`.
7. Budgets per view: 256 local lights, shadows from 1 `DirectionalLight` and 2 `SpotLight`s, 4 volumetric beams.
8. Stacked entities touch without interpenetrating, and the top one overhangs or sits inside by at least 1 cm on all four sides. Overlays stand 5 mm proud. Otherwise faces flicker.
9. A part differs in lightness from what it rests on. Every interior has a `PointLight`.
