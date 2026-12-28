// Steps back and forth in the edits of the active slot. A step holds, for each
// field that changed, the bytes that differ before and after it.
typedef struct {
    unsigned field;
    size_t at, before, after; // where, then the sizes of both contents
    uint8_t *bytes;           // the old ones, then the new ones
} Change;
typedef struct {
    Change *changes;
    unsigned count;
    size_t size;
} Step;
static bool stepping;
static Bytes *known; // each field as the last step left it
// The bytes that writes touched since then. A write that moves the elements of
// a buffer touches them all.
typedef struct {
    _Atomic size_t from, to;
} Touched;
static Touched *touched;
static Step *steps;
static unsigned step_count, step_capacity,
    step_at; // those from `step_at` can be redone
static size_t step_size;

static void drop_step(Step *s)
{
    for (unsigned i = 0; i < s->count; i++)
        free(s->changes[i].bytes);
    free(s->changes);
    step_size -= s->size;
}
static void drop_steps(unsigned from)
{
    while (step_count > from)
        drop_step(steps + --step_count);
    if (step_at > step_count)
        step_at = step_count;
}
static void untouch(unsigned index)
{
    atomic_store_explicit(&touched[index].from, SIZE_MAX, memory_order_relaxed);
    atomic_store_explicit(&touched[index].to, 0, memory_order_relaxed);
}
static Bytes pack(Field *f, Bytes b)
{
    if (*f->type != '{' && *f->type != '[')
        return copy_bytes(b);
    Bytes out = {alloc(b.size), b.size};
    for (size_t at = 0; at < b.size; at += f->stride)
        transfer(f->type, (uint8_t *)b.data + at, (uint8_t *)out.data + at);
    return out;
}
static Bytes packed(Field *f) { return pack(f, view(f)); }
// The active slot is another one: nothing leads back to the one before.
static void forget_steps(void)
{
    if (!stepping)
        return;
    drop_steps(0);
    for (unsigned i = 0; i < count; i++) {
        if (fields[i].scope != SAVE)
            continue;
        free(known[i].data);
        known[i] = packed(fields + i);
        untouch(i);
    }
}
static void touch_step(unsigned index, size_t from, size_t length)
{
    if (!stepping)
        return;
    Touched *t = touched + index;
    const size_t to = length && length < SIZE_MAX - from ? from + length : SIZE_MAX;
    if (to == SIZE_MAX)
        from = 0;
    size_t old = atomic_load_explicit(&t->from, memory_order_relaxed);
    while (from < old && !atomic_compare_exchange_weak_explicit(
                             &t->from, &old, from, memory_order_relaxed, memory_order_relaxed)) {
    }
    old = atomic_load_explicit(&t->to, memory_order_relaxed);
    while (to > old && !atomic_compare_exchange_weak_explicit(
                           &t->to, &old, to, memory_order_relaxed, memory_order_relaxed)) {
    }
}
static void end_step(void)
{
    Step step = {0};
    for (unsigned i = 0; i < count; i++) {
        Field *f = fields + i;
        size_t from = atomic_load_explicit(&touched[i].from, memory_order_relaxed);
        size_t to = atomic_load_explicit(&touched[i].to, memory_order_relaxed);
        if (f->scope != SAVE || !to)
            continue;
        untouch(i);
        // Whole elements, as many as before the writes: the others are the same.
        Bytes now = view(f), was = known[i];
        const bool part = f->buffer && to != SIZE_MAX && now.size == was.size && from < now.size;
        if (part) {
            from -= from % f->stride;
            to = to > now.size ? now.size : to + (f->stride - to % f->stride) % f->stride;
            now = (Bytes){(uint8_t *)now.data + from, to - from};
            was = (Bytes){(uint8_t *)was.data + from, to - from};
        } else
            from = 0;
        now = pack(f, now);
        const uint8_t *a = was.data, *b = now.data;
        size_t least = was.size < now.size ? was.size : now.size, head = 0, tail = 0;
        while (head < least && a[head] == b[head])
            head++;
        while (tail < least - head && a[was.size - 1 - tail] == b[now.size - 1 - tail])
            tail++;
        Change c = {i, from + head, was.size - head - tail, now.size - head - tail, NULL};
        if (!c.before && !c.after) {
            free(now.data);
            continue;
        }
        c.bytes = alloc(c.before + c.after);
        memcpy(c.bytes, a + head, c.before);
        memcpy(c.bytes + c.before, b + head, c.after);
        Change *changes = realloc(step.changes, (step.count + 1) * sizeof(Change));
        if (!changes)
            abort();
        step.changes = changes;
        step.changes[step.count++] = c;
        step.size += sizeof(Change) + c.before + c.after;
        if (part) {
            memcpy(was.data, now.data, now.size);
            free(now.data);
        } else {
            free(was.data);
            known[i] = now;
        }
    }
    if (!step.count)
        return;
    drop_steps(step_at);
    if (step_count == step_capacity) {
        step_capacity = step_capacity ? step_capacity * 2 : 32;
        steps = realloc(steps, step_capacity * sizeof(Step));
        if (!steps)
            abort();
    }
    steps[step_count++] = step;
    step_at = step_count;
    step_size += step.size;
    unsigned old = 0;
    while (step_size > LIMIT && old + 1 < step_count)
        drop_step(steps + old++);
    memmove(steps, steps + old, (step_count - old) * sizeof(Step));
    step_count -= old;
    step_at -= old;
}
static bool take_step(bool back)
{
    if (back ? !step_at : step_at == step_count)
        return false;
    Step *step = steps + (back ? --step_at : step_at++);
    for (unsigned i = 0; i < step->count; i++) {
        const Change *c = step->changes + i;
        const size_t from = back ? c->after : c->before, to = back ? c->before : c->after;
        const uint8_t *was = known[c->field].data;
        const size_t size = known[c->field].size, rest = size - c->at - from;
        Bytes out = {alloc(size - from + to), size - from + to};
        memcpy(out.data, was, c->at);
        memcpy((uint8_t *)out.data + c->at, c->bytes + (back ? 0 : c->before), to);
        memcpy((uint8_t *)out.data + c->at + to, was + c->at + from, rest);
        // A snapshot in progress keeps what this replaces.
        recs_persist_mark(c->field, NULL, SIZE_MAX);
        install(fields + c->field, out);
        free(known[c->field].data);
        known[c->field] = out;
        untouch(c->field);
    }
    return true;
}
void recs_persist_steps(void)
{
    stepping = true;
    known = alloc(count * sizeof(Bytes));
    touched = alloc(count * sizeof(Touched));
}
// Returns whether fields changed.
static bool change_step(unsigned op)
{
    if (!stepping)
        return false;
    if (op == 4) {
        forget_steps();
        return false;
    }
    // What changed since the last step is one too.
    end_step();
    return op != 1 && take_step(op == 2);
}
static void close_steps(void)
{
    if (!stepping)
        return;
    drop_steps(0);
    for (unsigned i = 0; i < count; i++)
        free(known[i].data);
    free(known);
    free(touched);
    free(steps);
}
