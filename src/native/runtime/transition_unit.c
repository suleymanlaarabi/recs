// Fixed runtime for interning new compositions. Only the versioned variant
// needs additional storage for change tracking.
#include <stdbool.h>
#include <stdint.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#define RECS_API __attribute__((visibility("hidden")))
#define RECS_TYPES_ONLY
#define RECS_RUNTIME_ARCHETYPES
#define RECS_RETIRED (UINT32_MAX - 2)
#ifdef RECS_MIGRATING_CHANGES
#define recs_resolve_edge recs_resolve_tracked_edge
#define recs_drop_archetypes recs_drop_tracked_archetypes
typedef struct {
    void *rows, *image;
    uint32_t capacity;
    uint32_t *heap;
    uint64_t recent_version;
    uint32_t count, heap_capacity, recent;
} recs_changed_column;
_Static_assert(sizeof(recs_changed_column) == 56, "changed column ABI");
#endif
#include "archetypes.c"
extern recs_table **recs_tables, **recs_signatures;
extern recs_table *recs_table_image[], *recs_signature_image[];
extern uint32_t recs_table_count, recs_table_capacity;
extern const uint32_t recs_seed_tables;
#define RECS_SEED_TABLES recs_seed_tables
extern size_t recs_signature_capacity;
extern uint32_t recs_key_lower_bound(const recs_table *, uint32_t);
extern uint32_t recs_key_index(const recs_table *, uint32_t);
extern void recs_drop_table(recs_table *);

extern void recs_storage_error(const char *) __attribute__((noreturn));
extern void *recs_grow(void *, const void *, size_t, size_t, const char *);
extern size_t recs_capacity(size_t, size_t, size_t);
#define RECS_GROW(base,image,n,cap,site) recs_grow(base,image,(n)*sizeof(*(base)),(cap)*sizeof(*(base)),site)

// Match records start with the table pointer, then one index per bound
// column. Registration runs once per new signature, outside row traversal.
typedef struct {
    void **data;
    const void *image;
    size_t *count, *capacity;
    const uint32_t *keys;
    size_t filters, columns, stride;
} recs_query_plan;
_Static_assert(sizeof(recs_query_plan) == 64, "query descriptor ABI");
extern const recs_query_plan recs_query_plans[];
extern const size_t recs_query_count;

static void recs_register_query(const recs_query_plan *plan, recs_table *table, const char *site)
{
    const uint32_t *keys = plan->keys;
    for (size_t i = 0; i < plan->filters; ++i, keys += 2) {
        const bool present = recs_key_index(table, keys[0]) != UINT32_MAX;
        if (present == keys[1]) return;
    }
    const size_t n = *plan->count;
    if (n == *plan->capacity) {
        const size_t limit = PTRDIFF_MAX / plan->stride;
        if (n >= limit) recs_storage_error(site);
        const size_t capacity = recs_capacity(n, n + 1, limit);
        *plan->data = recs_grow(*plan->data, plan->image, n * plan->stride,
                                capacity * plan->stride, site);
        *plan->capacity = capacity;
    }
    unsigned char *row = (unsigned char *)*plan->data + n * plan->stride;
    memcpy(row, &table, sizeof(table));
    for (size_t i = 0; i < plan->columns; ++i) {
        const uint32_t column = recs_key_index(table, keys[i]);
        memcpy(row + sizeof(table) + i * sizeof(column), &column, sizeof(column));
    }
    *plan->count = n + 1;
}

static void recs_register_queries(recs_table *table, const char *site)
{
    for (size_t i = 0; i < recs_query_count; ++i)
        recs_register_query(&recs_query_plans[i], table, site);
}

static void recs_drop_query_matches(void)
{
    for (size_t i = 0; i < recs_query_count; ++i) {
        const recs_query_plan *plan = &recs_query_plans[i];
        if (*plan->data != plan->image) free(*plan->data);
    }
}
#include "transitions.c"
