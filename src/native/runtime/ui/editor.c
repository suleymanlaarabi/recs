// Committed offsets are byte indices. Only Pango cursor stops are valid.
static int ui_stop(PangoLayout *layout, int at, int direction)
{
    const char *s = pango_layout_get_text(layout);
    int count;
    const PangoLogAttr *attrs = pango_layout_get_log_attrs_readonly(layout, &count);
    at = CLAMP(at, 0, (int)strlen(s));
    while (at && ((s[at] & 0xc0) == 0x80))
        --at;
    int i = g_utf8_pointer_to_offset(s, s + at);
    if (direction)
        i = CLAMP(i + direction, 0, count - 1);
    while (i > 0 && i < count - 1 && !attrs[i].is_cursor_position)
        i += direction > 0 ? 1 : -1;
    return g_utf8_offset_to_pointer(s, i) - s;
}
static int ui_cluster(PangoLayout *layout, int at, int trailing)
{
    const char *s = pango_layout_get_text(layout);
    if (at < 0)
        return 0;
    if (at == G_MAXINT)
        return strlen(s);
    return ui_stop(layout, g_utf8_offset_to_pointer(s + at, trailing) - s, 0);
}
static PangoLayout *ui_display_layout(ui_node *n)
{
    return n->editor && n->editor->active && n->editor->preedit ? n->editor->preview : n->paragraph;
}
static PangoRectangle ui_caret(ui_node *n)
{
    ui_editor *e = n->editor;
    PangoRectangle rect = {0};
    int at = e->preedit ? MIN(e->anchor, e->cursor) + e->composing : e->cursor;
    PangoLayout *layout = ui_display_layout(n);
    pango_layout_get_cursor_pos(layout, ui_stop(layout, at, 0), &rect, NULL);
    return rect;
}
static void ui_editor_commit(eng_window *w, ui_input *in)
{
    eng_window *owner = w;
    in->editor_dirty = false;
    if (!w->native) {
        for (size_t i = 0; i < eng_window_count; i++)
            if (eng_windows[i].focus_canvas == w->id+1) { w = eng_windows+i; break; }
    }
    ui_node *n = ui_owner(in->focus);
    uint64_t token = n && n->style.control.role == 4 && n->style.text ? in->focus : 0;
    if (token != in->editor) {
        ui_node *old = ui_owner(in->editor);
        if (old && old->editor) {
            old->editor->active = false;
            g_clear_pointer(&old->editor->preedit, g_free);
            ui_queue_paint(old);
            ui_pending = true;
        }
        if (in->editor && w->native) {
            SDL_ClearComposition(w->native);
            SDL_StopTextInput(w->native);
        }
        in->editor = token;
        if (w->native && token)
            SDL_StartTextInput(w->native);
        owner->ui_paint = true;
    }
    if (!token)
        return;
    if (!n->editor)
        n->editor = g_new0(ui_editor, 1);
    ui_editor *e = n->editor;
    e->active = true;
    if (g_strcmp0(e->value, n->strings[0])) {
        g_queue_clear_full(&e->undo, g_free);
        g_queue_clear_full(&e->redo, g_free);
        g_clear_pointer(&e->preedit, g_free);
        g_free(e->value);
        e->value = g_strdup(n->strings[0]);
        e->anchor = e->cursor = strlen(e->value);
    }
    if (e->preedit) {
        int lo = MIN(e->cursor, e->anchor), hi = MAX(e->cursor, e->anchor);
        char *display = g_strdup_printf("%.*s%s%s", lo, e->value, e->preedit, e->value + hi);
        g_clear_object(&e->preview);
        e->preview = pango_layout_copy(n->paragraph);
        pango_layout_set_text(e->preview, display, -1);
        g_free(display);
    }
    PangoRectangle caret = ui_caret(n);
    float x = caret.x / (float)PANGO_SCALE, scale = w->ui_input_scale;
    e->pan = MAX(0, MIN(x, MAX(e->pan, x + 2 - n->box.cw)));
    if (w->native && scale > 0) {
        SDL_Rect area = {(int)((n->screen_x + n->box.cx + x - e->pan) / scale),
                         (int)((n->screen_y + n->box.cy + ui_label_offset(&n->style, n->box.ch, n->box.eh) + caret.y / (float)PANGO_SCALE) / scale), 1,
                         (int)ceilf(caret.height / (PANGO_SCALE * scale))};
        SDL_SetTextInputArea(w->native, &area, 0);
    }
}
typedef struct {
    int cursor, anchor;
    char text[];
} ui_history;
static void ui_checkpoint(GQueue *q, ui_editor *e)
{
    size_t bytes = strlen(e->value) + 1;
    ui_history *h = g_malloc(sizeof(*h) + bytes);
    h->cursor = e->cursor;
    h->anchor = e->anchor;
    memcpy(h->text, e->value, bytes);
    g_queue_push_head(q, h);
    if (q->length > 128)
        g_free(g_queue_pop_tail(q));
}
static void ui_edit_update(eng_window *window)
{
    if (window->routing && window->routing->editor_dirty)
        ui_editor_commit(window, window->routing);
}
static void ui_edit_value_changed(ui_node *n)
{
    eng_window *window = eng_find_window(n->window);
    if (window && window->routing && window->routing->editor == n->id + 1)
        window->routing->editor_dirty = true;
}
static void ui_edit_invalidate(ui_node *n)
{
    if (ui_dispatch_window)
        ui_dispatch_window->editor_dirty = true;
    ui_queue_paint(n);
    ui_pending = true;
}
static bool ui_editor_input(ui_node *n, ui_action a)
{
    ui_editor *e = n->editor;
    if (!e) {
        n->editor = e = g_new0(ui_editor, 1);
        e->value = g_strdup(n->strings[0]);
        e->cursor = e->anchor = strlen(e->value);
    }
    int lo = MIN(e->anchor, e->cursor), hi = MAX(e->anchor, e->cursor);
    bool shift = a.modifiers & SDL_KMOD_SHIFT, ctrl = a.modifiers & (SDL_KMOD_CTRL | SDL_KMOD_GUI);
    // Shortcuts follow the active keyboard layout, unlike game controls.
    if (ctrl && a.keycode >= SDLK_A && a.keycode <= SDLK_Z)
        a.code = SDL_SCANCODE_A + (a.keycode - SDLK_A);
    const char *insert = NULL;
    char *paste = NULL;
    if (a.kind == 9) {
        g_free(e->preedit);
        e->preedit = a.text && *a.text ? g_strdup(a.text) : NULL;
        if (e->preedit) {
            int index = CLAMP(a.preedit_start, 0, g_utf8_strlen(e->preedit, -1));
            e->composing = g_utf8_offset_to_pointer(e->preedit, index) - e->preedit;
        }
        ui_edit_invalidate(n);
        return false;
    }
    if (a.kind == 5 && e->preedit && a.code != SDL_SCANCODE_ESCAPE)
        return false;
    if (a.kind != 1 && !(a.kind == 2 && a.button) && a.kind != 5 && a.kind != 8 && a.kind != 11)
        return false;
    ui_edit_invalidate(n);
    if (e->preedit && a.kind != 8) {
        eng_window *w = eng_find_window(n->window);
        if (w && w->native)
            SDL_ClearComposition(w->native);
    }
    g_clear_pointer(&e->preedit, g_free);
    if (!e->preview)
        e->preview = pango_layout_copy(n->natural);
    PangoLayout *layout = e->preview;
    if (strcmp(pango_layout_get_text(layout), e->value))
        pango_layout_set_text(layout, e->value, -1);
    if (a.kind == 1 || a.kind == 2) {
        int index, trailing;
        pango_layout_xy_to_index(layout, (a.x - n->screen_x - n->box.cx + e->pan) * PANGO_SCALE,
                                 (a.y - n->screen_y - n->box.cy) * PANGO_SCALE, &index, &trailing);
        e->cursor = ui_cluster(layout, index, trailing);
        if (a.kind == 1)
            e->anchor = e->cursor;
    } else if (a.kind == 8)
        insert = a.text;
    else if (a.kind == 5) {
        if (ctrl && a.code == SDL_SCANCODE_A) {
            e->anchor = 0;
            e->cursor = strlen(e->value);
        } else if (ctrl && (a.code == SDL_SCANCODE_C || a.code == SDL_SCANCODE_X)) {
            if (hi > lo) {
                char *selection = g_strndup(e->value + lo, hi - lo);
                SDL_SetClipboardText(selection);
                g_free(selection);
                if (a.code == SDL_SCANCODE_X)
                    insert = "";
            }
        } else if (ctrl && a.code == SDL_SCANCODE_V)
            insert = paste = SDL_GetClipboardText();
        else if (ctrl && (a.code == SDL_SCANCODE_Z || a.code == SDL_SCANCODE_Y)) {
            bool redo = shift || a.code == SDL_SCANCODE_Y;
            ui_history *h = g_queue_pop_head(redo ? &e->redo : &e->undo);
            if (!h)
                return false;
            ui_checkpoint(redo ? &e->undo : &e->redo, e);
            g_free(e->value);
            e->value = g_strdup(h->text);
            e->cursor = h->cursor;
            e->anchor = h->anchor;
            g_free(h);
            return true;
        } else if (a.code == SDL_SCANCODE_BACKSPACE || a.code == SDL_SCANCODE_DELETE) {
            if (lo == hi) {
                if (a.code == SDL_SCANCODE_BACKSPACE)
                    lo = ui_stop(layout, lo, -1);
                else
                    hi = ui_stop(layout, hi, 1);
            }
            if (hi != lo)
                insert = "";
        } else if (a.code == SDL_SCANCODE_LEFT || a.code == SDL_SCANCODE_RIGHT ||
                   a.code == SDL_SCANCODE_HOME || a.code == SDL_SCANCODE_END) {
            if (a.code == SDL_SCANCODE_HOME || a.code == SDL_SCANCODE_END)
                e->cursor = a.code == SDL_SCANCODE_HOME ? 0 : (int)strlen(e->value);
            else {
                int index, trailing;
                pango_layout_move_cursor_visually(layout, TRUE, e->cursor, 0,
                                                  a.code == SDL_SCANCODE_LEFT ? -1 : 1, &index, &trailing);
                e->cursor = ui_cluster(layout, index, trailing);
            }
            if (!shift)
                e->anchor = e->cursor;
        }
    }
    if (!insert)
        return false;
    ui_checkpoint(&e->undo, e);
    g_queue_clear_full(&e->redo, g_free);
    int len = strcspn(insert, "\r\n");
    char *value = g_strdup_printf("%.*s%.*s%s", lo, e->value, len, insert, e->value + hi);
    SDL_free(paste);
    g_free(e->value);
    e->value = value;
    pango_layout_set_text(layout, value, -1);
    e->anchor = e->cursor = ui_stop(layout, lo + len, 0);
    return true;
}
ENG_API bool ui_default(void)
{
    ui_action a = ui_current();
    ui_node *n = ui_lookup(a.target);
    ui_requested_widget = (ui_widget_request){0};
    if (UI_WIDGETS) {
    ui_input *input = ui_dispatch_window;
    eng_window *window = !input && a.request && n ? ui_committed_window(n) : NULL;
    if (window && window->routing && n->committed == window->routing->revision) {
        input = window->routing;
        if (!ui_eligible(input, n))
            return false;
    }
    if (ui_widget_default(input, n, a))
        return false;
    }
    if (UI_ROWS) {
    if (a.kind == 5 && ui_dispatch_window && ui_list_key(ui_dispatch_window, n, a.code, true))
        return false;
    }
    if (a.kind == 7) {
        double step = a.flipped ? 40 : -40;
        double delta[] = {a.dx * step, a.dy * step};
        for (; n && (delta[0] || delta[1]); n = ui_parent(n)) {
            if (!n->style.scroll.active)
                continue;
            for (int i = 0; i < 2; i++) {
                double moved = ui_scroll_by(n, i, delta[i]);
                delta[i] -= moved;
                ui_pending |= moved != 0;
            }
        }
        return false;
    }
    if (UI_EDIT) {
    if (n && !n->disabled && n->style.control.role == 4 && n->natural)
        return ui_editor_input(n, a);
    }
    return false;
}
// The whole text must be one finite decimal number.
ENG_API double ui_number(const char *text, size_t length)
{
    char copy[64];
    if (!length || length >= sizeof(copy) || strspn(text, "+-.0123456789eE") < length)
        return NAN;
    memcpy(copy, text, length);
    copy[length] = 0;
    char *end;
    const double value = strtod(copy, &end);
    return end == copy + length && isfinite(value) ? value : NAN;
}
ENG_API bool ui_match(const char *text, size_t length, const char *part, size_t size)
{
    for (size_t i = 0; i + size <= length; ++i)
        if (!g_ascii_strncasecmp(text + i, part, size))
            return true;
    return false;
}
ENG_API double ui_offset(uint64_t id)
{
    const ui_node *n = ui_lookup(id);
    return n ? n->offset[1] : 0;
}
ENG_API void ui_focus_on(uint64_t id)
{
    ui_node *n = ui_lookup(id);
    for (size_t i = 0; i < eng_window_count; ++i) {
        ui_input *in = eng_windows[i].routing;
        if (in)
            ui_focus(in, ui_eligible(in, n) ? id + 1 : 0, false);
    }
}
// Zero is the cursor of the system.
static void ui_show_cursor(uint8_t shape)
{
    static const SDL_SystemCursor shapes[] = {SDL_SYSTEM_CURSOR_DEFAULT, SDL_SYSTEM_CURSOR_EW_RESIZE,
        SDL_SYSTEM_CURSOR_NWSE_RESIZE, SDL_SYSTEM_CURSOR_MOVE, SDL_SYSTEM_CURSOR_TEXT, SDL_SYSTEM_CURSOR_CROSSHAIR,
        SDL_SYSTEM_CURSOR_NS_RESIZE};
    static SDL_Cursor *cursors[SDL_arraysize(shapes)];
    static uint8_t shown;
    if (shape == shown || eng_virtual || eng_offscreen) return;
    shown = shape;
    if (!cursors[shape]) cursors[shape] = SDL_CreateSystemCursor(shapes[shape]);
    // A desktop without this shape keeps the one it shows.
    if (cursors[shape]) SDL_SetCursor(cursors[shape]);
}
// The cursor of the control that the mouse holds, or else is over: the divider
// of a SplitPane and a text field have theirs.
static uint8_t ui_cursor_of(ui_input *in)
{
    for (size_t i = 0; i < in->used; i++) {
        const ui_pointer *p = in->pointers + i;
        ui_node *n = p->device ? NULL : ui_owner(p->owner ? p->owner : p->hover);
        if (!n || !ui_eligible(in, n))
            continue;
        if (UI_WIDGETS && n->style.widget.kind == UI_WIDGET_SPLIT_HANDLE) {
            const ui_node *pane = ui_parent(n);
            return pane && pane->style.widget.axis == 1 ? 6 : 1;
        }
        return n->style.control.role == 4 ? 4 : 0;
    }
    return 0;
}
static void ui_follow_cursor(ui_input *in)
{
    // The inspector chooses at each tick.
    if (!eng_inspecting)
        ui_show_cursor(ui_cursor_of(in));
}
ENG_API void ui_inspect_input(bool open, bool capture, uint8_t cursor)
{
    eng_input_muted = open && capture;
    for (size_t i = 0; open && !cursor && i < eng_window_count; ++i)
        if (eng_windows[i].routing)
            cursor = ui_cursor_of(eng_windows[i].routing);
    ui_show_cursor(open ? cursor : 0);
    if (eng_inspecting == open)
        return;
    eng_inspecting = open;
    for (size_t i = 0; i < eng_window_count; ++i)
        eng_capture_pointer(&eng_windows[i]);
}
static bool eng_types(const eng_window *window)
{
    const ui_node *n = window->routing ? ui_owner(window->routing->focus) : NULL;
    return n && n->style.control.role == 4;
}
ENG_API const char *ui_edit_value(void)
{
    if (UI_EDIT) {
    ui_node *n = ui_lookup(ui_current().target);
    if (n && n->editor)
        return n->editor->value;
    }
    return "";
}
