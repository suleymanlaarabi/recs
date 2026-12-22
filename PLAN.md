# CPU rigid-body physics at 240 FPS

## Goal and constraints

Target smooth 240 Hz presentation on the Core Ultra 9 185H with the current 150-layer pyramid (11,325 bricks). Use it to expose scaling problems shared by stacks, destructible structures, moving platforms and dense debris. Keep all physical decisions in [physique](scenes/libs/physique/physique.ecs). The compiler and worker runtime must solve general problems with indexed data and parallel execution.

Keep the fixed 16,666,667 ns physics period, four substeps, contact points, friction, restitution, angular motion and interpolation. Keep one implementation per behavior. Use separate builds of the baseline and each completed change for comparisons. Do not introduce quality settings, scene-specific thresholds, frame-dependent sleeping or alternate solvers.

**Budget.** A presented frame has 4.167 ms. Four frames share 16.667 ms of throughput budget. With synchronous physics the frame containing the step still has only 4.167 ms including rendering and ECS work. Measure that frame separately. A fast average across four frames can hide a visible hitch. Report any remaining gap after these three changes.

## Establish a comparable baseline

Use the [performance workflow](docs/performance.md) for the reusable three-shot comparison. The specialized workloads below answer narrower questions about support, contact churn and solver scaling.

- [x] Add a scripted benchmark using the playable Pyramid and shared physics library.
- [x] Provide compact summaries of existing profiler and compiler plans.
- [ ] Record a reference and a candidate from matching headless and window runs with idle machine conditions.
- [ ] Verify the 240 FPS target during the scripted destruction sequence.

**Wake diagnostic (a10f4ca, 2026-12-21).** Temporary instrumented copies of the three-shot workload, release compiler (SHA-256 prefix `411bcb17ecc2`), `-O3 --ticks 1000 --tick-period 4166667ns`. Step 29 had 57 awake bodies and 33 retries. Step 30 had 11,326 awake, 22,490 accepted manifolds, 80 retries and 11,121 calls to `phyWake` from the last loop in `phyExpand`. The run ended with 691 displaced bricks. Suppressing only those calls in a diagnostic copy through step 34 yielded 261 awake, 541 manifolds and 113 retries at step 30, then 6,275 awake, 876 retries and 2,252,730 queue visits at step 33. These counts isolate early expansion, not physical necessity or a speedup.

### 2026-12-21 implementation and measurements

- [x] Classify failed pressure tests. Without island expansion, 5,349 of 6,223 failures through step 33 had no stationary support. An experimental release without replay displaced 3,573 bricks and was discarded.
- [x] Refit compressive pressure after releasing tensile points, drain redistributed reactions, batch unsupported columns and charge queue visits per island. Restore accumulated impulses on failed attempts and reuse unchanged packet geometry. Step 30 now has 247 awake bodies, 511 accepted manifolds and 10 retries. At step 31 expansion still wakes 11,326 bodies. A separate intermediate build measured 11,200 bricks more than 1 cm from their origins at step 60. That observation includes motion induced by the fallback.
- [x] Balance the four-way BVH after spatial insertion, allow workers to claim unstarted chunks, hand off dependent blocks locally and count completion at graph sinks. Give short jobs priority on hybrid performance cores. Publish pose pairs and defer extra periodic phase steps when the real graphics frame budget is exhausted. Deadlines are retained. A 1 ns real-window stress test processed consecutive deadlines 1, 2 and 3 across three frames. The same program processed eight deadlines in a 10 ns virtual tick. A separate worker stress test verified exactly one update per row in 20,000 dispatches with varying grain.
- [x] Compare the unchanged three-shot benchmark at `-O3` against `a10f4ca`. Three interleaved window runs per build on the 185H gave 86.0, 83.8, 79.8 FPS before and 102.7, 104.1, 73.4 after. Median run P95 fell from 18.47 to 16.53 ms and P99 from 32.36 to 18.06 ms. Median fraction above 4.167 ms fell from 67.0% to 57.5%. There was substantial variation. Raw local logs are in `target/recs-budget-*.log`. The current panel reports 119.99 Hz.
- [x] Compare 180 virtual steps in `target/recs-before/summary.json` and `target/recs-budgeted/summary.json`. Both profiled step distributions report 29.36/33.55/41.94 ms at P50/P95/P99. Maximum changed from 60.93 to 58.95 ms. Displaced counts changed from 691 to 654. Two additional runs reproduced 654 at step 180 and 668 at 181. Off-center load, support removal, independent stack, collision events, virtual deadlines and partition tests pass.
- [x] Estimate transfer overhead on Intel Arc integrated graphics. A temporary SDL3/Vulkan probe submitted one upload and matching download with a blocking fence, checked endpoint bytes and timed 200 iterations after 20 warmups. At 362,400, 724,800 and 3,604,800 bytes each way, P95 was 0.44, 0.31 and 0.72 ms respectively. These samples exclude collision generation, solver dispatches and concurrent rendering. Keep constraint data resident for a future compute experiment.
- [ ] **Next** isolate the dependency cone of a failed boundary. Current replay still reruns unrelated sweeps. Validate the displacement difference and penetration against the reference before attributing later movement to unavoidable collapse.
- [ ] Separate simulation ownership from presentation. `SyncPhysics` captures the two poses in one CPU buffer. `PresentPhysics` still checks live query membership and writes ECS transforms. The graphics backend still consumes the same hierarchy for meshes, culling and shadow updates. Publish immutable instance identities, poses and conservative bounds together, queue structural edits and input by deadline, and move interpolation to a GPU pass shared by shadow and color draws. Measure snapshot age alongside render intervals. The current scheduler remains synchronous and sustained overruns can accumulate lag.

