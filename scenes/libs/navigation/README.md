# Navigation

```ecs
use navigation;

Spatial {
    Spatial { NavArea: {{10, 2}} position: {5, 0, 0} }
    Spatial { NavArea: {{2, 10}} position: {9, 0, 5} }
    clerk : Spatial { Navigator: {goal: {9, 9}, speed: 2} }
}
```

`NavArea` is a rectangle on the XZ plane of its parent. Overlapping areas
connect. A `Navigator` uses the areas of its own parent that share a `layers`
bit, and walks straight when no area holds its goal. Write `goal` at any time.
Read `arrived`, and `walked` to drive a stride. Write `yaw` at rest.

A route is computed when the goal changes and at each corner, never per frame.
Each search scans every area of the world, so keep areas large and few.
Walkers do not avoid each other. Rotated areas are not supported.
