---
name: recs-game-dev
description: Write, extend, debug or optimize games and interactive scenes in the RECS .ecs language (ECS data, queries, systems, events, states, relations, derives, prefabs, scenes, 3D engine, particles, tweens, animations, physique library, SIMD, parallel for, retained UI, profiling), design their gameplay and keep their HUD minimal, and test them headlessly with scripted input, screenshots and state dumps. Use for any .ecs gameplay, scene, physics or HUD work.
---

# RECS game development

This page is enough for a small game. Read a reference only when the task needs it:

| File | Read it for |
| --- | --- |
| [references/design.md](references/design.md) | **Before creating a game or adding a mechanic or HUD**: gameplay in the world, HUD and text budgets, icon prompts |
| [references/language.md](references/language.md) | Full syntax, types, queries, `Buffer<T>`, SIMD, publication, phases, derives, event filters |
| [references/scenes.md](references/scenes.md) | Prefab composition, `expose`, driven assemblies, detailed geometry, colors, believable crowds |
| [references/meshes.md](references/meshes.md) | Custom objects: `mesh`, one recipe per part, `recs mesh` previews |
| [references/engine.md](references/engine.md) | Lights, water, particles, trails, audio, math, input codes, tweens, physics |
| [references/ui.md](references/ui.md) | Controls, layout, themes, lists, UI events |
| [references/patterns.md](references/patterns.md) | Ready code: round cleanup, fixed step, weapons, damage, AI, picking, waves |

## Design rules

Gameplay over UI. Details and example in [references/design.md](references/design.md).

- The player goes to places and acts on real 3D objects. A menu never replaces an object that could exist in the scene.
- State shows on the object: light, movement, sound, particles, quantity.
- HUD: 3 permanent elements at most, in the corners, icon + number. The view stays free.
- Text: icons first, then a word. 5 words at most outside dialogue. Never explain what the scene shows.

## Work loop

1. `recs check game.ecs` reports every error in well under a second.
2. Play it without a window and look at the last frame:

```sh
recs run game.ecs -O1 --ticks 120 --tick-period 16ms \
  --input "5:Space 10-40:Right" --state Game,score,Player --screenshot /tmp/shot.png
```

3. Read the PNG, fix, repeat. Do not open a real window unless the user asks.

- `--input` steps are `TICK:ACTION` or `FIRST-LAST:ACTION`, separated by spaces. Ticks start at 1. Actions: a key (`Space`, `Left`, `A`, `LeftShift`), `MouseLeft`/`MouseMiddle`/`MouseRight` with an optional `@X,Y`, `Move@X,Y`, `Look@DX,DY` (each tick), `Wheel@DY` (each tick). Positions are logical window pixels. They reach gameplay and UI alike.
- `--state A,B` prints components, tags, states and globals at `Shutdown`: at most 20 rows and the total per component. Name only what you need. Prefer it to a screenshot for positions, scores and counts.
- `--screenshot` draws only the frame after the last tick. Change `--ticks` to see another moment. The same command always replays the same run.
- After any geometry change: `recs surfaces game.ecs [--ticks N] [--near X,Z]`, and fix every visible conflict you introduced. Search the printed `position:` and `scale:` in the source. For parts unlocked during play, run it on a temporary module that imports the game and unlocks them.
- Keep a behavior with a scenario: `recs play game.ecs tests/name.play`. `agent/cards/scenarios.md` shows the format. The other files of `agent/cards/` are short compiled examples, one per subject.
- Slow game: `recs run game.ecs -O3 --profile profile.json`, `recs build game.ecs -O3 --explain explain.json`, `recs check --emit=hir`.
- Deliver with `recs build game.ecs -O3 -o game`.

## A complete game

`examples/dodge.ecs`:

