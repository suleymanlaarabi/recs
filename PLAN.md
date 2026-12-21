# RECS performance plan for Demolition and Physique

This is an implementation proposal. All new syntax, CLI options and performance thresholds below are design targets. Update `docs/rfc.md` with each accepted language change and keep the executable examples in sync. Keep the physics algorithms in `scenes/libs/physique/`. The compiler should understand storage, access and publication, without knowing what a rigid body is.

## Delivery order

| Milestone | User-visible result | Evidence required to proceed |
| --- | --- | --- |
| 1. Profiling and optimization diagnostics | Find expensive work and explain generated code | Reproducible baseline and zero instrumentation in ordinary binaries |
| 2. Typed dynamic buffers | Replace fixed contact and cache limits | Checked growth, direct access and no allocation after warm-up at stable capacity |
| 3. Dense query-local storage | Keep solver data attached to matching entities across migrations | Correct identity, direct indexed columns and incremental membership maintenance |
| 4. Query entry and exit notifications | Maintain external caches and wake affected islands | Exact published deltas, bounded work per change and correct support removal |

Build one shared membership mechanism in milestone 3. Milestone 4 exposes its deltas to programs. A notification-only query must work without materializing dense columns. Ship one implementation of each behavior. Profiling is a diagnostic build request and must never select different gameplay semantics.

## Establish a baseline before changing code

- [x] Record the commit, working tree diff including untracked scene sources, compiler and LLVM versions, CPU, affinity, optimization level, allocator, clock and sample counts. Save the original executable and a deterministic input fixture outside timed regions.
- [x] Build with `cargo build --release`. Check with `target/release/recs check scenes/demolition/main.ecs`. Run the neutral smoke test with `target/release/recs run scenes/demolition/main.ecs -O3 --ticks 350 --tick-period 16ms`. Neutral input never fires. Keep compilation and launch outside simulation timings.
- [ ] In a test fixture, fire exactly once from the initial aim in Update after physics step 400. Count actual 8 ms steps, including catch-up. Record contact pairs, contact points before and after island compaction, solver visits, cache hits, wake reasons, score and live handles. Capture counters in memory and print after measurement.
- [ ] Add cases for a missed shot, direct charge hit, removal of a supporting body, a moving platform, repeated rebuilds, a migration that keeps both required components, and a dense pile beyond the old limits. Test the physics library separately from rendering.
- [ ] Keep a small deterministic reference solver trace for fixed ordering. For different legal iteration orders compare physical invariants, tolerances and gameplay outcomes. A matching final score alone cannot establish equivalence.

The exploratory shot used 104 initial bodies. At step 400 there were 103 touching pairs, 457 contact points and zero active points. At step 401 the extra shell woke all 457 points. Steps 401–448 accumulated 267,936 solver visits with 12 passes. Removing the count-based wake in a temporary copy gave zero visits in that interval. Both runs scored 39 blocks by step 700. Reproduce these counts before using them as a comparison. They measure work, not elapsed time. Simply deleting the wake condition can leave a stack asleep after its support disappears.

### Reference measurements

The original compiler and headless executables were saved from commit
`f5f5930` with a clean tree. The reference used Rust 1.102.0-nightly,
LLVM and Clang 23.1.7, glibc 2.44, and an Intel Core Ultra 9 185H. The
virtual clock advanced 16 ms per frame and admitted two 8 ms physics
steps per frame. The neutral run completed 350 frames with all five shots
remaining. The deterministic shot fixture fired after step 400. It
reproduced 103 touching pairs, 457 contact points and zero active points
at step 400. At step 401 all 457 points became active. Steps 401–448
reproduced 267,936 visits. The complete 700-step trace matched across
`-O0`, `-O3` and profiled `-O3`, with 39 blocks and 3,900 points at shutdown.

Additional baseline probes covered a miss, one direct detonation, repeated
rebuilds, support removal with and without a replacement spawn, movement of
a kinematic platform and an unrelated archetype migration. The dense
52-body fixture reached the current 4,096-contact limit as expected. Keep
the fixture outcomes when replacing the library's storage and wake logic.

