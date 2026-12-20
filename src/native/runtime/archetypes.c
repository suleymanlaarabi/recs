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

#ifndef RECS_TYPES_ONLY
static uint32_t recs_key_lower_bound(const recs_table *table, uint32_t key)
{
    uint32_t low = 0, high = table->width;
    while (low < high) {
        const uint32_t mid = low + (high - low) / 2;
        if (table->entries[mid].key->id < key)
            low = mid + 1;
        else
            high = mid;
    }
    return low;
}

static inline uint32_t recs_key_index(const recs_table *table, uint32_t key)
{
    const uint32_t index = recs_key_lower_bound(table, key);
    return index < table->width && table->entries[index].key->id == key
        ? index : UINT32_MAX;
}

static __attribute__((cold, noinline)) void recs_grow_archetype(
    recs_table *table, const char *site)
{
    if (table->count == UINT32_MAX)
        recs_storage_error(site);
    const uint32_t capacity = (uint32_t)recs_capacity(
        table->capacity, (size_t)table->count + 1, UINT32_MAX);
    table->entities = RECS_GROW(table->entities, table->image, table->count, capacity, site);
    for (uint32_t i = 0; i < table->stored; ++i) {
        recs_entry *entry = &table->entries[table->columns[i]];
#ifdef RECS_CHANGE_ADDRESSES
        const size_t stride = entry->key->tracked_stride;
        if (stride && entry->base)
            recs_remove_change_address((uintptr_t)entry->base);
#endif
        entry->base = entry->key->ops->grow(entry->base, entry->image, table->count, capacity, site);
#ifdef RECS_CHANGE_ADDRESSES
        if (stride)
            recs_add_change_address(entry->base, (size_t)capacity * stride, entry->versions, entry->key->id, site);
#endif
    }
    table->capacity = capacity;
}

static inline uint32_t recs_append_row(recs_table *table, uint64_t entity, const char *site)
{
    if (table->count == table->capacity)
        recs_grow_archetype(table, site);
    const uint32_t row = table->count++;
    table->entities[row] = entity;
    return row;
}

static inline void recs_repair_row(recs_table *table, uint32_t row, uint32_t last)
{
    const uint64_t entity = table->entities[last];
    table->entities[row] = entity;
    recs_slots[(uint32_t)entity].row = row;
}

#ifdef RECS_ARCHETYPE_DESPAWN
static void recs_erase_row(recs_table *table, uint32_t row)
{
    for (uint32_t i = 0; i < table->owned; ++i) {
        const recs_entry *entry = &table->entries[table->columns[i]];
        entry->key->ops->drop(entry->base, row);
    }
    const uint32_t last = --table->count;
#ifdef RECS_MIGRATING_CHANGES
    for (uint32_t i = 0; i < table->tracked; ++i)
        recs_erase_heap_row(table->entries[table->version_columns[i]].versions, row, last);
#endif
    if (row == last)
        return;
    for (uint32_t i = 0; i < table->stored; ++i) {
        const recs_entry *entry = &table->entries[table->columns[i]];
        entry->key->ops->move(entry->base, row, entry->base, last);
    }
    recs_repair_row(table, row, last);
}
#endif

static inline uint32_t recs_migrate(const recs_edge *edge, recs_table *source,
    recs_slot *slot, uint64_t entity, bool add, recs_drop drop, recs_move fill_removed,
    const char *site)
{
    recs_table *target = edge->target;
    const uint32_t to = recs_append_row(target, entity, site);
    const uint32_t from = slot->row;
    if (drop)
        drop(source->entries[edge->column].base, from);

    const uint32_t last = --source->count;
#ifdef RECS_MIGRATING_CHANGES
    for (uint32_t i = 0; i < source->tracked; ++i) {
        const uint32_t index = source->version_columns[i];
        recs_changed_column *versions = source->entries[index].versions;
        if (!add && index == edge->column) {
            recs_erase_heap_row(versions, from, last);
        } else {
            const uint32_t output = add ? index + (index >= edge->column)
                : index - (index > edge->column);
            recs_transfer_heap_row(target->entries[output].versions, to, versions, from, last, site);
        }
    }
#else
    (void)add;
#endif
    if (from == last) {
        for (uint32_t i = 0; i < edge->retained; ++i) {
            const recs_transfer *transfer = &edge->transfers[i];
            transfer->move(target->entries[transfer->to].base, to,
                source->entries[transfer->from].base, from);
        }
    } else {
        // Fill the hole while each retained column is in use.
        for (uint32_t i = 0; i < edge->retained; ++i) {
            const recs_transfer *transfer = &edge->transfers[i];
            transfer->move_fill(target->entries[transfer->to].base, to,
                source->entries[transfer->from].base, from, last);
        }
        if (fill_removed) {
            void *base = source->entries[edge->column].base;
            fill_removed(base, from, base, last);
        }
        recs_repair_row(source, from, last);
    }
    slot->row = to;
    slot->table = target->id;
    return to;
}

static void recs_drop_table(recs_table *table)
{
#ifdef RECS_MIGRATING_CHANGES
    for (uint32_t i = 0; i < table->tracked; ++i)
        recs_drop_change_heap(table->entries[table->version_columns[i]].versions);
#ifdef RECS_RUNTIME_ARCHETYPES
    free(table->allocated_versions);
#endif
#endif
    for (uint32_t i = 0; i < table->owned; ++i) {
        const recs_entry *entry = &table->entries[table->columns[i]];
        const recs_drop drop = entry->key->ops->drop;
        for (uint32_t row = 0; row < table->count; ++row)
            drop(entry->base, row);
    }
    for (uint32_t i = 0; i < table->stored; ++i) {
        recs_entry *entry = &table->entries[table->columns[i]];
        if (entry->base != entry->image)
            free(entry->base);
    }
    if (table->entities != table->image)
        free(table->entities);
}
#endif
