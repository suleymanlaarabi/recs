static inline unsigned recs_membership_pair(const recs_membership_change *change,
    const recs_relation *graph, uint32_t relation, uint64_t fixed)
{
    if (change->spawn) {
        for (size_t i = 0; i < change->pair_count; ++i) {
            const recs_membership_pair_entry pair = change->pairs[i];
            if (pair.relation == relation && (!fixed || pair.target == fixed))
                return RECS_MATCH_AFTER;
        }
        return 0;
    }
    const bool edited = change->relation == relation;
    const bool inserted = edited && change->added && (!fixed || fixed == change->added);
    unsigned result = inserted ? RECS_MATCH_AFTER | RECS_MATCH_DIFFERENT : 0;
    for (uint32_t row = recs_pair_first(graph, 0, change->source); row;
         row = recs_pair_next(graph, 0, change->source, graph->rows[row - 1].link[0].next)) {
        const uint64_t target = graph->rows[row - 1].endpoint[1];
        if (fixed && fixed != target)
            continue;
        result |= RECS_MATCH_BEFORE;
        if (target != change->deleted && (!edited || target != change->removed))
            result |= RECS_MATCH_AFTER;
        else
            result |= RECS_MATCH_DIFFERENT;
        if (!edited && !change->deleted)
            return result;
        if (result == (RECS_MATCH_BEFORE | RECS_MATCH_AFTER | RECS_MATCH_DIFFERENT))
            break;
    }
    return result;
}
