// Standalone storage prototype. Run with GCC -O3 and a row count.
// The current native backend does not link this file.
#include "metrics.h"
#include <assert.h>

enum { PAGE_SHIFT = 8, PAGE_SIZE = 1 << PAGE_SHIFT, PAGE_MASK = PAGE_SIZE - 1 };

typedef struct {
    void *slots[PAGE_SIZE];
} directory;

typedef struct {
    uint32_t destination; // Zero means the initial row. Other values are one-based.
    uint32_t generation;  // Zero means the initial generation. Two is retired here.
} exception;

typedef struct {
    uint64_t changed[PAGE_SIZE / 64];
    exception entries[PAGE_SIZE];
} location_page;

typedef struct {
    directory *values, *locations;
    uint32_t *dense;
    uint32_t count;
} block;

static void *allocate(size_t count, size_t size)
{
    void *memory = calloc(count, size);
    if (!memory) abort();
    return memory;
}

static void *page(directory **root, uint32_t index, size_t stride)
{
    // One directory lookup per bound page. The directory uses only the
    // high bits of the original logical slot.
    if (!*root) {
        if (!stride) return NULL;
        *root = allocate(1, sizeof(directory));
    }
    directory *node = *root;
    for (unsigned shift = 24; shift > PAGE_SHIFT; shift -= PAGE_SHIFT) {
        void **child = &node->slots[(index >> shift) & PAGE_MASK];
        if (!*child) {
            if (!stride) return NULL;
            *child = allocate(1, sizeof(directory));
        }
        node = *child;
    }
    void **leaf = &node->slots[(index >> PAGE_SHIFT) & PAGE_MASK];
    if (!*leaf && stride) *leaf = allocate(PAGE_SIZE, stride);
    return *leaf;
}

static void release(directory *node, unsigned levels)
{
    if (!node) return;
    for (unsigned i = 0; i < PAGE_SIZE; ++i) {
        if (levels) release(node->slots[i], levels - 1);
        else free(node->slots[i]);
    }
    free(node);
}

static inline uint32_t initial(uint32_t row)
{
    return row * 3u + 7u;
}

__attribute__((noipa))
static uint32_t *bind_write(block *source, uint32_t row)
{
    uint32_t *values = page(&source->values, row, 0);
    if (!values) {
        values = page(&source->values, row, sizeof(*values));
        const uint32_t first = row & ~((uint32_t)PAGE_MASK);
        const uint32_t count = source->count - first;
        for (uint32_t i = 0; i < PAGE_SIZE && i < count; ++i)
            values[i] = initial(first + i);
    }
    return values;
}

static uint32_t read_initial_row(block *source, uint32_t row)
{
    if (source->dense) return source->dense[row];
    uint32_t *values = page(&source->values, row, 0);
    return values ? values[row & PAGE_MASK] : initial(row);
}

static inline uint64_t handle(uint32_t slot, uint32_t generation)
{
    return ((uint64_t)generation << 32) | slot;
}

static bool lookup(block *source, uint64_t entity, uint32_t *value, const uint32_t *destination)
{
    const uint32_t slot = (uint32_t)entity;
    if (slot >= source->count || (entity >> 32) != 1) return false;
    const location_page *changes = page(&source->locations, slot, 0);
    const exception change = changes ? changes->entries[slot & PAGE_MASK] : (exception){0};
    if (change.generation) return false;
    *value = change.destination ? destination[change.destination - 1]
                                : read_initial_row(source, slot);
    return true;
}

static exception *bind_change(block *source, uint32_t row)
{
    location_page *changes = page(&source->locations, row, sizeof(*changes));
    const unsigned offset = row & PAGE_MASK;
    changes->changed[offset / 64] |= UINT64_C(1) << (offset % 64);
    return &changes->entries[offset];
}

static void move(block *source, uint32_t row, uint32_t *destination, uint32_t target)
{
    destination[target] = read_initial_row(source, row);
    bind_change(source, row)->destination = target + 1;
}

static void retire(block *source, uint32_t row)
{
    *bind_change(source, row) = (exception){.generation = 2};
}

static uint64_t sum_span(const uint32_t *values, uint32_t base, unsigned first, unsigned end)
{
    uint64_t sum = 0;
    if (values) {
        for (unsigned i = first; i < end; ++i) sum += values[i];
    } else {
        for (unsigned i = first; i < end; ++i) sum += initial(base + i);
    }
    return sum;
}

static uint64_t scan_original(block *source)
{
    uint64_t sum = 0;
    for (uint32_t base = 0; base < source->count;) {
        const uint32_t left = source->count - base;
        const unsigned count = left < PAGE_SIZE ? left : PAGE_SIZE;
        const location_page *changes = page(&source->locations, base, 0);
        const uint32_t *values = source->dense ? source->dense + base : page(&source->values, base, 0);
        unsigned first = 0;
        if (changes) {
            for (unsigned word = 0; word < PAGE_SIZE / 64; ++word) {
                for (uint64_t bits = changes->changed[word]; bits; bits &= bits - 1) {
                    const unsigned skip = word * 64 + (unsigned)__builtin_ctzll(bits);
                    sum += sum_span(values, base, first, skip);
                    first = skip + 1;
                }
            }
        }
        sum += sum_span(values, base, first, count);
        base += count;
    }
    return sum;
}

