// Low-latency worker pool using atomics, short adaptive spin, and Linux futex.
// Each dispatching thread owns one lane, so the simulation and the renderer can
// run jobs at the same time. Workers serve every lane.
#define _GNU_SOURCE
#include <limits.h>
#include <linux/futex.h>
#include <sys/syscall.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <time.h>

extern __attribute__((cold, noreturn)) void recs_fail(
    const char *code, const char *location, const char *message);

typedef void (*recs_range_kernel)(uint32_t, uint32_t, void *);

enum {
    LIMIT = 16,
    OPEN = 16,
    GENERATION = 32,
    // A few microseconds. Longer waits cost more CPU than a wakeup saves.
    SPIN_ITERS = 128,
    LANES = 2,
};

static _Atomic unsigned threads;
static unsigned available;
static pthread_once_t topology = PTHREAD_ONCE_INIT;
static pthread_mutex_t growth = PTHREAD_MUTEX_INITIALIZER;

// Claim blocks on demand. A worker that was descheduled before joining
// cannot hold up the next generation or keep a block reserved.
typedef struct {
    // The generation, with the number of participants in the low bits.
    _Alignas(64) _Atomic uint32_t posted;
    // The generation, the admission bit and the live workers.
    _Atomic uint32_t remaining;
    _Atomic uint32_t waiting;
    uint32_t start, count;
    unsigned blocks;
    recs_range_kernel fn;
    void *ctx;
    _Alignas(64) _Atomic unsigned next;
} recs_job;
static recs_job jobs[LANES];
static _Atomic unsigned lanes;
static _Thread_local unsigned lane; // one plus the index, zero before the first job

// Every posted job advances the epoch workers sleep on.
static _Alignas(64) _Atomic uint32_t epoch;
// One bit per sleeping worker. A job wakes its own participants only.
static _Atomic uint32_t workers_sleeping;
static _Thread_local bool in_worker;

// A range that a system of a graph offers to the idle participants.
typedef struct {
    // The generation, with the next block in the low bits.
    _Alignas(64) _Atomic uint64_t claim;
    _Atomic uint32_t done, start, count, blocks;
    _Atomic(recs_range_kernel) fn;
    _Atomic(void *) ctx;
} recs_share;

typedef void (*recs_task)(uint32_t);
enum { NODES = 256 };

typedef struct {
    recs_task task;
    // Node i is awaited by next[first[i] .. first[i + 1]].
    const uint32_t *first, *next;
    uint32_t count;
    _Atomic uint32_t waits[NODES];
    // The ready nodes plus one, in the order they became ready.
    _Atomic uint32_t queue[NODES];
    _Alignas(64) _Atomic uint32_t head, tail, finished;
    // Advances whenever an idle participant has something new to look at.
    _Alignas(64) _Atomic uint32_t signal, sleeping;
    recs_share shares[LIMIT];
} recs_graph;

// Set while a system of a graph runs on this thread.
static _Thread_local recs_graph *sharing;
static _Thread_local recs_share *offer;

static inline void cpu_pause(void)
{
#if defined(__x86_64__) || defined(__i386__)
    __builtin_ia32_pause();
#endif
}

static inline void futex_wait_as(_Atomic uint32_t *addr, uint32_t expected, uint32_t self)
{
    syscall(SYS_futex, (uint32_t *)addr, FUTEX_WAIT_BITSET_PRIVATE, expected, NULL, NULL, self);
}

static inline void futex_wake_each(_Atomic uint32_t *addr, uint32_t workers)
{
    syscall(SYS_futex, (uint32_t *)addr, FUTEX_WAKE_BITSET_PRIVATE, INT_MAX, NULL, NULL, workers);
}

static inline void futex_wait(_Atomic uint32_t *addr, uint32_t expected)
{
    syscall(SYS_futex, (uint32_t *)addr, FUTEX_WAIT_PRIVATE, expected, NULL, NULL, 0);
}

