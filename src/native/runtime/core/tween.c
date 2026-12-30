// Slot zero is the end of a queue. Only the head of each entity's queue
// participates in the active array or deadline heap.
typedef struct {
    uint64_t entity, start, duration;
    size_t next, tail, position, hash_next;
    uint32_t cycles, curve;
    bool reverse, captured, waiting;
} recs_track;

typedef struct {
    recs_track *tracks;
    unsigned char *values;
    size_t *buckets, *active, *heap;
    size_t capacity, used, free_head, running, sleeping, cursor, current;
    size_t stride;
    void (*release)(void *);
    bool finished;
    double progress;
} recs_channel;

static size_t recs_track_hash(uint64_t id, size_t capacity)
{
    return ((uint32_t)id * UINT32_C(2654435761)) & (capacity - 1);
}

static size_t *recs_track_link(recs_channel *c, uint64_t id)
{
    size_t *link = &c->buckets[recs_track_hash(id, c->capacity)];
    while (*link && c->tracks[*link].entity != id)
        link = &c->tracks[*link].hash_next;
    return link;
}

static void recs_track_grow(recs_channel *c)
{
    size_t capacity = c->capacity ? c->capacity * 2 : 16;
    if (capacity <= c->capacity || capacity > PTRDIFF_MAX / c->stride)
        recs_storage_error("tween");
    c->tracks = RECS_GROW(c->tracks, NULL, 0, capacity, "tween");
    c->values = RECS_GROW(c->values, NULL, 0, capacity * c->stride, "tween");
    c->active = RECS_GROW(c->active, NULL, 0, capacity, "tween");
    c->heap = RECS_GROW(c->heap, NULL, 0, capacity, "tween");
    size_t *buckets = calloc(capacity, sizeof(size_t));
    if (!buckets) recs_storage_error("tween");
    for (size_t i = 0; i < c->capacity; ++i) {
        size_t slot = c->buckets[i];
        while (slot) {
            recs_track *t = &c->tracks[slot];
            size_t next = t->hash_next;
            size_t key = recs_track_hash(t->entity, capacity);
            t->hash_next = buckets[key];
            buckets[key] = slot;
            slot = next;
        }
    }
    free(c->buckets);
    c->buckets = buckets;
    c->capacity = capacity;
}

static void recs_track_move(recs_channel *c, size_t *items, size_t pos, size_t slot)
{
    items[pos] = slot;
    c->tracks[slot].position = pos;
}

static void recs_deadline_insert(recs_channel *c, size_t pos, size_t slot)
{
    uint64_t start = c->tracks[slot].start;
    while (pos && c->tracks[c->heap[(pos - 1) / 2]].start > start) {
        recs_track_move(c, c->heap, pos, c->heap[(pos - 1) / 2]);
        pos = (pos - 1) / 2;
    }
    recs_track_move(c, c->heap, pos, slot);
}

static void recs_track_detach(recs_channel *c, recs_track *t)
{
    size_t pos = t->position;
    if (!t->waiting) {
        if (pos < --c->running)
            recs_track_move(c, c->active, pos, c->active[c->running]);
        return;
    }
    size_t last = c->heap[--c->sleeping];
    if (pos == c->sleeping) return;
    while (2 * pos + 1 < c->sleeping) {
        size_t child = 2 * pos + 1;
        if (child + 1 < c->sleeping &&
            c->tracks[c->heap[child + 1]].start < c->tracks[c->heap[child]].start)
            ++child;
        if (c->tracks[last].start <= c->tracks[c->heap[child]].start) break;
        recs_track_move(c, c->heap, pos, c->heap[child]);
        pos = child;
    }
    recs_deadline_insert(c, pos, last);
}

static void recs_track_attach(recs_channel *c, size_t slot, uint64_t now)
{
    recs_track *t = &c->tracks[slot];
    t->waiting = t->start > now;
    if (t->waiting)
        recs_deadline_insert(c, c->sleeping++, slot);
    else
        recs_track_move(c, c->active, c->running++, slot);
}

static void recs_track_free(recs_channel *c, size_t slot)
{
    if (c->release) c->release(c->values + c->stride * slot);
    c->tracks[slot].next = c->free_head;
    c->free_head = slot;
}

RECS_API void recs_track_cancel(recs_channel *c, uint64_t id)
{
    if (!c->capacity) return;
    size_t *link = recs_track_link(c, id);
    size_t slot = *link;
    if (!slot) return;
    *link = c->tracks[slot].hash_next;
    recs_track_detach(c, &c->tracks[slot]);
    while (slot) {
        size_t next = c->tracks[slot].next;
        recs_track_free(c, slot);
        slot = next;
    }
}

