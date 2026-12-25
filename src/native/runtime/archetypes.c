// Table IDs and column indices survive growth. Only the backing arrays move.
typedef void (*recs_move)(void *, uint32_t, const void *, uint32_t);
typedef void (*recs_move_fill)(void *, uint32_t, void *, uint32_t, uint32_t);
typedef void (*recs_drop)(void *, uint32_t);
typedef struct {
    void *(*grow)(void *, const void *, uint32_t, uint32_t, const char *);
    recs_move move;
    recs_move_fill move_fill;
    recs_drop drop;
} recs_column_ops;

typedef struct {
    uint32_t id;
#ifdef RECS_RUNTIME_ARCHETYPES
    uint64_t hash;
#endif
    const recs_column_ops *ops;
#ifdef RECS_MIGRATING_CHANGES
    bool tracked;
    uint32_t readers, first_reader;
#endif
#ifdef RECS_CHANGE_ADDRESSES
    size_t tracked_stride;
#endif
} recs_key;

typedef struct {
    const recs_key *key;
    void *base;
    const void *image;
#ifdef RECS_MIGRATING_CHANGES
    recs_changed_column *versions;
#endif
} recs_entry;

typedef struct {
    uint32_t id, count, capacity, width;
    uint32_t stored, owned;
#ifdef RECS_RUNTIME_ARCHETYPES
    uint64_t hash;
#endif
    uint64_t *entities;
    const uint64_t *image;
    recs_entry *entries;
    const uint32_t *columns;
#ifdef RECS_MIGRATING_CHANGES
    uint32_t tracked;
    const uint32_t *version_columns;
#ifdef RECS_RUNTIME_ARCHETYPES
    recs_changed_column *allocated_versions;
#endif
#endif
} recs_table;

typedef struct {
    uint32_t from, to;
    recs_move move;
    recs_move_fill move_fill;
} recs_transfer;

typedef struct {
    recs_table *target;
    uint32_t column, retained;
    const recs_transfer *transfers;
} recs_edge;
