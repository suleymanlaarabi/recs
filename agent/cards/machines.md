words: machine, enum, trip, stage, waiting, behaviour, behavior, steps
# What one entity is doing: `enum` with fields

An `enum` on an entity is its stage, with data for each one. Use it instead of a struct with timers and handles that only mean something in one stage.

```ecs
enum Visit { Coming, Waiting(seat: u32), Leaving }
tag Guest()
resource Till(served: u32 = 0)
prefab Visitor : Sphere { Guest Visit: Visit.Coming {} }
system Arrive for (id: entity, t: Transform3d, v: Visit) {
    match v {
        Coming => { t.position.x += time.dt; if t.position.x > 3 { transition id[Visit] -> Waiting {1}; } },
        Waiting(w) => { if v.age > 5s { transition id[Visit] -> Leaving; } },
        Leaving => { t.position.x -= time.dt; },
    }
}
on enter Visit.Leaving(id) { Till.served += 1; }
```

- `if let w = id[Visit.Waiting] { ... }` reads the data of a stage. `v.age` is the time in the stage.
- The change comes when the system ends: do not pick the same entity twice in one system.
- Hooks of an entity have no name.
- Free what a stage holds in `on exit Visit.Waiting(id, w)`, so every way out frees it.