static inline void futex_wake(_Atomic uint32_t *addr, int count)
{
    syscall(SYS_futex, (uint32_t *)addr, FUTEX_WAKE_PRIVATE, count, NULL, NULL, 0);
}

static void run_chunks(recs_job *job)
{
    while (atomic_load_explicit(&job->next, memory_order_relaxed) < job->blocks) {
        unsigned id = atomic_fetch_add_explicit(&job->next, 1, memory_order_relaxed);
        if (id >= job->blocks) break;
        uint32_t first = job->start + (uint32_t)((uint64_t)job->count * id / job->blocks);
        uint32_t end = job->start + (uint32_t)((uint64_t)job->count * (id + 1) / job->blocks);
        job->fn(first, end, job->ctx);
    }
}

static void join_job(recs_job *job, uint32_t posted)
{
    // The generation and admission bit share a word with the live
    // count. Never read the job until admission succeeds.
    uint32_t ticket = atomic_load_explicit(&job->remaining, memory_order_relaxed);
    uint32_t gate = (posted & ~(GENERATION - 1u)) | OPEN;
    while ((ticket & ~(OPEN - 1u)) == gate &&
           !atomic_compare_exchange_weak_explicit(&job->remaining, &ticket, ticket + 1,
                memory_order_acquire, memory_order_relaxed)) {}
    if ((ticket & ~(OPEN - 1u)) != gate) return;
    run_chunks(job);
    if ((atomic_fetch_sub_explicit(&job->remaining, 1, memory_order_acq_rel)
            & (GENERATION - 1u)) == 1) {
        atomic_thread_fence(memory_order_seq_cst);
        if (atomic_load_explicit(&job->waiting, memory_order_relaxed))
            futex_wake(&job->remaining, 1);
    }
}

static void *worker_main(void *arg)
{
    unsigned id = (unsigned)(uintptr_t)arg;
    uint32_t seen = 0, served[LANES] = {0};
    const uint32_t self = UINT32_C(1) << id;
    bool worked = false;
    in_worker = true;
    for (;;) {
        uint32_t cur = atomic_load_explicit(&epoch, memory_order_acquire);
        // Another job usually follows the one this worker just finished.
        if (cur == seen && worked) {
            for (unsigned s = 0; s < SPIN_ITERS; ++s) {
                cpu_pause();
                cur = atomic_load_explicit(&epoch, memory_order_acquire);
                if (cur != seen)
                    break;
            }
        }
        while (cur == seen) {
            atomic_fetch_or_explicit(&workers_sleeping, self, memory_order_seq_cst);
            cur = atomic_load_explicit(&epoch, memory_order_acquire);
            if (cur == seen)
                futex_wait_as(&epoch, seen, self);
            atomic_fetch_and_explicit(&workers_sleeping, ~self, memory_order_relaxed);
            cur = atomic_load_explicit(&epoch, memory_order_acquire);
        }
        seen = cur;
        worked = false;
        for (unsigned i = 0; i < LANES; ++i) {
            uint32_t posted = atomic_load_explicit(&jobs[i].posted, memory_order_acquire);
            if (posted == served[i]) continue;
            served[i] = posted;
            if (id < (posted & (GENERATION - 1))) {
                join_job(&jobs[i], posted);
                worked = true;
            }
        }
    }
}

