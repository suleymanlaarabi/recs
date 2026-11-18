static inline void recs_drop_string(recs_string value)
{
    if (value.refs != NULL && --*value.refs == 0)
        free(value.refs);
}
