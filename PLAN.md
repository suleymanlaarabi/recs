# RECS native backend migration to LLVM

## Cutover status

Build, run and object publication use direct LLVM emission. The game C emitter, GCC driver and source splitting have been removed. Fixed runtime archives are built with the compiler. See [the implementation record](docs/llvm.md). Performance work is deferred at the user’s request. Unverified gates remain unchecked.

## Mission and completion criteria

Implement direct ahead-of-time LLVM object generation for the entire RECS language on Linux x86-64. Keep the existing closed-world optimizations. Deliver one production backend for build and run. Keep the engine in C where useful and keep the existing GPU shaders. No generated game C, GCC invocation, textual IR round trip, per-project engine compilation, JIT, or compiler selection switch in the final build path.

The following gates apply together.

- **Cold build** — median below **2.000 s** for `target/release/recs build scenes/port-soleil/main.ecs` at the default `-O3` on the reference machine. Report p95 and worst run. Pursue **0.500 s** next, with the same correctness and runtime requirements.
- **Runtime** — match or improve the previous release on Port-Soleil and representative ECS kernels. Check CPU simulation, frame-time tails, startup, memory and allocations separately. Do not trade a slower hot loop for a faster build.
- **Correctness** — preserve the RFC, diagnostics, determinism guarantees, optimized work bounds, runtime failure behavior and all supported programs at every optimization level. No unproved assumptions, silent loss of features or weaker floating-point semantics.
- **Delivery** — a clean installation can build, link and run without a source checkout of the runtime. Neither warm caches nor a project-specific install step count towards the cold target.

Use the phases below in order. Record results and remaining gaps against each gate. A working demo alone does not complete the migration. Keep changes scoped to the compiler, runtime, integration, tests and documentation required by this port.

## 0. Freeze the reference before touching code

- Record the revision, release compiler executable, toolchain versions, flags, CPU topology, OS, power policy and scene inputs. Keep the reference executable and outputs outside the checkout. Use that executable for comparisons throughout the port. Never route unsupported LLVM programs back through it.
- Read `docs/rfc.md`, the native entries in `docs/roadmap.md`, `src/main.rs`, `src/native/mod.rs` and the relevant native tests. Inventory every artifact, public Rust entry point, CLI error, runtime dependency and generated behavior before replacing it. Map each old emitter to a new owner and at least one test. Track missing coverage explicitly.
- Respect AGENTS.md verification limits. Use `make check` for Rust changes and `recs check` for ECS changes. The release suite, differential executions, profiling and benchmarks below are acceptance work to run when explicitly requested. Report unrun gates as unverified. Never infer speed or equivalence from a successful compile.
- When benchmarking, use a fresh destination and empty RECS cache for each sample. Disable compiler object caches. Include process startup, import resolution, data creation, linking, publication and exit. Separate first launch after installation from repeated clean builds with warm OS file pages. Report runtime installation cost independently. Never drop system caches on a shared machine.
- Alternate reference and candidate on the same otherwise idle host. Use at least 15 paired builds and 20 paired runtime measurements after warm-up. Keep build parallelism equal. Pin CPU-only runs to the same core class. Record wall time, CPU time, peak RSS, output bytes and phase timings. Keep instrumentation outside headline timing runs. Use distinct destinations with identical filesystem conditions.
- Compare already built executables with `--ticks 1500` and identical tick periods and inputs. Verify completed ticks, exit status, output and deterministic state at phase boundaries using separate test instrumentation. Finite ticks use a virtual window. Also measure real SDL3/Vulkan frames under the same camera path, resolution, device, present mode and input sequence. Track CPU and GPU time separately and p50/p95/p99 frame times. Include allocation counts, initialized bytes, rows visited and publication counts for representative workloads.
- Report paired candidate/reference time ratios with 95% confidence intervals. Investigate every slower median or tail. Repeat noisy comparisons and isolate regressions by workload. Treat uncertainty as inconclusive, never as evidence of parity. Preserve raw results outside the tracked source tree.

### Starting evidence and budget

Earlier local measurements on an Intel Core Ultra 9 185H gave 7.06 s for a release GCC build. A separate three-pair comparison gave 7.70 s GCC and 5.62 s Clang medians. Clang took 1.745 s versus 1.593 s for 1,500 finite ticks. These are historical observations for C input. Direct LLVM has yet to be measured.

