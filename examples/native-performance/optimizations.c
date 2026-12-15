#include "metrics.h"
#include "allocations.h"

static void boundary(int kind);
#define RECS_TEST_BOUNDARY(kind, simulation, real) boundary(kind)
#define main recs_delivery_main
#include RECS_BENCH_PROGRAM
#undef main

static uint64_t start, elapsed, allocations_before, allocations;
static uint64_t timed_ticks;
static int counters;
static uint64_t counts[6];

static void boundary(int kind)
{
    static uint64_t seen;
    if (kind != 1)
        return;
    if (++seen == 1) {
        allocations_before = allocation_calls;
        if (counters >= 0 && ioctl(counters, PERF_EVENT_IOC_ENABLE, PERF_IOC_FLAG_GROUP))
            abort();
        start = now();
    } else if (seen == timed_ticks) {
        elapsed = now() - start;
        read_counters(counters, counts);
        allocations = allocation_calls - allocations_before;
    }
}

int main(int argc, char **argv)
{
    if (argc != 3)
        return 2;
    timed_ticks = strtoull(argv[1], NULL, 10);
    counters = atoi(argv[2]) ? open_counters() : -1;
    int status = recs_delivery_main(3, (char *[]){"recs", "--ticks", argv[1]});
    metrics(g0, elapsed, counts);
    printf("%" PRIu64 "\n", allocations);
    return status;
}
