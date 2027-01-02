// Behavior of the built-in controls.
static ui_widget_request ui_requested_widget;

ENG_API ui_widget_request ui_widget_current(void) { return ui_requested_widget; }

static ui_node *ui_widget_ancestor(ui_node *node, unsigned kind)
{
    for (; node; node = ui_parent(node))
        if (node->authored.widget.kind == kind)
            return node;
    return NULL;
}

static ui_node *ui_widget_child(const ui_node *node, unsigned kind)
{
    if (node)
        for (unsigned i = 0; i < node->count; i++) {
            ui_node *child = ui_child(node, i);
            if (child->authored.widget.kind == kind)
                return child;
        }
    return NULL;
}

static void ui_widget_label(ui_node *node, const char *label)
{
    if (!node || !label)
        return;
    size_t length = strlen(label);
    if (node->strings[0] && node->lengths[0] == length && !memcmp(node->strings[0], label, length))
        return;
    ui_string(node->id, 0, label, length);
    ui_queue_state(node);
    ui_access_dirty = true;
}

static void ui_tree_label(ui_node *header, const char *label, bool has_children, bool expanded)
{
    if (!header || !label)
        return;
    if (!has_children) {
        ui_widget_label(header, label);
        return;
    }
    const char *prefix = expanded ? "▾  " : "▸  ";
    size_t before = strlen(prefix), length = strlen(label);
    if (header->lengths[0] == before + length && !memcmp(header->strings[0], prefix, before) &&
        !memcmp(header->strings[0] + before, label, length))
        return;
    char *value = malloc(before + length + 1);
    if (!value)
        eng_error("UI tree label allocation failed");
    memcpy(value, prefix, before);
    memcpy(value + before, label, length + 1);
    ui_string(header->id, 0, value, before + length);
    ui_access_dirty = true;
    free(value);
}

static void ui_widget_select(ui_node *node, bool selected)
{
    if (node->widget_selected == selected)
        return;
    node->widget_selected = selected;
    ui_queue_state(node);
    ui_access_dirty = true;
}

static int ui_compare_option_keys(const void *left, const void *right)
{
    uint32_t a = *(const uint32_t *)left, b = *(const uint32_t *)right;
    return (a > b) - (a < b);
}

static void ui_widget_import_option(ui_node *option)
{
    ui_node *popup = ui_widget_ancestor(ui_parent(option), UI_WIDGET_SELECT_POPUP);
    ui_node *select = popup ? ui_parent(popup) : NULL;
    if (!select || select->authored.widget.kind != UI_WIDGET_SELECT)
        return;
    bool key_changed = option->relinked || option->authored.widget.kind != option->previous.widget.kind ||
                       option->authored.widget.index != option->previous.widget.index;
    if (key_changed || (option->changed && select->selected_option == option->id + 1)) {
        select->option_keys_dirty |= key_changed;
        select->option_label_dirty = true;
        ui_queue_state(select);
    }
}

static void ui_select_prepare(ui_node *select)
{
    uint32_t selected_key = select->style.widget.index;
    ui_node *popup = ui_widget_child(select, UI_WIDGET_SELECT_POPUP);
    ui_node *options = popup && popup->count ? ui_child(popup, 0) : NULL;
    unsigned count = options ? options->count : 0;
    bool validate = !select->widget_initialized || select->option_keys_dirty || select->option_count != count;
    if (!validate && !select->option_label_dirty && selected_key == select->previous.widget.index)
        return;
    // Preliminary measurement can see default keys before bindings run.
    bool check_keys = validate && count > 1 && !ui_measuring;
    ui_node *selected = NULL;
    uint32_t *keys = check_keys ? malloc((size_t)count * sizeof(*keys)) : NULL;
    if (check_keys && !keys)
        eng_error("UI option key allocation failed");
    for (unsigned i = 0; i < count; i++) {
        ui_node *option = ui_child(options, i);
        if (option->authored.widget.kind != UI_WIDGET_OPTION)
            eng_error("Select children must be Option controls");
        uint32_t key = option->authored.widget.index;
        if (keys)
            keys[i] = key;
        if (key == selected_key)
            selected = option;
    }
    if (keys) {
        qsort(keys, count, sizeof(*keys), ui_compare_option_keys);
        for (unsigned i = 1; i < count; i++)
            if (keys[i - 1] == keys[i])
                eng_error("Select option keys must be unique");
        free(keys);
    }
    ui_node *old = ui_owner(select->selected_option);
    if (old && old != selected && ui_parent(old) == options)
        ui_widget_select(old, false);
    if (selected)
        ui_widget_select(selected, true);
    select->selected_option = selected ? selected->id + 1 : 0;
    select->widget_initialized = true;
    select->option_count = count;
    select->option_keys_dirty = validate && count > 1 && ui_measuring;
    ui_widget_layout_pending |= select->option_keys_dirty;
    select->option_label_dirty = false;
    const char *label = selected && selected->lengths[0] ? selected->strings[0] : "Select an option";
    ui_widget_label(ui_widget_child(select, UI_WIDGET_SELECT_TRIGGER), label);
}

