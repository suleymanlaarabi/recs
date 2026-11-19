#define _GNU_SOURCE
#include <inttypes.h>
#include <linux/perf_event.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static uint64_t now(void)
{
    struct timespec time;
    if (clock_gettime(CLOCK_MONOTONIC_RAW, &time)) abort();
    return UINT64_C(1000000000) * time.tv_sec + time.tv_nsec;
}

static int open_counters(void)
{
    const uint64_t events[] = {
        PERF_COUNT_HW_CPU_CYCLES, PERF_COUNT_HW_BRANCH_MISSES, PERF_COUNT_HW_CACHE_MISSES
    };
    int fds[3];
    size_t count = 0;
    for (; count < sizeof events / sizeof events[0]; ++count) {
        struct perf_event_attr event = {
            .type = PERF_TYPE_HARDWARE,
            .size = sizeof event,
            .config = events[count],
            .disabled = count == 0,
            .exclude_kernel = true,
            .exclude_hv = true,
            .read_format = PERF_FORMAT_GROUP | PERF_FORMAT_TOTAL_TIME_ENABLED
                           | PERF_FORMAT_TOTAL_TIME_RUNNING,
        };
        fds[count] = syscall(SYS_perf_event_open, &event, 0, -1, count ? fds[0] : -1, 0);
        if (fds[count] < 0) {
            while (count) close(fds[--count]);
            return -1;
        }
    }
    return fds[0];
}

static void read_counters(int counters, uint64_t counts[6])
{
    if (counters >= 0) {
        if (ioctl(counters, PERF_EVENT_IOC_DISABLE, PERF_IOC_FLAG_GROUP)
            || read(counters, counts, 6 * sizeof *counts) != 6 * sizeof *counts
            || counts[0] != 3 || !counts[1] || counts[2] < counts[1] - counts[1] / 20)
            memset(counts, 0, 6 * sizeof *counts);
    }
}

static void metrics(uint64_t digest, uint64_t ns, const uint64_t counts[6])
{
    unsigned peak = 0;
    FILE *status = fopen("/proc/self/status", "r");
    if (status) {
        char line[256];
        while (fgets(line, sizeof line, status))
            if (sscanf(line, "VmHWM: %u kB", &peak) == 1) break;
        fclose(status);
    }
    printf("%" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64 " %u\n",
           digest, ns, counts[3], counts[4], counts[5], peak);
}

