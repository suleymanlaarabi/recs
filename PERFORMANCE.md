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

## Native scalar phase

### Reference build

The phase 1 smoke test compiled, linked and ran on Linux x86-64 with GCC
16.2.1 20260810 targeting `x86_64-pc-linux-gnu`, GNU ld 2.47 and glibc 2.44.
It exercises fixed-width and padded record layouts, runtime overflow,
signed zero, infinities, NaN, `clock_gettime` and absolute `clock_nanosleep`.
GCC was configured for PIE by default. The driver uses generic x86-64
instructions and tuning, IEEE arithmetic and separate compile and link
invocations. [Smoke source](tests/support/native-toolchain.c)

Run from the repository root with an empty scratch directory.

```sh
scratch=$(mktemp -d)
flags='-std=c11 -march=x86-64 -mtune=generic -fno-fast-math -ffp-contract=off -fexcess-precision=standard -fno-math-errno'
gcc $flags -O3 -c tests/support/native-toolchain.c -o "$scratch/smoke.o"
gcc "$scratch/smoke.o" -lm -o "$scratch/smoke"
"$scratch/smoke"

cargo build --release --target-dir "$scratch/target"
recs="$scratch/target/release/recs"
cat > "$scratch/scalar.ecs" <<'ECS'
mut remaining: u32 = 0;
mut total: u64 = 0;
fn accumulate(remaining: u32, total: u64) -> u64 {
    mut count = remaining;
    mut sum = total;
    while count > 0 {
        sum += count as u64;
        count -= min(count, 1);
    }
    return sum;
}
system Accumulate in Startup {
    total = accumulate(remaining, total);
}
ECS
"$recs" build "$scratch/scalar.ecs"
"$scratch/scalar" --ticks 0
"$recs" build "$scratch/scalar.ecs" --emit=obj -O0
gcc "$scratch/scalar.o" -lm -o "$scratch/from-object"
"$scratch/from-object" --ticks 0
PATH= "$recs" build "$scratch/scalar.ecs" --emit=c
gcc $flags -O3 -c "$scratch/scalar.c" -o "$scratch/from-c.o"
gcc "$scratch/from-c.o" -lm -o "$scratch/from-c"
"$scratch/from-c" --ticks 0
cargo test --release --target-dir "$scratch/target"
```

### Matched scalar measurements

The machine had an Intel Core Ultra 9 185H, 18 MiB aggregate L2 and 24 MiB
L3. CPU affinity permitted logical CPUs 0–21, and measurements ran on
CPU 4. Each pair alternated execution order. The first pair warmed up the
workload, and the table reports eight samples. GCC build time includes the
separate compile and link processes on the same CPU. Byte counts are
unstripped and include the measurement harness.

The scalar harness supplies `remaining=100000000` and `total=11` from
argv, invokes the startup entry and checks the printed result
`5000000050000011`. To reproduce it, prepend `#define main recs_startup`
to the emitted C and append an entry after `#undef main` that parses
argv into `g0` and `g1`, calls `recs_startup()` and prints `g1`. The
direct C case uses the same globals, entry and overflow diagnostic.
Its startup body is equivalent to the following.

```c
uint32_t count = g0;
uint64_t sum = g1;
while (count != 0) {
    if (__builtin_add_overflow(sum, (uint64_t)count, &sum))
        recs_fail("N101", scalar_assignment_location, "integer overflow");
    --count;
}
g1 = sum;
```

| Workload | Implementation | Run ms median [min, max] | GCC ms median [min, max] | C / object / executable bytes |
| --- | --- | ---: | ---: | ---: |
| Checked sum | RECS | 32.09 [31.35, 61.44] | 39.01 [37.26, 63.34] | 2,975 / 3,488 / 16,376 |
| Checked sum | Direct C | 31.58 [31.04, 62.75] | 35.81 [31.91, 53.66] | 925 / 2,848 / 16,296 |
| Binary64 text | Libc round-trip prototype | 184.26 [181.54, 185.90] | 84.32 [83.14, 85.66] | 5,926 / 6,248 / 16,432 |
| Binary64 text | Integer intervals | 46.36 [45.56, 46.74] | 189.78 [186.94, 193.24] | 9,583 / 9,752 / 20,376 |
| Exact seconds | Wide division | 90.33 [90.13, 90.71] | 44.94 [43.83, 46.01] | 1,577 / 2,432 / 16,184 |
| Exact seconds | Split constant divisions | 50.31 [50.19, 50.66] | 43.30 [42.27, 44.54] | 1,857 / 2,376 / 16,144 |

The numeric helper harnesses start with the xorshift64 seed
`2c0acd9c6dbcfd31` and update the state with shifts `<<13, >>7, <<17`.
The text harness formats 50,000 successive states interpreted as binary64.
It formats into a stack buffer and updates a checksum with
`33*checksum + 257*length + 7*middle_byte + last_byte`, yielding
`fa704416bbde7704`. The libc prototype searched significant-digit counts
with `snprintf` and parsed the candidates back with `strtod`. The seconds
harness converts 10 million states shifted right by `i % 64` and updates
a checksum with `33*checksum + result_bits`, yielding
`81d73a912f00825b`. The wide case divides the scaled numerator by
`1000000000` as an unsigned 128-bit value, then rounds from the remainder.
The numeric timings use `CLOCK_MONOTONIC` around the loops.

Five additional alternating passes used `perf_event_open` with
user-space hardware counters. Each listed counter ran for the full
enabled period. Cache counts are whole-process misses and include
startup. The scalar wall-time spread makes a throughput difference
between the two loops hard to distinguish.

| Implementation | Cycles | Branches | Branch misses | Cache misses |
| --- | ---: | ---: | ---: | ---: |
| RECS checked sum | 145,722,637 | 200,045,657 | 3,609 | 5,954 |
| Direct C checked sum | 145,709,433 | 200,045,738 | 3,653 | 7,685 |
| Libc round-trip prototype | 880,558,764 | 466,054,313 | 6,947,650 | 7,466 |
| Integer intervals | 224,022,826 | 116,861,966 | 1,674,993 | 6,937 |
| Wide seconds division | 438,169,699 | 107,358,999 | 6,703,764 | 7,288 |
| Split seconds divisions | 249,433,339 | 48,296,735 | 1,830,351 | 6,664 |

### Generated code