static void bind_dense(block *source)
{
    source->dense = allocate(source->count, sizeof(*source->dense));
    for (uint32_t first = 0; first < source->count;) {
        const uint32_t left = source->count - first;
        const uint32_t count = left < PAGE_SIZE ? left : PAGE_SIZE;
        const uint32_t *values = page(&source->values, first, 0);
        if (values) memcpy(source->dense + first, values, count * sizeof(*values));
        else
            for (uint32_t i = 0; i < count; ++i)
                source->dense[first + i] = initial(first + i);
        first += count;
    }
    release(source->values, 2);
    source->values = NULL;
}

__attribute__((noipa))
static uint64_t dense_kernel(uint32_t *values, uint32_t count)
{
    uint64_t sum = 0;
    for (uint32_t i = 0; i < count; ++i) {
        values[i] += 1;
        sum += values[i];
    }
    return sum;
}

static uint64_t timed_scan(uint32_t *values, uint32_t count)
{
    uint64_t counts[6] = {0};
    const int counters = open_counters();
    if (counters >= 0 && ioctl(counters, PERF_EVENT_IOC_ENABLE, PERF_IOC_FLAG_GROUP)) abort();
    const uint64_t start = now();
    uint64_t sum = 0;
    for (unsigned pass = 0; pass < 100; ++pass) sum += dense_kernel(values, count);
    const uint64_t elapsed = now() - start;
    read_counters(counters, counts);
    metrics(sum, elapsed, counts);
    return sum;
}

int main(int argc, char **argv)
{
    if (argc != 2) return 2;
    const unsigned long count = strtoul(argv[1], NULL, 10);
    if (count < PAGE_SIZE || count > UINT32_MAX) return 2;
    block source = {.count = (uint32_t)count};
    const uint32_t row = source.count / 2;
    const uint32_t far = UINT32_MAX / 4;
    block sparse = {.count = UINT32_MAX};
    assert(!sparse.values && !sparse.locations);

    uint64_t start = now();
    uint32_t *bound = bind_write(&sparse, far);
    bound[far & PAGE_MASK] = 123;
    const uint64_t first = now() - start;
    start = now();
    // Force observable individual stores through the already bound page.
    volatile uint32_t *cell = &bound[far & PAGE_MASK];
    for (uint32_t i = 0; i < 100000; ++i) *cell = i;
    const uint64_t stores = now() - start;
    start = now();
    for (uint32_t i = 0; i < 100000; ++i)
        bind_write(&sparse, far)[far & PAGE_MASK] = i;
    const uint64_t point_writes = now() - start;

    uint32_t destination[1] = {0}, value;
    assert(lookup(&sparse, handle(far, 1), &value, destination) && value == 99999);
    start = now();
    move(&sparse, far, destination, 0);
    const uint64_t transition = now() - start;
    assert(lookup(&sparse, handle(far, 1), &value, destination) && value == 99999);
    retire(&sparse, far);
    assert(!lookup(&sparse, handle(far, 1), &value, destination));
    assert(lookup(&sparse, handle(far - 1, 1), &value, destination) && value == initial(far - 1));
    printf("first_write_ns=%" PRIu64 " bound_stores_100k_ns=%" PRIu64
           " existing_page_writes_100k_ns=%" PRIu64 " first_transition_ns=%" PRIu64 "\n",
           first, stores, point_writes, transition);

    bind_write(&source, row)[row & PAGE_MASK] = 123;
    const uint32_t moved = row - 1;
    const uint32_t retired = source.count - 1;
    move(&source, moved, destination, 0);
    retire(&source, retired);
    uint64_t original = 0;
    for (uint32_t i = 0; i < source.count; ++i)
        if (i != moved && i != retired) original += i == row ? 123 : initial(i);
    assert(scan_original(&source) == original);
    assert(lookup(&source, handle(moved, 1), &value, destination) && value == initial(moved));
    release(source.locations, 2);
    source.locations = NULL;

    start = now();
    bind_dense(&source);
    printf("dense_materialization_ns=%" PRIu64 "\n", now() - start);
    uint32_t *direct = allocate(count, sizeof(*direct));
    for (uint32_t i = 0; i < source.count; ++i) direct[i] = initial(i);
    direct[row] = 123;
    puts("prototype, then direct C: digest ns cycles branch_misses cache_misses peak_kb");
    const uint64_t prototype = timed_scan(source.dense, source.count);
    const uint64_t reference = timed_scan(direct, source.count);
    assert(prototype == reference);
    assert(!memcmp(source.dense, direct, count * sizeof(*direct)));

    free(direct);
    free(source.dense);
    release(sparse.values, 2);
    release(sparse.locations, 2);
}
