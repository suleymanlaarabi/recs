// Twenty decimal digits fit any uint64_t.
static size_t recs_digits(char *out, uint64_t value)
{
    char reverse[20];
    size_t length = 0;
    do {
        reverse[length++] = (char)('0' + value % 10);
        value /= 10;
    } while (value != 0);
    for (size_t i = 0; i < length; ++i)
        out[i] = reverse[length - 1 - i];
    return length;
}
