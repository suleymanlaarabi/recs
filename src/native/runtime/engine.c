#if ENG_UI
typedef struct ui_view ui_view;
struct ui_layer;
static void ui_release(ui_view *);
static void ui_release_layer(struct ui_layer *);
static void ui_shutdown(void);
static void ui_collect(SDL_Event *);
static void ui_inspect(SDL_WindowID);
static void ui_access_update(eng_window *);
static void ui_access_drop(eng_window *);
static void ui_access_shutdown(void);
static void ui_access_pump(void);
static void ui_disconnect(eng_window *);
typedef struct ui_input ui_input;
#endif
// The simulation's side of a Window or CameraCanvas.
struct eng_window {
#if ENG_UI
    ui_view *ui;
    ui_input *routing;
    float ui_scale, ui_input_scale;
    // Roots of this window, linked through `ui_root_links`.
    uint32_t ui_first_root, ui_last_root;
    // Pending geometry, focus and paint. A stale canvas repaints when it is drawn.
    bool ui_geometry, ui_navigation, ui_paint, ui_stale, ui_shown;
#endif
    uint64_t id;
    SDL_Window *native;
    SDL_WindowID native_id;
    uint64_t refresh, focus_canvas, captured_display, hover_canvas, captured_view;
    bool canvas_capture, invalidated;
    eng_color clear;
    bool seen, close_requested, fullscreen, relative_mouse;
    uint32_t width, height;
    char *title;
    size_t title_size, title_capacity;
    eng_input input;
    eng_size size;
    uint8_t keys[SDL_SCANCODE_COUNT];
    uint8_t buttons[8], scene_buttons[8]; // the second: presses that no control took
};

// The panel of `recs run --inspect` is open: it frees a captured pointer and
// keeps the keys typed in a field. The game hears nothing when the panel has the pointer.
static bool eng_inspecting, eng_input_muted;
static bool eng_types(const eng_window *window);
#if ENG_UI
static bool ui_takes(const eng_window *window, float x, float y);
#endif

// The renderer's side. It follows the packets and never reads the one above.
typedef struct {
    uint64_t id;
    gpu_swapchain swapchain;
    gpu_image *canvas, *depth;
    uint64_t refresh, last_render;
    bool rendering, invalidated, rendered, has_scene, scene_dirty, displayed, minimized;
    eng_color clear;
    uint32_t width, height, pixel_width, pixel_height;
#if ENG_UI
    struct ui_layer *ui;
#endif
} eng_target;

#define ENG_PERSISTENT (ENG_BLOOM_LAYOUT && ENG_COMPACT && ENG_HIERARCHY && (ENG_EFFECTS & 6) == 6)

typedef struct { float x, y, z, radius; } eng_bounds;
typedef struct { uint64_t layers; uint32_t count; uint16_t mesh; bool casts, bloom; } eng_batch;
typedef struct {
    uint32_t first_leaf, leaf_count, first_visible, visible;
    uint16_t mesh;
    uint8_t level;
    enum { ENG_MESH_ROWS, ENG_CELL_ROWS, ENG_ANCHOR_ROWS } source;
    uint64_t layers;
    bool bloom;
} eng_draw;

typedef struct {
    float matrix[16];
    eng_vec origin;
    float side_x, side_y, limit_x, limit_y, near, far;
    float half_width;
} eng_frustum;

typedef struct { uint32_t first, count; uint32_t model, level; } eng_avatar_draw;
typedef struct {
    gpu_slice visible;
    eng_avatar_draw *draws;
    size_t draw_count, draw_capacity;
} eng_avatar_list;

// Visible rows and draws of one view. Reuse them until the view or scene changes.
typedef struct {
    gpu_slice visible, cells;
    eng_pose *pick_cells;
    size_t pick_capacity;
    uint32_t visible_count;
    uint32_t *visible_rows;
    // Cached batch/LOD keys for stationary rows, in original draw order.
    uint16_t *keys;
    size_t key_capacity;
    eng_frustum frustum;
    float focal;
    uint64_t layers, partition;
    size_t row_capacity;
    eng_draw *draws;
    size_t draw_count, draw_capacity;
#if ENG_BLOOM_LAYOUT
    bool has_bloom;
#endif
    struct eng_effect_view *effects;
    eng_avatar_list avatars;
} eng_visibility;

typedef struct {
    uint64_t id, layers;
    int32_t priority;
    eng_vec direction;
    float color[3];
    float ambient, sky[3], ground[3];
    float shadow_distance;
    bool shadows;
} eng_light;

typedef struct {
    float matrix[16], light_direction[4], light_color[4], eye_or_clear[4];
    float ambient_sky[4], ambient_ground[4]; // Times the ambient light.
} eng_uniforms;

typedef struct {
    uint64_t id, layers;
    float color[3], density, base, falloff;
} eng_fog;

typedef struct {
    uint64_t id, layers;
    float radius, strength;
} eng_contact;

typedef struct {
    uint64_t window, camera;
    eng_pose transform;
    eng_lens lens;
    eng_viewport rect;
    uint32_t left, top;
    uint32_t width, height;
    bool stale;
    float focal_x, focal_y;
    eng_uniforms uniforms;
    const eng_light *sun;
    const eng_fog *fog;
    const eng_contact *contact;
} eng_view;

ENG_API bool eng_keep_alive, eng_any_close;
ENG_API unsigned eng_dirty;
ENG_API eng_window *eng_windows;
ENG_API size_t eng_window_count;
static size_t eng_light_count, eng_view_count;
// Work the renderer owes to poses that moved, with the bits of `eng_dirty`.
static unsigned eng_due;
static eng_target *eng_screens, *eng_targets;
static size_t eng_screen_count, eng_screen_capacity, eng_target_count, eng_target_capacity;
// `eng_virtual` runs draw nothing. `eng_offscreen` ones have native windows on
// SDL's offscreen driver, for scripted input or a screenshot.
static bool eng_virtual, eng_offscreen, eng_video, eng_had_window;
static const char *eng_screenshot;
static size_t eng_window_capacity;
static eng_bounds *eng_instance_bounds;
static uint16_t *eng_instance_batches;
static size_t eng_instance_count, eng_bounds_capacity, eng_batches_capacity;
static eng_visibility *eng_visibilities;
static size_t eng_visibility_count, eng_visibility_capacity;
// Workers can mark the same branch: every one of them stores the same value.
static void eng_mark_branch(uint8_t *dirty, size_t i)
{
    for (; i && !__atomic_load_n(&dirty[i], __ATOMIC_RELAXED); i /= 2)
        __atomic_store_n(&dirty[i], 1, __ATOMIC_RELAXED);
}

static eng_volume *eng_tree;
static size_t eng_base, eng_tree_capacity;
static uint8_t *eng_refit;
static size_t eng_refit_capacity;
static uint32_t *eng_candidates;
static size_t eng_candidate_capacity;
static uint32_t *eng_survivors, *eng_block_survivors;
static size_t eng_block_capacity;
static size_t eng_survivor_capacity;
static uint16_t *eng_marks;
static size_t eng_mark_capacity;
static eng_batch *eng_batches;
static size_t eng_batch_count, eng_batch_capacity;
// Open addressing by batch key. Each slot holds a batch number plus one.
static uint16_t *eng_batch_slots;
static size_t eng_batch_slot_count;
static eng_light *eng_lights;
static size_t eng_light_capacity;
static eng_view *eng_views;
static size_t eng_view_capacity;
static gpu_slice eng_vertices_gpu, eng_indices_gpu, eng_leaves_gpu, eng_clocks_gpu, eng_shapes_gpu;
// The CPU image of the instance table. Only rows that differ from it reach
// the GPU copies.
static eng_item *eng_items;
static size_t eng_item_count, eng_item_capacity;
static gpu_mirror eng_item_mirror;
static gpu_slice eng_instances_gpu;
static bool eng_mirrored;
// The bounds cover the row from the start to the end of its step.
typedef struct { eng_pose pose; eng_bounds bounds; uint64_t layers; uint16_t mesh; } eng_caster;
typedef struct { eng_bounds bounds; uint64_t layers; } eng_caster_change;
static eng_caster *eng_casters;
static eng_caster_change *eng_caster_changes;
static size_t eng_caster_count, eng_caster_capacity, eng_next_caster_count;
static size_t eng_caster_change_count, eng_caster_change_capacity;
static uint64_t eng_caster_version;
// A row leaves the stationary depth cache on its first movement. A full
// mesh pass can reorder rows and therefore starts a new partition.
static uint8_t *eng_mobile;
static uint32_t *eng_mobile_rows;
static size_t eng_mobile_capacity, eng_mobile_count, eng_mobile_row_capacity;
static uint64_t eng_stationary_version;
static eng_local_light *eng_local_lights;
static size_t eng_local_count, eng_local_capacity, eng_previous_local_count;
static uint64_t eng_local_version;
static bool eng_local_changed;
// Where the last full mesh pass placed each entity's instance and shadow
// caster. A reference from an older pass is stale.
// Text owns consecutive rows, one per glyph, placed by `eng_glyph_rows`.
typedef struct { uint32_t instance, caster, pass, glyphs, count; } eng_instance_ref;
typedef struct { eng_vec position, scale; } eng_glyph_row;
static eng_glyph_row *eng_glyph_rows;
static size_t eng_glyph_row_count, eng_glyph_row_capacity;
static eng_instance_ref *eng_refs;
static size_t eng_ref_capacity;
static uint32_t eng_mesh_pass;
static bool eng_restyled;
static eng_node *eng_nodes;
static eng_motion *eng_motions;
static size_t eng_motion_capacity;
static uint32_t *eng_updates;
static size_t eng_node_capacity, eng_update_capacity, eng_update_count;

#ifdef ENG_STATS
// Measurement builds print one line per second.
static struct {
    uint64_t start, last, worst, cpu, triangles, instances, draws, frames;
    // Simulation, its wait for the renderer, and the replay before drawing.
    uint64_t simulation, blocked, replay, propagate;
    // Rows the GPU selected, for cameras and for shadow maps.
    uint64_t selected[2], selected_triangles[2], clusters[2];
    uint64_t intervals[1024];
    size_t samples;
} eng_stats;

static int eng_interval_order(const void *a, const void *b)
{
    const uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}
#endif

static __attribute__((noreturn)) void eng_stop_renderer(const char *message);
static _Thread_local bool eng_rendering;
static __attribute__((cold, noreturn)) void eng_error(const char *message)
{
    if (eng_rendering) eng_stop_renderer(message);
    recs_fail("R030", "engine", message);
}

static __attribute__((cold, noreturn)) void eng_sdl_error(const char *operation)
{
    char message[1024];
    snprintf(message, sizeof(message), "%s: %s", operation, SDL_GetError());
    eng_error(message);
}

static void *eng_reserve(void *array, size_t *capacity, size_t required, size_t stride)
{
    if (required <= *capacity)
        return array;
    const size_t limit = PTRDIFF_MAX / stride;
    if (required > limit)
        eng_error("engine storage limit exceeded");
    const size_t doubled = *capacity <= limit / 2 ? *capacity * 2 : limit;
    *capacity = required > doubled ? required : doubled;
    void *result = realloc(array, *capacity * stride);
    if (!result)
        eng_error("cannot allocate engine storage");
    return result;
}

static eng_window *eng_canvases;
static size_t eng_canvas_count, eng_canvas_capacity;
typedef struct {
    uint64_t id, camera, layers;
    eng_pose pose;
    uint8_t face;
    bool interactive;
} eng_panel;
static eng_panel *eng_panels;
static size_t eng_panel_count, eng_panel_capacity;
static bool eng_interactive;
// One plus the canvas index, by entity slot. An entry can outlive its canvas,
// so a lookup compares the whole handle.
typedef struct { uint32_t *slots; size_t capacity; } eng_canvas_index;
static eng_canvas_index eng_canvas_slots, eng_target_slots;

static size_t eng_find_slot(const eng_canvas_index *index, uint64_t id)
{
    const uint32_t slot = (uint32_t)id;
    return slot < index->capacity && index->slots[slot] ? index->slots[slot] - 1 : SIZE_MAX;
}

static void eng_set_slot(eng_canvas_index *index, uint64_t id, size_t row)
{
    const uint32_t slot = (uint32_t)id;
    const size_t old = index->capacity;
    index->slots = eng_reserve(index->slots, &index->capacity, (size_t)slot + 1, sizeof(*index->slots));
    if (index->capacity > old)
        memset(index->slots + old, 0, (index->capacity - old) * sizeof(*index->slots));
    index->slots[slot] = (uint32_t)row + 1;
}

static eng_window *eng_find_canvas(uint64_t id)
{
    const size_t i = eng_find_slot(&eng_canvas_slots, id);
    return i < eng_canvas_count && eng_canvases[i].id == id ? &eng_canvases[i] : NULL;
}

static eng_target *eng_find_target(uint64_t id)
{
    const size_t i = eng_find_slot(&eng_target_slots, id);
    return i < eng_target_count && eng_targets[i].id == id ? &eng_targets[i] : NULL;
}

ENG_API void eng_canvas(uint64_t id, uint32_t width, uint32_t height, uint64_t refresh, eng_color clear, float scale)
{
    if (!width || !height || width > 16384 || height > 16384) eng_error("invalid CameraCanvas size");
    if (!(width*scale >= 1 && height*scale >= 1 && width*scale <= 16384 && height*scale <= 16384))
        eng_error("invalid CameraCanvas resolution");
    uint32_t pixel_width = lroundf(width*scale), pixel_height = lroundf(height*scale);
    eng_window *w = eng_find_canvas(id);
    if (!w) {
        eng_canvases = eng_reserve(eng_canvases,&eng_canvas_capacity,eng_canvas_count+1,sizeof(*w));
        w = &eng_canvases[eng_canvas_count++];
        *w = (eng_window){.id=id};
        eng_set_slot(&eng_canvas_slots, id, eng_canvas_count-1);
    }
    if (w->width != width || w->height != height ||
        w->size.pixel_width != pixel_width || w->size.pixel_height != pixel_height)
        eng_dirty |= 1024;
    w->width = width;
    w->height = height;
    w->size = (eng_size){width,height,pixel_width,pixel_height};
    w->seen = true;
    w->refresh = refresh;
    w->clear = clear;
    w->invalidated = true;
#if ENG_UI
    w->ui_scale = scale;
    w->ui_input_scale = 1;
#endif
}

ENG_API eng_window *eng_find_window(uint64_t id)
{
    for (size_t i = 0; i < eng_window_count; ++i)
        if (eng_windows[i].id == id)
            return &eng_windows[i];
    return eng_find_canvas(id);
}

static eng_window *eng_find_native(SDL_WindowID id)
{
    for (size_t i = 0; i < eng_window_count; ++i)
        if (eng_windows[i].native_id == id)
            return &eng_windows[i];
    return NULL;
}

#include "engine_packet.c"
#include "engine_script.c"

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
                window->input.dx += event.motion.xrel * scale;
                window->input.dy += event.motion.yrel * scale;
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

static float eng_linear(uint8_t value)
{
    // IEC 61966-2-1 transfer function evaluated for each possible byte.
    static const float linear[256] = {
        0.00000000f, 0.000303526991f, 0.000607053982f, 0.000910580973f, 0.00121410796f, 0.00151763496f, 0.00182116195f, 0.00212468882f,
        0.00242821593f, 0.00273174280f, 0.00303526991f, 0.00334653584f, 0.00367650739f, 0.00402471703f, 0.00439144205f, 0.00477695325f,
        0.00518151652f, 0.00560539169f, 0.00604883302f, 0.00651209056f, 0.00699541019f, 0.00749903219f, 0.00802319311f, 0.00856812578f,
        0.00913405884f, 0.00972121768f, 0.0103298230f, 0.0109600937f, 0.0116122449f, 0.0122864880f, 0.0129830325f, 0.0137020834f,
        0.0144438436f, 0.0152085144f, 0.0159962941f, 0.0168073755f, 0.0176419541f, 0.0185002200f, 0.0193823613f, 0.0202885624f,
        0.0212190095f, 0.0221738853f, 0.0231533665f, 0.0241576321f, 0.0251868591f, 0.0262412224f, 0.0273208916f, 0.0284260400f,
        0.0295568351f, 0.0307134446f, 0.0318960324f, 0.0331047662f, 0.0343398079f, 0.0356013142f, 0.0368894488f, 0.0382043719f,
        0.0395462364f, 0.0409151986f, 0.0423114114f, 0.0437350310f, 0.0451862030f, 0.0466650873f, 0.0481718257f, 0.0497065671f,
        0.0512694567f, 0.0528606474f, 0.0544802770f, 0.0561284907f, 0.0578054301f, 0.0595112368f, 0.0612460524f, 0.0630100146f,
        0.0648032650f, 0.0666259378f, 0.0684781671f, 0.0703600943f, 0.0722718537f, 0.0742135718f, 0.0761853829f, 0.0781874210f,
        0.0802198201f, 0.0822827071f, 0.0843762085f, 0.0865004584f, 0.0886555836f, 0.0908417106f, 0.0930589661f, 0.0953074694f,
        0.0975873470f, 0.0998987257f, 0.102241732f, 0.104616486f, 0.107023105f, 0.109461710f, 0.111932427f, 0.114435375f,
        0.116970666f, 0.119538426f, 0.122138776f, 0.124771819f, 0.127437681f, 0.130136475f, 0.132868320f, 0.135633335f,
        0.138431609f, 0.141263291f, 0.144128472f, 0.147027269f, 0.149959788f, 0.152926147f, 0.155926466f, 0.158960834f,
        0.162029371f, 0.165132195f, 0.168269396f, 0.171441108f, 0.174647406f, 0.177888423f, 0.181164250f, 0.184474990f,
        0.187820777f, 0.191201687f, 0.194617838f, 0.198069319f, 0.201556250f, 0.205078736f, 0.208636865f, 0.212230757f,
        0.215860501f, 0.219526201f, 0.223227963f, 0.226965874f, 0.230740055f, 0.234550580f, 0.238397568f, 0.242281124f,
        0.246201321f, 0.250158280f, 0.254152089f, 0.258182853f, 0.262250662f, 0.266355604f, 0.270497799f, 0.274677306f,
        0.278894275f, 0.283148736f, 0.287440836f, 0.291770637f, 0.296138257f, 0.300543785f, 0.304987311f, 0.309468925f,
        0.313988715f, 0.318546772f, 0.323143214f, 0.327778101f, 0.332451522f, 0.337163627f, 0.341914415f, 0.346704066f,
        0.351532608f, 0.356400132f, 0.361306787f, 0.366252601f, 0.371237695f, 0.376262128f, 0.381326020f, 0.386429429f,
        0.391572475f, 0.396755219f, 0.401977777f, 0.407240212f, 0.412542611f, 0.417885065f, 0.423267663f, 0.428690493f,
        0.434153646f, 0.439657182f, 0.445201188f, 0.450785786f, 0.456411034f, 0.462076992f, 0.467783809f, 0.473531485f,
        0.479320168f, 0.485149950f, 0.491020858f, 0.496932983f, 0.502886474f, 0.508881330f, 0.514917672f, 0.520995557f,
        0.527115107f, 0.533276379f, 0.539479494f, 0.545724452f, 0.552011430f, 0.558340371f, 0.564711511f, 0.571124852f,
        0.577580452f, 0.584078431f, 0.590618849f, 0.597201765f, 0.603827357f, 0.610495567f, 0.617206573f, 0.623960376f,
        0.630757153f, 0.637596846f, 0.644479692f, 0.651405632f, 0.658374846f, 0.665387273f, 0.672443151f, 0.679542482f,
        0.686685324f, 0.693871737f, 0.701101899f, 0.708375752f, 0.715693474f, 0.723055124f, 0.730460763f, 0.737910390f,
        0.745404184f, 0.752942204f, 0.760524511f, 0.768151164f, 0.775822222f, 0.783537805f, 0.791297913f, 0.799102724f,
        0.806952238f, 0.814846575f, 0.822785735f, 0.830769897f, 0.838799000f, 0.846873224f, 0.854992628f, 0.863157213f,
        0.871367097f, 0.879622400f, 0.887923121f, 0.896269381f, 0.904661179f, 0.913098633f, 0.921581864f, 0.930110872f,
        0.938685715f, 0.947306514f, 0.955973327f, 0.964686275f, 0.973445296f, 0.982250571f, 0.991102099f, 1.00000000f,
    };
    return linear[value];
}

#include "engine_pose.h"

static void eng_recall_locals(void);
static void eng_clear_tree(void)
{
    eng_recall_locals();
    if (eng_node_capacity)
        memset(eng_nodes, 0, eng_node_capacity * sizeof(*eng_nodes));
    // A step of this packet may have queued nodes. Every pose follows again.
    eng_update_count = 0;
}

static eng_motion *eng_motion_at(uint32_t slot)
{
    const uint32_t index = eng_nodes[slot].motion;
    return index ? &eng_motions[index - 1] : NULL;
}

static eng_motion *eng_node_at(uint32_t slot)
{
#if !ENG_COMPACT
    if (!eng_scene.node_count && slot >= eng_node_capacity) {
        size_t old = eng_node_capacity;
        eng_nodes = eng_reserve(eng_nodes, &eng_node_capacity, (size_t)slot + 1, sizeof(*eng_nodes));
        eng_motions = eng_reserve(eng_motions, &eng_motion_capacity, eng_node_capacity, sizeof(*eng_motions));
        memset(eng_nodes + old, 0, (eng_node_capacity - old) * sizeof(*eng_nodes));
    }
    eng_node *node = &eng_nodes[slot];
    if (!node->motion && !eng_scene.node_count) {
        node->motion = slot + 1;
        node->world = (eng_pose){{0,0,0}, {0,0,0,1}, {1,1,1}};
        eng_motions[slot] = (eng_motion){.local = node->world};
    }
#endif
    return eng_motion_at(slot);
}

static void eng_place_link(uint64_t id, uint64_t parent)
{
    uint32_t slot = (uint32_t)id, target = (uint32_t)parent;
    eng_node_at(slot);
    eng_node_at(target);
    eng_node *node = &eng_nodes[slot];
    if (node->parent)
        eng_error("a scene entity cannot have multiple parents");
    node->parent = target + 1;
    eng_motion *parent_node = eng_motion_at(target);
    eng_motion_at(slot)->sibling = parent_node->child;
    parent_node->child = slot + 1;
}

