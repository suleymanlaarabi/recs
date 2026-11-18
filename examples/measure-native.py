"""Compare generated RECS and direct Rust on generic Linux x86-64."""

import argparse
import os
from pathlib import Path
import statistics
import struct
import subprocess
import tempfile
import time

SUPPORT = Path(__file__).resolve().with_name("native-performance")
C_FLAGS = [
    "-std=c11", "-march=x86-64", "-mtune=generic", "-O3", "-fno-fast-math",
    "-ffp-contract=off", "-fexcess-precision=standard", "-fno-math-errno",
]
RUST_FLAGS = [
    "--edition=2024", "--crate-type=lib", "--emit=obj", "-Copt-level=3",
    "-Ctarget-cpu=x86-64", "-Cpanic=abort", "-Crelocation-model=pic",
]
DELTA = 0.5
SEED = 541
HANDLE_COUNT = 2048
MASK = (1 << 64) - 1
KERNELS = {
    "read": ("seed: f64", "f64",
             "mut sum = seed; for d: Data { sum += d.x; } return sum;", "read(seed);"),
    "write": ("", "", "for d: Data { d.x += delta; }", "write();"),
    "optional": ("", "", """
        for d: Data, b: ?Bonus {
            if let extra = b { d.x += extra.value; } else { d.x += delta; }
        }""", "optional();"),
    "proved_update": ("", "", "if let d = e0[Data] { d.x += delta; }", "proved_update();"),
    "proved_assign": ("", "", "if let d = e0[Data] { d.x = delta; }", "proved_assign();"),
    "dynamic_update": ("e: entity", "", "if let d = e[Data] { d.x += delta; }",
                       "dynamic_update(selection);"),
    "dynamic_assign": ("e: entity", "", "if let d = e[Data] { d.x = delta; }",
                       "dynamic_assign(selection);"),
}
MODES = (
    "init", "read", "write", "optional", "proved_update", "proved_assign",
    "dynamic_update", "dynamic_assign", "predictable_update",
)


def command(args):
    """Capture wall time and Linux wait4 peak RSS for each subprocess."""
    args = list(map(str, args))
    with tempfile.TemporaryFile() as output:
        actions = [(os.POSIX_SPAWN_DUP2, output.fileno(), 1)]
        start = time.perf_counter_ns()
        pid = os.posix_spawnp(args[0], args, os.environ, file_actions=actions)
        _, status, usage = os.wait4(pid, 0)
        elapsed = time.perf_counter_ns() - start
        if status:
            raise subprocess.CalledProcessError(os.waitstatus_to_exitcode(status), args)
        output.seek(0)
        return elapsed, usage.ru_maxrss, output.read().decode()


def spread(items, unit=1):
    return "/".join(f"{value / unit:.3f}" for value in
                    (statistics.median(items), min(items), max(items)))


def disassemble(binary):
    binary.with_name(binary.name + ".asm").write_text(command(["objdump", "-drwC", binary])[2])


def build_pair(args, stem, generated, rust_source, harness=None, rust_cfg=()):
    shared_obj = args.out / f"{stem}.harness.o"
    if harness:
        command(["gcc", *C_FLAGS, *harness, "-o", shared_obj])
    variants = {}
    build_timings = {"recs": [], "rust": []}
    for sample in range(args.build_samples + 1):
        for name in order(build_timings, sample):
            variant = f"{stem}.{name}"
            obj = args.out / f"{variant}.o"
            binary = args.out / variant
            c = generated if name == "recs" else generated.with_name(f"{stem}.rust-host.c")
            compile_steps = []
            sources = []
            objects = []
            if name == "rust":
                rust_obj = obj if harness else args.out / f"{stem}.rust-impl.o"
                compile_steps.append(command(
                    ["rustc", *RUST_FLAGS, *rust_cfg, rust_source, "-o", rust_obj]
                ))
                sources.append(rust_source)
                objects.append(rust_obj)
            if name == "recs" or not harness:
                compile_steps.append(command(["gcc", *C_FLAGS, "-c", c, "-o", obj]))
                sources.append(c)
                objects.append(obj)
            link = command(["gcc", *objects, *([shared_obj] if harness else []),
                            "-lm", "-o", binary])
            build_timings[name].append((sum(step[0] for step in compile_steps),
                                        max(step[1] for step in compile_steps), link[0]))
            variants[name] = binary, sources, objects
    for name, (binary, sources, objects) in variants.items():
        elapsed, peak, link = zip(*build_timings[name][1:])
        sizes = [sum(path.stat().st_size for path in group)
                 for group in (sources, objects, [binary])]
        print(stem, name, "build ms median/min/max", spread(elapsed, 1e6),
              "peak KiB", spread(peak), "link ms", spread(link, 1e6),
              "bytes", *sizes, flush=True)
        disassemble(binary)
    return {name: result[0] for name, result in variants.items()}


def order(variants, sample):
    return tuple(variants) if sample % 2 == 0 else tuple(reversed(variants))


