static size_t recs_state_count;
static const char *recs_state_conflict;
#ifdef RECS_STATE_FEEDBACK
static const char *recs_state_feedback;
#endif

#ifdef RECS_STATE_CASCADE_TRACE
typedef struct {
    const char *site, *hook;
    size_t parent;
} recs_transition_note;

static recs_transition_note *recs_transition_notes;
static size_t recs_transition_length, recs_transition_capacity;
static size_t recs_transition_parent = SIZE_MAX;
static const char *recs_transition_hook;

static size_t recs_trace_transition(const char *site)
{
    if (recs_transition_length == recs_transition_capacity) {
        const size_t limit = PTRDIFF_MAX / sizeof(*recs_transition_notes);
        if (recs_transition_length == limit)
            recs_storage_error(site);
        const size_t capacity = recs_capacity(recs_transition_capacity,
            recs_transition_length + 1, limit);
        recs_transition_notes = RECS_GROW(recs_transition_notes, NULL,
            recs_transition_length, capacity, site);
        recs_transition_capacity = capacity;
    }
    const size_t index = recs_transition_length++;
    recs_transition_notes[index] = (recs_transition_note){
        site, recs_transition_hook, recs_transition_parent
    };
    return index;
}
#endif

static __attribute__((cold, noreturn)) void recs_transition_limit(void)
{
    const recs_state_request *first = &recs_state_pending[0];
    fprintf(stderr, "error[R014] \342\200\224 state transition wave limit exceeded\n  --> %s\n",
        first->site);
#ifdef RECS_STATE_CASCADE_TRACE
    for (size_t i = first->trace; i != SIZE_MAX; i = recs_transition_notes[i].parent) {
        const recs_transition_note *note = &recs_transition_notes[i];
        fprintf(stderr, "  transition requested at %s\n", note->site);
        if (note->hook)
            fprintf(stderr, "  via state hook at %s\n", note->hook);
    }
#endif
    exit(1);
}

static inline void recs_request_state(
    recs_machine *machine, uint32_t destination, const char *site)
{
    // Exit hooks observe the old state but request against the next wave's state.
    if (machine->effective == destination)
        return;
    if (!machine->requested) {
        machine->requested = true;
        recs_state_pending[recs_state_count++] = (recs_state_request){
            .machine = machine, .destination = destination, .site = site,
#ifdef RECS_STATE_CASCADE_TRACE
            .trace = recs_trace_transition(site),
#endif
        };
        machine->pending_destination = destination;
    } else if (machine->pending_destination != destination && !recs_state_conflict) {
        recs_state_conflict = site;
    }
}

#if defined(RECS_SINGLE_STATE_HOOKS)
static inline void recs_run_state_hooks(
    const recs_state_request *wave, size_t count, bool entering)
{
    (void)count;
#ifdef RECS_STATE_CASCADE_TRACE
    recs_transition_parent = wave->trace;
#endif
    recs_single_state_hooks(wave->machine->active, entering);
}
#elif defined(RECS_MERGE_STATE_HOOKS)
static inline void recs_run_state_hooks(
    const recs_state_request *wave, size_t count, bool entering)
{
    static recs_hook_route ready[RECS_STATE_MACHINES];
    size_t length = 0;
    for (size_t i = 0; i < count; ++i) {
        const recs_machine *machine = wave[i].machine;
        if (!machine->route)
            continue;
        recs_hook_route route = machine->route(machine->active, entering);
        if (!route.next)
            continue;
#ifdef RECS_STATE_CASCADE_TRACE
        route.cause = wave[i].trace;
#endif
        size_t at = length++;
        while (at) {
            const size_t parent = (at - 1) / 2;
            if (ready[parent].next->rank < route.next->rank)
                break;
            ready[at] = ready[parent];
            at = parent;
        }
        ready[at] = route;
    }
    while (length) {
        recs_hook_route route = ready[0];
#ifdef RECS_STATE_CASCADE_TRACE
        recs_transition_parent = route.cause;
        recs_transition_hook = route.next->site;
#endif
        route.next->run();
        if (++route.next == route.end)
            route = ready[--length];
        if (!length)
            break;
        size_t at = 0;
        while (at < length / 2) {
            size_t child = 2 * at + 1;
            if (child + 1 < length && ready[child + 1].next->rank < ready[child].next->rank)
                ++child;
            if (route.next->rank < ready[child].next->rank)
                break;
            ready[at] = ready[child];
            at = child;
        }
        ready[at] = route;
    }
}
#else
#define recs_run_state_hooks(wave, count, entering) ((void)0)
#endif

static void recs_state_waves(
#ifdef RECS_STATE_ACTIVATION_ROUTES
    bool track_states
#else
    void
#endif
)
{
#ifdef RECS_STATE_ACTIVATION_ROUTES
    recs_machine *touched[RECS_STATE_ACTIVATION_ROUTES];
    size_t touched_count = 0;
#endif
    static recs_state_request wave[RECS_STATE_MACHINES];
    uint32_t waves = 0;
    while (recs_state_count) {
        if (recs_state_conflict)
            recs_fail("R012", recs_state_conflict, "conflicting state transition requests");
        if (waves == RECS_MAX_TRANSITION_WAVES)
            recs_transition_limit();
#ifdef RECS_STATE_FEEDBACK
        if (recs_state_feedback)
            recs_fail("R013", recs_state_feedback, "reaction changed one of its own sources");
#endif
        ++waves;
        const size_t count = recs_state_count;
        for (size_t i = 0; i < count; ++i) {
            wave[i] = recs_state_pending[i];
            recs_machine *machine = wave[i].machine;
            machine->requested = false;
            machine->effective = wave[i].destination;
#ifdef RECS_STATE_ACTIVATION_ROUTES
            if (track_states && machine->changed && !machine->touched) {
                machine->previous = machine->active;
                machine->touched = true;
                touched[touched_count++] = machine;
            }
#endif
        }
        recs_state_count = 0;
        recs_run_state_hooks(wave, count, false);
        for (size_t i = 0; i < count; ++i)
            wave[i].machine->active = wave[i].destination;
#ifdef RECS_STATE_DERIVATION_ROUTES
        for (size_t i = 0; i < count; ++i) {
            const recs_machine *machine = wave[i].machine;
            if (machine->committed)
                machine->committed();
        }
#endif
        recs_run_state_hooks(wave, count, true);
    }
#ifdef RECS_STATE_ACTIVATION_ROUTES
    for (size_t i = 0; i < touched_count; ++i) {
        recs_machine *machine = touched[i];
        machine->touched = false;
        if (machine->active != machine->previous)
            machine->changed();
    }
#ifdef RECS_DEFER_ACTIVATIONS
    recs_flush_activations();
#endif
#endif
#ifdef RECS_STATE_CASCADE_TRACE
    recs_transition_length = 0;
    recs_transition_parent = SIZE_MAX;
    recs_transition_hook = NULL;
#endif
}
