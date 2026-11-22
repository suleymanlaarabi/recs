// Single-row queries use entity slots directly. Relation products need a key
// for each complete match. Each instance operates on its compiled row type.
static inline uint64_t recs_observation_mix(uint64_t key)
{
    key = (key ^ (key >> 30)) * UINT64_C(0xbf58476d1ce4e5b9);
    key = (key ^ (key >> 27)) * UINT64_C(0x94d049bb133111eb);
    return key ^ (key >> 31);
}

#define RECS_ROW_OBSERVATION_INDEX(work, width) \
static inline size_t recs_row_bucket_##work(uint64_t entity, const uint64_t *targets, size_t mask) \
{ \
    uint64_t hash = recs_observation_mix(entity); \
    for (size_t i = 0; i < width; ++i) \
        hash = recs_observation_mix(hash + targets[i]); \
    return (size_t)hash & mask; \
} \
static __attribute__((cold, noinline)) void recs_rehash_rows_##work(size_t capacity) \
{ \
    if (capacity > PTRDIFF_MAX / sizeof(recs_observation_##work)) \
        recs_storage_error("row observations"); \
    recs_observation_##work *next = calloc(capacity, sizeof(*next)); \
    if (!next) \
        recs_storage_error("row observations"); \
    const size_t mask = capacity - 1; \
    recs_observation_##work *rows = recs_observations_##work; \
    for (size_t i = 0; i < recs_observations_capacity_##work; ++i) { \
        if (!rows[i].entity) \
            continue; \
        size_t index = recs_row_bucket_##work(rows[i].entity, rows[i].targets, mask); \
        while (next[index].entity) \
            index = (index + 1) & mask; \
        next[index] = rows[i]; \
    } \
    free(rows); \
    recs_observations_##work = next; \
    recs_observations_capacity_##work = capacity; \
    recs_observations_used_##work = recs_observations_live_##work; \
} \
static recs_observation_##work *recs_find_row_observation_##work( \
    uint64_t entity, const uint64_t *targets, bool insert) \
{ \
    size_t capacity = recs_observations_capacity_##work; \
    if (insert && recs_observations_used_##work >= capacity / 2) { \
        if (!capacity) \
            capacity = 16; \
        else if (recs_observations_live_##work >= capacity / 4) \
            capacity *= 2; \
        recs_rehash_rows_##work(capacity); \
    } \
    if (!capacity) \
        return NULL; \
    const size_t mask = capacity - 1; \
    size_t index = recs_row_bucket_##work(entity, targets, mask); \
    size_t reusable = SIZE_MAX; \
    recs_observation_##work *rows = recs_observations_##work; \
    while (rows[index].entity || rows[index].seen == UINT64_MAX) { \
        if (rows[index].entity == entity && !memcmp(rows[index].targets, targets, sizeof(rows[index].targets))) \
            return &rows[index]; \
        if (!rows[index].entity && reusable == SIZE_MAX) \
            reusable = index; \
        index = (index + 1) & mask; \
    } \
    if (!insert) \
        return NULL; \
    if (reusable == SIZE_MAX) \
        ++recs_observations_used_##work; \
    else \
        index = reusable; \
    ++recs_observations_live_##work; \
    return &rows[index]; \
}
