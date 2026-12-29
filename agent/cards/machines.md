words: machine, trip, stage, waiting, behaviour, behavior, customer, steps
# What one entity is doing: `machine`

A `machine` is a state of one entity, with data for each stage. Use it instead of an enum with timers and handles.

```ecs
machine Visit { Coming, Waiting(seat: u32), Leaving }
tag Guest()
mut served: u32 = 0;
prefab Visitor : Sphere { Guest Visit: Visit.Coming {} }
system Arrive for (id: entity, t: Transform3d, v: Visit) {
    match v {
        Coming => { t.position.x += time.dt; if t.position.x > 3 { transition id -> Visit.Waiting {1}; } },
        Leaving => { t.position.x -= time.dt; },
        _ => {},
    }
}
after 5s in Visit.Waiting(id, w) { transition id -> Visit.Leaving {}; }
on enter Visit.Leaving(id) { served += 1; }
```

- `if let w = id[Visit.Waiting] { ... }` reads the data of a stage. `v.age` is the time in the stage.
- The change comes when the system ends: do not pick the same entity twice in one system.
- Hooks of a machine and `after` have no name.
- Free what a stage holds in `on exit Visit.Waiting(id, w)`, so every way out frees it.