| Critical path | Approximate earlier time | First allocation of the 2 s budget |
| --- | ---: | ---: |
| Imports and parsing | 510 ms | 200 ms |
| HIR and semantic analysis | 440 ms | 250 ms |
| Freeze, native planning and data preparation | 400 ms including old C emission | 200 ms |
| LLVM construction and verification | unknown | 100 ms |
| Optimization and machine code | 5.8–6.3 s for parallel GCC on C | 1,100 ms |
| Link and publish | 55 ms | 100 ms |

The target allocations total 1,950 ms. Measure actual wall-clock boundaries and overlap. Never sum concurrent worker durations as elapsed time. The existing pre-GCC path alone exceeds the stretch target. Start frontend profiling early.

## 1. Establish the compiler and runtime boundary

1. Preserve `src/native/mod.rs::compile_for`, selective scene expansion, `instances::freeze_selected`, `ecs::Module::new`, `lower::lower`, render planning and `verify::verify` as the conceptual pipeline. Feed the verified module into LLVM. Retain layout, scheduling, storage, bindings, liveness and publication decisions in Rust. Identify decisions still embedded in C formatting and move each into a single typed plan or its LLVM lowering.
2. Replace the source-string contract of `Unit` with typed module inputs, prepared images, feature requirements, exported symbols, runtime ABI identity and link information. Pass explicit feature information through build and run. Remove detection by scanning C macros. Keep engine-free programs independent of SDL, graphics headers and UI libraries.
3. Use the installed LLVM development toolchain as a starting point. The measured host has LLVM 23.1.7. Validate the supported major, headers, libraries, targets and linker on a clean build. Select one matching Rust binding to the LLVM C API or a minimal private binding generated from the matching headers. Do not guess crate versions. Isolate unsafe calls, ownership transfers, error strings and disposal in one Rust module. Keep LLVM initialization out of parsing, checking and the LSP. Verify workspace and packaging impact.
4. Initialize the native target once. Build a target machine for the existing generic x86-64 baseline, Linux SysV ABI and compatible relocation model. Derive triple and data layout from it. Compare sizes, field offsets, padding and alignment against `layout.rs`, prepared image encoders and C probes. Distinguish SSA booleans from ABI storage. Check narrow argument extension, enums, strings, arrays, handles and aggregate returns. Prefer scalar arguments and pointers to ABI records across the runtime boundary.
5. Produce a minimal verified module with startup, one arithmetic system, one external call and shutdown. Emit an ELF relocatable object directly in memory. Use the Clang driver with LLD for linking objects, startup files, libc and platform libraries. No C compilation during project builds. Confirm PIE compatibility, symbol visibility, link errors and execution before porting the remaining features.

## 2. Package the invariant runtime once

- Audit `src/native/runtime/` and `src/native/codegen/engine*.rs` for textual inclusion, static state, per-scene types, inline accessors, feature macros and callbacks. Classify each dependency as invariant runtime code, project data, or specialized generated logic. Keep hot loops and constant-dependent decisions on the specialized side.
- Build an optimized static runtime archive at toolchain build or installation time. Separate core, graphics, text, icons, images and accessibility dependencies by object reachability. Preserve global identity and initialization order. Use function/data sections and linker garbage collection where safe. Check that unused subsystems introduce neither work nor unwanted dynamic dependencies.
- Define one internal versioned ABI with matching declarations and layout checks. Pass cold configuration and prepared data by descriptor. Bind direct symbols for frequent calls. Avoid per-row callbacks, generic dispatch, extra copies and whole-world scans. Keep small hot helpers available for inlining where measurements justify it. Avoid importing the full runtime into LLVM per build.
- Preserve SDL3 GPU, Vulkan, SPIR-V, shader bindings, mesh and cell data, input, UI, Pango/Cairo, ATK and optional image dependencies. Use the feature plan to select pkg-config libraries. Preserve virtual windows for finite ticks. Validate startup, resize, close, resource ownership and cleanup.
- Fix the theme conversion identified in `src/native/codegen/engine.rs`. Two generated expressions exceeded 110,000 characters each. Compare the RECS theme and `ui_theme` layout field by field. Separate the family string and its lifetime. Copy only compatible contiguous regions, materialize constants as data and emit typed conversions for differing fields. Test default and authored themes, edits and string lifetime. Never translate thousands of scalar stores mechanically into LLVM or assume identical layouts.
- Locate installed runtime assets relative to the packaged toolchain. Diagnose missing or mismatched ABI versions before linking. Include all required assets in installation and relocation tests.

## 3. Port the complete executable semantics

Implement in vertical slices. For every slice, cover normal execution, boundary values, failures and optimized behavior. Keep the migration private until complete. Use existing oracle and conformance fixtures with an external frozen baseline. Do not ship dual emitters.