The initial headless observation was one awake projectile followed by 11,326 awake bodies at physics step 57. At least 11,323 remained awake through step 240. Only 569 bricks crossed the one-metre scoring threshold. That score does not establish which bodies can safely sleep. The ten-shot instrumented run attributed roughly 51% of step time to solving, 30% to detection and 15% to island management. Reproduce these figures with a compiler built from the current checkout before using them to prioritize individual kernels.

- Build the compiler once. Compile both baseline and candidate scenes with the same target and `-O3`. Preserve the working scene. In a temporary copy replace only the firing input with a shot counter limit. Keep the original camera, aim, speed and cooldown. Run one shot and ten shots separately for 960 ticks at 4,166,667 ns per tick. Include an idle run. Record the impact step.
- Use `recs run <copy> -O3 --ticks 960 --tick-period 4166667ns --profile <path>` for attribution. Use unprofiled native runs for elapsed time. Avoid printing per body or timing individual contacts. Never sum overlapping worker and parent times.
- Compare at least three interleaved runs on the same power profile. Report median and p95 step time, worst impact step, CPU time, peak retained bytes and allocations after warmup. Separate pre-impact, first impact and sustained collapse. Record active bodies, active constraints and contact churn alongside time.
- Repeat with a fully moving debris pile, two independent stacks and a moving or removable support. Use equal work to isolate solver gains. A solver benchmark must start with the same bodies, contacts, impulses and ordering on both builds.
- Finally run the windowed scene at 1280 × 800 with its existing shadows and HUD. Record CPU frame time, presentation intervals, p99, fraction above 4.167 ms and catch-up steps. Identify any display cap. Headless results alone cannot establish 240 FPS.

## 1. Wake bodies by changes in mechanical equilibrium

**Outcome.** An impact should cost roughly as much as the region it destabilizes. Genuine support loss must still be able to wake the entire structure in the same step.

### 1.1 Retain the last balanced support state

Start in [support.ecs](scenes/libs/physique/support.ecs), [islands.ecs](scenes/libs/physique/islands.ecs) and [solver.ecs](scenes/libs/physique/solver.ecs). Keep `phyBalance` for newly created stacks. Replace the loaded-component union in `phyWakeLoads` with a work queue over incident load-bearing contacts. Keep connectivity for island bookkeeping separate from the decision to wake.

1. Give each body a head index into its incident contact list. Store links for both endpoints in separate compact arrays keyed by manifold slot. Use the same adjacency for section 3. Keep stable entity identity across dense row swaps. Unlink both endpoints before recycling a slot.
2. On transition to rest retain each support's local anchors, normal and balanced per-point impulses. Reuse the existing cache where possible. Keep the equilibrium reference separate from the latest active solver result. A slowly increasing load must accumulate against the same reference.
3. At rest verify compression, friction limits, force balance and torque balance about the center of mass. Store only the margins needed for fast rejection. If the support arrangement cannot be certified, keep the body active. Never infer stability solely from low velocity or a connected path to the ground.
4. Use consistent substep units. For an impulse change ΔJ at offset r, accumulate Δv = invMass × ΔJ and Δω = invInertiaWorld × (r × ΔJ). Compare the induced surface motion over the step with the existing slop and rest tolerances. Account for the new and old lever arms separately when anchors move.