The ordinary candidate and original executable had byte-identical
`.text` sections and the same 1,073,848-byte total size. The ordinary
candidate had no linked `recs_profile_*` symbols. In 16 paired neutral runs
pinned to CPU 2 after three warm-ups, whole-process medians were 81.97 ms
original, 82.09 ms ordinary candidate and 82.96 ms profiled candidate. The
paired median change for profiling was +1.16%, with a bootstrap 95%
interval of +0.29% to +1.58%. These process timings include startup and
report writing. The ordinary candidate's timing difference was
inconclusive. A phase-by-phase benchmark and the solver comparisons
required for the exit gate are still pending.

## 1. Profiling and optimization diagnostics

### Interface and instrumentation

- [x] Add `recs run FILE -O3 --profile PATH` for a versioned JSON report and `recs build FILE -O3 --explain PATH` for compiler decisions. Validate arguments in `src/main.rs`. Explain must work on a cache hit. Include instrumentation and its ABI in relevant cache keys, exclude report destinations, and test alternating ordinary and instrumented builds.
- [ ] Assign stable source identifiers from relative file, span, declaration and specialization. Preserve them through HIR, native lowering and fusion. Report the generated kernel and its constituent systems together when fusion makes individual timings meaningless. Never split a fused loop to attribute time.
- [x] Instrument outer phase, work item and publication boundaries in `src/native/codegen/llvm/{program,cadences,publication,events}.rs`. Use a monotonic host clock independent of virtual game time. Label elapsed time accurately. Report frame, phase, step and invocation distributions separately. Track nested inclusive and exclusive time without double counting.
- [ ] In query, command and event lowering count candidate rows, yielded rows, actual point probes, commands applied, migrations, events emitted and deliveries. Count change notifications only where tracking exists. Distinguish missing metrics from zeros. Derive counts from range lengths when valid, accumulate sparse counts locally, and flush once per kernel. No per-row clocks, atomics, formatting or allocation.
- [x] Preallocate counters and bounded histograms by generated ID. Document histogram precision, saturation and discarded samples. Report sample count, total, p50, p95, p99 and maximum. Separate Startup, warm-up, steady state and Shutdown. Collect capacity, peak live bytes, growth count and bytes relocated for the next milestones when available. Mark estimates explicitly.
- [x] Emit the report once after the last measured publication. Keep the game's stdout unchanged. Diagnose write failures. Never instrument normal builds or retain unused report strings, branches or runtime symbols. Verify via LLVM IR and linked symbols.

### Explain what actually happened

- [ ] Capture decisions where the compiler makes them, starting with `src/native/execution/fusion.rs`, query planning, sparse change traversal, storage selection and LLVM emission. Record source site, decision, reason, relevant proof or blocking dependency, and selected layout. Group repeated failures by source site.
- [x] Distinguish RECS eligibility from LLVM results. Obtain optimization remarks for vectorization and missed opportunities when available. Otherwise report unknown. Inspect optimized machine code for remaining bounds checks, aggregate copies, indirect calls and repeated location resolution in `phySolve`. An unoptimized IR dump cannot prove a final cost.
- [x] Test known fused and unfused systems, early loop exits, empty queries, event fan-out, reused artifacts and sparse windows. Compare counts against hand-computed fixtures. Check identical virtual-clock outputs with profiling enabled and disabled. Measure instrumentation overhead separately. Use ordinary binaries for speed claims.

The shot profile attributes more than 99% of sampled physics-step elapsed
time to `StepPhysics`. In the ordinary linked executable, `phySolve`
retains bounds checks against the fixed body capacity and direct calls to
vector arithmetic helpers. The inner solver uses the gathered arrays
without entity-location lookups or indirect calls. Contact fields and
motion aggregates spill into a 584-byte stack frame, with scalar and
vector moves in the contact loop. The disassembly does not establish
the latency attributable to those moves.

