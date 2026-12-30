words: bounce, paddle, brick, breakout, pong, box
# Bouncing on boxes without physics

For contacts between round things use `Touch` of `kit`. A box also gives the side of the contact:

```ecs
struct Ball(velocity: Vec3 = Vec3 {3, 5, 0})
struct Box(half: Vec2)
event Struck(box: entity)
ball : Sphere { Ball scale: 0.4 }
paddle : Cube { Box: {{1, 0.2}} position: {0, -4, 0} scale: {2, 0.4, 0.4} }
system Fly for (t: Transform3d, b: Ball) {
    t.position += b.velocity * time.dt;
    for id: entity, &box: Box, &at: Transform3d, !Ball {
        let d = t.position - at.position;
        if abs(d.x) > box.half.x + 0.2 || abs(d.y) > box.half.y + 0.2 { continue; }
        if abs(d.y) / box.half.y > abs(d.x) / box.half.x { b.velocity.y = if d.y > 0 { abs(b.velocity.y) } else { -abs(b.velocity.y) }; }
        else { b.velocity.x = if d.x > 0 { abs(b.velocity.x) } else { -abs(b.velocity.x) }; }
        emit Struck(id);
    }
}
```

- Set the sign of a velocity from the side of the contact. Only negating it makes the ball stick.
- One step must be shorter than the thinnest object: cap the speed, or move in a `phase` every 8 ms. For stacks, use `physique`.
