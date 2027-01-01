words: state, transition, enter, exit, restart, pause, menu, round, end, resource, reset, slow, scale
# States, rounds and pause

A state is an `enum` field of a resource, changed by `transition`; the game's is in `game`. `reset()` gives a module's resource its first values back. Other modules call `restart()` or `finish()` of `game`; they never write `transition` themselves.

```ecs
enum PhaseState { Ready, Playing, Over }
resource Phase(state: PhaseState = Ready)
tag Round()
resource Match(left: u32 = 3)
resource Record(best: u32 = 0)
prefab Piece(at: Vec3) : Cube { Round position: at }
fn close() { Record.best = max(Record.best, Match.left); transition Phase.state -> Over; }
fn again() { for id: entity, Round { id.despawn_tree(); } transition Phase.state -> Playing; }
on enter Phase.state.Playing as Deal { Match.reset(); for i in 0..4 { spawn Piece(at: Vec3 {i as f32, 0.5, 0}) {}; } }
system Pause when Phase.state == Playing { if key_pressed(Key.P) { time.scale = if time.scale == 0 { 1 } else { 0 }; } }
system Tick when Phase.state == Playing { if Match.left == 0 { close(); } }
```

- The variant written in the resource is active at the start and its `on enter` runs then.
- `transition` applies when the system ends. Two different transitions in one wave stop the program.
- What a round spawns has the tag `Round`. Each module resets its resource and spawns again in an `on enter`: an entity written in the scene does not come back.
- `time.scale` stops or slows down everything that follows the time: motion, delays, `every`, libraries. It is not a state: it needs no `when`, and no clock of its own.
