---
name: recs-game-dev
description: Write, extend, debug or optimize games and interactive scenes in the RECS .ecs language (ECS data, systems, events, states, relations, prefabs, scenes, 3D engine, particles, trails, animations, tweens, input, retained UI). Use for any .ecs gameplay, scene or HUD work.
---

# RECS game development

## 0. Mandatory rules

Follow every rule. Before finishing, re-read this list and fix each violation.

**Architecture**
1. One behavior is one component plus one system over every entity that has it. Never write a system per object, per named entity or per prefab. Objects are data: a prefab composes behavior components (S4).
2. Per-entity state lives on the entity. Globals hold only unique facts such as score, settings or selection.
3. Keep simulation data (`Body`, `Health`) apart from presentation (`Transform3d`, `Color`). One sync system copies simulation to presentation (P2).
4. Declare everything known at compile time in the scene with prefabs and scene loops. Use `spawn` only for runtime content, and give it an owner tag or relation so it can be cleaned up (P1).
5. Never copy-paste a subtree. Factor it into a prefab with parameters, `const` parameters for shape, `expose` for its API, and material prefabs for looks (S1–S3).

**Performance**
6. Every loop selects the fewest rows it needs. Filter it with a tag or behavior component. Write `Transform3d` only through queries filtered that way: the compiler bakes the scene parts it can prove are never written.
7. Give each system a cadence. Input and presentation run in `Update`, physics in a fixed-step phase, and AI, pathing, spawning and slow logic with `every 100ms` or more. Sparse work uses `changed`, `when changed` or events. HUD text uses `bind` or `derive`, never a per-frame system.
8. No O(n²) scans beyond about 200 rows: use a grid (P6) or relations. When a relation exists, join with `X of Rel` instead of `e[X]` lookups in hot loops.
9. A flag that changes often is an enum or bool field. Adding or removing a tag moves the entity between tables, so keep tags for stable membership.
10. Use events for discrete occurrences (hit, death, pickup), never for continuous per-frame data.
11. Compute anything derivable at compile time with `const fn` and `[for ...]` tables. Build world-derived caches in `Startup`.
12. Render budgets per view: 256 local lights (8 per 32×32 px tile), shadows from one sun and two spots, 4 volumetric beams. Prefer `Bloom` on small meshes over extra lights.

**Correctness**
13. Order every producer and consumer pair with `after` or `before`. Unordered systems run in any order.
14. Guard unsigned subtraction (`x -= min(x, d)`), zero-length `normalize` and division by zero. Integer faults stop the program.
15. Seed randomness explicitly: `hash(counter * K + salt)` or `rand01(...)`.

**Workflow**: before coding, write a short plan:
- components and tags with their units;
- relations;
- for each system: phase or cadence, query, writes and ordering, with an estimated row count per tick.

After every edit run `recs check game.ecs`, or `target/release/recs` if `recs` is not on PATH. Then run `recs run game.ecs --ticks 300 --tick-period 16ms`: it is headless, with a virtual clock and neutral input, so print results from a `Shutdown` system. `recs run game.ecs` opens the window and `recs build game.ecs -o game` produces the binary.

## 1. Language

```ecs
use engine;                     // or `use ui;` (UI + engine). `use rules;` loads sibling rules.ecs. One shared scope.
struct Health(value: u32 = 100, max: u32 = 100)  // component or plain record. Fields without a default are required.
tag Player()                                     // zero-size marker for query membership
enum Mode { Idle, Chase, Flee }                  // 1 byte. Mode.Chase, `as` to and from integers
event Hit(target: entity, amount: u32)           // `target: entity` enables per-entity handlers
relation Owns()                                  // pairs (Owns, item). Fields make pair data
relation Parent() exclusive acyclic              // exclusive = one target, acyclic = no cycles
state Game { Title, Playing, Paused, Over }      // global state machine, starts in the first variant
const SPEED: f32 = 6;                            // compile time. `mut score: u32 = 0;` is a global
const TABLE: [f32; Mode] = [0, 4, 7];            // array indexed by enum, no bounds check
const RING: [Vec3; 8] = [for i in 0..8 { ring(i) }];  // computed by `const fn ring(i: u32) -> Vec3`
mut grid: [[u8; 16]; 16] = [[0; 16]; 16];        // inline fixed arrays of plain data (no strings)
```

