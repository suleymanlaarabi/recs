// Reports a conflict between loans.
typedef struct recs_loan_frame {
    const struct recs_loan_frame *caller;
    const char *location;
    const void *loan;
} recs_loan_frame;

RECS_API __attribute__((cold, noreturn)) void recs_fail_loan(
    const char *location, const char *notes, const recs_loan_frame *frame)
{
    fprintf(stderr, "error[N105] \342\200\224 access conflicts with an active loan\n"
        "  --> %s\n%s", location, notes);
    for (; frame; frame = frame->caller)
        fprintf(stderr, "  note: effect reaches this call at %s\n", frame->location);
    exit(1);
}
