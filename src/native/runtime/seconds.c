// Round the exact ratio to nearest, ties to even.
static inline double recs_seconds(uint64_t nanos)
{
    if (nanos == 0)
        return 0.0;

    const uint64_t scale = UINT64_C(1000000000);
    int exponent = 34 - __builtin_clzll(nanos);
    if (exponent >= 0 ? nanos < (scale << exponent) : (nanos << -exponent) < scale)
        --exponent;
    // Cancel 2^9 from 10^9. The remaining divisor is odd, so a tie
    // is impossible. Split the numerator in base 2^32 so GCC can
    // reduce both constant divisions to 64-bit multiply and shift.
    const uint64_t divisor = UINT64_C(1953125);
    __uint128_t numerator = (__uint128_t)nanos << (43 - exponent);
    uint64_t high = (uint64_t)(numerator >> 32);
    uint64_t low = ((high % divisor) << 32) | (uint32_t)numerator;
    uint64_t quotient = ((high / divisor) << 32) | (low / divisor);
    quotient += low % divisor > divisor / 2;
    union { uint64_t bits; double value; } result = {
        ((uint64_t)(exponent + 1022) << 52) + quotient
    };
    return result.value;
}