- Types: `bool i8..i64 u8..u64 f32 f64 string duration entity`, enums, `[T; N]`, `[T; Enum]`, structs. Literals: `0u32`, `1.5`, `16ms`, `2s`, `30deg` (radians `f32`), `#ff8040` (Color), `#00000080` (UI paint with alpha).
- An untyped literal is `i32` or `f64`. Annotate locals: `mut t: f32 = 0;`. Numeric types never convert implicitly. Use `x as f32`, which is range-checked. `wave * 31 + i` needs every operand `u32`. Compare counts with `0u32`.
- `let` is immutable and `mut` is mutable. `if c { a } else { b }` and `match m { A | B => x, _ => y }` are expressions. Statements: `if / else if`, `match` (arms `A => stmt,` or `A => { ... }`), `while`, query `for`, `break`, `continue`, and `return` (functions only, not handlers). Body code has no `for i in 0..n`, so use `while`.
- Functions: `fn f(v: T, r: &T, w: &mut T) -> R`, `const fn` (usable in constants), `inline fn`. Overloads are chosen by parameter type. `inline const operator + (a: V, b: V) -> V { ... }` defines struct operators and enables `+=`.
- Strings: `"Score: {score}"`. A duration prints in ns, so use `{d.seconds()}`. Floats print in full precision, so round with `(x * 10) as i32`. Entities and arrays cannot be interpolated. `copy(s)` duplicates a borrowed string or record.
- Built-ins: `min max abs clamp sqrt sin cos atan2 floor fract hash(u32)->u32 rand01(u32)->f32 copy print println`. There is no `tan`, so use `sin(a) / cos(a)`.
- One global namespace covers systems, events, components, entities and derives, including engine and UI names (`Click`, `Activate`, `Window`, `View`, `Color`, ...). Reserved words include `enter exit on phase state derive changed every when before after in as emit transition spawn despawn stop`.
- Initializers and `const` cannot read the world, time or mutable globals.

## 2. Scenes and prefabs

Syntax:
- Entries are adjacent with no commas. A record initializer uses commas, either positional `{1, 2}` or named `{color: #fff, intensity: 2}`, never mixed.
- Write relation pairs before scalar properties: `{ (ChildOf, e) scale: 0.3 }`. In `scale: 0.3 (ChildOf, e)` the pair is parsed as a call.
- Nesting creates `ChildOf` and makes transforms parent-relative. `name : Prefab(args) { overrides }` names an instance. `_` or a bare prefab name makes an anonymous one. `a.b.c` is a static path, and a static handle is a constant.
- Scene `for i in 0..N`, `for x in [-1, 1]`, `for v in CONST_ARRAY` and `if const_cond { ... }` run at compile time. They contain entities only, not properties.
- `with Tag, Comp: {...} { ... }` gives defaults to the direct entries.
- In a prefab, `self` is the instance root, so pass it to children as a driver. Per-entity `on Event(e) { ... }` handlers live in the prefab and run when `e.target == self`.
- Despawning a parent detaches its children instead of despawning them.

### S1. Materials and geometry helpers

```ecs
prefab Stone : Cube { color: #9a948a }
prefab Wood : Cube { color: #7e4c2c }
prefab Glass : Cube { color: #9fd8ff NoShadowCast }
prefab Box(from: Vec3, to: Vec3) : Cube {        // corners instead of center + size, so parts share exact faces
    position: (from + to) * 0.5
    scale: to - from
}
```

### S2. Parametric composites: repetition, mirror and radial

```ecs
prefab Tower(const floors: u32, roof: Color = #a03020) : Spatial {
    for f in 0..floors {                                       // const parameter drives the shape
        Stone { position: {0, f as f32 * 3 + 1.5, 0} scale: {4, 3, 4} }
        for side in [-1, 1] { Glass { position: {side * 2.01, f as f32 * 3 + 1.8, 0} scale: {0.05, 1.2, 1} } }  // mirror
    }
    Cone { position: {0, floors as f32 * 3 + 1, 0} scale: {5, 2, 5} color: roof }
}
prefab Wheel(const spokes: u32) : Spatial {
    Spin: {{0, 0, 1}, 30deg}                                   // behavior data. The S4 kit animates it
    Torus { rotation: {90deg, 0, 0} scale: 6 color: #dddddd }
    for i in 0..spokes {                                       // radial: a rotated pivot per copy
        Spatial { rotation: {0, 0, i as f32 * 360deg / spokes as f32}
            Wood { position: {0, 1.5, 0} scale: {0.1, 3, 0.1} } }
    }
}
```

### S3. Assembling a level

```ecs
town : Spatial {
    for x in 0..20 { for z in 0..20 {                          // regular grids compile to compact templates
        Stone { position: {x as f32 * 6 - 60, 0.05, z as f32 * 6 - 60} scale: {5.8, 0.1, 5.8} }
    } }
    keep : Tower(floors: 4) { position: {10, 0, 0} }
    hut : Tower(floors: 1, roof: #305080) { position: {-10, 0, 4} }
    wheel : Wheel(spokes: 8) { position: {0, 7, -15} }
    gate : Gate { position: {0, 0, 20} }
}
```

Split a large game into modules: `main.ecs` (window, camera, states, `use` lines), `kit.ecs` (generic behaviors), one file per feature (`combat.ecs`, `ai.ecs`, `hud.ecs`, `level.ecs`).

### S4. Behavior kit: generic components, one system each, drivers via relation

