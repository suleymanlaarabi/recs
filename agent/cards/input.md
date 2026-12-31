words: input, key, keyboard, keys, press, move, axis, arrows, jump, mouse, click, controls
# Keyboard and mouse

```ecs
use input;
const CALL = Action {Key.Space, Key.Enter};
tag Ship()
resource Radio(calls: u32 = 0)
screen : Window { cam : Camera3d { position: {0, 9, 6} look_at: {0, 0, 0} } }
ship : Cube { Ship }
system Steer for (t: Transform3d, Ship) {
    let way = axis(ARROWS_OR_WASD);
    t.position += Vec3 {way.x, 0, -way.y} * (5 * time.dt);
}
system Answer { if pressed(CALL) || mouse_pressed(screen, MouseButton.Left) { Radio.calls += 1; } }
```

- `axis(stick)` gives a `Vec2` at most one long, `y` up: the screen forward is `-z`.
- `held(a)`, `pressed(a)`, `released(a)` for an `Action`. Directly: `key_down(Key.A)`, `key_pressed`, `key_released`.
- `Key`: `A`..`Z`, `Digit0`..`Digit9`, `Up Down Left Right Space Enter Escape Tab LeftShift LeftCtrl`.
- `window_input(screen)` has `x y dx dy focused`, in logical pixels.
- Another module than `main` cannot name `screen`: use `mouse_ground(0)`, `mouse_held()` and `mouse_clicked()` of `arcade`.
- With a UI in front, use `scene_pressed(screen, MouseButton.Left)`: controls keep their own clicks.
