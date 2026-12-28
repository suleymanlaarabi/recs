# Custom meshes

A `mesh` is one object made of parts. The compiler builds its geometry, five levels of detail and bounds. Nothing is generated while the game runs, so a mesh costs the same as a `Cylinder` per copy.

## Entity or part

**What moves, glows, lights up or is clicked alone is an entity. Everything else is a part of a mesh.** Combine both in a prefab:

```ecs
mesh Tower {
    Lathe { profile: [{0, 0}, {1, 0}, {0.7, 2.6}, {0, 2.6}] color: #f3e6cb }
    Cone { position: {0, 3, 0} scale: {1.7, 0.9, 1.7} color: #b5452f }
}
mesh Blades {
    for i in 0..4 {
        Spatial { rotation: {0, 0, i as f32 * 90deg} Cube { position: {0, 0.95, 0} scale: {0.2, 1.9, 0.06} } }
    }
}
tag Turning()
prefab Windmill : Spatial {
    Tower {}
    Blades { Turning position: {0, 2.3, 1.2} color: #fff8e8 }
}
```

A mesh is culled as a whole: make one per object, not one per building or street. A static prefab of colored primitives becomes a mesh by writing `mesh` for `prefab` and removing `: Spatial`.

## Loop

```sh
recs check game.ecs
recs mesh game.ecs 'Lamp(arms: 5)' -o /tmp/lamp.png
```

Read the PNG: four angles, then every level at the size where the game switches to it. Look for floating parts, holes and wrong proportions. Without a name it shows every mesh. The file needs `use engine;` but no `Window`. The report prints sizes, triangles per level and the most expensive parts with their lines.

## Recipes

Every part takes `position`, `rotation`, `scale`, `look_at`, `color`, `occlusion` and any `surface`. `Spatial { occlusion: 1 ... }` bakes the shade that colored parts cast on each other, free at run time. A part without `color` takes the `color` of the entity, white by default. Round parts pick their own number of sides. `facets: 6` forces a hexagon.

| Object | Part |
| --- | --- |
| Block, plank, soft crate | `Cube { scale: {2, 0.1, 1} bevel: 0.02 }` |
| Rod, ball, tip | `Cylinder`, `Sphere`, `Cone`: diameter 1 and height 1 on Y, centered, tip up |
| Tire, ring | `Torus`: lies in XZ, 1 wide, tube 0.25 thick |
| Ramp, gable | `TriangularPrism`: 1 high on Y, triangle in XZ pointing to +Z |
| Bottle, column, wheel, dome | `Lathe { profile: [{0, 0}, {0.3, 0}, {0.1, 0.6}, {0, 0.6}] curve: true }`: radius, height. A profile that ends on its first point makes a hollow ring |
| Gear, sign, arch, roof | `Extrude { outline: [{0, 0}, {2, 0}, {1, 1}] depth: 0.2 bevel: 0.02 }`: XY, centered on Z |
| Pipe, rail, handle, branch | `Sweep { path: [{0, 0, 0}, {0, 1, 0}, {1, 1, 0}] radius: 0.05 curve: true }` |
| Beam, gutter, tire | `Sweep { path: [...] outline: [...] closed: true }` |
| Spout, horn, tapered branch | `Surface { at: horn(u, v) }`, or a stretched `Cone` |
| Hull, wing, sail, terrain | `Surface { at: hull(u, v) }` with a `const fn` returning `Vec3`; `u` and `v` go from 0 to 1 |
| Rock, crystal, low-poly shape | `Polygons { points: [...] faces: [0, 1, 2, -1, 0, 2, 3] }`: counterclockwise from outside, `-1` ends a face. `colors: [...]`, one `Color` per point, blends (snow on rock) |
| Repeated group | another mesh as a part, or `Spatial { ... }` around parts |

- Points go in either direction, except in `Polygons`. Ends are closed. A `Surface` whose borders meet becomes a solid, any other shows both sides.
- A `Sweep` outline has Y up and X to the left of the path. `bevel` stays inside the given size.
- `curve: true` rounds the line through the points. `smooth: 0` shows flat faces, and `smooth: 60deg` hides sharper edges than the default 30 degrees.
- A `curve` has no sharp corner. Split a profile into two parts to keep one.
- Lists can be computed: `outline: [for i in 0..n * 4 { tooth(i, n) }]`.
- Declare parameters with `const` and use `u32` for counts: `mesh Gear(const teeth: u32 = 12)`, placed as `Gear(teeth: 8)`. The index of `for i in 0..n` is `u32`.
- A computed rotation is `rotation_euler(x, y, z)`, since only a literal `{x, y, z}` converts.
- Write `let r: f32 = if ...` in a `const fn`, since bare literals are `f64`.
- Stack with sizes: `Table { }  Lamp { position: {0, Table.max.y, 0} }`. `min`, `max` and `size` also work as `Lamp(arms: 5).size`.
- Inside a mesh, overlap parts by a centimeter so that they join: hidden triangles are removed. Never leave two colors in one plane. Warning `W209` gives the offset to apply.

