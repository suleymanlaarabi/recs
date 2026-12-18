# Conformance

This file lists the conformance contracts of the compiler and how to verify them. The [roadmap](roadmap.md) tracks implementation status. The [grammar and syntax matrix](syntax.md) covers the parser.

## Running the checks

- `cargo test` runs the frontend, oracle and native suites.
- `cargo test --release` runs the same cases with release settings.
- The [clean acceptance procedure](#clean-acceptance-procedure) runs the full suite in the pinned GCC toolchain.

The syntax and semantic suites check every RFC fragment with the declarations it needs. The semantic suite also checks the cyclic order and impossible query examples, with their primary spans and notes, and the [Port Soleil scene](../scenes/port-soleil/main.ecs).

## Frontend contracts

Test names identify executable assertions in the linked suite. The native case column refers to the [native acceptance scenarios](#native-acceptance-scenarios).

| RFC contract | Frontend acceptance, rejection and handoff | Native case |
| --- | --- | --- |
| [Expressions and control flow](rfc.md#bodies-and-control-flow) | `preserves_precedence_associativity_and_contiguous_nested_lists`, `interpolations_share_the_original_source_and_decode_only_on_request`, `rejects_invalid_shapes_at_their_tokens` and `recovers_across_lists_blocks_and_declarations_and_bounds_nesting`. `generated_interpolations_and_repeated_errors_keep_source_ranges` checks byte spans, CRLF rendering and the error limit. `verified_handoff_keeps_publication_order_and_failed_arguments` checks the write and its successor. [Syntax](../tests/syntax.rs) · [Integration](../tests/frontend.rs) | N01 |
| [Numeric, string and duration types](rfc.md#types-and-expressions) | `checked_integer_boundaries_and_numeric_conversions` checks both limits of all eight integer types, signed division overflow, conversion and canonical text. `keeps_expression_and_derived_float_equality_distinct` checks signed zeros and precise seconds conversion. `prepares_dependency_order_defaults_and_symbolic_targets` checks a short-circuited fault and exact nanosecond literals. Checked operations keep the typed `RuntimeCheck` flag. [Integration](../tests/frontend.rs) · [Semantics](../tests/semantic.rs) | N02 |
| [Scopes and functions](rfc.md#functions) | `scope_and_initializer_errors_preserve_witnesses` checks shadowing, mutually recursive annotated signatures, unit, arity and escaping references. `infers_forward_projection_fields_and_contextual_returns` checks forward inference. `return_paths_use_prepared_immutable_conditions` checks return-path reachability. `rejects_semantic_errors_at_the_relevant_source` checks duplicates, missing return, unannotated recursion and passing an alias by value. [Integration](../tests/frontend.rs) · [Semantics](../tests/semantic.rs) | N03 |
| [Loans](rfc.md#borrow-duration) | `loans_follow_paths_and_argument_evaluation_order` checks disjoint fields, branch-sensitive last use, conflicting arguments and a whole-value conflict. `optional_rows_end_loans_on_control_flow_exits` checks live aliases across the iterator, including release on `continue` and `break`. `dynamic_loan_check_is_conditioned_on_the_second_binding` checks the conditional check site. [Analysis](../tests/analysis.rs) · [Integration](../tests/frontend.rs) | N03 |
| [Constants](rfc.md#constants-and-global-state), [entities](rfc.md#entities) and [prefabs](rfc.md#prefabs) | `prepares_dependency_order_defaults_and_symbolic_targets` checks forward values, defaults, override data and symbolic targets. `scope_and_initializer_errors_preserve_witnesses` checks default cycles and the `Startup` help. `rejects_semantic_errors_at_the_relevant_source` checks invalid arithmetic and missing fields. [Semantics](../tests/semantic.rs) · [Integration](../tests/frontend.rs) | N04 |
| [Queries](rfc.md#queries) and [relations](rfc.md#relations-with-data) | `prepares_dependency_order_defaults_and_symbolic_targets` checks a static pair target. `rejects_semantic_errors_at_the_relevant_source` checks an impossible query, a multiple-row projection, unchecked optional access and an initial cycle. `scope_and_initializer_errors_preserve_witnesses` checks duplicate bindings and initial exclusivity. [Semantics](../tests/semantic.rs) · [Integration](../tests/frontend.rs) | N05 |
| [Handles and publication](rfc.md#structural-changes) | `verified_handoff_keeps_publication_order_and_failed_arguments` checks reserve, add, the publication boundary and immediate read after a compound write. `arithmetic_check_uses_reaching_values_and_keeps_calls_observable` checks which writes keep their fault checks. [Integration](../tests/frontend.rs) · [Analysis](../tests/analysis.rs) | N05, N06 |
| [Events](rfc.md#events) | `verified_handoff_keeps_publication_order_and_failed_arguments` checks recipient routing, the event batch boundary and checked arguments of an emission without recipients. `lowers_the_rfc_examples_and_example_program` checks cross-phase delivery declarations. [Integration](../tests/frontend.rs) · [Semantics](../tests/semantic.rs) | N07, N08 |
| [State machines and hooks](rfc.md#a-transition-from-a-hook) | `transition_waves_coalesce_noops_and_check_initial_hooks` and `transition_conflicts_follow_known_cascades_from_initial_hooks` check definite requests, initial hook rank and the per-publication limit. [Analysis](../tests/analysis.rs) | N09 |
| [Change windows](rfc.md#change-detection) | `call_effects_preserve_consumer_requirements_and_witnesses` checks a changed query through calls, the consumer/query pair, and the transitive prohibition in derivations. [Analysis](../tests/analysis.rs) | N10 |
| [Derivations and reactions](rfc.md#automatic-reactivity) | `cycle_checks_distinguish_membership_from_conditional_reads` checks known cycles and dynamic dependencies. `call_effects_preserve_consumer_requirements_and_witnesses` checks purity. `per_entity_system_binds_loans_before_its_guard_and_body` checks row scope. `schedule_contracts_groups_and_respects_transitive_orders` checks explicit order. [Analysis](../tests/analysis.rs) | N11, N12 |
| [Phases and time](rfc.md#time-management) | `parses_numeric_units_and_the_full_scheduling_clause_sequence`, `schedule_contracts_groups_and_respects_transitive_orders`, `adjacent_slots_constrain_unrelated_phases` and `call_effects_preserve_consumer_requirements_and_witnesses` check clauses, cadence contraction, illegal nesting, cycle witnesses and transitive `time.elapsed` requirements. [Syntax](../tests/syntax.rs) · [Analysis](../tests/analysis.rs) | N13, N14 |
| [Host loop and stop](rfc.md#execution-and-stop) | `lowers_the_rfc_examples_and_example_program` includes `Quit`. `verified_handoff_keeps_publication_order_and_failed_arguments` includes a conditional stop in a handler. [Semantics](../tests/semantic.rs) · [Integration](../tests/frontend.rs) | N15 |
| [Optimization guarantees](rfc.md#guarantees) | `arithmetic_guard_proof_stops_after_a_write` and `arithmetic_check_uses_reaching_values_and_keeps_calls_observable` check proof invalidation. `shared_accesses_do_not_add_order_edges` checks that shared data adds no schedule constraint. [Analysis](../tests/analysis.rs) | N16 |
| [Compilation contract](rfc.md#compilation) | `verifier_rejects_mutated_calls_source_and_facts` checks API provenance, verifier errors and typed call shape. `check_keeps_results_and_diagnostics_on_their_own_streams` checks AST and HIR output, exit status, argument errors, unreadable input and invalid UTF-8. [Integration](../tests/frontend.rs) · [CLI](../tests/cli.rs) | N16 |

### Frontend handoff

- `parse` returns an AST that borrows its input. `analyze(&Source, &Ast)` and `lower(&Source)` return owned, verified HIR. Invalid input produces diagnostics. An internal invariant failure produces `I001`.
- `Hir::verify` checks spans, operation signatures, query bindings, scopes, control flow, access paths, loan sites, effects and schedule references. It can run again on a modified HIR.
- Return checking uses the same reachable branches as effect analysis. A zero cadence period has its own source-located error.
- Separate direct accesses keep their presence checks, even inside a successful `if let` on the same entity and component.
- `recs check <file> --emit=hir` prints a stable inspection view. Backend passes use the typed tables, not this text.

## Native acceptance scenarios

Each scenario runs independently. Snapshots use stable entity IDs. Timing tests use virtual time.

| Case | Input and expected result | Roadmap milestone |
| --- | --- | --- |
| N01 · Evaluation and control flow | Log functions in the target, operands and arguments of an expression. The target is evaluated once before the right-hand side. Arguments run left to right. A skipped branch logs nothing. `break`, `continue` and `return` with queued commands publish at the caller's boundary. | [Code generation](roadmap.md#21-c-code-generation-and-native-toolchain), [ordering and safety](roadmap.md#32-scheduling-and-access-safety) |
| N02 · Checked operations | Runtime parameters supply boundary values. Signed minimum divided by −1, division by zero, overflow and casts of NaN or infinity to an integer fail at their operation. A finite cast truncates toward zero. `-0.0 == 0.0`, while derived values compare by bits. Equal strings built by different interpolations compare equal. | [Code generation](roadmap.md#21-c-code-generation-and-native-toolchain), [derived values](roadmap.md#35-derivations-and-reactivity-for-presentation) |
| N03 · Aliases | Two links share a target and request overlapping writes. When the second target exists, the dynamic loan conflict is reported at its borrowing site. With one target absent, the absence path runs without the check. A copy stays unchanged when the original mutates. Disjoint field reborrows and reuse after last use are accepted. | [Ordering and safety](roadmap.md#32-scheduling-and-access-safety), [full conformance](roadmap.md#37-full-conformance) |
| N04 · Initial world | Two prefab instances and a pair pointing forward to the second. At zero ticks, the initial hook and `Startup` see the complete world. Mutating one instance leaves the other unchanged. An invalid initial graph prevents hooks from running. | [Minimal ECS runtime](roadmap.md#22-minimal-ecs-runtime), [full conformance](roadmap.md#37-full-conformance) |
| N05 · Pair commands | A reserved handle is used in queued commands. A query in the body still sees the old composition. At publication: add or replace a pair, remove it twice, replace an exclusive target. Acyclicity is checked against preceding commands. Adding to a despawned target is a liveness error. Despawning a source removes its incoming and outgoing pairs. | [Structure and relations](roadmap.md#31-structural-mutations-and-relations) |
| N06 · Handles and faults | Despawn twice, remove an absent component, reuse a free index with a new generation. The old handle never addresses the new entity. Generation exhaustion retires the slot. A fault keeps previously applied effects visible. An unused event emission has an empty publication, but its checked argument can still fail. | [Structure and relations](roadmap.md#31-structural-mutations-and-relations), [ordering and safety](roadmap.md#32-scheduling-and-access-safety) |
| N07 · Batch order | Two ten-point hits on 100 health leave 80. A removal queued by the first hit is not visible to the second until the batch publishes. Separate batches publish in between. Two recipients and 65,537 hits count each occurrence once per recipient. A handler's self-emission is seen at its next capture. | [Events and changes](roadmap.md#33-events-and-changes) |
| N08 · Event delivery | Send to a later phase, after a handler's slot, into a periodic phase with no due step, and across a state change after acceptance. The slot consumes on its next compatible passage, in acceptance and publication order. Pending batches are released at the end of `Shutdown`. | [Events and changes](roadmap.md#33-events-and-changes), [full conformance](roadmap.md#37-full-conformance) |
| N09 · Transition waves | Requesting the active variant, a repeated destination and conflicting destinations give zero, one and zero exit waves; the conflict aborts. With two machines, all exits see old state and all entries see new state. An entry hook can enqueue another transition. With a limit of two, the third wave stops before its exits. | [States and transitions](roadmap.md#34-states-and-transitions), [full conformance](roadmap.md#37-full-conformance) |
| N10 · Change windows | Two consumers traverse one changed query twice per invocation through a shared helper. Both traversals see the frozen window and immediate writes. Only reached scans acknowledge the frozen bound. Current writes and remove/re-add are visible to the next eligible invocation. | [Events and changes](roadmap.md#33-events-and-changes) |
| N11 · Derived values | Changing a presence, branch, pair target or projected field matches full recomputation. After a write, the original alias and a shared reborrow read the new projection. A prior `copy` keeps its value. A result restored before publishing sends no notification. | [Full conformance](roadmap.md#37-full-conformance) |
| N12 · Reactivation | A row leaves and rejoins; a system is suspended and resumed with pending invalidation. One invocation runs for the joined row and one for coalesced changes. A reader before its producer sees the last publication; a reader after it sees the new value. | [Full conformance](roadmap.md#37-full-conformance) |
| N13 · Deadlines | One 32 ms virtual frame with 10 ms and 16 ms cadences gives the trace 10, 16, 20, 30, 32 ms. Shared deadlines use the compiled rank. Each step exposes its deadline through `time.elapsed`. All work in the frame reads `time.delta` = 32 ms. A catch-up limit leaves deadlines pending. | [Time](roadmap.md#36-clocks-and-periodic-systems), [full conformance](roadmap.md#37-full-conformance) |
| N14 · Cadence activation | A 16 ms job paused and reactivated at 32 ms has its next deadline at 48 ms, also from a late step. Resumed work reads the current frame delta. A return to the original state within one publication uses the final state. | [Full conformance](roadmap.md#37-full-conformance) |
| N15 · Host lifecycle | Zero ticks run initial hooks, `Startup` and `Shutdown`. Default and configured tick periods, a monotonic clock, first and last frame deltas, and a zero delta without frames are checked. Several stop or signal requests finish the current tick and run `Shutdown` once. A fatal fault bypasses `Shutdown`. | [Minimal ECS runtime](roadmap.md#22-minimal-ecs-runtime), [full conformance](roadmap.md#37-full-conformance) |
| N16 · Optimized schedules | Ordinary and optimized binaries run on identical worlds. Event traces match exactly within each batch. Unordered queries match a permitted permutation. A transformation is allowed only when effects, faults and order match. | [Optimization phase](roadmap.md#phase-4--optimize-parallelize-and-ship-the-complete-compiler) |

## Native evidence

All native fixtures run at `-O0` and `-O3` and compare with the [logical world oracle](../src/native/oracle.rs) or the reference executor. Faults assert the exit status, diagnostic code and source location.

### Scalar evaluation and checked operations

- N01, N02: [differential tests](../src/native/tests.rs) cover evaluation order, short-circuiting, recursion, record copies, checked arithmetic, conversions, signed zeros and UTF-8 strings with embedded zero bytes.
- Output calls compare exact bytes with the oracle. The output service is omitted when no call is reachable.
- The low-level verifier rejects malformed guards, types, cleanup and CFG edges. C emission works with an empty `PATH`. [CLI tests](../tests/native_cli.rs) cover executables, objects and GCC errors.

### Static world

- N03, N04, N06: scans with `continue`, `break` and `return` hold owned strings. Dynamic conflicts report `N105` at the second binding. Prefab instances get independent values. Invalid handles (wrong table, generation, index, zero) take the absence path.
- [Scene tests](../src/native/tests.rs): `constant_scene_bounds_build_independent_rows` and `scene_constructors_bind_parameters_and_children_per_instance` check constant scene bounds and prefab parameters.
- Constant call folding keeps a runtime call and its fault location when evaluation fails, such as division by zero.

### Sequential host

[Host tests](../src/native/tests/host.rs) compare full traces with the oracle under injected clocks.

- N09: hooks run in compiled order. Conflicts report the second request before any exit and bypass `Shutdown`.
- N11, N12: writes through forwarded references invalidate caches. Restored results do not notify. Pending work coalesces at the next compatible invocation.
- N13, N14: catch-up budgets keep debt. Reactivation sets the deadline from the frozen host clock. Deadline overflow reports the period's location.
- N15: signals at the start of a tick let the tick finish. Readiness handshakes check signals to the executable, wrapper and process group.

### Ordered commands and archetype migration

[Command fixtures](../src/native/tests/commands.rs) and the [route fixture](../src/native/tests/conformance.rs) compare by handle, without imposing a traversal order.

- N06: reserved handles are absent from reads and scans. Stale commands report `N106` and keep earlier effects. Pending owned payloads are released on fault.
- Publication order holds for add then replace, repeated removal, and remove then re-add.
- A scan that queues one mutation per entity binds its source tables. One source emits a direct migration. Several sources select the table once.
- Table growth covers new archetypes, the command queue, payload arena, slots, columns and transition cache, with first, middle and last row compaction.
- A program with known layouts omits the runtime transition resolver. After first use, steady migration ticks do not allocate.

### Relations and scheduling

[Relation fixtures](../src/native/tests/relations.rs) compare order-independent results. [Frontend fixtures](../tests/analysis.rs) check scheduling and diagnostic spans.

- N03: overlapping whole-pair loans report `N105` with the first loan and call sites.
- N04: an invalid initial graph reports `E316` before an executable is produced.
- N05: fixed, wildcard, optional and excluded pair selectors work after table creation. A failed cycle check reports `N108` and keeps the previous edge.
- N06: despawning an endpoint compacts storage and repairs all indexes. A failed add reports `N106` with the relation declaration as a related span.
- Unordered writers may produce either serial result. With `before` or `after`, the result is exact. `unordered_event_producers_both_apply_damage_at_the_shared_deadline` checks producers at a shared deadline. [CLI fixture](../tests/native_cli.rs)

### Events, states, changes and cadences

[Host tests](../src/native/tests/host.rs) · [CLI tests](../tests/native_cli.rs)

- Exits see old states and entries see new states. Two handlers receive the same batch at their own slots. A 65,537-event batch keeps payload order.
- Changed queries keep a cursor per consumer. Versions survive migration, pair retargeting, despawn compaction and generation reuse.
- Cadences cover tied deadlines, debt across ticks, suspended cadences and fixed-step row systems. The CLI checks the lag warning.
- Sparse ready scheduling with more than 512 ranked slots defers work whose slot has passed to the next tick.

### Subscriptions and feedback

[Host tests](../src/native/tests/host.rs)

- Projections handle target replacement, leaving a branch and dropped dependencies. Losing membership retires the owned string and its read log. R015 reports a target change that closes a dependency cycle.
- Feedback checks report R013 at its source and keep the preceding effects. They cover point writes, optional presence, aggregate scans, nested filters, deferred commands, state hooks, event batches and event guards.
- Fixed row writes advance the versions of the affected projection fields. Clean reads compare versions and skip lookup, formatting and allocation.

### ECS optimizations

[Optimization fixtures](../src/native/tests/optimizations.rs) and [projection checks](../src/native/tests/host.rs) compare outputs and diagnostics.

- Lowering starts from scheduled work and hooks. An event cycle without a producer emits no handler or queue. An emission without a consumer still evaluates its payload.
- Static scans can split scalar fields into columns. Adjacent scans with infallible row-local effects can share a loop. Both are bounded to limit code size.
- An absent removal or duplicate tag addition can be omitted when liveness and composition are invariant. Stale receivers keep their deferred diagnostic.
- Cardinality aggregates use counts maintained at publication. Overflow keeps the location of the repeated increment.

### Scene loops and rendering

[Native scene tests](../src/native/tests.rs) · [Frontend tests](../tests/frontend.rs) · [Scene CLI tests](../tests/native_cli.rs)

- `frozen_scene_loops_render_the_same_world_as_expanded_ones` compares mesh, layers, position and radius against expansion.
- `scene_loops_expand_when_instances_need_their_own_entities` checks the fallback when a query observes the instances.
- `billion_root_scenes_cull_only_local_poses` builds lines, surfaces and volumes with up to one billion roots. Build cost and memory do not depend on the logical root count.
- `engine_lighting_specializes_compact_scenes_and_accepts_published_changes` checks light and bloom data for compact scenes. The Port Soleil tests (`harbor_loads_remain_on_their_pads_during_empty_slews`, `city_traffic_keeps_clearance_and_rolls_about_the_axle`, `traffic_lights_keep_opposite_directions_safe_during_catch_up`) run the scene modules.

## Clean acceptance procedure

The [clean acceptance script](../tests/support/native-acceptance.sh) runs from an empty Cargo target directory:

- a GCC smoke test and the release test suite;
- C emission with an empty `PATH`;
- [`native-host.ecs`](../examples/native-host.ecs) through `build`, `run`, a linked object and standalone C with the reference flags. All four paths must print identical output for zero and five virtual ticks at `-O0` and `-O3`;
- relation, migration, ownership and loan fixtures under GCC address, undefined-behavior and float-cast-overflow sanitizers.

```sh
docker build --platform linux/amd64 -t recs-native-toolchain \
    -f tests/support/native-toolchain.Dockerfile tests/support
docker run --rm --platform linux/amd64 --network none \
    --mount "type=bind,src=$PWD,dst=/recs,readonly" -w /recs \
    recs-native-toolchain bash tests/support/native-acceptance.sh
```

The [Dockerfile](../tests/support/native-toolchain.Dockerfile) pins GCC 16.2.1, GNU ld 2.47, glibc 2.44 and Rust 1.100.0. The [native CI job](../.github/workflows/native.yml) runs the same commands.
