// Above the precision of the mantissa every finite value is integral.
// Mask those inputs, zeros and non-finite inputs before converting, and
// select their original bits afterwards.
#include <emmintrin.h>

static inline float recs_floor_f32(float value)
{
    const __m128 x = _mm_set_ss(value);
    const __m128 zero = _mm_setzero_ps();
    const __m128 magnitude = _mm_andnot_ps(_mm_set_ss(-0.0f), x);
    const __m128 round = _mm_andnot_ps(_mm_cmpeq_ss(x, zero),
        _mm_cmplt_ss(magnitude, _mm_set_ss(0x1p23f)));
    const __m128 truncated = _mm_cvtsi32_ss(zero,
        _mm_cvttss_si32(_mm_and_ps(x, round)));
    const __m128 correction = _mm_and_ps(_mm_cmplt_ss(x, truncated), _mm_set_ss(1.0f));
    const __m128 rounded = _mm_sub_ss(truncated, correction);
    return _mm_cvtss_f32(_mm_or_ps(_mm_and_ps(round, rounded), _mm_andnot_ps(round, x)));
}

static inline double recs_floor_f64(double value)
{
    const __m128d x = _mm_set_sd(value);
    const __m128d zero = _mm_setzero_pd();
    const __m128d magnitude = _mm_andnot_pd(_mm_set_sd(-0.0), x);
    const __m128d round = _mm_andnot_pd(_mm_cmpeq_sd(x, zero),
        _mm_cmplt_sd(magnitude, _mm_set_sd(0x1p52)));
    const __m128d truncated = _mm_cvtsi64_sd(zero,
        _mm_cvttsd_si64(_mm_and_pd(x, round)));
    const __m128d correction = _mm_and_pd(_mm_cmplt_sd(x, truncated), _mm_set_sd(1.0));
    const __m128d rounded = _mm_sub_sd(truncated, correction);
    return _mm_cvtsd_f64(_mm_or_pd(_mm_and_pd(round, rounded), _mm_andnot_pd(round, x)));
}
