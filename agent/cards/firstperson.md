words: first_person, FirstPerson, walk_input, look, fps, Character, CharacterController, jump, grounded, walk
# First person and walking bodies

```ecs
use physique;
use first_person;
screen : Window { (View, body.eye) relative_mouse: true }
ground : Cube { position: {0, -0.5, 0} scale: {20, 1, 20} Solid(size: {20, 1, 20}) {} }
body : Character(at: {0, 0.9, 0}, radius: 0.3, height: 1.8) {
    eye : Camera3d { FirstPerson position: {0, 0.75, 0} }
}
system Walk after LookAround {
    if let &look = body.eye[FirstPerson] {
        if let c = body[CharacterController] {
            c.walk = rotation_y(look.yaw) * walk_input() * 5;
            if key_pressed(Key.Space) && c.grounded { c.jump = 5; }
        }
    }
}
```

- `walk_input()` reads WASD and ZQSD. `LookAround` turns the camera with the mouse.
- `Character` slides along walls and climbs steps of 0.35 m. It needs colliders: `Solid(size: ...)` beside each mesh.
- Its position is the centre of the capsule. `world_pose(body).position` reads it. To teleport: `body[RigidBody].position`.
