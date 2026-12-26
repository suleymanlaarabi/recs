# Dynamic meshes: plan and handoff

A program writes points and faces in ordinary buffers of a component. The engine finds the changes, sends them, and computes normals and bounds. The contract is in the [specification](rfc.md), measurements are in the [performance guide](performance.md#dynamic-meshes).

## Design

1. **`Buffer<T>` can be a struct field.** Its layout is owned, like a string: retain duplicates the elements, drop frees them. Every path that moves components already handled owned values.
2. **The compiler marks, the runtime compares.** A write through a `MeshData` sets a bit for its table (`Gen::mark_mesh`). A parallel loop sets it once, before it starts. The pass of the surfaces then compares the marked tables with the copy sent last, by pages of 256 items. Exact pages come from the comparison, so writes stay one store.
3. **Pages travel in the packet**, in the section `ENG_SHAPES`, which holds changes and is never replaced.
4. **The renderer owns a copy** and refills a lost device from it. It encodes the moved points and those that share a face with them. It uses the pipelines of the other meshes, without a new shader.

Key places: `src/native/runtime/engine_dynamic.c`, `Checker::check_component_buffers` in `src/semantic/body.rs`, `cli/tests/dynamic_meshes.rs`, `examples/dynamic-mesh.ecs`.

## Steps

- [x] 1. Buffers in components, `MeshData`, `DynamicMesh`, page updates, automatic normals, lights, shadows, bloom.
- [ ] 2. `mesh_hit(entity, ray)`, points near a position, `mesh_bounds` of a dynamic mesh.
- [ ] 3. Instances that share one `MeshData`, culling by block, levels of detail at rest.
- [ ] 4. Deformation on the GPU: skeletons and blended shapes.

## Known limits of step 1

- Changing `faces` or the number of points encodes the whole mesh again and rebuilds its adjacency.
- One mesh is one draw and is culled as a whole.
- A mesh of N points and 2N faces takes 36 N bytes in the component, 36 N in the copy it is compared with, about 80 N in the renderer and 80 N on the GPU, which holds one copy per frame in flight. Buffers can reserve up to twice as much.
- Persistence does not support a component field that is a buffer.
