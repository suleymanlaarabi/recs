// The active body owns the queue, including commands issued by its callees.
// It drains before hooks can reuse the storage. Headers store payload offsets.'
typedef struct {
    uint64_t entity;
#ifdef RECS_COMMAND_PAYLOADS
    size_t payload;
#endif
#ifdef RECS_COMMAND_SITE
    const char *site;
#endif
#ifdef RECS_COMMAND_KIND
    uint32_t kind;
#endif
} recs_command;

static recs_command *recs_commands;
static size_t recs_command_count, recs_command_capacity;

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

static __attribute__((cold, noinline)) void recs_grow_commands(const char *site)
{
    const size_t limit = PTRDIFF_MAX / sizeof(*recs_commands);
    const size_t capacity = recs_capacity(recs_command_capacity, recs_command_count + 1, limit);
    recs_commands = RECS_GROW(recs_commands, NULL, 0, capacity, site);
    recs_command_capacity = capacity;
}

static inline void recs_append(uint32_t kind, uint64_t entity, size_t offset, const char *site)
{
    if (recs_command_count == recs_command_capacity)
        recs_grow_commands(site);
    recs_commands[recs_command_count++] = (recs_command){
        .entity = entity,
#ifdef RECS_COMMAND_PAYLOADS
        .payload = offset,
#endif
#ifdef RECS_COMMAND_SITE
        .site = site,
#endif
#ifdef RECS_COMMAND_KIND
        .kind = kind,
#endif
    };
    (void)kind;
    (void)offset;
}

#ifdef RECS_COMMAND_PAYLOADS
static unsigned char *recs_payloads;
static size_t recs_payload_used, recs_payload_capacity;

static __attribute__((cold, noinline)) void recs_grow_payloads(size_t end, const char *site)
{
    const size_t capacity = recs_capacity(recs_payload_capacity, end, PTRDIFF_MAX);
    recs_payloads = RECS_GROW(recs_payloads, NULL, 0, capacity, site);
    recs_payload_capacity = capacity;
}

static inline void *recs_enqueue(uint32_t kind, uint64_t entity,
    size_t size, size_t align, const char *site)
{
    // Used bytes and the compiled payload size are at most PTRDIFF_MAX.
    // Rounding up can reach PTRDIFF_MAX + 1, so the sum still fits size_t.
    const size_t offset = (recs_payload_used + align - 1) & ~(align - 1);
    const size_t end = offset + size;
    if (end > recs_payload_capacity)
        recs_grow_payloads(end, site);
    recs_payload_used = end;
    recs_append(kind, entity, offset, site);
    return recs_payloads + offset;
}
#endif
