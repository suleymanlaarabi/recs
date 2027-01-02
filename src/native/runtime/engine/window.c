// Native windows, their events and the input the simulation reads.

// Startup work can mark changes first. Everything starts dirty, except the
// links of a tree that is complete at compile time.
ENG_API void eng_start(bool finite, const char *screenshot, const char *input)
{
    eng_virtual = finite && !screenshot;
    eng_offscreen = screenshot || input;
    eng_screenshot = screenshot;
    if (input) eng_read_script(input);
#if ENG_UI
    eng_dirty |= 512u;
#endif
    eng_dirty |= (ENG_HIERARCHY && !eng_scene.node_count ? 63u : 15u) | 256u;
    if (ENG_EFFECTS & ENG_VISIBLE) eng_dirty |= 4096u;
    if (eng_scene.surface_count) eng_dirty |= 8192u;
    if (ENG_HIERARCHY) {
    if (eng_scene.node_count) {
        eng_nodes = eng_scene.nodes;
        eng_motions = eng_scene.motion;
        eng_node_capacity = eng_scene.node_count;
    }
    }
}

// Missing before SDL 3.4.
extern __attribute__((weak)) bool SDLCALL SDL_SavePNG(SDL_Surface *surface, const char *file);

static void eng_open_video(void)
{
    if (eng_video)
        return;
    SDL_SetHintWithPriority(SDL_HINT_QUIT_ON_LAST_WINDOW_CLOSE, "0", SDL_HINT_OVERRIDE);
    if (eng_offscreen)
        SDL_SetHintWithPriority(SDL_HINT_VIDEO_DRIVER, "offscreen", SDL_HINT_OVERRIDE);
    if (!SDL_InitSubSystem(SDL_INIT_VIDEO))
        eng_sdl_error("cannot initialize video");
    eng_video = true;
    if (UI_CONTROL && !eng_offscreen) {
    SDL_InitSubSystem(SDL_INIT_GAMEPAD);
    }
    if (!eng_virtual) {
        gpu_open();
        gpu.readable = eng_screenshot || getenv("RECS_CONTROL");
    }
}

ENG_API void eng_begin_sync(void)
{
    for (size_t i = 0; i < eng_canvas_count; i++) eng_canvases[i].seen = false;
    eng_keep_alive = false;
    for (size_t i = 0; i < eng_window_count; ++i)
        eng_windows[i].seen = false;
}

static void eng_update_size(eng_window *window)
{
    int width = 0, height = 0, pixels_x = 0, pixels_y = 0;
    if (!SDL_GetWindowSize(window->native, &width, &height)
        || !SDL_GetWindowSizeInPixels(window->native, &pixels_x, &pixels_y))
        eng_sdl_error("cannot read Window size");
#if ENG_UI
    window->ui_scale = SDL_GetWindowDisplayScale(window->native);
    if (!(window->ui_scale > 0))
        window->ui_scale = width && pixels_x ? (float)pixels_x / width : 1;
    window->ui_input_scale = SDL_GetWindowPixelDensity(window->native) / window->ui_scale;
    width = (int)roundf(pixels_x / window->ui_scale);
    height = (int)roundf(pixels_y / window->ui_scale);
    eng_dirty |= 1024u;
#endif
    window->size = (eng_size){(uint32_t)width, (uint32_t)height, (uint32_t)pixels_x, (uint32_t)pixels_y};
}

static void eng_create_pipelines(void);
static void eng_release_target(eng_target *target);
static void eng_claim_screen(eng_target *screen, SDL_Window *native)
{
    const bool first = !gpu.surface_format;
    gpu_open_swapchain(&screen->swapchain, native, ENG_UI);
    if (first)
        eng_create_pipelines();
}

// Surfaces come and go with their native window, on this thread. The
// renderer is idle meanwhile.
static void eng_open_screen(const eng_window *window)
{
    eng_wait_renderer();
    eng_screens = eng_reserve(eng_screens, &eng_screen_capacity, eng_screen_count + 1, sizeof(*eng_screens));
    eng_target *screen = &eng_screens[eng_screen_count++];
    *screen = (eng_target){.id = window->id};
    eng_claim_screen(screen, window->native);
}

