// Runs of equal structural commands. The columns of a run move together, and
// every row ends where the commands would have left it one by one.
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#define RECS_API __attribute__((visibility("hidden")))
#define RECS_ROW_BITS 28
#define RECS_PLACE_BITS 44

// Point the slots of the leading commands that move an entity of `source` to
// consecutive rows of `target`. Write the rows that they leave to `rows` and
// return their count. Another command, a stale handle or an entity that left
// `source`, such as one that occurs twice, ends the run.
RECS_API uint32_t recs_collect_moves(
    const char *command, size_t stride, size_t kind_offset, uint32_t kind, uint32_t limit,
    char *slots, size_t slot_stride,
    uint32_t source, uint32_t target, uint32_t to, uint32_t *restrict rows)
{
    uint32_t n = 0;
    for (; n < limit; ++n, command += stride) {
        if (kind_offset && *(const uint32_t *)(command + kind_offset) != kind)
            break;
        const uint64_t entity = *(const uint64_t *)command;
        uint64_t *slot = (uint64_t *)(slots + (size_t)(uint32_t)entity * slot_stride);
        const uint64_t generation = entity >> 32;
        const uint64_t tag = generation << (RECS_PLACE_BITS - RECS_ROW_BITS) | source;
        if (*slot >> RECS_ROW_BITS != tag)
            break;
        rows[n] = (uint32_t)*slot & ((1u << RECS_ROW_BITS) - 1);
        *slot = generation << RECS_PLACE_BITS | (uint64_t)target << RECS_ROW_BITS | (to + n);
    }
    return n;
}

// Whether the rows are consecutive.
RECS_API bool recs_rows_adjacent(const uint32_t *rows, uint32_t n)
{
    uint32_t gaps = 0;
    for (uint32_t i = 1; i < n; ++i)
        gaps |= rows[i] - rows[i - 1] - 1;
    return !gaps;
}

// Replay `n` removals by swap on row numbers alone. `scratch` holds four
// arrays of `limit` entries: the removed rows, then the position of each at
// its removal, then the destinations and the sources of the rows of the tail
// that remain. Return the number of those.
RECS_API uint32_t recs_plan_removals(uint32_t *scratch, size_t limit, uint32_t n, uint32_t count)
{
    const uint32_t *rows = scratch, kept = count - n;
    uint32_t *positions = scratch + limit;
    uint32_t *place = positions + limit, *content = place + limit;
    for (uint32_t i = 0; i < n; ++i)
        place[i] = content[i] = kept + i;
    for (uint32_t i = 0; i < n; ++i) {
        const uint32_t row = rows[i], last = n - 1 - i;
        const uint32_t at = row < kept ? row : place[row - kept];
        positions[i] = at;
        const uint32_t moved = content[last];
        if (at != kept + last) {
            place[moved - kept] = at;
            if (at >= kept)
                content[at - kept] = moved;
        }
        if (row >= kept)
            place[row - kept] = UINT32_MAX;
    }
    uint32_t fills = 0;
    for (uint32_t i = 0; i < n; ++i) {
        const uint32_t to = place[i];
        if (to != UINT32_MAX) {
            place[fills] = to;
            content[fills++] = kept + i;
        }
    }
    return fills;
}

// Point the slots of the entities of `n` rows at them, from `first`.
RECS_API void recs_place_entities(
    const uint64_t *restrict entities, uint32_t first, uint32_t n,
    char *restrict slots, size_t slot_stride, uint32_t table)
{
    for (uint32_t row = first; n; --n, ++row) {
        const uint64_t entity = entities[row];
        *(uint64_t *)(slots + (size_t)(uint32_t)entity * slot_stride) =
            entity >> 32 << RECS_PLACE_BITS | (uint64_t)table << RECS_ROW_BITS | row;
    }
}
