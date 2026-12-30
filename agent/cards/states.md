words: state, transition, enter, exit, restart, pause, menu, round, end, scope, reset, slow, scale
# States, rounds and pause

A `state` is one value for the whole game, a `scope` is what starts again together. Both are in `game`. Other modules call `restart()` or `finish()` of `game`; they never write `transition` themselves.

```ecs
state Phase { Ready, Playing, Over }
scope Round;
mut left: u32 = 3 in Round;
mut best: u32 = 0;
prefab Piece(at: Vec3) : Cube { Round position: at }
fn close() { best = max(best, left); transition Phase.Over; }
fn again() { restart Round; transition Phase.Playing; }
on enter Phase.Playing as Deal { for i in 0..4 { spawn Piece(at: Vec3 {i as f32, 0.5, 0}) {}; } }
system Pause when Phase.Playing { if key_pressed(Key.P) { time.scale = if time.scale == 0 { 1 } else { 0 }; } }
system Tick when Phase.Playing { if left == 0 { close(); } }
```

- The first variant is active at the start and its `on enter` runs then.
- `transition` applies when the system ends. Two different transitions in one wave stop the program.
- `restart Round;` gives each `mut ... in Round` its first value and removes the entities with the tag `Round` and their children. What it removes is spawned again by an `on enter`: an entity written in the scene cannot have the tag.
- `time.scale` stops or slows down everything that follows the time: motion, delays, `every`, libraries. It is not a state: it needs no `when`, and no clock of its own.