```ecs
struct Spin(axis: Vec3, rate: f32, angle: f32 = 0)
struct Signal(value: f32 = 0)                    // a driver publishes a value
struct Slide(by: Vec3, base: Vec3 = Vec3 {})     // a part maps it to an offset from its authored pose
relation DrivenBy() exclusive

prefab Gate : Spatial {
    Signal
    for side in [-1, 1] { Box(from: Vec3 {side * 3 - 0.3, 0, -0.3}, to: Vec3 {side * 3 + 0.3, 4, 0.3}) {} }
    door : Wood { (DrivenBy, self) position: {0, 2, 0} scale: {5.4, 4, 0.2} Slide: {{0, 4, 0}} }
}
system CapturePoses in Startup { for p: Transform3d, &mut s: Slide { s.base = p.position; } }
system SpinParts {
    let dt = time.delta.seconds() as f32;
    for &mut t: Transform3d, &mut s: Spin { s.angle = wrap_angle(s.angle + s.rate * dt); t.rotation = axis_angle(s.axis, s.angle); }
}
system OpenGates { for &mut s: Signal { s.value = 0.5 + 0.5 * sin(time.elapsed.seconds() as f32); } }
system SlideParts after OpenGates {
    for &mut t: Transform3d, s: Slide, sig: Signal of DrivenBy { t.position = s.base + s.by * smoothstep(0, 1, sig.value); }
}
```

To move a whole assembly, animate its root `Spatial` and leave the children alone: one write moves the subtree. Writing an unchanged value costs nothing downstream.

## 3. Queries and access

```ecs
query Movers(id: entity, pos: Transform3d, vel: Velocity, !Frozen, hp: ?Health)
query Members(id: entity, (Member, = team))       // fixed static target
query Targets(src: entity, w: (Aim, as dst))      // pair data and bound target, one row per pair
query Owned(id: entity, inv: Inventory of Owner)  // component of the pair TARGET. Rows without one are skipped
query Loners(id: entity, !(Member, _))            // `_` = any target
query Dirty(id: entity, pos: changed Transform3d) // rows changed since this consumer last looked
```

- Loops: `for id, &mut pos, &vel, hp in Movers { ... }`. `&` reads, `&mut` writes, and no marker infers the access. A local query is `for id: entity, &mut v: Velocity, Player { ... }`. The index form is `for i, id in Movers`.
- `X of Rel` is allowed in loops only, not in `system ... for (...)` or `derive ... for`.
- `Q.count` (`u32`) and `Q.nth(i)` require a named query without `changed`, pair or `of` terms. A random pick is `Q.nth(hash(seed) % Q.count)` after a `count > 0u32` guard.
- Point access fails silently on a dead entity or a missing component: `if let h = e[Health] { ... } else { ... }`, `if let &mut p, &v = e[Transform3d, Velocity] { ... }`, `if let d = src[(Aim, dst)] { d.weight = 2; }`.
- A `changed` cursor is kept per system, and its first pass sees every row. Writing an equal value is not a change.
- Traversal order is unspecified. Break ties on stable keys when order matters.

## 4. Mutation and publication

```ecs
let e = spawn Mob(kind: Kind.Grunt) { (Owner, player) position: {1, 0, 2} hp: 20 Lifetime: {3s} };
let fx = spawn Sphere { (ChildOf, e) scale: 0.3 color: #ffffff };
spawn { Pos: {0, 0} Marker };
e.add(Stunned); e.add(Slow, {factor: 0.5}); e.remove(Velocity);
e.add((Aim, player), {weight: 2}); e.remove((Aim, player));
despawn e;
```

- Value writes are immediate.
- `spawn`, `add`, `remove`, `despawn`, `transition` and `emit` apply at publication, at the end of the current system or event batch. Within the same body a spawned entity is not yet readable and a despawned row still appears. Split into two ordered systems when the next step needs the result.
- `spawn` returns the handle immediately for commands, pairs and globals. A stale handle never aliases a new entity. `add` replaces an existing component.

## 5. Schedule, time and state

```ecs
system Name in Phase for (row bindings) every 100ms when Cond after X before Y { ... }   // this clause order only
phase Physics every 8ms after Update             // fixed step. Member systems inherit it and take no `every`
system Setup in Startup { ... }                  // also `in Shutdown`
```

- `Update` runs once per host tick. `Startup` runs once before the first tick. `stop;` finishes the tick and then runs `Shutdown`.
- `time.delta` is the frame duration. `time.step` is the cadence period, available in periodic code only. `time.elapsed` is the simulation clock. `time.since(S)` is the time since `S` last stepped, and `S` needs its own `every`. Catch-up runs up to 8 steps per frame.
- An input edge (`key_pressed`) is visible in every catch-up step of its host tick. Read one-shot input in `Update` and latch it into data that the fixed step consumes.
- `system S for (v: Velocity, Paddle)` runs per row as one batch.
- `when` takes any bool expression: `Game.Playing && !paused`, `Foes.count > 0u32`, `changed score`, `changed (a, b)`, or `changed v.field` on a row. A reaction cannot write its own sources.
- `transition Game.Over;` applies at publication. Hooks are `on enter Game.Playing as Build after Other { ... }` and `on exit ...`. Initial-state entry hooks run at startup. States never despawn anything: hooks do it. Several machines may coexist. Two different destinations requested for one machine in one wave is a runtime error, so route transitions through one place.
- There is no per-entity state machine. Use an enum field plus `since: duration` (P5).

