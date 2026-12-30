words: state, transition, enter, exit, restart, pause, menu, round, end
# States and rounds

A `state` is one value for the whole game, in `game`. Other modules call `restart()` or `finish()` of `game`; they never write `transition` themselves. Each owner resets its own data in a named `on enter` handler.

```ecs
state Round { Ready, Playing, Paused, Over }
tag Piece()
mut left: u32 = 3;
fn close() { transition Round.Over; }
on enter Round.Playing as ResetLeft { left = 3; }
on exit Round.Playing as ClearPieces { for id: entity, Piece { despawn id; } }
system TogglePause {
    if key_pressed(Key.P) {
        if Round.Playing { transition Round.Paused; } else if Round.Paused { transition Round.Playing; }
    }
}
system Tick when Round.Playing { if left == 0 { close(); } }
```

- The first variant is active at the start and its `on enter` runs then.
- `transition` applies when the system ends. Two different transitions in one wave stop the program.
- Entering `Playing` from `Paused` also runs `on enter Round.Playing`: reset on another state (`Ready`) when the game has a pause.
