// Scripted input: `TICK[-LAST]:ACTION` steps separated by spaces. Ticks start
// at 1. Steps become SDL events of the primary window, so gameplay and UI read
// them exactly like a device.
//   KEY or MouseLeft/MouseMiddle/MouseRight  held from TICK through LAST
//   MouseLeft@X,Y                            moves the pointer first
//   Move@X,Y   Look@DX,DY   Wheel@DY         repeated on each tick
typedef struct {
    uint64_t first, last;
    enum { ENG_KEY, ENG_CLICK, ENG_MOVE, ENG_LOOK, ENG_WHEEL } kind;
    uint32_t code;
    bool placed;
    float x, y;
} eng_step;

static eng_step *eng_script;
static size_t eng_script_count, eng_script_capacity;
static uint64_t eng_script_tick;
static float eng_pointer_x, eng_pointer_y;

static __attribute__((cold, noreturn)) void eng_script_error(const char *step, const char *problem)
{
    char message[256];
    snprintf(message, sizeof(message), "--input step `%.*s`: %s", (int)strcspn(step, " "), step, problem);
    eng_error(message);
}

static SDL_Scancode eng_scancode(const char *name)
{
    // The keys that SDL calls by another name than `Key`.
    static const struct {
        const char *name;
        SDL_Scancode code;
    } keys[] = {
        {"Enter", SDL_SCANCODE_RETURN},
        {"Minus", SDL_SCANCODE_MINUS},
        {"Equals", SDL_SCANCODE_EQUALS},
        {"LeftBracket", SDL_SCANCODE_LEFTBRACKET},
        {"RightBracket", SDL_SCANCODE_RIGHTBRACKET},
        {"Backslash", SDL_SCANCODE_BACKSLASH},
        {"Semicolon", SDL_SCANCODE_SEMICOLON},
        {"Apostrophe", SDL_SCANCODE_APOSTROPHE},
        {"Grave", SDL_SCANCODE_GRAVE},
        {"Comma", SDL_SCANCODE_COMMA},
        {"Period", SDL_SCANCODE_PERIOD},
        {"Slash", SDL_SCANCODE_SLASH},
        {"NumpadDivide", SDL_SCANCODE_KP_DIVIDE},
        {"NumpadMultiply", SDL_SCANCODE_KP_MULTIPLY},
        {"NumpadMinus", SDL_SCANCODE_KP_MINUS},
        {"NumpadPlus", SDL_SCANCODE_KP_PLUS},
        {"NumpadEnter", SDL_SCANCODE_KP_ENTER},
        {"NumpadPeriod", SDL_SCANCODE_KP_PERIOD},
        {"IntlBackslash", SDL_SCANCODE_NONUSBACKSLASH},
        {"LeftSuper", SDL_SCANCODE_LGUI},
        {"RightSuper", SDL_SCANCODE_RGUI},
    };
    for (size_t i = 0; i < sizeof(keys) / sizeof(*keys); ++i)
        if (strcmp(name, keys[i].name) == 0)
            return keys[i].code;
    static const struct {
        const char *prefix;
        SDL_Scancode one;
    } digits[] = {{"Digit", SDL_SCANCODE_1}, {"Numpad", SDL_SCANCODE_KP_1}};
    for (size_t i = 0; i < 2; ++i) {
        const size_t length = strlen(digits[i].prefix);
        const char *digit = name + length;
        // 0 follows 9 on both rows.
        if (strncmp(name, digits[i].prefix, length) == 0 && *digit >= '0' && *digit <= '9' && !digit[1])
            return (SDL_Scancode)(digits[i].one + (*digit + 9 - '0') % 10);
    }
    const SDL_Scancode code = SDL_GetScancodeFromName(name);
    if (code != SDL_SCANCODE_UNKNOWN)
        return code;
    // `LeftShift` is "Left Shift" for SDL.
    char spaced[64];
    size_t length = 0;
    for (const char *p = name; *p && length < sizeof(spaced) - 2; ++p) {
        if (p != name && *p >= 'A' && *p <= 'Z')
            spaced[length++] = ' ';
        spaced[length++] = *p;
    }
    spaced[length] = 0;
    return SDL_GetScancodeFromName(spaced);
}

static uint64_t eng_script_number(const char *step, const char **text)
{
    if (**text < '0' || **text > '9')
        eng_script_error(step, "expected TICK:ACTION or FIRST-LAST:ACTION");
    char *end;
    const uint64_t value = strtoull(*text, &end, 10);
    *text = end;
    return value;
}

static float eng_script_float(const char *step, const char **text)
{
    char *end;
    const float value = strtof(*text, &end);
    if (end == *text || !isfinite(value))
        eng_script_error(step, "expected a number after @");
    *text = end;
    return value;
}

