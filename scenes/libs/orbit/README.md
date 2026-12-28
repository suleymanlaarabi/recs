# Orbit camera

```ecs
use orbit;

window : Window {
    camera : Camera3d { Orbit: {target: {0, 1, 0}, distance: 3} }
}
```

Drag to turn, drag the middle button to slide, use the wheel to come closer.
Presses on the interface never reach the camera. Set `Orbit.locked` while the
left button does something else, such as dragging a handle.
