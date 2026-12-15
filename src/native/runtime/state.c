#ifdef RECS_MERGE_STATE_HOOKS
typedef struct {
    uint32_t rank;
    void (*run)(void);
#ifdef RECS_STATE_CASCADE_TRACE
    const char *site;
#endif
} recs_state_hook;

typedef struct {
    const recs_state_hook *next, *end;
#ifdef RECS_ROW_HOOK_FEEDBACK
    const recs_read_log *feedback;
#endif
#ifdef RECS_STATE_CASCADE_TRACE
    size_t cause;
#endif
} recs_hook_route;
#endif

typedef struct {
    uint32_t active, effective, pending_destination;
    bool requested;
#ifdef RECS_ROW_HOOK_FEEDBACK
    size_t pending_index;
#endif
#ifdef RECS_MERGE_STATE_HOOKS
    recs_hook_route (*route)(uint32_t, bool);
#endif
#ifdef RECS_STATE_DERIVATION_ROUTES
    void (*committed)(void);
#endif
#ifdef RECS_STATE_ACTIVATION_ROUTES
    bool touched;
    uint32_t previous;
    void (*changed)(void);
#endif
} recs_machine;

typedef struct {
    recs_machine *machine;
    uint32_t destination;
    const char *site;
#ifdef RECS_ROW_HOOK_FEEDBACK
    recs_read_log feedback;
#endif
#ifdef RECS_STATE_CASCADE_TRACE
    size_t trace;
#endif
} recs_state_request;