#if ENG_COMPACT
static eng_pose eng_read_local(const eng_motion *node)
{
    eng_pose pose;
    const unsigned mask = node->layout;
    if (mask) {
        pose = (eng_pose){{0,0,0}, {0,0,0,1}, {1,1,1}};
        if (mask == 1) return pose;
        const unsigned char *p = eng_scene.locals + node->offset;
        if (mask & 2) { memcpy(&pose.position, p, 12); p += 12; }
        if (mask & 4) { memcpy(&pose.rotation, p, 16); p += 16; }
        if (mask & 8) {
            memcpy(&pose.scale.x, p, 4);
            pose.scale.y = pose.scale.z = pose.scale.x;
        } else if (mask & 16) memcpy(&pose.scale, p, 12);
        return pose;
    }
    memcpy(&pose, eng_scene.locals + node->offset, sizeof pose);
    return pose;
}
#endif

#include "engine_glide.c"

static void eng_queue_branch(eng_motion *node, uint32_t slot)
{
    if (node->queued) return;
    node->queued = true;
    eng_updates = eng_reserve(eng_updates, &eng_update_capacity, eng_update_count + 1, sizeof(*eng_updates));
    eng_updates[eng_update_count++] = slot;
}

static void eng_place_local(uint64_t id, const eng_pose *pose)
{
    const uint32_t slot = (uint32_t)id;
    eng_motion *node = eng_node_at(slot);
#if ENG_COMPACT
    if (!node || node->layout) return;
    eng_pose *local = (eng_pose *)(eng_scene.locals + node->offset);
#else
    if (!node) return;
    eng_pose *local = &node->local;
#endif
    if (eng_cadence_count) {
        const uint32_t motion = eng_nodes[slot].motion;
        eng_reserve_glide(motion);
        eng_glide_local(id, motion, local, pose);
    }
    if (!memcmp(local, pose, sizeof(*pose))) return;
    *local = *pose;
    eng_queue_branch(node, slot);
}

// Poses of one run belong to different entities. In a fixed tree nothing
// needs to grow, so workers share them.
typedef struct { const eng_local_op *ops; size_t updates; } eng_local_run;

static void eng_place_locals(uint32_t first, uint32_t last, void *context)
{
    eng_local_run *run = context;
    uint32_t queued[64], count = 0;
    for (uint32_t i = first; i < last; ++i) {
        const eng_local_op *op = &run->ops[i];
        const uint32_t slot = (uint32_t)op->id;
        eng_motion *node = eng_motion_at(slot);
#if ENG_COMPACT
        if (!node || node->layout) continue;
        eng_pose *local = (eng_pose *)(eng_scene.locals + node->offset);
#else
        if (!node) continue;
        eng_pose *local = &node->local;
#endif
        if (eng_cadence_count) eng_glide_local(op->id, eng_nodes[slot].motion, local, &op->pose);
        if (!memcmp(local, &op->pose, sizeof(op->pose))) continue;
        *local = op->pose;
        if (node->queued) continue;
        node->queued = true;
        queued[count++] = slot;
        if (count == 64) {
            memcpy(eng_updates + __atomic_fetch_add(&run->updates, count, __ATOMIC_RELAXED), queued, sizeof(queued));
            count = 0;
        }
    }
    if (count)
        memcpy(eng_updates + __atomic_fetch_add(&run->updates, count, __ATOMIC_RELAXED), queued, count * sizeof(*queued));
}

static void eng_place_run(const eng_local_op *ops, uint32_t count)
{
    if (!eng_scene.node_count || count < 1024) {
        for (uint32_t i = 0; i < count; ++i) eng_place_local(ops[i].id, &ops[i].pose);
        return;
    }
    if (eng_cadence_count) eng_reserve_glide(eng_scene.node_count);
    eng_updates = eng_reserve(eng_updates, &eng_update_capacity, eng_update_count + count, sizeof(*eng_updates));
    eng_local_run run = {ops, eng_update_count};
    recs_parallel_range(eng_place_locals, 0, count, 512, &run);
    eng_update_count = run.updates;
}

static void eng_place_visibility(uint64_t id, bool shown)
{
    const uint32_t slot = (uint32_t)id;
    eng_motion *node = eng_node_at(slot);
    if (!node || (node->hidden & 1) == !shown) return;
    node->hidden ^= 1;
    eng_queue_branch(node, slot);
}

static inline bool eng_hidden(uint64_t id)
{
    if (!(ENG_EFFECTS & ENG_VISIBLE)) return false;
    const eng_motion *node = eng_motion_at((uint32_t)id);
    return node && node->hidden & 2;
}

static void eng_place_display(uint64_t id, eng_pose pose, uint64_t camera, uint8_t face, bool interactive, uint64_t layers)
{
    if (eng_hidden(id)) return;
    eng_panels = eng_reserve(eng_panels,&eng_panel_capacity,eng_panel_count+1,sizeof(*eng_panels));
    eng_panels[eng_panel_count++] = (eng_panel){id,camera,layers,pose,face,interactive};
    eng_interactive |= interactive;
}

// Hidden geometry keeps its packed row and draws nothing.
static inline eng_pose eng_hide(uint32_t slot, eng_pose pose)
{
    if (eng_hidden(slot)) pose.scale = (eng_vec){0, 0, 0};
    return pose;
}

static inline eng_pose eng_drawn_pose(uint32_t slot)
{
    return eng_hide(slot, eng_nodes[slot].world);
}

static void eng_stale_views(void);
static size_t eng_mirrored_anchors;
static eng_item *eng_anchor_items;
static gpu_mirror eng_anchor_mirror;
static gpu_slice eng_anchor_gpu;
static eng_item eng_pose_item(eng_pose pose);

// All views and shadow cascades reference the same placement rows.
static void eng_place_anchor(uint32_t row, eng_pose pose)
{
    eng_anchor_items[row] = eng_pose_item(pose);
    gpu_touch(&eng_anchor_mirror, row);
}

static bool eng_anchor_reversed(eng_vec s)
{
    return (s.x < 0) ^ (s.y < 0) ^ (s.z < 0);
}

static void eng_check_anchor(const eng_set *set, eng_pose pose)
{
    (void)eng_unit_quat(pose.rotation);
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale))
        eng_error("Mesh position and scale must be finite");
    const eng_vec p = pose.position, s = pose.scale;
    if (fabsf(p.x) < 1e19f && fabsf(p.y) < 1e19f && fabsf(p.z) < 1e19f &&
        fabsf(s.x) < 1e19f && fabsf(s.y) < 1e19f && fabsf(s.z) < 1e19f) return;
    // A finite parent can still overflow a child. Check before culling,
    // including headless frames and invisible placements.
    for (uint32_t i = set->first_group; i < set->last_group; ++i) {
        const eng_group g = eng_scene.groups[i];
        for (uint32_t j = 0; j < g.count; ++j) {
            const eng_item *item = &eng_scene.leaves[g.first - 1 + j];
            eng_pose local;
            memcpy(&local.position, item->position, sizeof local.position);
            memcpy(&local.rotation, item->rotation, sizeof local.rotation);
            memcpy(&local.scale, item->scale, sizeof local.scale);
            eng_pose world = eng_compose(pose, local);
            if (!eng_finite_vec(world.position) || !eng_finite_vec(world.scale))
                eng_error("Mesh position and scale must be finite");
        }
    }
}

static void eng_consume_pose(uint32_t slot, uint8_t consumer)
{
    eng_motion *node = eng_motion_at(slot);
    // Avoid dirtying the motion line once the consumer is registered.
    if (node && !(node->consumers & consumer)) node->consumers |= consumer;
}

static void eng_bind_anchors(void)
{
    static bool bound;
    if (bound) return;
    if (!eng_virtual) {
        eng_anchor_items = calloc(eng_scene.route_count, sizeof(*eng_anchor_items));
        if (!eng_anchor_items) eng_error("cannot allocate engine storage");
        for (uint32_t i = 0; i < eng_scene.route_count; ++i)
            eng_place_anchor(i, eng_drawn_pose(eng_scene.anchor_slots[i]));
    }
    for (size_t i = 0; i < eng_scene.set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        if (!set->anchors) continue;
        if (set->dirty) memset(set->dirty, 1, 2 * (size_t)set->base);
        for (uint32_t j = 0; j < set->count; ++j) {
            uint32_t slot = set->anchors[j];
            eng_consume_pose(slot, ENG_ANCHOR);
            const eng_pose drawn = eng_drawn_pose(slot);
            eng_check_anchor(set, drawn);
            eng_mirrored_anchors += eng_anchor_reversed(drawn.scale);
        }
    }
    bound = true;
}

static uint32_t eng_half(float value)
{
    if (value < 0x1p-14f)
        return (uint32_t)lrintf(value * 0x1p24f);
    uint32_t bits;
    memcpy(&bits, &value, sizeof(bits));
    return bits ? (bits + 0x1000 - (UINT32_C(112) << 23)) >> 13 : 0;
}

static void eng_item_color(eng_item *item, eng_color color)
{
    item->color_rg = eng_half(eng_linear(color.r)) | eng_half(eng_linear(color.g)) << 16;
    // The high half names the material.
    item->color_ba = eng_half(eng_linear(color.b)) | (item->color_ba & UINT32_C(0xffff0000));
}

// Materials. Entities with the same values share one row, so a million equal
// ones upload a single row. A free row keeps its values until another needs
// it: the next full pass finds most rows as the last one left them.
typedef struct { uint32_t uses, hash, next; bool listed; } eng_material;
typedef struct { uint64_t id; uint32_t row; } eng_painted;
static uint32_t *eng_material_words;
static eng_material *eng_material_rows;
static uint32_t eng_material_count, *eng_material_free, eng_material_heads[4096];
static size_t eng_material_words_capacity, eng_material_capacity, eng_material_free_capacity, eng_material_free_count;
static eng_painted *eng_paints; // by entity slot
static size_t eng_paint_capacity;
static gpu_mirror eng_material_mirror;
static gpu_slice eng_materials_gpu;
static float eng_paint_time;

static uint32_t eng_material_of(uint64_t id)
{
    const uint32_t slot = (uint32_t)id;
    return slot < eng_paint_capacity && eng_paints[slot].row && eng_paints[slot].id == id ? eng_paints[slot].row : 0;
}

static void eng_item_material(eng_item *item, uint32_t row)
{
    item->color_ba = (item->color_ba & 0xffff) | row << 16;
}

static uint32_t eng_add_material(void)
{
    const uint32_t row = eng_material_count++;
    if (row > UINT16_MAX) eng_error("more than 65535 different surfaces are shown at once");
    const size_t stride = eng_scene.material_stride;
    eng_material_words = eng_reserve(eng_material_words, &eng_material_words_capacity, (row + 1) * stride, sizeof(uint32_t));
    eng_material_rows = eng_reserve(eng_material_rows, &eng_material_capacity, row + 1, sizeof(*eng_material_rows));
    eng_material_rows[row] = (eng_material){0};
    gpu_touch(&eng_material_mirror, row);
    return row;
}

static void eng_begin_materials(void)
{
    if (eng_material_count || !eng_scene.surface_count) return;
    const size_t stride = eng_scene.material_stride;
    // The constant rows are in no list: nothing shares or frees them.
    for (uint32_t i = 0; i <= eng_scene.material_count; ++i) eng_add_material();
    memset(eng_material_words, 0, stride * sizeof(uint32_t));
    if (eng_scene.material_count)
        memcpy(eng_material_words + stride, eng_scene.materials, eng_scene.material_count * stride * sizeof(uint32_t));
}

static void eng_release_material(uint32_t row)
{
    eng_material *material = &eng_material_rows[row];
    if (--material->uses || material->listed) return;
    material->listed = true;
    eng_material_free = eng_reserve(eng_material_free, &eng_material_free_capacity, eng_material_free_count + 1, sizeof(uint32_t));
    eng_material_free[eng_material_free_count++] = row;
}

static uint32_t eng_use_material(const uint32_t *words)
{
    const size_t stride = eng_scene.material_stride;
    uint32_t hash = 0;
    for (size_t i = 0; i < stride; ++i) hash = (hash ^ words[i]) * 0x9e3779b1u, hash ^= hash >> 15;
    uint32_t *head = &eng_material_heads[hash % SDL_arraysize(eng_material_heads)];
    for (uint32_t row = *head; row; row = eng_material_rows[row].next)
        if (eng_material_rows[row].hash == hash && !memcmp(eng_material_words + row * stride, words, stride * sizeof(uint32_t))) {
            ++eng_material_rows[row].uses;
            return row;
        }
    uint32_t row = 0;
    while (!row && eng_material_free_count) {
        const uint32_t old = eng_material_free[--eng_material_free_count];
        eng_material_rows[old].listed = false;
        if (eng_material_rows[old].uses) continue;
        uint32_t *link = &eng_material_heads[eng_material_rows[old].hash % SDL_arraysize(eng_material_heads)];
        while (*link != old) link = &eng_material_rows[*link].next;
        *link = eng_material_rows[old].next;
        row = old;
    }
    if (!row) row = eng_add_material();
    head = &eng_material_heads[hash % SDL_arraysize(eng_material_heads)];
    eng_material_rows[row] = (eng_material){.uses = 1, .hash = hash, .next = *head};
    *head = row;
    memcpy(eng_material_words + row * stride, words, stride * sizeof(uint32_t));
    gpu_touch(&eng_material_mirror, row);
    return row;
}

static void eng_drop_paints(void)
{
    for (size_t i = 0; i < eng_paint_capacity; ++i) {
        if (eng_paints[i].row) eng_release_material(eng_paints[i].row);
        eng_paints[i].row = 0;
    }
}

static eng_item *eng_styled_item(uint64_t id);
static eng_item *eng_style_dynamic(uint64_t id);
static uint32_t eng_styled_rows(uint64_t id);

static void eng_paint_entity(uint64_t id, const uint32_t *words)
{
    eng_begin_materials();
    const uint32_t slot = (uint32_t)id;
    if (slot >= eng_paint_capacity) {
        const size_t old = eng_paint_capacity;
        eng_paints = eng_reserve(eng_paints, &eng_paint_capacity, (size_t)slot + 1, sizeof(*eng_paints));
        memset(eng_paints + old, 0, (eng_paint_capacity - old) * sizeof(*eng_paints));
    }
    // Take the new row first: equal values keep their row.
    const uint32_t row = eng_use_material(words), old = eng_paints[slot].row;
    if (old) eng_release_material(old);
    const bool same = old == row && eng_paints[slot].id == id;
    eng_paints[slot] = (eng_painted){id, row};
    if (same) return;
    eng_item *item = eng_styled_item(id);
    for (uint32_t i = 0; item && i < eng_styled_rows(id); ++i) eng_item_material(&item[i], row);
    item = eng_style_dynamic(id);
    if (item) eng_item_material(item, row);
}

static void eng_place_item(eng_item *item, eng_item moved)
{
    memcpy(item->position, moved.position, sizeof(moved.position));
    memcpy(item->rotation, moved.rotation, sizeof(moved.rotation));
    memcpy(item->scale, moved.scale, sizeof(moved.scale));
}

static eng_item eng_pose_item(eng_pose pose)
{
    const eng_quat q = eng_unit_quat(pose.rotation);
    return (eng_item){
        .position = {pose.position.x, pose.position.y, pose.position.z},
        .rotation = {q.x, q.y, q.z, q.w},
        .scale = {pose.scale.x, pose.scale.y, pose.scale.z}
    };
}

#if ENG_BLOOM_LAYOUT
static void eng_item_bloom(eng_item *item, eng_bloom bloom)
{
    item->bloom_rg = eng_half(eng_linear(bloom.color.r)) | (eng_half(eng_linear(bloom.color.g)) << 16);
    item->bloom_bi = eng_half(eng_linear(bloom.color.b)) | (eng_half(fabsf(bloom.intensity)) << 16);
}
#endif

// Meshes of the program can sit anywhere around their origin.
static eng_bounds eng_shape_bounds(eng_pose pose, const eng_shape *shape)
{
    const eng_vec s = pose.scale;
    const eng_vec v = {s.x * shape->center.x, s.y * shape->center.y, s.z * shape->center.z};
    const eng_quat q = eng_unit_quat(pose.rotation);
    eng_vec t = eng_cross((eng_vec){q.x, q.y, q.z}, v);
    t = (eng_vec){2 * t.x, 2 * t.y, 2 * t.z};
    const eng_vec u = eng_cross((eng_vec){q.x, q.y, q.z}, t);
    return (eng_bounds){
        pose.position.x + v.x + q.w * t.x + u.x,
        pose.position.y + v.y + q.w * t.y + u.y,
        pose.position.z + v.z + q.w * t.z + u.z,
        shape->radius * fmaxf(fabsf(s.x), fmaxf(fabsf(s.y), fabsf(s.z)))
    };
}

static eng_bounds eng_pose_bounds(eng_pose pose, uint16_t mesh)
{
    const eng_vec p = pose.position, s = pose.scale;
    // Keep hidden animated meshes in their packed slots. Zero projected
    // radius excludes them from both camera and shadow draws.
    if (!s.x || !s.y || !s.z)
        return (eng_bounds){p.x, p.y, p.z, 0};
    if (mesh > 5 && eng_scene.shapes[mesh].radius > 0)
        return eng_shape_bounds(pose, &eng_scene.shapes[mesh]);
    // A sphere cannot reach a corner of its box. Cylinders and cones
    // are circular in XZ. Cover SNORM vertex rounding conservatively.
    const float radial = fmaxf(fabsf(s.x), fabsf(s.z));
    float radius;
    if (mesh == 2)
        radius = 0.50003f * fmaxf(radial, fabsf(s.y));
    else if (mesh == 1 || mesh == 4)
        radius = 0.50003f * sqrtf(radial*radial + s.y*s.y);
    else
        radius = 0.5f * sqrtf(s.x*s.x + s.y*s.y + s.z*s.z);
    return (eng_bounds){p.x, p.y, p.z, radius};
}

static void eng_record_caster(const eng_caster *caster)
{
    eng_caster_changes = eng_reserve(eng_caster_changes, &eng_caster_change_capacity,
                                   eng_caster_change_count + 1, sizeof(*eng_caster_changes));
    eng_caster_changes[eng_caster_change_count++] = (eng_caster_change){
        caster->bounds, caster->layers
    };
}

static void eng_update_caster(eng_pose pose, eng_bounds bounds, uint64_t layers, uint16_t mesh)
{
    const size_t row = eng_next_caster_count++;
    eng_casters = eng_reserve(eng_casters, &eng_caster_capacity, row + 1, sizeof(*eng_casters));
    eng_caster *before = &eng_casters[row];
    if (row < eng_caster_count) {
        if (before->mesh == mesh && before->layers == layers && !memcmp(&before->pose, &pose, sizeof(pose))
            && !memcmp(&before->bounds, &bounds, sizeof(bounds)))
            return;
        eng_record_caster(before);
    }
    *before = (eng_caster){pose, bounds, layers, mesh};
    eng_record_caster(before);
}

static void eng_begin_meshes(void)
{
    eng_forget_glides(&eng_row_glides, eng_items, &eng_item_mirror);
    eng_instance_count = 0;
    eng_glyph_row_count = 0;
    eng_batch_count = 0;
    if (eng_batch_slots) memset(eng_batch_slots, 0, eng_batch_slot_count * sizeof(*eng_batch_slots));
    eng_mirrored = false;
    if (ENG_EFFECTS & 2) {
    eng_next_caster_count = 0;
    }
    if (ENG_HIERARCHY) {
    if (++eng_mesh_pass == 0) {
        if (eng_ref_capacity)
            memset(eng_refs, 0, eng_ref_capacity * sizeof(*eng_refs));
        eng_mesh_pass = 1;
    }
    eng_restyled = false;
    }
}

// The slot of this batch, or the empty one where it belongs.
static uint16_t *eng_batch_slot(uint16_t mesh, uint64_t layers, bool casts, bool bloom)
{
    uint64_t hash = (layers ^ ((uint64_t)mesh << 2 | (uint64_t)casts << 1 | bloom) * 0x9e3779b97f4a7c15u) * 0xd6e8feb86659fd93u;
    hash ^= hash >> 32;
    for (size_t at = hash;; ++at) {
        uint16_t *slot = &eng_batch_slots[at & (eng_batch_slot_count - 1)];
        if (!*slot) return slot;
        const eng_batch *b = &eng_batches[*slot - 1];
        if (b->mesh == mesh && b->layers == layers && b->casts == casts && b->bloom == bloom) return slot;
    }
}

static void eng_grow_batch_slots(void)
{
    free(eng_batch_slots);
    eng_batch_slot_count = eng_batch_slot_count ? 2 * eng_batch_slot_count : 16;
    eng_batch_slots = calloc(eng_batch_slot_count, sizeof(*eng_batch_slots));
    if (!eng_batch_slots) eng_error("cannot allocate mesh batches");
    for (size_t i = 0; i < eng_batch_count; ++i) {
        const eng_batch b = eng_batches[i];
        *eng_batch_slot(b.mesh, b.layers, b.casts, b.bloom) = (uint16_t)(i + 1);
    }
}

static uint16_t eng_batch_of(uint16_t mesh, uint64_t layers, bool casts, bool bloom)
{
    if (2 * (eng_batch_count + 1) > eng_batch_slot_count)
        eng_grow_batch_slots();
    uint16_t *slot = eng_batch_slot(mesh, layers, casts, bloom);
    if (*slot) return *slot - 1;
    if (eng_batch_count == UINT16_MAX / ENG_LODS)
        eng_error("too many combinations of meshes and render layers");
    eng_batches = eng_reserve(eng_batches, &eng_batch_capacity, eng_batch_count + 1, sizeof(*eng_batches));
    eng_batches[eng_batch_count] = (eng_batch){.layers = layers, .mesh = mesh, .casts = casts, .bloom = bloom};
    *slot = (uint16_t)++eng_batch_count;
    return *slot - 1;
}

// A change in the packed prefix (e.g. hiding a vehicle) invalidates the
// offsets. Rebuild that run once before reusing its bounds and shadow casters.
static bool eng_keep_run(eng_mesh_run *run, bool placed)
{
    const size_t start = eng_instance_count;
    const size_t end = start + run->count;
    bool reuse = placed && run->instance == start;
    run->instance = start;
    if (ENG_EFFECTS & 2) {
    if (run->casts) {
        reuse &= run->caster == eng_next_caster_count;
        run->caster = eng_next_caster_count;
    }
    }
    if (!reuse || (gpu.device && end > eng_item_count))
        return false;
    const uint16_t batch = eng_batch_of(run->mesh, 1, run->casts, false);
    if (eng_instance_batches[start] != batch)
        for (size_t i = start; i < end; ++i)
            eng_instance_batches[i] = batch;
    eng_batches[batch].count += run->count;
    if (ENG_EFFECTS & 2) {
    if (run->casts)
        eng_next_caster_count += run->count;
    }
    eng_instance_count = end;
    return true;
}

