// Fixed tables outside all readers still advance the publication clock.
static bool recs_untracked_write;

#ifdef RECS_WHOLE_CHANGES
typedef struct recs_whole {
    uint64_t latest;
    struct recs_whole *next;
    bool pending;
} recs_whole;

static recs_whole *recs_whole_head;

static inline void recs_mark_whole(recs_whole *column)
{
    if (!column->pending) {
        column->pending = true;
        column->next = recs_whole_head;
        recs_whole_head = column;
    }
}
#endif

static void recs_publish_changes(void)
{
    size_t first = 0;
#ifdef RECS_DYNAMIC_CHANGES
    while (first < recs_changes_count && !recs_changes[first].column)
        ++first;
#endif
#ifdef RECS_WHOLE_CHANGES
    recs_untracked_write |= recs_whole_head != NULL;
#endif
    if (first == recs_changes_count && !recs_untracked_write) {
        recs_changes_count = 0;
        return;
    }
    recs_untracked_write = false;
    if (recs_change_version == UINT64_MAX)
        recs_fail("R017", "change tracking", "change version overflow");
    const uint64_t version = ++recs_change_version;
#ifdef RECS_WHOLE_CHANGES
    while (recs_whole_head) {
        recs_whole *column = recs_whole_head;
        recs_whole_head = column->next;
        column->latest = version;
        column->pending = false;
    }
#endif
    for (size_t i = first; i < recs_changes_count; ++i) {
        recs_changed_column *column = recs_changes[i].column;
#ifdef RECS_DYNAMIC_CHANGES
        if (!column)
            continue;
#endif
        const uint32_t index = recs_changes[i].row;
        recs_changed_row *rows = column->rows;
        recs_changed_row *row = &rows[index];
#ifdef RECS_MIGRATING_CHANGES
        recs_heap_version(column, index, version, "change publication");
        row->pending = 0;
#else
        const uint32_t row_id = index + 1;
        if (column->newest != row_id) {
            if (row->older)
                rows[row->older - 1].newer = row->newer;
            if (row->newer)
                rows[row->newer - 1].older = row->older;
            if (column->newest)
                rows[column->newest - 1].newer = row_id;
            row->older = column->newest;
            row->newer = 0;
            column->newest = row_id;
        }
        row->version = version;
#ifdef RECS_DYNAMIC_CHANGES
        row->pending = 0;
#else
        column->pending[index / 64] &= ~(UINT64_C(1) << (index % 64));
#endif
        if (column->latest != version) {
            column->latest = version;
            column->recent = 0;
        }
        ++column->recent;
#endif
    }
    recs_changes_count = 0;
}
