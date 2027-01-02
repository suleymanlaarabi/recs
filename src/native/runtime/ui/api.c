// What a program can call in the interface.
typedef struct {
    float value;
    uint8_t unit;
} ui_length;
typedef struct {
    uint8_t r, g, b, a;
} ui_paint;
typedef struct {
    float v[4];
} ui_edges;
typedef struct {
    ui_length width, height, min_width, min_height, max_width, max_height;
    float ratio;
} ui_size;
typedef struct {
    ui_edges margin, padding;
} ui_spacing;
typedef struct {
    uint8_t axis, wrap;
    float gap[2];
    uint8_t justify, align, content;
} ui_flex;
typedef struct {
    ui_length basis;
    float grow, shrink;
    uint8_t align;
} ui_item;
typedef struct {
    uint8_t absolute;
    ui_length top, right, bottom, left;
    int32_t z;
} ui_position;
typedef struct {
    uint8_t visibility;
    float opacity;
    uint8_t overflow;
} ui_appearance;
typedef struct {
    ui_edges width;
    ui_paint color;
} ui_border;
typedef struct {
    float x, y, blur;
    ui_paint color;
} ui_shadow;
typedef struct {
    float size, weight, height;
    const char *family, *language;
    uint8_t direction;
} ui_font;
typedef struct {
    uint8_t role;
    bool disabled, checked;
    float value, min, max, step;
    uint8_t hit;
    const char *name;
    bool modal, overlay;
    uint8_t check_style;
    ui_paint accent;
} ui_control;
typedef struct {
    ui_paint background, color;
    float opacity;
    ui_paint outline;
    unsigned mask;
    ui_shadow shadow;
} ui_state;
typedef struct {
    ui_paint canvas, surface, raised, border, text, muted, accent, on_accent, focus;
    ui_paint success, on_success, warning, on_warning, danger, on_danger;
} ui_palette;
typedef struct {
    float caption_size, body_size, section_size, title_size;
    uint16_t caption_weight, body_weight, section_weight, title_weight;
    float caption_line_height, body_line_height, section_line_height, title_line_height;
    const char *family;
} ui_typography;
typedef struct {
    float control_height, compact_height, icon_size, border_width, focus_width, focus_offset;
    float panel_radius, control_radius, panel_padding, control_padding, gap;
    ui_shadow overlay_shadow;
} ui_metrics;
typedef struct {
    ui_paint background, color;
    ui_border border;
    ui_shadow shadow;
    float radius;
    ui_edges padding;
    float gap, height;
    struct { float size; uint16_t weight; float line_height; } font;
} ui_recipe_base;
typedef struct {
    ui_recipe_base base;
    ui_state hover, focus_visible, pressed, disabled, checked, invalid;
} ui_recipe;
typedef struct {
    ui_recipe panel, button[4], input, checkbox, toggle, slider, badge[4], progress, separator;
    ui_recipe modal, menu, tooltip, divider, row, swatch, tabs[4];
} ui_recipes;
typedef struct {
    ui_palette palette;
    ui_typography typography;
    ui_metrics metrics;
    ui_recipes recipes;
} ui_theme;
typedef struct {
    uint8_t kind, variant, density, level, tone, status;
} ui_look;
ENG_API void ui_set_theme(uint64_t, bool, const void *, const ui_typography *,
                          const void *, const void *, const char *, size_t);
