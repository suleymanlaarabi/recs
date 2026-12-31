words: tween, Tween, Play, Settled, std, track, animation, particles, ParticleEmitter, Trail, burst, SpawnParticleBurst, smoke, fire, flash, shake, feedback, juice
# Answers to an action: tweens and particles

Every action gets a visible answer from the object itself, in under 100 ms.

```ecs
use engine;
use std;
tag Target()
event Popped(target: entity)
bell : Sphere { Target color: #ffd166 }
chimney : Spatial { position: {3, 2, 0} ParticleEmitter: {color: #8d99ae, lifetime: 3, rise: 0.8, size: 0.3, end_size: 1.2} }
comet : Sphere { Trail: {color: #ff9f1c, lifetime: 1, width: 0.2} scale: 0.3 position: {-3, 2, 0} }
track Pulse -> Vec3 { 0ms: {1, 1, 1}, 80ms: {1.3, 0.8, 1.3}, 260ms: {1, 1, 1} ease Out }
system Ring { if key_pressed(Key.Space) { emit Popped {bell}; } }
on Popped(e) as Answer {
    e.target.add(Play<Transform3d.scale, Pulse>);
    e.target.add(Tween<Color>, {to: #ff6a20, over: 120ms, repeat: 2, back: true});
    emit SpawnParticleBurst {ParticleBurst {position: world_pose(e.target).position, count: 16, velocity: Vec3 {0, 2, 0}, spread: 1, acceleration: Vec3 {0, -5, 0}, lifetime: 0.4, color: #ffa440}};
}
```

- `Tween<Component.field>` goes from the value of the field to `to`. `Play<Component.field, Track>` gives it the values of a `track`. Both come from `use std;` and replace the motion that already runs on the field.
- Options: `ease: Ease.Out` (`Linear In Out InOut Smooth Elastic Bounce Step`), `delay`, `repeat` (0 never ends), `back`. `on Settled<Color>(e)` answers at the end.
- Never write a field in a system while a tween moves it.
- A motion that repeats is a `track`: `track Lift(cycle: 8s) -> f32 { 0s: 0, 3s: 2 ease Smooth, 6s: 0 }`, then `Lift(t)`.
