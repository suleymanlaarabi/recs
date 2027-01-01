# Performance workflow

## Reuse diagnostics

Set `scene` to the input program and `symbol` to the declaration you want to inspect. For a finite headless profile, add `--ticks` and `--tick-period` appropriate to the workload.

```sh
recs run "$scene" -O3 --profile target/profile.json
python3 tools/recs-perf.py profile target/profile.json
recs build "$scene" -O3 --explain target/plan.json -o target/inspected-scene
python3 tools/recs-perf.py inspect target/plan.json "$symbol"
```

The profile summary ranks steady work by exclusive CPU time and shows inclusive P95 and ECS counters. The compiled plan reports selected storage, automatic parallel kernels and explicit parallel claims where available. Each serial system carries the first reason that prevented a row kernel. `beside` says why a system cannot run at the same time as others. `systems` lists each run of consecutive systems that can, with the earlier ones each waits for and the data that causes it: a chain means they all share data. `transform_writes` lists each write of a rendered `Transform3d` with the tables and initial rows it can reach, widest first. Those rows and their descendants stay out of the baked tree, so a lookup write that reaches the whole scene deserves a component that narrows it, as in `if let &m, &mut t = e[Mover, Transform3d]`. The full explain report also contains LLVM vectorization remarks when emitted.

Library systems appear under their own name, such as `__engine_transforms` or `Tweens<F>`. The profiler measures the cost of its probes at startup and subtracts it. Probes still limit inlining, so confirm a small function that ranks high with an ordinary build.

Use one profile to choose the next change with enough potential savings. Run a focused check while editing and repeat the representative workload after a coherent change. Repeat expensive checks when troubleshooting a regression or when noise could change the decision.

## Continuing an optimization

Record the workload, build or commit, before/after result, and pending item in the existing plan. Link raw results when available. Reserve claims about real-time FPS for the window workload.

## Simulation and render threads

The main thread reads input, simulates and records what changed in a packet (`engine/packet.c`). The render thread replays the packet, propagates transforms, culls and submits Vulkan commands (`engine/replay.c`). There are two packets, so the simulation waits when the renderer falls behind, and no packet is dropped because each one holds only changes. Code after the handover must not read ECS memory. Both threads share the worker pool, with one lane each.

A job wakes only the workers it needs, and an idle worker spins for a few microseconds before it sleeps. Measured on 2026-12-26 without a window, a spin of 128 pauses instead of 2,048 took Port Soleil from 393 to about 255 µs of CPU per tick and the pyramid benchmark from 11.8 to 6.2 s, with no loss of wall time.

A graphics program runs at the pace of its slowest part: simulation, render thread or GPU. Build a copy of the compiler with `#define ENG_STATS 1` at the top of `src/native/runtime/engine/unit.h` to print the time of each thread and render pass, on the CPU and the GPU, and run the scene with `--ticks N --screenshot out.png`. Measure one scene at a time on mains power. A laptop on battery lowers its clocks.

## Cold build time

`recs run` compiles at `-O1` and links the runtime as machine code, prepared when the compiler is built. The functions listed in `HOT` (`native-runtime/build.rs`) stay bitcode and are optimized with the constants of the scene, because they run for every entity of every frame. Add a function there when its count of instructions per tick rises against `-O3`. At `-O3` the whole runtime is optimized with the program.

Below `-O3`, `native-llvm/twins.h` also joins functions that differ only by constants before LLVM optimizes them: the reactions of UI bindings and the helpers generated per component or projection. The constants become parameters. Systems, parallel loops and row loops keep their own code.

Measured on 2026-12-28, `recs build -O1`, median of three runs, against `fc7fe66`:

| Scene | Before | After |
| --- | --- | --- |
| `studio` | 3.25 s | 1.46 s |
| `pizza` | 5.93 s | 1.44 s |
| `port-soleil` | 1.90 s | 1.09 s |
| `pyramid` | 1.08 s | 0.66 s |
| `night-train` | 3.44 s | 2.56 s |

Most of `night-train` is mesh construction (`src/geometry/`), spread over the cores per part. In `port-soleil`, about two thirds of the time is the front end and code generation on one core, before the parallel LLVM step.

Rejected after measurement: importing fewer functions between partitions (up to 5 % more instructions per tick), skipping optimization of code that runs once (no gain), and link-time optimization of the compiler (slower).

## ECS operations

