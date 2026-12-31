# Building scenes

## Scenes, prefabs & behavior kits

- Scene entries have no commas. Record initializers use commas (all positional or all named). Put relation pairs **before** scalar props: `{ (DrivenBy, self) scale: 0.3 }`.
- Nesting adds `ChildOf` and makes transforms parent-relative. `a.b.c` is a static path. Scene `for i in 0..N`, `for s in [-1, 1]`, `for v in CONST`, and `if const_cond` run at compile time (entities only).
- `with Tag, Comp: {...} { ... }` applies defaults to direct children. `expose Comp.field as name` and `expose optional Comp.field as name` define prefab APIs. `expose label.value as text` opens a property of the named child `label : Text {}`. Inside a prefab, `self` is the instance root; `on Event(e) { ... }` handles `e.target == self`.
- Split larger games into modules sharing one scope: `main.ecs`, `kit.ecs`, `level.ecs`, `combat.ecs`, `hud.ecs`.

```ecs
// Pure ECS behavior kit (pattern from scenes/port-soleil/kit.ecs): one component + one system each
struct Signal(value: f32 = 0)
struct Cycle(period: f32, offset: f32 = 0)
struct Slide(by: Vec3, base: Vec3 = Vec3 {})
struct Lit(bright: Color, dim: Color, glow: f32, start: f32, end: f32 = 1e30, active: bool = false)
relation DrivenBy() exclusive

prefab Box(from: Vec3, to: Vec3) : Cube { position: (from + to) * 0.5  scale: to - from }
prefab Gate : Spatial {
    Signal  Cycle: {period: 6}
    for side in [-1, 1] { Box(from: Vec3 {side * 3 - 0.3, 0, -0.3}, to: Vec3 {side * 3 + 0.3, 4, 0.3}) {} }
    door : Cube { (DrivenBy, self) position: {0, 2, 0} scale: {5.4, 4, 0.2} color: #7e4c2c Slide: {{0, 4, 0}} }
    lamp : Sphere { (DrivenBy, self) position: {0, 4.5, 0} scale: 0.4 color: #334433 Bloom: {intensity: 0}
                    Lit: {bright: #55ff88, dim: #334433, glow: 2, start: 1, end: 4} }
}

system CapturePoses in Startup { for p: Transform3d, &mut s: Slide { s.base = p.position; } }
system DriveCycles {
    let now = time.elapsed.seconds();
    for &mut s: Signal, c: Cycle { s.value = ((now + c.offset as f64) % c.period as f64) as f32; }
}
system SlideParts after DriveCycles {
    for &mut t: Transform3d, s: Slide, sig: Signal of DrivenBy {
        t.position = s.base + s.by * smoothstep(0, 1, clamp(sig.value, 0, 1));
    }
}
system SwitchLamps after DriveCycles {
    for id: entity, &mut m: Lit, sig: Signal of DrivenBy {
        let on = sig.value >= m.start && sig.value < m.end;
        if on == m.active { continue; }                    // trigger tween only on edge change
        m.active = on;
        id.add(Tween<Bloom.intensity>, {to: if on { m.glow } else { 0 }, over: 90ms, ease: Ease.Out});
        id.add(Tween<Color>, {to: if on { m.bright } else { m.dim }, over: 90ms, ease: Ease.Out});
    }
}
```

Animate the root `Spatial` to move a whole assembly in one write. Writing an equal value does not trigger `changed` or GPU uploads.

## Surfaces (z-fighting)

Two faces that share a plane, face the same way and overlap flicker as torn triangles. This is the most common defect in generated scenes. A scene change is finished only when `recs surfaces` reports no visible conflict that you introduced.

- **Stacked parts never share a side.** A worktop, lid, cap or sill on a base must overhang it or sit inside it by at least 1 cm on *all four* sides. Compare `position ± scale/2` on X, Y and Z, not only on the side you look at.
- **Stacked parts touch, they do not interpenetrate.** Start the top part where the base ends: `top.y - top.h/2 == base.y + base.h/2`. Faces that touch back to back are safe.
- **Overlays need clearance.** Trim, labels, stripes and toppings stand at least 5 mm proud of their support, and their ends stop at least 1 cm short of its ends. Never give an overlay the same length as its support.
- **Repeated parts tile without overlap.** Set `scale` equal to the step, or leave a gap. A step of 1.42 with a 1.41 cube is fine, a 1.45 cube is not.
- **Swap states, do not stack them.** Raw and baked, empty and full: use exclusive `Visible` ranges, or different sizes when both show.

```ecs
// Wrong: both parts are 1.41 wide and overlap on Y, so their ends flicker.
Cube { position: {0,0.54,0} scale: {1.41,1.08,1.23} color: GREEN }
Cube { position: {0,1.08,0} scale: {1.41,0.12,1.34} color: CREAM }
// Right: the top starts at 1.08 and overhangs on every side.
Cube { position: {0,0.54,0} scale: {1.35,1.08,1.23} color: GREEN }
Cube { position: {0,1.14,0} scale: {1.41,0.12,1.34} color: CREAM }
```

## Readable colors

- **A part never has the color of what it rests on.** Toppings, buttons, labels and trims differ from their support in lightness, not only in hue. Give repeated pieces two close shades.
- **Light every interior.** A roof blocks the sun, and `ambient` alone gives every face of an object the same shade. Put a `PointLight` in the visible lamps, then look at the room from the player's height.

## Living scenes

- **Nobody appears or vanishes in view.** Characters enter and leave through a door that hides them, and keep a life between two uses: home, errands, waiting, the way back. Never teleport or wrap a visible actor.
- **Walk where people walk.** Follow pavements and crossings, keep right, yield to cars and to the person in front. See `scenes/pizza/streets.ecs` and `customers.ecs`.

## Cheap scene updates

- Setting one mesh axis of `scale` to `0` hides it without a structural command.
- Changing only `Color` or `Bloom` restyles in place without rebuilding meshes.
- Compute static data with `const fn` and `[for i in 0..N { ... }]`.
