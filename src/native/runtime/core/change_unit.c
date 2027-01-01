// Change tracking runtime, linked by programs with a `changed` query.
#include <immintrin.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#define RECS_API __attribute__((visibility("hidden")))
#include "changes.h"

#define RECS_BLOCK 64u
#define RECS_SPAN (RECS_BLOCK * 64u)

typedef struct {
    recs_changed_column *column;
    uint32_t reader;
} recs_change_term;
_Static_assert(sizeof(recs_change_term) == 16, "change term ABI");

extern uint64_t recs_change_version;
extern bool recs_untracked_write;
extern recs_changed_column *recs_change_pending;
extern recs_changed_column *recs_change_heads[];
extern void recs_fail(const char *, const char *, const char *) __attribute__((noreturn));
extern void *recs_grow(void *, const void *, size_t, size_t, const char *);
extern size_t recs_capacity(size_t, size_t, size_t);

// Ends a dirty list, so that a linked column never has a NULL link.
#define RECS_END ((recs_changed_column *)1)

static recs_changed_column **recs_lane_head(const recs_changed_column *column, uint32_t lane)
{
    return lane ? &recs_change_heads[column->first + lane - 1] : &recs_change_pending;
}

static void recs_link_lane(recs_changed_column *column, uint32_t lane)
{
    if (column->next[lane])
        return;
    // Systems that run at the same time mark different columns, which share
    // this list.
    recs_changed_column **head = recs_lane_head(column, lane);
    recs_changed_column *first = __atomic_load_n(head, __ATOMIC_RELAXED);
    do
        column->next[lane] = first ? first : RECS_END;
    while (!__atomic_compare_exchange_n(
        head, &first, column, true, __ATOMIC_RELEASE, __ATOMIC_RELAXED));
}

static recs_changed_column *recs_unlink_lane(recs_changed_column *column, uint32_t lane)
{
    recs_changed_column *next = column->next[lane];
    column->next[lane] = NULL;
    return next == RECS_END ? NULL : next;
}

static uint64_t *recs_summary(const recs_changed_column *column, uint32_t row, uint32_t lane)
{
    return &column->summary[(size_t)(row / RECS_SPAN) * (column->readers + 1) + lane];
}

static size_t recs_spans(size_t rows)
{
    return (rows + RECS_SPAN - 1) / RECS_SPAN;
}

static void *recs_grow_zeroed(void *base, size_t used, size_t bytes, const char *site)
{
    if (!bytes)
        return base;
    char *grown = recs_grow(base, NULL, used, bytes, site);
    memset(grown + used, 0, bytes - used);
    return grown;
}

RECS_API __attribute__((cold, noinline)) void recs_grow_change_column(
    recs_changed_column *column, uint32_t row, const char *site)
{
    const size_t old = column->capacity, readers = column->readers, lanes = readers + 1;
    size_t rows = recs_capacity(old, (size_t)row + 1, UINT32_MAX - RECS_BLOCK);
    rows = (rows + RECS_BLOCK - 1) & ~(size_t)(RECS_BLOCK - 1);
    column->pending = recs_grow_zeroed(column->pending, old, rows, site);
    column->bits = recs_grow_zeroed(column->bits, old / 8 * readers, rows / 8 * readers, site);
    column->summary = recs_grow_zeroed(column->summary,
        recs_spans(old) * lanes * 8, recs_spans(rows) * lanes * 8, site);
    if (!column->next)
        column->next = recs_grow_zeroed(NULL, 0, lanes * sizeof(*column->next), site);
    column->capacity = (uint32_t)rows;
}

RECS_API void recs_touch_change(recs_changed_column *column, uint32_t row)
{
    *recs_summary(column, row, 0) |= UINT64_C(1) << (row / RECS_BLOCK % 64);
    recs_link_lane(column, 0);
}

// Prepare a scan that writes `count` rows. Its loop then stores one byte per
// row without a capacity check or a branch.
RECS_API void recs_open_changes(recs_changed_column *column, uint32_t count, const char *site)
{
    if (count > column->capacity)
        recs_grow_change_column(column, count - 1, site);
    const uint32_t lanes = column->readers + 1;
    const uint32_t blocks = (count + RECS_BLOCK - 1) / RECS_BLOCK;
    for (uint32_t span = 0; span <= (blocks - 1) / 64; ++span) {
        const uint32_t left = blocks - span * 64;
        column->summary[(size_t)span * lanes] |= left >= 64 ? ~UINT64_C(0) : (UINT64_C(1) << left) - 1;
    }
    recs_link_lane(column, 0);
}

