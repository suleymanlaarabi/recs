#!/usr/bin/env python3
"""Summarize RECS diagnostics and run reproducible benchmarks."""

import argparse
import ctypes
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import signal
import statistics
import struct
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PERCENTILES = ("p50", "p95", "p99", "max")


def read_json(path):
    return json.loads(path.read_text())


def label(row):
    return row.get("name", row.get("source", {}).get("declaration", ""))


def profile_summary(report, limit):
    series = report["stages"]["steady"]["series"]
    rows = sorted(
        (row for row in series if row["kind"] not in ("frame", "phase")),
        key=lambda row: row["exclusive"]["total_ns"],
        reverse=True,
    )
    for row in rows[:limit]:
        stats = row["inclusive"]
        if not stats["samples"]:
            continue
        own = row["exclusive"]["total_ns"] / 1e6
        print(f'{row["kind"]:12} {label(row):28} '
              f'{stats["samples"]:6} calls  {own:9.2f} ms own  '
              f'{stats["p95_ns"] / 1e6:8.3f} ms inclusive P95')
    counts = report["stages"]["steady"]["counts"]
    print("Steady counters " + ", ".join(f"{key}={value}" for key, value in counts.items() if value))


def inspect(report, symbol):
    print("Storage", report["storage"]["selected"])
    found = False
    for section in ("functions", "parallel"):
        for record in report[section]:
            if record["source"]["declaration"] == symbol:
                print(section, json.dumps(record))
                found = True
    if not found:
        raise ValueError(f"{symbol} is absent from the compiled plan")


def timings(stats):
    return {f"{p}_ms": stats[f"{p}_ns"] / 1e6 for p in PERCENTILES}


def intervals(samples):
    ordered = sorted(samples)
    return {
        "p50_ms": statistics.median(ordered),
        "p95_ms": ordered[math.ceil(0.95 * len(ordered)) - 1],
        "p99_ms": ordered[math.ceil(0.99 * len(ordered)) - 1],
        "max_ms": ordered[-1],
    }