static void ui_tree_selection(ui_node *tree, uint64_t token, bool selected)
{
    ui_node *item = ui_owner(token);
    if (!item || item->authored.widget.kind != UI_WIDGET_TREE_ITEM ||
        ui_widget_ancestor(ui_parent(item), UI_WIDGET_TREE) != tree)
        return;
    ui_node *header = ui_widget_child(item, UI_WIDGET_TREE_TRIGGER);
    if (header)
        ui_widget_select(header, selected);
}

static void ui_table_selection(ui_node *table)
{
    uint64_t old = table->previous.selected, selected = table->style.selected;
    for (unsigned i = 0; i < table->count; i++) {
        ui_node *viewport = ui_child(table, i);
        if (!viewport->authored.scroll.active)
            continue;
        // The viewport contains only realized rows.
        for (unsigned j = 0; j < viewport->count; j++) {
            ui_node *row = ui_child(viewport, j);
            uint64_t source = row->authored.source;
            if (row->authored.widget.kind == UI_WIDGET_TABLE_ROW && source && (source == old || source == selected))
                ui_widget_select(row, source == selected);
        }
    }
}

static void ui_widget_prepare(ui_node *node)
{
    ui_style *s = &node->style;
    ui_widget w = s->widget;
    if (node->widget_hidden)
        s->appearance.visibility = 2;
    switch (w.kind) {
    case UI_WIDGET_MODAL:
        if (!w.open)
            s->appearance.visibility = 2;
        ui_widget_label(ui_widget_child(node, UI_WIDGET_MODAL_TITLE), w.label);
        break;
    case UI_WIDGET_MODAL_TITLE:
        if (!node->lengths[0])
            s->appearance.visibility = 2;
        break;
    case UI_WIDGET_TOOLTIP:
    case UI_WIDGET_MENU:
    case UI_WIDGET_SELECT_POPUP:
        if (!node->widget_open)
            s->appearance.visibility = 2;
        break;
    case UI_WIDGET_SELECT:
        ui_select_prepare(node);
        break;
    case UI_WIDGET_SELECT_TRIGGER: {
        ui_node *select = ui_parent(node);
        if (select)
            s->control.name = select->authored.control.name;
        break;
    }
    case UI_WIDGET_TABS: {
        bool restyled = node->previous.widget.variant != w.variant;
        node->changed |= node->previous.widget.index != w.index || node->previous.widget.fitted != w.fitted || restyled;
        node->widget_cascade |= restyled;
        for (unsigned i = 0; i < node->count; i++) {
            ui_node *tab = ui_child(node, i);
            if (tab->authored.widget.kind != UI_WIDGET_TAB)
                eng_error("Tabs children must be Tab controls");
            tab->widget_index = i;
            tab->widget_cascade |= restyled;
            if (tab->widget_selected != (i == w.index)) {
                ui_widget_select(tab, i == w.index);
                tab->widget_cascade = tab->changed = true;
            }
        }
        break;
    }
    case UI_WIDGET_TAB: {
        ui_node *header = ui_widget_child(node, UI_WIDGET_TAB_TRIGGER);
        ui_node *content = ui_widget_child(node, UI_WIDGET_TAB_CONTENT);
        ui_widget_label(header, w.label);
        if (header)
            ui_widget_select(header, node->widget_selected);
        if (content)
            content->widget_hidden = !node->widget_selected;
        break;
    }
    case UI_WIDGET_SPLIT:
        if (!node->widget_initialized) {
            float split = isfinite(w.initial_split) ? fminf(1, fmaxf(0, w.initial_split)) : 0.5f;
            node->changed |= node->split != split;
            node->split = split;
        }
        node->changed |= w.axis != node->previous.widget.axis ||
                         ui_nn(w.min_first) != ui_nn(node->previous.widget.min_first) ||
                         ui_nn(w.min_second) != ui_nn(node->previous.widget.min_second);
        break;
    case UI_WIDGET_TREE:
        if (s->selected != node->previous.selected) {
            ui_tree_selection(node, node->previous.selected, false);
            ui_tree_selection(node, s->selected, true);
        }
        break;
    case UI_WIDGET_TREE_ITEM: {
        if (!node->widget_initialized) {
            node->widget_open = w.expanded;
            node->widget_initialized = true;
        }
        ui_node *header = ui_widget_child(node, UI_WIDGET_TREE_TRIGGER);
        ui_node *content = ui_widget_child(node, UI_WIDGET_TREE_CONTENT);
        ui_node *tree = ui_widget_ancestor(ui_parent(node), UI_WIDGET_TREE);
        ui_tree_label(header, w.label, content && content->count, node->widget_open);
        if (header)
            ui_widget_select(header, tree && tree->authored.selected == node->id + 1);
        if (content)
            content->widget_hidden = !node->widget_open;
        break;
    }
    case UI_WIDGET_TREE_TRIGGER: {
        ui_node *item = ui_parent(node);
        if (item)
            s->control.name = item->authored.widget.label;
        break;
    }
    case UI_WIDGET_TABLE:
        if (s->selected != node->previous.selected)
            ui_table_selection(node);
        break;
    case UI_WIDGET_TABLE_ROW: {
        ui_node *table = ui_widget_ancestor(ui_parent(node), UI_WIDGET_TABLE);
        node->widget_selected = table && s->source && table->authored.selected == s->source;
        break;
    }
    default:
        break;
    }
}

