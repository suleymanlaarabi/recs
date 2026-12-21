# RECS Compiler Roadmap

## Goals and scope

Implement the full language in [rfc.md](rfc.md), from `.ecs` source to a Linux x86-64 AOT executable. Provide the ECS runtime, source diagnostics and optimizations that preserve observable behavior.

The Rust frontend exposes parsing, semantic checks and verified typed HIR. `recs check` has dump modes for the AST and HIR. The [RFC](rfc.md) defines the language.

The four phases are sequential. Each phase is complete when its exit criteria pass. The checklists track implementation status.

## Demolition and Physique

The [performance plan](../PLAN.md) tracks this work. The native CLI now
supports [profile and explain reports](rfc.md#native-diagnostics). The
reports cover host, work and publication timing, query and publication
counts, native plan decisions and linker vectorization remarks when
available. The comparative performance gate, typed buffers, dense query
locals and membership subscriptions remain open.


## Target architecture

```text
.ecs source
    → tokens and AST with source spans
    → verified HIR with types, loans and effects
    → ECS IR with queries, commands, scheduling and publication
    → ECS transformations and storage selection
    → verified low-level RECS IR with typed memory operations and explicit checks
    → verified LLVM IR and optimization passes
    → Linux x86-64 ELF object in memory
    → Clang driver and LLD link the native executable
```

Rust implements the frontend, ECS analysis, lowering and test oracle. The LLVM emitter consumes the verified storage, scheduling, binding and publication plans. The compiler embeds fixed runtime archives built once with Clang. See [the LLVM migration record](llvm.md) for the current toolchain and verification status. Earlier GCC measurements below describe the previous backend.

The existing Rust package contains the compiler. Its `codegen` module owns C emission and the toolchain driver. The `runtime` sources provide reusable C services. Include service fragments based on program effects, so a generated file carries the implementation it needs.

Use typed IDs and compact tables in the compiler. Intern names in the frontend and carry resolved types, exact fields and operation facts through ECS lowering. Lower the facts into native constants, direct operations and compact plans for [closed-world execution](rfc.md#closed-world-compilation). Use runtime tables for actual world state, such as entity locations and table matches. Keep frontend names and declarations in the compiler and put source diagnostic details on cold paths. The interpreter may use compiler tables for the test oracle. If a separate tooling or host interface is specified, keep its descriptors at that boundary and preserve the generated fast paths.

## Phase 1 — Implement the specification in the frontend

**Expected result:** parse all RFC syntax, produce a typed representation and explain invalid programs precisely.

### 1.1. Turn the contract into conformance cases

The [syntax](../tests/syntax.rs) and [semantic](../tests/semantic.rs) tests cover frontend rules, including the RFC examples.

- [x] Transcribe the RFC syntax into the parser grammar, with defined precedence and clause order.
- [x] Cover types, checked conversions, numeric rules, strings, interpolation, durations and comparisons.
- [x] Cover blocks, statements and semicolons, conditions, `if let` with `else`, `while` and query loops, `break`/`continue`, returns on all paths, comments, escapes, and compound assignments that evaluate their target once.
- [x] Cover scopes, mutability, annotated recursive functions, `T`/`&T`/`&mut T` parameters, explicit alias copies and loans ending after their last use.
- [x] Cover constants declared out of order, constant cycles, allowed initializer expressions, prefabs, overrides and default fields.
- [x] Cover queries, optionals, exclusions, target bindings and impossible queries.
- [x] Cover handles, reservation by `spawn`, command visibility and invalidation by deletion.
- [x] Cover pair uniqueness, relation removal, `exclusive`/`acyclic` constraints and distinct source, data and target bindings. Reject redeclared bindings.
- [x] Cover standard phases, order clauses, unordered iteration and event order. A derived computation never moves its producer before an explicitly earlier reader.
- [x] Cover states, hooks, conflicting transitions and per-batch event eligibility.
- [x] Cover purity, dynamic dependencies, result equality and reactive feedback. Cover `derive ... for (...)` projections and `system ... for (...)` reactions with per-row cursors.
- [x] Cover the host loop, initial clocks, configurable period, `stop`, signals, finishing the tick before `Shutdown`, and virtual mode with a fixed tick count.
- [x] Cover initialization, per-invocation `changed` windows, notification coalescing and resume after pause. Reject the `changed` query filter in a derivation, including through a function.
- [x] Cover clocks, `duration.seconds()` conversion, deadlines, catch-up, debt and time context. Cover phase priority, periodic phases and the ban on nested cadences.
- [x] Cover the per-publication transition wave limit and fatal diagnostics that do not roll back past publications.
- [x] Turn RFC fragments into independent programs. Entity redeclarations across examples do not form a single file.

### 1.2. Lexer, parser and diagnostics

- [x] Parse grouped `if let` accesses. Check arity, duplicate names, independent borrow markers and editor completion for each alias.

- [x] Build a source manager and keep positions through code generation.
- [x] Implement the lexer, lexical errors and literals.
- [x] Resolve local `use name;` imports for check, build and run. Validate shared dependencies, cycles, per-file diagnostics and output alias protection.
- [x] Validate constant and native trigonometry, interpolation and the optional depth-clipped spot beam.
- [x] Restrict pose synchronization to possible writer tables until structural changes invalidate the plan. Coalesce GPU instance edits for large animated scenes.
- [x] Validate water and trail parameters, world-space trail sampling, ring capacity, teleport resets and expiry.
- [x] Exercise timed canal crossings, clock hands and offshore lighthouse sweeps in the city example.
- [x] Check `use engine;`, built-in scene types, constant orientation helpers and read-only window snapshots.
- [x] Check entity scopes, prefab parameters, exposed fields, static loops, scoped defaults, dotted paths and per-instance child handles.
- [x] Resolve typed constant scene bounds and constant prefab parameters before materializing the world. Check the same function body for compile-time and native calls.
- [x] Resolve relation target selectors explicitly across the frontend and editor. Keep conditional acquisitions checked when they run, even when a call supplies a known entity.
- [x] Check primitive query aliases, native mesh winding and dynamic mesh tag addition.
- [x] Implement every RFC construct in an AST, with error recovery to report several useful diagnostics.
- [x] Show file, line, column, source excerpt, message and targeted help.
- [x] Add `recs check <file>` and a diagnostic AST output.

### 1.3. Semantic analysis and HIR

`recs check <file> --emit=hir` shows verified tables and residual checks.

- [x] Build symbol tables and resolve components, entities, prefabs, queries, relations, systems, phases, events, state machines and derivations.
- [x] Infer types. Check calls, fields, assignments and initializers.
- [x] Evaluate constants in dependency order, including the default fields they use. Report cycles and invalid computations. For a world read in an initializer, suggest a system in `Startup`.
- [x] Propagate function effects to the fixed point of the call graph: reads, writes, structural commands, emissions, transitions, time reads, normal stop and global accesses.
- [x] Represent access paths down to fields. Distinguish direct accesses, scans and unknown entity targets.
- [x] Keep proved facts about ranges, component presence and handle provenance in the IR, with the effects that invalidate them. Identify data that may be observed, including through dynamic accesses.
- [x] Analyze loan lifetimes on the control-flow graph, including reborrows and argument evaluation. Report proved conflicts at both accesses and keep the checks required for dynamic identities.
- [x] Detect impossible queries, unknown references, cyclic inheritance and cyclic order constraints.
- [x] Check state conditions, transition destinations, positive durations, time context, interpolation and comparability of derived results.
- [x] Infer the reads of pure functions. Reject forbidden effects in `derive` and proved computation/reaction cycles. Keep dynamic obligations.
- [x] Represent access paths, loan checks, value dependencies, triggers and ordering constraints in verifiable, backend-independent HIR.

- [x] Check enums, `match` coverage, fixed arrays with constant bounds, struct operators with literal typing, and `self` in prefab descendants.
- [x] Check the argument and result types of `print` and `println`, and propagate their immediate output effect through calls for initializer and purity checks.

Scene ergonomics, driven by the Port Soleil rewrite:

- [x] Choose scene items with a constant `if` in prefab bodies, per instance and loop iteration.
- [x] Lower `match` expressions to selection chains over a pure scrutinee, with statement coverage rules.
- [x] Overload functions by parameter types. Type literal arguments after the others and narrow by the expected result. Fold the `f64` engine helpers into overloads and add `Vec2`.
- [x] Read pair-target components with `name: C of R` lookup terms in loops, skipping rows whose target lacks the component.
- [x] Signal a store only when the value differs, field by field and floats by bits. Remove whole-table change marking, which assumed every written row changed.
- [x] Give `time.since(System)` from the cadence timer of a periodic system.
- [ ] Per-entity state machines with entry hooks and time in state.
- [ ] Keyed index fields for lookups such as road and junction grids.
- [ ] World pose and camera distance readable by systems, for level of detail.
- [ ] Constant tables of rows with different lengths.
- [ ] Mirrored and radial repetition in scene bodies.

### Exit criteria

- [x] All RFC syntax has valid and invalid cases covered by tests.
- [x] `recs check` accepts the standalone examples and rejects expected errors at their position.
- [x] Each RFC rule has a conformance case. The backend invents no extra semantics.
- [x] Transitive effects, triggers, reactive dependencies and loan obligations can be inspected in the HIR output. Cycle, purity, transition and duration errors have dedicated diagnostics.

## Phase 2 — Produce the first native program through C

Compile and run a simple sequential ECS world end to end. See the [native verification record](llvm.md).

### 2.1. C code generation and native toolchain

- [x] Verify the Linux x86-64 target and LLVM toolchain with a smoke program. Document the reference version, compile and link commands, and clean build procedure.
- [x] Lower the verified HIR and ECS IR to typed low-level RECS IR with explicit evaluation order, control flow, memory operations, lifetime boundaries and residual checks. Verify the lowered module before emission.
- [x] Compute sizes, alignments, field offsets and strides for the target C ABI during lowering. Verify layout agreement with LLVM target data. Pass typed operands, bound columns or explicit sizes and alignments to helpers.
- [x] Emit readable C11 for arithmetic, branches, loops, calls, returns, fields, globals, records, strings and required checks. Include the C runtime services selected by whole-program effects. Keep compiler layout tables and type registration out of execution.
- [x] Lower enums to one byte and `match` to compare chains, with the last arm of a complete enum match taken without a test. Store arrays inline. Omit index checks proved by an enum or a narrow unsigned index.
- [x] Emit `.ll`, `.o` and native executables. Invoke the linker with structured arguments and surface missing tools, compiler failures and linker failures distinctly.

- [x] Lower output calls to typed writes. Reuse interpolation formatting and emit the output service only for reachable calls. Compare native output bytes with the oracle and check source diagnostics for failed output.

### 2.2. Minimal ECS runtime

- [x] Validate grouped access against the oracle with a side-effecting receiver, failed probes and writes through successful bindings.

- [x] Store components in contiguous typed archetype columns. Encode tags as table presence. Precompute known table layouts and matches for named and local queries, including exclusions. Resolve optional column presence before the row loop. Create runtime tables and bind new matches in phase 3 when structural commands require them.
- [x] Use index and generation handles with a defined retirement rule. Reserve every static handle before materializing prepared defaults, prefabs and initial values. Preserve independent ownership and validate the world before hooks.
- [x] Lower `entity[Component]`, assignment, `&`, `&mut`, value and reference parameters, and `copy` to typed access and value operations. Preserve immediate writes, borrow lifetime and dynamic liveness, presence and alias checks.
- [x] Execute the compiled sequential schedule. Implement startup, an injectable monotonic host clock, configurable 16 ms tick starts without busy waiting, explicit simulation advancement, and normal shutdown on `stop` or signals. Fatal faults bypass `Shutdown`.
- [x] Run one state machine with a condition, transition and hooks, one scalar derivation with fixed global dependencies, one change reaction, and one fixed-step simulation system. Use the publication and scheduling semantics of the RFC for this subset. Diagnose valid constructs outside native phase 2 support at the source.

### 2.3. Tools, oracle and acceptance

- [x] Add `recs build`, `recs run`, `--emit=llvm-ir`, `--emit=obj`, `--tick-period D` and `--ticks N`. The executable accepts the clock options. Finite runs advance virtual time without waiting.
- [x] Bake fixed scene links and world poses. Test native parent movement, rotated and scaled offsets, leaf updates, reparenting and idle propagation counts.
- [x] Build graphical executables through LLVM with SDL3 and embedded Vulkan shaders. Keep the display out of virtual runs.
- [x] Keep fixed scene templates and proved finite `f32` pose expressions compact. Cull rectangular index ranges before producing root poses, upload visible cells per view, and reuse visibility until invalidated. Test lines, surfaces, volumes, and prefab children at up to one billion roots.
- [ ] Extend the proof and template coverage to additional typed expressions and hierarchies. Compare every supported form with the expanded reference and retain a bounded fallback when proof fails.
- [x] Interpret the ECS IR in a sequential Rust test oracle. Compare native snapshots by stable identities, and compare transition, reaction and deadline traces with injected time. Cover zero ticks, early stop, absent access, invalid handles and fatal diagnostics.
- [x] Measure startup, dense scans, point access and assignment against direct Rust with the same layout, data, checks and effects. Inspect LLVM IR and optimized machine code, including helper bodies. Confirm typed stores, omission of unused services and absence of per-row invariant resolution, type-property lookup and traversal allocation.

### Exit criteria

- [x] A dedicated example with components, prefabs, entities, queries, functions and systems compiles and runs. It demonstrates state, derivation, reaction and a native deadline.
- [x] Native and oracle states and traces agree for order-insensitive fixtures in `-O0` and `-O3`. Required dynamic checks and precise source diagnostics survive both modes.
- [x] Generated code passes the inspection and benchmark criteria. Correct avoidable overhead and document reproducible differences from direct Rust.
- [x] The standalone object links independently with the documented Clang and LLD command.

## Phase 3 — Cover all ECS semantics of the RFC

**Expected result:** execute the whole language with correct behavior, before advanced ECS optimizations.

### 3.1. Structural mutations and relations

- [x] Preserve presence checks across migrations. Validate source order for immutable exclusive links and retain dynamic indexes for mutable relations.

- [x] Lower `spawn`, `add`, `remove` and `despawn` to deferred operations with their compiled payload layouts and value operations. Preserve command order across different command types. Bind the required copy, move, drop and notification work and omit unused paths. Resolve presence at publication where earlier commands can change it, including the in-place replacement and absent removal cases.
- [x] Reserve spawn handles and apply the RFC visibility and generation rules. Verify creation from inline entries, including empty entities and runtime payloads, and creation from prefab templates.
- [x] Extend the static archetype plans from phase 2 to tables created by structural commands. Compile known source and destination layouts into migration plans. For a runtime composition, bind the table's columns and query matches at creation and bind each remaining transition plan at first use. Reuse plans for repeated migrations, including last-row moves and location repair. Select cleanup for `despawn` from the actual table and the affected relation indexes. Avoid per-command heap allocation for fixed-size payloads when the command buffer already has capacity.
- [x] Guarantee that no active loan crosses a publication that moves its data.
- [x] Implement plain relations and relations with data, source and target indexes, and pair queries. Keep target identity out of table signatures. Lower pair accesses and commands. Check defaults, loans, notifications and targets created or deleted in the same batch.
- [x] Bind the deletion, multiplicity, `exclusive` and `acyclic` paths to the relation declaration. Validate dynamic targets and required graph constraints against the preceding commands, including cycles introduced within a batch.

- [x] Prototype a regular value column with implicit slots, sparse page writes, dense materialization, and separate location exceptions. Match the dense scan with direct C and inspect the optimized kernel.
- [ ] Integrate regular blocks into native mutable queries and publication. Validate mixed regular and materialized runs, internal relations, handle recycling, and ownership and notification order against the expanded world.

The native path binds component transitions and relation indexes before their repeated use.
Pair-change windows and row subscriptions are covered in sections 3.3 and 3.5.

### 3.2. Scheduling and access safety

- [x] Build the complete ECS IR and the graph of systems, phases, consumers and publication points. Specialize each point by its possible effects. Skip empty publications with a local test, omitted when compilation proves the case.
- [x] Carry transitive effects for fields, components, globals, relations and structural mutations into lowering.
- [x] Accept shared access between unordered work items. Check an allowed result in native execution and the exact result under explicit constraints.
- [x] Treat accesses through dynamic entities conservatively, including within the same loop.
- [x] Check alias conflicts with dynamic identity before the second borrow. Emit accesses proved compatible without alias checks.
- [x] Respect transitive order constraints and diagnose cycles, incompatible placements and constraints that split a cadence group.

### 3.3. Events and changes

**Native status.** Typed batches freeze eligibility after producers publish commands, transitions and hooks. Guards can traverse changed queries and issue effects. Their outgoing batches publish after the accepted batches. Changed queries track components, live relation pairs and projections with per-consumer cursors. Retained components carry their versions and pending writes across migrations. Component scans and single-relation scans can use sparse traversal. Mixed scans with relation-only filters and scans over changed projections can still traverse stable rows.

- [x] Generate recipient lists and typed event buffers. Share each batch by reference between consumers. For an event without consumers, keep the effects and errors of its arguments and remove the buffer.
- [x] Apply structural commands, state transitions and hooks before routing the producer's events. Freeze guard eligibility for each batch and acknowledge any changed queries the guard reached.
- [x] Support multiple producers and consumers. Accept producers of the same event without a relative order, including at a shared deadline. Deliver batches in publication order and retain pending batches until the consumer's next phase slot with their eligibility fixed. Release each batch after the last consumer and release remaining batches after `Shutdown`.
- [x] Capture batches at handler entry. Run each event in order with immediately visible writes, then publish once per batch. Defer any batch received after capture. Process all captured events without a global invocation cap.
- [x] Respect conflicts between events that target the same entity. Do not parallelize these writes by simply splitting the buffer.
- [x] Track only observed data. Freeze the `changed` window at body or batch entry and keep one cursor per consumer and query. On success, advance traversed queries to that bound and leave writes of the current publication for the next pass.
- [x] Index at most the last published version per live row and tracked component. Test the empty result, sparse and dense windows, migrations, deletion and entity index reuse. Check that a suspended consumer keeps changes without retaining intermediate writes.
- [x] Include mutations through functions, direct accesses, relations, additions and publications in this tracking. Make writes readable immediately in the current body without triggering reactions before publication. Keep query composition until publication.

### 3.4. States and transitions

**Native status.** State waves dispatch compiled hook routes, preserve intermediate hook observations and report conflicts and wave limits. A single machine dispatches hooks directly by variant. Final-state activation routes index ordinary work, reactions, event eligibility and cadences by machine. One publication queues each affected multi-machine condition once. A guard with observable effects still runs at its original evaluation point. Accepted event batches keep their eligibility.

- [x] Implement several independent global machines, their initial states and compound activation conditions.
- [x] Compile ordered exit and entry hook routes per machine and variant. Dispatch only the routes required by each publication wave. Preserve exit/commit/enter order, per-hook command publication and intermediate observations.
- [x] Coalesce identical requests and diagnose conflicting destinations in the same wave, even between ordered hooks. Respect the publications of distinct, explicitly ordered producers.
- [x] Group requests from all hooks into the next wave. Check its conflicts before exits, then run all exits, all state changes and all entries. Apply commands at the end of each hook. Defer notifications and event eligibility until the final states. Also cover initial hooks and the limit of 1,024 waves per publication, configurable with `--max-transition-waves N`.
- [x] Index conditions by state machine. Reevaluate affected conditions, update the affected reactions and timers, and preserve already accepted event batches.

### 3.5. Derivations and reactivity for presentation

**Native status.** Typed lazy caches stay current through aliases and shared reborrows. Compiled write routes update fixed dependencies by row and field. Fixed global sources share version words. Dynamic read logs replace their entries on refresh and reuse their buffers. Point-only projections can keep their cached values after an unrelated single write. Structural publications retire caches that lose membership. Row reactions preserve pending observations across pauses. Native checks reject feedback through point writes, changes to aggregate query membership, deferred commands, state hooks and event batches before applying the offending effect.

- [x] Build the value graph and derived result caches. Invalidate on write and recompute before read, including in the same body. Compare the final result with the last published result to notify, without propagating intermediate results.
- [x] Generate computed components, inferred fields and filters. Keep query aliases, point aliases and shared reborrows live across writes. Reject explicit mutations and multiple-row projection queries.
- [x] Materialize and retire projections at publications based on their inputs. Resolve dependencies between projections until stable, without exposing partial results.
- [x] Implement per-entity systems with a first run per match, per-field and per-row `changed` tracking, and reset after leaving and rejoining the query. Publish their commands at the end of the batch.
- [x] Generate the comparisons defined for each type and stop propagation when the result is identical. Keep this separate from source write notifications.
- [x] Implement `when changed` on one or more sources, the first run, coalescing, and acknowledgement of notifications after success. Respect phases, cadences and order slots. Keep invalidations whose slot has passed, including at initialization.
- [x] Compile ranks by topological sort and use a rank-indexed ready set to skip empty slots. Check activation during a pass, deferral after a slot and one execution per pass or deadline.
- [x] Keep the invalidation while a state is inactive, then refresh with current values on reactivation. Use the next deadline if the reaction is timed.
- [x] Compile fixed dependencies per projection type and field. Use shared versions for fixed global sources. Instrument only dynamic choices, deduplicate their reads and replace their stale links. Reuse buffer capacity.
- [x] Observe query matches and relations, with correct invalidation on add, remove and destroy. Conservative tracking is acceptable before optimization.
- [x] Detach stale subscriptions and free caches and strings on branch changes, target changes and world destruction.
- [x] Run the score and title, selected entity and inventory examples. Verify that an inventory field change wakes the affected rows only.

- [x] Stabilize observed invalidated derivations, even when their reaction is temporarily inactive. Defer values without subscribers until read, but do not defer projection presence. Check pending notifications and comparisons with the last published result.

### 3.6. Clocks and periodic systems

**Native status.** Cadences use the simulation timeline. Groups with multiple deadlines use a heap ordered by deadline and compiled rank. Single-timer groups and periodic phases address their timer directly. State changes update affected timers after the final transition wave.

- [x] Implement simulation accumulation, integer deadlines, `duration.seconds()` and the deadline context for `time.elapsed`.
- [x] Expose the same frame delta to runtime bodies, guards and global derivations. Publish it once per frame, invalidate dependent derivations only when the duration changes and reuse the value during catch-up. Test real and virtual frames, lifecycle boundaries and fixed-step integration.
- [x] Execute phases in order. Process deadlines chronologically and carry unprocessed deadlines across frames. Later phases see the last published state.
- [x] Repeat the whole graph of a periodic phase per step, with a shared time context, fixed slots and publications completed between steps. Reject `every` on its systems and on lifecycle systems.
- [x] Use a single cadence group per ordinary phase. Index deadlines by date, break ties by compiled rank and diagnose orders that would split the group. Remove clock selection from syntax, analysis, lowering and runtime scheduling.
- [x] Index cadences by state machine. Once hooks are stable, update the cadences affected by a final state change. Clear debt on deactivation. On reactivation, restart from the time frozen at tick start (zero before the first tick), including during catch-up.
- [x] Combine cadence and `changed` sources. Consume the deadline without an invocation when no invalidation is pending, without losing a change made while inactive.
- [x] Expose catch-up configuration and lag diagnostics. Test overflow, zero advances and large jumps without using the wall clock in tests.

### 3.7. Full conformance

- [x] Check dynamic virtual windows, view reassignment and last-window shutdown in the native executable. Check layered viewports, resize, independent closure and per-window input routing on the desktop.
- [x] Check both keyboard call forms and primary window handoff when windows close.

The reference executor compares state waves, event batches, change windows,
cadences, projections and row reactions with GCC at `-O0` and `-O3`.
The [differential fixtures](../src/native/tests/conformance.rs) check publication boundaries,
permitted batch traces and generated ECS programs. The [frontend mutation test](../tests/frontend.rs)
checks diagnostic spans after reproducible UTF-8 edits.

- [x] Run the example game end to end. Verify that the player stays at 100 health before the first attack deadline and drops to 90 at the deadline.
- [x] Extend the oracle to all constructs, with expected states and traces of observable publications.
- [x] Test handles and relation targets declared later, independent prefab values and reads of the complete world in initial hooks and `Startup`. Cover invalid initial relations and check that an initialization error stops before hooks.
- [x] Test stop from `Startup`, a system, a handler, a hook and `Shutdown`, multiple requests, signals and completion of the remaining phases. Check first-tick clocks, host overruns and virtual mode with zero or more ticks.
- [x] Test mutations during iteration, repeated creation and deletion, stale handles, multiple relations and independent consumers.
- [x] Test counters and cursors at their limit, empty batches and event chains.
- [x] Test two `changed` traversals in the same invocation, through a function and within a batch. Cover a skipped query, an empty traversal, `break`, writes visible to the second traversal, and acknowledgement that leaves the batch's writes for the next pass.
- [x] Cover the menu → game → pause → resume flow, initial hooks, self-transitions, conflicts and cascades. Check that events received outside the active state are not replayed.
- [x] Test unchanged derived results, NaN and signed zeros, equal strings, branch and target changes, optional components, deletions, query membership and multiple subscribers.
- [x] Check the UI after grouped changes, during a pause and after resume. Count invocations to detect useless recomputations and lost notifications.
- [x] Compare fixed-step physics, catch-up debt and periodic reactions under virtual time. Cover simultaneous deadlines and overflow.
- [x] Check the acceleration/integration trace at 16 ms then 32 ms, followed by a single render. Cover periodic phases, independent cadences, debt and nested cadence diagnostics.
- [x] Check independent copies, reuse of the same component after its last use, branches and loop exits, call reborrows and distinct fields. Cover a static conflict, a dynamic conflict and an `if let` on absent data.
- [x] Check damage queries with distinct sources and targets and several pairs, including several sources hitting the same victim.
- [x] Test late addition of `Text`, removal and re-addition of entries, destruction and index reuse, derived field changes, and a row pausing and returning. Check per-entity invocation counts.
- [x] Read a projection again through the same alias, a shared parameter and a field reborrow. Verify that copies stay independent and that a result restored before publication does not notify.
- [x] Check derived reads before and after an ordered producer over two ticks. The producer never moves implicitly.
- [x] Test events sent to a later phase, a phase already passed, or a periodic phase with no step. Cover a passed slot, batch order, state changed after acceptance, reads of the current world and final release after `Shutdown`.
- [x] Test two hits in one batch, deferred removal, separate batches with a publication between them, batch capture and deferred self-emission. Also check a batch of more than 65,536 events without a size-related stop.
- [x] Test a reaction invalidated before and after its slot, several coalesced invalidations, the producer → UI → render chain and a new deadline. Check there is no replay and no lost notification.
- [x] Test transitions from exit, entry and initial hooks, conflicts between ordered hooks, several machines in one wave, visibility of creations between hooks and event eligibility based on final states.
- [x] Check the 10 ms and 16 ms deadline trace at 32 ms, followed by the UI and batch capture. Cover tie order, a rejected split group, reactivation and the catch-up limit.
- [x] Test pause and resume in separate publications of the same frame and a return to the original state within one publication. Verify the 48 ms deadline for a 16 ms cadence resumed at 32 ms, including during catch-up. Verify that work after resume still reads the current frame delta.
- [x] Test the exact wave limit, the excess wave stopped before its exits, its configuration, no-op requests and the per-publication reset, including at startup and shutdown. Check that many hooks in one wave or many reactive rows do not consume this limit.
- [x] Compare states and traces under the same virtual time. Compare results and guaranteed orders exactly. For small cases sensitive to traversal order, compare each result and its trace with a permutation allowed by the oracle. Check order within each batch and the absence of duplicates or losses.
- [x] Fuzz the frontend and generate small ECS programs to compare the interpreter with native code.
- [x] Run memory checks suited to the runtime and its unsafe boundaries.

### Exit criteria

- [x] Each RFC feature has at least one native conformance program and its main edge cases.
- [x] Invalid programs are rejected. Dynamic obligations produce a defined error, not undefined memory behavior.
- [x] The oracle, unoptimized native code and optimized native code follow the same observable contract.
- [x] Ordinary systems run once per tick. Conditional systems, reactions, hooks, consumers and cadences respect their triggers, publications and phases. The oracle validates time and reactive traces against the orders guaranteed by the RFC.
- [x] The compiler implements the whole RFC language, even if execution stays sequential.
- [x] Inspect and measure structural operations and hook routing in release builds. Cover known and dynamic compositions, first use and repeated transitions, payloads with and without cleanup, empty and active hook routes, and observed and unobserved writes. Confirm the steady path reuses bound plans and the generated operations retain the oracle's publication order and errors.
- [x] Measure empty publications and sparse `changed` traversal in sequential execution. Count dispatched slots and bitmap reads with one ready reaction among thousands. Count `changed` candidates separately from tick timings.

GCC 16.2.1 release checks covered known and dynamic migrations, owned string
cleanup, active and empty hook routes, and observed and unobserved writes.
The dynamic fixture bound two additional transitions on its first tick and
reused both on later ticks. The structural benchmark at 4,096 rows recorded
27 allocation calls on the first migration tick and zero on the second.

Feedback fixtures cover structural effects on observed entity, relation and
projection queries, stable component identities across migrations, and
effects from row-originated hooks and handlers. They compare the reference
executor and GCC builds at `-O0` and `-O3`, including source locations for
rejected effects.

## Phase 4 — Optimize, parallelize and ship the complete compiler

**Expected result:** deliver the optimizations promised by the RFC, prove them correct and measure their value on representative workloads.

### 4.1. ECS optimizations and memory layout

- [x] Share adjacent entity probes, specialize mixed scans, index dense immutable searches and reuse static mesh runs. Check moving ancestors and changed output offsets. Compare the city and an isolated traffic kernel with release builds.

- [x] Use the typed baseline from phases 2 and 3. Specialize queries, functions and migration kernels further when proved filters, columns, effects or compositions remove work. Share typed kernels with bound parameters where variants offer little benefit.
- [x] Verify component mutation routes before LLVM emission. Bind a source table when a publication queues one mutation per distinct scan entity. When several tables are possible, dispatch once and reuse cached edges for runtime tables. Check known and runtime-discovered transitions against the oracle and inspect GCC machine code.
- [x] Remove unused code, components, fields, events and `changed` tracking when their absence changes no observable effect.
- [x] Specialize version storage for fixed initial columns and unobserved static tables. Publish one version for a single unconditional store in a straight-line scan of one fixed table. Keep row history for uncertain transitions.
- [x] Implement AoS, SoA and hybrid layouts with a consistent internal ABI. Choose the layout from accesses and a measurable cost model.
- [x] Fuse compatible loops while preserving their full domains, dependencies, commands, events and `changed` observations.
- [x] Remove some structural delays only when iteration validity and observations stay identical.
- [x] Bound specialization and fusion to avoid exploding compile time and binary size.
- [ ] Index subscriptions by observed data and use deduplicated queues. Refine invalidation by field, presence, relation and query criteria without a global scan per tick. Store projections in columns and reactive rows in compact sets, without name tables or per-notification allocation.
- [x] Specialize projection reads when cache validity is proved. Count recomputations over repeated reads before and after a write. Inspect generated code to confirm there are no alias checks on accesses proved compatible.
- [x] Remove unused derivations, limit allocations and string copies, and measure the value of lazy evaluation while keeping required diagnostics and observations.
- [x] Maintain an aggregate from changes when the transformation preserves its results and errors, including on additions, removals and overflow. Measure the maintenance cost against a full traversal.
- [x] Split mutually exclusive state domains when their disjointness is proved. No fusion crosses an incompatible transition, deadline or reactive observation.
- [x] Derive row and slot mappings of static tables from retained batches as periodic segments. Scans with a shared single-segment shape, `.nth` and single-table point routes compute handles and rows instead of reading entity or location arrays.
- [ ] Omit redundant compiler vectors and target images for eligible batches, then support mutable populations with sparse identity exceptions.

Static projection writers with fixed row targets use a bounded publication path.
General dynamic projection subscriptions still need compact column storage and
sparse invalidation after multiple writes or structural changes.

### 4.2. Parallelism and reductions

- [ ] Run ready work on a worker pool within publication barriers. Serialize overlapping work in any order allowed by the schedule when it cannot run safely in parallel.
- [ ] Prove that filters and entity domains are disjoint before allowing parallel writes.
- [ ] Allow per-field parallelism only when storage, machine access widths and generated operations do not touch the same bytes.
- [ ] Split large batches into contiguous chunks. Measure the threshold where dispatching to workers pays off and the cost of writes to neighboring cache lines.
- [ ] Use per-worker command and event buffers, merged in the chosen observable order.
- [ ] Recognize allowed associative reductions. Generate local accumulations and then their combination.
- [ ] Reject floating-point reassociation or overflow transformations that break the language's numeric rules.
- [ ] Test with several worker counts, varied schedules and target collisions.
- [ ] Parallelize independent derivations and reactions without double computation, lost wakeups or early acknowledgement. Protect subscriptions and respect state and time barriers.

- [ ] Verify that workers preserve complete output calls and that independent producers can write in either order.

### 4.3. Native optimization and observability

- [x] Bind scan fusion, state dispatch and feedback routes in the verified execution plan. Carry required native function inlining through the verified function signature.
- [ ] Configure LLVM optimization pipelines for the supported build modes. Preserve the language's numeric and effect semantics.
- [ ] Expose vectorizable loops with regular accesses and handle loop tails correctly.
- [ ] Prove and remove redundant checks, such as the underflow risk in `hp.value -= min(hp.value, hit.damage)`. Check direct accesses, checks hoisted out of loops and dynamic cases that keep them in the IR or machine code.
- [ ] Carry proved alias, alignment and range facts into C code. Emit assumptions only where their preconditions hold, and verify their effect in machine code.
- [ ] Report specialization, fusion, vectorization and parallelization decisions and the reasons for refusals.
- [ ] Generate debug information that maps native functions and instructions to ECS sources.
- [ ] Display diagnostic graphs and IR without making their internal format part of the language API.
- [ ] Explain why a system woke up or stays suspended: invalidated source, derived path, current state, deadline, time debt or order constraint. Trace transitions that exceed their wave limit, with detailed traces enabled explicitly.

### 4.4. Performance validation and delivery

- [x] Lower a root scene loop once and keep the values that change between instances in columns. Expand it when the shape varies or a value needs the general evaluator or per-instance resource checks.
- [x] Draw unobserved scene loops from one template and one pose per root. Cull instances, select tessellation by projected size and upload static data once.
- [x] Retain interactive branches and their ancestors in mixed scene loops. Share immutable mesh groups across placement sets and selected repeated initial subtrees. Pack large leaf arrays in the target image.
- [x] Select moving placements, compact local poses and spatial indexes automatically during native compilation.
  - Direct unobserved mesh children can share a retained anchor and an interned template. Intermediate transforms stay in the hierarchy. User structural commands conservatively disable moving extraction.
  - Cameras and shadow passes share one GPU buffer of anchor poses. Each frame uploads the range from the first through the last changed anchor. Visibility lists stay on the GPU while their order and length match. Shadow maps test old and new caster bounds and layers together for ordinary meshes and anchors. The first view clears its window in the rendering pass.
  - Fixed hierarchies pack immutable local fields when the estimated saving covers the offsets. Writable poses and world poses remain full records. Translation composition uses an exact identity check. Homogeneous loop specialization remains open.
  - Irregular placements use a 12-bin surface-area split with threaded nodes and source ordinals. Ordinary meshes and moving placements use ordered blocks with sparse refitting. Full mesh publication discards the packed-row index. Ordinary static meshes do not yet have a separate precomputed tree.
  - A local comparison against `d4feb75` on a Core Ultra 9 185H with GCC 16.2.1 used seven alternating fresh native builds at `-O3` and three timed processes of 1,000 virtual ticks after warm-up. For 150 moving roots with 120 fixed cubes and one moving child with four cubes each, median process time fell from 575 ms (574–581) to 19.6 ms (19.4–22.4). The executable shrank from 3,166,464 to 155,800 bytes. Build medians rose from 791 to 956 ms (779–823 and 927–967 ms), and median peak build RSS rose from 89,992 to 95,300 KiB. Virtual ticks exclude rendering and visibility.
  - On Intel Arc (Mesa 26.3.2), eight offscreen RGBA frames matched byte for byte across two 512 × 384 views with directional shadows, zero scale and mirrored recovery. A moving vehicle with 120 chassis cubes and five four-cube children used six placements. Six runs per build in balanced order measured 1,000 frames each after 64 warm-up frames. Median frame time across run medians fell from 0.887 ms at `d4feb75` to 0.796 ms, and the median of run p95 values fell from 1.636 to 1.482 ms. The timer includes CPU submission and a GPU idle wait per frame. In a 64-frame capture across both cameras, 11 of 25,165,824 pixels differed from the reference (at most one pixel per image). A separate 64-frame sample after warm-up averaged one buffer upload of 288 bytes per frame instead of seven totaling 10,146 bytes.
- [ ] Validate placement selection across camera paths, shadow passes and multiple views with GPU timings and frame captures. Measure build time separately from storage savings.
- [x] Reuse unchanged executables before semantic analysis in `recs run`. On edits, reuse matching compiled code, engine and large table objects.
- [x] Compile shared light and bloom data for unobserved scene loops, and omit render passes and SPIR-V variants by program effects.
- [x] Bound local lights per view and tile. Reuse cascaded sun and spot shadow maps until their projections or casters change. Composite depth-tested bloom independently per view.
- [x] Validate the lighting budgets on the 1080p example and the 100 × 100 Pine Hollow scene. Compare p95 CPU and GPU times with matched baselines.
- [x] Lower fixed-shape observed scene loops to regular ECS columns. Compute handles, local references and parent links per copy.
- [x] Validate particle emitter parameters and check world-space extraction with opaque scene geometry.
- [ ] Compare engine publication, extraction and upload costs against matched direct C/SDL scenes with one and two windows. Record compiler time, binary size, CPU and GPU costs, and confirm omission of unused SDL and input services.

- [ ] Measure parsing, analysis, ECS transformations, IR emission, LLVM optimization and object generation and linking separately.
- [ ] Measure tick time, throughput, latency, memory, allocations and binary size on identical workloads.
- [ ] Cover dense scans, point accesses, relations, structural mutations, colliding events and mixed worlds, at several sizes up to millions of entities.
- [ ] Separate cold table and transition creation from steady scans, point writes, replacement, insertion, removal and cleanup. Vary live entities, touched columns and unused declarations independently. Check that unused declarations add no execution work. Record time and allocations per operation, cycles, branch misses and cache misses where available. Report the impact on compilation time and executable size.
- [ ] Compare each optimization on and off, then single and multithreaded, with the same program, state and hardware settings.
- [ ] Benchmark representative workloads against mature ECS implementations to identify remaining overhead. Match observable behavior and inputs, and document differences in safety checks, layout and scheduling before claiming a gain.
- [ ] Always compare results with the reference execution. Publish the gains, regressions and limits actually observed.
- [ ] Measure a mostly stable presentation, bursts of changes, dynamic selections, query aggregates and state changes: recomputations, wakeups, allocations, subscription memory and latency until the output is up to date.
- [ ] For 1,000, 100,000 and 1,000,000 rows, measure the cost per row and per subscription: memory, allocations, invalidations, recomputations and p50/p95/p99 latency. Compare a stable world, 1% and 100% changed rows, target and branch changes, and several subscribers. Check that a derivation without subscribers does not recompute on every publication.
- [ ] Measure a `changed Position` query after its first pass, with 0, 1, 1% and 100% of a million positions changed. Count rows examined and produced, allocations, write cost and latency. Check that a single change does not scan stable rows.
- [ ] Measure derivations with a write to one row, then with a shared fixed global source. Check the recomputation count while active and paused, including a value that changes and reverts between two slots.
- [ ] Measure active entries, capacity and tracking memory over a long session with destroyed entities and reused indexes. Include a consumer suspended during repeated writes to the same row, and compare fine-grained tracking with a correct conservative strategy.
- [ ] Measure frame timing overhead, catch-up debt and deadline scheduling cost. Report simulation accuracy and host scheduling latency.
- [ ] Add CI for conformance, diagnostics, the C backend, native tests and supported memory checks.
- [ ] Ship the CLI, help, standalone examples, install instructions, compatible versions and a from-scratch build procedure.
- [ ] Keep a matrix linking each RFC guarantee to its implementation, its tests and, for optimizations, its measurements.

### Exit criteria

- [ ] All promised features and optimization families are implemented, with a correct fallback when their preconditions do not hold.
- [ ] The conformance suite passes sequentially and in parallel, with and without optimizations. It uses the same injected clocks and checks state, reactive and time traces against the guaranteed orders.
- [ ] Controlled examples demonstrate specialization, storage selection, fusion, SIMD, reductions and concurrent execution.
- [ ] Performance is documented from reproducible measurements. No universal speedup is promised.
- [ ] A user can install the toolchain, compile the examples and diagnose errors without changing the compiler.

## Final definition of done

The four phases are complete when the conformance matrix covers every RFC feature, valid programs become correct native executables, invalid programs produce defined diagnostics, and optimizations preserve the language contract.
