// Handles in the routing snapshot include the generation. Zero represents
// no owner, so store a handle plus one even for the first world slot.
typedef struct {
    uint64_t device, owner, hover;
    float x, y;
    bool present, dragging;
    float origin_x, origin_y, grab_offset;
} ui_pointer;
typedef struct {
    uint64_t scope, focus;
    bool visible;
} ui_bookmark;
typedef struct {
    float x0, y0, x1, y1;
    uint64_t token;
    uint32_t parent, child[2];
} ui_hit_branch;
typedef struct {
    ui_node *node;
    float center[2];
} ui_hit_item;
struct ui_input {
    uint64_t editor, *order, focus, key, modal, window, revision;
    uint64_t popup, popup_trigger, tooltip, tooltip_due;
    bool popup_focus;
    ui_bookmark *history;
    ui_hit_branch *hit_tree;
    ui_hit_item *hit_items;
    size_t hit_count, hit_capacity, hit_item_capacity;
    bool hit_rebuild;
    size_t depth, history_capacity;
    SDL_Scancode key_code;
    uint64_t key_device;
    size_t count, capacity, cursor;
    uint32_t *overlays;
    size_t overlay_count, overlay_capacity;
    ui_pointer *pointers;
    size_t used, allocated;
    bool visible, reveal, editor_dirty;
    unsigned modifiers;
    uint64_t reveal_list;
    size_t reveal_rank;
};
// Events keep the scale of their originating window at collection. Only
// advance the input state machine after the previous invocation published.
typedef struct {
    uint64_t window;
    float scale, width, height;
    SDL_Event event;
    char *text;
} ui_record;
static ui_record *ui_records;
static size_t ui_cursor, ui_total, ui_record_capacity;
static void ui_widget_commit(ui_input *);
static void ui_widget_tooltip(ui_input *, ui_node *);
static bool ui_widget_key(ui_input *, ui_node *, SDL_Scancode, bool);
static bool ui_widget_descends(ui_node *, ui_node *);
static void ui_route(ui_record *);
static ui_input *ui_dispatch_window;
static uint64_t ui_prior_focus;
// The views and displays of the last finished frame, which the pointer sees.
// They are copied while the renderer is idle.
static eng_view *ui_views;
static eng_panel *ui_panels;
static size_t ui_view_count, ui_view_capacity, ui_panel_count, ui_panel_capacity;
static bool ui_prior_visible;
static ui_action *ui_actions;
static size_t ui_read, ui_written, ui_action_capacity;

