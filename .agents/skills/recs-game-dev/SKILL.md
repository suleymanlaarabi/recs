---
name: recs-game-dev
description: Design, implement, review, or optimize games in RECS .ecs, including gameplay systems, composable prefabs, 3D scenes, input, and retained UI.
---

# Build games with RECS

Use `recs` from `PATH`. Start at the game's entry `.ecs` file. Validate changes with `recs check game.ecs`. For a bounded simulation use `recs run game.ecs --ticks 120 --tick-period 16ms`. Use `recs run game.ecs` for live windows and input or `recs build game.ecs -o game` to produce the native executable. Bounded runs use a virtual clock, neutral input, and no display or GPU.

## Design by composition

- Define a playable loop through input, simulation, and feedback. For each feature decide which entities qualify, where its persistent data lives, which system or handler writes it, and when consumers need the result.
- Use `struct` for reusable data and `tag` for stable query membership. Give fields clear units. Use enums or fields for frequent mode changes, globals for truly shared facts, and a `state` machine for game-wide modes. Separate simulation data from presentation. Group fields that are used together and split data when its readers or lifetime differ.
- Compose prefabs from capabilities. A movement system selects position and velocity, so players, AI, projectiles, and vehicles can share it. A lifetime component independently adds expiry. Let player input and AI produce the same intent data with distinct writers, then let shared systems consume it. Use a single owner or explicit arbitration when multiple features request changes to one value.
- Use relations for routes, goals, equipment, teams, and ownership. Put data on a pair when it varies per target. State clearly who creates and cleans up members, and handle absent targets. Use constant parameters and nested prefab pieces for authored variants.
- Keep bulk work in narrow queries. Estimate rows visited, pair fan-out, and composition changes per tick. Replace expensive nested scans with bounded neighbors or a spatial index when the workload calls for it. Build immutable data at authoring time or initialize shared lookup data in `Startup`. Use slower cadences for costly decisions and changes or events for sparse updates. Measure with typical and peak populations, including bursts of spawning or cleanup.

## World and language

| Need | RECS |
| --- | --- |
| Data and literals | `struct Health(value: u32 = 100)`, `tag Player()`, `enum Mode { Idle, Active }`. Types include `bool`, signed/unsigned 8–64 bit integers, `f32`, `f64`, `string`, `duration`, `entity`, and inline arrays `[T; N]` or `[T; Enum]`. Use `as` for numeric casts, `Mode.Active` for a variant, `16ms` or `2s` for durations, and `"Score: {score}"` for interpolation. Integer overflow and invalid casts can stop the program. |
| Declarations | `const` for compile-time data, `mut` for mutable globals or locals, `let` for immutable locals. `use movement;` imports sibling `movement.ecs` before declarations. All imported files share one declaration scope. |
| Entities and prefabs | `player { Health: {} Player }`, `prefab Actor { Health: {} }`, `player : Actor { Health: {value: 80} }`. Instances have independent data. A prefab has one base, typed named arguments and defaults, and inherited children. Use `expose Health.value as hp` to expose an initializer property. An entity's entries are adjacent. Struct initializers use positional or named fields. |
| Scene construction | Nest entities to establish `ChildOf`. Use `self` in prefab descendants to refer to the instance root. A path such as `town.hall.door` identifies a static child. Use `const` prefab arguments to determine shape, scene `for i in 0..count` or constant lists/arrays, compile-time `if`, and `with Tag { ... }` to supply defaults to immediate members. |
| Queries and access | `query Runners(id: entity, pos: Position, vel: Velocity, !Frozen, hp: ?Health)`. Iterate with `for id, &mut pos, &vel, hp in Runners { ... }` or use a local query such as `for id: entity, hp: Health { ... }`. Use `if let` to unwrap optional access, including `if let hp = id[Health] { ... }` and `if let &mut p, &v = id[Position, Velocity] { ... }`. Named queries can bind a leading row index. `Q.count` and `Q.nth(i)` require a named query without changes, projections, or relations. Bounds are checked and traversal order is unspecified. |
| Relations | Declare `relation Route()`, optionally `exclusive` for one target per source or `acyclic` to reject cycles. Use `(Route, = track)` for a fixed target, `(Route, as target)` to bind targets, and `(Route, _)` for any target. `geometry: Geometry of Route` reads a target component in a loop. A relation with fields is pair data, accessible as `source[(Route, target)]`. Multiple matching pair terms can multiply rows. |
| Mutation and lifetime | `let e = spawn Actor { Health: {80} };`, `e.add(Player);`, `e.remove(Player);`, `e.add((Route, track));`, `e.remove((Route, track));`, `despawn e;`. Adding an existing component or pair replaces it. Spawn reserves a handle immediately, and membership updates at publication. Despawn removes links and leaves other entities alive. Stale handles never identify replacements. |
| Functions and control | `fn`, `const fn`, `inline fn`, overloads and struct operators. Use `T` for values, `&T` for read access, `&mut T` for exclusive writes, and `copy(value)` to retain borrowed strings. Use `if`, `match`, `while`, query `for`, `break`, `continue`, and `return`. Simple statements end in semicolons. |
| Built-ins | `min`, `max`, `abs`, `clamp`, `sqrt`, `sin`, `cos`, `atan2`, `floor`, `fract`, `hash(u32)`, `rand01(u32)`, `copy`, `print`, `println`. Use explicit seeds for reproducible random choices. |

