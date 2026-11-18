# Frontend release measurements

## Reproduce

Build the production CLI and the instrumented driver outside the timed runs. The default CLI has no measurement hooks. Pin both builds to the same available logical CPU. The commands below use CPU 8.

```sh
cargo build --release --locked
cargo build --release --locked --features frontend-profile --example frontend-bench
driver=target/release/examples/frontend-bench
taskset -c 8 "$driver" branches 100000
taskset -c 8 python3 examples/measure-check.py "$driver" target/release/recs
taskset -c 8 python3 examples/measure-check.py --hardware "$driver" target/release/recs
```

Pass further `recs` binaries to `measure-check.py` to compare builds. It generates each input once and alternates binaries on the same source file. It runs two warmups and nine samples, with output redirected to the null device. The table columns repeat for each binary in command-line order. Peak RSS uses Linux `wait4` and includes the process startup baseline. On x86-64 Linux, `--hardware` records user-space cycles, branch misses and cache misses in a separate run starting at `exec`. It uses `perf_event_open` and accounts for counter multiplexing.

Run the staged driver separately for each mode and size to get an independent RSS peak. `main` uses the example program as-is. All other modes accept a size. The measurements use 1,000, 10,000 and 100,000.

| Mode | Generated input |
| --- | --- |
| `independent` | Empty systems with unique names |
| `constants` | A forward chain of integer constants |
| `world` | Prefab instances linked by a forward acyclic relation |
| `recursive` | Mutually recursive function groups of 16 with conditional effects |
| `branches` | Repeated updates in one body with a branch at every update |
| `queries` | Local selective queries with repeated names and distinct filters |
| `fields` | Writers to distinct fields of one global record |
| `ordered` | Explicitly ordered groups of 16 writers on shared globals |
| `conflicts` | The same writers without order constraints |
| `diagnostics` | An out-of-range literal on each line, followed by UTF-8 text |

The driver prints load time, lexing into a token buffer, parsing from the buffer, production lexing and parsing together, types, constants and world preparation, dataflow and schedule analysis, verification, and diagnostic rendering. Production parsing streams tokens. The isolated lexer measurement includes materializing a buffer. Use the fused syntax measurement for production parse time.

Timing uses two warmups and nine samples per stage. A separate pass counts successful allocations and reallocations and their requested bytes. Those bytes measure allocation traffic. RSS includes all tables, the source and any allocator retention in the measured process. Throughput uses the median fused syntax time. Work counters cover reached CFG nodes and edges, call sites, accepted summary updates, checked conflict candidates, and scheduled slots and work edges. Table counts describe the returned HIR.

## Measured runs

Rust 1.98.0-nightly (3daae5e42), default release settings, Intel Core Ultra 9 185H. The staged runs use logical CPU 8. Each CLI comparison uses the same logical CPU, input and generator parameters for all builds. The workspace started without a Git commit. The binaries below identify the measured snapshots by SHA-256 prefix.

- Phase 3 CLI `07e693b90c20` and first verified CLI `44858f91c702`.
- First instrumented verifier `15ea54280f86` and isolated fixed-buffer build `bd6de34fea62`.
- The first ordered-input driver `46b22a12db1f` has the fixed-buffer change. Its ordered workload has no numeric range queries.
- Integrated staged driver `96ad364bd4a7`.
- Delivered CLI `e41df98df3f4` and input generator `cf61edba2358`. This snapshot includes the final return-path and order-diagnostic coverage.

A clean offline release build took 4.87 s. Building the separate instrumentation and example in that target directory took 4.75 s. Those build times are individual observations.

### Staged frontend runs

Semantic times are milliseconds. The median columns compare the first verifier and the integrated staged snapshot. The range, verifier and throughput columns describe the largest input shown. RSS includes the benchmark process and is in MiB. Staged comparisons use separate process runs. The alternating CLI runs below control for differences in system load and CPU frequency more closely.