static void eng_add_row(eng_pose pose, const eng_glide_span *span, eng_color color, uint32_t material, uint64_t layers, uint16_t mesh, eng_bloom bloom, bool casts)
{
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale))
        eng_error("Mesh position and scale must be finite");
    const eng_vec s = pose.scale;
    if (!ENG_HIERARCHY) {
    if (!s.x || !s.y || !s.z)
        return;
    }
    eng_item item = eng_pose_item(pose);
    eng_item_color(&item, color);
    eng_item_material(&item, material);
#if ENG_BLOOM_LAYOUT
    if (!(bloom.intensity >= 0 && bloom.intensity <= 16))
        eng_error("Bloom intensity must be between zero and sixteen");
    eng_item_bloom(&item, bloom);
    if (ENG_PERSISTENT) {
    item.padding[0] = (uint32_t)layers;
    item.padding[1] = (uint32_t)(layers >> 32);
    }
#endif
    eng_bounds bounds = eng_pose_bounds(pose, mesh);
    if (span) bounds = eng_cover_bounds(eng_pose_bounds(span->from, mesh), bounds);
    if (ENG_EFFECTS & 2) {
    if (casts)
        eng_update_caster(pose, bounds, layers, mesh);
    }
    if (eng_instance_count == eng_bounds_capacity || eng_instance_count == eng_batches_capacity) {
        eng_instance_bounds = eng_reserve(eng_instance_bounds, &eng_bounds_capacity,
                                          eng_instance_count + 1, sizeof(*eng_instance_bounds));
        eng_instance_batches = eng_reserve(eng_instance_batches, &eng_batches_capacity,
                                           eng_instance_count + 1, sizeof(*eng_instance_batches));
    }
    // Minus zero tells an entity without Bloom. One at zero can start to glow
    // without a new row, so it already belongs to a batch that glows.
    const uint16_t batch = eng_batch_of(mesh, layers, (ENG_EFFECTS & 2) && casts, (ENG_EFFECTS & 4) && !signbit(bloom.intensity));
    ++eng_batches[batch].count;
    eng_instance_batches[eng_instance_count] = batch;
    eng_instance_bounds[eng_instance_count] = bounds;
    eng_mirrored |= (s.x < 0) ^ (s.y < 0) ^ (s.z < 0);
    if (gpu.device) {
        const size_t row = eng_instance_count;
        eng_items = eng_reserve(eng_items, &eng_item_capacity, row + 1, sizeof(*eng_items));
        if (row >= eng_item_count || memcmp(&eng_items[row], &item, sizeof(item))) {
            eng_items[row] = item;
            gpu_touch(&eng_item_mirror, row);
        }
        if (span) {
            eng_reserve_glides(&eng_row_glides, row + 1);
            eng_glide_row(&eng_row_glides, (uint32_t)row, 0, span, pose);
        }
    }
    ++eng_instance_count;
}

// Rows of the entity start at the current instance and shadow caster.
static eng_instance_ref *eng_bind_rows(uint64_t id, bool casts)
{
    const uint32_t slot = (uint32_t)id;
    if (slot >= eng_ref_capacity) {
        const size_t old = eng_ref_capacity;
        eng_refs = eng_reserve(eng_refs, &eng_ref_capacity, (size_t)slot + 1, sizeof(*eng_refs));
        memset(eng_refs + old, 0, (eng_ref_capacity - old) * sizeof(*eng_refs));
    }
    const bool shadow = (ENG_EFFECTS & 2) && casts;
    eng_refs[slot] = (eng_instance_ref){.instance = (uint32_t)eng_instance_count + 1,
        .caster = shadow ? (uint32_t)eng_next_caster_count + 1 : 0, .pass = eng_mesh_pass, .count = 1};
    return &eng_refs[slot];
}

// The box that stands for several ones merged at compile time, if any.
static const eng_box_edit *eng_find_box(uint32_t slot)
{
    uint32_t lo = 0, hi = eng_scene.box_count;
    while (lo < hi) {
        const uint32_t mid = lo + (hi-lo)/2;
        if (eng_scene.boxes[mid].slot < slot) lo = mid + 1;
        else hi = mid;
    }
    return lo < eng_scene.box_count && eng_scene.boxes[lo].slot == slot ? &eng_scene.boxes[lo] : NULL;
}

static void eng_place_mesh(uint64_t id, const eng_pose *transform, eng_color color, uint64_t layers, uint16_t mesh,
                          eng_bloom bloom, bool casts)
{
    if (!layers)
        return;
    eng_pose pose = *transform;
    if (eng_hidden(id)) pose.scale = (eng_vec){0, 0, 0};
    const eng_box_edit *edit = mesh ? NULL : eng_find_box((uint32_t)id);
    if (edit) {
        if (!edit->scale.x) return;
        pose.position = edit->position;
        pose.scale = edit->scale;
    }
    if (ENG_HIERARCHY)
        eng_bind_rows(id, casts);
    eng_glide_span span;
    const bool moving = eng_read_span((uint32_t)id, &span);
    eng_add_row(pose, moving ? &span : NULL, color, eng_material_of(id), layers, mesh, bloom, casts);
}

static eng_pose eng_glyph_pose(eng_pose text, eng_glyph_row glyph)
{
    const eng_pose local = {glyph.position, {0, 0, 0, 1}, glyph.scale};
    return eng_compose(text, local);
}

// Invalid bytes and characters outside the program's set are skipped.
static const eng_glyph *eng_next_glyph(const unsigned char **cursor, const unsigned char *end, bool *newline)
{
    const unsigned char *p = *cursor;
    uint32_t code = *p++;
    unsigned more = code < 0xc0 ? 0 : code < 0xe0 ? 1 : code < 0xf0 ? 2 : 3;
    if (more) code &= 0x3fu >> more;
    while (more && p < end) { code = code << 6 | (*p++ & 0x3f); --more; }
    *cursor = p;
    *newline = code == '\n';
    uint32_t lo = 0, hi = eng_scene.glyph_count;
    while (lo < hi) {
        const uint32_t mid = lo + (hi - lo) / 2;
        if (eng_scene.glyphs[mid].code < code) lo = mid + 1;
        else hi = mid;
    }
    return lo < eng_scene.glyph_count && eng_scene.glyphs[lo].code == code ? &eng_scene.glyphs[lo] : NULL;
}

static void eng_place_text(uint64_t id, const eng_pose *transform, const char *text, size_t length, float size,
                          float depth, eng_color color, uint8_t align, float spacing, uint64_t layers,
                          eng_bloom bloom, bool casts)
{
    if (!(size > 0 && depth > 0) || !isfinite(size) || !isfinite(depth) || !isfinite(spacing))
        eng_error("Text3d needs a finite positive size and depth");
    if (!layers)
        return;
    eng_pose pose = *transform;
    if (eng_hidden(id)) pose.scale = (eng_vec){0, 0, 0};
    const unsigned char *begin = (const unsigned char *)text, *end = begin + length;
    bool newline;
    unsigned lines = 1;
    for (const unsigned char *p = begin; p < end;) lines += *p++ == '\n';
    const size_t first = eng_glyph_row_count;
    // Capitals of one line are centred on the origin.
    const float cap = 0.729f, leading = 1.2f;
    float y = 0.5f * leading * (float)(lines - 1) - 0.5f * cap;
    for (const unsigned char *line = begin; line < end; y -= leading) {
        const unsigned char *p = line;
        float width = 0;
        unsigned count = 0;
        for (newline = false; p < end && !newline;) {
            const eng_glyph *glyph = eng_next_glyph(&p, end, &newline);
            if (glyph) { width += glyph->advance; ++count; }
        }
        if (count) width += spacing * (float)(count - 1);
        float x = align == 0 ? 0 : align == 1 ? -0.5f * width : -width;
        for (p = line, newline = false; p < end && !newline;) {
            const eng_glyph *glyph = eng_next_glyph(&p, end, &newline);
            if (!glyph) continue;
            if (glyph->mesh) {
                eng_glyph_rows = eng_reserve(eng_glyph_rows, &eng_glyph_row_capacity,
                                             eng_glyph_row_count + 1, sizeof(*eng_glyph_rows));
                eng_glyph_rows[eng_glyph_row_count++] = (eng_glyph_row){
                    {(x + glyph->x) * size, (y + glyph->y) * size, (float)glyph->mesh},
                    {glyph->width * size, glyph->height * size, depth}};
            }
            x += glyph->advance + spacing;
        }
        line = p;
    }
    const size_t count = eng_glyph_row_count - first;
    if (ENG_HIERARCHY) {
        const uint32_t slot = (uint32_t)id;
        if (slot < eng_ref_capacity && eng_refs[slot].pass == eng_mesh_pass)
            eng_error("an entity cannot combine Text3d with a mesh");
        eng_instance_ref *ref = eng_bind_rows(id, casts);
        ref->glyphs = (uint32_t)first + 1;
        ref->count = (uint32_t)count;
    }
    eng_glide_span span;
    const bool moving = eng_read_span((uint32_t)id, &span);
    for (size_t i = first; i < first + count; ++i) {
        eng_glyph_row *row = &eng_glyph_rows[i];
        const uint16_t mesh = (uint16_t)row->position.z;
        row->position.z = 0;
        eng_glide_span glyph = span;
        if (moving) glyph.from = eng_glyph_pose(span.from, *row);
        eng_add_row(eng_glyph_pose(pose, *row), moving ? &glyph : NULL, color, eng_material_of(id), layers, mesh, bloom, casts);
    }
}

static void eng_place_light(uint64_t id, eng_pose pose, eng_color color, float intensity,
                          int32_t priority, uint64_t layers, bool shadows, float ambient,
                          float shadow_distance, eng_color sky, eng_color ground)
{
    if (!isfinite(intensity) || intensity < 0)
        eng_error("DirectionalLight intensity must be finite and nonnegative");
    if (!(ambient >= 0 && ambient <= 1))
        eng_error("DirectionalLight ambient must be between zero and one");
    if (!isfinite(shadow_distance) || shadow_distance <= 0)
        eng_error("DirectionalLight shadow_distance must be finite and positive");
    if (eng_hidden(id)) return;
    float rotation[16];
    eng_rotation_matrix(pose.rotation, rotation);
    eng_lights = eng_reserve(eng_lights, &eng_light_capacity, eng_light_count + 1, sizeof(*eng_lights));
    eng_lights[eng_light_count++] = (eng_light){
        id, layers, priority, {rotation[8], rotation[9], rotation[10]},
        {eng_linear(color.r) * intensity, eng_linear(color.g) * intensity, eng_linear(color.b) * intensity},
        ambient, {eng_linear(sky.r) * ambient, eng_linear(sky.g) * ambient, eng_linear(sky.b) * ambient},
        {eng_linear(ground.r) * ambient, eng_linear(ground.g) * ambient, eng_linear(ground.b) * ambient},
        shadow_distance, shadows && intensity > 0
    };
}

static eng_fog *eng_fogs;
static size_t eng_fog_count, eng_fog_capacity;

static void eng_place_fog(uint64_t id, eng_pose pose, uint64_t layers, eng_color color, float density, float height)
{
    if (!eng_finite_vec(pose.position) || !(density >= 0 && height >= 0) || !isfinite(density) || !isfinite(height))
        eng_error("Fog density and height must be finite and nonnegative");
    if (eng_hidden(id) || !density) return;
    eng_fogs = eng_reserve(eng_fogs, &eng_fog_capacity, eng_fog_count + 1, sizeof(*eng_fogs));
    eng_fogs[eng_fog_count++] = (eng_fog){
        id, layers, {eng_linear(color.r), eng_linear(color.g), eng_linear(color.b)},
        density, pose.position.y, height ? 1 / height : 0
    };
}

static eng_contact *eng_contacts;
static size_t eng_contact_count, eng_contact_capacity;

static void eng_place_contact(uint64_t id, uint64_t layers, float radius, float strength)
{
    if (!(radius > 0 && strength >= 0) || !isfinite(radius) || !isfinite(strength))
        eng_error("ContactShadow needs a finite positive radius and a finite nonnegative strength");
    if (eng_hidden(id) || !strength) return;
    eng_contacts = eng_reserve(eng_contacts, &eng_contact_capacity, eng_contact_count + 1, sizeof(*eng_contacts));
    eng_contacts[eng_contact_count++] = (eng_contact){id, layers, radius, strength};
}

static void eng_begin_lights(void)
{
    eng_light_count = eng_fog_count = eng_contact_count = 0;
    if (ENG_EFFECTS & 1) {
    eng_previous_local_count = eng_local_count;
    eng_local_count = 0;
    eng_local_changed = false;
    }
}

static void eng_finish_lights(void)
{
    if (ENG_EFFECTS & 1) {
    if (eng_local_changed || eng_local_count != eng_previous_local_count)
        ++eng_local_version;
    }
}

static eng_local_light eng_make_local_light(uint64_t id, eng_pose pose, eng_color color,
    float intensity, float range, int32_t priority, uint64_t layers, float angle, bool shadows)
{
    eng_local_light light = {0};
    light.id = id;
    light.position = pose.position;
    light.layers = layers;
    light.range = range;
    light.angle = angle;
    light.priority = priority;
    light.shadows = shadows;
    light.color[0] = eng_linear(color.r) * intensity;
    light.color[1] = eng_linear(color.g) * intensity;
    light.color[2] = eng_linear(color.b) * intensity;
    light.energy = fmaxf(light.color[0], fmaxf(light.color[1], light.color[2]));
    if (angle > 0) {
        float rotation[16];
        eng_rotation_matrix(pose.rotation, rotation);
        light.direction = (eng_vec){-rotation[8], -rotation[9], -rotation[10]};
        const double half_angle = (double)angle * (3.14159265358979323846 / 360);
        light.outer_cos = (float)cos(half_angle);
        light.blend_scale = (float)(1 / fmax(cos(0.8 * half_angle) - cos(half_angle), 1e-10));
    }
    return light;
}

static void eng_place_local_light(uint64_t id, eng_pose pose, eng_color color, float intensity,
                                 float range, int32_t priority, uint64_t layers, float angle,
                                 bool shadows, bool spot, float volume)
{
    if (!isfinite(intensity) || intensity < 0 || !isfinite(range) || range <= 0
        || !eng_finite_vec(pose.position))
        eng_error("Local light needs a finite position, nonnegative intensity and positive range");
    if (spot && !(angle > 0 && angle < 180))
        eng_error("SpotLight outer_angle_degrees must be between zero and 180");
    if (!(volume >= 0 && volume <= 1)) eng_error("SpotLight volumetric must be between zero and one");
    if (!layers || !intensity || eng_hidden(id))
        return;
    eng_local_light light = eng_make_local_light(id, pose, color, intensity, range, priority,
                                                 layers, angle, shadows);
    light.volume = volume;
    if (!eng_local_changed && eng_local_count < eng_previous_local_count) {
        const eng_local_light *before = &eng_local_lights[eng_local_count];
        eng_local_changed = before->id != id || before->layers != layers || before->priority != priority
            || before->range != range || before->volume != volume || before->angle != angle || before->shadows != shadows
            || memcmp(&before->position, &light.position, sizeof(light.position))
            || memcmp(&before->direction, &light.direction, sizeof(light.direction))
            || memcmp(before->color, light.color, sizeof(light.color));
    }
    eng_local_lights = eng_reserve(eng_local_lights, &eng_local_capacity, eng_local_count + 1,
                                    sizeof(*eng_local_lights));
    eng_local_lights[eng_local_count++] = light;
}

static void eng_place_view(uint64_t window, uint64_t camera, eng_pose pose, eng_lens lens, eng_viewport rect)
{
    if (!(rect.x >= 0 && rect.y >= 0 && rect.width > 0 && rect.height > 0
          && rect.x + rect.width <= 1 && rect.y + rect.height <= 1))
        eng_error("View rectangle must be nonempty and inside the normalized Window");
    if (!(lens.fov > 0 && lens.fov < 180 && lens.near > 0 && lens.far > lens.near && isfinite(lens.far))
        || !eng_finite_vec(pose.position))
        eng_error("Camera3d needs finite parameters, 0 < fov_y_degrees < 180 and 0 < near < far");
    if (window == camera) {
        eng_target *canvas = eng_find_target(camera);
        if (canvas) canvas->has_scene = true;
    }
    eng_views = eng_reserve(eng_views, &eng_view_capacity, eng_view_count + 1, sizeof(*eng_views));
    eng_views[eng_view_count++] = (eng_view){.window = window, .camera = camera,
        .transform = pose, .lens = lens, .rect = rect, .stale = true};
}

static int eng_view_order(const void *left, const void *right)
{
    const eng_view *a = left, *b = right;
    if (a->window != b->window)
        return (a->window > b->window) - (a->window < b->window);
    if (a->rect.order != b->rect.order)
        return (a->rect.order > b->rect.order) - (a->rect.order < b->rect.order);
    return (a->camera > b->camera) - (a->camera < b->camera);
}

static void eng_stale_views(void)
{
    for (size_t i = 0; i < eng_target_count; i++)
        eng_targets[i].scene_dirty = true;
    for (size_t i = 0; i < eng_view_count; ++i)
        eng_views[i].stale = true;
}

static void eng_mark_mobile(uint32_t row)
{
    eng_mobile[row] = 1;
    eng_mobile_rows = eng_reserve(eng_mobile_rows, &eng_mobile_row_capacity,
        eng_mobile_count + 1, sizeof(*eng_mobile_rows));
    eng_mobile_rows[eng_mobile_count++] = row;
}

static void eng_finish_meshes(void)
{
    if (ENG_SCENE_INDEX) {
    // A rebuild can change every packed row. Rebind lazily on the next view.
    eng_base = 0;
    }
    eng_item_count = gpu.device ? eng_instance_count : 0;
    if (ENG_EFFECTS & 2) {
    for (size_t i = eng_next_caster_count; i < eng_caster_count; ++i)
        eng_record_caster(&eng_casters[i]);
    eng_caster_count = eng_next_caster_count;
    if (ENG_HIERARCHY) {
    ++eng_stationary_version;
    eng_mobile_count = 0;
    if (gpu.device && eng_instance_count >= 4096) {
        eng_mobile = eng_reserve(eng_mobile, &eng_mobile_capacity, eng_instance_count, 1);
        memset(eng_mobile, 0, eng_instance_count);
        // Preclassify movable leaves when the compiler proved that most
        // transforms are immutable. This avoids late cache invalidations.
#if ENG_COMPACT
        for (size_t slot = 0; slot < eng_scene.node_count && slot < eng_ref_capacity; ++slot) {
            const eng_instance_ref ref = eng_refs[slot];
            if (ref.pass != eng_mesh_pass || !eng_nodes[slot].motion)
                continue;
            for (uint32_t i = 0; i < ref.count; ++i)
                eng_mark_mobile(ref.instance - 1 + i);
        }
#endif
    }
    }
    }
    eng_stale_views();
}

static eng_item *eng_styled_item(uint64_t id)
{
    const uint32_t slot = (uint32_t)id;
    // An entity without a row draws nothing. The pass that gives it one reads
    // its current style.
    if (!gpu.device || slot >= eng_ref_capacity || eng_refs[slot].pass != eng_mesh_pass || !eng_refs[slot].count)
        return NULL;
    const uint32_t row = eng_refs[slot].instance - 1;
    for (uint32_t i = 0; i < eng_refs[slot].count; ++i)
        gpu_touch(&eng_item_mirror, row + i);
    eng_restyled = true;
    return &eng_items[row];
}

static uint32_t eng_styled_rows(uint64_t id)
{
    return eng_refs[(uint32_t)id].count;
}

// Interpolate in linear light, directly into the row.
static void eng_tween_item(eng_item *item, eng_color from, eng_color to, double progress)
{
    if (!item) return;
    const float t = (float)progress;
    const float r = eng_linear(from.r), g = eng_linear(from.g), b = eng_linear(from.b);
    item->color_rg = eng_half(r + (eng_linear(to.r) - r) * t) | eng_half(g + (eng_linear(to.g) - g) * t) << 16;
    item->color_ba = eng_half(b + (eng_linear(to.b) - b) * t) | (item->color_ba & UINT32_C(0xffff0000));
}

static void eng_style_tween(uint64_t id, eng_color from, eng_color to, double progress)
{
    eng_tween_item(eng_styled_item(id), from, to, progress);
    eng_tween_item(eng_style_dynamic(id), from, to, progress);
}

static void eng_style_color(uint64_t id, eng_color color)
{
    eng_item *shape = eng_style_dynamic(id);
    if (shape)
        eng_item_color(shape, color);
    eng_item *item = eng_styled_item(id);
    if (item)
        eng_item_color(item, color);
}

static void eng_style_bloom(uint64_t id, eng_bloom bloom)
{
#if ENG_BLOOM_LAYOUT
    if (!(bloom.intensity >= 0 && bloom.intensity <= 16))
        eng_error("Bloom intensity must be between zero and sixteen");
    eng_item *item = eng_styled_item(id);
    for (uint32_t i = 0; item && i < eng_refs[(uint32_t)id].count; ++i)
        eng_item_bloom(&item[i], bloom);
    item = eng_style_dynamic(id);
    if (item)
        eng_item_bloom(item, bloom);
#else
    (void)id; (void)bloom;
#endif
}

// Propagation: queued branches are independent, so workers share them. Each
// one composes the poses of its branch and rewrites the rows that show them.
// Colors, batches and instance order stay as the last full pass left them.
static struct {
    size_t changes, late;
    long mirrored_anchors;
    unsigned due;
    bool patch, instances, mirrored, placements;
} eng_wave;
static uint32_t *eng_late_rows;
static size_t eng_late_capacity;

// Results of one block of branches, published in batches.
typedef struct {
    struct { size_t word; uint64_t bits; } items, anchors;
    eng_caster_change changes[64];
    uint32_t change_count;
    long mirrored_anchors;
    unsigned due;
    bool instances, mirrored, placements;
} eng_wave_block;

static void eng_publish_rows(gpu_mirror *mirror, size_t word, uint64_t bits)
{
    if (!bits) return;
    for (unsigned i = 0; i < GPU_FRAMES; ++i)
        if (bits & ~__atomic_load_n(&mirror->frames[i].dirty[word], __ATOMIC_RELAXED))
            __atomic_fetch_or(&mirror->frames[i].dirty[word], bits, __ATOMIC_RELAXED);
}

#define ENG_TOUCH(block, field, mirror, row) do { \
    const size_t word = (row) / 64; \
    if (word != (block)->field.word) { \
        eng_publish_rows(mirror, (block)->field.word, (block)->field.bits); \
        (block)->field.word = word; \
        (block)->field.bits = 0; \
    } \
    (block)->field.bits |= UINT64_C(1) << ((row) % 64); \
} while (0)

static void eng_publish_changes(eng_wave_block *block)
{
    const size_t at = __atomic_fetch_add(&eng_wave.changes, block->change_count, __ATOMIC_RELAXED);
    memcpy(eng_caster_changes + at, block->changes, block->change_count * sizeof(*block->changes));
    block->change_count = 0;
}