### 1.2 Propagate only the disturbance

- Seed a deterministic queue from direct impacts, impulses, forces, teleports, changed mass or shape, moving supports and removed loaded edges. Capture the old load before `phyUnlink` clears the cache. Gravity or timestep changes invalidate all affected equilibria. Sensors never carry force.
- Wake both dynamic endpoints of a hard impact before solving. For each disturbed sleeper, gather all incoming changes in stable contact order. First test whether the retained support points can absorb the new load without tension, sliding or tipping. For planar supports reuse the pressure calculation in `phyBalance`. Wake on an infeasible, singular or uncertain result.
- Forward any redistributed reaction to the opposite endpoints, even when the body itself remains at rest. Deduplicate queued bodies with generation stamps. Requeue a body on a new material change. For cyclic dependencies with no certified equilibrium, activate the affected component. Never impose a spatial radius or maximum wake count.
- Solve active-to-sleeping contacts provisionally using the existing `phyBoundary` and `phyReaction`. If a boundary breaks, include the newly active mass in the current substep. Save pre-solve velocities, accumulated impulses and any advanced poses for the affected solve region. Restore them before replaying dependent constraints. Apply external impulses, gravity, restitution and warm starting exactly once in the accepted result.
- Make the active set grow monotonically during retries. If repeated expansion would cost more than solving the connected region, wake that region and finish the same solver pass. Commit caches and publish events only after acceptance. Allow sleep again on later steps using the existing quiet interval.

### 1.3 Remove sleeping bodies from routine work

Maintain a dense active list and inverse membership map. Populate it on creation and wake, remove by swap on sleep and repair moved indices. Keep sleeping leaves in the BVH so fast bodies can find them. Restrict integration, acceleration, tensor refresh, writeback and presentation updates to active or externally edited bodies. Process the final resting pose once.

Audit `StepPhysics`, `PhyBodyEdits`, `PhyShapeEdits`, `SyncPhysics` and `PresentPhysics`. Distinguish the solver's own writes from external edits by comparison with the last published state. Handle departures and row remaps even when the active list is empty. Section 3 removes the remaining global pair scans.

**Acceptance.** Inspect awake count, queue visits, retries, active constraints and time per step. A local hit must leave independently balanced regions asleep. Remove a base, push a stack slowly past its tipping point and hit it sideways. Check for hanging bodies, delayed collapse, lost momentum and creeping. Compare penetration, impact response and settling against the baseline. Target a fivefold reduction in active constraints during localized disturbance where equilibrium permits it. Measure the fully active case separately.

## 2. Compile and schedule independent constraint batches

### 2026-12-21 validated indices and buffer versions

- [x] Dynamic dense queries retain the generation and row in one 64-bit entry per entity slot, up from 32 bits. Guarded immutable lookup results can index columns of the same query until publication. Row swaps and recycled generations have regression coverage.
- [x] The dispatcher reuses validation for unchanged global partition tables in constant time. Generated writes, mutable calls and parallel writers invalidate stamps. The plan checks lengths and width and retains sentinel traps. Conservative invalidation can rebuild after an idempotent write.
- [x] Prove parallel range and partition indices and omit duplicate checks when the shape is stable. The pre-LLVM plan for `phySweep` went from 24 checks to 8, with 16 proved indices. Release build and 113 tests passed, with one ignored.
- [x] Compare against `2d6b755` using the current 7,260-brick workload (`b6d02b6b764b`), three shots, 180 physics steps, native `-O3`, virtual 4,166,667 ns ticks. After one warmup per executable, four runs each in ABBA order repeated twice gave median elapsed times of 1.423 and 1.399 s. Ranges overlapped and all outputs matched, including 91 displaced bricks. See `target/indices-after/interleaved.log`. Earlier runs under concurrent load were excluded.
- [x] Fresh profiles in `target/indices-reference` and `target/indices-final` showed 181 versus 188 builds and 23.87 versus 18.89 ms cumulative partition maintenance. Step P50 was 16.78 ms for both and P95 increased from 20.97 to 25.17 ms. These samples do not establish a sustained speedup or window FPS.
- [ ] Next measure whether unchanged writes in packet preparation account for the additional graph rebuilds and isolate worker idle time during the slowest steps.

