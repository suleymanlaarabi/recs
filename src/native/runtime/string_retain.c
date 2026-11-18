static inline void recs_retain_string(recs_string value)
{
    if (value.refs != NULL)
        ++*value.refs;
}
