# RECS implementation guide — Computed ECS metadata and query fusion

## Start here

| Point | Goal | Evidence required |
| --- | --- | --- |
| **5. Compute predictable ECS metadata** | Derive handles, locations and fixed relation targets from retained batch layouts. Materialize exceptions only where necessary. | Fewer compiler allocations, emitted bytes and resident metadata pages. No extra work in scans that never ask for identity. |
| **6. Fuse compatible system loops** | Combine consecutive work over the tables it shares, preserve exclusive rows and choose between row fusion, cache blocking and separate scans. | Fewer redundant memory accesses and lower CPU time without lost vectorization, larger build costs or changed publications. |

Keep the language, source ergonomics, diagnostics, optimization levels and CLI unchanged. Both decisions belong to the compiler. No annotations, new scheduler semantics, scene-specific heuristics, runtime type registry or dependence on a warm cache.

### Execution protocol

1. Read the repository instructions and run `git status --short`. Use the first open step below whose prerequisites are complete. If an implementation already exists, check its exit condition before editing. Preserve unrelated changes.
2. Open the listed symbol and the relevant design section only. Paths in the implementation tables are relative to `src/native/` unless they start with `src/`, `tests/` or `docs/`. If a path has moved, locate the symbol with `rg -n` before widening the search.
3. Implement a small end-to-end change from the typed plan through verification and emission. Preserve the existing route for unsupported cases. Run the focused check for that step from section 7.2. Inspect generated C when changing a hot loop.
4. Mark a step complete only when its exit condition is demonstrated. Continue to the next eligible step. If work stops mid-step, leave it open and update the resume note with the exact remaining action, failing input or command and relevant symbol. Keep measurements separate from expectations.

### Execution checklist

Use this as the single progress record. The two dependency chains are **0 → 5A → 5B → 5C** and **0 → 6A → 6B → 6C → 6D**. Step 7 needs both chains. A blocker in one chain leaves the other available.

| Done | Step and design section | Entry point | Exit condition |
| --- | --- | --- | --- |
| [ ] | 0 · Reference | `world/usage.rs::WorldUse::plan`, `execution/fusion.rs::Fusions::plan` | Save the baseline compiler and commands. Record one periodic table and one pair of overlapping queries with expected output and current emitted C. |
| [ ] | 5A · Fixed mappings, §§5.1–5.3 | `rows.rs::Batch`, `world.rs::World::plan`, `codegen/query.rs::scan_table` | Row and slot mappings round-trip across two batches in one table. Identity-free scans have no handle work. |
| [ ] | 5B · Compiler and image size, §5.4 | `rows.rs::Batch::prepare`, `relations.rs::plan`, `codegen/world.rs` | Eligible groups omit redundant compiler vectors and target images. Direct C and linked objects preserve independent values. |
| [ ] | 5C · Mutable exceptions, §5.5 | `runtime/archetypes.c::recs_repair_row`, `runtime/location.c::recs_live_slot`, `codegen/dynamic_world.rs` | Migration, swap repair, reuse and generation exhaustion pass. Measure sparse updates and dense churn separately. |
| [ ] | 6A · Group representation, §§6.1–6.3 | `execution/fusion.rs::Fusion`, `codegen/fusion.rs::fused_functions` | Express the existing two-member optimization with the new representation. Reproduce its eligibility, outputs and refusal at an observable fence. |
| [ ] | 6B · Multiple systems, §§6.2–6.5 | `execution/fusion.rs::Fusions::plan`, `codegen/ready.rs`, `verify.rs` | Three systems cover each applicable row exactly once. Tables with equivalent bindings share a typed body. |
| [ ] | 6C · Blocking, §§6.4–6.5 | `codegen/fusion.rs`, `codegen/query.rs::bind_scan_row` | Check vector tails and compare blocked, fused and separate execution. Enable only the profitable cases. |
| [ ] | 6D · Dynamic subsets, §6.6 | `execution.rs::Plan::bind`, `codegen/archetype_queries.rs` | Table creation, migration, growth and unsupported signatures have complete execution coverage with no replay. |
| [ ] | 7 · Integration, §§7.1–7.4 | `verify/storage.rs`, `verify.rs`, focused tests | Compare all four configurations and report correctness, CPU, memory, build time and remaining fallbacks. |

