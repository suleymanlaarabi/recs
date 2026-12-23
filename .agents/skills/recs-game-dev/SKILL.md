---
name: recs-game-dev
description: Write, extend, debug or optimize games and interactive scenes in the RECS .ecs language (ECS data, queries, dense query locals, Buffer<T>, systems, events, filtered pair events, states, relations, derives, prefabs, scenes, 3D engine, particles, trails, tweens, animations, physique library, SIMD f32x4/f32x8, bitwise ops, parallel for, retained UI, profiling). Use for any .ecs gameplay, scene, physics or HUD work.
---

# RECS game development

## 0. Don't reinvent the wheel

Check what RECS already provides before writing custom code:

| Need | Use RECS built-in / library | Never hand-roll |
| --- | --- | --- |
| Solid bodies, impulses, sleeping, sensors | `use physique;` (`scenes/libs/physique`: `PhysicsBox`, `PhysicsBall`, `RigidBody`, `Collider`, `sensor`) | Manual AABB solvers or global bucket grids for solid objects |
| Hide or show a branch | `Visible: {false}`, then `v.shown = ...` | Scaling to zero, parking far away |
| 3D lettering, signs | `Text3d { value: "OPEN" size: 0.5 }` | Letters built from cubes |
| Markers that face the camera | `Billboard` | Copying the camera yaw |
| Player body, stairs, moving floors | `Character(at:)` from `physique`, write `c.walk` | Circle-vs-box push-out |
| Colliders of a building or vehicle | `Solid(size:)` child from `physique` | World-space bodies synced by a system |
| Mouse look, WASD | `use first_person;` (`FirstPerson`, `walk_input()`) | Per-scene yaw/pitch code |
| "Press E" focus | `use interaction;` (`Interactable`, `focus`, `on Interact`) | Distance scans per object type |
| Indoor walkers | `use navigation;` (`NavArea`, `Navigator`) | Hard-coded waypoints |
| Detailed characters from mz2, crowds | `Spatial { Avatar: {"hero.rchar"} Animator: {clip: "walk.ranim"} }`; assign `animator.clip` to blend (`scenes/plaza`) | Skeletons, blend timers or per-bone entities |
| Low-poly people | `use characters;` (`Figure`, `Stride`) | Copied rigs |
| Collision / pair dispatch between two types | `on Event(hit, a: CompA, b: CompB)` + compile-time `Event.subscribed` | Full O(n²) scan or manual type-tag `if let` matrix |
| Finite animation, recoil, pop, flash, UI pulse | `animation` + `play(e, Clip)` or `tween(e[C].f, to: ..., over: ...)` | Per-entity timer + `lerp` + writer system |
| Smoke, flame, wake, projectile ribbon | `ParticleEmitter`, `Trail` (`foam: true` couples with `Water`) | Pools of moving spheres/quads |
| Glowing accent without extra lights | `Bloom` on a mesh entity (up to 16) | Extra `PointLight`s per prop |
| Driven assemblies (gates, pistons, lights) | `Signal` + `DrivenBy` relation + `sig: Signal of DrivenBy` | Per-object systems or global handle lists |
| Derived HUD / gameplay values | `derive x = ...`, `derive P for (...)`, `bind expr` | Per-frame system writing `Text` or recomputing caches |
| Edge-triggered work (mode switch, light toggle) | `when changed c.field` or `if next != prev` | Polling and rewriting unchanged poses/colors every tick |
| Delete a prefab subtree | `despawn_tree(id)` (from `use ui;`) | `despawn id;` (which detaches children and leaks them) |
| Live sorted/filtered lists, tables, pickers | `for id, c in Q order by c.name` in `Column`/`VirtualList`/`Table` | Manual UI row pools |
| Growable DOD arrays, SIMD & parallel kernels | `Buffer<T>`, `query Q { local ... }`, `f32x4`/`f32x8`, `parallel for i in a..b` | Fixed-capacity sentinel arrays or scalar single-threaded loops |
| Flickering or overlapping surfaces | `python3 tools/recs-surfaces.py game.ecs` | Judging geometry by eye or from the source |
| Perf / scheduling / storage investigation | `--profile PATH`, `--explain PATH`, `--emit=hir` | Blind micro-tuning |

## 1. Mandatory rules

**Pure ECS architecture**
1. **One behavior = one component + one system** (or `derive` / `on Event`). Never write a system per object, named entity, or prefab. Objects are data: prefabs compose behavior components.
2. **Avoid helper `fn` wrappers for ECS logic.** Put queries, state transitions, spawning, picking, and damage directly in `system`, `on Event`, `derive`, or `on enter`/`on exit`. Reserve `fn` strictly for pure math (`inline const fn`) or logic genuinely shared by 2+ callers.
3. **Per-entity state lives on the entity.** Globals hold only unique facts (score, settings, mode flags, selection).
4. **Separate simulation from presentation.** Simulation components (`Body`, `RigidBody`, `Health`) feed one sync system (`when changed`) that writes `Transform3d`/`Color`.
5. **Compose scenes at compile time.** Use prefabs, `const` shape parameters, `expose` / `expose optional`, scene `for`/`if`, and `with`. Use `spawn` only for runtime entities, tagged with an owner (`RoundPiece` or `(Owner, e)`) for cleanup.

