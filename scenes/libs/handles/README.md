# Handles

Small things to drag in a 3D view.

```ecs
use handles;

wall : DynamicMesh { HandleWall }
knob : Sphere {
    Handle NoShadowCast scale: 0.02
    on HandleMoved(e) {
        let hit = mesh_hit(wall, copy(e.ray));
        if hit.hit { if let &mut t = e.target[Transform3d] { t.position = hit.position; } }
    }
}
```

- `Handle.hover` and `Handle.held` tell how to draw it.
- `HandleRemoved` is a click with the right button, `HandleReleased` the end of a drag.
- `handle_held` is true from the press. Give it to `Orbit.locked`.
- `handle_near` is true while the mouse is over a handle.
- Handles have positions in the world: poses of parents are not composed.
