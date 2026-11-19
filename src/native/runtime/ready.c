static inline void recs_set_ready(size_t rank)
{
    recs_ready[rank / 64] |= UINT64_C(1) << (rank % 64);
}

static inline void recs_clear_ready(size_t rank)
{
    recs_ready[rank / 64] &= ~(UINT64_C(1) << (rank % 64));
}

static inline size_t recs_next_ready(size_t first, size_t end)
{
    if (first >= end)
        return end;
    size_t index = first / 64;
    const size_t last = (end - 1) / 64;
    uint64_t ready = recs_ready[index] & (UINT64_MAX << (first % 64));
    while (!ready) {
        if (index == last)
            return end;
        ready = recs_ready[++index];
    }
    const size_t rank = index * 64 + (unsigned)__builtin_ctzll(ready);
    return rank < end ? rank : end;
}
