// The UI snapshot is keyed by the full entity handle. Child ranges use slots
// only until the next publication. Layout and GPU storage survive row moves.
#if UI_TEXT
#include <pango/pangocairo.h>
#elif UI_ICON
#include <cairo.h>
#endif
#if UI_ICON
#include <glib.h>
#endif
#if UI_IMAGE
#include <gdk-pixbuf/gdk-pixbuf.h>
#include <sys/stat.h>
#endif

typedef struct {
    float v[2], baseline;
} ui_extent;
typedef struct {
    float width, height, forced;
    ui_extent result;
    bool valid;
} ui_measurement;
#if UI_EDIT
typedef struct {
    char *value, *preedit;
    PangoLayout *preview;
    int anchor, cursor, composing;
    float pan;
    bool active;
    GQueue undo, redo;
} ui_editor;
#endif
typedef struct {
#if UI_EDIT
    ui_editor *editor;
#endif
    uint64_t id, parent, order;
    ui_style style, previous;
    const char *cause;
    ui_font font;
    ui_paint color;
    char *strings[4];
    size_t lengths[4];
    float screen_x, screen_y;
    double offset[2];
#if UI_ROWS
    double row_height;
    size_t logical_count, rank, group;
#endif
    bool disabled, hover, pressed, focused, interactive, state_dirty;
    ui_paint outline, base_fg, base_bg;
    ui_shadow base_shadow;
    float base_opacity;
    bool base_has_color;
    uint64_t paint_order, window, committed;
    uint32_t first, count;
    bool live, seen, dirty, placed, changed, relinked;
    ui_layout box;
    ui_measurement cache[3];
    unsigned next;
#if UI_TEXT
    PangoLayout *paragraph, *natural, *constrained[2];
    int widths[2];
    unsigned replace;
    int line_width;
    unsigned font_revision;
    bool reshape;
#endif
#if UI_IMAGE
    GdkPixbuf *bitmap;
    int64_t stamp;
#endif

} ui_node;

static ui_node *ui_nodes;
// Only a four-byte locator is indexed by the world slot. The retained
// records stay dense even when the window overlays a large 3D world.
static uint32_t *ui_slots, ui_free;
static size_t ui_slot_capacity, ui_used;
static uint32_t *ui_children, *ui_order;
static size_t ui_capacity, ui_count, ui_order_capacity, ui_child_capacity;
static uint64_t ui_sequence, ui_revision;
static bool ui_snapshot, ui_fixed, ui_topology_changed, ui_state_only;
static size_t ui_previous_nodes;
static uint32_t ui_end;
typedef struct {
    uint64_t child;
    uint32_t index;
} ui_edit;
static ui_edit *ui_edits;
static size_t ui_edit_count, ui_edit_capacity;

