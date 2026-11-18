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

enum { HANDLE_COUNT = 2048 };

typedef struct { double x, witness; } Data;
_Static_assert(sizeof(Data) == 16 && _Alignof(Data) == 8, "benchmark layout");

extern void bench_init(void);
extern void bench_input(double);
extern const void *bench_column(unsigned);
extern double bench_read(double);
extern void bench_write(void);
extern void bench_optional(void);
extern void bench_proved_update(void);
extern void bench_proved_assign(void);
extern void bench_dynamic_update(uint64_t);
extern void bench_dynamic_assign(uint64_t);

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

static uint64_t fold(uint64_t hash, const void *storage, size_t rows)
{
    const unsigned char *bytes = storage;
    for (size_t row = 0; row < rows; ++row) {
        uint64_t fields[2];
        memcpy(fields, bytes + row * sizeof(Data), sizeof fields);
        hash = (hash ^ fields[0]) * UINT64_C(1099511628211);
        hash = (hash ^ fields[1]) * UINT64_C(1099511628211);
    }
    return hash;
}

static void prepare_handles(uint64_t handles[HANDLE_COUNT], uint32_t seed)
{
    const uint64_t base = UINT64_C(1) << 32;
    for (unsigned i = 0; i < HANDLE_COUNT; ++i) {
        seed = UINT32_C(1664525) * seed + UINT32_C(1013904223);
        switch (seed >> 28) {
        case 0: handles[i] = 2 * base; break;
        case 1: handles[i] = base + ROWS; break;
        case 2: handles[i] = base + ROWS + 1; break;
        default: handles[i] = base + ((seed >> 4) % ROWS); break;
        }
    }
}

int main(int argc, char **argv)
{
    if (argc != 6) return 2;
    const int mode = atoi(argv[1]);
    const size_t repeats = strtoull(argv[2], NULL, 10);
    const double delta = strtod(argv[3], NULL);
    uint64_t handles[HANDLE_COUNT];
    if (mode == 6 || mode == 7) prepare_handles(handles, strtoul(argv[4], NULL, 10));
    bench_input(delta);
    const int counters = atoi(argv[5]) ? open_counters() : -1;
    if (mode != 0) bench_init();
    if (counters >= 0 && ioctl(counters, PERF_EVENT_IOC_ENABLE, PERF_IOC_FLAG_GROUP)) abort();
    double sum = delta;
    const uint64_t begin = now();
    switch (mode) {
    case 0: bench_init(); break;
    case 1: for (size_t i = 0; i < repeats; ++i) sum = bench_read(sum); break;
    case 2: for (size_t i = 0; i < repeats; ++i) bench_write(); break;
    case 3: for (size_t i = 0; i < repeats; ++i) bench_optional(); break;
    case 4: for (size_t i = 0; i < repeats; ++i) bench_proved_update(); break;
    case 5: for (size_t i = 0; i < repeats; ++i) bench_proved_assign(); break;
    case 6: for (size_t i = 0; i < repeats; ++i) bench_dynamic_update(handles[i & (HANDLE_COUNT - 1)]); break;
    case 7: for (size_t i = 0; i < repeats; ++i) bench_dynamic_assign(handles[i & (HANDLE_COUNT - 1)]); break;
    case 8: for (size_t i = 0; i < repeats; ++i) bench_dynamic_update(UINT64_C(1) << 32); break;
    default: return 2;
    }
    const uint64_t elapsed = now() - begin;
    uint64_t counts[6] = {0};
    read_counters(counters, counts);
    uint64_t hash;
    memcpy(&hash, &sum, sizeof hash);
    hash = fold(hash, bench_column(0), MIXED ? ROWS / 2 : ROWS);
    if (MIXED) hash = fold(hash, bench_column(1), ROWS / 2);
    metrics(hash, elapsed, counts);
    return 0;
}
