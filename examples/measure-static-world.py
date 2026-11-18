import os
import re
import statistics
import subprocess
import time
from pathlib import Path

import argparse

FLAGS = [
    "-std=c11", "-march=x86-64", "-mtune=generic", "-O3", "-fno-fast-math",
    "-ffp-contract=off", "-fexcess-precision=standard", "-fno-math-errno",
]

INITIALIZATION_HARNESS = r"""
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <time.h>
static uint64_t now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC_RAW, &t);
    return UINT64_C(1000000000) * t.tv_sec + t.tv_nsec;
}
int main(int argc, char **argv) {
    (void)argc;
    size_t touched = strtoull(argv[2], NULL, 10);
    uint64_t input = strtoull(argv[1], NULL, 10);
    uint64_t begin = now();
    construct();
    __asm__ __volatile__("" ::: "memory");
    uint64_t ready = now();
    uint64_t sum = 0;
    for (size_t i = 0; i < touched; ++i) {
        w0_c0[i].m0 += input;
        sum += w0_c0[i].m0 + w0_c0[i].m1;
    }
    __asm__ __volatile__("" ::: "memory");
    uint64_t finish = now();
    struct rusage usage;
    getrusage(RUSAGE_SELF, &usage);
    unsigned peak = 0;
    FILE *status = fopen("/proc/self/status", "r");
    if (status != NULL) {
        char line[256];
        while (fgets(line, sizeof line, status) != NULL) {
            if (sscanf(line, "VmHWM: %u kB", &peak) == 1) break;
        }
        fclose(status);
    }
    printf("%llu %llu %llu %ld %u\n", (unsigned long long)sum,
        (unsigned long long)(ready - begin), (unsigned long long)(finish - begin),
        usage.ru_minflt, peak);
}
"""

def stats(values):
    return "/".join(str(round(value)) for value in (statistics.median(values), min(values), max(values)))

def command(argv):
    start = time.perf_counter_ns()
    subprocess.run(argv, check=True, stdout=subprocess.DEVNULL)
    return (time.perf_counter_ns() - start) / 1e6

def build(root, tag, code):
    path = root / f"{tag}.c"
    obj = path.with_suffix(".o")
    binary = path.with_suffix("")
    path.write_text(code)
    gcc_ms = command(["gcc", *FLAGS, "-c", path, "-o", obj])
    link_ms = command(["gcc", obj, "-lm", "-o", binary])
    sections = {}
    for line in subprocess.check_output(["size", "-A", obj], text=True).splitlines():
        if line.startswith((".text", ".data", ".bss", ".rodata")):
            name, size, _ = line.split()
            sections[name] = int(size)
    return binary, (round(gcc_ms, 2), round(link_ms, 2), path.stat().st_size,
                    obj.stat().st_size, binary.stat().st_size, sections)


def kernel_input(path):
    code, count = re.subn(r"^int main\(", "static int delivery_main(",
                          path.read_text(), flags=re.M)
    assert count == 1, path
    return code


def paired(variants, samples, arguments, check):
    results = {name: [] for name in variants}
    for sample in range(samples + 3):
        order = list(variants)
        if sample % 2:
            order.reverse()
        paired_value = None
        for name in order:
            start = time.perf_counter_ns()
            output = subprocess.check_output([variants[name][0], *arguments], text=True)
            wall = time.perf_counter_ns() - start
            observed, values = check(output)
            if paired_value is None:
                paired_value = observed
            assert paired_value == observed, (name, paired_value, observed)
            if sample >= 3:
                results[name].append((wall, *values))
    return results


