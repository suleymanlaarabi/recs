# Idiomatic ECS patterns (no helper-function bloat)

## P1. States, owned cleanup (`despawn_tree`) & cancelable quit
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

## P2. Intent → fixed-step movement → reactive sync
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

## P3. Cooldown, spawn & lifetime expiry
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

## P4. Entity-scoped damage & death events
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

## P5. AI via relation (`of Hunts`), slow cadence & edge-triggered feedback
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

## P6. Rigid-body collisions & sensors with `use physique;`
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

## P7. Reactive ground picking directly in a system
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

## P8. Data-driven content & seeded waves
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

## P9. Reactive HUD list, settings & minimap view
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

## P10. Smooth rendering of a slow simulation (periodic system or phase)
```ecs
phase Sim every 16ms after Update
struct GridBody(prev: Vec3 = Vec3 {}, cell: Vec3 = Vec3 {})
system Step in Sim { for b: GridBody { b.prev = b.cell; /* advance b.cell */ } }
system Draw for (b: GridBody, t: Transform3d) after Sim {
    t.position = lerp(b.prev, b.cell, min(1.0, time.since(Sim).seconds() / 0.016) as f32);
}
```

## State on the object, view with `bind`

One component holds the state. Children follow it with `bind`, with no tag, relation or show/hide system.

```ecs
struct Machine(owned: bool = false, stock: i32 = 0)
struct Slot(rank: i32)
prefab Vending : Spatial {
    Machine
    Visible: {bind Machine.owned}
    Interactable: {range: 2, enabled: bind Machine.stock > 0, label: "Take"}
    Solid(size: {1, 2, 1}) { enabled: bind Machine.owned }
    for i in 0..5 {
        // The rank is a component: all slots share one loop.
        Cube { Slot: {i} position: {0, i*0.2, 0} color: bind if Machine.stock > Slot.rank { #94ffb6 } else { #435364 } }
    }
}
```

- `bind Machine.owned` reads the entity itself, then its closest ancestor. A bound field cannot be written elsewhere.
- Writing a component on an instance replaces the whole entry of its prefab, `bind` included. Repeat the bindings you keep, or expose the field.
- Values settle after `Update`: a system reads the value of the previous tick. In rules, read the source, not the bound field.
- Put everything a player can own, unlock or upgrade in its own entity with one shared component (`Asset {kind, cost, owned}`). Catalog, purchase, AI and save then use one query instead of arrays indexed by number.
