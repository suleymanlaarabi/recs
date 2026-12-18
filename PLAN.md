# Faster builds and smaller worlds with unchanged ECS behavior

This is an implementation plan. The measurements below describe the starting point. Each optimization needs separate correctness and performance results before it ships.

## What users should experience

Keep the same RECS source, diagnostics, CLI, optimization levels and rendering quality. A building can contain walls, an animated door and a lamp controlled by a query. The compiler should store the walls once across buildings, place them independently, and give every door and lamp its own state. Adding a query that visits the walls must restore the required ECS rows automatically.

The three deliverables are independent enough to measure separately.

| Deliverable | Unit of work | Intended outcome |
| --- | --- | --- |
| Specialized change tracking | One component in one storage table | Only allocate versions where a consumer can observe distinct writes |
| Separate scenery from gameplay | One subtree in the initial world | Retain every observable entity and remove eligible decorative rows before world construction |
| Shared render templates | One distinct arrangement of immutable leaves | Emit geometry once and store placements separately, including repeats outside loops |

Keep `-O3` for builds. Measure full builds without executable or object cache hits. Keep the existing defaults for `run`. No new annotations, asset conversion, required flags, runtime registry, per-frame decompression or scene-specific rules. Moving assemblies, a new visibility algorithm and general compression of mutable ECS data are outside this work.

## Starting evidence and success criteria

The earlier inspection counted emitted data in two Linux release executables. Rebuild both inputs from the same revision before comparing changes. The checked-out demo may use a different grid size.

| Metric | One city | Sixteen cities |
| --- | ---: | ---: |
| Stored engine nodes | 104,037 | 1,655,277 |
| Local transforms in emitted columns | 103,056 | 1,654,450 |
| Distinct 40-byte local transforms | 4,007 | 4,037 |
| Local transform columns, MB | 4.12 | 66.18 |
| Engine nodes, MB | 4.99 | 79.45 |
| Initial slots, MB | 1.25 | 19.86 |
| Change rows in BSS, MB | 2.24 | 35.79 |

MB means 1,000,000 bytes. BSS measures reserved zero-initialized storage. Measure resident memory separately. The earlier estimate of 77,955 candidate nodes used hierarchy, table, local pose and color. It excluded moving branches but did not prove that removing those entities is safe. Equal initial values alone never justify sharing mutable storage.

For a repeated eligible branch with **L** leaves and **P** placements, target **L** emitted leaves, at most **P** placement records and zero ECS rows for the extracted branch. Regular ranges should retain their expressions when possible. For an immutable tracked column of **N** rows, target zero per-row change bytes and zero row visits after a consumer's first acknowledged traversal. Check these counts directly. They make useful acceptance criteria even when GCC dominates elapsed time.

## 1. Establish the reference before changing storage

1. Save a release compiler, representative inputs and measurements under `target/scratch/`. Record the worktree revision, local changes, CPU, GPU, driver, GCC, linker and build options. Copy the full scene directory with its imports for grid variants. Keep the user's scene intact.
2. Compare four configurations during development using separate compiler revisions or test-only switches. Use the original compiler, tracking alone, extraction with existing cells, then extraction with sharing. Run the combined result against the original too. Keep switches out of the public CLI.
3. Use existing small programs and temporary fixtures covering a pure static loop, a mixed building, unrelated prefabs with equal geometry, a flat scene with no repeats, a broad query observing every mesh, and a mutable world with structural commands. Include one large already compact loop to catch accidental expansion.
4. Record stage times for front end, scene planning, world construction, verification, image packing, GCC and linking. Account for overlap between GCC and packing. Report total elapsed time separately. Use temporary counters in development builds only.
5. Count logical entities, retained rows, eligible and rejected branches by reason, unique leaves, placements, change bytes by representation, emitted C bytes and image bytes. Attribute savings after each step to avoid counting the same removed row twice.

## 2. Specialize change tracking by table

### 2.1 Derive a plan from consumers and writers

Today `publication::Plan` records versioned component types and changed scans. `codegen/changes.rs::change_columns` intersects those types with each table signature. A query on one subset can therefore allocate `recs_changed_row` for unrelated tables. The current runtime already coalesces pending writes and selects sparse or dense traversal. Keep those paths where they work well.

Add a compiler-only plan keyed by table and component. Finalize it in `src/native/lower.rs` after publication binding, mutation planning and relation planning, once retained tables are known. Keep the original write routes until the verifier can check the specialization.