ENG_API void ui_move(uint64_t child, uint32_t index)
{
    ui_edits = eng_reserve(ui_edits, &ui_edit_capacity, ui_edit_count + 1, sizeof(*ui_edits));
    ui_edits[ui_edit_count++] = (ui_edit){child, index};
    eng_dirty |= 512u;
}
static void ui_rebuild(eng_window *, uint32_t *, size_t);
static float ui_nn(float x)
{
    return isfinite(x) && x > 0 ? x : 0;
}
static bool ui_text_content(const ui_node *n)
{
    unsigned role = n->style.control.role;
    return n->style.text && (!n->count || (role != 1 && role != 2));
}
#if UI_ICON
static float ui_icon_size(const ui_style *s)
{
    return s->has_icon ? ui_nn(s->font.size) : 0;
}
#endif
static float ui_clean(float x)
{
    return isfinite(x) ? x : 0;
}
static float ui_resolve(ui_length l, float limit, float fallback)
{
    if (!isfinite(l.value))
        return fallback;
    if (l.unit == 1)
        return l.value;
    if (l.unit == 2 && limit >= 0 && isfinite(l.value * .01f * limit))
        return l.value * .01f * limit;
    return fallback;
}
static void ui_free_node(ui_node *n)
{
    for (int i = 0; i < 4; i++)
        free(n->strings[i]);
#if UI_TEXT
#if UI_EDIT
    if (n->editor) {
        g_clear_object(&n->editor->preview);
        g_free(n->editor->value);
        g_free(n->editor->preedit);
        g_queue_clear_full(&n->editor->undo, g_free);
        g_queue_clear_full(&n->editor->redo, g_free);
        g_free(n->editor);
    }
#endif
    if (n->natural)
        g_object_unref(n->natural);
    for (int i = 0; i < 2; i++)
        if (n->constrained[i])
            g_object_unref(n->constrained[i]);
#endif
#if UI_IMAGE
    if (n->bitmap)
        g_object_unref(n->bitmap);
#endif
    *n = (ui_node){0};
}
static void ui_input_shutdown(void);
static bool ui_pending, ui_paint_dirty;
#if UI_ROWS
static void ui_rows_shutdown(void);
static void ui_rows_index(void);
static void ui_rows_order(void);
static void ui_rows_viewport(ui_node *);
#endif
static void ui_scratch_release(void);
static void ui_shutdown(void)
{
    ui_input_shutdown();
    ui_scratch_release();
#if UI_ROWS
    ui_rows_shutdown();
#endif
    for (size_t i = 0; i < ui_used; i++)
        if (ui_nodes[i].live)
            ui_free_node(ui_nodes + i);
    free(ui_slots);
    free(ui_edits);
    free(ui_nodes);
    free(ui_children);
    free(ui_order);
}
ENG_API void ui_begin(void)
{
    ui_snapshot = true;
    ui_previous_nodes = ui_count;
    ui_topology_changed = ui_edit_count != 0;
    for (size_t i = 0; i < ui_count; i++)
        ui_nodes[ui_order[i]].seen = false;
    ui_count = 0;
}
static ui_node *ui_lookup(uint64_t id)
{
    uint32_t slot = (uint32_t)id;
    if (slot >= ui_slot_capacity || !ui_slots[slot])
        return NULL;
    ui_node *n = ui_nodes + ui_slots[slot] - 1;
    return n->seen && n->id == id ? n : NULL;
}
ENG_API ui_style *ui_add(uint64_t id, uint64_t parent)
{
    uint32_t slot = (uint32_t)id;
    size_t old = ui_slot_capacity;
    ui_slots = eng_reserve(ui_slots, &ui_slot_capacity, (size_t)slot + 1, sizeof(*ui_slots));
    if (old < ui_slot_capacity)
        memset(ui_slots + old, 0, (ui_slot_capacity - old) * sizeof(*ui_slots));
    if (!ui_slots[slot]) {
        if (ui_free) {
            ui_slots[slot] = ui_free;
            ui_free = ui_nodes[ui_free - 1].first;
        } else {
            ui_nodes = eng_reserve(ui_nodes, &ui_capacity, ui_used + 1, sizeof(*ui_nodes));
            ui_slots[slot] = ++ui_used;
        }
        ui_nodes[ui_slots[slot] - 1] = (ui_node){0};
    }
    ui_node *n = ui_nodes + ui_slots[slot] - 1;
    if (n->live && n->id != id)
        ui_free_node(n);
    if (n->seen)
        eng_error("a UI node cannot have multiple parents");
    if (!n->live || n->parent != parent) {
        ui_topology_changed = true;
        n->order = n->live || ui_revision ? ++ui_sequence : slot;
        if (n->order > ui_sequence)
            ui_sequence = n->order;
        n->relinked = true;
    }
    n->live = n->seen = true;
    n->id = id;
    n->parent = parent;
    n->previous = n->style;
    n->style = (ui_style){0};
    ui_order = eng_reserve(ui_order, &ui_order_capacity, ui_count + 1, sizeof(*ui_order));
    ui_order[ui_count++] = ui_slots[slot] - 1;
    return &n->style;
}
ENG_API ui_style *ui_get(uint64_t id)
{
    ui_node *n = ui_lookup(id);
    return n ? &n->style : NULL;
}
ENG_API const char *ui_string(uint64_t id, unsigned k, const char *s, size_t len)
{
    ui_node *n = ui_lookup(id);
    if (!n->strings[k] || len != n->lengths[k] || (len && memcmp(n->strings[k], s, len))) {
        char *str = malloc(len + 1);
        if (!str)
            eng_error("UI string allocation failed");
        if (len)
            memcpy(str, s, len);
        str[len] = 0;
        free(n->strings[k]);
        n->strings[k] = str;
        n->lengths[k] = len;
        if (k == 3)
            return str;
        n->changed = true;
#if UI_TEXT
        n->reshape = true;
#endif
#if UI_IMAGE
        n->stamp = -1;
#endif
    }
    return n->strings[k];
}
ENG_API void ui_source(uint64_t id, const char *folder, const char *path, size_t length)
{
    if (!length || path[0] == '/' || !*folder) {
        ui_string(id, 0, path, length);
        return;
    }
    size_t base = strlen(folder);
    char *full = malloc(base + 1 + length);
    if (!full)
        eng_error("UI path allocation failed");
    memcpy(full, folder, base);
    full[base] = '/';
    memcpy(full + base + 1, path, length);
    ui_string(id, 0, full, base + 1 + length);
    free(full);
}
ENG_API ui_layout ui_result(uint64_t id)
{
    ui_node *n = ui_lookup(id);
    return n ? n->box : (ui_layout){0};
}
#if UI_IMAGE
static int64_t ui_stamp(const char *path)
{
    struct stat s;
    return stat(path, &s) == 0 ? (int64_t)s.st_mtime * 1000000000 + s.st_mtim.tv_nsec : 0;
}
#endif
ENG_API bool ui_poll(void)
{
    if (ui_pending)
        return true;
#if UI_IMAGE || UI_TEXT
    static uint64_t last;
    uint64_t now = SDL_GetTicks();
    if (now - last < 500)
        return false;
    last = now;
#if UI_TEXT
    static unsigned serial;
    unsigned next = pango_font_map_get_serial(pango_cairo_font_map_get_default());
    if (serial && serial != next) {
        serial = next;
        return true;
    }
    serial = next;
#endif
#if UI_IMAGE
    for (size_t i = 0; i < ui_count; i++) {
        ui_node *n = ui_nodes + ui_order[i];
        if (n->style.image && ui_stamp(n->strings[0]) != n->stamp)
            return true;
    }
#endif
#endif
    return false;
}