// On hybrid Intel systems the kernel exposes a separate performance
// core PMU. Keep latency-sensitive jobs on those cores when available,
// respecting the process cpuset. Never change the caller's affinity.
static cpu_set_t fast_cpus;
static unsigned fast_threads;
static void find_fast_cores(const cpu_set_t *allowed)
{
    FILE *f = fopen("/sys/devices/cpu_core/cpus", "r");
    if (!f) return;
    unsigned lo, hi;
    while (fscanf(f, "%u", &lo) == 1) {
        hi = lo;
        int sep = fgetc(f);
        if (sep == '-') {
            if (fscanf(f, "%u", &hi) != 1) break;
            sep = fgetc(f);
        }
        for (unsigned i = lo; i <= hi && i < CPU_SETSIZE; ++i)
            if (CPU_ISSET(i, allowed)) CPU_SET(i, &fast_cpus);
        if (sep != ',') break;
    }
    fclose(f);
    unsigned n = CPU_COUNT(&fast_cpus);
    if (n < 2 || n == (unsigned)CPU_COUNT(allowed)) return;

    // Count physical cores once, including when a cpuset excludes a sibling.
    cpu_set_t seen;
    CPU_ZERO(&seen);
    for (unsigned i = 0; i < CPU_SETSIZE; ++i) {
        if (!CPU_ISSET(i, &fast_cpus)) continue;
        char path[96];
        snprintf(path, sizeof(path), "/sys/devices/system/cpu/cpu%u/topology/core_cpus_list", i);
        f = fopen(path, "r");
        unsigned first = i;
        if (f) {
            if (fscanf(f, "%u", &first) != 1 || first >= CPU_SETSIZE) first = i;
            fclose(f);
        }
        CPU_SET(first, &seen);
    }
    fast_threads = CPU_COUNT(&seen);
}

static void read_topology(void)
{
    cpu_set_t cpus;
    available = sched_getaffinity(0, sizeof(cpus), &cpus) ? 1 : (unsigned)CPU_COUNT(&cpus);
    if (available > 1) find_fast_cores(&cpus);
    if (available > LIMIT)
        available = LIMIT;
    atomic_store_explicit(&threads, 1, memory_order_release);
}

// The number of participants a job can have, up to `parts`.
static unsigned ensure_workers(unsigned parts)
{
    pthread_once(&topology, read_topology);
    if (parts > available)
        parts = available;
    unsigned running = atomic_load_explicit(&threads, memory_order_acquire);
    if (running >= parts)
        return parts;
    pthread_mutex_lock(&growth);
    running = atomic_load_explicit(&threads, memory_order_relaxed);
    while (running < parts) {
        pthread_t thread;
        if (pthread_create(&thread, NULL, worker_main, (void *)(uintptr_t)running))
            break;
        if (running < fast_threads)
            pthread_setaffinity_np(thread, sizeof(fast_cpus), &fast_cpus);
        pthread_detach(thread);
        atomic_store_explicit(&threads, ++running, memory_order_release);
    }
    pthread_mutex_unlock(&growth);
    return running < parts ? running : parts;
}

static void graph_signal(recs_graph *graph)
{
    atomic_fetch_add_explicit(&graph->signal, 1, memory_order_seq_cst);
    if (atomic_load_explicit(&graph->sleeping, memory_order_seq_cst))
        futex_wake(&graph->signal, INT_MAX);
}

// Run one block of a shared range, if one is left.
static bool help_share(recs_share *share)
{
    uint64_t claim = atomic_load_explicit(&share->claim, memory_order_acquire);
    for (;;) {
        uint32_t id = (uint32_t)claim;
        uint32_t blocks = atomic_load_explicit(&share->blocks, memory_order_acquire);
        if (id >= blocks)
            return false;
        recs_range_kernel fn = atomic_load_explicit(&share->fn, memory_order_acquire);
        void *ctx = atomic_load_explicit(&share->ctx, memory_order_acquire);
        uint32_t start = atomic_load_explicit(&share->start, memory_order_acquire);
        uint32_t count = atomic_load_explicit(&share->count, memory_order_acquire);
        // A claim of the same generation proves the fields belong to it.
        if (!atomic_compare_exchange_weak_explicit(&share->claim, &claim, claim + 1,
                memory_order_acq_rel, memory_order_acquire))
            continue;
        recs_graph *graph = sharing;
        sharing = NULL;
        fn(start + (uint32_t)((uint64_t)count * id / blocks),
           start + (uint32_t)((uint64_t)count * (id + 1) / blocks), ctx);
        sharing = graph;
        atomic_fetch_add_explicit(&share->done, 1, memory_order_release);
        return true;
    }
}

