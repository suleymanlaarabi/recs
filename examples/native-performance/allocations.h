#include <stddef.h>

static uint64_t allocation_calls;

void *__real_malloc(size_t);
void *__real_calloc(size_t, size_t);
void *__real_realloc(void *, size_t);

void *__wrap_malloc(size_t size)
{
    ++allocation_calls;
    return __real_malloc(size);
}

void *__wrap_calloc(size_t count, size_t size)
{
    ++allocation_calls;
    return __real_calloc(count, size);
}

void *__wrap_realloc(void *storage, size_t size)
{
    ++allocation_calls;
    return __real_realloc(storage, size);
}
