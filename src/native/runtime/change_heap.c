// A binary max heap keeps one published version per row. A retained version
// can be inserted in a new table without walking that table's change history.
static inline void recs_heap_write(recs_changed_column *column, uint32_t at, uint32_t row)
{
    column->heap[at] = row;
    column->rows[row].position = at + 1;
}

static void recs_heap_up(recs_changed_column *column, uint32_t at, uint32_t row)
{
    const uint64_t version = column->rows[row].version;
    while (at) {
        const uint32_t parent = (at - 1) / 2;
        const uint32_t other = column->heap[parent];
        if (column->rows[other].version >= version)
            break;
        recs_heap_write(column, at, other);
        at = parent;
    }
    recs_heap_write(column, at, row);
}

static void recs_heap_down(recs_changed_column *column, uint32_t at, uint32_t row)
{
    const uint64_t version = column->rows[row].version;
    while (at < column->count / 2) {
        uint32_t child = 2 * at + 1;
        if (child + 1 < column->count
            && column->rows[column->heap[child]].version < column->rows[column->heap[child + 1]].version)
            ++child;
        const uint32_t other = column->heap[child];
        if (column->rows[other].version <= version)
            break;
        recs_heap_write(column, at, other);
        at = child;
    }
    recs_heap_write(column, at, row);
}

static __attribute__((cold, noinline)) void recs_grow_change_heap(
    recs_changed_column *column, const char *site)
{
    if (column->count == UINT32_MAX)
        recs_storage_error(site);
    const size_t capacity = recs_capacity(column->heap_capacity,
        (size_t)column->count + 1, UINT32_MAX);
    column->heap = RECS_GROW(column->heap, NULL, column->count, capacity, site);
    column->heap_capacity = (uint32_t)capacity;
}

static inline void recs_heap_version(
    recs_changed_column *column, uint32_t row, uint64_t version, const char *site)
{
    recs_changed_row *cell = &column->rows[row];
    if (version >= column->recent_version && cell->version != version) {
        if (column->recent_version != version) {
            column->recent_version = version;
            column->recent = 0;
        }
        ++column->recent;
    }
    cell->version = version;
    uint32_t at = cell->position;
    if (!at) {
        if (__builtin_expect(column->count == column->heap_capacity, 0))
            recs_grow_change_heap(column, site);
        at = ++column->count;
    }
    recs_heap_up(column, at - 1, row);
}

static inline void recs_erase_heap_row(recs_changed_column *column, uint32_t row, uint32_t last)
{
    if (row >= column->capacity)
        return;
    recs_changed_row *rows = column->rows;
    const uint32_t position = rows[row].position;
    if (position) {
        if (rows[row].version == column->recent_version)
            --column->recent;
        const uint32_t at = position - 1;
        const uint32_t tail = column->heap[--column->count];
        if (at < column->count) {
            if (rows[tail].version > rows[row].version)
                recs_heap_up(column, at, tail);
            else
                recs_heap_down(column, at, tail);
        }
    }
    if (rows[row].pending)
        recs_changes[rows[row].pending - 1].column = NULL;
    rows[row] = (recs_changed_row){0};
    if (row != last && last < column->capacity) {
        rows[row] = rows[last];
        if (rows[row].position)
            column->heap[rows[row].position - 1] = row;
        if (rows[row].pending)
            recs_changes[rows[row].pending - 1].row = row;
        rows[last] = (recs_changed_row){0};
    }
}

static inline void recs_transfer_heap_row(recs_changed_column *target, uint32_t to,
    recs_changed_column *source, uint32_t from, uint32_t last, const char *site)
{
    if (from < source->capacity) {
        const recs_changed_row cell = source->rows[from];
        if (cell.pending || cell.version) {
            if (to >= target->capacity)
                recs_grow_change_column(target, to, site);
            if (cell.version)
                recs_heap_version(target, to, cell.version, site);
            recs_erase_heap_row(source, from, last);
            if (cell.pending) {
                target->rows[to].pending = cell.pending;
                recs_changes[cell.pending - 1] = (recs_pending_change){target, to};
            }
            return;
        }
    }
    recs_erase_heap_row(source, from, last);
}

// Descend only through qualifying nodes. Ascend by arithmetic on heap indices.
static inline uint32_t recs_next_heap_change(
    const recs_changed_column *column, uint32_t at, uint64_t last)
{
    if (at < column->count / 2) {
        const uint32_t left = 2 * at + 1;
        if (column->rows[column->heap[left]].version > last)
            return left;
        const uint32_t right = left + 1;
        if (right < column->count && column->rows[column->heap[right]].version > last)
            return right;
    }
    while (at) {
        if ((at & 1) && at + 1 < column->count && column->rows[column->heap[at + 1]].version > last)
            return at + 1;
        at = (at - 1) / 2;
    }
    return UINT32_MAX;
}

static inline void recs_drop_change_heap(recs_changed_column *column)
{
    if (column->rows != column->image)
        free(column->rows);
    free(column->heap);
}