static void eng_read_script(const char *text)
{
    for (;;) {
        text += strspn(text, " \t\n");
        if (!*text)
            return;
        const char *begin = text;
        eng_step step = {.first = eng_script_number(begin, &text)};
        step.last = step.first;
        if (*text == '-') {
            ++text;
            step.last = eng_script_number(begin, &text);
        }
        if (!step.first || step.last < step.first)
            eng_script_error(begin, "ticks start at 1 and the last one cannot precede the first");
        if (*text++ != ':')
            eng_script_error(begin, "expected `:` after the ticks");
        char name[48];
        const size_t length = strcspn(text, "@ \t\n");
        if (!length || length >= sizeof(name))
            eng_script_error(begin, "expected a key or mouse action");
        memcpy(name, text, length);
        name[length] = 0;
        text += length;
        if (!strcmp(name, "Move")) step.kind = ENG_MOVE;
        else if (!strcmp(name, "Look")) step.kind = ENG_LOOK;
        else if (!strcmp(name, "Wheel")) step.kind = ENG_WHEEL;
        else if (!strncmp(name, "Mouse", 5)) {
            step.kind = ENG_CLICK;
            step.code = !strcmp(name + 5, "Left") ? SDL_BUTTON_LEFT : !strcmp(name + 5, "Middle") ? SDL_BUTTON_MIDDLE
                : !strcmp(name + 5, "Right") ? SDL_BUTTON_RIGHT : 0;
            if (!step.code)
                eng_script_error(begin, "expected MouseLeft, MouseMiddle or MouseRight");
        } else {
            step.code = eng_scancode(name);
            if (!step.code)
                eng_script_error(begin, "unknown key; use names such as Space, Left, A or LeftShift");
        }
        if (*text == '@') {
            if (step.kind == ENG_KEY)
                eng_script_error(begin, "a key takes no position");
            ++text;
            step.placed = true;
            step.x = eng_script_float(begin, &text);
            if (step.kind != ENG_WHEEL) {
                if (*text++ != ',')
                    eng_script_error(begin, "expected X,Y after @");
                step.y = eng_script_float(begin, &text);
            }
        } else if (step.kind != ENG_KEY && step.kind != ENG_CLICK) {
            eng_script_error(begin, "expected @ and its values");
        }
        if (*text && !strchr(" \t\n", *text))
            eng_script_error(begin, "unexpected text at the end");
        eng_script = eng_reserve(eng_script, &eng_script_capacity, eng_script_count + 1, sizeof(*eng_script));
        eng_script[eng_script_count++] = step;
    }
}

static void eng_push(SDL_Event event)
{
    if (!SDL_PushEvent(&event))
        eng_sdl_error("cannot queue scripted input");
}

// The buttons that the script holds, as motion events report them.
static SDL_MouseButtonFlags eng_script_buttons;
static void eng_move_pointer(SDL_WindowID window, float dx, float dy)
{
    eng_pointer_x += dx;
    eng_pointer_y += dy;
    eng_push((SDL_Event){.motion = {.type = SDL_EVENT_MOUSE_MOTION, .windowID = window,
        .state = eng_script_buttons,
        .x = eng_pointer_x, .y = eng_pointer_y, .xrel = dx, .yrel = dy}});
}

// A key writes its character in the field that has the focus, as a keyboard does.
static void eng_type(SDL_WindowID window, SDL_Keycode key)
{
    // The event keeps the address of its text.
    static char typed[128][2];
    if (key < ' ' || key > '~')
        return;
    typed[key][0] = (char)key;
    eng_push((SDL_Event){.text = {.type = SDL_EVENT_TEXT_INPUT, .windowID = window, .text = typed[key]}});
}

static bool eng_step_held(const eng_step *step, uint64_t tick)
{
    return tick >= step->first && tick <= step->last;
}

// Overlapping or touching steps of one key form a single press.
static bool eng_held(const eng_step *like, uint64_t tick)
{
    for (size_t i = 0; i < eng_script_count; ++i)
        if (eng_script[i].kind == like->kind && eng_script[i].code == like->code
            && eng_step_held(&eng_script[i], tick))
            return true;
    return false;
}

static void eng_play_script(void)
{
    if (!eng_script_count || !eng_window_count)
        return;
    const SDL_WindowID window = eng_windows[0].native_id;
    const uint64_t tick = eng_script_tick;
    for (size_t i = 0; i < eng_script_count; ++i) {
        const eng_step *step = &eng_script[i];
        const bool active = eng_step_held(step, tick);
        if (step->kind == ENG_KEY || step->kind == ENG_CLICK) {
            if (active && step->placed && tick == step->first)
                eng_move_pointer(window, step->x - eng_pointer_x, step->y - eng_pointer_y);
            const bool down = tick == step->first;
            if (!(down || tick == step->last + 1) || eng_held(step, tick - 1) == down || eng_held(step, tick) != down)
                continue;
            if (step->kind == ENG_KEY) {
                const SDL_Keycode key = SDL_GetKeyFromScancode(step->code, SDL_KMOD_NONE, false);
                eng_push((SDL_Event){.key = {.type = down ? SDL_EVENT_KEY_DOWN : SDL_EVENT_KEY_UP, .windowID = window,
                    .scancode = step->code, .key = key, .down = down}});
                if (down && SDL_TextInputActive(eng_windows[0].native))
                    eng_type(window, key);
            } else {
                if (down) eng_script_buttons |= SDL_BUTTON_MASK(step->code);
                else eng_script_buttons &= ~SDL_BUTTON_MASK(step->code);
                eng_push((SDL_Event){.button = {.type = down ? SDL_EVENT_MOUSE_BUTTON_DOWN : SDL_EVENT_MOUSE_BUTTON_UP,
                    .windowID = window, .button = step->code, .down = down, .clicks = 1,
                    .x = eng_pointer_x, .y = eng_pointer_y}});
            }
        } else if (active) {
            if (step->kind == ENG_MOVE)
                eng_move_pointer(window, step->x - eng_pointer_x, step->y - eng_pointer_y);
            else if (step->kind == ENG_LOOK)
                eng_move_pointer(window, step->x, step->y);
            else
                eng_push((SDL_Event){.wheel = {.type = SDL_EVENT_MOUSE_WHEEL, .windowID = window, .y = step->x,
                    .mouse_x = eng_pointer_x, .mouse_y = eng_pointer_y}});
        }
    }
}
