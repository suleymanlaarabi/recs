words: state, transition, enter, exit, restart, pause, menu, round, end, resource, reset, slow, scale
# States, rounds and pause

A `resource enum` is one value for the whole game, in `game`. A `resource` holds the values of a module, and `reset()` gives them back. Other modules call `restart()` or `finish()` of `game`; they never write `transition` themselves.

```ecs
resource enum Phase { Ready, Playing, Over }
tag Round()
resource Match(left: u32 = 3)
resource Record(best: u32 = 0)
prefab Piece(at: Vec3) : Cube { Round position: at }
fn close() { Record.best = max(Record.best, Match.left); transition Phase.Over; }
fn again() { for id: entity, Round { id.despawn_tree(); } transition Phase.Playing; }
on enter Phase.Playing as Deal { Match.reset(); for i in 0..4 { spawn Piece(at: Vec3 {i as f32, 0.5, 0}) {}; } }
system Pause when Phase.Playing { if key_pressed(Key.P) { time.scale = if time.scale == 0 { 1 } else { 0 }; } }
system Tick when Phase.Playing { if Match.left == 0 { close(); } }
```

- The first variant is active at the start and its `on enter` runs then.
- `transition` applies when the system ends. Two different transitions in one wave stop the program.
- What a round spawns has the tag `Round` and is removed with its children. Each module resets its own resource and spawns again in an `on enter`: an entity written in the scene does not come back.
- `time.scale` stops or slows down everything that follows the time: motion, delays, `every`, libraries. It is not a state: it needs no `when`, and no clock of its own.
