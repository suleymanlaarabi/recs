// Low-latency worker pool using atomics, short adaptive spin, and Linux futex.
// Fixed-world and parallel-for kernels have a single dispatcher and cannot nest.
#define _GNU_SOURCE
#include <limits.h>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

extern __attribute__((cold, noreturn)) void recs_fail(
    const char *code, const char *location, const char *message);

enum {
    LIMIT = 16,
    SPIN_ITERS = 2048,
};

typedef void (*recs_row_kernel)(uint32_t, uint32_t);
typedef void (*recs_range_kernel)(uint32_t, uint32_t, void *);

static unsigned threads, available;
// Give each participant one block and let fast cores take the remaining
// blocks. Keep the work queue off the completion counter's cache line.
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

static void run_chunk(unsigned id)
{
    do {
        uint32_t first = job_start + (uint32_t)((uint64_t)job_count * id / job_blocks);
        uint32_t end = job_start + (uint32_t)((uint64_t)job_count * (id + 1) / job_blocks);
        job_fn(first, end, job_ctx);
        if (atomic_load_explicit(&next_block, memory_order_relaxed) >= job_blocks)
            break;
        id = atomic_fetch_add_explicit(&next_block, 1, memory_order_relaxed);
    } while (id < job_blocks);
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
        // A late worker must test membership in the generation it saw.
        // Reading job_blocks here races with publication of the next range.
        if (id >= (cur & 31u))
            continue;
        run_chunk(id);
        if (atomic_fetch_sub_explicit(&job_remaining, 1, memory_order_acq_rel) == 1) {
            atomic_thread_fence(memory_order_seq_cst);
            if (atomic_load_explicit(&main_sleeping, memory_order_relaxed))
                futex_wake(&job_remaining, 1);
        }
    }
}

static void ensure_workers(unsigned parts)
{
    if (!threads) {
        cpu_set_t cpus;
        threads = 1;
        available = sched_getaffinity(0, sizeof(cpus), &cpus) ? 1 : (unsigned)CPU_COUNT(&cpus);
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
        pthread_detach(thread);
        ++threads;
    }
}

void recs_parallel_range(
    recs_range_kernel body, uint32_t start, uint32_t end, uint32_t grain, void *ctx)
{
    if (end <= start)
        return;
    uint32_t count = end - start;
    if (in_worker || grain == 0 || count < grain * 2) {
        body(start, end, ctx);
        return;
    }
    if (!threads)
        ensure_workers(1);
    unsigned parts = count / grain;
    if (parts > available)
        parts = available;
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
    atomic_store_explicit(&next_block, parts, memory_order_relaxed);
    job_fn = body;
    job_ctx = ctx;
    atomic_store_explicit(&job_remaining, parts - 1, memory_order_relaxed);
    uint32_t generation = atomic_load_explicit(&job_gen, memory_order_relaxed);
    atomic_store_explicit(&job_gen, ((generation & ~31u) + 32u) | parts, memory_order_release);
    atomic_thread_fence(memory_order_seq_cst);
    if (atomic_load_explicit(&workers_sleeping, memory_order_relaxed) > 0)
        futex_wake(&job_gen, INT_MAX);

    in_worker = true;
    run_chunk(0);
    in_worker = false;

    uint32_t rem = atomic_load_explicit(&job_remaining, memory_order_acquire);
    if (rem != 0) {
        for (unsigned s = 0; s < SPIN_ITERS; ++s) {
            cpu_pause();
            rem = atomic_load_explicit(&job_remaining, memory_order_acquire);
            if (rem == 0)
                break;
        }
    }
    while (rem != 0) {
        atomic_store_explicit(&main_sleeping, 1, memory_order_seq_cst);
        rem = atomic_load_explicit(&job_remaining, memory_order_acquire);
        if (rem != 0)
            futex_wait(&job_remaining, rem);
        atomic_store_explicit(&main_sleeping, 0, memory_order_relaxed);
        rem = atomic_load_explicit(&job_remaining, memory_order_acquire);
    }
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
