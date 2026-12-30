// Linked only by diagnostic builds. No allocation or I/O while sampling.
#define _POSIX_C_SOURCE 200809L
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define API __attribute__((visibility("hidden")))
enum { STARTUP, WARMUP, STEADY, SHUTDOWN, STAGES };
enum { BUCKETS = 256, STACK_LIMIT = 64, WARMUP_FRAMES = 64 };
enum { COMMANDS, EVENT_DELIVERIES, PUBLISHED_EVENTS, MIGRATIONS, CHANGES,
       CANDIDATES, YIELDED, POINT_PROBES, GROWTH, GROWTH_BYTES, GROWTH_STATIC_COPY, AUDIO_UPDATES, AUDIO_REJECTIONS, METRICS };

typedef struct {
    uint64_t count, total, maximum, discarded, saturated_total;
    uint64_t buckets[BUCKETS];
} histogram;

typedef struct {
    uint64_t start, children;
    // Time spent by the probes nested in this sample.
    uint64_t probes;
    uint32_t series;
} sample;

static const char *const *labels;
static histogram *histograms;
static uint64_t (*series_metrics)[METRICS];
static uint32_t series_count;
static unsigned stage, frame_count;
// Workers can enter profiled callees concurrently. Only the aggregate
// counters are shared. A worker's stack never contains the host frame.
static _Thread_local unsigned depth, suppressed;
static _Thread_local sample stack[STACK_LIMIT];
static uint64_t metrics[STAGES][METRICS];
// Cost of an empty sample, as seen by itself and by its caller.
static uint64_t probe_inside, probe_outside;

static uint64_t add(uint64_t a, uint64_t b)
{
    uint64_t sum;
    return __builtin_add_overflow(a, b, &sum) ? UINT64_MAX : sum;
}

static uint64_t accumulate(uint64_t *value, uint64_t increment)
{
    uint64_t old = __atomic_load_n(value, __ATOMIC_RELAXED), next;
    do {
        next = add(old, increment);
    } while (!__atomic_compare_exchange_n(value, &old, next, 1, __ATOMIC_RELAXED, __ATOMIC_RELAXED));
    return next;
}

static uint64_t now(void)
{
    struct timespec value;
    if (clock_gettime(CLOCK_MONOTONIC, &value) || value.tv_sec < 0) {
        fputs("error[N031] — cannot sample the profiling clock\n", stderr);
        exit(1);
    }
    return add((uint64_t)value.tv_sec * UINT64_C(1000000000), (uint64_t)value.tv_nsec);
}

static void calibrate(void);

API void recs_profile_bind(const char *const *names, void *counts, void *work, uint32_t len)
{
    labels = names;
    histograms = counts;
    series_metrics = work;
    series_count = len;
    if (len) calibrate();
}

API void recs_profile_next_frame(void)
{
    if (frame_count < WARMUP_FRAMES) {
        stage = WARMUP;
        ++frame_count;
    } else {
        stage = STEADY;
    }
}

API void recs_profile_shutdown(void)
{
    stage = SHUTDOWN;
}

static histogram *distribution(uint32_t series, unsigned exclusive)
{
    return &histograms[((size_t)series * STAGES + stage) * 2 + exclusive];
}

API void recs_profile_begin(uint32_t series)
{
    if (depth == STACK_LIMIT) {
        ++suppressed;
        for (unsigned i = 0; i < 2; ++i) {
            histogram *stats = distribution(series, i);
            accumulate(&stats->discarded, 1);
        }
        return;
    }
    stack[depth++] = (sample){ .start = now(), .series = series };
}

// Exact for 0..7 ns, then four equal-width buckets per power of two.
static unsigned bucket(uint64_t ns)
{
    if (ns < 8) return (unsigned)ns;
    unsigned exponent = 63u - (unsigned)__builtin_clzll(ns);
    return 8u + (exponent - 3u) * 4u + (unsigned)((ns >> (exponent - 2u)) - 4u);
}