## Schedule, time, and reactivity

- Systems default to `Update`. Use `in Startup` / `in Shutdown` for lifecycle work, `phase Simulate every 16ms after Update` for a coupled fixed-step pipeline, and `system Think every 200ms` for an independent cadence. Clause order for systems is `in`, row `for (...)`, `every`, `when`, then repeatable `before` / `after`. Systems in a periodic phase inherit its period.
- Use `time.step.seconds() as f32` for integration on a cadence, `time.delta` for elapsed host-frame time, `time.elapsed` for simulation time, and `time.since(System)` when interpolating a periodic system's state. Catch-up can run several steps in a host tick. Sample input edges once per host tick and latch one-shot commands until consumed. Use held inputs for continuous intent.
- Value writes are immediate. Structural commands, transitions, notifications, and emitted events publish after the current system or batch. Use `before` / `after` where readers need a specific published result. Source order and shared access give no ordering guarantee. Base results on stable gameplay keys or commutative operations when row order matters.
- `state Game { Menu, Playing, Paused }` starts in its first variant. Use `when Game.Playing`, `transition Game.Paused;`, and `on enter Game.Playing` / `on exit Game.Playing`. States govern activation. Hooks can manage owned entities explicitly. `stop;` finishes the current tick and runs `Shutdown`.
- Use `event Scored(target: entity, points: u32)`, `emit Scored(player, 1);`, and `on Scored(action) as Award after Detect { ... }` for occurrences. With a `target: entity` field, an entity or prefab can handle its own events and access `self`. Eligibility is fixed when the event publishes. A consumer reads the world at its slot. A batch that arrives after its slot waits for a later pass.
- Use `derive Label = "Score: {score}";` for pure values and `derive ItemView for (item: Item) { empty = item.count == 0; }` for per-row projections. Use `system Refresh when changed Label` to react to a coalesced change, or `system RefreshRows for (view: ItemView) when changed view` for row-specific reactions. Reactions initialize on their first eligible pass and cannot write their own sources. A `changed Health` query tracks rows per consumer, starts with all matching rows eligible, and never yields removed rows.

### Composable movement and cleanup

```ecs
struct Position(x: f32 = 0)
struct Velocity(x: f32)
struct Lifetime(left: duration)

prefab Runner {
    Position: {}
    Velocity: {6}
}
racer : Runner {}

system StartTrial in Startup {
    spawn Runner { Velocity: {3} Lifetime: {2s} };
}

phase Simulate every 16ms after Update
query Moving(pos: Position, vel: Velocity)

system Move in Simulate {
    let dt = time.step.seconds() as f32;
    for &mut pos, &vel in Moving { pos.x += vel.x * dt; }
}

system Expire in Simulate after Move {
    for id: entity, life: Lifetime {
        if life.left <= time.step {
            despawn id;
        } else {
            life.left -= time.step;
        }
    }
}
```

## 3D scenes and input