// A range met inside a system: idle participants take blocks of it.
static void share_range(
    recs_range_kernel body, uint32_t start, uint32_t count, uint32_t grain, void *ctx)
{
    recs_share *share = offer;
    uint32_t blocks = count / grain;
    if (blocks > LIMIT * 4)
        blocks = LIMIT * 4;
    uint64_t generation = (atomic_load_explicit(&share->claim, memory_order_relaxed) >> 32) + 1;
    // Closed until every field is written.
    atomic_store_explicit(&share->claim, generation << 32 | UINT32_MAX, memory_order_release);
    atomic_store_explicit(&share->fn, body, memory_order_release);
    atomic_store_explicit(&share->ctx, ctx, memory_order_release);
    atomic_store_explicit(&share->start, start, memory_order_release);
    atomic_store_explicit(&share->count, count, memory_order_release);
    atomic_store_explicit(&share->blocks, blocks, memory_order_release);
    atomic_store_explicit(&share->done, 0, memory_order_relaxed);
    atomic_store_explicit(&share->claim, generation << 32, memory_order_release);
    graph_signal(sharing);
    while (help_share(share)) {}
    for (unsigned s = 0; atomic_load_explicit(&share->done, memory_order_acquire) != blocks; ++s) {
        if (s < SPIN_ITERS)
            cpu_pause();
        else
            sched_yield();
    }
}

// One participant of a graph: run ready systems, else help a large one.
static void run_graph(uint32_t first, uint32_t end, void *ctx)
{
    (void)end;
    recs_graph *graph = ctx;
    for (;;) {
        uint32_t signal = atomic_load_explicit(&graph->signal, memory_order_seq_cst);
        if (atomic_load_explicit(&graph->finished, memory_order_acquire) == graph->count)
            return;
        uint32_t head = atomic_load_explicit(&graph->head, memory_order_relaxed);
        if (head < atomic_load_explicit(&graph->tail, memory_order_acquire)) {
            uint32_t node = atomic_load_explicit(&graph->queue[head], memory_order_acquire);
            if (!node || !atomic_compare_exchange_strong_explicit(&graph->head, &head, head + 1,
                    memory_order_relaxed, memory_order_relaxed)) {
                cpu_pause();
                continue;
            }
            --node;
            sharing = graph;
            offer = &graph->shares[first];
            graph->task(node);
            sharing = NULL;
            bool woke = false;
            for (uint32_t i = graph->first[node]; i < graph->first[node + 1]; ++i) {
                uint32_t next = graph->next[i];
                if (atomic_fetch_sub_explicit(&graph->waits[next], 1, memory_order_acq_rel) != 1)
                    continue;
                uint32_t at = atomic_fetch_add_explicit(&graph->tail, 1, memory_order_relaxed);
                atomic_store_explicit(&graph->queue[at], next + 1, memory_order_release);
                woke = true;
            }
            if (atomic_fetch_add_explicit(&graph->finished, 1, memory_order_acq_rel) + 1
                    == graph->count || woke)
                graph_signal(graph);
            continue;
        }
        bool helped = false;
        for (unsigned i = 0; i < LIMIT; ++i)
            helped |= help_share(&graph->shares[i]);
        if (helped)
            continue;
        unsigned s = 0;
        while (s < SPIN_ITERS
               && atomic_load_explicit(&graph->signal, memory_order_relaxed) == signal) {
            cpu_pause();
            ++s;
        }
        if (s == SPIN_ITERS) {
            atomic_fetch_add_explicit(&graph->sleeping, 1, memory_order_seq_cst);
            futex_wait(&graph->signal, signal);
            atomic_fetch_sub_explicit(&graph->sleeping, 1, memory_order_relaxed);
        }
    }
}

void recs_parallel_range(
    recs_range_kernel body, uint32_t start, uint32_t end, uint32_t grain, void *ctx);

