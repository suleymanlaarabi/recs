# Dynamic meshes: plan and handoff

A program writes points and faces in ordinary buffers of a component. The engine finds the changes, sends them, and computes normals and bounds. The contract is in the [specification](rfc.md), measurements are in the [performance guide](performance.md#dynamic-meshes).

## Design

1. **`Buffer<T>` can be a struct field.** Its layout is owned, like a string: retain duplicates the elements, drop frees them. Every path that moves components already handled owned values.
2. **The compiler marks, the runtime compares.** A write through a `MeshData` sets a bit for its table (`Gen::mark_mesh`). A parallel loop sets it once, before it starts. The pass of the surfaces then compares the marked tables with the copy sent last, by pages of 256 items. Exact pages come from the comparison, so writes stay one store.
3. **Pages travel in the packet**, in the section `ENG_SHAPES`, which holds changes and is never replaced.
4. **The renderer owns a copy** and refills a lost device from it. It encodes the moved points and those that share a face with them. It uses the pipelines of the other meshes, without a new shader.
5. **Questions use an index that the component owns**, in the hidden buffer `__index`: boxes around 16 points and around 64 faces, in groups of 32. Writes set a second bit per table. The first question refreshes the index under a lock, later ones only read. It needs neither the renderer nor its copy, and a copied component starts without one. Two faces compute opposite values for a shared edge, so no ray passes between them.

6. **Shapes and entities are separate in the renderer.** `eng_dynamic` holds the tables of one `MeshData`, `eng_placed` one entity that draws it. `eng_finish_dynamics` joins them after each pass of the surfaces. A draw takes the entities of one shape, level and side of the faces.
7. **Blocks are boxes around 1,024 faces**, joined from the boxes of the pages of points they use. They are tested in the axes of the mesh, only for entities that cross the edge of a view.
8. **Levels keep the vertices and have their own faces** (`engine/simplify.c`). Points of one cell of a grid become the one nearest to their mean. Every face keeps its order of points, so a closed surface stays closed. A thread reads the tables of the renderer: `eng_cancel_levels` waits for it before a write. Runs that write an image wait for the thread, so an image is always the same.
9. **One compute shader bends points** (`shaders/deform.comp`). It writes ordinary vertices, one buffer per posed entity, so every pass keeps its pipelines. It runs only for poses or shapes that changed. Bounds come from the sphere of points that follow each bone.

Key places: `src/native/runtime/engine/dynamic.c`, `src/native/runtime/engine/simplify.c`, `src/native/runtime/meshes/query.c`, `Checker::check_component_buffers` in `src/semantic/body.rs`, `cli/tests/dynamic_meshes.rs`, `examples/dynamic-mesh.ecs`.

## Steps

- [x] 1. Buffers in components, `MeshData`, `DynamicMesh`, page updates, automatic normals, lights, shadows, bloom.
- [x] 2. `mesh_hit`, `mesh_near`, `mesh_bounds`, `view_ray`, and a sculpting editor in `examples/dynamic-mesh.ecs`.
- [x] 3. Instances that share one `MeshData` (`ShapeOf`), culling by block, levels of detail at rest.
- [x] 4. Deformation on the GPU: skeletons and sliders (`MeshPose`), and `examples/mesh-instances.ecs`.
- [x] 5. `uvs`, `.glb` files (`MeshFile`, `load_mesh`, `mesh_bone`), two-tone light (`Material.toon`, `shade`) and `Outline`.
- [x] 6. `scenes/studio`, a first editor in RECS after the swimwear studio of mz2.
- [x] 7. The [mesh toolkit](mesh-toolkit.md): tools, sliders of the figure, textures, transparency, undo and libraries.

## The studio

`figure.ecs` is the morphology of Rose from mz2, `design.ecs` holds what is saved and turns it into edges, `cloth.ecs` cuts and sews, `cords.ecs` lays strings and charms, `main.ecs` holds the window and the mouse. `tools/mz2-body.py` makes `body.glb` from an mz2 checkout: a dress form cut at the neck.

- The figure: the sculpt field of mz2 for a dress form, 24 sliders and 5 figures, plus the length of the legs. `Natural` is Rose as mz2 opens her. Compared with the Rust code at 13,230 points over the five figures, the largest gap is 0.002 mm. The drawn details of the skin are left out.
- The pieces come from settings with wide ranges. Top: coverage, neckline, gap, cup width, sides, lower edge, length, back. Bottom: waist, leg, front, back and the strip between the legs. Points moved by hand are offsets on top of them, and points can be added anywhere on an edge. The ends of a slider are only its usual range (see the rule for editors in `AGENTS.md`): cloth goes from the ankles to the cut of the neck, the strip between the legs down to 1 mm and less. Straps are a ribbon, a string, a chain, rings or beads, with their size, thickness, spacing, strands and color. Faces are split near the edges before the cut, so tips and hems are clean.
- One final form: the figure bends the written form, then the arms come down, and only then cloth, hems and cords are laid on it. No bones afterwards: bending a finished hem and its cloth apart made them cross under the arms.
- A cord is a line on the unrolled form between two places, edges, corners or charms, with bends. It is pulled short over the skin, smoothed, and its ends go to the closest place of the edge as worn or of the closing cord.
- An opening is measured on the form as worn, so a circle is round there. The edges are cut once; when the figure changes the piece is bent once and its openings are cut in the worn cloth, with `mesh_refine`. Measured on 2026-12-28 in turns with the version before, on the same loaded machine: 26 ms a frame instead of 35 with four openings on both sides, 18 instead of 22 without; about 15 and 11 when the machine is free. Its border follows the edges, or has its own width, material, color and ruffles. Where an opening reaches an edge, each keeps its part of the rim.
- Works: ten ideas and a random one, two pieces or one, ready-made straps and sides, free cords, laces, charms, cut-outs, ruffles, stockings, sleeves, sides that differ, five patterns, dots to drag, undo and redo, a piece copied between designs, several designs that save themselves. A click on a thing shows its settings alone. A file that cannot be read is kept and another design opens.
- Verified by scripted input and screenshots: each page, a dragged slider, a dragged dot, a bow, undo, an unreadable design, front, side and back.
- A frame takes about 12 ms at `-O3` while a slider of the figure moves: the sculpt of 18,483 points with their normals, both pieces, hems, cords and drawing. The field runs on `f32x8`, two points at once.

- Files: `main.ecs` is the window, `panel.ecs` the parts of the panel, `hands.ecs` the gestures, `state.ecs` what is shown and picked, `files.ecs` the designs, `placed.ecs` cords, pins and cut-outs as saved entities, `design.ecs` the settings of the pieces. `old_designs.ecs` converts designs from before those entities: delete it, with the last fields of `Design`, once none is left.

## Next action

Open items of the studio, by use: words on the cloth (strings give no access to their characters), export. Then head and hair as shapes of one file (`"body.glb#Hair"`).

## Known limits

- Changing `faces` or the number of points encodes the whole mesh again and rebuilds its adjacency.
- A mesh has one level at a time. A terrain around the camera is drawn at full detail where it is visible: split it into several meshes to use the levels.
- A posed entity has its own draw and its own vertices on the GPU, 16 bytes per point. It is culled as a whole.
- Normals of several sliders at once are a sum, exact for one slider. Bones turn the normals of the rest shape.
- Questions describe the rest shape, not the pose.
- Bones are not interpolated between the steps of a slower `cadence`.
- A mesh of N points and 2N faces takes 36 N bytes in the component, 36 N in the copy it is compared with, about 80 N in the renderer and 80 N on the GPU, which holds one copy per frame in flight. Buffers can reserve up to twice as much.
- A question reads the whole changed table again: a write of one point among a million costs about 0.5 ms at the next question.
- The index follows the order of `faces`. Faces scattered at random make every box large, and a ray then tests most of them.
- Compiled `mesh` shapes and primitives do not answer `mesh_hit`: the runtime keeps no triangles for them.
- A buffer of a returned value must be bound with `let` before it is read (`E306`).
- A saved component can hold buffers and entities only when it belongs to a saved prefab, not on a static entity.
- A `.glb` has one skeleton. Its pictures and animations are left out.
- `Outline` draws the mesh a second time and does not enter shadows.
- Transparent entities are sorted by their centers, each in its own draws. They cast full shadows. With `Bloom` in the program they mix in linear light, without it in the space of the window.
