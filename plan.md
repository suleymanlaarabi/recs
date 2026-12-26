# Custom meshes: final plan

This is the contract to implement. Every choice is made: syntax, algorithms, limits, targets and order. If a target in section 7 is missed, fix the implementation. Do not relax the target or add an option.

Engine facts come from reading the code. Performance numbers are requirements, not measurements, except in the handoff.

## 1. Result

An AI agent describes a shape in a few lines, assembles shapes, and gets a fast result without knowing how. All geometry work happens in the compiler. A careless program gets a compile error or a cheaper mesh, never a slow frame caused by mesh generation.

Rules that shape everything:

1. **A `mesh` exists only at compile time.** The runtime never builds, edits or uploads one during a frame. Meshes that a program writes are another feature: [dynamic-meshes.md](docs/dynamic-meshes.md).
2. **A mesh body is written like a scene**: same properties, `for`, `if` and const parameters as a `prefab`.
3. **What moves is an entity. What does not move is a part of a mesh.**
4. **The author describes the shape, the compiler picks the triangles.**
5. **Every limit is a compile error** naming the part responsible and a fix.
6. **One mesh table** for primitives, glyphs and custom meshes. Boxes keep their dedicated draw path.

The feature does not include runtime vertex editing, asynchronous generation, boolean operations, textures, GPU deformation, changing the mesh of a live entity, or physics colliders built from a mesh.

## 2. Language

```ecs
mesh Lamp(const arms: u32 = 3) {
    Lathe { profile: [{0, 0}, {0.3, 0}, {0.25, 0.05}, {0.03, 0.1}, {0.03, 1.6}, {0, 1.6}] color: #303338 }
    for i in 0..arms {
        Arm { position: {0, 1.5, 0} rotation: {0, i as f32 * 360deg / arms as f32, 0} }
    }
}

mesh Arm {
    Sweep { path: [{0, 0, 0}, {0.3, 0.1, 0}, {0.5, 0, 0}] radius: 0.02 curve: true color: #303338 }
    Sphere { position: {0.5, -0.05, 0} scale: 0.12 }
}

Lamp { position: {2, 0, 0} color: #ffd080 }
Lamp(arms: 5) { position: {4, 0, 0} }

prefab Windmill : Spatial {
    Tower {}
    blades : Blades { position: {0, 6, 0.8} }   // a system turns only this entity
}
```

### Rules

- A mesh is placed, spawned and used as a prefab base like `Cube`. It accepts `Color`, `Bloom`, `RenderLayers`, `NoShadowCast` and `Visible`.
- Parameters are `const` only. Instances vary by transform and `color`.
- A part with a `color` keeps it. A part without one takes the entity's `color`.
- Coordinates are free. The origin is the pivot.
- `Lamp.min`, `Lamp.max` and `Lamp.size` are const `Vec3` values, also as `Lamp(arms: 5).size`. Agents stack objects without guessing: `position: {0, Table.max.y, 0}`.
- An entity has one mesh. It cannot be read, replaced or queried by mesh name. The error suggests a tag.
- Nesting is acyclic. Lights, text, systems, components and `Bloom` inside a `mesh` are errors that suggest a `prefab`.
- `mesh` is a contextual keyword, so existing identifiers keep working.

### Parts

| Part | Use | Properties besides transform and `color` |
| --- | --- | --- |
| `Cube` | Blocks | `bevel` |
| `Cylinder`, `Sphere`, `Cone`, `Torus`, `TriangularPrism` | Rods, balls, tips | `facets` where round |
| `Lathe` | Columns, wheels, bottles | `profile: [Vec2; N]` as radius and height, `curve`, `facets` |
| `Extrude` | Signs, beams, gears, roofs | `outline: [Vec2; N]`, `depth` along Z, `bevel`, `curve` |
| `Sweep` | Pipes, rails, cables | `path: [Vec3; N]`, `radius` or `outline`, `closed`, `curve`, `facets` |
| `Surface` | Hulls, wings, terrain | `at`: const `Vec3` expression of `u` and `v` in `[0, 1]` |
| `Polygons` | Low-poly shapes | `points: [Vec3; N]`, `faces`: indices, `-1` ends a face |