static ui_node *ui_parent(ui_node *);
static ui_step *ui_path;
static size_t ui_depth, ui_path_capacity;
ENG_API ui_step ui_route_step(uint32_t index)
{
    size_t target = ui_depth - 1;
    ui_step step = ui_path[index < target ? target - index : index - target];
    step.stage = index < target ? 0 : index == target ? 1 : 2;
    return step;
}
ENG_API bool ui_next(void)
{
    if (ui_read) {
        SDL_free(ui_actions[ui_read - 1].text);
        ui_actions[ui_read - 1].text = NULL;
    }
    for (;;) {
        if (ui_read == ui_written) {
            ui_read = ui_written = 0;
            ui_dispatch_window = NULL;
            if (ui_cursor == ui_total) {
                ui_cursor = ui_total = 0;
                return false;
            }
            ui_record *record = ui_records + ui_cursor++;
            ui_route(record);
            SDL_free(record->text);
            continue;
        }
        ui_action *a = ui_actions + ui_read++;
        // Hover transitions are notifications, with no cancellable default.
        if (a->hover)
            return true;
        ui_depth = 0;
        for (ui_node *n = ui_lookup(a->target); n; n = ui_parent(n)) {
            ui_path = eng_reserve(ui_path, &ui_path_capacity, ui_depth + 1, sizeof(*ui_path));
            ui_path[ui_depth++] = (ui_step){n->id, 0, a->x - n->screen_x, a->y - n->screen_y};
        }
        if (ui_depth) {
            a->steps = 2 * ui_depth - 1;
            return true;
        }
        SDL_free(a->text);
        a->text = NULL;
    }
}
ENG_API ui_action ui_current(void)
{
    return ui_actions[ui_read - 1];
}
static void ui_input_shutdown(void)
{
    for (size_t i = ui_cursor; i < ui_total; i++)
        SDL_free(ui_records[i].text);
    free(ui_records);
    free(ui_views);
    free(ui_panels);
    free(ui_path);
    for (size_t i = 0; i < ui_written; i++)
        SDL_free(ui_actions[i].text);
    free(ui_actions);
    if (UI_CONTROL && eng_video && !eng_offscreen)
        SDL_QuitSubSystem(SDL_INIT_GAMEPAD);
}
static void ui_disconnect(eng_window *w)
{
    if (!w->routing)
        return;
    free(w->routing->order);
    free(w->routing->history);
    free(w->routing->overlays);
    free(w->routing->hit_tree);
    free(w->routing->hit_items);
    free(w->routing->pointers);
    free(w->routing);
    w->routing = NULL;
}
static ui_node *ui_owner(uint64_t token)
{
    return token ? ui_lookup(token - 1) : NULL;
}
static ui_node *ui_parent(ui_node *n)
{
    return n->authored.root ? NULL : ui_lookup(n->parent);
}
static bool ui_inside(ui_node *n, float x, float y)
{
    x -= n->screen_x;
    y -= n->screen_y;
    float w = n->box.w, h = n->box.h;
    if (x < 0 || y < 0 || x >= w || y >= h)
        return false;
    float *r = n->style.radius.v, scale = 1;
    for (int i = 0; i < 4; i++) {
        float sum = r[i] + r[(i + 1) % 4];
        if (sum > 0)
            scale = fminf(scale, (i % 2 ? h : w) / sum);
    }
    for (int i = 0; i < 4; i++) {
        float radius = r[i] * scale;
        float dx = fmaxf(0, radius - ((i == 1 || i == 2) ? w - x : x));
        float dy = fmaxf(0, radius - (i >= 2 ? h - y : y));
        if (dx * dx + dy * dy > radius * radius)
            return false;
    }
    return true;
}
static bool ui_eligible(ui_input *in, ui_node *n)
{
    if (!n || n->committed != in->revision || n->window != in->window || !n->interactive || n->disabled)
        return false;
    if (!in->modal)
        return true;
    for (; n; n = ui_parent(n))
        if (n->id + 1 == in->modal)
            return true;
    return false;
}
static void ui_hit_leaf(ui_hit_branch *leaf, const ui_node *node)
{
    leaf->x0 = node->screen_x;
    leaf->y0 = node->screen_y;
    leaf->x1 = leaf->x0 + node->box.w;
    leaf->y1 = leaf->y0 + node->box.h;
}
static void ui_hit_union(ui_hit_branch *tree, uint32_t index)
{
    ui_hit_branch *n = tree + index, *a = tree + n->child[0], *b = tree + n->child[1];
    n->x0 = fminf(a->x0, b->x0);
    n->y0 = fminf(a->y0, b->y0);
    n->x1 = fmaxf(a->x1, b->x1);
    n->y1 = fmaxf(a->y1, b->y1);
}
static int ui_hit_compare(const void *left, const void *right, unsigned axis)
{
    float a = ((const ui_hit_item *)left)->center[axis];
    float b = ((const ui_hit_item *)right)->center[axis];
    return a < b ? -1 : a > b;
}
static int ui_hit_compare_x(const void *left, const void *right)
{
    return ui_hit_compare(left, right, 0);
}
static int ui_hit_compare_y(const void *left, const void *right)
{
    return ui_hit_compare(left, right, 1);
}
static uint32_t ui_hit_build(ui_input *input, size_t first, size_t count, uint32_t parent)
{
    uint32_t index = ++input->hit_count;
    ui_hit_branch *tree = input->hit_tree;
    tree[index] = (ui_hit_branch){.parent = parent};
    ui_hit_item *range = input->hit_items + first;
    if (count == 1) {
        tree[index].token = range->node->id + 1;
        range->node->hit_leaf = index;
        ui_hit_leaf(tree + index, range->node);
        return index;
    }
    float min[2] = {FLT_MAX, FLT_MAX}, max[2] = {-FLT_MAX, -FLT_MAX};
    for (size_t i = 0; i < count; i++)
        for (int a = 0; a < 2; a++) {
            min[a] = fminf(min[a], range[i].center[a]);
            max[a] = fmaxf(max[a], range[i].center[a]);
        }
    unsigned axis = max[1] - min[1] > max[0] - min[0];
    // Sort only this branch's items. Parent and child links stay stable until a membership change.
    qsort(range, count, sizeof(*range), axis ? ui_hit_compare_y : ui_hit_compare_x);
    size_t half = count / 2;
    tree[index].child[0] = ui_hit_build(input, first, half, index);
    tree[index].child[1] = ui_hit_build(input, first + half, count - half, index);
    ui_hit_union(tree, index);
    return index;
}
static void ui_hit_commit(ui_input *input)
{
    if (!input->hit_rebuild && input->hit_count)
        return;
    input->hit_rebuild = false;
    input->hit_count = 0;
    input->hit_items = eng_reserve(input->hit_items, &input->hit_item_capacity,
                                   input->count, sizeof(*input->hit_items));
    size_t used = 0;
    for (size_t i = 0; i < input->count; i++) {
        ui_node *n = ui_owner(input->order[i]);
        if (n && n->interactive)
            input->hit_items[used++] = (ui_hit_item){n, {n->screen_x + n->box.w / 2, n->screen_y + n->box.h / 2}};
    }
    if (!used)
        return;
    input->hit_tree = eng_reserve(input->hit_tree, &input->hit_capacity, 2 * used, sizeof(*input->hit_tree));
    ui_hit_build(input, 0, used, 0);
}
static void ui_hit_update(ui_input *input, ui_node *node, bool previous)
{
    if (previous != node->interactive) {
        input->hit_rebuild = true;
        return;
    }
    uint32_t i = node->hit_leaf;
    if (!node->interactive || input->hit_rebuild)
        return;
    if (!i || i > input->hit_count || input->hit_tree[i].token != node->id + 1) {
        input->hit_rebuild = true;
        return;
    }
    ui_hit_branch *leaf = input->hit_tree + i;
    if (leaf->x0 == node->screen_x && leaf->y0 == node->screen_y &&
        leaf->x1 == node->screen_x + node->box.w && leaf->y1 == node->screen_y + node->box.h)
        return;
    ui_hit_leaf(leaf, node);
    for (i = leaf->parent; i; i = input->hit_tree[i].parent)
        ui_hit_union(input->hit_tree, i);
}
static uint64_t ui_hit(ui_input *in, float x, float y)
{
    if (!in->hit_count)
        return 0;
    uint32_t stack[64] = {1};
    unsigned pending = 1;
    uint64_t best = 0, paint = 0;
    while (pending) {
        ui_hit_branch *branch = in->hit_tree + stack[--pending];
        if (x < branch->x0 || x >= branch->x1 || y < branch->y0 || y >= branch->y1)
            continue;
        if (!branch->token) {
            stack[pending++] = branch->child[0];
            stack[pending++] = branch->child[1];
            continue;
        }
        ui_node *n = ui_owner(branch->token);
        if (!ui_eligible(in, n) || n->paint_order <= paint ||
            (n->style.control.hit == 2 || n->style.control.hit == 3) || !ui_inside(n, x, y))
            continue;
        ui_node *p = n->style.control.overlay ? NULL : ui_parent(n);
        for (; p; p = p->style.control.overlay ? NULL : ui_parent(p)) {
            if (p->style.control.hit == 1 || p->style.control.hit == 3 ||
                (p->style.appearance.overflow && !ui_inside(p, x, y)))
                break;
        }
        if (!p) {
            paint = n->paint_order;
            best = n->id + 1;
        }
    }
    return best;
}
// Whether the interface answers at a point. A bare root leaves it to the scene.
static bool ui_takes(const eng_window *window, float x, float y)
{
    ui_input *in = window->routing;
    if (!in) return false;
    if (in->modal || in->popup) return true;
    const ui_node *node = ui_owner(ui_hit(in, x, y));
    return node && !node->authored.root;
}
static void ui_flags(ui_input *in, uint64_t id)
{
    ui_node *n = ui_owner(id);
    if (!n)
        return;
    bool hover = false, pressed = in->key == id, focused = in->focus == id && in->visible;
    for (size_t i = 0; i < in->used; i++) {
        hover |= in->pointers[i].hover == id;
        pressed |= in->pointers[i].owner == id;
    }
    if (n->hover != hover || n->pressed != pressed || n->focused != focused) {
        if (n->style.control.role == 3 && (n->hover != hover || n->pressed != pressed)) {
            ui_queue_paint(n);
        }
        if (n->hover != hover && (hover ? UI_HOVER_ENTER : UI_HOVER_LEAVE)) {
            ui_actions = eng_reserve(ui_actions, &ui_action_capacity, ui_written + 1, sizeof(*ui_actions));
            ui_actions[ui_written++] = (ui_action){.target = n->id, .hover = hover ? 1 : 2};
        }
        n->hover = hover;
        n->pressed = pressed;
        n->focused = focused;
        ui_queue_state(n);
        ui_pending = true;
    }
    if (UI_WIDGETS) {
    ui_widget_tooltip(in, n);
    }
}
static void ui_change(ui_input *in, uint64_t *slot, uint64_t next)
{
    uint64_t prior = *slot;
    *slot = next;
    ui_flags(in, prior);
    if (prior != next)
        ui_flags(in, next);
}
static void ui_focus(ui_input *in, uint64_t id, bool visible)
{
    if (in->focus != id) {
        ui_change(in, &in->key, 0);
        in->reveal = true;
        eng_window *window = eng_find_window(in->window);
        if (window)
            window->ui_navigation = true;
        ui_pending = true;
    }
    in->visible = visible;
    ui_change(in, &in->focus, id);
    for (size_t i = 0; i < in->count; i++)
        if (in->order[i] == id) {
            in->cursor = i;
            break;
        }
}
ENG_API void ui_prevent(void)
{
    ui_input *in = ui_dispatch_window;
    if (!in)
        return;
    ui_action a = ui_current();
    if (a.kind == 1) {
        for (size_t i = 0; i < in->used; i++)
            if (in->pointers[i].device == a.device)
                ui_change(in, &in->pointers[i].owner, 0);
    } else if (a.kind == 5) {
        ui_change(in, &in->key, 0);
    } else
        return;
    ui_focus(in, ui_prior_focus, ui_prior_visible);
}
static ui_node *ui_list_parent(ui_node *n, size_t *rank)
{
    while (n) {
        ui_node *p = ui_parent(n);
        if (p && p->row_height > 0) {
            *rank = n->rank;
            return p;
        }
        n = p;
    }
    return NULL;
}
static void ui_seek(ui_input *in, ui_node *list, size_t rank)
{
    if (!list->logical_count || !ui_eligible(in, list))
        return;
    in->reveal_list = list->id + 1;
    in->reveal_rank = rank < list->logical_count ? rank : list->logical_count - 1;
    double y = in->reveal_rank * list->row_height;
    double target = fmin(y, fmax(list->offset[1], y + list->row_height - list->box.ch));
    ui_scroll_by(list, 1, target - list->offset[1]);
    ui_pending = true;
}
static bool ui_list_key(ui_input *in, ui_node *n, unsigned code, bool apply)
{
    size_t rank;
    ui_node *list = ui_list_parent(n, &rank);
    if (!list || !list->logical_count || n->style.control.role == 4)
        return false;
    size_t page = fmax(1, floor(list->box.ch / list->row_height));
    switch (code) {
    case SDL_SCANCODE_UP: rank -= rank != 0; break;
    case SDL_SCANCODE_DOWN: rank++; break;
    case SDL_SCANCODE_HOME: rank = 0; break;
    case SDL_SCANCODE_END: rank = list->logical_count - 1; break;
    case SDL_SCANCODE_PAGEUP: rank = rank > page ? rank - page : 0; break;
    case SDL_SCANCODE_PAGEDOWN: rank += page; break;
    default: return false;
    }
    if (apply)
        ui_seek(in, list, rank);
    return true;
}
static void ui_traverse(ui_input *in, int step, int dx, int dy, ui_node *skip)
{
    ui_node *from = ui_owner(in->focus);
    if (from && !step) {
        uint64_t link = from->style.neighbors[dx < 0 ? 0 : dx > 0 ? 1 : dy < 0 ? 2 : 3];
        ui_node *preferred = ui_owner(link);
        if (ui_eligible(in, preferred) && preferred->style.control.role) {
            ui_focus(in, link, true);
            return;
        }
    }
    float best = FLT_MAX;
    uint64_t next = 0;
    for (size_t i = 0; i < in->count; i++) {
        size_t k = i;
        if (step || !from) {
            size_t start = from ? in->cursor + 1 : 0;
            k = (start + i) % in->count;
            if (step < 0)
                k = ((from ? in->cursor : 0) + in->count - 1 - i) % in->count;
        }
        ui_node *n = ui_owner(in->order[k]);
        if (!ui_eligible(in, n) || !n->style.control.role)
            continue;
        if (UI_WIDGETS) {
        if (skip && ui_widget_descends(n, skip))
            continue;
        }
        if (step || !from) {
            next = n->id + 1;
            break;
        }
        float x = n->screen_x - from->screen_x + (n->box.w - from->box.w) / 2;
        float y = n->screen_y - from->screen_y + (n->box.h - from->box.h) / 2;
        if (x * dx + y * dy > 0 && x * x + y * y < best) {
            next = n->id + 1;
            best = x * x + y * y;
        }
    }
    if (next)
        ui_focus(in, next, true);
}
static void ui_index(ui_input *in, ui_node *n, float x, float y, bool visible)
{
    ui_style *s = &n->style;
    n->window = in->window;
    n->committed = in->revision;
    n->screen_x = x + n->box.x;
    n->screen_y = y + n->box.y;
    visible = visible && !s->appearance.visibility && s->appearance.opacity > 0;
    bool was_interactive = n->interactive;
    n->interactive = visible && n->box.w > 0 && n->box.h > 0 &&
                     (s->scroll.active || (s->control.role && s->control.role <= 4) ||
                      s->control.hit == 1 || s->control.hit == 4);
    if (UI_CONTROL)
        ui_hit_update(in, n, was_interactive);
    if (visible && s->control.modal) {
        ui_node *active = ui_owner(in->modal);
        uint32_t current = n - ui_nodes, previous = active ? active - ui_nodes : 0;
        if (!active || ui_z(&previous, &current) < 0)
            in->modal = n->id + 1;
    }
    if (visible && s->control.overlay && !s->root && UI_CONTROL) {
        in->overlays = eng_reserve(in->overlays, &in->overlay_capacity,
                                   in->overlay_count + 1, sizeof(*in->overlays));
        in->overlays[in->overlay_count++] = n - ui_nodes;
    }
    bool semantic = s->control.role > 4;
    if (UI_WIDGETS) {
    unsigned widget = s->widget.kind;
    // Preliminary measurement can run before the first binding publication.
    if (widget == UI_WIDGET_SPLIT)
        n->widget_initialized = true;
    semantic |= widget == UI_WIDGET_MODAL || widget == UI_WIDGET_MENU || widget == UI_WIDGET_TABS ||
                widget == UI_WIDGET_SPLIT || widget == UI_WIDGET_TREE || widget == UI_WIDGET_TABLE;
    }
    if (n->interactive || (UI_ATK && visible && semantic)) {
        in->order = eng_reserve(in->order, &in->capacity, in->count + 1, sizeof(*in->order));
        in->order[in->count++] = n->id + 1;
    }
    for (unsigned i = 0; i < n->count; i++)
        ui_index(in, ui_child(n, i), n->screen_x - n->offset[0], n->screen_y - ui_translation(n, 1), visible);
}
static void ui_reveal(ui_node *n)
{
    double pos[] = {n->screen_x, n->screen_y}, size[] = {n->box.w, n->box.h};
    for (ui_node *p = ui_parent(n); p; p = ui_parent(p)) {
        if (p->style.scroll.active)
            for (int i = 0; i < 2; i++) {
                double start = i ? p->screen_y + p->box.cy : p->screen_x + p->box.cx;
                double end = start + (i ? p->box.ch : p->box.cw);
                double delta = pos[i] < start ? pos[i] - start : fmax(0, pos[i] + size[i] - end);
                pos[i] -= ui_scroll_by(p, i, delta);
            }
        if (p->style.control.overlay)
            break;
    }
}
static void ui_editor_commit(eng_window *, ui_input *);
static void ui_commit(eng_window *window, uint32_t *roots, size_t count)
{
    if (!UI_CONTROL) {
        ui_input snapshot = {.window = window->id, .revision = ++ui_revision};
        for (size_t i = 0; i < count; i++)
            ui_index(&snapshot, ui_nodes + roots[i], 0, 0, true);
        free(snapshot.order);
        return;
    }
    if (!window->routing) {
        window->routing = calloc(1, sizeof(ui_input));
        if (!window->routing)
            eng_error("UI routing allocation failed");
    }
    ui_input *in = window->routing;
    in->window = window->id;
    in->revision = ++ui_revision;
    in->hit_rebuild |= ui_snapshot_registration;
    uint64_t prior = in->modal;
    in->modal = in->count = in->overlay_count = 0;
    for (size_t i = 0; i < count; i++)
        ui_index(in, ui_nodes + roots[i], 0, 0, true);
    if (prior != in->modal) {
        size_t depth = in->depth;
        while (depth && in->history[depth - 1].scope != in->modal)
            depth--;
        if (depth) {
            in->depth = depth - 1;
            ui_bookmark saved = in->history[in->depth];
            ui_focus(in, saved.focus, saved.visible);
        } else {
            in->history =
                eng_reserve(in->history, &in->history_capacity, in->depth + 1, sizeof(*in->history));
            in->history[in->depth++] = (ui_bookmark){prior, in->focus, in->visible};
            ui_focus(in, 0, true);
            ui_traverse(in, 1, 0, 0, NULL);
        }
    }
    if (UI_ROWS) {
    if (in->reveal_list) {
        ui_node *list = ui_owner(in->reveal_list);
        for (size_t i = 0; list && i < in->count; i++) {
            ui_node *candidate = ui_owner(in->order[i]);
            size_t rank;
            if (candidate->style.control.role && ui_eligible(in, candidate) &&
                ui_list_parent(candidate, &rank) == list && rank == in->reveal_rank) {
                ui_focus(in, in->order[i], true);
                break;
            }
        }
        in->reveal_list = 0;
    }
    }
    if (in->focus) {
        size_t i = 0;
        while (i < in->count && in->order[i] != in->focus)
            i++;
        if (i == in->count || !ui_eligible(in, ui_owner(in->focus))) {
            size_t start = in->cursor;
            ui_focus(in, 0, true);
            for (size_t j = 0; j < in->count; j++) {
                uint64_t id = in->order[(start + j) % in->count];
                if (ui_eligible(in, ui_owner(id)) && ui_owner(id)->style.control.role) {
                    ui_focus(in, id, true);
                    break;
                }
            }
        } else
            in->cursor = i;
    }
    if (in->reveal && in->focus) {
        ui_reveal(ui_owner(in->focus));
        in->count = in->overlay_count = 0;
        for (size_t i = 0; i < count; i++)
            ui_index(in, ui_nodes + roots[i], 0, 0, true);
    }
    if (UI_WIDGETS) {
    ui_widget_commit(in);
    }
    in->reveal = false;
    if (in->overlay_count > 1)
        qsort(in->overlays, in->overlay_count, sizeof(*in->overlays), ui_z);
    ui_hit_commit(in);
    if (UI_EDIT) {
    ui_editor_commit(window, in);
    }
}
static void ui_follow_cursor(ui_input *in);
static void ui_rehit(eng_window *window)
{
    if (!window->routing)
        return;
    ui_input *in = window->routing;
    for (size_t i = 0; i < in->used; i++) {
        ui_pointer *p = in->pointers + i;
        if (!ui_eligible(in, ui_owner(p->owner)))
            ui_change(in, &p->owner, 0);
        ui_change(in, &p->hover, p->present ? ui_hit(in, p->x, p->y) : 0);
    }
    ui_follow_cursor(in);
}
static void ui_request(ui_node *n, bool click, bool activate, float x, float y, int delta)
{
    ui_control c = n->style.control;
    float value = c.value;
    if (c.role == 3) {
        float step = c.step > 0 ? c.step : 1;
        if (delta)
            value += delta * step;
        else if (!activate || click) {
            float thumb = ui_slider_thumb(n->box.w, n->box.h);
            float travel = n->box.w - thumb;
            if (travel > 0) {
                float t = (x - n->screen_x - thumb / 2) / travel;
                value = t <= 0 ? c.min : t >= 1 ? c.max
                    : c.min + roundf(t * (c.max - c.min) / step) * step;
            }
        }
        value = fmaxf(c.min, fminf(c.max, value));
    }
    ui_actions = eng_reserve(ui_actions, &ui_action_capacity, ui_written + 1, sizeof(*ui_actions));
    ui_actions[ui_written++] =
        (ui_action){n->id, click, activate, x, y, click ? 1 : 0, value, .request = true};
}
static ui_action *ui_record_input(uint64_t token, unsigned kind)
{
    if (!token)
        return NULL;
    ui_actions = eng_reserve(ui_actions, &ui_action_capacity, ui_written + 1, sizeof(*ui_actions));
    ui_action *a = ui_actions + ui_written++;
    *a = (ui_action){.target = token - 1, .kind = kind};
    return a;
}
static void ui_pointer_event(ui_input *in, uint64_t device, float x, float y, int kind, bool held)
{
    size_t i = 0;
    while (i < in->used && in->pointers[i].device != device)
        i++;
    if (i == in->used) {
        in->pointers = eng_reserve(in->pointers, &in->allocated, i + 1, sizeof(*in->pointers));
        in->pointers[in->used++] = (ui_pointer){.device = device};
    }
    ui_pointer *p = in->pointers + i;
    p->x = x;
    p->y = y;
    p->present = true;
    uint64_t hit = ui_hit(in, x, y);
    ui_change(in, &p->hover, hit);
    if (kind == 0 && !held && p->owner) {
        ui_action *cancel = ui_record_input(p->owner, 4);
        cancel->x = x;
        cancel->y = y;
        cancel->device = device;
        ui_change(in, &p->owner, 0);
    }
    if (UI_WIDGETS) {
    if (kind == 1) {
        ui_node *popup = ui_owner(in->popup);
        if (popup && hit == popup->id + 1)
            return;
        if (popup && hit != in->popup_trigger && !ui_widget_descends(ui_owner(hit), popup)) {
            if (ui_inside(popup, x, y))
                return;
            ui_action *outside = ui_record_input(popup->id + 1, 1);
            outside->x = x;
            outside->y = y;
            outside->device = device;
            outside->outside_popup = true;
            return;
        }
    }
    }
    if (kind == 1) {
        p->origin_x = x;
        p->origin_y = y;
        p->dragging = false;
        p->grab_offset = 0;
        ui_node *target = ui_owner(hit);
        if (target && target->style.control.role == 3) {
            float thumb = ui_slider_thumb(target->box.w, target->box.h);
            float center = target->screen_x + thumb / 2
                + (target->box.w - thumb) * ui_slider_fraction(target->style.control);
            if (hypotf(x - center, y - target->screen_y - target->box.h / 2) <= thumb / 2)
                p->grab_offset = x - center;
        }
        if (UI_WIDGETS) {
        if (target && target->style.widget.kind == UI_WIDGET_SPLIT_HANDLE) {
            ui_node *pane = ui_parent(target);
            if (pane)
                p->grab_offset = pane->style.widget.axis == 1 ? y - target->screen_y : x - target->screen_x;
        }
        }
        ui_focus(in, target && target->style.control.role ? hit : 0, false);
        ui_change(in, &p->owner, hit);
    }
    if (p->owner && kind == 0 && hypotf(x - p->origin_x, y - p->origin_y) >= 5)
        p->dragging = true;
    ui_node *n = ui_owner(p->owner);
    bool captured = ui_eligible(in, n);
    size_t before = ui_written;
    if (captured && kind != 3) {
        bool click = kind == 2 && hit == p->owner;
        if (click || n->style.control.role == 3)
            ui_request(n, click, click, x - p->grab_offset, y, 0);
    }
    unsigned event = kind == 1 ? 1 : kind == 2 ? 3 : kind == 3 ? 4 : 2;
    uint64_t target = p->owner ? p->owner : hit;
    if (UI_WIDGETS) {
    if (!target && kind == 1 && in->popup)
        target = in->popup;
    }
    ui_action *a = before < ui_written ? ui_actions + before : ui_record_input(target, event);
    if (a) {
        if (kind == 2 && p->dragging && hit && hit != p->owner && captured)
            a->drop = hit;
        a->kind = event;
        a->x = x;
        a->y = y;
        a->device = device;
        a->pointer_captured = captured;
        a->grab_offset = p->grab_offset;
        a->button = kind == 0 && !p->owner ? 0 : 1;
        a->code = a->button;
    }
    if (kind >= 2) {
        ui_change(in, &p->owner, 0);
        if (device) {
            ui_change(in, &p->hover, 0);
            *p = in->pointers[--in->used];
        }
    }
    if (!device)
        ui_follow_cursor(in);
}
static void ui_key_default(ui_input *in, SDL_Scancode code, bool down, bool shift, uint64_t device)
{
    ui_node *n = ui_owner(in->focus);
    if (UI_WIDGETS) {
    if (down && ui_widget_key(in, n, code, false))
        return;
    }
    if (UI_ROWS) {
    if (ui_list_key(in, n, code, false))
        return;
    }
    if (n && n->style.control.role == 4 && code != SDL_SCANCODE_TAB)
        return;
    if (code == SDL_SCANCODE_SPACE || code == SDL_SCANCODE_RETURN || code == SDL_SCANCODE_KP_ENTER) {
        if (!ui_eligible(in, n))
            return;
        ui_focus(in, in->focus, true);
        if (down && !in->key) {
            in->key_code = code;
            in->key_device = device;
            ui_change(in, &in->key, in->focus);
        } else if (!down && in->key == in->focus && in->key_code == code && in->key_device == device) {
            ui_change(in, &in->key, 0);
            ui_request(n, false, true, 0, 0, 0);
        }
        return;
    }
    if (!down)
        return;
    if (code == SDL_SCANCODE_TAB)
        ui_traverse(in, shift ? -1 : 1, 0, 0, NULL);
    int dx = (code == SDL_SCANCODE_RIGHT) - (code == SDL_SCANCODE_LEFT);
    int dy = (code == SDL_SCANCODE_DOWN) - (code == SDL_SCANCODE_UP);
    if (dx && n && n->style.control.role == 3) {
        ui_focus(in, in->focus, true);
        ui_request(n, false, false, 0, 0, dx);
    } else if (dx || dy)
        ui_traverse(in, 0, dx, dy, NULL);
}
static void ui_keyboard(ui_input *in, SDL_Scancode code, bool down, bool shift, uint64_t device)
{
    uint64_t token = in->focus;
    size_t before = ui_written;
    ui_key_default(in, code, down, shift, device);
    ui_action *a =
        before < ui_written ? ui_actions + before : ui_record_input(token ? token : in->focus ? in->focus : in->modal, down ? 5 : 6);
    if (a) {
        a->kind = down ? 5 : 6;
        a->device = device;
        a->code = code;
    }
}
static void ui_collect(SDL_Event *e)
{
    if (e->type == SDL_EVENT_GAMEPAD_ADDED) {
        SDL_OpenGamepad(e->gdevice.which);
        return;
    }
    if (e->type == SDL_EVENT_GAMEPAD_REMOVED) {
        SDL_Gamepad *pad = SDL_GetGamepadFromID(e->gdevice.which);
        if (pad)
            SDL_CloseGamepad(pad);
        return;
    }
    SDL_Window *native = SDL_GetWindowFromEvent(e);
    if (e->type == SDL_EVENT_GAMEPAD_BUTTON_DOWN || e->type == SDL_EVENT_GAMEPAD_BUTTON_UP)
        native = SDL_GetKeyboardFocus();
    if (!native && eng_window_count == 1 &&
        (e->type == SDL_EVENT_GAMEPAD_BUTTON_DOWN || e->type == SDL_EVENT_GAMEPAD_BUTTON_UP))
        native = eng_windows[0].native;
    if (!native)
        return;
    if (SDL_GetWindowRelativeMouseMode(native)
        && (e->type == SDL_EVENT_MOUSE_MOTION || e->type == SDL_EVENT_MOUSE_WHEEL
            || e->type == SDL_EVENT_MOUSE_BUTTON_DOWN || e->type == SDL_EVENT_MOUSE_BUTTON_UP))
        return;
    eng_window *w = eng_find_native(SDL_GetWindowID(native));
    if (!w || !w->routing)
        return;
    ui_records = eng_reserve(ui_records, &ui_record_capacity, ui_total + 1, sizeof(*ui_records));
    ui_record *r = ui_records + ui_total++;
    *r = (ui_record){
        w->id, w->ui_input_scale, w->size.pixel_width / w->ui_scale, w->size.pixel_height / w->ui_scale, *e,
        NULL};
    if (e->type == SDL_EVENT_TEXT_INPUT || e->type == SDL_EVENT_TEXT_EDITING)
        r->text = SDL_strdup(e->type == SDL_EVENT_TEXT_INPUT ? e->text.text : e->edit.text);
}
static eng_pose ui_item_pose(const eng_item *item)
{
    eng_pose p;
    memcpy(&p.position,item->position,sizeof(p.position));
    memcpy(&p.rotation,item->rotation,sizeof(p.rotation));
    memcpy(&p.scale,item->scale,sizeof(p.scale));
    return p;
}

