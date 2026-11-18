typedef struct {
    const char *data;
    size_t length;
} recs_piece;

static recs_string recs_join(const recs_piece *pieces, size_t count, const char *location)
{
    size_t length = 0;
    for (size_t i = 0; i < count; ++i) {
        if (__builtin_add_overflow(length, pieces[i].length, &length))
            recs_fail("N104", location, "string is too large");
    }
    if (length == 0)
        return (recs_string){"", 0, NULL};

    size_t bytes;
    if (__builtin_add_overflow(length, sizeof(size_t), &bytes))
        recs_fail("N104", location, "string is too large");
    size_t *refs = malloc(bytes);
    if (refs == NULL)
        recs_fail("N104", location, "string allocation failed");
    *refs = 1;
    char *start = (char *)(refs + 1);
    char *end = start;
    for (size_t i = 0; i < count; ++i) {
        memcpy(end, pieces[i].data, pieces[i].length);
        end += pieces[i].length;
    }
    return (recs_string){start, length, refs};
}
