# 3D picking

Import `picking` from a scene under `scenes/`. Add `Pickable` to an entity with
a world-space `Transform3d`. The library also works without `physique`.

```ecs
use picking;

camera : Camera3d { position: {0,0,5} }
screen : Window { (View, camera) }
box : Cube {
    Pickable
    on PointerClick(e) { println("Hit at {e.distance} m"); }
}
```

## Rays

`raycast(origin, direction, limit)` returns the closest pickable surface within
the distance limit. The direction is normalized internally. Check
`hit.target != noPick` before using `hit.position`, `hit.normal` or
`hit.distance`. Use `raycastLayers(origin, direction, start, limit, mask)`
for a distance interval and a `RenderLayers` mask. A ray starting inside a
shape finds its exit. Non-pickable objects do not block rays.

The `Picking` phase updates the index before `Update` using the previous
presentation's transforms. Cast in `Update` before editing the scene.
Transform and membership edits made during `Update` are indexed next frame.
Queries share a reusable traversal stack and run serially.

An explicit `Collider` takes precedence. Its dimensions are in world units.
Otherwise a `SphereMesh` uses an ellipsoid and other meshes, custom ones
included, use their oriented bounding box. Parent transforms are not composed. Use
world-space camera and target poses.

## Mouse events

Each event carries `target`, `window`, `camera`, `screen` (logical pixels),
`button` (zero for hover), `position`, `normal` and `distance` (world space).
Use distinct `View.order` values for overlapping views. The top enabled view
under the pointer wins even when its ray misses. Set `PointerBlocked` on
the window while UI owns the pointer.

- `PointerEnter`, `PointerLeave` and `PointerMove` track hover.
- `PointerDown` captures one button per window. `PointerUp` goes to the
  captured entity. `PointerClick` requires release on the same target and
  camera without dragging.
- `PointerDragStart` fires at four logical pixels of displacement.
  `PointerDrag` and `PointerDragEnd` retain the captured target. Off target,
  the screen position updates and the last surface hit is retained.
- `PointerCancel` releases capture on focus loss, blocking or loss of the
  target. Event types have independent handler slots. Order handlers
  explicitly when they share state.

## Spatial index

The shared SIMD BVH4 has separate roots for physical bodies and extra
picking volumes. A physical target uses its existing leaf when the bounds
cover its displayed pose. Before physics registration or when interpolation
escapes the bounds, a temporary picking leaf takes precedence. The physics
solver never searches the picking root.
