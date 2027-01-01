# Idiomatic ECS patterns (no helper-function bloat)

## P1. States, owned cleanup (`despawn_tree`) & cancelable quit
```ecs
enum GameState { Ready, Playing, Over }
resource Game(state: GameState = Ready)
tag Round()
resource Match(score: u32 = 0)
prefab Level : Spatial { Round /* board, actors ... */ }
on enter Game.state.Ready {
    Match.reset();
    for id: entity, Round { id.despawn_tree(); }   // with their children
    spawn Level {};
}
system Launch when Game.state == Ready { if key_pressed(Key.Space) { transition Game.state -> Playing; } }
system Retry when Game.state == Over after Launch { if key_pressed(Key.Space) { transition Game.state -> Ready; } }
on WindowCloseRequested(e) {
    if Game.state == Playing { if let w = e.window[Window] { w.close_on_request = false; } time.scale = 0; }
}
```

## P2. Intent → fixed-step movement → reactive sync
```ecs
struct Intent(dir: Vec2 = Vec2 {})
struct Body(pos: Vec2 = Vec2 {}, vel: Vec2 = Vec2 {}, speed: f32 = 5)
phase Sim every 16ms after Update

system ReadKeys for (i: Intent, Player) when Game.state == Playing {
    let x = (if key_down(Key.D) { 1.0 } else { 0.0 }) - (if key_down(Key.A) { 1.0 } else { 0.0 });
    let z = (if key_down(Key.S) { 1.0 } else { 0.0 }) - (if key_down(Key.W) { 1.0 } else { 0.0 });
    let d = Vec2 {x as f32, z as f32};
    i.dir = if dot(d, d) > 0 { normalize(d) } else { Vec2 {} };
}
system Steer in Sim for (b: Body, i: Intent) { b.vel = i.dir * b.speed; }
system Integrate in Sim for (b: Body) after Steer { b.pos += b.vel * (time.step.seconds() as f32); }
system SyncPose in Sim for (b: changed Body, t: Transform3d) after Integrate {
    t.position = from_xz(b.pos, t.position.y);
    if dot(b.vel, b.vel) > 0.01 { t.rotation = rotation_y(heading(b.vel)); }
}
```

## P3. Thinking slowly, moving every frame

Motion, cooldowns, life and damage are bricks of `kit`: `scenes/libs/kit/README.md`, with a compiled example in `agent/cards/kit.md`. For a foe with an `enum` of stages and a target, see `agent/cards/enemies.md`. The ground under the pointer: `view_ray(window, camera, at)`.

## P4. Rigid-body collisions & sensors with `use physique;`
```ecs
use physique;

struct Charge(spent: bool = false)
prefab Bomb(at: Vec3) : PhysicsBox(at: at, size: {0.9, 1.3, 0.9}, mass: 2) { Charge: {} color: #e72b21 }
// Component-filtered pair event: only matching pairs run, in either argument order.
on CollisionStarted(hit, bomb: Charge, other: RigidBody) as Ignite in Physics after EndPhysics {
    if hit.speed > 3 {
        if let &mut c, &b = bomb[Charge, Transform3d] {
            if !c.spent {
                c.spent = true;
                for push: Forces, at: Transform3d, Block {
                    let d = at.position - b.position;
                    let r = length(d);
                    if r < 4.5 { push.impulse += (d + Vec3 {0, 1.5, 0}) * ((4.5 - r) * 4 / max(0.6, r)); }
                }
                bomb.despawn_tree();
            }
        }
    }
}
```
*(For many bullets without rigid bodies, use `Touch` of `kit`: 10,000 moving balls take about 2 ms per tick.)*

## P5. Data-driven content & seeded waves
```ecs
use kit;
enum Kind { Grunt, Runner, Tank }
struct Spec(speed: f32, hp: f32, tint: Color)
const SPECS: [Spec; Kind] = [Spec {3, 20, #c04040}, Spec {6, 8, #e0c040}, Spec {1.5, 90, #4060c0}];
prefab Mob(const kind: Kind) : Cube {
    Health: {SPECS[kind].hp} Walk: {SPECS[kind].speed} Hostile color: SPECS[kind].tint
}
system SpawnWave every 5s when Game.state == Playing {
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

## P6. Reactive HUD list, settings & minimap view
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
