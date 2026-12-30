// Expose the committed logical tree to Linux AT-SPI. The bridge runs on
// the SDL thread. Assistive actions enter the same queue as device input.
#include <atk/atk.h>
#include <atk-bridge.h>
typedef struct {
    AtkObject parent;
    GPtrArray *children;
    uint64_t window, token;
    AtkRectangle bounds;
    int index;
    size_t position, total;
    bool enabled, checked, focused, focusable, invalid, selectable, selected, expandable, expanded;
    unsigned level;
    double value, minimum, maximum, step;
} RecsAccessible;
typedef AtkObjectClass RecsAccessibleClass;
static RecsAccessible *ui_app;
static void ui_atk_actions(AtkActionIface *);
static void ui_atk_component(AtkComponentIface *);
static void ui_atk_value(AtkValueIface *);
G_DEFINE_TYPE_WITH_CODE(RecsAccessible, recs_accessible, ATK_TYPE_OBJECT,
                        G_IMPLEMENT_INTERFACE(ATK_TYPE_ACTION, ui_atk_actions)
                            G_IMPLEMENT_INTERFACE(ATK_TYPE_COMPONENT, ui_atk_component))
typedef RecsAccessible RecsRange;
typedef RecsAccessibleClass RecsRangeClass;
G_DEFINE_TYPE_WITH_CODE(RecsRange, recs_range, recs_accessible_get_type(),
                        G_IMPLEMENT_INTERFACE(ATK_TYPE_VALUE, ui_atk_value))
