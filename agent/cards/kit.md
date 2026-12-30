words: kit, move, goal, touch, bullet, projectile, life, damage, route, path, board, grid, cell, tile, chance, random, build, turn, crowd, chase, target, shop, factory
# `kit`: bricks to combine, for any kind of game

```ecs
use kit;
use ui;
tag Foe()
struct Gun(reach: f32 = 5)
struct Spawner(left: u32 = 12)
prefab Beast : Sphere { Foe Health: health(3) Touch: {0.4, 1, 0} Walk: {2} Walked LifeBar(height: 1) {} }
prefab Dart : Sphere { Projectile Walk: {14} scale: 0.2 }
gate : Stop { Paved Spawner Dice: {7} position: {-8, 0, 0} }
home : Stop { Paved (After, gate) position: {8, 0, 0} }
tower : Cylinder { Gun position: {0, 0.5, 0} }
system Send every 900ms {
    for id: entity, &mut s: Spawner, &mut d: Dice, &t: Transform3d where s.left > 0 {
        s.left -= 1;
        spawn Beast { (Heads, id) position: t.position + Vec3 {0, 0, between(&mut d, -0.3, 0.3)} };
    }
}
system Shoot every 500ms {
    for g: Gun, &t: Transform3d {
        if let foe = first for foe: entity, &at: Transform3d, &w: Walked, Foe where distance(at.position, t.position) < g.reach by -w.metres {
            spawn Dart { (Chases, foe) position: t.position + Vec3 {0, 1, 0} };
        }
    }
}
on Caught(c) as Prick { emit Harm(c.target, 1); }
on Killed(k) as Fall { despawn_tree(k.target); }
on RouteEnded(r) as Escape { despawn_tree(r.walker); }
```

- `Velocity: {{4, 0, 0}}`, `Gravity: {18}`, `Drag: {1}`.
- `Walk: {speed, turn}`, with one of: `Goal: {at, within}`, which leaves on arrival with `Reached(target)`; `(Chases, prey): {within}`, which ends with `Caught(hunter, target)`; `(Follows, leader): {gap}`, for ever; `(Heads, mark)` on a route. A `Projectile` leaves when it has nothing to chase.
- A route is made of `Stop`s: `(After, previous)`. Two stops after one make a fork: a switch only adds or removes `Closed` on them. A stop after two joins their ways, `(After, a) (After, b)`. A loop puts the first after the last. `Passed(walker, mark)`, `RouteEnded(walker, mark)`. `Walked` counts metres. `Paved: {width, color}` draws it. `route_gap(at)`: metres to the closest route.
- `Touch: {radius, layer, mask}`: `on Touched(hit, d: Dart, f: Foe)` once per contact, then `Parted(a, b)`. While they touch: `for id: entity, (Touching, = zone)`. `mask: 0` when only others look for it. `Crowded` keeps a crowd apart.
- `Health: health(3)`, `emit Harm(id, 1)`, `emit Heal(id, 1)`, then `Harmed(target, amount)`, and `Killed(target)` once. `Regen: {1}`, `Grace: {500ms}` between two wounds, `id.add(Invulnerable) for 3s;`. `LifeBar(height, color) {}` is a child.
- `Board(wide, deep, size) {}` makes `Tile {x, z}` entities. What stands on one: `(On, tile)`. Neighbors: `for next: entity, (Beside, = tile)`. With `Exit` on goals and `Wall` on obstacles, each tile has `Steps.count` and `(Leads, next)`. Tiles of one `Suit: {kind}` that join share a head: `Cluster.size`, `for t: entity, (Joined, = head)`.
- `Dice: {seed}` on what draws: `roll(&mut d)`, `between(&mut d, a, b)`, `pick(&mut d, count)`.
