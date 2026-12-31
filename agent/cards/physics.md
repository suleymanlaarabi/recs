words: physique, physics, RigidBody, PhysicsBox, PhysicsBall, collision, impulse, gravity, bounce, ball, Solid, Collider, throw, fall
# Rigid bodies

```ecs
use physique;
tag Brick()
resource Tally(fallen: u32 = 0)
floor : PhysicsBox(at: {0, -0.5, 0}, size: {12, 1, 12}, kind: BodyType.Static) { friction: 0.8 color: #555b6e }
ball : PhysicsBall(at: {0, 5, 0}, radius: 0.5, mass: 2) { restitution: 0.7 color: #ff8035 }
prefab Block(at: Vec3) : PhysicsBox(at: at, size: {1, 0.5, 0.5}, mass: 1) { Brick color: #c44536 }
wall : Block(at: {2, 0.25, 0}) {}
system Kick { if key_pressed(Key.Space) { if let b = ball[RigidBody] { b.impulse += Vec3 {6, 2, 0}; } } }
on CollisionStarted(hit, brick: Brick, other: RigidBody) as Knock in Physics after SyncPhysics {
    if hit.speed > 3 { Tally.fallen += 1; }
}
```

- Write `RigidBody.position`, `velocity`, `impulse`, never `Transform3d` of a body: physics owns it.
- `Solid(size: ...) {}` is an invisible static box that follows its parent. `sensor: true` detects without blocking.
- Forces: a system `in Physics before StepPhysics`. Results: `in Physics after PublishPhysics`.
- Two colliders meet when each `layer` is in the `mask` of the other.
