#include "metrics.h"

#include "allocations.h"

static __attribute__((noinline)) uint64_t lookup(uint64_t source, uint64_t target)
{
#if RECS_DIRECT
    const recs_relation *graph = &r0;
    if (!graph->capacity)
        return 0;
    const uint64_t key = source ^ (target * UINT64_C(0x9e3779b97f4a7c15));
    for (uint32_t row = graph->buckets[2][recs_pair_bucket(key, graph->capacity)]; row;) {
        const recs_pair *pair = &graph->rows[row - 1];
        if (pair->endpoint[0] == source && pair->endpoint[1] == target)
            return r0_values[row - 1].m0;
        row = pair->link[2].next;
    }
    return 0;
#else
    return f5(source, target);
#endif
}

static __attribute__((noinline)) void cleanup(uint64_t handle)
{
#if RECS_DIRECT
    uint64_t *heads = recs_slots[(uint32_t)handle].pairs;
    for (unsigned axis = 0; axis < 2; ++axis)
        while (heads[axis]) {
            const uint64_t edge = heads[axis];
            if (edge >> 32)
                recs_remove_pair_9((uint32_t)edge);
            else
                recs_remove_pair_0((uint32_t)edge);
        }
#else
    recs_unlink_entity(handle);
#endif
}

static __attribute__((noinline)) void check_path(uint64_t source, uint64_t target)
{
#if RECS_DIRECT
    while (source != target) {
        const uint32_t row = recs_pair_first(&r9, 0, target);
        if (!row)
            return;
        target = r9.rows[row - 1].endpoint[1];
    }
    recs_relation_error("N108", "benchmark", "relation addition would create a cycle", "benchmark");
#else
    recs_check_cycle_9(source, target, "benchmark");
#endif
}

static uint64_t run_lookup(size_t touched, size_t repeats)
{
    const uint64_t base = UINT64_C(1) << 32;
    uint32_t seed = 541;
    uint64_t sum = 0;
    for (size_t i = 0; i < repeats; ++i) {
        seed = UINT32_C(1664525) * seed + UINT32_C(1013904223);
        const uint32_t row = (seed >> 8) % touched;
        const uint64_t source = base + 4 + row + (i % 16 == 0 ? base : 0);
        const uint64_t target = base + (row == 0 ? 1 : row <= 63 ? 2 : 3);
        sum += lookup(source, target);
    }
    return sum;
}

int main(int argc, char **argv)
{
    if (argc != 5) return 2;
    const int mode = atoi(argv[1]);
    const size_t input = strtoull(argv[2], NULL, 10);
    const size_t repeats = strtoull(argv[3], NULL, 10);
    const uint64_t base = UINT64_C(1) << 32;
    if (mode != 0)
        recs_world_init();
    allocation_calls = 0;
    const int counters = atoi(argv[4]) ? open_counters() : -1;
    if (counters >= 0 && ioctl(counters, PERF_EVENT_IOC_ENABLE, PERF_IOC_FLAG_GROUP)) abort();
    const uint64_t begin = now();
    uint64_t digest = 0;
    switch (mode) {
    case 0:
        recs_world_init();
        digest = r0.count + r9.count;
        break;
    case 1:
        digest = run_lookup(input, repeats);
        break;
    case 2:
        cleanup(base + input);
        digest = r0.count;
        break;
    case 3:
        for (size_t i = 0; i < repeats; ++i) {
            // Input is a different suffix length of the initial DAG.
            check_path(base, base + 4 + input - 1);
            ++digest;
        }
        break;
    default: return 2;
    }
    const uint64_t elapsed = now() - begin;
    const uint64_t calls = allocation_calls;
    uint64_t counts[6] = {0};
    read_counters(counters, counts);
    metrics(digest, elapsed, counts);
    printf("%" PRIu64 "\n", calls);
    return 0;
}
