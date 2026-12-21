typedef struct {
    void *base;
    uint32_t count, capacity;
} recs_dense_buffer;

typedef struct {
    recs_dense_buffer *storage;
    const void *initial;
    size_t stride;
} recs_dense_column;

enum { RECS_DENSE_PAGE_BITS = 8, RECS_DENSE_PAGE_SIZE = 1 << RECS_DENSE_PAGE_BITS };

typedef struct recs_dense_query {
    recs_dense_buffer entities;
    const recs_dense_column *columns;
    size_t column_count;
    recs_dense_buffer touched;
    uint32_t **pages;
    uint32_t page_count;
    bool (*matches)(uint64_t);
    void (*enter)(uint64_t);
    void (*leave)(uint64_t);
    struct recs_dense_query *next;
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

static uint32_t *recs_dense_reverse(recs_dense_query *query, uint64_t entity, bool create)
{
    uint32_t slot = (uint32_t)entity;
    uint32_t page = slot >> RECS_DENSE_PAGE_BITS;
    if (page >= query->page_count) {
        if (!create)
            return NULL;
        uint32_t count = (uint32_t)recs_capacity(query->page_count, page + 1,
            (UINT32_MAX >> RECS_DENSE_PAGE_BITS) + 1);
        query->pages = RECS_GROW(query->pages, NULL, 0, count, "query reverse map");
        memset(query->pages + query->page_count, 0,
            (size_t)(count - query->page_count) * sizeof(*query->pages));
        query->page_count = count;
    }
    uint32_t *rows = query->pages[page];
    if (!rows && create) {
        rows = calloc(RECS_DENSE_PAGE_SIZE, sizeof(*rows));
        if (!rows)
            recs_storage_error("query reverse map page");
        query->pages[page] = rows;
    }
    return rows ? &rows[slot & (RECS_DENSE_PAGE_SIZE - 1)] : NULL;
}

RECS_API uint32_t recs_dense_index(const recs_dense_query *query, uint64_t entity)
{
    uint32_t slot = (uint32_t)entity;
    uint32_t page = slot >> RECS_DENSE_PAGE_BITS;
    if (page >= query->page_count || !query->pages[page])
        return UINT32_MAX;
    uint32_t row = query->pages[page][slot & (RECS_DENSE_PAGE_SIZE - 1)] - 1;
    const uint64_t *entities = query->entities.base;
    return row < query->entities.count && entities[row] == entity ? row : UINT32_MAX;
}

static uint32_t recs_dense_next(uint32_t count)
{
    if (count == UINT32_MAX)
        recs_storage_error("query row count");
    return count + 1;
}

RECS_API void recs_dense_add(recs_dense_query *query, uint64_t entity)
{
    uint32_t row = query->entities.count;
    uint32_t next = recs_dense_next(row);
    recs_dense_reserve(&query->entities, next, sizeof(entity));
    for (size_t i = 0; i < query->column_count; ++i) {
        const recs_dense_column *column = &query->columns[i];
        recs_dense_reserve(column->storage, next, column->stride);
        char *base = column->storage->base;
        memcpy(base + (size_t)row * column->stride, column->initial, column->stride);
    }
    ((uint64_t *)query->entities.base)[row] = entity;
    *recs_dense_reverse(query, entity, true) = next;
    for (size_t i = 0; i < query->column_count; ++i)
        query->columns[i].storage->count = next;
    query->entities.count = next;
}

static void recs_dense_remove(recs_dense_query *query, uint32_t row)
{
    uint32_t last = query->entities.count - 1;
    uint64_t *entities = query->entities.base;
    *recs_dense_reverse(query, entities[row], false) = 0;
    if (row != last) {
        uint64_t moved = entities[last];
        entities[row] = moved;
        *recs_dense_reverse(query, moved, false) = row + 1;
    }
    for (size_t i = 0; i < query->column_count; ++i) {
        const recs_dense_column *column = &query->columns[i];
        char *base = column->storage->base;
        if (row != last)
            memcpy(base + (size_t)row * column->stride, base + (size_t)last * column->stride,
                column->stride);
        column->storage->count = last;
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
                query->leave(entity);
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
    for (uint32_t i = 0; i < query->page_count; ++i)
        free(query->pages[i]);
    free(query->pages);
    free(query->entities.base);
    free(query->touched.base);
}
