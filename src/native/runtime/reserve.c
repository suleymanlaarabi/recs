static inline uint64_t recs_reserve(const char *site)
{
    uint32_t index = recs_free_slot;
    if (index != UINT32_MAX) {
        recs_slot *slot = &recs_slots[index];
        recs_free_slot = slot->row;
        slot->table = RECS_RESERVED;
        return (uint64_t)slot->generation << 32 | index;
    }
    index = recs_slot_count;
    if (index == recs_slot_capacity) {
        if (index == UINT32_MAX)
            recs_storage_error(site);
        const uint32_t capacity = (uint32_t)recs_capacity(recs_slot_capacity,
            (size_t)index + 1, UINT32_MAX);
        recs_slots = RECS_GROW(recs_slots, RECS_SLOT_IMAGE, index, capacity, site);
        recs_slot_capacity = capacity;
    }
    recs_slots[index] = (recs_slot){1, RECS_RESERVED, 0};
    recs_slot_count = index + 1;
    return UINT64_C(1) << 32 | index;
}