#if UI_TEXT
static void ui_shape(ui_node *n)
{
    ui_font f = n->font;
    ui_style *s = &n->style;
    PangoFontMap *map = pango_cairo_font_map_get_default();
    unsigned revision = pango_font_map_get_serial(map);
    if (!n->natural) {
        PangoContext *context = pango_font_map_create_context(map);
        pango_context_set_round_glyph_positions(context, FALSE);
        n->natural = pango_layout_new(context);
        g_object_unref(context);
        n->reshape = true;
    }
    if (!n->reshape && revision == n->font_revision)
        return;
    n->font_revision = revision;
    n->reshape = false;
    n->changed = true;
    for (int i = 0; i < 2; i++)
        g_clear_object(&n->constrained[i]);
    PangoLayout *p = n->natural;
    PangoContext *context = pango_layout_get_context(p);
    pango_context_set_base_dir(context, f.direction == 2 ? PANGO_DIRECTION_RTL : PANGO_DIRECTION_LTR);
    pango_context_set_language(context, f.language ? pango_language_from_string(f.language)
                                                   : pango_language_get_default());
    pango_layout_context_changed(p);
    pango_layout_set_auto_dir(p, !f.direction);
    PangoFontDescription *desc = pango_font_description_new();
    pango_font_description_set_family(desc, f.family ? f.family : "Sans");
    pango_font_description_set_weight(desc, (PangoWeight)fminf(f.weight, 1000));
    pango_font_description_set_absolute_size(desc, fminf(32768, f.size) * PANGO_SCALE);
    pango_layout_set_font_description(p, desc);
    pango_font_description_free(desc);
    PangoAttrList *attrs = pango_attr_list_new();
    if (f.height > 0)
        pango_attr_list_insert(
            attrs, pango_attr_line_height_new_absolute((int)(fminf(f.height, 32768) * PANGO_SCALE)));
    if (!s->flex.wrap)
        pango_attr_list_insert(attrs, pango_attr_allow_breaks_new(FALSE));
    pango_layout_set_attributes(p, attrs);
    pango_attr_list_unref(attrs);
    pango_layout_set_text(p, n->strings[0], -1);
    pango_layout_set_wrap(p, PANGO_WRAP_WORD_CHAR);
    pango_layout_set_ellipsize(p, s->ellipsis ? PANGO_ELLIPSIZE_END : PANGO_ELLIPSIZE_NONE);
    pango_layout_set_height(p, s->lines ? -(int)fminf(s->lines, INT_MAX / 2) : -1);
    pango_layout_set_alignment(p, s->align == 2                            ? PANGO_ALIGN_CENTER
                                  : ((s->align == 1) ^ (f.direction == 2)) ? PANGO_ALIGN_RIGHT
                                                                           : PANGO_ALIGN_LEFT);
    n->line_width = -2;
}
static ui_extent ui_text_measure(ui_node *n, float width)
{
    int key = width < 0 || (!n->style.flex.wrap && !n->style.ellipsis)
                  ? -1
                  : (int)fminf(width * PANGO_SCALE, INT_MAX / 2);
    if (key != n->line_width) {
        n->line_width = key;
        n->paragraph = n->natural;
        if (key >= 0) {
            unsigned i = 0;
            while (i < 2 && (!n->constrained[i] || n->widths[i] != key))
                i++;
            if (i == 2) {
                i = n->replace++ % 2;
                g_clear_object(&n->constrained[i]);
                n->widths[i] = key;
                n->constrained[i] = pango_layout_copy(n->natural);
                pango_layout_set_width(n->constrained[i], key);
            }
            n->paragraph = n->constrained[i];
        }
    }
    PangoLayout *p = n->paragraph;
    int w, h;
    pango_layout_get_size(p, &w, &h);
    if (n->style.lines && n->style.lines < (unsigned)pango_layout_get_line_count(p)) {
        PangoLayoutIter *it = pango_layout_get_iter(p);
        for (unsigned i = 1; i < n->style.lines; i++)
            pango_layout_iter_next_line(it);
        pango_layout_iter_get_line_yrange(it, NULL, &h);
        pango_layout_iter_free(it);
    }
    return (ui_extent){{w / (float)PANGO_SCALE, h / (float)PANGO_SCALE},
                       pango_layout_get_baseline(p) / (float)PANGO_SCALE};
}
#endif