```ecs
use engine;

screen : Window {
    title: "Test Track"
    size: {960, 540}
    camera : Camera3d { position: {0, 2, 6} look_at: {0, 0, 0} }
}
marker : Cube { scale: 0.5 color: #ff8040 }

system Quit {
    if key_pressed(screen, Key.Escape) { stop; }
}
```

- **Geometry.** `Spatial` exposes `Transform3d` fields `position`, `rotation`, and `scale`. `Mesh3d` adds color. Use `Cube` (`BoxMesh`), `Cylinder`, `Sphere`, `Torus`, `Cone`, and `TriangularPrism`. Transforms are local to the parent. Coordinates use +Y up, cameras face local -Z, and reparenting preserves local values. Use RGB hex colors, degree literals such as `30deg`, Euler triples, and scalar or vector scale.
- **Math.** `Vec2`, `Vec3`, `Quat`, vector arithmetic, `dot`, `cross`, `length`, `distance`, `normalize`, `from_xz`, `to_xz`, `heading`, `rotation_y`, `axis_angle`, `conj`, `rotation_euler`, `look_at`, `look_along`, `sin_cos`, `lerp`, `smoothstep`, `wrap_angle`, `time_fraction`. Use radians for angle functions and guard zero-length input to `normalize`.
- **Views and effects.** A direct camera child supplies a full-window view. For split screen or shared cameras add a `(View, camera)` pair on the window, with normalized `x`, `y`, `width`, `height`, plus `order`, `layers`, and `enabled`. Match `RenderLayers.mask` to view layers. Use `DirectionalLight`, `PointLight`, `SpotLight`, `NoShadowCast`, and `Bloom` on meshes. Use `Water` for an XZ surface, `ParticleEmitter` for a plume, and `Trail` for a path or wake.
- **Host input.** Use `key_down`, `key_pressed`, `key_released` with `Key`; use `mouse_down`, `mouse_pressed`, `mouse_released` with a window and `MouseButton`. Keys default to the primary window with one argument. Use `window_input(window)` and `window_size(window)` for focus, pointer, logical sizes, and physical pixel sizes. Handle `WindowCloseRequested` for custom close behavior. `KeepAlive` allows the game to continue after the last window closes.

## Retained HUDs and menus

```ecs
use ui;

mut paused = false;
app : Window {
    hud : Root {
        background: #00000000
        panel : Column {
            padding: 16 gap: 8
            Text { value: bind if paused { "Paused" } else { "Playing" } }
            Button {
                label: bind if paused { "Resume" } else { "Pause" }
                on Activate { paused = !paused; }
            }
        }
    }
}
```

- Use `use ui;` for UI and engine. Place `Root` directly under a window. Compose `Node`, `Row`, `Column`, `Stack`, `Panel`, and `Scroll` with `Text`, `Heading`, `Image`, `Icon`, `Badge`, `Progress`, and `Separator`. Declare `slot children` for direct content or `slot actions` to accept an `actions { ... }` group. Use `UiDark`, `UiLight`, or a custom `UiTheme`. Sizes use logical pixels or percentages and colors can use `#RRGGBBAA`.
- Bind controlled properties to the model. `Button` / `IconButton` use `Activate`, `Checkbox` / `Switch` use `ToggleRequested`, `Slider` uses `SliderRequested`, and `TextInput` uses `EditRequested`. Use `copy(action.value)` for saved input text. `Field` supplies label, description, and error. Set `accessible_name` on icon-only controls. Use `Click` for pointer-specific actions and `Dropped` for drag completion.
- Use `Modal` with `open` and `DismissRequested`, `Tooltip` and `Menu` beneath triggers, `Select` / `Option` with unique keys and `OptionRequested`, `Tabs` / `Tab` with `TabRequested`, `TreeView` / `TreeItem` with `TreeSelectionRequested`, and `SplitPane` with `first` and `second` slots.
- Render live collections with named query children. Bind source entity first in `for id, item in Inventory order by item.name { ... }`, use one root per row, and read row data with `bind`. Use `key (id, target)` for rows keyed by relations with multiple targets. Read `UiRowSource` for row identity and store durable state on the source. Use `VirtualList` or `Table` for large collections with a definite viewport and fixed row height. For tables use `TableRow` and `SelectionRequested`. Use `reorder` to move siblings and `despawn_tree` to remove an owned subtree.
