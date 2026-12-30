// Stops the program with an error code and a location.
RECS_API __attribute__((cold, noreturn)) void recs_fail(
    const char *code, const char *location, const char *message)
{
    // Several workers can fail at once. Only the first one reports.
    static _Atomic int failed;
    if (atomic_exchange(&failed, 1))
        for (;;) pause();
    fprintf(stderr, "error[%s] \342\200\224 %s\n  --> %s\n", code, message, location);
    exit(1);
}