static void ui_select_popup_box(ui_node *select, float at[2], ui_extent *size)
{
    float x = 0, y = 0;
    ui_node *root = select;
    for (ui_node *node = select; node; node = ui_parent(node)) {
        x += node->box.x;
        y += node->box.y;
        ui_node *parent = ui_parent(node);
        if (parent) {
            x -= parent->offset[0];
            y -= ui_translation(parent, 1);
        }
        root = node;
    }
    float above = fmaxf(0, y - 4);
    float below = fmaxf(0, root->box.h - y - select->box.h - 4);
    bool flip = size->v[1] > below && above > below;
    size->v[0] = fminf(size->v[0], root->box.w);
    size->v[1] = fminf(size->v[1], flip ? above : below);
    at[0] = fminf(fmaxf(0, x), root->box.w - size->v[0]) - x;
    at[1] = flip ? -size->v[1] - 4 : select->box.h + 4;
}

static void ui_widget_position(ui_node *node, float *x, float *y, float width, float height)
{
    unsigned kind = node->style.widget.kind;
    if (kind != UI_WIDGET_MODAL && kind != UI_WIDGET_MENU && kind != UI_WIDGET_TOOLTIP)
        return;
    ui_node *parent = ui_parent(node);
    if (!parent)
        return;
    ui_position p = node->style.pos;
    if (kind == UI_WIDGET_MODAL) {
        if (!p.left.unit && !p.right.unit)
            *x = fmaxf(0, (parent->box.w - width) * 0.5f);
        if (!p.top.unit && !p.bottom.unit)
            *y = fmaxf(0, (parent->box.h - height) * 0.5f);
    } else if (!p.top.unit && !p.bottom.unit) {
        *y = parent->box.h;
    }
}

