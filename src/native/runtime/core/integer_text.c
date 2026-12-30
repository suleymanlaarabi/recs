// Text of integers and durations.
RECS_API recs_piece recs_text_unsigned(char *out, uint64_t value)
{
    return (recs_piece){out, recs_digits(out, value)};
}

RECS_API recs_piece recs_text_signed(char *out, int64_t value)
{
    if (value >= 0)
        return recs_text_unsigned(out, (uint64_t)value);
    *out = '-';
    return (recs_piece){out, 1 + recs_digits(out + 1, -(uint64_t)value)};
}

RECS_API recs_piece recs_text_duration(char *out, uint64_t value)
{
    size_t length = recs_digits(out, value);
    out[length++] = 'n';
    out[length++] = 's';
    return (recs_piece){out, length};
}