## 6. Events and derives

```ecs
emit Hit(target, 10);
on Hit(h) as ApplyHit in Physics when Game.Playing after Collide { ... }   // global handler
derive alive = hp_of(player) > 0;                // pure, recomputed when read, notifies only on change
derive Bar for (h: Health) { frac = h.value as f32 / h.max as f32; low = h.value < 20; }  // read-only per-entity projection
system Flash for (id: entity, b: Bar, c: Color) when changed b.low { c = if b.low { #ff0000 } else { #ffffff }; }
```

- A batch runs in emission order. Its commands and new emissions publish after the batch. A handler that emits starts a later batch, with no recursion.
- Prefab handlers run before instance handlers. A per-entity handler sees neither scene loop variables nor scheduling clauses.
- Derives and `bind` may call `if let` readers. They cannot mutate, emit or use `changed` queries.

## 7. Engine (3D)

```ecs
screen : Window {
    title: "Game" size: {1280, 720} clear: #101820
    cam : Camera3d { position: {0, 12, 10} look_at: {0, 0, 0} }   // a direct child is a full-window view
}
sun : DirectionalLight { rotation: {-50deg, 30deg, 0} shadows: true ambient: 0.3 }
```

| Item | Fields (defaults) |
| --- | --- |
| `Spatial` | `Transform3d(position: Vec3, rotation: Quat, scale: Vec3 = 1)` exposed as `position rotation scale`. A rotation triple is Euler `{pitch, yaw, roll}`, and a scalar scale is uniform |
| Meshes (`Mesh3d`, `color`) | `Cube` (side 1), `Sphere` (r .5), `Cylinder` (r .5, h 1 on Y), `Cone` (tip +Y), `Torus`, `TriangularPrism`. Query tags: `BoxMesh SphereMesh CylinderMesh ConeMesh TorusMesh TriangularPrismMesh` |
| `Window` | `title, width, height, clear: Color, close_on_request = true`. Event `WindowCloseRequested(window)` |
| `Camera3d` | `fov_y_degrees 60, near .1, far 1000`. Looks down local −Z, +Y up |
| `DirectionalLight` | `color, intensity 1, priority 0, shadows false, ambient .25, shadow_distance 64`. Shines along −Z |
| `PointLight` / `SpotLight` | `color, intensity 1, range 6, priority 0`. Spot adds `outer_angle_degrees 60, shadows, volumetric 0..1` |
| `Bloom` | `color, intensity 1` (0..16) on a mesh entity gives a glow halo |
| `Water` | XZ sheet sized by X and Z scale: `shallow_color deep_color foam_color wave_height .04 wave_length 2 wave_speed 1 foam_width .08` |
| `ParticleEmitter` | `color lifetime 4 rise .6 drift_x drift_z spread .25 size .16 end_size 1 opacity .45 duty 1` (0 = off) |
| `Trail` | `color lifetime 2 spacing .12 width .1 end_width .7 foam false`. Follows its entity |
| Tags, layers | `NoShadowCast`, `KeepAlive` (runs with no window), `RenderLayers(mask: u64 = 1)` matched against views and lights |
| `(View, cam)` pair on a window | `x y width height` (normalized, top-left), `order`, `layers`, `enabled`. Used for split screens and minimaps |

- Math: `Vec2 Vec3 Quat` with `+ - * /`, `dot cross length normalize distance lerp smoothstep`, `q * v`, `q * r`, `conj axis_angle(axis, rad) rotation_y rotation_euler(p, y, r) look_at(eye, target, up) look_along(fwd, up) heading(Vec2) from_xz(v2, y) to_xz(v3) sin_cos(a).s/.c wrap_angle time_fraction(period_s)`. The renderer rejects NaN and zero-length rotations.
- Input functions:
  - `key_down`, `key_pressed` and `key_released` take `(Key.X)`, or `(window, Key.X)` for a specific window.
  - `mouse_down`, `mouse_pressed` and `mouse_released` take `(window, MouseButton.Left|Middle|Right)`.
- `Key` has only `A D S W N Space Escape Up Down Left Right LeftShift RightShift LeftCtrl RightCtrl`. Any other key is an SDL3 scancode passed as a `u16`:

  | Keys | Scancodes |
  | --- | --- |
  | A–Z | 4–29 |
  | 1–9, 0 | 30–39 |
  | Enter | 40 |
  | Backspace | 42 |
  | Tab | 43 |
  | F1–F12 | 58–69 |