static float ui_split_first(ui_widget w, float fraction, float available)
{
    float first = ui_nn(w.min_first), second = ui_nn(w.min_second);
    if (first + second >= available)
        return first + second > 0 ? available * first / (first + second) : 0;
    return fminf(available - second, fmaxf(first, fraction * available));
}

static ui_extent ui_split_flow(ui_node *node, float width, float height, bool place)
{
    ui_widget widget = node->style.widget;
    int a = widget.axis == 1, b = 1 - a;
    float limit[2] = {width, height};
    ui_node *first = ui_child(node, 0);
    ui_node *handle = ui_child(node, 1);
    ui_node *second = ui_child(node, 2);
    ui_extent left = {0}, right = {0};
    if (limit[a] < 0 || limit[b] < 0) {
        left = ui_measure(first, width, height, -1);
        right = ui_measure(second, width, height, -1);
    }
    float separator = limit[a] < 0 ? 8 : fminf(8, limit[a]);
    if (limit[a] < 0)
        limit[a] = fmaxf(ui_nn(widget.min_first), left.v[a]) + fmaxf(ui_nn(widget.min_second), right.v[a]) + separator;
    if (limit[b] < 0)
        limit[b] = fmaxf(left.v[b], right.v[b]);
    if (place) {
        float first_size = ui_split_first(widget, node->split, limit[a] - separator);
        float sizes[] = {first_size, separator, limit[a] - separator - first_size};
        ui_node *panes[] = {first, handle, second};
        float at[2] = {node->box.cx, node->box.cy};
        uint32_t clip = node->style.appearance.overflow ? (uint32_t)(node - ui_nodes) + 1 : node->box.clip;
        for (int i = 0; i < 3; i++) {
            limit[a] = sizes[i];
            ui_place(panes[i], at[0], at[1], limit[0], limit[1], clip);
            at[a] += sizes[i];
        }
        limit[a] = sizes[0] + sizes[1] + sizes[2];
    }
    return (ui_extent){{limit[0], limit[1]}, 0};
}

static const ui_recipe_base *ui_tabs_band(const ui_node *tabs)
{
    return &ui_tabs_recipes(tabs->style.theme ? tabs->theme : tabs->inherited.theme, tabs)->base;
}

static ui_extent ui_tab_label(ui_node *tab, float width, float height)
{
    ui_node *trigger = ui_widget_child(tab, UI_WIDGET_TAB_TRIGGER);
    return trigger ? ui_measure(trigger, width, height, -1) : (ui_extent){0};
}

static ui_extent ui_tabs_flow(ui_node *node, float width, float height, bool place)
{
    const ui_recipe_base *band = ui_tabs_band(node);
    ui_edges pad = band->padding;
    float gap = ui_nn(band->gap), top = pad.v[0], widest = 0;
    float room = width < 0 ? -1 : fmaxf(0, width - ui_sum(0, pad));
    ui_extent page = {0};
    for (unsigned i = 0; i < node->count;) {
        // The tabs of one line.
        unsigned end = i;
        float used = 0, tall = 0;
        for (; end < node->count; end++) {
            ui_extent label = ui_tab_label(ui_child(node, end), width, height);
            float next = used + (end > i ? gap : 0) + label.v[0];
            if (end > i && room >= 0 && next > room + .01f)
                break;
            used = next;
            tall = fmaxf(tall, label.v[1]);
        }
        float start = pad.v[3];
        float extra = node->style.widget.fitted ? fmaxf(0, room - used) / (end - i) : 0;
        top += i ? gap : 0;
        for (; i < end; i++) {
            ui_node *tab = ui_child(node, i);
            if (place) {
                float slot[] = {start, top, ui_tab_label(tab, width, height).v[0] + extra, tall};
                tab->dirty |= tab->tab_start != slot[0] || tab->tab_top != slot[1] ||
                              tab->tab_width != slot[2] || tab->tab_height != slot[3];
                tab->tab_start = slot[0];
                tab->tab_top = slot[1];
                tab->tab_width = slot[2];
                tab->tab_height = slot[3];
                start += slot[2] + gap;
            }
            ui_node *content = tab->widget_selected ? ui_widget_child(tab, UI_WIDGET_TAB_CONTENT) : NULL;
            if (content)
                page = ui_measure(content, width, height, width);
        }
        top += tall;
        widest = fmaxf(widest, used);
    }
    top += pad.v[2];
    widest += ui_sum(0, pad);
    if (place) {
        // A line goes under the whole page, a track holds its tabs only.
        float across = node->style.widget.fitted || !node->style.widget.variant ? width : fminf(widest, width);
        if (node->tab_width != across || node->tab_height != top) {
            node->tab_width = across;
            node->tab_height = top;
            for (unsigned i = 0; i < node->count; i++)
                ui_child(node, i)->dirty = true;
            ui_queue_paint(node);
        }
        uint32_t clip = node->style.appearance.overflow ? (uint32_t)(node - ui_nodes) + 1 : node->box.clip;
        for (unsigned i = 0; i < node->count; i++)
            ui_place(ui_child(node, i), node->box.cx, node->box.cy, width, height, clip);
    }
    return (ui_extent){{fmaxf(page.v[0], widest),
                        top + (page.v[1] > 0 ? node->style.flex.gap[0] + page.v[1] : 0)}, 0};
}

