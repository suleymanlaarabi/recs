#include "metrics.h"
#include "allocations.h"

static uint64_t start, before, times[2], tick_allocations[2], samples;
static uint64_t check;

static void enter(void) {
    if (samples < 2) { before = allocation_calls; start = now(); }
}

static void boundary(int kind) {
    if (kind == 1 && samples < 2) {
        times[samples] = now() - start;
        tick_allocations[samples++] = allocation_calls - before;
    }
    if (kind == 2) check = g6 + g7;
}

int main(int argc, char **argv) {
    if (argc != 4) return 2;
    g3 = atoi(argv[1]);
    int counters = atoi(argv[3]) ? open_counters() : -1;
    if (counters >= 0 && ioctl(counters, PERF_EVENT_IOC_ENABLE, PERF_IOC_FLAG_GROUP)) abort();
    uint64_t begin = now();
    int status = recs_delivery_main(3, (char *[]){"recs", "--ticks", argv[2]});
    uint64_t elapsed = now() - begin, counts[6] = {0};
    read_counters(counters, counts);
    metrics(check, elapsed, counts);
    printf("%" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64 "\n",
         times[0], times[1], tick_allocations[0], tick_allocations[1]);
    return status;
}