- [x] Trace the failed reverse-map proof. The first motion gather used a global constant sentinel where lowering expected a literal. The partitioned sweep now emits separate Warm, Soft and Relax callbacks with zero motion claims.
- [x] Validate compact row groups and dispatch dependency blocks. A nine-group runtime replay matched serial results across 128 sweeps with both four cores and the default worker pool, including row permutations.
- [ ] Reduce graph maintenance during churn. Current construction runs on the dispatcher and rebuilds the graph after a membership change. Use the profile's partition counters to track this cost and worker idle time.

**Outcome.** Reduce cost per constraint when the entire scene moves. Preserve the existing order of operations on each writable body. Four substeps currently require one warm sweep, four soft sweeps and four relaxation sweeps. Nine colors produce 81 range submissions, including ranges small enough to execute locally.

### 2.1 Recover the existing ownership proof first

The [parallel loop contract](docs/rfc.md) already recognizes a read-only reverse map. The previously inspected IR contained four claim-check sites in the sweep kernel. Verify this against a freshly built compiler before changing the language.

1. Trace `phySweep` from [solver.ecs](scenes/libs/physique/solver.ecs) through `analyze_parallel` in [lower.rs](src/native/lower.rs), `buffers::checked_owner` and LLVM emission. Use `--emit=hir` and `--emit=llvm-ir`. Identify which access first forces claims and whether the cause is a stale binary, a different HIR shape, capture analysis or an unproved alias.
2. Normalize only equivalent expressions with preserved evaluation and trap order. Every access to a written buffer must have the same immutable owner map and base, with the checked row identical to the indexed row. Verify bounds and offset arithmetic. One unproved access prevents removing claims for that buffer.
3. Confirm the optimized sweep has no `recs_claims_check` for proven motion accesses. Keep the failed-owner bounds trap and `N105` for conflicting unproved accesses. Check a mismatched map, changed base and duplicate writer. Do not attach blanket LLVM `noalias` attributes to potentially overlapping buffers.

### 2.2 Reuse a validated partition across sweeps

Replace the repeated `phyOwn` work for sparse colors and body-count-sized maps for dense colors with a compact partition of writable indices. Construct it while assembling batches. Store endpoint rows and writable masks once per packet. Assign each color to one construction worker. Validate all its writers together using a generation-stamped scratch array reused across colors. A row may recur across colors, never across writers within one color. Shared static and sleeping endpoints are read-only.

Expose the guarantee through a compiler-recognized partition iterator if the existing proof cannot express reuse. The compiler must tie each borrowed index to the validated partition, destination and iteration. Freeze membership and destination shape during use. Invalidate on row remap, recoloring, packet movement, wake, sleep or buffer resize. Reject escaping references. Keep the API independent of physics. Specify lifetime, diagnostics and failure behavior in [the RFC](docs/rfc.md) before introducing new syntax. Carry the proof through semantic effects, typed HIR verification, native lowering and LLVM emission.

### 2.3 Schedule blocks by actual dependencies

1. Split large colors into contiguous runs of SIMD packets. For each writable body remember the previous block that touched it. Add a dependency from that block to the next one in the original color order. Deduplicate block edges. This creates a forward-only graph. Read-only endpoints add no dependencies.
2. Build the graph once for stable membership. Reuse it across sweeps with fresh predecessor counters. Keep explicit boundaries around integration, boundary reaction reduction and any change to the active set. Rebuild invalidated blocks before another sweep.
3. In [workers.c](src/native/runtime/workers.c) let the caller and persistent workers consume ready blocks. Publish completed writes before releasing successors. Use acquire/release synchronization, worker-local queues and stealing for uneven work. Avoid a global atomic operation per contact. Keep tiny runs local using the same execution contract.
4. Preserve RECS trap and effect semantics. Only overlap operations proven independent and safe to reorder. Validate indices before dispatch and preserve observable failure order. Keep event publication outside worker tasks.
5. Measure graph construction, worker idle time, longest dependency chain and packet occupancy. Include graph maintenance in the cost. Tune block size against cache footprint and available parallelism on the hybrid CPU.