static ui_node *ui_child(ui_node *n, unsigned i)
{
    return ui_nodes + ui_children[n->first + i];
}
static double ui_translation(ui_node *n, unsigned axis)
{
#if UI_ROWS
    if (axis && n->row_height > 0)
        return 0;
#endif
    return n->offset[axis];
}
static ui_extent ui_measure(ui_node *, float, float, float);
static void ui_place(ui_node *, float, float, float, float, uint32_t);
static bool ui_prepare(ui_node *n, ui_font font, ui_paint color, bool disabled)
{
    ui_style *s = &n->style;
    if (ui_state_only && !n->state_dirty)
        return false;
    n->state_dirty = false;
    if (ui_snapshot) {
        n->base_shadow = s->shadow;
        n->base_fg = s->fg;
        n->base_bg = s->bg;
        n->base_opacity = s->appearance.opacity;
        n->base_has_color = s->has_color;
    } else {
        s->shadow = n->base_shadow;
        s->fg = n->base_fg;
        s->bg = n->base_bg;
        s->appearance.opacity = n->base_opacity;
        s->has_color = n->base_has_color;
    }
    n->disabled = disabled || s->control.disabled;
    if (n->disabled)
        n->hover = n->pressed = n->focused = false;
    ui_paint prior_outline = n->outline, prior_color = n->color;
    n->outline = n->focused ? (ui_paint){140, 211, 255, 255} : (ui_paint){0};
    bool active[] = {n->hover, n->focused, n->pressed, n->disabled};
    for (unsigned i = 0; i < 4; i++) {
        ui_state state = s->states[i];
        if (!active[i])
            continue;
        if (state.mask & 1)
            s->bg = state.background;
        if (state.mask & 2) {
            s->has_color = true;
            s->fg = state.color;
        }
        if (state.mask & 4)
            s->appearance.opacity = state.opacity;
        if (state.mask & 8)
            n->outline = state.outline;
        if (state.mask & 16)
            s->shadow = state.shadow;
    }
    if (ui_nn(s->font.size))
        font.size = s->font.size;
    if (s->font.weight)
        font.weight = s->font.weight;
    if (ui_nn(s->font.height))
        font.height = s->font.height;
    if (s->font.family && *s->font.family)
        font.family = s->font.family;
    if (s->font.language && *s->font.language)
        font.language = s->font.language;
    if (s->font.direction)
        font.direction = s->font.direction == 3 ? 0 : s->font.direction;
    n->color = s->has_color ? s->fg : color;
    for (int i = 0; i < 4; i++) {
        s->space.margin.v[i] = ui_clean(s->space.margin.v[i]);
        s->space.padding.v[i] = ui_nn(s->space.padding.v[i]);
        s->border.width.v[i] = ui_nn(s->border.width.v[i]);
        s->radius.v[i] = ui_nn(s->radius.v[i]);
    }
    s->appearance.opacity = isfinite(s->appearance.opacity) ? fminf(1, ui_nn(s->appearance.opacity)) : 1;
    s->shadow.blur = ui_nn(s->shadow.blur);
    s->shadow.x = ui_clean(s->shadow.x);
    s->shadow.y = ui_clean(s->shadow.y);
    s->dim.ratio = ui_nn(s->dim.ratio);
    // Only fields consumed by a parent line can force redistribution.
    ui_style *old = &n->previous;
    __builtin_clear_padding(s);
    __builtin_clear_padding(old);
    __builtin_clear_padding(&font);
    __builtin_clear_padding(&n->font);
    if (memcmp(&s->scroll, &old->scroll, sizeof(s->scroll))) {
        for (int a = 0; a < 2; a++)
            if (!old->scroll.active || s->scroll.requested[a] != old->scroll.requested[a])
                n->offset[a] = ui_nn(s->scroll.requested[a]);
        n->changed = true;
    }
    bool parent_changed = n->relinked || !n->placed || memcmp(&s->dim, &old->dim, sizeof(s->dim)) ||
                          memcmp(&s->item, &old->item, sizeof(s->item)) ||
                          memcmp(&s->space.margin, &old->space.margin, sizeof(ui_edges)) ||
                          memcmp(&s->pos, &old->pos, offsetof(ui_position, z)) ||
                          ((s->appearance.visibility == 2) != (old->appearance.visibility == 2));
    n->changed |= parent_changed || memcmp(&s->flex, &old->flex, sizeof(s->flex)) ||
                  memcmp(&s->space.padding, &old->space.padding, sizeof(ui_edges)) ||
                  memcmp(&s->border.width, &old->border.width, sizeof(ui_edges)) ||
                  s->appearance.overflow != old->appearance.overflow || s->text != old->text ||
                  s->image != old->image || font.direction != n->font.direction;
#if UI_ICON
    n->changed |= ui_icon_size(s) != ui_icon_size(old);
#endif
#if UI_TEXT
    if (memcmp(&n->font, &font, sizeof(font)) || s->lines != old->lines || s->align != old->align ||
        s->ellipsis != old->ellipsis || s->flex.wrap != old->flex.wrap)
        n->reshape = true;
#endif
    n->font = font;
#if UI_TEXT
    if (ui_text_content(n))
        ui_shape(n);
#endif
#if UI_IMAGE
    if (s->image) {
        int64_t stamp = ui_stamp(n->strings[0]);
        if (stamp != n->stamp) {
            n->stamp = stamp;
            if (n->bitmap)
                g_object_unref(n->bitmap);
            n->bitmap = stamp ? gdk_pixbuf_new_from_file(n->strings[0], NULL) : NULL;
            n->changed = true;
        }
    }
#endif
    ui_paint_dirty |= n->changed || parent_changed || memcmp(s, old, sizeof(*s)) ||
                      memcmp(&prior_outline, &n->outline, sizeof(ui_paint)) ||
                      memcmp(&prior_color, &n->color, sizeof(ui_paint));
    if (n->relinked)
        n->cause = "hierarchy";
    else if (parent_changed)
        n->cause = "size or placement";
    else if (n->changed)
        n->cause = "content or layout";
    else if (memcmp(s, old, sizeof(*s)) || memcmp(&prior_color, &n->color, sizeof(ui_paint)))
        n->cause = "paint";
    n->previous = *s;
    n->dirty = n->changed;
    n->changed = n->relinked = false;
    for (unsigned i = 0; i < n->count; i++) {
        ui_node *child = ui_child(n, i);
        if (ui_state_only && memcmp(&prior_color, &n->color, sizeof(ui_paint)) && !child->base_has_color)
            child->state_dirty = true;
        n->dirty |= ui_prepare(child, font, n->color, n->disabled);
    }
    if (!n->dirty)
        return false;
    ui_measurement before[3];
    memcpy(before, n->cache, sizeof(before));
    memset(n->cache, 0, sizeof(n->cache));
    if (parent_changed || s->root)
        return true;
    // Remeasure only the constraints previously consumed by the parent.
    // If they agree, refresh this branch without resolving its siblings.
    for (unsigned i = 0; i < 3; i++) {
        ui_measurement m = before[i];
        if (!m.valid)
            continue;
        ui_extent now = ui_measure(n, m.width, m.height, m.forced);
        if (memcmp(&now, &m.result, sizeof(now)))
            return true;
    }
    ui_layout box = n->box;
    ui_place(n, box.x, box.y, box.w, box.h, box.clip);
    return false;
}
static float ui_lead(int a, ui_edges e)
{
    return e.v[a ? 0 : 3];
}
static float ui_sum(int a, ui_edges e)
{
    return ui_lead(a, e) + e.v[a ? 2 : 1];
}
static float ui_inset(ui_style *s, int a)
{
    return ui_sum(a, s->space.padding) + ui_sum(a, s->border.width);
}
static float ui_start(ui_style *s, int a)
{
    return ui_lead(a, s->space.padding) + ui_lead(a, s->border.width);
}
static float ui_size_for(ui_style *s, int a, float limit)
{
    float v = ui_resolve(a ? s->dim.height : s->dim.width, limit, -INFINITY);
    return v == -INFINITY ? -1 : ui_nn(v);
}
static float ui_clamp(ui_style *s, int a, float x, float limit)
{
    float min = ui_resolve(a ? s->dim.min_height : s->dim.min_width, limit, 0);
    float max = ui_resolve(a ? s->dim.max_height : s->dim.max_width, limit, FLT_MAX);
    return fmaxf(fmaxf(min, ui_inset(s, a)), fminf(max, ui_nn(x)));
}
static float ui_distribute(int mode, float space, int count, float *gap)
{
    if (space <= 0)
        return 0;
    switch (mode) {
    case 1:
        return space;
    case 2:
        return space / 2;
    case 3:
        if (count > 1)
            *gap += space / (count - 1);
        return 0;
    case 4:
        *gap += space / count;
        return space / (2 * count);
    case 5:
        *gap += space / (count + 1);
        return space / (count + 1);
    default:
        return 0;
    }
}
typedef struct {
    ui_node *node;
    float base, main, cross, baseline, margin[2], lead[2];
    int align;
    bool frozen, automatic;
} ui_cell;
typedef struct {
    unsigned first, end;
    float main, cross, ascent, descent;
} ui_line;
// Active recursive lines cannot share storage. Keep one arena per depth
// and reuse it across siblings, measurements and subsequent frames.
typedef struct {
    ui_line *lines;
    ui_cell *cells;
    size_t line_capacity, cell_capacity;
} ui_scratch;
static ui_scratch *ui_arenas;
static size_t ui_arena_depth, ui_arena_capacity;
static void ui_scratch_release(void)
{
    for (size_t i = 0; i < ui_arena_capacity; i++) {
        free(ui_arenas[i].lines);
        free(ui_arenas[i].cells);
    }
    free(ui_arenas);
}
static void ui_flex_line(ui_cell *cells, ui_line *line, int a, float limit)
{
    float space = limit - line->main;
    bool grow = space > 0;
    while (fabsf(space) > .0001f) {
        float total = 0;
        for (unsigned k = line->first; k < line->end; k++) {
            ui_cell *c = cells + k;
            ui_item item = c->node->style.item;
            if (!c->frozen)
                total += ui_nn(grow ? item.grow : item.shrink * c->base);
        }
        if (!(total > 0))
            break;
        bool froze = false;
        float used = 0;
        for (unsigned k = line->first; k < line->end; k++) {
            ui_cell *c = cells + k;
            if (c->frozen)
                continue;
            ui_item item = c->node->style.item;
            float wish = c->main + space * ui_nn(grow ? item.grow : item.shrink * c->base) / total;
            float actual = ui_clamp(&c->node->style, a, wish, limit);
            if (actual != wish)
                c->frozen = froze = true;
            used += actual - c->main;
            c->main = actual;
        }
        line->main += used;
        space -= used;
        if (!froze)
            break;
    }
}

