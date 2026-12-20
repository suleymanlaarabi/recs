// The fixed runtime archive. Every program links the same objects. Generated
// code calls these services directly; program-specific storage stays in the
// program object.
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <float.h>
#include <limits.h>
#include <signal.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/select.h>
#include <time.h>

#define RECS_API __attribute__((visibility("hidden")))

#include "base.c"
#include "failure.c"
#include "loan.c"
#include "string_type.c"
#include "text_piece.c"

// Zero for programs without cadences: they reject --report-lag.
RECS_API uint32_t recs_max_catch_up;
#define RECS_MAX_CATCH_UP recs_max_catch_up

#include "host_options.c"
#include "host_clock.c"
#include "print.c"
#include "string_join.c"
#include "digits.c"
#include "integer_text.c"
#include "decimal.c"
#include "float_text.c"
#include "seconds.c"
#include "cadences.c"
#include "relation_error.c"
#include "storage.c"
#include "events.c"
#include "derived_reads.c"
#include "transition_limit.c"

// Layouts the generated code relies on.
_Static_assert(sizeof(recs_options) == 24 && offsetof(recs_options, report_lag) == 17, "options");
_Static_assert(sizeof(recs_timer) == 48 && offsetof(recs_timer, site) == 40, "timer");
_Static_assert(sizeof(recs_deadlines) == 16, "deadlines");
_Static_assert(sizeof(recs_event_queue) == 32, "event queue");
_Static_assert(sizeof(sigset_t) == 128, "signal set");

#include "row_observation_writes.c"
RECS_API void recs_sort_notices(recs_row_notices *log)
{
    if (log->count > 1)
        qsort(log->items, log->count, sizeof(*log->items), recs_compare_row_notices);
}
#include "row_observation_index.c"
RECS_API size_t recs_row_bucket(uint64_t entity, const uint64_t *targets,
                                size_t width, size_t mask)
{
    uint64_t hash = recs_observation_mix(entity);
    for (size_t i = 0; i < width; ++i)
        hash = recs_observation_mix(hash + targets[i]);
    return hash & mask;
}