A separate CPU sample on 25 headless replays per fixture retained the
ordinary LLVM inlining decisions. At rest the largest named physics
functions were `phyBoxes` (58 samples), `phyClip` (41) and `phyFace`
(23) out of 295 executable-text samples. During flight before impact
`phySolve` led with 216 of 464 samples, followed by `phyIslands` (21)
and `phyBoxes` (15) among named physics functions. During impact
`phySolve` led with 258 of 659, followed by `phyBoxes` (59) and
`phyClip` (28). Samples attributed to a function exclude time in its
outlined callees. A separate burst fixture rebuilt every ten physics
steps from step 400 across 50 runs. In 631 samples from the rebuild
windows, the largest named physics costs were `phySolve` (253),
`phyBoxes` (30) and `phyIslands` (24). These windows include physics as
well as the rebuild publication and exclude shutdown printing.

**Exit gate** — Produce a ranked breakdown for idle, flight, impact and rebuild. If StepPhysics dominates, isolate detection, islands, warm start, solve and save with fixture counters or external sampling. Preserve inlining in the measured build. Identify which costs belong to the library before modifying compiler code.

## 2. Typed dynamic buffers

### Language contract

Proposed example for `solver.ecs`, using the existing Contact value type.

```ecs
mut contacts: Buffer<Contact> = [];

fn beginStep() {
    contacts.clear();
}

fn append(c: Contact) {
    contacts.push(c);
}
```

- [ ] Start with uniquely owned mutable global buffers of fixed-layout values including entities, vectors, arrays and nested plain structs. Exclude references, owned strings and nested buffers until destruction and relocation are specified. Diagnose unsupported elements at their declaration. Keep ordinary fixed arrays unchanged.
- [ ] Specify `.count` and `.capacity` as u32, `.reserve(n)` as minimum total capacity, `.push(value)`, `.clear()`, `.truncate(n)`, checked indexing, field mutation and borrowed iteration. Truncation cannot grow. Clear and truncate retain capacity. Read only the initialized prefix. Never expose spare memory. No implicit whole-buffer copies.
- [ ] Evaluate indices and values exactly once in source order. Materialize the argument of `b.push(b[i])` before growth. Reject structural mutation while a view, element loan or iterator is live, including calls through helpers. Allow proven disjoint field writes. For two dynamic indices provide a checked distinct-pair borrow with one bounds check per index and one inequality test before forming mutable references. Reject aliasing without generating invalid LLVM metadata.
- [ ] Model length, capacity and element reads and writes in effects, scheduling and borrow analysis. Initially reject reactive dependencies on buffer contents where tracking is undefined. Preserve runtime error order and source spans for out-of-range access, integer overflow and allocation failure.

### Lowering and migration

- [ ] Add syntax and types in `src/syntax/` and `src/semantic/`, explicit typed operations in `src/ir.rs`, verification in `src/ir/verify/`, and native plans in `src/native/{low,lower,verify}.rs`. Verify element layout, alignment, ownership and index types again before code generation. Update HIR dumps, LSP and Tree-sitter with the syntax.
- [ ] Lower to a typed base pointer, length and capacity. Reuse checked capacity growth and storage errors from `src/native/runtime/storage.c`. Check length addition and byte multiplication before allocation. Support over-aligned types only with a matching allocator. Keep growth cold, reuse allocation across steps and free it at teardown. A reserved empty buffer must never require a load from its base.
- [ ] Generate a direct store and length increment on the common push path. Hoist invariant base and length for proven stable loops. Eliminate redundant checks using dominating range facts and invalidate proofs on mutation. Use typed field addresses for contact impulse updates. Confirm no full Contact copy survives when only a field changes.
- [ ] Convert `contacts` and `phyCache` first. Replace CONTACT_LIMIT sentinels with an explicit end index outside the valid range. Keep previous impulses readable until warm start finishes. Compact active contacts in place with a write cursor, then truncate. Keep eight-point clipping polygons fixed. Remove the old overflow flag only after testing allocation failures.
- [ ] Test lengths 0, 1, exact capacity and capacity plus one, large reserves, repeated clear/refill, aliasing across calls, invalid indices, allocation failure and more than 4,096 contact points. Compare with a preallocated Rust loop using identical data, checks and arithmetic.