typedef struct {
    uint8_t kind;
    const char *label;
    uint32_t index;
    bool open, expanded;
    float initial_split, min_first, min_second;
    uint8_t axis, variant;
    bool fitted;
} ui_widget;
typedef struct {
    uint8_t kind;
    uint64_t target, source;
    uint32_t index;
} ui_widget_request;
ENG_API ui_widget_request ui_widget_current(void);
typedef struct {
    uint64_t target;
    bool click, activate;
    float x, y;
    uint16_t button;
    float value;
    uint32_t steps;
    bool request;
    uint32_t kind, code, hover;
    uint64_t device;
    float dx, dy;
    char *text;
    unsigned modifiers, keycode;
    int preedit_start;
    bool flipped, outside_popup;
    uint64_t drop;
    bool pointer_captured;
    float grab_offset;
} ui_action;
typedef struct {
    uint64_t current;
    unsigned stage;
    float x, y;
} ui_step;
ENG_API ui_step ui_route_step(uint32_t);
typedef struct {
    bool done, remove, refresh;
    uint64_t row, source, target;
} ui_row_task;
ENG_API void ui_rows_touch(uint64_t);
ENG_API float ui_table_extent(uint64_t);
ENG_API bool ui_rows_begin(uint64_t, uint32_t, float, uint32_t, const char *, size_t, bool, bool, uint32_t);
ENG_API void ui_rows_add(uint64_t, uint64_t, const char *, size_t, double);
ENG_API ui_row_task ui_rows_next(void);
ENG_API void ui_rows_attach(uint64_t);
ENG_API bool ui_default(void);
ENG_API const char *ui_edit_value(void);
ENG_API double ui_number(const char *text, size_t length);
ENG_API bool ui_match(const char *text, size_t length, const char *part, size_t size);
ENG_API double ui_offset(uint64_t id);
ENG_API void ui_aim(uint64_t window, float x, float y);
ENG_API uint32_t ui_aimed(uint32_t depth);
ENG_API void ui_frame(uint64_t id);
ENG_API float ui_framed(uint32_t index);
ENG_API void ui_focus_on(uint64_t id);
ENG_API void ui_inspect_input(bool open, bool capture, uint8_t cursor);
ENG_API void ui_prevent(void);
ENG_API bool ui_next(void);
ENG_API ui_action ui_current(void);
typedef struct {
    bool active;
    float requested[2];
    bool enabled[2];
} ui_scroll;
typedef struct {
    const char *site;
    ui_scroll scroll;
    uint64_t neighbors[4];
    ui_control control;
    ui_state states[6];
    ui_size dim;
    ui_spacing space;
    ui_flex flex;
    ui_item item;
    ui_position pos;
    ui_appearance appearance;
    bool root, has_color, text, image, theme, field;
    bool has_background, has_border, has_shadow, has_radius;
    ui_look look;
    ui_widget widget;
    uint64_t selected, source;
    uint32_t explicit_geometry;
    ui_paint bg, fg, tint;
    ui_edges radius;
    ui_border border;
    ui_shadow shadow;
    ui_font font;
    bool has_icon;
    uint8_t icon;
    float icon_size;
    uint32_t lines;
    bool ellipsis;
    uint8_t align, fit;
} ui_style;
typedef struct {
    float x, y, w, h, cx, cy, cw, ch, baseline, ew, eh;
    uint32_t clip;
} ui_layout;
typedef struct {
    uint32_t slot, first, count;
} ui_range;
ENG_API void ui_begin(void);
ENG_API bool ui_full(void);
ENG_API void ui_mark_structure(void);
ENG_API bool ui_contains(uint64_t);
ENG_API void ui_mark_delta(uint64_t);
ENG_API uint64_t ui_delta(void);
ENG_API uint64_t ui_delta_parent(uint64_t);
ENG_API uint64_t ui_next_result(void);
ENG_API void ui_move(uint64_t, uint32_t);
ENG_API void ui_ranges(const ui_range *, size_t, const uint32_t *, size_t);
ENG_API ui_style *ui_add(uint64_t, uint64_t);
ENG_API ui_style *ui_get(uint64_t);
ENG_API const char *ui_string(uint64_t, unsigned, const char *, size_t);
ENG_API void ui_source(uint64_t, const char *, const char *, size_t);
ENG_API void ui_finish(bool);
ENG_API ui_layout ui_result(uint64_t);
ENG_API bool ui_poll(void);
// The program object builds and reads these with the same layouts.
_Static_assert(sizeof(ui_style) == 688 && sizeof(ui_theme) == 7672 && sizeof(ui_action) == 104
               && sizeof(ui_layout) == 48 && sizeof(ui_row_task) == 32 && sizeof(ui_step) == 24
               && sizeof(ui_widget_request) == 32, "UI boundary layout");
