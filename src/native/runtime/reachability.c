typedef struct {
    uint32_t *marks, *pending;
    uint32_t stamp, capacity;
} recs_reachability;

static bool recs_pair_reaches(const recs_relation *graph, recs_reachability *scratch,
    uint64_t start, uint64_t goal, const char *site)
{
    if (start == goal)
        return true;
    uint32_t first = recs_pair_first(graph, 0, start);
    if (!first)
        return false;
    if (scratch->capacity < graph->capacity) {
        scratch->marks = RECS_GROW(scratch->marks, NULL, 0, graph->capacity, site);
        scratch->pending = RECS_GROW(scratch->pending, NULL, 0, graph->capacity, site);
        memset(scratch->marks + scratch->capacity, 0,
            (graph->capacity - scratch->capacity) * sizeof(*scratch->marks));
        scratch->capacity = graph->capacity;
    }
    if (++scratch->stamp == 0) {
        memset(scratch->marks, 0, scratch->capacity * sizeof(*scratch->marks));
        ++scratch->stamp;
    }
    size_t used = 0;
    // Mark the first outgoing edge as the representative of this source.
    scratch->marks[first - 1] = scratch->stamp;
    do {
        uint64_t source = graph->rows[first - 1].endpoint[0];
        for (uint32_t row = first; row;
             row = recs_pair_next(graph, 0, source, graph->rows[row - 1].link[0].next)) {
            const uint64_t target = graph->rows[row - 1].endpoint[1];
            if (target == goal)
                return true;
            const uint32_t child = recs_pair_first(graph, 0, target);
            if (child && scratch->marks[child - 1] != scratch->stamp) {
                scratch->marks[child - 1] = scratch->stamp;
                scratch->pending[used++] = child;
            }
        }
    } while (used && (first = scratch->pending[--used]));
    return false;
}