| Input | 1,000 median | 10,000 median | 100,000 median | Integrated range | Verifier median | Syntax MB/s · Mtokens/s | Peak RSS first → integrated |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `main.ecs` | 0.022 → 0.010 | — | — | 0.009–0.013 | 0.001 | 102.5 · 28.5 | 3.4 → 3.4 |
| `independent` | 0.273 → 0.223 | 2.55 → 2.45 | 41.05 → 38.56 | 36.42–39.79 | 5.52 | 127.0 · 30.1 | 81.5 → 77.6 |
| `constants` | 0.348 → 0.330 | 3.44 → 3.58 | 49.70 → 53.31 | 46.28–56.68 | 6.90 | 86.3 · 22.6 | 114.4 → 114.7 |
| `world` | 0.382 → 0.496 | 4.24 → 3.98 | 58.90 → 61.54 | 56.80–65.31 | 6.70 | 132.6 · 39.3 | 121.7 → 120.0 |
| `recursive` | 3.53 → 3.35 | 35.88 → 37.83 | 412.69 → 504.81 | 490.28–570.43 | 47.30 | 106.2 · 32.3 | 448.2 → 447.1 |
| `branches` | 2.14 → 2.01 | 20.77 → 14.37 | 232.51 → 156.80 | 154.15–171.84 | 19.15 | 113.2 · 48.1 | 198.4 → 198.7 |
| `queries` | 2.11 → 1.73 | 24.51 → 23.20 | 272.81 → 366.62 | 337.45–394.44 | 28.83 | 66.7 · 21.4 | 397.4 → 392.1 |
| `fields` | 0.849 → 1.89 | 10.13 → 13.54 | 117.93 → 172.77 | 167.72–175.84 | 21.24 | 66.0 · 21.7 | 246.3 → 236.6 |
| `ordered` | 1.09 → 1.93 | 9.47 → 10.66 | 116.22 → 116.04 | 113.13–130.41 | 11.78 | 166.2 · 37.1 | 183.6 → 180.9 |
| `conflicts` | 1.64 → 0.397 | 16.20 → 4.23 | 171.20 → 77.38 | 60.26–86.36 | — | 114.2 · 28.3 | 204.8 → 163.1 |
| `diagnostics` | 0.129 → 0.215 | 1.28 → 1.60 | 19.10 → 17.92 | 17.71–20.28 | — | 123.6 · 28.9 | 64.7 → 62.2 |

The `main.ecs` result occupies the first median column. Invalid inputs exit before verification. Semantic time includes diagnostics collection and excludes rendering.

### Isolated allocation change

| Branches | Analysis median before → fixed buffers | Analysis allocations before → fixed buffers | Requested bytes before → fixed buffers | Peak RSS before → fixed buffers |
| ---: | ---: | ---: | ---: | ---: |
| 1,000 | 1.61 → 0.869 ms | 32,908 → 84 | 1,312,080 → 524,392 B | 5.2 → 5.0 MiB |
| 100,000 | 175.35 → 106.33 ms | 3,299,936 → 112 | 138,106,216 → 58,910,528 B | 198.4 → 202.7 MiB |

The large isolated run uses 57% fewer allocated bytes in analysis. Its process RSS rose by 2.2%. The integrated build also frees type-checking scratch before analysis. An alternative provenance-validation order was tested on CPU 5 and discarded. Verification changed from 0.331 to 0.397 ms for 1,000 recursive functions and from 51.19 to 50.95 ms for 100,000, with overlapping ranges at the larger size.

Rendering the capped diagnostics on 100,000 invalid literals took 0.812 → 0.016 ms. The renderer indexes only the prefix needed by the displayed labels. The invalid-conflict analysis examined 750,000 → 33 candidates. The valid ordered workload still examined 750,000 candidates over 93,750 stored work edges. The recursive workload generated 1,500,000 summary updates for 100,000 call edges.

### End-to-end check

These alternating runs used logical CPU 4. Wall time includes process startup, file loading, compilation, verification on success, rendering on error and teardown. The table reports a median for each build, the delivered min–max and Linux peak RSS. The script reports the same fields at all three sizes.

| Input | Phase 3 median | First verifier median | Delivered median | Delivered min–max | Phase 3 → delivered RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| `main.ecs` | 0.724 ms | 0.752 ms | 0.755 ms | 0.727–0.897 ms | 16.2 → 16.2 MiB |
| `independent` | 75.37 ms | 81.34 ms | 77.06 ms | 74.34–79.10 ms | 77.5 → 75.5 MiB |
| `constants` | 101.01 ms | 108.31 ms | 104.47 ms | 96.74–111.67 ms | 107.0 → 104.6 MiB |
| `world` | 120.01 ms | 118.66 ms | 113.31 ms | 103.67–151.19 ms | 105.9 → 106.0 MiB |
| `recursive` | 555.53 ms | 576.05 ms | 578.20 ms | 531.65–808.77 ms | 370.7 → 364.1 MiB |
| `branches` | 237.09 ms | 252.08 ms | 196.16 ms | 194.41–198.21 ms | 177.7 → 170.1 MiB |
| `queries` | 461.18 ms | 486.23 ms | 469.86 ms | 421.15–532.69 ms | 344.1 → 338.4 MiB |
| `fields` | 227.83 ms | 242.94 ms | 235.67 ms | 215.69–271.38 ms | 218.3 → 210.4 MiB |
| `ordered` | 159.08 ms | 167.84 ms | 165.71 ms | 161.05–170.33 ms | 162.0 → 157.0 MiB |
| `conflicts` | 208.28 ms | 208.42 ms | 101.82 ms | 99.20–106.14 ms | 185.0 → 133.7 MiB |
| `diagnostics` | 45.13 ms | 45.53 ms | 40.12 ms | 38.95–43.20 ms | 59.2 → 57.9 MiB |