def benchmark(args):
    source = args.scene.resolve()
    fixture = ROOT / "tools/benchmarks/pyramid.ecs.inc"
    workload = source.read_bytes() + b"\n" + fixture.read_bytes()
    signature = hashlib.sha256(workload).hexdigest()
    baseline = read_json(args.baseline) if args.baseline else None
    host = platform.node()
    if baseline and (baseline["mode"], baseline["workload"]) != (args.mode, signature):
        raise ValueError("baseline must use the same mode and scene/fixture contents")
    if baseline and baseline["host"] != host:
        raise ValueError("baseline was recorded on a different host")
    compiler_hash = hashlib.sha256(args.compiler.read_bytes()).hexdigest()

    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    # Finite ticks select the virtual clock and disable the renderer.
    headless = args.mode == "headless"
    profile = output / "profile.json"
    if headless:
        profile.unlink(missing_ok=True)
    (output / "summary.json").unlink(missing_ok=True)
    with tempfile.TemporaryDirectory(prefix="recs-pyramid-") as directory:
        stage = Path(directory)
        (stage / "libs").symlink_to(source.parent.parent / "libs", target_is_directory=True)
        # Dependencies resolve through the manifest next to the libraries.
        manifest = next((d / "recs.toml" for d in source.parents if (d / "recs.toml").exists()), None)
        if manifest:
            libraries = str(source.parent.parent.relative_to(manifest.parent) / "libs")
            (stage / "recs.toml").write_text(manifest.read_text().replace(libraries, "libs"))
        scene = stage / "pyramid/main.ecs"
        scene.parent.mkdir()
        scene.write_bytes(workload)
        command = [str(args.compiler.resolve()), "run", str(scene), "-O3"]
        if headless:
            command += ["--ticks", "1000", "--tick-period", "4166667ns", "--profile", str(profile)]
        log = output / "run.log"
        print(f"Running Pyramid ({args.mode}); output in {output}", flush=True)
        with log.open("w") as stream:
            with subprocess.Popen(command, stdout=stream, stderr=subprocess.STDOUT,
                                  start_new_session=True) as process:
                try:
                    status = process.wait(timeout=180)
                except (KeyboardInterrupt, subprocess.TimeoutExpired):
                    # The compiler can be waiting on a separate native executable.
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    raise
        if status:
            raise ValueError(f"RECS exited with status {status}; see {log}")

    lines = log.read_text().splitlines()
    result = next((line.split()[1:] for line in lines if line.startswith("bench-result ")), None)
    if not result:
        raise ValueError(f"benchmark stopped before reporting results; see {log}")
    steps, shots, displaced, blocks = map(int, result)
    if steps < 180 or shots != 3 or displaced == 0:
        raise ValueError(f"incomplete workload ({steps} steps, {shots} shots, {displaced} displaced); see {log}")
    summary = {
        "mode": args.mode, "workload": signature, "host": host,
        "compiler_sha256": compiler_hash,
        "steps": steps, "shots": shots, "displaced": displaced, "blocks": blocks,
        "timings": {},
    }
    if headless:
        report = read_json(profile)
        series = report["stages"]["steady"]["series"]
        for kind, name, title in (("frame", "", "CPU frame"), ("step", "Physics", "Physics step")):
            entry = next((row for row in series if row["kind"] == kind and label(row) == name), None)
            if entry is None:
                raise ValueError(f"{title} missing from {profile}")
            summary["timings"][title] = timings(entry["inclusive"])
        profile_summary(report, 8)
    else:
        samples = [float(line.split()[1]) for line in lines if line.startswith("bench-frame ")]
        if not samples or not all(math.isfinite(sample) and sample > 0 for sample in samples):
            raise ValueError(f"missing or invalid window frame intervals; see {log}")
        summary["frames"] = len(samples)
        summary["timings"]["Window frame interval"] = intervals(samples)
        summary["mean_fps"] = 1000 / statistics.mean(samples)
        summary["over_budget_fraction"] = sum(sample > 1000 / 240 for sample in samples) / len(samples)
        print(f'{summary["mean_fps"]:.1f} loop FPS over {len(samples)} frames (240 FPS budget: 4.167 ms)')
        print(f'{summary["over_budget_fraction"]:.1%} of frame intervals above budget')
    print(f"{blocks:,} bricks, {shots} shots, {steps} physics steps, {displaced:,} displaced"
          + (f' (baseline {baseline["displaced"]:,})' if baseline else ""))
    for title, stats in summary["timings"].items():
        print(title + "  " + "  ".join(
            f"{p.upper()} {stats[p + '_ms']:.3f} ms"
            + (f" ({stats[p + '_ms'] - baseline['timings'][title][p + '_ms']:+.3f})" if baseline else "")
            for p in PERCENTILES
        ))
    (output / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")


def persist_benchmark(args):
    """Compare virtual ticks with isolated storage. Include shutdown in wall time."""
    import time
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    compiler = args.compiler.resolve()
    workloads = {
        "unused": "mut n: u64 = 0; system Tick { n += 1; } system End in Shutdown { println(n); }",
        "idle": "use persist; settings Inputs {" + "".join(
            f"v{i}: f32 = 0," for i in range(1000)) + "} system End in Shutdown { println(Inputs.v1); }",
        "slider": "use persist; settings Audio { volume: f32 = 0 } system Tick { Audio.volume += 0.001; }",
    }
    for name, count, update in [
        ("inventory", 100000, "Bag.items[27] += 1;"),
        ("inventory_dense", 100000, "mut i: u32 = 0; while i < Bag.items.count { Bag.items[i] += 1; i += 1; }"),
        ("snapshot", 13107200, "Bag.items[27] += 1;"),
    ]:
        workloads[name] = f"""use persist;
save Bag {{ items: Buffer<u64> = [] }}
system Start in Startup {{ save.create("a"); }}
on SaveCreated {{
    Bag.items.reserve({count});
    mut i: u32 = 0;
    while i < {count} {{ Bag.items.push(i as u64); i += 1; }}
}}
system Tick when save.active && Bag.items.count > 27 {{
    {update}
    if time.elapsed == 1600ms {{ save.commit(); }}
}}
on SaveFailed(e) {{ println(e.message); }}
"""
    summary = {}
    with tempfile.TemporaryDirectory(prefix="recs-persist-") as directory:
        for name, source in workloads.items():
            stage = Path(directory) / name
            stage.mkdir()
            path = stage / "game.ecs"
            path.write_text(source)
            report = output / f"{name}.json"
            env = dict(os.environ, XDG_DATA_HOME=str(stage / "data"),
                       XDG_CONFIG_HOME=str(stage / "config"))
            command = [compiler, "run", path, "-O3", "--profile", report, "--ticks", "600",
                       "--tick-period", "16ms"]
            start = time.monotonic()
            result = subprocess.run(command, env=env, text=True, capture_output=True, timeout=120)
            if result.returncode or result.stderr:
                raise ValueError(f"{name}: {result.stderr}")
            wall = time.monotonic() - start
            slots = list(stage.glob("data/*/profiles/default/saves/a.recs"))
            if name in ("inventory", "inventory_dense", "snapshot") and not slots:
                raise ValueError(f"{name}: missing checkpoint {result.stdout}")
            rows = read_json(report)["stages"]["steady"]["series"]
            frame = next(row for row in rows if row["kind"] == "frame")
            publish = next((row for row in rows if label(row) == "Persist.Publish"), None)
            summary[name] = dict(frame=timings(frame["inclusive"]),
                                 publish=timings(publish["inclusive"]) if publish else None,
                                 slot_bytes=sum(p.stat().st_size for p in stage.glob("data/*/profiles/default/saves/a.recs*")),
                                 build_and_run_seconds=wall)
            print(name, summary[name])
    (output / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")


# Work items of one tick of each program in tools/benchmarks/ecs, then the
# two tick counts whose difference excludes startup.
ECS_CASES = {
    "scan_float": (8000, 200, 3200),
    "scan_integer": (8000, 200, 3200),
    "changed_dense": (100000, 20, 220),
    "changed_sparse": (1000, 20, 420),
    "spawn_despawn": (2000, 100, 2100),
    "spawn_despawn_changed": (2000, 100, 1100),
    "migrate": (10000, 50, 550),
    "wide_churn": (5000, 100, 1100),
    "many_tables": (64, 500, 40500),
    "lookup": (100000, 20, 220),
    "lookup_large": (2097152, 2, 12),
    "children": (800, 100, 5100),
    "children_large": (80000, 20, 120),
    "events": (10000, 50, 1050),
}


def open_counter(event):
    """Count a user-mode hardware event in the children of this process."""
    hybrid = Path("/sys/bus/event_source/devices/cpu_core/type")
    config = (int(hybrid.read_text()) << 32 if hybrid.exists() else 0) | event
    # disabled, inherit, exclude_kernel, exclude_hv, enable_on_exec
    flags = 1 | 1 << 1 | 1 << 5 | 1 << 6 | 1 << 12
    attributes = struct.pack("IIQQQQQ", 0, 112, config, 0, 0, 0, flags).ljust(112, b"\0")
    libc = ctypes.CDLL(None, use_errno=True)
    fd = libc.syscall(298, attributes, 0, -1, -1, 0)
    if fd < 0:
        raise OSError(ctypes.get_errno(), "cannot open a hardware counter")
    return fd


def measure(command):
    """User-mode cycles and instructions of one memory- and time-capped run."""
    capped = ["systemd-run", "--user", "--scope", "-q", "--slice=recsdev.slice", "-p", "MemoryMax=8G",
              "-p", "MemorySwapMax=0", "timeout", "60", "taskset", "-c", "0"]
    counters = [open_counter(event) for event in (0, 1)]
    try:
        subprocess.run([*capped, *map(str, command)], check=True, stdout=subprocess.DEVNULL)
        return [struct.unpack("Q", os.read(fd, 8))[0] for fd in counters]
    finally:
        for fd in counters:
            os.close(fd)


def ecs_benchmark(args):
    """Cost of frequent ECS operations. Cycles vary less than time under load."""
    compilers = [args.baseline, args.compiler] if args.baseline else [args.compiler]
    results = {}
    with tempfile.TemporaryDirectory(prefix="recs-ecs-") as stage:
        for name in args.case or ECS_CASES:
            items, low, high = ECS_CASES[name]
            costs = []
            for index, compiler in enumerate(compilers):
                program = Path(stage) / f"{name}{index}"
                subprocess.run([compiler, "build", ROOT / f"tools/benchmarks/ecs/{name}.ecs",
                                "-o", program], check=True, stdout=subprocess.DEVNULL)
                best = []
                for ticks in (low, high):
                    runs = [measure([program, "--ticks", ticks, "--tick-period", "16ms"])
                            for _ in range(args.runs)]
                    best.append([min(column) for column in zip(*runs)])
                costs.append([(b - a) / (high - low) / items for a, b in zip(*best)])
            results[name] = [dict(cycles=c, instructions=i) for c, i in costs]
            line = "   ".join(f"{c:8.2f} cycles {i:8.2f} instructions" for c, i in costs)
            ratio = f"   x{costs[0][0] / costs[1][0]:.2f}" if args.baseline else ""
            print(f"{name:22}{line}{ratio}", flush=True)
    args.output.mkdir(parents=True, exist_ok=True)
    (args.output / "summary.json").write_text(json.dumps(results, indent=2) + "\n")


MESH_HEAD = """use engine;
window : Window { size: {960, 540} view : Camera3d { position: {0, 30, 70} look_at: {0, 0, 0} } }
DirectionalLight { rotation: {-50deg, 30deg, 0} shadows: true }
tag Moving()
query movers(t: Transform3d, Moving)
query views(t: Transform3d, Camera3d)
system Look { for &mut t in views { t.position.x += 0.001; } }
"""
MESH_MOVE = "system Move { for &mut t in movers { t.position.y += 0.0001; } }\n"
MESH_ROD = "mesh Rod { Cylinder { scale: {1, 1.0001, 1} } }\n"


def mesh_cases():
    """Pairs of programs that show the same thing, the reference first."""
    rods = "for i in 0..10000 {{ {} {{ Moving position: {{(i % 100) as f32 - 50, 0, (i / 100) as f32 * -1.5}} scale: 0.5 }} }}\n"
    parts = """    for i in 0..15 {
        Cylinder { position: {(i % 5) as f32 * 0.3, (i / 5) as f32 * 0.4, 0} scale: 0.2 }
        Sphere { position: {(i % 5) as f32 * 0.3, (i / 5) as f32 * 0.4 + 0.2, 0} scale: 0.2 }
    }
"""
    fleet = """for i in 0..1000 { Thing { Moving position: {(i % 40) as f32 * 2 - 40, 0, (i / 40) as f32 * -2} } }
"""
    loose = """for i in 0..30000 { %s }
""" % " ".join(
        "if i %% 2 == %d { %s { Moving position: {(i / 30 %% 40) as f32 * 2 - 40 + (i / 2 %% 5) as f32 * 0.3, "
        "(i / 2 %% 15 / 5) as f32 * 0.4 + %s, (i / 1200) as f32 * -2} scale: 0.2 } }" % row
        for row in ((0, "Cylinder", "0"), (1, "Sphere", "0.2")))
    variant = "mesh Rod(const n: u32) { Cylinder { scale: {1, 1 + n as f32 * 0.001, 1} } }\n"
    spread = "for i in 0..10240 {{ Rod(n: {}) {{ position: {{(i % 100) as f32 - 50, 0, (i / 100) as f32 * -1.5}} scale: 0.5 }} }}\n"
    churn = """tag Brief()
system Churn {{
    for id: entity, Brief {{ despawn id; }}
    mut i: u32 = 0;
    while i < 1000 {{ spawn {} {{ Brief position: {{(i % 100) as f32 - 50, 0, 0}} }}; i += 1; }}
}}
"""
    return {
        "cylinders": (rods.format("Cylinder") + MESH_MOVE, MESH_ROD + rods.format("Rod") + MESH_MOVE),
        "assemblies": ("prefab Thing : Spatial {\n" + parts + "}\n" + fleet + MESH_MOVE,
                       "mesh Thing {\n" + parts + "}\n" + fleet + MESH_MOVE),
        "loose": (loose + MESH_MOVE, "mesh Thing {\n" + parts + "}\n" + fleet + MESH_MOVE),
        "variants": (variant + spread.format("1"), variant + spread.format("i % 256")),
        "spawns": (churn.format("Cylinder"), MESH_ROD + churn.format("Rod")),
    }


def mesh_benchmark(args):
    """Compare meshes with the equivalent entities, per tick and without startup.
    A measurement build of the compiler (`ENG_STATS`) draws every tick and adds
    the time of each thread and of the GPU."""
    import re
    import time
    names = ("simulation", "render", "gpu")
    capped = ["systemd-run", "--user", "--scope", "-q", "--slice=recsdev.slice", "-p", "MemoryMax=8G",
              "-p", "MemorySwapMax=0", "timeout", "60"]
    results = {}
    cases = mesh_cases()
    with tempfile.TemporaryDirectory(prefix="recs-mesh-") as stage:
        stage = Path(stage)
        for name in args.case or cases:
            programs = []
            for index, body in enumerate(cases[name]):
                source = stage / f"{name}{index}.ecs"
                source.write_text(MESH_HEAD + body)
                programs.append(stage / f"{name}{index}")
                subprocess.run([args.compiler, "build", source, "-O3", "-o", programs[-1]], check=True)

            def command(program, ticks):
                return [program, "--ticks", str(ticks), "--tick-period", "16ms",
                        "--screenshot", stage / "shot.png"]

            runs = [[], []]
            # Alternate, so a change of clock speed reaches both.
            for turn in range(args.runs):
                for index in ((0, 1), (1, 0))[turn % 2]:
                    work = [measure(command(programs[index], ticks))[1] for ticks in (100, 300)]
                    row = {"instructions": (work[1] - work[0]) / 200}
                    start = time.monotonic()
                    text = subprocess.run([*capped, *map(str, command(programs[index], args.ticks))],
                                          check=True, text=True, capture_output=True).stdout
                    row["wall_us"] = (time.monotonic() - start) / args.ticks * 1e6
                    # The first report covers startup.
                    threads = re.findall(r"simulation (\d+) .* render (\d+)", text)[1:]
                    gpu = re.findall(r"gpu_us (\d+)", text)[1:]
                    times = [tuple(map(int, (*t, g))) for t, g in zip(threads, gpu)]
                    if times:
                        row |= {f"{n}_us": statistics.median(c) for n, c in zip(names, zip(*times))}
                    runs[index].append(row)
            # The lowest run is the one with the highest clocks.
            sides = [{k: min(r[k] for r in rows if k in r)
                      for k in rows[0] if all(k in r for r in rows)} for rows in runs]
            results[name] = sides
            print(name + "".join(
                f"\n  {k:14}{sides[0][k]:14,.0f} -> {sides[1][k]:14,.0f}  x{sides[1][k] / max(sides[0][k], 1):.3f}"
                for k in sides[0] if k in sides[1]), flush=True)
        if not args.case:
            typical = ("mesh Part(const n: u32) { Lathe { profile: [{0, 0}, {0.3, 0}, {0.1 + n as f32 * 0.001, 0.2}, {0, 1}] } "
                       "Cube { position: {0, 1, 0} scale: 0.3 bevel: 0.05 } }\n")
            sources = {}
            for count in (0, 1, 256):
                sources[count] = stage / f"compile{count}.ecs"
                part = "Part(n: i)" if count else "Cylinder"
                sources[count].write_text(MESH_HEAD + (typical if count else "")
                    + f"for i in 0..{max(count, 1)} {{ {part} {{ position: {{i as f32, 0, 0}} }} }}\n")
            spent = {count: [] for count in sources}
            for _ in range(15):
                for count, source in sources.items():
                    start = time.monotonic()
                    subprocess.run([args.compiler, "build", source, "-O3", "-o", stage / "out"], check=True)
                    spent[count].append(time.monotonic() - start)
            build = {count: statistics.median(times) * 1000 for count, times in spent.items()}
            results["compile_ms"] = build
            print(f"compile\n  1 mesh      +{build[1] - build[0]:.1f} ms\n  256 meshes  +{build[256] - build[0]:.1f} ms")
    args.output.mkdir(parents=True, exist_ok=True)
    (args.output / "summary.json").write_text(json.dumps(results, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    persist = commands.add_parser("persist")
    persist.add_argument("--compiler", type=Path, default=ROOT / "target/release/recs")
    persist.add_argument("--output", type=Path, default=ROOT / "target/bench-persist")
    ecs = commands.add_parser("ecs")
    ecs.add_argument("case", nargs="*", choices=[[], *ECS_CASES])
    ecs.add_argument("--compiler", type=Path, default=ROOT / "target/release/recs")
    ecs.add_argument("--baseline", type=Path, help="a second compiler to compare with")
    ecs.add_argument("--runs", type=int, default=3)
    ecs.add_argument("--output", type=Path, default=ROOT / "target/bench-ecs")
    mesh = commands.add_parser("mesh")
    mesh.add_argument("case", nargs="*", choices=[[], *mesh_cases()])
    mesh.add_argument("--compiler", type=Path, default=ROOT / "target/release/recs")
    mesh.add_argument("--runs", type=int, default=3)
    mesh.add_argument("--ticks", type=int, default=6000)
    mesh.add_argument("--output", type=Path, default=ROOT / "target/bench-mesh")
    bench = commands.add_parser("pyramid")
    bench.add_argument("--compiler", type=Path, default=ROOT / "target/release/recs")
    bench.add_argument("--scene", type=Path, default=ROOT / "scenes/pyramid/main.ecs")
    bench.add_argument("--mode", choices=("headless", "window"), default="headless")
    bench.add_argument("--output", type=Path)
    bench.add_argument("--baseline", type=Path)
    profile = commands.add_parser("profile")
    profile.add_argument("report", type=Path)
    profile.add_argument("--limit", type=int, default=10)
    plan = commands.add_parser("inspect")
    plan.add_argument("report", type=Path)
    plan.add_argument("symbol")
    args = parser.parse_args()
    if args.command == "persist":
        persist_benchmark(args)
    elif args.command == "ecs":
        ecs_benchmark(args)
    elif args.command == "mesh":
        mesh_benchmark(args)
    elif args.command == "pyramid":
        if args.output is None:
            args.output = ROOT / "target/bench-pyramid" / args.mode
        if args.baseline and args.baseline.resolve() == (args.output / "summary.json").resolve():
            parser.error("use a different output directory from the baseline")
        benchmark(args)
    elif args.command == "profile":
        profile_summary(read_json(args.report), args.limit)
    else:
        inspect(read_json(args.report), args.symbol)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, subprocess.TimeoutExpired) as error:
        sys.exit(f"recs-perf: {error}")
