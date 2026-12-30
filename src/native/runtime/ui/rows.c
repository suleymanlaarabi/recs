// Two AVL indexes share a dense pool. Slot zero is the empty subtree.
// Index 0 maps generation-aware keys to entries. Index 1 orders them for
// presentation and stores subtree sizes for rank and range selection.
typedef struct {
    uint64_t source, target;
} ui_row_key;
typedef struct {
    uint32_t child[2], size, height;
} ui_branch;
typedef struct {
    ui_branch tree[2];
    ui_row_key key;
    uint64_t row;
    double number;
    size_t length;
    char *long_text, text[24];
} ui_entry;
typedef struct {
    ui_row_key key;
    uint64_t row;
    size_t rank;
} ui_realized;
typedef struct {
    ui_entry *entries;
    uint32_t root[2], free, last;
    size_t capacity, count;
    char *filter;
    size_t filter_size;
    ui_realized *live;
    size_t used, allocated, read, first, end, next;
    uint64_t *dirty;
    size_t pending, dirty_capacity;
    uint64_t parent, revision;
    double height, intra;
    size_t anchor;
    ui_row_key anchor_key, successor;
    unsigned overscan, preceding;
    bool descending, rebuild, prepare, anchored, has_successor, changed, pinned;
} ui_collection;
static ui_collection *ui_groups, *ui_group;
static size_t ui_group_count, ui_group_capacity;
static uint64_t ui_membership_revision = 1;