**Performance**
6. **Filter every query** with the tightest behavior component or tag. Write `Transform3d` only through filtered queries so the compiler bakes static scene parts.
7. **Pick the right cadence:** input/camera/presentation in `Update`; physics in a fixed-step `phase`; AI, spawning, and slow logic with `every 100ms`+; sparse reactions via `changed`, `when changed`, or events.
8. **Use relations, not `e[X]` lookups in hot loops:** join with `x: Comp of Rel`.
9. **Check `Event.subscribed`** (compile-time bool) before computing or storing data needed only by event handlers.
10. **Tags are for stable membership** (adding/removing moves table rows). Use an `enum` or `bool` field for flags that flip often.
11. **Compute static data at compile time** with `const fn` and `[for i in 0..N { ... }]`. Setting a mesh axis `scale` to `0` hides it without structural commands.
12. **Render budgets per view:** 256 local lights (8 per 32×32 px tile), shadows from 1 `DirectionalLight` + 2 `SpotLight`s, 4 volumetric spot beams. Changing only `Color`/`Bloom` triggers in-place restyle without rebuilding meshes.

**Correctness**
13. **Order every producer/consumer pair** with `after` or `before`. Unordered systems may run in any order.
14. **Guard integer faults:** `x -= min(x, d)`, zero-length `normalize`, and division by zero halt the program.
15. **Seed randomness explicitly:** `hash(seed * K + i)` or `rand01(seed)`.

**Surfaces (z-fighting)**

Two faces that share a plane, face the same way and overlap flicker as torn triangles. This is the most common defect in generated scenes. A scene change is finished only when `tools/recs-surfaces.py` reports no visible conflict that you introduced.

16. **Stacked parts never share a side.** A worktop, lid, cap or sill on a base must overhang it or sit inside it by at least 1 cm on *all four* sides. Compare `position ± scale/2` on X, Y and Z, not only on the side you look at.
17. **Stacked parts touch, they do not interpenetrate.** Start the top part where the base ends: `top.y - top.h/2 == base.y + base.h/2`. Faces that touch back to back are safe.
18. **Overlays need clearance.** Trim, labels, stripes and toppings stand at least 5 mm proud of their support, and their ends stop at least 1 cm short of its ends. Never give an overlay the same length as its support.
19. **Repeated parts tile without overlap.** Set `scale` equal to the step, or leave a gap. A step of 1.42 with a 1.41 cube is fine, a 1.45 cube is not.
20. **Swap states, do not stack them.** Raw and baked, empty and full: use exclusive `Visible` ranges, or different sizes when both show.

```ecs
// Wrong: both parts are 1.41 wide and overlap on Y, so their ends flicker.
Cube { position: {0,0.54,0} scale: {1.41,1.08,1.23} color: GREEN }
Cube { position: {0,1.08,0} scale: {1.41,0.12,1.34} color: CREAM }
// Right: the top starts at 1.08 and overhangs on every side.
Cube { position: {0,0.54,0} scale: {1.35,1.08,1.23} color: GREEN }
Cube { position: {0,1.14,0} scale: {1.41,0.12,1.34} color: CREAM }
```

**Readable colors**

21. **A part never has the color of what it rests on.** Toppings, buttons, labels and trims differ from their support in lightness, not only in hue. Give repeated pieces two close shades.
22. **Light every interior.** A roof blocks the sun, and `ambient` alone gives every face of an object the same shade. Put a `PointLight` in the visible lamps, then look at the room from the player's height.

**Living scenes**

23. **Nobody appears or vanishes in view.** Characters enter and leave through a door that hides them, and keep a life between two uses: home, errands, waiting, the way back. Never teleport or wrap a visible actor.
24. **Walk where people walk.** Follow pavements and crossings, keep right, yield to cars and to the person in front. See `scenes/pizza/streets.ecs` and `customers.ecs`.

**Workflow**
Before coding, sketch: components/tags (with units), relations, and each system's phase/cadence, query, writes, and ordering.
- Type-check: `recs check game.ecs` (add `--emit=hir` to inspect inferred effects, queries, and loans).
- Headless test: `recs run game.ecs --ticks 300 --tick-period 16ms` (virtual clock, neutral input; log metrics from `Shutdown`).
- Surface check, required after any geometry change: `python3 tools/recs-surfaces.py game.ecs [--ticks N] [--near X,Z]`. Search the printed `position:` and `scale:` in the source and fix the shared prefab. For parts unlocked during play, run it on a small temporary module that imports the game and unlocks everything. Reports between two moving characters are brushes between people, not modeling defects.
- Build / run window: `recs build game.ecs -O3 -o game` / `recs run game.ecs -O3`.
- Diagnostics:
  - `recs run game.ecs -O3 --profile profile.json` — timings, command/migration/query/probe counts, allocations.
  - `recs build game.ecs -O3 --explain explain.json` — fusion, query, storage decisions, and LLVM vectorization remarks.
  - `--max-transition-waves N` raises the per-publication state transition wave limit (default 1024).