// Run `count` systems, each once the ones it waits for are done. They are
// numbered in their serial order, which is what one thread follows.
void recs_parallel_graph(recs_task task, uint32_t count, const uint32_t *waits,
    const uint32_t *first, const uint32_t *next, uint32_t parts)
{
    pthread_once(&topology, read_topology);
    if (available < 2 || in_worker || count > NODES) {
        for (uint32_t i = 0; i < count; ++i)
            task(i);
        return;
    }
    recs_graph graph;
    memset(&graph, 0, sizeof(graph));
    graph.task = task;
    graph.first = first;
    graph.next = next;
    graph.count = count;
    uint32_t ready = 0;
    for (uint32_t i = 0; i < count; ++i) {
        atomic_init(&graph.waits[i], waits[i]);
        if (!waits[i])
            atomic_init(&graph.queue[ready++], i + 1);
    }
    atomic_init(&graph.tail, ready);
    // A participant without a ready system helps a large one.
    recs_parallel_range(run_graph, 0, parts < available ? parts : available, 1, &graph);
}

// What the ranges of one loop push into a buffer, joined in the order of the
// loop once all of them are done.
typedef struct {
    uint32_t first, count;
    void *base;
} recs_gathered;

typedef struct {
    _Atomic uint32_t lock;
    uint32_t count, capacity;
    recs_gathered *parts;
} recs_gather;

typedef struct {
    void *base;
    uint32_t count, capacity;
} recs_gather_buffer;

extern size_t recs_capacity(size_t old, size_t needed, size_t limit);
extern void *recs_buffer_grow(
    void *base, uint32_t previous, uint32_t capacity, size_t stride, const char *site);

void recs_gather_add(recs_gather *gather, uint32_t first, void *base, uint32_t count)
{
    if (!count)
        return;
    while (atomic_exchange_explicit(&gather->lock, 1, memory_order_acquire))
        cpu_pause();
    if (gather->count == gather->capacity) {
        gather->capacity = gather->capacity ? gather->capacity * 2 : 64;
        gather->parts = realloc(gather->parts, gather->capacity * sizeof(*gather->parts));
        if (!gather->parts)
            abort();
    }
    // Ranges end almost in order.
    uint32_t at = gather->count++;
    for (; at && gather->parts[at - 1].first > first; --at)
        gather->parts[at] = gather->parts[at - 1];
    gather->parts[at] = (recs_gathered){ first, count, base };
    atomic_store_explicit(&gather->lock, 0, memory_order_release);
}

void recs_gather_join(recs_gather *gather, void *into, size_t stride, const char *site)
{
    recs_gather_buffer *buffer = into;
    size_t total = buffer->count;
    for (uint32_t i = 0; i < gather->count; ++i)
        total += gather->parts[i].count;
    if (total > UINT32_MAX)
        recs_fail("N107", site, "buffer length exhausted");
    if (total > buffer->capacity) {
        uint32_t next = (uint32_t)recs_capacity(buffer->capacity, total, UINT32_MAX);
        buffer->base = recs_buffer_grow(buffer->base, buffer->capacity, next, stride, site);
        buffer->capacity = next;
    }
    for (uint32_t i = 0; i < gather->count; ++i) {
        recs_gathered part = gather->parts[i];
        memcpy((char *)buffer->base + buffer->count * stride, part.base, part.count * stride);
        buffer->count += part.count;
        free(part.base);
    }
    gather->count = 0;
}

