// Clock, sleep and signals of the host loop.
RECS_API volatile sig_atomic_t recs_stop;

static void recs_request_stop(int signal_number)
{
    (void)signal_number;
    recs_stop = 1;
}

RECS_API __attribute__((cold, noreturn)) void recs_host_error(const char *message)
{
    recs_fail("R010", "host", message);
}

RECS_API void recs_install_signals(sigset_t *signals)
{
    struct sigaction action = {0};
    action.sa_handler = recs_request_stop;
    if (sigemptyset(signals) || sigaddset(signals, SIGINT) || sigaddset(signals, SIGTERM)
        || sigemptyset(&action.sa_mask) || sigaction(SIGINT, &action, NULL)
        || sigaction(SIGTERM, &action, NULL) || sigprocmask(SIG_UNBLOCK, signals, NULL))
        recs_host_error("cannot install stop handlers");
}

// The length of a frame once `time.scale` is applied. Nothing runs backwards.
RECS_API uint64_t recs_scale_frame(uint64_t delta, float scale)
{
    if (!(scale > 0)) return 0;
    if (scale == 1) return delta;
    double length = (double)delta * (double)scale;
    return length < 9.2e18 ? (uint64_t)(length + 0.5) : UINT64_C(9200000000000000000);
}

RECS_API uint64_t recs_clock_add(uint64_t clock, uint64_t interval)
{
    uint64_t result;
    if (__builtin_add_overflow(clock, interval, &result))
        recs_host_error("host clock overflow");
    return result;
}

#ifdef RECS_TEST_CLOCK
RECS_API uint64_t recs_now(void);
RECS_API uint64_t recs_wait(uint64_t target, const sigset_t *signals);
#else
#ifndef RECS_TEST_BEFORE_SLEEP
#define RECS_TEST_BEFORE_SLEEP() ((void)0)
#endif

// The time that a tool held the program still.
RECS_API uint64_t recs_paused;

RECS_API uint64_t recs_now(void)
{
    struct timespec time;
    uint64_t seconds;
    if (clock_gettime(CLOCK_MONOTONIC, &time) || time.tv_sec < 0
        || __builtin_mul_overflow((uint64_t)time.tv_sec, UINT64_C(1000000000), &seconds))
        recs_host_error("cannot read monotonic clock");
    return recs_clock_add(seconds, (uint64_t)time.tv_nsec) - recs_paused;
}

#ifdef __wasm__
// Suspend the program, so that the page stays responsive.
RECS_API uint64_t recs_wait(uint64_t target, const sigset_t *signals)
{
    (void)signals;
    uint64_t now = recs_now();
    while (!recs_stop && now < target) {
        const uint64_t delay = (target - now + 999999) / 1000000;
        emscripten_sleep(delay < INT_MAX ? (unsigned)delay : INT_MAX);
        now = recs_now();
    }
    return now;
}
#else
RECS_API uint64_t recs_wait(uint64_t target, const sigset_t *signals)
{
    uint64_t now = recs_now();
    if (now >= target || recs_stop) return now;

    sigset_t previous;
    if (sigprocmask(SIG_BLOCK, signals, &previous))
        recs_host_error("cannot block stop signals");
    while (!recs_stop && now < target) {
        const uint64_t delay = target - now;
        const struct timespec timeout = {
            (time_t)(delay / UINT64_C(1000000000)),
            (long)(delay % UINT64_C(1000000000))
        };
        // Atomically unblock signals while entering the wait.
        RECS_TEST_BEFORE_SLEEP();
        if (pselect(0, NULL, NULL, NULL, &timeout, &previous) < 0 && errno != EINTR)
            recs_host_error("cannot wait for the next tick");
        now = recs_now();
    }
    if (sigprocmask(SIG_SETMASK, &previous, NULL))
        recs_host_error("cannot restore signal mask");
    return now;
}
#endif
#endif

#ifndef RECS_TEST_BOUNDARY
#define RECS_TEST_BOUNDARY(kind, simulation, real) ((void)0)
#endif

#ifndef RECS_TEST_TICK_ENTRY
#define RECS_TEST_TICK_ENTRY() ((void)0)
#endif
