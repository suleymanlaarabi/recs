static __attribute__((cold, noreturn)) void recs_storage_error(const char *site)
{
    recs_fail("N107", site, "world storage capacity exhausted");
}

static __attribute__((cold, noinline)) void *recs_grow(
    void *base, const void *image, size_t used, size_t capacity, const char *site)
{
    const bool from_image = base == image;
    void *storage = realloc(from_image ? NULL : base, capacity);
    if (!storage)
        recs_storage_error(site);
    if (from_image && used)
        memcpy(storage, image, used);
    return storage;
}

// All callers have a fixed element type. Check the size before multiplying.
#define RECS_GROW(base, image, used, capacity, site) \
    ((size_t)(capacity) <= PTRDIFF_MAX / sizeof(*(base)) \
        ? recs_grow((base), (image), (size_t)(used) * sizeof(*(base)), \
            (size_t)(capacity) * sizeof(*(base)), (site)) \
        : (recs_storage_error(site), NULL))

static inline size_t recs_capacity(size_t capacity, size_t needed, size_t limit)
{
    size_t next = capacity > limit / 2 ? limit : capacity * 2;
    if (next < 16 && limit >= 16)
        next = 16;
    return next >= needed ? next : needed;
}