## 2. Language essentials

```ecs
use engine;                      // or `use ui;` (UI + engine), `use physique;` (physics + engine). Sibling: `use "./rules.ecs";`
struct Health(value: u32 = 100, max: u32 = 100)   // component/record; fields without defaults are required
tag Player()                                      // zero-size marker
enum Mode { Idle, Chase, Flee }                   // 1 byte; `Mode.Chase`, checked `as` casts
event Impact(a: entity, b: entity, speed: f32)    // pair event (supports component filters)
event Hit(target: entity, amount: u32)            // `target: entity` enables per-entity handlers
relation DrivenBy() exclusive                     // exclusive = one target; `acyclic` forbids cycles
relation Carries(count: u32 = 1)                  // pair with data
state Game { Title, Playing, Paused, Over }       // starts in first variant
const SPECS: [f32; Mode] = [0, 4, 7];             // enum-indexed array (no bounds check)
const RING: [Vec3; 8] = [for i in 0..8 { Vec3 {sin(i as f32 * 45deg), 0, cos(i as f32 * 45deg)} }];
```

- Types: `bool i8..i64 u8..u64 f32 f64 f32x4 f32x8 string duration entity`, enums, `[T; N]`, `[T; Enum]`, `Buffer<T>` (mutable global only), structs. Literals: `0u32`, `1.5`, `16ms`, `2s`, `30deg` (`f32` radians), `#ff8040` (`Color`), `#00000080` (`UiPaint`).
- Untyped literals are `i32`/`f64`. No implicit numeric conversions: annotate `mut t: f32 = 0;`, compare counts with `0u32`, cast with checked `x as f32`.
- Bitwise operators (integers only): `~ & | ^ << >>` and `&= |= ^= <<= >>=` (higher precedence than comparisons, so `mask & bit != 0` needs no parens; shift count `< 0` or `>= bits` traps with `N101`; `>>` is arithmetic on signed, logical on unsigned). Bit counts: `trailing_zeros(x)`, `leading_zeros(x)`, `count_ones(x) -> u32`.
- SIMD (`x86-64-v3` AVX2 + FMA, 16B/32B aligned): `f32x4(x)` / `f32x8(x)` splat or 4/8-arg constructors, unary `-`, element-wise `+ - * /` (`+= -= *= /=`), `== !=`, lane indexing `v[i]` (read/write, `N111` on dynamic OOB), and lane-wise `fma(a, b, c)`, `select(cond, yes, no)` (`yes` where `cond > 0`), `min`, `max`, `clamp`, `abs`, `sqrt`, `floor`, `fract`.
- `if c { a } else { b }` and `match m { A | B => x, _ => y }` are expressions. Body loops use `while`, query `for`, or `parallel for k in start..end { ... }` (u32 range; `break`/`return`/side effects/outer-local or non-indexed-global writes are forbidden; direct `buf[k]` writes have 0 overhead; indirect buffer writes are guarded by atomic generation stamps trapping `N105` on cross-iteration conflict). `return` is functions-only.
- Strings: `"Score: {score}"`, `{d.seconds()}`, `copy(s)`. Built-ins: `min max abs clamp sqrt sin cos atan2 floor fract fma select trailing_zeros leading_zeros count_ones hash(u32 | entity)->u32 rand01(u32)->f32 copy print println`. No `tan` (`sin(a)/cos(a)`).
- One global namespace across systems, events, components, entities, derives, engine, and UI. Initializers and `const` cannot read the world, time, or mutable globals.
- Pure math extension: `inline const operator + (a: V, b: V) -> V { ... }` enables `+=`; `inline const fn` runs at compile time and inlines natively.

## 3. Scenes, prefabs & behavior kits

- Scene entries have no commas. Record initializers use commas (all positional or all named). Put relation pairs **before** scalar props: `{ (DrivenBy, self) scale: 0.3 }`.
- Nesting adds `ChildOf` and makes transforms parent-relative. `a.b.c` is a static path. Scene `for i in 0..N`, `for s in [-1, 1]`, `for v in CONST`, and `if const_cond` run at compile time (entities only).
- `with Tag, Comp: {...} { ... }` applies defaults to direct children. `expose Comp.field as name` and `expose optional Comp.field as name` define prefab APIs. Inside a prefab, `self` is the instance root; `on Event(e) { ... }` handles `e.target == self`.
- Split larger games into modules sharing one scope: `main.ecs`, `kit.ecs`, `level.ecs`, `combat.ecs`, `hud.ecs`.

