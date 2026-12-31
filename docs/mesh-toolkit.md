# Mesh toolkit

Status: implemented, the [specification](rfc.md) is the contract. This page keeps the reasons and the measurements. It makes editors short and fast. "The studio" below is the editor it was written for, `scenes/studio`, deleted since.

## Principles

1. **A mesh is a value.** `MeshData` already works as a local and as a returned value. Tools take `&mut MeshData` and need no entity, no window and no handle.
2. **Points carry everything.** A tool that makes a point fills its normal, color, uv, joints and weights by itself. Programs never copy these tables by hand.
3. **Loops over triangles belong to the runtime, shapes belong to the program.** The program computes one number per point. The runtime does the topology.
4. **Nothing to invalidate.** Tools set the change bits that exist today. The engine compares and sends pages as before.
5. **Same input, same bytes**, for any number of threads.

## 1. Language: loops and buffers

```ecs
mut near: Buffer<u32> = [];              // a local, freed at the end of its block
for i in 0..m.points.count { ... }       // u32, the end is read once
for p in path { ... }                    // shared borrow of each element
for &mut p in path { p.width = 0.002; }
for i, p in path { ... }
path.append(&other);                     // one copy of memory
path.insert(at, stop);
path.remove(at);                         // keeps the order
path.swap_remove(at);                    // constant time
```

- `push` to the buffer inside its loop is a compile error. The body has no bounds check when the function cannot shorten the buffer.
- `append`, `insert` and `remove` are moves of memory. `append` of a buffer to itself doubles it.
- A function can borrow a buffer: `fn smooth(points: &mut Buffer<Vec3>)`.
- Buffers of one block keep no memory between calls. A hot path keeps a global and calls `clear()`, as today.
- Measured on 200,000 elements of a component buffer: 49 us with `for &mut x in b.v`, 82 us with `while`.
- The studio lost 119 lines. The same scripted session gives the same image, and its cuts take 134 ms instead of 230 ms.

## 2. Runtime: mesh tools

New file `src/native/runtime/meshes/tools.c`, linked only when used, like `meshes/query.c`.

| Call | Effect |
| --- | --- |
| `mesh_refine(&mut m, &near)` | `near: Buffer<bool>`, one value per point. Halves every side with an end that is true, for a finer cut there. |
| `mesh_cut(&mut m, &keep)` | `keep: Buffer<f32>`, one value per point. Keeps the part where it is positive, with new points on the limit. Drops unused points. |
| `mesh_rims(&m) -> MeshRims` | The open edges as loops: `points: Buffer<u32>`, `ends: Buffer<u32>`. |
| `mesh_relax(&mut m, &floor, rounds)` | Tight cloth. Every point goes to the middle of its neighbors, never below its `floor`. A rim relaxes along itself. |
| `mesh_tube(&mut m, &path, closed)` | Adds a tube. `path: Buffer<TubeStop>`. |
| `mesh_append(&mut m, &other)` | Joins two shapes. Tables missing on one side are filled with defaults. |
| `mesh_at(&m, hit) -> MeshPoint` | The point of a `MeshHit`, interpolated in its face, with joints and weights. |
| `mesh_bake(&m, &pose) -> MeshData` | The bent shape as a rest shape. |

```ecs
struct MeshPoint(position: Vec3, normal: Vec3, color: Color, uv: Vec2, joints: [u16; 4], weights: [f32; 4])
struct MeshFloor(position: Vec3, normal: Vec3, height: f32)
struct TubeStop(at: MeshPoint, width: f32, thick: f32)   // `width` lies on the surface, `thick` stands on it
```

- `shape_hit`, `shape_near` and `shape_bounds` take a `&MeshData`, so hidden entities made only for questions disappear.
- `Ray3d.inside` meets the back of the faces. The studio needs no reversed copy of the torso.
- Wrong lengths and numbers that are not finite stop with `R030`, like other meshes.

**Speed**

- `mesh_cut` is one linear pass. Shared sides use a flat hash table sized by the crossed faces.
- `mesh_relax` builds neighbors once as one flat table, then reads the old positions and writes the new ones.
- Measured at `-O3` with the profiler on: dragging a point of an edge costs 3.6 ms per frame, of which 2.4 ms cut, relax and hem the piece and 1.2 ms draw every cord and charm. The goal of 1 ms per piece is not reached. Half of the time is in `curve_at`, called for every point of the torso.

## 3. Shape: sliders and baking

`tools/mz2-body.py` writes silhouette fields (shoulders, waist, hips, legs, arms, height) as morph targets. `load_mesh` already turns them into `moves`. The dress form stays neutral: fields for intimate anatomy are not exported.

Sliders are free on the GPU. Sewing needs the bent shape on the CPU:

```ecs
torso = mesh_bake(&rest, &figure_pose);   // sliders, bones at rest
```

- `mesh_bake` uses the formula of `shaders/deform.comp`. A test compares both.
- Measured at `-O3` with the profiler on, for each step of a slider of the first studio, which had its sliders in the file: 1.4 ms to bake 18,483 points and cut the torso, then about 3.6 ms to sew both pieces and 1.7 ms for cords, charms and handles.
- During a drag of a slider the cloth is sewn again every frame. No second system of cloth sliders is needed.

## 4. Rendering

### Textures in surfaces

```ecs
surface Skin(base: Texture = "skin.png", folds: Texture = "folds.png") {
    let ink = sample(folds, p.uv).alpha;
    return Material {color: sample(base, p.uv).color, toon: 0.9, limit: ink - 0.5};
}
```