static void eng_close_screen(uint64_t id)
{
    eng_wait_renderer();
    for (size_t i = 0; i < eng_screen_count; ++i) {
        if (eng_screens[i].id != id) continue;
        eng_release_target(&eng_screens[i]);
        memmove(&eng_screens[i], &eng_screens[i + 1], (--eng_screen_count - i) * sizeof(*eng_screens));
        return;
    }
}

static void eng_capture_pointer(eng_window *window)
{
    const bool relative = window->relative_mouse && !eng_inspecting;
    if (window->native && SDL_GetWindowRelativeMouseMode(window->native) != relative
        && !SDL_SetWindowRelativeMouseMode(window->native, relative) && !eng_offscreen)
        eng_sdl_error("cannot change Window relative mouse mode");
}

ENG_API void eng_set_window(uint64_t id, const char *title, size_t length, uint32_t width,
                           uint32_t height, eng_color clear, bool relative_mouse, bool fullscreen)
{
    if (!width || !height || width > INT_MAX || height > INT_MAX)
        eng_error("Window dimensions must be positive and fit in a signed 32-bit integer");
    eng_window *window = eng_find_window(id);
    if (window && eng_find_canvas(id)) eng_error("CameraCanvas and Window require distinct entities");
    if (!window) {
        eng_windows = eng_reserve(eng_windows, &eng_window_capacity, eng_window_count + 1,
                                  sizeof(*eng_windows));
        window = &eng_windows[eng_window_count++];
        *window = (eng_window){.id = id};
    }
    window->seen = true;
    window->clear = clear;
    if (eng_virtual && !eng_offscreen) {
        window->width = width;
        window->height = height;
        if (ENG_INPUT & 8) {
        window->size = (eng_size){width, height, width, height};
        }
        return;
    }
    const bool title_changed = !window->title || length != window->title_size
        || memcmp(title, window->title, length);
    if (title_changed) {
        if (memchr(title, 0, length))
            eng_error("Window title contains a null byte");
        window->title = eng_reserve(window->title, &window->title_capacity, length + 1, 1);
        memcpy(window->title, title, length);
        window->title[length] = 0;
        window->title_size = length;
    }
    if (!window->native) {
        // Opening the device touches renderer state.
        eng_wait_renderer();
        eng_open_video();
    }
    int native_width = (int)width, native_height = (int)height;
#if ENG_UI
    // Some platforms use physical window units even with a high-DPI surface.
    float density = window->native ? SDL_GetWindowPixelDensity(window->native) : 1;
    float scale = window->native ? SDL_GetWindowDisplayScale(window->native)
                                 : SDL_GetDisplayContentScale(SDL_GetPrimaryDisplay());
    if (scale > 0 && density > 0) {
        native_width = (int)fmin(INT_MAX, fmax(1, round(width * (double)scale / density)));
        native_height = (int)fmin(INT_MAX, fmax(1, round(height * (double)scale / density)));
    }
#endif
    if (!window->native) {
        window->native = SDL_CreateWindow(window->title, native_width, native_height,
            (eng_virtual ? 0 : SDL_WINDOW_VULKAN) | SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY);
        if (!window->native)
            eng_sdl_error("cannot create Window");
        if (!eng_virtual)
            eng_open_screen(window);
        window->native_id = SDL_GetWindowID(window->native);
        if (ENG_INPUT & 4) {
        window->input.focused = (SDL_GetWindowFlags(window->native) & SDL_WINDOW_INPUT_FOCUS) != 0;
        }
        if (ENG_INPUT & 8) {
        eng_update_size(window);
        }
    } else {
        if (title_changed && !SDL_SetWindowTitle(window->native, window->title))
            eng_sdl_error("cannot update Window title");
        if ((width != window->width || height != window->height)
            && !SDL_SetWindowSize(window->native, native_width, native_height))
            eng_sdl_error("cannot update Window size");
    }
    // SDL can apply the request asynchronously. Send it once per change.
    if (window->fullscreen != fullscreen) {
        if (!SDL_SetWindowFullscreen(window->native, fullscreen))
            eng_sdl_error("cannot change Window fullscreen mode");
        window->fullscreen = fullscreen;
    }
    window->relative_mouse = relative_mouse;
    eng_capture_pointer(window);
    window->width = width;
    window->height = height;
}

static void eng_destroy_window(eng_window *window)
{
#if ENG_UI
    if (UI_ATK) {
    ui_access_drop(window);
    }
    ui_disconnect(window);
    ui_release(window->ui);
#endif
    if (window->native) {
        eng_close_screen(window->id);
        SDL_DestroyWindow(window->native);
    }
    free(window->title);
}