// Intrinsic and final layout share line formation. A negative constraint is
// indefinite, so percentages never feed back into their parent's auto size.
static ui_extent ui_flow(ui_node *n, float width, float height, bool place)
{
    ui_style *s = &n->style;
#if UI_ROWS
    if (n->row_height > 0) {
        ui_extent result = {{width, n->row_height * n->logical_count}, 0};
        if (place) {
            for (unsigned i = 0; i < n->count; i++) {
                ui_node *row = ui_child(n, i);
                ui_place(row, n->box.cx, n->box.cy + (row->rank * n->row_height - n->offset[1]),
                         width, n->row_height, (uint32_t)(n - ui_nodes) + 1);
            }
        }
        return result;
    }
#endif
    if (s->scroll.active) {
        ui_extent extent = {0};
        if (n->count > 1)
            eng_error("Scroll requires a single content child");
        if (!n->count)
            return extent;
        ui_node *child = ui_child(n, 0);
        ui_style *t = &child->style;
        if (t->appearance.visibility == 2) {
            child->box = (ui_layout){0};
            child->placed = false;
            return extent;
        }
        float w = s->scroll.enabled[0] ? -1 : width;
        float h = s->scroll.enabled[1] ? -1 : height;
        ui_edges margin = t->space.margin;
        float forced = w >= 0 && ui_size_for(t, 0, w) < 0
            ? ui_clamp(t, 0, w - ui_sum(0, margin), w) : -1;
        extent = ui_measure(child, w, h, forced);
        if (place)
            ui_place(child, n->box.cx + ui_lead(0, margin), n->box.cy + ui_lead(1, margin),
                     extent.v[0], extent.v[1], (uint32_t)(n - ui_nodes) + 1);
        for (int a = 0; a < 2; a++)
            extent.v[a] += ui_sum(a, margin);
        return extent;
    }
    bool stack = UI_STACK && s->flex.axis == 2, rtl = n->font.direction == 2;
    int a = s->flex.axis == 1 ? 0 : 1, b = 1 - a;
    float limit[] = {width, height}, gap = ui_nn(s->flex.gap[1 - a]), between = ui_nn(s->flex.gap[a]);
    ui_extent result = {0};
    if (!n->count)
        return result;
    size_t old_capacity = ui_arena_capacity;
    ui_arenas = eng_reserve(ui_arenas, &ui_arena_capacity, ui_arena_depth + 1, sizeof(*ui_arenas));
    if (ui_arena_capacity > old_capacity)
        memset(ui_arenas + old_capacity, 0, (ui_arena_capacity - old_capacity) * sizeof(*ui_arenas));
    ui_scratch *arena = ui_arenas + ui_arena_depth++;
    ui_cell *cells = arena->cells = eng_reserve(arena->cells, &arena->cell_capacity, n->count, sizeof(*cells));
    ui_line *lines = arena->lines = eng_reserve(arena->lines, &arena->line_capacity, n->count, sizeof(*lines));
    memset(cells, 0, n->count * sizeof(*cells));
    memset(lines, 0, n->count * sizeof(*lines));
    unsigned count = 0, num = 0;
    uint32_t clip = s->appearance.overflow ? (uint32_t)(n - ui_nodes) + 1 : n->box.clip;
    for (unsigned i = 0; i < n->count; i++) {
        ui_node *child = ui_child(n, i);
        ui_style *t = &child->style;
        if (t->appearance.visibility == 2) {
            child->placed = false;
            child->box = (ui_layout){0};
            continue;
        }
        if (UI_ABSOLUTE && t->pos.absolute)
            continue;
        ui_cell *c = &cells[count];
        c->node = child;
        for (int j = 0; j < 2; j++) {
            c->margin[j] = ui_sum(j, t->space.margin);
            c->lead[j] = ui_lead(j, t->space.margin);
        }
        c->align = t->item.align == 5 ? s->flex.align : t->item.align;
        c->automatic = ui_size_for(t, b, limit[b]) < 0;
        bool ratio = t->dim.ratio > 0 && ui_size_for(t, a, limit[a]) >= 0;
        float forced = a == 1 && width >= 0 && c->automatic && !ratio && c->align == 3
                           ? ui_clamp(t, 0, width - c->margin[0], width)
                           : -1;
        ui_extent m = ui_measure(child, width, height, forced);
        c->base = ui_nn(ui_resolve(t->item.basis, limit[a], m.v[a]));
        c->main = ui_clamp(t, a, c->base, limit[a]);
        c->cross = m.v[b];
        c->baseline = m.baseline;
        if (stack) {
            float size[] = {m.v[0], m.v[1]}, at[] = {0, 0};
            for (int j = 0; j < 2; j++) {
                result.v[j] = fmaxf(result.v[j], size[j] + c->margin[j]);
                int align = j ? (s->flex.justify ? s->flex.justify : 3) : c->align;
                if (place && align == 3 && ui_size_for(t, j, limit[j]) < 0 &&
                    !(t->dim.ratio > 0 && ui_size_for(t, 1 - j, limit[1 - j]) >= 0))
                    size[j] = ui_clamp(t, j, limit[j] - c->margin[j], limit[j]);
                float extra = limit[j] - size[j] - c->margin[j];
                at[j] = ui_start(s, j) + c->lead[j] + (align == 1 ? extra : align == 2 ? extra / 2 : 0);
            }
            if (place)
                ui_place(child, at[0], at[1], size[0], size[1], clip);
            continue;
        }
        float outer = c->main + c->margin[a];
        if (!num ||
            (UI_WRAP && s->flex.wrap && limit[a] >= 0 && lines[num - 1].main + gap + outer > limit[a])) {
            lines[num++].first = count;
        }
        ui_line *l = lines + num - 1;
        l->main += outer + (count == l->first ? 0 : gap);
        l->end = ++count;
    }
    for (unsigned i = 0; i < num; i++) {
        ui_line *l = lines + i;
        if (limit[a] >= 0)
            ui_flex_line(cells, l, a, limit[a]);
        for (unsigned k = l->first; k < l->end; k++) {
            ui_cell *c = cells + k;
            ui_style *t = &c->node->style;
            if (!a) {
                ui_extent m = ui_measure(c->node, width, height, c->main);
                c->cross = m.v[1];
                c->baseline = m.baseline;
            }
            if (c->automatic && t->dim.ratio > 0) {
                c->cross = ui_clamp(t, b, a ? c->main * t->dim.ratio : c->main / t->dim.ratio, limit[b]);
                c->automatic = false;
            }
            if (!a && c->align == 4) {
                l->ascent = fmaxf(l->ascent, c->baseline + c->lead[1]);
                l->descent = fmaxf(l->descent, c->cross - c->baseline + c->margin[1] - c->lead[1]);
            }
            l->cross = fmaxf(l->cross, c->cross + c->margin[b]);
        }
        l->cross = fmaxf(l->cross, l->ascent + l->descent);
        result.v[a] = fmaxf(result.v[a], l->main);
        result.v[b] += l->cross + (i ? between : 0);
    }
    if (place && num) {
        float extra = fmaxf(0, limit[b] - result.v[b]);
        float cross = ui_distribute(s->flex.content, extra, num, &between);
        for (unsigned i = 0; i < num; i++) {
            ui_line *l = lines + i;
            if (!UI_WRAP || !s->flex.wrap)
                l->cross = limit[b];
            else if (s->flex.content == 6)
                l->cross += extra / num;
            float step = gap,
                  main = ui_distribute(s->flex.justify, limit[a] - l->main, l->end - l->first, &step);
            for (unsigned k = l->first; k < l->end; k++) {
                ui_cell *c = cells + k;
                if (c->automatic && c->align == 3)
                    c->cross = ui_clamp(&c->node->style, b, l->cross - c->margin[b], limit[b]);
                float space = l->cross - c->cross - c->margin[b];
                float shift = c->align == 1         ? space
                              : c->align == 2       ? space / 2
                              : c->align == 4 && !a ? l->ascent - c->baseline - c->lead[b]
                                                    : 0;
                float at[2], size[2];
                size[a] = c->main;
                size[b] = c->cross;
                at[a] = main;
                at[b] = cross + shift;
                if (rtl)
                    at[0] = width - at[0] - size[0] - c->margin[0];
                ui_place(c->node, at[0] + c->lead[0] + n->box.cx, at[1] + c->lead[1] + n->box.cy, size[0],
                         size[1], clip);
                main += c->main + c->margin[a] + step;
            }
            cross += l->cross + between;
        }
    }
    --ui_arena_depth;
    if (UI_ABSOLUTE && place)
        for (unsigned i = 0; i < n->count; i++) {
            ui_node *child = ui_child(n, i);
            ui_style *t = &child->style;
            if (!t->pos.absolute || t->appearance.visibility == 2)
                continue;
            ui_extent m = ui_measure(child, width, height, -1);
            float at[2];
            for (int j = 0; j < 2; j++) {
                float start = ui_resolve(j ? t->pos.top : t->pos.left, limit[j], NAN);
                float end = ui_resolve(j ? t->pos.bottom : t->pos.right, limit[j], NAN);
                float outer = limit[j] - ui_sum(j, t->space.margin);
                if (isfinite(start) && isfinite(end) && ui_size_for(t, j, limit[j]) < 0)
                    m.v[j] = ui_clamp(t, j, outer - start - end, limit[j]);
                at[j] = ui_start(s, j) + ui_lead(j, t->space.margin) +
                        (isfinite(start) ? start
                         : isfinite(end) ? outer - end - m.v[j]
                                         : 0);
            }
            ui_place(child, at[0], at[1], m.v[0], m.v[1], clip);
        }
    return result;
}
static ui_extent ui_measure(ui_node *n, float width, float height, float forced)
{
    for (unsigned i = 0; i < 3; i++) {
        ui_measurement *m = n->cache + i;
        if (m->valid && m->width == width && m->height == height && m->forced == forced)
            return m->result;
    }
    ui_style *s = &n->style;
    float w = forced >= 0 ? forced : ui_size_for(s, 0, width), h = ui_size_for(s, 1, height);
    if (s->dim.ratio > 0) {
        if (w >= 0 && h < 0)
            h = w / s->dim.ratio;
        else if (h >= 0 && w < 0)
            w = h * s->dim.ratio;
    }
    float dx = ui_inset(s, 0), dy = ui_inset(s, 1);
    float cw = w < 0 ? -1 : fmaxf(0, ui_clamp(s, 0, w, width) - dx);
    float ch = h < 0 ? -1 : fmaxf(0, ui_clamp(s, 1, h, height) - dy);
    ui_extent m = {0};
#if UI_TEXT
    if (ui_text_content(n))
        m = ui_text_measure(n, cw);
    else
#endif
#if UI_IMAGE
        if (s->image && n->bitmap)
        m = (ui_extent){{gdk_pixbuf_get_width(n->bitmap), gdk_pixbuf_get_height(n->bitmap)}, 0};
    else
#endif
#if UI_ICON
    if (s->has_icon)
        m = (ui_extent){{ui_icon_size(s), ui_icon_size(s)}, 0};
    else
#endif
        m = ui_flow(n, cw, ch, false);
    if (s->scroll.active) {
        if (w < 0 && width >= 0 && s->scroll.enabled[0])
            w = fminf(width, m.v[0] + dx);
        if (h < 0 && height >= 0 && s->scroll.enabled[1])
            h = fminf(height, m.v[1] + dy);
    }
    m.v[0] = ui_clamp(s, 0, w < 0 ? m.v[0] + dx : w, width);
    m.v[1] = ui_clamp(s, 1, h < 0 ? m.v[1] + dy : h, height);
    m.baseline = ui_text_content(n) ? m.baseline + ui_start(s, 1) : m.v[1];
    n->cache[n->next++ % 3] = (ui_measurement){width, height, forced, m, true};
    return m;
}
static double ui_scroll_by(ui_node *n, int axis, double delta)
{
    ui_layout b = n->box;
    double limit = axis ? b.eh - b.ch : b.ew - b.cw;
#if UI_ROWS
    if (axis && n->row_height > 0)
        limit = n->row_height * n->logical_count - b.ch;
#endif
    double old = n->offset[axis];
    double next = n->style.scroll.enabled[axis] ? fmax(0, fmin(limit, old + delta)) : 0;
    n->offset[axis] = next;
    if (old != next)
        n->cause = "scroll";
#if UI_ROWS
    if (axis && n->row_height > 0 && old != next)
        ui_rows_viewport(n);
#endif
    ui_paint_dirty |= old != next;
    return next - old;
}
static void ui_place(ui_node *n, float x, float y, float w, float h, uint32_t clip)
{
    ui_layout *r = &n->box;
    r->x = x;
    r->y = y;
    if (n->placed && !n->dirty && r->w == w && r->h == h && r->clip == clip) {
#if UI_TEXT
        if (ui_text_content(n))
            ui_text_measure(n, r->cw);
#endif
        return;
    }
    n->placed = true;
    n->dirty = false;
    ui_style *s = &n->style;
    r->w = w;
    r->h = h;
    r->clip = clip;
    r->cx = ui_start(s, 0);
    r->cy = ui_start(s, 1);
    r->cw = fmaxf(0, w - ui_inset(s, 0));
    r->ch = fmaxf(0, h - ui_inset(s, 1));
    r->baseline = h;
    ui_extent m = {0};
#if UI_TEXT
    if (ui_text_content(n)) {
        m = ui_text_measure(n, r->cw);
        r->baseline = r->cy + m.baseline;
    } else
#endif
        m = ui_flow(n, r->cw, r->ch, true);
    r->ew = m.v[0];
    r->eh = m.v[1];
    ui_scroll_by(n, 0, 0);
    ui_scroll_by(n, 1, 0);
}