- `Texture` is a path checked and embedded by the compiler, like `MeshFile`. Equal files share one copy.
- `sample(texture, at, repeat) -> Texel(color, alpha)`. The level of detail comes from the slope of `p.uv`, taken once at the start of the shader. A `sample` inside an `if` is therefore correct.
- Masks live in `alpha`, which has no color curve. No option for linear colors is needed.
- One table of descriptors holds all textures: changing a texture is writing a number, and draws stay grouped.
- Images are stored as RGBA8 with all levels: 21 MB for 2048 by 2048. Compression is a later step, once a scene needs it.
- The CPU form reads the largest level.

### Toon and contours

| Addition | Effect |
| --- | --- |
| `Material.limit: f32 = 0` | Moves the edge of the shadow, -1 to 1. Drawn folds come from here. |
| `Material.rim: Color = #000000` | Light on the silhouette, in the light tone only. |
| `Outline.pixels: f32 = 1` | Least width on screen. Far contours stop breaking up. |

A contour of one pixel at least never thins, so nothing has to fade. The engine draws one sample per pixel.

### Transparency

`Material.alpha: f32 = 1`. The compiler sees which surfaces write it: only those leave the opaque pass, and other programs keep their shaders. Entities are sorted from back to front, back faces before front faces. Zero writes nothing, which gives lace.

## 5. Libraries

Written in RECS, in `scenes/libs/`.

**`curve`**: smooth through its points without overshooting them.

```ecs
struct Curve(points: Buffer<Vec2>, level: bool = false)  // level at both ends
fn curve_at(c: &Curve, x: f32) -> f32
fn curve_insert(c: &mut Curve, at: Vec2) -> u32
fn curve_move(c: &mut Curve, i: u32, to: Vec2, gap: f32)  // stays `gap` away from its neighbors
```

**`path`**: lines as `Buffer<TubeStop>`. `track_of` and `spot_at` give a place at a length, `path_even` smooths but keeps corners, `path_tighten` pulls a line over a surface, `lay_line` and `lay_ruffle` lay ribbons, chains, beads and ruffles along it. See its [README](../scenes/libs/path/README.md).

**`orbit`**: `Camera3d { Orbit: {target: {0, 1, 0} distance: 2.7} }`. Drag, wheel and pan, limits as fields.

**`handles`**: `Handle { position: at on HandleMoved(e) { ... } on HandleRemoved { ... } }`. Picks in pixels, respects a `HandleWall` that hides it. The globals `handle_held` and `handle_near` tell the camera to wait.

They need one fact from the UI: **who owns the mouse**. `scene_pressed(window, button)`, `scene_down` and `scene_wheel` answer only when no control took the event. This replaces `route_ui` and the invisible `canvas` of the studio. A press that starts in the scene stays there until its release.

## 6. Undo and several designs

```ecs
save Design {
    top: Piece, bottom: Piece,
    charms: Buffer<Charm> = [],
}

on Activate { save.mark(); cut_halter(); }     // a step begins here
system Keys { if key_down(Key.LeftCtrl) && key_pressed(Key.Z) { save.undo(); } }
on SaveRestored { touch_all(); }               // also after redo
```

- `save.mark()`, `undo()`, `redo()`, and `save.undo_count`, `save.redo_count` for buttons. Marks without a change since the last one add nothing.
- A step holds only the fields that changed. Together they stay under 16 MiB. `save.forget()` drops them.
- A buffer cannot be watched by `when changed`: a program counts its edits, as `charm_edits` in the studio.
- Save fields accept records with text and buffers, at any depth of records. `Piece` then holds its own `Curve`s and the flat list of points with `piece` and `edge` numbers disappears.
- `save.copy(id)` duplicates the active slot. With `save.at(i)` and `load`, a list of designs needs no other API.

## The studio after

```ecs
fn sew(piece: &Piece) -> MeshData {
    mut cloth = copy(torso);
    mut keep: Buffer<f32> = [];
    for p in torso.points {
        let a = angle_of(p);
        keep.push(min(curve_at(&piece.upper, a) - p.y, p.y - curve_at(&piece.lower, a)));
    }
    mesh_cut(&mut cloth, &keep);
    mesh_relax(&mut cloth, &off_skin(&cloth), 14);
    return cloth;
}
```

`cloth.ecs` keeps its shapes (angles, cords, bows) and lost its topology: 310 lines instead of 723.

## Order

Each step ends with the studio rewritten on it, a test, the RFC and a measurement.

- [x] 1. Loops and buffers. Helps every program, and the next steps are written with it.
- [x] 2. `mesh_cut`, `mesh_rims`, `mesh_relax`, `mesh_tube`, `mesh_append`, `mesh_at`, questions on `&MeshData`.
- [x] 3. `scene_*` input, then `curve`, `orbit`, `handles`.
- [x] 4. Undo, records with buffers in saves, several designs.
- [x] 5. `mesh_bake` and silhouette sliders.
- [x] 6. `Texture` and `sample`, `limit`, `rim`, contours.
- [x] 7. `alpha`. The studio does not use it.
- [x] 8. Several shapes per file, for a head and hair: `"body.glb#Hair"`. The studio has one shape and does not use it yet.

## Left out

- **Closures** (`mesh_cut(m, |p| ...)`): shorter, but a buffer of numbers can be filled in parallel, checked and reused.
- **A cloth simulation**: the relaxed shape is enough for design, instant and always the same.
- **A graph of modifiers**: it hides the cost and the order of the work. Functions show both.