static void recs_range_class_init(RecsRangeClass *c)
{
    (void)c;
}
static void recs_range_init(RecsRange *r)
{
    (void)r;
}
static void recs_accessible_init(RecsAccessible *a)
{
    a->children = g_ptr_array_new_with_free_func(g_object_unref);
    a->enabled = true;
}
static void ui_atk_free(GObject *obj)
{
    g_ptr_array_unref(((RecsAccessible *)obj)->children);
    G_OBJECT_CLASS(recs_accessible_parent_class)->finalize(obj);
}
static gint ui_atk_count(AtkObject *obj)
{
    return ((RecsAccessible *)obj)->children->len;
}
static gint ui_atk_index(AtkObject *obj)
{
    return ((RecsAccessible *)obj)->index;
}
static AtkObject *ui_atk_child(AtkObject *obj, gint i)
{
    GPtrArray *children = ((RecsAccessible *)obj)->children;
    return (unsigned)i < children->len ? g_object_ref(children->pdata[i]) : NULL;
}
static AtkStateSet *ui_atk_states(AtkObject *obj)
{
    RecsAccessible *a = (RecsAccessible *)obj;
    AtkStateSet *set = atk_state_set_new();
    if (a != ui_app && !atk_object_get_parent(obj)) {
        atk_state_set_add_state(set, ATK_STATE_DEFUNCT);
        return set;
    }
    atk_state_set_add_state(set, ATK_STATE_VISIBLE);
    atk_state_set_add_state(set, ATK_STATE_SHOWING);
    if (a->enabled) {
        atk_state_set_add_state(set, ATK_STATE_ENABLED);
        atk_state_set_add_state(set, ATK_STATE_SENSITIVE);
        if (a->focusable)
            atk_state_set_add_state(set, ATK_STATE_FOCUSABLE);
    }
    if (a->focused)
        atk_state_set_add_state(set, ATK_STATE_FOCUSED);
    if (a->checked)
        atk_state_set_add_state(set, ATK_STATE_CHECKED);
    if (a->invalid)
        atk_state_set_add_state(set, ATK_STATE_INVALID_ENTRY);
    if (a->selectable)
        atk_state_set_add_state(set, ATK_STATE_SELECTABLE);
    if (a->selected)
        atk_state_set_add_state(set, ATK_STATE_SELECTED);
    if (a->expandable)
        atk_state_set_add_state(set, ATK_STATE_EXPANDABLE);
    if (a->expanded)
        atk_state_set_add_state(set, ATK_STATE_EXPANDED);
    return set;
}
static AtkAttributeSet *ui_atk_attributes(AtkObject *obj)
{
    RecsAccessible *a = (RecsAccessible *)obj;
    AtkAttributeSet *attrs = NULL;
    if (a->level) {
        AtkAttribute *level = g_new0(AtkAttribute, 1);
        level->name = g_strdup("level");
        level->value = g_strdup_printf("%u", a->level);
        attrs = g_slist_prepend(attrs, level);
    }
    if (a->total) {
        AtkAttribute *size = g_new0(AtkAttribute, 1);
        size->name = g_strdup("setsize");
        size->value = g_strdup_printf("%zu", a->total);
        attrs = g_slist_prepend(attrs, size);
        if (a->position) {
            AtkAttribute *pos = g_new0(AtkAttribute, 1);
            pos->name = g_strdup("posinset");
            pos->value = g_strdup_printf("%zu", a->position);
            attrs = g_slist_prepend(attrs, pos);
        }
    }
    return attrs;
}
static void recs_accessible_class_init(RecsAccessibleClass *c)
{
    c->get_attributes = ui_atk_attributes;
    c->get_n_children = ui_atk_count;
    c->ref_child = ui_atk_child;
    c->get_index_in_parent = ui_atk_index;
    c->ref_state_set = ui_atk_states;
    G_OBJECT_CLASS(c)->finalize = ui_atk_free;
}
static gboolean ui_atk_focus(AtkComponent *obj)
{
    RecsAccessible *a = (RecsAccessible *)obj;
    eng_window *w = eng_find_window(a->window);
    if (!w || !w->routing || !atk_object_get_parent(ATK_OBJECT(obj)) ||
        !ui_eligible(w->routing, ui_owner(a->token)))
        return false;
    ui_focus(w->routing, a->token, true);
    return true;
}
static void ui_atk_bounds(AtkComponent *obj, gint *x, gint *y, gint *width, gint *height, AtkCoordType coord)
{
    RecsAccessible *a = (RecsAccessible *)obj;
    int left = 0, top = 0;
    eng_window *w = eng_find_window(a->window);
    if (w && coord == ATK_XY_SCREEN)
        SDL_GetWindowPosition(w->native, &left, &top);
    *x = left + a->bounds.x;
    *y = top + a->bounds.y;
    *width = a->bounds.width;
    *height = a->bounds.height;
}
static void ui_atk_component(AtkComponentIface *c)
{
    c->get_extents = ui_atk_bounds;
    c->grab_focus = ui_atk_focus;
}
static gint ui_atk_action_count(AtkAction *obj)
{
    AtkRole role = atk_object_get_role(ATK_OBJECT(obj));
    switch (role) {
    case ATK_ROLE_SLIDER:
        return 2;
    case ATK_ROLE_PUSH_BUTTON:
    case ATK_ROLE_CHECK_BOX:
    case ATK_ROLE_COMBO_BOX:
    case ATK_ROLE_MENU_ITEM:
    case ATK_ROLE_PAGE_TAB:
    case ATK_ROLE_TREE_ITEM:
    case ATK_ROLE_TABLE_ROW:
    case ATK_ROLE_LIST_ITEM:
        return 1;
    default:
        return 0;
    }
}
static const gchar *ui_atk_action_name(AtkAction *obj, gint i)
{
    if (i < 0 || i >= ui_atk_action_count(obj))
        return NULL;
    if (ui_atk_action_count(obj) == 2)
        return i ? "decrement" : "increment";
    return atk_object_get_role(ATK_OBJECT(obj)) == ATK_ROLE_CHECK_BOX ? "toggle" : "activate";
}
static gboolean ui_atk_do(AtkAction *obj, gint i)
{
    if (!ui_atk_action_name(obj, i) || !ui_atk_focus(ATK_COMPONENT(obj)))
        return false;
    ui_request(ui_owner(((RecsAccessible *)obj)->token), false, true, 0, 0, i ? -1 : 1);
    return true;
}
static void ui_atk_actions(AtkActionIface *c)
{
    c->get_n_actions = ui_atk_action_count;
    c->get_name = ui_atk_action_name;
    c->do_action = ui_atk_do;
}
static void ui_atk_get(AtkValue *obj, gdouble *value, gchar **text)
{
    if (value)
        *value = ((RecsAccessible *)obj)->value;
    if (text)
        *text = NULL;
}
static AtkRange *ui_atk_range(AtkValue *obj)
{
    RecsAccessible *a = (RecsAccessible *)obj;
    return atk_range_new(a->minimum, a->maximum, NULL);
}
static gdouble ui_atk_step(AtkValue *obj)
{
    return ((RecsAccessible *)obj)->step;
}
static void ui_atk_set(AtkValue *obj, gdouble value)
{
    RecsAccessible *a = (RecsAccessible *)obj;
    if (UI_ROWS) {
    if (atk_object_get_role(ATK_OBJECT(a)) == ATK_ROLE_LIST) {
        eng_window *w = eng_find_window(a->window);
        ui_node *n = ui_owner(a->token);
        if (w && w->routing && n && isfinite(value) && value >= 0 && value < n->logical_count &&
            atk_object_get_parent(ATK_OBJECT(a)))
            ui_seek(w->routing, n, (size_t)value);
        return;
    }
    }
    if (!isfinite(value) || !ui_atk_focus(ATK_COMPONENT(obj)))
        return;
    ui_request(ui_owner(a->token), false, true, 0, 0, 0);
    ui_actions[ui_written - 1].value = fmin(a->maximum, fmax(a->minimum, value));
}
static void ui_atk_value(AtkValueIface *c)
{
    c->get_value_and_text = ui_atk_get;
    c->get_range = ui_atk_range;
    c->get_increment = ui_atk_step;
    c->set_value = ui_atk_set;
}
static AtkObject *ui_atk_root(void)
{
    return ATK_OBJECT(ui_app);
}
static const gchar *ui_atk_name(void)
{
    return "RECS";
}
static const gchar *ui_atk_version(void)
{
    return "1";
}
static void ui_atk_remove(RecsAccessible *parent, unsigned i)
{
    RecsAccessible *child = parent->children->pdata[i];
    while (child->children->len)
        ui_atk_remove(child, child->children->len - 1);
    g_signal_emit_by_name(parent, "children-changed::remove", i, child, NULL);
    atk_object_set_parent(ATK_OBJECT(child), NULL);
    atk_object_notify_state_change(ATK_OBJECT(child), ATK_STATE_DEFUNCT, true);
    g_ptr_array_remove_index(parent->children, i);
    for (; i < parent->children->len; i++)
        ((RecsAccessible *)parent->children->pdata[i])->index = i;
}
static RecsAccessible *ui_atk_item(RecsAccessible *parent, unsigned i, uint64_t window, uint64_t token,
                                   AtkRole role, const char *name)
{
    RecsAccessible *a = i < parent->children->len ? parent->children->pdata[i] : NULL;
    if (a && (a->token != token || atk_object_get_role(ATK_OBJECT(a)) != role)) {
        // Preserve the neighboring objects when one control disappears.
        if (i + 1 < parent->children->len &&
            ((RecsAccessible *)parent->children->pdata[i + 1])->token == token) {
            ui_atk_remove(parent, i);
            a = parent->children->pdata[i];
        } else {
            if (a->token == token)
                ui_atk_remove(parent, i);
            a = NULL;
        }
    }
    if (!a) {
        a = g_object_new((role == ATK_ROLE_SLIDER || role == ATK_ROLE_LIST || role == ATK_ROLE_PROGRESS_BAR) ? recs_range_get_type() : recs_accessible_get_type(), NULL);
        a->window = window;
        a->token = token;
        a->index = i;
        atk_object_set_role(ATK_OBJECT(a), role);
        atk_object_set_name(ATK_OBJECT(a), name);
        atk_object_set_parent(ATK_OBJECT(a), ATK_OBJECT(parent));
        g_ptr_array_insert(parent->children, i, a);
        for (unsigned j = i + 1; j < parent->children->len; j++)
            ((RecsAccessible *)parent->children->pdata[j])->index = j;
        g_signal_emit_by_name(parent, "children-changed::add", i, a, NULL);
    } else if (g_strcmp0(atk_object_get_name(ATK_OBJECT(a)), name))
        atk_object_set_name(ATK_OBJECT(a), name);
    return a;
}
static void ui_atk_state(RecsAccessible *a, bool *current, bool value, AtkStateType key)
{
    if (*current == value)
        return;
    *current = value;
    atk_object_notify_state_change(ATK_OBJECT(a), key, value);
}
static void ui_access_update(eng_window *w)
{
    ui_input *in = w->routing;
    if (eng_offscreen || eng_virtual || (!ui_app && !in->count))
        return;
    if (!ui_app) {
        ui_app = g_object_new(recs_accessible_get_type(), NULL);
        atk_object_set_role(ATK_OBJECT(ui_app), ATK_ROLE_APPLICATION);
        atk_object_set_name(ATK_OBJECT(ui_app), w->title ? w->title : "RECS");
        AtkUtilClass *util = g_type_class_ref(ATK_TYPE_UTIL);
        util->get_root = ui_atk_root;
        util->get_toolkit_name = ui_atk_name;
        util->get_toolkit_version = ui_atk_version;
        atk_bridge_adaptor_init(NULL, NULL);
    }
    unsigned index = 0;
    while (index < ui_app->children->len &&
           ((RecsAccessible *)ui_app->children->pdata[index])->window != w->id)
        index++;
    RecsAccessible *frame =
        ui_atk_item(ui_app, index, w->id, 0, ATK_ROLE_FRAME, w->title ? w->title : "RECS");
    unsigned k = 0;
    for (size_t i = 0; i < in->count; i++) {
        ui_node *n = ui_owner(in->order[i]);
        ui_control c = n->style.control;
        size_t position = 0, total = 0;
        if (UI_ROWS) {
        if (n->row_height > 0) {
            total = n->logical_count;
            c.role = 7;
            c.min = 0;
            c.max = total ? total - 1 : 0;
            c.step = 1;
            c.value = floor(n->offset[1] / n->row_height);
        } else {
            size_t rank;
            ui_node *list = ui_list_parent(n, &rank);
            if (list) {
                total = list->logical_count;
                position = rank + 1;
            }
        }
        }
        AtkRole widget_role = ATK_ROLE_INVALID;
        if (UI_WIDGETS) {
        switch (n->style.widget.kind) {
        case UI_WIDGET_MODAL: widget_role = ATK_ROLE_DIALOG; break;
        case UI_WIDGET_MENU: widget_role = ATK_ROLE_MENU; break;
        case UI_WIDGET_MENU_ITEM: widget_role = ATK_ROLE_MENU_ITEM; break;
        case UI_WIDGET_SELECT_TRIGGER: widget_role = ATK_ROLE_COMBO_BOX; break;
        case UI_WIDGET_OPTION: widget_role = ATK_ROLE_LIST_ITEM; break;
        case UI_WIDGET_TABS: widget_role = ATK_ROLE_PAGE_TAB_LIST; break;
        case UI_WIDGET_TAB_TRIGGER: widget_role = ATK_ROLE_PAGE_TAB; break;
        case UI_WIDGET_SPLIT: widget_role = ATK_ROLE_SPLIT_PANE; break;
        case UI_WIDGET_TREE: widget_role = ATK_ROLE_TREE; break;
        case UI_WIDGET_TREE_TRIGGER: widget_role = ATK_ROLE_TREE_ITEM; break;
        case UI_WIDGET_TABLE: widget_role = ATK_ROLE_TABLE; break;
        case UI_WIDGET_TABLE_ROW: widget_role = ATK_ROLE_TABLE_ROW; break;
        default: break;
        }
        }
        if (!c.role && widget_role == ATK_ROLE_INVALID)
            continue;
        ui_node *field = ui_owner(n->field_owner);
        const char *name = c.name && *c.name ? c.name
                           : field && field->lengths[5] ? field->strings[5]
                           : n->style.text ? n->strings[0] : "";
        if ((!name || !*name) && n->style.widget.label)
            name = n->style.widget.label;
        if ((!name || !*name) && widget_role == ATK_ROLE_TABLE_ROW)
            for (unsigned j = 0; j < n->count; j++) {
                ui_node *cell = ui_child(n, j);
                if (cell->style.text && cell->lengths[0]) {
                    name = cell->strings[0];
                    break;
                }
            }
        AtkRole role = widget_role != ATK_ROLE_INVALID ? widget_role
                       : c.role == 1 ? ATK_ROLE_PUSH_BUTTON
                       : c.role == 2 ? ATK_ROLE_CHECK_BOX
                       : c.role == 3 ? ATK_ROLE_SLIDER
                       : c.role == 4 ? ATK_ROLE_ENTRY
                       : c.role == 5 ? ATK_ROLE_PROGRESS_BAR
                       : c.role == 6 ? ATK_ROLE_HEADING
                                     : ATK_ROLE_LIST;
        RecsAccessible *a = ui_atk_item(frame, k++, w->id, n->id + 1, role, name);
        a->position = position;
        a->total = total;
        a->level = c.role == 6 ? n->style.look.level + 1 : 0;
        a->focusable = n->interactive;
        ui_atk_state(a, &a->enabled, n->interactive ? ui_eligible(in, n) : !n->disabled, ATK_STATE_ENABLED);
        ui_atk_state(a, &a->focused, in->focus == n->id + 1, ATK_STATE_FOCUSED);
        ui_atk_state(a, &a->checked, c.checked, ATK_STATE_CHECKED);
        ui_atk_state(a, &a->invalid, n->invalid, ATK_STATE_INVALID_ENTRY);
        if (UI_WIDGETS) {
        a->selectable = role == ATK_ROLE_LIST_ITEM || role == ATK_ROLE_PAGE_TAB ||
                        role == ATK_ROLE_TREE_ITEM || role == ATK_ROLE_TABLE_ROW;
        ui_atk_state(a, &a->selected, a->selectable && n->widget_selected, ATK_STATE_SELECTED);
        ui_node *owner = ui_parent(n);
        ui_node *content = role == ATK_ROLE_TREE_ITEM ? ui_widget_child(owner, UI_WIDGET_TREE_CONTENT) :
                           role == ATK_ROLE_COMBO_BOX ? ui_widget_child(owner, UI_WIDGET_SELECT_POPUP) : NULL;
        a->expandable = content && (role == ATK_ROLE_COMBO_BOX || content->count);
        bool expanded = a->expandable && (role == ATK_ROLE_COMBO_BOX ? content->widget_open : owner->widget_open);
        ui_atk_state(a, &a->expanded, expanded, ATK_STATE_EXPANDED);
        }
        const char *description = field ? field->strings[6] : "";
        char *error_description = NULL;
        if (field && field->lengths[7]) {
            if (field->lengths[6]) {
                error_description = g_strconcat(description, " ", field->strings[7], NULL);
                description = error_description;
            } else {
                description = field->strings[7];
            }
        }
        if (g_strcmp0(atk_object_get_description(ATK_OBJECT(a)), description))
            atk_object_set_description(ATK_OBJECT(a), description);
        g_free(error_description);
        a->minimum = c.role == 5 ? 0 : c.min;
        a->maximum = c.role == 5 ? fmaxf(0, c.max) : c.max;
        a->step = c.step;
        float value = c.role == 5 ? fminf(a->maximum, fmaxf(0, c.value)) : c.value;
        if (a->value != value) {
            a->value = value;
            g_signal_emit_by_name(a, "value-changed", a->value, NULL);
        }
        float scale = w->ui_input_scale > 0 ? 1 / w->ui_input_scale : 1;
        AtkRectangle bounds = {roundf(n->screen_x * scale), roundf(n->screen_y * scale),
                               roundf(n->box.w * scale), roundf(n->box.h * scale)};
        if (memcmp(&a->bounds, &bounds, sizeof(bounds))) {
            a->bounds = bounds;
            g_signal_emit_by_name(a, "bounds-changed", &bounds);
        }
    }
    while (frame->children->len > k)
        ui_atk_remove(frame, frame->children->len - 1);
}
static void ui_access_drop(eng_window *w)
{
    if (!ui_app)
        return;
    for (unsigned i = 0; i < ui_app->children->len; i++)
        if (((RecsAccessible *)ui_app->children->pdata[i])->window == w->id) {
            ui_atk_remove(ui_app, i);
            break;
        }
}
static void ui_access_pump(void)
{
    if (ui_app)
        for (int i = 0; i < 32 && g_main_context_iteration(NULL, false); i++) {
        }
}
static void ui_access_shutdown(void)
{
    if (!ui_app)
        return;
    atk_bridge_adaptor_cleanup();
    g_clear_object(&ui_app);
}