**Resume note** — Start at step 0. Replace this line when recording progress. Include the step ID, last verified result, next action and any required scratch input.

## 0. Compiler entry points and reference

- For point 5, use [storage status](docs/roadmap.md#41-ecs-optimizations-and-memory-layout), [closed-world compilation](docs/rfc.md#closed-world-compilation), [queries](docs/rfc.md#queries) and [publication](docs/rfc.md#write-then-publish).
- For point 6, use [native optimization status](docs/roadmap.md#43-native-optimization-and-observability), [automatic fusion](docs/rfc.md#automatic-fusion) and the publication rules.

| Existing implementation | Extend it here |
| --- | --- |
| `src/native/rows.rs` stores retained offsets, ranks, repeated copies and value patches. `world.rs::World::plan` builds entities, locations and table rows. | Preserve repetition as a typed range through storage planning. Remove redundant compiler-side enumeration as well as generated arrays. |
| `world/usage.rs` already omits unused handles, recognizes dense handle intervals and supports regular point routes with power-of-two strides. | Add periodic layouts and independent forward and inverse access plans. Keep the existing dense fast path. |
| `relations.rs` selects fixed direct and per-table target representations. | Derive eligible repeated targets from copy coordinates before allocating full target columns. |
| `execution/fusion.rs` already fuses two adjacent straightforward scans with different query domains. It currently requires at least 64 shared rows, at most four union tables and 48 combined steps. Dynamic worlds and programs with loan checks are excluded globally. | Preserve this case. Model more than two systems, reusable kernels, local safety proofs and bounded selection. Avoid simply lifting the limits. |
| `codegen/fusion.rs` emits one loop per union table. `codegen/ready.rs` dispatches a group once and skips its members. | Bind compatible runs to shared typed kernels. Keep every scheduled invocation covered exactly once. |

### Reference and instrumentation

Save a release compiler and input copies in `target/scratch/` before implementation. Record the revision, local changes, compiler, GCC, target CPU and flags. Use the same inputs, target and compiler options for every comparison. Keep the saved executable intact across rebuilds.

Run these commands once from the repository root for a new baseline. Reuse the printed directory on resume.

```sh
mkdir -p target/scratch
baseline=$(mktemp -d target/scratch/ecs-baseline.XXXXXX)
printf '%s\n' "$baseline"
git rev-parse HEAD > "$baseline/revision"
git status --short > "$baseline/status"
cargo build --release -p recs --bin recs
cp target/release/recs "$baseline/recs"
```

Record the exact input and output paths with the baseline. For fixed mappings, use the example in §5.2. For fusion, start with the existing overlap test in §7.2. Capture the ordinary compiler output before modifying eligibility.

Use temporary test-only controls to select ordinary versus computed metadata and separate versus fused scans. Keep these out of the public interface. Collect reasons for refusals during development. Counters must be absent in measured production kernels.

## 5. Compute predictable ECS metadata

### 5.1. Plan by use, direction and lifetime

Introduce an immutable storage plan alongside `WorldUse`. Record what each table or retained group actually needs. Bind before emission and verify the result independently. Use a typed representation per access direction.

| Operation | Preferred representation | Fallback |
| --- | --- | --- |
| Scan without an entity binding or implicit identity consumer | No handle computation | Preserve any hidden dependency discovered by lowering |
| Row to handle for a query, `.nth` or relation | Constant, contiguous base, affine stride, periodic batch | Explicit handle slice |
| Handle to location for a point lookup | Known location, fixed interval, periodic inverse | Indexed locations or existing dynamic slots |
| Follow a fixed exclusive relation | Constant external target or target within the same copy | Existing direct column or relation index |
| Mutable membership | Arithmetic for intact rows plus separate exception data | Dense storage for irregular or frequently mutated regions |

Walk consumers in `world/usage.rs`, `world/lookup.rs`, query cardinality, relations, changes, projections, commands and host synchronization. Include swap removal, feedback, target incidence, address-based writes and cleanup. An entity array can be necessary for repair even when no user query binds a handle. Remove an array only when **every** consumer has a valid replacement.

Prefer arithmetic derived from the typed batch to pattern detection over a fully expanded vector. For ordinary non-batch tables retain the existing recognition of contiguous and shifted routes. Keep explicit arrays when a small irregular table costs less than its descriptors.

### 5.2. Define exact mappings for repeated tables

For a retained batch, use checked wide arithmetic to derive these coordinates. Distinguish compiler declaration IDs from runtime slots. The first copy can use original HIR IDs while later copies use virtual IDs. Neither ID layout defines the runtime slot base.

| Symbol | Meaning |
| --- | --- |
| `S` | First runtime slot in this batch |
| `R` | Number of retained entities per copy |
| `N` | Number of copies |
| `B[t]` | First physical row of this batch in table t |
| `K[t]` | Rows contributed to t by one copy |
| `rank[t][j]` | Retained rank of the j-th member of table t in one copy |
| `inverse[r]` | Table and within-copy ordinal for retained rank r |

For the contiguous segment contributed by this batch to table t, use the following equations.

```text
localRow = row - B[t]
copy, j  = divmod(localRow, K[t])
slot     = S + copy * R + rank[t][j]
handle   = (u64(initialGeneration) << 32) | slot

copy, r  = divmod(slot - S, R)
t, j     = inverse[r]
row      = B[t] + copy * K[t] + j
```

Check interval membership before subtracting. Check generation and exception state before returning a live location. Do not divide by zero. Guard against reserved indices, overflow in products, byte counts and one-past-end values. Keep the target's logical entity limit even when arrays disappear.

**Worked example.** Three copies contribute five retained entities each. Table A receives ranks 0, 2 and 4. Table B receives ranks 1 and 3. Let `S = 100`, `B[A] = 7` and `B[B] = 12`. Row 11 of A has local row 4, copy 1 and ordinal 1. Its slot is 107. Slot 107 decodes to retained rank 2 in copy 1, hence row 11 of A. A fixed parent at rank 0 resolves to slot 105. The same mapping works when other batches share either table.

Store one descriptor per contiguous segment. Split around unrelated prefixes, suffixes and adjacent batches. Prove contiguity using the actual order from `ecs::Module::rows`. If ordering differs, split again or retain the explicit representation. Never reorder rows to make the formula fit.

### 5.3. Keep the common loops cheap

1. For a known table and range, bind base, stride and slices once. For `K = 1`, increment by a constant stride. For consecutive ranks, advance by one within a copy and skip the gap between copies. For irregular ranks, iterate the short offset pattern with a running copy base. Avoid division and remainder per row.
2. Keep the ordinary contiguous component loop when it has no identity consumer. Do not split that loop at every copy or bind a periodic iterator it will never use. Even a handle-consuming loop may prefer the existing array if arithmetic harms vectorization.
3. For `.nth`, locate the same table and segment as ordinary traversal, use its local index and preserve the original bounds error. Maintain the published count and the query's visited-row index independently from the physical row number.
4. For point lookup, specialize a known origin directly. For many possible intervals, choose a compact sorted range directory or bounded page directory using measured size and lookup frequency. Use a cheap dense route for random access where searching intervals loses. Never walk every group for one handle.
5. In `codegen/{world,query,archetype_queries,pair_queries}.rs`, select one route at the binding boundary. Keep compile-time known operations as constants and typed arithmetic. A function pointer, generic metadata interpreter or hash lookup in the row loop defeats this design.

### 5.4. Remove redundant target data and compiler work

- For fixed, exclusive, source-only relations with no payload or observable membership mutation, compute `targetSlot = S + copy * R + targetRank` for an internal target. Preserve missing edges and constant external targets. Follow the existing safety checks in `relations.rs`. Keep incoming indexes, mutable targets, pair data, pair versions and target-deletion behavior wherever required.
- Treat local handles embedded in records and arrays separately. A value that can be copied, borrowed as a whole, mutated or exposed by address may require real storage. Derive fields directly only for proven read paths. Otherwise stream the correct per-copy value into the final typed image. Do not alias writable records between copies.
- First establish generated-code equivalence using the existing materialized compiler world. Then replace redundant per-copy location and entity vectors for eligible batches with range-backed accessors. Use counts and prefix sums for table sizes and segment bases. Reserve the final component storage once. Keep dense values for independently writable components.
- Teach `rows.rs` to represent local handle patches as remapping recipes where possible. Avoid recursively cloning a record into the constant pool only to remap its handle for immediate serialization. Keep validation, signedness and original source diagnostics. Emit real values only when the chosen storage needs them.
- Verify descriptors using their boundaries, rank bijection and table coverage. Differential tests can enumerate small worlds. Production verification must not reconstruct every omitted location. Target metadata work proportional to retained template size, segment count and exceptions, plus the unavoidable bytes of real component columns.

### 5.5. Support mutable populations with independent exceptions

Land the fixed path first. Then support a regular initial population that experiences occasional structural changes. Keep component storage contiguous and preserve the existing table migration and swap-removal policy.

Maintain two separate maps because a displaced row and a moved entity have different keys.

| Map | Default | Exceptional state |
| --- | --- | --- |
| Slot to current location | Initial generation and computed table/row | New location, reserved, reusable or retired state, and current generation |
| Table row to current handle | Initial periodic mapping inside its live segment | Replacement handle after a swap, explicit appended row or reused position |

Use lazily allocated, fixed-size pages with occupancy bits and typed entries. Choose page size by measurement. Avoid a directory proportional to logical row count for a huge, nearly untouched group. Keep fully dynamic spawned tails on the existing dense route initially. Separate generation history from location overrides so returning to an original row cannot revive a stale handle.

**Publication sequence**

1. At command issue, reserve a spawn handle immediately. Keep its membership invisible until publication. Maintain the original free-list order, retired generations and capacity checks.
2. Apply commands in emission order. Read the current mapping after all preceding commands. Reuse prepared transition plans, ownership transfers, hooks, notifications and version updates. Keep failures at their original command and preserve effects already applied.
3. Before removing a row, resolve the last live handle through the current inverse map. If it fills the hole, update both its slot location and the destination row override. Clear obsolete tail overrides. Update the original entity's destination or generation as appropriate. Handle removal of the last row separately.
4. For an append or migration, install the new row and slot mappings together before any observer can consult them. Clear an override only when the complete default is valid again. A reused slot with another generation is still exceptional.
5. After a sparse change, bind long intact runs to arithmetic and touched blocks to explicit handle slices. For a dense writable scan, keep the component slices contiguous even across identity exceptions. Eliminate per-row exception probes on intact spans.
6. If exceptions become dense, promote the affected region to explicit storage once at a safe publication boundary. Account for conversion latency, avoid oscillation and preserve all outstanding mappings. Keep the dense representation from the start when churn is known. A newly encountered dynamic table must remain correct with no periodic descriptor.

Audit `runtime/{location,reserve,archetypes,relations,projection_membership}.c` and the generated command, migration, pair, feedback and projection paths for direct `recs_slots[index]` and `table->entities[row]` access. Separate read-only location resolution from writable metadata access. Never return a pointer to a temporary computed slot or retain a pointer across page growth. Keep the existing dense path for unsupported consumers until every such access is covered.

**Exit check for point 5.** Forward and inverse mapping round-trip for every live row in small differential worlds. A stable repeated table emits no redundant slot or handle image when all consumers are covered. One migration touches the changed entity, any displaced entity and bounded metadata pages. Dense churn remains competitive with the existing implementation.

## 6. Fuse compatible systems over different queries

### 6.1. Define the transformation precisely

The unit of scheduling remains the system invocation. The unit of generated work can be a table slice. For two adjacent systems A and B, executing B on row i early is legal only if it can move before every remaining operation of A on **other** rows and tables without changing any observable result. Preserve A before B on each shared row. Apply the same proof to every pair of members in a longer group.

Consider three consecutive systems with unconditional, non-failing row operations and no observable intermediate publication.

| Kernel | Required components | Operation |
| --- | --- | --- |
| A — Accelerate | Velocity, Acceleration | Add acceleration to velocity |
| B — Move | Position, Velocity | Add the updated velocity to position |
| C — Drag | Velocity, Drag | Multiply velocity by drag |

Build the **union** of matching tables and an ordered list of applicable kernels for each table.

| Table contents | A | B | C | Generated body in order |
| --- | --- | --- | --- | --- |
| Velocity, Acceleration | yes | | | A |
| Position, Velocity, Acceleration | yes | yes | | A → B |
| Position, Velocity, Drag | | yes | yes | B → C |
| Position, Velocity, Acceleration, Drag | yes | yes | yes | A → B → C |
| Position, Velocity, Acceleration, Drag, Health | yes | yes | yes | Same typed body as the preceding table if bindings agree |
| Velocity, Drag | | | yes | C |
| Position | | | | No work |

The table with Health should not generate another copy of the arithmetic solely because its signature differs. The shared inner body can reduce to the following C shape when scalar types, rounding and access proofs allow it.

```c
for (uint32_t i = 0; i < count; ++i) {
    float v = velocity[i] + acceleration[i];
    position[i] += v;
    velocity[i] = v * drag[i];
}
```

Bind pointers once per slice. Keep the existing typed operation sequence in the first implementation and inspect GCC output before adding explicit forwarding. Eliminating the intermediate store requires proof that no alias, publication, version mark or validation observes it. Never introduce a faster floating-point mode.

### 6.2. Prove legality before estimating speed

Extend `execution/fusion.rs::Loop::plan` with a reusable summary per candidate. Record the original work and scan IDs, slot range, body blocks, matching tables, read and write paths, alias origins, guards, control flow, observable effects and estimated live values. Use the existing verified IR, loan, host and scheduler plans.

| Check | Permit | Reject or split the group |
| --- | --- | --- |
| Schedule | Consecutive slots in the same execution range with equivalent eligibility | A phase boundary, different deadline, state transition, cadence group, readiness test, handler or intervening work |
| Publication | Intermediate work proved empty or entirely unobservable by the existing publication analysis | Pending commands, event delivery, hooks, derivations, reactive wakeups, subscriptions, engine synchronization or version changes whose timing matters |
| Memory | Row-local reads and writes to the same entity, disjoint rows and immutable inputs | Shared mutable global, alias of another row, neighbor access, writable join, reduction, cross-table dependency or unresolved borrow |
| Failure and effects | Total operations and checks already proved safe | Potentially reordered error, checked overflow, invalid index, allocation, drop with effects, I/O, host call or stop request |
| Traversal | One independent visit per matching row with stable membership | Early exit affecting later visits, nested scan, changed cursor, pair multiplicity or a filter whose result can change between scans |

For each ordered pair of kernels, compare write/read, read/write and write/write intersections over field paths. A conflict at the same row is legal when the original order is retained. A conflicting access with different or unknown row origins is a barrier. Treat a whole-record access as overlapping its fields. Require a proven disjoint index before separating array accesses. Follow aliases and calls through existing effect summaries. When a function cannot be summarized as total and row-local, stop the candidate there.

**Counterexample.** Movement writes positions and Collision reads a neighbor's position. Collision on the first row could observe the neighbor before Movement has processed it. Neither row fusion nor cache blocking is legal. The same applies to a reactive consumer that must see the complete movement publication.

Begin with the current straight-line subset. Extend one proof at a time to immutable globals, total pure helpers, row-local branches and `continue`. A `continue` skips the remainder of its own body only. It must still execute the other applicable systems for that row. Keep `break`, early return, multi-scan systems, changed windows and observable boundaries on the existing route until their exact semantics are proven.

### 6.3. Replace pairs with bounded groups

1. Replace `first` and `second` in the execution plan with an ordered member array and an explicit slot interval. Store a table or segment binding, ordered membership mask and selected strategy per run. Use compact IDs into shared body and binding descriptions.
2. Walk the verified schedule in order. Stop at every barrier. Collect only a bounded window of adjacent candidates. Start by evaluating windows up to four systems. Measure larger windows before raising the bound. Never enumerate all subsets of the schedule.
3. Use the already matched table lists from `module.scans` and `WorldUse`. Merge sorted lists or build a sparse table-to-member map. Visit only actual memberships. Do not construct all possible query combinations or a dense system-by-world matrix.
4. Classify runs by ordered member list, used field layout, optional presence, column types, identity route and relevant alias facts. Resolve table-invariant exclusions and optional columns once. An absent optional value is a valid binding. It must never be treated as a required component.
5. Compute coverage for each original scan. Every matching live row must execute its body exactly once, including rows unique to one member. A zero-row member must preserve any required invocation behavior. Leave unrelated tables untouched.
6. Preserve each query's own traversal coordinate. A shared physical row number is insufficient when earlier matching tables differ. For eligible indexed scans use one base per query and advance it only for its own visited rows. Respect filters and `continue`. If counts or order cannot be preserved cheaply, keep that scan separate.
7. Intersect run boundaries from point 5 only for members needing identity. Pass a contiguous component span for the rest. Never split the entire group into single-row fragments to accommodate one irregular handle consumer. Compare the cost of retaining that member as a separate scan.

### 6.4. Choose among four execution strategies

| Strategy | When to choose it | Emission |
| --- | --- | --- |
| Separate scans | Little reuse, small domains, excessive code, uncertain legality or better standalone SIMD | Leave the original scheduled bodies intact |
| Full row fusion | Same domain, low live-value pressure and high reuse | One row loop with applicable bodies in schedule order |
| Partial fusion by table | Intersecting domains or mixed profitability | Execute only matching kernels per table. Leave exclusive regions as single-body runs |
| Cache blocking | Full fusion inhibits vectorization or spills registers while a block of shared columns fits in cache | For each contiguous block, run separate typed inner loops for the applicable bodies in order |

Blocking uses exactly the same dependence proof as row fusion. Choose a block size from bytes touched per row across distinct fields, target cache budget and vector width. Compare a small fixed set of choices offline. Handle a short final block with `length = min(remaining, blockSize)` and advance by the actual length. Check narrow counts near their maximum. Avoid runtime cache discovery or per-frame tuning.

Estimate benefit for each legal contiguous interval. Use rows saved, shared column bytes, storage layout, repeated handle work and avoided setup. Charge for extra bindings, short segments, optional variants, live temporaries, code duplication and loss of vectorization. Separate guaranteed counts from estimates. A large shared row count with disjoint hot fields may provide little benefit.

Select non-overlapping intervals using a bounded dynamic program. A single unfused invocation always remains an option.

```text
best[0] = 0
best[end] = best[end - 1]
for each legal interval [start, end) ending here:
    candidate = best[start] + estimatedSaving(start, end)
    if candidate > best[end]:
        remember that interval and its run strategies
        best[end] = candidate
```

Backtrack once per scheduling range. Prefer fewer variants, then the original schedule on ties. Use deterministic inputs and stable iteration order. Track unique generated body cost across groups. Apply a hard code budget per group and per translation unit, and fall back when the next variant exceeds it. Compare this policy with the current pair planner on the same small cases.

### 6.5. Emit typed loops without exploding C or GCC time

- In `codegen/fusion.rs`, bind shared component slices once per run and reuse existing typed operation emission. Give each member distinct temporaries and local control labels. Keep short common bodies inline. Emit a typed helper called once per run for repeated shapes when cloning the body would inflate generated C.
- Use only proven alignment and alias facts. Two kernels using the same Velocity column should share the same pointer. Do not mark overlapping arguments `restrict`. Preserve the existing field-split layout and full-record fallbacks.
- Keep query membership tests, optional availability, layout selection, segment selection and strategy dispatch outside the row loop. Avoid function-pointer calls per row. Verify induction bounds, handling of empty runs and vector tails. Check GCC vectorization reports and assembly for spills, alias checks and repeated loads.
- Update `codegen/ready.rs` and `codegen/c.rs` together. Dispatch a fused group once at its first covered slot. Suppress standalone functions only when all uses are covered. Prevent overlap with state dispatch and readiness routing. Keep residual work explicitly scheduled. Never leave a partial table uncovered when suppressing a member.
- Extend the existing execution-plan check in `verify.rs`. In addition to recomputing the selection, independently verify slot ownership, query membership, segment coverage, typed bindings, local order and absence of observable intermediate publications.

### 6.6. Enable safe subsets of dynamic worlds

Replace the global dynamic-world and loan-check vetoes only after the fixed-table path passes. First allow unrelated dynamic work elsewhere when the entire candidate interval has stable bindings and no affected runtime checks. Validate each member's reachable loans, aliases, host effects and publication routes.

For migrating tables, bind the combined membership and column offsets when the table's query matches are established. Reuse typed kernels for compatible signatures. Refresh base pointers and live counts at invocation after growth or migration. A new table with an unsupported shape must execute all its applicable original bodies once. Use a verified fallback covering that table, or dispatch the entire interval through its original invocations before any fused work starts. Never restart partially executed work.

Only fuse when the full interval has a stable world snapshot for membership. Reads must still see ordinary row-local writes in the original order. Do not defer commands, advance a cursor, combine two externally visible publications or move an error across an invocation to obtain a longer group.

**Exit check for point 6.** A legal three-system group with overlapping and exclusive tables executes the exact expected bodies. The same program with an observable fence splits safely. New archetypes, sparse metadata exceptions and field-split bindings preserve coverage. The emitted code stays within budget and maintains or improves the measured CPU path.

## 7. Validate the combination and decide what ships

### 7.1. Compare four configurations

| Configuration | Metadata | Execution | Main question |
| --- | --- | --- | --- |
| Reference | Existing | Existing pair planner | What does the release compiler do today? |
| Storage only | Computed | Existing pair planner | Are compiler work, image size and memory lower without hurting lookup or scan speed? |
| Fusion only | Existing | Extended planner | Does the new grouping beat the current optimized compiler? |
| Combined | Computed | Extended planner | Do exception boundaries, arithmetic and fusion still benefit each other? |

Use the native oracle and an independent unfused path for semantic comparisons. Keep today's optimized compiler as the performance baseline. Test public outputs, per-entity final values, events, publication timing, liveness and diagnostics. A checksum alone can hide a skipped row paired with a duplicate.

### 7.2. Focused correctness matrix

| Existing test or entry point | Cases to cover |
| --- | --- |
| `tests/native_cli.rs::packed_world_tables_link_and_preserve_writes` | Several batches sharing a table, non-power-of-two strides, first and last copy, nonconsecutive retained ranks, nested handles and linked object execution |
| `src/native/tests/optimizations.rs::count_uses_published_membership_and_reports_the_original_overflow` | Query counts and indices before and after publication, segment boundaries, optional/excluded terms, original out-of-range diagnostics |
| `src/native/tests/commands.rs::migration_matches_live_rows_after_growth_and_compaction` | Move an initial entity twice, repair a swapped-in exception, append over an old tail, return to the original table and grow storage |
| `src/native/tests/commands.rs::publication_fault_preserves_applied_commands_and_retires_max_generation` | Same-publication spawn and mutation, stale handle after reuse, generation exhaustion and failure after earlier applied commands |
| `src/native/tests/relations.rs::pair_command_faults_preserve_prior_edges` | Computed parent targets, absent edges, external targets and required fallback for mutable or reverse-traversed pairs |
| `src/native/tests/optimizations.rs::fused_kernels_keep_both_query_domains_and_split_only_field_accesses` | Three or more systems, all membership patterns in section 6.1, duplicate layouts, independent indices, partial overlap and an observable fence |

Exercise zero rows, one row, sizes around current cutoffs, a final short vector/block, a single exception in a large run and a high-churn table. Add negative comparisons for neighbor reads, checked arithmetic, changing filters, competing events, different cadences, active borrow checks and published change tracking. Use the existing oracle on small deterministic worlds and compare error code, source span and effects before the failure. Do not prescribe an order where the language leaves it free.

### Focused commands by step

Run only the commands relevant to the behavior being changed. Confirm the test filter ran a matching test. Use `make check` for Rust compilation. Prefer extending an existing test for a missing regression. Leave full suites to CI.

```sh
# 5A — membership and query index behavior
cargo test -p recs --lib count_uses_published_membership_and_reports_the_original_overflow

# 5A and 5B — table images, local handles and relation targets
cargo test -p recs --test native_cli packed_world_tables_link_and_preserve_writes
cargo test -p recs --lib pair_command_faults_preserve_prior_edges

# 5C and 6D — mutation, growth and generation checks
cargo test -p recs --lib migration_matches_live_rows_after_growth_and_compaction
cargo test -p recs --lib publication_fault_preserves_applied_commands_and_retires_max_generation

# 6A through 6D — overlapping queries and publication barriers
cargo test -p recs --lib fused_kernels_keep_both_query_domains_and_split_only_field_accesses
```

These tests cover the existing behavior. For new cases in the matrix, verify that the input actually selects the intended representation or fallback. Check emitted C separately from program output. For point 5, look for unnecessary entity arrays, slot images and per-row division. For point 6, check loop coverage, redundant loads, control-flow barriers and the number of generated kernel variants. Inspect optimized machine code before claiming speedups.

### 7.3. Measure cost on equivalent workloads

Use release builds with unchanged `-O3` settings. Keep temporary inputs, binaries and reports in `target/scratch/`. Use fresh output paths, identical toolchains and the same CPU settings. Alternate baseline and candidate runs. Start with seven independent builds and several warmed simulation runs per workload. Increase samples when results overlap. Record variation and separate compiler time from game execution.

| Workload | Dimensions | Measurements |
| --- | --- | --- |
| Initial world | 1,000, 100,000 and 1,000,000 rows, fixed template size, varying copy counts | Front-end, lowering, verification, serialization, GCC and total wall time, compiler peak RSS and generated C bytes |
| Metadata | Dense, periodic and irregular layouts, repeated parent references and random probes | Handle, slot, relation and exception bytes, executable and BSS sizes, resident memory, allocations and point-lookup latency |
| Mutation | Zero, one, 1%, 10% and widespread changes, clustered and scattered | Pages touched, rows repaired, promotion spikes, cold versus steady migration latency and worst publication time |
| Fusion | Two through several systems, no overlap through full overlap, many tables with few distinct masks | Cycles per useful row, actual row visits, cache misses, branch misses, vectorization, spills, generated body count, GCC time and text bytes |
| Combined | Identity-free scans, handle-consuming scans, sparse exceptions inside a fused group and unrelated dynamic commands | Median and p95/p99 tick time, allocations, component bandwidth, correctness and code size |

Check peak memory and page residency separately from reserved BSS. Use hardware counters where available. Benchmark CPU simulation without frame pacing, then confirm normal gameplay on the same release revision. A reduced number of visits is a prediction of possible savings. Report elapsed time and measured memory independently.

### 7.4. Completion report

For each completed step, report the changed behavior, a representative input, the focused verification result and any route still using the fallback. For performance claims, include the baseline, candidate, units, sample count and observed variability. Identify unmeasured cases explicitly. Update the roadmap only for completed implementation changes.

**Decision rule.** Correctness and unchanged ergonomics are mandatory. Enable a policy by default only when its intended workload benefits and representative games show no reproducible runtime regression beyond baseline variation. Narrow the policy when small inputs, random lookup, churn or vectorized scans lose. Keep build and binary growth bounded. Record any remaining tradeoff explicitly. No change to the language contract is needed.
