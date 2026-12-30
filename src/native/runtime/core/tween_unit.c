// Unit of the animated channels.
#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>
#include <math.h>
#define RECS_API __attribute__((visibility("hidden")))
extern void recs_fail(const char *,const char *,const char *) __attribute__((noreturn));
extern void recs_storage_error(const char *) __attribute__((noreturn));
extern void *recs_grow(void *, const void *, size_t, size_t, const char *);
#define RECS_GROW(base,image,n,cap,site) \
    ((cap) <= PTRDIFF_MAX / sizeof(*(base)) \
        ? recs_grow(base,image,(n)*sizeof(*(base)),(cap)*sizeof(*(base)),site) \
        : (recs_storage_error(site),NULL))
extern double recs_cubic(uint32_t, double);
#include "tween.c"

_Static_assert(sizeof(recs_channel) == 128 && offsetof(recs_channel, progress) == 120, "channel ABI");
_Static_assert(sizeof(recs_track) == 72 && offsetof(recs_track, captured) == 65, "track ABI");
RECS_API void *recs_tween_enqueue(recs_channel *c, uint64_t entity, uint64_t duration,
    uint64_t delay, uint32_t curve, uint32_t cycles, bool reverse, bool append, uint64_t now)
{
    recs_track t = {.entity=entity, .start=delay, .duration=duration,
        .curve=curve, .cycles=cycles, .reverse=reverse};
    return recs_track_start(c, t, now, append);
}
RECS_API void *recs_previous(recs_channel *c, uint64_t entity)
{
    size_t i = c->capacity ? *recs_track_link(c,entity) : 0;
    return i ? c->values + i*c->stride : NULL;
}
RECS_API void recs_prepare_quat(double *cache, double dot)
{
    cache[0] = dot < 0 ? -1 : 1;
    cache[1] = fabs(dot) < .99999999 ? acos(fabs(dot)) : 0;
    cache[2] = cache[1] ? 1/sin(cache[1]) : 0;
}
RECS_API void recs_prepare_tint(double *cache, uint8_t from, uint8_t to)
{
    cache[0] = recs_linear_channel(from);
    cache[1] = recs_linear_channel(to) - cache[0];
}
RECS_API uint8_t recs_sample_tint(const double *cache, double x)
{
    return recs_tint(cache[0] + x*cache[1]);
}
RECS_API uint8_t recs_sample_alpha(uint8_t a, uint8_t b, double x)
{
    return (uint8_t)fmin(255, fmax(0, .5 + (1-x)*a + x*b));
}
RECS_API int64_t recs_sample_signed(int64_t a, int64_t b, double x, int64_t min, int64_t max)
{
    long double y = roundl((1.0L-x)*a + (long double)x*b);
    return (int64_t)fminl(max,fmaxl(min,y));
}
RECS_API uint64_t recs_sample_unsigned(uint64_t a, uint64_t b, double x, uint64_t max)
{
    long double y = roundl((1.0L-x)*a + (long double)x*b);
    return (uint64_t)fminl(max,fmaxl(0,y));
}
