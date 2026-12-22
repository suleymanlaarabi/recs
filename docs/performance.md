# Performance workflow

## Reuse diagnostics

Set `scene` to the input program and `symbol` to the declaration you want to inspect. For a finite headless profile, add `--ticks` and `--tick-period` appropriate to the workload.

```sh
recs run "$scene" -O3 --profile target/profile.json
python3 tools/recs-perf.py profile target/profile.json
recs build "$scene" -O3 --explain target/plan.json -o target/inspected-scene
python3 tools/recs-perf.py inspect target/plan.json "$symbol"
```

The profile summary ranks steady work by exclusive CPU time and shows inclusive P95 and ECS counters. The compiled plan reports selected storage, fusion, automatic parallel kernels, explicit parallel claims and lowered buffer checks where available. Each serial system carries the first reason that prevented a row kernel. The full explain report also contains LLVM vectorization remarks when emitted.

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
