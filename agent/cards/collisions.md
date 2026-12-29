words: overlap, touch, collect, pickup, bullet, projectile, hit test, bounce, paddle, brick, breakout, dodge
# Collisions without physics

A small arcade game needs no rigid bodies: compare positions.

```ecs
struct Ball(velocity: Vec2 = Vec2 {3, 5})
struct Box(half: Vec2)
event Struck(brick: entity)
query Boxes(id: entity, b: Box, at: Transform3d)
ball : Sphere { Ball scale: 0.4 }
paddle : Cube { Box: {{1, 0.2}} position: {0, -4, 0} scale: {2, 0.4, 0.4} }
system Fly for (t: Transform3d, b: Ball) {
    t.position += from_xy(b.velocity) * time.dt;
    if abs(t.position.x) > 6 { b.velocity.x = -b.velocity.x; t.position.x = clamp(t.position.x, -6, 6); }
    for id, box, at in Boxes {
        let d = t.position - at.position;
        if abs(d.x) < box.half.x + 0.2 && abs(d.y) < box.half.y + 0.2 {
            if abs(d.y) / box.half.y > abs(d.x) / box.half.x { b.velocity.y = if d.y > 0 { abs(b.velocity.y) } else { -abs(b.velocity.y) }; }
            else { b.velocity.x = if d.x > 0 { abs(b.velocity.x) } else { -abs(b.velocity.x) }; }
            emit Struck(id);
        }
    }
}
fn from_xy(v: Vec2) -> Vec3 { return Vec3 {v.x, v.y, 0}; }
```

- Set the sign of a velocity from the side of the contact. Only negating it makes the ball stick.
- One step must be shorter than the thinnest object: cap the speed, or move in a `phase` every 8 ms.
- For hundreds of bodies or stacks, use `physique`.