1. Build the possible reader set from `changed_scans`, scan tables, pair-driven scans, row reactions and engine-generated consumers. Include readers reached through functions, hooks, handlers and projections. A scan that can bind a future table must participate in the analysis.
2. Build the possible writer set from `Signal::Version`, bound scan and point writes, effects, aliases, address-based writes and structural commands. Include startup, same-value replacement, hooks and writes through borrowed parameters. Reuse the source analysis in `lower.rs::written_tables` where applicable. Unknown sources conservatively reach every compatible table.
3. Connect tables across possible transitions that preserve a component. A value can be written before entering a reader's table. Propagate demand backwards and write reachability forwards. Include swap removal, growth and deletion. For uncertainty or dynamic compositions, keep the current representation for that component's affected transition family.
4. Classify each column with the following precedence. Keep pair and projection version indexes on their existing paths in this change.

| Mode | Required proof | Generated behavior |
| --- | --- | --- |
| Untracked | No possible reader, including after migration | Omit row storage, pending state and marks for this column |
| Initial only | Fixed membership and no write, addition or replacement can reach the column | Traverse normally on first use, then skip the table for this changed term |
| Whole column | Fixed membership and every publishing write covers all rows together | Store one latest version and one pending flag for the column |
| Per row | Any remaining case | Preserve existing typed marks, sparse index, dense scan and migration support |

Implement the first two modes first. Initially keep every uncertain dynamic family per row. A program with unrelated structural commands can still have provably fixed tables.

### 2.2 Bind the correct code before the row loop

- Update storage emission, scan bindings, point access, command publication and migration together. Audit `codegen/{changes,archetypes,archetype_queries,pair_queries,commands,migration,publication}.rs` and `runtime/change_addresses.c`. A removed column must have no surviving address range, initializer, copy, free or write route.
- Bind the mode at the table boundary. Share typed loop bodies across tables with the same requirements. Avoid a switch, nullable version lookup or indirect call per row. Where a mixed dynamic route cannot meet this rule, retain the current per-row path.
- In `begin_change_scan`, preserve cursor acknowledgement even when every table is skipped. For several required changed terms, skip a seen table if any term cannot qualify. Check a whole-column version once. Choose a sparse driver only among remaining per-row terms. If none remain, visit the matching rows contiguously. Apply ordinary filters and pair constraints as before.
- Keep global publication sequencing and overflow diagnostics. If eliminating marks would suppress a previously nonempty publication, retain the minimal pending signal needed to advance the existing counter at the same boundary. Preserve cancellation when commands remove pending rows. Fall back when cancellation cannot be established.
- For whole-column writes, first accept only a proven nonempty full-table scan with an unconditional write on every successful iteration. Reject filters that drop rows, early exits, conditional writes, partial aliases and any additional writer that can publish a subset. Mark once per completed scan. Merge pending marks into the same publication version as ordinary rows in `runtime/change_publication.c`. A failed or empty scan must preserve existing behavior.

Do not replace published versions with a single cleared dirty bit. Two consumers may run at different cadences. A pending bitset can coalesce writes within one publication only. Keep the existing latest-version index for independent row histories. Consider smaller pending storage for fixed columns in otherwise dynamic worlds only after measuring the remaining cost.

### 2.3 Prove the observable behavior

Use the cursor rules in [the RFC](docs/rfc.md) and `src/native/oracle/host.rs`. Compare two consumers with different cadences, two traversals in one invocation, a skipped query, an empty traversal, `break`, a same-value write, a write during traversal, multiple changed terms, a false handler guard and a batch of handlers. Exercise removal, re-addition, retained versions on migration, swap removal and a stale handle. Compare output, emitted event order where specified, and error code and span.

**Exit condition.** Initial-only columns contribute no per-row metadata. Sparse writes still visit candidates without a full scan. A lagging consumer sees the correct latest writes. Dense scans retain contiguous access. The general path passes the same tests with specialization disabled.

## 3. Separate scenery from gameplay before building the world

### 3.1 Replace the all-or-nothing decision

`src/native/instances.rs::freeze_selected` currently decides for an entire `InstanceSet`. A query match or unsupported resource can send all siblings through `rows::Batch`. Move the decision to individual branches after semantic checking and before `Batch::prepare` and `World::plan`. Keep the fast path for already supported fully compact sets.

Build a temporary index over template declarations and eligible ordinary initial entities. Store parent, child ranges, initial entry ranges, varying fields and source spans in flat arrays. Use the engine's actual parent relation. Keep other relations as reference edges. Process forward targets after indexing. Traverse iteratively so deep scenes do not consume the call stack.

### 3.2 Prove which entities must remain addressable

