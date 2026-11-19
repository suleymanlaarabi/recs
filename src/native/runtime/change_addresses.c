// Borrowed places carry ordinary C pointers. Resolve their column only when
// the compiler does not have the row binding at the write site.
typedef struct {
    uintptr_t base;
    size_t bytes;
    recs_changed_column *versions;
    uint32_t resource;
} recs_change_range;

static recs_change_range *recs_change_ranges;
static size_t recs_change_range_count, recs_change_range_capacity;

static inline size_t recs_change_address_after(uintptr_t address)
{
    size_t low = 0, high = recs_change_range_count;
    while (low < high) {
        const size_t mid = low + (high - low) / 2;
        if (recs_change_ranges[mid].base <= address)
            low = mid + 1;
        else
            high = mid;
    }
    return low;
}

static void recs_remove_change_address(uintptr_t base)
{
    const size_t after = recs_change_address_after(base);
    const size_t tail = --recs_change_range_count - (after - 1);
    memmove(recs_change_ranges + after - 1, recs_change_ranges + after,
        tail * sizeof(*recs_change_ranges));
}

static void recs_add_change_address(
    const void *base, size_t bytes, recs_changed_column *versions, uint32_t resource, const char *site)
{
    const size_t at = recs_change_address_after((uintptr_t)base);
    if (recs_change_range_count == recs_change_range_capacity) {
        const size_t limit = PTRDIFF_MAX / sizeof(*recs_change_ranges);
        if (recs_change_range_count == limit)
            recs_storage_error(site);
        const size_t capacity = recs_capacity(recs_change_range_capacity,
            recs_change_range_count + 1, limit);
        recs_change_ranges = RECS_GROW(recs_change_ranges, NULL, recs_change_range_count,
            capacity, site);
        recs_change_range_capacity = capacity;
    }
    memmove(recs_change_ranges + at + 1, recs_change_ranges + at,
        (recs_change_range_count - at) * sizeof(*recs_change_ranges));
    recs_change_ranges[at] = (recs_change_range){(uintptr_t)base, bytes, versions, resource};
    ++recs_change_range_count;
}

static inline void recs_mark_change_address(const void *address, size_t stride, uint32_t resource, const char *site)
{
    const uintptr_t key = (uintptr_t)address;
    const size_t after = recs_change_address_after(key);
    if (after) {
        const recs_change_range *range = &recs_change_ranges[after - 1];
        const uintptr_t offset = key - range->base;
        if (offset < range->bytes && range->resource == resource)
            recs_mark_change(range->versions, (uint32_t)(offset / stride), site);
    }
}
