words: tween, animation, play, particles, ParticleEmitter, Trail, burst, SpawnParticleBurst, smoke, fire, explosion, flash, shake, feedback, juice
# Answers to an action: tweens and particles

Every action gets a visible answer from the object itself, in under 100 ms.

```ecs
tag Target()
event Popped(target: entity)
bell : Sphere { Target color: #ffd166 }
chimney : Spatial { position: {3, 2, 0} ParticleEmitter: {color: #8d99ae, lifetime: 3, rise: 0.8, size: 0.3, end_size: 1.2} }
comet : Sphere { Trail: {color: #ff9f1c, lifetime: 1, width: 0.2} scale: 0.3 position: {-3, 2, 0} }
animation Pulse {
    keyframes Transform3d.scale { 0ms: {1, 1, 1}, 80ms: {1.3, 0.8, 1.3}, 260ms: {1, 1, 1} ease EaseOut }
}
system Ring { if key_pressed(Key.Space) { emit Popped(bell); } }
on Popped(e) as Answer {
    play(e.target, Pulse);
    tween(e.target[Color], to: #ff6a20, over: 120ms, repeat: 2, ping_pong: true);
    emit SpawnParticleBurst(ParticleBurst {position: world_pose(e.target).position, count: 16, velocity: Vec3 {0, 2, 0}, spread: 1, acceleration: Vec3 {0, -5, 0}, lifetime: 0.4, color: #ffa440});
}
```

- A tween replaces the one that already runs on the field. Curves: `Linear EaseIn EaseOut EaseInOut Smooth Bounce Elastic`.
- Never write a field in a system while a tween moves it.
- A motion that repeats is a `track`: `track Lift(cycle: 8s) -> f32 { 0s: 0, 3s: 2 ease Smooth, 6s: 0 }`, then `Lift(t)`.
