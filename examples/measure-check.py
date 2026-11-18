"""Measure release check processes on Linux."""

import ctypes
import os
import platform
import statistics
import struct
import subprocess
import sys
import tempfile
import time


def perf_counters(pid, open_fds):
    """Open user-space hardware counters that start at the child's exec."""
    libc = ctypes.CDLL(None, use_errno=True)
    libc.syscall.restype = ctypes.c_long
    for event in (0, 5, 3):  # cycles, branch misses, cache misses
        attr = ctypes.create_string_buffer(64)
        flags = (1 << 0) | (1 << 5) | (1 << 6) | (1 << 12)
        # Hardware type, ABI v0 size, event, unused sample fields, read format, flags.
        struct.pack_into("=IIQQQQQ", attr, 0, 0, len(attr), event, 0, 0, 3, flags)
        fd = libc.syscall(
            ctypes.c_long(298), ctypes.byref(attr), ctypes.c_long(pid),
            ctypes.c_long(-1), ctypes.c_long(-1), ctypes.c_ulong(0),
        )
        if fd < 0:
            raise OSError(ctypes.get_errno(), "perf_event_open failed")
        open_fds.append(fd)


def run_check(binary, path, devnull, hardware):
    argv = [binary, "check", path]
    if not hardware:
        redirect = [(os.POSIX_SPAWN_DUP2, devnull, stream) for stream in (1, 2)]
        start = time.perf_counter_ns()
        pid = os.posix_spawn(binary, argv, os.environ, file_actions=redirect)
        _, status, usage = os.wait4(pid, 0)
        return status, usage, [time.perf_counter_ns() - start]

    ready, release = os.pipe()
    pid = os.fork()
    if pid == 0:
        try:
            os.close(release)
            if not os.read(ready, 1):
                os._exit(125)
            os.close(ready)
            for stream in (1, 2):
                os.dup2(devnull, stream)
            os.execv(binary, argv)
        except OSError:
            os._exit(126)
    os.close(ready)
    counters = []
    try:
        try:
            perf_counters(pid, counters)
            os.write(release, b"\x01")
        finally:
            os.close(release)
            _, status, usage = os.wait4(pid, 0)
        values = []
        for fd in counters:
            count, enabled, running = struct.unpack("=QQQ", os.read(fd, 24))
            if not running:
                raise RuntimeError("hardware counter never ran")
            values.append(round(count * enabled / running))
        return status, usage, values
    finally:
        for fd in counters:
            os.close(fd)


def main(args):
    hardware = args[:1] == ["--hardware"]
    if hardware:
        args = args[1:]
        if sys.platform != "linux" or platform.machine() != "x86_64":
            sys.exit("--hardware requires x86-64 Linux with accessible perf counters")
    if len(args) < 2:
        sys.exit("Usage: measure-check.py [--hardware] FRONTEND_BENCH RECS [RECS ...]")

    driver, *compilers = map(os.path.abspath, args)
    heading = "cycles branches_missed cache_misses" if hardware else "median_ns min_ns max_ns"
    print("mode count" + f" {heading} peak_KiB" * len(compilers))

    devnull = os.open(os.devnull, os.O_RDWR)
    try:
        for mode in ("main", "independent", "constants", "world", "recursive", "branches",
                     "queries", "fields", "ordered", "conflicts", "diagnostics"):
            sizes = (1,) if mode == "main" else (1000, 10000, 100000)
            expected = int(mode in ("conflicts", "diagnostics"))
            for count in sizes:
                with tempfile.TemporaryDirectory() as temp:
                    path = os.path.join(temp, "input.ecs")
                    subprocess.run([driver, mode, str(count), "--write", path], check=True)
                    samples = [[] for _ in compilers]
                    peaks = [0 for _ in compilers]
                    for run in range(11):
                        for offset in range(len(compilers)):
                            index = (offset + run) % len(compilers)
                            status, usage, read = run_check(compilers[index], path, devnull, hardware)
                            assert os.waitstatus_to_exitcode(status) == expected, (mode, count, compilers[index])
                            if run >= 2:
                                samples[index].append(read)
                                peaks[index] = max(peaks[index], usage.ru_maxrss)
                    row = [mode, count]
                    for sample, peak in zip(samples, peaks):
                        if hardware:
                            row.extend(int(statistics.median(column)) for column in zip(*sample))
                        else:
                            times = [value for (value,) in sample]
                            row.extend((int(statistics.median(times)), min(times), max(times)))
                        row.append(peak)
                    print(*row, flush=True)
    finally:
        os.close(devnull)


if __name__ == "__main__":
    main(sys.argv[1:])
