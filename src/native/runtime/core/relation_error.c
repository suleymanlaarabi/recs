// Reports an invalid relation.
RECS_API __attribute__((cold, noreturn)) void recs_relation_error(
    const char *code, const char *site, const char *message, const char *declaration)
{
    fprintf(stderr, "error[%s] \342\200\224 %s\n  --> %s\n"
        "  note: relation declared here at %s\n", code, message, site, declaration);
    exit(1);
}