def initialization(args):
    for n in args.sizes:
        tag = f"init-{n}"
        source = args.out / f"{tag}.ecs"
        native = args.out / f"{tag}.generated.c"
        with source.open("w") as file:
            file.write("struct Numeric(x: u64, y: u64)\n")
            for i in range(n):
                file.write(f"e{i} {{ Numeric: {{{i + 17}u64, {3 * i + 29}u64}} }}\n")
            file.write("mut sum: u64 = 0;\nsystem Start in Startup { for n: Numeric { sum = n.x; n.x = sum; } }\n")
        emit_ms = command([args.recs, "build", source, "--emit=c", "-o", native])
        body = kernel_input(native)
        col = re.search(r"static recs_r0 w0_c0\[\d+\] = \{\n(.*?)\n\};", body, re.S)
        assert col, native
        value = col[1].splitlines()[0].strip().removesuffix(",")
        print(tag, "C emission ms", round(emit_ms, 2), flush=True)
        for repeated in (True, False):
            variants = {}
            group = f"{tag}-{'repeated' if repeated else 'distinct'}"
            for variant in ("image", "materialize"):
                if variant == "image":
                    column = col[0]
                    if repeated:
                        column = f"static recs_r0 w0_c0[{n}] = {{\n" + f"    {value},\n" * n + "};"
                    replacement = column + "\nstatic void construct(void) {}"
                elif repeated:
                    replacement = (
                        f"static recs_r0 w0_c0[{n}];\n"
                        f"static const recs_r0 initial = {value};\n"
                        f"static void construct(void) {{"
                        f" for (size_t i = 0; i < {n}; ++i) w0_c0[i] = initial; }}"
                    )
                else:
                    replacement = (
                        col[0].replace("static recs_r0 w0_c0", "static const recs_r0 initial", 1)
                        + f"\nstatic recs_r0 w0_c0[{n}];\n"
                        + "static void construct(void) { memcpy(w0_c0, initial, sizeof initial); }"
                    )
                code = body[:col.start()] + replacement + body[col.end():]
                variants[variant] = build(
                    args.out, f"{group}-{variant}",
                    "#define _GNU_SOURCE\n#include <string.h>\n" + code + INITIALIZATION_HARNESS,
                )
                print(group, variant, "gcc/link ms, C/object/exe bytes, sections", variants[variant][1], flush=True)
            for touched in sorted({min(n, 8), n}):
                expected = touched * 47 + (0 if repeated else 2 * touched * (touched - 1))

                def check(output):
                    total, *values = map(int, output.split())
                    assert total == expected, (total, expected)
                    return total, values

                data = paired(variants, args.samples, ["1", str(touched)], check)
                for name, values in data.items():
                    print(group, name, touched, "process/init/first-touch ns, minor faults, VmHWM KiB",
                          *(stats(column) for column in zip(*values)), flush=True)

KERNEL_SOURCE = """
empty {}
mut delta: f64 = 1.0;
mut selection: entity = e0;
fn scan() { for d: Data { d.x += delta; } }
fn optional() {
    for d: Data, b: ?Bonus {
        if let extra = b { d.x += extra.value; }
        else { d.x += delta; }
    }
}
fn proved() { if let d = e0[Data] { d.x += delta; } }
fn dynamic(e: entity) { if let d = e[Data] { d.x += delta; } }
fn assignment(e: entity) { if let d = e[Data] { d.x = delta; } }
system Start in Startup {
    scan(); optional(); proved(); dynamic(selection); assignment(selection);
}
"""