### 2.4 Reduce memory traffic in the solver

Keep eight-wide packets. Separate frequently accessed velocities, effective masses and accumulated impulses from geometry used only in preparation. Group packets by point count and writable endpoint pattern. Keep packet order stable within each body's dependency chain. Inspect generated LLVM and assembly for runtime pass branches, unnecessary packet copies, stack spills and scalar lane shuffles. Specialize known Warm, Soft and Relax calls before adding intrinsics. Measure packing and scattering separately.

**Acceptance.** Replay identical fully active inputs. Require identical per-body results for scheduling-only changes and stable results across worker completion orders. Verify no missing constraints or repeated writes. Target half the baseline solver time including preparation and scheduling. Track peak bytes per active constraint and reject a dense bodies-times-colors allocation.

## 3. Maintain collision pairs, manifolds and packets incrementally

- [x] Maintain candidate links, cut sets and persistent packet bins. Targeted coverage includes sliding, pivoting, sleeping contacts, sensors, immediate row reuse and overflow colors.
- [ ] Verify the remaining collapse and geometry tolerances against the reference. Record penetration, drift and presentation intervals under matched load.

**Outcome.** Charge detection and preparation to changed bodies and contacts. Preserve exact contact lifecycle behavior even when nothing needs solving.

### 3.1 Update candidates from incident edges

In [broadphase.ecs](scenes/libs/physique/broadphase.ecs), keep the existing four-way BVH and fat bounds. Replace whole-edge filtering in `phyDetect` with the adjacency from section 1.

- Feed moved, reinserted, created and removed bodies into dense queues. A tight box moving inside its fat box still invalidates incident contact geometry. Only a fat-box exit, shape change or membership change requires a new tree search.
- On reinsertion compare old neighbors with new hits. Retain overlapping slots, unlink lost ones and allocate only new ones. Canonicalize endpoint identity and deduplicate hits when both endpoints move. Merge worker results in stable order. Retain non-touching candidates until their fat boxes separate.
- Keep dirty flags for topology, geometry, material and velocity-dependent data. Queue a slot once per step. Validate generations before consuming queued work. Repair dense rows after swap removal without treating a replacement entity as its predecessor.
- Update island links on contact transitions. On removal, search only the affected component for a remaining path. Batch multiple cuts in one component. Preserve anchoring, support loss and color ownership when components split or merge.

### 3.2 Separate geometric validity from solver validity

`phyNarrow` currently clears `prepared` before it knows what changed. Replace that decision with independent validity checks.

| Change | Reusable state | Required work |
| --- | --- | --- |
| Unchanged pair | Geometry and valid solver data | Refresh velocity-dependent terms and subscribed events |
| Common rigid motion | Local anchors and feature identity | Transform normals and lever arms, update world-space terms |
| Small relative motion | Anchors if certified | Recompute separation and drift, check contact footprint |
| Feature change or uncertain bound | Matched impulses where valid | Run exact shape tests and rebuild affected points |
| Mass, friction or restitution edit | Valid geometric features | Refresh material, effective masses, impulse limits and bounce |
| Wake, sleep or row remap | Valid geometric features | Repair endpoint indices, writable masks and partition proof |

Compare relative transforms against the last full geometric reconstruction. Bound displacement by relative translation plus rotational sweep at the furthest relevant point. Include unretained corners, face boundaries and rotation about an existing edge. Use existing slop and feature scale. Never accumulate sub-threshold drift by resetting the reference on every reuse. If contact onset, separation or a sensor transition is uncertain, run the exact test. Reproject cached friction into the new tangent basis and clamp it to the current friction cone.

### 3.3 Keep packet membership stable

Replace global bin reconstruction in `phyIslands` and `phyPrepare` with persistent per-color bins keyed by point count and endpoint type. Store a slot-to-packet-and-lane index and the inverse mapping. On deletion clear the lane and its accumulated impulses. Fill holes before allocating. Make inactive lanes safe before every gather, divide and scatter. Rebuild only changed lanes. Compact locally when measured wasted lane work outweighs movement and partition rebuilding. Preserve per-body constraint order and update section 2 dependencies on every relocation.

