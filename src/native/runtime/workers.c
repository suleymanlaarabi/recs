// Fixed-world kernels have a single dispatcher and cannot nest or publish.
// Workers sleep between invocations and live until the process exits.
#define _GNU_SOURCE
#include <pthread.h>
#include <sched.h>
#include <stdint.h>

enum { LIMIT = 8 };
typedef void (*kernel)(uint32_t, uint32_t);
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t ready = PTHREAD_COND_INITIALIZER;
static pthread_cond_t done = PTHREAD_COND_INITIALIZER;
static unsigned threads, available, active, remaining;
static uint64_t generation;
static uint32_t rows;
static kernel run;

static void chunk(unsigned id)
{
    uint32_t first = (uint64_t)rows * id / active;
    uint32_t end = (uint64_t)rows * (id + 1) / active;
    run(first, end);
}

static void *worker(void *arg)
{
    unsigned id = (uintptr_t)arg;
    uint64_t seen = 0;
    pthread_mutex_lock(&lock);
    for (;;) {
        while (generation == seen) pthread_cond_wait(&ready, &lock);
        seen = generation;
        if (id >= active) continue;
        pthread_mutex_unlock(&lock);
        chunk(id);
        pthread_mutex_lock(&lock);
        if (!--remaining) pthread_cond_signal(&done);
    }
}

void recs_parallel_rows(kernel body, uint32_t count, uint32_t grain)
{
    if (!threads) {
        cpu_set_t cpus;
        threads = 1;
        available = sched_getaffinity(0, sizeof(cpus), &cpus) ? 1 : CPU_COUNT(&cpus);
        if (available > LIMIT) available = LIMIT;
    }
    unsigned parts = count / grain;
    if (parts > available) parts = available;
    while (threads < parts) {
        pthread_t thread;
        if (pthread_create(&thread, NULL, worker, (void *)(uintptr_t)threads)) {
            available = parts = threads;
            break;
        }
        pthread_detach(thread);
        ++threads;
    }
    if (parts < 2) {
        body(0, count);
        return;
    }
    pthread_mutex_lock(&lock);
    active = parts;
    remaining = parts - 1;
    rows = count;
    run = body;
    ++generation;
    pthread_cond_broadcast(&ready);
    pthread_mutex_unlock(&lock);
    chunk(0);
    pthread_mutex_lock(&lock);
    while (remaining) pthread_cond_wait(&done, &lock);
    pthread_mutex_unlock(&lock);
}
