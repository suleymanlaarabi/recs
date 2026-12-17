"""Measure the city on the virtual clock and a deterministic lane traversal.

Run from the project root after cargo build --release. Pin this script with
taskset for comparisons. The isolated kernel exercises point access and
transfers without rendering, queuing or traffic lights.
"""
import argparse
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time

LANES = 482


def scene(count):
    roads = [
        f"r{i} {{ Lane: {{r{(i + 197) % LANES}}} Geometry: {{{32 + 32 * (i % 7 == 0)}}} }}"
        for i in range(LANES)
    ]
    return "\n".join([
        "struct Lane(next: entity)",
        "struct Geometry(length: f32)",
        "struct Car(road: entity, s: f32)",
        *roads,
        "tag Active()",
        "control {}",
        "system Init in Startup { control.add(Active); }",
        f"fleet {{ for i in 0..{count} {{ _ {{ Car: {{r0, (i % 32) as f32}} }} }} }}",
        """system Drive {
    for &mut car: Car {
        if let lane = car.road[Lane] {
            if let g = car.road[Geometry] {
                car.s += 0.25;
                if car.s >= g.length { car.s -= g.length; car.road = lane.next; }
            }
        }
    }
}
system Report in Shutdown {
    mut total: f64 = 0;
    for car: Car { total += car.s as f64; }
    println((total * 4) as u64);
}""",
    ])


NATIVE = r"""
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
typedef struct { uint64_t road; float s; } Car;
static Car cars[COUNT];
static uint64_t next[LANES];
static float length[LANES];
int main(int argc, char **argv) {
    unsigned ticks = atoi(argv[1]);
    for (unsigned i = 0; i < LANES; ++i) {
        next[i] = (1ULL << 32) | ((i + 197) % LANES);
        length[i] = i % 7 ? 32 : 64;
    }
    for (unsigned i = 0; i < COUNT; ++i)
        cars[i] = (Car){1ULL << 32, i % 32};
    while (ticks--) {
        for (unsigned i = 0; i < COUNT; ++i) {
            Car *car = &cars[i];
            uint64_t lane = car->road - (1ULL << 32);
            if (lane >= LANES) continue;
            car->s += 0.25f;
            if (car->s >= length[lane]) {
                car->s -= length[lane];
                car->road = next[lane];
            }
        }
    }
    double sum = 0;
    for (unsigned i = 0; i < COUNT; ++i) sum += cars[i].s;
    printf("%llu\n", (unsigned long long)(sum * 4));
}
"""


def sample(command):
    start = time.perf_counter_ns()
    with subprocess.Popen(command, stdout=subprocess.PIPE) as p:
        output = p.stdout.read()
        _, status, usage = os.wait4(p.pid, 0)
        p.returncode = os.waitstatus_to_exitcode(status)
        if p.returncode:
            raise SystemExit(f"Command failed with status {p.returncode}: {command}")
    return output, (time.perf_counter_ns() - start) / 1e6, usage.ru_maxrss / 1024


def benchmark(root, args, source, count, ticks):
    flags = ["--ticks", str(ticks), "--tick-period", "40ms"]
    commands = {}
    for key, compiler, input_path in [
        ("baseline", args.baseline_compiler, source if count else args.baseline_city),
        ("RECS", args.compiler, source),
    ]:
        if not compiler:
            continue
        exe = root / key
        if not exe.exists() or count:
            _, build, _ = sample([compiler, "build", input_path, "-O3", "-o", exe])
            print(f"{count or 'city'} {key} build {build:.1f} ms  {exe.stat().st_size} B", flush=True)
        commands[key] = [exe, *flags]
    if count:
        native = root / "native"
        subprocess.run(["gcc", "-O3", "-std=c11", "-march=x86-64", "-mtune=generic",
                        "-ffp-contract=off", "-fno-fast-math", "-fexcess-precision=standard",
                        "-fno-math-errno", f"-DCOUNT={count}", f"-DLANES={LANES}",
                        "-x", "c", "-", "-o", native], input=NATIVE.encode(), check=True)
        commands["C"] = [native, str(ticks)]
    times = {key: [] for key in commands}
    peak = dict.fromkeys(commands, 0)
    for i in range(args.samples + 1):
        results = set()
        for key in (commands if i % 2 else reversed(commands)):
            output, ms, memory = sample(commands[key])
            results.add(output)
            if i:
                times[key].append(ms)
                peak[key] = max(peak[key], memory)
        if len(results) != 1:
            raise SystemExit(f"Different checksums for {count} vehicles: {results}")
    print(f"{count or 'city'}  {ticks} ticks  " + "  ".join(
        f"{key} {statistics.median(values):.2f} ms ({peak[key]:.1f} MiB peak)"
        for key, values in times.items()), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", default="target/release/recs")
    parser.add_argument("--city", default="main.ecs")
    parser.add_argument("--baseline-compiler")
    parser.add_argument("--baseline-city", default="main.ecs")
    parser.add_argument("--samples", type=int, default=7)
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        for ticks in [0, 300]:
            benchmark(root, args, args.city, 0, ticks)
        for count in [614, 6140, 61400]:
            source = root / "fleet.ecs"
            source.write_text(scene(count))
            benchmark(root, args, source, count, max(1000, 30_000_000 // count))


if __name__ == "__main__":
    main()
