#define _POSIX_C_SOURCE 200809L
#include <float.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <time.h>

struct record { uint8_t small; uint64_t wide; uint16_t last; };
_Static_assert(sizeof(struct record) == 24 && _Alignof(struct record) == 8, "record ABI");
_Static_assert(offsetof(struct record, wide) == 8 && offsetof(struct record, last) == 16, "field ABI");
_Static_assert(sizeof(int32_t) == 4 && sizeof(uint64_t) == 8 && DBL_MANT_DIG == 53, "scalar ABI");

int main(void)
{
    volatile int32_t max = INT32_MAX;
    volatile double negative = -0.0;
    int32_t sum;
    struct timespec before, after;
    if (!__builtin_add_overflow(max, 1, &sum) || !signbit(sqrt(negative))
        || !isinf(1.0 / negative) || !isnan(sqrt(-1.0)))
        return 1;
    if (clock_gettime(CLOCK_MONOTONIC, &before) != 0
        || clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &before, NULL) != 0
        || clock_gettime(CLOCK_MONOTONIC, &after) != 0)
        return 2;
    return after.tv_sec < before.tv_sec
        || (after.tv_sec == before.tv_sec && after.tv_nsec < before.tv_nsec);
}
