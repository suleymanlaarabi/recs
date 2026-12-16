"""Measure compile costs of a repeated engine scene on Linux.

The scene is `main.ecs` with its grid size replaced. Each sample is one whole
process. `edited` changes one constant, so the program is compiled again and
the prepared engine is reused.
"""

import argparse
import os
import pathlib
import re
import statistics
import subprocess
import sys
import tempfile
import time

SIZE = re.compile(r"(const size: u32 = )\d+")
SPEED = re.compile(r"(pose\.position\.x -= )\d+")


def measure(command, environment):
    start = time.perf_counter_ns()
    process = subprocess.Popen(command, env=environment, stdout=subprocess.DEVNULL)
    _, status, usage = os.wait4(process.pid, 0)
    elapsed = time.perf_counter_ns() - start
    if status:
        sys.exit(f"{command} failed")
    return elapsed / 1e6, usage.ru_maxrss / 1024


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", default="target/release/recs")
    parser.add_argument("--scene", default="main.ecs")
    parser.add_argument("--samples", type=int, default=7)
    parser.add_argument("sizes", type=int, nargs="*", default=[1, 25, 60])
    options = parser.parse_args()
    compiler = str(pathlib.Path(options.compiler).resolve())
    text = pathlib.Path(options.scene).read_text()
    if not SIZE.search(text) or not SPEED.search(text):
        sys.exit("the scene has no grid size or camera speed to replace")

    print("| Grid | Step | Median ms | Peak RSS MiB |\n| ---: | --- | ---: | ---: |")
    for size in options.sizes:
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            source, output = root / "scene.ecs", root / "scene"
            environment = {**os.environ, "XDG_CACHE_HOME": str(root / "cache")}
            scene = SIZE.sub(rf"\g<1>{size}", text)
            source.write_text(scene)
            run = [compiler, "run", str(source), "--ticks", "0"]
            measure(run, environment)
            steps = [
                ("check", [compiler, "check", str(source)]),
                ("run, unchanged", run),
                ("run, edited", run),
                ("build -O3", [compiler, "build", str(source), "-o", str(output)]),
            ]
            for name, command in steps:
                samples = []
                for sample in range(options.samples):
                    if name == "run, edited":
                        source.write_text(SPEED.sub(rf"\g<1>{sample + 10}", scene))
                    samples.append(measure(command, environment))
                elapsed = statistics.median(value for value, _ in samples)
                memory = max(value for _, value in samples)
                print(f"| {size} | {name} | {elapsed:.1f} | {memory:.0f} |")
            print(f"| {size} | binary, KiB | {output.stat().st_size / 1024:.0f} | |")


if __name__ == "__main__":
    main()
