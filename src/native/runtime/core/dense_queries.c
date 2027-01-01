// The rows of a query, kept in a dense array. A query with locals is stable:
// an entity keeps its row, and a free row holds the initial values. Its row
// stays as it was until every exit handler has run.
typedef struct {
    void *base;
    uint32_t count, capacity;
} recs_dense_buffer;

typedef struct {
    recs_dense_buffer *storage;
    const void *initial;
    size_t stride;
} recs_dense_column;

typedef struct recs_dense_query {
    recs_dense_buffer entities;
    const recs_dense_column *columns;
    size_t column_count;
    recs_dense_buffer touched;
    uint64_t *rows;
    uint32_t slots;
    bool (*matches)(uint64_t);
    void (*enter)(uint64_t);
    void (*leave)(uint64_t, const void *);
    struct recs_dense_query *next;
    // The component of each touched entity before its command, for `leave`.
    void *old;
    uint32_t old_capacity;
    size_t old_stride;
    uint32_t stable;
    uint32_t members;
    recs_dense_buffer free;
} recs_dense_query;

static recs_dense_query *recs_dense_pending;
static recs_dense_query **recs_dense_tail = &recs_dense_pending;

static void recs_dense_reserve(recs_dense_buffer *buffer, uint32_t count, size_t stride)
{
    if (count <= buffer->capacity)
        return;
    size_t limit = (size_t)PTRDIFF_MAX / stride;
    if (limit > UINT32_MAX)
        limit = UINT32_MAX;
    uint32_t next = (uint32_t)recs_capacity(buffer->capacity, count, limit);
    buffer->base = recs_buffer_grow(buffer->base, buffer->capacity, next, stride, "query locals");
    buffer->capacity = next;
}

// Publish a row together with its generation. A lookup needs one indexed
// load, even after swap removal. UINT64_MAX always decodes to a missing row.
static uint64_t recs_dense_entry(uint64_t entity, uint32_t row)
{
    return (entity & UINT64_C(0xffffffff00000000)) | row;
}

static void recs_dense_map(recs_dense_query *query, uint64_t entity, uint32_t row)
{
    uint32_t slot = (uint32_t)entity;
    if (slot >= query->slots) {
        uint32_t count = (uint32_t)recs_capacity(query->slots, (size_t)slot + 1, UINT32_MAX);
        query->rows = RECS_GROW(query->rows, NULL, 0, count, "query rows");
        memset(query->rows + query->slots, 0xff, (count - query->slots) * sizeof(*query->rows));
        query->slots = count;
    }
    query->rows[slot] = recs_dense_entry(entity, row);
}

RECS_API uint32_t recs_dense_index(const recs_dense_query *query, uint64_t entity)
{
    uint32_t slot = (uint32_t)entity;
    if (slot >= query->slots)
        return UINT32_MAX;
    uint64_t entry = query->rows[slot];
    return (entry >> 32) == (entity >> 32) ? (uint32_t)entry : UINT32_MAX;
}

static uint32_t recs_dense_next(uint32_t count)
{
    if (count == UINT32_MAX)
        recs_storage_error("query row count");
    return count + 1;
}

// Zero stride denotes packed flags. Only membership owns the logical length.
static size_t recs_dense_bytes(uint32_t count)
{
    return ((size_t)count + 7) / 8;
}

static void recs_dense_resize(recs_dense_query *query, uint32_t capacity)
{
    uint32_t old = query->entities.capacity;
    query->entities.base = recs_buffer_grow(query->entities.base, old, capacity,
        sizeof(uint64_t), "query entities");
    for (size_t i = 0; i < query->column_count; ++i) {
        const recs_dense_column *column = &query->columns[i];
        recs_dense_buffer *buffer = column->storage;
        if (column->stride) {
            buffer->base = recs_buffer_grow(buffer->base, old, capacity, column->stride, "query locals");
        } else if (recs_dense_bytes(old) != recs_dense_bytes(capacity)) {
            buffer->base = recs_buffer_grow(buffer->base, recs_dense_bytes(old),
                recs_dense_bytes(capacity), 1, "query flags");
            memset((uint8_t *)buffer->base + recs_dense_bytes(old), 0,
                recs_dense_bytes(capacity) - recs_dense_bytes(old));
        }
    }
    query->entities.capacity = capacity;
}

RECS_API void recs_dense_seed(recs_dense_query *query, const uint64_t *entities, uint32_t count, uint32_t slots)
{
    recs_dense_resize(query, count);
    memcpy(query->entities.base, entities, count * sizeof(*entities));
    for (size_t i = 0; i < query->column_count; ++i) {
        const recs_dense_column *column = &query->columns[i];
        char *base = column->storage->base;
        size_t stride = column->stride;
        if (!stride) {
            memset(base, *(const uint8_t *)column->initial ? 0xff : 0, recs_dense_bytes(count));
        } else {
            memcpy(base, column->initial, stride);
            for (size_t filled = 1; filled < count; filled *= 2) {
                size_t n = count - filled < filled ? count - filled : filled;
                memcpy(base + filled * stride, base, n * stride);
            }
        }
    }
    query->entities.count = query->members = count;
    if (query->matches) {
        query->slots = slots;
        query->rows = RECS_GROW(query->rows, NULL, 0, slots, "query rows");
        memset(query->rows, 0xff, slots * sizeof(*query->rows));
        for (uint32_t row = 0; row < count; ++row)
            query->rows[(uint32_t)entities[row]] = recs_dense_entry(entities[row], row);
    }
    if (query->enter)
        for (uint32_t row = 0; row < count; ++row)
            query->enter(entities[row]);
}

