static inline bool recs_equal_string(recs_string left, recs_string right)
{
    return left.length == right.length
        && (left.data == right.data || memcmp(left.data, right.data, left.length) == 0);
}