- Inspect the linked kernel with `objdump -drwC`. GCC keeps the sum and
  count in registers and emits an `add` with a carry branch and a
  `sub` with a loop branch. The bound `min(count, 1)` and the proven
  subtraction introduce no extra hot instruction. There are no calls,
  allocations or memory accesses in the loop. The carry branch reaches a
  cold helper which formats the diagnostic on stderr and exits. The RECS
  executable is 80 bytes larger than the matched direct case.
- The initial seconds helper called `__udivmodti4`, which contains
  general-width checks and hardware division. After cancelling the common
  power of two, GCC implements the two constant divisions with multiply
  and shift. The linked split path has no division helper call.
- The integer-interval formatter uses bounded stack arrays and integer
  comparisons. It replaces the repeated libc decimal conversions.
  Its variable digit quotient uses a hardware divide and the limb loops
  still scan the live limbs. The speedup comes with a larger formatter
  and higher C compile time. A one-pass alternative for the rounding
  distance showed no timing gain across paired samples, so the shared
  copy and subtract implementation was kept.
- String literals use length-tagged static bytes. Dynamic interpolation
  sizes its parts and allocates once. Stable local and immutable
  aggregate reads used only for formatting or equality can pass views,
  and value moves transfer ownership without a retain. Value copies
  can share immutable UTF-8 bytes. Overwriting one copy changes its
  descriptor. The last owning reference frees the buffer.
- Unit and empty records use a byte. Record size includes tail padding
  and is the C array stride. Field offsets and aggregate alignment are
  computed before emission and asserted in C. The scalar executable
  needs no world tables or host clocks.


The ownership fixture also passed a standalone GCC build with
`-fsanitize=address,undefined` and leak detection. C-only emission handled
a flat 40,000-term expression without compiler stack growth. That stress
case emitted 8.4 MB of C, so it also exposes the source-size cost of
explicit temporaries and fault sites.

## Native static-world phase

### Storage and access

The native verifier checks each canonical archetype, column stride, prepared
value, entity slot, and scan match. Column lengths and sizes fit the target
object limit. Static entity values use a 64-bit handle with a 32-bit index
and a 32-bit generation. The static generation is one. Indexes range from
zero through `0xfffffffe`, for a capacity of `0xffffffff` slots.
Generation zero marks an invalid handle. Slot reuse increments the
generation before issuing the next handle. A slot at the maximum generation
retires permanently before an increment could wrap.

The C image contains typed columns for components used by the executable.
Tags participate in the compiled table signatures. Entity ordinals use
arithmetic when handles are contiguous and a row array when needed.
A proved literal or query-row access uses the bound column directly.
A dynamic access to a contiguous single-table interval uses an unsigned
handle subtraction and a range check. A single table with a regular
power-of-two slot stride also needs a mask and a shift. Other dynamic routes validate the
handle before consulting the location array. Each component route selects
from its possible tables. A presence-only route can omit row data.
Statically resolved presence and empty scans eliminate unreachable bodies.
Unused columns and type and layout metadata stay in the compiler.

Scoped aliases and reference arguments lower to typed addresses.
The HIR supplies the checks required by last uses and control-flow edges.
The backend compares addresses after a successful optional binding and
uses constant field offsets where the same component layout makes that
comparison sufficient. Fixed call paths pass bound addresses and use
static diagnostic locations. Alternative and recursive paths pass context
through call arguments. Recursion that starts another instance of the
same loan check retains the active call chain. The runtime has no global
loan table. Image columns proved read-only use C `const`.

### Measurement setup