Use a work queue with three independent facts per node. Track whether it needs an ECS identity, whether its world pose or appearance can change, and whether the renderer supports its complete payload. Compute facts once per template when they hold for every copy.

1. Seed identity requirements from user queries, including local and named queries, `.count`, `.nth`, entity-only scans, excluded and optional terms, pairs, projections and `changed`. Match conservatively using table signatures. Cache the result per distinct signature within this compile. Check pair details separately. Distinguish built-in render scans by their origin and supported operation.
2. Keep externally referenced entities, engine resources with observable state, lifecycle work, initializer effects and unsupported payloads. Trace handles through globals, nested records, arrays, prefab arguments, `self`, relation targets and commands. An unreferenced name alone needs no runtime lookup if all references have been resolved. Initially retain named entities when use analysis is incomplete.
3. Follow references from retained nodes until stable. Retain the targets of observable pairs and every ancestor needed by a retained child. Preserve incoming relation queries, target deletion rules and liveness constraints. An unobserved child pointing to a retained parent does not force all its siblings to remain. Reject extraction if the edge can be observed through the parent.
4. Propagate possible motion, reparenting and destruction down the hierarchy. A static local transform beneath a moving parent still moves. Keep such descendants on the existing path. A retained stationary ancestor can support extracted children only when its full world pose, ancestry and lifetime are proven fixed. Keep all ancestors of interactive children as ECS rows when required.
5. Keep cameras, windows, lights in newly mixed branches, water, trails, particles and unsupported render features in ECS initially. Preserve previously supported compact lights and their ordering. Keep any entity with unsupported copy, move, drop or hook behavior. An unknown fact blocks the affected branch. Continue analyzing independent siblings.

Index matching and edges once. Avoid a scan of all queries for every logical copy. Bound work for expressions by existing semantic budgets. Run all validation and capacity checks for the original logical world, including branches that will disappear from storage.

### 3.3 Plan a mixed loop without expanding it

For each template, produce a source-ordered list of retained offsets, a reverse map from original offset to retained rank, and disjoint render candidates. Keep the first copy's HIR declaration IDs stable. Never renumber references in the typed program.

- In `src/native/rows.rs`, iterate retained offsets only. For later copies use checked arithmetic on `first_copy + (copy - 1) * retained_count + retained_rank`. Keep a separate logical cardinality for validation. A retained reference to an extracted template offset invalidates that extraction before committing the plan.
- Apply the same mapping to pair targets, embedded handles, varying constants and the first copy. Skip patches for extracted entries. Handle zero retained rows, one copy, multiple roots and adjacent batches explicitly. Keep handle generations, relative order and identity comparisons consistent for observable entities.
- In `world.rs`, `relations.rs`, `codegen/dynamic_world.rs` and `codegen/engine_tree.rs`, allocate columns, slots, parent links, motion and node images from retained rows only. Avoid arrays sized by all virtual copies. Verify every remaining lookup and engine synchronization path. Preserve the existing ordering rules for light selection and relations.
- Stage each candidate in temporary storage. Commit only after pose validation, reference closure, render planning and cost checks succeed. On rejection restore the original rows for that branch. Keep `compile_for`'s existing expansion fallback for genuinely unsupported initial expressions or shapes. A missed sharing opportunity must never trigger a second front-end pass by itself.

**Exit condition.** A repeated building with a fixed shell and one animated door keeps independent doors, required parents and handles. Its eligible shell contributes no ECS rows. A broad user query restores all matching entities. A single unsupported sibling leaves the other eligible branches compact.

## 4. Share immutable render templates across placements

### 4.1 Identify equal branches without copying them

Start with mixed and fully compact loop bodies. Then feed ordinary initial subtrees through the same analysis so sharing also works across distinct prefab names and separate declarations. Never merge gameplay state based on its initial value.

1. Walk eligible nodes in postorder. Intern one descriptor per distinct node using the complete local render payload and an ordered list of child descriptor IDs. Include mesh tags, exact local pose bits, color, layers, shadow flags, bloom and every other field that can affect the supported render path. Preserve repeated children. Use the existing defaults for absent components.
2. Keep the candidate root's **placement** outside its template key. Include each child's local pose inside its parent's key. A root that draws geometry keeps its own mesh and style in the template. Retain the original declaration and span for diagnostics. Never use a prefab name or a pointer as the equality test.
3. Use a hash to find candidates and compare complete descriptors on a match. Keep exact float bits, including signed zero. Avoid epsilon matching, lossy packing and reordering quaternion operations. Assign stable IDs in source order independent of the hash map iteration order.
4. Count occurrences and leaf totals from the descriptors. Avoid constructing a flat leaf vector for every ancestor. A chain of L nodes should require linear descriptor storage. Select disjoint roots before flattening and flatten only chosen templates. Equal descendants inside different selected templates may still share descriptor storage during compilation.
5. Account for overlap. Compare extracting the parent with the combined savings of its selected children. Recount actual remaining uses after choosing parents. Drop an unprofitable selection and reconsider its children. Bound this to a fixed number of passes. Each graphical primitive belongs to exactly one emitted path.

