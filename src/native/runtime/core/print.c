// Standard output.
RECS_API bool recs_install_print_signals(void)
{
    struct sigaction action = {.sa_handler = SIG_IGN};
    return sigemptyset(&action.sa_mask) == 0 && sigaction(SIGPIPE, &action, NULL) == 0;
}

RECS_API void recs_print(const recs_piece *parts, size_t count, bool newline,
                       const char *site, const char *interpolation)
{
    if (interpolation != NULL) {
        size_t bytes = sizeof(size_t);
        for (size_t i = 0; i < count; ++i) {
            if (__builtin_add_overflow(bytes, parts[i].length, &bytes))
                recs_fail("N104", interpolation, "string is too large");
        }
    }

    flockfile(stdout);
    bool ok = true;
    for (size_t i = 0; i < count && ok; ++i) {
        size_t length = parts[i].length;
        if (length != 0)
            ok = fwrite(parts[i].data, 1, length, stdout) == length;
    }
    if (ok && newline)
        ok = fputc('\n', stdout) != EOF;
    if (ok)
        ok = fflush(stdout) == 0;
    funlockfile(stdout);
    if (!ok)
        recs_fail("N110", site, "cannot write to standard output");
}
