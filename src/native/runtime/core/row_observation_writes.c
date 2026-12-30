// Rows whose observed fields changed.
typedef struct { uint64_t entity, target; } recs_row_notice;
typedef struct {
    recs_row_notice *items;
    size_t count, capacity;
} recs_row_notices;

RECS_API void recs_add_row_notice(recs_row_notices *log, recs_row_notice notice, const char *site)
{
    if (!notice.entity)
        return;
    if (log->count) {
        const recs_row_notice last = log->items[log->count - 1];
        if (last.entity == notice.entity && last.target == notice.target)
            return;
    }
    if (__builtin_expect(log->count == log->capacity, 0)) {
        const size_t limit = PTRDIFF_MAX / sizeof(*log->items);
        if (log->count == limit)
            recs_storage_error(site);
        const size_t capacity = recs_capacity(log->capacity, log->count + 1, limit);
        log->items = RECS_GROW(log->items, NULL, log->count, capacity, site);
        log->capacity = capacity;
    }
    log->items[log->count++] = notice;
}

static int recs_compare_row_notices(const void *left, const void *right)
{
    const recs_row_notice *a = left, *b = right;
    if (a->entity != b->entity)
        return a->entity < b->entity ? -1 : 1;
    if (a->target != b->target)
        return a->target < b->target ? -1 : 1;
    return 0;
}

RECS_API bool recs_has_row_notice(const recs_row_notices *log, uint64_t entity, uint64_t target)
{
    size_t low = 0, high = log->count;
    while (low < high) {
        const size_t mid = low + (high - low) / 2;
        const recs_row_notice other = log->items[mid];
        if (other.entity == entity && other.target == target)
            return true;
        if (other.entity < entity || (other.entity == entity && other.target < target))
            low = mid + 1;
        else
            high = mid;
    }
    return false;
}
