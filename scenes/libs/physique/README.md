# Physique

In `scenes/<game>/main.ecs`, import the library once. It includes the engine,
a fixed 8 ms phase named `Physics`, the solver and transform sync.

```ecs
use physique;

screen : Window {
    title: "Bounce"
    cam : Camera3d { position: {0, 3, 10} look_at: {0, 2, 0} }
}
DirectionalLight { rotation: {-50deg, 30deg, 0} }
PhysicsBox(at: {0, -0.5, 0}, size: {12, 1, 8}, kind: BodyType.Static) {
    friction: 0.8
}
ball : PhysicsBall(at: {0, 5, 0}, radius: 0.5, mass: 2) {
    restitution: 0.75
    color: #ff8035
}
system Kick {
    if key_pressed(Key.Space) {
        if let b = ball[RigidBody] { b.impulse.y += 14; }
    }
}
```

Run the full game with `target/release/recs run scenes/demolition/main.ecs -O3`.
Move 75 blocks at least one metre in five shots. Red charges explode on impact.

## Compose a body

Any entity with both components participates, including invisible triggers.
Use full dimensions with `cuboid` and a radius with `sphere`.

```ecs
crate {
    RigidBody: {position: {1, 4, 0}, mass: 3}
    Collider: cuboid(Vec3 {1, 1, 2})
}
```

- Write world-space `RigidBody.position` and quaternion `rotation`. For rendered
  bodies, use a root or identity parent. Sync copies the pose to `Transform3d`.
  Render scale is independent. The prefabs set both sizes at creation.
- Dynamic bodies integrate `velocity` (m/s), `angular` (rad/s), `force` (N)
  and `impulse` (N·s). Mass is in kg. Force and impulse clear each step.
  Apply continuous forces in a system `in Physics before StepPhysics`.
- Kinematic bodies follow prescribed velocities. Static bodies stay fixed.
  Set `gravity` in m/s², per-body `gravity_scale`, or `physicsSpeed` (0.1–1).
- Set `sensor: true` on a prefab for overlap events without response.
  `on Collision(hit) as React in Physics after SyncPhysics` receives one event
  per touching pair per step. The normal points from `hit.a` to `hit.b`.
  `hit.speed` is the closing speed at the first contact in m/s. Check both
  handles and guard one-shot effects. Two non-dynamic solids skip collision.
- Boxes use oriented face and edge tests. The solver uses warm-started
  sequential impulses with 12 passes. Sleeping islands still report contacts.
  Collision detection is discrete. Keep travel per step small compared with
  the thinnest obstacle.
- Scratch storage is fixed at 512 bodies and 4096 contact points per step,
  including sleeping contacts. Exceeding either prints a diagnostic and stops.
  Adjust `BODY_LIMIT` and `CONTACT_LIMIT` together for denser scenes.
