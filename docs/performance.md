# Performance workflow

## Reuse diagnostics

Set `scene` to the input program and `symbol` to the declaration you want to inspect. For a finite headless profile, add `--ticks` and `--tick-period` appropriate to the workload.

```sh
recs run "$scene" -O3 --profile target/profile.json
python3 tools/recs-perf.py profile target/profile.json
recs build "$scene" -O3 --explain target/plan.json -o target/inspected-scene
python3 tools/recs-perf.py inspect target/plan.json "$symbol"
```

The profile summary ranks steady work by exclusive CPU time and shows inclusive P95 and ECS counters. The compiled plan reports selected storage, automatic parallel kernels, explicit parallel claims and lowered buffer checks where available. Each serial system carries the first reason that prevented a row kernel. The full explain report also contains LLVM vectorization remarks when emitted.

Use one profile to choose the next change with enough potential savings. Run a focused check while editing and repeat the representative workload after a coherent change. Repeat expensive checks when troubleshooting a regression or when noise could change the decision.

## Continuing an optimization

Record the workload, build or commit, before/after result, and pending item in the existing plan. Link raw results when available. Reserve claims about real-time FPS for the window workload.

## Pyramid

Run the scripted collapse from the repository root. The harness appends [the benchmark fragment](../tools/benchmarks/pyramid.ecs.inc) to a temporary copy of the playable scene, imports the current shared libraries, and fires the existing Ball prefab three times near the base. Scene geometry, projectile properties, physics cadence and rendering settings come from the game. Keep the window focused and leave the controls alone during window runs.

| Command | Measurement |
| --- | --- |
| `make bench-pyramid` | `-O3` headless CPU frame and Physics step distributions, hottest profiled work, displaced bricks |
| `make bench-pyramid MODE=window` | `-O3` real-time engine frame intervals with rendering, mean loop FPS, displaced bricks |

The headless run uses virtual 240 Hz input and existing RECS instrumentation. Its percentiles include work after the profiler's 64-frame warmup. The window run measures time between engine frames from the first shot onward and uses the ordinary executable. It measures loop throughput including rendering and swapchain waits. Displayed refresh is also subject to the compositor, monitor and present mode. Compare P95 and P99 with the 4.167 ms budget, especially on frames containing a physics step. Compare displaced counts and inspect the collapse when modifying physical behavior.

Results land in `target/bench-pyramid/<mode>/`. Use the same mode, scene and machine settings for both runs. Save the reference once and compare each completed change against it.

```sh
make bench-pyramid BENCH_ARGS="--output target/pyramid-before"
make bench-pyramid BENCH_ARGS="--output target/pyramid-after --baseline target/pyramid-before/summary.json"
```

Add `MODE=window` to both commands for a window comparison. Use `python3 tools/recs-perf.py pyramid --compiler /path/to/recs` when working with an explicitly chosen prebuilt compiler. Pass `--scene` to measure a scene from a separate checkout with that checkout's shared libraries. A comparison rejects changes to the playable scene or scripted shots.

For the physics optimization plan, see [PLAN.md](../PLAN.md).

The previous light-impact experiment reported 29.35 ms to 6.30 ms headless with 11,325 bricks. A separate 529-body fully active case reported 2.85 ms to 2.63 ms. These historical workloads used different impacts and should stay separate from the scripted collapse baseline. The 240 FPS goal remains open.

## Avatars

`scenes/plaza/crowd.ecs` animates 324 instances of Rose (.rchar v2) with sun shadows. Run it fullscreen with an engine built with `-DENG_STATS=1`, which prints frame intervals each second. The compositor quantizes them to fractions of the display period, so compare the average and p99 together.

Previous six-model benchmark (before RCHR v2) on 2026-12-23, Core Ultra 9 185H with its Arc iGPU, 120 Hz display, last three one-second samples:

| Setup | fps | p99 |
| --- | --- | --- |
| Fullscreen, shadows | 184 to 197 | 8.7 ms |
| Fullscreen, no shadows | 194 to 231 | 8.4 ms |
| 1440x900 window, shadows | 221 to 230 | 5.4 ms |

## Persistence

Run `make bench-persist` to generate isolated workloads and write per-case profiles plus `summary.json` in `target/bench-persist/`. Each program runs at `-O3` for 600 virtual ticks of 16 ms. Cases include a program without persistence, 1,000 idle settings, a moving slider, sparse and dense edits to 100,000 inventory elements, and a 100 MiB checkpoint. Compare runs on the same host and filesystem. The total wall time includes compilation and shutdown.

Inspect `--explain` for compiled persistence bindings. `Persist.Publish` measures work on the host publication path. The whole frame also includes write barriers within gameplay code. Worker I/O and blocking shutdown fall outside the steady-frame histogram. A frame percentile cannot establish checkpoint completion latency. Use `SaveCompleted` to observe completion.

Capture aims for 250 µs per pump and 4 KiB blocks aligned to whole elements. A larger element forms one block. The worker consumes frozen copies while gameplay writes preserve any needed old bytes. The payload queue has a 16 MiB ceiling and copy-on-write can fail earlier to leave space for forward progress. Metadata, scratch buffers, settings copies and load staging are additional allocations. The time target excludes scheduling, large indivisible copies, write barriers and blocking transitions.

The writer scans the page directory and appends changed blocks for fields of at least 64 KiB. Smaller fields are fully rewritten. Run `cargo test --test persistence second_checkpoint` to verify physical payload growth. A 200,000-byte inventory grows by one 4,096-byte block after a single indexed write and again after reloading and editing another page. The manifest is rewritten separately.
