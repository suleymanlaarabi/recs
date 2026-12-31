// Moves of entities between archetypes, resolved once per edge.
#ifndef RECS_SEED_TABLES
#define RECS_SEED_TABLES (sizeof(recs_table_image) / sizeof(*recs_table_image))
#endif
// Intern tables by composition and resolve each uncompiled edge once.
typedef struct {
    uint64_t key;
    recs_edge *edge;
} recs_cached_edge;

static recs_cached_edge *recs_edges;
static size_t recs_edge_count, recs_edge_capacity;

typedef struct {
    recs_table table;
    recs_entry entries[];
} recs_table_storage;

typedef struct {
    recs_edge edge;
    recs_transfer transfers[];
} recs_edge_storage;

static __attribute__((cold)) void *recs_allocate_plan(
    size_t header, size_t count, size_t stride, const char *site)
{
    if (count > (PTRDIFF_MAX - header) / stride)
        recs_storage_error(site);
    void *storage = malloc(header + count * stride);
    if (!storage)
        recs_storage_error(site);
    return storage;
}

static inline uint64_t recs_hash(uint64_t value)
{
    value = (value ^ (value >> 30)) * UINT64_C(0xbf58476d1ce4e5b9);
    value = (value ^ (value >> 27)) * UINT64_C(0x94d049bb133111eb);
    return value ^ (value >> 31);
}

static size_t recs_signature_slot(recs_table **map, size_t capacity, uint64_t hash)
{
    size_t slot = (size_t)hash & (capacity - 1);
    while (map[slot])
        slot = (slot + 1) & (capacity - 1);
    return slot;
}

static __attribute__((cold, noinline)) void recs_grow_signatures(const char *site)
{
    const size_t limit = PTRDIFF_MAX / sizeof(*recs_signatures);
    const size_t capacity = recs_signature_capacity * 2;
    if (capacity > limit)
        recs_storage_error(site);
    recs_table **map = calloc(capacity, sizeof(*map));
    if (!map)
        recs_storage_error(site);
    for (uint32_t i = 0; i < recs_table_count; ++i) {
        recs_table *table = recs_tables[i];
        map[recs_signature_slot(map, capacity, table->hash)] = table;
    }
    if (recs_signatures != recs_signature_image)
        free(recs_signatures);
    recs_signatures = map;
    recs_signature_capacity = capacity;
}

static inline const recs_key *recs_edited_key(
    const recs_table *source, const recs_key *key, uint32_t index, bool add, uint32_t i)
{
    if (add)
        return i == index ? key : source->entries[i - (i > index)].key;
    return source->entries[i + (i >= index)].key;
}

static recs_table *recs_transition_target(
    recs_table *source, const recs_key *key, uint32_t index, bool add, const char *site)
{
    const uint32_t width = add ? source->width + 1 : source->width - 1;
    const uint64_t hash = source->hash ^ key->hash;
    size_t at = (size_t)hash & (recs_signature_capacity - 1);
    for (recs_table *table; (table = recs_signatures[at]);
         at = (at + 1) & (recs_signature_capacity - 1)) {
        if (table->hash != hash || table->width != width)
            continue;
        uint32_t i = 0;
        while (i < width && table->entries[i].key == recs_edited_key(source, key, index, add, i))
            ++i;
        if (i == width)
            return table;
    }
    if (recs_table_count == RECS_RETIRED)
        recs_storage_error(site);
    if (recs_table_count == recs_table_capacity) {
        const size_t capacity = recs_capacity(recs_table_capacity,
            (size_t)recs_table_count + 1, RECS_RETIRED);
        recs_tables = RECS_GROW(recs_tables, recs_table_image, recs_table_count, capacity, site);
        recs_table_capacity = (uint32_t)capacity;
    }
    if (recs_table_count >= recs_signature_capacity / 2) {
        recs_grow_signatures(site);
        at = recs_signature_slot(recs_signatures, recs_signature_capacity, hash);
    }
    const bool stored_change = key->ops != NULL;
    const bool owned_change = stored_change && key->ops->drop;
    const uint32_t stored = add ? source->stored + stored_change : source->stored - stored_change;
    const uint32_t owned = add ? source->owned + owned_change : source->owned - owned_change;
    // The entry array is aligned for the packed column indices that follow it.
    _Static_assert(_Alignof(recs_entry) >= _Alignof(uint32_t), "column index alignment");
    size_t indices = stored;
#ifdef RECS_MIGRATING_CHANGES
    // The source can be a compiled table that keeps no marks.
    uint32_t tracked = 0;
    for (uint32_t i = 0; i < width; ++i)
        tracked += recs_edited_key(source, key, index, add, i)->tracked;
    indices += tracked;
#endif
    const size_t header = sizeof(recs_table_storage) + indices * sizeof(uint32_t);
    recs_table_storage *storage = recs_allocate_plan(header, width, sizeof(recs_entry), site);
    recs_table *table = &storage->table;
    recs_entry *entries = storage->entries;
    uint32_t *columns = (void *)(entries + width);
    for (uint32_t i = 0; i < width; ++i)
        entries[i] = (recs_entry){ .key = recs_edited_key(source, key, index, add, i) };
    uint32_t owned_at = 0, plain_at = owned;
    for (uint32_t i = 0; i < width; ++i) {
        const recs_column_ops *ops = entries[i].key->ops;
        if (ops)
            columns[ops->drop ? owned_at++ : plain_at++] = i;
    }
#ifdef RECS_MIGRATING_CHANGES
    recs_changed_column *versions = NULL;
    uint32_t *version_columns = columns + stored;
    if (tracked) {
        versions = calloc(tracked, sizeof(*versions));
        if (!versions)
            recs_storage_error(site);
        for (uint32_t i = 0, version = 0; i < width; ++i) {
            if (entries[i].key->tracked) {
                version_columns[version] = i;
                versions[version].readers = entries[i].key->readers;
                versions[version].first = entries[i].key->first_reader;
                entries[i].versions = &versions[version++];
            }
        }
    }
#endif
    *table = (recs_table){
        .id = recs_table_count, .width = width, .stored = stored, .owned = owned,
        .hash = hash, .entries = entries, .columns = columns,
#ifdef RECS_MIGRATING_CHANGES
        .tracked = tracked, .allocated_versions = versions, .version_columns = version_columns,
#endif
    };
    recs_tables[recs_table_count++] = table;
    recs_signatures[at] = table;
    recs_register_queries(table, site);
    return table;
}