| Slice | Existing code to trace | Required outcome |
| --- | --- | --- |
| Values and control flow | `low.rs`, `scalar.rs`, `c.rs`, `loans.rs` | Typed SSA, blocks, PHIs, calls, recursion rules, places, borrows, checked operators, casts, strings, ownership and cleanup |
| World and data | `layout.rs`, `world.rs`, `data.rs`, `instances/` | Exact layout, initialization, static tables, lazy prepared bytes, mutable storage, dynamic growth and teardown |
| Queries and relations | `archetypes.rs`, `archetype_queries.rs`, `query.rs`, `pair_queries.rs`, `relations.rs`, `fusion.rs` | Bind columns outside loops, retain query domains, optional presence, ordering guarantees, first-match exits, fusion and reductions |
| Structural changes | `commands.rs`, `pair_commands.rs`, `migration.rs`, `dynamic_world.rs`, `publication.rs` | Deferred visibility, entity generations, conflicting operations, migration, edge updates and publication barriers |
| Reactive work | `changes.rs`, `projections.rs`, `feedback.rs`, `row_reactions.rs`, `ready.rs` | Exact invalidation, dependency links, deduplication, work proportional to affected rows and correct epoch rollover |
| Execution | `events.rs`, `state.rs`, `cadences.rs`, `tween.rs`, `host.rs` | Phase order, queues, transitions, limits, clocks, catch-up, signals, stop, fatal exits and shutdown |
| Engine integration | `engine.rs`, `engine_cells.rs`, `engine_meshes.rs`, `engine_tree.rs` | Specialized snapshots, transforms, retained geometry, effects, UI dispatch and rendering |

Check all names against `src/native/codegen/` and its module declarations. Include helpers and generated behavior outside this table. Fail explicitly on an unimplemented case during development. Reach exhaustive lowering before cutover.

## 4. Remove unnecessary work by proof

The compiler should decide everything known from the closed program. For each removed check, name the proof producer, its valid scope and the operation that invalidates it. Add a positive optimization test and a nearby case where the check must remain.

| Situation | Lowering rule |
| --- | --- |
| Known capacity, bounds or column presence | Eliminate the branch when proved. Hoist stable dynamic checks to batch entry. Preserve zero-trip behavior and error timing. |
| Allocation | Precompute exact capacities where possible. Use static storage, reserved buffers or phase arenas with proved lifetimes. Avoid allocation inside row loops. |
| Genuine fallible allocation | Check size arithmetic and handle failure once in a shared cold runtime helper. Keep successful allocation paths free of repeated null checks. Preserve zero-size and realloc ownership semantics. |
| Dynamic handles and borrows | Reuse validated bindings only until mutation, migration, publication, reallocation or another invalidating call. Recheck when required. |
| Integer and duration operations | Prove ranges or use checked overflow intrinsics. Guard invalid division, remainder, signed minimum, narrowing and float-to-integer conversions before dangerous instructions. |
| Floating point | Preserve IEEE behavior, signed zero, NaN, infinities, rounding and operation order. No global fast math, reassociation or implicit contraction. |
| Alias and alignment facts | Apply only where the verified lifetime, access scope and actual layout justify the precise LLVM contract. Mutable syntax alone does not prove parameter-wide noalias. |

A rare failure is still possible. Never mark raw malloc results nonnull, turn a failing check into an assumption, or emit unreachable on a reachable error. A nonreturning fatal helper may end in unreachable after reporting the correct failure. Use cold blocks and shared error routines with original source locations. Keep left-to-right evaluation, short-circuiting, checked arithmetic and observable effects intact.

Audit every use of `inbounds`, `nsw`, `nuw`, `nonnull`, `dereferenceable`, `noalias`, alias scopes, memory effects and `llvm.assume`. Avoid poison, reads of uninitialized padding, speculative invalid loads and unsafe copies of overlapping regions. Verify the IR before and after optimization in tests. LLVM verification alone cannot prove semantic promises.

## 5. Make the compiler fast without sacrificing generated code

