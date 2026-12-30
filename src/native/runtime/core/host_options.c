// Command-line options of a program.
typedef struct {
    uint64_t ticks;
    uint64_t period;
    bool finite;
    bool report_lag;
    const char *screenshot, *input;
} recs_options;

static bool recs_digit(char ch)
{
    return ch >= '0' && ch <= '9';
}

static bool recs_u64(const char *text, uint64_t *value)
{
    if (!recs_digit(*text)) return false;
    uint64_t number = 0;
    do {
        if (__builtin_mul_overflow(number, UINT64_C(10), &number)
            || __builtin_add_overflow(number, (uint64_t)(*text - '0'), &number))
            return false;
    } while (recs_digit(*++text));
    *value = number;
    return *text == '\0';
}

static bool recs_period(const char *text, uint64_t *result)
{
    const char *p = text;
    if (!recs_digit(*p)) return false;
    bool point = false;
    // Defer trailing zeroes so even a long exact decimal can be reduced.
    uint64_t mantissa = 0;
    int64_t fraction = 0, zeroes = 0;
    for (;;) {
        if (!point && *p == '.' && recs_digit(p[1])) {
            point = true;
            ++p;
        }
        if (!recs_digit(*p)) break;
        const uint64_t digit = (uint64_t)(*p++ - '0');
        fraction += point;
        if (digit == 0) {
            zeroes += mantissa != 0;
            continue;
        }
        if (zeroes > 19) return false;
        while (zeroes > 0) {
            if (__builtin_mul_overflow(mantissa, UINT64_C(10), &mantissa)) return false;
            --zeroes;
        }
        if (__builtin_mul_overflow(mantissa, UINT64_C(10), &mantissa)
            || __builtin_add_overflow(mantissa, digit, &mantissa))
            return false;
    }

    int64_t exponent = 0;
    if (*p == 'e' || *p == 'E') {
        ++p;
        const bool negative = *p == '-';
        if (*p == '+' || *p == '-') ++p;
        if (!recs_digit(*p)) return false;
        do {
            if (exponent > INT64_MAX / 10 - 1) return false;
            exponent = exponent * 10 + (*p++ - '0');
        } while (recs_digit(*p));
        if (negative) exponent = -exponent;
    }

    int64_t unit;
    if (strcmp(p, "ns") == 0) unit = 0;
    else if (strcmp(p, "us") == 0) unit = 3;
    else if (strcmp(p, "ms") == 0) unit = 6;
    else if (strcmp(p, "s") == 0) unit = 9;
    else return false;

    int64_t scale;
    if (mantissa == 0
        || __builtin_add_overflow(exponent, unit + zeroes - fraction, &scale)
        || scale < 0 || scale > 19)
        return false;
    while (scale-- > 0) {
        if (__builtin_mul_overflow(mantissa, UINT64_C(10), &mantissa)) return false;
    }
    *result = mantissa;
    return true;
}

RECS_API bool recs_parse_options(int argc, char **argv, recs_options *options)
{
    bool period_given = false;
    for (int i = 1; i < argc && i < INT_MAX - 1;) {
        // Only programs with cadences accept the lag report.
        if (RECS_MAX_CATCH_UP && !options->report_lag && strcmp(argv[i], "--report-lag") == 0) {
            options->report_lag = true;
            ++i;
            continue;
        }
        if (i + 1 == argc) return false;
        if (!options->finite && strcmp(argv[i], "--ticks") == 0) {
            if (!recs_u64(argv[i + 1], &options->ticks)) return false;
            options->finite = true;
        } else if (!period_given && strcmp(argv[i], "--tick-period") == 0) {
            if (!recs_period(argv[i + 1], &options->period)) return false;
            period_given = true;
        } else if (recs_graphics && !options->screenshot && strcmp(argv[i], "--screenshot") == 0) {
            options->screenshot = argv[i + 1];
        } else if (recs_graphics && !options->input && strcmp(argv[i], "--input") == 0) {
            options->input = argv[i + 1];
        } else {
            return false;
        }
        i += 2;
    }
    // Both need the virtual clock: ticks name the frames.
    return options->finite || (!options->screenshot && !options->input);
}

// The scenario that `recs play` runs in a program that holds several.
RECS_API uint32_t recs_chosen(uint32_t otherwise)
{
    const char *text = getenv("RECS_CHOSEN");
    return text ? (uint32_t)strtoul(text, NULL, 10) : otherwise;
}
