# RECS compiler performance plan

Implement the five priorities in order. Keep the compiler independent of physics concepts. Use the pyramid solver as the reference workload. LLVM owns vectorization, instruction selection and target-specific lowering.

## 1. Prove disjoint indirect accesses

- Extend semantic access analysis and typed IR to describe which indices each parallel iteration reads and writes, including accesses through helper functions and field projections.
- For data-dependent indices, add a checked partition over an immutable index set. Validate ownership per iteration when building or updating the partition. Allow shared reads and reject cross-iteration conflicts involving a write.
- Bind the proof to the indexed storage, row mapping, access masks and partition version. Invalidate affected proofs on edits, remapping or storage changes. Never trust a user assertion of uniqueness.
- Teach the verifier and LLVM emitter to omit atomic claims only for accesses covered by a valid proof. Preserve bounds checks and existing N105 conflict detection for unproven accesses.
- **Verify** that valid solver batches emit no per-access claims. Test duplicate writers, shared readers, read/write conflicts, stale indices and slot reuse.

## 2. Keep workers active across dependent parallel ranges

- Extend the scheduler to recognize repeated parallel ranges with compatible captures and no intervening observable effects. Start with the loop over colors in one solver sweep.
- Dispatch the sequence once to the existing worker pool. Assign deterministic contiguous chunks and synchronize workers between dependent ranges. Make writes visible before the next range starts.
- Select team size from measured dispatch cost and range sizes. Keep small workloads local. Ensure all participating workers reach each barrier, including workers with empty chunks.
- **Verify** one dispatch per eligible sequence, identical results across worker counts and no stalls during empty ranges, uneven workloads, repeated wake-ups or shutdown. Measure dispatch and barrier time separately.

## 3. Extend incremental ECS queries

- Reuse existing sparse dirty lists, change cursors and membership hooks. Expose additions, removals and dense row relocations keyed by stable entity identity so consumers can maintain external indices.
- Track field-level changes only for observed fields. Deduplicate changes per publication and retain independent consumer cursors. Preserve existing whole-component query semantics.
- Support iteration over maintained active subsets. Update membership and row mappings incrementally on structural changes, including swap removal and entity reuse.
- **Verify** that changing one entity in a sleeping population visits only affected entries after initialization. Test multiple consumers, unrelated field writes, same-tick removal and insertion, and migration between archetypes.

## 4. Generate LLVM IR that enables vectorization

- Inspect optimized IR, LLVM vectorization remarks and assembly for motion integration, contact preparation and solver gather/scatter loops. Identify missed transformations before changing code generation.
- Propagate proven alignment, index ranges, aliasing and loop independence through lowering. Use scoped alias metadata for disjoint accesses and LLVM access groups for proven loop independence. Apply parameter `noalias` only when its full lifetime contract holds.
- Emit canonical counted loops, hoist invariant loads and eliminate redundant checks where proven safe. Preserve floating-point semantics, error behavior and access ordering. Leave vector width, unrolling and gather/scatter selection to LLVM.
- **Verify** optimized code on x86-64 and AArch64 where available. Compare vectorization remarks, remaining checks, spills and execution time. Include negative tests where aliasing or loop dependencies forbid optimization.

## 5. Select data layouts automatically

- Extend native storage planning with a compile-time cost model based on field access frequency, fields used together, iteration patterns, target vector width and migration cost.
- Choose one representation per eligible storage object. Keep fields together for whole-record access, split independently streamed fields into columns (SoA), or group columns into fixed-size blocks (AoSoA) for mixed access.
- Use the same layout plan for reads, writes, borrows, copies, growth and row relocation. Preserve externally visible layouts and stable entity identity. Handle incomplete final blocks without accessing invalid lanes.
- **Verify** whole-value round trips, field updates, swap removal, resizing and partial blocks. Measure cache misses, memory footprint, packing overhead and end-to-end step time.

## Acceptance criteria

- Record an optimized baseline before the first change. Compare each milestone on the same machine with fixed inputs, tick interval, worker count and scene size.
- Cover an idle pyramid, a localized impact, full collapse and repeated spawning and removal. Report median, p95 and p99 physics step times alongside the milestone-specific measurements.
- Require a measurable improvement on the targeted workload without a repeatable regression elsewhere. Check deterministic workloads against the baseline and retain safety diagnostics.
- Update `docs/rfc.md` whenever the language contract changes. Keep one implementation per behavior and introduce no physics-specific compiler rules or new SIMD builtins.