static bool ui_widget_flow(ui_node *node, float width, float height, bool place, ui_extent *extent)
{
    switch (node->style.widget.kind) {
    case UI_WIDGET_SPLIT:
        if (node->count != 3)
            eng_error("SplitPane requires first, divider and second parts");
        *extent = ui_split_flow(node, width, height, place);
        return true;
    case UI_WIDGET_TABS:
        *extent = ui_tabs_flow(node, width, height, place);
        return true;
    case UI_WIDGET_TAB: {
        ui_node *trigger = ui_widget_child(node, UI_WIDGET_TAB_TRIGGER);
        ui_node *panel = ui_widget_child(node, UI_WIDGET_TAB_CONTENT);
        if (!trigger || !panel)
            return false;
        if (place) {
            ui_place(trigger, node->tab_start, node->tab_top, node->tab_width, node->tab_height, node->box.clip);
            if (node->widget_selected) {
                ui_node *tabs = ui_parent(node);
                float top = tabs->tab_height + tabs->style.flex.gap[0];
                ui_place(panel, 0, top, width, fmaxf(0, height - top), node->box.clip);
            } else
                ui_clear_layout(panel);
        }
        *extent = (ui_extent){{fmaxf(0, width), fmaxf(0, height)}, 0};
        return true;
    }
    default:
        return false;
    }
}

static void ui_widget_invalidate(ui_node *node)
{
    for (; node; node = ui_parent(node))
        node->changed = true;
    ui_pending = ui_widget_layout_pending = true;
}

static void ui_widget_popup(ui_input *input, ui_node *popup, ui_node *trigger, bool open)
{
    if (popup->widget_open == open)
        return;
    if (open && input->popup && input->popup != popup->id + 1) {
        ui_node *previous = ui_owner(input->popup);
        if (previous) {
            previous->widget_open = false;
            ui_widget_invalidate(previous);
        }
    }
    popup->widget_open = open;
    input->popup = open ? popup->id + 1 : 0;
    if (open) {
        input->popup_trigger = trigger->id + 1;
        input->popup_focus = true;
    } else {
        ui_focus(input, input->popup_trigger, true);
        input->popup_trigger = 0;
        input->popup_focus = false;
    }
    ui_widget_invalidate(popup);
}

static void ui_widget_commit(ui_input *input)
{
    ui_node *popup = ui_owner(input->popup);
    if (!popup || !popup->widget_open || popup->committed != input->revision ||
        !ui_eligible(input, ui_owner(input->popup_trigger))) {
        if (popup && popup->widget_open) {
            popup->widget_open = false;
            ui_widget_invalidate(popup);
        }
        input->popup = input->popup_trigger = 0;
        input->popup_focus = false;
        return;
    }
    if (!input->popup_focus)
        return;
    input->popup_focus = false;
    ui_node *first = NULL;
    ui_node *items = popup->style.widget.kind == UI_WIDGET_SELECT_POPUP && popup->count
        ? ui_child(popup, 0) : popup;
    for (unsigned i = 0; i < items->count; i++) {
        ui_node *item = ui_child(items, i);
        if (!ui_eligible(input, item))
            continue;
        if (!first || item->widget_selected)
            first = item;
        if (item->widget_selected)
            break;
    }
    if (first)
        ui_focus(input, first->id + 1, true);
}

