static inline void recs_set_ready(size_t rank)
{
    const size_t index = rank / 64;
#ifdef RECS_READY_SUMMARY
    if (!recs_ready[index])
        recs_ready_summary[index / 64] |= UINT64_C(1) << (index % 64);
#endif
    recs_ready[index] |= UINT64_C(1) << (rank % 64);
}

#ifdef RECS_READY_SUMMARY
// A large dispatch can clear a distinct constant rank in each case.
static __attribute__((noipa)) void recs_clear_ready(size_t rank)
#else
static inline void recs_clear_ready(size_t rank)
#endif
{
    const size_t index = rank / 64;
    recs_ready[index] &= ~(UINT64_C(1) << (rank % 64));
#ifdef RECS_READY_SUMMARY
    if (!recs_ready[index])
        recs_ready_summary[index / 64] &= ~(UINT64_C(1) << (index % 64));
#endif
}

static inline size_t recs_next_bit(const uint64_t *words, size_t first, size_t end)
{
    if (first >= end)
        return end;
    size_t index = first / 64;
    const size_t last = (end - 1) / 64;
    uint64_t ready = words[index] & (UINT64_MAX << (first % 64));
    while (!ready) {
        if (index == last)
            return end;
        ready = words[++index];
    }
    const size_t rank = index * 64 + (unsigned)__builtin_ctzll(ready);
    return rank < end ? rank : end;
}

static inline size_t recs_next_ready(size_t first, size_t end)
{
#ifdef RECS_READY_SUMMARY
    if (first >= end)
        return end;
    const size_t index = first / 64;
    uint64_t ready = recs_ready[index] & (UINT64_MAX << (first % 64));
    if (ready) {
        const size_t rank = index * 64 + (unsigned)__builtin_ctzll(ready);
        return rank < end ? rank : end;
    }
    const size_t last = (end - 1) / 64 + 1;
    const size_t next = recs_next_bit(recs_ready_summary, index + 1, last);
    if (next == last)
        return end;
    const size_t rank = next * 64 + (unsigned)__builtin_ctzll(recs_ready[next]);
    return rank < end ? rank : end;
#else
    return recs_next_bit(recs_ready, first, end);
#endif
}
