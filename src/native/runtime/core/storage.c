// Growth and copies of columns and buffers.
RECS_API __attribute__((cold, noreturn)) void recs_storage_error(const char *site)
{
    recs_fail("N107", site, "world storage capacity exhausted");
}

RECS_API __attribute__((cold, noinline)) void *recs_grow(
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

RECS_API size_t recs_capacity(size_t capacity, size_t needed, size_t limit)
{
    size_t next = capacity > limit / 2 ? limit : capacity * 2;
    if (next < 16 && limit >= 16)
        next = 16;
    return next >= needed ? next : needed;
}


RECS_API __attribute__((cold, noinline)) void *recs_grow_aligned(
    void *base, const void *image, size_t used, size_t capacity, size_t align, const char *site)
{
    const bool from_image = base == image;
    void *storage = NULL;
    const size_t bytes = capacity ? capacity : align;
    if (posix_memalign(&storage, align, bytes) != 0 || !storage)
        recs_storage_error(site);
    if (base && used)
        memcpy(storage, base, used);
    if (!from_image)
        free(base);
    return storage;
}

// The elements of a copied buffer, with a capacity of `count`.
RECS_API void *recs_buffer_copy(const void *base, uint32_t count, size_t stride)
{
    if (!count)
        return NULL;
    const size_t bytes = (size_t)count * stride;
    void *copy = stride >= 32 && (stride & 31) == 0
        ? recs_grow_aligned(NULL, NULL, 0, bytes, 32, "buffer copy")
        : recs_grow(NULL, NULL, 0, bytes, "buffer copy");
    return memcpy(copy, base, bytes);
}

RECS_API __attribute__((cold, noinline)) void *recs_buffer_grow(
    void *base, uint32_t previous, uint32_t capacity, size_t stride, const char *site)
{
    if (capacity <= previous || capacity > PTRDIFF_MAX / stride)
        recs_storage_error(site);
    const size_t bytes = (size_t)capacity * stride;
    if (stride >= 32 && (stride & 31) == 0)
        return recs_grow_aligned(base, NULL, (size_t)previous * stride, bytes, 32, site);
    return recs_grow(base, NULL, 0, bytes, site);
}