static eng_vec ui_vertex(uint32_t first, uint32_t offset)
{
    uint16_t index;
    int64_t v; // Three signed fractions of 19 bits and their exponent.
    memcpy(&index,eng_scene.indices+2*offset,2);
    memcpy(&v,eng_scene.vertices+16*((size_t)first+index),sizeof(v));
    const float unit = ldexpf(1,(int)((uint64_t)v >> 57) - 82);
    return (eng_vec){(float)((int64_t)((uint64_t)v << 45) >> 45)*unit,(float)((int64_t)((uint64_t)v << 26) >> 45)*unit,
                     (float)((int64_t)((uint64_t)v << 7) >> 45)*unit};
}

// A ray in the axes of a posed box, from `near` to `limit`.
static bool ui_enters(eng_pose pose, const float *low, const float *high, eng_vec eye, eng_vec ray, float near, float limit,
                      eng_vec *o, eng_vec *d, float *start)
{
    eng_vec offset = eng_sub3(eye,pose.position);
    // Most instances are far from the ray. Reject a sphere around the origin
    // of the mesh before deriving a rotation.
    float reach = 0;
    for (unsigned j = 0; j < 3; j++) {
        const float far = fmaxf(fabsf(low[j]),fabsf(high[j]));
        reach += far*far;
    }
    const eng_vec most = {fabsf(pose.scale.x),fabsf(pose.scale.y),fabsf(pose.scale.z)};
    const float widest = fmaxf(most.x,fmaxf(most.y,most.z));
    float along = -eng_dot3(offset,ray), length = eng_dot3(ray,ray);
    float outside = eng_dot3(offset,offset) - 1.0004f*reach*widest*widest;
    if (outside > 0 && (along <= 0 || along*along < outside*length)) return false;
    float m[16];
    eng_rotation_matrix(pose.rotation,m);
    float size[] = {pose.scale.x,pose.scale.y,pose.scale.z};
    float origin[3], direction[3], end = limit;
    *start = near;
    for (unsigned j = 0; j < 3; j++) {
        if (!size[j]) return false;
        eng_vec axis = {m[4*j],m[4*j+1],m[4*j+2]};
        origin[j] = eng_dot3(offset,axis)/size[j];
        direction[j] = eng_dot3(ray,axis)/size[j];
        if (!direction[j]) {
            if (origin[j] < low[j] || origin[j] > high[j]) return false;
            continue;
        }
        float a = (low[j]-origin[j])/direction[j], b = (high[j]-origin[j])/direction[j];
        *start = fmaxf(*start,fminf(a,b));
        end = fminf(end,fmaxf(a,b));
        if (*start > end) return false;
    }
    *o = (eng_vec){origin[0],origin[1],origin[2]};
    *d = (eng_vec){direction[0],direction[1],direction[2]};
    return true;
}

