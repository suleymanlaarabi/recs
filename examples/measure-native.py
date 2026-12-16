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


def emit(args, path, compiler=None, variant="generated"):
    generated = path.with_suffix(f".{variant}.c")
    timings = [command([compiler or args.recs, "build", path, "--emit=c", "-o", generated])
               for _ in range(args.build_samples + 1)]
    elapsed, peak, _ = zip(*timings[1:])
    label = path.stem if compiler is None else f"{path.stem} {variant}"
    print(label, "C emission ms", spread(elapsed, 1e6), "peak KiB", spread(peak),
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


def relation_fixture(rows, unused):
    text = [
        "relation Edge(value: u64 = 1u64)",
        "none {}",
        "one {}",
        "few {}",
        "many {}",
        "fn lookup(source: entity, target: entity) -> u64 {",
        "    if let data = source[(Edge, target)] { return data.value; } return 0u64;",
        "}",
        "mut enable = false;",
        "mut sink = 0u64;",
        "fn erase(entityToErase: entity) { despawn entityToErase; }",
        "relation Path() exclusive acyclic",
        "system Keep in Startup {",
        "    sink = lookup(s0, one);",
        "    if enable { erase(none); s0.add((Path, many)); }",
        "}",
    ]
    for row in range(rows):
        target = "one" if row == 0 else "few" if row <= 63 else "many"
        path = f" (Path, s{row - 1})" if row else ""
        text.append(f"s{row} {{ (Edge, {target}){path} }}")
    text.extend(f"relation Unused{i}()" for i in range(unused))
    return "\n".join(text) + "\n"


def relation_sample(args, tag, binaries, parameters, expected, operations):
    results = {name: [] for name in binaries}
    for sample in range(args.warmups + args.samples):
        for name in order(binaries, sample):
            _, _, output = command([binaries[name], *parameters, int(args.hardware)])
            digest, ns, cycles, branch, cache, _, allocations = map(int, output.split())
            if digest != expected:
                raise ValueError(f"{tag} {name} produced {digest}, expected {expected}")
            if sample >= args.warmups:
                results[name].append((ns, cycles, branch, cache, allocations))
    for name, readings in results.items():
        ns, cycles, branch, cache, allocations = zip(*readings)
        counters = (" | cycles/branch-miss/cache-miss per op " + " ".join(
            spread(group, operations) for group in (cycles, branch, cache))
            if all(cycles) else " | counters unavailable" if args.hardware else "")
        print(f"{tag} {name} ns/op {spread(ns, operations)}"
              f" | allocation calls {spread(allocations)}{counters}", flush=True)


def build_c_pair(args, stem, sources):
    binaries = {name: args.out / f"{stem}.{name}" for name in sources}
    timings = {name: [] for name in binaries}
    for sample in range(args.build_samples + 1):
        for name in order(binaries, sample):
            wall, _, _ = command([
                "gcc", *C_FLAGS, "-I", SUPPORT, f"-DRECS_DIRECT={int(name == 'direct')}",
                sources[name], "-Wl,--wrap=malloc,--wrap=calloc,--wrap=realloc",
                "-lm", "-o", binaries[name],
            ])
            if sample:
                timings[name].append(wall)
    for name, binary in binaries.items():
        print(stem, name, "GCC build ms", spread(timings[name], 1e6),
              "executable bytes", binary.stat().st_size, flush=True)
        disassemble(binary)
    return binaries


def relations(args, rows):
    stem = f"relations-{rows}"
    fixture = args.out / f"{stem}.ecs"
    fixture.write_text(relation_fixture(rows, args.unused_relations))
    generated = emit(args, fixture)
    code = generated.read_text()
    harness = args.out / f"{stem}.bench.c"
    harness.write_text('#define _GNU_SOURCE\n#define main recs_delivery_main\n' + code
                       + '\n#undef main\n#include "relations.c"\n')
    binaries = build_c_pair(args, stem, {"recs": harness, "direct": harness})
    relation_sample(args, f"{stem} init", binaries, [0, 0, 1], rows * 2 - 1, 1)
    repeats = 2_000_000
    for touched in sorted({min(16, rows), rows}):
        relation_sample(args, f"{stem} lookup {touched}", binaries,
                        [1, touched, repeats], repeats - repeats // 16, repeats)
    for target, degree in enumerate([0, 1, min(rows - 1, 63), max(0, rows - 64)]):
        if target == 3 and degree == 0:
            continue
        relation_sample(args, f"{stem} cleanup {degree}", binaries,
                        [2, target, 1], rows - degree, 1)
    for length in sorted({min(16, rows), rows}):
        repeats = max(16, 65536 // length)
        relation_sample(args, f"{stem} reach {length}", binaries,
                        [3, length, repeats], repeats, length * repeats)


def structural_fixture(rows, dynamic=False):
    return """
struct Data(value: u64 = 1u64)
""" + ("struct Active(value: u64 = 0u64)\n" if dynamic else "tag Active()\n") + """
tag Never()
mut mode: i32 = 0;
mut observed = 0u64;
mut unobserved = 0u64;
mut total = 0u64;
mut seen = 0u64;
system Add when mode == 0 {
    for e: entity, Data, !Active { e.add(Active); }
}
system Remove when mode == 0 after Add {
    for e: entity, Data, Active { e.remove(Active); }
}
system Replace when mode == 1 after Remove {
    for e: entity, Data { e.add(Data, {7u64}); }
}
system Absent when mode == 2 after Replace {
    for e: entity, Data { e.remove(Never); }
}
system Delete when mode == 3 after Absent {
    for e: entity, Data { despawn e; }
}
system Empty when mode == 4 after Delete {
    if mode == 9 { e0.add(Data, {100u64}); }
}
system Write {
    if mode == 5 { observed += 1u64; }
    if mode == 6 { unobserved += 1u64; }
}
system Observe when changed observed after Write { seen += 1u64; }
system Sum in Shutdown {
    for d: Data { total += d.value; }
}
""" + "".join(f"e{i} {{ Data }}\n" for i in range(rows))


def direct_migration(code):
    # This fixture retains exactly one component at signature index zero.
    begin = code.index("    if (from == last) {",
                       code.index("static inline uint32_t recs_migrate"))
    end = code.index("    slot->row = to;", begin)
    return "#define RECS_TEST_GENERIC_MIGRATION\n" + code[:begin] + """\
    recs_r0 *destination = target->entries[0].base;
    recs_r0 *origin = source->entries[0].base;
    destination[to] = origin[from];
    if (from != last) {
        origin[from] = origin[last];
        recs_repair_row(source, from, last);
    }
""" + code[end:]


def structural(args, rows):
    stem = f"structural-{'dynamic-' if args.structural_dynamic else ''}{rows}"
    fixture = args.out / f"{stem}.ecs"
    fixture.write_text(structural_fixture(rows, args.structural_dynamic))
    code = emit(args, fixture).read_text()
    prefix = """
#define _GNU_SOURCE
#define main recs_delivery_main
static void enter(void);
static void boundary(int kind);
#define RECS_TEST_TICK_ENTRY() enter()
#define RECS_TEST_BOUNDARY(kind, sim, real) boundary(kind)
"""
    programs = {"recs": code, "direct": direct_migration(code)}
    if args.structural_baseline:
        programs["baseline"] = emit(args, fixture, args.structural_baseline, "baseline-generated").read_text()
    sources = {}
    for kind, program in programs.items():
        source = args.out / f"{stem}.{kind}.c"
        source.write_text(prefix + program + '\n#undef main\n#include "structural.c"\n')
        sources[kind] = source
    binaries = build_c_pair(args, stem, sources)
    cases = ("migration", "replace", "absent", "despawn", "empty", "observed", "unobserved")
    for mode, case in enumerate(cases):
        ticks = max(32, 2_000_000 // rows) if mode < 3 else 1 if mode == 3 else 2_000_000
        operations = ticks * rows if mode < 4 else ticks
        expected = (rows * 7 if mode == 1 else 0 if mode == 3 else rows)
        expected += ticks if mode == 5 else 1
        variants = binaries if mode == 0 else {kind: binary for kind, binary in binaries.items() if kind != "direct"}
        structural_sample(args, stem, variants, case, mode, ticks, expected, operations)


def structural_sample(args, stem, variants, case, mode, ticks, expected, operations):
    samples = {kind: [] for kind in variants}
    for sample in range(args.warmups + args.samples):
        for kind in order(variants, sample):
            _, _, output = command([variants[kind], mode, ticks, int(args.hardware)])
            digest, ns, cycles, branch, cache, _, first, second, first_alloc, second_alloc = map(int, output.split())
            if digest != expected:
                raise ValueError(f"{stem} {case} {kind} produced {digest}, expected {expected}")
            if sample >= args.warmups:
                samples[kind].append((ns, cycles, branch, cache, first, second, first_alloc, second_alloc))
    for kind, readings in samples.items():
        ns, cycles, branch, cache, first, second, first_alloc, second_alloc = zip(*readings)
        print(stem, kind, case, ticks, "ticks | ns/op", spread(ns, operations), end="")
        if all(cycles):
            print(" | cycles/branch-miss/cache-miss per op",
                  *(spread(counter, operations) for counter in (cycles, branch, cache)), end="")
        elif args.hardware:
            print(" | counters unavailable", end="")
        print(" | first/second tick ns", *(statistics.median(column) for column in (first, second)),
              "| first/second tick allocation calls",
              *(statistics.median(column) for column in (first_alloc, second_alloc)), flush=True)


def optimization_fixtures(rows, ticks):
    yield "fields", (1 + ticks) * rows, """
mut witness = 0u64;
struct Data(x: f64 = 1.0, a: f64 = 2.0, b: f64 = 3.0, c: f64 = 4.0,
            d: f64 = 5.0, e: f64 = 6.0, f: f64 = 7.0, g: f64 = 8.0)
prefab Row { Data }
system UpdateData { for d: Data { d.x += 1.0; } }
system Digest in Shutdown {
    for d: Data { witness += d.x as u64; }
}
"""
    yield "fusion", (1 + ticks * (ticks + 3) // 2) * rows, """
mut witness = 0u64;
struct Position(x: f64 = 1.0)
struct Velocity(x: f64 = 1.0)
prefab Row { Position Velocity }
system Accelerate { for v: Velocity { v.x += 1.0; } }
system Integrate after Accelerate { for p: Position, v: Velocity { p.x += v.x; } }
system Digest in Shutdown {
    for p: Position { witness += p.x as u64; }
}
"""
    yield "cardinality", (rows - 1) * ticks, """
mut witness = 0u64;
tag Live()
prefab Row { Live }
fn count() -> u64 {
    mut total = 0u64;
    for e: entity, Live { total += 1u64; }
    return total;
}
derive Total = count();
system Remove { e0.remove(Live); }
system Read after Remove { witness += Total; }
system Restore after Read { e0.add(Live); }
"""
    yield "structural-noop", ticks, """
mut witness = 0u64;
tag PresentTag()
tag Absent()
prefab Row { PresentTag }
system UpdateTags {
    e0.add(PresentTag);
    e0.remove(Absent);
    witness += 1u64;
}
"""
    rounds, leftover = divmod(ticks, 5)
    yield "state-dispatch", rounds * 15 + leftover * (leftover + 1) // 2, """
mut witness = 0u64;
prefab Row {}
state Mode { A, B, C, D, E }
system PhaseA when Mode.A { witness += 1u64; }
system PhaseB when Mode.B after PhaseA { witness += 2u64; }
system PhaseC when Mode.C after PhaseB { witness += 3u64; }
system PhaseD when Mode.D after PhaseC { witness += 4u64; }
system PhaseE when Mode.E after PhaseD { witness += 5u64; }
system Advance after PhaseE {
    if Mode.A { transition Mode.B; }
    else if Mode.B { transition Mode.C; }
    else if Mode.C { transition Mode.D; }
    else if Mode.D { transition Mode.E; }
    else { transition Mode.A; }
}
"""
    yield "projection", (rows * 3 + 6) * ticks, """
mut witness = 0u64;
struct Data(x: u32 = 1u32)
prefab Row { Data }
derive View for (d: Data) { x = d.x; }
fn sum(a: u32, b: u32, c: u32) -> u64 { return a as u64 + b as u64 + c as u64; }
system Read {
    for v: View { witness += sum(v.x, v.x, v.x); }
    if let d = e0[Data] { d.x = 2u32; }
    if let v = e0[View] { witness += sum(v.x, v.x, v.x); }
    if let d = e0[Data] { d.x = 1u32; }
}
"""
    yield "projection-publication", rows - 1 + ticks * (ticks + 3) // 2, """
mut witness = 0u64;
struct Data(x: u32 = 1u32)
prefab Row { Data }
derive View for (d: Data) { x = d.x; }
query Updated(v: changed View)
system Write {
    if let d = e0[Data] { d.x += 1u32; }
}
system Read after Write {
    for v in Updated { witness += v.x as u64; }
}
"""
    yield "string", ticks, """
mut witness = 0u64;
prefab Row {}
mut text = "a";
mut flip = false;
derive Caption = "{text}{""}";
system Refresh {
    if flip { text = "a"; } else { text = "b"; }
    flip = !flip;
    if Caption == "a" || Caption == "b" { witness += 1u64; }
}
"""
    yield "lazy-string", ticks // 64, """
mut witness = 0u64;
prefab Row {}
mut input = 0u64;
derive Caption = "caption {input}";
system Refresh {
    input += 1u64;
    if input % 64u64 == 0u64 && Caption != "" { witness += 1u64; }
}
"""


def optimizations(args, rows):
    # Alternate the same generated input across the two compiler builds.
    ticks = max(512, 16_000_000 // rows)
    baseline = args.phase4_baseline.resolve()
    entities = "".join(f"e{i}: Row {{}}\n" for i in range(rows))
    for name, expected, fixture in optimization_fixtures(rows, ticks):
        stem = f"{name}-{rows}"
        path = args.out / f"{stem}.ecs"
        path.write_text(fixture + entities)
        inputs = {"baseline": (baseline, path), "optimized": (args.recs, path)}
        if name == "lazy-string":
            eager = path.with_suffix(".eager.ecs")
            eager.write_text(fixture.replace("    if input %", "    let eager = Caption;\n    if input %") + entities)
            inputs["eager"] = (args.recs, eager)
        sources = {kind: args.out / f"{stem}.{kind}.c" for kind in inputs}
        timings = {kind: [] for kind in inputs}
        for sample in range(args.build_samples + 1):
            for kind in order(inputs, sample):
                compiler, program = inputs[kind]
                wall, _, _ = command([
                    compiler, "build", program, "--emit=c", "-o", sources[kind],
                ])
                if sample:
                    timings[kind].append(wall)
        harnesses = {}
        for kind, generated in sources.items():
            print(stem, kind, "C emission ms", spread(timings[kind], 1e6),
                  "generated bytes", generated.stat().st_size, flush=True)
            harness = args.out / f"{stem}.{kind}.bench.c"
            harness.write_text(
                f'#define RECS_BENCH_PROGRAM "{generated}"\n'
                '#include "optimizations.c"\n'
            )
            harnesses[kind] = harness
        binaries = build_c_pair(args, stem, harnesses)
        results = {kind: [] for kind in binaries}
        for sample in range(args.warmups + args.samples):
            for kind in order(binaries, sample):
                _, _, output = command([binaries[kind], ticks, int(args.hardware)])
                digest, *metrics = map(int, output.split())
                if digest != expected:
                    raise ValueError(f"{stem} {kind} produced {digest}, expected {expected}")
                if sample >= args.warmups:
                    results[kind].append(metrics)
        for kind, samples in results.items():
            ns, cycles, branch, cache, peak, allocations = zip(*samples)
            print(stem, kind, "ns/tick", spread(ns, ticks - 1), "peak KiB", spread(peak),
                  "allocation calls", spread(allocations), end="")
            if all(cycles):
                print(" | cycles/branch-miss/cache-miss per tick",
                      *(spread(counter, ticks - 1) for counter in (cycles, branch, cache)), end="")
            elif args.hardware:
                print(" | counters unavailable", end="")
            print(flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sizes", metavar="ROWS", type=int, nargs="*", default=[32, 8192, 65536, 262144])
    parser.add_argument("--cpu", type=int, default=min(os.sched_getaffinity(0)))
    parser.add_argument("--samples", type=int, default=15)
    parser.add_argument("--warmups", type=int, default=3)
    parser.add_argument("--build-samples", type=int, default=5)
    parser.add_argument("--hardware", action="store_true")
    bench_group = parser.add_mutually_exclusive_group()
    bench_group.add_argument("--relations", action="store_true", help="measure relation kernels against direct C")
    bench_group.add_argument("--structural", action="store_true", help="measure structural commands and publication")
    bench_group.add_argument("--phase4-baseline", type=Path, help="compare ECS optimizations against this RECS binary")
    parser.add_argument("--structural-baseline", type=Path, help="compare structural publication against this RECS binary")
    parser.add_argument("--structural-dynamic", action="store_true", help="discover the migration target at runtime")
    parser.add_argument("--unused-relations", type=int, default=0, help="add unused declarations in relation fixtures")
    parser.add_argument("--recs", type=Path, default=Path("target/release/recs"))
    parser.add_argument("--out", type=Path, default=Path("target/native-performance"))
    args = parser.parse_args()
    if args.samples < 1 or args.build_samples < 1 or args.warmups < 0:
        parser.error("sample counts must be positive and warm-ups nonnegative")
    if args.unused_relations < 0:
        parser.error("unused relation count must be nonnegative")
    if (args.structural_baseline or args.structural_dynamic) and not args.structural:
        parser.error("structural options require --structural")
    if args.structural_baseline:
        args.structural_baseline = args.structural_baseline.resolve()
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
    if args.relations or args.structural or args.phase4_baseline:
        measure = relations if args.relations else structural if args.structural else optimizations
        for rows in args.sizes:
            measure(args, rows)
        return
    for rows in args.sizes:
        for mixed in (False, True):
            world(args, rows, mixed)
    for populated in (False, True):
        schedule(args, populated)


if __name__ == "__main__":
    main()
