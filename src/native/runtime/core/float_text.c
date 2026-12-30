// Standalone formatting uses the IEEE bit representation and integer math.
RECS_API recs_piece recs_text_float(char *out, double value, bool narrow)
{
    union { double value; uint64_t bits; } wide = {value};
    unsigned width = narrow ? 23 : 52;
    unsigned bias = narrow ? 127 : 1023;
    uint64_t bits = wide.bits;
    if (narrow) {
        union { float value; uint32_t bits; } small = {(float)value};
        bits = small.bits;
    }
    uint64_t hidden = UINT64_C(1) << width;
    uint64_t mantissa = bits & (hidden - 1);
    unsigned exponent = (unsigned)(bits >> width) & (2 * bias + 1);
    bool negative = (bits >> (narrow ? 31 : 63)) != 0;
    if (exponent == 2 * bias + 1) {
        if (mantissa != 0)
            return (recs_piece){"NaN", 3};
        return negative ? (recs_piece){"-inf", 4} : (recs_piece){"inf", 3};
    }
    if (exponent == 0 && mantissa == 0)
        return negative ? (recs_piece){"-0", 2} : (recs_piece){"0", 1};

    char *cursor = out;
    if (negative)
        *cursor++ = '-';
    bool asymmetric = exponent > 1 && mantissa == 0;
    if (exponent != 0)
        mantissa |= hidden;
    int power = (exponent == 0 ? 1 : (int)exponent) - (int)bias - (int)width;
    recs_decimal decimal = recs_shortest(mantissa, power, asymmetric);
    char digits[20];
    size_t length = recs_digits(digits, decimal.digits);
    int point = (int)length + decimal.power;
    if (point <= 0) {
        *cursor++ = '0';
        *cursor++ = '.';
        memset(cursor, '0', (size_t)-point);
        cursor += -point;
        memcpy(cursor, digits, length);
        cursor += length;
    } else if ((size_t)point >= length) {
        memcpy(cursor, digits, length);
        cursor += length;
        memset(cursor, '0', (size_t)point - length);
        cursor += (size_t)point - length;
    } else {
        memcpy(cursor, digits, (size_t)point);
        cursor += point;
        *cursor++ = '.';
        memcpy(cursor, digits + point, length - (size_t)point);
        cursor += length - (size_t)point;
    }
    return (recs_piece){out, (size_t)(cursor - out)};
}