// Where a ray crosses a triangle, or infinity.
static float ui_crosses(eng_vec o, eng_vec d, eng_vec a, eng_vec b, eng_vec c)
{
    eng_vec u = eng_sub3(b,a), v = eng_sub3(c,a);
    eng_vec p = eng_cross(d,v), s = eng_sub3(o,a), q = eng_cross(s,u);
    float det = eng_dot3(u,p);
    if (!det) return INFINITY;
    float x = eng_dot3(s,p)/det, y = eng_dot3(d,q)/det;
    return x >= 0 && y >= 0 && x+y <= 1 ? eng_dot3(v,q)/det : INFINITY;
}

// The nearest triangle of a mesh level that the ray meets before `limit`, or
// `limit`. Its box is tested before any triangle.
static float ui_meets(eng_pose pose, uint16_t mesh, eng_range range, eng_vec eye, eng_vec ray, float near, float limit)
{
    const eng_shape *shape = &eng_scene.shapes[mesh];
    eng_vec o, d;
    float start;
    if (!ui_enters(pose,shape->low,shape->high,eye,ray,near,limit,&o,&d,&start)) return limit;
    for (uint32_t i = range.first; i < range.first+range.count; i += 3) {
        float t = ui_crosses(o,d,ui_vertex(range.vertex,i),ui_vertex(range.vertex,i+1),ui_vertex(range.vertex,i+2));
        if (t >= near && t < limit) limit = t;
    }
    return limit;
}

