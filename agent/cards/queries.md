words: query, for, first, nearest, closest, count, any, where, loop, search
# Queries and searches

```ecs
struct Foe(hp: u32 = 10)
tag Frozen()
query Foes(id: entity, t: Transform3d, f: Foe, !Frozen)
struct Turret(range: f32 = 6)
mut hits: u32 = 0;
system Aim for (at: Transform3d, tower: Turret) {
    if let id, &t, &mut f = first Foes where distance(t.position, at.position) < tower.range by distance(t.position, at.position) {
        f.hp -= min(f.hp, 1u32);
        if f.hp == 0 { despawn id; }
        hits += 1;
    }
}
system Alarm when Foes.count > 0u32 {
    let near = any for t: Transform3d, Foe where t.position.y < 0;
    let left = count for f: Foe where f.hp > 5;
    if near && left > 3u32 { hits = 0; }
}
```

- After `if let`, only the names, in the order of the terms: `if let id, &u, tile = first for id: entity, &u: Unit, (On, as tile) where ... { ... }`. A search is a statement of its own: `let full = any for ...; return full;`.
- `first ... by key` takes the smallest key. Never keep a `mut best` in a loop.
- `for id: entity, &a: Comp, &mut b: Other, Tag, !Excluded { ... }` is a query written in place. `&mut` is needed to write.
- `system X for (a: Comp)` runs once per row, and `a` can be written.
- `let q = id[Comp] else { return; };` reads one entity. `id.has(Tag)`, `id[Comp].field ?? 0`.