```ecs
const fn hull(u: f32, v: f32, length: f32) -> Vec3 {
    let width = 1 - u * u;
    let side = 2 * v - 1;
    return Vec3 {side * width, side * side * width, u * length};
}
mesh Boat(const length: f32 = 5) { Surface { at: hull(u, v, length) color: #7a4a28 } }
```

`u` and `v` exist only inside `at`. The evaluator calls the expression with prepared arguments, as `Calls::call` already does for scene sets.

### Defaults

- Winding is correct for every generated part, including mirrored ones.
- `smooth: 30deg` is the crease angle. `smooth: 0` gives a faceted look.
- `curve: true` passes a centripetal Catmull-Rom curve through the points. Otherwise they form a polyline.
- Round shapes pick their segments. `facets: 6` forces a visible hexagon at every level.
- `Lathe` and `Sweep` close their ends. Open surfaces get both sides.
- `Sweep` uses rotation-minimizing frames and miters sharp corners.

## 3. Compile-time work

### Levels

The engine goes from 4 to **5 levels**, for all shapes. The thresholds keep the existing formula, `0.5 / (1 - cos(pi / segments))`, or half a pixel of silhouette error. The new finest level removes the facets visible today on close, large round shapes.

| Level | Segments of a full circle | Used up to (projected radius) | Allowed error | Triangle limit |
| --- | --- | --- | --- | --- |
| 0 | 64 | unlimited | `0.0012 R` | 4,096 |
| 1 | 32 | 104 px | `0.0048 R` | 2,048 |
| 2 | 16 | 26 px | `0.0192 R` | 512 |
| 3 | 8 | 6.56 px | `0.0762 R` | 128 |
| 4 | 6 | 3.73 px | `0.134 R` | 48 |

`R` is the bounding radius of the **whole mesh**. A bolt on a tank gets few sides up close and disappears at a distance, while the same bolt alone is round. This is what makes the LODs intelligent: detail follows what the final object shows, not each part.

### Pipeline, per distinct mesh

1. **Evaluate** parameters, nested meshes, `for`, `if`, curves and `Surface` once. Compose matrices, so nested uneven scales are exact.
2. **Per level, drop** parts whose bounding radius is below the allowed error, including bevels.
3. **Sample** each curve with the fewest segments within the error. `Surface` splits its grid independently in `u` and `v` until midpoints fit, up to 64 by 64.
4. **Remove hidden triangles** completely inside one closed convex part. Uncertain triangles stay.
5. **Simplify** levels 1 to 4 above their limit by vertex clustering. The cell diagonal is the allowed error. Keys include color and normal direction, so hard edges and color borders survive. A level still above its limit grows its error up to twice, one pixel, and keeps the smallest result.
6. **Collapse** a level that saves less than 25% of the triangles into the finer one.
7. **Finish**: weld, order triangles for the vertex cache and vertices for fetch, quantize, compute the box and bounding sphere.
8. **Share** identical geometry between meshes and parameter sets.

A mesh that reduces to one box is drawn by the box path. An unplaced mesh is checked but not embedded.

Const evaluation is sequential. Steps 2 to 7 run in parallel per mesh and merge in source order, so output is identical between runs and hosts.

### Limits

| Limit | Value |
| --- | --- |
| Triangles at level 0 | 4,096 per mesh |
| Distinct meshes after sharing | 256 per program |
| Embedded geometry | 32 MiB per program |
| Const evaluation | 1,000,000 steps per call (existing), 8,000,000 per mesh |
| Parts after expansion | 1,024 per mesh |

Level 0 uses the most segments that fit, down to twice the error of level 1. Above the limit after that is an error, never a silent simplification. Other limits: 4,096 points per part, 48 nested meshes. The 32 MiB count level 0.

## 4. Runtime