def emit(args, path):
    generated = path.with_suffix(".generated.c")
    timings = [command([args.recs, "build", path, "--emit=c", "-o", generated])
               for _ in range(args.build_samples + 1)]
    elapsed, peak, _ = zip(*timings[1:])
    print(path.stem, "C emission ms", spread(elapsed, 1e6), "peak KiB", spread(peak),
          "generated C bytes", generated.stat().st_size, flush=True)
    return generated


def paired(args, tag, variants, command_args, expected, operations=None):
    results = {name: [] for name in variants}
    for sample in range(args.warmups + args.samples):
        for name in order(variants, sample):
            wall, peak, output = command([variants[name], *command_args])
            digest, *metrics = map(int, output.split())
            if digest != expected:
                raise ValueError(f"{tag} {name} produced {digest}, expected {expected}")
            if sample >= args.warmups:
                results[name].append((wall, *(metrics or [0, 0, 0, 0, peak])))
    for name, readings in results.items():
        wall, ns, cycles, branch, cache, peak = zip(*readings)
        print(tag, name, f"result {expected:016x}", "wall µs", spread(wall, 1000),
              "peak KiB", spread(peak), end="")
        if operations is not None:
            print(" | kernel ns/op", spread(ns, operations), end="")
            if all(cycles):
                print(" | cycles/branch-miss/cache-miss per op",
                      *(spread(counter, operations) for counter in (cycles, branch, cache)), end="")
            elif command_args[-1] == 1:
                print(" | counters unavailable", end="")
        print(flush=True)


def fixture(rows, mixed):
    yield "struct Data(x: f64 = 1.0, witness: f64 = 3.0)"
    yield "struct Bonus(value: f64 = 2.0)"
    for i in range(rows):
        extra = " Bonus" if mixed and i & 1 else ""
        yield f"e{i} {{ Data{extra} }}"
    yield "empty {}"
    yield "mut delta: f64 = 0.0;"
    yield "mut seed: f64 = 0.0;"
    yield "mut selection: entity = e0;"
    for name, (parameters, result, body, _) in KERNELS.items():
        result = f" -> {result}" if result else ""
        yield f"fn {name}({parameters}){result} {{ {body} }}"
    calls = " ".join(entry[3] for entry in KERNELS.values())
    yield f"system Bench in Startup {{ {calls} }}"


def native_wrappers(code, rows, mixed):
    # Fixture declaration order fixes these IDs. The benchmark links against
    # the original generated functions and gives both variants the same C ABI.
    first_function = rows + 6
    definitions = [
        code.replace("int main(", "static int recs_delivery_main(", 1),
        "void bench_init(void) {"
        + ("recs_world_init();" if "static void recs_world_init(void)" in code else "") + "}",
        f"void bench_input(double delta) {{ g{rows + 3} = delta; }}",
        "const void *bench_column(unsigned table) { return "
        + ("table ? w1_c0 : w0_c0;" if mixed else "(void)table, w0_c0;") + " }",
    ]
    for i, (name, (params, result, _, _)) in enumerate(KERNELS.items()):
        statement = "return " if result else ""
        arg_type = {"seed: f64": "double input", "e: entity": "uint64_t input", "": "void"}[params]
        arg = "input" if params else ""
        definitions.append(f"{'double' if result else 'void'} bench_{name}({arg_type})"
                           f" {{ {statement}f{first_function + i}({arg}); }}")
    return "\n".join(definitions)


def bits(value):
    return struct.unpack("=Q", struct.pack("=d", value))[0]


def handle_slots(rows):
    seed = SEED
    for _ in range(HANDLE_COUNT):
        seed = (1664525 * seed + 1013904223) & 0xffff_ffff
        if seed >> 28 >= 3:
            yield (seed >> 4) % rows
        else:
            yield None


def witness(mode, rows, mixed, repeats):
    values = [1.0] * rows
    total = DELTA
    if mode == "read":
        total += rows * repeats
    if mode in ("write", "optional"):
        values = [1.0 + repeats * (2.0 if mode == "optional" and mixed and i & 1
                                   else DELTA) for i in range(rows)]
    if mode in ("proved_update", "predictable_update"):
        values[0] += repeats * DELTA
    if mode == "proved_assign":
        values[0] = DELTA
    if mode in ("dynamic_update", "dynamic_assign"):
        for i, slot in enumerate(handle_slots(rows)):
            count = (repeats + HANDLE_COUNT - 1 - i) // HANDLE_COUNT
            if slot is not None and count:
                values[slot] = (values[slot] + count * DELTA if mode == "dynamic_update"
                                else DELTA)
    digest = bits(total)
    columns = (values[::2], values[1::2]) if mixed else (values,)
    for rows_in_table in columns:
        for value in rows_in_table:
            digest = ((digest ^ bits(value)) * 1099511628211) & MASK
            digest = ((digest ^ bits(3.0)) * 1099511628211) & MASK
    return digest


