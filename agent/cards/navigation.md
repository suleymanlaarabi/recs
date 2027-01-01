words: navigation, Navigator, NavArea, NavPath, NavGate, walker, crowd, pathfinding, patrol, guard, npc
# Walking characters

```ecs
use navigation;
use characters;
yard : Spatial { NavArea: {{10, 6}} }
road : Spatial { NavPath: {{5, 0}, {14, 0}} }
guard : Figure(look: PEOPLE[3]) {
    Navigator: {goal: {12, 0}, speed: 2, keep: 0.3, space: 1}
    Stride: {beat: bind Navigator.walked * 3.1}
}
on Arrived(e) as TurnBack {
    if let n = guard[Navigator] { n.goal = Vec2 {-n.goal.x, 0}; }
}
```

- `NavArea` is a room or a yard, `NavPath` a walkway that joins what its ends touch, `NavGate: {false}` closes one.
- Ground lies in the XZ plane, aligned with the axes. `goal` is a `Vec2` of x and z in the plane of the parent.
- Write `goal` at any time. `reach` stops that many metres from it: use it to walk up to a thing that blocks its own place. Read `arrived`, `walked`, `waiting` (a closed gate), `lost` (no way there). `space` keeps a distance to the walker ahead.
- Nobody appears in view: people enter and leave through a door that hides them.