- **Mesh table**: per mesh, box and sphere; per level, first index, index count and first vertex. CPU, GPU and templates read the same table. Primitives keep their tighter radius formulas.
- **Vertex**: 16 bytes, as today. Position 8 as three 19-bit fractions of a shared power of two, octahedral normal 4, color 4. Alpha selects part or entity color.
- **One engine component** holds the mesh id, read by one pair of queries. No tag per mesh: it would multiply archetypes and code.
- **Compact templates, retained runs and spawns** support custom meshes like primitives.
- **Multi-draw**: GPU-selected views submit all non-box draws of a pass with one `vkCmdDrawIndexedIndirect`. Per-draw values move from push constants to a storage buffer read with the draw index. `multiDrawIndirect` and `shaderDrawParameters` become device requirements, with a clear startup error.
- **Batch keys** stay 16 bits: 13,107 batches with 5 levels.
- **Picking**: `mesh_bounds(entity)` returns the local box. `scenes/libs/picking` and `scenes/libs/spatial` use it, so custom meshes are clickable. UI occlusion keeps testing real triangles.

Merging has a cost: a merged object is culled as a whole, while boxes draw 64 per instance and are culled one by one. A mesh is an object, not a building or a level. The skill states this and the part limit enforces it.

## 5. Developer experience

### Errors

```text
error: mesh `Tank` has 9,216 triangles, the limit is 4,096
  Track(links: 64) contributes 7,680 (83%)
  help: place `Track` as a child in a prefab instead of a part
```

| Mistake | Outcome |
| --- | --- |
| Rebuild a mesh every tick | Not expressible, the error shows the prefab form |
| 10,000 copies | One geometry, 10,000 culled instances |
| Too much detail | The compiler picks segments, then the limit |
| Many variants | Shared if identical, then the limit |
| Coplanar overlapping parts | Warning naming both, with the offset that fixes it |
| `Surface` not smooth enough at 64 by 64 | Warning with the measured error |
| Bad index, non-planar face, inconsistent winding, self-crossing outline | Error at the exact element |
| `NaN`, empty or zero-size shape | Error at the part |

### Tools

- `recs mesh <file> [Name] [-o sheet.png]` prints triangles, vertices, bytes and size per level, and the three most expensive parts. The sheet shows four angles, then each level at its switching size. It opens no window.
- `--state` prints mesh names, `--explain` lists meshes with bytes and evaluation cost, `tools/recs-surfaces.py` reads custom meshes.
- The LSP offers definitions, references, rename, completion, diagnostics, and hover with size and triangle count.
- The `recs-game-dev` skill gets the entity or part rule, one recipe per part and the `recs mesh` loop.

## 6. Steps

In order. Each step leaves one complete path, with no toggle, and updates the RFC when the language changes.

### Step 1. Engine base

- [x] 16-bit mesh ids in C, LLVM layouts and `engine.ecs`.
- [x] Vertex offset per mesh level. All glyphs keep their fine outlines.
- [x] Constant-time batch lookup.
- [x] Constant-time lookup in `eng_find_leaf_kind`.
- [x] Mesh table on CPU and GPU, off-center spheres: `eng_pose_bounds`, `engine_cull.glsl`, `engine_placements.comp`, `instances.rs`, `instances/branches.rs`, `ui_input.c`.
- [x] New vertex format in every pass that shares `engine.vert`. Regenerate with `tools/build-engine-shaders.py`.
- [x] Five levels, with a level count per mesh.
- [x] Multi-draw.

**Done when** Port Soleil differs from the reference only by normal rounding and rounder close shapes, and meets the regression target.

### Step 2. Geometry library

A compiler module independent of the parser and LLVM. Primitive and glyph builders move into it.

- [x] Builders for every part, crease normals, bevels, two-sided surfaces, mirroring.
- [x] The pipeline of section 3.

**Done when** property tests pass for every builder and level: finite values, unit normals, winding agreeing with normals, closed output for closed input, error within budget, triangles never increasing, identical bytes on repeated runs. Inputs include thin, tiny, huge, mirrored and degenerate shapes.

### Step 3. Language

- [x] Parser and expansion, reusing prefab parameters and scene control flow in `syntax/parser/scene/expand.rs`.
- [x] Semantic checks, const evaluation, `min`, `max`, `size`, `mesh_bounds`.
- [x] HIR, verifier and lowering for static entities, `spawn`, prefab bases, templates and runs.

