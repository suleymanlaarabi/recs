# RECS performance plan for moving geometry, visibility and transforms

## Scope and implementation order

Keep the original proposal numbers. Start with the shared analysis, then implement **1 → 4 → 2**. The spatial index should consume the final list of renderable objects and their bounds. Building it over the original entity tree would index many objects that disappear when grouped.

| Point | Deliverable | Measure of success |
| --- | --- | --- |
| 1 | Automatic rigid groups | Moving a rigid assembly updates one placement per independent group. Its fixed decorations require no individual motion records or CPU pose updates. |
| 2 | Precomputed bounding volume hierarchy (BVH) with dynamic updates | Reject a hidden region in one test. Visit only surviving candidates and update only affected dynamic bounds. |
| 4 | Specialized transform storage and arithmetic | Omit proven constant fields and unnecessary operations without changing local ECS values, validation or numerical behavior. |

This plan builds on the shared mesh templates and mixed scene extraction recorded in [roadmap §4.4](docs/roadmap.md#44-performance-validation-and-delivery). Keep the existing source language, prefab syntax, CLI, build optimization levels and image quality. All decisions belong to the compiler. A user can add a query, animate a child or replace a component without maintaining optimization hints.

Keep the existing renderer and shader interface where possible. GPU-driven rendering, occlusion queries, system fusion and a general ECS handle redesign are separate work. Do not require them for any milestone here.

## A. Define the reference and the shared analysis

### A1. Pin the observable behavior

Use the [language specification](docs/rfc.md) for nested entities, commands, query aliases, published writes, transforms, lighting and rendering errors. Preserve these properties throughout the work.

- A child still has its own identity when observed. Preserve nested references, `self`, pair targets, `.count`, `.nth`, exclusions, optional terms, projections, hooks, liveness and generation checks. Never reorder ECS storage to match spatial order.
- Queries read and write local `Transform3d` fields. A detach retains those values. An entity without a transform passes its parent's pose through. Preserve publication boundaries and the order of structural commands. A same-value write can still trigger `changed` even when the renderer needs no update.
- Preserve the scale, rotation and translation rules below, including quaternion normalization points. Reject a shortcut that changes an observable error, active render validation, floating-point operation order where significant, or the visibility of a primitive.
- Keep layers, light ordering, shadow eligibility, bloom, mirrored winding, zero-scale behavior and projected-size detail selection. Test each view and each shadow pass independently. Never skip mandatory validation because an object is invisible.
- Keep `recs build` at `-O3`. Preserve standalone C, object output, native builds and split-engine runs. No extra runtime type information, automatic quality reduction or settings specific to a demo.

### A2. Establish a reproducible baseline

Before implementation, save a release compiler and input copies in `target/scratch/`. Record the revision, local changes, CPU, GPU, drivers, resolution, compiler and linker. Use identical input files and camera trajectories for every revision. Run fresh builds without compiler cache hits. Keep the existing demo untouched.

| Workload | What it distinguishes |
| --- | --- |
| One moving chassis with 120 fixed pieces, four independently rotating wheel roots and one opening door | Motion propagation and placement count |
| Many copies of that vehicle with independently animated parts | Geometry sharing, per-copy identity, upload traffic and shadow invalidation |
| A static neighborhood with scattered objects and narrow streets | BVH rejection, partially visible groups and detail selection |
| An open view with everything visible, a tiny scene and a scene with all objects moving | Traversal overhead and cases where the general path wins |
| A large regular scene loop, irregular placements, multiple windows and off-camera casters | Compact domains, independent visibility and shadow correctness |
| Broad component queries, mutable aliases, reparenting, despawn and stale handles | Correct fallback and preservation of ECS behavior |

Use existing fixtures where possible. Keep diagnostic counters and comparison switches private to development. Compare each milestone to both the preceding milestone and the original reference. Record the measurement protocol in section E before drawing conclusions.

### A3. Make one analysis serve all three optimizations

Separate **identity**, **motion**, **appearance** and **lifetime**. A retained parent can be stationary. A fixed child can move in world space. A component read can require ECS storage without requiring an independent render update.

1. Extend the indexing used by `src/native/instances/branches.rs`. Build parent and ordered child ranges, initial entry ranges and references for each template and ordinary initial subtree. Keep distinct facts for loop-varying input and runtime mutation. Iterate over compact templates, never over a symbolic domain just to collect facts.
2. Before `instances::freeze_selected` removes any potential row, collect conservative facts from typed effects, query selectors, static references, engine consumers, handles inside values, aliases and structural commands. Account for startup, functions, hooks, handlers and late publications. Include possible membership changes, relation edits and reachable deletion of an ancestor. Unknown writers invalidate the affected proof.
3. Walk upwards to retain referenced identities and required ancestors. Walk downwards to propagate world motion, inherited scale and possible lifetime changes. Use iterative passes over flat arrays. Preserve existing semantic diagnostics and logical cardinality checks. A failed proof should leave unrelated siblings eligible.
4. Decide extraction before `rows::Batch::prepare` and `World::plan`. Carry the retained root declaration and copy mapping into lowering. After table, mutation and relation planning in `src/native/lower.rs`, bind retained roots to concrete slots and refine storage and kernel choices. A late analysis may decline a faster kernel. It cannot retroactively justify deleting a row needed by gameplay.
5. Keep the decisions in typed compiler data with explicit ownership of each drawable. Extend `src/native/verify.rs` and `verify/storage.rs` to check mapping, coverage, consumer bindings and capacity before C emission. Check compact ranges algebraically. Do not reconstruct a second expanded world for verification.

## B. Point 1 — Automatic rigid groups

### B1. Find independent motion roots

Use a retained entity's world pose as an **anchor**. The anchor stays in the normal hierarchy. A group contains only geometry with a proven constant pose relative to that anchor and a supported immutable appearance. An anchor may itself be animated by any existing system.

| Situation | Decision |
| --- | --- |
| Fixed, unobserved mesh under a moving anchor | Extract the mesh into a local render template when composition and lifetime are safe |
| Wheel, hinge or door whose local transform can change | Retain it as another anchor and analyze its own children |
| Readable child with immutable local data | Keep its ECS row. Initially keep its ordinary rendering too. Only detach render work later if every engine consumer remains correct |
| Changing color, bloom, layers or mesh membership | Keep the affected drawable on the existing update path. Continue through eligible siblings |
| Cameras, lights, surfaces, particles, trails or other stateful consumers | Preserve the corresponding engine path and its required ancestry |
| Possible detach, replacement, reparenting or destruction that breaks the group | Keep all required rows and links. Never rely on reconstructing deleted gameplay state |

Start with fixed membership and stable parent links. A dynamic command elsewhere in a program need not disable grouping of an unrelated proven-stable branch. When stability cannot be proved, retain the original branch. Do not create a mechanism that allocates a replacement subtree on the first write.

For the vehicle fixture, the target is six moving anchors for one chassis, four wheels and one door, even if each contains dozens of decorative leaves. A wheel must follow both the chassis and its own spin. Moving the chassis must update all six world placements once. Rotating one wheel alone should update one placement.

### B2. Prove geometry equivalence before flattening

For a parent world pose and a local pose, use the reference operations in `src/native/pose.rs::Pose::compose` and `src/native/runtime/engine.c::eng_compose`.

```text
position = parent.position + rotate(unit(parent.rotation), parent.scale * local.position)
rotation = unit(parent.rotation) * local.rotation
scale    = parent.scale * local.scale
```

The two scale products operate component by component. Rotation composition uses quaternion multiplication.

- Start with direct fixed children. For deeper descendants, compose relative transforms in hierarchy order. A nonuniform scale above a rotated intermediate node can make a flattened pose incorrect. Require proof for every reachable scale and intermediate rotation. A uniform scale or aligned chain can establish the geometric condition. Still check numerical rounding, normalization, zero scales and error behavior.
- When a chain cannot be collapsed safely, retain the intermediate anchor and try again below it. An animated ancestor can change the admissible scale class even when the child's own scale is constant.
- Compute local bounds over all eligible leaves, including their offsets and extents. Use conservative outward rounding. For a root-centered sphere, multiply its radius by the largest absolute world scale component. Verify that every supported rotation, negative scale and mirrored placement remains enclosed.
- Keep independently drawn mesh tags distinct. Reject any transformation that changes visible style, caster eligibility or the number of primitives. Apply the existing local grouping cost checks. Split widely separated decorations into smaller spatially coherent groups if one combined bound would submit excessive hidden geometry.

### B3. Emit a template once and bind moving placements

1. Extend `instances::RenderPlan` with a separate collection of placements bound to retained anchors. Intern immutable geometry through the existing template pool. Equality includes pose bits, mesh, color, layers, bloom and shadow properties. The anchor, copy number and initial world position belong to the placement.
2. Keep fixed placements and symbolic ranges on the current `Cells` path. Group moving placements by compatible template and render state. Emit contiguous anchor-slot arrays and a compact reverse mapping from a participating anchor to its placement range. Avoid a new full-world slot table when only a few anchors participate.
3. In `codegen/engine_tree.rs`, remove extracted leaf nodes from motion propagation. Keep all retained anchor links, including grouping nodes without transforms. In `codegen/engine_cells.rs`, point placement batches at existing leaf and group ranges. Keep feature selection correct when all meshes of one kind have moved to templates.
4. Expose the new arrays through `runtime/engine_api.c` and `codegen/engine.rs`. Match layout, alignment, counts and optional effect fields across both compilation modes. Omit unused arrays and code. Use checked arithmetic for slot ranges, products, GPU offsets and upload lengths.
5. Reuse the root and leaf composition in `runtime/engine.vert` when valid. Keep the current shader payload for the first implementation. Verify the shadow shader uses equivalent placement and winding. Do not add a per-vertex search or a loop over ancestors.

### B4. Publish motion without scanning all groups

Initialize placements from the resolved world tree before first rendering, including startup writes. Attach a consumer to participating anchors in the existing propagation path. Ensure an anchor with only extracted children still receives motion updates.

1. Let `eng_propagate` settle parent and child poses. Deduplicate anchors updated by both an ancestor and a direct write in the same pass. Queue the final placement once. Clean anchors perform no placement work.
2. Update the placement pose and bounds, record previous and new caster bounds and layer masks, and notify the spatial index. Invalidate affected views and shadow maps before any visibility result is reused. Keep ordinary meshes on `eng_patch_meshes` and avoid a full mesh rebuild for a group-only move.
3. First use the existing visible-cell upload path with one pose per visible placement per view. This still uploads unchanged visible poses when a view is rebuilt. Measure those bytes separately from CPU motion work.
4. If repeated uploads dominate, keep a persistent GPU placement buffer for moving groups. Bind it per compatible draw batch and upload coalesced dirty ranges with the existing buffer lifetime rules. Keep per-view visible indices separate. Choose sparse updates or a contiguous upload by changed byte count and range count. Never overwrite data still in flight.
5. Exercise the first frame, hidden-to-visible transitions, zero scale and recovery, camera-only movement, two windows, a changed caster outside the camera, resize and device teardown. Keep headless validation working without GPU resources.

**Acceptance.** CPU propagation and dirty placement bytes scale with affected anchors. Immutable leaf data stays shared. ECS output and render validation match the reference. Reject grouping choices that increase GPU time through larger draw batches or coarser visibility.

## C. Point 4 — Specialized transform storage and arithmetic

### C1. Classify fields by proof

For position, rotation and scale, distinguish exact defaults, other shared constants, independent varying values and unknown values. Infer uniform scale only when equality of all three axes holds across initialization and every reachable write. A mutable whole-record alias, unclassified function, command or migration invalidates the affected facts. Propagate local and world facts separately. A translation-only child can inherit its parent's rotation.

Start with compiler-owned render and motion data. Leave the user-visible `Transform3d` record, mutable aliases, whole-value copies and ordinary query columns intact. Extend ECS field storage only where the existing field-splitting analysis can prove equivalent address, lifetime, write and migration behavior.

| Class | Required facts | Variable payload per pose |
| --- | --- | ---: |
| Identity | Zero position, identity rotation and unit scale | 0 bytes |
| Translation | Identity rotation and unit scale | 12 bytes |
| Translation and uniform scale | Identity rotation and one scale value | 16 bytes |
| Translation and independent scales | Identity rotation | 24 bytes |
| Translation and rotation | Unit scale | 28 bytes |
| Translation, rotation and uniform scale | One scale value | 32 bytes |
| General | No stronger proof | 40 bytes |

These are raw `f32` payload sizes. Count actual alignment, metadata, mapping arrays, constant fields and GPU buffers in measurements. Zero payload does not remove a required identity, parent link or anchor binding.

### C2. Bind storage and kernels once per run

1. Select from a small fixed set of layouts. Place constants in a run descriptor or generated literals. Store changing fields in contiguous typed slices. Prefer existing placement columns for static domains. Omit a specialization if padding, extra indices or tiny runs consume the saving.
2. Keep the general `eng_pose` route for arbitrary consumers. Begin with compact local motion storage and ordinary world poses at shared boundaries. Then compact world poses only for homogeneous consumers that read the reduced layout directly. Avoid keeping a second permanent 40-byte mirror of every compact pose.
3. Generate typed operations for common compositions. Two proven translations need component additions. An identity parent can pass through a validated local pose. A uniform parent scale can use a scalar multiply for the offset. Keep the full quaternion path whenever normalization or rotation can affect the result.
4. Choose the operation before entering a homogeneous loop. Preserve parent-before-child dependence by batching only independent work at the same dependency level or within proven independent runs. Keep the existing dirty queue for sparse updates. Never scan all rows to find a few changed poses.
5. Share kernels across equivalent runs. Bound variants by layout class and actual consumer needs. Keep isolated nodes and rare combinations on the general path. Avoid a dispatch on every row, a generated function per prefab and a cross product of all parent and child layouts.
6. Emit the same constants and validated layout in C and packed data. Check `sizeof`, field offsets and alignment at the ABI boundary. Keep current GPU packing at upload time. A smaller CPU layout does not imply smaller shader records.

### C3. Preserve numerical and diagnostic behavior

Do not treat arbitrary nonzero quaternions as normalized. Preserve the reference handling of signed zero, nonfinite values, subnormal inputs, overflow and zero scale. Omitting multiplication by zero can suppress an invalid result. Removing a normalization can suppress an engine error. Keep the reference operation or its required validation whenever the proof is incomplete. Do not enable fast math, quantize transforms or silently change precision.

Compare reference and specialized calculations on a deterministic set of deep chains, rotated nonuniform parents, mirrors, extreme coordinates and independently changing descendants. Check local values bit for bit when observable, compare full world transforms and bounds, and exercise the same active render errors. Inspect generated C and optimized assembly for remaining quaternion work in translation-only runs and for unnecessary materialization of full records.

**Acceptance.** For a large translation-only run, the selected storage contains only the necessary varying floats plus measured metadata. Its inner propagation loop performs no quaternion normalization or matrix construction. General transforms and sparse updates retain their original semantics and throughput.

## D. Point 2 — Precomputed spatial BVH and dynamic refitting

### D1. Choose what to index

Build a separate spatial index over **render candidates**. The parent hierarchy determines motion. Spatial proximity determines visibility. Preserve stable object references across both structures.

| Population | Representation |
| --- | --- |
| Stable ordinary meshes with known world bounds | Precomputed immutable BVH over stable render references |
| Irregular fixed placements | Precomputed hierarchy over placement bounds, referencing the original set and row |
| Large regular expression domains | Keep `eng_cull_range` and its interval bounds. Optionally index one conservative domain bound |
| Moving rigid groups and ordinary movable meshes | Separate mutable BVH over current world bounds |
| Small batches or unstable topology with high churn | Existing contiguous traversal until indexing amortizes its cost |

An ordinary mesh's packed GPU row can move when another mesh disappears. Use a stable reference and a verified mapping to the current packed row, or limit static indexing to stable runs. Invalidate and rebind affected mappings on full mesh rebuilds. Never hold a stale `eng_refs` entry across passes.

### D2. Build the immutable tree during compilation

1. Use the same bounds as the final renderer. For ordinary meshes enclose the sphere used by `eng_visible_depth`. For grouped placements include every relevant leaf and maximum absolute scale. Enclose expression domains using proven intervals. Keep unbounded or uncertain candidates on the existing path.
2. Create temporary records with world-space axis-aligned bounds, centroid, stable source ordinal, layers and caster eligibility. Compute parent unions conservatively. Round bounds outwards after conversion to `f32`. Handle coincident centroids, degenerate axes and extreme values without producing a false rejection.
3. Start with a deterministic binned surface-area heuristic. Try 12 bins per useful axis, prefix and suffix bounds, and leaf sizes of 4, 8 and 16 in offline comparisons. Compare split cost with keeping the leaf intact. Weight expensive grouped draws using estimated primitive work. Choose one measured policy for production builds.
4. Bound build time using iterative partitioning, a depth limit and deterministic median splits for pathological partitions. For very large irregular inputs, compare sorting spatial Morton codes once and building contiguous ranges. Use stable source ordinals to resolve ties. Avoid sorting the full input at every level.
5. Pack nodes in depth-first order with bounds, a forward skip index and a leaf range. Store references separately. Consider layer unions and caster-layer unions only when their pruning benefit exceeds extra bandwidth. Calculate all offsets and end indices with checked arithmetic.
6. Emit immutable data via `codegen/data.rs` and the existing engine program interface. Verify child containment, forward progress, valid indices and exactly one owner for every candidate. A regular billion-root scene must remain compact in compiler memory, executable size and startup work.

### D3. Traverse without a second full-world scan

Integrate at `eng_cull_geometry`, `eng_cull_cells` and the shadow calls in `runtime/engine_effects.c`. Preserve the existing geometry test as the final decision.

1. Precompute frustum planes once per view or shadow pass, respecting the camera-relative origin. Use conservative box-plane tests for perspective and orthographic projections. Cache plane sign choices outside the node loop. Degenerate or numerically uncertain tests must keep the node.
2. For a rejected node, jump to its skip index. For a surviving interior node, advance into its children. At a leaf, apply the existing exact sphere, layer, caster, projected-radius and detail tests. A fully inside node can skip redundant plane tests while retaining all other filters.
3. Append surviving ordinary instance indices to reusable scratch storage and count batch and detail keys. Scatter only these survivors into draw ranges. Avoid clearing the full `eng_marks` array or walking all instances a second time after successful pruning.
4. Bucket surviving placements by their original set and depth slice. Preserve `eng_retain_cell` and `eng_draw_cells` semantics. Iterate touched buckets only. Keep source order or restore it where ties, blending or other observable effects depend on it. Do not route ordered surfaces through an unordered mesh pass.
5. Construct visibility independently for every camera, cascade and spotlight. Off-camera shadow casters must survive a shadow-frustum query. Keep existing light selection and tie ordering. If a placement set contains lights, use its light-specific bound and range for that pass or leave the light path unchanged.
6. Preserve visibility reuse when nothing relevant changed. Reserve reusable traversal and survivor buffers by capacity. Avoid per-object allocation. Keep the contiguous fallback for small populations and sustained high visibility. Choose once per population and pass, with hysteresis if using prior visibility ratios.

### D4. Update the dynamic tree incrementally

Build an initial topology from known placements when practical. Keep a dense leaf array, a stable placement-to-leaf mapping, parent indices and a reusable dirty list. Store these only for dynamic populations.

1. On a committed motion or style change, update the affected leaf's bound, layer mask and caster state. Remember old and new bounds for shadow invalidation. Retain the old state until all affected views can detect the change.
2. Mark ancestors once per update epoch. Refit bottom-up by depth or reversed topological order over touched nodes. Stop propagation when the conservative parent bound and summaries remain unchanged. Deduplicate shared ancestors. Handle epoch wrap explicitly.
3. For many simultaneous movers, compare a sequential full refit with sparse parent walks. Track overlap, node visits per candidate and refit time. Rebuild only when measured degradation pays for it. Apply a bounded maintenance budget to avoid periodic frame spikes.
4. For insertion, removal, slot reuse and table migration, update references at the same publication boundary as mesh storage. Keep new candidates visible through a small linear overflow list while a rebuild is pending. Exclude removed entries immediately. Publish a complete replacement only when it matches the current generation. Fall back to the existing traversal whenever mappings are uncertain.
5. Keep static nodes untouched when a dynamic object moves. A camera move requires visibility work only. An unchanged frame should require no tree construction, refit or new upload.

**Acceptance.** Differential tests find zero missing visible objects or shadow casters. A fully rejected region visits no descendant leaves. Candidate collection and scatter scale with visited nodes and survivors. Camera motion performs no refit. The all-visible, tiny and high-motion workloads meet the runtime gate below.

## E. Verification, performance gates and delivery

### E1. Compare behavior before speed

Use the cheapest check appropriate to each implementation change. Use `make check` for Rust compilation and focused debug tests for behavior. Extend existing tests where a concrete regression is missing. Keep full suites in CI. Use release builds for performance measurements.

| Existing reference | Focused comparison |
| --- | --- |
| `src/native/tests.rs::local_transforms_propagate_once_per_changed_branch` | Parent and child dirtied in reverse order, shared ancestors, one moving wheel, clean frames and a retained interactive child |
| `src/native/tests.rs::frozen_scene_loops_render_the_same_world_as_expanded_ones` | Direct and nested rigid groups, general versus specialized poses, visible geometry, colors, bloom and layers |
| `src/native/tests.rs::scene_loops_expand_when_instances_need_their_own_entities` | Broad queries, pair references, mutable appearance, reparenting and extraction refusal |
| `src/native/tests.rs::billion_root_scenes_cull_only_local_poses` | Symbolic range preservation and bounded work near a camera |
| `tests/native_cli.rs::engine_lighting_specializes_compact_scenes_and_accepts_published_changes` | Shadow invalidation, off-camera casters, overlapping layers and two views |

For visibility comparisons, run the indexed and linear paths on the same frame data in a development build. Compare stable primitive IDs, multiplicity, detail levels and draw state per pass. Include objects grazing every frustum plane, a camera inside the bound, near and far limits, huge coordinates, mirrored scales, disappearing objects and reused slots. Compare final render captures too. A matching count alone can hide a missing object and a duplicate.

Inspect emitted C for new hot loops and compare optimized assembly where arithmetic is specialized. Verify both split and single-translation-unit layouts, linked object output and startup without a display. Use real GPU captures and timestamps for rendering claims. Headless checks cannot establish GPU performance.

### E2. Record attributable results

Alternate baseline and candidate runs on the same machine. Compare fresh release builds with identical options and no reused compiler artifacts. Use at least seven builds per representative input. After warm-up, sample at least three runs of 1,000 frames per camera path. Keep VSync and frame caps identical and measure CPU and GPU work independently. Record variability before treating small differences as improvements.

| Area | Record before and after each milestone |
| --- | --- |
| Build | Median and range of total wall time, analysis and BVH construction time, packing, GCC and linking, peak compiler RSS, C and binary bytes |
| Memory | Initialized image, BSS, resident private pages, motion and placement bytes, tree and scratch bytes, GPU buffers and peak upload bytes |
| Point 1 | Active anchors, world compositions, CPU leaf visits, dirty placements, upload ranges and bytes, submitted triangles, draws and shadow redraws |
| Point 4 | Layout distribution, actual bytes per pose including padding, specialized versus general work, CPU time and generated code size |
| Point 2 | Nodes visited, rejected branches, exact tests, survivors, refit and rebuild cost, per-pass visibility time and fallback frequency |
| Game | Startup to first visible frame, median and p95/p99 frame times, CPU simulation and rendering time, GPU time and worst maintenance spike |

**Release gates**

- **Correctness first.** No lost identity, query result, publication, error, visible geometry or shadow. A failed proof selects the existing path locally.
- **Runtime first.** Require a repeatable improvement on the intended workload with no repeatable regression beyond baseline variability in ordinary scenes, high visibility or worst-frame latency. If timing is inconclusive, leave the affected specialization disabled by default until measured.
- **Total cost.** Count mappings, new buffers and tree construction against the savings. Reject a policy that improves a counter while slowing the game. Tune build cost with simpler partitions or smaller indices before accepting extra compilation work. Report any remaining build or memory tradeoff explicitly.
- **Ergonomics.** An existing program must continue working unchanged. No user-authored grouping declarations, manual bounds, asset preprocessing or new flags are required.

### E3. Reviewable milestones

- [ ] **A** — Capture references and bind shared motion, identity, lifetime and scale facts. Verify the analysis with the existing renderer.
- [ ] **B1** — Extract direct fixed children under moving anchors. Reuse shared templates. Check independent copies and retained interactive children.
- [ ] **B2** — Enable safe nested groups, dirty placement updates, shadows and multiple views. Measure GPU cost before enabling persistent upload buffers.
- [ ] **C1** — Specialize constant fields and translation-only runs. Validate layout and error handling. Compare actual bytes and generated instructions.
- [ ] **C2** — Add profitable scale and rotation variants. Reject unsupported compositions and cap generated variants.
- [ ] **D1** — Emit the static BVH. Compare every pass with the linear reference and eliminate full-array work after culling.
- [ ] **D2** — Add dynamic refitting, topology changes, conservative invalidation and measured fallback thresholds.
- [ ] **E** — Compare the combined release compiler with the original baseline. Publish separate build, memory, CPU and GPU results with limitations. Update roadmap status for delivered work only.
