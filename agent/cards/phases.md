words: phase, every, after, before, order, delay, timer, cooldown, interval, periodic, duration
# Time, order and phases

```ecs
phase Sim every 16ms after Update
struct Horn(cooldown: duration = 250ms, ready_at: duration = 0ns)
struct Life(left: duration)
tag Loud()
system Blow for (g: Horn, t: Transform3d, Loud) {
    if key_down(Key.Space) && time.elapsed >= g.ready_at {
        g.ready_at = time.elapsed + g.cooldown;
        spawn Sphere { position: t.position scale: 0.2 Life: {1500ms} };
    }
}
system Expire in Sim for (id: entity, l: Life) {
    if l.left <= time.step { id.despawn(); } else { l.left -= time.step; }
}
system Drop every 2s after Blow { spawn Cube { position: {0, 5, 0} Life: {3s} }; }
```

- Clause order is fixed: `system Name in Phase for (...) every D when Cond after X before Y`.
- Two systems of a phase where one reads what the other writes need `after` or `before`. Source order means nothing.
- `time.dt` is the `f32` step of this system, `time.step` its `duration`, `time.elapsed` the clock, which `time.scale` stops. `d.seconds()` is `f64`.
- Read `key_pressed` in `Update`, never in a phase with a period: it would repeat.
- An effect that ends alone: `id.add(Slowed, {0.5}); id.add(Expires<Slowed>, {2200ms});` with `use std;`. `on Expired<Slowed>(e)` answers at the end.