static void *recs_track_start(recs_channel *c, recs_track track, uint64_t now, bool append)
{
    if (track.start > UINT64_MAX - now) recs_fail("N107", "tween", "deadline overflow");
    track.start += now;
    if (!append) recs_track_cancel(c, track.entity);
    if (!c->free_head && c->used + 1 >= c->capacity) recs_track_grow(c);
    size_t slot = c->free_head;
    if (slot) c->free_head = c->tracks[slot].next;
    else slot = ++c->used;
    size_t *link = recs_track_link(c, track.entity);
    track.tail = slot;
    c->tracks[slot] = track;
    if (*link) {
        recs_track *head = &c->tracks[*link];
        c->tracks[head->tail].next = slot;
        head->tail = slot;
    } else {
        *link = slot;
        recs_track_attach(c, slot, now);
    }
    return c->values + c->stride * slot;
}

static double recs_ease(uint32_t curve, double x)
{
    if (x == 0 || x == 1) return x;
    switch (curve) {
    case 1: return x * x;
    case 2: return x * (2 - x);
    case 3: return x < 0.5 ? 2*x*x : 1 - 2*(1-x)*(1-x);
    case 4: return 1 - exp2(-10*x) * cos(20.943951023931955*x);
    case 5:
        if (x < 1 / 2.75) return 7.5625*x*x;
        if (x < 2 / 2.75) { x -= 1.5 / 2.75; return 7.5625*x*x + .75; }
        if (x < 2.5 / 2.75) { x -= 2.25 / 2.75; return 7.5625*x*x + .9375; }
        x -= 2.625 / 2.75;
        return 7.5625*x*x + .984375;
    case 6: return 0;
    default: return recs_cubic(curve, x);
    }
}

RECS_API bool recs_track_next(recs_channel *c, uint64_t now)
{
    if (c->current) {
        recs_track *t = &c->tracks[c->current];
        if (c->finished) {
            size_t *link = recs_track_link(c, t->entity);
            recs_track_detach(c, t);
            if (t->next) {
                recs_track *next = &c->tracks[t->next];
                next->tail = t->tail;
                next->hash_next = t->hash_next;
                *link = t->next;
                recs_track_attach(c, t->next, now);
            } else {
                *link = t->hash_next;
            }
            recs_track_free(c, c->current);
        } else {
            ++c->cursor;
        }
        c->current = 0;
    }
    while (c->sleeping && c->tracks[c->heap[0]].start <= now) {
        size_t slot = c->heap[0];
        recs_track_detach(c, &c->tracks[slot]);
        recs_track_attach(c, slot, now);
    }
    if (c->cursor == c->running) {
        c->cursor = 0;
        return false;
    }
    c->current = c->active[c->cursor];
    recs_track *t = &c->tracks[c->current];
    uint64_t elapsed = now - t->start;
    // The common case needs neither a cycle count nor integer division.
    if (elapsed < t->duration) {
        c->finished = false;
        c->progress = recs_ease(t->curve, (double)elapsed / (double)t->duration);
    } else if (!t->duration || (!t->reverse && t->cycles == 1) ||
               elapsed / t->duration >= (uint64_t)t->cycles * (1 + t->reverse)) {
        c->finished = true;
        c->progress = t->reverse ? 0 : 1;
    } else {
        c->finished = false;
        bool backwards = t->reverse && ((elapsed / t->duration) & 1);
        double x = (double)(elapsed % t->duration) / (double)t->duration;
        c->progress = recs_ease(t->curve, backwards ? 1 - x : x);
    }
    return true;
}

RECS_API void recs_channel_drop(recs_channel *c)
{
    while (c->running) recs_track_cancel(c, c->tracks[c->active[0]].entity);
    while (c->sleeping) recs_track_cancel(c, c->tracks[c->heap[0]].entity);
    free(c->tracks);
    free(c->values);
    free(c->active);
    free(c->heap);
    free(c->buckets);
}

static inline double recs_linear_channel(uint8_t byte)
{
    double x = byte / 255.0;
    return x <= .04045 ? x / 12.92 : pow((x + .055) / 1.055, 2.4);
}

static inline uint8_t recs_tint(double y)
{
    y = y <= .0031308 ? 12.92*y : 1.055*pow(y, 1/2.4) - .055;
    return (uint8_t)fmin(255, fmax(0, y * 255 + .5));
}
