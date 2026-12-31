words: spawn, despawn, prefab, children, spawner, random, rand01, instance
# Prefabs, spawning and random numbers

```ecs
struct Speed(value: f32)
tag Floating()
enum Kind { Leaf, Log }
struct Spec(speed: f32, size: f32, tint: Color)
const SPECS: [Spec; Kind] = [Spec {3, 0.4, #c8a040}, Spec {1.5, 1.1, #6b4a3a}];
resource Stream(count: u32 = 0)
prefab Drift(const kind: Kind, x: f32) : Cube {
    Floating Speed: {SPECS[kind].speed}
    position: {x, 0.5, -12} scale: SPECS[kind].size color: SPECS[kind].tint
}
system Send every 800ms {
    Stream.count += 1;
    let x = rand01(Stream.count) * 16 - 8;
    if hash(Stream.count) % 4 == 0 { spawn Drift(kind: Kind.Log, x: x) {}; } else { spawn Drift(kind: Kind.Leaf, x: x) {}; }
}
system Advance for (id: entity, t: Transform3d, s: Speed, Floating) {
    t.position.z += s.value * time.dt;
    if t.position.z > 12 { id.despawn(); }
}
```

- Entries of an entity have no commas. Tags and components come with their name: `Floating Speed: {3}`. Records use commas.
- `spawn` returns the handle at once, but its components are readable after the system.
- `id.despawn();` detaches the children. `id.despawn_tree();` removes them too.
- Random numbers come from an explicit seed that changes: a counter, never the time.
