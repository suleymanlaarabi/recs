# Physique

In `scenes/<game>/main.ecs`, import the library once. It includes the engine,
a fixed 60 Hz phase named `Physics` and the solver.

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
        if let push = ball[Forces] { push.impulse.y += 14; }
    }
}
```

Run the full game with `target/release/recs run scenes/demolition/main.ecs -O3`.
Move 75 blocks at least one metre in five shots. Red charges explode on impact.

## Compose a body

Any entity with a `Transform3d`, a `RigidBody` and a `Collider` participates,
including invisible triggers. `Motion` and `Forces` come by themselves to a body
that can move. Write them to give a first speed or push.
Use full dimensions with `cuboid`, a radius with `sphere`, and a radius and a
total height with `capsule` and `cylinder`. Both stand along local Y.

```ecs
crate : Spatial {
    position: {1, 4, 0}
    RigidBody: {mass: 3}
    Motion: {velocity: {0, 2, 0}}
    Collider: cuboid(Vec3 {1, 1, 2})
}
```

- `enabled: false` takes a collider out of the simulation without removing it.
- Two colliders meet when each `layer` is in the other's `mask`. Both are bit
  sets. By default everything is on layer 1 and meets every layer.
- The pose of a body is its `Transform3d`, in world space: use a root or identity
  parent. Writing it teleports. The engine draws the frames between two steps.
  Render scale is independent. The prefabs set both sizes at creation.
- `Motion` holds `velocity` (m/s) and `angular` (rad/s). `Forces` holds `force`
  (N) and `impulse` (N·s), for the next step only. Mass is in kg.
  Apply continuous forces in a system `in Physics before BeginPhysics`.
  Read completed poses and contacts `in Physics after EndPhysics`.
- Kinematic bodies follow prescribed velocities. Static bodies stay fixed.
  Set `gravity` in m/s², per-body `gravity_scale`, or `Physics.speed` (0.1–1).
- Set `sensor: true` on a prefab for overlap events without response.
  Two non-dynamic solids skip collision.
- Collision detection is discrete. Keep travel per step small compared
  with the thinnest obstacle.

## Attach colliders to a scene

`Solid` is an invisible box that takes the world pose of its entity through
every parent. Place it in a prefab next to the meshes it stands for.

```ecs
prefab Counter : Spatial {
    Cube { scale: {3, 1, 0.8} color: #d9bd92 }
    Solid(size: {3, 1, 0.8}) { layer: 2 }
}
prefab Lift : Spatial {
    Solid(size: {2, 0.2, 2}, kind: BodyType.Kinematic)
}
```

A static `Solid` is placed once. A kinematic one follows its parents each step
and pushes what it meets. It jumps without pushing past two metres in a step.
Add the `Attached` tag to any `RigidBody` and `Collider` for other shapes.
`MoveTo: {position, rotation}` sends a kinematic root body to a target in one
step with the matching velocity.

## Relief

A `HeightField` with `SolidGround` ([ground](../ground/README.md)) is a static
body on its own: boxes, spheres, capsules and cylinders meet its faces, and a
character walks it, without climbing faces steeper than it can stand on. Emit
`GroundEdited` after writing heights: the bodies over it wake.

## Characters

```ecs
player : Character(at: {0, 0.9, 0}, radius: 0.3, height: 1.8) {
    eye : Camera3d { position: {0, 0.8, 0} }
}
system Walk {
    if let c = player[CharacterController] {
        c.walk = {2, 0, 0};
        if key_pressed(Key.Space) && c.grounded { c.jump = 5; }
    }
}
```

The position is the centre of the capsule. Set `walk` in m/s. `jump` is a
takeoff speed that clears once used. The controller slides along walls, climbs
steps up to `step` (0.35 m), stands on slopes up to `slope` (50 degrees), rides
moving ground and pushes bodies lighter than `push` (60 kg). Read `grounded`
and `ground`. Characters need a collider to stand on.

## A step

`Physics` runs 60 times per second as a list of systems. Each does one thing to
all the bodies, and most of them share their work between all the cores.

| File | Systems, in order |
| --- | --- |
| `drive.ecs` | `BeginPhysics` (`MoveTo`), `CarryAttached` |
| `character.ecs` | `WalkCharacters`, `AimCharacters` |
| `bodies.ecs` | `WakeBodies`, `ReadBodies`: from the components to the columns of `Bodies` |
| `bounds.ecs` | `FindBounds`, `IndexBounds`: the tree of boxes |
| `pairs.ecs` | `CheckPairs`, `FindPairs`, `AddPairs`: the boxes that overlap |
| `manifold.ecs` | `TestPairs`, with `box.ecs`, `convex.ecs` and `terrain.ecs` |
| `islands.ecs`, `events.ecs` | `LinkContacts`, `NoteContacts`, `JoinIslands` |
| `rest.ecs` | `WakeUnloaded`, `SettleBodies` |
| `solver.ecs` | `PrepareSolver`, then four times the phase `Substep`: `PushBodies`, `MoveBodies`, `CheckSleepers`, `WakeLoaded`, `JoinWoken`, then `KeepImpulses` |
| `events.ecs`, `bodies.ecs` | `ReportContacts`, `WriteBodies`, `EndPhysics` |

A body keeps one row of `Bodies` for its whole life. Pairs, islands and packets
name it by this row, so nothing moves when another body leaves. The handler
`BodyDeparted` cuts its pairs and frees its leaf at once.

A whole step runs in one tick. With many thousands of awake bodies, the frame
of a step is longer than the others.

A four-way tree tests four child boxes together. Boxes reach ahead along the
motion. When at least one body in sixteen leaves its box, workers rebuild the
whole tree along a Morton curve. Otherwise the leaves are inserted one by one.
Separate marks for tested, touching and solved pairs skip what did not change.
Box faces retain local anchors on both bodies. Sensors use exact overlap tests.

New stationary stacks distribute weight down gravity-aligned contact faces.
Each body must balance the incoming force and torque with nonnegative
pressures before its island can start asleep. If a point requires tension,
the solver removes it from the pressure fit and checks the remaining
footprint. The accepted pressures seed the first active solver step.

Resting bodies retain a separate equilibrium reference. A changed load is
tested from the highest body down. A planar support can pass pressure and
friction to the bodies below while staying asleep if it balances both force
and torque. Losing the base can wake the whole stack in one step. Sensors
never transmit loads. A body that fails the test wakes between two substeps
and joins the next one with its retained contact impulses.

Each substep applies forces, warm starts the contacts, solves damped
constraints, advances poses and relaxes velocities. Each color groups
independent contacts into packets of eight by point count and writable ends.
Workers share the packets of one color, then start the next.

When the entire world sleeps, change queries watch for edits of the components.
Gravity and membership changes also resume simulation. Fixed sensor pairs with
stay subscribers keep stepping to deliver their events.
For headless measurements, read `Solver.awake.count`, `Pairs.order.count` and
`Support.constraints` after `EndPhysics`.

## Contact events

```ecs
on CollisionStarted(hit) as Begin in Physics after EndPhysics {}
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
on CollisionStayed(hit, charge: Charge, other: RigidBody) as Reimpact in Physics after EndPhysics {
    if hit.speed > 3 { detonate(charge); }
}
```

Filters test current membership at emission. Use an unfiltered end handler
to observe removal of a required component or entity. With no contact
subscribers, Physique skips contact history entirely.