static void ui_remember_views(void)
{
    ui_view_count = eng_view_count;
    ui_views = eng_reserve(ui_views, &ui_view_capacity, eng_view_count, sizeof(*ui_views));
    if (eng_view_count) memcpy(ui_views, eng_views, eng_view_count * sizeof(*ui_views));
    ui_panel_count = eng_interactive ? eng_panel_count : 0;
    ui_panels = eng_reserve(ui_panels, &ui_panel_capacity, ui_panel_count, sizeof(*ui_panels));
    if (ui_panel_count) memcpy(ui_panels, eng_panels, ui_panel_count * sizeof(*ui_panels));
}

// Rays need the drawn instances, too many to copy. Take them from the renderer.
static bool ui_obstructed(const eng_view *seen, eng_vec ray, float depth)
{
    eng_wait_renderer();
    size_t index = 0;
    while (index < eng_view_count && (eng_views[index].window != seen->window || eng_views[index].camera != seen->camera))
        ++index;
    if (index >= eng_visibility_count || index == eng_view_count) return false;
    const eng_view *v = eng_views+index;
    eng_visibility *vis = eng_visibilities+index;
    // Rows selected on the GPU never came back. Select them again here.
    if (ENG_PERSISTENT && vis->effects && vis->effects->fixed.indirect_view) {
        const eng_frustum frustum = eng_view_frustum(v);
        eng_cull_geometry(&frustum, v->focal_y * v->height * 0.5f, v->rect.layers, vis, ENG_CAMERA);
    }
    for (size_t i = 0; i < vis->draw_count; i++) {
        eng_draw d = vis->draws[i];
        eng_range range = eng_scene.meshes[d.mesh][d.level];
        for (size_t j = 0; j < d.visible; j++) {
            uint32_t row = vis->visible_rows[d.first_visible+j];
            eng_pose base;
            if (d.source == ENG_CELL_ROWS) {
                if (row >= vis->pick_capacity) continue;
                base = vis->pick_cells[row];
            } else {
                const bool anchor = d.source == ENG_ANCHOR_ROWS;
                const eng_item item = eng_read_item(anchor ? &eng_anchor_glides : &eng_row_glides,
                                                    anchor ? eng_anchor_items : eng_items, row);
                base = ui_item_pose(&item);
            }
            for (uint32_t k = 0; k < d.leaf_count; k++) {
                eng_pose p = d.first_leaf ? eng_compose(base,ui_item_pose(eng_scene.leaves+d.first_leaf+k)) : base;
                if (ui_meets(p,d.mesh,range,v->transform.position,ray,v->lens.near,depth*0.99999f) < depth*0.99999f) return true;
            }
        }
    }
    return false;
}