**Done when** a mesh of primitives renders like the same scene built with entities, at `-O0` and `-O3`, static and spawned, inside and outside templates.

### Step 4. Errors and tools

- [x] Every row of the error table and every limit, each with a test of message and span, including deep nesting.
- [x] `recs mesh`, `--state`, `--explain`, `recs-surfaces.py`, picking libraries.
- [x] LSP, Tree-sitter grammar, Zed.

**Done when** sheets of all examples show no hole, inverted face or visible level change.

### Step 5. Proof

- [x] Workloads of section 7 in `tools/recs-perf.py`, documented in `docs/performance.md`.
- [x] Examples: boat, tree, gear, lamp, windmill.
- [x] Skill recipes, then agents build eight new objects using only the skill.
- [x] Multi-part props of Port Soleil replaced by meshes.

**Done when** every target of section 7 passes.

## 7. Targets

Measured headless at `-O3`, on mains power, against a reference compiler built before step 1. Repeat runs until the noise is below the threshold.

| Workload | Requirement |
| --- | --- |
| Program without custom meshes | Frame, compile time and size within 3% |
| 10,000 custom cylinders vs `Cylinder`, same triangles | Frame time within 3% |
| 1,000 assemblies of 30 round parts vs 30,000 entities | At least 5 times fewer CPU instructions per frame when all move, GPU time not higher |
| 256 distinct meshes vs 1, same triangles, with shadows | GPU and render thread time within 10% |
| 1,000 spawns and despawns per tick vs `Cylinder` | Within 3% |
| Mesh work per frame after startup | No geometry upload, no allocation |
| One typical mesh, 500 triangles | Under 10 ms of compile time |
| 256 typical meshes | Under 1 s of compile time |
| Agent trial | 7 of 8 objects recognizable within three compile attempts |

## 8. Release gate

- [x] `make check` and every suite of `make test` pass, the compiler library in a debug build.
- [ ] Address sanitizer. The parallel LLVM backend cannot merge instrumented code.
- [x] Vulkan validation, undefined behavior sanitizer and glibc heap checks are clean on the examples, Port Soleil and a spawn stress test.
- [x] Malformed `mesh` inputs never panic the compiler or the LSP.
- [x] Two builds of the same source give the same bytes.
- [x] RFC, development guide, performance guide and skill match the behavior and the limits.
- [x] No old mesh path, dead code or undocumented limit remains.

## 9. Risks and controls

| Risk | Control |
| --- | --- |
| Step 1 touches every render pass | No language change in that step. Compare after each item |
| Rust, C and GLSL layouts diverge | Static assertions, and a test that reads the emitted table |
| Off-center bounds break culling or shadows | Tests far from the pivot, rotated, mirrored, at screen edges |
| Hidden triangle removal opens a hole | Closed convex parts only, closed-surface test |

## 10. Handoff

- **Done:** all five steps. `Spatial` also groups parts inside a mesh, so a static prefab becomes a mesh by changing its first line. Key places: `src/geometry/`, `src/syntax/parser/scene/expand/meshes.rs`, `src/inspect/mesh.rs`, `examples/meshes.ecs`.
- **Verified:** CLI and LSP suites (release), compiler library suite (debug, 136 passed, 1 ignored), Vulkan validation, undefined behavior sanitizer, heap checks, identical bytes for two builds. Measurements are in `docs/performance.md`.
- **Targets:** Port Soleil without meshes draws faster than the reference (GPU -7%, render thread -10%). 1,000 assemblies against 30,000 separate moving entities use 25 times fewer instructions and 0.35 of the GPU time. Against a prefab that moves as a whole, the engine already treats the entities as one group: GPU time falls to 0.76 and instructions stay equal, so the factor of 5 does not apply there. Agent trial: 8 of 8 recognizable, 7 within three attempts. The faults it found in messages and documentation are fixed.
- **Next:** address sanitizer, once the parallel LLVM backend can merge instrumented code.
