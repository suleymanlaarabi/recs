# Navigation

```ecs
use navigation;

yard : Spatial { NavArea: {{10, 4}} }
Spatial { NavPath: {{5, 0}, {20, 0}} }
bridge : Spatial { NavPath: {{20, 0}, {20, 12}} NavGate: {false} }
guard : Spatial { Navigator: {goal: {20, 12}, speed: 2, keep: 0.3, space: 1} }
on Arrived(e) { println("home"); }
```

| Type | Use |
| --- | --- |
| `NavArea` | A rectangle crossed in a straight line: a room, a yard. Overlapping areas connect. |
| `NavPath` | A walkway between two points: a pavement, a corridor, a patrol. It connects to walkways its ends touch and to areas it enters. |
| `NavGate` | On an area or a walkway. Walkers wait before it while it is closed: a crossing, a drawbridge, a locked door. |
| `Navigator` | Walks its entity to `goal`, in the plane of its parent, by the shortest way. |

Ground is placed by the transform of its entity. It must stay parallel to the
XZ plane, and areas aligned with the world axes. Put a `NavPath` in the prefab
of a house or a road and the map connects itself. `layers` separates kinds of
walkers. A `Navigator` beside the ground joins the closest one first. It waits when
no way leads to the goal, and walks straight only when no ground holds the goal.

Write `goal` at any time. Read `arrived`, `waiting`, or `walked` for a stride:
`Stride: {beat: bind if Navigator.arrived { 0 } else { Navigator.walked*3.1 }}`.
Write `yaw` at rest. `keep` moves the walker to the right of a walkway, so two
directions do not meet. `space` keeps a distance to a slower walker ahead.
Walkers follow the height of their ground, for steps and kerbs.

A way is searched when the goal changes and at each corner, never per frame.
The ground is read again when an area or a walkway appears, leaves or changes
size. Move one by replacing it. `space` costs time only for walkers that use it.
