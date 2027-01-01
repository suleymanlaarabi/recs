words: navigation, Navigator, NavArea, NavPath, NavGate, walker, crowd, pathfinding, patrol, guard, npc
# Walking characters

```ecs
use navigation;
use characters;
yard : Spatial { NavArea: {{10, 6}} }
road : Spatial { NavPath: {{5, 0}, {14, 0}} }
guard : Figure(look: PEOPLE[3]) {
    Navigator: {2}
    NavGoal: {{12, 0}}
    KeepRight: {0.3}
    KeepSpace: {1}
    Stride: {beat: bind Navigator.walked * 3.1}
}
on Arrived(e) as TurnBack {
    if let &mut goal = guard[NavGoal] { goal.at = Vec2 {-goal.at.x, 0}; }
}
```

- `NavArea` is a room or a yard, `NavPath` a walkway that joins what its ends touch, `NavGate: {false}` closes one.
- Ground lies in the XZ plane, aligned with the axes. `NavGoal.at` is a `Vec2` of x and z in the plane of the parent.
- Write `NavGoal` or add it at any time. Its `reach` stops that many metres from it: use it to walk up to a thing that blocks its own place. `NavTrip` says where a walker stands: `Arrived`, `Asking`, `Walking`, `AtGate` (a closed gate), `Lost` (no way there, `on enter NavTrip.Lost(id)`). `KeepSpace` keeps a distance to the walker ahead.
- Nobody appears in view: people enter and leave through a door that hides them.
