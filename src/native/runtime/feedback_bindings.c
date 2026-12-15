static inline bool recs_feedback_store_overlap(const recs_read_log *log, const void *address, size_t size)
{
    const uintptr_t start = (uintptr_t)address;
    for (size_t i = recs_write_bindings.membership_count; i; --i) {
        const recs_read_membership binding = recs_write_bindings.memberships[i - 1];
        if (start >= binding.base && size <= binding.size &&
            start - binding.base <= binding.size - size)
            return recs_reads_replaced_value(log, binding.source, binding.resource,
                binding.target, address, size, start - binding.base);
    }
    return recs_reads_overlap(log, address, size);
}