- Window state: `window_input(w)` returns `focused x y dx dy` in logical px. `window_size(w)` returns `width height pixel_width pixel_height`.
- Not provided: audio, textures, custom meshes, physics, raycasts, world-pose reads (`Transform3d` is local, so keep gameplay bodies at the root) and dynamic lists. Build them from ECS data (P6, P7).

### Particles and trails (`use engine;`)

Use one `ParticleEmitter` per source. The GPU generates soft camera-facing puffs from the current world position, entity seed and scene clock. Moving the source moves the entire plume. Use `Trail` on a moving entity or child to leave a path behind it.

- `lifetime` is a positive number of seconds (`f32`). `rise`, `drift_x` and `drift_z` are speeds along world Y, X and Z. Rotation does not steer the plume. Absolute world Y scale multiplies travel, lateral `spread` and particle sizes.
- Keep `spread`, `size` and `end_size` nonnegative. Grow the diameter for smoke and shrink it for flames.
- Keep `opacity` and `duty` in 0..1. Animate opacity for a predictable fade. Duty controls intermittent emission, with 1 continuous and 0 immediately hidden. Avoid overshooting curves on bounded fields.

Layer a short flame under slower smoke. Attach a trail to a projectile driven by your movement system.

```ecs
use engine;

prefab Campfire : Spatial {
    ParticleEmitter { color: #ff8529 lifetime: 0.55 rise: 1.8 spread: 0.14 size: 0.52 end_size: 0.04 opacity: 0.9 }
    ParticleEmitter { position: {0,0.65,0} color: #81848a lifetime: 3 rise: 0.85 drift_x: 0.4
                      spread: 0.36 size: 0.18 end_size: 1.3 opacity: 0.32 }
}
prefab Comet : Sphere {
    color: #ffda84
    Trail { color: #ffa742 lifetime: 0.45 spacing: 0.06 width: 0.22 end_width: 0.01 }
}
```

For an explosion puff, send `emit Impact(spark);` from the hit handler. This clip approximates a burst by revealing and expanding a continuous plume. Replaying resets the opacity and size without restarting the GPU clock. Use `Spatial` as the prefab base and attach the emitter component to it.

```ecs
use engine;

event Impact(target: entity)
animation Burst {
    parallel {
        keyframes ParticleEmitter.opacity { 0ms: 1, 80ms: 0.85, 420ms: 0 ease EaseOut }
        keyframes ParticleEmitter.size { 0ms: 0.1, 320ms: 1.4 ease EaseOut }
    }
}
prefab ImpactPuff : Spatial {
    ParticleEmitter: {color: #ff9a42, lifetime: 0.48, rise: 0.6, spread: 0.55, opacity: 0}
    on Impact { play(self, Burst); }
}
spark : ImpactPuff {}
```

- Reuse one source for repeated hits at one location. Use separate sources for overlapping hits at different positions. Zero opacity skips drawing. The ECS still visits each emitter, so keep pools bounded.
- The renderer culls by layers, view and projected size, then batches visible sources by detail level. Limit large overlapping translucent effects. See `scenes/port-soleil/wind.ecs` for wind-driven chimneys and `scenes/port-soleil/canal.ecs` for a foam wake.

### Field animation and tweens (`use engine;` or `use ui;`)

Schedule finite visual transitions on an event or a state change. Each new request replaces overlapping tracks on the same entity immediately, even during a delay. Issuing the same request every frame restarts it. Keep continuous drivers such as physics or traffic reservations in their simulation systems.

```ecs
struct Highlight(amount: f32 = 0)
badge : Cube { Highlight }
animation Reward {
    parallel {
        tween Transform3d.position.y to 1 over 180ms ease EaseOut ping_pong
        sequence {
            wait 40ms
            tween Highlight.amount to 1 over 80ms repeat 2 ping_pong
        }
        keyframes Transform3d.scale {
            0ms: Vec3 {1, 1, 1},
            120ms: Vec3 {1.2, 1.2, 1.2} ease cubic(0.1, 0.9),
            360ms: Vec3 {1, 1, 1} ease EaseInOut
        }
    }
}
system ShowReward in Startup {
    play(badge, Reward);
    tween(badge[Color], to: #ff8040, over: 180ms, delay: 40ms, ease: EaseOut, repeat: 2, ping_pong: true);
}
```