static uint64_t recs_take_pending(uint8_t *rows)
{
    const __m256i zero = _mm256_setzero_si256();
    const __m256i low = _mm256_loadu_si256((const __m256i *)rows);
    const __m256i high = _mm256_loadu_si256((const __m256i *)(rows + 32));
    if (_mm256_testz_si256(_mm256_or_si256(low, high), _mm256_or_si256(low, high)))
        return 0;
    const uint32_t a = (uint32_t)_mm256_movemask_epi8(_mm256_cmpgt_epi8(low, zero));
    const uint32_t b = (uint32_t)_mm256_movemask_epi8(_mm256_cmpgt_epi8(high, zero));
    _mm256_storeu_si256((__m256i *)rows, zero);
    _mm256_storeu_si256((__m256i *)(rows + 32), zero);
    return (uint64_t)b << 32 | a;
}

// Expose pending rows to every reader. Returns the number of rows.
RECS_API uint64_t recs_publish_change_rows(void)
{
    uint64_t published = 0;
    recs_changed_column *column = recs_change_pending;
    recs_change_pending = NULL;
    while (column) {
        const uint32_t readers = column->readers, lanes = readers + 1;
        const size_t spans = recs_spans(column->capacity);
        bool any = false;
        for (size_t span = 0; span < spans; ++span) {
            uint64_t *summary = &column->summary[span * lanes];
            uint64_t blocks = summary[0], touched = 0;
            summary[0] = 0;
            for (; blocks; blocks &= blocks - 1) {
                const uint32_t at = (uint32_t)__builtin_ctzll(blocks);
                const size_t block = span * 64 + at;
                const uint64_t rows = recs_take_pending(column->pending + block * RECS_BLOCK);
                if (!rows)
                    continue;
                published += (uint64_t)__builtin_popcountll(rows);
                touched |= UINT64_C(1) << at;
                for (uint32_t reader = 0; reader < readers; ++reader)
                    column->bits[block * readers + reader] |= rows;
            }
            if (touched) {
                any = true;
                for (uint32_t lane = 1; lane < lanes; ++lane)
                    summary[lane] |= touched;
            }
        }
        if (any)
            for (uint32_t lane = 1; lane < lanes; ++lane)
                recs_link_lane(column, lane);
        column = recs_unlink_lane(column, 0);
    }
    if (published || recs_untracked_write) {
        recs_untracked_write = false;
        if (recs_change_version == UINT64_MAX)
            recs_fail("R017", "change tracking", "change version overflow");
        ++recs_change_version;
    }
    return published;
}

// Empty the window of one reader.
RECS_API void recs_clear_changes(uint32_t head, uint32_t lane)
{
    recs_changed_column *column = recs_change_heads[head];
    recs_change_heads[head] = NULL;
    while (column) {
        const uint32_t readers = column->readers;
        const size_t spans = recs_spans(column->capacity);
        for (size_t span = 0; span < spans; ++span) {
            uint64_t *summary = &column->summary[span * (readers + 1) + lane];
            for (uint64_t blocks = *summary; blocks; blocks &= blocks - 1) {
                const size_t block = span * 64 + (uint32_t)__builtin_ctzll(blocks);
                column->bits[block * readers + lane - 1] = 0;
            }
            *summary = 0;
        }
        column = recs_unlink_lane(column, lane);
    }
}

RECS_API bool recs_has_changes(const recs_changed_column *column, uint32_t reader)
{
    return column->next && column->next[reader + 1];
}

RECS_API bool recs_row_changed(const recs_changed_column *column, uint32_t reader, uint32_t row)
{
    return row < column->capacity
        && column->bits[(size_t)(row / RECS_BLOCK) * column->readers + reader] >> (row % RECS_BLOCK) & 1;
}

RECS_API uint32_t recs_count_changes(const recs_changed_column *column, uint32_t reader)
{
    uint32_t count = 0;
    for (size_t block = 0; block < column->capacity / RECS_BLOCK; ++block)
        count += (uint32_t)__builtin_popcountll(column->bits[block * column->readers + reader]);
    return count;
}

static uint64_t recs_change_word(const recs_change_term *terms, uint32_t count, uint32_t block)
{
    uint64_t rows = ~UINT64_C(0);
    for (uint32_t i = 0; i < count; ++i) {
        const recs_changed_column *column = terms[i].column;
        if (block >= column->capacity / RECS_BLOCK)
            return 0;
        rows &= column->bits[(size_t)block * column->readers + terms[i].reader];
    }
    return rows;
}