void recs_parallel_range(
    recs_range_kernel body, uint32_t start, uint32_t end, uint32_t grain, void *ctx)
{
    if (end <= start)
        return;
    uint32_t count = end - start;
    if (sharing && grain && count >= grain * 2) {
        share_range(body, start, count, grain, ctx);
        return;
    }
    if (in_worker || grain == 0 || count < grain * 2) {
        body(start, end, ctx);
        return;
    }
    if (!lane)
        lane = atomic_fetch_add_explicit(&lanes, 1, memory_order_relaxed) + 1;
    if (lane > LANES) {
        body(start, end, ctx);
        return;
    }
    pthread_once(&topology, read_topology);
    unsigned parts = count / grain;
    if (parts > available)
        parts = available;
    // Keep at least one full queue of work per participant before
    // waking slower cores. They can still steal from long ranges.
    if (fast_threads > 1 && parts > fast_threads && count / grain < available * 8)
        parts = fast_threads;
    if (parts >= 2)
        parts = ensure_workers(parts);
    if (parts < 2) {
        body(start, end, ctx);
        return;
    }

    recs_job *job = &jobs[lane - 1];
    job->start = start;
    job->count = count;
    job->blocks = count / grain;
    if (job->blocks > parts * 8)
        job->blocks = parts * 8;
    atomic_store_explicit(&job->next, 0, memory_order_relaxed);
    job->fn = body;
    job->ctx = ctx;
    uint32_t generation = atomic_load_explicit(&job->posted, memory_order_relaxed);
    generation = (generation & ~(GENERATION - 1u)) + GENERATION;
    atomic_store_explicit(&job->remaining, generation | OPEN, memory_order_release);
    atomic_store_explicit(&job->posted, generation | parts, memory_order_release);
    atomic_fetch_add_explicit(&epoch, 1, memory_order_seq_cst);
    atomic_thread_fence(memory_order_seq_cst);
    const uint32_t asleep = atomic_load_explicit(&workers_sleeping, memory_order_relaxed)
        & ((UINT32_C(1) << parts) - 1);
    if (asleep)
        futex_wake_each(&epoch, asleep);

    in_worker = true;
    run_chunks(job);
    in_worker = false;

    // Closing admission after exhausting the queue makes the job storage
    // reusable as soon as the last admitted worker has returned.
    uint32_t rem = atomic_fetch_and_explicit(&job->remaining, ~OPEN, memory_order_acq_rel) & ~OPEN;
    if (rem != generation) {
        for (unsigned s = 0; s < SPIN_ITERS; ++s) {
            cpu_pause();
            rem = atomic_load_explicit(&job->remaining, memory_order_acquire);
            if (rem == generation)
                break;
        }
    }
    while (rem != generation) {
        atomic_store_explicit(&job->waiting, 1, memory_order_seq_cst);
        rem = atomic_load_explicit(&job->remaining, memory_order_acquire);
        if (rem != generation)
            futex_wait(&job->remaining, rem);
        atomic_store_explicit(&job->waiting, 0, memory_order_relaxed);
        rem = atomic_load_explicit(&job->remaining, memory_order_acquire);
    }
}

// Per-slot (generation, iteration) atomic stamps for safe indirect indexing in
// `parallel for`. Same iteration hits the relaxed-load fast path; another
// iteration touching the same slot traps deterministically with N105.
typedef struct {
    _Atomic uint64_t *stamps;
    uint32_t capacity;
    uint32_t gen;
} recs_claims;

uint64_t recs_claims_begin(recs_claims *claims, uint32_t count)
{
    if (count > claims->capacity) {
        uint32_t next = claims->capacity ? claims->capacity : 64;
        while (next < count)
            next = next > UINT32_MAX / 2 ? count : next * 2;
        _Atomic uint64_t *fresh = (_Atomic uint64_t *)calloc(next, sizeof(uint64_t));
        if (!fresh)
            recs_fail("N107", "parallel for", "world storage capacity exhausted");
        free(claims->stamps);
        claims->stamps = fresh;
        claims->capacity = next;
        claims->gen = 0;
    }
    claims->gen += 1;
    if (claims->gen == (1u << 30)) {
        if (claims->stamps && claims->capacity)
            memset(claims->stamps, 0, (size_t)claims->capacity * sizeof(uint64_t));
        claims->gen = 1;
    }
    return ((uint64_t)claims->gen) << 32;
}