A tapered tube, bent upward:

```ecs
const fn horn(u: f32, v: f32) -> Vec3 {
    let r: f32 = 0.2 * (1 - 0.8 * u);
    let turn = v * 360deg;
    return Vec3 {u + r * cos(turn) * -u, u * u + r * cos(turn), r * sin(turn)};
}
mesh Horn { Surface { at: horn(u, v) color: #e8dcc0 } }
```

## Limits

4,096 triangles and 1,024 parts per mesh, 256 different meshes. Curves use the budget that is left: a report near 4,096 is normal and more parts still fit, with fewer sides each. The error names the expensive part. Lower `facets` (round parts, `Lathe`, `Sweep`), or place it as a child in a prefab. A `Surface` with many folds costs the most and has no `facets`: use a `Sweep` or `Lathe` when one fits. Variants by `color` and transform are free, variants by parameter are new meshes.

At runtime `mesh_bounds(entity)` returns the local `min` and `max`. The mesh of a living entity cannot change: spawn another one. Tag an entity to query it, a mesh name is not a component.

## Shapes that change while the program runs

`mesh` is fixed at compile time. For terrain, sculpting, cloth or an editor, write a `DynamicMesh`:

```ecs
clay : DynamicMesh { color: #d8a080 }

system build in Startup {
    if let &mut m = clay[MeshData] {
        m.points.push(Vec3 {0, 0, 0}); m.points.push(Vec3 {1, 0, 0}); m.points.push(Vec3 {0, 1, 0});
        m.faces.push([0, 1, 2]);      // counterclockwise from outside
    }
}
system wave {
    let t = time.elapsed.seconds() as f32;
    if let &mut m = clay[MeshData] {
        parallel for i in 0..m.points.count { m.points[i].z = 0.1 * sin(m.points[i].x * 4 + t); }
    }
}
```

- Write only the points that move. The engine finds them, sends them and updates the normals around them. There is no upload call.
- Share points for a smooth surface, duplicate them for a hard edge. `m.colors` takes one color per point, or stays empty.
- Changing `faces` or the number of points encodes the whole mesh again. Moving points does not.
- To pick and brush, ask the mesh, then write:

  ```ecs
  let input = window_input(window);
  let hit = mesh_hit(clay, view_ray(window, window.camera, Vec2 {input.x, input.y}));
  if hit.hit {
      let brush = mesh_near(clay, copy(hit.position), 0.9);    // bind it, then read its buffers
      if let &mut m = clay[MeshData] {
          mut n: u32 = 0;
          while n < brush.points.count {
              let i = brush.points[n];
              m.points[i] = m.points[i] + hit.local_normal * (0.02 * (1 - brush.distances[n] / 0.9));
              n += 1;
          }
      }
  }
  ```

  Ask before you borrow `&mut` the `MeshData`: the questions read it. `examples/dynamic-mesh.ecs` is a small sculpting editor.
- Keep the rest shape in another component or global buffer when you deform from it: `m.points[i]` must be written at the loop index in `parallel for`.
- Order `faces` by place, in tiles rather than long rows: culling works on blocks of 1,024 faces.
- Draw one shape many times with `spawn MeshInstance { (ShapeOf, clay) position: at color: #80a0d8 };`. Change the shape with `e.add((ShapeOf, other))`.
- For characters and blended sliders, do not move the points yourself. Fill `m.bones`, `m.joints`, `m.weights` and `m.moves` once, then write a small `MeshPose` per entity: the GPU bends the points.

  ```ecs
  for sway: Sway, &mut pose: MeshPose {
      pose.bones[1].rotation = axis_angle(Vec3 {0, 0, 1}, sway.angle);   // local, from the parent bone
      pose.sliders[0] = 0.5;
  }
  ```

  `pose.bones` holds one transform per bone, positions included, or nothing for the rest pose. In a struct value a rotation is a `Quat`: use `axis_angle` or `rotation_euler`, not three angles. `examples/mesh-instances.ecs` shows all of it.
- Do not write topology by hand. On a `MeshData`, in a local or a component: `mesh_cut(&mut m, &keep)` with one number per point, `mesh_refine(&mut m, &near)` for smaller faces along that limit first, `mesh_relax`, `mesh_tube`, `mesh_append`, `mesh_rims`, `mesh_at(&m, &hit)`, `mesh_bake(&m, &pose)`; questions `shape_hit(&m, ray)`, `shape_near`, `shape_bounds`.
- Editors: `scenes/libs/curve` (smooth edges), `orbit` (camera), `handles` (points to drag), and `save.mark()/undo()/redo()/copy(id)` on `save` groups whose records hold buffers. What the user places is an entity: `persist Cord; persist CordItem;` saves the spawned instances, their buffers and the entities they name, and steps cover them. `scenes/studio` uses all of them. Buffers cannot be watched by `when changed`: count their edits in a global.
- Use `mesh` for shapes that never change: they are built at compile time.
