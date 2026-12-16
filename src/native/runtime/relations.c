// A dense edge index is stable until publication. The two hash indexes use
// row numbers so growth needs no pointer fixups. Zero denotes an empty link.
// The compiled mask enables source (bit 0), target (bit 1) and pair (bit 2).
typedef struct { uint32_t next, previous; } recs_link;
typedef uint64_t recs_endpoints[2];
typedef struct {
    uint64_t endpoint[2];
    recs_link link[3];
#ifdef RECS_PAIR_INCIDENCE
    uint64_t next[2], previous[2];
#endif
} recs_pair;
typedef struct {
    recs_pair *rows;
    uint32_t *buckets[3];
    uint32_t count, capacity;
} recs_relation;

static inline uint32_t recs_pair_bucket(uint64_t entity, uint32_t capacity)
{
    entity ^= entity >> 33;
    entity *= UINT64_C(0xff51afd7ed558ccd);
    entity ^= entity >> 33;
    return (uint32_t)entity & (capacity - 1);
}

static inline uint32_t recs_edge_bucket(const recs_pair *pair, unsigned axis, uint32_t capacity)
{
    const uint64_t key = axis < 2 ? pair->endpoint[axis]
        : pair->endpoint[0] ^ (pair->endpoint[1] * UINT64_C(0x9e3779b97f4a7c15));
    return recs_pair_bucket(key, capacity);
}

#ifdef RECS_PAIR_INCIDENCE
// Each live entity owns two incidence lists. References name a compiled
// relation and a dense row, and survive buffer growth.
static inline recs_relation *recs_pair_graph(uint32_t id);

static inline recs_pair *recs_edge_at(uint64_t ref)
{
    return &recs_pair_graph((uint32_t)(ref >> 32))->rows[(uint32_t)ref - 1];
}

static inline void recs_incidence_set(const recs_pair *pair, unsigned axis, uint64_t ref)
{
    const uint64_t previous = pair->previous[axis];
    if (previous)
        recs_edge_at(previous)->next[axis] = ref;
    else
        recs_slots[(uint32_t)pair->endpoint[axis]].pairs[axis] = ref;
}

static inline void recs_incidence_link(recs_pair *pair, unsigned axis, uint64_t ref)
{
    uint64_t *head = &recs_slots[(uint32_t)pair->endpoint[axis]].pairs[axis];
    pair->next[axis] = *head;
    pair->previous[axis] = 0;
    if (*head)
        recs_edge_at(*head)->previous[axis] = ref;
    *head = ref;
}

static inline void recs_incidence_unlink(const recs_pair *pair, unsigned axis)
{
    const uint64_t next = pair->next[axis];
    recs_incidence_set(pair, axis, next);
    if (next)
        recs_edge_at(next)->previous[axis] = pair->previous[axis];
}
#endif

static inline uint32_t recs_pair_next(const recs_relation *graph,
    unsigned axis, uint64_t entity, uint32_t row)
{
    for (; row; row = graph->rows[row - 1].link[axis].next)
        if (graph->rows[row - 1].endpoint[axis] == entity)
            break;
    return row;
}

static inline uint32_t recs_pair_first(const recs_relation *graph,
    unsigned axis, uint64_t entity)
{
    if (!graph->capacity)
        return 0;
    return recs_pair_next(graph, axis, entity,
        graph->buckets[axis][recs_pair_bucket(entity, graph->capacity)]);
}

static inline uint32_t recs_pair_find(const recs_relation *graph,
    uint64_t source, uint64_t target, bool exclusive)
{
    if (exclusive) {
        uint32_t row = recs_pair_first(graph, 0, source);
        return row && graph->rows[row - 1].endpoint[1] == target ? row : 0;
    }
    if (!graph->capacity)
        return 0;
    const recs_pair key = {.endpoint = {source, target}};
    for (uint32_t row = graph->buckets[2][recs_edge_bucket(&key, 2, graph->capacity)]; row;) {
        const recs_pair *pair = &graph->rows[row - 1];
        if (pair->endpoint[0] == source && pair->endpoint[1] == target)
            return row;
        row = pair->link[2].next;
    }
    return 0;
}

static inline void recs_pair_link(recs_relation *graph, unsigned axis, uint32_t row)
{
    recs_pair *pair = &graph->rows[row - 1];
    uint32_t *head = &graph->buckets[axis][recs_edge_bucket(pair, axis, graph->capacity)];
    pair->link[axis] = (recs_link){*head, 0};
    if (*head)
        graph->rows[*head - 1].link[axis].previous = row;
    *head = row;
}