static void recs_dense_write(const recs_dense_column *column, uint32_t row, uint32_t source)
{
    uint8_t *base = column->storage->base;
    size_t stride = column->stride;
    if (stride) {
        const void *value = source == UINT32_MAX ? column->initial : base + source * stride;
        memcpy(base + row * stride, value, stride);
    } else {
        bool value = source == UINT32_MAX ? *(const uint8_t *)column->initial
            : (base[source / 8] >> (source % 8)) & 1;
        uint8_t mask = 1u << (row % 8);
        base[row / 8] = (base[row / 8] & ~mask) | (value ? mask : 0);
    }
}

static void recs_dense_add(recs_dense_query *query, uint64_t entity)
{
    ++query->members;
    if (query->free.count) {
        uint32_t row = ((uint32_t *)query->free.base)[--query->free.count];
        ((uint64_t *)query->entities.base)[row] = entity;
        recs_dense_map(query, entity, row);
        return;
    }
    uint32_t row = query->entities.count;
    uint32_t next = recs_dense_next(row);
    if (row == query->entities.capacity)
        recs_dense_resize(query, recs_capacity(row, next, UINT32_MAX));
    for (size_t i = 0; i < query->column_count; ++i)
        recs_dense_write(&query->columns[i], row, UINT32_MAX);
    ((uint64_t *)query->entities.base)[row] = entity;
    recs_dense_map(query, entity, row);
    query->entities.count = next;
}

RECS_API void recs_dense_release(recs_dense_query *query, uint32_t row)
{
    for (size_t i = 0; i < query->column_count; ++i)
        recs_dense_write(&query->columns[i], row, UINT32_MAX);
    ((uint64_t *)query->entities.base)[row] = 0;
    uint32_t count = query->free.count;
    recs_dense_reserve(&query->free, count + 1, sizeof(row));
    ((uint32_t *)query->free.base)[count] = row;
    query->free.count = count + 1;
}

static void recs_dense_remove(recs_dense_query *query, uint32_t row)
{
    --query->members;
    if (query->stable) {
        query->rows[(uint32_t)((uint64_t *)query->entities.base)[row]] = UINT64_MAX;
        if (!query->leave)
            recs_dense_release(query, row);
        return;
    }
    uint32_t last = query->entities.count - 1;
    uint64_t *entities = query->entities.base;
    query->rows[(uint32_t)entities[row]] = UINT64_MAX;
    if (row != last) {
        entities[row] = entities[last];
        query->rows[(uint32_t)entities[row]] = recs_dense_entry(entities[row], row);
        for (size_t i = 0; i < query->column_count; ++i)
            recs_dense_write(&query->columns[i], row, last);
    }
    query->entities.count = last;
}

RECS_API void recs_dense_touch(recs_dense_query *query, uint64_t entity)
{
    uint32_t row = query->touched.count;
    if (!row) {
        *recs_dense_tail = query;
        recs_dense_tail = &query->next;
    }
    uint32_t next = recs_dense_next(row);
    recs_dense_reserve(&query->touched, next, sizeof(entity));
    ((uint64_t *)query->touched.base)[row] = entity;
    query->touched.count = next;
}

// Called before the touch of the same command, so both share an index. Any
// command on the component comes here: the first one holds the value that the
// entity had before the publication.
RECS_API void recs_dense_keep(recs_dense_query *query, uint64_t entity, const void *value)
{
    if (!value || recs_dense_index(query, entity) == UINT32_MAX)
        return;
    uint32_t at = query->touched.count;
    if (at >= query->old_capacity) {
        uint32_t next = (uint32_t)recs_capacity(query->old_capacity, (size_t)at + 1, UINT32_MAX);
        query->old = recs_buffer_grow(query->old, query->old_capacity, next, query->old_stride, "exit values");
        query->old_capacity = next;
    }
    memcpy((char *)query->old + at * query->old_stride, value, query->old_stride);
}

static void recs_dense_commit(recs_dense_query *query)
{
    uint64_t *entities = query->touched.base;
    uint32_t count = query->touched.count;
    uint32_t entering = 0;
    for (uint32_t i = 0; i < count; ++i) {
        uint64_t entity = entities[i];
        uint32_t row = recs_dense_index(query, entity);
        if (query->matches(entity)) {
            if (row == UINT32_MAX)
                entities[entering++] = entity;
        } else if (row != UINT32_MAX) {
            recs_dense_remove(query, row);
            if (query->leave)
                query->leave(entity, query->stable ? (const void *)&row
                    : (const char *)query->old + i * query->old_stride);
        }
    }
    for (uint32_t i = 0; i < entering; ++i) {
        uint64_t entity = entities[i];
        if (recs_dense_index(query, entity) == UINT32_MAX) {
            recs_dense_add(query, entity);
            if (query->enter)
                query->enter(entity);
        }
    }
    query->touched.count = 0;
}

RECS_API void recs_dense_publish(void)
{
    recs_dense_query *query = recs_dense_pending;
    recs_dense_pending = NULL;
    recs_dense_tail = &recs_dense_pending;
    while (query) {
        recs_dense_query *next = query->next;
        query->next = NULL;
        recs_dense_commit(query);
        query = next;
    }
}

RECS_API void recs_dense_drop(recs_dense_query *query)
{
    free(query->rows);
    free(query->entities.base);
    free(query->touched.base);
    free(query->old);
    free(query->free.base);
}
