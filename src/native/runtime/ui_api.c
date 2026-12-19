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
    bool flipped;
    uint64_t drop;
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
ENG_API bool ui_rows_begin(uint64_t, uint32_t, float, uint32_t, const char *, size_t, bool, bool, uint32_t);
ENG_API void ui_rows_add(uint64_t, uint64_t, const char *, size_t, double);
ENG_API ui_row_task ui_rows_next(void);
ENG_API void ui_rows_attach(uint64_t);
ENG_API bool ui_default(void);
ENG_API const char *ui_edit_value(void);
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
    ui_state states[4];
    ui_size dim;
    ui_spacing space;
    ui_flex flex;
    ui_item item;
    ui_position pos;
    ui_appearance appearance;
    bool root, has_color, text, image;
    ui_paint bg, fg, tint;
    ui_edges radius;
    ui_border border;
    ui_shadow shadow;
    ui_font font;
#if UI_ICON
    bool has_icon;
    uint8_t icon;
#endif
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
ENG_API void ui_move(uint64_t, uint32_t);
ENG_API void ui_ranges(const ui_range *, size_t, const uint32_t *, size_t);
ENG_API ui_style *ui_add(uint64_t, uint64_t);
ENG_API ui_style *ui_get(uint64_t);
ENG_API const char *ui_string(uint64_t, unsigned, const char *, size_t);
ENG_API void ui_source(uint64_t, const char *, const char *, size_t);
ENG_API void ui_finish(bool);
ENG_API ui_layout ui_result(uint64_t);
ENG_API bool ui_poll(void);
