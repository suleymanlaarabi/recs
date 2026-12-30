// Timers of phases and cadences, in a queue by deadline.
typedef struct {
    uint64_t deadline, period, tick;
    uint32_t steps, rank;
    size_t index;
    const char *site;
} recs_timer;

typedef struct {
    recs_timer **heap;
    size_t count;
} recs_deadlines;

RECS_API bool recs_due_before(const recs_timer *left, const recs_timer *right)
{
    return left->deadline < right->deadline
        || (left->deadline == right->deadline && left->rank < right->rank);
}

RECS_API void recs_deadline_move(recs_deadlines *queue, size_t at, recs_timer *timer)
{
    queue->heap[at] = timer;
    timer->index = at;
}

RECS_API void recs_deadline_up(recs_deadlines *queue, size_t at, recs_timer *timer)
{
    while (at > 1 && recs_due_before(timer, queue->heap[at / 2])) {
        recs_deadline_move(queue, at, queue->heap[at / 2]);
        at /= 2;
    }
    recs_deadline_move(queue, at, timer);
}

RECS_API void recs_deadline_down(recs_deadlines *queue, size_t at, recs_timer *timer)
{
    while (at <= queue->count / 2) {
        size_t child = at * 2;
        if (child < queue->count && recs_due_before(queue->heap[child + 1], queue->heap[child]))
            ++child;
        if (!recs_due_before(queue->heap[child], timer))
            break;
        recs_deadline_move(queue, at, queue->heap[child]);
        at = child;
    }
    recs_deadline_move(queue, at, timer);
}

RECS_API uint64_t recs_next_deadline(const recs_timer *timer, uint64_t origin)
{
    uint64_t next;
    if (__builtin_add_overflow(origin, timer->period, &next))
        recs_fail("R011", timer->site, "cadence deadline overflow");
    return next;
}

RECS_API void recs_enable_timer(recs_deadlines *queue, recs_timer *timer, uint64_t now)
{
    timer->deadline = recs_next_deadline(timer, now);
    recs_deadline_up(queue, ++queue->count, timer);
}

RECS_API void recs_disable_timer(recs_deadlines *queue, recs_timer *timer)
{
    const size_t index = timer->index;
    recs_timer *last = queue->heap[queue->count--];
    timer->index = 0;
    if (index > queue->count)
        return;
    if (index > 1 && recs_due_before(last, queue->heap[index / 2]))
        recs_deadline_up(queue, index, last);
    else
        recs_deadline_down(queue, index, last);
}

RECS_API bool recs_catch_up(recs_timer *timer, uint64_t now, bool report_lag)
{
    if (timer->tick != now) {
        timer->tick = now;
        timer->steps = 0;
    }
    if (timer->steps == RECS_MAX_CATCH_UP) {
        if (report_lag)
            fprintf(stderr, "warning[R016] \342\200\224 cadence catch-up limit reached\n  --> %s\n", timer->site);
        return false;
    }
    ++timer->steps;
    return true;
}
