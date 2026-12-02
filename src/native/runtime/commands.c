// The active body owns the queue, including commands issued by its callees.
// It drains before hooks can reuse the storage. Headers store payload offsets.
// Row observations remain in place until the command stream has drained.
typedef struct {
    uint64_t entity;
#ifdef RECS_COMMAND_FEEDBACK
    const recs_read_log *feedback;
#endif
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
#ifdef RECS_COMMAND_FEEDBACK
        .feedback = recs_feedback_row,
#endif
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
