words: Vec3, Quat, rotation_y, rotation_euler, sin, cos, normalize, lerp, smoothstep, angle, orbit, math, turn
# Numbers, vectors and rotations

```ecs
const fn wave(t: f32) -> f32 { return 0.5 + 0.5 * sin(t * TAU); }
tag Planet()
struct Heading(yaw: f32 = 0)
earth : Sphere { Planet Heading }
system Orbit for (t: Transform3d, h: Heading, Planet) {
    let now = time.elapsed.seconds() as f32;
    h.yaw = wrap_angle(h.yaw + 45deg * time.dt);
    t.position = rotation_y(h.yaw) * Vec3 {4, 0, 0};
    t.position.y = lerp(0.5, 1.5, wave(now * 0.25));
    t.rotation = rotation_euler(0, now, 0);
}
```

- Nothing converts by itself: `mut t: f32 = 0;`, `n as f32`, `x as u32` (stops when it does not fit). `7 / 2` is 3.
- `rotation_y(a)`, `rotation_euler(x, y, z)`, `axis_angle(axis, a)`, `look_at(eye, target, up)`, `q * v`.
- `heading(dir: Vec2)` gives a yaw, `to_xz(v3)` and `from_xz(v2, y)` cross between ground and space.
- `clamp min max abs floor fract sqrt distance length dot cross smoothstep(a, b, x)`. No `tan`.
- These stop the program: `normalize` of zero, division by zero, an unsigned value below zero.