`make bench-ecs` measures scans, change detection, spawns, migrations, lookups and events with the programs in `tools/benchmarks/ecs/`. It reports user-mode cycles and instructions per item on one core, without startup, under a memory and time limit. Keep a reference compiler to compare with, and name cases to run only those.

```sh
cp target/release/recs /tmp/recs-before
make bench-ecs BENCH_ARGS="migrate lookup --baseline /tmp/recs-before"
```

Instruction counts are stable. Cycles still move with cache and memory contention, so repeat a surprising ratio on an idle machine.

Measured on 2026-12-31 against `6cf665a`, best of five runs, in cycles per item:

| Case | Before | After |
| --- | ---: | ---: |
| `spawn_despawn_changed` | 54.9 | 41.4 |
| `spawn_despawn` | 25.3 | 20.0 |
| `many_tables` | 10.1 | 8.3 |
| `children_large` | 16.6 | 13.7 |
| `changed_sparse` | 82.4 | 73.0 |
| `wide_churn` | 36.9 | 33.1 |

The pyramid takes 3% fewer cycles and 8% fewer instructions. Port Soleil does not change: its time goes to the poses of vehicles and pedestrians.

What keeps the generated loops short:

- Indices and entity slots are not checked, except indices at `-O0`.
- Accesses carry alias tags (`Tag` in `cg.rs`): a store to a value of the program never makes LLVM load the address or the count of a buffer or table again. Never reach the same memory through two different tags.
- A despawn or a migration of a compiled table moves its known columns directly. Only tables that appear at run time go through a description.
- A system whose scan adds, removes and despawns only its own rows (`rows/moves.rs`) queues no command for them. Each row leaves one entry with the net effect, and publication moves consecutive rows as blocks, other rows from the last to the first. A spawn takes the row of an entity that died in the same scan. Commands with a payload or on another entity, and tables that appear at run time, use the queue.
- `sin` and `cos` of an `f32` are emitted inline (`trig.rs`), so a loop over rows can be vectorized. A wave per row went from 10.8 to 3.5 cycles.

Loading the arrays of a parallel loop once, before it, gained nothing.

## Meshes

`python3 tools/recs-perf.py mesh` compares custom meshes with the entities they replace: 10,000 cylinders, 1,000 objects of 30 parts as a prefab (`assemblies`) and as separate entities (`loose`), 256 different meshes against one, 1,000 spawns and despawns per tick, and compile time. Name cases to run only those. An ordinary compiler draws only the last tick, which measures simulation. Pass a build with `ENG_STATS` as `--compiler` to draw every tick and add render thread and GPU times. The lowest of `--runs` is reported because GPU clocks move by a factor of three.

Measured on 2026-12-26, mesh relative to entities:

| Case | Instructions | Render thread | GPU |
| --- | --- | --- | --- |
| `cylinders` | x1.07 | x1.00 | x0.95 |
| `assemblies` | x0.97 | x0.77 | x0.76 |
| `loose` | x0.04 | x0.47 | x0.35 |
| `variants` | x0.92 | x1.07 | x1.09 |
| `spawns` | x1.07 | wall time x1.01 | |

A prefab that moves as a whole is already one group for the CPU, so a mesh saves GPU work there and not instructions.

A level of detail that exceeds its triangle limit grows its error up to one pixel. Falling back to the finer level instead made distant assemblies eight times heavier.

## Dynamic meshes

The programs in `tools/benchmarks/dynamic-mesh/` draw one `DynamicMesh` with a shadow map. Run them with an `ENG_STATS` compiler, `-O3 --ticks 1500 --screenshot out.png`. Measured on 2026-12-26, laptop on battery, 960 by 540, CPU time per frame:

| Case | Simulation thread | Replay on the render thread | Target |
| --- | --- | --- | --- |
| `still`: 1,000,000 points, no write | 0.01 ms | 0.001 ms | no work |
| `brush`: 2,025 of 1,000,000 points | 0.32 ms | 0.24 ms | under 1 ms |
| `deform`: all of 99,856 points | 0.42 ms | 1.10 ms | under 2 ms |

`brush` compares 12 MB of points with the copy sent last, in parallel. Work after that follows the changed pages. The GPU draws the two million triangles in every pass that sees them: a mesh has no coarser levels while a program writes it.

The other programs measure many entities and large scenes. Same machine and settings, `terrain` with `--ticks 5000`:

| Case | Simulation thread | Replay | GPU | Drawn |
| --- | --- | --- | --- | --- |
| `instances`: 10,000 of 19,800 faces, 1,000 move | 0.03 ms | 0.55 ms | 2.8 ms | 6.3 of 198 million faces and their shadows, 5 draws |
| `crowd`: 500 bodies of 4,000 points, 32 bones and 4 sliders, all change | 0.5 ms | 0.4 ms | 4.1 ms, 1.2 of them bend | 1,100 draws |
| `terrain`: a camera over 1,000,000 points | 0.01 ms | 0.001 ms | 0.6 ms | 1.2 of 2 million faces |

`terrain` writes its faces in long rows, the worst order for culling by block. The replay of `instances` places all entities again when one moves.

`query.ecs` asks one million points and two million faces without a window. Its constants choose the work of a tick. Time per tick or per question, same machine:

| Case | Time |
| --- | --- |
| First question after moving a point, with its ray | 0.4 to 0.6 ms |
| `mesh_hit`, nothing written since | 0.03 ms |
| `mesh_near`, about 700 points found | 0.017 ms |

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

The previous light-impact experiment reported 29.35 ms to 6.30 ms headless with 11,325 bricks. A separate 529-body fully active case reported 2.85 ms to 2.63 ms. These historical workloads used different impacts and should stay separate from the scripted collapse baseline. The 240 FPS goal remains open.

## Persistence

Run `make bench-persist` to generate isolated workloads and write per-case profiles plus `summary.json` in `target/bench-persist/`. Each program runs at `-O3` for 600 virtual ticks of 16 ms. Cases include a program without persistence, 1,000 idle settings, a moving slider, sparse and dense edits to 100,000 inventory elements, and a 100 MiB checkpoint. Compare runs on the same host and filesystem. The total wall time includes compilation and shutdown.

Inspect `--explain` for compiled persistence bindings. `Persist.Publish` measures work on the host publication path. The whole frame also includes write barriers within gameplay code. Worker I/O and blocking shutdown fall outside the steady-frame histogram. A frame percentile cannot establish checkpoint completion latency. Use `SaveCompleted` to observe completion.

Capture aims for 250 µs per pump and 4 KiB blocks aligned to whole elements. A larger element forms one block. The worker consumes frozen copies while gameplay writes preserve any needed old bytes. The payload queue has a 16 MiB ceiling and copy-on-write can fail earlier to leave space for forward progress. Metadata, scratch buffers, settings copies and load staging are additional allocations. The time target excludes scheduling, large indivisible copies, write barriers and blocking transitions.

The writer scans the page directory and appends changed blocks for fields of at least 64 KiB. Smaller fields are fully rewritten. Run `cargo test --test persistence second_checkpoint` to verify physical payload growth. A 200,000-byte inventory grows by one 4,096-byte block after a single indexed write and again after reloading and editing another page. The manifest is rewritten separately.

## Weather

`scenes/night-train` at 1280 by 800, `ENG_STATS` compiler, `-O3 --ticks 1200`, measured on 2026-12-26 on mains power. 7,000 snow cubes moved by a system became one `ParticleVolume` of 26,000 particles, with a `Fog`. Simulation went from 0.25–0.62 ms to 0.01–0.02 ms per frame, pose propagation and replay from 0.4–0.9 ms to 0.02 ms. At equal GPU clocks the surfaces pass, which includes the fog, went from 0.12 to 0.31–0.37 ms.

## Turning the camera in a dense scene

`scenes/port-soleil`, integrated Arc GPU, laptop on battery, `ENG_STATS` compiler, `--ticks 700`, two interleaved runs per build, measured on 2026-12-27 while the camera turns. Measure at the size in pixels of the real window: a 1280 by 720 window on a display scaled by 1.67 holds 2133 by 1200 pixels, 2.8 times as many.

| 2880 by 1800, GPU at 1,550–1,600 MHz | Before | After |
| --- | --- | --- |
| Mean rate, turning | 169 fps | 219 fps |
| Mean rate, still | 208 fps | 234 fps |
| Occluders, depth pyramid and selection, turning | 0.89 ms | 0.70 ms |
| Opaque, turning | 2.23 ms | 1.56 ms |
| Contact shadows and water, turning | 1.96 ms | 1.54 ms |

Walking and turning at once (`4-END:W 4-END:Look@1,0`), which meets denser views than turning on the spot:

| Time under 240 fps | Before | After |
| --- | --- | --- |
| 2133 by 1200 | 18 % | 1 % |
| 2880 by 1800 | 100 % | 88 % |