void recs_claims_check(
    recs_claims *claims, uint32_t index, uint64_t gen_shifted, uint32_t iter, uint32_t write,
    const char *site)
{
    // One reader can upgrade its own claim. Multiple readers exclude all writers.
    const uint64_t writer = UINT64_C(1) << 63;
    const uint64_t shared = UINT64_C(1) << 62;
    _Atomic uint64_t *slot = &claims->stamps[index];
    uint64_t cur = atomic_load_explicit(slot, memory_order_relaxed);
    for (;;) {
        uint64_t want = gen_shifted | iter | (write ? writer : 0);
        if ((cur & UINT64_C(0x3fffffff00000000)) == gen_shifted) {
            if (!(cur & shared) && (uint32_t)cur == iter) {
                if (!write || (cur & writer)) return;
            } else {
                if (write || (cur & writer))
                    recs_fail("N105", site, "conflicting indirect access across parallel iterations");
                if (cur & shared) return;
                want = gen_shifted | shared;
            }
        }
        if (atomic_compare_exchange_weak_explicit(
                slot, &cur, want, memory_order_acq_rel, memory_order_relaxed))
            return;
    }
}

void recs_claims_drop(recs_claims *claims)
{
    free(claims->stamps);
    claims->stamps = NULL;
    claims->capacity = 0;
    claims->gen = 0;
}

// A partition describes all writable rows of each iteration. Only the
// dispatcher rebuilds the plan, between joins. Keep one bounded high-water
// cache. Generated code clears a table's validation stamp before mutation.
// Stamp addresses identify global buffers independently of backing storage.
// Iterations of one group never share a row, so workers claim its blocks in
// any order. A group starts once every block of the previous one is done.
typedef struct {
    _Alignas(64) _Atomic uint32_t next;
    uint32_t first, count, blocks;
    _Alignas(64) _Atomic uint32_t done;
} partition_group;

extern __attribute__((weak)) void recs_profile_partition(uint64_t, uint64_t, uint64_t,
                                                          uint64_t, uint64_t, uint64_t);
static uint64_t partition_time(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + t.tv_nsec;
}

enum { PARTITION_GRAIN = 8 };

static struct {
    uint64_t *row_stamp, *end_stamp, version;
    uint32_t *owners;
    partition_group *groups;
    size_t owners_cap, groups_cap;
    uint32_t count, width, group_count, length, blocks, writers;
    recs_range_kernel body;
    void *ctx;
    _Atomic uint64_t idle;
} plan;

static bool build_partition(uint32_t count, const uint32_t *rows, uint32_t width,
                            const uint32_t *ends, uint32_t groups, uint32_t length,
                            uint64_t *row_stamp, uint64_t *end_stamp)
{
    if ((uint64_t)count * width > UINT32_MAX)
        recs_fail("N107", "partition", "partition has too many entries");
    if (plan.row_stamp == row_stamp && plan.end_stamp == end_stamp &&
        *row_stamp == plan.version && *end_stamp == plan.version &&
        plan.count == count && plan.width == width && plan.group_count == groups &&
        plan.length == length) return false;

    if (length > plan.owners_cap) {
        plan.owners_cap = length + length / 4ull;
        plan.owners = reallocarray(plan.owners, plan.owners_cap, sizeof(*plan.owners));
        if (!plan.owners) recs_fail("N107", "partition", "partition storage capacity exhausted");
    }
    if (length) memset(plan.owners, 0, (size_t)length * sizeof(*plan.owners));
    if (groups > plan.groups_cap) {
        plan.groups_cap = groups + groups / 4ull;
        free(plan.groups);
        plan.groups = aligned_alloc(64, plan.groups_cap * sizeof(*plan.groups));
        if (!plan.groups) recs_fail("N107", "partition", "partition storage capacity exhausted");
    }
    uint32_t first = 0;
    plan.blocks = plan.writers = 0;
    for (uint32_t g = 0; g < groups; ++g) {
        uint32_t end = ends[g];
        if (end <= first || end > count)
            recs_fail("N111", "partition", "invalid group end");
        for (size_t lane = (size_t)first * width; lane < (size_t)end * width; ++lane) {
            uint32_t row = rows[lane];
            if (row == UINT32_MAX) continue;
            if (row >= length) recs_fail("N111", "partition", "row out of bounds");
            if (plan.owners[row] == g + 1)
                recs_fail("N105", "partition", "duplicate writer in group");
            plan.owners[row] = g + 1;
            ++plan.writers;
        }
        partition_group *group = &plan.groups[g];
        group->first = first;
        group->count = end - first;
        group->blocks = (group->count - 1) / PARTITION_GRAIN + 1;
        plan.blocks += group->blocks;
        first = end;
    }
    if (first != count) recs_fail("N111", "partition", "incomplete group coverage");
    plan.row_stamp = row_stamp;
    plan.end_stamp = end_stamp;
    if (!++plan.version) ++plan.version;
    *row_stamp = *end_stamp = plan.version;
    plan.count = count;
    plan.group_count = groups;
    plan.width = width;
    plan.length = length;
    return true;
}