Keep [events.ecs](scenes/libs/physique/events.ecs) independent of solver participation. Publish Started once, Stayed according to the existing awake and fixed-sensor rules, and Ended once on separation or removal. Preserve stable ordering and the compile-time `PHY_TRACK` elimination. A sleeping pair left off the dirty queue is still present.

**Acceptance.** Compare candidate sets, touching pairs and event traces against the baseline on slow sliding, edge pivots, rotating boxes, sphere impacts, sensors, despawn and immediate respawn. Count visited edges, exact tests, reused contacts, rebuilt lanes and stale references. Target half the combined detection and preparation time on coherent motion. Verify that chaotic motion stays competitive and repeated resets reach a stable memory footprint.

## Compiler optimization handoff (2026-12-22)

- **Done.** Parallel row kernels accept guards, branches, effect-free setup, calls and point reads. Legality comes from the system effect analysis and loan checks apply per system (`src/native/execution/row_kernels.rs`, `effects.rs`). Grain follows estimated row cost. Conditional row fields stay in registers so branches become vector selects. Local float accumulations carry `reassoc`. Explain reports the actual reason for each serial system.
- **Verified.** All workspace tests. Same 200-tick output as `1a80bf7` on the five scenes. A 200,000-row synthetic scene went from 228 to 65 us per tick. Port Soleil has 7 row kernels instead of 0 at unchanged tick time, since its tables are small. The pyramid run time is unchanged.
- **Rejected by measurement on the scripted pyramid.** Removing every remaining buffer check, removing claims, `contract` on all float arithmetic, and compiling one unsplit module each stayed within run-to-run variation (about 1%, 4 to 5 runs). The guarantees stay.
- **Open.** `1a80bf7` itself occasionally displaces 1,382 bricks instead of 1,366, so replay is not fully deterministic. Find that race before relying on displaced counts.
- **Next.** `pickSync` is the largest exclusive cost of the current pyramid (7.8M calls, 1.34 s of profiled time). Update the picking tree on demand, when a ray is cast.

## Compiler simplification handoff (2026-12-22)

- **Done.** One world layout: every table uses the archetype runtime and can migrate. Removed the static and non-migrating modes, system graphs, system fusion, field columns, arithmetic handles, small-scan clones, cardinality scans, sparse row reactions and the unused C runtime. The verifier checks invariants instead of running each planner twice. Per-scan and per-field publication data live in `ScanPlan`, `FieldPlan` and `RowReaction`. Engine functions live in `engine_calls.rs`.
- **Verified.** All workspace tests. Same 200-tick output as `9be9d08` on the five scenes and nine examples. Scene times are unchanged. The scripted pyramid physics step averages 34.3 ms before and 34.9 ms after over 8 runs each. Without the first pair of each series the gap is 0.4%.
- **Open.** `feedback.rs` enforces a language rule (a reaction cannot change its own sources) at run time and few programs reach it. Replacing it needs an RFC decision. `Gen` still finds locals by formatted names.

## Delivery order and decision criteria

1. Capture the baseline. Land incident links, equilibrium propagation and active-body processing. Check physical behavior before measuring the gain.
2. Fix ownership analysis, then measure partition reuse, block scheduling and packet layout independently on the same fully active workload.
3. Reuse incident links for candidate maintenance. Add geometric validity checks, then persistent packets. Rerun the three workloads and the windowed scene.

Keep an optimization only when its end-to-end benefit exceeds run-to-run variation without a material physical regression. Report deviations in impact timing, maximum penetration, resting drift, displaced-body count and visible collapse. Compare distributions and video for chaotic motion. Require exact event semantics and deterministic replay of the same build. The speed targets above are engineering goals and must not be multiplied into a predicted FPS.

## Design references

- [Box2D simulation islands](https://box2d.org/posts/2023/10/simulation-islands/) covers connectivity, wake propagation and splitting.
- [Jolt architecture](https://github.com/jrouwe/JoltPhysics/blob/master/Docs/Architecture.md) describes parallel scheduling and large-island splitting.
- [Box3D](https://box2d.org/posts/2026/06/announcing-box3d/) and [SIMD for Collision](https://box2d.org/posts/2026/07/simd-for-collision/) give context for wide solvers and shape-dependent SIMD gains.
- [Contact Recycling](https://box2d.org/posts/2026/10/contact-recycling/) explains relative-motion reuse. Derive tolerances from RECS geometry and error budgets.