static int ui_compare(const void *l, const void *r)
{
    const ui_node *a = ui_nodes + *(const uint32_t *)l, *b = ui_nodes + *(const uint32_t *)r;
    return a->order < b->order ? -1 : a->order > b->order;
}
static int ui_z(const void *l, const void *r)
{
    int a = ui_nodes[*(const uint32_t *)l].style.pos.z, b = ui_nodes[*(const uint32_t *)r].style.pos.z;
    return a == b ? ui_compare(l, r) : a < b ? -1 : 1;
}
ENG_API void ui_ranges(const ui_range *ranges, size_t count, const uint32_t *slots, size_t length)
{
    if (ui_fixed)
        return;
    if (length > ui_count)
        return;
    for (size_t i = 0; i < length; i++)
        if (slots[i] >= ui_slot_capacity || !ui_slots[slots[i]])
            return;
    for (size_t i = 0; i < count; i++)
        if (ranges[i].slot >= ui_slot_capacity || !ui_slots[ranges[i].slot])
            return;
    ui_fixed = true;
    ui_end = length;
    ui_children = eng_reserve(ui_children, &ui_child_capacity, ui_count, sizeof(*ui_children));
    for (size_t i = 0; i < length; i++)
        ui_children[i] = ui_slots[slots[i]] - 1;
    for (size_t i = 0; i < count; i++) {
        ui_range r = ranges[i];
        ui_node *n = ui_nodes + ui_slots[r.slot] - 1;
        n->first = r.first;
        n->count = r.count;
    }
}

