# Navigation

```ecs
use navigation;

yard : Spatial { NavArea: {{10, 4}} }
Spatial { NavPath: {{5, 0}, {20, 0}} }
bridge : Spatial { NavPath: {{20, 0}, {20, 12}} NavGate: {false} }
guard : Spatial { Navigator: {2} NavGoal: {{20, 12}} KeepRight: {0.3} KeepSpace: {1} }
on Arrived(e) { println("home"); }
```

| Type | Use |
| --- | --- |
| `NavArea` | A rectangle crossed in a straight line: a room, a yard. Overlapping areas connect. |
| `NavPath` | A walkway between two points: a pavement, a corridor, a patrol. It connects to walkways its ends touch and to areas it enters. |
| `NavGate` | On an area or a walkway. Walkers wait before it while it is closed: a crossing, a drawbridge, a locked door. |
| `Navigator` | Walks its entity at `speed`. `layers` are the grounds it uses, `walked` counts the metres. |
| `NavGoal` | Where to go, in the plane of the parent, by the shortest way. With `reach` the walker stops that many metres from it. |
| `NavTrip` | Where the walker stands: `Arrived`, `Asking`, `Walking`, `AtGate` or `Lost`. Added by the library. |
| `KeepRight` | Metres to the right of a walkway, so two directions do not meet. |
| `KeepSpace` | Metres left behind a slower walker ahead. |
| `NavGround` | Beside a `HeightField` ([ground](../ground/README.md)): the faces up to `slope` (40°) are open ground, in squares of `cell` metres. Walkers keep `clearance` around blockers and follow the height of the relief. `lowest` closes the ground below a world height, such as the bed under a `Water` sheet: `NavGround: {lowest: -0.4}`. A goal there is off the ground. |
| `NavBlocker` | A rectangle of `size` that no walker crosses on a `NavGround`: a wall, a tree, a house. |

```ecs
use ground;
use navigation;

hill : Ground { size: {64, 64} NavGround: {} }
Cube { position: {0, 1, -4} scale: {1, 2, 30} NavBlocker: {{1, 30}} }
walker : Cube { position: {-15, 0, 0} Navigator NavGoal: {{15, 0}} }
```

Areas and walkways are placed by the transform of their entity. They must stay
parallel to the XZ plane, and areas aligned with the world axes. Put a `NavPath` in the prefab
of a house or a road and the map connects itself. `layers` separates kinds of
walkers. A `Navigator` beside the ground joins the closest one first. It walks
straight only when no ground holds the goal.

To walk up to a thing, give its own place and how close is enough:
`id.add(NavGoal, {to_xz(tree.position), 1.6})`. The thing may stand where no
one walks: the walker goes to the closest free place around it and stops as soon
as it is within `reach`, measured in a straight line, even through a thin wall.

Write or add `NavGoal` at any time: an equal value changes nothing. `Arrived(target)`
is sent once per goal. A walker that is `Lost` has no way to its goal and stays there
until the goal or the ground changes: give it something else to do in
`on enter NavTrip.Lost(id)`. At rest the game may write the rotation of the entity.
A prefab that binds to `NavTrip` must write it, as `NavTrip: NavTrip.Asking` when it
starts with a goal:
`Stride: {beat: bind if NavTrip == NavTrip.Walking { Navigator.walked*3.1 } else { 0 }}`.
Systems that write goals run `before NavNewGoals`.
Walkers follow the height of their ground, for steps and kerbs.

Areas, walkways and open ground connect to each other. The whole map is read again
when an area or a walkway appears, leaves or changes size (move one by replacing
it). When a blocker frees or takes a square, or after `GroundEdited`, only the
blocks of 16 by 16 squares it touches are. Walkers whose way knows none of the
cells that changed keep it. The others take theirs again from where they stand.

## How it works

| File | Holds |
| --- | --- |
| `ground.ecs` | What is walked on: areas, walkways, and open ground cut in sectors of 16 by 16 squares. |
| `graph.ecs` | The graph in contiguous arrays: convex cells and the doors between them. Only dirty sectors are cut again. |
| `routes.ecs` | One entity per destination, followed by all who go there (`NavFollows`). A single search, one core per route, gives the cells their way, as far as the walkers who ask. |
| `funnel.ecs` | The next straight stretch, pulled tight through the doors. |
| `navigation.ecs` | The walkers. None stores a route: each reads its next stretch. |
| `spacing.ecs` | `KeepSpace`. |

The cost follows the number of different destinations and how far their walkers
are, more than the number of walkers or the size of the ground.