static eng_window *ui_canvas_at(eng_window *w, float *x, float *y, uint64_t *display, uint64_t *camera)
{
    for (size_t i = 0; i < w->routing->used; i++)
        if (!w->routing->pointers[i].device && w->routing->pointers[i].owner) return NULL;
    if (!w->canvas_capture && (w->routing->modal || w->routing->popup || ui_hit(w->routing,*x,*y))) return NULL;
    float px = *x*w->ui_scale, py = *y*w->ui_scale;
    for (size_t i = ui_view_count; i-- > 0;) {
        const eng_view *v = ui_views+i;
        if (v->window != w->id || !v->width || !v->height) continue;
        uint32_t left = v->left, top = v->top;
        float u = px-left, t = py-top;
        if (w->canvas_capture ? w->captured_view != v->camera :
            u < 0 || t < 0 || u >= v->width || t >= v->height) continue;
        *camera = v->camera;
        eng_window *hud = eng_find_canvas(v->camera);
        if (hud && hud->routing && (!w->canvas_capture || !w->captured_display)) {
            eng_rect r = {left,top,v->width,v->height};
            if (!r.w || !r.h) return NULL;
            float a = (px-r.x)*hud->width/r.w, b = (py-r.y)*hud->height/r.h;
            if (w->canvas_capture || ui_hit(hud->routing,a,b) || hud->routing->modal) {
                *x = a;
                *y = b;
                return hud;
            }
        }
        float m[16];
        eng_rotation_matrix(v->transform.rotation,m);
        float dx = (2*u/v->width-1)/v->focal_x, dy = (1-2*t/v->height)/v->focal_y;
        eng_vec ray = {dx*m[0]+dy*m[4]-m[8],dx*m[1]+dy*m[5]-m[9],dx*m[2]+dy*m[6]-m[10]};
        eng_window *best = NULL;
        float depth = v->lens.far;
        const eng_frustum frustum = eng_view_frustum(v);
        for (size_t j = 0; j < ui_panel_count; j++) {
            const eng_panel *p = ui_panels+j;
            if (!p->interactive || (w->canvas_capture && p->id+1 != w->captured_display)) continue;
            eng_window *canvas = eng_find_canvas(p->camera);
            eng_screen_rect rect;
            if (!canvas || !canvas->routing || !eng_panel_rect(p,v,&frustum,canvas->width,canvas->height,&rect)) continue;
            eng_vec n = eng_cross(rect.right,rect.down);
            eng_vec rel = eng_sub3(rect.center,v->transform.position);
            float denom = eng_dot3(ray,n);
            if (!denom) continue;
            float d = eng_dot3(rel,n)/denom;
            if (d < v->lens.near || d > depth) continue;
            eng_vec delta = eng_sub3(eng_mul3(ray,d),rel);
            float a = 0.5f+eng_dot3(delta,rect.right)/eng_dot3(rect.right,rect.right);
            float b = 0.5f+eng_dot3(delta,rect.down)/eng_dot3(rect.down,rect.down);
            if (!w->canvas_capture && (a < 0 || a >= 1 || b < 0 || b >= 1)) continue;
            *x = a*canvas->width;
            *y = b*canvas->height;
            *display = p->id+1;
            best = canvas;
            depth = d;
        }
        if (best && !w->canvas_capture && ui_obstructed(v,ray,depth)) return NULL;
        return best;
    }
    return NULL;
}