static bool ui_widget_poll(void)
{
    bool changed = false;
    uint64_t now = SDL_GetTicks();
    for (size_t i = 0; i < eng_window_count + eng_canvas_count; i++) {
        ui_input *input = i < eng_window_count ? eng_windows[i].routing : eng_canvases[i-eng_window_count].routing;
        if (!input || !input->tooltip_due || input->tooltip_due > now)
            continue;
        input->tooltip_due = 0;
        ui_node *tip = ui_owner(input->tooltip);
        ui_node *trigger = tip ? ui_parent(tip) : NULL;
        if (!trigger || !ui_eligible(input, trigger) || !(trigger->hover || trigger->focused))
            continue;
        tip->widget_open = true;
        ui_widget_invalidate(tip);
        changed = true;
    }
    return changed;
}

static void ui_widget_tooltip(ui_input *input, ui_node *trigger)
{
    ui_node *tip = ui_widget_child(trigger, UI_WIDGET_TOOLTIP);
    if (!tip)
        return;
    if ((trigger->hover || trigger->focused) && !trigger->disabled) {
        if (input->tooltip == tip->id + 1)
            return;
        ui_node *previous = ui_owner(input->tooltip);
        if (previous && previous->widget_open) {
            previous->widget_open = false;
            ui_widget_invalidate(previous);
        }
        input->tooltip = tip->id + 1;
        input->tooltip_due = SDL_GetTicks() + 500;
    } else if (input->tooltip == tip->id + 1) {
        input->tooltip = input->tooltip_due = 0;
        if (tip->widget_open) {
            tip->widget_open = false;
            ui_widget_invalidate(tip);
        }
    }
}

static bool ui_widget_descends(ui_node *node, ui_node *owner)
{
    for (; node; node = ui_parent(node))
        if (node == owner)
            return true;
    return false;
}

static void ui_widget_resize(ui_node *pane, float origin)
{
    int a = pane->style.widget.axis == 1;
    float available = fmaxf(0, (a ? pane->box.ch : pane->box.cw) - 8);
    if (!available)
        return;
    float position = ui_split_first(pane->style.widget, origin / available, available);
    if (ui_split_first(pane->style.widget, pane->split, available) != position) {
        pane->split = position / available;
        ui_widget_invalidate(pane);
    }
}

static bool ui_widget_focus_sibling(ui_input *input, ui_node *owner, ui_node *item, unsigned trigger_kind,
                                    SDL_Scancode code)
{
    int direction = code == SDL_SCANCODE_LEFT || code == SDL_SCANCODE_UP || code == SDL_SCANCODE_END ? -1 : 1;
    bool edge = code == SDL_SCANCODE_HOME || code == SDL_SCANCODE_END;
    unsigned count = owner->count, index = direction > 0 ? count - 1 : 0;
    if (!edge)
        for (unsigned i = 0; i < count; i++)
            if (ui_child(owner, i) == item) {
                index = i;
                break;
            }
    for (unsigned i = 0; i < count; i++) {
        index = direction > 0 ? (index + 1) % count : (index + count - 1) % count;
        ui_node *child = ui_child(owner, index);
        ui_node *focus = trigger_kind ? ui_widget_child(child, trigger_kind) : child;
        if (ui_eligible(input, focus)) {
            ui_focus(input, focus->id + 1, true);
            return true;
        }
    }
    return false;
}

