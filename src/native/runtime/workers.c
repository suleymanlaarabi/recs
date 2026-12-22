// Low-latency worker pool using atomics, short adaptive spin, and Linux futex.
// One dispatcher per generation. System tasks share the same pool with ranges.
#define _GNU_SOURCE
#include <limits.h>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>
#include <time.h>

extern __attribute__((cold, noreturn)) void recs_fail(
    const char *code, const char *location, const char *message);

enum {
    LIMIT = 16,
    OPEN = 16,
    GENERATION = 32,
    SPIN_ITERS = 2048,
};

typedef void (*recs_row_kernel)(uint32_t, uint32_t);
typedef void (*recs_range_kernel)(uint32_t, uint32_t, void *);

static unsigned threads, available;
// Claim blocks on demand. A worker that was descheduled before joining
// cannot hold up the next generation or keep a block reserved.
static unsigned job_blocks;
static _Alignas(64) _Atomic unsigned next_block;
static uint32_t job_start, job_count;
static recs_range_kernel job_fn;
static void *job_ctx;

static _Alignas(64) _Atomic uint32_t job_gen;
static _Atomic uint32_t job_remaining;
static _Atomic uint32_t workers_sleeping;
static _Atomic uint32_t main_sleeping;
static _Thread_local bool in_worker;

static inline void cpu_pause(void)
{
#if defined(__x86_64__) || defined(__i386__)
    __builtin_ia32_pause();
#endif
}

static inline void futex_wait(_Atomic uint32_t *addr, uint32_t expected)
{
    syscall(SYS_futex, (uint32_t *)addr, FUTEX_WAIT_PRIVATE, expected, NULL, NULL, 0);
}

static inline void futex_wake(_Atomic uint32_t *addr, int count)
{
    syscall(SYS_futex, (uint32_t *)addr, FUTEX_WAKE_PRIVATE, count, NULL, NULL, 0);
}

static void run_chunks(void)
{
    while (atomic_load_explicit(&next_block, memory_order_relaxed) < job_blocks) {
        unsigned id = atomic_fetch_add_explicit(&next_block, 1, memory_order_relaxed);
        if (id >= job_blocks) break;
        uint32_t first = job_start + (uint32_t)((uint64_t)job_count * id / job_blocks);
        uint32_t end = job_start + (uint32_t)((uint64_t)job_count * (id + 1) / job_blocks);
        job_fn(first, end, job_ctx);
    }
}