static eng_window *ui_route_canvas(eng_window *w, ui_record *r)
{
    SDL_Event *e = &r->event;
    eng_window *focused = w->focus_canvas ? eng_find_canvas(w->focus_canvas-1) : NULL;
    bool motion = e->type == SDL_EVENT_MOUSE_MOTION, wheel = e->type == SDL_EVENT_MOUSE_WHEEL;
    bool down = e->type == SDL_EVENT_MOUSE_BUTTON_DOWN, up = e->type == SDL_EVENT_MOUSE_BUTTON_UP;
    if (!motion && !down && !up && !wheel) {
        if (e->type == SDL_EVENT_WINDOW_FOCUS_LOST) {
            w->canvas_capture = false;
            w->focus_canvas = 0;
            if (focused && focused->routing) ui_focus(focused->routing,0,false);
        }
        return focused && focused->routing ? focused : w;
    }
    float *mx = motion ? &e->motion.x : wheel ? &e->wheel.mouse_x : &e->button.x;
    float *my = motion ? &e->motion.y : wheel ? &e->wheel.mouse_y : &e->button.y;
    float x = *mx*r->scale, y = *my*r->scale;
    uint64_t display = 0, camera = 0;
    eng_window *canvas = ui_canvas_at(w,&x,&y,&display,&camera);
    uint64_t next = canvas ? canvas->id+1 : 0;
    if (w->hover_canvas != next) {
        eng_window *old = w->hover_canvas ? eng_find_canvas(w->hover_canvas-1) : w;
        if (old && old->routing) {
            for (size_t i = 0; i < old->routing->used; i++) {
                ui_pointer *p = old->routing->pointers+i;
                if (!p->device) {
                    p->present = false;
                    ui_change(old->routing,&p->hover,0);
                }
            }
        }
        w->hover_canvas = next;
    }
    if (down && e->button.button == SDL_BUTTON_LEFT) {
        if (focused && focused != canvas && focused->routing) ui_focus(focused->routing,0,false);
        if (canvas) ui_focus(w->routing,0,false);
        w->focus_canvas = next;
        w->canvas_capture = canvas != NULL;
        w->captured_display = display;
        w->captured_view = camera;
    }
    if (!canvas && w->canvas_capture && focused && focused->routing)
        ui_pointer_event(focused->routing,0,-1,-1,3,false);
    if ((up && e->button.button == SDL_BUTTON_LEFT) || !canvas) w->canvas_capture = false;
    if (!canvas) return w;
    *mx = x;
    *my = y;
    r->scale = 1;
    if (!motion || w->canvas_capture) canvas->invalidated = true;
    return canvas;
}