ENG_API void eng_end_sync(void)
{
    for (size_t i = eng_canvas_count; i-- > 0;) {
        eng_window *w = &eng_canvases[i];
        if (w->seen) continue;
        eng_destroy_window(w);
        *w = eng_canvases[--eng_canvas_count];
        if (i < eng_canvas_count) eng_set_slot(&eng_canvas_slots, w->id, i);
        eng_dirty |= 1024;
    }
    // Keep windows in opening order so the oldest live window is primary.
    size_t count = 0;
    while (count < eng_window_count && eng_windows[count].seen)
        ++count;
    for (size_t i = count; i < eng_window_count; ++i) {
        eng_window *window = &eng_windows[i];
        if (window->seen) {
            eng_windows[count++] = *window;
        } else {
            eng_destroy_window(window);
        }
    }
    eng_window_count = count;
    if (eng_window_count)
        eng_had_window = true;
    else if (eng_had_window && !eng_keep_alive)
        *eng_scene.stop = 1;
}

static void eng_update_button(uint8_t *state, bool down)
{
    if (down && !(*state & 1))
        *state |= 3;
    else if (!down && (*state & 1))
        *state = (*state & 2) | 4;
}

// Whether no control of the interface is under a point of the window.
static bool eng_in_scene(const eng_window *window, float x, float y)
{
#if ENG_UI
    return window->relative_mouse || !ui_takes(window, x * window->ui_input_scale, y * window->ui_input_scale);
#else
    (void)window, (void)x, (void)y;
    return true;
#endif
}

