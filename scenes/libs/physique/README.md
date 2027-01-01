# Physique

In `scenes/<game>/main.ecs`, import the library once. It includes the engine,
a fixed 60 Hz phase named `Physics`, the solver and transform sync.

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
Use full dimensions with `cuboid`, a radius with `sphere`, and a radius and a
total height with `capsule` and `cylinder`. Both stand along local Y.

```ecs
crate {
    RigidBody: {position: {1, 4, 0}, mass: 3}
    Collider: cuboid(Vec3 {1, 1, 2})
}
```

- `enabled: false` takes a collider out of the simulation without removing it.
- Two colliders meet when each `layer` is in the other's `mask`. Both are bit
  sets. By default everything is on layer 1 and meets every layer.
- Write world-space `RigidBody.position` and quaternion `rotation`. For rendered
  bodies, use a root or identity parent. Publication captures both endpoints
  of each changed pose and selects the shortest rotation arc. `PresentPhysics`
  interpolates the snapshot on the CPU each render frame.
  Render scale is independent. The prefabs set both sizes at creation.
- Dynamic bodies integrate `velocity` (m/s), `angular` (rad/s), `force` (N)
  and `impulse` (N·s). Mass is in kg. Force and impulse clear each step.
  Apply continuous forces in a system `in Physics before StepPhysics`.
  Read completed poses and contacts `in Physics after PublishPhysics`.
  `StepPhysics` gathers the inputs of a step. An edit made to a velocity or
  pose while that step runs replaces its result for that field.
- Kinematic bodies follow prescribed velocities. Static bodies stay fixed.
  Set `gravity` in m/s², per-body `gravity_scale`, or `physicsSpeed` (0.1–1).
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

## Simulation cost

A step above 4,096 awake bodies plus constraints no longer runs in one frame.
`ContinuePhysics` advances its stages between two deadlines and the next
`StepPhysics` publishes the result. Poses, velocities and contact events then
arrive one step (16.7 ms) later. Smaller steps normally finish and publish in
their own tick. Steps return to a single tick below 2,048. Removing a body
during a spread step computes that step again, then disables spreading for
60 steps. `time.spent` limits the stages of each frame. The simulation keeps
real time: work that does not fit makes frames longer. The split between
frames never changes the result of a step.

A four-way AABB tree tests four child bounds together. Fat boxes reach ahead
along the motion. When at least one leaf in sixteen leaves its box, workers
rebuild the whole tree along a Morton curve. Otherwise the leaves are inserted
one by one. Workers search
updated leaves and refresh changed pairs. The main thread publishes results
in a fixed order. Each leaf links to all its fat-box neighbours, including separated pairs.
A dirty bit per candidate deduplicates work from both endpoints. Separate
touching and active bits preserve event delivery while bodies sleep.
Island roots keep circular member lists so cuts revisit only affected islands.
Box faces retain local anchors on both bodies. Partial faces also track
relative rotation so a box pivoting about an edge gets a new contact patch
when another corner reaches the surface. Sensors use exact overlap tests.

New stationary stacks distribute weight down gravity-aligned contact faces.
Each body must balance the incoming force and torque with nonnegative
pressures before its island can start asleep. If a point requires tension,
the solver removes it from the pressure fit and checks the remaining
footprint. The accepted pressures seed the first active solver step.

Resting bodies retain a separate equilibrium reference. A changed load
enters a queue through the incident contacts. A planar support can pass
pressure and friction to the bodies below while staying asleep if it
balances both force and torque. Losing the base can wake the whole stack
in one step. Sensors never transmit loads.

A failed sleeping boundary wakes its bodies between two substeps. They acted
as fixed supports during the finished substep and join the next one with their
retained contact impulses. Unsupported columns wake together. No substep is
computed twice, and a disturbance can cross at most a few contacts per step
unless supports are lost.
Sleeping bodies keep their BVH leaves and leave the dense integration list.
For headless measurements, read `phyAwake.count`, `phyVisits` and
`phyConstraints` after `PublishPhysics`. `phyVisits` counts queue visits
for the last computed step.

Soft Step runs four substeps per detection pass. Each substep applies forces,
warm starts the contacts, solves damped constraints, advances poses and
relaxes velocities. Each color groups independent contacts into eight-lane
packets by point count and writable endpoints. Bins retain full pages and
one partial tail. Deleting a contact fills its lane from the tail and repairs
the reverse lookup. Each changed lane refreshes its Jacobians and impulses.
The partition lists two rows per lane, with sentinels for static, kinematic,
sleeping and unused endpoints. Workers claim blocks of one color in any order
and start the next color once all blocks are done. The validated tables serve
all nine passes until membership, group ends or destination length changes.
Removing a dynamic edge marks its island for reconnection.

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
