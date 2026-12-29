words: Camera3d, camera, View, zoom, follow, minimap, split, look_at, orbit, shake
# Cameras

```ecs
tag Hero()
const OFFSET: Vec3 = Vec3 {0, 7, 8};
screen : Window { title: "View" size: {1280, 720} clear: #8ecae6
    cam : Camera3d { position: OFFSET look_at: {0, 0, 0} fov_y_degrees: 50 }
}
hero : Sphere { Hero }
map : Camera3d { position: {0, 40, 0} rotation: {-90deg, 0, 0} }
system ShowMap in Startup { screen.add((View, map), {x: 0.75, y: 0, width: 0.25, height: 0.25, order: 1}); }
system Follow {
    if let t = screen.cam[Transform3d] {
        let goal = world_pose(hero).position + OFFSET;
        t.position = lerp(t.position, goal, clamp(6 * time.dt, 0, 1));
    }
}
```

- A `Camera3d` directly in a `Window` fills it. A camera elsewhere needs the pair `(View, camera)`.
- `t.rotation = look_at(eye, target, Vec3 {0, 1, 0});` aims at a moving target.
- The center of the screen stays free. A camera that follows never jumps: `lerp` towards its goal, after the system that moves the target.
