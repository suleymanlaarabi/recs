# Dynamic meshes: plan and handoff

A program writes points and faces in ordinary buffers of a component. The engine finds the changes, sends them, and computes normals and bounds. The contract is in the [specification](rfc.md), measurements are in the [performance guide](performance.md#dynamic-meshes).

## Design

1. **`Buffer<T>` can be a struct field.** Its layout is owned, like a string: retain duplicates the elements, drop frees them. Every path that moves components already handled owned values.
2. **The compiler marks, the runtime compares.** A write through a `MeshData` sets a bit for its table (`Gen::mark_mesh`). A parallel loop sets it once, before it starts. The pass of the surfaces then compares the marked tables with the copy sent last, by pages of 256 items. Exact pages come from the comparison, so writes stay one store.
3. **Pages travel in the packet**, in the section `ENG_SHAPES`, which holds changes and is never replaced.
4. **The renderer owns a copy** and refills a lost device from it. It encodes the moved points and those that share a face with them. It uses the pipelines of the other meshes, without a new shader.
5. **Questions use an index that the component owns**, in the hidden buffer `__index`: boxes around 16 points and around 64 faces, in groups of 32. Writes set a second bit per table. The first question refreshes the index under a lock, later ones only read. It needs neither the renderer nor its copy, and a copied component starts without one. Two faces compute opposite values for a shared edge, so no ray passes between them.

Key places: `src/native/runtime/engine_dynamic.c`, `src/native/runtime/mesh_query.c`, `Checker::check_component_buffers` in `src/semantic/body.rs`, `cli/tests/dynamic_meshes.rs`, `examples/dynamic-mesh.ecs`.

## Steps

- [x] 1. Buffers in components, `MeshData`, `DynamicMesh`, page updates, automatic normals, lights, shadows, bloom.
- [x] 2. `mesh_hit`, `mesh_near`, `mesh_bounds`, `view_ray`, and a sculpting editor in `examples/dynamic-mesh.ecs`.
- [ ] 3. Instances that share one `MeshData`, culling by block, levels of detail at rest.
- [ ] 4. Deformation on the GPU: skeletons and blended shapes.

## Next action

Step 3. Culling by block can take its boxes from the pages of faces. Decide first how `Instance { (ShapeOf, clay) }` shares one `MeshData`.

## Known limits

- Changing `faces` or the number of points encodes the whole mesh again and rebuilds its adjacency.
- One mesh is one draw and is culled as a whole.
- A mesh of N points and 2N faces takes 36 N bytes in the component, 36 N in the copy it is compared with, about 80 N in the renderer and 80 N on the GPU, which holds one copy per frame in flight. Buffers can reserve up to twice as much.
- A question reads the whole changed table again: a write of one point among a million costs about 0.5 ms at the next question.
- The index follows the order of `faces`. Faces scattered at random make every box large, and a ray then tests most of them.
- Compiled `mesh` shapes and primitives do not answer `mesh_hit`: the runtime keeps no triangles for them.
- A buffer of a returned value must be bound with `let` before it is read (`E306`).
- Persistence does not support a component field that is a buffer.
