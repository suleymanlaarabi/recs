// The string value.
typedef struct {
    const char *data;
    size_t length;
    size_t *refs;
} recs_string;

_Static_assert(sizeof(recs_string) == 24 && _Alignof(recs_string) == 8, "string layout");
_Static_assert(offsetof(recs_string, data) == 0 && offsetof(recs_string, length) == 8
    && offsetof(recs_string, refs) == 16, "string fields");
