words: spawn, despawn, prefab, children, spawner, wave, waves, random, rand01, instance, enemy
# Prefabs, spawning and random numbers

```ecs
struct Speed(value: f32)
tag Enemy()
enum Kind { Grunt, Tank }
struct Spec(speed: f32, size: f32, tint: Color)
const SPECS: [Spec; Kind] = [Spec {3, 0.6, #c04040}, Spec {1.5, 1.1, #4060c0}];
mut wave: u32 = 0;
prefab Mob(const kind: Kind, x: f32) : Cube {
    Enemy Speed: {SPECS[kind].speed}
    position: {x, 0.5, -12} scale: SPECS[kind].size color: SPECS[kind].tint
}
system SendWave every 4s {
    wave += 1;
    for i in 0..3 + wave {
        let seed = wave * 977 + i;
        let x = rand01(seed) * 16 - 8;
        if hash(seed) % 4 == 0 { spawn Mob(kind: Kind.Tank, x: x) {}; } else { spawn Mob(kind: Kind.Grunt, x: x) {}; }
    }
}
system Advance for (id: entity, t: Transform3d, s: Speed, Enemy) {
    t.position.z += s.value * time.dt;
    if t.position.z > 12 { despawn id; }
}
```

- Entries of an entity have no commas. Tags and components come with their name: `Enemy Speed: {3}`. Records use commas.
- `spawn` returns the handle at once, but its components are readable after the system.
- `despawn id;` detaches the children. `despawn_tree(id);` with `use ui;` removes them too.
- Random numbers come from an explicit seed that changes: a counter, never the time.