ENG_API void eng_poll(void)
{
    eng_any_close = false;
    ++eng_script_tick;
    if (!eng_video)
        return;
    for (size_t i = 0; i < eng_window_count; ++i) {
        eng_window *window = &eng_windows[i];
        window->close_requested = false;
        if (ENG_INPUT & 4) {
        window->input.dx = 0;
        window->input.dy = 0;
        window->input.wheel = 0;
        }
        if (ENG_INPUT & 1) {
        for (size_t key = 0; key < sizeof(window->keys); ++key)
            window->keys[key] &= 1;
        }
        if (ENG_INPUT & 2) {
        for (size_t button = 0; button < sizeof(window->buttons); ++button)
            window->buttons[button] &= 1, window->scene_buttons[button] &= 1;
        }
    }
#if ENG_UI
    if (UI_ATK)
        ui_access_pump();
#endif
    eng_play_script();
    SDL_Event event;
    while (SDL_PollEvent(&event)) {
        eng_window *window;
#if ENG_UI
        if (event.type == SDL_EVENT_KEY_DOWN && event.key.scancode == SDL_SCANCODE_F12)
            ui_inspect(event.key.windowID);
#endif
#if ENG_UI
        if (UI_CONTROL)
            ui_collect(&event);
#endif
        switch (event.type) {
        case SDL_EVENT_QUIT:
            *eng_scene.stop = 1;
            break;
        case SDL_EVENT_WINDOW_CLOSE_REQUESTED:
            window = eng_find_native(event.window.windowID);
            if (window) {
                window->close_requested = true;
                eng_any_close = true;
            }
            break;
        case SDL_EVENT_WINDOW_RESIZED:
        case SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED:
        #if ENG_UI
        case SDL_EVENT_WINDOW_DISPLAY_SCALE_CHANGED:
        #endif
            window = eng_find_native(event.window.windowID);
            if (window)
                eng_update_size(window);
            break;
        case SDL_EVENT_WINDOW_FOCUS_GAINED:
            window = eng_find_native(event.window.windowID);
            if (window)
                window->input.focused = true;
            break;
        case SDL_EVENT_WINDOW_FOCUS_LOST:
            window = eng_find_native(event.window.windowID);
            if (!window)
                break;
            if (ENG_INPUT & 4) {
            window->input.focused = false;
            }
            if (ENG_INPUT & 1) {
            for (size_t key = 0; key < sizeof(window->keys); ++key)
                eng_update_button(&window->keys[key], false);
            }
            if (ENG_INPUT & 2) {
            for (size_t button = 0; button < sizeof(window->buttons); ++button)
                eng_update_button(&window->buttons[button], false), eng_update_button(&window->scene_buttons[button], false);
            }
            break;
        case SDL_EVENT_KEY_DOWN:
        case SDL_EVENT_KEY_UP:
            window = eng_find_native(event.key.windowID);
            if (window && !event.key.repeat && (unsigned)event.key.scancode < sizeof(window->keys))
                eng_update_button(&window->keys[event.key.scancode], event.type == SDL_EVENT_KEY_DOWN);
            // The letter that the layout prints, unlike the keys of a game.
            if (window && event.type == SDL_EVENT_KEY_DOWN && !event.key.repeat && eng_inspecting && !eng_types(window)
                && ((window->keys[SDL_SCANCODE_LCTRL] | window->keys[SDL_SCANCODE_RCTRL]) & 1)) {
                const bool back = !((window->keys[SDL_SCANCODE_LSHIFT] | window->keys[SDL_SCANCODE_RSHIFT]) & 1);
                if (event.key.key == SDLK_Z) eng_edit_key = back ? 3 : 4;
                else if (event.key.key == SDLK_Y) eng_edit_key = 4;
            }
            break;
        case SDL_EVENT_MOUSE_BUTTON_DOWN:
        case SDL_EVENT_MOUSE_BUTTON_UP:
            window = eng_find_native(event.button.windowID);
            if (window && event.button.button < sizeof(window->buttons)) {
                const bool down = event.type == SDL_EVENT_MOUSE_BUTTON_DOWN;
                eng_update_button(&window->buttons[event.button.button], down);
                // A press that begins in the scene stays there until its release.
                if (!down || eng_in_scene(window, event.button.x, event.button.y))
                    eng_update_button(&window->scene_buttons[event.button.button], down);
            }
            break;
        case SDL_EVENT_MOUSE_WHEEL:
            window = eng_find_native(event.wheel.windowID);
            if (window && eng_in_scene(window, event.wheel.mouse_x, event.wheel.mouse_y))
                window->input.wheel += event.wheel.direction == SDL_MOUSEWHEEL_FLIPPED ? -event.wheel.y : event.wheel.y;
            break;
        case SDL_EVENT_MOUSE_MOTION:
            window = eng_find_native(event.motion.windowID);
            if (window) {
                #if ENG_UI
                const float scale = window->ui_input_scale;
                #else
                const float scale = 1;
                #endif
                window->input.x = event.motion.x * scale;
                window->input.y = event.motion.y * scale;
                // A captured mouse counts its own steps, whatever the scale of the screen.
                const float step = window->relative_mouse ? 1 : scale;
                window->input.dx += event.motion.xrel * step;
                window->input.dy += event.motion.yrel * step;
            }
            break;
        default:
            break;
        }
    }
}

#if !ENG_UI
static bool eng_types(const eng_window *window)
{
    (void)window;
    return false;
}
#endif

ENG_API bool eng_close_requested(uint64_t id)
{
    eng_window *window = eng_find_window(id);
    return window && window->close_requested;
}

ENG_API bool eng_button(const eng_window *window, uint16_t code, uint8_t flag, bool mouse)
{
    if (ENG_INPUT & 3) {
    if (code & 0x8000) code &= 0x7fff;
    else if (eng_input_muted || (eng_inspecting && !mouse && eng_types(window))) return false;
    if (ENG_INPUT & 2) {
    if (mouse) {
        const uint8_t *buttons = code & 0x4000 ? window->scene_buttons : window->buttons;
        code &= 0x3fff;
        return code < sizeof(window->buttons) && (buttons[code] & flag);
    }
    }
    if (ENG_INPUT & 1) {
    if (!mouse)
        return code < sizeof(window->keys) && (window->keys[code] & flag);
    }
    }
    return false;
}

ENG_API eng_input eng_get_input(uint64_t id)
{
    if (ENG_INPUT & 4) {
    const eng_window *window = eng_find_window(id);
    if (window) {
        eng_input input = window->input;
        if (eng_input_muted || (eng_inspecting && window->relative_mouse)) input.dx = input.dy = input.wheel = 0;
        return input;
    }
    }
    return (eng_input){0};
}

ENG_API eng_size eng_get_size(uint64_t id)
{
    if (ENG_INPUT & 8) {
    const eng_window *window = eng_find_window(id);
    if (window)
        return window->size;
    }
    return (eng_size){0};
}