**Exit gate** — Zero steady-state growth at a fixed peak, O(1) clear for plain elements, amortized O(1) append and contiguous indexed loops. Confirm the old fixed-size workload has no material regression under the measurement protocol below.

## 3. Dense query-local storage

### Semantics and identity

Proposed declaration in `physique.ecs`. Local fields belong to the named query. They do not change entity archetypes.

```ecs
query Bodies(body: RigidBody, collider: Collider) {
    local proxy: Proxy = Proxy {}
    local motion: Motion = Motion {}
    local quiet: u32 = 0
    local parent: u32 = 0
}
```

- [ ] Reuse the single-entity domain of named `.count` and `.nth` queries in `docs/rfc.md`. Support required, excluded and optional components. Optional presence alone does not affect membership. Reject changed windows, relations and projections for this first contract. Require constant, plain-value initializers. Keep distinct declarations' mutable data independent.
- [ ] Initialize once per published entry, including initial matches before Startup. Retain values across table migration, component replacement and unrelated changes. Discard on published exit. A later re-entry or a recycled generation receives fresh defaults. Use the same net publication semantics as milestone 4.
- [ ] Define dense traversal, `Bodies.nth(i)` and indexed query-local access against the same order within an invocation. Preserve existing free traversal order across publications. Expose a scoped query index from iteration and checked entity-to-index lookup. Reject storing a scoped index in persistent state or using it for another query. Raw u32 positions are transient offsets with bounds checks, never persistent identities.
- [ ] Define distinct access paths for `Bodies.motion[i]` and ECS component bindings. Direct local indexing must not resolve an entity. Resolve ECS components only when requested. A plain index cannot create an escaping reference. Track effects per query and local column, including helper calls and overlapping borrows. Keep local writes independent of ECS change tracking.
- [ ] Store durable references as full entity handles including generation. In particular, clear or rebuild parent links and contact endpoints each step. Preserve sweep ordering or warm-start links across steps only by stable keys or explicit repair. Never assume equal population counts imply unchanged identity.

### Maintenance and code generation

- [ ] Compile one membership predicate per eligible shape and bind its result when an archetype appears. Reuse routes in `src/native/ecs/routes.rs`, command and migration lowering, and the before/after model in `src/native/runtime/membership_change.c`. Share immutable match information, keep per-query mutable ownership explicit.
- [ ] Build initial dense entity and local column images at compile time for known matches. For mutable populations use one contiguous column per live local field, dense index to handle, and a paged reverse map keyed by entity slot with generation validation. Measure reverse-map memory for sparse populations. Omit unused columns and maps when accesses permit.
- [ ] At structural publication record first membership and final membership for each affected handle and query. Route only relevant component and table transitions. Deduplicate using reusable touched lists. Handle spawn, despawn trees, generation reuse and repeated commands. Do not scan all queries or all world rows on a single edit.
- [ ] Remove by moving the last live row into the hole, repair its reverse mapping immediately, then append new members with defaults. Resolve removals by handle at execution time because earlier removals move rows. Grow columns together before publishing new lengths. An archetype migration that retains membership preserves local data. Repair any cached ECS row locations even when an unrelated table row moves.
- [ ] Keep the direct local-only loop contiguous. For mixed ECS and local iteration measure the cost of a reverse lookup per row against prebound row locations. Choose the simplest proven plan. Avoid copying all components into a second world. Preserve ordinary query lowering when locals are unused and order is unobservable.
- [ ] Extend the verifier and structural tests with a reference map keyed by full entity. Randomize spawn, replacement, remove/add, despawn, slot reuse, first/middle/last removal, optional terms and migrations. Compare every value after each publication, including same-count replacements.

### Physique integration