static bool ui_widget_key(ui_input *input, ui_node *node, SDL_Scancode code, bool apply)
{
    if (!node)
        return false;
    unsigned kind = node->style.widget.kind;
    int dx = (code == SDL_SCANCODE_RIGHT) - (code == SDL_SCANCODE_LEFT);
    int dy = (code == SDL_SCANCODE_DOWN) - (code == SDL_SCANCODE_UP);
    bool edge = code == SDL_SCANCODE_HOME || code == SDL_SCANCODE_END;
    ui_node *parent = ui_parent(node);
    if (code == SDL_SCANCODE_TAB) {
        ui_node *popup = ui_owner(input->popup);
        return popup && popup->widget_open;
    }
    if (code == SDL_SCANCODE_ESCAPE) {
        ui_node *popup = ui_owner(input->popup);
        ui_node *modal = ui_owner(input->modal);
        if (popup && popup->widget_open) {
            if (apply)
                ui_widget_popup(input, popup, NULL, false);
            return true;
        }
        if (modal) {
            if (apply)
                ui_requested_widget = (ui_widget_request){3, modal->id};
            return true;
        }
    }
    if (kind == UI_WIDGET_SELECT_TRIGGER && dy) {
        ui_node *popup = ui_widget_child(parent, UI_WIDGET_SELECT_POPUP);
        if (apply && popup && !popup->widget_open)
            ui_widget_popup(input, popup, node, true);
        return true;
    }
    if ((kind == UI_WIDGET_OPTION || kind == UI_WIDGET_MENU_ITEM) && (dy || edge)) {
        if (apply && parent)
            ui_widget_focus_sibling(input, parent, node, 0, code);
        return true;
    }
    if (kind == UI_WIDGET_TAB_TRIGGER && (dx || edge)) {
        ui_node *tabs = parent ? ui_parent(parent) : NULL;
        if (apply && tabs)
            ui_widget_focus_sibling(input, tabs, parent, UI_WIDGET_TAB_TRIGGER, code);
        return true;
    }
    if (kind == UI_WIDGET_SPLIT_HANDLE && parent && (parent->style.widget.axis ? dy : dx)) {
        if (apply) {
            bool vertical = parent->style.widget.axis == 1;
            float relative = vertical ? node->box.y - parent->box.cy : node->box.x - parent->box.cx;
            ui_widget_resize(parent, relative + (vertical ? dy : dx) * 8);
        }
        return true;
    }
    if (kind == UI_WIDGET_TREE_TRIGGER && parent && (dx || dy || edge)) {
        ui_node *tree = ui_widget_ancestor(parent, UI_WIDGET_TREE);
        if (!apply || !tree)
            return true;
        if (dx) {
            ui_node *content = ui_widget_child(parent, UI_WIDGET_TREE_CONTENT);
            if (dx > 0 && content && content->count && parent->widget_open) {
                ui_node *child = ui_widget_child(ui_child(content, 0), UI_WIDGET_TREE_TRIGGER);
                if (ui_eligible(input, child))
                    ui_focus(input, child->id + 1, true);
            } else if (dx < 0 && (!parent->widget_open || !content || !content->count)) {
                ui_node *ancestor = ui_widget_ancestor(ui_parent(parent), UI_WIDGET_TREE_ITEM);
                ui_node *trigger = ui_widget_child(ancestor, UI_WIDGET_TREE_TRIGGER);
                if (ui_eligible(input, trigger))
                    ui_focus(input, trigger->id + 1, true);
            } else {
                parent->widget_open = dx > 0;
                ui_widget_invalidate(parent);
            }
        } else {
            int direction = dy < 0 || code == SDL_SCANCODE_END ? -1 : 1;
            size_t index = edge ? (direction > 0 ? 0 : input->count - 1) : input->cursor + direction;
            for (; index < input->count; index += direction) {
                ui_node *candidate = ui_owner(input->order[index]);
                if (ui_eligible(input, candidate) && candidate->style.widget.kind == UI_WIDGET_TREE_TRIGGER &&
                    ui_widget_descends(candidate, tree)) {
                    ui_focus(input, candidate->id + 1, true);
                    break;
                }
            }
        }
        return true;
    }
    return false;
}