static uint64_t upper_bound(unsigned slot)
{
    if (slot < 8) return slot;
    unsigned shift = (slot - 8u) / 4u + 1u;
    const uint64_t base = (uint64_t)((slot - 8u) % 4u + 4u) << shift;
    return base | ((UINT64_C(1) << shift) - 1);
}

static void record(histogram *stats, uint64_t duration)
{
    uint64_t old = __atomic_load_n(&stats->count, __ATOMIC_RELAXED);
    do {
        if (old == UINT64_MAX) {
            accumulate(&stats->discarded, 1);
            return;
        }
    } while (!__atomic_compare_exchange_n(&stats->count, &old, old + 1, 1,
                                           __ATOMIC_RELAXED, __ATOMIC_RELAXED));
    if (accumulate(&stats->total, duration) == UINT64_MAX)
        __atomic_store_n(&stats->saturated_total, 1, __ATOMIC_RELAXED);
    __atomic_fetch_max(&stats->maximum, duration, __ATOMIC_RELAXED);
    __atomic_fetch_add(&stats->buckets[bucket(duration)], 1, __ATOMIC_RELAXED);
}

API void recs_profile_end(void)
{
    if (suppressed) {
        --suppressed;
        return;
    }
    const uint64_t end = now();
    const sample current = stack[--depth];
    const uint64_t raw = end - current.start, cost = add(current.probes, probe_inside);
    const uint64_t elapsed = raw > cost ? raw - cost : 0;
    const uint64_t exclusive = elapsed > current.children ? elapsed - current.children : 0;
    if (depth) {
        sample *caller = &stack[depth - 1];
        caller->children = add(caller->children, elapsed);
        caller->probes = add(caller->probes, add(current.probes, probe_outside));
    }
    record(distribution(current.series, 0), elapsed);
    record(distribution(current.series, 1), exclusive);
}

// Keep the fastest batch, so an interruption cannot inflate the correction.
static void calibrate(void)
{
    enum { BATCHES = 64, SAMPLES = 256 };
    uint64_t inside = UINT64_MAX, outside = UINT64_MAX;
    for (unsigned i = 0; i < BATCHES; ++i) {
        memset(histograms, 0, 2 * sizeof(*histograms));
        const uint64_t start = now();
        for (unsigned j = 0; j < SAMPLES; ++j) {
            recs_profile_begin(0);
            recs_profile_end();
        }
        const uint64_t total = now() - start;
        if (total < outside) outside = total;
        if (histograms->total < inside) inside = histograms->total;
    }
    memset(histograms, 0, 2 * sizeof(*histograms));
    probe_inside = inside / SAMPLES;
    probe_outside = outside / SAMPLES;
}

API void recs_profile_add(uint32_t metric, uint64_t count)
{
    accumulate(&metrics[stage][metric], count);
    if (depth && !suppressed) {
        const size_t series = stack[depth - 1].series;
        uint64_t *value = &series_metrics[series * STAGES + stage][metric];
        accumulate(value, count);
    }
}

API void recs_profile_query_counts(uint64_t candidates, uint64_t yielded, uint64_t probes)
{
    recs_profile_add(CANDIDATES, candidates);
    recs_profile_add(YIELDED, yielded);
    recs_profile_add(POINT_PROBES, probes);
}

static uint64_t percentile(const histogram *stats, unsigned p)
{
    const uint64_t rank = stats->count / 100 * p + (stats->count % 100 * p + 99) / 100;
    uint64_t sum = 0;
    for (unsigned i = 0; i < BUCKETS; ++i) {
        sum += stats->buckets[i];
        if (sum >= rank) {
            const uint64_t upper = upper_bound(i);
            return upper < stats->maximum ? upper : stats->maximum;
        }
    }
    return stats->maximum;
}

static void write_distribution(FILE *file, const histogram *stats)
{
    fprintf(file, "{\"samples\":%" PRIu64 ",\"discarded\":%" PRIu64
            ",\"total_ns\":%" PRIu64 ",\"saturated_total\":%s",
            stats->count, stats->discarded, stats->total, stats->saturated_total ? "true" : "false");
    if (stats->count) {
        fprintf(file, ",\"p50_ns\":%" PRIu64 ",\"p95_ns\":%" PRIu64
                ",\"p99_ns\":%" PRIu64 ",\"max_ns\":%" PRIu64,
                percentile(stats, 50), percentile(stats, 95), percentile(stats, 99), stats->maximum);
    }
    fputc('}', file);
}