// Every participant walks all groups. One that joins late finds the earlier
// groups complete, so no group ever waits for a missing worker.
static void run_groups(uint32_t start, uint32_t end, void *ctx)
{
    (void)start;
    (void)end;
    (void)ctx;
    uint64_t idle = 0;
    for (uint32_t g = 0; g < plan.group_count; ++g) {
        partition_group *group = &plan.groups[g];
        uint32_t done = 0;
        while (atomic_load_explicit(&group->next, memory_order_relaxed) < group->blocks) {
            uint32_t block = atomic_fetch_add_explicit(&group->next, 1, memory_order_relaxed);
            if (block >= group->blocks) break;
            uint32_t first = block * PARTITION_GRAIN;
            uint32_t left = group->count - first;
            first += group->first;
            plan.body(first, first + (left < PARTITION_GRAIN ? left : PARTITION_GRAIN), plan.ctx);
            ++done;
        }
        if (done) atomic_fetch_add_explicit(&group->done, done, memory_order_acq_rel);
        if (atomic_load_explicit(&group->done, memory_order_acquire) == group->blocks) continue;
        uint64_t since = recs_profile_partition ? partition_time() : 0;
        while (atomic_load_explicit(&group->done, memory_order_acquire) != group->blocks)
            cpu_pause();
        if (recs_profile_partition) idle += partition_time() - since;
    }
    if (idle) atomic_fetch_add_explicit(&plan.idle, idle, memory_order_relaxed);
}

void recs_parallel_partition(recs_range_kernel body, uint32_t start, uint32_t end,
    void *ctx, const uint32_t *rows, uint32_t count, uint32_t width,
    const uint32_t *ends, uint32_t groups, uint32_t length,
    uint64_t *row_stamp, uint64_t *end_stamp)
{
    if (start || end != count || (!count != !groups))
        recs_fail("N111", "partition", "range does not cover partition");
    if (!count) return;
    if (in_worker) recs_fail("N105", "partition", "nested partition");
    uint64_t start_ns = recs_profile_partition ? partition_time() : 0;
    bool rebuilt = build_partition(count, rows, width, ends, groups, length,
                                   row_stamp, end_stamp);
    uint64_t cost = recs_profile_partition ? partition_time() - start_ns : 0;
    unsigned parts = count / (PARTITION_GRAIN * 4);
    atomic_store_explicit(&plan.idle, 0, memory_order_relaxed);
    if (parts > 1 && plan.blocks != groups) {
        parts = ensure_workers(parts);
        if (fast_threads > 1 && parts > fast_threads) parts = fast_threads;
        plan.body = body;
        plan.ctx = ctx;
        for (uint32_t g = 0; g < groups; ++g) {
            atomic_store_explicit(&plan.groups[g].next, 0, memory_order_relaxed);
            atomic_store_explicit(&plan.groups[g].done, 0, memory_order_relaxed);
        }
        recs_parallel_range(run_groups, 0, parts, 1, NULL);
    } else body(0, count, ctx);
    if (recs_profile_partition)
        recs_profile_partition(rebuilt, cost, atomic_load_explicit(&plan.idle, memory_order_relaxed),
                               groups, plan.writers, (uint64_t)count * width);
}