- [ ] Move proxies, motions, sleep counters, island scratch, extents and cache heads into Bodies locals. Use a typed buffer for the sweep permutation. Replace BODY_LIMIT and the dummy entity sentinel where definite initialization permits. Reserve scratch from the actual population.
- [ ] Compute inertia only when shape or inverse mass changes. Recompute bounds for changed poses or shapes. Separate external changes from the solver's own writes. Preserve wake conditions for velocity, forces, impulses, gravity scale, global gravity, moving supports and collider changes. Benchmark gather, scatter and cache maintenance independently.
- [ ] Keep the twelve sequential solver passes and their dependencies intact. Use direct local column access for pair resolution. Verify that cached contacts survive unrelated migrations and cannot transfer impulses to a recycled entity.

**Exit gate** — No full membership rebuild for a one-row edit, no maintenance on a stable publication, no entity resolution in the local-only solver loop, and no loss of sleep state on an unrelated migration. Report bytes per member and per sparse reverse-map page.

## 4. Query entry and exit notifications

### Observable behavior

Proposed syntax mirrors scheduled event handlers. The payload is a full entity handle. Query locals are already initialized before an entry is delivered.

```ecs
on enter Bodies(id) as Register in Physics before StepPhysics {
    // Resolve the current member if still present.
}

on leave Bodies(id) as Unregister in Physics before StepPhysics {
    // Invalidate cached support edges by the old handle.
}
```

- [ ] Compare membership at the start and end of **one structural publication**. Apply and validate individual commands in their existing order. Coalesce only membership observations. Preserve structural errors, feedback checks, change windows and command semantics.
- [ ] Publish initial matches once before Startup for subscribed queries. Freeze each delta batch after updating storage. Route through existing event delivery and scheduling, with the same phase, cadence, pause, guard and passed-slot rules. No user code during migration. A handler's commands publish at the end of its batch.
- [ ] Preserve publication order across queued batches for each subscription. Offer explicit scheduling constraints between entry and exit handlers. A handler reads the current world. An entry can already be stale and an exit handle may already have re-entered. Require checked lookups. Keep historical state needed for cleanup in a cache keyed by full handle. Never expose a freed row or a borrowed pointer in a payload.
- [ ] Document that initialization required immediately by all readers belongs in local defaults. A scheduled handler runs at its slot. Consumers needing a fully updated external cache must run after its handlers and order structural producers before them. If a later publication intervenes, validate the cache against current membership before use.
- [ ] Reuse `src/native/publication/`, `src/native/codegen/llvm/{commands,migration,publication,events,feedback}.rs` and existing batch lifetime management. Add subscription effects to scheduling and feedback analysis. Share typed payloads among recipients. Generate no notification routes, queues or touched records solely for an unobserved query.

| Before | Commands within one publication | After | Notification | Local data |
|---|---|---|---|---|
| Outside | Spawn matching entity | Inside | Enter once | Defaults |
| Outside | Spawn then despawn | Outside | None | None |
| Inside | Replace required component | Inside | None | Retained |
| Inside | Remove then restore required component | Inside | None | Retained |
| Inside | Add excluded tag | Outside | Leave once | Released |
| Inside | Despawn and reuse slot for a new match | Different generation | Leave old, enter new | Fresh for new handle |

- [ ] Test these rows, then split each sequence across two publications. Exercise delayed consumers, paused systems, initial worlds, multiple subscribers, guards, nested despawn, self-triggering handlers and subscriptions without locals. Verify counts, payload generations and reclamation after the last reader. Distinct published transitions must survive a delayed consumer.
- [ ] Measure queued bytes for delayed consumers. Reuse batch capacity and reclaim acknowledged batches. Preserve exact delivery even when a consumer falls behind. Surface backlog through the profiler.

### Close the loop in Demolition

