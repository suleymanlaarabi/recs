// The UI snapshot is keyed by the full entity handle. Child ranges use slots
// only until the next publication. Layout and GPU storage survive row moves.
#include <pango/pangocairo.h>
#include <cairo.h>
#include <glib.h>
#include <gdk-pixbuf/gdk-pixbuf.h>
#include <sys/stat.h>

typedef struct {
    float v[2], baseline;
} ui_extent;
typedef struct {
    float width, height, forced;
    ui_extent result;
    bool valid;
} ui_measurement;
typedef struct {
    char *value, *preedit;
    PangoLayout *preview;
    int anchor, cursor, composing;
    float pan;
    bool active;
    GQueue undo, redo;
} ui_editor;
typedef struct {
    const ui_theme *theme;
    ui_font font, explicit_font;
    ui_paint color, explicit_color;
    bool has_explicit_color, disabled;
} ui_inherited;

typedef struct {
    uint64_t revision;
    size_t first, end, depth;
    float x, y;
    uint32_t clip;
} ui_slice;

typedef struct {
    ui_editor *editor;
    uint64_t id, parent, order;
    ui_style style, authored, previous;
    const char *cause;
    ui_font font;
    ui_paint color;
    ui_inherited inherited;
    ui_theme *theme;
    char *strings[9];
    size_t lengths[9];
    // A tab in the band of its Tabs. On the Tabs, the size of the band.
    float split, tab_start, tab_top, tab_width, tab_height;
    uint64_t selected_option;
    uint32_t widget_index, option_count;
    bool widget_hidden, widget_selected, widget_open, widget_initialized, widget_cascade;
    bool option_keys_dirty, option_label_dirty;
    uint64_t field_owner;
    float focus_width, focus_offset;
    bool invalid;
    float screen_x, screen_y;
    double offset[2];
    double row_height;
    size_t logical_count, rank, group;
    bool disabled, hover, pressed, focused, interactive, state_dirty;
    ui_paint outline;
    uint64_t paint_order, window, committed;
    uint32_t first, count, hit_leaf;
    bool live, seen, dirty, placed, changed, relinked, queued, refreshed, result_queued, paint_queued;
    ui_layout box;
    ui_slice paint;
    ui_measurement cache[3];
    unsigned next;
    PangoLayout *paragraph, *natural, *constrained[2];
    int widths[2];
    unsigned replace;
    int line_width;
    unsigned font_revision;
    bool reshape;
    GdkPixbuf *bitmap;
    int64_t stamp;

} ui_node;