static size_t recs_edge_slot(const recs_cached_edge *map, size_t capacity, uint64_t key)
{
    size_t slot = (size_t)recs_hash(key) & (capacity - 1);
    while (map[slot].edge && map[slot].key != key)
        slot = (slot + 1) & (capacity - 1);
    return slot;
}

static recs_edge *recs_bind_edge(
    recs_table *source, const recs_key *key, uint32_t index, bool add, const char *site)
{
    const uint32_t retained = source->stored - (!add && key->ops != NULL);
    recs_edge_storage *storage = recs_allocate_plan(sizeof(*storage),
        retained, sizeof(recs_transfer), site);
    recs_edge *edge = &storage->edge;
    recs_table *target = recs_transition_target(source, key, index, add, site);
    recs_transfer *transfers = storage->transfers;
    for (uint32_t i = 0, out = 0; i < source->stored; ++i) {
        const uint32_t from = source->columns[i];
        if (!add && from == index)
            continue;
        const uint32_t to = add ? from + (from >= index) : from - (from > index);
        const recs_column_ops *ops = source->entries[from].key->ops;
        transfers[out++] = (recs_transfer){ from, to, ops->move, ops->move_fill };
    }
    *edge = (recs_edge){ target, index, retained, transfers };
    return edge;
}

RECS_API __attribute__((cold, noinline)) void recs_resolve_edge(
    recs_table *source, uint32_t command, const recs_key *key, bool add,
    recs_edge *result, const char *site)
{
    const uint64_t id = (uint64_t)source->id << 32 | command;
    if (recs_edge_capacity) {
        const size_t at = recs_edge_slot(recs_edges, recs_edge_capacity, id);
        if (recs_edges[at].edge) {
            *result = *recs_edges[at].edge;
            return;
        }
    }
    const uint32_t index = recs_key_lower_bound(source, key->id);
    const bool present = index < source->width && source->entries[index].key == key;
    if (present == add) {
        *result = (recs_edge){ .column = present ? index : UINT32_MAX };
        return;
    }
    if (recs_edge_count >= recs_edge_capacity / 2) {
        const size_t capacity = recs_edge_capacity ? recs_edge_capacity * 2 : 16;
        if (capacity > PTRDIFF_MAX / sizeof(*recs_edges))
            recs_storage_error(site);
        recs_cached_edge *map = calloc(capacity, sizeof(*map));
        if (!map)
            recs_storage_error(site);
        for (size_t i = 0; i < recs_edge_capacity; ++i) {
            if (recs_edges[i].edge)
                map[recs_edge_slot(map, capacity, recs_edges[i].key)] = recs_edges[i];
        }
        free(recs_edges);
        recs_edges = map;
        recs_edge_capacity = capacity;
    }
    const size_t at = recs_edge_slot(recs_edges, recs_edge_capacity, id);
    recs_edge *edge = recs_bind_edge(source, key, index, add, site);
    recs_edges[at] = (recs_cached_edge){ id, edge };
    ++recs_edge_count;
    *result = *edge;
}

RECS_API void recs_drop_archetypes(void)
{
    for (uint32_t id = 0; id < recs_table_count; ++id) {
        recs_table *table = recs_tables[id];
        recs_drop_table(table);
        if (id >= RECS_SEED_TABLES)
            free(table);
    }
    for (size_t i = 0; i < recs_edge_capacity; ++i) {
        free(recs_edges[i].edge);
    }
    free(recs_edges);
    if (recs_signatures != recs_signature_image)
        free(recs_signatures);
    if (recs_tables != recs_table_image)
        free(recs_tables);
    recs_drop_query_matches();
}
