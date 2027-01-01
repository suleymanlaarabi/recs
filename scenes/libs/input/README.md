# Input

```ecs
use input;

const JUMP = Action {Key.Space, Key.Enter};
system Move {
    let way = axis(ARROWS_OR_WASD);
    if pressed(JUMP) { ... }
}
```

An `Action` has up to four keys. `held`, `pressed` and `released` answer for any
of them. `axis(minus, plus)` gives -1, 0 or 1, and `axis(stick)` a `Vec2` at most
one unit long, from a `Stick` of four actions: `ARROWS`, `WASD`, `ARROWS_OR_WASD`
or your own.

`rebind(JUMP, any_key())` gives another key to every action with these keys,
`key_of(JUMP)` is the one to show, and `reset_keys()` goes back. To keep the
choice of each profile, import `bindings.ecs` beside `input.ecs` and call
`keep_keys()` once the player is done. It needs `use persist;`, which it imports.

The keys are places on the keyboard, not letters: `Key.W` is the key marked Z on
an AZERTY keyboard. Gamepads are not covered.

The buttons of the mouse are keys too: `Action {MOUSE + 1}` is the left one and
`MOUSE + 4` the first one on the side. `any_key()` also answers with them.
