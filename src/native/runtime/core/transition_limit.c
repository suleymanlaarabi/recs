// The report of a cascade that exceeds the transition wave limit. The notes
// trace the first pending request back through the hooks that caused it.
typedef struct {
    const char *site, *hook;
    size_t parent;
} recs_transition_note;

RECS_API __attribute__((cold, noreturn)) void recs_transition_limit(
    const char *site, const recs_transition_note *notes, size_t first)
{
    fprintf(stderr, "error[R014] \342\200\224 state transition wave limit exceeded\n  --> %s\n", site);
    for (size_t i = first; i != SIZE_MAX; i = notes[i].parent) {
        const recs_transition_note *note = &notes[i];
        fprintf(stderr, "  transition requested at %s\n", note->site);
        if (note->hook)
            fprintf(stderr, "  via state hook at %s\n", note->hook);
    }
    exit(1);
}