static void ui_rows_clear(ui_collection *g)
{
    for (size_t i = 1; i <= g->last; ++i)
        free(g->entries[i].long_text);
    g->count = g->last = g->root[0] = g->root[1] = g->free = 0;
}
static void ui_rows_shutdown(void)
{
    for (size_t i = 0; i < ui_group_count; ++i) {
        ui_collection *g = ui_groups + i;
        ui_rows_clear(g);
        free(g->entries);
        free(g->dirty);
        free(g->filter);
        free(g->live);
    }
    free(ui_groups);
}
static int ui_handle_cmp(uint64_t a, uint64_t b)
{
    if ((uint32_t)a != (uint32_t)b)
        return (uint32_t)a < (uint32_t)b ? -1 : 1;
    return (a > b) - (a < b);
}
static int ui_key_cmp(ui_row_key a, ui_row_key b)
{
    int order = ui_handle_cmp(a.source, b.source);
    return order ? order : ui_handle_cmp(a.target, b.target);
}
static int ui_order_cmp(ui_entry *a, ui_entry *b, unsigned tree)
{
    if (tree) {
        int order = (a->number > b->number) - (a->number < b->number);
        if (!order)
            order = memcmp(a->long_text ? a->long_text : a->text, b->long_text ? b->long_text : b->text,
                           a->length < b->length ? a->length : b->length);
        if (!order)
            order = (a->length > b->length) - (a->length < b->length);
        if (order)
            return (order < 0) != ui_group->descending ? -1 : 1;
    }
    return ui_key_cmp(a->key, b->key);
}
static ui_branch *ui_branch_at(unsigned tree, uint32_t id) { return &ui_group->entries[id].tree[tree]; }
static void ui_recount(unsigned tree, uint32_t id)
{
    ui_branch *n = ui_branch_at(tree, id);
    ui_branch *l = ui_branch_at(tree, n->child[0]), *r = ui_branch_at(tree, n->child[1]);
    n->size = l->size + r->size + 1;
    n->height = (l->height > r->height ? l->height : r->height) + 1;
}
static uint32_t ui_rotate(unsigned tree, uint32_t id, unsigned side)
{
    ui_branch *n = ui_branch_at(tree, id);
    uint32_t next = n->child[side];
    ui_branch *p = ui_branch_at(tree, next);
    n->child[side] = p->child[!side];
    p->child[!side] = id;
    ui_recount(tree, id);
    ui_recount(tree, next);
    return next;
}
static uint32_t ui_balance(unsigned tree, uint32_t id)
{
    ui_recount(tree, id);
    ui_branch *n = ui_branch_at(tree, id);
    for (unsigned side = 0; side < 2; side++) {
        ui_branch *p = ui_branch_at(tree, n->child[side]);
        if (p->height <= ui_branch_at(tree, n->child[!side])->height + 1)
            continue;
        if (ui_branch_at(tree, p->child[side])->height < ui_branch_at(tree, p->child[!side])->height)
            n->child[side] = ui_rotate(tree, n->child[side], !side);
        return ui_rotate(tree, id, side);
    }
    return id;
}
static uint32_t ui_modify(unsigned tree, uint32_t root, uint32_t id, bool add)
{
    if (!root)
        return add ? id : 0;
    ui_entry *pool = ui_group->entries;
    ui_branch *n = ui_branch_at(tree, root);
    int order = ui_order_cmp(pool + id, pool + root, tree);
    if (!order) {
        if (add)
            eng_error("duplicate live UI query key");
        if (!n->child[0] || !n->child[1])
            return n->child[0] | n->child[1];
        uint32_t successor = n->child[1];
        while (ui_branch_at(tree, successor)->child[0])
            successor = ui_branch_at(tree, successor)->child[0];
        n->child[1] = ui_modify(tree, n->child[1], successor, false);
        *ui_branch_at(tree, successor) = *n;
        root = successor;
    } else {
        unsigned side = order > 0;
        n->child[side] = ui_modify(tree, n->child[side], id, add);
    }
    return ui_balance(tree, root);
}
static uint32_t ui_find_key(ui_collection *g, ui_row_key key)
{
    uint32_t id = g->root[0];
    while (id) {
        int cmp = ui_key_cmp(key, g->entries[id].key);
        if (!cmp)
            break;
        id = g->entries[id].tree[0].child[cmp > 0];
    }
    return id;
}
static ui_entry *ui_select_rank(ui_collection *g, size_t rank)
{
    uint32_t id = g->root[1];
    while (id) {
        ui_branch *n = &g->entries[id].tree[1];
        size_t left = g->entries[n->child[0]].tree[1].size;
        if (rank == left)
            return g->entries + id;
        id = n->child[rank > left];
        if (rank > left)
            rank -= left + 1;
    }
    eng_error("invalid virtual row rank");
    return NULL;
}
static size_t ui_rank(ui_collection *g, uint32_t index)
{
    size_t rank = 0;
    for (uint32_t id = g->root[1]; id;) {
        ui_branch *n = ui_branch_at(1, id);
        int order = ui_order_cmp(g->entries + index, g->entries + id, 1);
        if (order >= 0)
            rank += ui_branch_at(1, n->child[0])->size;
        if (!order)
            break;
        rank += order > 0;
        id = n->child[order > 0];
    }
    return rank;
}
static void ui_rows_viewport(ui_node *n)
{
    for (unsigned i = 0; i < n->count; i++) {
        ui_node *row = ui_child(n, i);
        float y = n->box.cy + (row->rank * n->row_height - n->offset[1]);
        if (row->box.y != y) {
            row->box.y = y;
            ui_queue_result(row);
        }
    }
}
static void ui_rows_index(void)
{
    for (size_t k = 0; k < ui_group_count; k++) {
        ui_collection *g = ui_groups + k;
        ui_node *parent = ui_lookup(g->parent);
        if (!parent || !g->revision)
            continue;
        if (parent->row_height != g->height || parent->logical_count != g->count)
            parent->changed = true;
        parent->row_height = g->height;
        parent->logical_count = g->count;
        for (size_t i = 0; i < g->used; i++) {
            ui_realized live = g->live[i];
            ui_node *n = ui_lookup(live.row);
            if (!n)
                continue;
            if (n->rank != live.rank)
                ui_topology_changed = parent->changed = n->relinked = true;
            n->group = k + 1;
            n->rank = live.rank;
            n->order = live.rank;
        }
    }
}
// Merge each query range at its declaration position. Static children keep
// their relative order even when a group before them shrinks to zero.
static void ui_rows_order(void)
{
    for (size_t k = 0; k < ui_group_count; ++k) {
        ui_collection *g = ui_groups + k;
        ui_node *p = ui_lookup(g->parent);
        if (!p || g->height || !g->used)
            continue;
        size_t at = g->preceding;
        for (size_t j = 0; j < k; ++j)
            if (ui_groups[j].parent == p->id)
                at += ui_groups[j].used;
        uint32_t *children = ui_children + p->first;
        for (size_t i = 0; i < p->count; i++)
            if (ui_nodes[children[i]].group == k + 1)
                children[i] = UINT32_MAX;
        size_t out = 0;
        for (size_t i = 0; i < p->count; i++)
            if (children[i] != UINT32_MAX)
                children[out++] = children[i];
        if (at > out)
            at = out;
        size_t rows = p->count - out;
        memmove(children + at + rows, children + at, (out - at) * sizeof(*children));
        size_t written = 0;
        for (size_t i = 0; written < rows && i < g->count; i++) {
            ui_entry *entry = ui_select_rank(g, i);
            ui_node *n = entry->row ? ui_lookup(entry->row - 1) : NULL;
            if (n && ui_parent(n) == p)
                children[at + written++] = n - ui_nodes;
        }
        if (written != rows)
            eng_error("inconsistent UI query child range");
    }
}
// Commands and component stores enqueue handles. The generated system tests
// final membership only after publication, so migration cannot reset a row.
ENG_API void ui_rows_touch(uint64_t source)
{
    for (size_t i = 0; i < ui_group_count; ++i) {
        ui_collection *g = ui_groups + i;
        if (!g->revision || (g->pending && g->dirty[g->pending - 1] == source))
            continue;
        g->dirty = eng_reserve(g->dirty, &g->dirty_capacity, g->pending + 1, sizeof(*g->dirty));
        g->dirty[g->pending++] = source;
    }
}
static void ui_reindex_order(ui_collection *g, uint32_t entry)
{
    if (!entry)
        return;
    ui_branch key = g->entries[entry].tree[0];
    ui_reindex_order(g, key.child[0]);
    g->entries[entry].tree[1] = (ui_branch){.size = 1, .height = 1};
    g->root[1] = ui_modify(1, g->root[1], entry, true);
    ui_reindex_order(g, key.child[1]);
}