def world(args, rows, mixed):
    tag = f"{'mixed' if mixed else 'dense'}-{rows}"
    path = args.out / f"{tag}.ecs"
    path.write_text("\n".join(fixture(rows, mixed)) + "\n")
    generated = emit(args, path)
    native = args.out / f"{tag}.bench.c"
    native.write_text(native_wrappers(generated.read_text(), rows, mixed))
    rust = args.out / f"{tag}.rs"
    template = (SUPPORT / "kernels.rs").read_text()
    constants = f"const ROWS: usize = {rows};\nconst MIXED: bool = {str(mixed).lower()};"
    rust.write_text(template.replace("#![no_std]", f"#![no_std]\n\n{constants}", 1))
    harness = [f"-DROWS={rows}", f"-DMIXED={int(mixed)}", "-c", SUPPORT / "harness.c"]
    variants = build_pair(args, tag, native, rust, harness)
    for number, mode in enumerate(MODES):
        if mode == "optional" and not mixed:
            continue
        repeat = max(10, 8_000_000 // rows) if mode in ("read", "write", "optional") else 2_000_000
        operations = rows * repeat if mode in ("read", "write", "optional") else repeat
        if mode == "init":
            repeat = operations = 1
        expected = witness(mode, rows, mixed, repeat)
        paired(args, f"{tag} {mode}", variants, [number, repeat, DELTA, SEED, 0], expected, operations)
        if args.hardware:
            paired(args, f"{tag} {mode} counters", variants,
                   [number, repeat, DELTA, SEED, 1], expected, operations)


def schedule(args, populated):
    tag = "schedule-populated" if populated else "schedule-empty"
    path = args.out / f"{tag}.ecs"
    source = "mut total: u64 = 0;\nsystem Advance { total += 1; }\n" if populated else ""
    path.write_text(source)
    code = emit(args, path).read_text()
    generated = args.out / f"{tag}.bench.c"
    result = "g0" if populated else "UINT64_C(0)"
    generated.write_text(
        "#define RECS_TEST_BOUNDARY(kind, sim, real) do { "
        f"if ((kind) == 2) printf(\"%llu\\n\", (unsigned long long){result}); "
        "} while (0)\n" + code
    )
    rust_host = args.out / f"{tag}.rust-host.c"
    # Both binaries use the emitted option parser and signal installation.
    # Only the finite loop is replaced. The real clock path keeps the host.
    anchor = "    const uint64_t initial = options.finite ? 0 : recs_now();"
    assert code.count(anchor) == 1
    rust_host.write_text(
        generated.read_text().replace(
            "int main(",
            "extern void bench_schedule(uint64_t, uint64_t, const volatile sig_atomic_t *, uint64_t *);\n"
            "int main(", 1,
        ).replace(anchor, f"""
    if (options.finite) {{
        uint64_t total = 0;
        bench_schedule(options.ticks, options.period, &recs_stop, &total);
        printf("%llu\\n", (unsigned long long)total);
        return 0;
    }}
{anchor}""")
        + '\n_Noreturn void bench_clock_error(void) { recs_host_error("host clock overflow"); }\n'
        + '\n_Noreturn void bench_work_error(void) { abort(); }\n'
    )
    cfg = ["--cfg", "populated"] if populated else []
    variants = build_pair(args, tag, generated, SUPPORT / "schedule.rs", rust_cfg=cfg)
    for ticks in (0, 2_000_000):
        paired(args, f"{tag} {ticks} ticks", variants,
               ["--ticks", ticks, "--tick-period", "17ns"], ticks if populated else 0)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sizes", metavar="ROWS", type=int, nargs="*", default=[32, 8192, 65536, 262144])
    parser.add_argument("--cpu", type=int, default=min(os.sched_getaffinity(0)))
    parser.add_argument("--samples", type=int, default=15)
    parser.add_argument("--warmups", type=int, default=3)
    parser.add_argument("--build-samples", type=int, default=5)
    parser.add_argument("--hardware", action="store_true")
    parser.add_argument("--recs", type=Path, default=Path("target/release/recs"))
    parser.add_argument("--out", type=Path, default=Path("target/native-performance"))
    args = parser.parse_args()
    if args.samples < 1 or args.build_samples < 1 or args.warmups < 0:
        parser.error("sample counts must be positive and warm-ups nonnegative")
    if any(rows < 2 or rows % 2 for rows in args.sizes):
        parser.error("world sizes must be even and at least two")
    print("Affinity before pinning", sorted(os.sched_getaffinity(0)), flush=True)
    os.sched_setaffinity(0, {args.cpu})
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=True)
    args.recs = args.recs.resolve()
    for command_line in (["uname", "-srmo"], ["gcc", "--version"], ["ld", "--version"],
                         ["getconf", "GNU_LIBC_VERSION"]):
        print(command(command_line)[2].splitlines()[0], flush=True)
    print(command(["rustc", "-Vv"])[2].rstrip(), flush=True)
    print(f"CPU {args.cpu}, {args.warmups} warm-up pairs, {args.samples} measured pairs, "
          f"{args.build_samples} build samples", flush=True)
    print("GCC flags", " ".join(C_FLAGS), "| Rust flags", " ".join(RUST_FLAGS), flush=True)
    for rows in args.sizes:
        for mixed in (False, True):
            world(args, rows, mixed)
    for populated in (False, True):
        schedule(args, populated)


if __name__ == "__main__":
    main()