```ecs
use ui;

struct Mover(speed: f32)
struct Fall(speed: f32)
tag Player()
tag RoundPiece()
state Game { Playing, Over }

mut score: u32 = 0;
derive label = "Score {score}";

prefab Rock(x: f32, speed: f32) : Cube {
    RoundPiece Fall: {speed}
    position: {x, 6, 0} scale: 0.8 color: #ff8a5c
}

screen : Window {
    title: "Dodge" size: {960, 720} clear: #14213d
    camera : Camera3d { position: {0, 2, 11} }
    hud : Root { background: #00000000 padding: 20 Heading { value: bind label color: #ffffff } }
}
sun : Spatial { DirectionalLight: {ambient: 0.5} rotation: {-50deg, 30deg, 0} }
ground : Cube { position: {0, -2, 0} scale: {12, 0.4, 3} color: #3d5a80 }

on enter Game.Playing {
    for id: entity, RoundPiece { despawn id; }
    score = 0;
    spawn Sphere { RoundPiece Player Mover: {7} position: {0, -1.3, 0} color: #98f5e1 };
}

system Quit { if key_pressed(Key.Escape) { stop; } }
system Retry when Game.Over { if key_pressed(Key.Space) { transition Game.Playing; } }

system Move for (t: Transform3d, m: Mover, Player) when Game.Playing {
    mut dir: f32 = 0;
    if key_down(Key.Left) { dir -= 1; }
    if key_down(Key.Right) { dir += 1; }
    t.position.x = clamp(t.position.x + dir * m.speed * time.dt, -5.5, 5.5);
}

system DropRocks every 500ms when Game.Playing {
    let n = (time.elapsed.seconds() * 2) as u32;
    spawn Rock(x: rand01(n) * 11 - 5.5, speed: 4 + rand01(n + 1000) * 3) {};
}

system FallDown for (id: entity, t: Transform3d, f: Fall) when Game.Playing after Move {
    t.position.y -= f.speed * time.dt;
    if t.position.y < -1.3 { score += 1; despawn id; }
}

system Hit for (rock: Transform3d, Fall) when Game.Playing after FallDown {
    for &p: Transform3d, Player {
        if distance(p.position, rock.position) < 0.85 { transition Game.Over; }
    }
}
```

## Syntax traps

- `let` is constant, `mut` is variable. There is no `let mut`.
- Untyped literals are `i32`/`f64` and nothing converts implicitly: `mut t: f32 = 0;`, `x as f32`, `Foes.count > 0u32`.
- Scene entries have no commas; record initializers do. Relation pairs come before properties.
- System clauses keep this order: `system Name in Phase for (...) every D when Cond after X before Y`.
- `for id: entity, &a: Comp, &mut b: Other, Tag, !Excluded { ... }` queries inline. `if let v = e[Comp] { ... }` reads one entity.
- Children of an entity: `for id: entity, l: Line, (ChildOf, = home) where l.open { ... }`. It visits only the pairs of `home`; `where` alone visits every row. Never write `if place != home { continue; }`.
- Searches: `if let id, &mut q = first Tills where q.open by distance(q.at, here) { ... }`, `any Q where ...`, `count for t: Tower, (ChildOf, = home)`. Never keep a `mut best`.
- Optional access: `if let q = e[Till] && q.open { ... }`, `let q = e[Till] else { return; };`, `e.has(Tag)`, `e[Till].lane ?? 0`.
- `time.dt` is the `f32` step of this system. `Look {..base, hem: 3}` keeps the other fields. A loop index beside a float converts (`i * 0.5`), but `i / 8` divides integers. `PI` and `TAU` exist.
- What an entity is doing is a `machine Trip { Home, Waiting(till: entity), Eating(table: entity) }`, never an enum beside `since`, `until` and handles that mean something in one stage only. `transition id -> Trip.Waiting {till};`, `match trip { Waiting(w) => ... }`, `if let w = id[Trip.Waiting]`, `trip.age`, `on exit Trip.Eating(id, e) { free the table }`, `after 12s in Trip.Eating(id, e) { ... }`. The change comes at the end of the system.
- An effect that ends: `id.add(Slowed, {0.5}) for 2200ms when Game.Playing;`, `id.left(Slowed)`. No countdown field.
- Lists: `when changed cords` and `when changed cords.count` watch a global `Buffer`, and a `derive` can read it. Never keep an edit counter beside it. `list.sort_by(-score)`, `open.push_min(Step {cost, cell}, cost)`, `open.pop_min(cost)`.
- A motion that repeats: `track Lift(cycle: 50s) -> f32 { 1s: 0, 4.8s: 5.2 ease Smooth, 12.4s: 5.2 }`, then `Lift(t)`. Never add and subtract `smoothstep`s.
- One function for several settings: pass `place Design.gap` to a parameter `s: place f32`, use `s.value`. No enum with a getter and a setter.
- In a library, write `private` before everything that other files must not use.
- UI: `shown: bind cond` hides a node and frees its place.
- Value writes are immediate. `spawn`, `despawn`, `add`, `remove`, `transition` and `emit` apply when the system ends.
- `despawn id;` detaches children. Use `despawn_tree(id);` from `use ui;` for a subtree.
- All names share one namespace with the engine and UI (`Text`, `Color`, `Row`...).
- Integer underflow, zero-length `normalize` and division by zero halt the program: write `x -= min(x, d)`.
- No `tan`, no trailing `f` on floats. Angles accept `30deg`.