static __attribute__((cold, noinline)) void recs_grow_relation(
    recs_relation *graph, unsigned indexes, uint32_t capacity, const char *site)
{
    graph->rows = RECS_GROW(graph->rows, NULL, 0, capacity, site);
    for (unsigned axis = 0; axis < 3; ++axis)
        if (indexes & (1u << axis))
            graph->buckets[axis] = RECS_GROW(graph->buckets[axis], NULL, 0, capacity, site);
    // Preserve the old mask and chains until every allocation has succeeded.
    graph->capacity = capacity;
    for (unsigned axis = 0; axis < 3; ++axis) {
        if (!(indexes & (1u << axis)))
            continue;
        memset(graph->buckets[axis], 0, sizeof(uint32_t) * (size_t)capacity);
        for (uint32_t index = 0; index < graph->count; ++index)
            recs_pair_link(graph, axis, index + 1);
    }
}

static inline void recs_pair_insert(recs_relation *graph, uint32_t relation,
    unsigned indexes, uint64_t source, uint64_t target)
{
    const uint32_t row = ++graph->count;
    recs_pair *pair = &graph->rows[row - 1];
    pair->endpoint[0] = source;
    pair->endpoint[1] = target;
    if (indexes & 1)
        recs_pair_link(graph, 0, row);
    if (indexes & 2)
        recs_pair_link(graph, 1, row);
    if (indexes & 4)
        recs_pair_link(graph, 2, row);
#ifdef RECS_PAIR_INCIDENCE
    const uint64_t ref = (uint64_t)relation << 32 | row;
    recs_incidence_link(pair, 0, ref);
    recs_incidence_link(pair, 1, ref);
#endif
}

static inline void recs_pair_redirect(recs_relation *graph,
    const recs_pair *pair, unsigned axis, uint32_t row)
{
    const uint32_t previous = pair->link[axis].previous;
    if (previous)
        graph->rows[previous - 1].link[axis].next = row;
    else
        graph->buckets[axis][recs_edge_bucket(pair, axis, graph->capacity)] = row;
}

static inline void recs_pair_unlink(recs_relation *graph, const recs_pair *pair,
    unsigned axis)
{
    const recs_link link = pair->link[axis];
    recs_pair_redirect(graph, pair, axis, link.next);
    if (link.next)
        graph->rows[link.next - 1].link[axis].previous = link.previous;
}

// An exclusive relation never has the third (full pair) index.
static inline void recs_pair_retarget(recs_relation *graph, uint32_t relation,
    unsigned indexes, uint32_t row, uint64_t target)
{
    recs_pair *pair = &graph->rows[row - 1];
    if (pair->endpoint[1] == target)
        return;
    if (indexes & 2)
        recs_pair_unlink(graph, pair, 1);
#ifdef RECS_PAIR_INCIDENCE
    recs_incidence_unlink(pair, 1);
#endif
    pair->endpoint[1] = target;
    if (indexes & 2)
        recs_pair_link(graph, 1, row);
#ifdef RECS_PAIR_INCIDENCE
    recs_incidence_link(pair, 1, (uint64_t)relation << 32 | row);
#endif
}

static inline void recs_pair_erase(recs_relation *graph, uint32_t relation,
    unsigned indexes, uint32_t row)
{
    const uint32_t last = graph->count--;
    const recs_pair *removed = &graph->rows[row - 1];
    for (unsigned axis = 0; axis < 3; ++axis)
        if (indexes & (1u << axis))
            recs_pair_unlink(graph, removed, axis);
#ifdef RECS_PAIR_INCIDENCE
    recs_incidence_unlink(removed, 0);
    recs_incidence_unlink(removed, 1);
#endif
    if (row != last) {
        recs_pair pair = graph->rows[last - 1];
        graph->rows[row - 1] = pair;
        for (unsigned axis = 0; axis < 3; ++axis) {
            if (!(indexes & (1u << axis)))
                continue;
            recs_pair_redirect(graph, &pair, axis, row);
            if (pair.link[axis].next)
                graph->rows[pair.link[axis].next - 1].link[axis].previous = row;
        }
#ifdef RECS_PAIR_INCIDENCE
        const uint64_t ref = (uint64_t)relation << 32 | row;
        for (unsigned axis = 0; axis < 2; ++axis) {
            recs_incidence_set(&pair, axis, ref);
            if (pair.next[axis])
                recs_edge_at(pair.next[axis])->previous[axis] = ref;
        }
#endif
    }
}

static inline void recs_drop_relation(recs_relation *graph)
{
    free(graph->rows);
    free(graph->buckets[0]);
    free(graph->buckets[1]);
    free(graph->buckets[2]);
}
