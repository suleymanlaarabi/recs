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
  bodies, use a root or identity parent. `SyncPhysics` copies the pose to
  `Transform3d` when `RigidBody` changes.
  Render scale is independent. The prefabs set both sizes at creation.
- Dynamic bodies integrate `velocity` (m/s), `angular` (rad/s), `force` (N)
  and `impulse` (N·s). Mass is in kg. Force and impulse clear each step.
  Apply continuous forces in a system `in Physics before StepPhysics`.
- Kinematic bodies follow prescribed velocities. Static bodies stay fixed.
  Set `gravity` in m/s², per-body `gravity_scale`, or `physicsSpeed` (0.1–1).
- Set `sensor: true` on a prefab for overlap events without response.
  Two non-dynamic solids skip collision.
- Collision detection is discrete. Keep travel per step small compared
  with the thinnest obstacle.

## Simulation cost

A dynamic AABB tree keeps padded bounds for each body. Pairs remain candidates
until a leaf is reinserted. A membership change rebuilds the tree because
dense query offsets can change. Bodies translating together can reuse contact
geometry while their relative displacement, orientations and shapes stay fixed.
For small relative translations of unrotated boxes, the detector can update
four face contacts from the new overlap rectangle. It checks the separating
axes and falls back to clipping when the supporting face changes or the
rectangle is too narrow.

Box contacts retain up to four points. The warm-started solver groups points
by pair and runs 3 to 12 passes per connected island. It stops early when
normal and friction corrections, measured with the effective mass at each
point, fall below 0.002 m/s across a pass. After three passes, a pair can
skip a pass when neither dynamic body has received a correction of at least
0.0002 m/s in the previous or current pass. A correction wakes neighbouring
pairs through the shared body. Contact order
and convergence can affect trajectories in stacks and impacts.

When the entire world sleeps, RECS change queries watch for body and collider
edits. Gravity and membership changes also resume simulation. Fixed sensor
pairs with stay subscribers keep stepping to deliver their events.

## Contact events

```ecs
on CollisionStarted(hit) as Begin in Physics after SyncPhysics {}
on CollisionStayed(hit) as Stay in Physics after Begin {}
on CollisionEnded(hit) as EndContact in Physics after Stay {}
```

A touching pair starts once, regardless of the number of manifold points.
Each subsequent active step reports a stay. Sleeping pairs retain their
contact without stays. Waking resumes stays. Separation or removal ends
the pair once, using its last contact data. Either handle may then be stale.
The normal points from `hit.a` to `hit.b`. The first point's pre-solve
closing speed is `hit.speed` in m/s.

Use component filters to receive just the matching pairs in either order.
For example, Demolition checks both starts and stays because an existing
contact can become a fast impact. The payload retains the original normal.

```ecs
on CollisionStayed(hit, charge: Charge, other: RigidBody) as Reimpact in Physics after SyncPhysics {
    if hit.speed > 3 { detonate(charge); }
}
```

Filters test current membership at emission. Use an unfiltered end handler
to observe removal of a required component or entity. With no contact
subscribers, Physique skips contact history entirely.
