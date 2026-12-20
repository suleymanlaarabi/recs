// Actual reads for a calculation whose source can change between evaluations.
typedef struct { uintptr_t address; size_t size; } recs_read_source;
typedef struct {
    uint64_t source, target;
    uint32_t resource;
    uintptr_t base;
    size_t size;
} recs_read_membership;
typedef struct { size_t index; uint64_t epoch; } recs_read_bucket;
typedef struct {
    recs_read_source *sources;
    recs_read_source small[2];
    recs_read_bucket *buckets;
    size_t count, capacity, bucket_count;
    uint64_t epoch;
} recs_read_log;

typedef struct {
    recs_read_log reads;
    recs_read_membership *memberships;
    size_t membership_count, membership_capacity;
} recs_feedback_log;

RECS_API recs_read_log *recs_active_reads;

RECS_API const recs_read_source *recs_read_sources(const recs_read_log *log)
{
    return log->sources ? log->sources : log->small;
}

RECS_API size_t recs_read_bucket_at(recs_read_source source, size_t mask)
{
    uint64_t key = source.address ^ (source.size * UINT64_C(0x9e3779b97f4a7c15));
    key = (key ^ (key >> 30)) * UINT64_C(0xbf58476d1ce4e5b9);
    key = (key ^ (key >> 27)) * UINT64_C(0x94d049bb133111eb);
    return (size_t)(key ^ (key >> 31)) & mask;
}

RECS_API __attribute__((cold, noinline)) void recs_grow_read_buckets(recs_read_log *log, size_t count)
{
    const char *site = "derived dependencies";
    if (count > PTRDIFF_MAX / sizeof(*log->buckets))
        recs_storage_error(site);
    recs_read_bucket *buckets = calloc(count, sizeof(*buckets));
    if (!buckets)
        recs_storage_error(site);
    const recs_read_source *sources = recs_read_sources(log);
    for (size_t i = 0; i < log->count; ++i) {
        size_t at = recs_read_bucket_at(sources[i], count - 1);
        while (buckets[at].epoch)
            at = (at + 1) & (count - 1);
        buckets[at] = (recs_read_bucket){i, log->epoch};
    }
    free(log->buckets);
    log->buckets = buckets;
    log->bucket_count = count;
}

RECS_API void recs_record_read(recs_read_log *log, const void *address, size_t size)
{
    const recs_read_source source = {(uintptr_t)address, size};
    const recs_read_source *sources = recs_read_sources(log);
    if (log->count < 8 && !log->bucket_count) {
        for (size_t i = 0; i < log->count; ++i)
            if (sources[i].address == source.address && sources[i].size == size)
                return;
    } else {
        if (!log->bucket_count)
            recs_grow_read_buckets(log, 32);
        size_t mask = log->bucket_count - 1;
        size_t at = recs_read_bucket_at(source, mask);
        while (log->buckets[at].epoch == log->epoch) {
            const recs_read_source previous = sources[log->buckets[at].index];
            if (previous.address == source.address && previous.size == size)
                return;
            at = (at + 1) & mask;
        }
        if (log->count == log->bucket_count / 2) {
            recs_grow_read_buckets(log, log->bucket_count * 2);
            mask = log->bucket_count - 1;
            at = recs_read_bucket_at(source, mask);
            while (log->buckets[at].epoch == log->epoch)
                at = (at + 1) & mask;
        }
        log->buckets[at] = (recs_read_bucket){log->count, log->epoch};
    }
    if (!log->sources && log->count < sizeof(log->small) / sizeof(*log->small)) {
        log->small[log->count++] = source;
        return;
    }
    if (log->count >= log->capacity) {
        const char *site = "derived dependencies";
        const size_t limit = PTRDIFF_MAX / sizeof(*log->sources);
        if (log->count == limit)
            recs_storage_error(site);
        const size_t capacity = log->capacity ? recs_capacity(log->capacity, log->count + 1, limit) : 4;
        const bool from_small = !log->sources;
        log->sources = RECS_GROW(log->sources, NULL, 0, capacity, site);
        if (from_small)
            memcpy(log->sources, log->small, sizeof(log->small));
        log->capacity = capacity;
    }
    log->sources[log->count++] = source;
}

RECS_API int recs_compare_read_sources(const void *left, const void *right)
{
    const recs_read_source *a = left, *b = right;
    return (a->address > b->address) - (a->address < b->address);
}

RECS_API void recs_finish_reads(recs_read_log *log)
{
    if (log->count < 2)
        return;
    recs_read_source *sources = log->sources ? log->sources : log->small;
    if (log->count == 2) {
        if (sources[0].address > sources[1].address) {
            const recs_read_source first = sources[0];
            sources[0] = sources[1];
            sources[1] = first;
        }
    } else {
        qsort(sources, log->count, sizeof(*sources), recs_compare_read_sources);
    }
    size_t kept = 1;
    for (size_t i = 1; i < log->count; ++i) {
        recs_read_source *current = &sources[kept - 1];
        const recs_read_source next = sources[i];
        const size_t offset = next.address - current->address;
        if (offset <= current->size) {
            if (next.size > current->size - offset)
                current->size = offset + next.size;
        } else {
            sources[kept++] = next;
        }
    }
    log->count = kept;
}

RECS_API bool recs_reads_overlap(const recs_read_log *log, const void *address, size_t bytes)
{
    const uintptr_t begin = (uintptr_t)address;
    const recs_read_source *sources = recs_read_sources(log);
    size_t low = 0, high = log->count;
    while (low < high) {
        const size_t mid = low + (high - low) / 2;
        const recs_read_source source = sources[mid];
        if (begin >= source.address && begin - source.address >= source.size)
            low = mid + 1;
        else if (source.address >= begin && source.address - begin >= bytes)
            high = mid;
        else
            return true;
    }
    return false;
}