static inline void eng_change_caster(eng_wave_block *block, eng_bounds bounds, uint64_t layers)
{
    if (block->change_count == sizeof(block->changes) / sizeof(*block->changes)) eng_publish_changes(block);
    block->changes[block->change_count++] = (eng_caster_change){bounds, layers};
}

static void eng_move_anchor(eng_wave_block *block, uint32_t slot, eng_pose previous, eng_pose drawn)
{
    const uint32_t motion = eng_nodes[slot].motion;
    const eng_route route = eng_scene.routes[motion - 1];
    const eng_set *set = &eng_scene.sets[route.set];
    block->placements = true;
    eng_check_anchor(set, drawn);
    block->mirrored_anchors += eng_anchor_reversed(drawn.scale) - eng_anchor_reversed(previous.scale);
    if (set->dirty) eng_mark_branch(set->dirty, set->base + route.row / 8);
    if (eng_virtual) return;
    const size_t row = set->first_anchor + route.row;
    eng_glide_span span;
    const bool moving = eng_read_span(slot, &span);
    if (!eng_cadence_count || !eng_glide_row(&eng_anchor_glides, (uint32_t)row, route.set, moving ? &span : NULL, drawn)) {
        eng_anchor_items[row] = eng_pose_item(drawn);
        ENG_TOUCH(block, anchors, &eng_anchor_mirror, row);
    }
    if ((ENG_EFFECTS & 2) && set->caster_layers) {
        for (unsigned i = 0; i < 3; ++i) {
            if (i == 2 && !moving) break;
            const eng_pose pose = i == 2 ? span.from : i ? drawn : previous;
            const eng_vec p = pose.position, s = pose.scale;
            if (!s.x || !s.y || !s.z) continue;
            const float radius = set->radius * fmaxf(fabsf(s.x), fmaxf(fabsf(s.y), fabsf(s.z)));
            eng_change_caster(block, (eng_bounds){p.x, p.y, p.z, radius}, set->caster_layers);
        }
    }
}

static void eng_move_instance(eng_wave_block *block, uint32_t slot)
{
    // An entity that lost its mesh still moves, without any row.
    if (slot >= eng_ref_capacity || eng_refs[slot].pass != eng_mesh_pass) return;
    const eng_instance_ref ref = eng_refs[slot];
    const eng_pose base = eng_drawn_pose(slot);
    eng_glide_span span;
    const bool moving = eng_read_span(slot, &span);
    const bool device = gpu.device != VK_NULL_HANDLE;
    block->instances = true;
    for (uint32_t k = 0; k < ref.count; ++k) {
        const eng_pose pose = ref.glyphs ? eng_glyph_pose(base, eng_glyph_rows[ref.glyphs - 1 + k]) : base;
        if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale))
            eng_error("Mesh position and scale must be finite");
        const uint32_t row = ref.instance - 1 + k;
        const eng_vec s = pose.scale;
        const uint16_t mesh = eng_batches[eng_instance_batches[row]].mesh;
        eng_glide_span glyph = span;
        if (moving && ref.glyphs) glyph.from = eng_glyph_pose(span.from, eng_glyph_rows[ref.glyphs - 1 + k]);
        eng_bounds bounds = eng_pose_bounds(pose, mesh);
        if (moving) bounds = eng_cover_bounds(eng_pose_bounds(glyph.from, mesh), bounds);
        eng_instance_bounds[row] = bounds;
        if (ENG_SCENE_INDEX) {
        if (eng_base)
            eng_mark_branch(eng_refit, eng_base + row / 8);
        }
        block->mirrored |= (s.x < 0) ^ (s.y < 0) ^ (s.z < 0);
        if (!device) continue;
        if (ENG_EFFECTS & 2) {
        if (eng_instance_count >= 4096 && !eng_mobile[row])
            eng_late_rows[__atomic_fetch_add(&eng_wave.late, 1, __ATOMIC_RELAXED)] = row;
        if (ref.caster) {
            eng_caster *caster = &eng_casters[ref.caster - 1 + k];
            if (memcmp(&caster->pose, &pose, sizeof(pose)) || memcmp(&caster->bounds, &bounds, sizeof(bounds))) {
                // Two steps of a motion overlap: one sphere holds both.
                if (moving) eng_change_caster(block, eng_cover_bounds(caster->bounds, bounds), caster->layers);
                else {
                    eng_change_caster(block, caster->bounds, caster->layers);
                    eng_change_caster(block, bounds, caster->layers);
                }
                caster->pose = pose;
                caster->bounds = bounds;
            }
        }
        }
        if (eng_cadence_count && eng_glide_row(&eng_row_glides, row, 0, moving ? &glyph : NULL, pose)) continue;
        eng_place_item(&eng_items[row], eng_pose_item(pose));
        ENG_TOUCH(block, items, &eng_item_mirror, row);
    }
}

// Keep the topmost queued node of each branch. It visits the others, even
// when its transform lives in a later archetype.
static void eng_find_roots(uint32_t first, uint32_t last, void *unused)
{
    (void)unused;
    for (uint32_t i = first; i < last; ++i) {
        uint32_t ancestor = eng_nodes[eng_updates[i]].parent;
        while (ancestor) {
            const eng_motion *parent = eng_motion_at(ancestor - 1);
            if (!parent) break;
            if (parent->queued) {
                eng_updates[i] = UINT32_MAX;
                break;
            }
            ancestor = eng_nodes[ancestor - 1].parent;
        }
    }
}

static void eng_move_branches(uint32_t first, uint32_t last, void *unused)
{
    (void)unused;
    eng_wave_block block;
    block.items.word = block.anchors.word = 0;
    block.items.bits = block.anchors.bits = 0;
    block.change_count = block.due = 0;
    block.mirrored_anchors = 0;
    block.instances = block.mirrored = block.placements = false;
    for (uint32_t i = first; i < last; ++i) {
        const uint32_t root = eng_updates[i];
        if (root == UINT32_MAX) continue;
        eng_basis basis, before;
        basis.parent = before.parent = 0;
        uint32_t slot = root;
        for (;;) {
            eng_motion *node = eng_motion_at(slot);
            eng_node *pose = &eng_nodes[slot];
            const bool anchor = ENG_ANCHORS && (node->consumers & ENG_ANCHOR);
            eng_pose previous;
            if (anchor) previous = eng_drawn_pose(slot);
#if ENG_COMPACT
            const eng_pose local = eng_read_local(node);
            pose->world = pose->parent ? eng_compose_cached(eng_nodes[pose->parent - 1].world, local, &basis, pose->parent) : local;
#else
            pose->world = pose->parent ? eng_compose_cached(eng_nodes[pose->parent - 1].world, node->local, &basis, pose->parent) : node->local;
#endif
            node->queued = false;
            if (eng_cadence_count) eng_glide_node(slot, node, &before);
            if (ENG_EFFECTS & ENG_VISIBLE) {
                const uint8_t self = node->hidden & 1;
                node->hidden = self | (self || (pose->parent && eng_hidden(pose->parent - 1)) ? 2 : 0);
            }
            if (anchor) {
                const eng_pose drawn = eng_drawn_pose(slot);
                if (memcmp(&previous, &drawn, sizeof(previous)) || eng_gliding(slot)) eng_move_anchor(&block, slot, previous, drawn);
            }
            if ((node->consumers & ENG_INSTANCE) && eng_wave.patch) eng_move_instance(&block, slot);
            // Consumer 1 is the surfaces pass.
            block.due |= (node->consumers & 14u) | (node->consumers & 1u ? 256u : 0u);
            if (node->child) {
                slot = node->child - 1;
                continue;
            }
            while (slot != root && !eng_motion_at(slot)->sibling)
                slot = eng_nodes[slot].parent - 1;
            if (slot == root)
                break;
            slot = eng_motion_at(slot)->sibling - 1;
        }
    }
    eng_publish_rows(&eng_item_mirror, block.items.word, block.items.bits);
    eng_publish_rows(&eng_anchor_mirror, block.anchors.word, block.anchors.bits);
    if (block.change_count) eng_publish_changes(&block);
    if (block.mirrored_anchors) __atomic_fetch_add(&eng_wave.mirrored_anchors, block.mirrored_anchors, __ATOMIC_RELAXED);
    if (block.due) __atomic_fetch_or(&eng_wave.due, block.due, __ATOMIC_RELAXED);
    if (block.instances) __atomic_store_n(&eng_wave.instances, true, __ATOMIC_RELAXED);
    if (block.mirrored) __atomic_store_n(&eng_wave.mirrored, true, __ATOMIC_RELAXED);
    if (block.placements) __atomic_store_n(&eng_wave.placements, true, __ATOMIC_RELAXED);
}

static int eng_row_order(const void *a, const void *b)
{
    const uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b;
    return (x > y) - (x < y);
}

// `patch` is false when a full mesh pass follows and places every row again.
static void eng_propagate(bool patch)
{
    memset(&eng_wave, 0, sizeof(eng_wave));
    if (!eng_update_count) return;
    eng_wave.patch = patch;
    // Reserve every table first. Workers only fill them.
    if (gpu.device) {
        const size_t rows = patch ? eng_instance_count : 0, anchors = ENG_ANCHORS && eng_anchor_items ? eng_scene.route_count : 0;
        gpu_reserve_marks(&eng_item_mirror, rows ? rows : 1);
        gpu_reserve_marks(&eng_anchor_mirror, anchors ? anchors : 1);
        if (ENG_EFFECTS & 2) {
        eng_caster_changes = eng_reserve(eng_caster_changes, &eng_caster_change_capacity,
            eng_caster_change_count + 3 * (rows + anchors), sizeof(*eng_caster_changes));
        eng_late_rows = eng_reserve(eng_late_rows, &eng_late_capacity, rows, sizeof(*eng_late_rows));
        }
        if (eng_cadence_count) {
            eng_reserve_glides(&eng_row_glides, rows);
            eng_reserve_glides(&eng_anchor_glides, anchors);
        }
    }
    eng_wave.changes = eng_caster_change_count;
    recs_parallel_range(eng_find_roots, 0, (uint32_t)eng_update_count, 512, NULL);
    recs_parallel_range(eng_move_branches, 0, (uint32_t)eng_update_count, 64, NULL);
    eng_update_count = 0;
    eng_caster_change_count = eng_wave.changes;
    eng_due |= eng_wave.due;
    eng_mirrored |= eng_wave.mirrored;
    eng_mirrored_anchors += (size_t)eng_wave.mirrored_anchors;
    if (eng_wave.late) {
        // Keep the order of the rows, whichever worker found them.
        qsort(eng_late_rows, eng_wave.late, sizeof(*eng_late_rows), eng_row_order);
        for (size_t i = 0; i < eng_wave.late; ++i) eng_mark_mobile(eng_late_rows[i]);
        ++eng_stationary_version;
    }
    if (eng_wave.instances || eng_wave.placements) eng_stale_views();
}

static void eng_begin_views(void)
{
    eng_panel_count = eng_view_count = 0;
    eng_interactive = false;
    for (size_t i = 0; i < eng_target_count; i++) eng_targets[i].has_scene = false;
}

static void eng_finish_views(void)
{
    if (eng_view_count > 1)
        qsort(eng_views, eng_view_count, sizeof(*eng_views), eng_view_order);
}

static void eng_update_lighting(void)
{
    for (size_t i = 0; i < eng_target_count; i++)
        eng_targets[i].scene_dirty = true;
    for (size_t i = 0; i < eng_view_count; ++i) {
        eng_view *view = &eng_views[i];
        const eng_light *light = NULL;
        for (size_t j = 0; j < eng_light_count; ++j) {
            const eng_light *candidate = &eng_lights[j];
            if ((candidate->layers & view->rect.layers) && (!light || candidate->priority > light->priority
                || (candidate->priority == light->priority && candidate->id < light->id)))
                light = candidate;
        }
        if (ENG_EFFECTS & 2) {
        view->sun = light;
        }
        if (light) {
            view->uniforms.light_direction[0] = light->direction.x;
            view->uniforms.light_direction[1] = light->direction.y;
            view->uniforms.light_direction[2] = light->direction.z;
            view->uniforms.light_direction[3] = light->ambient;
            memcpy(view->uniforms.light_color, light->color, sizeof(light->color));
            memcpy(view->uniforms.ambient_sky, light->sky, sizeof(light->sky));
            memcpy(view->uniforms.ambient_ground, light->ground, sizeof(light->ground));
        } else {
            memset(view->uniforms.light_color, 0, sizeof(view->uniforms.light_color));
            view->uniforms.light_direction[3] = 1;
            for (unsigned j = 0; j < 3; ++j)
                view->uniforms.ambient_sky[j] = view->uniforms.ambient_ground[j] = 1;
        }
        view->fog = NULL;
        for (size_t j = 0; j < eng_fog_count; ++j)
            if ((eng_fogs[j].layers & view->rect.layers) && (!view->fog || eng_fogs[j].id < view->fog->id))
                view->fog = &eng_fogs[j];
        view->contact = NULL;
        for (size_t j = 0; j < eng_contact_count; ++j)
            if ((eng_contacts[j].layers & view->rect.layers) && (!view->contact || eng_contacts[j].id < view->contact->id))
                view->contact = &eng_contacts[j];
    }
}

// Scene views use reversed depth (near 1, far 0): float depth then keeps
// nearly constant relative precision, so thin coplanar layers stay apart
// at any distance. Spot shadow maps keep forward depth for their UNORM maps.
static void eng_view_matrix(eng_view *view, uint32_t width, uint32_t height, bool reversed)
{
    if (view->width == width && view->height == height)
        return;
    view->width = width;
    view->height = height;
    view->stale = true;
    float rotation[16];
    eng_rotation_matrix(view->transform.rotation, rotation);
    const eng_vec p = view->transform.position;
    view->uniforms.eye_or_clear[0] = p.x;
    view->uniforms.eye_or_clear[1] = p.y;
    view->uniforms.eye_or_clear[2] = p.z;
    const float a = 1 / tanf(view->lens.fov * (3.14159265358979323846f / 360));
    const float b = a * (float)height / (float)width;
    view->focal_x = b;
    view->focal_y = a;
    const float near = view->lens.near, far = view->lens.far;
    const float f = reversed ? near / (far - near) : far / (near - far);
    const float offset = reversed ? f * far : f * near;
    float *matrix = view->uniforms.matrix;
    for (int i = 0; i < 3; ++i) {
        matrix[4*i] = b * rotation[i];
        matrix[4*i + 1] = a * rotation[i + 4];
        matrix[4*i + 2] = f * rotation[i + 8];
        matrix[4*i + 3] = -rotation[i + 8];
    }
    matrix[12] = -(matrix[0]*p.x + matrix[4]*p.y + matrix[8]*p.z);
    matrix[13] = -(matrix[1]*p.x + matrix[5]*p.y + matrix[9]*p.z);
    matrix[14] = -(matrix[2]*p.x + matrix[6]*p.y + matrix[10]*p.z) + offset;
    matrix[15] = -(matrix[3]*p.x + matrix[7]*p.y + matrix[11]*p.z);
}

typedef struct { const uint32_t *words; size_t bytes; } eng_shader_code;
#define ENG_CODE(module) (eng_shader_code){module, sizeof(module)}
#define ENG_JOIN_INNER(a, b) a##b
#define ENG_JOIN(a, b) ENG_JOIN_INNER(a, b)
#if ENG_BLOOM_LAYOUT
#define ENG_VERTEX(mask) ENG_JOIN(eng_vert_, ENG_JOIN(mask, _1))
#else
#define ENG_VERTEX(mask) ENG_JOIN(eng_vert_, ENG_JOIN(mask, _0))
#endif
#if ENG_BLOOM_LAYOUT
#define ENG_BOX_VERTEX(mask) ENG_JOIN(eng_box_vert_, ENG_JOIN(mask, _1))
#else
#define ENG_BOX_VERTEX(mask) ENG_JOIN(eng_box_vert_, ENG_JOIN(mask, _0))
#endif
// With local lights, one vertex shader serves both kinds of shadowing.
#define ENG_FORWARD_CASE(mask, vertex) \
    case mask: vertex_code = box ? ENG_CODE(ENG_BOX_VERTEX(vertex)) : ENG_CODE(ENG_VERTEX(vertex)); \
               fragment_code = box ? ENG_CODE(ENG_JOIN(eng_box_frag_, mask)) : ENG_CODE(ENG_JOIN(eng_frag_, mask)); break

enum { ENG_DEPTH_PASS = 8, ENG_DOWNSAMPLE, ENG_BLUR, ENG_COMPOSITE, ENG_BEAM, ENG_RIBBON, ENG_PARTICLES, ENG_FOG_PASS, ENG_WATER = 16, ENG_CACHE = 20, ENG_OCCLUDERS, ENG_SWARM, ENG_RELIGHT = 24 };
enum { ENG_QUADS = 28, ENG_PANEL, ENG_PANEL_GLOW, ENG_AVATARS = 32, ENG_AVATAR_CUT = 40, ENG_AVATAR_DEPTH = 48, ENG_AVATAR_INK, ENG_AVATAR_INK_GLOW,
       ENG_CONTACT_DEPTH, ENG_CONTACT_LIGHT, ENG_CONTACT_SMOOTH, ENG_CONTACT_APPLY,
       // The forward, depth and cache pipelines again, for boxes.
       ENG_BOXES,
       // The forward pipelines again, for surfaces that let light through.
       ENG_SHEER = ENG_BOXES + ENG_OCCLUDERS + 1, ENG_PIPELINES = ENG_SHEER + ENG_DEPTH_PASS };
// Boxes per instance and indices per box. See engine.vert.
enum { ENG_BOX_RUN = 64, ENG_BOX_INDICES = 18 };
#define ENG_SCENE_FORMAT VK_FORMAT_R8G8B8A8_SRGB

// Indexed by pipeline and by target. Surface passes and UI also draw to
// intermediate images. Everything the program can use exists before the
// first frame, so nothing compiles during play.
static VkPipeline eng_pipelines[ENG_PIPELINES][2];
static VkPipeline eng_reduce_pipeline, eng_cluster_pipeline, eng_cull_pipeline, eng_placement_pipeline, eng_pose_pipeline, eng_glide_pipeline, eng_deform_pipeline;

// A cached pixel holds its row and normal, then the color of its part.
static VkFormat eng_surface_format(void)
{
    return eng_scene.painted ? VK_FORMAT_R32G32B32A32_UINT : VK_FORMAT_R32G32_UINT;
}

static VkShaderModule eng_shader(eng_shader_code code)
{
    VkShaderModule module;
    gpu_check(vkCreateShaderModule(gpu.device, &(VkShaderModuleCreateInfo){
        .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = code.bytes, .pCode = code.words},
        NULL, &module), "cannot create engine shader");
    return module;
}

static bool eng_reachable(unsigned pipeline, bool offscreen)
{
    const bool sheer = pipeline >= ENG_SHEER;
    if (sheer) {
        if (!eng_scene.surfaces_sheer || !eng_scene.dynamic) return false;
        pipeline -= ENG_SHEER;
    }
    const bool box = pipeline >= ENG_BOXES;
    if (box) {
        pipeline -= ENG_BOXES;
        if (pipeline > ENG_DEPTH_PASS && pipeline != ENG_CACHE && pipeline != ENG_OCCLUDERS) return false;
    }
    const unsigned effects = ENG_EFFECTS, lighting = pipeline & 3;
#if ENG_UI
    if (pipeline == ENG_QUADS) return true;
#endif
    if (pipeline == ENG_PANEL || pipeline == ENG_PANEL_GLOW)
        return !offscreen && (effects & 64) && (pipeline == ENG_PANEL || (effects & 4));
    if (pipeline >= ENG_CONTACT_DEPTH && pipeline <= ENG_CONTACT_APPLY)
        return (effects & ENG_CONTACTS) && (!offscreen || (pipeline == ENG_CONTACT_APPLY && (effects & 4)));
    if (pipeline >= ENG_AVATAR_INK)
        return eng_scene.model_count && !offscreen && (pipeline == ENG_AVATAR_INK || (effects & 4));
    if (pipeline >= ENG_AVATARS)
        return eng_scene.model_count && !offscreen
            && (pipeline == ENG_AVATAR_DEPTH ? effects & 2 : !(pipeline & 7 & ~effects));
    // Without the bloom bit, the other target is the scene of a glowing view.
    if (pipeline < ENG_DEPTH_PASS)
        return !(pipeline & ~effects) && (!offscreen || ((effects & 4) && !(pipeline & ENG_BLOOM)));
    if (offscreen && !(effects & 4)) return false;
    switch (pipeline) {
        case ENG_DEPTH_PASS: return !offscreen && (effects & 2);
        case ENG_DOWNSAMPLE: case ENG_BLUR: case ENG_COMPOSITE: return !offscreen && (effects & 4);
        case ENG_BEAM: return effects & 1;
        case ENG_RIBBON: return effects & 16;
        case ENG_PARTICLES: case ENG_SWARM: return effects & 32;
        case ENG_SWARM + 1: return (effects & 33) == 33;
        case ENG_FOG_PASS: return effects & ENG_FOGGED;
        case ENG_CACHE: return ENG_PERSISTENT && !offscreen && !eng_scene.surface_count;
        case ENG_OCCLUDERS: return box && ENG_PERSISTENT && !offscreen;
        default: break;
    }
    if (lighting & ~effects) return false;
    if (pipeline >= ENG_WATER && pipeline < ENG_CACHE) return effects & 8;
    return pipeline >= ENG_RELIGHT && pipeline < ENG_RELIGHT + 4 && ENG_PERSISTENT && !offscreen && !eng_scene.surface_count;
}

// Plain colors and shadows change slowly. On a dense display, one color covers
// two by two pixels inside a triangle. Edges and depth keep every pixel. Water
// and the materials of the program carry finer detail and keep every pixel too.
static bool eng_dense;
static bool eng_takes_rate(unsigned pipeline)
{
    if (pipeline >= ENG_BOXES) pipeline -= ENG_BOXES;
    return gpu.rates && pipeline < ENG_DEPTH_PASS && !eng_scene.surface_count;
}