static int ui_dirty_compare(const void *left, const void *right)
{
    uint64_t a = *(const uint64_t *)left, b = *(const uint64_t *)right;
    return a < b ? -1 : a > b;
}

ENG_API bool ui_rows_begin(uint64_t parent, uint32_t group, float height, uint32_t overscan,
                           const char *filter, size_t length, bool descending, bool pairs, uint32_t preceding)
{
    if (eng_dirty & 2048u) {
        ++ui_membership_revision;
        eng_dirty &= ~2048u;
    }
    ui_groups = eng_reserve(ui_groups, &ui_group_capacity, (size_t)group + 1, sizeof(*ui_groups));
    while (ui_group_count <= group)
        ui_groups[ui_group_count++] = (ui_collection){0};
    ui_collection *g = ui_group = ui_groups + group;
    g->parent = parent;
    g->prepare = true;
    g->overscan = overscan;
    g->preceding = preceding;
    g->read = 0;
    if (height < 0) {
        if (g->count)
            ui_rows_clear(g);
        g->revision = g->pending = 0;
        g->changed = true;
        return false;
    }
    bool filtered = g->filter_size != length || (length && memcmp(g->filter, filter, length));
    bool resort = g->descending != descending;
    g->rebuild = g->revision != ui_membership_revision || filtered || (pairs && g->pending);
    double old_height = g->height;
    g->changed = g->rebuild || resort || g->pending || old_height != height;
    g->height = height;
    if (!g->changed)
        return false;
    ui_mark_structure();
    ui_node *n = ui_lookup(parent);
    g->anchored = !filtered && descending == g->descending && n && old_height > 0 && height > 0 && g->count > 0;
    if (g->anchored) {
        g->anchor = fmin(g->count - 1, floor(n->offset[1] / old_height));
        g->intra = fmax(0, fmin(nextafter((double)height, 0), n->offset[1] - g->anchor * old_height));
        g->anchor_key = ui_select_rank(g, g->anchor)->key;
        g->has_successor = g->anchor + 1 < g->count;
        if (g->has_successor)
            g->successor = ui_select_rank(g, g->anchor + 1)->key;
    }
    if (!g->rebuild) {
        if (resort) {
            g->descending = descending;
            g->root[1] = 0;
            ui_reindex_order(g, g->root[0]);
        }
        if (g->pending > 1) {
            qsort(g->dirty, g->pending, sizeof(*g->dirty), ui_dirty_compare);
            size_t used = 1;
            for (size_t i = 1; i < g->pending; i++)
                if (g->dirty[i] != g->dirty[used - 1])
                    g->dirty[used++] = g->dirty[i];
            g->pending = used;
        }
        return false;
    }
    if (n && filtered)
        n->offset[1] = 0;
    g->revision = ui_membership_revision;
    g->descending = descending;
    free(g->filter);
    g->filter = malloc(length + 1);
    if (!g->filter)
        eng_error("UI filter allocation failed");
    if (length)
        memcpy(g->filter, filter, length);
    g->filter[length] = 0;
    g->filter_size = length;
    g->pending = 0;
    ui_rows_clear(g);
    return true;
}
ENG_API void ui_rows_add(uint64_t source, uint64_t target, const char *value, size_t len, double number)
{
    ui_collection *g = ui_group;
    if (g->filter_size && (len < g->filter_size || !SDL_strnstr(value, g->filter, len)))
        return;
    if (g->last == UINT32_MAX && !g->free)
        eng_error("UI query exceeds row capacity");
    uint32_t id = g->free;
    if (id)
        g->free = g->entries[id].tree[0].child[0];
    else {
        id = ++g->last;
        g->entries = eng_reserve(g->entries, &g->capacity, (size_t)id + 1, sizeof(*g->entries));
        if (id == 1)
            g->entries[0] = (ui_entry){0};
    }
    ui_entry *entry = g->entries + id;
    *entry = (ui_entry){.key = {source, target}, .number = isnan(number) ? 0 : number, .length = len};
    char *s = entry->text;
    if (len >= sizeof(entry->text)) {
        s = entry->long_text = malloc(len + 1);
        if (!s)
            eng_error("UI order key allocation failed");
    }
    if (len)
        memcpy(s, value, len);
    s[len] = 0;
    for (unsigned t = 0; t < 2; t++) {
        ui_recount(t, id);
        g->root[t] = ui_modify(t, g->root[t], id, true);
    }
    ++g->count;
}
static void ui_rows_prepare(ui_collection *g)
{
    ui_node *n = ui_lookup(g->parent);
    if (g->changed && g->anchored && n) {
        uint32_t anchor = ui_find_key(g, g->anchor_key);
        if (!anchor && g->has_successor)
            anchor = ui_find_key(g, g->successor);
        double y = (anchor ? ui_rank(g, anchor) : g->anchor) * g->height + g->intra;
        n->offset[1] = fmax(0, fmin(y, g->count * g->height - n->box.ch));
    }
    size_t old_first = g->first, old_end = g->end;
    g->first = 0;
    g->end = g->count;
    if (g->height > 0) {
        double h = n ? n->box.ch : 0;
        double y = n ? n->offset[1] : 0;
        g->first = fmax(0, floor(y / g->height) - g->overscan);
        g->end = h > 0 ? fmin(g->count, ceil((y + h) / g->height) + g->overscan) : 0;
    }
    g->next = g->first;
    if (!g->changed && !g->pinned && old_first == g->first && old_end == g->end) {
        g->read = g->used;
        g->next = g->end;
    }
    g->pinned = g->prepare = false;
}
static bool ui_pinned(uint64_t row)
{
    for (size_t i = 0; i < eng_window_count + eng_canvas_count; i++) {
        ui_input *in = i < eng_window_count ? eng_windows[i].routing : eng_canvases[i-eng_window_count].routing;
        if (!in)
            continue;
        for (size_t j = 0; j < in->used + 3; j++) {
            uint64_t token = j == 0 ? in->focus : j == 1 ? in->editor :
                             j == 2 ? in->key : in->pointers[j - 3].owner;
            for (ui_node *n = ui_owner(token); n; n = ui_parent(n))
                if (n->id == row)
                    return true;
        }
    }
    return false;
}
ENG_API ui_row_task ui_rows_next(void)
{
    ui_collection *g = ui_group;
    if (g->pending) {
        uint64_t source = g->dirty[--g->pending];
        uint32_t id = ui_find_key(g, (ui_row_key){source, source});
        if (id) {
            for (unsigned t = 0; t < 2; t++)
                g->root[t] = ui_modify(t, g->root[t], id, false);
            free(g->entries[id].long_text);
            g->entries[id].long_text = NULL;
            g->entries[id].tree[0].child[0] = g->free;
            g->free = id;
            --g->count;
        }
        return (ui_row_task){.refresh = true, .source = source};
    }
    if (g->prepare)
        ui_rows_prepare(g);
    while (g->read < g->used) {
        ui_realized *live = g->live + g->read;
        uint32_t id = ui_find_key(g, live->key);
        size_t rank = id ? ui_rank(g, id) : 0;
        bool outside = rank < g->first || rank >= g->end;
        if (!id || (outside && !ui_pinned(live->row))) {
            uint64_t row = live->row;
            if (id)
                g->entries[id].row = 0;
            *live = g->live[--g->used];
            return (ui_row_task){.remove = true, .row = row};
        }
        g->pinned |= outside;
        live->rank = rank;
        g->entries[id].row = live->row + 1;
        ++g->read;
    }
    while (g->next < g->end) {
        ui_entry *entry = ui_select_rank(g, g->next++);
        if (!entry->row)
            return (ui_row_task){.source = entry->key.source, .target = entry->key.target};
    }
    return (ui_row_task){.done = true};
}
ENG_API void ui_rows_attach(uint64_t row)
{
    ui_collection *g = ui_group;
    ui_entry *entry = ui_select_rank(g, g->next - 1);
    entry->row = row + 1;
    g->live = eng_reserve(g->live, &g->allocated, g->used + 1, sizeof(*g->live));
    g->live[g->used++] = (ui_realized){entry->key, row, g->next - 1};
    ++g->read;
}
