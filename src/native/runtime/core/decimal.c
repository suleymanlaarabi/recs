// 36 limbs cover the binary64 interval (up to 1076 bits) and a factor of ten.
typedef struct {
    uint32_t words[36];
    size_t length;
} recs_big;

static void recs_big_shift(recs_big *out, uint64_t value, unsigned shift)
{
    size_t skip = shift / 32;
    unsigned bits = shift % 32;
    uint32_t low = (uint32_t)value;
    uint64_t high = value >> 32;
    memset(out->words, 0, skip * sizeof(uint32_t));
    out->words[skip] = low << bits;
    high = (high << bits) | ((uint64_t)low << bits >> 32);
    out->length = skip + 1;
    while (high != 0) {
        out->words[out->length++] = (uint32_t)high;
        high >>= 32;
    }
}

static void recs_big_copy(recs_big *out, const recs_big *in)
{
    out->length = in->length;
    memcpy(out->words, in->words, in->length * sizeof(uint32_t));
}

static void recs_big_mul(recs_big *value, uint32_t factor)
{
    uint64_t carry = 0;
    for (size_t i = 0; i < value->length; ++i) {
        uint64_t product = (uint64_t)value->words[i] * factor + carry;
        value->words[i] = (uint32_t)product;
        carry = product >> 32;
    }
    if (carry != 0)
        value->words[value->length++] = (uint32_t)carry;
}

static void recs_big_scale(recs_big *value, int exponent)
{
    static const uint32_t powers[] = {
        1, 10, 100, 1000, 10000, 100000, 1000000, 10000000, 100000000, 1000000000
    };
    while (exponent >= 9) {
        recs_big_mul(value, powers[9]);
        exponent -= 9;
    }
    if (exponent != 0)
        recs_big_mul(value, powers[exponent]);
}

static int recs_big_compare(const recs_big *left, const recs_big *right)
{
    if (left->length != right->length)
        return left->length > right->length ? 1 : -1;
    for (size_t i = left->length; i != 0;) {
        --i;
        if (left->words[i] != right->words[i])
            return left->words[i] > right->words[i] ? 1 : -1;
    }
    return 0;
}

// Caller establishes left >= factor * right.
static void recs_big_subtract(recs_big *left, const recs_big *right, uint32_t factor)
{
    uint64_t borrow = 0;
    size_t i = 0;
    for (; i < right->length; ++i) {
        uint64_t product = (uint64_t)right->words[i] * factor + borrow;
        uint32_t word = (uint32_t)product;
        borrow = (product >> 32) + (left->words[i] < word);
        left->words[i] -= word;
    }
    while (borrow != 0) {
        uint32_t word = (uint32_t)borrow;
        borrow = left->words[i] < word;
        left->words[i++] -= word;
    }
    while (left->length != 0 && left->words[left->length - 1] == 0)
        --left->length;
}

static unsigned recs_big_digit(recs_big *value, const recs_big *scale, uint64_t upper)
{
    size_t n = scale->length;
    if (value->length < n)
        return 0;

    // Dividing the leading limbs by an upper bound gives a lower bound
    // on the digit. The remainder is finished with at most nine subtractions.
    uint64_t leading = value->words[n - 1];
    if (value->length > n)
        leading |= (uint64_t)value->words[n] << 32;
    uint32_t digit = (uint32_t)(leading / upper);
    if (digit != 0)
        recs_big_subtract(value, scale, digit);
    while (recs_big_compare(value, scale) >= 0) {
        recs_big_subtract(value, scale, 1);
        ++digit;
    }
    return digit;
}

typedef struct {
    uint64_t digits;
    int power;
} recs_decimal;

static recs_decimal recs_shortest(uint64_t mantissa, int binary_power, bool asymmetric)
{
    // Scale the value and the distances to its two rounding boundaries
    // to integers with a common denominator. The interval is closed
    // exactly when nearest-even rounding admits endpoints.
    bool closed = mantissa % 2 == 0;
    unsigned shift = binary_power > 2 ? (unsigned)(binary_power - 2) : 0;
    unsigned denominator = binary_power < 2 ? (unsigned)(2 - binary_power) : 0;
    recs_big value, scale, lower, higher, rest;
    recs_big_shift(&value, 4 * mantissa, shift);
    recs_big_shift(&scale, 1, denominator);
    recs_big_shift(&lower, asymmetric ? 1 : 2, shift);
    if (asymmetric)
        recs_big_shift(&higher, 2, shift);

    // Use log10(2) to estimate the decade, then adjust with integer comparisons.
    int log2 = 63 - __builtin_clzll(mantissa) + binary_power;
    int power = (log2 * 78913) / 262144;
    if (power >= 0) {
        recs_big_scale(&scale, power);
    } else {
        recs_big_scale(&value, -power);
        recs_big_scale(&lower, -power);
        if (asymmetric)
            recs_big_scale(&higher, -power);
    }
    while (recs_big_compare(&value, &scale) < 0) {
        --power;
        recs_big_mul(&value, 10);
        recs_big_mul(&lower, 10);
        if (asymmetric)
            recs_big_mul(&higher, 10);
    }
    recs_big_copy(&rest, &scale);
    recs_big_mul(&rest, 10);
    while (recs_big_compare(&value, &rest) >= 0) {
        ++power;
        recs_big_copy(&scale, &rest);
        recs_big_mul(&rest, 10);
    }

    uint64_t leading_bound = (uint64_t)scale.words[scale.length - 1] + (scale.length != 1);
    uint64_t digits = 0;
    for (;;) {
        digits = digits * 10 + recs_big_digit(&value, &scale, leading_bound);
        recs_big_copy(&rest, &scale);
        recs_big_subtract(&rest, &value, 1);
        int low = recs_big_compare(&value, &lower);
        int high = recs_big_compare(&rest, asymmetric ? &higher : &lower);
        bool down = low < 0 || (closed && low == 0);
        bool up = high < 0 || (closed && high == 0);
        if (down || up) {
            // Where both names round-trip, prefer the closest one and round
            // a decimal midpoint upward in magnitude, like Rust Display.
            digits += up && (!down || recs_big_compare(&value, &rest) >= 0);
            while (digits % 10 == 0) {
                digits /= 10;
                ++power;
            }
            return (recs_decimal){digits, power};
        }
        --power;
        recs_big_mul(&value, 10);
        recs_big_mul(&lower, 10);
        if (asymmetric)
            recs_big_mul(&higher, 10);
    }
}