// The next block the first term may have changed, or `blocks`.
static uint32_t recs_next_change_block(const recs_change_term *term, uint32_t block, uint32_t blocks)
{
    const recs_changed_column *column = term->column;
    const uint32_t limit = column->capacity / RECS_BLOCK;
    while (block < blocks && block < limit) {
        const uint64_t dirty = *recs_summary(column, block * RECS_BLOCK, term->reader + 1) >> (block % 64);
        if (dirty)
            return block + (uint32_t)__builtin_ctzll(dirty);
        block = (block / 64 + 1) * 64;
    }
    return blocks;
}

// The next run of rows changed in every term, from `row` on: its first row in
// the low half and its end in the high half. The first row is `rows` at the end.
// `rest` receives the changed rows of its block after the run.
RECS_API uint64_t recs_next_changes(
    const recs_change_term *terms, uint32_t count, uint32_t row, uint32_t rows, uint64_t *rest)
{
    const uint32_t blocks = rows / RECS_BLOCK + (rows % RECS_BLOCK != 0);
    uint32_t block = row / RECS_BLOCK;
    *rest = 0;
    uint64_t word = row < rows ? recs_change_word(terms, count, block) & ~UINT64_C(0) << (row % RECS_BLOCK) : 0;
    while (!word) {
        block = block < blocks ? recs_next_change_block(terms, block + 1, blocks) : blocks;
        if (block >= blocks)
            return rows;
        word = recs_change_word(terms, count, block);
    }
    const uint32_t start = (uint32_t)__builtin_ctzll(word);
    const uint64_t first = (uint64_t)block * RECS_BLOCK;
    const uint64_t clear = ~(word >> start);
    uint64_t end = first + start + (clear ? (uint32_t)__builtin_ctzll(clear) : 64);
    if (end - first < RECS_BLOCK && end < rows) {
        *rest = word & ~UINT64_C(0) << (end - first);
        if (rows - first < RECS_BLOCK)
            *rest &= (UINT64_C(1) << (rows - first)) - 1;
        return end << 32 | (first + start);
    }
    while (end % RECS_BLOCK == 0 && end < rows) {
        word = recs_change_word(terms, count, (uint32_t)(end / RECS_BLOCK));
        end += ~word ? (uint32_t)__builtin_ctzll(~word) : 64;
        if (~word)
            break;
    }
    if (end > rows)
        end = rows;
    return end << 32 | (first + start);
}

static void recs_set_change(recs_changed_column *column, uint32_t lane, uint32_t row)
{
    if (lane)
        column->bits[(size_t)(row / RECS_BLOCK) * column->readers + lane - 1]
            |= UINT64_C(1) << (row % RECS_BLOCK);
    else
        column->pending[row] = 1;
    *recs_summary(column, row, lane) |= UINT64_C(1) << (row / RECS_BLOCK % 64);
    recs_link_lane(column, lane);
}

static bool recs_take_change(recs_changed_column *column, uint32_t lane, uint32_t row)
{
    if (!lane) {
        const bool pending = column->pending[row];
        column->pending[row] = 0;
        return pending;
    }
    uint64_t *word = &column->bits[(size_t)(row / RECS_BLOCK) * column->readers + lane - 1];
    const uint64_t bit = UINT64_C(1) << (row % RECS_BLOCK);
    const bool set = *word & bit;
    *word &= ~bit;
    return set;
}

// The last row fills the hole of an erased one.
RECS_API void recs_erase_change_row(recs_changed_column *column, uint32_t row, uint32_t last)
{
    if (row >= column->capacity)
        return;
    for (uint32_t lane = 0; lane <= column->readers; ++lane) {
        recs_take_change(column, lane, row);
        if (row != last && last < column->capacity && recs_take_change(column, lane, last))
            recs_set_change(column, lane, row);
    }
}

RECS_API void recs_transfer_change_row(recs_changed_column *target, uint32_t to,
    recs_changed_column *source, uint32_t from, uint32_t last, const char *site)
{
    if (from >= source->capacity)
        return;
    for (uint32_t lane = 0; lane <= source->readers; ++lane) {
        if (!recs_take_change(source, lane, from))
            continue;
        if (to >= target->capacity)
            recs_grow_change_column(target, to, site);
        recs_set_change(target, lane, to);
    }
    recs_erase_change_row(source, from, last);
}

RECS_API void recs_drop_change_column(recs_changed_column *column)
{
    free(column->pending);
    free(column->bits);
    free(column->summary);
    free(column->next);
}
