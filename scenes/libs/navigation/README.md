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
| `NavGround` | Beside a `HeightField` ([ground](../ground/README.md)): the faces up to `slope` (40°) are open ground, in squares of `cell` metres. Walkers keep `clearance` around blockers and follow the height of the relief. |
| `NavBlocker` | A rectangle of `size` that no walker crosses on a `NavGround`: a wall, a tree, a house. |

```ecs
use ground;
use navigation;

hill : Ground { size: {64, 64} NavGround: {} }
Cube { position: {0, 1, -4} scale: {1, 2, 30} NavBlocker: {{1, 30}} }
walker : Cube { position: {-15, 0, 0} Navigator: {goal: {15, 0}} }
```

Areas and walkways are placed by the transform of their entity. They must stay
parallel to the XZ plane, and areas aligned with the world axes. Put a `NavPath` in the prefab
of a house or a road and the map connects itself. `layers` separates kinds of
walkers. A `Navigator` beside the ground joins the closest one first. It waits when
no way leads to the goal, and walks straight only when no ground holds the goal.

Write `goal` at any time. Read `arrived`, `waiting`, or `walked` for a stride:
`Stride: {beat: bind if Navigator.arrived { 0 } else { Navigator.walked*3.1 }}`.
Write `yaw` at rest. `keep` moves the walker to the right of a walkway, so two
directions do not meet. `space` keeps a distance to a slower walker ahead.
Walkers follow the height of their ground, for steps and kerbs.

A way is searched once when the goal changes, then followed leg by leg, never per
frame. Areas, walkways and open ground connect to each other. The ground is read
again when an area or a walkway appears, leaves or changes size. Move one by
replacing it. A blocker can appear, move or leave at any time, and `GroundEdited`
reads the slopes again: only the walkers whose way crosses the change look for
another one. `space` costs time only for walkers that use it.
