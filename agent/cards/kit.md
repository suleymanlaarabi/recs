words: kit, place, scatter, spread, stream, move, goal, touch, life, route, path, board, grid, cell, tile, chance, random, turn, crowd, chase, target
# `kit`: bricks to combine, for any kind of game

```ecs
use kit;
use ui;
tag Leaf()
struct Net(reach: f32 = 5)
struct Carries(weight: f32 = 3)
prefab Drifter(weight: f32) : Sphere { Leaf Health: health(weight) Touch: {0.4, 1, 0} Walk: {2} Walked }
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
on Caught(c) as Prick { emit Harm(c.target, 1); }
on Killed(k) as Fall { despawn_tree(k.target); }
on RouteEnded(r) as Leave { despawn_tree(r.walker); }
```

- `Velocity: {{4, 0, 0}}`, `Gravity: {18}`, `Drag: {1}`.
- `Walk: {speed, turn}`, with one of: `Goal: {at, within}`, which leaves on arrival with `Reached(target)`; `(Chases, prey): {within}`, which ends with `Caught(hunter, target)`; `(Follows, leader): {gap}`, for ever; `(Heads, mark)` on a route. A `Projectile` leaves when it has nothing to chase.
- A route is made of `Stop`s: `(After, previous)`. Two stops after one make a fork: a switch only adds or removes `Closed` on them. A stop after two joins their ways, `(After, a) (After, b)`. A loop puts the first after the last. `Passed(walker, mark)`, `RouteEnded(walker, mark)`. `Walked` counts metres. `Paved: {width, color}` draws it. `route_gap(at)`: metres to the closest route.
- `Touch: {radius, layer, mask}`: `on Touched(hit, a: Seed, b: Leaf)` once per contact, then `Parted(a, b)`. While they touch: `for id: entity, (Touching, = zone)`. `mask: 0` when only others look for it. `Crowded` keeps a crowd apart.
- `Health: health(3)`, `emit Harm(id, 1)`, `emit Heal(id, 1)`, then `Harmed(target, amount)`, and `Killed(target)` once. `Regen: {1}`, `Grace: {500ms}` between two harms, `id.add(Invulnerable) for 3s;`. `LifeBar(height, color) {}` is a child.
- `Board(wide, deep, size) {}` makes `Tile {x, z}` entities. What stands on one: `(On, tile)`. Neighbors: `for next: entity, (Beside, = tile)`. With `Exit` on goals and `Wall` on obstacles, each tile has `Steps.count` and `(Leads, next)`. Tiles of one `Suit: {kind}` that join share a head: `Cluster.size`, `for t: entity, (Joined, = head)`.
- `Dice: {seed}` on what draws: `roll(&mut d)`, `between(&mut d, a, b)`, `pick(&mut d, count)`.
- What arrives over time is entities: `Stream: {left, gap, wait}` with your own component that says what, then `on Arrival(a)` reads it with `if let c = a.stream[Carries]`, and `a.index` counts. With `Held` it does not start, `id.remove(Held)` launches it.
- Where things stand: `on_ring(i, count, radius)`, `on_grid(i, columns, rows, {gap, gap})`, `on_field(i, count, half, seed)` spread without two at the same spot, `along(a, b, metres, side)`. Add a center. `Room: {radius}` keeps ground free round a thing, decor with `Loose: {radius}` that would stand there leaves by itself.