Run from the repository root. The harness uses GCC 16.2.1 20260810,
GNU ld 2.47, glibc 2.44 and the [reference flags](#reference-build).
The measured host was an Intel Core Ultra 9 185H on Linux x86-64, pinned
to CPU 0. Each comparison alternates variants, discards three warmups,
and records 20 samples. The script reports medians, minimums and maximums.
Kernel tests validate identical column digests, use runtime inputs and
read grouped user-mode cycles, branch misses and cache misses with
`perf_event_open`. Times include the matched test wrapper. Initializer
process timing includes launch, construction, the witness pass and exit.
Page faults and `VmHWM` describe the fresh process. The page cache was warm.

```sh
cargo build --release
python3 examples/measure-static-world.py initialization 32 1024 65536 262144 --cpu 0
python3 examples/measure-static-world.py kernels 32 65536 262144 --cpu 0
```

The script retains generated C, objects, executables and linked
disassembly under `target/static-world-measure`. To reproduce the shared
small-scan variant, build a separate compiler with the two-table
specialization disabled in [small_scan.rs](src/native/world/small_scan.rs).
Pass its path with `--shared-recs` to the 32-row kernel command.

### Initialization

The initializer witness has two `u64` fields per row. Both paths touch
the same input fields and write one field during the witness pass. The
image is mapped by the loader, with private pages charged on first write.
The repeated constructor fills the zero-initialized column from one typed
constant, writing one column's worth of data before the witness. The
distinct constructor reads a constant image and writes the whole column
with `memcpy` before the witness. Both variants use static storage and
zero heap allocations for world construction. HIR validation and target
size checks precede C generation. There are no fallible operations in
the selected constructor. Owned prepared values initialize their typed
descriptors independently, and mutable owned columns release each live
value on normal exit.

| Rows and input | Image init / full first touch | Materialized init / full first touch | Image / materialized process | Image / materialized minor faults | Image / materialized peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| 32 repeated | 52 / 143 ns | 74 / 164 ns | 485 / 480 µs | 65 / 65 | 2018 / 2020 KiB |
| 1,024 repeated | 52 ns / 5.81 µs | 5.36 / 5.97 µs | 490 / 488 µs | 69 / 69 | 2036 / 2036 KiB |
| 65,536 repeated | 28 ns / 277 µs | 173 / 196 µs | 600 / 498 µs | 326 / 321 | 3044 / 3044 KiB |
| 262,144 repeated | 28 ns / 1,197 µs | 435 / 573 µs | 1,596 / 987 µs | 1112 / 578 | 6116 / 6112 KiB |
| 262,144 distinct | 46 ns / 1,835 µs | 1,199 / 1,389 µs | 2,513 / 2,031 µs | 1111 / 600 | 6112 / 10212 KiB |

At 262,144 repeated rows, full first touch ranged from 1,042 to 1,756 µs
for the image and 537 to 983 µs for materialization. With eight rows
touched, the same image took 294 µs from process launch versus 761 µs
for materialization. For distinct values at that size, the eight-row
result was 465 versus 1,633 µs.

| Input and variant | C bytes | Object bytes | Executable bytes | GCC compile | Main column sections |
| --- | ---: | ---: | ---: | ---: | --- |
| 262,144 repeated image | 13,634,977 | 4,197,176 | 4,210,808 | 721 ms | 4 MiB `.data` |
| 262,144 repeated fill | 3,619 | 3,056 | 16,464 | 27 ms | 4 MiB `.bss`, 16-byte constant |
| 262,144 distinct image | 15,584,101 | 4,197,176 | 4,210,808 | 1,508 ms | 4 MiB `.data` |
| 262,144 distinct copy | 15,584,180 | 4,197,448 | 4,210,856 | 1,527 ms | 4 MiB `.rodata` and 4 MiB `.bss` |

RECS uses zero-initialized storage for an all-zero typed column and
uses the typed fill for bit-uniform, non-owned columns of at least
1 MiB used by a scan. The fill trades eager writes for a smaller image
and lower measured full-touch cost. A scan that exits early can pay for
rows it never touches. Point-only and distinct columns use the demand-mapped
image, which limits sparse startup work and avoids a second resident image.
The comparison uses bit equality for prepared floats, so positive and
negative zero remain distinct.

### Kernels and GCC inspection

The baseline is direct C using the same arrays, floating-point operations,
checks, handle input sequence, and checksummed result. Rows are grouped
by archetype before timing. The optional benchmark has two matching tables,
one with an additional column. The dynamic mixed input includes valid
handles from both tables, absence, invalid generations and out-of-bounds
indexes. The predictable input reuses one valid handle. The assignment
benchmark overwrites the field without reading the previous value.

| Witness | RECS ns/op (min–max) | Direct C ns/op (min–max) | RECS / C cycles per op |
| --- | ---: | ---: | ---: |
| Dense scan, 65,536 rows | 0.194 (0.188–0.211) | 0.192 (0.183–0.247) | 0.609 / 0.608 |
| Optional scan, 65,536 rows | 0.231 (0.210–0.324) | 0.229 (0.213–0.376) | 0.713 / 0.718 |
| Optional scan, 262,144 rows | 0.340 (0.287–0.371) | 0.343 (0.308–0.372) | 1.279 / 1.288 |
| Proved point update, mixed world | 1.806 (1.791–1.961) | 1.804 (1.791–2.355) | 8.027 / 8.028 |
| Mixed dynamic update, 262,144 rows | 1.627 (1.407–1.936) | 1.635 (1.407–1.744) | 7.119 / 7.130 |
| Mixed dynamic assignment, 262,144 rows | 1.644 (1.512–1.848) | 1.806 (1.695–2.312) | 7.050 / 7.764 |

At 262,144 rows, measured branch and cache misses per mixed dynamic
update were 0.005 and 0.002 for RECS and 0.004 and 0.002 for C.
Assignment measured 0.006 and 0.002 for RECS and 0.009 and 0.002 for C.
Scan medians rounded
to zero misses per row at three decimal places.

The large optional query shares a body with prebound typed columns.
GCC moves the presence selection out of the measured row loops and emits
separate SSE2 loops for the present and absent paths. The dense scan
has packed loads, adds and stores plus the loop backedge. Traversal uses a
bounded row cursor and local pointers. There is no allocation or call in
these row loops. The proved point update is a load, add, and store at a
fixed address. The dense dynamic path inlines one unsigned handle range
check before typed addressing. For the mixed route GCC inlines the range
check, loads the table index, branches between the two viable tables
and the absence path, and loads the row from the same eight-byte location
record only for a matching table. The assignment emits a typed store
without an old-value load.

With 32 rows split across two tables, the shared optional path retained
scalar instructions. The bounded per-table variant reduced the median
from 0.202 to 0.131 ns per row and from 0.792 to 0.478 cycles.
Direct C measured 0.132 ns and 0.477 cycles. The specialized harness
added 195 bytes of C and reduced object `.text` from 1,089 to 737 bytes.
Both linked executables were 17,128 bytes. GCC compile times were
67.0 ms shared and 61.4 ms specialized. Specialization is limited to
two tables with at most 16 rows each, mixed presence, and a small body
with no nested scan. Shared loops cover larger and nested scans.

### Regular point routes

The compiler verifies that every row in the candidate table follows the
slot progression. At runtime, unsigned subtraction and the bounds and
stride checks reject missing and invalid handles before the typed access.
For the measured power-of-two row counts GCC combines both checks into
one `test` and a conditional branch, then shifts the relative slot to form
the row index. The previous path checks the handle range, reads the table
index, branches on presence, and reads the row from the same location
record. The remaining load, add and store touch identical component data.

The workload alternates entities with and without `Data`. It executes one
million attempts on one fixed valid handle or on 8,192 seeded handles that
include absent components and invalid generations. Both variants validate
the sum of the updated column against the expected result. The 16 measured
pairs on CPU 4 follow three warmups and use the reference GCC flags.

| Slots | Mixed previous to regular, ns/attempt (min–max) | Predictable previous to regular, ns/attempt | Location bytes removed |
| ---: | --- | --- | ---: |
| 32 | 1.930 (1.872–2.534) to 1.923 (1.902–2.002) | 3.272 to 3.268 | 256 |
| 65,536 | 2.401 (2.289–2.511) to 2.089 (2.026–2.169) | 3.265 to 3.269 | 524,288 |
| 262,144 | 2.965 (2.868–3.581) to 2.477 (2.403–2.555) | 3.253 to 3.281 | 2,097,152 |

At 262,144 slots the instrumented executable shrank from 3,162,176 to
1,064,984 bytes. In one build per variant, GCC compile time went from
1,197 to 351 ms, and C emission took 442 and 435 ms. The lookup needs a
location table when its component spans several archetypes or its slots
do not form a supported progression.

```sh
cargo build --release
scratch=$(mktemp -d)
git archive d5def64 | tar -x -C "$scratch"
cargo build --release --manifest-path "$scratch/Cargo.toml"
python3 examples/measure-static-world.py point 32 65536 262144 --samples 16 --cpu 4 \
    --baseline-recs "$scratch/target/release/recs"
```

## Native sequential host phase

The generated schedule calls work at its compiled slot. Type, query and subscription
identities are resolved during lowering. A watched direct assignment emits a typed store
and a flag update. A store through a reference uses a flag update without an address
test when all call routes write the same signal. Mixed routes compare the address
against the exact candidate fields. Publication consumes only the flags relevant to
that invocation and its possible transition hooks. A derivation used only as a
reaction source retains one published value. If it is also read in a body, it keeps
a current value and refreshes it on the first read after invalidation.

### Measured cadence and publication

The workload and its equivalent C reference use the same host options, finite clock,
catch-up budget of eight, integer checks, publication order and shutdown result sink.
The reference spells out the checked increment, parity comparison, publication and
deadline increment as direct C statements. It stages each checked addition in a local
before committing the result. A tick period of 17 ns keeps the one-nanosecond cadence
in debt. The sink prints the two counters after shutdown and checks `8 * ticks` and
`ticks` on each execution. The scalar workloads allocate no heap storage in the tick
or publication paths.

```ecs
mut total: u64 = 0;
mut noticed: u64 = 0;
derive Parity = total % 2u64;
system Steps every 1ns before Notice { total += 1; }
system Notice when changed Parity { noticed += 1; }
system Report in Shutdown { total; noticed; }
```

Run with `--ticks N --tick-period 17ns`. Use `--emit=c` and insert the test sink as
`RECS_TEST_BOUNDARY` for boundary 2. Compile and link both translation units using
the [reference commands](#reference-build) at `-O3`. The reference keeps the emitted
host and replaces the cadence body and reaction slot with the following code. It starts
`published` at zero and `eligible` at true. Here `checked_inc` checks overflow and
reports at the corresponding source position, leaving its input unchanged on failure.

```c
/* At each due deadline, inside the same budget loop. */
total = checked_inc(total);
uint64_t parity = total % UINT64_C(2);
if (parity != published) {
    eligible = true;
    published = parity;
}
deadline = checked_inc(deadline);

/* At the reaction slot, after the group. */
if (eligible) {
    noticed = checked_inc(noticed);
    eligible = false;
}
```

GCC 16.2.1 ran on logical CPU 4 of an Intel Core Ultra 9 185H with the generic x86-64
target. Times are medians with min–max ranges. Execution includes process startup
and the checked result sink. Timed execution used 3 warm-up pairs and 31 measured
pairs, with the order shuffled within each pair. GCC plus link used one warm-up pair
and ten measured pairs. `build --emit=c` took 1.006 ms [0.854–1.517] over 31 samples,
including CLI startup and publication of the C file.

| Workload | Generated C | Direct C |
| --- | ---: | ---: |
| 0 ticks | 0.281 ms [0.260–0.493] | 0.281 ms [0.266–0.406] |
| 2,000 ticks | 0.287 ms [0.273–0.502] | 0.285 ms [0.267–0.296] |
| 2,000,000 ticks | 9.050 ms [8.934–9.394] | 11.158 ms [11.011–11.618] |
| GCC plus link | 92.688 ms [90.247–112.450] | 84.760 ms [82.964–140.498] |
| C / object / executable bytes | 11,162 / 11,784 / 21,208 | 10,077 / 10,776 / 17,064 |

Separate runs measured user-space hardware events with `perf_event_open` for
`cycles`, `branch-misses` and `cache-misses`. Counters covered the process from
`exec` to exit, with three warm-up pairs and 21 sample pairs in shuffled order.

| Events at 2,000,000 ticks | Generated C | Direct C |
| --- | ---: | ---: |
| Cycles | 42,346,154 [42,311,879–43,004,830] | 52,355,639 [52,336,597–54,267,512] |
| Branch misses | 2,860 [2,621–2,983] | 2,854 [2,786–2,947] |
| Cache misses | 1,069 [691–4,838] | 1,050 [716–2,834] |

With `objdump -drwC`, the release cadence uses an unrolled bound, deadline comparisons,
and cold carry branches for the checked additions. GCC inlines the parity publication
and holds intermediate values in registers across several steps. The direct C form
leaves more stores in the loop. The generated variant builds more slowly and produces
more code on this workload. Branch and cache counts overlap between the two variants.

The [native example](examples/native-host.ecs) adds a typed query, owned strings, and
a state-dependent deadline. Its GCC output has direct calls or inlined bodies for
known work. The one-row query has a direct column location. The state check and active
deadline test remain on the scheduler path. String refresh and publication retain
reference counting, a length and pointer check, and a content comparison when needed.
Inspection of the join helper shows the allocation, length checks and byte copies for
the interpolation. The finite clock path skips the monotonic clock and sleep calls.
The real wait checks the current time first and enters `pselect` only while early.
GCC AddressSanitizer and UndefinedBehaviorSanitizer ran the example with zero and five
virtual ticks.

### Matched direct Rust acceptance

The harness compares generated C with freestanding Rust objects, using
identical columns, initial values, handle routes, inputs, checks and output
digests. The schedule witness shares the emitted option parser and signal
handling. The elapsed kernel time excludes input construction and result
validation. Startup process time includes launch, initialization and exit and
uses a warm page cache. The measured host was an Intel Core Ultra 9 185H on
Linux x86-64, pinned to logical CPU 4. It ran GCC 16.2.1, GNU ld 2.47, glibc
2.44 and rustc 1.98.0-nightly with LLVM 22.1.6. Each comparison used three
warm-up pairs and 12 measured pairs. Builds used one warm-up pair and three
measured pairs. Both compilers target generic x86-64 at `-O3`.

```sh
cargo build --release
python3 examples/measure-native.py 32 8192 65536 262144 --cpu 4 \
    --samples 12 --build-samples 3 --hardware
```

| Workload | RECS median [min–max] | Direct Rust median [min–max] |
| --- | ---: | ---: |
| Dense startup and exit, 262,144 rows | 2.35 [2.28–2.54] ms | 2.40 [2.33–2.48] ms |
| Dense construction alone, 262,144 rows | 0.798 [0.774–0.849] ms | 0.838 [0.818–0.862] ms |
| Dense read, 262,144 rows | 0.813 [0.807–0.823] ns/row | 0.814 [0.810–0.825] ns/row |
| Dense write, 262,144 rows | 0.792 [0.657–0.907] ns/row | 0.814 [0.598–0.911] ns/row |
| Mixed write, 65,536 rows | 0.512 [0.508–0.517] ns/row | 0.441 [0.438–0.449] ns/row |
| Optional scan, 32 rows | 0.330 [0.330–0.333] ns/row | 0.282 [0.278–0.285] ns/row |
| Optional scan, 262,144 rows | 0.882 [0.705–1.002] ns/row | 0.903 [0.740–0.975] ns/row |
| Proved assignment, dense 262,144 rows | 0.831 [0.810–0.850] ns/op | 0.829 [0.821–0.858] ns/op |
| Mixed dynamic assignment, 262,144 rows | 3.191 [2.902–3.435] ns/op | 2.825 [2.766–3.035] ns/op |
| Empty schedule, 2,000,000 ticks | 1.949 [1.805–2.135] ms | 2.133 [2.105–2.323] ms |
| One system, 2,000,000 ticks | 2.169 [2.114–2.333] ms | 2.580 [2.525–2.758] ms |

The dense read takes about 2.01 cycles per row for both variants. The
generated write at 65,536 rows has one loop backedge per row in GCC. LLVM
unrolls the equivalent Rust body four times. For mixed dynamic assignment,
both paths validate the handle and resolve a typed column. GCC emits the
row address arithmetic in each table branch. LLVM shares that arithmetic
after selecting a base. GCC's assignment still omits the old-value load.
The scans allocate no traversal state and resolve column availability before
row iteration. The emitted kernels have no type-property lookup.

The script records build and link time, generated source, object and binary
sizes, peak RSS, execution spread, and the available hardware counters. The
dense 262,144-row build took a median of 54 ms in GCC, compared with 774 ms
in rustc for the separate Rust object. The executables were 17,384 and
17,560 bytes. For both executables the dense startup workload peaked near
6.2 MiB according to `VmHWM`. The layout uses static storage and neither
constructor allocates a heap buffer. Build measurements exclude the shared
harness and report C emission separately.

## Native ordered command phase

The sequential host reuses one header vector and one byte arena across publication owners. A command header stores the receiver and any needed opcode, source location, and payload offset. Each typed payload has a compile-time size and alignment. A batch with reserved capacity makes no allocation for its command headers or payloads. Evaluating a payload expression can still allocate, for example when it interpolates a string.

The entity slot is 12 bytes on the supported target. It stores a generation and a table and row, or a free-list link in a reusable slot. Reservation uses a free slot or appends one. Despawn checks the slot index, generation, and state. The known-table path calls its typed row removal directly. Compaction copies the last row only when the removed row precedes it and updates one location. Publishing a spawn uses the reserved index directly and writes the handle and component columns in place. A scan binds its count and columns before traversing a table. An unrelated table needs no row-to-handle array unless a scan or a possible despawn uses it.

### Matched release run

Generate one fixture for each of 16 and 4096 anchors by appending one `anchor<i> { Anchor }` declaration for each index starting at zero.

```ecs
struct Item(value: u64)
tag Anchor()
prefab Seed { Item: {1u64} }
mut total: u64 = 0u64;
system Create {
    for Anchor { spawn Seed { Item: {1u64} }; }
}
system Count after Create {
    for e: entity, item: Item { total += item.value; despawn e; }
}
```

Emit C with `recs build fixture.ecs --emit=c`. Build both translations with GCC using the [native target flags](src/native/codegen/target.rs), `-O3`, and `-lm`. For the hand-written C comparison, replace the two emitted work bodies with `for` loops. Bind the count once in each loop and bind the item and entity columns before the second loop. The first body calls `recs_reserve` and `recs_enqueue` with an eight-byte aligned payload and assigns its value to 1. The second checks the addition with `__builtin_add_overflow`, stores the sum, and calls `recs_append` with the current entity. Keep the same source sites, command buffers, application helpers, and host. Use `RECS_TEST_BOUNDARY` at shutdown to check `total == anchors * ticks`.

Runs used GCC 16.2.1 on a Core Ultra 9 185H pinned to CPU 3. Each timed process applied 8,388,608 spawn and despawn pairs. Use `--ticks 524288` for 16 anchors and `--ticks 2048` for 4096. The table reports medians of nine timed processes after one warm-up and seven standalone GCC builds. Time per pair includes the host and both publication boundaries.

| Anchors | Work bodies | ns per pair | GCC build ms | Executable bytes |
| ---: | --- | ---: | ---: | ---: |
| 16 | Generated | 8.56 | 135.5 | 22,408 |
| 16 | Hand-written C | 9.39 | 141.2 | 22,408 |
| 4096 | Generated | 9.04 | 151.3 | 71,368 |
| 4096 | Hand-written C | 9.71 | 147.4 | 71,368 |

This comparison isolates the work bodies while using the same storage and publication implementation. It measures plain payloads and one known destination table. The build times include linking. Wrapping `realloc` with `-Wl,--wrap=realloc` recorded 8 growth calls during the first tick at 16 anchors and 40 at 4096 anchors. The second tick added zero calls in both cases.

### GCC code and cache behavior

The release disassembly shows a capacity comparison in each append path and cold calls for growth. Payload alignment uses integer arithmetic with constants. The growth helper takes byte counts and calls `realloc`. A first relocation from a compiled image copies the live prefix. The fixed element strides compile into the callers.

At publication the header loop walks contiguous records and branches on the opcode. Spawn writes one handle, one payload value, and the reserved slot's row and table. Despawn checks liveness and branches for last-row removal and generation retirement. The measured despawn is bound to the item table, so the anchor table has a constant row count and no reverse handle array. Freed indices are reused through the slot array. The dynamic buffers track their own high water marks. The compiled slot and column images scale with the initial world. Hardware performance events were denied by the kernel, so these locality and branch observations come from generated C and disassembly. The run provides no measured branch-miss or cache-miss rates.

## Native archetype migration

A table has a stable ID and contiguous typed columns. Entity slots retain the
generation, table ID, and row. Query match lists keep stable table pointers and
column indices. A scan loads the current bases and count at the table boundary.
Repeated uses of one named query share its match list. Tags have signature
entries and no row buffers. Growth, compaction, and cleanup walk packed lists
of stored or owned columns.

Known source and destination layouts use constant transition plans. If those
plans cover the complete set of possible layouts, the executable omits the
runtime table interner and edge cache. Otherwise, the compiler emits the initial
signature hash image. A new composition extends it and registers matching
queries once. A first migration binds the retained columns and typed move
functions. The last source and edge are cached per mutation, and previously
bound migrations from other sources have a shared hash index. An absent
removal or a replacement can resolve its current column without allocating a
transition.

Destination capacity is available before ownership changes. A transfer that
leaves a hole reads the old and last values while the source column is in use.
It writes the destination row and fills the source hole in the same typed
function. The last-row path skips the fill. The compaction path repairs one
entity slot. GCC emits two eight-byte loads and two stores in the fused
`recs_move_fill_0` for the fixture below. The publication loop retains checks
for the handle, transition, destination capacity, and last row. It calls one
bound transfer function per retained column. The checked growth and edge
resolution calls sit on cold branches. The query row loops perform no signature
lookup or allocation.

### Matched release run

Append `e<i> { Data }` for each index from zero to the chosen row count.

```ecs
struct Data(value: u64 = 1u64)
tag Active()
mut total: u64 = 0u64;

system Add {
    for e: entity, Data, !Active { e.add(Active); }
}
system Remove after Add {
    for e: entity, Data, Active { e.remove(Active); }
}
system Count in Shutdown {
    for d: Data { total += d.value; }
}
```

Build and emit standalone C with `recs build fixture.ecs --emit=c`. Compile with
GCC at `-O3`, the [native target flags](src/native/codegen/target.rs), and
`-lm`. Use `RECS_TEST_BOUNDARY` at shutdown to check that `total == rows`.
For the direct C comparison, keep the same host, command stream, checks, and
reference repair. In `recs_migrate`, replace the retained-column loops with the
fixture's single typed copy and copy the last source value only if
`from != last`. This isolates the cost of a bound transfer for a runtime
composition. Each tick performs one add/remove pair per entity.

Runs used GCC 16.2.1 on a Core Ultra 9 185H pinned to logical CPU 3. Use
`--ticks 524288`, `2048`, and `32` for the three sizes, respectively. Each
variant applies 8,388,608 pairs. Process times are medians of eleven samples
after three warm-ups. GCC build times include linking and are medians of five
samples after one warm-up.

| Rows | Workload | ns/pair [min–max] | GCC build ms | Executable bytes |
| ---: | --- | ---: | ---: | ---: |
| 16 | Generated | 12.11 [11.77–17.62] | 221.0 | 28,480 |
| 16 | Direct C | 8.10 [7.94–8.35] | 223.6 | 24,384 |
| 4,096 | Generated | 11.91 [11.69–12.24] | 249.7 | 142,720 |
| 4,096 | Direct C | 8.51 [8.26–8.84] | 243.8 | 138,624 |
| 262,144 | Generated | 13.60 [13.31–14.31] | 1,477.1 | 5,270,920 |
| 262,144 | Direct C | 10.64 [9.98–11.06] | 1,249.4 | 5,270,912 |

C emission took median times of 1.14, 5.65, and 282.06 ms. Generated source
sizes were 38,223, 335,009, and 11,984,839 bytes. Use
`objdump -drwC` to inspect publication and its move and growth helpers.

Separate process samples counted user-space events with `perf_event_open`
enabled at exec. The medians below use nine samples after one warm-up. Counts
cover launch through exit. Each workload has the same fixed number of pairs.

| Rows | Workload | Cycles/pair | Branch misses/pair | Cache misses/pair |
| ---: | --- | ---: | ---: | ---: |
| 16 | Generated | 47.99 | 0.00045 | 0.00029 |
| 16 | Direct C | 32.31 | 0.00040 | 0.00027 |
| 4,096 | Generated | 46.05 | 0.00189 | 0.00056 |
| 4,096 | Direct C | 34.27 | 0.00195 | 0.00052 |
| 262,144 | Generated | 51.10 | 0.00043 | 0.25577 |
| 262,144 | Direct C | 38.53 | 0.00046 | 0.22875 |

The bound transfer adds cycles even when both variants have few branch misses.
Cache misses rise at 262,144 rows in both variants. The generated code has an
indirect call and loads the bound indices for each transfer. The direct kernel
has fixed indices and inlines the two copies.

Wrapping `malloc`, `calloc`, and `realloc` with GCC linker wrappers recorded
10, 34, and 52 allocation calls in the first tick for the three sizes. That tick
includes new table and query binding, edge binding, and buffer growth. Later
ticks with the same workload recorded zero allocation calls. Measuring the
first and second ticks with `CLOCK_MONOTONIC` between
`RECS_TEST_TICK_ENTRY` and `RECS_TEST_BOUNDARY(1, ...)` gave 4 µs and under
1 µs for 16 rows, 97 and 40 µs for 4,096 rows, and 7.13 and 3.26 ms for
262,144 rows.

## Native relations and publication

Pairs use dense topology rows and separate typed payload columns. The
compiler emits buckets for the source, target, or complete pair identity
when generated operations need those indexes. A simple pair query walks
dense rows. A simple fixed-target query starts at the incoming bucket.
Queries with component terms bind typed columns and their presence before
walking a table. Payload columns are omitted when reachable work only checks
membership. Pair identities contain both generations. A loan compares
addresses within a publication interval, during which the storage cannot move.

Despawn follows the entity's incident edges across relations. Removing an
edge unlinks its indexes, drops a stored payload if required, and repairs
links to a moved last row. The relation cleanup runtime adds two 64-bit heads
per location slot and four links per pair. With cleanup enabled, the GCC
fixture uses 32-byte slots and 72-byte topology rows. The payload stays cold
during most hash probes and during acyclicity traversal. An exclusive
retarget preserves the payload row and changes only incoming links. An
identical endpoint replacement skips graph traversal. General acyclic
additions reuse a worklist and visit each reachable source once.

### Reproduce

```sh
cargo build --release
python3 examples/measure-native.py --relations --hardware --cpu 3 \
    --samples 5 --warmups 2 --build-samples 3 \
    --out target/native-relations-performance 16 4096 65536
python3 examples/measure-native.py --structural --hardware --cpu 3 \
    --samples 5 --warmups 2 --build-samples 3 \
    --out target/native-structural-performance 16 4096 65536
```

Runs used GCC 16.2.1 on an Intel Core Ultra 9 185H. The scripts check
digests, report median and range, and save the generated C and GCC
disassembly. The relation baseline uses the same topology, inputs, and
checks with hand-written C lookup, cleanup dispatch, and reachability loops.
The structural baseline replaces the single retained column's bound move
with a typed copy. Both variants keep the same command stream, checks, and
location repair.

### Relation kernels

| Pairs per relation | Touched by lookup | RECS ns/lookup | Direct C ns/lookup | RECS cycles/lookup | RECS branch misses/lookup | RECS cache misses/lookup |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 16 | 16 | 3.90 | 4.10 | 17.91 | 0.078 | <0.001 |
| 4,096 | 16 | 4.54 | 4.90 | 21.22 | 0.083 | <0.001 |
| 4,096 | 4,096 | 12.21 | 12.24 | 55.25 | 0.615 | 0.001 |
| 65,536 | 16 | 4.01 | 4.10 | 18.37 | 0.045 | <0.001 |
| 65,536 | 65,536 | 16.70 | 17.05 | 73.11 | 0.610 | 0.016 |

One in sixteen lookup requests uses a stale generation. GCC inlines the
pair lookup with a bucket load, two full-handle comparisons per candidate,
and a typed payload load on hit. It emits no call or allocation in that body.
Collision chains and working-set size explain the additional branches and
cache misses. On the 65,536-pair fixture, indexed cleanup of 63 and 65,472
incident edges took 2.75 µs and 0.89 ms in RECS, versus 3.08 µs and 0.99 ms in
direct C. These timings cover the cleanup kernel. An exclusive acyclicity
walk of 65,536 edges took 16.13 ns per edge, versus 16.61 ns in direct C.
The single-edge cleanup samples include timer overhead and cache state from
initialization. Steady lookup, cleanup, and exclusive graph walks made zero
allocation calls.

| Rows | Initial graphs, µs | Allocation calls | RECS GCC build, ms | Direct C build, ms | RECS executable bytes |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 16 | 4.88 | 5 | 222.80 | 242.34 | 28,440 |
| 4,096 | 283.61 | 5 | 263.11 | 279.21 | 355,480 |
| 65,536 | 4,187.10 | 5 | 875.23 | 902.46 | 5,270,680 |

The first benchmark measures initialization of two graphs. The growth helper
allocates contiguous topology and active buckets, clears buckets, and rehashes
existing rows when capacity grows. The initial images are reserved in bulk.
The largest release binary retains both initial topology inputs and location
images. Compiling the same 16-row input after appending 4,096 unused
relation declarations produced byte-identical C.

### Structural publication

| Component rows | RECS migration cycles per add/remove | Direct C cycles per add/remove | RECS first tick | RECS second tick | Allocations, first/second |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 16 | 46.88 | 34.10 | 11.38 µs | 0.45 µs | 13 / 0 |
| 4,096 | 47.66 | 36.10 | 171.70 µs | 56.76 µs | 37 / 0 |
| 65,536 | 51.27 | 40.27 | 2.95 ms | 1.12 ms | 49 / 0 |

The first tick includes binding the new table and the first transitions and
growing the buffers. The second tick reuses them. GCC keeps the indirect
move call and its bound column loads on the migration path. GCC compiles the
direct baseline to typed loads and stores. At 65,536 rows, the generated
variant recorded 0.005 cache misses per add/remove and fewer than 0.001 branch
misses per pair of commands. The RECS and direct builds took about 599 ms and
588 ms and both executables were 1,869,200 bytes.

On 4,096 rows the generated fixture recorded 14.55 cycles per in-place
replacement, 9.07 per absent removal, and 31.41 per despawn. Despawn includes
its single cold batch. The first and second allocation counts were 21 / 0
for replacement, 9 / 0 for absent removal, and 9 in the despawn batch.
Inspect the generated host to see the local pending-command test on the
dynamically empty boundary. The effect-free boundary omits it. The whole
empty-publication tick recorded 7.53 cycles. In the same fixture, ticks with
observed and unobserved global writes recorded 8.53 and 8.27 cycles and made
zero allocation calls. The observed path sets a pending bit and reaches the
compiled consumer. The unobserved path emits only its store.

## Native event batches

The release fixture emits 4,096 `u32` payloads per tick and has two ordered
consumers. Each payload is the row index plus a seed incremented modulo 32.
The direct C fixture uses one fixed-size array, fills it in the same order
and performs two checked `u64` sums in separate passes. Both run 8,000 finite
ticks with a period of 1 ns and produce 67,600,384,000 in each accumulator.

| GCC 16.2.1 at `-O3` | Median wall time | Median GCC build | Executable bytes |
| --- | ---: | ---: | ---: |
| Generated C | 67.0 ms | 217.7 ms | 21,704 |
| Direct C with the same host and a fixed buffer | 39.2 ms | 169.9 ms | 17,264 |

Wall times are medians of six runs after warm-up. Build times are medians of
five builds. Moving growth to a cold helper reduced the generated median
from 84.3 ms to 67.0 ms. In the final assembly, the fill loop loads the
batch pointer once, tests capacity and writes the count and typed payload
per event. Allocation and copying are on cold growth paths. Publication
enqueues one pointer per recipient. The final reader recycles the buffer.
The direct loop has a fixed capacity and makes no queue or reference-count
updates. Hardware counters were unavailable on this host.

## Published changes across archetypes

The fixture starts with 32,768 live rows containing one `u64` set to 1.
Each tick writes the tick index to one row and toggles its tag, moving the
row between two archetypes. A `changed` query adds the matching values to
a checked `u64` sum. The first scan reads every row. Later scans find one
changed row. Run with `--ticks 120000 --tick-period 1ns` and verify the sum
is 7,200,092,767.

The dense variant forces the same emitted query to use its contiguous
branch. Both generated variants build and update the same version index.
The direct C version uses the same finite host, two typed tables and
swap removal. It passes the one dirty row directly to the accumulator
after the first scan because the writer is fixed in this fixture.

| GCC 16.2.1 at `-O3` | Median wall time | Median GCC build | Executable bytes |
| --- | ---: | ---: | ---: |
| Generated C | 14.5 ms | 436.4 ms | 32,696 |
| Generated C with the dense branch forced | 634.6 ms | 365.9 ms | 32,696 |
| Direct C with the same finite host | 2.0 ms | 167.1 ms | 17,128 |

Wall times are medians of seven interleaved runs after warm-up. Build
times are medians of five builds. The generated point write reuses the
component lookup to bind its version column and row. The release
assembly inlines this binding and the pending-write test. The query
checks each matching table's newest version before entering its rows.
Heap links are implicit in the index, and the sparse branch descends
only into newer subtrees. Moving a published row may sift its entry in
both indexes. Allocation occurs on cold growth paths. Hardware
performance counters were unavailable.

## Native ready schedule and state hooks

Run on Linux x86-64 with GCC 16.2.1 at `-O3`, pinned to CPU 4 of an Intel
Core Ultra 9 185H. Compare the generated C from `693e5dc` and from the
current compiler. Use `--tick-period 1ns` and take the median of seven
interleaved runs after two warm-ups. Verify the result printed at shutdown.

For ready work, declare three mutable `u64` globals `idle`, `pulse` and
`total` initialized to zero. Declare `Produce` to increment `pulse`,
then 4,096 empty systems with `when changed idle`, then
`Count when changed pulse after Produce` to increment `total`.
Only `Count` is ready after the first tick. Run 2,000,000 ticks and
check that `total` equals 2,000,000.

| Ready bitmap | Median ns/tick | GCC build median of three | Executable bytes |
| --- | ---: | ---: | ---: |
| Flat | 23.06 | 10.19 s | 356,816 |
| Summary with shared clear | 3.90 | 9.31 s | 356,896 |

In a separate instrumented run, the second and third ticks dispatched
one slot each. The flat bitmap read 65 words per tick. The summary
bitmap read two leaf words and two summary words. GCC inlines the
search with bit scans and emits a shared clear helper for large
schedules. The helper tests whether the cleared word became empty
before updating the summary. Schedules of up to eight words keep
the flat bitmap.

For hooks, alternate two variants of one machine on every tick and
count entries into the second variant. For the empty route, declare
that hook on a third variant that is never entered. Run 10,000,000 ticks
and check for 5,000,000 and zero hooks respectively.

| State hook workload | Before, ns/tick | After, ns/tick | GCC build before → after | Executable bytes before → after |
| --- | ---: | ---: | ---: | ---: |
| Hook runs on alternate ticks | 8.92 | 7.96 | 142.7 → 93.6 ms | 21,888 → 17,528 |
| Empty exit and entry routes | 8.69 | 7.95 | 104.3 → 94.2 ms | 21,896 → 17,528 |

GCC build times are medians of five builds. The optimized single-machine
code selects the variant and inlines the hook body in this fixture.
The previous GCC output used indirect calls for route selection and
hook dispatch. Multi-machine waves still merge the affected routes
by compiled hook rank.

## Phase 2 and 3 release checks

Run the existing matched workloads with the following commands. The
samples use GCC 16.2.1 and CPU 4 of the same host.

```sh
python3 examples/measure-native.py 32 65536 --cpu 4 --samples 7 --warmups 2 --build-samples 3 --hardware
python3 examples/measure-native.py 4096 --cpu 4 --samples 7 --warmups 2 --build-samples 3 --structural --hardware
python3 examples/measure-native.py 8192 --cpu 4 --samples 7 --warmups 2 --build-samples 3 --relations --hardware
```

| Workload | RECS median | Matched native median |
| --- | ---: | ---: |
| Dense read, 65,536 rows | 0.654 ns/row | 0.663 ns/row |
| Dense write, 65,536 rows | 0.279 ns/row | 0.239 ns/row |
| Mixed dynamic assignment, 65,536 rows | 1.775 ns/attempt | 1.736 ns/attempt |
| Repeated structural migration, 4,096 rows | 18.97 ns/command | 14.95 ns/command |
| Relation lookup, 8,192 pairs | 12.61 ns/lookup | 12.71 ns/lookup |

The dense GCC loop reads a typed column with no per-row route. The
structural command loop still checks the handle generation and table,
tests destination capacity, and executes the bound move plan. The
dynamic migration case recorded 37 allocation calls on the first tick
and zero on the second. Empty structural publications took a median
of 1.96 ns/tick with zero allocation calls. The matched dense and
structural runs collected hardware counters through the benchmark harness.

The 32,768-row changed fixture above was repeated with a writer whose
handle is statically known. Each variant returned 7,200,092,767 at tick
120,000. Instrumenting the candidate branch in isolation counted
32,768, 1 and 1 candidates on the first three ticks with sparse traversal
enabled. Forcing dense traversal gave 32,768, 1 and 32,768. The second
tick's changed row alone occupied its matching table. Median times were
3.54 ms for the sparse run and 598.61 ms for the forced dense run.

### Single-timer cadence groups

Compare against `80c50c7` on CPU 4 of the Core Ultra 9 185H with GCC
16.2.1 at `-O3`. Each fixture declares `mut total = 0u64;` and a system
`every 4ns` that increments it. The guarded fixture pauses at frame
numbers congruent to 8 modulo 16 and resumes at 12. Run 16,000,000
virtual frames per sample and print the counter in `Shutdown`. Verify
4,000,000, 128,000,000 and 2,000,000 steps respectively. Take the median
of seven interleaved pairs after two warm-up pairs.

| Fixture and frame period | Before (ns/frame) | After (ns/frame) |
| --- | ---: | ---: |
| Always active, `1ns` | 2.483 | 1.791 |
| Always active, `32ns` | 12.136 | 7.924 |
| State guard, `1ns` | 2.770 | 2.573 |

Median GCC compile and link time across five runs changed from 130.38 to
128.48 ms for the always-active fixture and from 143.43 to 132.70 ms for
the guarded fixture. Executable sizes changed from 21,592 to 17,384 bytes
and from 22,216 to 22,144 bytes respectively. GCC emits direct timer
accesses for both fixtures. The always-active loop has no active flag
test or deadline recheck after work. The guarded loop retains both
checks so publication can disable or restart the timer. The budget
and deadline overflow checks remain in both paths.

The matched commands above were also rerun on this revision. Dense
reads took 0.782 vs 0.783 ns/row (direct Rust), and writes took 0.458
vs 0.377 ns/row. Mixed dynamic assignment took 2.825 vs 2.671 ns/attempt.
At 8,192 pairs, relation lookup took 28.94 vs 29.01 ns/lookup (direct C).
Repeated migration took 23.98 vs 18.14 ns/command (direct C), with no
allocation on the second tick. The GCC migration code still dispatches
retained column moves through bound function pointers. These are paired
measurements within the same run. Absolute timings vary across runs.

### Sparse projection reactions

The inventory fixture uses 32,768 rows with `Item(count: u32)` and
`Text(value: string)`. Its projection formats three copies of the count
separated by colons. A point write increments the first count on every
frame. A reaction observes its label and stores it in `Text`. The C
reference formats and updates the same row directly. All variants produce
`33023:256:256:256` after 256 virtual frames.

GCC 16.2.1 at `-O3`, CPU 4 of the Core Ultra 9 185H, seven interleaved
samples after two warm-up pairs. Timing starts after the first frame.

| Path | Median time per frame | Median GCC build | Executable size |
| --- | ---: | ---: | ---: |
| Dense observation and dispatch with fixed input checks | 225.29 µs | 361.40 ms | 1,857,248 bytes |
| Sparse observation and dispatch | 74.93 ns | 361.08 ms | 1,857,568 bytes |
| Direct C with per-row string ownership | 64.70 ns | 31.16 ms | 16,544 bytes |

Separate counters recorded 32,768 observed and 32,768 candidate rows
per steady frame on the dense path. The sparse path examined one row
for observation and one for dispatch. It retains three fixed arrays
with one dirty index, one ready index, and one dirty flag per row.
GCC emits indexed loads for both traversals, a typed projection refresh,
and the string equality and ownership work. The measured specialization
requires a single fixed table with contiguous handles and row-local
projection inputs. Hardware counters were unavailable in this run.