- Target a whole component or a nested field. Direct calls require `to:` and `over:`. They accept duration expressions. Clip times are literals. Steps run in order, parallel branches join after the longest finishes, and key times increase from the start of their block. An ease on a key shapes the interval leading to it.
- Curves are `Linear` (default), `EaseIn`, `EaseOut`, `EaseInOut`, `Bounce`, `Elastic` (overshoots), `Step`, and `cubic(a, b)` with scalar control values 0, a, b, 1. Repeat counts total cycles per segment. Ping-pong adds a full return leg to each cycle.
- Destinations are evaluated on request. Start values are captured on activation. Sibling fields run independently. Within a clip, keep intervals on one field disjoint and avoid combining a field with its parent. Sampling runs after Update before rendering and UI collection. Removing the component or entity cancels playback.
- Numbers and vectors interpolate directly, unit quaternions take the shortest arc, colors blend in linear light and UI lengths interpolate within matching units. Other records, arrays, enums and strings switch at completion. For a custom type use one `const fn mix(a: T, b: T, t: f32) -> T` per path via `using: mix` or `using mix` in a clip.
- For UI use e.g. `tween(panel[UiSize].width, to: 200, over: 150ms);` or animate `UiForeground.color` with RGBA literals. Animate the source of a bound property. Computed snapshots are read-only.
- When migrating existing motion, replace the timer, blend accumulator and per-frame writer together. Trigger once on an activity change. A new tween captures the current pose, so an interrupted gesture can reverse without a reset. Use a shared clip when several actors perform the same gesture.
- For characters, animate pose weights such as `Gesture.sit` or `Gesture.reach` and let the skeleton combine them with distance-driven strides. Keep shared simulation clocks for contact with moving objects. See `WalkCity` in `scenes/port-soleil/pedestrians.ecs` and `Serve` in `pedestrian_motion.ecs`.
- For construction and recoil place the prefab origin at the base and animate only `Transform3d.scale.y` (see `scenes/tower-defense/towers.ecs`). For a one-off UI flash, call `play` on the named widget from the event handler. In the editor, complete after `].`, `ease:` or the comma in `play(entity, …)`.

## 8. Retained UI (`use ui;`)

```ecs
screen : Window { cam : Camera3d { position: {0, 5, 8} look_at: {0, 0, 0} }
    hud : Root { background: #00000000 padding: 16 gap: 8           // transparent HUD over the 3D view
        Row { gap: 12 align: Center justify: SpaceBetween
            Text { value: bind "Score {score}" size: 22 weight: 700 color: #ffffff }
            Badge { label: bind "Wave {wave}" tone: Warning }
            Progress { value: bind hp_frac() max: 1 width: 200 }
        }
        Panel { position: Absolute top: 30% left: 35% width: 30%
            visibility: bind if Game.Title || Game.Over { UiVisibility.Visible } else { UiVisibility.Collapsed }
            Heading { value: bind if Game.Over { "Game over" } else { "My Game" } }
            Button { label: "Play" variant: Primary on Activate { transition Game.Playing; } }
        }
    }
}
```

**Widgets**
- Containers: `Root` (a direct child of a Window), `Node Row Column Stack Panel Scroll VirtualList Table SplitPane Tabs/Tab TreeView/TreeItem`.
- Leaves: `Text`, `Heading(level: Title|Section)`, `Image(source, fit)`, `Icon(name)`, `Badge(label, tone)`, `Progress(value, max)`, `Separator`.
- Controls:
  - `Button(label, variant: Secondary|Primary|Quiet|Danger, density: Compact)` and `IconButton(icon, accessible_name)`;
  - `Checkbox` and `Switch(label, checked)`, `Slider(value, min, max, step)`, `TextInput(value)`, `Select` with `Option(key: u32, label)`;
  - `Field(label, description, error)`, `Modal(title, open, actions {...})`, `Menu` with `MenuItem`, and `Tooltip(value)`.

**Properties**
- Layout: `width height min_* max_* aspect_ratio` (px, `50%` or `Auto`), `padding margin` (1, 2 or 4 values), `gap`, `direction wrap justify align align_self grow shrink basis`, `position: Absolute top right bottom left z_index`, `visibility: Visible|Hidden|Collapsed`, `opacity overflow`.
- Paint: `background color border: {widths, paint} radius shadow`.
- Text: `size weight family line_height max_lines ellipsis text_align tone: Muted`.
- Theme: `theme: UiLight|UiDark`.

**Binding and events**
- `bind expr` keeps a property in sync with pure data.
- Controls are controlled: commit each request in a handler. `on ToggleRequested(a) { flag = a.checked; }`, `on SliderRequested(a)`, `on EditRequested(a) { name = copy(a.value); }`, `on OptionRequested(a)`, `on TabRequested(a)`, `on DismissRequested`, `on SelectionRequested(a)`.
- Pointer and action events: `on Activate`, `on Click(c)`, `on HoverEnter`, `on HoverLeave`, `on Dropped(d)`.

**Lists, widgets and focus**
- Write live lists as query loops inside a container (P10). Use `VirtualList` or `Table` with a fixed `row_height` for large sets, and `key (id, target)` for relation rows.
- Custom widgets use slots: `prefab Card : Column { Heading {...} Column { slot children } Row { slot actions } }`, used as `Card { Text {...} actions { Button {...} } }`.
- A focused button activates on Space or Enter, so gate gameplay with `when Game.Playing`.

## 9. Gameplay patterns

### P1. States, restart and owned cleanup