- Instrument import loading, parsing, expansion retries, HIR creation, analyses, freezing, lowering, verification, image creation, IR construction, LLVM passes, object emission and linking. Count tokens, expanded instances, retries, blocks, instructions, constants, object bytes and per-worker critical path.
- Profile `src/lib.rs::lower_selected` and the outer freeze loop. Avoid repeated whole-program parsing and lowering where dependency boundaries allow reuse within one invocation. Preserve source spans, template specialization and fallback expansion semantics. Measure duplication before changing data structures.
- Emit compact SSA directly. Use PHIs for loop-carried values and entry allocas only for genuinely addressable locals. Avoid debug text, redundant copies, oversized aggregate expressions and repeated symbol lookups. Keep large numeric tables out of optimization passes. Preserve the separate image path with target-correct sections, relocations and alignment. Overlap image production with code generation.
- Start with LLVM's standard matching optimization pipelines and target code generation levels. Profile expensive functions and passes before tuning. Preserve vectorization, inlining, constant propagation and loop optimization opportunities. Inspect generated assembly and optimization remarks for representative hot loops. Do not silently lower optimization levels to hit the time target.
- Split work by call graph, strongly connected components, inlining relationships and measured cost. Use independent LLVM contexts per worker, deterministic symbol ownership, bounded concurrency and stable output ordering. Keep small programs together. Avoid oversubscription with data workers. Measure serial versus parallel cost, duplicated work and lost inlining. Avoid a mandatory full LTO pass.
- Revisit the largest remaining critical-path item after every improvement. For the 500 ms stretch target, remeasure the minimum frontend, code generation and link times independently. State the measured floor if the target remains unmet.

## 6. Cut over build, run and object output

- Preserve `build` default O3, `run` default O1, explicit O0/O1/O3, output paths, tick options, limits, lag reporting, diagnostics, process isolation and exit status. Preserve CLI and library behavior wherever compatible with the migration.
- Keep `--emit=obj` usable as a relocatable artifact. Include required runtime members and data so downstream users do not need private build directories. Test external linking with documented system dependencies.
- **Public API decision** — removing `--emit=c` and C-returning Rust APIs breaks existing consumers. Inventory them and obtain explicit agreement before removal. Proposed replacement is `--emit=llvm-ir` for inspection, emitted from the same modules without changing the executable path. Document the artifact format for multiple modules. Never silently write IR to a C destination or maintain a second backend for compatibility.
- Retain atomic staging, input alias protection, cleanup on failure and signal forwarding. Replace GCC-specific error reporting. Update run-cache identity for verified program inputs, dependencies, target, LLVM version, optimization pipeline, runtime ABI and content, link options and data. Invalidate old entries. Preserve cache isolation and never rely on warm reuse for acceptance.
- Replace tests matching C strings with verified plan, structural IR, machine-code or observable work assertions appropriate to each guarantee. Preserve the intent of every existing optimization test. Remove obsolete GCC orchestration, C splitting, C source assembly and dead cache paths once coverage is complete.
- Update README, CLI help, installation instructions, RFC, roadmap, project architecture notes and affected examples. Document toolchain requirements, artifact changes and how to reproduce measurements. Keep one supported implementation per behavior.

## 7. Acceptance checklist

- [x] All Rust changes pass `make check`. Changed ECS examples pass `recs check`.
- [ ] With extended verification requested, run `make test` and compare every supported example, native suite and Port-Soleil against the frozen baseline at O0, O1 and O3. Include `src/native/oracle`, conformance, commands, relations, host and optimizations. Exercise both build and run, cold and cached.
- [ ] Exercise overflow and conversion boundaries, NaNs, signed zero, empty and large worlds, stale handles, aliasing, command conflicts, allocation failure injection, stop and shutdown. Compare diagnostics, exit status, effect order and world state under the RFC's allowed variation.
- [ ] Validate ABI layouts and object linkage independently. Test missing dependencies, clean installation, moved installation, cache invalidation, concurrent runs and failed publication. Verify no per-project runtime compilation and no LLVM dependency in game executables.
- [ ] Confirm representative kernels retain contiguous traversal, fused work, sparse updates and allocation-free steady state where previously guaranteed. Inspect the theme path for aggregate expansion. Validate GPU output and real frame times separately from finite ticks.
- [ ] Publish paired measurements, phase breakdown, hardware details, runtime comparisons and all unresolved limitations. Claim the 2 s and 500 ms targets separately only when measured. Do not declare the migration complete with missing semantics, known runtime regressions or unverified acceptance gates.

## Implementation references

Use documentation matching the selected LLVM release. Consult the [LLVM language reference](https://llvm.org/docs/LangRef.html) for instruction and attribute contracts, [frontend performance guidance](https://llvm.org/docs/Frontend/PerformanceTips.html) for efficient IR construction, the [LLVM C API](https://llvm.org/doxygen/group__LLVMCCore.html) for module ownership and the [new pass manager C API](https://llvm.org/doxygen/group__LLVMCCoreNewPM.html) for pipeline execution.
