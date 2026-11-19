// Unpublished writes are coalesced independently of the published row index.
typedef struct {
    uint64_t version;
#ifdef RECS_MIGRATING_CHANGES
    uint32_t position;
#else
    uint32_t older, newer;
#endif
#ifdef RECS_DYNAMIC_CHANGES
    size_t pending;
#endif
} recs_changed_row;

typedef struct {
    recs_changed_row *rows;
#ifdef RECS_DYNAMIC_CHANGES
    const recs_changed_row *image;
    uint32_t capacity;
#else
    uint64_t *pending;
#endif
#ifdef RECS_MIGRATING_CHANGES
    uint32_t *heap;
    uint64_t recent_version;
    uint32_t count, heap_capacity, recent;
#else
    uint64_t latest;
    uint32_t newest, recent;
#endif
} recs_changed_column;

typedef struct {
    recs_changed_column *column;
    uint32_t row;
} recs_pending_change;

typedef struct {
    uint64_t last;
    bool seen, traversed;
} recs_change_cursor;

static uint64_t recs_change_version;
static recs_pending_change *recs_changes;
static size_t recs_changes_count, recs_changes_capacity;

static __attribute__((cold, noinline)) void recs_grow_changes(const char *site)
{
    const size_t limit = PTRDIFF_MAX / sizeof(*recs_changes);
    if (recs_changes_count == limit)
        recs_storage_error(site);
    const size_t capacity = recs_capacity(recs_changes_capacity, recs_changes_count + 1, limit);
    recs_changes = RECS_GROW(recs_changes, NULL, recs_changes_count, capacity, site);
    recs_changes_capacity = capacity;
}

#ifdef RECS_DYNAMIC_CHANGES
static __attribute__((cold, noinline)) void recs_grow_change_column(
    recs_changed_column *column, uint32_t row, const char *site)
{
    const uint32_t capacity = (uint32_t)recs_capacity(
        column->capacity, (size_t)row + 1, UINT32_MAX);
    column->rows = RECS_GROW(column->rows, column->image, column->capacity, capacity, site);
    memset(column->rows + column->capacity, 0,
        (capacity - column->capacity) * sizeof(*column->rows));
    column->capacity = capacity;
}

static inline void recs_mark_change(recs_changed_column *column, uint32_t row, const char *site)
{
    if (__builtin_expect(row >= column->capacity, 0))
        recs_grow_change_column(column, row, site);
    recs_changed_row *cell = &column->rows[row];
    if (cell->pending)
        return;
    if (__builtin_expect(recs_changes_count == recs_changes_capacity, 0))
        recs_grow_changes(site);
    cell->pending = recs_changes_count + 1;
    recs_changes[recs_changes_count++] = (recs_pending_change){column, row};
}

#ifndef RECS_MIGRATING_CHANGES
static inline void recs_erase_change_row(recs_changed_column *column, uint32_t index, uint32_t last)
{
    if (index >= column->capacity)
        return;
    recs_changed_row *rows = column->rows;
    recs_changed_row *row = &rows[index];
    if (row->pending)
        recs_changes[row->pending - 1].column = NULL;
    if (row->older)
        rows[row->older - 1].newer = row->newer;
    if (row->newer)
        rows[row->newer - 1].older = row->older;
    if (column->newest == index + 1)
        column->newest = row->older;
    if (index != last && last < column->capacity) {
        *row = rows[last];
        if (row->older)
            rows[row->older - 1].newer = index + 1;
        if (row->newer)
            rows[row->newer - 1].older = index + 1;
        if (column->newest == last + 1)
            column->newest = index + 1;
        if (row->pending)
            recs_changes[row->pending - 1].row = index;
        rows[last] = (recs_changed_row){0};
    } else {
        *row = (recs_changed_row){0};
    }
    column->latest = column->newest ? rows[column->newest - 1].version : 0;
}
#endif
#else
static inline void recs_mark_change(recs_changed_column *column, uint32_t row, const char *site)
{
    uint64_t *pending = &column->pending[row / 64];
    const uint64_t mask = UINT64_C(1) << (row % 64);
    if (*pending & mask)
        return;
    if (__builtin_expect(recs_changes_count == recs_changes_capacity, 0))
        recs_grow_changes(site);
    *pending |= mask;
    recs_changes[recs_changes_count++] = (recs_pending_change){column, row};
}

#endif

#ifdef RECS_DYNAMIC_CHANGES
static inline uint64_t recs_row_version(const recs_changed_column *column, uint32_t row)
{
    return row < column->capacity ? column->rows[row].version : 0;
}
#endif

static inline bool recs_changed_since(const recs_changed_column *column, uint64_t last)
{
#ifdef RECS_MIGRATING_CHANGES
    return column->count && column->rows[column->heap[0]].version > last;
#else
    return column->latest > last;
#endif
}

static inline bool recs_sparse_window(const recs_changed_column *column, uint32_t rows)
{
#ifdef RECS_MIGRATING_CHANGES
    if (column->recent_version != recs_change_version)
        return true;
#endif
    return column->recent < rows / 2 + (rows & 1);
}