static ui_node *ui_nodes;
static ui_theme ui_default_theme;
// Only a four-byte locator is indexed by the world slot. The retained
// records stay dense even when the window overlays a large 3D world.
static uint32_t *ui_slots, ui_free;
static size_t ui_slot_capacity, ui_used;
static uint32_t *ui_children, *ui_order;
static size_t ui_capacity, ui_count, ui_order_capacity, ui_child_capacity;
static uint64_t ui_sequence, ui_revision;
static bool ui_snapshot, ui_fixed, ui_topology_changed, ui_sparse, ui_started, ui_structural;
static bool ui_geometry_dirty, ui_environment_dirty, ui_access_dirty, ui_snapshot_registration;
static uint64_t *ui_states, *ui_paints;
static size_t ui_state_count, ui_state_capacity, ui_paint_count, ui_paint_capacity;
static uint32_t *ui_roots;
// One plus the next root of the same window, by position in `ui_roots`.
static uint32_t *ui_root_links;
static size_t ui_root_link_capacity;
static size_t ui_root_count, ui_root_capacity;
static uint64_t *ui_deltas, *ui_results;
static size_t ui_delta_count, ui_delta_read, ui_delta_capacity;
static size_t ui_result_count, ui_result_read, ui_result_capacity;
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
    ui_mark_structure();
}
static void ui_rebuild(eng_window *, uint32_t *, size_t);
static bool ui_patch_view(eng_window *);
static void ui_edit_update(eng_window *);
static void ui_edit_value_changed(ui_node *);
static float ui_nn(float x)
{
    return isfinite(x) && x > 0 ? x : 0;
}
static float ui_slider_thumb(float width, float height)
{
    return fminf(20, fminf(width, height));
}
static float ui_slider_fraction(ui_control control)
{
    return control.max > control.min
        ? fminf(1, fmaxf(0, (control.value - control.min) / (control.max - control.min))) : 0;
}
static ui_node *ui_child(const ui_node *, unsigned);
static bool ui_text_content(const ui_node *n)
{
    unsigned role = n->style.control.role;
    if (!n->style.text)
        return false;
    if (role != 1 && role != 2)
        return true;
    for (unsigned i = 0; i < n->count; i++)
        if (!ui_child(n, i)->authored.control.overlay)
            return false;
    return true;
}
static float ui_icon_size(const ui_style *s)
{
    return s->has_icon ? ui_nn(s->icon_size) : 0;
}
// An icon before the text of the same node takes its place in the padding.
static bool ui_leading_icon(const ui_node *n)
{
    return UI_ICON && UI_TEXT && n->style.icon && n->lengths[0] && ui_text_content(n);
}
enum { UI_LEADING_GAP = 6 };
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
    for (size_t i = 0; i < sizeof(n->strings) / sizeof(n->strings[0]); i++)
        free(n->strings[i]);
    free(n->theme);
    if (UI_TEXT) {
    if (UI_EDIT) {
    if (n->editor) {
        g_clear_object(&n->editor->preview);
        g_free(n->editor->value);
        g_free(n->editor->preedit);
        g_queue_clear_full(&n->editor->undo, g_free);
        g_queue_clear_full(&n->editor->redo, g_free);
        g_free(n->editor);
    }
    }
    if (n->natural)
        g_object_unref(n->natural);
    for (int i = 0; i < 2; i++)
        if (n->constrained[i])
            g_object_unref(n->constrained[i]);
    }
    if (UI_IMAGE) {
    if (n->bitmap)
        g_object_unref(n->bitmap);
    }
    *n = (ui_node){0};
}
static void ui_input_shutdown(void);
static bool ui_pending;
static bool ui_widget_layout_pending, ui_measuring;
static bool ui_widget_poll(void);
static void ui_rows_shutdown(void);
static void ui_rows_index(void);
static void ui_rows_order(void);
static void ui_rows_viewport(ui_node *);
static void ui_scratch_release(void);
static void ui_shutdown(void)
{
    ui_input_shutdown();
    ui_scratch_release();
    if (UI_ROWS) {
    ui_rows_shutdown();
    }
    for (size_t i = 0; i < ui_used; i++)
        if (ui_nodes[i].live)
            ui_free_node(ui_nodes + i);
    free(ui_slots);
    free(ui_edits);
    free(ui_nodes);
    free(ui_children);
    free(ui_order);
    free(ui_deltas);
    free(ui_results);
    free(ui_roots);
    free(ui_root_links);
    free(ui_states);
    free(ui_paints);
}
ENG_API void ui_begin(void)
{
    ui_snapshot = !ui_started || ui_structural;
    ui_started = true;
    ui_structural = false;
    ui_delta_read = 0;
    if (!ui_snapshot)
        return;
    ui_delta_count = 0;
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
ENG_API float ui_table_extent(uint64_t id)
{
    ui_node *owner = ui_lookup(id);
    const ui_theme *theme = owner ? (owner->authored.theme ? owner->theme : owner->inherited.theme) : NULL;
    float height = (theme ? theme : &ui_default_theme)->metrics.control_height;
    return ui_nn(height) > 0 ? height : 40;
}
ENG_API bool ui_contains(uint64_t id)
{
    return ui_lookup(id) || eng_find_window(id);
}
ENG_API bool ui_full(void)
{
    return ui_snapshot;
}
ENG_API void ui_mark_structure(void)
{
    ui_structural = true;
    eng_dirty |= 512u;
}
ENG_API void ui_mark_delta(uint64_t id)
{
    ui_node *n = ui_lookup(id);
    if (!n || n->queued)
        return;
    n->queued = true;
    ui_deltas = eng_reserve(ui_deltas, &ui_delta_capacity, ui_delta_count + 1, sizeof(*ui_deltas));
    ui_deltas[ui_delta_count++] = id;
    eng_dirty |= 512u;
}
ENG_API uint64_t ui_delta(void)
{
    while (ui_delta_read < ui_delta_count) {
        uint64_t id = ui_deltas[ui_delta_read++];
        ui_node *n = ui_lookup(id);
        if (n) {
            n->queued = false;
            n->refreshed = true;
            return id + 1;
        }
    }
    return 0;
}
ENG_API uint64_t ui_delta_parent(uint64_t id)
{
    ui_node *n = ui_lookup(id);
    return n ? n->parent : id;
}
static void ui_queue_result(ui_node *n)
{
    if (!UI_RESULTS || n->result_queued)
        return;
    n->result_queued = true;
    ui_results = eng_reserve(ui_results, &ui_result_capacity, ui_result_count + 1, sizeof(*ui_results));
    ui_results[ui_result_count++] = n->id;
}
// The window that last indexed a node. Hierarchy edits take a snapshot, which
// refreshes every window, so the link holds between commits.
static eng_window *ui_committed_window(ui_node *n)
{
    return n->committed ? eng_find_window(n->window) : NULL;
}
static void ui_dirty_geometry(ui_node *n)
{
    if (ui_geometry_dirty)
        return;
    eng_window *window = ui_committed_window(n);
    if (window)
        window->ui_geometry = true;
    else
        ui_geometry_dirty = true;
}
static void ui_queue_paint(ui_node *n)
{
    if (n->paint_queued)
        return;
    n->paint_queued = true;
    ui_paints = eng_reserve(ui_paints, &ui_paint_capacity, ui_paint_count + 1, sizeof(*ui_paints));
    ui_paints[ui_paint_count++] = n->id;
    eng_window *window = ui_committed_window(n);
    if (window)
        window->ui_paint = true;
    else
        ui_geometry_dirty = true;
}
static void ui_queue_state(ui_node *n)
{
    if (n->state_dirty)
        return;
    n->state_dirty = true;
    ui_states = eng_reserve(ui_states, &ui_state_capacity, ui_state_count + 1, sizeof(*ui_states));
    ui_states[ui_state_count++] = n->id;
}
ENG_API uint64_t ui_next_result(void)
{
    if (ui_result_read < ui_result_count) {
        uint64_t id = ui_results[ui_result_read++];
        ui_node *n = ui_lookup(id);
        if (n)
            n->result_queued = false;
        return id + 1;
    }
    ui_result_count = ui_result_read = 0;
    return 0;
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
    if (n->live && n->id != id) {
        if (n->placed)
            ui_queue_result(n);
        ui_free_node(n);
    }
    if (n->seen && ui_snapshot)
        eng_error("a UI node cannot have multiple parents");
    if (!n->live || n->parent != parent) {
        ui_topology_changed = true;
        n->order = n->live || ui_revision ? ++ui_sequence : slot;
        if (n->order > ui_sequence)
            ui_sequence = n->order;
        n->relinked = true;
        if (UI_WIDGETS) {
        n->widget_hidden = n->widget_selected = false;
        }
    }
    n->live = n->seen = true;
    n->id = id;
    n->parent = parent;
    n->authored = (ui_style){0};
    n->queued = false;
    n->refreshed = true;
    if (!ui_snapshot)
        return &n->authored;
    n->field_owner = 0;
    n->invalid = false;
    ui_order = eng_reserve(ui_order, &ui_order_capacity, ui_count + 1, sizeof(*ui_order));
    ui_order[ui_count++] = ui_slots[slot] - 1;
    return &n->authored;
}
ENG_API ui_style *ui_get(uint64_t id)
{
    ui_node *n = ui_lookup(id);
    return n ? &n->authored : NULL;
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
        if (k >= 3)
            return str;
        n->changed = true;
        if (UI_EDIT) {
        if (!k && n->editor && n->editor->active)
            ui_edit_value_changed(n);
        }
        if (UI_TEXT) {
        n->reshape = true;
        }
        if (UI_IMAGE) {
        n->stamp = -1;
        }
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
static int64_t ui_stamp(const char *path)
{
    struct stat s;
    return stat(path, &s) == 0 ? (int64_t)s.st_mtime * 1000000000 + s.st_mtim.tv_nsec : 0;
}
ENG_API bool ui_poll(void)
{
    if (UI_WIDGETS) {
    if (ui_widget_poll())
        return true;
    }
    if (ui_pending)
        return true;
    if (UI_IMAGE || UI_TEXT) {
    static uint64_t last;
    uint64_t now = SDL_GetTicks();
    if (now - last < 500)
        return false;
    last = now;
    if (UI_TEXT) {
    static unsigned serial;
    unsigned next = pango_font_map_get_serial(pango_cairo_font_map_get_default());
    if (serial && serial != next) {
        serial = next;
        ui_environment_dirty = true;
        return true;
    }
    serial = next;
    }
    if (UI_IMAGE) {
    for (size_t i = 0; i < ui_count; i++) {
        ui_node *n = ui_nodes + ui_order[i];
        if (n->style.image && ui_stamp(n->strings[0]) != n->stamp) {
            ui_queue_state(n);
            return true;
        }
    }
    }
    }
    return false;
}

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
    PangoLayout *p = n->paragraph = n->natural;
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
// Measures the text at a width. Only a placement chooses what is drawn: an
// ancestor may try other widths and then leave the node where it is.
static ui_extent ui_text_measure(ui_node *n, float width, bool place)
{
    int key = width < 0 || (!n->style.flex.wrap && !n->style.ellipsis)
                  ? -1
                  : (int)fminf(width * PANGO_SCALE, INT_MAX / 2);
    PangoLayout *p = n->natural;
    if (key >= 0) {
        unsigned i = 0;
        while (i < 2 && (!n->constrained[i] || n->widths[i] != key))
            i++;
        if (i == 2) {
            i = n->replace++ % 2;
            if (n->constrained[i] && n->constrained[i] == n->paragraph)
                i ^= 1;
            g_clear_object(&n->constrained[i]);
            n->widths[i] = key;
            n->constrained[i] = pango_layout_copy(n->natural);
            pango_layout_set_width(n->constrained[i], key);
        }
        p = n->constrained[i];
    }
    if (place) {
        n->line_width = key;
        n->paragraph = p;
    }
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

static ui_node *ui_child(const ui_node *n, unsigned i)
{
    return ui_nodes + ui_children[n->first + i];
}
static double ui_translation(ui_node *n, unsigned axis)
{
    if (UI_ROWS) {
    if (axis && n->row_height > 0)
        return 0;
    }
    return n->offset[axis];
}
enum {
    UI_LOOK_TEXT, UI_LOOK_HEADING, UI_LOOK_PANEL, UI_LOOK_BUTTON, UI_LOOK_INPUT,
    UI_LOOK_TOGGLE, UI_LOOK_SLIDER, UI_LOOK_BADGE, UI_LOOK_PROGRESS,
    UI_LOOK_SEPARATOR, UI_LOOK_ICON, UI_LOOK_PANEL_ACTIONS, UI_LOOK_FIELD,
    UI_LOOK_FIELD_LABEL, UI_LOOK_FIELD_DESCRIPTION, UI_LOOK_FIELD_ERROR, UI_LOOK_ICON_BUTTON, UI_LOOK_SWITCH, UI_LOOK_SWATCH
};

ENG_API void ui_set_theme(uint64_t id, bool builtin, const void *palette,
                          const ui_typography *typography, const void *metrics,
                          const void *recipes, const char *family, size_t length)
{
    ui_theme *theme = &ui_default_theme;
    if (!builtin) {
        ui_node *n = ui_lookup(id);
        if (!n)
            return;
        if (!n->theme) {
            n->theme = malloc(sizeof(*n->theme));
            if (!n->theme)
                eng_error("UI theme allocation failed");
        }
        theme = n->theme;
        n->authored.theme = true;
    }
    memcpy(&theme->palette, palette, sizeof(theme->palette));
    theme->typography = *typography;
    theme->typography.family = builtin ? "sans-serif" : ui_string(id, 4, family, length);
    memcpy(&theme->metrics, metrics, sizeof(theme->metrics));
    memcpy(&theme->recipes, recipes, sizeof(theme->recipes));
}

static ui_node *ui_widget_ancestor(ui_node *, unsigned);
enum {
    UI_WIDGET_NONE, UI_WIDGET_MODAL, UI_WIDGET_MODAL_TITLE, UI_WIDGET_TOOLTIP, UI_WIDGET_MENU,
    UI_WIDGET_MENU_ITEM, UI_WIDGET_SELECT, UI_WIDGET_SELECT_TRIGGER, UI_WIDGET_SELECT_POPUP,
    UI_WIDGET_OPTION, UI_WIDGET_TABS, UI_WIDGET_TAB, UI_WIDGET_TAB_TRIGGER, UI_WIDGET_TAB_CONTENT,
    UI_WIDGET_SPLIT, UI_WIDGET_SPLIT_HANDLE, UI_WIDGET_TREE, UI_WIDGET_TREE_ITEM,
    UI_WIDGET_TREE_TRIGGER, UI_WIDGET_TREE_CONTENT, UI_WIDGET_TABLE, UI_WIDGET_TABLE_ROW
};
static const ui_recipe *ui_tabs_recipes(const ui_theme *theme, const ui_node *tabs)
{
    return theme->recipes.tabs + (tabs && tabs->authored.widget.variant ? 2 : 0);
}
static const ui_recipe *ui_get_recipe(const ui_theme *theme, ui_node *n)
{
    const ui_style *style = &n->style;
    const ui_recipes *styles = &theme->recipes;
    if (UI_WIDGETS) {
    switch (style->widget.kind) {
    case UI_WIDGET_MODAL: return &styles->modal;
    case UI_WIDGET_MENU:
    case UI_WIDGET_SELECT_POPUP: return &styles->menu;
    case UI_WIDGET_TOOLTIP: return &styles->tooltip;
    case UI_WIDGET_SPLIT_HANDLE: return &styles->divider;
    case UI_WIDGET_TABLE_ROW: return &styles->row;
    case UI_WIDGET_TAB_TRIGGER: return ui_tabs_recipes(theme, ui_widget_ancestor(n, UI_WIDGET_TABS)) + 1;
    default: break;
    }
    }
    ui_look look = style->look;
    switch (look.kind) {
    case UI_LOOK_PANEL: return &styles->panel;
    case UI_LOOK_ICON_BUTTON:
    case UI_LOOK_BUTTON: return &styles->button[look.variant < 4 ? look.variant : 0];
    case UI_LOOK_INPUT: return &styles->input;
    case UI_LOOK_TOGGLE: return &styles->checkbox;
    case UI_LOOK_SWITCH: return &styles->toggle;
    case UI_LOOK_SWATCH: return &styles->swatch;
    case UI_LOOK_SLIDER: return &styles->slider;
    case UI_LOOK_BADGE: return &styles->badge[look.status < 4 ? look.status : 0];
    case UI_LOOK_PROGRESS: return &styles->progress;
    case UI_LOOK_SEPARATOR: return &styles->separator;
    default: return NULL;
    }
}

static void ui_recipe_base_apply(ui_style *s, const ui_recipe_base *base, const ui_theme *theme)
{
    if (!s->has_background)
        s->bg = base->background;
    if (!s->has_color && base->color.a) {
        s->fg = base->color;
        s->has_color = true;
    }
    if (!s->has_border)
        s->border = base->border;
    if (!s->has_shadow)
        s->shadow = base->shadow;
    if (!s->has_radius)
        s->radius = (ui_edges){{base->radius, base->radius, base->radius, base->radius}};
    if (!(s->explicit_geometry & 1) && !s->dim.height.unit) {
        float height = s->look.density ? theme->metrics.compact_height : base->height;
        if (height > 0)
            s->dim.height = (ui_length){height, 1};
    }
    if (!(s->explicit_geometry & 2) && !memcmp(&s->space.padding, &(ui_edges){0}, sizeof(ui_edges))) {
        s->space.padding = base->padding;
        if (s->look.density) {
            float reduce = (base->height - theme->metrics.compact_height) * 0.5f;
            s->space.padding.v[0] -= reduce;
            s->space.padding.v[2] -= reduce;
        }
    }
    if (!(s->explicit_geometry & 4) && !s->flex.gap[0] && !s->flex.gap[1])
        s->flex.gap[0] = s->flex.gap[1] = base->gap;
}


static void ui_clear_layout(ui_node *node)
{
    if (!node->placed)
        return;
    node->placed = false;
    node->box = (ui_layout){0};
    ui_queue_result(node);
    ui_dirty_geometry(node);
    for (unsigned i = 0; i < node->count; i++)
        ui_clear_layout(ui_child(node, i));
}

static void ui_font_overlay(ui_font *font, ui_font local)
{
    if (ui_nn(local.size))
        font->size = local.size;
    if (local.weight)
        font->weight = local.weight;
    if (ui_nn(local.height))
        font->height = local.height;
    if (local.family && *local.family)
        font->family = local.family;
    if (local.language && *local.language)
        font->language = local.language;
    if (local.direction)
        font->direction = local.direction;
    // A large text whose lines have no height of their own must not overlap.
    if (ui_nn(local.size) && !ui_nn(local.height))
        font->height = fmaxf(font->height, local.size * 1.25f);
}

static void ui_paint_override(ui_node *n, ui_state state)
{
    ui_style *s = &n->style;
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

static ui_node *ui_widget_child(const ui_node *, unsigned);

static void ui_field_parts(ui_node *n)
{
    ui_node *control = NULL;
    for (unsigned i = 0; i < n->count; i++) {
        ui_node *child = ui_child(n, i);
        unsigned kind = child->authored.look.kind;
        if (kind >= UI_LOOK_FIELD_LABEL && kind <= UI_LOOK_FIELD_ERROR) {
            unsigned part = 5 + kind - UI_LOOK_FIELD_LABEL;
            ui_string(child->id, 0, n->strings[part], n->lengths[part]);
            continue;
        }
        if (UI_WIDGETS) {
        if (child->authored.widget.kind == UI_WIDGET_SELECT)
            child = ui_widget_child(child, UI_WIDGET_SELECT_TRIGGER);
        }
        unsigned role = child ? child->authored.control.role : 0;
        if (!role || role > 4 || control)
            eng_error("a Field requires exactly one control");
        control = child;
    }
    if (!control)
        eng_error("a Field requires exactly one control");
    bool invalid = n->lengths[7] != 0;
    if (control->field_owner != n->id + 1 || control->invalid != invalid) {
        control->field_owner = n->id + 1;
        control->invalid = invalid;
        ui_access_dirty = true;
        ui_queue_state(control);
    }
}

static ui_extent ui_measure(ui_node *, float, float, float);
static void ui_place(ui_node *, float, float, float, float, uint32_t);
static void ui_widget_prepare(ui_node *);
static void ui_widget_import_option(ui_node *);
static bool ui_widget_flow(ui_node *, float, float, bool, ui_extent *);
static void ui_widget_position(ui_node *, float *, float *, float, float);
static void ui_select_popup_box(ui_node *, float[2], ui_extent *);
static bool ui_prepare(ui_node *n, ui_inherited inherited, bool retheme)
{
    ui_style *s = &n->style;
    n->state_dirty = false;
    n->inherited = inherited;
    ui_font prior_font = n->font;
    bool prior_disabled = n->disabled;
    bool refreshed = n->refreshed;
    ui_access_dirty |= refreshed;
    // Imports leave the previous computed style available to sparse layout.
    *s = n->authored;
    retheme |= refreshed && (s->theme || n->previous.theme);
    const ui_theme *theme = s->theme ? n->theme : inherited.theme;
    const ui_typography *typography = &theme->typography;
    ui_font font = inherited.font;
    if (s->theme) {
        font = (ui_font){.size = typography->body_size, .weight = typography->body_weight,
                        .height = typography->body_line_height, .family = typography->family};
        ui_font_overlay(&font, inherited.explicit_font);
        inherited.color = inherited.has_explicit_color ? inherited.explicit_color : theme->palette.text;
        inherited.theme = theme;
    }
    ui_font_overlay(&inherited.explicit_font, s->font);
    if (UI_WIDGETS) {
    ui_widget_prepare(n);
    }
    const ui_recipe *recipe = ui_get_recipe(theme, n);
    if (s->has_color) {
        inherited.has_explicit_color = true;
        inherited.explicit_color = s->fg;
    }
    if (s->field && (refreshed || ui_snapshot))
        ui_field_parts(n);
    if (s->look.kind >= UI_LOOK_FIELD_LABEL && s->look.kind <= UI_LOOK_FIELD_ERROR) {
        if (!n->lengths[0])
            s->appearance.visibility = 2;
        if (!s->has_color && s->look.kind != UI_LOOK_FIELD_LABEL) {
            s->fg = s->look.kind == UI_LOOK_FIELD_ERROR ? theme->palette.danger : theme->palette.muted;
            s->has_color = true;
        }
    }
    if (s->root && !s->has_background)
        s->bg = theme->palette.canvas;
    if (recipe)
        ui_recipe_base_apply(s, &recipe->base, theme);
    if (!s->has_color && !inherited.has_explicit_color && s->look.tone) {
        s->fg = theme->palette.muted;
        s->has_color = true;
    }
    if (UI_ICON) {
    if (s->has_icon)
        s->icon_size = s->font.size > 0 ? s->font.size : theme->metrics.icon_size;
    }
    if (s->look.kind == UI_LOOK_FIELD && !(s->explicit_geometry & 4))
        s->flex.gap[0] = s->flex.gap[1] = theme->metrics.gap * 0.5f;
    if (s->look.kind == UI_LOOK_ICON_BUTTON && (!s->control.name || !*s->control.name))
        eng_error("an IconButton requires an accessible name");
    if (s->look.kind == UI_LOOK_PANEL_ACTIONS && !(s->explicit_geometry & 4))
        s->flex.gap[0] = s->flex.gap[1] = theme->metrics.gap;
    if (s->look.kind == UI_LOOK_HEADING) {
        bool section = s->look.level == 1;
        font.size = section ? typography->section_size : typography->title_size;
        font.weight = section ? typography->section_weight : typography->title_weight;
        font.height = section ? typography->section_line_height : typography->title_line_height;
    } else if (s->look.kind == UI_LOOK_BUTTON || s->look.kind == UI_LOOK_ICON_BUTTON) {
        font.weight = typography->section_weight;
    } else if (s->look.kind == UI_LOOK_BADGE || s->look.kind == UI_LOOK_FIELD_DESCRIPTION ||
               s->look.kind == UI_LOOK_FIELD_ERROR) {
        font.size = typography->caption_size;
        font.weight = typography->caption_weight;
        font.height = typography->caption_line_height;
    }
    if (recipe)
        ui_font_overlay(&font, (ui_font){.size = recipe->base.font.size,
                                        .weight = recipe->base.font.weight,
                                        .height = recipe->base.font.line_height});
    ui_font_overlay(&font, inherited.explicit_font);
    inherited.font = font;
    if (font.direction == 3)
        font.direction = 0;
    n->disabled = inherited.disabled || s->control.disabled;
    if (n->disabled)
        n->hover = n->pressed = n->focused = false;
    ui_paint prior_outline = n->outline, prior_color = n->color;
    float prior_focus_width = n->focus_width, prior_focus_offset = n->focus_offset;
    n->focus_width = ui_nn(theme->metrics.focus_width);
    n->focus_offset = ui_nn(theme->metrics.focus_offset);
    n->outline = n->focused ? theme->palette.focus : (ui_paint){0};
    if (s->control.checked || (UI_WIDGETS && n->widget_selected)) {
        if (UI_WIDGETS) {
        if (n->widget_selected && s->widget.kind != UI_WIDGET_TAB) {
            s->bg = theme->palette.raised;
            s->border.color = theme->palette.accent;
        }
        }
        if (recipe)
            ui_paint_override(n, recipe->checked);
        ui_paint_override(n, s->states[4]);
    }
    if (n->invalid) {
        s->border.color = theme->palette.danger;
        if (recipe)
            ui_paint_override(n, recipe->invalid);
        ui_paint_override(n, s->states[5]);
    }
    bool active[] = {n->hover, n->focused, n->pressed, n->disabled};
    const ui_state *states[] = {recipe ? &recipe->hover : NULL, recipe ? &recipe->focus_visible : NULL,
                                recipe ? &recipe->pressed : NULL, recipe ? &recipe->disabled : NULL};
    for (unsigned i = 0; i < 4; i++) {
        if (!active[i])
            continue;
        // What is chosen keeps its color under the mouse.
        bool chosen = (s->control.checked || (UI_WIDGETS && n->widget_selected)) && recipe && (recipe->checked.mask & 1) && (i == 0 || i == 2);
        if (states[i] && !chosen)
            ui_paint_override(n, *states[i]);
        ui_paint_override(n, s->states[i]);
    }
    n->color = s->has_color ? s->fg : inherited.color;
    if (ui_leading_icon(n)) {
        if (!(s->font.size > 0))
            s->icon_size = font.size + 2;
        s->space.padding.v[font.direction == 2 ? 1 : 3] += ui_icon_size(s) + UI_LEADING_GAP;
    }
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
    if (UI_ICON) {
    n->changed |= ui_icon_size(s) != ui_icon_size(old);
    }
    if (UI_TEXT) {
    if (memcmp(&n->font, &font, sizeof(font)) || s->lines != old->lines || s->align != old->align ||
        s->ellipsis != old->ellipsis || s->flex.wrap != old->flex.wrap)
        n->reshape = true;
    }
    n->font = font;
    if (UI_TEXT) {
    if (ui_text_content(n))
        ui_shape(n);
    }
    if (UI_IMAGE) {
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
    }
    bool color_changed = memcmp(&prior_color, &n->color, sizeof(ui_paint)) != 0;
    bool paint_changed = retheme || n->changed || parent_changed || memcmp(s, old, sizeof(*s)) || color_changed ||
                         (n->outline.a && (n->focus_width != prior_focus_width || n->focus_offset != prior_focus_offset)) ||
                         memcmp(&prior_outline, &n->outline, sizeof(ui_paint));
    if (prior_disabled != n->disabled || s->pos.z != old->pos.z ||
                         s->appearance.visibility != old->appearance.visibility ||
                         (!s->appearance.opacity != !old->appearance.opacity) ||
                         s->control.hit != old->control.hit || s->control.modal != old->control.modal ||
                         s->control.overlay != old->control.overlay || s->control.role != old->control.role)
        ui_dirty_geometry(n);
    if (paint_changed)
        ui_queue_paint(n);
    if (n->relinked)
        n->cause = "hierarchy";
    else if (parent_changed)
        n->cause = "size or placement";
    else if (n->changed)
        n->cause = "content or layout";
    else if (paint_changed)
        n->cause = "paint";
    n->previous = *s;
    n->refreshed = false;
    n->dirty = n->changed;
    n->changed = n->relinked = false;
    bool inherit_changed = !ui_sparse || retheme || color_changed || prior_disabled != n->disabled ||
                           memcmp(&prior_font, &font, sizeof(font)) ||
                           (refreshed && (s->theme || s->field || s->widget.kind));
    if (UI_WIDGETS) {
    inherit_changed |= n->widget_cascade;
    n->widget_cascade = false;
    }
    if (inherit_changed) {
        inherited.color = n->color;
        inherited.disabled = n->disabled;
        for (unsigned i = 0; i < n->count; i++)
            n->dirty |= ui_prepare(ui_child(n, i), inherited, retheme);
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
    if (UI_WIDGETS) {
    ui_extent widget;
    if (ui_widget_flow(n, width, height, place, &widget))
        return widget;
    }
    if (UI_ROWS) {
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
    }
    if (s->scroll.active) {
        ui_extent extent = {0};
        if (n->count > 1)
            eng_error("Scroll requires a single content child");
        if (!n->count)
            return extent;
        ui_node *child = ui_child(n, 0);
        ui_style *t = &child->style;
        if (t->appearance.visibility == 2) {
            if (place)
                ui_clear_layout(child);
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
            if (place)
                ui_clear_layout(child);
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
        // Without a width, a box takes that of its content, up to the room it has: its text wraps.
        if (a == 1 && forced < 0 && width >= 0 && c->automatic && !ratio && m.v[0] + c->margin[0] > width)
            m = ui_measure(child, width, height, ui_clamp(t, 0, fmaxf(0, width - c->margin[0]), width));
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
            float measure_height = height;
            if (UI_WIDGETS) {
            if (t->widget.kind == UI_WIDGET_SELECT_POPUP)
                measure_height = -1;
            }
            ui_extent m = ui_measure(child, width, measure_height, -1);
            float room = width - ui_sum(0, t->space.margin) - ui_nn(ui_resolve(t->pos.left, width, 0)) - ui_nn(ui_resolve(t->pos.right, width, 0));
            if (width >= 0 && t->widget.kind != UI_WIDGET_SELECT_POPUP && ui_size_for(t, 0, width) < 0 && !(t->dim.ratio > 0) && m.v[0] > room)
                m = ui_measure(child, width, measure_height, ui_clamp(t, 0, fmaxf(0, room), width));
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
            if (UI_WIDGETS) {
            if (t->widget.kind == UI_WIDGET_SELECT_POPUP)
                ui_select_popup_box(n, at, &m);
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
    if ((UI_TEXT) && (ui_text_content(n)))
        m = ui_text_measure(n, cw, false);
    else
        if ((UI_IMAGE) && (s->image && n->bitmap))
        m = (ui_extent){{gdk_pixbuf_get_width(n->bitmap), gdk_pixbuf_get_height(n->bitmap)}, 0};
    else
    if ((UI_ICON) && (s->has_icon))
        m = (ui_extent){{ui_icon_size(s), ui_icon_size(s)}, 0};
    else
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
    if (UI_ROWS) {
    if (axis && n->row_height > 0)
        limit = n->row_height * n->logical_count - b.ch;
    }
    double old = n->offset[axis];
    double next = n->style.scroll.enabled[axis] ? fmax(0, fmin(limit, old + delta)) : 0;
    n->offset[axis] = next;
    if (old != next)
        n->cause = "scroll";
    if (UI_ROWS) {
    if (axis && n->row_height > 0 && old != next)
        ui_rows_viewport(n);
    }
    if (old != next)
        ui_dirty_geometry(n);
    return next - old;
}
static float ui_label_offset(const ui_style *style, float height, float text_height)
{
    const bool field = style->control.role == 4 && style->lines == 1;
    if (style->look.kind != UI_LOOK_BUTTON && !field) return 0;
    return fmaxf(0, height - text_height) * 0.5f;
}

static void ui_place(ui_node *n, float x, float y, float w, float h, uint32_t clip)
{
    if (UI_WIDGETS) {
    ui_widget_position(n, &x, &y, w, h);
    }
    ui_layout *r = &n->box;
    ui_layout previous = *r;
    r->x = x;
    r->y = y;
    if (n->placed && !n->dirty && r->w == w && r->h == h && r->clip == clip) {
        if (UI_TEXT) {
        if (ui_text_content(n))
            ui_text_measure(n, r->cw, true);
        }
        if (previous.x != r->x || previous.y != r->y) {
            ui_queue_result(n);
            ui_dirty_geometry(n);
        }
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
    if ((UI_TEXT) && (ui_text_content(n))) {
        m = ui_text_measure(n, r->cw, true);
        r->baseline = r->cy + ui_label_offset(s,r->ch,m.v[1]) + m.baseline;
        if (n->count)
            ui_flow(n, r->cw, r->ch, true);
    } else
        m = ui_flow(n, r->cw, r->ch, true);
    r->ew = m.v[0];
    r->eh = m.v[1];
    ui_scroll_by(n, 0, 0);
    ui_scroll_by(n, 1, 0);
    if (memcmp(&previous, r, sizeof(*r))) {
        ui_queue_result(n);
        ui_dirty_geometry(n);
    }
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
    if (UI_ROWS) {
    ui_rows_index();
    }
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
            if (n->placed)
                ui_queue_result(n);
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
        if (p && !n->authored.root)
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
        if (p && !n->authored.root)
            ui_children[p->first + p->count++] = ui_order[i];
    }
    ui_end = end;
    if (UI_ROWS) {
    ui_rows_order();
    }
}

static void ui_reset_inheritance(ui_node *node)
{
    node->inherited = (ui_inherited){0};
    for (unsigned i = 0; i < node->count; i++)
        ui_reset_inheritance(ui_child(node, i));
}

static void ui_detach_tree(ui_node *node)
{
    ui_clear_layout(node);
    ui_reset_inheritance(node);
}
static void ui_commit(eng_window *, uint32_t *, size_t);
static uint64_t ui_paint_order;
static void ui_rehit(eng_window *);
static ui_inherited ui_window_inheritance(void)
{
    const ui_typography *typography = &ui_default_theme.typography;
    return (ui_inherited){
        .theme = &ui_default_theme,
        .font = {.size = typography->body_size, .weight = typography->body_weight,
                 .height = typography->body_line_height, .family = typography->family},
        .color = ui_default_theme.palette.text
    };
}
static void ui_prepare_changed(ui_node *node)
{
    for (; node; node = ui_lookup(node->parent)) {
        if (!ui_prepare(node, node->authored.root ? ui_window_inheritance() : node->inherited, false))
            break;
        ui_node *parent = ui_lookup(node->parent);
        if (parent)
            parent->changed = true;
    }
}
static eng_window *ui_window_at(size_t i)
{
    return i < eng_window_count ? eng_windows + i : eng_canvases + (i - eng_window_count);
}
// Copy the roots of a window to the scratch space after the child ranges.
static size_t ui_window_roots(const eng_window *window)
{
    size_t count = 0;
    for (uint32_t i = window->ui_first_root; i; i = ui_root_links[i - 1])
        ui_children[ui_end + count++] = ui_roots[i - 1];
    return count;
}
static void ui_refresh(eng_window *window)
{
    if (!window->ui_stale)
        return;
    window->ui_stale = false;
    size_t roots = ui_window_roots(window);
    uint32_t *window_roots = roots ? ui_children + ui_end : NULL;
    if (roots > 1)
        qsort(window_roots, roots, sizeof(uint32_t), ui_z);
    ui_paint_order = 0;
    ui_rebuild(window, window_roots, roots);
}
ENG_API void ui_finish(bool measure_only)
{
    bool prepare_all = ui_snapshot || ui_environment_dirty;
    if (UI_WIDGETS) {
    ui_measuring = measure_only;
    prepare_all |= ui_widget_layout_pending;
    ui_widget_layout_pending = false;
    }
    ui_environment_dirty = false;
    if (!measure_only)
        ui_pending = false;
    ui_geometry_dirty |= ui_snapshot || (eng_dirty & 1024u);
    if (ui_snapshot) {
        ui_snapshot_registration = true;
        ui_dynamic_ranges();
        ui_root_count = 0;
        for (size_t i = 0; i < ui_count; i++) {
            uint32_t index = ui_order[i];
            ui_node *node = ui_nodes + index;
            if (UI_WIDGETS) {
            if (node->authored.widget.kind == UI_WIDGET_OPTION || node->previous.widget.kind == UI_WIDGET_OPTION)
                ui_widget_import_option(node);
            }
            if (node->authored.root) {
                ui_roots = eng_reserve(ui_roots, &ui_root_capacity, ui_root_count + 1, sizeof(*ui_roots));
                ui_roots[ui_root_count++] = index;
                if (!eng_find_window(node->parent))
                    ui_detach_tree(node);
            } else if (!ui_lookup(node->parent))
                ui_detach_tree(node);
        }
    }
    if (UI_WIDGETS) {
    // Imports complete before preparation so key changes are checked together.
    if (!ui_snapshot)
        for (size_t i = 0; i < ui_delta_count; i++) {
            ui_node *n = ui_lookup(ui_deltas[i]);
            if (n && n->refreshed &&
                (n->authored.widget.kind == UI_WIDGET_OPTION || n->previous.widget.kind == UI_WIDGET_OPTION))
                ui_widget_import_option(n);
        }
    }
    ui_sparse = !prepare_all;
    if (ui_sparse) {
        for (size_t i = 0; i < ui_delta_count; i++) {
            ui_node *n = ui_lookup(ui_deltas[i]);
            if (n && n->refreshed && (n->inherited.theme || n->authored.root))
                ui_prepare_changed(n);
        }
        for (size_t i = 0; i < ui_state_count; i++) {
            ui_node *n = ui_lookup(ui_states[i]);
            if (n && n->state_dirty && n->inherited.theme)
                ui_prepare_changed(n);
        }
    }
    ui_state_count = ui_delta_count = ui_delta_read = 0;
    for (size_t i = 0; i < eng_window_count + eng_canvas_count; i++)
        ui_window_at(i)->ui_first_root = 0;
    ui_root_links = eng_reserve(ui_root_links, &ui_root_link_capacity, ui_root_count, sizeof(*ui_root_links));
    for (size_t i = 0; i < ui_root_count; i++) {
        ui_node *root = ui_nodes + ui_roots[i];
        eng_window *window = eng_find_window(root->parent);
        if (!window)
            continue;
        ui_root_links[i] = 0;
        if (window->ui_first_root)
            ui_root_links[window->ui_last_root - 1] = i + 1;
        else
            window->ui_first_root = i + 1;
        window->ui_last_root = i + 1;
        if (prepare_all)
            ui_prepare(root, ui_window_inheritance(), false);
        float scale = eng_virtual && !window->ui_scale ? 1 : window->ui_scale;
        ui_place(root, 0, 0, window->size.pixel_width / scale, window->size.pixel_height / scale, 0);
    }
    ui_snapshot = false;
    if (measure_only)
        return;
    for (size_t i = 0; i < eng_window_count + eng_canvas_count; i++) {
        eng_window *window = ui_window_at(i);
        bool commit = ui_geometry_dirty || window->ui_geometry || window->ui_navigation;
        window->ui_navigation = false;
        if (commit) {
            size_t roots = ui_window_roots(window);
            ui_commit(window, ui_children + ui_end, roots);
        } else if (UI_EDIT)
            ui_edit_update(window);
        if (UI_ATK && i < eng_window_count) {
        if (commit || ui_access_dirty)
            ui_access_update(window);
        }
        bool geometry = ui_geometry_dirty || window->ui_geometry;
        // Painting assigns the stacking order that pointer hits read.
        if ((!eng_virtual || eng_offscreen) && !window->ui_stale &&
            (geometry || window->ui_paint || (!window->ui && window->ui_first_root)) &&
            (geometry || !ui_patch_view(window))) {
            window->ui_stale = window->invalidated = true;
            // A canvas can stay off screen. It repaints on its next draw.
            if (window->native)
                ui_refresh(window);
        }
        if (commit)
            ui_rehit(window);
        window->ui_geometry = window->ui_paint = false;
    }
    for (size_t i = 0; i < ui_paint_count; i++) {
        ui_node *node = ui_lookup(ui_paints[i]);
        if (node)
            node->paint_queued = false;
    }
    ui_paint_count = 0;
    ui_geometry_dirty = ui_access_dirty = ui_snapshot_registration = false;
}