```ecs
tag RoundPiece()
state Game { Ready, Playing, Over }
prefab Level : Spatial { with RoundPiece { /* paddle, ball, bricks ... */ } }
on enter Game.Ready {
    for id: entity, RoundPiece { despawn id; }
    spawn Level {};
}
system Launch when Game.Ready { if key_pressed(Key.Space) { transition Game.Playing; } }
system Retry when Game.Over after Launch { if key_pressed(Key.Space) { transition Game.Ready; } }
system Quit { if key_pressed(Key.Escape) { stop; } }
```

### P2. Intent → shared movement → render sync

Player input and AI both write `Intent`. Shared systems consume it.

```ecs
struct Intent(dir: Vec2 = Vec2 {})
struct Body(pos: Vec2 = Vec2 {}, vel: Vec2 = Vec2 {}, speed: f32 = 5)
phase Sim every 16ms after Update

system ReadKeys for (i: Intent, Player) {
    let x = (if key_down(Key.D) { 1.0 } else { 0.0 }) - (if key_down(Key.A) { 1.0 } else { 0.0 });
    let z = (if key_down(Key.S) { 1.0 } else { 0.0 }) - (if key_down(Key.W) { 1.0 } else { 0.0 });
    let d = Vec2 {x as f32, z as f32};
    i.dir = if dot(d, d) > 0 { normalize(d) } else { Vec2 {} };
}
system Steer in Sim for (b: Body, i: Intent) { b.vel = i.dir * b.speed; }
system Integrate in Sim for (b: Body) after Steer { b.pos += b.vel * (time.step.seconds() as f32); }
system Sync in Sim for (b: Body, t: Transform3d) when changed b after Integrate {
    t.position = from_xz(b.pos, t.position.y);
    if dot(b.vel, b.vel) > 0.01 { t.rotation = rotation_y(heading(b.vel)); }
}
```

### P3. Spawning, lifetime and cooldown

```ecs
struct Lifetime(left: duration)
struct Weapon(cooldown: duration = 250ms, ready_at: duration = 0ns)
system Fire for (id: entity, w: Weapon, t: Transform3d, Player) when Game.Playing {
    if key_down(Key.Space) && time.elapsed >= w.ready_at {
        w.ready_at = time.elapsed + w.cooldown;
        spawn Sphere { (FiredBy, id) position: t.position scale: 0.2 Body: {to_xz(t.position), Vec2 {0, -20}, 20} Lifetime: {1500ms} Trail: {} };
    }
}
system Expire in Sim for (id: entity, l: Lifetime) {
    if l.left <= time.step { despawn id; } else { l.left -= time.step; }
}
```

### P4. Damage through entity events

```ecs
event Damage(target: entity, amount: u32, source: entity)
event Died(target: entity)
prefab Destructible : Cube {
    Health: {}
    on Damage(d) {
        if let h = self[Health] {
            if h.value > 0 {                            // it may have died earlier in this batch
                h.value -= min(h.value, d.amount);
                if h.value == 0 { emit Died(self); }
            }
        }
    }
}
on Died(d) as Reward { score += 10; despawn d.target; }
```

### P5. Per-entity AI modes on a slow cadence

```ecs
enum Mode { Idle, Chase, Flee }
struct Brain(mode: Mode = Mode.Idle, since: duration = 0ns, sight: f32 = 8)
fn switch_mode(b: &mut Brain, m: Mode) { if b.mode != m { b.mode = m; b.since = time.elapsed; } }
system Think for (b: Brain, body: Body, i: Intent, h: Health) every 200ms when Game.Playing {
    if let &me = hero[Body] {
        let to = me.pos - body.pos;
        let near = length(to) < b.sight;
        match b.mode {
            Idle => { if near { switch_mode(&mut b, Mode.Chase); } }
            Chase => {
                if h.value < 10 { switch_mode(&mut b, Mode.Flee); }
                else if !near && time.elapsed - b.since > 2s { switch_mode(&mut b, Mode.Idle); }
            }
            Flee => { if time.elapsed - b.since > 3s { switch_mode(&mut b, Mode.Idle); } }
        }
        let dir = if length(to) > 0.01 { normalize(to) } else { Vec2 {} };
        i.dir = match b.mode { Idle => Vec2 {}, Chase => dir, Flee => -dir };
    }
}
```

### P6. Collisions with a uniform grid

```ecs
inline fn overlap(a: Vec2, ra: f32, b: Vec2, rb: f32) -> bool { let d = b - a; return dot(d, d) < (ra + rb) * (ra + rb); }
nobody {}                                         // sentinel handle
const SLOTS: u32 = 8;
mut bucket: [[entity; 8]; 256] = [[nobody; 8]; 256];   // 16 x 16 cells
mut fill: [u8; 256] = [0; 256];
inline fn cell(p: Vec2) -> u32 {
    return (clamp(floor(p.y / 4 + 8), 0, 15) as u32) * 16 + clamp(floor(p.x / 4 + 8), 0, 15) as u32;
}
system Bucket in Sim after Integrate {
    fill = [0; 256];
    for id: entity, b: Body, Hostile {
        let c = cell(b.pos);
        if fill[c] < SLOTS as u8 { bucket[c][fill[c]] = id; fill[c] += 1; }
    }
}
system CollideShots in Sim after Bucket {
    for shot: entity, s: Body, Lifetime {
        let c = cell(s.pos);                      // scan neighbour cells too when radii exceed a cell
        mut k: u8 = 0;
        while k < fill[c] {
            let other = bucket[c][k];
            k += 1;
            if let &o = other[Body] { if overlap(s.pos, 0.2, o.pos, 0.5) { emit Damage(other, 10, shot); despawn shot; break; } }
        }
    }
}
```

