# 3D engine & `use physique;`

| Item | Key fields / defaults |
| --- | --- |
| `Spatial` | `Transform3d(position, rotation, scale = 1)`. Rotation triple = Euler `{pitch, yaw, roll}`. Scalar scale = uniform. |
| Primitives (`Mesh3d`, `color`) | `Cube` (`BoxMesh`), `Sphere` (`SphereMesh`, r .5), `Cylinder` (`CylinderMesh`, r .5, h 1 on Y), `Cone` (`ConeMesh`, tip +Y), `Torus` (`TorusMesh`), `TriangularPrism` (`TriangularPrismMesh`). Scale axis `0` hides mesh. |
| `Window` | `title, width, height, clear: Color, close_on_request = true`. Event `WindowCloseRequested(window)` (clear `close_on_request` in `Update` to cancel). |
| `Camera3d` | `fov_y_degrees 60, near .1, far 1000`. Looks down −Z, +Y up. Direct child of `Window` creates a full-window `(View, cam)`. |
| `(View, cam)` pair | `x y width height` (normalized, top-left), `order`, `layers`, `enabled`. Split-screen / minimap. |
| `DirectionalLight` | `color, intensity 1, priority 0, shadows false, ambient .25, shadow_distance 64, ambient_sky, ambient_ground` (tint shade: blue sky, warm ground). 2 cascades fading over last 10%. Shines along −Z. |
| `PointLight` / `SpotLight` | `color, intensity 1, range 6, priority 0`. Spot adds `outer_angle_degrees 60, shadows, volumetric 0..1` (4 beams/view, midpoint scattering). |
| `Bloom` | `color, intensity 1` (0..16) on a mesh entity. |
| `Visible` | `shown true`. Hides the entity and its descendants. |
| `Text3d` | `value, size 1, depth .1, color, align Center, spacing 0`. Faces +Z. |
| `Billboard` | `upright true, facing`. Turns +Z toward the first view. |
| `Water` | XZ sheet (`scale.x/z`): `shallow_color deep_color foam_color wave_height .04 wave_length 2 wave_speed 1 foam_width .08`. Depth-based shallows & contact foam; wave displacement fades 4–8 wavelengths from eye. |
| `ParticleEmitter` | `color lifetime 4 rise .6 drift_x drift_z spread .25 size .16 end_size 1 opacity .45 duty 1` (0 = hidden). World axes; Y scale multiplies travel/size. |
| `Fog` | `color, density .01, height 0`. Position Y = base; `height` = falloff upward, also gives the sky a gradient. Start at `density: 1.5 / view distance`, `color` = horizon, near `clear`. |
| `ContactShadow` | `radius .6, strength 1`. One on the sun: grounds objects, darkens corners. ~0.25 ms. |
| `ParticleVolume` | Weather, dust, fireflies: one entity, GPU only, never one entity per flake. `count velocity turbulence size stretch color opacity glow follow_view`. `scale` = box. |
| `ParticleShelter` | Box (`scale`) that volumes avoid. Child of a car or house keeps it dry. 16 nearest. |
| `Trail` | `color lifetime 2 spacing .12 width .1 end_width .7 foam false`. 32 distance-spaced points; jump ≥ 32 spacings resets. `foam: true` spreads horizontally and samples nearby `Water` waves. |
| Tags / layers | `NoShadowCast` (receives shadows only), `KeepAlive` (survives closing last window), `RenderLayers(mask: u64 = 1)`. |

- **Math (`inline const`):** `Vec2 Vec3 Quat` with `+ - * /`, `dot cross length normalize distance lerp smoothstep`, `q * v`, `q * r`, `conj axis_angle(axis, rad) rotation_y rotation_euler(p, y, r) look_at(eye, target, up) look_along(fwd, up) heading(Vec2) from_xz(v2, y) to_xz(v3) sin_cos(a).s/.c wrap_angle time_fraction(period_s)`.
- **Input:** `key_down`/`key_pressed`/`key_released` take `(Key.X)` (primary window, auto-handoff on close) or `(w, Key.X)`. `mouse_down`/`mouse_pressed`/`mouse_released` take `(w, MouseButton.Left|Middle|Right)`. For the 3D scene behind a UI use `scene_down/pressed/released` and `scene_wheel(w)`: controls keep what they take. Press and release can both be true in one tick; focus loss releases held keys/buttons.
- `Key` constants: `A`–`Z`, `Digit0`–`Digit9`, `F1`–`F12`, `Enter Escape Backspace Tab Space`, `Up Down Left Right`, `Home End PageUp PageDown Insert Delete CapsLock`, punctuation (`Comma Period Slash Minus Equals`...), `Numpad0`–`Numpad9`, `NumpadPlus`..., `LeftShift RightShift LeftCtrl RightCtrl LeftAlt RightAlt LeftSuper RightSuper`.
- **Reactive window components:** `window_input(w)` (`focused x y dx dy`) and `window_size(w)` (`width height pixel_width pixel_height`); `WindowInput` and `WindowSize` can also be read by `bind`/`changed`.
- `world_pose(id)` composes parents. `project_to_view(window,cam,p)` returns logical `.position`, `.depth`, `.status` (Visible/Outside/Behind/Unavailable). `use picking;` for raycasts.
- Audio embeds literal PCM16 WAV paths relative to their module. `emit PlaySound {"click.wav"};` for UI. Put `AudioListener` on the camera and `SpatialSound: {clip: "surf.wav", loop: true, gain_db: -6}` on a Spatial. See `examples/audio/`.
- Burst once with `emit SpawnParticleBurst {ParticleBurst {position: p, count: 16, velocity: {0,2,0}, spread: 1, acceleration: {0,-5,0}, lifetime: 0.4, color: #ffa440}};` in world units and seconds.