```ecs
// Pure ECS behavior kit (pattern from scenes/port-soleil/kit.ecs): one component + one system each
struct Signal(value: f32 = 0)
struct Cycle(period: f32, offset: f32 = 0)
struct Slide(by: Vec3, base: Vec3 = Vec3 {})
struct Lit(bright: Color, dim: Color, glow: f32, start: f32, end: f32 = 1e30, active: bool = false)
relation DrivenBy() exclusive

prefab Box(from: Vec3, to: Vec3) : Cube { position: (from + to) * 0.5  scale: to - from }
prefab Gate : Spatial {
    Signal  Cycle: {period: 6}
    for side in [-1, 1] { Box(from: Vec3 {side * 3 - 0.3, 0, -0.3}, to: Vec3 {side * 3 + 0.3, 4, 0.3}) {} }
    door : Cube { (DrivenBy, self) position: {0, 2, 0} scale: {5.4, 4, 0.2} color: #7e4c2c Slide: {{0, 4, 0}} }
    lamp : Sphere { (DrivenBy, self) position: {0, 4.5, 0} scale: 0.4 color: #334433 Bloom: {intensity: 0}
                    Lit: {bright: #55ff88, dim: #334433, glow: 2, start: 1, end: 4} }
}

system CapturePoses in Startup { for p: Transform3d, &mut s: Slide { s.base = p.position; } }
system DriveCycles {
    let now = time.elapsed.seconds();
    for &mut s: Signal, c: Cycle { s.value = ((now + c.offset as f64) % c.period as f64) as f32; }
}
system SlideParts after DriveCycles {
    for &mut t: Transform3d, s: Slide, sig: Signal of DrivenBy {
        t.position = s.base + s.by * smoothstep(0, 1, clamp(sig.value, 0, 1));
    }
}
system SwitchLamps after DriveCycles {
    for id: entity, &mut m: Lit, sig: Signal of DrivenBy {
        let on = sig.value >= m.start && sig.value < m.end;
        if on == m.active { continue; }                    // trigger tween only on edge change
        m.active = on;
        tween(id[Bloom].intensity, to: if on { m.glow } else { 0 }, over: 90ms, ease: EaseOut);
        tween(id[Color], to: if on { m.bright } else { m.dim }, over: 90ms, ease: EaseOut);
    }
}
```

Animate the root `Spatial` to move a whole assembly in one write. Writing an equal value does not trigger `changed` or GPU uploads.

## 4. Queries, mutations & publication

```ecs
query Movers(id: entity, pos: Transform3d, vel: Velocity, !Frozen, hp: ?Health)
query Members(id: entity, (Member, = team))       // fixed static target
query Targets(src: entity, w: (Aim, as dst))      // one row per pair
query Owned(id: entity, inv: Inventory of Owner)  // component of pair target; skips if absent
query Loners(id: entity, !(Member, _))            // `_` = any target
query Dirty(id: entity, pos: changed Transform3d) // changed since this consumer last ran
```

- Loop: `for id, &mut pos, &vel, hp in Movers { ... }` or indexed `for i, id in Movers`. Local query: `for id: entity, &mut v: Velocity, Player { ... }`.
- `X of Rel` works in loops only (not `system ... for (...)` or `derive ... for`).
- `Q.count` (`u32`) and `Q.nth(i)` require a named query with no `changed`, pair, or `of` terms.
- **Dense query locals & membership hooks:** `query Bodies(id: entity, b: RigidBody) { local vel: Vec3 = Vec3 {}; }` attaches contiguous columns (32B aligned for `f32x8`) retained across migrations. Access via `Bodies.vel[row]`, `Bodies.index(id)` (`u32::MAX` if absent), or loop bindings `for id, b, row: index, v: vel in Bodies`. Subscribe to structural entry/exit deltas with `on enter Bodies(id) as Reg ...` / `on leave Bodies(id) as Unreg ...` (note: removals swap-remove the dense row before `on leave`; use `hash(id)` for O(1) external slot-maps).
- **Growable buffers:** `mut buf: Buffer<T> = [];` for plain data (up to 32B aligned for `f32x8`). Methods: `.count`, `.capacity`, `.reserve(n)`, `.push(v)`, `.clear()`, `.truncate(n)`, `let end = buf.checked_end(n);` (hoists bounds checks for loops `< end`). Distinct multi-element borrows work in calls: `solve(&mut buf[i], &mut buf[j])` (traps `N105` if `i == j`).
- Point access fails silently on dead/missing: `if let &mut p, &v = e[Transform3d, Velocity] { ... }`, `if let d = src[(Aim, dst)] { d.weight = 2; }`.
- `changed` has one cursor per consumer (first pass sees all rows; equal writes are not changes). Traversal order is unspecified.
- **Publication:** value writes are immediate; `spawn`, `add`, `remove`, `despawn`, `transition`, and `emit` apply at the end of the current system or event batch. `spawn` returns the handle immediately (not readable until published). Stale handles never alias new entities.
- `despawn id;` detaches children. With `use ui;`, call `despawn_tree(id);` to despawn an entity and its descendants.

## 5. Schedule, states, derives & events