KERNEL_HARNESS = r"""
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <linux/perf_event.h>
#include <sys/ioctl.h>
#include <sys/syscall.h>
#include <unistd.h>
static int open_counters(void) {
    const uint64_t events[] = {
        PERF_COUNT_HW_CPU_CYCLES, PERF_COUNT_HW_BRANCH_MISSES, PERF_COUNT_HW_CACHE_MISSES,
    };
    int leader = -1;
    for (size_t i = 0; i < sizeof events / sizeof events[0]; ++i) {
        struct perf_event_attr event = {
            .type = PERF_TYPE_HARDWARE,
            .size = sizeof event,
            .config = events[i],
            .disabled = i == 0,
            .exclude_kernel = true,
            .exclude_hv = true,
            .read_format = PERF_FORMAT_GROUP | PERF_FORMAT_TOTAL_TIME_ENABLED | PERF_FORMAT_TOTAL_TIME_RUNNING,
        };
        int fd = syscall(SYS_perf_event_open, &event, 0, -1, leader, 0);
        if (fd == -1) return -1;
        if (i == 0) leader = fd;
    }
    return leader;
}

static uint64_t now(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC_RAW, &t);
    return UINT64_C(1000000000) * t.tv_sec + t.tv_nsec;
}
static uint64_t fold(uint64_t hash, const recs_r0 *column, size_t rows) {
    for (size_t i = 0; i < rows; ++i) {
        uint64_t bits;
        memcpy(&bits, &column[i].m0, sizeof bits);
        hash = (hash ^ bits) * UINT64_C(1099511628211);
    }
    return hash;
}
int main(int argc, char **argv) {
    (void)argc;
    size_t loops = strtoull(argv[2], NULL, 10);
    DELTA = strtod(argv[3], NULL);
    uint32_t seed = strtoul(argv[4], NULL, 10);
    uint64_t handles[2048];
    for (unsigned i = 0; i < 2048; ++i) {
        seed = UINT32_C(1664525) * seed + UINT32_C(1013904223);
        switch (seed >> 28) {
            case 0: handles[i] = UINT64_C(2) << 32; break;
            case 1: handles[i] = (UINT64_C(1) << 32) | ROWS; break;
            case 2: handles[i] = (UINT64_C(1) << 32) | (ROWS + 1); break;
            default: handles[i] = (UINT64_C(1) << 32) | ((seed >> 4) % ROWS); break;
        }
    }
    CONSTRUCT
    const int counters = open_counters();
    if (counters >= 0)
        ioctl(counters, PERF_EVENT_IOC_ENABLE, PERF_IOC_FLAG_GROUP);
    uint64_t begin = now();
    switch (atoi(argv[1])) {
        case 0: for (size_t i = 0; i < loops; ++i) scan(); break;
        case 1: for (size_t i = 0; i < loops; ++i) optional(); break;
        case 2: for (size_t i = 0; i < loops; ++i) proved(); break;
        case 3: for (size_t i = 0; i < loops; ++i) dynamic(handles[i & 2047]); break;
        case 4: for (size_t i = 0; i < loops; ++i) assignment(handles[i & 2047]); break;
        case 5: for (size_t i = 0; i < loops; ++i) dynamic(handles[0]); break;
        default: return 2;
    }
    __asm__ __volatile__("" ::: "memory");
    uint64_t elapsed = now() - begin;
    uint64_t counts[6] = {0};
    if (counters >= 0) {
        ioctl(counters, PERF_EVENT_IOC_DISABLE, PERF_IOC_FLAG_GROUP);
        if (read(counters, counts, sizeof counts) != sizeof counts || counts[0] != 3
            || counts[2] < counts[1] - counts[1] / 20) {
            memset(counts, 0, sizeof counts);
        }
    }
    uint64_t digest = fold(UINT64_C(14695981039346656037), w0_c0, FIRST_ROWS);
    FOLD_SECOND
    printf("%llu %llu %llu %llu %llu\n", (unsigned long long)digest,
        (unsigned long long)elapsed, (unsigned long long)counts[3],
        (unsigned long long)counts[4], (unsigned long long)counts[5]);
}
"""


def kernel_wrappers(n, mixed, variant):
    names = ("scan", "optional", "proved", "dynamic", "assignment")
    transition = [
        "void", "void", "void", "uint64_t entity", "uint64_t entity",
    ]
    if variant != "direct":
        # Two components, n entities, one empty entity and two globals.
        bodies = [f"f{n + 5 + i}({'entity' if i >= 3 else ''});" for i in range(5)]
    else:
        count = n // 2 if mixed else n
        first = f"for (size_t i = 0; i < {count}; ++i) w0_c0[i].m0 += DELTA;"
        second = f"for (size_t i = 0; i < {count}; ++i) w1_c0[i].m0 += "
        scan = first + (f"\n    {second}DELTA;" if mixed else "")
        optional = first + (f"\n    {second}w1_c1[i].m1;" if mixed else "")
        route = """uint64_t slot = entity - (UINT64_C(1) << 32);
    if (slot >= ROWS + 1) return;
    recs_r0 *item;
    switch (recs_locations[slot].table) {
        case 0: item = &w0_c0[recs_locations[slot].row]; break;
        case 1: item = &w1_c0[recs_locations[slot].row]; break;
        default: return;
    }
    """ if mixed else """uint64_t row = entity - (UINT64_C(1) << 32);
    if (row >= ROWS) return;
    recs_r0 *item = &w0_c0[row];
    """
        bodies = [scan, optional, "w0_c0[0].m0 += DELTA;", route + "item->m0 += DELTA;",
                  route + "item->m0 = DELTA;"]
    return "\n".join(
        f"static __attribute__((noipa)) void {name}({param}) {{\n    {body}\n}}"
        for name, param, body in zip(names, transition, bodies)
    )


