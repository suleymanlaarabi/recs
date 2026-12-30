// Growing queues of events.
typedef struct {
    void **items;
    size_t head, count, capacity;
} recs_event_queue;

RECS_API __attribute__((cold, noinline)) void recs_grow_event_queue(
    recs_event_queue *queue, const char *site)
{
    const size_t capacity = queue->capacity ? queue->capacity * 2 : 8;
    if (capacity > PTRDIFF_MAX / sizeof(*queue->items))
        recs_storage_error(site);
    void **items = malloc(capacity * sizeof(*items));
    if (!items)
        recs_storage_error(site);
    const size_t tail = queue->capacity - queue->head;
    if (tail)
        memcpy(items, queue->items + queue->head, tail * sizeof(*items));
    if (queue->head)
        memcpy(items + tail, queue->items, queue->head * sizeof(*items));
    free(queue->items);
    queue->items = items;
    queue->head = 0;
    queue->capacity = capacity;
}

RECS_API void recs_queue_event(
    recs_event_queue *queue, void *batch, const char *site)
{
    if (queue->count == queue->capacity)
        recs_grow_event_queue(queue, site);
    const size_t tail = (queue->head + queue->count) & (queue->capacity - 1);
    queue->items[tail] = batch;
    ++queue->count;
}

RECS_API void *recs_take_event(recs_event_queue *queue)
{
    void *batch = queue->items[queue->head];
    queue->head = (queue->head + 1) & (queue->capacity - 1);
    --queue->count;
    return batch;
}
