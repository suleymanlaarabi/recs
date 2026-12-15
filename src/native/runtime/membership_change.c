// Describe the proposed effect without changing the table or pair indexes.
typedef struct {
    uint32_t relation;
    uint64_t target;
} recs_membership_pair_entry;

typedef struct {
    uint64_t source, deleted, removed, added;
    uint32_t table, component, relation;
    bool spawn, add_component;
    const recs_membership_pair_entry *pairs;
    size_t pair_count;
} recs_membership_change;

enum {
    RECS_MATCH_BEFORE = 1,
    RECS_MATCH_AFTER = 2,
    RECS_MATCH_DIFFERENT = 4,
};