### Hardware counters

These alternating runs used logical CPU 4. The figures report median user-space events per entire CLI invocation, in millions. Each cell compares the phase 3, first verifier and delivered builds in order. Short runs have a larger relative startup contribution.

| Input | Cycles | Branch misses | Cache misses |
| --- | ---: | ---: | ---: |
| `main.ecs` | 0.609 → 0.642 → 0.645 | 0.007 → 0.007 → 0.007 | 0.002 → 0.002 → 0.002 |
| `independent` | 150.307 → 169.449 → 159.179 | 0.071 → 0.072 → 0.071 | 5.332 → 6.308 → 5.290 |
| `constants` | 225.356 → 247.919 → 238.446 | 0.085 → 0.086 → 0.085 | 6.800 → 8.403 → 7.711 |
| `world` | 285.816 → 306.088 → 301.269 | 0.236 → 0.236 → 0.236 | 5.447 → 5.948 → 5.878 |
| `recursive` | 1629.184 → 1760.790 → 1764.062 | 0.830 → 0.766 → 0.972 | 19.044 → 24.386 → 23.085 |
| `branches` | 880.034 → 952.240 → 739.644 | 0.864 → 0.864 → 0.114 | 8.288 → 12.037 → 11.877 |
| `queries` | 1124.158 → 1201.522 → 1185.987 | 0.484 → 0.484 → 0.485 | 18.223 → 21.914 → 20.114 |
| `fields` | 517.330 → 571.191 → 560.337 | 0.217 → 0.217 → 0.218 | 9.516 → 12.058 → 11.620 |
| `ordered` | 540.677 → 583.830 → 579.769 | 0.446 → 0.467 → 0.498 | 7.777 → 9.912 → 9.113 |
| `conflicts` | 732.948 → 738.109 → 317.753 | 0.570 → 0.567 → 0.204 | 8.226 → 8.309 → 6.030 |
| `diagnostics` | 138.662 → 135.027 → 120.391 | 0.118 → 0.073 → 0.072 | 2.336 → 2.328 → 1.919 |

At 100,000 branches, the delivered CLI uses 16% fewer cycles and 87% fewer branch misses than the phase 3 build. Cache misses rise from 8.29 to 11.88 million across the full invocation, which includes the verifier and the analysis changes. The recursive input uses 8% more cycles and 21% more cache misses, with a 6.6 MiB lower process RSS. Verification visits its 1.6 million effects and 1.7 million effect references.

## Costs and remaining limits

- Range queries already enforce a shared predecessor budget of 64. Fixed buffers use that budget as their capacity and preserve the same search and conservative fallback. Each predecessor consumes fuel before it can enter the worklist. Removing allocator traffic trades it for bounded stack storage.
- Lowering drops the symbol, scope and typing scratch before effect analysis. World-preparation tables are built only for worlds with entities or prefabs. Flow tracing marks the guaranteed single-successor prefix during its existing traversal. The verifier uses contiguous tables, bounded ID checks, indexed ownership and scope intervals and avoids copying source or subtrees.
- Conflict buckets group compatible phases and shared resources. The first-field partition keeps the distinct-field workload at zero examined pairs. In the ordered workload, each full group of 16 writers contributes 120 candidates. Reachability visits relevant edges and keeps a bounded cache. Independent work contributes zero candidate pairs. A fully overlapping resource may still require quadratic candidate examination. Invalid programs stop conflict examination once the diagnostic limit marker has been produced.
- Summary propagation scales with stored effects as well as functions and calls. A group of 16 functions with 16 conditional origins can retain those origins in every summary. The verifier walks those effects and their stored provenance, keeping verification proportional to the delivered HIR.
- Some valid end-to-end workloads take longer than the phase 3 CLI. The verification column shows the extra successful-path scan. The larger changes and their cost are visible in the matched CLI and staged tables.
