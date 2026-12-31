words: kit, place, scatter, spread, stream, move, goal, touch, life, route, path, board, grid, cell, tile, chance, random, turn, crowd, chase, target
# `kit`: bricks to combine, for any kind of game

```ecs
use kit;
use ui;
tag Leaf()
struct Net(reach: f32 = 5)
struct Carries(weight: f32 = 3)
prefab Drifter(weight: f32) : Sphere { Leaf Health: {weight} Touch: {0.4, 1, 0} Walk: {2} Walked }
prefab Seed : Sphere { Projectile Walk: {14} scale: 0.2 }
spring : Stop { Paved position: {-8, 0, 0} }
lake : Stop { Paved (After, spring) position: {8, 0, 0} }
post : Cylinder { Net position: {0, 0.5, 0} }
flow { Carries Stream: {left: 12, gap: 900ms, wait: 2s} }
on Arrival(a) as Send {
    if let c = a.stream[Carries] { spawn Drifter(weight: c.weight) { (Heads, spring) position: world_pose(spring).position }; }
}
system Cast every 500ms {
    for n: Net, &t: Transform3d {
        if let leaf = first for leaf: entity, &at: Transform3d, &w: Walked, Leaf where distance(at.position, t.position) < n.reach by -w.metres {
            spawn Seed { (Chases, leaf) position: t.position + Vec3 {0, 1, 0} };
        }
    }
}
on Caught(c) as Prick { emit Harm {c.target, 1}; }
on Killed(k) as Fall { k.target.despawn_tree(); }
on RouteEnded(r) as Leave { r.walker.despawn_tree(); }
```

- `Walk` needs one of `Goal`, `(Chases, prey)`, `(Follows, leader)` or, on a route, `(Heads, mark)`.
- A route: `(After, previous)` on each `Stop`. Two stops after one make a fork, and a switch only adds or removes `Closed` on them. `(After, a) (After, b)` joins two ways.
- `on Touched(hit, a: Seed, b: Leaf)` once per contact. While they touch: `for id: entity, (Touching, = zone)`.
- What stands on a tile: `(On, tile)`. Neighbors: `for next: entity, (Beside, = tile)`.
- What arrives over time is entities: `Stream` with your own component that says what, then `on Arrival(a)` reads it with `if let c = a.stream[Carries]`. `id.remove(Held)` launches one that waits.
- A value that upgrades or effects change is a `Stat<K>`. Items, recipes, prices: page `stock`.