```ecs
phase Physics every 8ms after Update              // fixed step; member systems inherit it and take no `every`
system Name in Phase for (row bindings) every 100ms when Cond after X before Y { ... }  // strict clause order
system Setup in Startup { ... }                   // also `in Shutdown`
```

- `time.delta`: frame duration; `time.step`: cadence period (periodic only); `time.elapsed`: simulation clock; `time.since(Target)`: time since periodic system or periodic phase `Target` last stepped (e.g. `time.since(Physics)` for 240 fps interpolation). Catch-up runs up to 8 steps/frame.
- Input edges (`key_pressed`) repeat on every catch-up step: latch one-shot input in `Update` and consume it in the fixed step.
- `when` accepts any bool expr: `Game.Playing && !paused`, `Foes.count > 0u32`, `changed score`, `changed (a, b)`, `changed v.field`. Reactions cannot write their own sources.
- States: `transition Game.Over;` publishes at wave end. Hooks: `on enter Game.Playing as Build after Other { ... }` / `on exit ...`. Initial-state entry hooks run at startup. Hooks must clean up explicitly; conflicting transitions in one wave halt the program.
- No built-in per-entity state machine: use an `enum` field + `since: duration`.

**Derives** (pure, lazy, notify only on value change; cannot mutate, emit, or read `changed`):
```ecs
derive alive = hp_of(player) > 0;
derive Bar for (h: Health) { frac = h.value as f32 / h.max as f32; low = h.value < 20; }
system Flash for (id: entity, b: Bar, c: Color) when changed b.low {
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

## 6. 3D engine & `use physique;`

| Item | Key fields / defaults |
| --- | --- |
| `Spatial` | `Transform3d(position, rotation, scale = 1)`. Rotation triple = Euler `{pitch, yaw, roll}`. Scalar scale = uniform. |
| Primitives (`Mesh3d`, `color`) | `Cube` (`BoxMesh`), `Sphere` (`SphereMesh`, r .5), `Cylinder` (`CylinderMesh`, r .5, h 1 on Y), `Cone` (`ConeMesh`, tip +Y), `Torus` (`TorusMesh`), `TriangularPrism` (`TriangularPrismMesh`). Scale axis `0` hides mesh. |
| `Window` | `title, width, height, clear: Color, close_on_request = true`. Event `WindowCloseRequested(window)` (clear `close_on_request` in `Update` to cancel). |
| `Camera3d` | `fov_y_degrees 60, near .1, far 1000`. Looks down −Z, +Y up. Direct child of `Window` creates a full-window `(View, cam)`. |
| `(View, cam)` pair | `x y width height` (normalized, top-left), `order`, `layers`, `enabled`. Split-screen / minimap. |
| `DirectionalLight` | `color, intensity 1, priority 0, shadows false, ambient .25, shadow_distance 64`. 2 cascades fading over last 10%. Shines along −Z. |
| `PointLight` / `SpotLight` | `color, intensity 1, range 6, priority 0`. Spot adds `outer_angle_degrees 60, shadows, volumetric 0..1` (4 beams/view, midpoint scattering). |
| `Bloom` | `color, intensity 1` (0..16) on a mesh entity. |
| `Visible` | `shown true`. Hides the entity and its descendants. |
| `Text3d` | `value, size 1, depth .1, color, align Center, spacing 0`. Faces +Z. |
| `Billboard` | `upright true, facing`. Turns +Z toward the first view. |
| `Water` | XZ sheet (`scale.x/z`): `shallow_color deep_color foam_color wave_height .04 wave_length 2 wave_speed 1 foam_width .08`. Depth-based shallows & contact foam; wave displacement fades 4–8 wavelengths from eye. |
| `ParticleEmitter` | `color lifetime 4 rise .6 drift_x drift_z spread .25 size .16 end_size 1 opacity .45 duty 1` (0 = hidden). World axes; Y scale multiplies travel/size. |
| `Trail` | `color lifetime 2 spacing .12 width .1 end_width .7 foam false`. 32 distance-spaced points; jump ≥ 32 spacings resets. `foam: true` spreads horizontally and samples nearby `Water` waves. |
| Tags / layers | `NoShadowCast` (receives shadows only), `KeepAlive` (survives closing last window), `RenderLayers(mask: u64 = 1)`. |

- **Math (`inline const`):** `Vec2 Vec3 Quat` with `+ - * /`, `dot cross length normalize distance lerp smoothstep`, `q * v`, `q * r`, `conj axis_angle(axis, rad) rotation_y rotation_euler(p, y, r) look_at(eye, target, up) look_along(fwd, up) heading(Vec2) from_xz(v2, y) to_xz(v3) sin_cos(a).s/.c wrap_angle time_fraction(period_s)`.
- **Input:** `key_down`/`key_pressed`/`key_released` take `(Key.X)` (primary window, auto-handoff on close) or `(w, Key.X)`. `mouse_down`/`mouse_pressed`/`mouse_released` take `(w, MouseButton.Left|Middle|Right)`. Press and release can both be true in one tick; focus loss releases held keys/buttons.
- `Key` constants: `A D E F H N Q R S W Z Space Escape Up Down Left Right LeftShift RightShift LeftCtrl RightCtrl`. Other keys use SDL3 scancodes (`u16`): A–Z = `4–29`, 1–9/0 = `30–39`, Enter = `40`, Backspace = `42`, Tab = `43`, F1–F12 = `58–69`.
- **Reactive window components:** `window_input(w)` (`focused x y dx dy`) and `window_size(w)` (`width height pixel_width pixel_height`); `WindowInput` and `WindowSize` can also be read by `derive`/`changed`.
- `world_pose(id)` composes parents. `project_to_view(window,cam,p)` returns logical `.position`, `.depth`, `.status` (Visible/Outside/Behind/Unavailable). `use picking;` for raycasts.
- Audio embeds literal PCM16 WAV paths relative to their module. `emit PlaySound("click.wav");` for UI. Put `AudioListener` on the camera and `SpatialSound: {clip: "surf.wav", loop: true, gain_db: -6}` on a Spatial. See `examples/audio/`.
- Burst once with `emit SpawnParticleBurst(ParticleBurst {position: p, count: 16, velocity: {0,2,0}, spread: 1, acceleration: {0,-5,0}, lifetime: 0.4, color: #ffa440});` in world units and seconds.

**Field animation**

```ecs
// Direct tween (replaces overlapping tracks on the same field):
// tween(e[Transform3d].scale.y, to: 1.2, over: 160ms, delay: 20ms, ease: EaseOut, repeat: 2, ping_pong: true);
```
- Curves: `Linear`, `EaseIn`, `EaseOut`, `EaseInOut`, `Bounce`, `Elastic`, `Step`, `cubic(a, b)`. Custom interpolation: `using: mix` with `const fn mix(a: T, b: T, t: f32) -> T`. Keep `opacity`/`duty` in `0..1`. Sampling runs after `Update` before rendering.

**Rigid-body physics (`use physique;` from `scenes/libs/physique`)**
- Includes `engine`, fixed 8 ms `Physics` phase, `SyncPhysics`, warm-started sequential impulses (12 passes), sleeping, and box/sphere/capsule/cylinder collision.
- Prefabs: `PhysicsBox(at, size, kind, mass)` and `PhysicsBall(at, radius, velocity, mass)` (plus `friction`, `restitution`, `sensor: true`). Or compose `RigidBody` + `Collider: cuboid(size)` / `sphere(r)` / `capsule(r, h)` / `cylinder(r, h)`. `Collider` also has `enabled`, `layer` and `mask`.
- Write world-space `RigidBody.position`/`rotation` on root entities; `force` (N) and `impulse` (N·s) clear each step. Scale time with `physicsSpeed` (0.1–1) or set `gravity` / `gravity_scale`.
- Contact events (zero cost when unsubscribed): `CollisionStarted(hit)`, `CollisionStayed(hit)`, `CollisionEnded(hit)` — `hit.a`, `hit.b`, normal from `a` to `b`, pre-solve `hit.speed` (m/s).

## 7. Retained UI (`use ui;`)

- **Camera UI:** Add `CameraCanvas: {width: 960, height: 540, layers: 0}` and a transparent `CameraRoot { ... }` to a Camera3d. Use layers > 0 for 3D + UI. Attach `(CameraDisplay, cam): {face: CubeFace.PositiveZ}` to a Cube. Mouse events work on its face. Share sources, tune `refresh: 40ms` and `resolution_scale: 0.5`. For labels under CameraRoot use `UiWorldAnchor: {camera: cam, target: bot, point: {0,2,0}}`. See `scenes/port-soleil/cinema.ecs`.
- **Containers:** `Root` (child of `Window`), `Node Row Column Stack Panel Scroll VirtualList Table SplitPane Tabs/Tab TreeView/TreeItem`.
- **Leaves:** `Text`, `Heading(level: Title|Section)`, `Image(source, fit, tint)`, `Icon(name)`, `Badge(label, tone)`, `Progress(value, max)`, `Separator`.
- **Controls (controlled):** `Button(label, variant: Secondary|Primary|Quiet|Danger, density: Compact)`, `IconButton(icon, accessible_name)`, `Checkbox`/`Switch(label, checked)`, `Slider(value, min, max, step)`, `TextInput(value)`, `Select` + `Option(key: u32, label)`, `Field(label, description, error)`, `Modal(title, open, actions {...})`, `Menu`/`MenuItem`, `Tooltip(value)`.
- **Events:** `Activate`, `Click(position, button)`, `HoverEnter`, `HoverLeave`, `Dropped(target, destination)`, `ToggleRequested(checked)`, `SliderRequested(value)`, `EditRequested(value)`, `OptionRequested(key)`, `TabRequested(index)`, `TreeSelectionRequested(item)`, `SelectionRequested(source)`, `DismissRequested`.
- **Layout / paint / theme:** `width height min_* max_* aspect_ratio`, `padding margin gap direction wrap justify align align_self grow shrink basis`, `position: Absolute top right bottom left z_index`, `visibility: Visible|Hidden|Collapsed`, `opacity overflow`, `background color border radius shadow`, `size weight family line_height max_lines ellipsis text_align tone`, `theme: UiLight|UiDark` (`UiTheme`).
- **State recipes & focus graph:** `UiHover`, `UiPressed`, `UiFocusVisible`, `UiChecked`, `UiDisabled`, `UiInvalid`; `focus_left`, `focus_right`, `focus_up`, `focus_down` (exposed optional refs); `UiControl.accessible_name`.
- **Custom widgets with slots:** `prefab Card : Column { Heading {...} Column { slot children } Row { slot actions } }`.
- **Live query lists:** `for id, c in Q order by c.name { ... }` (use `key (id, target)` for relation rows). `VirtualList`/`Table` take fixed literal `row_height`, `overscan`, `filter`, `descending`. Generated rows expose read-only `UiRowSource(source, target)`.
- **Debug:** press `F12` in a running UI window to log the picked node, ancestors, constraints, geometry, paint, and invalidation info.
- A focused button activates on Space/Enter — gate gameplay with `when Game.Playing`.

## 8. Idiomatic ECS patterns (no helper-function bloat)

### P1. States, owned cleanup (`despawn_tree`) & cancelable quit
```ecs
tag RoundPiece()
state Game { Ready, Playing, Over }
prefab Level : Spatial { with RoundPiece { /* board, actors ... */ } }
on enter Game.Ready {
    for id: entity, RoundPiece { despawn_tree(id); }       // requires `use ui;`
    spawn Level {};
}
system Launch when Game.Ready { if key_pressed(Key.Space) { transition Game.Playing; } }
system Retry when Game.Over after Launch { if key_pressed(Key.Space) { transition Game.Ready; } }
on WindowCloseRequested(e) {
    if Game.Playing { if let w = e.window[Window] { w.close_on_request = false; } transition Game.Paused; }
}
```

### P2. Intent → fixed-step movement → reactive sync
```ecs
struct Intent(dir: Vec2 = Vec2 {})
struct Body(pos: Vec2 = Vec2 {}, vel: Vec2 = Vec2 {}, speed: f32 = 5)
phase Sim every 16ms after Update

system ReadKeys for (i: Intent, Player) when Game.Playing {
    let x = (if key_down(Key.D) { 1.0 } else { 0.0 }) - (if key_down(Key.A) { 1.0 } else { 0.0 });
    let z = (if key_down(Key.S) { 1.0 } else { 0.0 }) - (if key_down(Key.W) { 1.0 } else { 0.0 });
    let d = Vec2 {x as f32, z as f32};
    i.dir = if dot(d, d) > 0 { normalize(d) } else { Vec2 {} };
}
system Steer in Sim for (b: Body, i: Intent) { b.vel = i.dir * b.speed; }
system Integrate in Sim for (b: Body) after Steer { b.pos += b.vel * (time.step.seconds() as f32); }
system SyncPose in Sim for (b: Body, t: Transform3d) when changed b after Integrate {
    t.position = from_xz(b.pos, t.position.y);
    if dot(b.vel, b.vel) > 0.01 { t.rotation = rotation_y(heading(b.vel)); }
}
```

### P3. Cooldown, spawn & lifetime expiry
```ecs
struct Lifetime(left: duration)
struct Weapon(cooldown: duration = 250ms, ready_at: duration = 0ns)
system Fire for (id: entity, w: Weapon, t: Transform3d, Player) when Game.Playing {
    if key_down(Key.Space) && time.elapsed >= w.ready_at {
        w.ready_at = time.elapsed + w.cooldown;
        spawn Sphere { (FiredBy, id) position: t.position scale: 0.2
                       Body: {to_xz(t.position), Vec2 {0, -20}, 20} Lifetime: {1500ms} Trail: {} };
    }
}
system Expire in Sim for (id: entity, l: Lifetime) {
    if l.left <= time.step { despawn_tree(id); } else { l.left -= time.step; }
}
```

### P4. Entity-scoped damage & death events
```ecs
event Damage(target: entity, amount: u32)
event Died(target: entity)
prefab Destructible : Cube {
    Health: {}
    on Damage(d) {
        if let h = self[Health] {
            if h.value > 0 { h.value -= min(h.value, d.amount); if h.value == 0 { emit Died(self); } }
        }
    }
}
on Died(d) as Reward { score += 10; despawn_tree(d.target); }
```

### P5. AI via relation (`of Hunts`), slow cadence & edge-triggered feedback
```ecs
enum Mode { Idle, Chase, Flee }
struct Brain(mode: Mode = Mode.Idle, since: duration = 0ns, sight: f32 = 8)
relation Hunts() exclusive

system Think every 200ms when Game.Playing {
    for &mut b: Brain, &body: Body, &mut i: Intent, &h: Health, prey: Body of Hunts {
        let to = prey.pos - body.pos;
        let dist = length(to);
        let next = match b.mode {
            Idle => if dist < b.sight { Mode.Chase } else { Mode.Idle },
            Chase => if h.value < 10 { Mode.Flee } else if dist >= b.sight && time.elapsed - b.since > 2s { Mode.Idle } else { Mode.Chase },
            Flee => if time.elapsed - b.since > 3s { Mode.Idle } else { Mode.Flee },
        };
        if next != b.mode { b.mode = next; b.since = time.elapsed; }
        let dir = if dist > 0.01 { normalize(to) } else { Vec2 {} };
        i.dir = match b.mode { Idle => Vec2 {}, Chase => dir, Flee => -dir };
    }
}
system TintMode for (id: entity, b: Brain, c: Color) when changed b.mode {
    tween(id[Color], to: match b.mode { Idle => #8899aa, Chase => #e04040, Flee => #e0c040 }, over: 120ms);
}
```

### P6. Rigid-body collisions & sensors with `use physique;`
```ecs
use physique;

struct Charge(spent: bool = false)
prefab Bomb(at: Vec3) : PhysicsBox(at: at, size: {0.9, 1.3, 0.9}, mass: 2) { Charge: {} color: #e72b21 }
// Component-filtered pair event: only matching pairs run, in either argument order.
on CollisionStarted(hit, bomb: Charge, other: RigidBody) as Ignite in Physics after SyncPhysics {
    if hit.speed > 3 {
        if let &mut c, &b = bomb[Charge, RigidBody] {
            if !c.spent {
                c.spent = true;
                for part: RigidBody, Block {
                    let d = part.position - b.position;
                    let r = length(d);
                    if r < 4.5 { part.impulse += (d + Vec3 {0, 1.5, 0}) * ((4.5 - r) * 4 / max(0.6, r)); }
                }
                despawn_tree(bomb);
            }
        }
    }
}
```
*(For huge custom 2D bullet-hell scans without rigid bodies, fall back to a fixed `mut bucket: [[entity; 8]; 256]` grid.)*

### P7. Reactive ground picking directly in a system
```ecs
mut aim_xz = Vec2 {};
mut aim_ok = false;
system PickGround when Game.Playing {
    if mouse_pressed(screen, MouseButton.Left) {
        let input = window_input(screen);
        let size = window_size(screen);
        aim_ok = false;
        if size.width > 0 && size.height > 0 {
            if let &pose, &lens = screen.cam[Transform3d, Camera3d] {
                let half = lens.fov_y_degrees * 0.5deg;
                let t = sin(half) / cos(half);
                let x = (2 * input.x / size.width as f32 - 1) * t * size.width as f32 / size.height as f32;
                let y = (1 - 2 * input.y / size.height as f32) * t;
                let dir = pose.rotation * Vec3 {x, y, -1};
                if abs(dir.y) > 0.0001 && -pose.position.y / dir.y > 0 {
                    aim_ok = true;
                    aim_xz = to_xz(pose.position - dir * (pose.position.y / dir.y));
                }
            }
        }
    }
}
```

### P8. Data-driven content & seeded waves
```ecs
enum Kind { Grunt, Runner, Tank }
struct Spec(speed: f32, hp: u32, tint: Color)
const SPECS: [Spec; Kind] = [Spec {3, 20, #c04040}, Spec {6, 8, #e0c040}, Spec {1.5, 90, #4060c0}];
prefab Mob(const kind: Kind) : Cube {
    Health: {SPECS[kind].hp, SPECS[kind].hp}
    Body: {Vec2 {}, Vec2 {}, SPECS[kind].speed}
    Intent: {}  Brain: {}  Hostile  color: SPECS[kind].tint
}
system SpawnWave every 5s when Game.Playing {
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

### P9. Reactive HUD list, settings & minimap view
```ecs
query Party(id: entity, n: Name, h: Health, Ally)
Column { for id, n, h in Party order by n.text {
    Row { gap: 8
        Text { value: bind n.text grow: 1 }
        Progress { value: bind h.value as f32 max: 100 width: 120 }
        Button { label: "Heal" density: Compact
            on Activate { if let r = self[UiRowSource] { if let hp = r.source[Health] { hp.value = hp.max; } } } }
    }
} }
minimap : Camera3d { position: {0, 40, 0} rotation: {-90deg, 0, 0} }
system ShowMap in Startup { screen.add((View, minimap), {x: 0.75, y: 0, width: 0.25, height: 0.25, order: 1}); }
```

### P10. Smooth rendering of a slow simulation (periodic system or phase)
```ecs
phase Sim every 16ms after Update
struct GridBody(prev: Vec3 = Vec3 {}, cell: Vec3 = Vec3 {})
system Step in Sim { for b: GridBody { b.prev = b.cell; /* advance b.cell */ } }
system Draw for (b: GridBody, t: Transform3d) after Sim {
    t.position = lerp(b.prev, b.cell, min(1.0, time.since(Sim).seconds() / 0.016) as f32);
}
```
