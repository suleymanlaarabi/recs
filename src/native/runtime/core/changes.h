// Change tracking of one component column or relation. Lane 0 holds the rows
// written since the last publication, one byte each. Every reader compiled
// into the program then owns one bit per row: set when a publication exposes
// the row, cleared when the reader acknowledges its window.
typedef struct recs_changed_column {
    uint8_t *pending;
    // `readers` words per block of 64 rows.
    uint64_t *bits;
    // One bit per block that may hold a set row, `readers + 1` lanes per word.
    uint64_t *summary;
    // Links the column into the dirty list of each lane. NULL when absent.
    struct recs_changed_column **next;
    uint32_t capacity, readers;
    // First entry of the readers in `recs_change_heads`.
    uint32_t first;
} recs_changed_column;
_Static_assert(sizeof(recs_changed_column) == 48, "changed column ABI");