### P7. Mouse picking on the ground plane

```ecs
struct Pick(ok: bool, point: Vec3)
fn pick_ground(window: entity, camera: entity, height: f32) -> Pick {   // camera at the root or under the window
    let input = window_input(window);
    let size = window_size(window);
    if size.width == 0 || size.height == 0 { return Pick {false, Vec3 {}}; }
    if let &pose, &lens = camera[Transform3d, Camera3d] {
        let half = lens.fov_y_degrees * 0.5deg;
        let t = sin(half) / cos(half);
        let x = (2 * input.x / size.width as f32 - 1) * t * size.width as f32 / size.height as f32;
        let y = (1 - 2 * input.y / size.height as f32) * t;
        let dir = pose.rotation * Vec3 {x, y, -1};
        if abs(dir.y) < 0.0001 { return Pick {false, Vec3 {}}; }
        let k = (height - pose.position.y) / dir.y;
        if k > 0 { return Pick {true, pose.position + dir * k}; }
    }
    return Pick {false, Vec3 {}};
}
system Order { if mouse_pressed(screen, MouseButton.Left) { let p = pick_ground(screen, screen.cam, 0); if p.ok { target = to_xz(p.point); } } }
```

### P8. Relations: inventory and targeting

```ecs
relation Carries(count: u32 = 1)
relation Hunts() exclusive
query Hunting(i: Intent, b: Body, prey: Body of Hunts)   // a dead target skips the row
system Equip in Startup { player.add((Carries, potion), {count: 3}); wolf.add((Hunts, player)); }
system UsePotion { if key_pressed(Key.N) { if let c = player[(Carries, potion)] { if c.count > 0 { c.count -= 1; } } } }
system Track {
    for &mut i, &b, &prey in Hunting {
        let to = prey.pos - b.pos;
        i.dir = if dot(to, to) > 0.0001 { normalize(to) } else { Vec2 {} };
    }
}
```

### P9. Data-driven content

```ecs
enum Kind { Grunt, Runner, Tank }
struct Spec(speed: f32, hp: u32, tint: Color)
const SPECS: [Spec; Kind] = [Spec {3, 20, #c04040}, Spec {6, 8, #e0c040}, Spec {1.5, 90, #4060c0}];
prefab Mob(const kind: Kind) : Cube {
    Health: {SPECS[kind].hp, SPECS[kind].hp}
    Body: {Vec2 {}, Vec2 {}, SPECS[kind].speed}
    Intent: {} Brain: {} Hostile
    color: SPECS[kind].tint
    expose Health.value as hp
}
system Wave every 5s when Game.Playing {
    wave += 1;
    mut n: u32 = 0;
    while n < 3 + wave {
        let x = rand01(wave * 977 + n) * 20 - 10;
        if hash(wave * 31 + n) % 4 == 0 { spawn Mob(kind: Kind.Tank) { position: {x, 0, -12} }; }
        else { spawn Mob(kind: Kind.Grunt) { position: {x, 0, -12} }; }
        n += 1;
    }
}
```

### P10. HUD list, settings and minimap

```ecs
query Party(id: entity, n: Name, h: Health, Ally)
Column { for id, n, h in Party order by n.text {            // inside a Root
    Row { gap: 8
        Text { value: bind n.text grow: 1 }
        Progress { value: bind h.value as f32 max: 100 width: 120 }
        Button { label: "Heal" density: Compact
            on Activate { if let r = self[UiRowSource] { if let hp = r.source[Health] { hp.value = hp.max; } } } }
    }
} }
Switch { label: "Pause" checked: bind paused on ToggleRequested(a) { paused = a.checked; } }
Slider { value: bind volume min: 0 max: 100 step: 5 on SliderRequested(a) { volume = a.value; } }

minimap : Camera3d { position: {0, 40, 0} rotation: {-90deg, 0, 0} }
system ShowMap in Startup { screen.add((View, minimap), {x: 0.75, y: 0, width: 0.25, height: 0.25, order: 1}); }
```

### P11. Smooth rendering of a slow simulation

```ecs
struct GridBody(prev: Vec3 = Vec3 {}, cell: Vec3 = Vec3 {})
system Step every 100ms { for b: GridBody { b.prev = b.cell; /* advance b.cell */ } }
system Draw for (b: GridBody, t: Transform3d) after Step {
    let a = min(1.0, time.since(Step).seconds() / 0.1) as f32;
    t.position = lerp(b.prev, b.cell, a);
}
```
