static inline recs_slot *recs_live_slot(uint64_t entity)
{
    const uint32_t index = (uint32_t)entity;
    if (index >= recs_slot_count)
        return NULL;
    recs_slot *slot = &recs_slots[index];
    return slot->generation == (uint32_t)(entity >> 32) && slot->table < RECS_RETIRED
        ? slot : NULL;
}
