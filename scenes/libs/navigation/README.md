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
| `NavGround` | Beside a `HeightField` ([ground](../ground/README.md)): the faces up to `slope` (40°) are open ground, in squares of `cell` metres. Walkers keep `clearance` around blockers and follow the height of the relief. `lowest` closes the ground below a world height, such as the bed under a `Water` sheet: `NavGround: {lowest: -0.4}`. A goal there is off the ground. |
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

Areas, walkways and open ground connect to each other. The map is read again when
an area or a walkway appears, leaves or changes size (move one by replacing it),
when a blocker frees or takes a square, and after `GroundEdited`. Walkers then
take their way again from where they stand. `space` costs time only for walkers
that use it.

## How it works

| File | Holds |
| --- | --- |
| `map.ecs` | The map in contiguous arrays: convex cells, the doors between them, and the cell of each square of open ground. |
| `routes.ecs` | One field per destination: a single search gives every cell its way there, shared by all who go to it. The funnel algorithm pulls the way tight through the doors. |
| `navigation.ecs` | The walkers. None stores a route: at each turn it reads the next one from its field. |

The cost follows the number of different destinations more than the number of
walkers.