- At 1.5 pixels or more per logical pixel, one color covers two by two pixels in the forward passes (`eng_takes_rate`), water and contact shadows included. Edges and depth stay exact. Headless windows have one pixel per logical pixel: force `eng_dense` to measure it.
- Tried without gain: selecting rows from occluders drawn at half the size. The selection halves, the overdraw it no longer prevents costs as much.
- `INTEL_DEBUG=perf` names slow paths of the driver. Reversed depth clears to zero, which is fast on Intel only for images that also have a stencil plane.
- What has no `Bloom` is drawn first and never writes the glow target. An entity with `Bloom` at zero glows without a rebuild when its intensity rises.
- The depth range of the sun maps is centered on the camera, so turning never redraws a whole map.
- Compare images while the camera turns as well as still: both draw through different passes.

### Water from a tile, and what did not help

Same scene and GPU on mains power, 2880 by 1800, `eng_dense` forced, `-O1 --ticks 650 --tick-period 4ms`, turning, three interleaved runs, measured on 2026-12-31:

| Median | Before | After |
| --- | --- | --- |
| GPU | 4.30 ms | 3.81 ms |
| Mean rate | 227 fps | 256 fps |
| 99th percentile of the frame interval | 6.6 ms | 6.2 ms |
| Water, trails and particles | 0.57 ms | 0.24 ms |
| Contact shadows over the scene | 0.40 ms | 0.34 ms |

The goal of 240 fps at the 99th percentile (4.17 ms) remains open. Water reads a tile drawn once (`ripples.c`) twice per pixel instead of summing waves. To turn the camera in a script, hold the button: `4-650:MouseLeft@900,600 6-650:Look@1,0`.

Tried and rejected:

- Drawing the scene at half the size with four samples placed on the real pixels: the opaque pass does not change and spreading the samples costs 0.8 ms.
- Leaving the contact pass before reading the depth of lit pixels: same image, 0.1 ms slower.
- Sorting the occluders and dropping those out of sight or small: same image, within noise on the GPU, 0.1 ms more on the CPU.
- Selecting rows from the depth of the previous frame, without drawing the occluders: their 0.5 ms go away, but the opaque pass loses the depth it started from and takes 0.2 to 1.2 ms more. No gain overall, before even adding the second selection that a correct image needs.
- Half the samples of the contact shadows, the most that spreading them over two frames could save: 0.02 ms, within noise. Reading the depth and smoothing remain.
- Drawing at 70 % of the size: the mean falls to 2.7 ms but the 99th percentile stays at 4.7 ms. Peaks of 1 to 2 ms fall on any pass.

Of the 1.45 ms of the opaque pass, geometry takes about 0.3 ms and lighting about 0.3 ms.

### Round shapes

Counted with pipeline statistics and occlusion queries: overdraw is not the main cost of the opaque pass. Starting from its complete depth saves 0.31 ms, the most a perfect order could give. Spheres and cylinders take 0.62 ms for about 14 % of the pixels: many of their triangles cover less than two pixels.

- `visible_scale` tests the planes of the four sides. A sphere around the plane of the eye used to skip the test of the screen and to get the finest level. Same image, 617,000 to 415,000 triangles.
- On dense screens a silhouette may move by one pixel instead of half of one (`eng_fineness`). Shadows keep their levels. 265,000 triangles remain, 0.06 % of the pixels change visibly.

Both together, walking and turning, five interleaved runs, medians: GPU 4.16 to 3.86 ms, opaque pass 1.53 to 1.29 ms, 235 to 252 fps, 99th percentile 6.4 to 6.0 ms.

## Surfaces and contact shadows

`scenes/night-train` at 1280 by 800, integrated Arc GPU, `ENG_STATS` compiler, `-O3 --ticks 900`, lowest of two runs, measured on 2026-12-27 from the view of the viaduct. `surface Mountain` covers the slopes with two or three `fbm`, two stretched `noise` and one `cells`.

| Pass | Without | With `Mountain` and `ContactShadow` |
| --- | --- | --- |
| Opaque | 0.54 ms | 2.23 ms |
| Fog, snow and contact shadows | 0.28 ms | 0.51 ms |

A surface that returns a constant costs nothing measurable: the time goes to noise. Products of integers dominate it on this GPU, so `noise` uses one per corner of its cell and one per side. That and searching 8 cells instead of 27 in `cells` halved the pass, from 5.3 to 2.7 ms. Branches on what shows, as `if cover < 1`, also pay.