## Already provided

| Need | Use |
| --- | --- |
| Rigid bodies, sensors, player body, stairs, building colliders | `use physique;`: `PhysicsBox`, `PhysicsBall`, `RigidBody`, `Character(at:)`, `Solid(size:)` |
| Named actions, several keys for one, rebinding | `use input;`: `const JUMP = Action {Key.Space, Key.Enter};`, `pressed(JUMP)`, `axis(ARROWS_OR_WASD)` |
| Ready models, arenas, runner road, shake, sparks, sounds, HUD of a small game | `use arcade;` ([README](../../../scenes/libs/arcade/README.md)) |
| Mouse look and WASD | `use first_person;`: `FirstPerson`, `walk_input()` |
| A field that follows another (door, lamp, label, collider) | `Visible: {bind Door.open}` reads the entity or its closest ancestor. No show/hide system |
| "Press E" focus, arrow above usable objects, raycasts | `use interaction;` (`Interactable`, `UsePin`), `use picking;` |
| Walkers indoors and in streets, crossings, crowds | `use navigation;` (`NavArea`, `NavPath`, `NavGate`, `Navigator`) |
| Snow, rain, dust, mist | `ParticleVolume`, `ParticleShelter`, `Fog` ([engine.md](references/engine.md), Weather) |
| People | `use characters;` (`Figure`, `Stride`), or `Avatar` + `Animator` for mz2 models |
| Rock, snow, bark, lava, metal: any look | `surface Name(fields) { return Material {...}; }` ([engine.md](references/engine.md), Surfaces) |
| Any shape beyond the primitives | `mesh Name { Lathe {...} Sweep {...} }`, seen with `recs mesh game.ecs Name -o /tmp/m.png` |
| Show or hide a branch, 3D lettering, camera-facing marker | `Visible`, `Text3d`, `Billboard` |
| Recoil, pop, flash, UI pulse | `tween(e[C].f, to: ..., over: ...)`, or `animation` + `play(e, Clip)` |
| Smoke, wake, ribbon, glow | `ParticleEmitter`, `Trail`, `Bloom` (up to 16) |
| HUD values, live lists, tables | `derive`, `bind expr`, `for id, c in Q order by c.name` in `Column`/`VirtualList`/`Table` |
| Collision between two types | `on Event(hit, a: CompA, b: CompB)` and `Event.subscribed` |
| Gates, pistons, linked lights | `Signal` + `DrivenBy` relation (see scenes.md) |

Library modules live in `scenes/libs/` and resolve through the nearest `recs.toml`.

## Rules

0. What moves is an entity. What does not move alone is a part of a `mesh`: an object of 30 primitives becomes one instance (see meshes.md).
1. One behavior is one component and one system. Never write a system per object. Prefabs compose behaviors.
2. Put ECS logic in systems, handlers and derives. Keep `fn` for pure math or logic shared by several callers.
3. Per-entity state lives on the entity. Globals hold unique facts such as the score.
4. Simulate in components, then sync `Transform3d` and `Color` in one system with `when changed`.
5. Build static scenes at compile time with prefabs, `for` and `const`. `spawn` is for runtime entities, tagged with an owner for cleanup.
6. Filter every query with the tightest component or tag, above all when it writes `Transform3d`.
7. Input, camera and presentation run in `Update`. Physics runs in a fixed-step `phase`. AI and spawning use `every 100ms` or more. Latch `key_pressed` in `Update` before a fixed step reads it.
8. In hot loops join with `x: Comp of Rel`, not `e[X]`. Guard work done only for handlers with `Event.subscribed`.
9. Tags are for stable membership. Flags that flip often are `bool` or `enum` fields.
10. Order every producer and consumer with `after` or `before`.
11. Seed randomness explicitly: `rand01(seed)`, `hash(seed * K + i)`.
12. Budgets per view: 256 local lights, shadows from 1 `DirectionalLight` and 2 `SpotLight`s, 4 volumetric beams.
13. Stacked entities touch without interpenetrating, and the top one overhangs or sits inside by at least 1 cm on all four sides. Overlays stand 5 mm proud. Otherwise faces flicker.
14. A part differs in lightness from what it rests on. Every interior has a `PointLight`.