static void write_counts(FILE *file, const uint64_t counts[METRICS])
{
    static const char *const names[METRICS] = {
        "commands_applied", "event_deliveries", "published_events", "migrations",
        "published_row_changes", "candidate_rows", "yielded_rows", "point_probes",
        "generated_storage_growths", "generated_storage_bytes_requested",
        "generated_storage_static_bytes_copied", "audio_spatial_updates", "audio_rejected_shots"
    };
    fputc('{', file);
    for (unsigned i = 0; i < METRICS; ++i)
        fprintf(file, "%s\"%s\":%" PRIu64, i ? "," : "", names[i], counts[i]);
    fputc('}', file);
}

static struct {
    uint64_t builds, maintenance, idle, depth, writers, slots;
} partitions[STAGES];

API void recs_profile_partition(uint64_t built, uint64_t cost, uint64_t idle,
                                uint64_t depth, uint64_t writers, uint64_t slots)
{
    partitions[stage].builds = add(partitions[stage].builds, built);
    partitions[stage].maintenance = add(partitions[stage].maintenance, cost);
    partitions[stage].idle = add(partitions[stage].idle, idle);
    if (partitions[stage].depth < depth) partitions[stage].depth = depth;
    partitions[stage].writers = add(partitions[stage].writers, writers);
    partitions[stage].slots = add(partitions[stage].slots, slots);
}

API int recs_profile_write(void)
{
    static const char *const stages[] = {"startup", "warmup", "steady", "shutdown"};
    const char *path = getenv("RECS_PROFILE_OUTPUT");
    FILE *file = path ? fopen(path, "w") : NULL;
    if (!file) {
        if (path) perror("error[N031] — cannot open profile report");
        else fputs("error[N031] — missing profile report path\n", stderr);
        return 1;
    }
    fputs("{\"version\":1,\"clock\":\"CLOCK_MONOTONIC\","
          "\"warmup_frames\":64,\"stages\":{", file);
    for (stage = 0; stage < STAGES; ++stage) {
        fprintf(file, "%s\"%s\":{\"counts\":", stage ? "," : "", stages[stage]);
        write_counts(file, metrics[stage]);
        if (partitions[stage].slots)
            fprintf(file, ",\"partition\":{\"builds\":%" PRIu64 ",\"maintenance_ns\":%" PRIu64
                    ",\"idle_ns\":%" PRIu64 ",\"max_chain\":%" PRIu64
                    ",\"writers\":%" PRIu64 ",\"slots\":%" PRIu64 "}",
                    partitions[stage].builds, partitions[stage].maintenance, partitions[stage].idle,
                    partitions[stage].depth, partitions[stage].writers, partitions[stage].slots);
        fputs(",\"series\":[", file);
        const char *separator = "";
        for (uint32_t i = 0; i < series_count; ++i) {
            const histogram *inclusive = distribution(i, 0);
            if (!inclusive->count && !inclusive->discarded) continue;
            fprintf(file, "%s{\"id\":%" PRIu32 ",%s,\"inclusive\":", separator, i, labels[i]);
            write_distribution(file, inclusive);
            fputs(",\"exclusive\":", file);
            write_distribution(file, distribution(i, 1));
            fputs(",\"counts\":", file);
            write_counts(file, series_metrics[(size_t)i * STAGES + stage]);
            fputc('}', file);
            separator = ",";
        }
        fputs("]}", file);
    }
    fputs("}}\n", file);
    const int failed = ferror(file);
    if (fclose(file) || failed) {
        perror("error[N031] — cannot write profile report");
        return 1;
    }
    return 0;
}

_Static_assert(METRICS == 13, "profile metric ABI");
_Static_assert(sizeof(histogram) == 261 * sizeof(uint64_t), "profile histogram ABI");
