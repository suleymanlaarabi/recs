# Frontend conformance

Run `cargo test` to check the frontend and `cargo test --release` to run the same cases with release settings. The syntax and semantic suites check every RFC fragment with the declarations needed by that fragment. The semantic suite checks the cyclic order and impossible query examples independently, including their primary spans and notes. It also checks the repository's `main.ecs`. [Grammar and syntax matrix](SYNTAX.md)

## Frontend evidence

Test names identify executable assertions in the linked suite. Native cases use a fixed input world or a virtual clock. Their identifiers refer to the acceptance scenarios below.

| RFC contract | Frontend acceptance, rejection and handoff | Native case |
| --- | --- | --- |
| [Expressions and control flow](rfc.md#corps-et-contrôle-du-flot) | `preserves_precedence_associativity_and_contiguous_nested_lists`, `interpolations_share_the_original_source_and_decode_only_on_request`, `rejects_invalid_shapes_at_their_tokens` and `recovers_across_lists_blocks_and_declarations_and_bounds_nesting`. `generated_interpolations_and_repeated_errors_keep_source_ranges` checks byte spans, CRLF rendering and the error limit. `verified_handoff_keeps_publication_order_and_failed_arguments` checks the write and its successor. [Syntax](tests/syntax.rs) · [Integration](tests/frontend.rs) | N01 |
| [Numeric, string and duration types](rfc.md#types-et-expressions) | `checked_integer_boundaries_and_numeric_conversions` checks both limits of all eight integer types, signed division overflow, conversion and canonical text. `keeps_expression_and_derived_float_equality_distinct` checks signed zeros and precise seconds conversion. `prepares_dependency_order_defaults_and_symbolic_targets` checks a short-circuited fault and exact nanosecond literals. Checked operations retain the typed `RuntimeCheck` flag. [Integration](tests/frontend.rs) · [Semantics](tests/semantic.rs) | N02 |
| [Scopes and functions](rfc.md#fonctions) | `scope_and_initializer_errors_preserve_witnesses` checks shadowing, mutually recursive annotated signatures, unit, arity and escaping references. `infers_forward_projection_fields_and_contextual_returns` checks forward inference. `return_paths_use_prepared_immutable_conditions` checks return-path reachability. `rejects_semantic_errors_at_the_relevant_source` checks duplicates, missing return, unannotated recursion and attempting to pass an alias by value. [Integration](tests/frontend.rs) · [Semantics](tests/semantic.rs) | N03 |
| [Loans](rfc.md#durée-des-emprunts) | `loans_follow_paths_and_argument_evaluation_order` checks disjoint fields, branch-sensitive last use, conflicting arguments and a whole-value conflict. `optional_rows_end_loans_on_control_flow_exits` checks live aliases across the iterator, including release on `continue` and `break`. `dynamic_loan_check_is_conditioned_on_the_second_binding` checks the conditional check site. [Analysis](tests/phase3.rs) · [Integration](tests/frontend.rs) | N03 |
| [Constants](rfc.md#constantes-et-état-global), [entities](rfc.md#entités) and [prefabs](rfc.md#prefabs) | `prepares_dependency_order_defaults_and_symbolic_targets` checks forward values, defaults, override data and symbolic targets. `scope_and_initializer_errors_preserve_witnesses` checks default cycles and the `Startup` help. `rejects_semantic_errors_at_the_relevant_source` checks invalid arithmetic and missing fields. The HIR preserves nominal prepared constants and composition templates. [Semantics](tests/semantic.rs) · [Integration](tests/frontend.rs) | N04 |
| [Queries](rfc.md#requêtes) and [relations](rfc.md#relations-avec-données) | `prepares_dependency_order_defaults_and_symbolic_targets` checks a static pair target. `rejects_semantic_errors_at_the_relevant_source` checks an impossible query, a multiple-row projection, unchecked optional access and an initial cycle. `scope_and_initializer_errors_preserve_witnesses` checks duplicate bindings and initial exclusivity. Query terms, bindings and pair selectors retain the source, data and target independently. [Semantics](tests/semantic.rs) · [Integration](tests/frontend.rs) | N05 |
| [Handles and publication](rfc.md#modifications-structurelles) | `verified_handoff_keeps_publication_order_and_failed_arguments` checks reserve, add, the publication boundary and immediate read after a compound write. `arithmetic_check_uses_reaching_values_and_keeps_calls_observable` checks which writes retain their fault checks. `Operation::Spawn`, `Add`, `Remove` and `Flow::Despawn` retain command operands. [Integration](tests/frontend.rs) · [Analysis](tests/phase3.rs) | N05, N06 |
| [Events](rfc.md#événements) | `verified_handoff_keeps_publication_order_and_failed_arguments` checks recipient routing, the event batch boundary and checked arguments of an emission without recipients. `lowers_the_rfc_examples_and_example_program` checks cross-phase delivery declarations against the parser and scheduler. [Integration](tests/frontend.rs) · [Semantics](tests/semantic.rs) | N07, N08 |
| [State machines and hooks](rfc.md#une-transition-depuis-un-hook) | `transition_waves_coalesce_noops_and_check_initial_hooks` and `transition_conflicts_follow_known_cascades_from_initial_hooks` check definite requests, initial hook rank and the retained per-publication limit. The HIR records state consumers, hook routes and transition destinations. [Analysis](tests/phase3.rs) | N09 |
| [Change windows](rfc.md#détection-des-changements) | `call_effects_preserve_consumer_requirements_and_witnesses` checks a changed query through calls, the consumer/query pair, and the transitive prohibition in derivations. `Flow::QueryStart` is the acknowledgement site for reached scans. [Analysis](tests/phase3.rs) | N10 |
| [Derivations and reactions](rfc.md#réactivité-automatique) | `cycle_checks_distinguish_membership_from_conditional_reads` checks known cycles and dynamic dependencies. `call_effects_preserve_consumer_requirements_and_witnesses` checks purity. `per_entity_system_binds_loans_before_its_guard_and_body` checks row scope. `schedule_contracts_groups_and_respects_transitive_orders` checks explicit order. [Analysis](tests/phase3.rs) | N11, N12 |
| [Phases and time](rfc.md#gestion-du-temps) | `parses_numeric_units_and_the_full_scheduling_clause_sequence`, `schedule_contracts_groups_and_respects_transitive_orders`, `adjacent_slots_constrain_unrelated_phases` and `call_effects_preserve_consumer_requirements_and_witnesses` check clauses, cadence contraction, illegal nesting, cycle witnesses and transitive `time.elapsed` requirements. Ordinary systems can read `time.delta` through functions. Cadences use the simulation timeline and reject the obsolete clock clause at its source location. [Syntax](tests/syntax.rs) · [Analysis](tests/phase3.rs) | N13, N14 |
| [Host loop and stop](rfc.md#exécution-et-arrêt) | `lowers_the_rfc_examples_and_example_program` includes `Quit`. The HIR carries `Flow::Stop`, its transitive effect, lifecycle phase order and host defaults. `verified_handoff_keeps_publication_order_and_failed_arguments` includes a conditional stop in a handler. [Semantics](tests/semantic.rs) · [Integration](tests/frontend.rs) | N15 |
| [Optimization guarantees](rfc.md#garanties) | `arithmetic_guard_proof_stops_after_a_write` and `arithmetic_check_uses_reaching_values_and_keeps_calls_observable` check proof invalidation. `shared_accesses_do_not_add_order_edges` checks that shared data adds no schedule constraint. [Analysis](tests/phase3.rs) | N16 |
| [Compilation contract](rfc.md#compilation) | `verifier_rejects_mutated_calls_source_and_facts` checks API provenance, verifier errors and typed call shape. `check_keeps_results_and_diagnostics_on_their_own_streams` checks syntax-only AST output, verified HIR output, exit status, argument errors, unreadable input and invalid UTF-8. [Integration](tests/frontend.rs) · [CLI](tests/cli.rs) | N16 |

`lower(&Source)` returns owned HIR after semantic analysis and verification. `parse` returns an AST that borrows its input text. `analyze(&Source, &Ast)` accepts the same file ID and bytes, including an equivalent source buffer. Invalid input produces diagnostics and an internal invariant failure produces `I001`. `Hir::verify` can be called again before lowering a modified HIR. IDs index one compilation's tables.

The verifier checks spans, range bounds, operation signatures, prepared records, query bindings, scopes, control flow, access paths, loan sites, effects and schedule references. It walks table rows and their stored relations, using indexed scratch for ownership, membership and ancestry. It checks the structure of existing proofs and obligations. The frontend's defining analyses establish their semantic validity.

Return checking uses the same reachable branches as effect analysis and verification. The tests cover a prepared immutable condition, a loop with no reachable exit, and missing returns after a mutable condition or a loop with `break`. A zero cadence period has its own source-located assertion. [Return tests](tests/semantic.rs) · [Cadence tests](tests/phase3.rs)

Presence is represented by successful `if let` bindings and query bindings. Separate direct accesses retain presence checks, including a second access to the same static entity and component inside a successful `if let`.

`recs check <file> --emit=hir` writes a stable diagnostic view in table order. The dump includes source spans, call groups, direct and transitive effects, observations, loans, phase slots, residual checks and execution defaults. The text format is an inspection aid. Backend passes use the typed tables and preserve the native handoff below.

The native output tests compare exact bytes with the oracle at `-O0` and `-O3`. They cover UTF-8, canonical scalar formatting, interpolation evaluation order, immediate visibility, fatal output failures and omission of the output service when calls are unreachable. [Native oracle](src/native/tests.rs) · [CLI](tests/native_cli.rs)

## Native acceptance scenarios

These scenarios specify expected execution for the native roadmap. Use stable entity IDs in snapshots and virtual time in timing tests. Each scenario can run independently.

| Case | Input and expected result | Native milestone |
| --- | --- | --- |
| N01 · Evaluation and control flow | Use functions that append distinct values to a log in the target, operands and arguments of an expression. Verify target evaluation occurs once before the right-hand side, arguments are left to right and a skipped branch contributes no log entry. Exercise `break`, `continue` and `return` with structural commands already queued. Their commands publish at the caller's boundary. | [Code generation](ROADMAP.md#21-c-code-generation-and-native-toolchain), [ordering and safety](ROADMAP.md#32-ordonnancement-et-sûreté-des-accès) |
| N02 · Checked operations | Supply boundary values through runtime parameters. A signed minimum divided by −1, integer division by zero, overflow and casts of NaN or infinity to an integer each fail at their operation. A finite cast truncates toward zero. Verify `-0.0 == 0.0` and compare their derived values by bits. Compare equal strings built by different interpolations. | [Code generation](ROADMAP.md#21-c-code-generation-and-native-toolchain), [derived values](ROADMAP.md#35-dérivations-et-réactivité-pour-la-présentation) |
| N03 · Aliases | Iterate two links with the same target and request overlapping writes. When the second target exists, report the dynamic loan conflict at its borrowing site. With one target absent, take the absence path without the check. Copy a component, mutate the original and compare the unchanged copy. Reborrow disjoint fields and reuse an alias after its last use on each branch. | [Ordering and safety](ROADMAP.md#32-ordonnancement-et-sûreté-des-accès), [full conformance](ROADMAP.md#37-conformité-complète) |
| N04 · Initial world | Start with two prefab instances and a pair pointing forward to the second. At zero ticks, the initial hook and `Startup` both see the complete world. Mutating one instance or its nested record leaves the other unchanged. An invalid initial graph prevents hooks from running. | [Minimal ECS runtime](ROADMAP.md#22-minimal-ecs-runtime), [full conformance](ROADMAP.md#37-conformité-complète) |
| N05 · Pair commands | Reserve a source and use that handle in queued commands. During the body a query still sees the old composition. At publication, add or replace a pair, remove it twice, then replace an exclusive target. Check acyclicity against the preceding commands before applying the next replacement. Despawn a target before an add and require a liveness error. Despawning a source removes incoming and outgoing pairs. | [Structure and relations](ROADMAP.md#31-mutations-structurelles-et-relations) |
| N06 · Handles and faults | Despawn twice, remove an absent component from a live entity, then reuse a free index with a new generation. The old handle never addresses the new entity. Force generation exhaustion and verify the slot is retired. A fault after an immediate write or after the first command in a publication leaves previously applied effects visible. A body that only emits an unused event has an empty publication, while a checked argument can still fail. | [Structure and relations](ROADMAP.md#31-mutations-structurelles-et-relations), [ordering and safety](ROADMAP.md#32-ordonnancement-et-sûreté-des-accès) |
| N07 · Batch order | Two ten-point hits against 100 health leave 80. Queue removal on the first hit and verify the second still sees the component until the batch publishes. Emit hits from two ordered producers and verify a publication between separate batches. Repeat with two recipients and 65,537 hits and count every accepted occurrence once per recipient. A handler that emits the same event sees that new batch at its next capture. | [Events and changes](ROADMAP.md#33-événements-et-changements) |
| N08 · Event delivery | Send before a later phase, after a handler's slot, into a periodic phase with no due step, and across a state change after acceptance. The later slot consumes on its next compatible passage, preserving acceptance and publication order. Pending batches are released at the end of `Shutdown`. | [Events and changes](ROADMAP.md#33-événements-et-changements), [full conformance](ROADMAP.md#37-conformité-complète) |
| N09 · Transition waves | Request the active variant, repeat one destination, then request conflicting destinations. Observe zero, one and zero exit waves respectively before the conflict aborts. Change two machines simultaneously and check that all exits see old state and all enters see new state. Let an entry hook enqueue another transition and verify visibility of published structure to the next hook. Set the limit to two, allow two waves and stop before the third wave's exits. In a successful run, two successive two-wave publications both succeed. | [States and transitions](ROADMAP.md#34-états-et-transitions), [full conformance](ROADMAP.md#37-conformité-complète) |
| N10 · Change windows | Have two consumers call the same helper and traverse one changed query twice per invocation. Both traversals see the frozen window and immediate value writes. Check reaching an empty scan, breaking a scan and skipping a scan. Only reached scans acknowledge that invocation's frozen bound. Current writes and remove/re-add become visible to the next eligible invocation or batch. | [Events and changes](ROADMAP.md#33-événements-et-changements) |
| N11 · Derived values | Change a presence, branch, pair target and one projected field. Compare the output against full recomputation. After a write, read the projection through the original alias and a shared reborrow. A prior `copy` retains its value. Restore the original result before publishing and verify that a dependent notified on result change receives no notification. | [Full conformance](ROADMAP.md#37-conformité-complète) |
| N12 · Reactivation | Leave and rejoin a row and suspend and resume a system with pending invalidation. Count one invocation for the joined row and one for coalesced pending changes. Place a reader before its producer and another reader after it. Check the first reader sees the last publication and the later reader sees the new value. | [Full conformance](ROADMAP.md#37-conformité-complète) |
| N13 · Deadlines | Run one 32 ms virtual frame from time zero with 10 ms and 16 ms cadences. The deadline trace is 10, 16, 20, 30, 32 ms followed by later work. At a shared deadline use the internal compiled rank. Each periodic step exposes its deadline through `time.elapsed`. All steps and ordinary systems in that frame read the same `time.delta` of 32 ms. A catch-up limit leaves unprocessed deadlines pending. | [Time](ROADMAP.md#36-horloges-et-systèmes-périodiques), [full conformance](ROADMAP.md#37-conformité-complète) |
| N14 · Cadence activation | Pause and reactivate a 16 ms job when the tick entry time is 32 ms. Its next deadline is 48 ms, including when reactivation occurs from a late step. Resumed work reads the delta of the frame that runs it. A return to the original state within one publication uses the final state for cadence updates. | [Full conformance](ROADMAP.md#37-conformité-complète) |
| N15 · Host lifecycle | At zero ticks run initial hooks, `Startup` and `Shutdown`. Verify default and configured tick periods, a monotonic host clock and one next host tick after a delay. Check the first frame delta from the end of `Startup`, the last delta in `Shutdown` and a zero delta without frames. Multiple stop or signal requests complete the current tick, publish its remaining effects and run `Shutdown` once. A fatal fault bypasses `Shutdown`. | [Minimal ECS runtime](ROADMAP.md#22-minimal-ecs-runtime), [full conformance](ROADMAP.md#37-conformité-complète) |
| N16 · Optimized schedules | Run ordinary and optimized binaries on identical worlds. Compare event traces exactly within each batch and compare unordered queries against permitted permutations. Exercise disjoint fields, dynamic aliases, checked integer reductions and loops with partially overlapping domains. Permit transformation only when effects, faults and order match the native contract. | [Optimization phase](ROADMAP.md#phase-4--optimiser-paralléliser-et-livrer-le-compilateur-complet) |

## Native scalar evidence

| Scope | Phase 1 evidence |
| --- | --- |
| N01 · Scalar control and evaluation | Startup is compared with an independent Rust interpreter at `-O0` and `-O3`. Argument and operand order, compound target reads, short-circuiting, recursion, nested record copies and cleanup at loop exits produce the expected observations. Structural publication belongs to later phases. [Differential tests](src/native/tests.rs) |
| N02 · Checked operations and strings | Runtime parameters cover signed division and remainder overflow, zero divisors, narrow overflow, truncating conversions, NaN and infinities. Exact seconds, signed-zero float operations and UTF-8 text with embedded zero bytes are compared with the Rust evaluator. Checks assert exit status, diagnostic code and location. [Differential tests](src/native/tests.rs) |
| Verified handoff and tooling | Malformed low-level guards, types, cleanup and CFG edges are rejected by verification. C emission works with an empty PATH. CLI tests cover executable and object artifacts, source aliases, unsupported code in unused bodies and controlled GCC errors. [Verifier tests](src/native/tests.rs) · [CLI tests](tests/native_cli.rs) |

## Native static-world evidence

| Scenario | Executed contract |
| --- | --- |
| N01 · Evaluation and control flow | Named and local scans exercise `continue`, `break`, and early `return` with owned strings in scope. An interpolation reads an owned string before a later argument mutates it through a reference. |
| N03 · Aliases | Successful optional bindings and query rows check dynamic conflicts at the second binding. Tests cover disjoint field reborrows, a read after a reference call, a copied record, and an independent reference passed through a callee. Alternative and recursive call paths preserve the access location and call context. |
| N04 · Initial world | Two prefab instances receive independent values. A prepared entity field refers forward to a later entity. A named query observes both instances and an optional component across two tables. The tag-only scan reaches a third table. Excluded, empty, and repeated scans exercise the compiled table matches. An absent literal access and an empty scan omit their unreachable dynamic location routes. |
| N06 · Handles and faults | Native harness inputs supply a valid entity without the component, a different table, a generation mismatch, an out-of-bounds index, and the zero handle. The regular route test exercises every row in an interleaved table and a single-table fallback with irregular interior slots. Absent bindings keep the success path inactive. Runtime alias failures assert exit code 1, `N105`, and the primary source position. |
| Verified handoff and admission | A corrupt static row fails low-level verification. Native support reports a changed term in an unused named query at its source location. |

The [native tests](src/native/tests.rs) compare execution with the [logical world oracle](src/native/oracle.rs) at `-O0` and `-O3`. The oracle stores values by entity declaration and component identity and evaluates reference conflicts with logical field paths. GCC AddressSanitizer and UndefinedBehaviorSanitizer also ran the owned-value fixture and the fatal alias fixture. The fatal fixture exited with `N105`.

## Native sequential host evidence

| Scenario | Executed contract |
| --- | --- |
| N09 · Transitions | The initial hooks run in their compiled order. Exit hooks see the old state and entry hooks see the new state. Requests for the current variant have no effect. Identical destinations coalesce. A conflict reports the second request's location before any exits, preserves prior writes, and bypasses shutdown. |
| N11 · Derived values | A write through a forwarded reference invalidates the cache. An intervening read sees the new result. Restoring the result before publication produces no new notification. The floating-point fixture distinguishes positive and negative zero by bits. The string fixture compares UTF-8 contents. |
| N12 · Reactions | A list combines notifications from a global and a derivation. A write of an equal value to the global still notifies. Work arriving after the compiled slot or while inactive remains pending. The next compatible invocation coalesces it with other pending work. |
| N13 and N14 · Deadlines | A catch-up budget of one preserves debt and runs adjacent and later phase work. A late step deactivates its cadence and drops old debt. Reactivation sets the deadline from the frozen host clock. Deadline overflow reports the period's source location. |
| N15 · Host lifecycle | Finite and injected clocks compare complete startup, tick and shutdown traces. Injected sleeps check their target even after an overrun. A signal at the start of an engaged tick allows all its work to complete. Readiness handshakes exercise signals to the executable, wrapper and terminal process group while the host sleeps. Both CLI entry points run the example. |
| N07 and N08 · Event guards | Changed queries acknowledge a rejected batch. Commands and transitions from guards publish after the already captured batches have been routed. Guard emissions form later batches. |
| N10 to N12 · Projected rows | Native and oracle runs check field reborrows, independent copies, published change windows, delayed matches, pending work across pauses, and relation rows with distinct targets. A write of an equal base relation field still notifies. |

The [host differential tests](src/native/tests/host.rs) check the same observations
against a logical Rust execution at `-O0` and `-O3`. The [CLI tests](tests/native_cli.rs)
check runtime argument parsing, exit status and temporary cleanup. Boundary snapshots
and injected time are enabled only by the C test harness.

```sh
cargo build --release
recs=target/release/recs
scratch=$(mktemp -d)
"$recs" build examples/native-host.ecs -o "$scratch/host"
"$scratch/host" --ticks 3 --tick-period 8ms
"$recs" run examples/native-host.ecs --ticks 3 --tick-period 8ms --max-catch-up 2
cargo test --release
```

## Phase 2 release acceptance

The [clean acceptance script](tests/support/native-acceptance.sh) runs the GCC
smoke test and release suite from an empty Cargo target directory. It emits C
with an empty `PATH`, compiles the example with `build` and `run`, links the
emitted object, and recompiles the standalone C with the reference flags. The
four execution paths produce identical output for zero and five virtual ticks
at `-O0` and `-O3`. The differential fixtures also run with GCC address,
undefined-behavior, and float-cast-overflow sanitizers.

```sh
docker build --platform linux/amd64 -t recs-native-toolchain \
    -f tests/support/native-toolchain.Dockerfile tests/support
docker run --rm --platform linux/amd64 --network none \
    --mount "type=bind,src=$PWD,dst=/recs,readonly" -w /recs \
    recs-native-toolchain bash tests/support/native-acceptance.sh
```

The image pins the repository snapshot for GCC 16.2.1, GNU ld 2.47, glibc
2.44, and Rust 1.100.0. The [native CI job](.github/workflows/native.yml)
uses the same command. The [performance acceptance results](PERFORMANCE.md#matched-direct-rust-acceptance)
cover the generated hot paths.

## Native ordered command acceptance

| Scenario | Acceptance evidence |
| --- | --- |
| N01 · Evaluation and control flow | The native binary and the Rust oracle agree at `-O0` and `-O3`. Prefab overrides evaluate once in source order. Calls, `return`, `break`, and `continue` leave queued work at the caller's publication. Initial and transition hooks publish structural work after each body. A false invocation guard can still issue commands. |
| N06 · Handles and faults | A reserved handle is absent from reads and scans. A spawn earlier in the stream makes its receiver available to a subsequent replacement. Repeated despawn and absent removal on a live entity succeed. Reissue increments the generation and a slot at its maximum generation is retired. A stale component command reports `N106` at its source location and preserves earlier writes and applied commands. Pending owned payloads are released on fault. |
| CLI and static world | `recs build` emits a standalone translation unit and `recs run` executes a known-table spawn and despawn at both optimization levels. A program with all command sites eliminated omits command and location storage. Existing static-world and host regressions pass. |

The [differential tests](src/native/tests/commands.rs) and [CLI test](tests/native_cli.rs) run in the clean GCC acceptance suite. The suite also recompiles generated C and runs native differential tests under address and undefined-behavior sanitizers.

## Constant scenes and verified execution choices

- The [constant grid test](src/native/tests.rs) creates 25 prefab instances with
  constant bounds and checks the sum of each axis at `-O0` and `-O3`. The prefab
  constructor test also binds a constant shape parameter and a dynamic payload
  in the same spawn.
- The [frontend tests](tests/frontend.rs) check constant recursion, numeric
  failure locations, explicit relation targets and borrow permissions. The
  pair-loan differential test checks a conditional acquisition after a known
  handle passes through multiple calls.
- Successful bounded integer and boolean call evaluations can replace runtime
  calls with literals. The test pairs a folded division with a division by zero
  that keeps its runtime call and fault location.
- The native verifier rebinds scan fusion, state dispatch and feedback routes.
  The emitter consumes the verified plans. The same known and dynamic
  8,192-row structural workloads emit identical C to `f168a34`.

## Native archetype migration acceptance

| Scenario | Acceptance evidence |
| --- | --- |
| Publication order | The oracle and native executables agree after adding then replacing, repeated removal, and removal followed by re-addition. An earlier scan within the issuing body sees the old composition. Initial hooks and false guards can publish a migration. |
| Bound mutation routes | A scan that queues one command per distinct entity binds its possible source tables. The single-source fixture emits a direct migration. The two-source fixture selects a table once. Adding a preceding mutation to the same scan exercises the current table at publication. Both fixtures preserve the owned component and agree with the oracle at `-O0` and `-O3`. |
| Table growth and compaction | A loop spawns entities from inline entries with runtime values. The workload fills new and precompiled archetypes and grows the command queue, payload arena, slots, columns, signature map, and transition cache. The snapshot checks every live slot, its reverse handle, and each surviving record against the oracle. It covers first, middle and last row compaction, nested owned strings, and a reused index. |
| Query binding | Repeated traversals of a named query share one match list. Required, optional and excluded terms work after table creation. A local query with no startup matches reads rows from newly created tables. |
| Failure and loans | A stale mutation reports `N106` at the oracle's source location after earlier commands have applied, including migration of an owned value. A queued command from a helper holding a borrowed row applies after the invocation ends. The same fixture leaves query iterations through `continue` and `break`. |
| Native toolchain | The CLI builds and runs transitions to known and new tables at `-O0` and `-O3`. The known-layout fixture omits the runtime transition resolver. The release acceptance script runs the differential fixtures with GCC AddressSanitizer and UndefinedBehaviorSanitizer. |

The differential fixtures compare by handle without imposing a query traversal order. The route fixture checks the selected C paths and the resulting world. [Command fixtures](src/native/tests/commands.rs) · [Route fixture](src/native/tests/conformance.rs)

### Bound mutation measurements

The structural benchmark uses the same command stream, storage, and digest for
the baseline and the new plan. The direct C variant replaces the generic
column transfer with typed moves in the same host. Values are medians of nine
interleaved samples after two warmups on logical CPU 2 of an Intel Core Ultra 9
185H with GCC 16.2.1 at `-O3`. The baseline is `74289a7`. Each migration
iteration adds and removes the marker from 8,192 rows.

| Workload | Baseline ns/row | New plan ns/row | Direct C ns/row | Baseline → new cycles/row |
| --- | ---: | ---: | ---: | ---: |
| Known-table round trip | 6.308 | 6.279 | 6.351 | 28.587 → 28.309 |
| Component replacement | 2.992 | 2.694 | | 13.884 → 12.503 |
| Runtime-table round trip | 11.445 | 11.437 | 8.317 | 49.680 → 50.114 |

The first runtime-table tick took 312 µs before and 301 µs with the new plan,
including transition discovery and table growth. Both variants made 53
allocation calls on that tick and zero on the second. The second tick took
82 µs before and 80 µs with the new plan. Branch and cache misses were at most
0.002 per row in the migration measurements. C emission took 8.45 → 8.33 ms for
the known table and 8.54 → 8.53 ms for the runtime table. GCC build time was
220.4 → 216.1 ms and 313.1 → 314.5 ms, respectively. The known-table
executable was 257,616 bytes in both builds. The runtime-table executable
changed from 263,616 to 263,608 bytes.

In the known-table disassembly, GCC inlines append, move and compaction into
publication. The path checks the handle, branches on capacity and checks
whether it must fill the old row. The two-source fixture selects the table
once before the typed moves. The runtime-table path uses the transition cache
and still moves retained columns through the shared transfer loop.

```sh
cargo build --release --locked --bin recs
python3 examples/measure-native.py --structural --structural-baseline /path/to/74289a7/recs \
    --cpu 2 --warmups 2 --samples 9 --build-samples 5 --hardware 8192
python3 examples/measure-native.py --structural --structural-dynamic \
    --structural-baseline /path/to/74289a7/recs \
    --cpu 2 --warmups 2 --samples 9 --build-samples 5 --hardware 8192
```

## Native relation and scheduling acceptance

| Scenario | Acceptance evidence |
| --- | --- |
| N01 · Evaluation and publication | The command verifier checks source and target evaluation before payload transfer. The host fixtures exercise an effect-free boundary, a guarded empty boundary, a populated boundary, and separately published hooks. The low-level verifier checks work ranks and owning slots against the schedule and requires relocation owners to return with their loans closed. |
| N03 · Dynamic loans | Two sources share a component target. A second successful overlapping binding reports `N105` with the first loan and relevant call sites. An absent target takes the absence path. Two disjoint field references can enter the same call. A nested function reports an overlapping whole-pair loan at its binding, including when its write uses a different field. |
| N04 · Initialization | A prefab instance points forward to another entity. The initial entry hook reads the complete graph. The compiler reports `E316` and a related edge for an invalid initial graph before generating an executable. |
| N05 · Pair queries and commands | Named and local queries cover fixed, wildcard, optional and excluded selectors, multiple pair terms, and table creation after startup. The ordered batch grows the indexes and owned value storage, moves rows, replaces exclusive targets, and removes the same pair twice. A failed cycle check reports `N108` and leaves the previous edge intact. |
| N06 · Entity deletion | The snapshot compares all surviving pairs by full source and target handle. Removing or despawning an endpoint compacts storage and repairs all indexes. A recycled slot has a new generation. A failed addition reports `N106` at the command with the relation declaration as a related span. |
| Shared data and ordering | The frontend accepts unordered reads, writes and structural effects, including work at the same deadline and hooks in the same wave. The native fixture checks that a system and an event handler writing one component can produce either valid serial result. With `before` or `after`, it checks the exact result at `-O0` and `-O3`. [Analysis](tests/phase3.rs) · [CLI fixture](tests/native_cli.rs) |
| Shared event deadlines | `unordered_event_producers_both_apply_damage_at_the_shared_deadline` runs two periodic producers of the same event at `-O0` and `-O3`. Both hits apply at the shared deadline without a relative order between producers. [CLI fixture](tests/native_cli.rs) |

The [native differential fixtures](src/native/tests/relations.rs) compare
order-independent results at `-O0` and `-O3`. The
[frontend fixtures](tests/phase3.rs) check scheduling, cadence groups, and
diagnostic spans. The [clean GCC script](tests/support/native-acceptance.sh)
also compiles the relation program through the CLI and from standalone C. Its
AddressSanitizer and UndefinedBehaviorSanitizer runs include relation,
migration, ownership, and loan paths.

## Native event, state, change and cadence coverage

| Contract | Native evidence |
| --- | --- |
| Event publication and state waves | The native host fixture observes old states in exits and new states in entries. A producer command supplies data to an entry hook, and the hook publishes the component required by the event guard. Two handlers receive the same payload batch at their own phase slots. The CLI fixtures check the wave limit, the first attack deadline in `main.ecs`, and division failure in an unconsumed emission. |
| Component and relation change windows | Consumers share a named query through a function but advance separate cursors. The fixtures cover sparse and dense windows, version preservation during migration, pair retargeting and replacement, despawn compaction and generation reuse. A delayed consumer still sees the latest retained version. |
| Derivation invalidation | The selected-entity fixture checks an intermediate result, a coalesced publication, a new target and source removal. The fixed-input fixture counts recalculations and checks that an equal field does not rebuild a downstream string or discard an unpublished change. |
| Cadences and row systems | Native cases cover tied simulation deadlines, debt across ticks and phases, nested state functions restarting a suspended cadence, and guarded row systems integrating at a fixed step in `f32`. Catch-up steps and ordinary systems read the current frame delta. Lifecycle and derived value tests cover zero frames, repeated deltas and notifications before scheduled work. The CLI checks the lag warning with a finite large step. |
| Sparse ready scheduling | A fixture with more than 512 ranked slots checks initial work in the summary bitmap, work armed before its slot, and work deferred to the next tick when its slot has passed. |

The fixtures compile with GCC at `-O0` and `-O3`. [Native host tests](src/native/tests/host.rs) · [Native CLI tests](tests/native_cli.rs)

The reference executor compares each observable boundary for multi-machine
state waves, event queues, periodic phases and
component and pair `changed` windows. A 65,537-event batch checks payload
order and completion of the current tick after a stop request. The
cadence fixtures include state predicates through local bindings and
pause and resume in separate publications of the same tick.

Native fixtures compare chained projection membership, live shared aliases,
independent copies, late membership and reentry with the reference executor.
They count projection refreshes after independent field writes, test an
entity-only aggregate through `spawn {}` and despawns, and verify that
destroying a relation target retires the dependent projection cache.
Timed reactions retain their latest value across pause and resume. An
observed derivation detects an activated cycle even while its subscriber is
paused. An unobserved derivation remains lazy. [Host tests](src/native/tests/host.rs)

## Native subscription and feedback checks

The host fixtures cover replacing a projection's target, leaving a branch, and
ignoring writes to dependencies that the projection has dropped. They also
verify that losing membership retires the owned string and its read log. Cycle checks distinguish two rows of the same projection and
report R015 when a target change closes their dependency cycle.

Feedback fixtures compare the reference executor and native builds at `-O0`
and `-O3`. They check the source span of R013 and the effects that precede
the fault. Covered cases include point writes, optional component presence,
aggregate scans over entities and pairs, and nested projection filters.
The fixtures also move a component before replacing or writing it. A write to
the entity compacted into its former row remains valid.

Deferred commands, state hooks, event batches and event guards retain the
reaction responsible for the effect. The fixtures check that an unrelated
row can perform the same operation, that a conflicting transition fails
before exit hooks, and that effects of a rejected event guard are still
checked at publication. [Host tests](src/native/tests/host.rs)

### Compiled projection dependencies

Each fixed row write advances the versions of the affected projection fields
on that entity, including through fixed projection chains. A fixed pair
write must match both endpoints. Fields with the same fixed global sources
share a version word. Field refreshes compare these versions before resolving
any input addresses.

The mixed-input fixture checks a helper whose global read is fixed for one
field and conditional for another. It verifies that the inactive branch does
not refresh on global writes and that repeated reads of a selected target
produce a single dependency. The read buffer fixture covers deduplication at
the hash table's growth threshold and checks that the buffers survive
replacing a larger dependency set with a smaller one. Feedback checks use
their complete source traces to decide whether to reject an effect.
[Host tests](src/native/tests/host.rs)

#### Release measurements

Both fixtures read 4,096 projected strings on each of 256 virtual frames.
The fixed-row fixture alternates the first row's input between 1 and 2. It
produces 1,048,448 matches. The dynamic fixture reads a selected entity while
writing to a different entity. It produces 1,048,576 matches. The figures are
medians of seven interleaved samples after two warmups on a pinned logical
CPU of an Intel Core Ultra 9 185H. Timings exclude the first frame. All
binaries use GCC 16.2.1 at `-O3`.

| Fixture | Build | Frame | GCC compile and link | Executable |
| --- | --- | ---: | ---: | ---: |
| Fixed row | Before compiled row routes | 8.32 µs | 125.88 ms | 70,912 bytes |
| Fixed row | Compiled row routes | 6.97 µs | 128.09 ms | 70,856 bytes |
| Fixed row | Direct C with preallocated strings | 1.37 µs | 32.99 ms | 16,216 bytes |
| Dynamic target | Before filtering fixed reads | 13.24 µs | 245.70 ms | 108,352 bytes |
| Dynamic target | After filtering fixed reads | 12.21 µs | 175.47 ms | 104,256 bytes |
| Dynamic target | Direct C with preallocated strings | 1.32 µs | 32.32 ms | 16,216 bytes |

The generated C and GCC assembly for the fixed-row fixture write the new
version directly to the affected row. Clean reads take the version comparison
and skip the data lookup, formatting and allocation. The dynamic fixture
records the selected value and uses the last write's range to advance
unaffected caches. Structural publications and multiple writes since the last
read can still require a conservative refresh. Hardware counters were
unavailable.

### Dynamic projection target measurement

A fixture selects the same entity in 4,096 projections. Each virtual frame
writes to a different entity's data and reads all projected strings. All
builds produce a total of 1,048,576 over 256 frames. The measurement excludes
the first frame and takes the median of seven interleaved samples after two
warmups, pinned to one logical CPU on an Intel Core Ultra 9 185H. GCC 16.2.1
uses `-O3` for each build.

| Implementation | Median frame | GCC compile and link | Executable |
| --- | ---: | ---: | ---: |
| RECS at `d9ac671` | 34.62 µs | 182.89 ms | 103,768 bytes |
| RECS with target tracking | 14.29 µs | 261.29 ms | 108,352 bytes |
| Direct C with a typed target index and a preallocated string buffer per row | 1.46 µs | 33.21 ms | 16,216 bytes |

The generated C and GCC assembly check the cached version and the last write's
byte range. A disjoint write returns the cached string without calling the
formatter or allocator. Structural publications and missed writes refresh the
cache through the ordinary calculation path. Hardware performance counters
were unavailable.

## Phase 4.1 ECS optimizations

- Native lowering starts from scheduled work and hooks. Reads, subscriptions,
  calls, and reachable event emissions bring in their targets. An event cycle
  without a producer emits no handler or queue. An emission without a consumer
  still evaluates its payload. The frontend checks every declaration.
- Static table scans can use scalar field columns. A component qualifies when
  the compiler proves direct field access, finds at least 32 rows in one
  scanned table, and can store the accessed fields in at most half the record's
  bytes. At most four fields are split. Tables can mix these columns with
  ordinary component records. Whole records, loans, address observations and
  dynamic migrations keep the typed record layout. Known migrating table
  layouts also bind point access directly for up to four matching tables.
- Adjacent work can share a loop when both scans have only infallible
  row-local effects. The union of the tables preserves rows from either
  query. The compiler emits at most four loop variants per pair, with at most
  48 combined low-level steps and at least 64 shared rows. The 32-row test
  regressed with fusion enabled, so the final threshold keeps those loops
  separate. Exclusive state predicates share dispatch within a phase when
  the active variant cannot change across the group.
- Removing an absent component and adding an already present tag can omit
  the command when liveness and composition are invariant. The stale receiver
  fixture keeps the original deferred diagnostic and source location.
  Cardinality aggregations use counts maintained by structural publications.
  A single checked add preserves the result and overflow location of
  repeated increments. The fixture covers negative seeds, new matches,
  removal, despawn and overflow.
- A repeated read in an expression can reuse a refreshed projection field.
  The fixture checks six reads of the same field across three expressions
  and four total recomputations across two fields. The generated C omits
  the loan helper for the proved accesses. Static scalar projections can
  separate the value column from cache versions. Publication can reuse up to
  eight distinct compiled writer slots, ordered by entity, after initializing
  the published snapshot. Dynamically selected sources and structural changes
  can still require broader invalidation. An interpolation consisting of one
  string and empty literals shares the string value.

The [differential fixtures](src/native/tests/optimizations.rs) and
[projection checks](src/native/tests/host.rs) compare outputs and diagnostics
at `-O0` and `-O3`. The native acceptance script also checks standalone C,
linked objects, and GCC AddressSanitizer and UndefinedBehaviorSanitizer.

### Phase 4.1 release measurements

The [paired benchmark](examples/measure-native.py) compares a release compiler
from `353bdc3` with the optimized compiler on the same fixtures, from 16 to
65,536 entities. Timing starts after the first virtual tick. Values are
medians of seven interleaved samples after two warmups pinned to logical CPU 2
on an Intel Core Ultra 9 185H. GCC 16.2.1 uses `-O3` with generic x86-64
instructions and strict floating-point options.

| Workload | Entities | Before | Optimized | Cycles per tick, before → optimized |
| --- | ---: | ---: | ---: | ---: |
| Update one field of a 64-byte component | 65,536 | 131.02 µs | 9.63 µs | 605,331 → 37,465 |
| Accelerate and integrate | 64 | 21.06 ns | 16.61 ns | 87.8 → 67.1 |
| Accelerate and integrate | 65,536 | 20.77 µs | 19.80 µs | 87,472 → 82,202 |
| Remove a tag, count the matches and restore it | 65,536 | 21.26 µs | 8.42 ns | 98,456 → 47 |
| Elide an absent removal and a duplicate tag addition | 65,536 | 2.99 ns | 1.51 ns | 21.5 → 14.8 |
| Repeated scalar projection reads and one point write | 65,536 | 73.46 µs | 50.08 µs | 300,995 → 197,656 |
| Publish and observe a projection after a point write | 65,536 | 194.29 µs | 43.54 µs | 812,177 → 182,744 |
| Read a string interpolated with an empty literal | 65,536 | 15.85 ns | 9.73 ns | 72.1 → 47.0 |
| Dispatch five exclusive state slots and transition | 64 | 13.19 ns | 11.84 ns | 44.3 → 40.7 |

The field scan drops from 6,320 to 2,740 KiB peak RSS. Its GCC build took
116.3 ms before and 119.1 ms after, and both executables are about 22 KiB.
At 8,192 rows, where initialization uses emitted data rather than a fill loop,
the file shrank from 546,720 to 87,976 bytes. The large fused case keeps its
binary size and reduces branch misses from 2.05 to 1.04 per tick. The
projection publication keeps its binary size, with a GCC build of 353.6 ms
before and 360.3 ms after. The consumer's changed-query traversal still
contributes to the reported tick time. The state dispatch result comes from a
separate paired run validating the final branch layout and fusion threshold.

The string reuse case removes all 511 allocations from measured ticks.
Reading a formatted derivation every 64 ticks took 2.50 ns per tick and
15,625 allocations across 999,999 ticks. Forcing evaluation on every write
with the same final output took 17.73 ns per tick and 999,999 allocations.

The GCC disassembly uses packed additions for the split scan and the shared
loop. A direct C loop with the same storage, host and digest took 38,662
cycles per field scan, compared with 39,046 generated cycles in separate
paired runs. The fused loop used 82,891 cycles against 83,653 for its direct C
equivalent. The cardinality kernel reads the matched table counts and checks
one addition. Changes in table membership still pay their normal command
publication costs.

```sh
cargo build --release --bin recs
python3 examples/measure-native.py --phase4-baseline /path/to/353bdc3/recs \
    --cpu 2 --warmups 2 --samples 7 --build-samples 3 --hardware 16 32 64 8192 65536
```

## Repeated scenes and engine rendering

- A regular root scene loop keeps one representative instance, its checked
  index ranges and a value plan per varying field. A proved finite `f32`
  expression preserves the original operation order and rounding. The
  fallback can evaluate values into bounded columns or expand a group
  when it needs individual entities. Unrelated groups keep their plans.
- A loop is frozen when no query can match its entities and no host service
  reads them. Frozen entities have no ECS rows. The engine culls index
  ranges by enclosing their root positions and scaled templates. It
  uploads visible poses and reuses the draw lists and buffers until the view
  or scene changes.
- A template can share child poses when composition permits it. A nonuniform
  root scale above a rotated child still uses expansion.

The native tests compare mesh, layers, position and radius against expansion.
The scale test compiles a line, surface and volume with roughly one million
and one billion roots. It also checks the count and position digest after
culling and runs an observing query over a neighboring expanded group.
The frontend tests check the source span for a logical capacity failure.
[Native tests](src/native/tests.rs) · [Frontend tests](tests/frontend.rs)

### Compact range measurements

The camera uses a 320 × 240 view, a far plane of 24 and a fixed pose at the
origin. Roots are spaced four units apart along each active axis, starting
at the origin and extending along negative Z, then positive X and Y. Each
root shares a two-mesh template. GCC 16.2.1 compiled the emitted C with
`-O3` on x86-64. Startup uses `--ticks 0`.

| Shape | Roots | C bytes | Executable bytes | GCC ms | Startup ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Line | 1,000,000 | 213,326 | 77,784 | 559 | 0.61 |
| Line | 1,000,000,000 | 213,344 | 77,784 | 552 | 0.49 |
| Surface | 1,000,000 | 213,410 | 77,776 | 528 | 0.56 |
| Surface | 1,000,014,129 | 213,421 | 77,776 | 551 | 0.55 |
| Volume | 1,000,000 | 213,502 | 77,776 | 536 | 0.67 |
| Volume | 1,000,000,000 | 213,512 | 77,776 | 552 | 0.61 |

With in-process timing, the median frontend and scene planning stage took
341–350 µs across these inputs. Native lowering and verification took
111–113 µs, and C emission took 331–361 µs. Each value is the median of
seven runs on CPU 2.

Peak RSS was 13.5–14.0 MiB for the build frontend and virtual startup,
and 78.6–79.1 MiB for GCC. These are process peaks. No initial buffers are
allocated from the logical root count. In the SDL GPU run, both volumes
examined and retained 89 roots and uploaded 4,272 bytes of poses. The
cell buffer requested 6,408 bytes of capacity in both runs. The larger
volume tested 309 index boxes, compared with 269. The stable view culled
once during 60 ticks. Peak DRM resident system memory on the integrated
GPU was 42,336 KiB and 42,348 KiB respectively, including driver and other
rendering resources.

GCC emits direct float arithmetic in the pose and range helpers. The
shared range walker dispatches to the selected set's bounds evaluator per
visited box and to its pose evaluator per accepted singleton. The retained
array can grow when the view reaches a new visibility high-water mark.

### Mutable storage prototype

Run the following command on a fixed CPU. The prototype checks implicit
handles, first page allocation, point reads and writes, movement and
retirement, and scans over runs split by location exceptions.

```sh
gcc -O3 -Wall -Wextra -Werror examples/native-performance/regular-storage.c -o target/regular-storage
taskset -c 2 target/regular-storage 1000000
objdump -d --disassemble=dense_kernel target/regular-storage
```

Over five runs on CPU 2, the median first scattered write took 4.93 µs.
A batch of 100,000 already-bound stores took 11.7 µs, and 100,000 point
writes binding an existing page took 83.6 µs. The first movement took
3.58 µs, including allocation of the location page. Dense materialization
took 0.66 ms.

Both dense runs updated a million rows 100 times and produced the same
digest and final column. The prototype took 13.56 ms against 13.56 ms for
direct C using the same typed kernel. Median hardware counters were
63.7 million versus 63.4 million cycles, 112 versus 106 branch misses,
and 2,167 versus 1,009 cache misses. Cache counts varied across runs.
GCC vectorized the loads, additions and stores. The dense loop has no
per-row storage lookup, allocation or indirect call. Native integration
is tracked in the roadmap. [Prototype](examples/native-performance/regular-storage.c)

### Earlier release measurements

`main.ecs` repeats a 126-entity island on a 60 × 60 grid, 453,603 entities in
total. The host is an Intel Core Ultra 9 185H with its integrated Arc GPU, GCC
16.2.1 and SDL 3.4.22. The baseline expands each entity.

| Measurement | Before | After |
| --- | ---: | ---: |
| `recs check` | 1,880 ms, 1,367 MiB | 2.9 ms |
| Generated C | 258.6 MB | 0.41 MB |
| Emit C and compile with `-O3` | 29.8 s, 3,016 MiB | 0.59 s, 83 MiB |
| `recs run` after an edit | — | 218 ms |
| `recs run`, unchanged | — | 5.5 ms |
| Game memory, PSS | 154 MiB | 54 MiB |
| GPU memory, resident | 252 MiB | 133 MiB |
| Frames per second, start view, no display synchronization | 29 | 2,860 |
| Frames per second, whole grid visible, no display synchronization | 28 | 380 |

The same game with one island uses 47 MiB of PSS and 133 MiB of GPU memory, so
the scene itself adds 7 MiB. The whole-grid view draws 6.1 million triangles
instead of 95 million. Captures of four 1280 × 720 views on a 10 × 10 grid
differ by more than 8/255 in at most 0.44% of pixels.

A system that queries the islands still expands them. That 60 × 60 program
takes 5.3 s to compile and uses 1.5 GiB, and the game uses 128 MiB of PSS.

```sh
cargo build --release --bin recs
python3 examples/measure-scene.py
```

Define `ENG_STATS` when compiling the generated C to print frame times,
triangles, instances and draws once per second.

### Lighting and bloom measurements

[Lighting](examples/lighting.ecs) has 30 point lights, two shadow-enabled
spots, the sun and several emissive meshes. The comparison used GCC
`-O3` on Intel Arc integrated graphics with SDL 3.4.22 and Mesa
26.3.2. The moving camera kept its orientation and advanced camera X
from 5 by 0.006 units per tick, wrapping every 180 ticks. Each 1920 × 1080
run submitted 360 frames and discarded the first 60. The Pine Hollow
run advanced X by 0.02 per tick across the 100 × 100 grid at 1280 × 720
and kept 180 samples.

The harness substituted an sRGB offscreen target for the swapchain and
waited on each submission after recording CPU time. CPU time covers ECS
work and render command preparation. Mesa `INTEL_MEASURE=batch` provided
Vulkan GPU timestamps. The direct C run used the same prepared scene
and renderer, with subsequent camera updates issued through the native
render interface. The plain runs used the same visible geometry with
bloom and local lights absent and sun shadows disabled.

| Scene | CPU p50 / p95 (ms) | GPU p50 / p95 (ms) |
| --- | ---: | ---: |
| Plain, previous renderer | 0.105 / 0.185 | 0.097 / 0.186 |
| Plain, current renderer | 0.068 / 0.112 | 0.097 / 0.133 |
| Lighting, moving camera | 0.187 / 0.368 | 0.925 / 1.145 |
| Lighting, direct C camera update | 0.165 / 0.302 | 0.920 / 1.089 |
| Lighting, stationary camera | 0.119 / 0.201 | 0.861 / 1.120 |
| Pine Hollow, moving camera | 0.166 / 0.277 | 1.116 / 1.475 |

The lighting delta over the current plain renderer was 0.256 ms CPU
and 1.012 ms GPU at p95. The stationary view built one light grid and
four shadow maps, all during warm-up. The CPU-to-GPU upload count stayed
at 16 from frame 60 through frame 360. Initial profiling attributed
2.373 ms at p95 to filling tile lists directly in mapped transfer memory.
The renderer fills them in normal CPU memory and then performs a
sequential upload.
The measured interval excludes display presentation and GPU fence wait.

A separate run sampled user-space CPU counters over the same moving
camera workload. Median cycles, branch misses and cache misses per
frame were 204,639, 2,266 and 1,741 for the plain renderer, and
396,718, 3,921 and 1,444 with lighting.

The matching plain executable grew from 106,544 to 111,712 bytes.
The lighting example built to 244,560 bytes and Pine Hollow to 276,760
bytes. One warm build invocation took approximately 0.57, 0.66, 0.94
and 1.03 seconds respectively, including C compilation and linking.

The lighting polish was measured with the same scene inputs before and
after the renderer changes. The two moving-camera trials reversed
execution order. At 1080p, GPU p95 fell from 1.56–1.58 ms to 1.28–1.35 ms
and CPU p95 from 0.36–0.41 ms to 0.30–0.34 ms. The stationary view
went from 1.28 to 1.14 ms GPU p95 and retained one light-grid build and
four shadow renders, all during warm-up. Pine Hollow at 1280 × 720
measured 1.36 and 1.40 ms GPU p95, respectively, and 0.31 ms CPU p95
in both runs. The moving-lighting executable grew from 244,560 to
252,872 bytes. A warm build took about 0.95 seconds.

Sun shadow selection uses camera distance and a configurable range. An
offscreen check rotated a fixed camera in Port Soleil by 2° per frame and
compared the same world rays 16° apart. With the previous 64-unit depth
limit, the shadow of a whole tower disappeared. With `shadow_distance`
set to 160, no tower shadow changed and the worst pair fell from 1.03% to
0.42% changed pixels. The rest came from coplanar scene faces and
aliased edges. A projection check over 4,000 random cameras and six
rotations each found every sampled visible point inside its map and
every sampled caster 900 units toward the sun retained.

The second cascade grew from 512² to 2048² texels, or from 0.5 to 8 MiB
per view. Three 1080p trials per version alternated the order and kept
300 frames each. The table gives the range of the trial medians. GPU p95
varied more between trials than between versions.

| Scene | CPU p50 before / after (ms) | GPU p50 before / after (ms) |
| --- | ---: | ---: |
| Lighting, moving camera | 0.188–0.195 / 0.185–0.195 | 0.668–0.768 / 0.675–0.862 |
| Port Soleil, rotating camera | 0.300–0.341 / 0.313–0.342 | 0.774–0.884 / 0.976–1.177 |

The shadow tent groups each pair of taps through the
[Vulkan comparison sampler](https://docs.vulkan.org/spec/latest/chapters/textures.html#textures-depth-compare-operation).
The bloom composite reads two textures per pixel. The light grid
projects tighter light bounds only for the retained candidates.

### Traffic and static scene extraction

Build with `cargo build --release` and run `python3 examples/measure-traffic.py`
on Linux. For a paired run, pass `--baseline-compiler old/target/release/recs
--baseline-city old/main.ecs` with the matching imports. Pin the script to
one CPU. It alternates run order, discards one warmup and reports the median
of seven wall times including process startup. The city uses a virtual 40 ms
clock. This measures simulation and CPU frame preparation without GPU presentation.

The city comparison used 600 cars and 14 buses on the same road network,
before the additional particle effects. The isolated test uses the same
nested single-component syntax with both compilers. It advances vehicles
across 482 lanes, with no rendering, junctions or queues. Each run checks
the sum of final distances against a direct C loop. Tick counts vary by
fleet size, so compare implementations within each row.

| Workload | Ticks | Before (ms) | After (ms) | Direct C (ms) |
| --- | ---: | ---: | ---: | ---: |
| City startup and shutdown | 0 | 2.62 | 0.65 | — |
| City | 300 | 2,020.74 | 534.41 | — |
| 614 vehicles | 48,859 | 41.50 | 16.17 | 16.30 |
| 6,140 vehicles | 4,885 | 39.38 | 15.27 | 15.44 |
| 61,400 vehicles | 1,000 | 85.46 | 32.48 | 33.34 |

On an Intel Core Ultra 9 185H with GCC 16.2.1 and `-O3`, a single city build
took 5.21 s before and 4.92 s after. Executables shrank from 18,582,080 to
12,814,584 bytes. Peak RSS from `wait4` was 28 and 18 MiB respectively.
The Python launcher sets a floor near 18 MiB on this host. Hardware counters
were unavailable.

The emitted city has three indexed searches and 101 reusable runs covering
69,483 meshes. Of 102,830 hierarchy nodes, 15,405 need motion storage. GCC
inlines the lane and segment probes in the driving loop. Calls to route
selection and junction logic remain. In a separate instrumented comparison,
per-tick hashes of vehicle travel, rear positions, lamps, bus service,
instance bounds, batch IDs and shadow caster poses matched for all 300 ticks.
