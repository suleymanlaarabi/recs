# First person

```ecs
use first_person;

screen : Window {
    eye : Camera3d { FirstPerson: {yaw: 30deg, turn: 2} position: {0, 1.7, 5} }
}
system Walk for (look: FirstPerson, t: Transform3d) after LookAround {
    t.position += rotation_y(look.yaw) * walk_input() * (4 * time.delta.seconds() as f32);
}
```

`LookAround` turns the camera while the left button is held, or always when
`Window.relative_mouse` is set. `turn` adds the arrow keys. Set `enabled` to
false to drive the rotation yourself. `walk_input()` reads WASD and ZQSD.
`fly_input()` reads WASD with Space and Ctrl. `key_axis(minus, plus)` makes an
axis from two keys. For collisions, use `Character` from `physique`.