RECS_API void recs_begin_reads(recs_read_log *log)
{
    log->count = 0;

    if (++log->epoch == 0) {
        if (log->bucket_count)
            memset(log->buckets, 0, log->bucket_count * sizeof(*log->buckets));
        log->epoch = 1;
    }
}

RECS_API void recs_begin_feedback_reads(recs_feedback_log *log)
{
    recs_begin_reads(&log->reads);
    log->membership_count = 0;
}

RECS_API void recs_record_membership_entry(recs_feedback_log *log, recs_read_membership entry)
{
    if (!entry.size) {
        for (size_t i = 0; i < log->membership_count; ++i) {
            const recs_read_membership read = log->memberships[i];
            if (!read.size && read.source == entry.source &&
                read.resource == entry.resource && read.target == entry.target)
                return;
        }
    }
    if (log->membership_count == log->membership_capacity) {
        const char *site = "derived membership dependencies";
        const size_t limit = PTRDIFF_MAX / sizeof(*log->memberships);
        if (log->membership_count == limit)
            recs_storage_error(site);
        const size_t capacity = log->membership_capacity ? recs_capacity(log->membership_capacity, log->membership_count + 1, limit) : 4;
        log->memberships = RECS_GROW(log->memberships, NULL, log->membership_count, capacity, site);
        log->membership_capacity = capacity;
    }
    log->memberships[log->membership_count++] = entry;
}

RECS_API void recs_record_membership(recs_feedback_log *log, uint64_t source, uint32_t resource, uint64_t target)
{
    recs_record_membership_entry(log, (recs_read_membership){.source = source, .target = target, .resource = resource});
}

RECS_API void recs_record_binding(recs_feedback_log *log, uint64_t source, uint32_t resource,
    uint64_t target, const void *base, size_t size)
{
    recs_record_membership_entry(log, (recs_read_membership){
        .source = source, .target = target, .resource = resource, .base = (uintptr_t)base, .size = size,
    });
}

RECS_API bool recs_storage_ranges_overlap(uintptr_t a, size_t a_size, uintptr_t b, size_t b_size)
{
    return a < b ? b - a < a_size : a - b < b_size;
}

RECS_API bool recs_reads_replaced_value(const recs_feedback_log *log, uint64_t source,
    uint32_t resource, uint64_t target, const void *address, size_t size, size_t offset)
{
    // Match bound reads by identity even when a migration moved their bytes.
    for (size_t i = 0; i < log->membership_count; ++i) {
        const recs_read_membership read = log->memberships[i];
        if (size <= read.size && offset <= read.size - size &&
            source == read.source && resource == read.resource && target == read.target &&
            recs_reads_overlap(&log->reads, (const void *)(read.base + offset), size))
            return true;
    }
    const recs_read_source *sources = recs_read_sources(&log->reads);
    for (size_t i = 0; i < log->reads.count; ++i) {
        const recs_read_source read = sources[i];
        if (!recs_storage_ranges_overlap(read.address, read.size, (uintptr_t)address, size))
            continue;
        const uintptr_t begin = read.address > (uintptr_t)address ? read.address : (uintptr_t)address;
        const size_t read_tail = read.size - (begin - read.address);
        const size_t write_tail = size - (begin - (uintptr_t)address);
        const size_t overlap = read_tail < write_tail ? read_tail : write_tail;
        bool bound = false;
        for (size_t j = 0; j < log->membership_count; ++j) {
            const recs_read_membership binding = log->memberships[j];
            if (begin >= binding.base && overlap <= binding.size &&
                begin - binding.base <= binding.size - overlap) {
                bound = true;
                break;
            }
        }
        if (!bound)
            return true;
    }
    return false;
}

RECS_API void recs_merge_reads(recs_read_log *log, const recs_read_log *input)
{
    const recs_read_source *sources = recs_read_sources(input);
    for (size_t i = 0; i < input->count; ++i) {
        const recs_read_source read = sources[i];
        recs_record_read(log, (const void *)read.address, read.size);
    }
}

RECS_API void recs_merge_feedback_reads(recs_feedback_log *log, const recs_feedback_log *input)
{
    recs_merge_reads(&log->reads, &input->reads);
    for (size_t i = 0; i < input->membership_count; ++i) {
        recs_record_membership_entry(log, input->memberships[i]);
    }
}

RECS_API void recs_drop_reads(recs_read_log *log)
{
    free(log->sources);
    free(log->buckets);
}

RECS_API void recs_drop_feedback_reads(recs_feedback_log *log)
{
    recs_drop_reads(&log->reads);
    free(log->memberships);
}

#define RECS_QUERY_MEMBERSHIP (UINT32_MAX - 1)

RECS_API bool recs_reads_membership(const recs_feedback_log *log, uint64_t source, uint32_t resource, uint64_t target)
{
    for (size_t i = 0; i < log->membership_count; ++i) {
        const recs_read_membership read = log->memberships[i];
        if (read.size && !recs_reads_overlap(&log->reads, (const void *)read.base, read.size))
            continue;
        if (resource == UINT32_MAX) {
            if (source == read.source || source == read.target)
                return true;
        } else if (source == read.source && resource == read.resource &&
                   (!target || !read.target || target == read.target)) {
            return true;
        }
    }
    return false;
}

RECS_API bool recs_ranges_overlap(const void *left, size_t left_size, const void *right, size_t right_size)
{
    return recs_storage_ranges_overlap((uintptr_t)left, left_size, (uintptr_t)right, right_size);
}