static bool ui_widget_default(ui_input *input, ui_node *node, ui_action action)
{
    if (!input || !node)
        return false;
    if (action.kind == 5 && action.code == SDL_SCANCODE_TAB) {
        ui_node *popup = ui_owner(input->popup);
        if (popup && popup->widget_open) {
            ui_widget_popup(input, popup, NULL, false);
            ui_traverse(input, (action.modifiers & SDL_KMOD_SHIFT) ? -1 : 1, 0, 0, popup);
            return true;
        }
    }
    if (action.kind == 5 && ui_widget_key(input, node, action.code, true))
        return true;
    if (action.outside_popup) {
        ui_node *popup = ui_owner(input->popup);
        if (popup)
            ui_widget_popup(input, popup, NULL, false);
        return true;
    }
    ui_node *parent = ui_parent(node);
    unsigned kind = node->style.widget.kind;
    if (kind == UI_WIDGET_SPLIT_HANDLE && parent && (action.kind == 1 || action.kind == 2 || action.kind == 3)) {
        // A double click gives the panes their first sizes back.
        static uint64_t pressed, pressed_at;
        static bool twice;
        if (action.kind == 1) {
            const uint64_t now = SDL_GetTicks();
            twice = pressed == node->id + 1 && now - pressed_at < 400;
            const float split = parent->style.widget.initial_split;
            pressed = twice ? 0 : node->id + 1;
            pressed_at = now;
            if (twice && isfinite(split) && parent->split != split) {
                parent->split = fminf(1, fmaxf(0, split));
                ui_widget_invalidate(parent);
            }
        }
        if (action.kind != 1 && action.pointer_captured && !twice) {
            bool vertical = parent->style.widget.axis == 1;
            float offset = vertical ? action.y - parent->screen_y - parent->box.cy
                                    : action.x - parent->screen_x - parent->box.cx;
            ui_widget_resize(parent, offset - action.grab_offset);
        }
        return true;
    }
    if (!action.activate)
        return false;
    if (kind == UI_WIDGET_SELECT_TRIGGER || ui_widget_child(node, UI_WIDGET_MENU)) {
        ui_node *popup = kind == UI_WIDGET_SELECT_TRIGGER ? ui_widget_child(parent, UI_WIDGET_SELECT_POPUP)
                                                          : ui_widget_child(node, UI_WIDGET_MENU);
        if (popup)
            ui_widget_popup(input, popup, node, !popup->widget_open);
        if (kind == UI_WIDGET_SELECT_TRIGGER)
            ui_requested_widget.kind = 1;
    } else if (kind == UI_WIDGET_OPTION && parent) {
        ui_node *popup = ui_parent(parent);
        ui_node *select = popup ? ui_parent(popup) : NULL;
        if (select && popup->widget_open) {
            ui_requested_widget = (ui_widget_request){2, select->id, node->id, node->style.widget.index};
            ui_widget_popup(input, popup, NULL, false);
        }
    } else if (kind == UI_WIDGET_MENU_ITEM && parent) {
        ui_widget_popup(input, parent, NULL, false);
    } else if (kind == UI_WIDGET_TAB_TRIGGER && parent && ui_parent(parent)) {
        ui_requested_widget = (ui_widget_request){4, ui_parent(parent)->id, parent->id, parent->widget_index};
    } else if (kind == UI_WIDGET_TREE_TRIGGER && parent) {
        ui_node *content = ui_widget_child(parent, UI_WIDGET_TREE_CONTENT);
        if (action.click && action.x - node->screen_x < 30 && content && content->count) {
            parent->widget_open = !parent->widget_open;
            ui_widget_invalidate(parent);
            ui_requested_widget.kind = 1;
            return true;
        }
        ui_node *tree = ui_widget_ancestor(parent, UI_WIDGET_TREE);
        if (tree)
            ui_requested_widget = (ui_widget_request){5, tree->id, parent->id};
    } else if (kind == UI_WIDGET_TABLE_ROW && node->style.source) {
        ui_node *table = ui_widget_ancestor(parent, UI_WIDGET_TABLE);
        if (table)
            ui_requested_widget = (ui_widget_request){6, table->id, node->style.source - 1};
    }
    return ui_requested_widget.kind != 0;
}
