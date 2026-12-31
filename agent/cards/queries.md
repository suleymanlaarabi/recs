words: query, for, first, nearest, closest, count, any, where, loop, search
# Queries and searches

```ecs
struct Lamp(oil: u32 = 10)
tag Broken()
query Lamps(id: entity, t: Transform3d, l: Lamp, !Broken)
struct Keeper(range: f32 = 6)
resource Tending(rounds: u32 = 0)
system Tend for (at: Transform3d, k: Keeper) {
    if let id, &t, &mut l = first Lamps where distance(t.position, at.position) < k.range by l.oil {
        l.oil += 1;
        if l.oil > 20 { id.add(Broken); }
        Tending.rounds += 1;
    }
}
system Check when Lamps.count > 0u32 {
    let low = any for t: Transform3d, Lamp where t.position.y < 0;
    let full = count for l: Lamp where l.oil > 5;
    if low && full > 3u32 { Tending.rounds = 0; }
}
```

- After `if let`, only the names, in the order of the terms: `if let id, &l, tile = first for id: entity, &l: Lamp, (On, as tile) where ... { ... }`. A search is a statement of its own: `let full = any for ...; return full;`.
- `first ... by key` takes the smallest key. Never keep a `mut best` in a loop.
- `for id: entity, &a: Comp, &mut b: Other, Tag, !Excluded { ... }` is a query written in place. `&mut` is needed to write.
- `system X for (a: Comp) where cond` runs once per row, and `a` can be written.
- `let q = id[Comp] else { return; };` reads one entity. `id.has(Tag)`, `id[Comp].field ?? 0`.