static void ui_route(ui_record *r)
{
    eng_window *w = eng_find_window(r->window);
    if (!w || !w->routing)
        return;
    if (eng_canvas_count) w = ui_route_canvas(w,r);
    ui_input *in = w->routing;
    ui_dispatch_window = in;
    ui_prior_focus = in->focus;
    ui_prior_visible = in->visible;
    SDL_Event *e = &r->event;
    float scale = r->scale;
    switch (e->type) {
    case SDL_EVENT_MOUSE_MOTION:
        if (e->motion.which != SDL_TOUCH_MOUSEID)
            ui_pointer_event(in, 0, e->motion.x * scale, e->motion.y * scale, 0,
                             (e->motion.state & SDL_BUTTON_LMASK) != 0);
        break;
    case SDL_EVENT_MOUSE_BUTTON_DOWN:
    case SDL_EVENT_MOUSE_BUTTON_UP:
        if (e->button.which != SDL_TOUCH_MOUSEID && e->button.button == SDL_BUTTON_LEFT)
            ui_pointer_event(in, 0, e->button.x * scale, e->button.y * scale, e->button.down ? 1 : 2,
                             e->button.down);
        break;
    case SDL_EVENT_FINGER_DOWN:
    case SDL_EVENT_FINGER_MOTION:
    case SDL_EVENT_FINGER_UP:
    case SDL_EVENT_FINGER_CANCELED:
        ui_pointer_event(in, e->tfinger.fingerID + 1, e->tfinger.x * r->width, e->tfinger.y * r->height,
                         e->type == SDL_EVENT_FINGER_DOWN       ? 1
                         : e->type == SDL_EVENT_FINGER_UP       ? 2
                         : e->type == SDL_EVENT_FINGER_CANCELED ? 3
                                                                : 0,
                         true);
        break;
    case SDL_EVENT_KEY_DOWN:
    case SDL_EVENT_KEY_UP: {
        unsigned mod = 0;
        switch (e->key.scancode) {
        case SDL_SCANCODE_LCTRL: mod = SDL_KMOD_LCTRL; break;
        case SDL_SCANCODE_RCTRL: mod = SDL_KMOD_RCTRL; break;
        case SDL_SCANCODE_LSHIFT: mod = SDL_KMOD_LSHIFT; break;
        case SDL_SCANCODE_RSHIFT: mod = SDL_KMOD_RSHIFT; break;
        default: break;
        }
        if (e->key.down)
            in->modifiers |= mod;
        else
            in->modifiers &= ~mod;
        if (e->key.down && e->key.scancode == SDL_SCANCODE_ESCAPE) {
            ui_change(in, &in->key, 0);
            for (size_t i = 0; i < in->used; i++) {
                ui_record_input(in->pointers[i].owner, 4);
                ui_change(in, &in->pointers[i].owner, 0);
            }
        }
        if (!e->key.repeat || (ui_owner(in->focus) && ui_owner(in->focus)->style.control.role == 4)) {
            size_t before = ui_written;
            ui_keyboard(in, e->key.scancode, e->key.down, e->key.mod & SDL_KMOD_SHIFT, e->key.which);
            if (before < ui_written) {
                ui_actions[before].modifiers = e->key.mod | in->modifiers;
                ui_actions[before].keycode = e->key.key;
            }
        }
        break;
    }
    case SDL_EVENT_GAMEPAD_BUTTON_DOWN:
    case SDL_EVENT_GAMEPAD_BUTTON_UP: {
        SDL_Scancode code;
        switch (e->gbutton.button) {
        case SDL_GAMEPAD_BUTTON_SOUTH:
            code = SDL_SCANCODE_RETURN;
            break;
        case SDL_GAMEPAD_BUTTON_DPAD_LEFT:
            code = SDL_SCANCODE_LEFT;
            break;
        case SDL_GAMEPAD_BUTTON_DPAD_RIGHT:
            code = SDL_SCANCODE_RIGHT;
            break;
        case SDL_GAMEPAD_BUTTON_DPAD_UP:
            code = SDL_SCANCODE_UP;
            break;
        case SDL_GAMEPAD_BUTTON_DPAD_DOWN:
            code = SDL_SCANCODE_DOWN;
            break;
        default:
            return;
        }
        ui_keyboard(in, code, e->gbutton.down, false, e->gbutton.which);
        break;
    }
    case SDL_EVENT_MOUSE_WHEEL: {
        float x = e->wheel.mouse_x * scale, y = e->wheel.mouse_y * scale;
        ui_action *a = ui_record_input(ui_hit(in, x, y), 7);
        if (a) {
            a->x = x;
            a->y = y;
            a->dx = e->wheel.x;
            a->dy = e->wheel.y;
            a->flipped = e->wheel.direction == SDL_MOUSEWHEEL_FLIPPED;
            a->device = e->wheel.which;
        }
        break;
    }
    case SDL_EVENT_TEXT_INPUT:
    case SDL_EVENT_TEXT_EDITING: {
        bool editing = e->type == SDL_EVENT_TEXT_EDITING;
        ui_action *a = ui_record_input(in->focus, editing ? 9 : 8);
        if (a) {
            a->preedit_start = editing ? e->edit.start : 0;
            a->text = r->text;
            r->text = NULL;
        }
        break;
    }
    case SDL_EVENT_WINDOW_FOCUS_GAINED:
        ui_record_input(in->focus, 10);
        break;
    case SDL_EVENT_WINDOW_MOUSE_LEAVE:
    case SDL_EVENT_WINDOW_FOCUS_LOST:
    case SDL_EVENT_WINDOW_CLOSE_REQUESTED:
        if (e->type != SDL_EVENT_WINDOW_MOUSE_LEAVE)
        {
            in->modifiers = 0;
            ui_record_input(in->focus, 11);
        }
        for (size_t i = 0; i < in->used; i++) {
            ui_pointer *p = in->pointers + i;
            p->present = false;
            ui_change(in, &p->hover, 0);
            if (e->type != SDL_EVENT_WINDOW_MOUSE_LEAVE) {
                ui_record_input(p->owner, 4);
                ui_change(in, &p->owner, 0);
            }
        }
        if (e->type != SDL_EVENT_WINDOW_MOUSE_LEAVE)
            ui_change(in, &in->key, 0);
        break;
    }
}
static void ui_inspect(SDL_WindowID id)
{
    eng_window *w = eng_find_native(id);
    if (!w)
        return;
    float x, y;
    SDL_GetMouseState(&x, &y);
    x *= w->ui_input_scale;
    y *= w->ui_input_scale;
    ui_node *picked = NULL;
    for (size_t i = 0; i < ui_count; i++) {
        ui_node *n = ui_nodes + ui_order[i];
        if (n->window != w->id || !n->paint_order || !ui_inside(n, x, y) ||
            (picked && picked->paint_order >= n->paint_order))
            continue;
        ui_node *p = n;
        for (; p; p = ui_parent(p))
            if (p->style.appearance.visibility || (p->style.appearance.overflow && !ui_inside(p, x, y)))
                break;
        if (!p)
            picked = n;
    }
    for (ui_node *n = picked; n; n = ui_parent(n)) {
        ui_measurement m = n->cache[(n->next + 2) % 3];
        ui_paint fg = n->color, bg = n->style.bg;
        SDL_Log("%s entity %u generation %u limits %.1f x %.1f measured %.1f x %.1f "
                "screen (%.1f,%.1f) %.1f x %.1f clip %u foreground #%02x%02x%02x%02x "
                "background #%02x%02x%02x%02x opacity %.2f last change %s",
                n->style.site ? n->style.site : "<UI>", (unsigned)n->id, (unsigned)(n->id >> 32),
                m.width, m.height, m.result.v[0], m.result.v[1], n->screen_x, n->screen_y, n->box.w, n->box.h,
                n->box.clip, fg.r, fg.g, fg.b, fg.a, bg.r, bg.g, bg.b, bg.a, n->style.appearance.opacity,
                n->cause ? n->cause : "initial");
    }
}