static void ui_reorder(void)
{
    // Replay sibling edits in issue order. Only the relative order within
    // a parent matters, including for roots under the same window.
    for (size_t i = 0; i < ui_edit_count; i++) {
        ui_node *n = ui_lookup(ui_edits[i].child);
        if (!n)
            continue;
        uint32_t at = 0, to = 0, siblings = 0;
        for (uint32_t j = 0; j < ui_count; j++) {
            ui_node *s = ui_nodes + ui_order[j];
            if (s == n) {
                at = j;
                continue;
            }
            if (s->parent != n->parent)
                continue;
            if (siblings <= ui_edits[i].index)
                to = j;
            siblings++;
        }
        if (!siblings)
            continue;
        bool append = siblings <= ui_edits[i].index;
        if (!append && at < to)
            to--;
        if (append && at > to)
            to++;
        if (at < to)
            memmove(ui_order + at, ui_order + at + 1, (to - at) * sizeof(*ui_order));
        else if (at > to)
            memmove(ui_order + to + 1, ui_order + to, (at - to) * sizeof(*ui_order));
        ui_order[to] = (uint32_t)(n - ui_nodes);
        n->relinked = true;
    }
    if (ui_edit_count)
        for (size_t i = 0; i < ui_count; i++)
            ui_nodes[ui_order[i]].order = i;
    ui_edit_count = 0;
}
static void ui_dynamic_ranges(void)
{
    if (ui_fixed)
        return;
    // Append in command publication order, even when a spawn reuses a low slot.
    size_t kept = 0;
    for (size_t i = 0; i < ui_edit_count; i++) {
        ui_edit e = ui_edits[i];
        if (e.index != UINT32_MAX) {
            ui_edits[kept++] = e;
            continue;
        }
        ui_node *n = ui_lookup(e.child);
        if (n) {
            n->order = ++ui_sequence;
            n->relinked = true;
        }
    }
    ui_edit_count = kept;
#if UI_ROWS
    ui_rows_index();
#endif
    if (!ui_topology_changed && ui_count == ui_previous_nodes)
        return;
    if (ui_count)
        qsort(ui_order, ui_count, sizeof(*ui_order), ui_compare);
    ui_reorder();
    for (size_t i = 0; i < ui_used; i++) {
        ui_node *n = ui_nodes + i;
        if (!n->live)
            continue;
        if (!n->seen) {
            ui_slots[(uint32_t)n->id] = 0;
            ui_free_node(n);
            n->first = ui_free;
            ui_free = i + 1;
            continue;
        }
        n->first = n->count;
        n->count = 0;
    }
    for (size_t i = 0; i < ui_count; i++) {
        ui_node *n = ui_nodes + ui_order[i], *p = ui_lookup(n->parent);
        if (p && !n->style.root)
            p->count++;
    }
    ui_children = eng_reserve(ui_children, &ui_child_capacity, ui_count, sizeof(*ui_children));
    uint32_t end = 0;
    for (size_t i = 0; i < ui_count; i++) {
        ui_node *n = ui_nodes + ui_order[i];
        if (n->first != n->count)
            n->changed = true;
        n->first = end;
        end += n->count;
        n->count = 0;
    }
    for (size_t i = 0; i < ui_count; i++) {
        ui_node *n = ui_nodes + ui_order[i], *p = ui_lookup(n->parent);
        if (p && !n->style.root)
            ui_children[p->first + p->count++] = ui_order[i];
    }
    ui_end = end;
#if UI_ROWS
    ui_rows_order();
#endif
}
static void ui_commit(eng_window *, uint32_t *, size_t);
static uint64_t ui_paint_order;
static void ui_rehit(eng_window *);
ENG_API void ui_finish(bool measure_only)
{
    bool interaction = ui_pending;
    ui_state_only = interaction && !ui_snapshot && !(eng_dirty & 1024u);
    if (!measure_only)
        ui_pending = false;
    ui_paint_order = 0;
    static size_t previous_count;
    ui_paint_dirty = interaction || previous_count != ui_count || (eng_dirty & 1024u) || ui_edit_count;
    previous_count = ui_count;
    ++ui_revision;
    bool prepare = ui_snapshot || interaction || !(eng_dirty & 1024u);
    if (ui_snapshot)
        ui_dynamic_ranges();
    uint32_t end = ui_end;
    for (size_t i = 0; i < eng_window_count; i++) {
        eng_window *window = eng_windows + i;
        unsigned roots = 0;
        for (size_t j = 0; j < ui_count; j++) {
            ui_node *n = ui_nodes + ui_order[j];
            if (!n->style.root || n->parent != window->id)
                continue;
            if (prepare)
                ui_prepare(n, (ui_font){.size = 16, .weight = 400}, (ui_paint){255, 255, 255, 255}, false);
            float scale = eng_virtual ? 1 : window->ui_scale;
            ui_place(n, 0, 0, window->size.pixel_width / scale, window->size.pixel_height / scale, 0);
            ui_children[end + roots++] = ui_order[j];
        }
        if (measure_only)
            continue;
        ui_commit(window, roots ? ui_children + end : NULL, roots);
#if UI_ATK
        ui_access_update(window);
#endif
        if (roots > 1)
            qsort(ui_children + end, roots, sizeof(uint32_t), ui_z);
        if (!eng_virtual && (ui_paint_dirty || !window->ui))
            ui_rebuild(window, roots ? ui_children + end : NULL, roots);
        ui_rehit(window);
    }
    ui_snapshot = false;
}