**Weather**

```ecs
snow : ParticleVolume { scale: {70, 40, 70} follow_view: true count: 26000 velocity: {0.9, -1.5, 0.3} turbulence: 0.6 size: 0.045 }
// Rain: count: 12000 velocity: {1, -14, 0} size: 0.02 stretch: 0.05 opacity: 0.6
// Fireflies (fixed box): count: 200 turbulence: 0.6 size: 0.1 color: #d0ff60 glow: 1
// Gust, without a jump: if let &mut v = snow[ParticleVolume] { v.velocity.x = 3; }
```
- Full example: `scenes/night-train/weather.ecs`, snowy slopes: `surface Mountain` in `terrain.ecs`.

**Field animation (`use std;`)**

```ecs
id.add(Tween<Transform3d.scale.y>, {to: 1.2, over: 160ms, ease: Ease.Out, delay: 20ms, repeat: 2, back: true});
track Pulse -> Vec3 { 0ms: {1, 1, 1}, 80ms: {1.3, 0.8, 1.3}, 260ms: {1, 1, 1} ease Out }
id.add(Play<Transform3d.scale, Pulse>);
on Settled<Transform3d.scale>(e) { e.target.despawn(); }
```
- Both are components: `remove` stops them, a query finds them, adding again starts again. The newest motion of a field replaces the others. `repeat: 0` never ends.
- Curves: `Linear`, `In`, `Out`, `InOut`, `Smooth`, `Elastic`, `Bounce`, `Step`. Your own type moves once `fn lerp(a: T, b: T, t: f32) -> T` exists. The fields move in the phase `Animation`, after `Update` and before rendering.

**Rigid-body physics (`use physique;` from `scenes/libs/physique`)**
- Includes `engine`, fixed 60 Hz `Physics` phase from `BeginPhysics` to `EndPhysics`, four solver substeps, sleeping, and box/sphere/capsule/cylinder collision.
- Prefabs: `PhysicsBox(at, size, kind, mass)` and `PhysicsBall(at, radius, velocity, mass)` (plus `friction`, `restitution`, `sensor: true`). Or compose `RigidBody` + `Collider: cuboid(size)` / `sphere(r)` / `capsule(r, h)` / `cylinder(r, h)`. `Collider` also has `enabled`, `layer` and `mask`.
- The pose of a body is its `Transform3d` on a root entity (writing it teleports), its speed is `Motion {velocity, angular}`. `Forces {force, impulse}` (N, N·s) clear each step. Scale time with `Physics.speed` (0.1–1) or set `gravity` / `gravity_scale`.
- Contact events (zero cost when unsubscribed): `CollisionStarted(hit)`, `CollisionStayed(hit)`, `CollisionEnded(hit)` — `hit.a`, `hit.b`, normal from `a` to `b`, pre-solve `hit.speed` (m/s).

**Surfaces**

```ecs
surface Rock(tint: Color = #707680, moss: f32 = 0.4) {
    let grain = fbm(p, 2);                                   // hills 2 units apart, about -1..1
    let top = smoothstep(0.5, 0.7, p.normal.y * moss + 0.2 * grain + 0.3);
    return Material { color: lerp(tint * (1 + 0.4 * grain), #4c6a34, top), bump: 0.12 * grain, roughness: 0.8 };
}
Sphere { Rock: {moss: 0.8} }                                 // component: systems can write its fields
mesh Tree() { Cylinder { Bark: {} } Cone { Leaf: {} color: #2c5a34 } } // constant on parts
```
- `p`: `position local normal color pixel distance time uv` (`uv`: the `uvs` of a dynamic mesh). `Material`: `color bump roughness 1 metallic sparkle glow toon shade limit rim alpha`. `alpha` under 1 shows what is behind, on dynamic meshes only. Pictures: field `base: Texture = "skin.png"`, then `sample(base, p.uv).color`, with a third argument to repeat it. `bump` is a height: keep it under a tenth of the pattern size.
- `noise(p, size)`, `fbm(p, size)`, `cells(p, size)` (cracks, pebbles), `detail(p, size)` fade with distance. Raw `noise(Vec3)` stretches patterns: multiply it by `detail`. Moving or rotating object: `let q = on_object(p);`.
- Combine: `let under = shade(Rock {}, p);`. Animate with `p.time`.
- Cost per pixel: `fbm` ≈ 5 `noise`, `cells` ≈ 1.5. Put what only shows sometimes behind `if`. Two `fbm` full screen ≈ 2 ms on an integrated GPU.
- A season, snow or wetness of the whole world: read the resource field in the body (`let white = smoothstep(0.5, 0.8, p.normal.y) * Weather.snow;`). One write changes every pixel: never loop over entities to repaint.
- `E348` = the GPU lacks it (64-bit numbers, text, recursion). The only world access is reading resource fields.