### 4.2 Keep template storage separate from placement storage

Today `instances::Cells` owns its leaves and placements together. `codegen/engine_cells.rs::emit` sorts and emits a fresh group range for every set. Split this compiler representation into a template pool and placement sets. The generated engine already accepts a group range per set.

| Compiler data | Contents | Emission |
| --- | --- | --- |
| Render template | Ordered leaves, render groups, local bounds, mirror facts | One immutable leaf range and group range per accepted template |
| Placement set | Template ID, root pose, count, ranges, variable axes or expressions | One existing `eng_set` referencing the shared group range |
| Retained batch | Original offsets, ranks, varying ECS data and references | Existing independent typed ECS columns |

- Keep the identity leaf at index zero. Compute template groups once with the existing mesh, layer, radius, shadow and bloom rules. Combine leaf and placement mirror facts per set. Merge compatible irregular placements into contiguous columns for varying axes only. Keep regular ranges symbolic. Reject a merge that forces a large regular domain into explicit rows.
- Reuse `Cells::validate`, `Pose::compose` and the existing uniform-scale and alignment checks. Include every retained ancestor in the placement proof. Nonuniform scales combined with rotations can change composition. A different grouping of floating-point operations can also change the result. Preserve evaluation order where required and reject unproven transforms. Test zero scales, mirrored axes, non-unit quaternions, invalid poses and extreme coordinates.
- Preserve `src/native/mod.rs::emit_program` feature selection for meshes, bloom, lights and shadows even if all corresponding ECS rows disappear. Keep light selection, caster flags, layer masks, color conversion and effect ordering intact. Existing compact light sets can retain their own light ranges.
- Inspect `runtime/engine.c` at `eng_cull_cells`, `eng_draw_cells`, `eng_cull_geometry` and static GPU upload. Reuse the current shader and buffer layout when group ranges are shared. Do not add a per-vertex template search or a per-frame expansion of leaves. Validate bounds against every transformed leaf. A shadow caster can be outside the camera view.
- When profiling shows leaf initializer text dominates GCC time, emit eligible large leaf arrays through `codegen/data.rs` with verified target layout, alignment, endianness and effect-dependent stride. Verify the existing color and bloom packing bit for bit. Preserve standalone `--emit=c`, linked `--emit=obj`, normal builds and split-engine runs. Keep small arrays simple.

### 4.3 Decide when sharing is profitable

Compute byte estimates with actual target layouts. Count only arrays the original plan would emit. Include retained records, placement columns, group metadata, bounds and GPU data. Subtract the cost of the new representation. Compare storage savings, compile work and render cost separately.

The renderer tests a cell before drawing its grouped leaves. A single enormous cell can submit an entire neighborhood when only a corner is visible. It can also increase shadow work, change the selected level of detail or create too many small draws.

1. Prefer compact repeated branches with similar projected leaf sizes. Estimate spatial spread using the root bound, occupied child bounds and distances between children. Count material groups, layer combinations, shadow passes and expected placement uploads.
2. For a widely scattered parent, consider its existing child branches independently. Keep the original path for a singleton with poor locality, tiny groups with high draw overhead or any unproven rendering case. Preserve existing fully compact domains that already scale well.
3. Calibrate selection thresholds on several unrelated workloads. Compare near and distant cameras, partial visibility, all-visible geometry, shadows and multiple views. If GPU work regresses, reduce the chosen group size or reject the transformation. Never trade away geometry, precision, visible detail or shadow quality to meet a timing target.

**Exit condition.** Two unrelated prefabs with equal eligible geometry share one emitted leaf range. Different placements remain independent. A changed color, layer, child pose or shadow flag produces the correct distinct output. The original and compact render paths agree on geometry, visibility and effects within the engine's documented rendering rules.

## 5. Verification and rollout

### Compiler invariants

Extend `src/native/verify.rs` and `verify/storage.rs` at the boundary before C emission. Check retained rank maps, disjoint coverage, valid placement domains, template references, group ranges, required engine features and all remaining entity targets. Verify that every reachable version write has storage or a proven equivalent publication route. Check sizes with overflow-safe arithmetic. Verify ranges symbolically for large loops. Keep these checks out of the game.