static void *worker_main(void *arg)
{
    unsigned id = (unsigned)(uintptr_t)arg;
    uint32_t seen = 0;
    in_worker = true;
    for (;;) {
        uint32_t cur = atomic_load_explicit(&job_gen, memory_order_acquire);
        if (cur == seen) {
            for (unsigned s = 0; s < SPIN_ITERS; ++s) {
                cpu_pause();
                cur = atomic_load_explicit(&job_gen, memory_order_acquire);
                if (cur != seen)
                    break;
            }
        }
        while (cur == seen) {
            atomic_fetch_add_explicit(&workers_sleeping, 1, memory_order_seq_cst);
            cur = atomic_load_explicit(&job_gen, memory_order_acquire);
            if (cur == seen)
                futex_wait(&job_gen, seen);
            atomic_fetch_sub_explicit(&workers_sleeping, 1, memory_order_relaxed);
            cur = atomic_load_explicit(&job_gen, memory_order_acquire);
        }
        seen = cur;
        if (id >= (cur & (GENERATION - 1)))
            continue;
        // The generation and admission bit share a word with the live
        // count. Never read the job until admission succeeds.
        uint32_t ticket = atomic_load_explicit(&job_remaining, memory_order_relaxed);
        uint32_t gate = (cur & ~(GENERATION - 1u)) | OPEN;
        while ((ticket & ~(OPEN - 1u)) == gate &&
               !atomic_compare_exchange_weak_explicit(&job_remaining, &ticket, ticket + 1,
                    memory_order_acquire, memory_order_relaxed)) {}
        if ((ticket & ~(OPEN - 1u)) != gate) continue;
        run_chunks();
        if ((atomic_fetch_sub_explicit(&job_remaining, 1, memory_order_acq_rel)
                & (GENERATION - 1u)) == 1) {
            atomic_thread_fence(memory_order_seq_cst);
            if (atomic_load_explicit(&main_sleeping, memory_order_relaxed))
                futex_wake(&job_remaining, 1);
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

static void ensure_workers(unsigned parts)
{
    if (!threads) {
        cpu_set_t cpus;
        threads = 1;
        available = sched_getaffinity(0, sizeof(cpus), &cpus) ? 1 : (unsigned)CPU_COUNT(&cpus);
        if (available > 1) find_fast_cores(&cpus);
        if (available > LIMIT)
            available = LIMIT;
    }
    if (parts > available)
        parts = available;
    while (threads < parts) {
        pthread_t thread;
        if (pthread_create(&thread, NULL, worker_main, (void *)(uintptr_t)threads)) {
            available = threads;
            break;
        }
        if (threads < fast_threads)
            pthread_setaffinity_np(thread, sizeof(fast_cpus), &fast_cpus);
        pthread_detach(thread);
        ++threads;
    }
}

// A system can expose one synchronous range to idle participants. Only its
// owner reuses the slot, after every claimed block has returned to the join.
typedef struct {
    _Alignas(64) _Atomic unsigned left, pending;
    unsigned blocks;
    uint32_t first, count;
    recs_range_kernel body;
    void *ctx;
} system_range;

typedef struct {
    uint32_t (*invoke)(uint32_t);
    const uint64_t *edges;
    uint64_t all;
    unsigned parts;
    _Atomic uint64_t ready, done;
    _Atomic unsigned ranges;
    _Atomic uint32_t render_changes;
    system_range slots[LIMIT];
} system_graph;

static _Thread_local system_graph *current_graph;
static _Thread_local unsigned current_slot;

static bool help_range(system_range *slot)
{
    unsigned left = atomic_load_explicit(&slot->left, memory_order_relaxed);
    while (left) {
        if (!atomic_compare_exchange_weak_explicit(&slot->left, &left, left - 1,
                memory_order_acquire, memory_order_relaxed)) continue;
        unsigned i = slot->blocks - left;
        uint32_t first = slot->first + (uint32_t)((uint64_t)slot->count * i / slot->blocks);
        uint32_t end = slot->first + (uint32_t)((uint64_t)slot->count * (i+1) / slot->blocks);
        slot->body(first, end, slot->ctx);
        atomic_fetch_sub_explicit(&slot->pending, 1, memory_order_acq_rel);
        return true;
    }
    return false;
}

static void share_range(recs_range_kernel body, uint32_t first, uint32_t count,
                        uint32_t grain, void *ctx)
{
    system_graph *g = current_graph;
    current_graph = NULL;
    system_range *slot = &g->slots[current_slot];
    unsigned bit = 1u << current_slot;
    unsigned blocks = count / grain;
    if (blocks > 8 * g->parts) blocks = 8 * g->parts;
    slot->blocks = blocks;
    slot->first = first;
    slot->count = count;
    slot->body = body;
    slot->ctx = ctx;
    atomic_store_explicit(&slot->pending, blocks, memory_order_relaxed);
    atomic_store_explicit(&slot->left, blocks, memory_order_release);
    atomic_fetch_or_explicit(&g->ranges, bit, memory_order_release);
    while (help_range(slot)) {}
    atomic_fetch_and_explicit(&g->ranges, ~bit, memory_order_relaxed);
    while (atomic_load_explicit(&slot->pending, memory_order_acquire)) cpu_pause();
    current_graph = g;
}

static void consume_systems(uint32_t me, uint32_t end, void *ctx)
{
    (void)end;
    system_graph *g = ctx;
    current_slot = me;
    uint32_t render_changes = 0;
    while (atomic_load_explicit(&g->done, memory_order_acquire) != g->all) {
        uint64_t ready = atomic_load_explicit(&g->ready, memory_order_acquire);
        if (!ready) {
            unsigned ranges = atomic_load_explicit(&g->ranges, memory_order_acquire);
            while (ranges && !help_range(&g->slots[__builtin_ctz(ranges)]))
                ranges &= ranges - 1;
            if (!ranges) cpu_pause();
            continue;
        }
        unsigned i = __builtin_ctzll(ready);
        if (!atomic_compare_exchange_weak_explicit(&g->ready, &ready, ready & (ready-1),
                memory_order_acquire, memory_order_relaxed)) continue;
        current_graph = g;
        render_changes |= g->invoke(i);
        current_graph = NULL;
        // Only the last predecessor sees all inputs in the completion prefix.
        uint64_t bit = UINT64_C(1) << i;
        uint64_t done = atomic_fetch_or_explicit(&g->done, bit, memory_order_acq_rel) | bit;
        uint64_t release = 0;
        for (uint64_t out = g->edges[2*i+1]; out; out &= out - 1) {
            unsigned j = __builtin_ctzll(out);
            if (!(g->edges[2*j] & ~done)) release |= UINT64_C(1) << j;
        }
        if (release) atomic_fetch_or_explicit(&g->ready, release, memory_order_release);
    }
    if (render_changes)
        atomic_fetch_or_explicit(&g->render_changes, render_changes, memory_order_relaxed);
}

void recs_parallel_range(
    recs_range_kernel body, uint32_t start, uint32_t end, uint32_t grain, void *ctx)
{
    if (end <= start)
        return;
    uint32_t count = end - start;
    if (current_graph && grain && count / grain >= 2) {
        share_range(body, start, count, grain, ctx);
        return;
    }
    if (in_worker || grain == 0 || count < grain * 2) {
        body(start, end, ctx);
        return;
    }
    if (!threads)
        ensure_workers(1);
    unsigned parts = count / grain;
    if (parts > available)
        parts = available;
    // Keep at least one full queue of work per participant before
    // waking slower cores. They can still steal from long ranges.
    if (fast_threads > 1 && parts > fast_threads && count / grain < available * 8)
        parts = fast_threads;
    if (parts < 2) {
        body(start, end, ctx);
        return;
    }
    ensure_workers(parts);
    if (parts > threads)
        parts = threads;
    if (parts < 2) {
        body(start, end, ctx);
        return;
    }

    job_start = start;
    job_count = count;
    job_blocks = count / grain;
    if (job_blocks > parts * 8)
        job_blocks = parts * 8;
    atomic_store_explicit(&next_block, 0, memory_order_relaxed);
    job_fn = body;
    job_ctx = ctx;
    uint32_t generation = atomic_load_explicit(&job_gen, memory_order_relaxed);
    generation = (generation & ~(GENERATION - 1u)) + GENERATION;
    atomic_store_explicit(&job_remaining, generation | OPEN, memory_order_release);
    atomic_store_explicit(&job_gen, generation | parts, memory_order_release);
    atomic_thread_fence(memory_order_seq_cst);
    if (atomic_load_explicit(&workers_sleeping, memory_order_relaxed) > 0)
        futex_wake(&job_gen, INT_MAX);

    in_worker = true;
    run_chunks();
    in_worker = false;

    // Closing admission after exhausting the queue makes the job storage
    // reusable as soon as the last admitted worker has returned.
    uint32_t rem = atomic_fetch_and_explicit(&job_remaining, ~OPEN, memory_order_acq_rel) & ~OPEN;
    if (rem != generation) {
        for (unsigned s = 0; s < SPIN_ITERS; ++s) {
            cpu_pause();
            rem = atomic_load_explicit(&job_remaining, memory_order_acquire);
            if (rem == generation)
                break;
        }
    }
    while (rem != generation) {
        atomic_store_explicit(&main_sleeping, 1, memory_order_seq_cst);
        rem = atomic_load_explicit(&job_remaining, memory_order_acquire);
        if (rem != generation)
            futex_wait(&job_remaining, rem);
        atomic_store_explicit(&main_sleeping, 0, memory_order_relaxed);
        rem = atomic_load_explicit(&job_remaining, memory_order_acquire);
    }
}

uint32_t recs_parallel_systems(uint32_t (*invoke)(uint32_t), const uint64_t *edges,
                           uint64_t roots, uint32_t count, uint32_t width)
{
    if (!threads) ensure_workers(1);
    unsigned parts = width < available ? width : available;
    if (fast_threads > 1 && parts > fast_threads) parts = fast_threads;
    if (parts < 2) {
        uint32_t render_changes = 0;
        for (unsigned i = 0; i < count; ++i) render_changes |= invoke(i);
        return render_changes;
    }
    system_graph graph = {
        .invoke = invoke, .edges = edges, .all = UINT64_MAX >> (64 - count),
        .parts = parts, .ready = roots,
    };
    recs_parallel_range(consume_systems, 0, parts, 1, &graph);
    return atomic_load_explicit(&graph.render_changes, memory_order_relaxed);
}

static void rows_adapter(uint32_t first, uint32_t end, void *ctx)
{
    recs_row_kernel body = (recs_row_kernel)(uintptr_t)ctx;
    body(first, end);
}

void recs_parallel_rows(recs_row_kernel body, uint32_t count, uint32_t grain)
{
    recs_parallel_range(rows_adapter, 0, count, grain, (void *)(uintptr_t)body);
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
typedef struct {
    uint32_t first, end, incoming, head, last_successor, depth;
    _Atomic uint32_t pending;
    uint32_t next;
} partition_block;

typedef struct { uint32_t to, next; } partition_edge;
typedef struct { uint32_t group, block; } partition_owner;
typedef struct { _Alignas(64) _Atomic uint32_t head; uint64_t idle; } ready_queue;

extern __attribute__((weak)) void recs_profile_partition(uint64_t, uint64_t, uint64_t,
                                                          uint64_t, uint64_t, uint64_t);
static uint64_t partition_time(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + t.tv_nsec;
}

static struct {
    uint64_t *row_stamp, *end_stamp, version;
    partition_owner *owners;
    partition_block *blocks;
    partition_edge *edges;
    size_t slots_cap, owners_cap, blocks_cap;
    uint32_t count, width, groups, length, size, parts, depth, writers, sinks;
    recs_range_kernel body;
    void *ctx;
    ready_queue ready[LIMIT];
    _Alignas(64) _Atomic uint32_t remaining;
} plan;

static void *partition_storage(void *old, size_t count, size_t stride)
{
    void *p = reallocarray(old, count, stride);
    if (!p) recs_fail("N107", "partition", "partition storage capacity exhausted");
    return p;
}

static bool build_partition(uint32_t count, const uint32_t *rows, uint32_t width,
                            const uint32_t *ends, uint32_t groups, uint32_t length,
                            uint64_t *row_stamp, uint64_t *end_stamp)
{
    size_t slots = (size_t)count * width;
    if (slots > UINT32_MAX)
        recs_fail("N107", "partition", "partition has too many entries");
    if (plan.row_stamp == row_stamp && plan.end_stamp == end_stamp &&
        *row_stamp == plan.version && *end_stamp == plan.version &&
        plan.count == count && plan.width == width && plan.groups == groups &&
        plan.length == length) return false;

    if (slots > plan.slots_cap) {
        plan.slots_cap = slots + slots / 4;
        plan.edges = partition_storage(plan.edges, plan.slots_cap, sizeof(*plan.edges));
    }
    if (length > plan.owners_cap) {
        plan.owners_cap = length + length / 4ull;
        plan.owners = partition_storage(plan.owners, plan.owners_cap, sizeof(*plan.owners));
    }
    if (length) memset(plan.owners, 0, (size_t)length * sizeof(*plan.owners));
    const uint32_t grain = 8;
    size_t bound = (size_t)groups + count / grain;
    if (bound > plan.blocks_cap) {
        plan.blocks_cap = bound + bound / 4;
        plan.blocks = partition_storage(plan.blocks, plan.blocks_cap, sizeof(*plan.blocks));
    }
    uint32_t first = 0, edges = 0;
    plan.size = plan.depth = plan.writers = plan.sinks = 0;
    for (uint32_t g = 0; g < groups; ++g) {
        uint32_t end = ends[g];
        if (end <= first || end > count)
            recs_fail("N111", "partition", "invalid group end");
        while (first < end) {
            uint32_t id = plan.size++;
            ++plan.sinks;
            partition_block *b = &plan.blocks[id];
            b->first = first;
            b->end = end - first > grain ? first + grain : end;
            b->incoming = 0;
            b->depth = 1;
            b->head = b->last_successor = UINT32_MAX;
            for (size_t lane = (size_t)first * width; lane < (size_t)b->end * width; ++lane) {
                uint32_t row = rows[lane];
                if (row == UINT32_MAX) continue;
                if (row >= length) recs_fail("N111", "partition", "row out of bounds");
                ++plan.writers;
                partition_owner *prev = &plan.owners[row];
                if (prev->group == g + 1)
                    recs_fail("N105", "partition", "duplicate writer in group");
                if (prev->group) {
                    partition_block *p = &plan.blocks[prev->block];
                    if (p->last_successor != id) {
                        if (p->head == UINT32_MAX) --plan.sinks;
                        p->last_successor = id;
                        plan.edges[edges] = (partition_edge){id, p->head};
                        p->head = edges++;
                        ++b->incoming;
                        if (b->depth <= p->depth) b->depth = p->depth + 1;
                    }
                }
                *prev = (partition_owner){g + 1, id};
            }
            if (plan.depth < b->depth) plan.depth = b->depth;
            first = b->end;
        }
    }
    if (first != count) recs_fail("N111", "partition", "incomplete group coverage");
    plan.row_stamp = row_stamp;
    plan.end_stamp = end_stamp;
    if (!++plan.version) ++plan.version;
    *row_stamp = *end_stamp = plan.version;
    plan.count = count;
    plan.groups = groups;
    plan.width = width;
    plan.length = length;
    return true;
}

// Each block enters a stack exactly once per dispatch. Its next link stays
// immutable until join, so a failed steal cannot encounter a reused node.
static void publish_block(unsigned q, uint32_t id)
{
    _Atomic uint32_t *head = &plan.ready[q].head;
    uint32_t old = atomic_load_explicit(head, memory_order_relaxed);
    do {
        plan.blocks[id].next = old;
    } while (!atomic_compare_exchange_weak_explicit(head, &old, id,
                memory_order_release, memory_order_relaxed));
}

static void consume_blocks(uint32_t me, uint32_t end, void *ctx)
{
    (void)end;
    (void)ctx;
    // A briefly empty queue can precede a wide fan-out. Stay available
    // until the last block completes, including when a slow core owns it.
    uint64_t idle = 0, since = 0;
    uint32_t next = UINT32_MAX;
    while (next != UINT32_MAX || atomic_load_explicit(&plan.remaining, memory_order_acquire)) {
        uint32_t id = next;
        next = UINT32_MAX;
        for (unsigned i = 0; id == UINT32_MAX && i < plan.parts; ++i) {
            unsigned q = me + i;
            if (q >= plan.parts) q -= plan.parts;
            _Atomic uint32_t *head = &plan.ready[q].head;
            id = atomic_load_explicit(head, memory_order_acquire);
            while (id != UINT32_MAX && !atomic_compare_exchange_weak_explicit(
                head, &id, plan.blocks[id].next, memory_order_acquire, memory_order_acquire)) {}
        }
        if (id == UINT32_MAX) {
            if (recs_profile_partition && !since) since = partition_time();
            cpu_pause();
            continue;
        }
        if (since) {
            idle += partition_time() - since;
            since = 0;
        }
        partition_block *b = &plan.blocks[id];
        plan.body(b->first, b->end, plan.ctx);
        for (uint32_t e = b->head; e != UINT32_MAX; e = plan.edges[e].next) {
            uint32_t to = plan.edges[e].to;
            if (atomic_fetch_sub_explicit(&plan.blocks[to].pending, 1, memory_order_acq_rel) == 1) {
                // Keep one dependent block on the core that just wrote its rows.
                if (next == UINT32_MAX) next = to;
                else publish_block(me, to);
            }
        }
        // Every path ends at a sink. Its last dependency can only be
        // released after all predecessor kernels have completed.
        if (b->head == UINT32_MAX)
            atomic_fetch_sub_explicit(&plan.remaining, 1, memory_order_release);
    }
    if (recs_profile_partition)
        plan.ready[me].idle = idle + (since ? partition_time() - since : 0);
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
    unsigned parts = count / 32;
    if (parts < 2 || plan.size == plan.depth) {
        body(0, count, ctx);
        if (recs_profile_partition)
            recs_profile_partition(rebuilt, cost, 0, plan.depth, plan.writers, (uint64_t)count * width);
        return;
    }
    ensure_workers(parts);
    plan.parts = parts < threads ? parts : threads;
    if (fast_threads > 1 && plan.parts > fast_threads)
        plan.parts = fast_threads;
    plan.body = body;
    plan.ctx = ctx;
    for (unsigned q = 0; q < plan.parts; ++q)
        atomic_store_explicit(&plan.ready[q].head, UINT32_MAX, memory_order_relaxed);
    unsigned q = 0;
    for (uint32_t i = plan.size; i-- > 0;) {
        partition_block *b = &plan.blocks[i];
        atomic_store_explicit(&b->pending, b->incoming, memory_order_relaxed);
        if (!b->incoming) publish_block(q++ % plan.parts, i);
    }
    atomic_store_explicit(&plan.remaining, plan.sinks, memory_order_relaxed);
    recs_parallel_range(consume_blocks, 0, plan.parts, 1, NULL);
    if (recs_profile_partition) {
        uint64_t idle = 0;
        for (unsigned i = 0; i < plan.parts; ++i) idle += plan.ready[i].idle;
        recs_profile_partition(rebuilt, cost, idle, plan.depth, plan.writers, (uint64_t)count * width);
    }
}