- [ ] Use entry to initialize new bodies and exit to invalidate affected cached pairs. Retain the previous support adjacency by handle until affected islands are identified, including sleeping contacts discarded by active compaction. A shared floor must never join unrelated dynamic islands.
- [ ] Replace the global count-based wake in `StepPhysics` with local invalidation. Wake prior dependents on support removal or movement, propagate through the affected island, and wake sleeping neighbors on new active contact. Keep global wake for genuine global changes. Ensure broad-phase detection still sees a flying shell. Handle support changes that occur after the notification slot.
- [ ] Preserve Physique's existing Collision contract of one event per touching pair per step including sleepers. Reusing resting contact geometry requires validating both endpoints, refreshing any observable speed and invalidating stale manifolds. Skip this optimization if correctness or a measurable gain is missing.
- [ ] Independently evaluate `SyncPhysics` with `when changed (b.position, b.rotation)` and `Guide` with `when changed (aim, flightTime, gravity, shots, finished)`. Verify first run, resets, new matches, and external Transform3d writes. An unchanged body will not repair an externally overwritten transform under a pose-only trigger. Keep the required ownership semantics.
- [ ] Replay the shot, then remove a supporting block with and without a simultaneous unrelated spawn. Require zero solver visits for undisturbed sleeping stacks during free flight, immediate physical response at impact and correct falling behavior after support removal. Verify no duplicate charge effects or leaked state after rebuild.

### Implemented in the compiler and Physique

Typed global buffers now hold contacts, warm-start impulses and the sweep
order. Physique stores body data in dense `Bodies` query columns. Structural
publication maintains membership and queues entry and exit notifications
through event delivery. Previous support pairs retain full endpoint handles.
A removed or moved support invalidates its neighbors, and current dynamic
contacts propagate wake-up within each island. The solver still uses twelve
passes. Island connectivity is evaluated once per touching pair.

The current query loop still traverses ECS tables, so mixed loops use
`Bodies.index(id)` to reach dense locals. Buffer indexing and ordinary
element loans are available. Dedicated borrowed iteration, checked pair
borrowing and scoped query index types remain open. No new replay or
performance measurements accompany this implementation.

## Performance acceptance and release

Run correctness checks before timing. Use `make check`, `make test`, targeted native tests in `src/native/tests/` and headless scene replays at -O0 and -O3. Compare against the native oracle where supported and a simple test-only model for new storage behavior. Inspect optimized IR and disassembly for representative kernels. Keep assertions about generated code focused on costly operations rather than exact instruction sequences.

| Workload | Sweep | Required observation |
|---|---|---|
| Profiling | Empty system, fused scan, sparse scan, event burst | Counts match fixtures, no instrumentation in ordinary output |
| Buffers | 0, 1, 512, 4,096 and 65,536 elements | No hot allocation after reserve, no per-element helper in direct scans |
| Dense locals | 1k, 100k and 1M matches across 1 and 32 archetypes | Scan cost scales with matches, indexed access independent of table count |
| Structural edits | 0, 1, 1% and 100% churn at each size | Stable maintenance does no row work, one edit touches bounded rows excluding growth |
| Notifications | 0, 1 and 8 subscribers, immediate and delayed | Cost tracks affected memberships and deliveries, no duplicate payload copies |
| Demolition | Rest, flight, impact, collapse and rebuild | Report p50/p95/p99 per step, solver visits, growth, peak bytes and gameplay checks |

- [ ] Use matched release builds on the same machine. Alternate baseline and candidate order for at least 10 paired runs after warm-up. For short scenarios repeat fresh resets, separate cold start and collect enough samples per stage for tail estimates. Report the sample count and a paired confidence interval. Treat noisy differences as inconclusive.
- [ ] Initial review targets are within 10% of equivalent optimized Rust for isolated contiguous scans and within 5% of the existing median and p95 on unchanged workloads. Investigate regressions beyond those budgets with allocation counts, CPU counters and machine code. Re-run after isolating noise. These targets are provisional until the baseline establishes variance.
- [ ] Track compiler time, binary size and peak memory alongside runtime. For each optimization publish before/after numbers, the changed algorithm, correctness evidence and remaining costs. Compare each milestone separately so a solver algorithm change cannot conceal a compiler regression.
- [ ] Update `docs/rfc.md`, `docs/roadmap.md`, CLI help, diagnostics, editor support and `scenes/libs/physique/README.md` as applicable. Remove superseded fixed-limit code and stale documentation when the replacement passes. Leave spatial indexes, parallel solving, new collision event types and phase time scaling outside this plan.
