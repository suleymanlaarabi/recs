// Actual reads for a calculation whose source can change between evaluations.
typedef struct { uintptr_t address; size_t size; } recs_read_source;
typedef struct { size_t index; uint64_t epoch; } recs_read_bucket;
typedef struct {
    recs_read_source *sources;
    recs_read_bucket *buckets;
    size_t count, capacity, bucket_count;
    uint64_t epoch;
} recs_read_log;

static recs_read_log *recs_active_reads;

static inline size_t recs_read_bucket_at(recs_read_source source, size_t mask)
{
    uint64_t key = source.address + source.size;
    key = (key ^ (key >> 30)) * UINT64_C(0xbf58476d1ce4e5b9);
    key = (key ^ (key >> 27)) * UINT64_C(0x94d049bb133111eb);
    return (size_t)(key ^ (key >> 31)) & mask;
}

static __attribute__((cold, noinline)) void recs_grow_read_buckets(recs_read_log *log, size_t count)
{
    const char *site = "derived dependencies";
    if (count > PTRDIFF_MAX / sizeof(*log->buckets))
        recs_storage_error(site);
    recs_read_bucket *buckets = calloc(count, sizeof(*buckets));
    if (!buckets)
        recs_storage_error(site);
    for (size_t i = 0; i < log->count; ++i) {
        size_t at = recs_read_bucket_at(log->sources[i], count - 1);
        while (buckets[at].epoch)
            at = (at + 1) & (count - 1);
        buckets[at] = (recs_read_bucket){i, log->epoch};
    }
    free(log->buckets);
    log->buckets = buckets;
    log->bucket_count = count;
}

static inline void recs_record_read(recs_read_log *log, const void *address, size_t size)
{
    const recs_read_source source = {(uintptr_t)address, size};
    if (log->count < 8 && !log->bucket_count) {
        for (size_t i = 0; i < log->count; ++i)
            if (log->sources[i].address == source.address && log->sources[i].size == size)
                return;
    } else {
        if (log->count >= log->bucket_count / 2)
            recs_grow_read_buckets(log, log->bucket_count ? log->bucket_count * 2 : 32);
        const size_t mask = log->bucket_count - 1;
        size_t at = recs_read_bucket_at(source, mask);
        while (log->buckets[at].epoch == log->epoch) {
            const recs_read_source previous = log->sources[log->buckets[at].index];
            if (previous.address == source.address && previous.size == size)
                return;
            at = (at + 1) & mask;
        }
        log->buckets[at] = (recs_read_bucket){log->count, log->epoch};
    }
    if (log->count == log->capacity) {
        const char *site = "derived dependencies";
        const size_t limit = PTRDIFF_MAX / sizeof(*log->sources);
        if (log->count == limit)
            recs_storage_error(site);
        const size_t capacity = recs_capacity(log->capacity, log->count + 1, limit);
        log->sources = RECS_GROW(log->sources, NULL, log->count, capacity, site);
        log->capacity = capacity;
    }
    log->sources[log->count++] = source;
}

static int recs_compare_read_sources(const void *left, const void *right)
{
    const recs_read_source *a = left, *b = right;
    return (a->address > b->address) - (a->address < b->address);
}

static inline void recs_finish_reads(recs_read_log *log)
{
    if (log->count < 2)
        return;
    qsort(log->sources, log->count, sizeof(*log->sources), recs_compare_read_sources);
    size_t kept = 1;
    for (size_t i = 1; i < log->count; ++i) {
        recs_read_source *current = &log->sources[kept - 1];
        const recs_read_source next = log->sources[i];
        const size_t offset = next.address - current->address;
        if (offset <= current->size) {
            if (next.size > current->size - offset)
                current->size = offset + next.size;
        } else {
            log->sources[kept++] = next;
        }
    }
    log->count = kept;
}

static inline bool recs_reads_overlap(const recs_read_log *log, const void *address, size_t bytes)
{
    const uintptr_t begin = (uintptr_t)address;
    size_t low = 0, high = log->count;
    while (low < high) {
        const size_t mid = low + (high - low) / 2;
        const recs_read_source source = log->sources[mid];
        if (begin >= source.address && begin - source.address >= source.size)
            low = mid + 1;
        else if (source.address >= begin && source.address - begin >= bytes)
            high = mid;
        else
            return true;
    }
    return false;
}

static inline void recs_begin_reads(recs_read_log *log)
{
    log->count = 0;
    if (++log->epoch == 0) {
        if (log->bucket_count)
            memset(log->buckets, 0, log->bucket_count * sizeof(*log->buckets));
        log->epoch = 1;
    }
}
