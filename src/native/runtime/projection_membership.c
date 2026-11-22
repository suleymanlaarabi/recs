static uint64_t *recs_projection_dirty;
static size_t recs_projection_dirty_count, recs_projection_dirty_capacity;

static inline void recs_mark_projection_membership(uint64_t entity)
{
    recs_slot *slot = &recs_slots[(uint32_t)entity];
    if (slot->projection_dirty)
        return;
    if (recs_projection_dirty_count == recs_projection_dirty_capacity) {
        const char *site = "projection membership";
        const size_t limit = PTRDIFF_MAX / sizeof(*recs_projection_dirty);
        if (recs_projection_dirty_count == limit)
            recs_storage_error(site);
        const size_t capacity = recs_capacity(recs_projection_dirty_capacity,
            recs_projection_dirty_count + 1, limit);
        recs_projection_dirty = RECS_GROW(recs_projection_dirty, NULL,
            recs_projection_dirty_count, capacity, site);
        recs_projection_dirty_capacity = capacity;
    }
    slot->projection_dirty = true;
    recs_projection_dirty[recs_projection_dirty_count++] = entity;
}

static void recs_reconcile_projections(void);