### Regression coverage

Extend existing cases first. Add one focused test only for a new contract or concrete regression. Assert observable results and diagnostics. Keep internal size and timing measurements in the development comparison.

| Existing entry point | Cases to cover |
| --- | --- |
| `src/native/tests.rs::frozen_scene_loops_render_the_same_world_as_expanded_ones` | Compare expanded and compact geometry, poses, colors, bloom, layers, bounds, shadows and repeated ordinary prefabs |
| `src/native/tests.rs::scene_loops_expand_when_instances_need_their_own_entities` | Mixed branches, queries matching every child, supported and unsupported siblings, and conservative fallback |
| `src/native/tests.rs::local_transforms_propagate_once_per_changed_branch` | Retained moving parent, fixed siblings, a static child below a changing ancestor and independent copies |
| `tests/native_cli.rs::packed_world_tables_link_and_preserve_writes` | Nested loops, local handles inside records and arrays, parent targets, writes, linked objects and more than a million logical rows |
| `tests/native_cli.rs::runtime_order_follows_deadlines_constraints_and_changed_rows` | Cursor windows, sparse and dense consumers, transitions, filtered scans and identical-value writes |
| `tests/native_cli.rs::engine_lighting_specializes_compact_scenes_and_accepts_published_changes` | Light ties, shadow casters, bloom, separate views and updates after startup |

Use the native oracle for ECS behavior where supported. For small render cases, compare against explicit expansion. Check full transforms and styles in addition to the current rounded position and radius comparison. Use real GPU captures for culling, shadows, mirrored faces, overlap and level-of-detail boundaries. Headless execution verifies startup and simulation only.

### Measurement protocol

Use the same inputs, release toolchain, hardware, driver, resolution and camera path for both sides. Alternate the order of baseline and candidate runs. Keep machine load and power settings stable.

| Question | Measurement |
| --- | --- |
| Is a fresh build faster? | At least seven independent `recs build` invocations per input with fresh output paths. Record median, range, peak compiler RSS, stage times and executable size. Keep OS page-cache conditions comparable |
| Does the game use less memory? | Compare `size -A`, `nm -S --size-sort`, peak RSS, steady resident private and file-backed pages, GPU buffer allocations and upload bytes. Measure after startup and under sustained motion |
| Are frame times safe? | Warm up the same scene, then record at least three runs of 1,000 frames per camera path. Compare median and p95/p99 CPU and GPU frame times, draw calls, submitted triangles, visible instances and shadow passes |
| Is change tracking cheaper? | Compare zero writes, one write, sparse bursts, full-column writes and mixed migrations. Record rows visited, pending marks, bytes reserved, publication time and consumer time |
| Is generated code still efficient? | Inspect `--emit=c` and optimized assembly. Check the row loop for new branches, indirections, allocation, hidden copies and calls. Check generated variant count and GCC time |

Use the existing `ENG_STATS` counters for aggregate renderer data. Collect per-frame samples and GPU timings separately with profiling tools. Vsync-limited FPS alone cannot establish a speedup. If a repeatable frame-time regression appears beyond baseline variability, narrow the optimization and rerun. Treat inconclusive results as unverified. Report measured gains separately from projections.

### Implementation order

- [ ] **A. Reference.** Capture the original results, semantic edge cases and render comparisons. Check that the measurements are repeatable.
- [ ] **B. Change tracking.** Ship untracked and initial-only columns first. Add whole-column publication only after the cursor and mixed-publication cases pass. Measure each separately.
- [ ] **C. Mixed scene planning.** Build the reference graph and retained rank map. Validate decisions against explicit small worlds. Extract safe siblings using existing render cells. Verify that the compiler never constructs removed rows.
- [ ] **D. Shared templates.** Separate placement and template storage. Share across loop sets, then across ordinary subtrees. Add cost selection and compare against C to isolate sharing gains.
- [ ] **E. Integration.** Recompute change plans on retained tables. Exercise all output formats, unrelated dynamic worlds, already compact scenes and the combined large workload. Inspect generated hot paths and profile on a real GPU.
- [ ] **F. Acceptance.** Run targeted release tests during development and `make test` once at the end. Report the before/after table, uncertainty, rejected cases and any remaining regressions. Update implementation status only for completed work. Keep the language contract unchanged.

Each step should be independently reviewable. If a proof fails, preserve the current general implementation for the affected column or subtree. The programmer should never have to reorganize a scene, split a prefab or weaken an ECS query to keep the program correct.
