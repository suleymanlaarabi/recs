# Native migration record

The reference checkout was f8932dc2f16e41c485b508721cb2572d873e37a2.
The existing release binary (SHA-256
6577addad14ebda2d27121828ca97d63dda7da169924c024467b1b2ae51b6e27),
existing Port-Soleil executable and host manifest were saved outside Git.
Their build provenance is unconfirmed. The comparisons below use that saved compiler.

## Production path

`recs build` and `recs run` lower verified native IR directly through the LLVM C API. LLVM verifies the module before and after the selected O0, O1 or O3 pipeline. The target machine emits PIC ELF in memory. Clang drives LLD with object files, runtime archives and system libraries. There is one backend. The compiler never writes game C or compiles runtime sources during a project build.

Build defaults to O3 and run defaults to O1. The CLI retains time, catch-up, wave and lag options. The inspection artifact is now `--emit=llvm-ir` (`.ll`). The object artifact includes runtime members for external linking. See [the toolchain and link commands](../README.md).

The Rust entry points are `compile`, `compile_for`, `publish_unit`, `Runner::run_source` and `Runner::run`. A `Unit` carries the artifact bytes and engine requirements. The former C source field, C publication APIs and `--emit=c` option have been removed.

## Ownership and coverage

Each row names the old codegen modules, LLVM owner and existing regression
anchors in src/native/tests.

| Modules | Owner | Regression anchor |
| --- | --- | --- |
| mod, c, scalar, loans | LLVM functions and guards | scalar_startup_matches_oracle_at_all_optimization_levels, dynamic_arithmetic_and_cast_faults_match_oracle_locations, static_world_residual_routes_preserve_absence_and_loan_witnesses |
| target, data, world | target layout and images | enums_matches_and_arrays_match_the_oracle, initial_world_and_prefab_values_at_each_publication |
| archetypes, archetype_queries, query, fusion | bound scans | fused_kernels_keep_both_query_domains_and_split_only_field_accesses |
| pair_queries, relations, pair_commands | edge plans | pair_indexes_match_the_oracle_after_growth_and_generation_reuse |
| commands, migration, dynamic_world, publication | mutation plans | migration_matches_live_rows_after_growth_and_compaction, publication_fault_preserves_applied_commands_and_retires_max_generation |
| changes, projections, feedback, row_reactions, ready | invalidation and subscriptions | projections_and_row_reactions_match_the_oracle, aggregate_feedback_checks_the_rows_and_values_it_read, ready_ranges_keep_passed_work_and_initialize_summary_words |
| host, events, state, cadences | phase schedules and runtime clock | stop_finishes_the_current_stage_from_every_origin, event_batches_match_the_oracle_trace, transition_waves_count_the_budget_and_reject_conflicts, cadences_match_the_oracle_trace |
| engine, engine_cells, engine_tree, engine_meshes, tween | snapshots and engine ABI | frozen_scene_loops_render_the_same_world_as_expanded_ones, retained_mesh_runs_follow_a_changing_prefix_and_moving_parents. theme_abi_and_runtime_string_lifetime |
| cache, runner, gcc, shards | delivery, runner and LLVM artifact linker | inspection_and_standalone_relocatable, link_diagnostic_preserves_lld_output |

## Runtime boundary

The `native-runtime` crate builds invariant services and engine variants at compiler build time. Core programs link without SDL. Graphics variants select bloom layout, compact motion layout and UI. The UI archive currently requires the complete set of UI libraries listed in the README. Scene tables, geometry, specialized ECS loops and bindings are generated through LLVM. Runtime tests may link handwritten probes against the game object.

## Verification scope

The native suite exercises the oracle, event and state traces, structural changes, relations, dynamic queries, projection subscriptions, scene expansion and engine probes. A separate Port-Soleil test uses a virtual window for 1,500 ticks. Finite ticks do not establish GPU output or real frame times. Full differential coverage, feature-by-feature UI library separation and performance acceptance remain open. The current cutover prioritizes LLVM-only game generation.

`make check` and `make test` passed locally with 94 passing tests and one ignored scene test. A separate relocated release compiler built Port-Soleil without GCC on PATH and its executable completed 1,500 virtual ticks. The same check covered LLVM IR output, independent linking of a console object and two runs sharing a fresh cache. The settings and editor UI examples completed five virtual ticks each.