def kernels(args):
    for n in args.sizes:
        if n < 2 or n % 2:
            raise ValueError("kernel sizes must be even and at least two")
        for mixed in (False, True):
            tag = f"kernels-{'mixed' if mixed else 'dense'}-{n}"
            source = args.out / f"{tag}.ecs"
            native = args.out / f"{tag}.generated.c"
            with source.open("w") as file:
                file.write("struct Data(x: f64 = 1.0)\nstruct Bonus(value: f64 = 2.0)\n")
                for i in range(n):
                    extra = " Bonus" if mixed and i % 2 else ""
                    file.write(f"e{i} {{ Data{extra} }}\n")
                file.write(KERNEL_SOURCE)
            emit_ms = command([args.recs, "build", source, "--emit=c", "-o", native])
            body = kernel_input(native)
            print(tag, "C emission ms", round(emit_ms, 2), flush=True)
            inputs = {"recs": body, "direct": body}
            if args.shared_recs:
                unshared = args.out / f"{tag}.shared.generated.c"
                shared_ms = command([args.shared_recs, "build", source, "--emit=c", "-o", unshared])
                inputs["shared"] = kernel_input(unshared)
                print(tag, "shared C emission ms", round(shared_ms, 2), flush=True)
            variants = {}
            for variant, body in inputs.items():
                code = kernel_wrappers(n, mixed, variant) + KERNEL_HARNESS
                replacements = {
                    "FIRST_ROWS": str(n // 2 if mixed else n),
                    "ROWS": str(n),
                    "FOLD_SECOND": f"digest = fold(digest, w1_c0, {n // 2});" if mixed else "",
                    "DELTA": f"g{n + 3}",
                    "CONSTRUCT": "recs_world_init();" if "static void recs_world_init(void)" in body else "",
                }
                for key, value in replacements.items():
                    code = code.replace(key, value)
                binary, metrics = build(args.out, f"{tag}-{variant}", "#define _GNU_SOURCE\n" + body + code)
                variants[variant] = (binary, metrics)
                print(tag, variant, "gcc/link ms, C/object/exe bytes, sections", metrics, flush=True)
                disassembly = subprocess.check_output(["objdump", "-drwC", binary], text=True)
                binary.with_suffix(".asm").write_text(disassembly)
            names = ["scan", "optional", "proved", "dynamic mixed", "assignment", "dynamic predictable"]
            for index, name in enumerate(names):
                loops = max(10, 3_000_000 // n) if index < 2 else 800_000
                work = n * loops if index < 2 else loops

                def check(output):
                    digest, *values = map(int, output.split())
                    return digest, values

                data = paired(variants, args.samples, [str(index), str(loops), "0.5", "541"], check)
                for variant, result in data.items():
                    def spread(samples):
                        row = [value / work for value in samples]
                        return "/".join(f"{value:.3f}" for value in (statistics.median(row), min(row), max(row)))

                    timings, cycles, branch, cache = zip(*(values[1:] for values in result))
                    hardware = (
                        " | counters unavailable" if not all(cycles)
                        else f" | cycles {spread(cycles)} branch-miss {spread(branch)} cache-miss {spread(cache)}"
                    )
                    print(tag, variant, name, "ns/op", spread(timings), hardware, flush=True)



POINT_HARNESS = r"""
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

static uint64_t point_now(void) {
    struct timespec time;
    clock_gettime(CLOCK_MONOTONIC_RAW, &time);
    return UINT64_C(1000000000) * time.tv_sec + time.tv_nsec;
}

int main(int argc, char **argv) {
    (void)argc;
    uint32_t seed = strtoul(argv[1], NULL, 10);
    bool mixed = argv[2][0] == '1';
    BENCH_DELTA = strtod(argv[3], NULL);
    uint64_t handles[8192];
    for (size_t i = 0; i < 8192; ++i) {
        seed = UINT32_C(1664525) * seed + UINT32_C(1013904223);
        uint64_t generation = (seed >> 28) == 0 ? 2 : 1;
        handles[i] = (generation << 32) | ((seed >> 4) % POINT_ROWS);
    }
    uint64_t begin = point_now();
    if (mixed) {
        for (size_t i = 0; i < 1000000; ++i) BENCH_UPDATE(handles[i & 8191]);
    } else {
        for (size_t i = 0; i < 1000000; ++i) BENCH_UPDATE(UINT64_C(4294967297));
    }
    uint64_t elapsed = point_now() - begin;
    double sum = 0;
    for (size_t i = 0; i < POINT_ROWS / 2; ++i) sum += w1_c0[i].m0;
    printf("%.1f %llu\n", sum, (unsigned long long)elapsed);
}
"""


def point_updates(args):
    for n in args.sizes:
        if n < 4 or n % 2:
            raise ValueError("point sizes must be even and at least four")
        source = args.out / f"point-{n}.ecs"
        with source.open("w") as file:
            file.write("struct Data(x: f64 = 1.0)\n")
            for i in range(n):
                file.write(f"e{i} {{ {'Data' if i % 2 else ''} }}\n")
            file.write("mut delta: f64 = 1.0;\nmut selected: entity = e1;\n"
                       "fn update(e: entity) { if let d = e[Data] { d.x += delta; } }\n"
                       "system Start in Startup { update(selected); }\n")
        update = f"f{n + 3}"
        witness = (POINT_HARNESS.replace("BENCH_UPDATE", update)
                   .replace("BENCH_DELTA", f"g{n + 1}").replace("POINT_ROWS", str(n)))
        variants = {}
        for variant, compiler in (("recs", args.recs), ("baseline", args.baseline_recs)):
            if compiler is None:
                continue
            tag = f"point-{n}-{variant}"
            native = args.out / f"{tag}.generated.c"
            emission_ms = command([compiler, "build", source, "--emit=c", "-o", native])
            body = kernel_input(native).replace(f"static void {update}(",
                                                f"static __attribute__((noipa)) void {update}(")
            variants[variant] = build(args.out, tag, "#define _GNU_SOURCE\n" + body + witness)
            binary, metrics = variants[variant]
            binary.with_suffix(".asm").write_text(
                subprocess.check_output(["objdump", "-drwC", binary], text=True))
            print(tag, "C emission ms", round(emission_ms, 2), "build", metrics, flush=True)
        seed = 541
        hits = []
        for _ in range(8192):
            seed = (1664525 * seed + 1013904223) & ((1 << 32) - 1)
            hits.append((seed >> 28) != 0 and ((seed >> 4) % n) % 2 == 1)
        batches, tail = divmod(1_000_000, len(hits))
        for mixed, accepted in enumerate((1_000_000, batches * sum(hits) + sum(hits[:tail]))):
            expected = n / 2 + accepted / 2

            def check(output):
                total, elapsed = output.split()
                assert float(total) == expected, (total, expected)
                return total, [int(elapsed)]

            data = paired(variants, args.samples, ["541", str(mixed), "0.5"], check)
            for variant, samples in data.items():
                per_op = [sample[1] / 1_000_000 for sample in samples]
                workload = "mixed" if mixed else "predictable"
                print(f"point-{n}", variant, workload, "ns/op",
                      "/".join(f"{value:.3f}" for value in
                               (statistics.median(per_op), min(per_op), max(per_op))), flush=True)


def main():
    parser = argparse.ArgumentParser(description="Compare GCC static-world initialization and kernels.")
    parser.add_argument("scenario", choices=["initialization", "kernels", "point"])
    parser.add_argument("sizes", metavar="ROWS", type=int, nargs="+")
    parser.add_argument("--samples", type=int, default=20)
    parser.add_argument("--cpu", type=int, default=min(os.sched_getaffinity(0)))
    parser.add_argument("--recs", type=Path, default=Path("target/release/recs"))
    parser.add_argument("--shared-recs", type=lambda path: Path(path).resolve(),
                        help="Alternate compiler built with small scan specialization disabled")
    parser.add_argument("--baseline-recs", type=lambda path: Path(path).resolve(),
                        help="Alternate compiler for paired point updates")
    parser.add_argument("--out", type=Path, default=Path("target/static-world-measure"))
    args = parser.parse_args()
    args.recs = args.recs.resolve()
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=True)
    os.sched_setaffinity(0, {args.cpu})
    print("CPU", args.cpu, "samples", args.samples, "GCC", subprocess.check_output(["gcc", "-dumpfullversion"], text=True).strip(), flush=True)
    {"initialization": initialization, "kernels": kernels, "point": point_updates}[args.scenario](args)


if __name__ == "__main__":
    main()
