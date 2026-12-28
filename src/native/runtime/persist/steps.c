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
static atomic_uchar *touched;
static Step *steps;
static unsigned step_count, step_capacity, step_at; // those from `step_at` can be redone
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
static Bytes packed(Field *f)
{
    Bytes b = view(f);
    if (*f->type != '{' && *f->type != '[')
        return copy_bytes(b);
    Bytes out = {alloc(b.size), b.size};
    for (size_t at = 0; at < b.size; at += f->stride)
        transfer(f->type, (uint8_t *)b.data + at, (uint8_t *)out.data + at);
    return out;
}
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
        atomic_store_explicit(touched + i, 0, memory_order_relaxed);
    }
}
static void touch_step(unsigned index)
{
    if (stepping && !atomic_load_explicit(touched + index, memory_order_relaxed))
        atomic_store_explicit(touched + index, 1, memory_order_relaxed);
}
static void end_step(void)
{
    Step step = {0};
    for (unsigned i = 0; i < count; i++) {
        if (fields[i].scope != SAVE || !atomic_load_explicit(touched + i, memory_order_relaxed))
            continue;
        atomic_store_explicit(touched + i, 0, memory_order_relaxed);
        Bytes now = packed(fields + i), was = known[i];
        const uint8_t *a = was.data, *b = now.data;
        size_t least = was.size < now.size ? was.size : now.size, head = 0, tail = 0;
        while (head < least && a[head] == b[head])
            head++;
        while (tail < least - head && a[was.size - 1 - tail] == b[now.size - 1 - tail])
            tail++;
        Change c = {i, head, was.size - head - tail, now.size - head - tail, NULL};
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
        free(was.data);
        known[i] = now;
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
        atomic_store_explicit(touched + c->field, 0, memory_order_relaxed);
    }
    return true;
}
void recs_persist_steps(void)
{
    stepping = true;
    known = alloc(count * sizeof(Bytes));
    touched = alloc(count * sizeof(atomic_uchar));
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
