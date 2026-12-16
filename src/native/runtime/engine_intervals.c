// The compiler proves that every intermediate is finite and that division
// intervals exclude zero. Use the same f32 operations for bounds and poses.
static inline eng_interval eng_interval_neg(eng_interval a)
{
    return (eng_interval){-a.hi, -a.lo};
}

static inline eng_interval eng_interval_add(eng_interval a, eng_interval b)
{
    return (eng_interval){a.lo + b.lo, a.hi + b.hi};
}

static inline eng_interval eng_interval_sub(eng_interval a, eng_interval b)
{
    return (eng_interval){a.lo - b.hi, a.hi - b.lo};
}

static inline eng_interval eng_interval_corners(float a, float b, float c, float d)
{
    const float lower_ab = a < b ? a : b, lower_cd = c < d ? c : d;
    const float upper_ab = a > b ? a : b, upper_cd = c > d ? c : d;
    return (eng_interval){lower_ab < lower_cd ? lower_ab : lower_cd,
                          upper_ab > upper_cd ? upper_ab : upper_cd};
}

static inline eng_interval eng_interval_mul(eng_interval a, eng_interval b)
{
    return eng_interval_corners(a.lo * b.lo, a.lo * b.hi, a.hi * b.lo, a.hi * b.hi);
}

static inline eng_interval eng_interval_div(eng_interval a, eng_interval b)
{
    return eng_interval_corners(a.lo / b.lo, a.lo / b.hi, a.hi / b.lo, a.hi / b.hi);
}