static VkPipeline eng_create_pipeline(unsigned pipeline_index, bool offscreen)
{
    const bool sheer = pipeline_index >= ENG_SHEER, box = !sheer && pipeline_index >= ENG_BOXES;
    const unsigned features = sheer ? pipeline_index - ENG_SHEER : box ? pipeline_index - ENG_BOXES : pipeline_index;
    eng_shader_code vertex_code, fragment_code = {0};
    switch (features) {
#if ENG_UI
        case ENG_QUADS: vertex_code = ENG_CODE(ui_vert); fragment_code = ENG_CODE(ui_frag); break;
#endif
        case ENG_PANEL: case ENG_PANEL_GLOW:
            vertex_code = ENG_CODE(eng_panel_vert);
            fragment_code = features == ENG_PANEL ? ENG_CODE(eng_panel_frag) : ENG_CODE(eng_panel_glow);
            break;
        ENG_FORWARD_CASE(0, 0);
        case ENG_CACHE:
            vertex_code = box ? ENG_CODE(eng_box_cache_vert) : ENG_CODE(eng_cache_vert);
            fragment_code = box ? ENG_CODE(eng_box_cache_frag) : ENG_CODE(eng_cache_frag);
            break;
#define RELIGHT_CASE(mask) case ENG_RELIGHT + mask: vertex_code = ENG_CODE(eng_post_vert); \
    fragment_code = ENG_CODE(eng_relight_##mask); break
        RELIGHT_CASE(0);
        RELIGHT_CASE(2);
        RELIGHT_CASE(1);
        RELIGHT_CASE(3);
#undef RELIGHT_CASE
#define AVATAR_CASE(mask) case ENG_AVATARS + mask: case ENG_AVATAR_CUT + mask: \
    vertex_code = ENG_CODE(eng_avatar_vert); fragment_code = ENG_CODE(eng_avatar_frag_##mask); break
        AVATAR_CASE(0);
        AVATAR_CASE(1);
        AVATAR_CASE(2);
        AVATAR_CASE(3);
#if ENG_BLOOM_LAYOUT
        AVATAR_CASE(4);
        AVATAR_CASE(5);
        AVATAR_CASE(6);
        AVATAR_CASE(7);
#endif
#undef AVATAR_CASE
        case ENG_AVATAR_INK: vertex_code = ENG_CODE(eng_ink_vert); fragment_code = ENG_CODE(eng_ink_frag_0); break;
        case ENG_AVATAR_INK_GLOW: vertex_code = ENG_CODE(eng_ink_vert); fragment_code = ENG_CODE(eng_ink_frag_1); break;
        case ENG_AVATAR_DEPTH:
            vertex_code = ENG_CODE(eng_avatar_depth);
            fragment_code = ENG_CODE(eng_shadow_frag);
            break;
        case ENG_PARTICLES:
            vertex_code = ENG_CODE(eng_particle_vert);
            fragment_code = ENG_CODE(eng_particle_frag);
            break;
        case ENG_SWARM: case ENG_SWARM + 1:
            vertex_code = features == ENG_SWARM ? ENG_CODE(eng_swarm_vert_0) : ENG_CODE(eng_swarm_vert_1);
            fragment_code = ENG_CODE(eng_particle_frag);
            break;
#define CONTACT_CASE(stage, name) case stage: vertex_code = ENG_CODE(eng_post_vert); fragment_code = ENG_CODE(name); break
        CONTACT_CASE(ENG_CONTACT_DEPTH, eng_contact_depth_frag);
        CONTACT_CASE(ENG_CONTACT_LIGHT, eng_contact_light_frag);
        CONTACT_CASE(ENG_CONTACT_SMOOTH, eng_contact_smooth_frag);
        CONTACT_CASE(ENG_CONTACT_APPLY, eng_contact_apply_frag);
#undef CONTACT_CASE
        case ENG_FOG_PASS:
            vertex_code = ENG_CODE(eng_fog_vert);
            fragment_code = ENG_CODE(eng_fog_frag);
            break;
        case ENG_RIBBON:
            vertex_code = ENG_CODE(eng_trail_vert);
            fragment_code = ENG_CODE(eng_trail_frag);
            break;
#define WATER_CASE(mask) case ENG_WATER + mask: vertex_code = ENG_CODE(eng_water_vert); \
    fragment_code = ENG_CODE(eng_water_frag_##mask); break
        WATER_CASE(0);
        WATER_CASE(1);
        WATER_CASE(2);
        WATER_CASE(3);
#undef WATER_CASE
        ENG_FORWARD_CASE(1, 1);
        case ENG_BEAM:
            vertex_code = ENG_CODE(eng_beam_vert);
            fragment_code = ENG_CODE(eng_beam_frag);
            break;
        ENG_FORWARD_CASE(2, 2);
        case ENG_DEPTH_PASS: case ENG_OCCLUDERS:
            vertex_code = box ? ENG_CODE(eng_box_shadow_vert) : ENG_CODE(eng_shadow_vert);
            fragment_code = ENG_CODE(eng_shadow_frag);
            break;
        ENG_FORWARD_CASE(3, 1);
#if ENG_BLOOM_LAYOUT
        ENG_FORWARD_CASE(4, 4);
        ENG_FORWARD_CASE(5, 5);
        ENG_FORWARD_CASE(6, 6);
        ENG_FORWARD_CASE(7, 5);
        case ENG_DOWNSAMPLE:
            vertex_code = ENG_CODE(eng_post_vert);
            fragment_code = ENG_CODE(eng_down_frag);
            break;
        case ENG_BLUR:
            vertex_code = ENG_CODE(eng_post_vert);
            fragment_code = ENG_CODE(eng_blur_frag);
            break;
        case ENG_COMPOSITE:
            vertex_code = ENG_CODE(eng_post_vert);
            fragment_code = ENG_CODE(eng_compose_frag);
            break;
#endif
        default: eng_error("unavailable engine pipeline");
    }
    // The compiler wrote these shaders for the surfaces of the program.
    if (eng_scene.surface_count && features < ENG_DEPTH_PASS) {
        const uint32_t *range = eng_scene.shaders + 4 * (2 * features + box);
        vertex_code = (eng_shader_code){eng_scene.shader_words + range[0], range[1] * sizeof(uint32_t)};
        fragment_code = (eng_shader_code){eng_scene.shader_words + range[2], range[3] * sizeof(uint32_t)};
    }
#if ENG_UI
    const bool quads = features == ENG_QUADS;
#else
    const bool quads = false;
#endif
    const bool contact = features >= ENG_CONTACT_DEPTH && features <= ENG_CONTACT_APPLY;
    const bool avatar = features >= ENG_AVATARS && !contact, shadow = features == ENG_DEPTH_PASS || features == ENG_AVATAR_DEPTH;
    const VkBool32 cut = features >= ENG_AVATAR_CUT && features < ENG_AVATAR_DEPTH;
    // The first constant of the fragment shader.
    const uint32_t variant = avatar ? cut : sheer ? 2 : eng_scene.surfaces_sheer;
    const bool depth_only = shadow || features == ENG_OCCLUDERS;
    const bool cache = features == ENG_CACHE, relight = features >= ENG_RELIGHT && features < ENG_QUADS;
    const bool post = features > ENG_DEPTH_PASS && !cache && !depth_only && !avatar;
    const bool water = features >= ENG_WATER && features < ENG_CACHE;
    const bool ribbon = features == ENG_RIBBON || features == ENG_PARTICLES || features == ENG_SWARM || features == ENG_SWARM + 1;
    const bool fog = features == ENG_FOG_PASS;
    const bool glow = (fog && offscreen) || features == ENG_PANEL_GLOW || features == ENG_AVATAR_INK_GLOW || relight || ((features < ENG_DEPTH_PASS || (avatar && !shadow)) && (features & ENG_BLOOM));
    const bool surface = water || ribbon;
    const bool depth = !post || relight || surface || (features >= ENG_PANEL && !contact);
    const VkShaderModule vertex = eng_shader(vertex_code), fragment = eng_shader(fragment_code);
    const VkPipelineShaderStageCreateInfo stages[] = {
        {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
         .stage = VK_SHADER_STAGE_VERTEX_BIT, .module = vertex, .pName = "main"},
        {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
         .stage = VK_SHADER_STAGE_FRAGMENT_BIT, .module = fragment, .pName = "main",
         .pSpecializationInfo = (avatar && features < ENG_AVATAR_DEPTH) || (eng_scene.surface_count && features < ENG_DEPTH_PASS) ? &(VkSpecializationInfo){
            1, &(VkSpecializationMapEntry){0, 0, sizeof(variant)}, sizeof(variant), &variant} : NULL}
    };
    const VkVertexInputBindingDescription buffer = {0, avatar ? 28 : 16, VK_VERTEX_INPUT_RATE_VERTEX};
    // A depth pass reads only what precedes the normal.
    const VkVertexInputAttributeDescription skinned[] = {
        {0, 0, VK_FORMAT_R16G16B16A16_UNORM, 0}, {3, 0, VK_FORMAT_R8G8B8A8_UINT, 16},
        {4, 0, VK_FORMAT_R8G8B8A8_UNORM, 20}, {5, 0, VK_FORMAT_R32_UINT, 24},
        {1, 0, VK_FORMAT_R16G16_SNORM, 8}, {2, 0, VK_FORMAT_R16G16_UNORM, 12}
    }, attributes[] = {
        {0, 0, VK_FORMAT_R32G32_UINT, 0}, {1, 0, VK_FORMAT_R16G16_SNORM, 8}, {2, 0, VK_FORMAT_R8G8B8A8_UNORM, 12}
    };
    VkFormat formats[2] = {gpu.surface_format, gpu.glow_format};
    if (cache)
        formats[0] = eng_surface_format();
    else if (features == ENG_DOWNSAMPLE || features == ENG_BLUR)
        formats[0] = gpu.glow_format;
    else if (features == ENG_CONTACT_DEPTH)
        formats[0] = VK_FORMAT_R16_SFLOAT;
    else if (features == ENG_CONTACT_LIGHT || features == ENG_CONTACT_SMOOTH)
        formats[0] = VK_FORMAT_R16G16_SFLOAT;
    else if (quads && offscreen)
        formats[0] = VK_FORMAT_R8G8B8A8_UNORM;
    else if (glow || offscreen)
        formats[0] = ENG_SCENE_FORMAT;
    const VkColorComponentFlags all = VK_COLOR_COMPONENT_R_BIT | VK_COLOR_COMPONENT_G_BIT
        | VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT;
    const VkPipelineColorBlendAttachmentState blend = {
        .blendEnable = sheer || features == ENG_BEAM || ribbon || fog || quads || features == ENG_CONTACT_APPLY,
        .srcColorBlendFactor = contact ? VK_BLEND_FACTOR_ZERO : ribbon || fog || sheer ? VK_BLEND_FACTOR_SRC_ALPHA : VK_BLEND_FACTOR_ONE,
        .dstColorBlendFactor = contact ? VK_BLEND_FACTOR_SRC_COLOR : ribbon || fog || quads || sheer ? VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA : VK_BLEND_FACTOR_ONE,
        .srcAlphaBlendFactor = quads ? VK_BLEND_FACTOR_ONE : VK_BLEND_FACTOR_ZERO,
        .dstAlphaBlendFactor = quads ? VK_BLEND_FACTOR_ONE_MINUS_SRC_ALPHA : VK_BLEND_FACTOR_ONE,
        .colorWriteMask = all
    };
    // What does not glow leaves the glow of the view alone.
    const bool quiet = features < ENG_DEPTH_PASS && offscreen;
    VkPipelineColorBlendAttachmentState second = blend;
    if (quiet) second.colorWriteMask = 0;
    // A glow has no alpha: it adds to the one behind.
    if (sheer) second.srcColorBlendFactor = second.dstColorBlendFactor = VK_BLEND_FACTOR_ONE;
    const uint32_t targets = depth_only ? 0 : glow || quiet ? 2 : 1;
    const VkPipelineRenderingCreateInfo rendering = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_RENDERING_CREATE_INFO,
        .colorAttachmentCount = targets, .pColorAttachmentFormats = formats,
        .depthAttachmentFormat = !depth ? VK_FORMAT_UNDEFINED
            : shadow ? VK_FORMAT_D16_UNORM : gpu.depth_format
    };
    const VkGraphicsPipelineCreateInfo info = {
        .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO, .pNext = &rendering,
        .stageCount = 2, .pStages = stages, .layout = gpu.graphics_layout,
        .pVertexInputState = &(VkPipelineVertexInputStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
            .vertexBindingDescriptionCount = !post && !box, .pVertexBindingDescriptions = &buffer,
            .vertexAttributeDescriptionCount = post || box ? 0 : avatar ? depth_only ? 4 : 6 : depth_only ? 1 : 3,
            .pVertexAttributeDescriptions = avatar ? skinned : attributes},
        .pInputAssemblyState = &(VkPipelineInputAssemblyStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
            .topology = water ? VK_PRIMITIVE_TOPOLOGY_TRIANGLE_STRIP : VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST},
        .pViewportState = &(VkPipelineViewportStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO, .viewportCount = 1, .scissorCount = 1},
        // Depth clamping keeps casters between the sun and its shadow map.
        .pRasterizationState = &(VkPipelineRasterizationStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO, .depthClampEnable = true,
            .frontFace = VK_FRONT_FACE_COUNTER_CLOCKWISE, .lineWidth = 1,
            .depthBiasEnable = shadow, .depthBiasConstantFactor = 2.25f,
            .depthBiasSlopeFactor = 2.5f},
        .pMultisampleState = &(VkPipelineMultisampleStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
            .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT},
        .pDepthStencilState = &(VkPipelineDepthStencilStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_DEPTH_STENCIL_STATE_CREATE_INFO,
            .depthTestEnable = depth, .depthWriteEnable = depth && !surface,
            .depthCompareOp = shadow ? VK_COMPARE_OP_LESS_OR_EQUAL : VK_COMPARE_OP_GREATER_OR_EQUAL},
        .pColorBlendState = &(VkPipelineColorBlendStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
            .attachmentCount = targets,
            .pAttachments = (VkPipelineColorBlendAttachmentState[]){blend, second}},
        .pDynamicState = &(VkPipelineDynamicStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_DYNAMIC_STATE_CREATE_INFO, .dynamicStateCount = eng_takes_rate(pipeline_index) ? 4 : 3,
            .pDynamicStates = (VkDynamicState[]){
                VK_DYNAMIC_STATE_VIEWPORT, VK_DYNAMIC_STATE_SCISSOR, VK_DYNAMIC_STATE_CULL_MODE,
                VK_DYNAMIC_STATE_FRAGMENT_SHADING_RATE_KHR}}
    };
    VkPipeline pipeline;
    gpu_check(vkCreateGraphicsPipelines(gpu.device, VK_NULL_HANDLE, 1, &info, NULL, &pipeline),
              "cannot create engine graphics pipeline");
    vkDestroyShaderModule(gpu.device, vertex, NULL);
    vkDestroyShaderModule(gpu.device, fragment, NULL);
    return pipeline;
}

static VkPipeline eng_create_compute(eng_shader_code code)
{
    const VkShaderModule module = eng_shader(code);
    VkPipeline pipeline;
    gpu_check(vkCreateComputePipelines(gpu.device, VK_NULL_HANDLE, 1, &(VkComputePipelineCreateInfo){
        .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .layout = gpu.compute_layout,
        .stage = {.sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = module, .pName = "main"}}, NULL, &pipeline),
        "cannot create visibility pipeline");
    vkDestroyShaderModule(gpu.device, module, NULL);
    return pipeline;
}

// Compile in parallel. Each worker takes the next pipeline of the program.
static int eng_compile_pipelines(void *next)
{
    enum { graphics = 2 * ENG_PIPELINES };
    for (int i; (i = SDL_AddAtomicInt(next, 1)) < graphics + 5;) {
        if (i < graphics) {
            if (eng_reachable(i / 2, i % 2))
                eng_pipelines[i / 2][i % 2] = eng_create_pipeline(i / 2, i % 2);
        } else if (i == graphics + 4) {
            if (eng_scene.dynamic) eng_deform_pipeline = eng_create_compute(ENG_CODE(eng_deform_comp));
        } else if (i == graphics + 3) {
            if (ENG_HIERARCHY) eng_glide_pipeline = eng_create_compute(ENG_CODE(eng_glide_comp));
        } else if (i == graphics + 2) {
            if (eng_scene.model_count)
                eng_pose_pipeline = eng_create_compute(ENG_CODE(eng_pose_comp));
        } else if (ENG_PERSISTENT) {
            if (i == graphics) {
                eng_reduce_pipeline = eng_create_compute(ENG_CODE(eng_hiz_comp));
                eng_cluster_pipeline = eng_create_compute(ENG_CODE(eng_clusters_comp));
            } else {
                eng_cull_pipeline = eng_create_compute(ENG_CODE(eng_cull_comp));
                if (ENG_ANCHORS) eng_placement_pipeline = eng_create_compute(ENG_CODE(eng_placements_comp));
            }
        }
    }
    return 0;
}

static void eng_create_pipelines(void)
{
    SDL_AtomicInt next = {0};
    SDL_Thread *threads[7];
    const int count = SDL_clamp(SDL_GetNumLogicalCPUCores() - 1, 0, 7);
    for (int i = 0; i < count; ++i)
        threads[i] = SDL_CreateThread(eng_compile_pipelines, "pipelines", &next);
    eng_compile_pipelines(&next);
    for (int i = 0; i < count; ++i)
        SDL_WaitThread(threads[i], NULL);
}

static void eng_destroy_pipelines(void)
{
    for (unsigned i = 0; i < ENG_PIPELINES; ++i)
        for (unsigned j = 0; j < 2; ++j)
            vkDestroyPipeline(gpu.device, eng_pipelines[i][j], NULL);
    vkDestroyPipeline(gpu.device, eng_reduce_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_cluster_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_cull_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_placement_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_pose_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_glide_pipeline, NULL);
    vkDestroyPipeline(gpu.device, eng_deform_pipeline, NULL);
    memset(eng_pipelines, 0, sizeof(eng_pipelines));
    eng_reduce_pipeline = eng_cluster_pipeline = eng_cull_pipeline = eng_placement_pipeline = eng_pose_pipeline = eng_glide_pipeline = eng_deform_pipeline = VK_NULL_HANDLE;
}

static void eng_bind_pipeline(unsigned features, bool offscreen, bool cull)
{
    vkCmdBindPipeline(gpu.commands, VK_PIPELINE_BIND_POINT_GRAPHICS, eng_pipelines[features][offscreen]);
    vkCmdSetCullMode(gpu.commands, cull ? VK_CULL_MODE_BACK_BIT : VK_CULL_MODE_NONE);
    if (eng_takes_rate(features)) {
        const uint32_t side = eng_dense ? 2 : 1;
        vkCmdSetFragmentShadingRateKHR(gpu.commands, &(VkExtent2D){side, side}, (VkFragmentShadingRateCombinerOpKHR[]){
            VK_FRAGMENT_SHADING_RATE_COMBINER_OP_KEEP_KHR, VK_FRAGMENT_SHADING_RATE_COMBINER_OP_KEEP_KHR});
    }
}
#undef ENG_FORWARD_CASE
#undef ENG_VERTEX
#undef ENG_JOIN
#undef ENG_JOIN_INNER
#undef ENG_CODE

// The pictures of surfaces, with every smaller level.
static gpu_image **eng_images;
typedef struct { const uint32_t *from; uint32_t *to; uint32_t width, height; const float *linear; } eng_halving;
static void eng_halve(uint32_t first, uint32_t last, void *context)
{
    const eng_halving *h = context;
    const uint32_t wide = SDL_max(h->width / 2, 1);
    for (uint32_t y = first; y < last; ++y)
        for (uint32_t x = 0; x < wide; ++x) {
            float sum[4] = {0};
            for (unsigned i = 0; i < 4; ++i) {
                const uint32_t px = SDL_min(2 * x + (i & 1), h->width - 1), py = SDL_min(2 * y + (i >> 1), h->height - 1);
                const uint32_t pixel = h->from[py * h->width + px];
                for (unsigned k = 0; k < 3; ++k) sum[k] += h->linear[pixel >> 8 * k & 255];
                sum[3] += pixel >> 24;
            }
            uint32_t pixel = (uint32_t)(sum[3] / 4 + 0.5f) << 24;
            for (unsigned k = 0; k < 3; ++k) {
                const float v = sum[k] / 4, a = sqrtf(v), b = sqrtf(a);
                // As `__coded` in surface.ecs.
                pixel |= (uint32_t)(SDL_clamp(0.585122381f * a + 0.783140355f * b - 0.368262736f * sqrtf(b), 0, 1) * 255 + 0.5f) << 8 * k;
            }
            h->to[y * wide + x] = pixel;
        }
}

static void eng_upload_textures(void)
{
    float linear[256];
    for (unsigned i = 0; i < 256; ++i) linear[i] = eng_linear((uint8_t)i);
    eng_images = calloc(eng_scene.texture_count, sizeof(*eng_images));
    if (!eng_images) eng_error("cannot allocate engine storage");
    for (uint32_t t = 0; t < eng_scene.texture_count; ++t) {
        const uint32_t *row = eng_scene.textures + 3 * t, width = row[0], height = row[1];
        const uint32_t levels = 32 - (uint32_t)__builtin_clz(SDL_max(width, height));
        uint32_t pixels = 0;
        for (uint32_t i = 0; i < levels; ++i) pixels += SDL_max(width >> i, 1) * SDL_max(height >> i, 1);
        // Device memory that the CPU writes is slow to read back.
        uint32_t *all = malloc(pixels * sizeof(*all)), *at = all;
        if (!all) eng_error("cannot allocate engine storage");
        memcpy(all, eng_scene.textures + row[2], (size_t)width * height * 4);
        gpu_slice staging = gpu_new_slice(pixels * 4, GPU_MAPPED);
        VkBufferImageCopy regions[16];
        for (uint32_t i = 0; i < levels; ++i) {
            const uint32_t w = SDL_max(width >> i, 1), h = SDL_max(height >> i, 1);
            regions[i] = (VkBufferImageCopy){.bufferOffset = staging.offset + (VkDeviceSize)(at - all) * 4,
                .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, i, 0, 1}, .imageExtent = {w, h, 1}};
            uint32_t *next = at + (size_t)w * h;
            if (i + 1 < levels)
                recs_parallel_range(eng_halve, 0, SDL_max(h / 2, 1), 32, &(eng_halving){at, next, w, h, linear});
            at = next;
        }
        memcpy(staging.data, all, (size_t)pixels * 4);
        free(all);
        gpu_image *image = eng_images[t] = gpu_new_mipmaps(VK_FORMAT_R8G8B8A8_SRGB, VK_IMAGE_USAGE_TRANSFER_DST_BIT, width, height, levels);
        gpu_transition(image, GPU_COPY_TARGET, true);
        gpu_flush_barriers();
        vkCmdCopyBufferToImage(gpu.commands, staging.buffer, image->handle, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, levels, regions);
        gpu_transition(image, GPU_SAMPLED, false);
        gpu_retire(&staging);
        gpu_write_texture(t, image);
    }
}

static void eng_bind_textures(void)
{
    if (!eng_images) eng_upload_textures();
    vkCmdBindDescriptorSets(gpu.commands, VK_PIPELINE_BIND_POINT_GRAPHICS, gpu.graphics_layout, 1, 1, &gpu.textures, 0, NULL);
}

// Geometry and shared templates are written once.
static void eng_upload_static(void)
{
    const size_t leaves = (size_t)eng_scene.leaf_count * sizeof(eng_item);
    memcpy(gpu_rewrite(&eng_vertices_gpu, eng_scene.vertex_bytes), eng_scene.vertices, eng_scene.vertex_bytes);
    // The visibility shaders read the spheres of the mesh table.
    eng_bounds *shapes = gpu_rewrite(&eng_shapes_gpu, eng_scene.mesh_count * sizeof(*shapes));
    for (uint32_t i = 0; i < eng_scene.mesh_count; ++i) {
        const eng_shape *s = &eng_scene.shapes[i];
        shapes[i] = (eng_bounds){s->center.x, s->center.y, s->center.z, s->radius};
    }
    // Runs of boxes follow the indices of the meshes.
    static const uint8_t faces[ENG_BOX_INDICES] = {0,3,2, 0,2,4, 1,3,0, 1,0,5, 2,3,1, 2,1,6};
    uint16_t runs[ENG_BOX_RUN * ENG_BOX_INDICES];
    for (unsigned i = 0; i < ENG_BOX_RUN; ++i)
        for (unsigned j = 0; j < ENG_BOX_INDICES; ++j)
            runs[i * ENG_BOX_INDICES + j] = (uint16_t)(8 * i + faces[j]);
    char *indices = gpu_rewrite(&eng_indices_gpu, eng_scene.index_bytes + sizeof(runs));
    memcpy(indices, eng_scene.indices, eng_scene.index_bytes);
    memcpy(indices + eng_scene.index_bytes, runs, sizeof(runs));
    eng_item *items = gpu_rewrite(&eng_leaves_gpu, sizeof(*items) + leaves);
    items[0] = eng_pose_item((eng_pose){{0,0,0}, {0,0,0,1}, {1,1,1}});
    if (leaves)
        memcpy(items + 1, eng_scene.leaves, leaves);
}

// Largest projected radius, in pixels, whose silhouette stays within half a
// pixel of the curve at each level: 0.5 / (1 - cos(pi / segments)).
static const float eng_level_limits[ENG_LODS] = {INFINITY, 104.0f, 26.0f, 6.56f, 3.73f};

// Levels that share their triangles share the finest number.
static inline unsigned eng_level(uint16_t mesh, float pixels)
{
    if (!mesh) return 0;
    unsigned level = 0;
    while (level + 1 < ENG_LODS && pixels <= eng_level_limits[level + 1])
        ++level;
    const eng_range *ranges = eng_scene.meshes[mesh];
    while (level && ranges[level].first == ranges[level - 1].first)
        --level;
    return level;
}

static eng_frustum eng_view_frustum(const eng_view *view)
{
    eng_frustum frustum = {.origin = view->transform.position, .near = view->lens.near, .far = view->lens.far};
    eng_rotation_matrix(view->transform.rotation, frustum.matrix);
    const float x = 1 / sqrtf(1 + view->focal_x * view->focal_x);
    const float y = 1 / sqrtf(1 + view->focal_y * view->focal_y);
    frustum.side_x = view->focal_x * x;
    frustum.side_y = view->focal_y * y;
    frustum.limit_x = x;
    frustum.limit_y = y;
    return frustum;
}

// Return the depth of the nearest point, or a negative value outside.
static inline float eng_visible_depth(const eng_frustum *f, float x, float y, float z, float radius)
{
    const float *m = f->matrix;
    x -= f->origin.x;
    y -= f->origin.y;
    z -= f->origin.z;
    const float right = fabsf(m[0]*x + m[1]*y + m[2]*z);
    const float up = fabsf(m[4]*x + m[5]*y + m[6]*z);
    const float depth = -(m[8]*x + m[9]*y + m[10]*z);
    if (ENG_EFFECTS & 2) {
    if (f->half_width > 0)
        return right > f->half_width + radius || up > f->half_width + radius
            || depth + radius < f->near || depth - radius > f->far ? -1 : 1;
    }
    const bool outside = (right * f->side_x - depth * f->limit_x > radius)
        | (up * f->side_y - depth * f->limit_y > radius)
        | (depth + radius < f->near) | (depth - radius > f->far);
    const float nearest = depth - radius > f->near ? depth - radius : f->near;
    return outside ? -1 : nearest;
}

static void eng_push_draw(eng_visibility *out, eng_draw draw)
{
    out->draws = eng_reserve(out->draws, &out->draw_capacity, out->draw_count + 1, sizeof(*out->draws));
    out->draws[out->draw_count++] = draw;
#if ENG_BLOOM_LAYOUT
    out->has_bloom |= draw.bloom;
#endif
}

enum { ENG_HIDDEN = UINT16_MAX, ENG_DEPTHS = 64 };

// Half-octave depth slices order cells from front to back.
static inline unsigned eng_slice(float depth)
{
    uint32_t bits;
    memcpy(&bits, &depth, sizeof(bits));
    const int slice = (int)(bits >> 22) - (127 * 2 - 16);
    return slice < 0 ? 0 : slice >= ENG_DEPTHS ? ENG_DEPTHS - 1 : (unsigned)slice;
}

static float eng_slice_start(unsigned slice)
{
    if (!slice)
        return 0;
    const uint32_t bits = (slice + (127 * 2 - 16)) << 22;
    float depth;
    memcpy(&depth, &bits, sizeof(depth));
    return depth;
}

typedef struct { eng_pose pose; uint32_t row; uint8_t slice; } eng_retained_cell;
static eng_retained_cell *eng_retained_cells;
static size_t eng_retained_count, eng_retained_capacity;

typedef struct {
    const eng_frustum *frustum;
    const eng_set *set;
    float focal, radius;
    float light_range;
    void (*visit)(void *context, eng_pose pose, uint32_t row);
    void *context;
    // Moving cells are drawn from their own rows, so only these are kept.
    uint32_t *kept;
    uint8_t *slices;
    uint32_t total;
    uint64_t occupied;
    uint32_t counts[ENG_DEPTHS];
} eng_cell_cull;

static void eng_retain_cell(eng_cell_cull *cull, eng_pose pose, uint32_t row)
{
    const float x = fabsf(pose.scale.x), y = fabsf(pose.scale.y), z = fabsf(pose.scale.z);
    const float xy = x > y ? x : y, scale = xy > z ? xy : z;
    if (ENG_EFFECTS & 1) {
    if (cull->visit) {
        if (eng_visible_depth(cull->frustum, pose.position.x, pose.position.y, pose.position.z,
                              scale * cull->radius + cull->light_range) >= 0)
            cull->visit(cull->context, pose, row);
        return;
    }
    }
    const float depth = eng_visible_depth(cull->frustum, pose.position.x, pose.position.y,
                                          pose.position.z, scale * cull->set->radius);
    if (depth < 0)
        return;
    const unsigned slice = (ENG_EFFECTS & 2) && cull->frustum->half_width > 0
        ? eng_slice(1 / scale) : eng_slice(depth / scale);
    if (cull->radius * cull->focal / eng_slice_start(slice) < 0.5f)
        return;
    cull->occupied |= UINT64_C(1) << slice;
    ++cull->counts[slice];
    if (ENG_ANCHORS) {
    if (cull->kept) {
        cull->kept[cull->total] = cull->set->first_anchor + row;
        cull->slices[cull->total++] = (uint8_t)slice;
        return;
    }
    }
    if (eng_retained_count >= UINT32_MAX / sizeof(eng_item))
        eng_error("visible cells exceed GPU buffer capacity");
    eng_retained_cells = eng_reserve(eng_retained_cells, &eng_retained_capacity,
                                     eng_retained_count + 1, sizeof(*eng_retained_cells));
    eng_retained_cells[eng_retained_count++] = (eng_retained_cell){pose, row, (uint8_t)slice};
}

// Bound the projection of the box onto the camera axes. Double precision
// keeps the enclosure stable for large or narrow world-coordinate ranges.
static bool eng_box_visible(const eng_frustum *f, const eng_interval *box, double bound,
                            const eng_cell_cull *cull)
{
    const float origin[] = {f->origin.x, f->origin.y, f->origin.z};
    double center[3], half[3], pad = 0;
    for (unsigned i = 0; i < 3; ++i) {
        center[i] = ((double)box[i].lo + box[i].hi) * 0.5 - origin[i];
        half[i] = ((double)box[i].hi - box[i].lo) * 0.5;
        pad += (fabs(center[i]) + half[i]) * (16 * 0x1p-23);
    }
    double position[3] = {0}, extent[3] = {0};
    for (unsigned i = 0; i < 3; ++i)
        for (unsigned j = 0; j < 3; ++j) {
            const double axis = f->matrix[4*i + j];
            position[i] += axis * center[j];
            extent[i] += fabs(axis) * half[j];
        }
    if (!cull && (pad > FLT_MAX * 0x1p-24 || !isfinite(bound))) return true;
    const double radius = bound + pad;
    const double farthest = -position[2] + extent[2], nearest = -position[2] - extent[2];
    if (farthest + radius < f->near || nearest - radius > f->far)
        return false;
    if (ENG_EFFECTS & 2) {
    if (f->half_width > 0)
        return fabs(position[0]) - extent[0] <= f->half_width + radius
            && fabs(position[1]) - extent[1] <= f->half_width + radius;
    }
    if ( (fabs(position[0]) - extent[0]) * f->side_x - farthest * f->limit_x > radius
        || (fabs(position[1]) - extent[1]) * f->side_y - farthest * f->limit_y > radius)
        return false;
    if (ENG_EFFECTS & 1) {
    if (cull && cull->visit)
        return true;
    }
    if (!cull) return true;
    const double depth = nearest - radius > f->near ? nearest - radius : f->near;
    const unsigned slice = eng_slice((float)(depth / cull->set->max_scale));
    return cull->radius * cull->focal / eng_slice_start(slice) >= 0.5f;
}

static void eng_cull_range(eng_cell_cull *cull, uint32_t *lo, uint32_t *hi)
{
    const eng_set *set = cull->set;
    eng_interval box[3];
    if (set->bounds) {
        set->bounds(lo, hi, box);
    } else {
        const eng_vec p = set->root.position;
        box[0] = (eng_interval){p.x, p.x};
        box[1] = (eng_interval){p.y, p.y};
        box[2] = (eng_interval){p.z, p.z};
    }
    double bound = cull->set->max_scale * cull->set->radius;
    if (ENG_EFFECTS & 1) {
    if (cull->visit)
        bound = (double)cull->set->max_scale * cull->radius + cull->light_range;
    }
    if (!eng_box_visible(cull->frustum, box, bound, cull))
        return;

    unsigned split = 0;
    uint32_t width = 0;
    for (unsigned axis = 0; axis < set->dimensions; ++axis) {
        if (hi[axis] - lo[axis] > width) {
            split = axis;
            width = hi[axis] - lo[axis];
        }
    }
    if (!width) {
        uint32_t row = 0;
        if (ENG_EFFECTS & 1) {
        if (cull->visit)
            for (unsigned axis = 0; axis < set->dimensions; ++axis)
                row = row * (set->domain[axis].hi - set->domain[axis].lo + 1)
                    + (lo[axis] - set->domain[axis].lo);
        }
        eng_pose pose;
        if (set->pose)
            set->pose(lo, &pose);
        else
            pose = set->root;
        eng_retain_cell(cull, pose, row);
        return;
    }
    const uint32_t first = lo[split], last = hi[split], mid = first + width / 2;
    hi[split] = mid;
    eng_cull_range(cull, lo, hi);
    hi[split] = last;
    lo[split] = mid + 1;
    eng_cull_range(cull, lo, hi);
    lo[split] = first;
}

static eng_bounds eng_anchor_bounds(const eng_set *set, eng_pose pose)
{
    const eng_vec p = pose.position, s = pose.scale;
    return (eng_bounds){p.x, p.y, p.z, set->radius * fmaxf(fabsf(s.x), fmaxf(fabsf(s.y), fabsf(s.z)))};
}

static void eng_refit_node(eng_volume *tree, uint8_t *dirty, size_t base, size_t i, const eng_set *set)
{
    if (!dirty[i]) return;
    dirty[i] = 0;
    eng_volume *v = &tree[i];
    if (i >= base) {
        const size_t first = (i - base) * 8;
        const size_t count = set ? set->count : eng_instance_count;
        *v = (eng_volume){0};
        for (size_t row = first; row < first + 8 && row < count; ++row) {
            eng_bounds b;
            if ((ENG_HIERARCHY) && (set)) {
                b = eng_anchor_bounds(set, eng_drawn_pose(set->anchors[row]));
                eng_glide_span span;
                if (eng_read_span(set->anchors[row], &span)) b = eng_cover_bounds(eng_anchor_bounds(set, span.from), b);
            } else
                b = eng_instance_bounds[row];
            const float p[] = {b.x, b.y, b.z};
            for (unsigned j = 0; j < 3; ++j) {
                if (row == first || p[j] < v->box[j].lo) v->box[j].lo = p[j];
                if (row == first || p[j] > v->box[j].hi) v->box[j].hi = p[j];
            }
            v->radius = fmaxf(v->radius, b.radius);
        }
        return;
    }
    eng_refit_node(tree, dirty, base, 2*i, set);
    eng_refit_node(tree, dirty, base, 2*i+1, set);
    const eng_volume *a = &tree[2*i], *b = a+1;
    for (unsigned j = 0; j < 3; ++j) {
        v->box[j].lo = fminf(a->box[j].lo, b->box[j].lo);
        v->box[j].hi = fmaxf(a->box[j].hi, b->box[j].hi);
    }
    v->radius = fmaxf(a->radius, b->radius);
}

static void eng_prepare_tree(void)
{
    if (eng_instance_count < 128) return;
    if (!eng_base) {
        eng_base = 1;
        while (eng_base * 8 < eng_instance_count) eng_base *= 2;
        eng_tree = eng_reserve(eng_tree, &eng_tree_capacity, 2*eng_base, sizeof(*eng_tree));
        eng_refit = eng_reserve(eng_refit, &eng_refit_capacity, 2*eng_base, 1);
        memset(eng_refit, 1, 2*eng_base);
    }
    eng_refit_node(eng_tree, eng_refit, eng_base, 1, NULL);
}

// At each block boundary visit the largest untested aligned subtree.
// Rejecting it skips all its descendants. No stack or explicit links.
static size_t eng_next_block(const eng_frustum *f, const eng_volume *tree,
                             size_t base, size_t row, size_t count)
{
    size_t block = row / 8;
    while (block * 8 < count) {
        size_t width = block ? block & -block : base;
        size_t i = (base + block) / width;
        while (eng_box_visible(f, tree[i].box, tree[i].radius, NULL)) {
            if (width == 1) return block * 8;
            width /= 2;
            i *= 2;
        }
        block += width;
    }
    return count;
}

static int eng_compare_row(const void *a, const void *b)
{
    const uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b;
    return (x > y) - (x < y);
}

// Preserve source order for depth ties. For a dense result it is cheaper
// to run the exact test in column order than to sort the candidate list.
static uint32_t eng_static_candidates(const eng_set *set, const eng_frustum *f)
{
    uint32_t count = 0;
    eng_candidates = eng_reserve(eng_candidates, &eng_candidate_capacity, set->count, sizeof(*eng_candidates));
    for (uint32_t i = 0; i < set->base;) {
        const eng_static_node *node = &set->tree[i];
        if (!eng_box_visible(f, node->volume.box, node->volume.radius, NULL)) {
            i = node->skip;
            continue;
        }
        ++i;
        if (!node->count) continue;
        if (count + node->count > set->count / 2) return set->count;
        memcpy(eng_candidates + count, set->ordinals + node->first, node->count * sizeof(uint32_t));
        count += node->count;
    }
    if (count > 1) qsort(eng_candidates, count, sizeof(uint32_t), eng_compare_row);
    return count;
}

// `first` is a multiple of eight, like every block of the tree.
static void eng_cull_anchors(eng_cell_cull *cull, uint32_t first, uint32_t last)
{
    const eng_set *set = cull->set;
    for (uint32_t row = first; row < last; ++row) {
        if (set->base && !(row & 7)) {
            row = (uint32_t)eng_next_block(cull->frustum, set->dynamic, set->base, row, set->count);
            if (row >= last) break;
        }
        const eng_pose pose = eng_hide(set->anchors[row], eng_shown_pose(set->anchors[row]));
        if (pose.scale.x && pose.scale.y && pose.scale.z)
            eng_retain_cell(cull, pose, row);
    }
}

// Moving cells of one selection, split so that workers share large sets too.
enum { ENG_ANCHOR_BLOCK = 512 };
typedef struct { uint32_t set, first, last; } eng_anchor_block;
static eng_anchor_block *eng_anchor_blocks;
static eng_cell_cull *eng_anchor_culls;
static uint32_t *eng_anchor_kept;
static uint8_t *eng_anchor_slices;
static size_t eng_anchor_block_capacity, eng_anchor_cull_capacity, eng_anchor_kept_capacity, eng_anchor_slice_capacity;

static void eng_refit_anchors(uint32_t first, uint32_t last, void *unused)
{
    (void)unused;
    for (uint32_t i = first; i < last; ++i) {
        const eng_anchor_block block = eng_anchor_blocks[i];
        const eng_set *set = &eng_scene.sets[block.set];
        if (!block.first && set->base) eng_refit_node(set->dynamic, set->dirty, set->base, 1, set);
    }
}

static void eng_cull_anchor_blocks(uint32_t first, uint32_t last, void *context)
{
    const eng_cell_cull *base = context;
    for (uint32_t i = first; i < last; ++i) {
        const eng_anchor_block block = eng_anchor_blocks[i];
        const eng_set *set = &eng_scene.sets[block.set];
        const size_t row = set->first_anchor + block.first;
        eng_cell_cull cull = {
            .frustum = base->frustum, .set = set, .focal = base->focal, .radius = set->radius,
            .kept = eng_anchor_kept + row, .slices = eng_anchor_slices + row,
        };
        eng_cull_anchors(&cull, block.first, block.last);
        eng_anchor_culls[i] = cull;
    }
}

static void eng_select_anchors(const eng_frustum *frustum, float focal, uint64_t layers, bool shadow)
{
    uint32_t count = 0;
    bool dirty = false;
    for (uint32_t i = 0; i < eng_scene.set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        if (!set->anchors || !((shadow ? set->caster_layers : set->layers) & layers)) continue;
        dirty |= set->base && set->dirty[1];
        for (uint32_t row = 0; row < set->count; row += ENG_ANCHOR_BLOCK) {
            eng_anchor_blocks = eng_reserve(eng_anchor_blocks, &eng_anchor_block_capacity, count + 1, sizeof(*eng_anchor_blocks));
            const uint32_t left = set->count - row;
            eng_anchor_blocks[count++] = (eng_anchor_block){i, row, row + (left < ENG_ANCHOR_BLOCK ? left : ENG_ANCHOR_BLOCK)};
        }
    }
    if (!count) return;
    eng_anchor_culls = eng_reserve(eng_anchor_culls, &eng_anchor_cull_capacity, count, sizeof(*eng_anchor_culls));
    eng_anchor_kept = eng_reserve(eng_anchor_kept, &eng_anchor_kept_capacity, eng_scene.route_count, sizeof(*eng_anchor_kept));
    eng_anchor_slices = eng_reserve(eng_anchor_slices, &eng_anchor_slice_capacity, eng_scene.route_count, 1);
    eng_cell_cull base = {.frustum = frustum, .focal = focal};
    if (dirty) recs_parallel_range(eng_refit_anchors, 0, count, 4, NULL);
    recs_parallel_range(eng_cull_anchor_blocks, 0, count, 4, &base);
}

static void eng_cull_cells(eng_cell_cull *cull)
{
    const eng_set *set = cull->set;
    if (ENG_HIERARCHY && ENG_ANCHORS) {
    if (set->anchors) {
        if (set->base) eng_refit_node(set->dynamic, set->dirty, set->base, 1, set);
        eng_cull_anchors(cull, 0, set->count);
        return;
    }
    }
    if (set->dimensions) {
        // At most 31 dimensions can have two or more elements in a u32 count.
        uint32_t lo[32], hi[32];
        for (unsigned i = 0; i < set->dimensions; ++i) {
            lo[i] = set->domain[i].lo;
            hi[i] = set->domain[i].hi;
        }
        eng_cull_range(cull, lo, hi);
        return;
    }
    uint32_t count = set->count;
    if (ENG_SCENE_INDEX) {
    if (set->tree && set->base) count = eng_static_candidates(set, cull->frustum);
    }
    for (uint32_t i = 0; i < count; ++i) {
        uint32_t row = i;
        if (ENG_SCENE_INDEX) {
        if (count != set->count) row = eng_candidates[i];
        }
        float values[10];
        memcpy(values, &set->root, sizeof(values));
        for (unsigned axis = 0; axis < 10; ++axis)
            if (set->columns[axis])
                memcpy(&values[axis], set->columns[axis] + (size_t)row * sizeof(float), sizeof(float));
        eng_pose pose;
        memcpy(&pose, values, sizeof(pose));
        eng_retain_cell(cull, pose, row);
    }
}

static void eng_draw_cells(eng_visibility *out, const eng_set *set, uint64_t layers, float focal,
                           const uint32_t *starts, uint64_t occupied, bool shadow)
{
    for (uint32_t i = set->first_group; i < set->last_group; ++i) {
        const eng_group *group = &eng_scene.groups[i];
        if (!(group->layers & layers) || (shadow && !group->casts))
            continue;
        // Shadow maps often occupy just one depth slice. Skip empty
        // slices without paying a projected-size test per draw for each.
        uint64_t remaining_slices = occupied;
        unsigned slice = __builtin_ctzll(remaining_slices);
        while (remaining_slices) {
            const float pixels = group->radius * focal / eng_slice_start(slice);
            if (pixels < 0.5f)
                break;
            const unsigned level = eng_level(group->mesh, pixels), first = slice;
            do {
                remaining_slices &= remaining_slices - 1;
                slice = remaining_slices ? __builtin_ctzll(remaining_slices) : ENG_DEPTHS;
            } while (remaining_slices && group->radius * focal / eng_slice_start(slice) >= 0.5f
                   && eng_level(group->mesh, group->radius * focal / eng_slice_start(slice)) == level);
            for (uint32_t row = starts[first]; row < starts[slice];) {
                const uint32_t remaining = starts[slice] - row;
                const uint32_t limit = UINT32_MAX / group->count;
                const uint32_t count = remaining < limit ? remaining : limit;
                eng_push_draw(out, (eng_draw){group->first, group->count, row, count,
                                             group->mesh, (uint8_t)level,
                                             ENG_ANCHORS && set->anchors ? ENG_ANCHOR_ROWS : ENG_CELL_ROWS,
                                             group->layers & layers
#if ENG_BLOOM_LAYOUT
                                             , group->bloom
#endif
                                             });
                row += count;
            }
        }
    }
}

// Scatter into reusable CPU memory. Motion often leaves the entire draw order unchanged.
static uint32_t *eng_row_scratch;
static size_t eng_row_capacity;

static uint32_t *eng_visible_rows(uint32_t used, uint32_t added)
{
    if (added > UINT32_MAX / sizeof(uint32_t) - used)
        eng_error("visible rows exceed GPU buffer capacity");
    eng_row_scratch = eng_reserve(eng_row_scratch, &eng_row_capacity, used + added, sizeof(uint32_t));
    return eng_row_scratch;
}

// The GROUPS selections keep only the cells that never move, for views whose
// other rows are selected on the GPU.
typedef enum { ENG_CAMERA, ENG_GROUPS, ENG_SHADOW_ALL, ENG_STATIONARY, ENG_MOBILE, ENG_SHADOW_GROUPS } eng_selection;

// Each block tests its own rows and keeps their order. The caller then
// merges short survivor lists instead of testing every instance itself.
enum { ENG_CULL_BLOCK = 1024 };
typedef struct {
    const eng_frustum *frustum;
    uint16_t *keys;
    const uint32_t *subset;
    uint64_t layers;
    size_t count;
    float focal;
    unsigned bins;
    bool shadow, mobile, reuse, stationary, skip;
} eng_instance_cull;

static void eng_cull_blocks(uint32_t first, uint32_t last, void *context)
{
    const eng_instance_cull cull = *(const eng_instance_cull *)context;
    for (size_t block = first; block < last; ++block) {
        const size_t start = block * ENG_CULL_BLOCK;
        const size_t end = start + ENG_CULL_BLOCK < cull.count ? start + ENG_CULL_BLOCK : cull.count;
        uint32_t *kept = eng_survivors + start, n = 0;
        for (size_t j = start; j < end; ++j) {
            if (ENG_SCENE_INDEX) {
            if (cull.skip && !(j & 7)) {
                j = eng_next_block(cull.frustum, eng_tree, eng_base, j, cull.count);
                if (j >= end) break;
            }
            }
            const size_t i = cull.subset ? cull.subset[j] : j;
            if (cull.mobile) {
            if (cull.reuse && !eng_mobile[i]) {
                eng_marks[i] = cull.keys[i];
                if (eng_marks[i] != ENG_HIDDEN) kept[n++] = (uint32_t)i;
                continue;
            }
            if (cull.stationary && eng_mobile[i]) continue;
            }
            const eng_bounds bounds = eng_instance_bounds[i];
            const uint16_t batch = eng_instance_batches[i];
            const float depth = eng_visible_depth(cull.frustum, bounds.x, bounds.y, bounds.z, bounds.radius);
            const float pixels = bounds.radius * cull.focal / depth;
            if (depth < 0 || pixels < 0.5f || !(eng_batches[batch].layers & cull.layers)
                || (cull.shadow && !eng_batches[batch].casts))
                continue;
            const unsigned bin = cull.bins == 1 ? 0 : (unsigned)fminf(31, 32 * (depth / (depth + 32)));
            eng_marks[i] = (uint16_t)((batch * ENG_LODS + eng_level(eng_batches[batch].mesh, pixels)) * cull.bins + bin);
            if (cull.keys && !cull.reuse) cull.keys[i] = eng_marks[i];
            kept[n++] = (uint32_t)i;
        }
        eng_block_survivors[block] = n;
    }
}

static void eng_cull_geometry(const eng_frustum *frustum, float focal,
                              uint64_t layers, eng_visibility *out, eng_selection selection)
{
    const bool shadow = selection >= ENG_SHADOW_ALL;
    const uint32_t *subset = NULL;
    const bool groups = selection == ENG_GROUPS || selection == ENG_SHADOW_GROUPS;
    size_t count = groups ? 0 : eng_instance_count;
    if ((ENG_EFFECTS & 2) && ENG_HIERARCHY) {
    if (selection == ENG_MOBILE) {
        subset = eng_mobile_rows;
        count = eng_mobile_count;
    }
    }
    uint32_t used = 0, *rows = NULL;
    out->draw_count = 0;
#if ENG_BLOOM_LAYOUT
    out->has_bloom = false;
#endif
    eng_marks = eng_reserve(eng_marks, &eng_mark_capacity, eng_instance_count, sizeof(*eng_marks));

    eng_retained_count = 0;
    const eng_cell_cull *moving = NULL;
    if (ENG_HIERARCHY && ENG_ANCHORS) {
    if (!groups && selection != ENG_STATIONARY) {
        eng_select_anchors(frustum, focal, layers, shadow);
        moving = eng_anchor_culls;
    }
    }
    for (size_t i = 0; i < eng_scene.set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        // Reject entire templates before reading any per-draw descriptors.
        // Only anchors can move after the stationary shadow image is built.
        if (((groups || selection == ENG_STATIONARY) && set->anchors) ||
            (selection == ENG_MOBILE && !set->anchors) ||
            !((shadow ? set->caster_layers : set->layers) & layers)) continue;
        eng_cell_cull cull = {.frustum = frustum, .set = set, .focal = focal, .radius = set->radius};
        const size_t first = eng_retained_count;
        const uint32_t parts = ENG_ANCHORS && set->anchors ? (set->count + ENG_ANCHOR_BLOCK - 1) / ENG_ANCHOR_BLOCK : 0;
        if (parts) {
            for (uint32_t part = 0; part < parts; ++part) {
                cull.total += moving[part].total;
                cull.occupied |= moving[part].occupied;
                for (uint64_t bits = moving[part].occupied; bits; bits &= bits - 1) {
                    const unsigned slice = __builtin_ctzll(bits);
                    cull.counts[slice] += moving[part].counts[slice];
                }
            }
        } else
            eng_cull_cells(&cull);
        const uint32_t total = parts ? cull.total : (uint32_t)(eng_retained_count - first);
        if (total) {
            uint32_t starts[ENG_DEPTHS + 1], cursor[ENG_DEPTHS];
            rows = eng_visible_rows(used, total);
            for (uint64_t bits = cull.occupied; bits; bits &= bits - 1) {
                const unsigned slice = __builtin_ctzll(bits);
                starts[slice] = cursor[slice] = used;
                used += cull.counts[slice];
            }
            starts[ENG_DEPTHS] = used;
            for (uint32_t part = 0; part < parts; ++part)
                for (uint32_t k = 0; k < moving[part].total; ++k)
                    rows[cursor[moving[part].slices[k]]++] = moving[part].kept[k];
            for (size_t row = first; row < eng_retained_count; ++row)
                rows[cursor[eng_retained_cells[row].slice]++] = (uint32_t)row;
            eng_draw_cells(out, set, layers, focal, starts, cull.occupied, shadow);
        }
        moving += parts;
    }

    if (eng_retained_count) {
        if (eng_interactive && !shadow) {
            out->pick_cells = eng_reserve(out->pick_cells,&out->pick_capacity,eng_retained_count,sizeof(eng_pose));
            for (size_t i = 0; i < eng_retained_count; i++)
                out->pick_cells[i] = eng_retained_cells[i].pose;
        }
        eng_item *items = gpu_rewrite(&out->cells, eng_retained_count * sizeof(*items));
        for (size_t i = 0; i < eng_retained_count; ++i)
            items[i] = eng_pose_item(eng_retained_cells[i].pose);
    }

    if (count) {
        // Bucket front to back inside each draw, retaining one draw per
        // batch and LOD. Leave space for the hidden sentinel in a 16-bit key.
        const size_t batches = eng_batch_count * ENG_LODS;
        const unsigned bins = !shadow && count >= 4096 && batches <= UINT16_MAX / 32 ? 32 : 1;
        const size_t keys = batches * bins;
        static uint32_t *counts;
        static size_t count_capacity;
        counts = eng_reserve(counts, &count_capacity, keys, sizeof(*counts));
        memset(counts, 0, keys * sizeof(*counts));
        uint32_t total = 0;
        const bool mobile = (ENG_EFFECTS & 2) && ENG_HIERARCHY;
        bool reuse = false, cache = false;
        if (mobile) {
        cache = selection == ENG_CAMERA && eng_mobile_count && eng_mobile_count < count / 2;
        if (cache) {
            reuse = out->partition == eng_stationary_version && out->layers == layers
                && out->focal == focal && !memcmp(&out->frustum, frustum, sizeof(*frustum));
            if (!reuse) {
                out->keys = eng_reserve(out->keys, &out->key_capacity, count, sizeof(*out->keys));
                memset(out->keys, 0xff, count * sizeof(*out->keys));
                out->partition = eng_stationary_version;
                out->layers = layers;
                out->frustum = *frustum;
                out->focal = focal;
            }
        }
        }
        if (ENG_SCENE_INDEX) {
        if (!subset && !reuse) eng_prepare_tree();
        }
        const size_t blocks = (count - 1) / ENG_CULL_BLOCK + 1;
        eng_survivors = eng_reserve(eng_survivors, &eng_survivor_capacity, count, sizeof(*eng_survivors));
        eng_block_survivors = eng_reserve(eng_block_survivors, &eng_block_capacity, blocks, sizeof(*eng_block_survivors));
        eng_instance_cull cull = {
            .frustum = frustum, .keys = cache ? out->keys : NULL, .subset = subset,
            .layers = layers, .count = count, .focal = focal, .bins = bins,
            .shadow = shadow, .mobile = mobile, .reuse = reuse,
            .stationary = selection == ENG_STATIONARY,
            .skip = ENG_SCENE_INDEX && !subset && !reuse && eng_base,
        };
        recs_parallel_range(eng_cull_blocks, 0, (uint32_t)blocks, 2, &cull);
        for (size_t block = 0; block < blocks; ++block) {
            const uint32_t *kept = eng_survivors + block * ENG_CULL_BLOCK;
            const uint32_t n = eng_block_survivors[block];
            for (uint32_t j = 0; j < n; ++j) ++counts[eng_marks[kept[j]]];
            total += n;
        }
        if (total) {
            rows = eng_visible_rows(used, total);
            for (size_t key = 0; key < batches; ++key) {
                uint32_t count = 0;
                for (unsigned bin = 0; bin < bins; ++bin) {
                    const size_t index = key * bins + bin;
                    const uint32_t n = counts[index];
                    counts[index] = used + count;
                    count += n;
                }
                if (count) {
                    const eng_batch *batch = &eng_batches[key / ENG_LODS];
                    eng_push_draw(out, (eng_draw){0, 1, used, count, batch->mesh,
                        (uint8_t)(key % ENG_LODS), ENG_MESH_ROWS, batch->layers & layers
#if ENG_BLOOM_LAYOUT
                        , batch->bloom
#endif
                    });
                }
                used += count;
            }
            for (size_t block = 0; block < blocks; ++block) {
                const uint32_t *kept = eng_survivors + block * ENG_CULL_BLOCK;
                const uint32_t n = eng_block_survivors[block];
                for (uint32_t j = 0; j < n; ++j) rows[counts[eng_marks[kept[j]]]++] = kept[j];
            }
        }
    }

    const uint32_t bytes = used * (uint32_t)sizeof(uint32_t);
    if (!used || (used == out->visible_count && !memcmp(rows, out->visible_rows, bytes)))
        return;
    memcpy(gpu_rewrite(&out->visible, bytes), rows, bytes);
    out->visible_count = used;
    uint32_t *previous = out->visible_rows;
    const size_t capacity = out->row_capacity;
    out->visible_rows = rows;
    out->row_capacity = eng_row_capacity;
    eng_row_scratch = previous;
    eng_row_capacity = capacity;
}

static void eng_cull_view(eng_view *view, eng_visibility *out)
{
    const eng_frustum frustum = eng_view_frustum(view);
    eng_cull_geometry(&frustum, view->focal_y * view->height * 0.5f,
                      view->rect.layers, out, ENG_CAMERA);
    view->stale = false;
}

typedef struct { uint32_t first_leaf, leaf_count, first_visible, boxes; uint64_t layers; uint32_t side; float least; } eng_draw_constants;

// Without mirrored instances, one draw culls the back of the triangles. With
// them, a second draw culls the front: the vertex shader keeps the instances of
// one `side` in each. Culling nothing would show both faces of open meshes.
static unsigned eng_first_side(bool cull, bool boxes) { return cull || boxes ? 0 : 1; }
static bool eng_next_side(unsigned *side) { return *side == 1 && ++*side; }

static void eng_set_side(eng_draw_constants *constants, unsigned side)
{
    constants->side = side;
    if (side) vkCmdSetCullMode(gpu.commands, side == 1 ? VK_CULL_MODE_BACK_BIT : VK_CULL_MODE_FRONT_BIT);
    gpu_constants(constants, sizeof(*constants));
}

// A glowing view first draws what does not glow, then what does, so that only
// the second part writes the glow. Depth keeps the result of either order.
typedef enum { ENG_WHOLE, ENG_QUIET, ENG_GLOWING } eng_part;
static bool eng_in_part(const eng_draw *draw, eng_part part)
{
    return part == ENG_WHOLE || draw->bloom == (part == ENG_GLOWING);
}

// `pipeline` is bound. Boxes have their own version of it and always pick the
// faces that point to the eye, so they need no culling.
static void eng_bind_kind(unsigned pipeline, bool offscreen, bool boxes, bool cull)
{
    eng_bind_pipeline(boxes ? ENG_BOXES + pipeline : pipeline, offscreen, cull && !boxes);
}

static void eng_draw_boxes(uint32_t count)
{
    gpu_draw_indexed(ENG_BOX_RUN * ENG_BOX_INDICES, (count + ENG_BOX_RUN - 1) / ENG_BOX_RUN, eng_scene.index_bytes / 2, 0);
}

static void eng_draw_view(const eng_visibility *visibility, unsigned pipeline, eng_part part, bool cull)
{
    const bool quiet = part == ENG_QUIET;
    bool boxes = false, bound = false;
    unsigned source = 0;
    for (size_t i = 0; i < visibility->draw_count; ++i) {
        const eng_draw draw = visibility->draws[i];
        if (!eng_in_part(&draw, part)) continue;
        if (boxes != !draw.mesh) eng_bind_kind(pipeline, quiet, boxes = !draw.mesh, cull);
        if (!bound || draw.source != source) {
            bound = true;
            source = draw.source;
            gpu_bind(GPU_ROWS, draw.source == ENG_CELL_ROWS ? visibility->cells
                : draw.source == ENG_ANCHOR_ROWS ? eng_anchor_gpu : eng_instances_gpu);
            gpu_bind(GPU_VISIBLE, visibility->visible);
        }
        eng_draw_constants constants = {
            draw.first_leaf, draw.leaf_count, draw.first_visible, boxes ? draw.visible * draw.leaf_count : 1, draw.layers, 0
        };
        const eng_range range = eng_scene.meshes[draw.mesh][draw.level];
        const uint32_t count = boxes ? ENG_BOX_INDICES : range.count;
        const uint32_t instances = draw.visible * draw.leaf_count;
        unsigned side = eng_first_side(cull, boxes);
        do {
            eng_set_side(&constants, side);
            if (boxes) eng_draw_boxes(instances);
            else gpu_draw_indexed(count, instances, range.first, range.vertex);
        } while (eng_next_side(&side));
        #ifdef ENG_STATS
        eng_stats.triangles += (uint64_t)instances * (count / 3);
        eng_stats.instances += instances;
        ++eng_stats.draws;
        #endif
    }
    if (boxes) eng_bind_kind(pipeline, quiet, false, cull);
}

static gpu_image *eng_depth(eng_target *window, uint32_t width, uint32_t height)
{
    if (!window->depth || window->depth->width != width || window->depth->height != height) {
        gpu_retire_image(&window->depth);
        window->depth = gpu_new_image(gpu.depth_format, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, width, height);
    }
    return window->depth;
}

static void eng_bind_geometry(void)
{
    vkCmdBindVertexBuffers(gpu.commands, 0, 1, &eng_vertices_gpu.buffer, &eng_vertices_gpu.offset);
    vkCmdBindIndexBuffer(gpu.commands, eng_indices_gpu.buffer, eng_indices_gpu.offset, VK_INDEX_TYPE_UINT16);
    // A cleared background reads no row but shares the geometry shader.
    gpu_bind(GPU_LEAVES, eng_leaves_gpu);
    gpu_bind(GPU_ROWS, eng_leaves_gpu);
    gpu_bind(GPU_VISIBLE, eng_leaves_gpu);
    gpu_bind(GPU_DRAWS, eng_leaves_gpu);
    if (eng_scene.surface_count) {
        gpu_bind(GPU_MATERIALS, eng_materials_gpu);
        gpu_bind(GPU_UVS, eng_leaves_gpu);
    }
    gpu_constants(&(eng_draw_constants){0}, sizeof(eng_draw_constants));
}

static void eng_release_visibility(eng_visibility *visibility)
{
    gpu_retire(&visibility->visible);
    gpu_retire(&visibility->cells);
    gpu_retire(&visibility->avatars.visible);
    free(visibility->avatars.draws);
    if ((ENG_EFFECTS & 2) && ENG_HIERARCHY) {
    free(visibility->keys);
    }
    free(visibility->pick_cells);
    free(visibility->visible_rows);
    free(visibility->draws);
}

typedef struct { eng_vec center; float pad; eng_vec right; float pad2; eng_vec down; float pad3; } eng_screen_rect;

static float eng_dot3(eng_vec a, eng_vec b)
{
    return a.x*b.x + a.y*b.y + a.z*b.z;
}

static eng_vec eng_mul3(eng_vec v, float s)
{
    return (eng_vec){v.x*s,v.y*s,v.z*s};
}

static eng_vec eng_sub3(eng_vec a, eng_vec b)
{
    return (eng_vec){a.x-b.x,a.y-b.y,a.z-b.z};
}

// Local axes seen from outside. Both the shader and pointer use this basis.
static bool eng_panel_rect(const eng_panel *panel, const eng_view *v, const eng_frustum *frustum,
                           float width, float height, eng_screen_rect *out)
{
    if (!(panel->layers & v->rect.layers)) return false;
    eng_pose p = panel->pose;
    float m[16];
    eng_rotation_matrix(p.rotation,m);
    eng_vec axes[3] = {{m[0],m[1],m[2]}, {m[4],m[5],m[6]}, {m[8],m[9],m[10]}};
    float size[] = {p.scale.x,p.scale.y,p.scale.z};
    if (!size[0] || !size[1] || !size[2]) return false;
    unsigned axis = (panel->face/2+2)%3;
    float sign = panel->face%2 ? -1 : 1;
    eng_vec normal = eng_mul3(axes[axis], sign*size[axis]);
    eng_vec center = eng_sub3(p.position,eng_mul3(normal,-0.5f));
    if (eng_dot3(normal,eng_sub3(v->transform.position,center)) <= 0) return false;
    unsigned u = axis == 0 ? 2 : 0, t = axis == 1 ? 2 : 1;
    float fit = fminf(fabsf(size[u])/width,fabsf(size[t])/height);
    float right = (axis == 0 ? -sign : axis == 1 ? 1 : sign)*copysignf(width*fit,size[u]);
    float down = (axis == 1 ? sign : -1)*copysignf(height*fit,size[t]);
    *out = (eng_screen_rect){.center=center,.right=eng_mul3(axes[u],right),.down=eng_mul3(axes[t],down)};
    return eng_visible_depth(frustum,center.x,center.y,center.z,0.5f*hypotf(right,down)) >= 0;
}

static void eng_draw_panels(const eng_view *view, bool glow)
{
    if (!eng_panel_count) return;
    const eng_frustum frustum = eng_view_frustum(view);
    bool bound = false;
    for (size_t i = 0; i < eng_panel_count; i++) {
        const eng_panel *p = eng_panels+i;
        eng_target *w = eng_find_target(p->camera);
        eng_screen_rect rect;
        if (!w || !w->canvas || w->rendering || !eng_panel_rect(p,view,&frustum,w->width,w->height,&rect)) continue;
        if (!bound) {
            eng_bind_pipeline(glow ? ENG_PANEL_GLOW : ENG_PANEL,false,false);
            gpu_uniform(GPU_VIEW,&view->uniforms,sizeof(view->uniforms));
            bound = true;
        }
        gpu_uniform(GPU_BATCH,&rect,sizeof(rect));
        gpu_bind_image(GPU_TEXTURE,w->canvas);
        gpu_draw(6,1);
    }
}

/* Engine lighting and bloom implementation. */

typedef struct { uint32_t x,y,w,h; } eng_rect;
static eng_rect eng_fit(eng_target *canvas, uint32_t x, uint32_t y, uint32_t w, uint32_t h)
{
    float scale = fminf((float)w/canvas->width,(float)h/canvas->height);
    uint32_t width = lroundf(canvas->width*scale), height = lroundf(canvas->height*scale);
    return (eng_rect){x+(w-width)/2,y+(h-height)/2,width,height};
}

/* UI overlay */
static void eng_hud(eng_view *view, gpu_image *surface, uint32_t x, uint32_t y, uint32_t w, uint32_t h)
{
#if ENG_UI
    if (view->camera == view->window) return;
    eng_target *canvas = eng_find_target(view->camera);
    if (!canvas) return;
    ui_draw(canvas,surface,(eng_rect){x,y,w,h});
#endif
}
static void eng_render_target(eng_target *window, gpu_image *surface);

static void eng_render_canvas(eng_target *w)
{
    if (w->rendering || w->rendered) return;
    w->rendered = true;
    if (w->canvas && !w->invalidated) {
        if (!w->has_scene || !w->scene_dirty || eng_particle_clock-w->last_render < w->refresh) return;
    }
    if (!w->canvas) {
        VkPhysicalDeviceProperties properties;
        vkGetPhysicalDeviceProperties(gpu.physical,&properties);
        if (w->pixel_width > properties.limits.maxImageDimension2D ||
            w->pixel_height > properties.limits.maxImageDimension2D)
            eng_error("CameraCanvas exceeds device image limit");
        w->canvas = gpu_new_image(gpu.surface_format,VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT,
                                  w->pixel_width,w->pixel_height);
    }
    w->rendering = true;
    eng_render_target(w,w->canvas);
    gpu_transition(w->canvas,GPU_SAMPLED,false);
    w->rendering = w->invalidated = w->scene_dirty = false;
    w->last_render = eng_particle_clock;
}

// The pixels of the captured frame, valid once the GPU is idle.
static gpu_slice eng_pixels;
static bool eng_capturing;
static uint32_t eng_pixels_width, eng_pixels_height;
static void eng_read_back(gpu_image *surface)
{
    if (!eng_capturing)
        return;
    eng_pixels_width = surface->width;
    eng_pixels_height = surface->height;
    gpu_retire(&eng_pixels);
    eng_pixels = gpu_new_slice((size_t)surface->width * surface->height * 4, GPU_MAPPED);
    gpu_transition(surface, GPU_COPY_SOURCE, false);
    gpu_flush_barriers();
    vkCmdCopyImageToBuffer(gpu.commands, surface->handle, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, eng_pixels.buffer, 1,
        &(VkBufferImageCopy){.bufferOffset = eng_pixels.offset,
            .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
            .imageExtent = {surface->width, surface->height, 1}});
    gpu_hazard(VK_PIPELINE_STAGE_2_COPY_BIT, VK_ACCESS_2_TRANSFER_WRITE_BIT,
               VK_PIPELINE_STAGE_2_HOST_BIT, VK_ACCESS_2_HOST_READ_BIT);
}

static void eng_render_window(eng_target *window)
{
    if (window->minimized || !window->pixel_width || !window->pixel_height)
        return;
    // A single window can pace submission without dropping a prepared frame.
    // Other windows must never wait for an occluded sibling.
    gpu_image *surface = gpu_acquire(&window->swapchain, window->pixel_width, window->pixel_height,
                                     eng_screen_count == 1);
    GPU_MARK(acquire);
    if (!surface)
        return;
    eng_render_target(window,surface);
    if (window == eng_screens)
        eng_read_back(surface);
}

static void eng_render_target(eng_target *window, gpu_image *surface)
{
    const uint32_t width = surface->width, height = surface->height;
    const bool encode = gpu_surface_encodes();
    // At least one and a half pixels per logical one.
    eng_dense = window->width && width * 2 >= window->width * 3;
    const eng_color clear = window->clear;
    const float red = eng_linear(clear.r), green = eng_linear(clear.g), blue = eng_linear(clear.b);
    gpu_target target = {.image = surface, .load = GPU_CLEAR, .clear = {red, green, blue, 1}};
    if (encode)
        memcpy(target.clear, (float[]){clear.r / 255.0f, clear.g / 255.0f, clear.b / 255.0f}, 3 * sizeof(float));
    // The first nonempty view clears the entire attachment, including uncovered pixels.

    size_t first = 0, end = eng_view_count;
    while (first < end) {
        const size_t middle = first + (end - first) / 2;
        if (eng_views[middle].window < window->id)
            first = middle + 1;
        else
            end = middle;
    }
    bool past_view = false, mirrored = eng_mirrored;
    if (ENG_ANCHORS) {
    mirrored |= eng_mirrored_anchors != 0;
    }
    for (size_t i = 0; i < eng_scene.set_count; ++i)
        mirrored |= eng_scene.sets[i].mirrored;
    for (size_t i = first; i < eng_view_count && eng_views[i].window == window->id; ++i) {
        eng_view *view = &eng_views[i];
        const eng_viewport rect = view->rect;
        uint32_t x = (uint32_t)((double)rect.x * width);
        uint32_t y = (uint32_t)((double)rect.y * height);
        uint32_t w = (uint32_t)((double)(rect.x + rect.width) * width) - x;
        uint32_t h = (uint32_t)((double)(rect.y + rect.height) * height) - y;
        eng_target *canvas = eng_find_target(view->camera);
        if (canvas && canvas != window) {
            eng_rect fit = eng_fit(canvas,x,y,w,h);
            x = fit.x;
            y = fit.y;
            w = fit.w;
            h = fit.h;
        }
        view->left = x;
        view->top = y;
        if (!w || !h) {
            view->width = view->height = 0;
            continue;
        }
        eng_view_matrix(view, w, h, true);
        const eng_frustum panel_frustum = eng_panel_count ? eng_view_frustum(view) : (eng_frustum){0};
        for (size_t j = 0; j < eng_panel_count; j++) {
            const eng_panel *panel = eng_panels+j;
            eng_target *canvas = eng_find_target(panel->camera);
            eng_screen_rect rect;
            if (canvas && eng_panel_rect(panel,view,&panel_frustum,canvas->width,canvas->height,&rect)) eng_render_canvas(canvas);
        }
        eng_visibility *visibility = &eng_visibilities[i];
        eng_effect_view *effects = ENG_EFFECTS ? eng_view_effects(visibility, view) : NULL;
        if (!(ENG_PERSISTENT && eng_cached_view(view, visibility, effects, mirrored))
            && view->stale)
            eng_cull_view(view, visibility);
        GPU_MARK(cull);
        if (eng_scene.model_count) {
            const eng_frustum frustum = eng_view_frustum(view);
            eng_cull_avatars(&visibility->avatars, &frustum, view->focal_y * view->height * 0.5f, view->rect.layers, false);
        }
        unsigned features = 0;
        if (ENG_EFFECTS) {
        features = eng_prepare_effects(view, visibility, effects, mirrored);
#if ENG_BLOOM_LAYOUT
        if (features & ENG_BLOOM) {
            eng_render_bloom_view(&target, view, visibility, effects, features,
                                  x, y, w, h, (float[]){red, green, blue}, mirrored, encode);
            target.load = GPU_LOAD;
            eng_hud(view,surface,x,y,w,h);
            past_view = true;
            continue;
        }
#endif
        }
        gpu_target depth = {.image = eng_depth(window, width, height), .load = GPU_CLEAR, .transient = true};
        if (ENG_EFFECTS & 1) {
        if (effects->local.beam_count) depth.transient = false;
        }
        if (ENG_EFFECTS & 56) {
        if (eng_has_surfaces()) depth.transient = false;
        }
        if (view->fog || view->contact) depth.transient = false;
        gpu_begin_pass(&target, 1, &depth);
        target.load = GPU_LOAD;
        eng_bind_pipeline(features, false, !mirrored);
        eng_bind_geometry();
        gpu_viewport(x, y, w, h);
        gpu_scissor(x, y, w, h);
        if (ENG_EFFECTS || eng_scene.model_count || eng_scene.surface_count) {
        eng_bind_effects(view, effects, features, x, y, encode);
        } else {
        gpu_uniform(GPU_OUTPUT, (float[4]){encode, 0, 0, 0}, 16);
        }
        if (past_view) {
            const eng_uniforms background = {.eye_or_clear = {red, green, blue, 1}};
            gpu_uniform(GPU_VIEW, &background, sizeof(background));
            gpu_draw(3, 1);
        }
        gpu_uniform(GPU_VIEW, &view->uniforms, sizeof(view->uniforms));
        eng_draw_view(visibility, features, ENG_WHOLE, !mirrored);
        if (eng_scene.dynamic) {
            const eng_frustum frustum = eng_view_frustum(view);
            eng_draw_dynamics(&frustum, view->focal_y * view->height * 0.5f, features, view->rect.layers, false);
        }
        eng_draw_avatars(&visibility->avatars, ENG_AVATARS + features, view->rect.layers);
        eng_draw_panels(view,false);
        eng_draw_sheer(features);
        gpu_end_pass();
        GPU_MARK(opaque);
        if (ENG_EFFECTS) {
        eng_contact_view(&target, depth.image, view, effects, x, y, encode, false);
        eng_fog_view(&target, 1, depth.image, view, x, y, encode, false);
        }
        if (ENG_EFFECTS & 56) {
        eng_surfaces(target, depth.image, view, effects, features, x, y, encode, false);
        }
        if (ENG_EFFECTS & 1) {
        eng_beams(target, depth.image, view, &effects->local, x, y, encode, false);
        }
        GPU_MARK(surfaces);
        eng_hud(view,surface,x,y,w,h);
        past_view = true;
    }
    if (!past_view) {
        gpu_begin_pass(&target, 1, NULL);
        gpu_end_pass();
    }
#if ENG_UI
    ui_draw(window, surface, (eng_rect){0,0,width,height});
#endif
    GPU_MARK(ui);
}

// Free what a target holds on the device. The rest refills a new one.
static void eng_unload_target(eng_target *target)
{
#if ENG_UI
    ui_unload_layer(target->ui);
#endif
    gpu_retire_image(&target->canvas);
    gpu_retire_image(&target->depth);
    gpu_close_swapchain(&target->swapchain);
}

static void eng_release_target(eng_target *target)
{
    if (gpu.device) eng_unload_target(target);
#if ENG_UI
    ui_release_layer(target->ui);
#endif
}

// Every resource goes with the device. CPU tables stay and refill a new one.
static void eng_release_device(void)
{
    if (!gpu.device)
        return;
    for (size_t i = 0; i < eng_target_count; ++i)
        eng_unload_target(&eng_targets[i]);
    for (size_t i = 0; i < eng_screen_count; ++i)
        eng_unload_target(&eng_screens[i]);
    gpu_retire(&eng_vertices_gpu);
    gpu_retire(&eng_indices_gpu);
    gpu_retire(&eng_leaves_gpu);
    gpu_retire(&eng_shapes_gpu);
    gpu_retire(&eng_clocks_gpu);
    eng_release_avatars();
    eng_release_dynamics();
    for (uint32_t i = 0; eng_images && i < eng_scene.texture_count; ++i) gpu_retire_image(&eng_images[i]);
    free(eng_images);
    eng_images = NULL;
    gpu_release_mirror(&eng_item_mirror);
    gpu_release_mirror(&eng_material_mirror);
    gpu_release_mirror(&eng_anchor_mirror);
    gpu_release_mirror(&eng_row_glides.mirror);
    gpu_release_mirror(&eng_anchor_glides.mirror);
    for (size_t i = 0; i < eng_visibility_count; ++i) {
        if (ENG_EFFECTS) {
        eng_release_effects(eng_visibilities[i].effects);
        }
        eng_release_visibility(&eng_visibilities[i]);
    }
    eng_visibility_count = 0;
    eng_release_gpu_scene();
    vkDeviceWaitIdle(gpu.device);
    eng_destroy_pipelines();
    gpu_close();
}

// A lost device takes the whole frame with it. Before the next packet, rebuild
// graphics state from the CPU tables without replacing any window or entity.
// Allow another recovery only after a successful frame. The renderer is idle.
static bool eng_retrying;
static void eng_recreate_device(void)
{
    if (eng_retrying)
        eng_error("cannot recover the Vulkan device");
    eng_retrying = true;
    eng_release_device();
    gpu_open();
    gpu.readable = eng_screenshot || getenv("RECS_CONTROL");
    for (size_t i = 0; i < eng_screen_count; ++i)
        eng_claim_screen(&eng_screens[i], eng_find_window(eng_screens[i].id)->native);
    eng_due |= 268u;
    ++eng_stationary_version;
#if ENG_UI
    // The new surface can encode colors differently.
    eng_dirty |= 1024u;
#endif
}

// Write the interpolated poses into the rows of this frame before any pass.
static void eng_dispatch_glides(void)
{
    if (!eng_row_glides.count && !eng_anchor_glides.count) return;
    uint32_t *clock = gpu_rewrite(&eng_clocks_gpu, eng_cadence_count * 2 * sizeof(*clock));
    for (uint32_t i = 0; i < eng_cadence_count; ++i) {
        clock[2*i] = eng_cadences[i].tick;
        memcpy(&clock[2*i + 1], &eng_cadences[i].progress, sizeof(float));
    }
    for (unsigned i = 0; i < 2; ++i) {
        eng_glide_set *set = i ? &eng_anchor_glides : &eng_row_glides;
        if (!set->count) continue;
        eng_sort_glides(set);
        const gpu_slice moves = gpu_sync(&set->mirror, set->moves, set->count, sizeof(*set->moves));
        const uint32_t constants[2] = {set->count, sizeof(eng_item) / 4};
        gpu_dispatch(eng_glide_pipeline, (gpu_slice[]){moves, eng_clocks_gpu, i ? eng_anchor_gpu : eng_instances_gpu}, 3, NULL,
                     constants, sizeof(constants), (set->count + 63) / 64, 1);
    }
    gpu_hazard(VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT, VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT,
               VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT | VK_PIPELINE_STAGE_2_VERTEX_SHADER_BIT
                   | VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT, VK_ACCESS_2_SHADER_STORAGE_READ_BIT);
}

static void eng_render_frame(void)
{
    if (eng_virtual || !gpu.device || gpu.lost)
        return;
    size_t first = 0;
    while (first < eng_screen_count
           && eng_screens[first].minimized)
        ++first;
    if (first == eng_screen_count)
        return;
    #ifdef ENG_STATS
    const uint64_t stats_begin = recs_now(), previous_draws = eng_stats.draws;
    gpu_stats.last = stats_begin;
    #endif
    if (!gpu_begin_frame())
        return;
    if (!eng_vertices_gpu.buffer)
        eng_upload_static();
    if (eng_scene.texture_count) eng_bind_textures();
    if (eng_scene.model_count) eng_begin_avatars();
    if (eng_scene.dynamic) eng_begin_dynamics();
    if (ENG_ANCHORS) {
    if (eng_anchor_items)
        eng_anchor_gpu = gpu_sync(&eng_anchor_mirror, eng_anchor_items, eng_scene.route_count, sizeof(eng_item));
    }
    if (eng_item_count)
        eng_instances_gpu = gpu_sync(&eng_item_mirror, eng_items, eng_item_count, sizeof(eng_item));
    if (eng_scene.surface_count) {
        eng_begin_materials();
        eng_materials_gpu = gpu_sync(&eng_material_mirror, eng_material_words, eng_material_count,
                                     eng_scene.material_stride * sizeof(uint32_t));
    }
    eng_dispatch_glides();
    eng_visibilities = eng_reserve(eng_visibilities, &eng_visibility_capacity, eng_view_count,
                                   sizeof(*eng_visibilities));
    while (eng_visibility_count < eng_view_count)
        eng_visibilities[eng_visibility_count++] = (eng_visibility){0};
    if (ENG_EFFECTS) {
    for (size_t i = eng_view_count; i < eng_visibility_count; ++i) {
        eng_release_effects(eng_visibilities[i].effects);
        eng_visibilities[i].effects = NULL;
    }
    }
    // Animated surfaces and dependent screens invalidate a cached scene even
    // when the camera and opaque geometry did not move.
    const bool animated = eng_has_surfaces() || eng_avatar_count;
    for (size_t i = 0; i < eng_target_count; i++) {
        eng_target *w = eng_targets+i;
        w->rendered = w->displayed = false;
        if (w->has_scene && animated) w->scene_dirty = true;
    }
    // A scene depends on every changed screen except its own. Remembering one
    // source and whether there is another answers that without a search.
    const eng_target *source = NULL;
    bool several = false;
    for (size_t i = 0; i < eng_panel_count; i++) {
        eng_target *w = eng_find_target(eng_panels[i].camera);
        if (!w || w->displayed) continue;
        w->displayed = true;
        if (w->invalidated || (w->has_scene && w->scene_dirty)) {
            several |= source != NULL;
            source = w;
        }
    }
    for (size_t i = 0; i < eng_target_count; i++) {
        eng_target *w = eng_targets+i;
        if (!w->has_scene || w->scene_dirty || !(several || (source && source != w))) continue;
        w->scene_dirty = true;
        if (w->displayed && !w->invalidated) {
            several |= source != NULL;
            source = w;
        }
    }
    for (size_t i = first; i < eng_screen_count && !gpu.lost; ++i)
        eng_render_window(&eng_screens[i]);
    #ifdef ENG_STATS
    const uint64_t stats_now = recs_now();
    if (eng_stats.draws != previous_draws) {
        const uint64_t frame = eng_stats.last ? stats_now - eng_stats.last : 0;
        if (frame && eng_stats.samples < sizeof(eng_stats.intervals) / sizeof(*eng_stats.intervals))
            eng_stats.intervals[eng_stats.samples++] = frame;
        eng_stats.worst = frame > eng_stats.worst ? frame : eng_stats.worst;
        eng_stats.last = stats_now;
        eng_stats.cpu += stats_now - stats_begin;
        if (!eng_stats.frames++)
            eng_stats.start = stats_now;
        if (stats_now - eng_stats.start >= UINT64_C(1000000000)) {
            const double frames = (double)(eng_stats.frames - 1);
            qsort(eng_stats.intervals, eng_stats.samples, sizeof(uint64_t), eng_interval_order);
            printf("fps %.1f p99_ms %.2f worst_ms %.2f render_cpu_us %.0f direct_triangles %.0f direct_instances %.0f draws %.0f\n",
                frames * 1e9 / (double)(stats_now - eng_stats.start),
                (double)eng_stats.intervals[eng_stats.samples * 99 / 100] / 1e6, (double)eng_stats.worst / 1e6,
                (double)eng_stats.cpu / 1e3 / (frames + 1), (double)eng_stats.triangles / (frames + 1),
                (double)eng_stats.instances / (frames + 1), (double)eng_stats.draws / (frames + 1));
            printf("threads_us simulation %.0f blocked %.0f | propagate %.0f replay %.0f render %.0f\n",
                (double)eng_stats.simulation / 1e3 / (frames + 1), (double)eng_stats.blocked / 1e3 / (frames + 1),
                (double)eng_stats.propagate / 1e3 / (frames + 1), (double)eng_stats.replay / 1e3 / (frames + 1),
                (double)eng_stats.cpu / 1e3 / (frames + 1));
            for (unsigned i = 0; i < 2; ++i)
                printf("gpu_%s clusters %.0f instances %.0f triangles %.0f\n", i ? "shadows" : "views",
                    (double)eng_stats.clusters[i] / (frames + 1), (double)eng_stats.selected[i] / (frames + 1),
                    (double)eng_stats.selected_triangles[i] / (frames + 1));
            gpu_print_marks(frames + 1);
            fflush(stdout);
            memset(&eng_stats, 0, sizeof(eng_stats));
            eng_stats.last = stats_now;
        }
    }
    #endif
    const uint64_t frame = gpu.frame;
    if (!gpu.lost && gpu_end_frame() && gpu.frame != frame)
        eng_retrying = false;
    GPU_MARK(submit);
}

// Publish ordinary and grouped caster bounds together, once per frame.
static void eng_render_packet(void)
{
    if (ENG_EFFECTS & 2) {
    if (eng_caster_change_count) ++eng_caster_version;
    }
    if (eng_scene.dynamic) eng_refresh_levels();
    // Only the last frame of a screenshot run is drawn. The others leave the
    // same state as the frames of a minimized window. Measurement builds draw all.
#ifndef ENG_STATS
    if (!eng_offscreen)
#endif
        eng_render_frame();
    if (ENG_EFFECTS & 2) {
    eng_caster_change_count = 0;
    }
}

#include "engine_replay.c"

// A live window can have no image ready yet.
static bool eng_draw_capture(void)
{
    for (unsigned i = 0; i < 100 && !eng_pixels.buffer; ++i) {
        eng_capturing = true;
        eng_render_frame();
        eng_capturing = false;
        gpu_check(vkDeviceWaitIdle(gpu.device), "cannot finish the captured frame");
        if (!eng_pixels.buffer) SDL_Delay(5);
    }
    return eng_pixels.buffer != NULL;
}

// Draw the state after the last tick and write it as a PNG.
ENG_API void eng_capture(void)
{
    // The run ends here. Report a failure of its last frame.
    eng_wait_renderer();
    if (!eng_screenshot)
        return;
    if (!eng_screen_count)
        eng_error("no open Window to capture");
    if (!SDL_SavePNG)
        eng_error("--screenshot needs SDL 3.4 or later");
    if (!eng_draw_capture())
        eng_error("cannot draw the captured Window");
    gpu_check(vkDeviceWaitIdle(gpu.device), "cannot finish the captured frame");
    const bool bgr = gpu.surface_format == VK_FORMAT_B8G8R8A8_SRGB || gpu.surface_format == VK_FORMAT_B8G8R8A8_UNORM;
    SDL_Surface *image = SDL_CreateSurfaceFrom((int)eng_pixels_width, (int)eng_pixels_height,
        bgr ? SDL_PIXELFORMAT_BGRX32 : SDL_PIXELFORMAT_RGBX32, eng_pixels.data, (int)eng_pixels_width * 4);
    if (!image || !SDL_SavePNG(image, eng_screenshot))
        eng_sdl_error("cannot write the screenshot");
    SDL_DestroySurface(image);
    gpu_retire(&eng_pixels);
}

ENG_API void eng_shutdown(void)
{
    eng_join_renderer();
#if ENG_UI
    if (UI_ATK) {
    ui_access_shutdown();
    }
    ui_shutdown();
#endif
    if (ENG_EFFECTS & 56) {
    eng_free_surfaces();
    }
    eng_release_device();
    eng_free_avatars();
    eng_free_dynamics();
    while (eng_target_count) eng_release_target(&eng_targets[--eng_target_count]);
    for (size_t i = 0; i < eng_window_count; ++i)
        eng_destroy_window(&eng_windows[i]);
    free(eng_script);
    if (eng_video)
        SDL_QuitSubSystem(SDL_INIT_VIDEO);
    free(eng_items);
    free(eng_material_words);
    free(eng_material_rows);
    free(eng_material_free);
    free(eng_paints);
    eng_free_glides();
    free(eng_anchor_items);
    for (size_t i = 0; i < eng_canvas_count; i++) eng_destroy_window(&eng_canvases[i]);
    free(eng_canvases);
    free(eng_canvas_slots.slots);
    free(eng_targets);
    free(eng_target_slots.slots);
    free(eng_panels);
    free(eng_windows);
    free(eng_screens);
    if (ENG_HIERARCHY) {
    if (!eng_scene.node_count) {
        free(eng_nodes);
        free(eng_motions);
    }
    free(eng_updates);
    free(eng_refs);
    free(eng_glyph_rows);
    free(eng_late_rows);
    }
    free(eng_row_scratch);
    free(eng_retained_cells);
    free(eng_anchor_blocks);
    free(eng_anchor_culls);
    free(eng_anchor_kept);
    free(eng_anchor_slices);
    free(eng_instance_bounds);
    free(eng_instance_batches);
    free(eng_visibilities);
    if (ENG_SCENE_INDEX) {
    free(eng_tree);
    free(eng_refit);
    free(eng_survivors);
    free(eng_block_survivors);
    free(eng_candidates);
    }
    free(eng_marks);
    free(eng_batches);
    free(eng_batch_slots);
    free(eng_lights);
    if (ENG_EFFECTS & 2) {
    free(eng_casters);
    free(eng_caster_changes);
    if (ENG_HIERARCHY) {
    free(eng_mobile);
    free(eng_mobile_rows);
    }
    }
    if (ENG_EFFECTS & 1) {
    free(eng_local_lights);
    }
    free(eng_views);
    eng_free_packets();
}
