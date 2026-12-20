#if ENG_UI
typedef struct ui_view ui_view;
static void ui_release(ui_view *);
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
struct eng_window {
#if ENG_UI
    ui_view *ui;
    ui_input *routing;
    float ui_scale, ui_input_scale;
#endif
    uint64_t id;
    SDL_Window *native;
    SDL_WindowID native_id;
    SDL_GPUTexture *depth;
    uint32_t depth_width, depth_height;
    eng_color clear;
    bool seen, close_requested;
    uint32_t width, height;
    char *title;
    size_t title_size, title_capacity;
    eng_input input;
    eng_size size;
    uint8_t keys[SDL_SCANCODE_COUNT];
    uint8_t buttons[8];
};

#define ENG_PERSISTENT (ENG_BLOOM_LAYOUT && ENG_COMPACT && ENG_HIERARCHY && (ENG_EFFECTS & 6) == 6)

typedef struct { float x, y, z, radius; } eng_bounds;
typedef struct { uint64_t layers; uint32_t count; uint8_t mesh; bool casts, bloom; } eng_batch;
typedef struct {
    uint32_t first_leaf, leaf_count, first_visible, visible;
    uint8_t mesh, level;
    enum { ENG_MESH_ROWS, ENG_CELL_ROWS, ENG_ANCHOR_ROWS } source;
    uint64_t layers;
#if ENG_BLOOM_LAYOUT
    bool bloom;
#endif
} eng_draw;

typedef struct {
    float matrix[16];
    eng_vec origin;
    float side_x, side_y, limit_x, limit_y, near, far;
    float half_width;
} eng_frustum;

// Visible rows and draws of one view. Reuse them until the view or scene changes.
typedef struct {
    SDL_GPUBuffer *visible, *cells;
    SDL_GPUTransferBuffer *transfer, *cell_transfer;
    uint32_t cell_capacity;
    uint32_t visible_capacity, visible_count;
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
} eng_visibility;

typedef struct {
    uint64_t id, layers;
    int32_t priority;
    eng_vec direction;
    float color[3];
    float ambient;
    float shadow_distance;
    bool shadows;
} eng_light;

typedef struct {
    float matrix[16], light_direction[4], light_color[4], eye_or_clear[4];
} eng_uniforms;

typedef struct {
    uint64_t window, camera;
    eng_pose transform;
    eng_lens lens;
    eng_viewport rect;
    uint32_t width, height;
    bool stale;
    float focal_x, focal_y;
    eng_uniforms uniforms;
    const eng_light *sun;
} eng_view;

typedef struct {
    SDL_GPUTextureFormat format;
    bool mirrored;
    uint8_t features;
    SDL_GPUGraphicsPipeline *handle;
} eng_pipeline;

ENG_API bool eng_keep_alive, eng_any_close;
ENG_API unsigned eng_dirty;
ENG_API eng_window *eng_windows;
ENG_API size_t eng_window_count, eng_light_count, eng_view_count;
static bool eng_virtual, eng_video, eng_had_window;
static size_t eng_window_capacity;
static eng_bounds *eng_instance_bounds;
static uint16_t *eng_instance_batches;
static size_t eng_instance_count, eng_bounds_capacity, eng_batches_capacity;
static eng_visibility *eng_visibilities;
static size_t eng_visibility_count, eng_visibility_capacity;
static void eng_mark_branch(uint8_t *dirty, size_t i)
{
    while (i && !dirty[i]) {
        dirty[i] = 1;
        i /= 2;
    }
}

static eng_volume *eng_tree;
static size_t eng_base, eng_tree_capacity;
static uint8_t *eng_refit;
static size_t eng_refit_capacity;
static uint32_t *eng_candidates;
static size_t eng_candidate_capacity;
static uint32_t *eng_survivors;
static size_t eng_survivor_capacity;
static uint16_t *eng_marks;
static size_t eng_mark_capacity;
static eng_batch *eng_batches;
static size_t eng_batch_count, eng_batch_capacity;
static eng_light *eng_lights;
static size_t eng_light_capacity;
static eng_view *eng_views;
static size_t eng_view_capacity;
static eng_pipeline *eng_pipelines;
static size_t eng_pipeline_count, eng_pipeline_capacity;
static SDL_GPUDevice *eng_device;
static SDL_GPUBuffer *eng_instances_gpu, *eng_vertices_gpu, *eng_indices_gpu, *eng_leaves_gpu;
static SDL_GPUTransferBuffer *eng_upload_buffer;
static eng_item *eng_items;
// Retain a comparison image only for large scenes with repeated uploads.
// Coalesce nearby edits and cap command count for scattered changes.
typedef struct { uint32_t first, end; } eng_edit;
enum { ENG_MAX_EDITS = 512 };
static eng_edit eng_edits[ENG_MAX_EDITS];
static unsigned eng_edit_count;
static SDL_GPUComputePipeline *eng_patch_pipeline;
static SDL_GPUBuffer *eng_patch_gpu;
static uint32_t eng_patch_capacity, eng_patch_count;
static eng_item *eng_previous;
static size_t eng_previous_count, eng_previous_capacity;
static bool eng_partial;
static uint32_t eng_gpu_capacity, eng_upload_capacity;
static unsigned eng_clean_frames;
static bool eng_upload, eng_mirrored;
typedef struct { eng_pose pose; uint64_t layers; uint8_t mesh; } eng_caster;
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
typedef struct { uint32_t instance, caster, pass; } eng_instance_ref;
static eng_instance_ref *eng_refs;
static size_t eng_ref_capacity;
static uint32_t eng_mesh_pass;
// Nodes with an instance whose world pose changed, and a bitmap of the
// instance rows they touch, for coalesced uploads.
static uint32_t *eng_moved;
static size_t eng_moved_count, eng_moved_capacity;
static uint64_t *eng_touched;
static size_t eng_touched_capacity;
static bool eng_restyled, eng_stale_style;
static void *eng_reserve(void *array, size_t *capacity, size_t required, size_t stride);
// Rows marked for the next upload. The bitmap is clear between patches.
static void eng_touch_words(size_t words)
{
    if (words > eng_touched_capacity) {
        const size_t old = eng_touched_capacity;
        eng_touched = eng_reserve(eng_touched, &eng_touched_capacity, words, sizeof(*eng_touched));
        memset(eng_touched + old, 0, (eng_touched_capacity - old) * sizeof(*eng_touched));
    }
}

static void eng_touch(uint32_t row)
{
    eng_touch_words(row / 64 + 1);
    eng_touched[row / 64] |= UINT64_C(1) << (row % 64);
}
static eng_node *eng_nodes;
static eng_motion *eng_motions;
static size_t eng_motion_capacity;
static uint32_t *eng_updates;
static size_t eng_node_capacity, eng_update_capacity, eng_update_count;

#ifdef ENG_STATS
// Measurement builds print one line per second.
static struct {
    uint64_t start, last, worst, cpu, triangles, instances, draws, frames;
    uint64_t intervals[1024];
    size_t samples;
} eng_stats;

static int eng_interval_order(const void *a, const void *b)
{
    const uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}
#endif

static __attribute__((cold, noreturn)) void eng_error(const char *message)
{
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

ENG_API eng_window *eng_find_window(uint64_t id)
{
    for (size_t i = 0; i < eng_window_count; ++i)
        if (eng_windows[i].id == id)
            return &eng_windows[i];
    return NULL;
}

static eng_window *eng_find_native(SDL_WindowID id)
{
    for (size_t i = 0; i < eng_window_count; ++i)
        if (eng_windows[i].native_id == id)
            return &eng_windows[i];
    return NULL;
}

// Startup work can mark changes first. Everything starts dirty, except the
// links of a tree that is complete at compile time.
ENG_API void eng_start(bool finite)
{
    eng_virtual = finite;
#if ENG_UI
    eng_dirty |= 512u;
#endif
    eng_dirty |= (ENG_HIERARCHY && !eng_scene.node_count ? 63u : 15u) | 256u;
    if (ENG_HIERARCHY) {
    if (eng_scene.node_count) {
        eng_nodes = eng_scene.nodes;
        eng_motions = eng_scene.motion;
        eng_node_capacity = eng_scene.node_count;
    }
    }
}

static void eng_open_video(void)
{
    if (eng_video)
        return;
    SDL_SetHintWithPriority(SDL_HINT_QUIT_ON_LAST_WINDOW_CLOSE, "0", SDL_HINT_OVERRIDE);
    if (!SDL_InitSubSystem(SDL_INIT_VIDEO))
        eng_sdl_error("cannot initialize video");
    eng_video = true;
    if (UI_CONTROL) {
    SDL_InitSubSystem(SDL_INIT_GAMEPAD);
    }
    eng_device = SDL_CreateGPUDevice(SDL_GPU_SHADERFORMAT_SPIRV, false, "vulkan");
    if (!eng_device)
        eng_sdl_error("cannot initialize the Vulkan GPU device");
}

ENG_API void eng_begin_sync(void)
{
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

static void eng_claim_window(eng_window *window)
{
    if (!SDL_ClaimWindowForGPUDevice(eng_device, window->native))
        eng_sdl_error("cannot create Window swapchain");
    SDL_GPUSwapchainComposition composition = SDL_GPU_SWAPCHAINCOMPOSITION_SDR;
#if ENG_UI
    if (SDL_WindowSupportsGPUSwapchainComposition(eng_device, window->native, SDL_GPU_SWAPCHAINCOMPOSITION_SDR_LINEAR))
        composition = SDL_GPU_SWAPCHAINCOMPOSITION_SDR_LINEAR;
#endif
    const SDL_GPUPresentMode mode = SDL_WindowSupportsGPUPresentMode(eng_device, window->native,
        SDL_GPU_PRESENTMODE_MAILBOX) ? SDL_GPU_PRESENTMODE_MAILBOX : SDL_GPU_PRESENTMODE_VSYNC;
    if (!SDL_SetGPUSwapchainParameters(eng_device, window->native, composition, mode))
        eng_sdl_error("cannot configure Window swapchain");
}

ENG_API void eng_set_window(uint64_t id, const char *title, size_t length, uint32_t width,
                           uint32_t height, eng_color clear)
{
    if (!width || !height || width > INT_MAX || height > INT_MAX)
        eng_error("Window dimensions must be positive and fit in a signed 32-bit integer");
    eng_window *window = eng_find_window(id);
    if (!window) {
        eng_windows = eng_reserve(eng_windows, &eng_window_capacity, eng_window_count + 1,
                                  sizeof(*eng_windows));
        window = &eng_windows[eng_window_count++];
        *window = (eng_window){.id = id};
    }
    window->seen = true;
    window->clear = clear;
    if (eng_virtual) {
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
    if (!window->native)
        eng_open_video();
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
            SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY);
        if (!window->native)
            eng_sdl_error("cannot create Window");
        eng_claim_window(window);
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
    if (window->depth)
        SDL_ReleaseGPUTexture(eng_device, window->depth);
    if (window->native) {
        SDL_ReleaseWindowFromGPUDevice(eng_device, window->native);
        SDL_DestroyWindow(window->native);
    }
    free(window->title);
}

ENG_API void eng_end_sync(void)
{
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

ENG_API void eng_poll(void)
{
    eng_any_close = false;
    if (!eng_video)
        return;
    for (size_t i = 0; i < eng_window_count; ++i) {
        eng_window *window = &eng_windows[i];
        window->close_requested = false;
        if (ENG_INPUT & 4) {
        window->input.dx = 0;
        window->input.dy = 0;
        }
        if (ENG_INPUT & 1) {
        for (size_t key = 0; key < sizeof(window->keys); ++key)
            window->keys[key] &= 1;
        }
        if (ENG_INPUT & 2) {
        for (size_t button = 0; button < sizeof(window->buttons); ++button)
            window->buttons[button] &= 1;
        }
    }
#if ENG_UI
    if (UI_ATK)
        ui_access_pump();
#endif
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
                eng_update_button(&window->buttons[button], false);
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
            if (window && event.button.button < sizeof(window->buttons))
                eng_update_button(&window->buttons[event.button.button], event.type == SDL_EVENT_MOUSE_BUTTON_DOWN);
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

ENG_API bool eng_close_requested(uint64_t id)
{
    eng_window *window = eng_find_window(id);
    return window && window->close_requested;
}

ENG_API bool eng_button(const eng_window *window, uint16_t code, uint8_t flag, bool mouse)
{
    if (ENG_INPUT & 3) {
    if (ENG_INPUT & 2) {
    if (mouse)
        return code < sizeof(window->buttons) && (window->buttons[code] & flag);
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
    if (window)
        return window->input;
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

static bool eng_finite_vec(eng_vec v)
{
    return isfinite(v.x) && isfinite(v.y) && isfinite(v.z);
}

// Composed unit quaternions drift by a few ulps. Renormalizing them on every
// use cost a division and a square root per mesh and frame, so the tolerance
// stays far below any visible rotation error.
static inline __attribute__((always_inline)) eng_quat eng_unit_quat(eng_quat q)
{
    const float squared = q.x*q.x + q.y*q.y + q.z*q.z + q.w*q.w;
    if (!(fabsf(squared - 1) <= 0x1p-20f)) {
        if (isnormal(squared)) {
            const float scale = 1 / sqrtf(squared);
            q = (eng_quat){q.x * scale, q.y * scale, q.z * scale, q.w * scale};
        } else {
            const double x = q.x, y = q.y, z = q.z, w = q.w;
            const double length = sqrt(x*x + y*y + z*z + w*w);
            if (!(length > 0) || !isfinite(length))
                eng_error("Transform3d rotation must be a finite nonzero quaternion");
            q = (eng_quat){(float)(x / length), (float)(y / length), (float)(z / length), (float)(w / length)};
        }
    }
    return q;
}

static void eng_unit_rotation_matrix(eng_quat q, float *matrix);

static void eng_rotation_matrix(eng_quat rotation, float *matrix)
{
    eng_unit_rotation_matrix(eng_unit_quat(rotation), matrix);
}

static void eng_unit_rotation_matrix(eng_quat q, float *matrix)
{
    const float x = q.x, y = q.y, z = q.z, w = q.w;
    const float values[16] = {
        1 - 2 * (y*y + z*z), 2 * (x*y + z*w), 2 * (x*z - y*w), 0,
        2 * (x*y - z*w), 1 - 2 * (x*x + z*z), 2 * (y*z + x*w), 0,
        2 * (x*z + y*w), 2 * (y*z - x*w), 1 - 2 * (x*x + y*y), 0,
        0, 0, 0, 1
    };
    memcpy(matrix, values, sizeof(values));
}

typedef struct { eng_quat rotation; float matrix[16]; uint32_t parent; } eng_basis;

static inline __attribute__((always_inline)) eng_pose eng_compose_cached(eng_pose parent, eng_pose local, eng_basis *basis, uint32_t index)
{
#if ENG_COMPACT
    // Exact positive-zero quaternion components and unit scales. Retain
    // the zero products to preserve signed zero in the reference sums.
    const eng_pose identity = {{0,0,0}, {0,0,0,1}, {1,1,1}};
    if (!memcmp(&parent.rotation, &identity.rotation, 28)
        && !memcmp(&local.rotation, &identity.rotation, 28) && eng_finite_vec(local.position)) {
        const eng_vec p = parent.position, v = local.position;
        return (eng_pose){{p.x + v.x + 0*v.y + 0*v.z,
                           p.y + 0*v.x + v.y + 0*v.z,
                           p.z + 0*v.x + 0*v.y + v.z}, {0,0,0,1}, {1,1,1}};
    }
#endif
    // Each lane keeps the scalar order of operations, including the
    // initial addition of the parent's position before the next product.
    typedef float xyz __attribute__((ext_vector_type(3)));
    typedef float xyzw __attribute__((ext_vector_type(4)));
    if (basis->parent != index) {
        basis->parent = index;
        basis->rotation = eng_unit_quat(parent.rotation);
        eng_unit_rotation_matrix(basis->rotation, basis->matrix);
    }
    const eng_quat p = basis->rotation, q = local.rotation;
    const float *m = basis->matrix;
    const xyz scale = {parent.scale.x, parent.scale.y, parent.scale.z};
    const xyz v = scale * (xyz){local.position.x,local.position.y,local.position.z};
    const xyz s = scale * (xyz){local.scale.x,local.scale.y,local.scale.z};
    const xyz pos = (xyz){parent.position.x,parent.position.y,parent.position.z}
        + (xyz){m[0],m[1],m[2]} * v.x
        + (xyz){m[4],m[5],m[6]} * v.y
        + (xyz){m[8],m[9],m[10]} * v.z;
    const xyzw r = p.w * (xyzw){q.x,q.y,q.z,q.w}
        + (xyzw){p.x,-p.x,p.x,-p.x} * (xyzw){q.w,q.z,q.y,q.x}
        + (xyzw){p.y,p.y,-p.y,-p.y} * (xyzw){q.z,q.w,q.x,q.y}
        + (xyzw){-p.z,p.z,p.z,-p.z} * (xyzw){q.y,q.x,q.w,q.z};
    return (eng_pose){{pos.x,pos.y,pos.z},{r.x,r.y,r.z,r.w},{s.x,s.y,s.z}};
}

static eng_pose eng_compose(eng_pose parent, eng_pose local)
{
    eng_basis basis = {.parent = 0};
    return eng_compose_cached(parent, local, &basis, 1);
}

ENG_API void eng_reset_tree(void)
{
    if (eng_node_capacity)
        memset(eng_nodes, 0, eng_node_capacity * sizeof(*eng_nodes));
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

ENG_API void eng_parent(uint64_t id, uint64_t parent)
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

ENG_API void eng_local(uint64_t id, eng_pose pose)
{
    const uint32_t slot = (uint32_t)id;
    eng_motion *node = eng_node_at(slot);
#if ENG_COMPACT
    if (!node || node->layout) return;
    unsigned char *local = eng_scene.locals + node->offset;
    if (!memcmp(local, &pose, sizeof pose)) return;
    memcpy(local, &pose, sizeof pose);
#else
    if (!node || !memcmp(&node->local, &pose, sizeof(pose)))
        return;
    node->local = pose;
#endif
    if (node->queued) return;
    node->queued = true;
    eng_updates = eng_reserve(eng_updates, &eng_update_capacity, eng_update_count + 1, sizeof(*eng_updates));
    eng_updates[eng_update_count++] = slot;
}

static void eng_stale_views(void);
static size_t eng_mirrored_anchors;
static SDL_GPUBuffer *eng_anchor_gpu;
static SDL_GPUTransferBuffer *eng_anchor_transfer;
static eng_edit eng_anchor_edits = {UINT32_MAX, 0};

static void eng_record_anchor(const eng_set *set, eng_pose pose)
{
    const eng_vec p = pose.position, s = pose.scale;
    if (!set->caster_layers || !s.x || !s.y || !s.z) return;
    const float radius = set->radius * fmaxf(fabsf(s.x), fmaxf(fabsf(s.y), fabsf(s.z)));
    eng_caster_changes = eng_reserve(eng_caster_changes, &eng_caster_change_capacity,
        eng_caster_change_count + 1, sizeof(*eng_caster_changes));
    eng_caster_changes[eng_caster_change_count++] = (eng_caster_change){
        {p.x, p.y, p.z, radius}, set->caster_layers
    };
}

static bool eng_anchor_reversed(eng_vec s)
{
    return (s.x < 0) ^ (s.y < 0) ^ (s.z < 0);
}

static void eng_validate_anchor(const eng_set *set, eng_pose pose)
{
    (void)eng_unit_quat(pose.rotation);
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale))
        eng_error("Mesh position and scale must be finite");
    const eng_vec p = pose.position, s = pose.scale;
    eng_mirrored_anchors += eng_anchor_reversed(s);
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

ENG_API void eng_bind_anchors(void)
{
    static bool bound;
    if (bound) return;
    for (size_t i = 0; i < eng_scene.set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        if (!set->anchors) continue;
        if (set->dirty) memset(set->dirty, 1, 2 * (size_t)set->base);
        for (uint32_t j = 0; j < set->count; ++j) {
            uint32_t slot = set->anchors[j];
            eng_validate_anchor(set, *eng_world_pose(slot, ENG_ANCHOR));
        }
    }
    eng_anchor_edits = (eng_edit){0, (uint32_t)eng_scene.route_count};
    bound = true;
}

ENG_API void eng_propagate(void)
{
    bool placements = false;
    for (size_t i = 0; i < eng_update_count; ++i) {
        const uint32_t root = eng_updates[i];
        if (!eng_motion_at(root)->queued)
            continue;
        // A queued ancestor will visit the entire branch, even when its
        // transform lives in a later archetype.
        uint32_t ancestor = eng_nodes[root].parent;
        while (ancestor) {
            eng_motion *parent = eng_motion_at(ancestor - 1);
            if (!parent) { ancestor = 0; break; }
            if (parent->queued) break;
            ancestor = eng_nodes[ancestor - 1].parent;
        }
        if (ancestor)
            continue;
        // Each parent is updated at most once in this traversal.
        eng_basis basis;
        basis.parent = 0;
        uint32_t slot = root;
        for (;;) {
            eng_motion *node = eng_motion_at(slot);
            eng_node *pose = &eng_nodes[slot];
            const bool anchor = ENG_ANCHORS && (node->consumers & ENG_ANCHOR);
            eng_pose previous;
            if (anchor) previous = pose->world;
#if ENG_COMPACT
            const eng_pose local = eng_read_local(node);
            pose->world = pose->parent ? eng_compose_cached(eng_nodes[pose->parent - 1].world, local, &basis, pose->parent) : local;
#else
            pose->world = pose->parent ? eng_compose_cached(eng_nodes[pose->parent - 1].world, node->local, &basis, pose->parent) : node->local;
#endif
            node->queued = false;
            if (anchor && memcmp(&previous, &pose->world, sizeof(previous))) {
                eng_mirrored_anchors -= eng_anchor_reversed(previous.scale);
                placements = true;
                const eng_route route = eng_scene.routes[pose->motion - 1];
                const eng_set *set = &eng_scene.sets[route.set];
                eng_validate_anchor(set, pose->world);
                const uint32_t index = set->first_anchor + route.row;
                if (index < eng_anchor_edits.first) eng_anchor_edits.first = index;
                if (index >= eng_anchor_edits.end) eng_anchor_edits.end = index + 1;
                if (ENG_EFFECTS & 2) {
                    eng_record_anchor(set, previous);
                    eng_record_anchor(set, pose->world);
                }
                if (set->dirty) eng_mark_branch(set->dirty, set->base + route.row / 8);
            }
            if (node->consumers & ENG_INSTANCE) {
                if (eng_moved_count == eng_moved_capacity)
                    eng_moved = eng_reserve(eng_moved, &eng_moved_capacity, eng_moved_count + 1, sizeof(*eng_moved));
                eng_moved[eng_moved_count++] = slot;
            }
            // Consumer 1 is the surfaces pass.
            eng_dirty |= (node->consumers & 14u) | (node->consumers & 1u ? 256u : 0u);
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
    eng_update_count = 0;
    if (ENG_ANCHORS) {
    if (placements) eng_stale_views();
    }
}

ENG_API const eng_pose *eng_world_pose(uint64_t id, uint8_t consumer)
{
    eng_motion *node = eng_motion_at((uint32_t)id);
    // Avoid dirtying the motion line once the consumer is registered.
    if (node && !(node->consumers & consumer)) node->consumers |= consumer;
    return &eng_nodes[(uint32_t)id].world;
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
    item->color_ba = eng_half(eng_linear(color.b)) | UINT32_C(0x3c00) << 16;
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

static void *eng_map(SDL_GPUTransferBuffer *buffer)
{
    void *data = SDL_MapGPUTransferBuffer(eng_device, buffer, true);
    if (!data)
        eng_sdl_error("cannot map a GPU upload buffer");
    return data;
}

static SDL_GPUTransferBuffer *eng_new_transfer(uint32_t size)
{
    SDL_GPUTransferBuffer *buffer = SDL_CreateGPUTransferBuffer(eng_device, &(SDL_GPUTransferBufferCreateInfo){
        .usage = SDL_GPU_TRANSFERBUFFERUSAGE_UPLOAD, .size = size
    });
    if (!buffer)
        eng_sdl_error("cannot allocate a GPU upload buffer");
    return buffer;
}

static SDL_GPUBuffer *eng_new_buffer(SDL_GPUBufferUsageFlags usage, uint32_t size)
{
    SDL_GPUBuffer *buffer = SDL_CreateGPUBuffer(eng_device, &(SDL_GPUBufferCreateInfo){
        .usage = usage, .size = size
    });
    if (!buffer)
        eng_sdl_error("cannot allocate a GPU buffer");
    return buffer;
}

#if ENG_BLOOM_LAYOUT
static void eng_item_bloom(eng_item *item, eng_bloom bloom)
{
    item->bloom_rg = eng_half(eng_linear(bloom.color.r)) | (eng_half(eng_linear(bloom.color.g)) << 16);
    item->bloom_bi = eng_half(eng_linear(bloom.color.b)) | (eng_half(bloom.intensity) << 16);
}
#endif

static eng_bounds eng_pose_bounds(eng_pose pose, uint8_t mesh)
{
    const eng_vec p = pose.position, s = pose.scale;
    // Keep hidden animated meshes in their packed slots. Zero projected
    // radius excludes them from both camera and shadow draws.
    if (!s.x || !s.y || !s.z)
        return (eng_bounds){p.x, p.y, p.z, 0};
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
        eng_pose_bounds(caster->pose, caster->mesh), caster->layers
    };
}

static void eng_update_caster(eng_pose pose, uint64_t layers, uint8_t mesh)
{
    const size_t row = eng_next_caster_count++;
    eng_casters = eng_reserve(eng_casters, &eng_caster_capacity, row + 1, sizeof(*eng_casters));
    eng_caster *before = &eng_casters[row];
    if (row < eng_caster_count) {
        if (before->mesh == mesh && before->layers == layers && !memcmp(&before->pose, &pose, sizeof(pose)))
            return;
        eng_record_caster(before);
    }
    *before = (eng_caster){pose, layers, mesh};
    eng_record_caster(before);
}

ENG_API void eng_begin_meshes(void)
{
    eng_edit_count = 0;
    eng_partial = !eng_upload && eng_previous_count && eng_previous_count == eng_instance_count;
    if (eng_device && eng_gpu_capacity && eng_instance_count >= 4096) {
        eng_previous = eng_reserve(eng_previous, &eng_previous_capacity,
            eng_instance_count, sizeof(*eng_previous));
    }
    eng_instance_count = 0;
    eng_batch_count = 0;
    eng_mirrored = false;
    if (ENG_EFFECTS & 2) {
    eng_next_caster_count = 0;
    }
    if (ENG_HIERARCHY) {
    eng_patch_count = 0;
    // A full pass places every instance again, so pending patches are moot.
    if (++eng_mesh_pass == 0) {
        if (eng_ref_capacity)
            memset(eng_refs, 0, eng_ref_capacity * sizeof(*eng_refs));
        eng_mesh_pass = 1;
    }
    eng_moved_count = 0;
    eng_restyled = eng_stale_style = false;
    if (eng_touched_capacity)
        memset(eng_touched, 0, eng_touched_capacity * sizeof(*eng_touched));
    }
    if (eng_upload_buffer)
        eng_items = eng_map(eng_upload_buffer);
}

// Poses go straight to the upload buffer. Only bounds stay on the CPU.
static void eng_grow_items(void)
{
    const uint32_t stride = sizeof(eng_item) + ENG_HIERARCHY * sizeof(uint32_t);
    const uint32_t limit = UINT32_MAX / stride;
    if (eng_upload_capacity == limit)
        eng_error("too many mesh instances");
    const uint32_t capacity = eng_upload_capacity > limit / 2 ? limit
        : eng_upload_capacity ? eng_upload_capacity * 2 : 256;
    SDL_GPUTransferBuffer *buffer = eng_new_transfer(capacity * stride);
    eng_item *items = eng_map(buffer);
    if (eng_upload_buffer) {
        memcpy(items, eng_items, eng_instance_count * sizeof(*items));
        SDL_UnmapGPUTransferBuffer(eng_device, eng_upload_buffer);
        SDL_ReleaseGPUTransferBuffer(eng_device, eng_upload_buffer);
    }
    eng_upload_buffer = buffer;
    eng_upload_capacity = capacity;
    eng_items = items;
}

static uint16_t eng_batch_of(uint8_t mesh, uint64_t layers, bool casts, bool bloom)
{
    for (size_t i = eng_batch_count; i-- > 0;)
        if (eng_batches[i].mesh == mesh && eng_batches[i].layers == layers
            && eng_batches[i].casts == casts && eng_batches[i].bloom == bloom)
            return (uint16_t)i;
    if (eng_batch_count == UINT16_MAX / ENG_LODS)
        eng_error("too many combinations of meshes and render layers");
    eng_batches = eng_reserve(eng_batches, &eng_batch_capacity, eng_batch_count + 1, sizeof(*eng_batches));
    eng_batches[eng_batch_count] = (eng_batch){.layers = layers, .mesh = mesh, .casts = casts, .bloom = bloom};
    return (uint16_t)eng_batch_count++;
}

// A change in the packed prefix (e.g. hiding a vehicle) invalidates the
// offsets. Rebuild that run once before reusing its bounds and shadow casters.
ENG_API bool eng_reuse_meshes(eng_mesh_run *run)
{
    const size_t start = eng_instance_count;
    const size_t end = start + run->count;
    bool reuse = run->ready && run->instance == start;
    run->ready = true;
    run->instance = start;
    if (ENG_EFFECTS & 2) {
    if (run->casts) {
        reuse &= run->caster == eng_next_caster_count;
        run->caster = eng_next_caster_count;
    }
    }
    if (!reuse || (eng_device && (end > eng_previous_count || end > eng_upload_capacity)))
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
    // Keep the staging image complete even when edits coalesce or overflow.
    if (eng_device)
        memcpy(eng_items + start, eng_previous + start, run->count * sizeof(*eng_items));
    eng_instance_count = end;
    return true;
}

ENG_API void eng_add_mesh(uint64_t id, const eng_pose *transform, eng_color color, uint64_t layers, uint8_t mesh,
                          eng_bloom bloom, bool casts)
{
    if (!layers)
        return;
    eng_pose pose = *transform;
    if (!mesh && eng_scene.box_count) {
        uint32_t lo = 0, hi = eng_scene.box_count;
        while (lo < hi) {
            const uint32_t mid = lo + (hi-lo)/2;
            if (eng_scene.boxes[mid].slot < (uint32_t)id) lo = mid + 1;
            else hi = mid;
        }
        if (lo < eng_scene.box_count && eng_scene.boxes[lo].slot == (uint32_t)id) {
            const eng_box_edit edit = eng_scene.boxes[lo];
            if (!edit.scale.x) return;
            pose.position = edit.position;
            pose.scale = edit.scale;
        }
    }
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale))
        eng_error("Mesh position and scale must be finite");
    const eng_vec s = pose.scale;
    if (!ENG_HIERARCHY) {
    if (!s.x || !s.y || !s.z)
        return;
    }
    eng_item item = eng_pose_item(pose);
    eng_item_color(&item, color);
#if ENG_BLOOM_LAYOUT
    if (!(bloom.intensity >= 0 && bloom.intensity <= 16))
        eng_error("Bloom intensity must be between zero and sixteen");
    eng_item_bloom(&item, bloom);
    if (ENG_PERSISTENT) {
    item.padding[0] = (uint32_t)layers;
    item.padding[1] = (uint32_t)(layers >> 32);
    }
#endif
    const uint32_t slot = (uint32_t)id;
    if (ENG_HIERARCHY) {
        if (slot >= eng_ref_capacity) {
            const size_t old = eng_ref_capacity;
            eng_refs = eng_reserve(eng_refs, &eng_ref_capacity, (size_t)slot + 1, sizeof(*eng_refs));
            memset(eng_refs + old, 0, (eng_ref_capacity - old) * sizeof(*eng_refs));
        }
        eng_refs[slot] = (eng_instance_ref){(uint32_t)eng_instance_count + 1, 0, eng_mesh_pass};
    }
    if (ENG_EFFECTS & 2) {
    if (casts) {
        if (ENG_HIERARCHY) {
        eng_refs[slot].caster = (uint32_t)eng_next_caster_count + 1;
        }
        eng_update_caster(pose, layers, mesh);
    }
    }
    if (eng_instance_count == eng_bounds_capacity || eng_instance_count == eng_batches_capacity) {
        eng_instance_bounds = eng_reserve(eng_instance_bounds, &eng_bounds_capacity,
                                          eng_instance_count + 1, sizeof(*eng_instance_bounds));
        eng_instance_batches = eng_reserve(eng_instance_batches, &eng_batches_capacity,
                                           eng_instance_count + 1, sizeof(*eng_instance_batches));
    }
    const uint16_t batch = eng_batch_of(mesh, layers, (ENG_EFFECTS & 2) && casts, (ENG_EFFECTS & 4) && bloom.intensity > 0);
    ++eng_batches[batch].count;
    eng_instance_batches[eng_instance_count] = batch;
    eng_instance_bounds[eng_instance_count] = eng_pose_bounds(pose, mesh);
    eng_mirrored |= (s.x < 0) ^ (s.y < 0) ^ (s.z < 0);
    if (eng_device) {
        if (eng_instance_count == eng_upload_capacity)
            eng_grow_items();
        const uint32_t row = (uint32_t)eng_instance_count;
        eng_items[row] = item;
        if (row < eng_previous_capacity) {
            if (eng_partial && row < eng_previous_count &&
                !memcmp(&eng_previous[row], &item, sizeof(item)))
                { ++eng_instance_count; return; }
            eng_previous[row] = item;
            if (eng_partial) {
                if (eng_edit_count && row <= eng_edits[eng_edit_count-1].end + 32)
                    eng_edits[eng_edit_count-1].end = row + 1;
                else if (eng_edit_count < ENG_MAX_EDITS)
                    eng_edits[eng_edit_count++] = (eng_edit){row, row+1};
                else
                    eng_partial = false;
            }
        }
    }
    ++eng_instance_count;
}

ENG_API void eng_add_light(uint64_t id, eng_pose pose, eng_color color, float intensity,
                          int32_t priority, uint64_t layers, bool shadows, float ambient,
                          float shadow_distance)
{
    if (!isfinite(intensity) || intensity < 0)
        eng_error("DirectionalLight intensity must be finite and nonnegative");
    if (!(ambient >= 0 && ambient <= 1))
        eng_error("DirectionalLight ambient must be between zero and one");
    if (!isfinite(shadow_distance) || shadow_distance <= 0)
        eng_error("DirectionalLight shadow_distance must be finite and positive");
    float rotation[16];
    eng_rotation_matrix(pose.rotation, rotation);
    eng_lights = eng_reserve(eng_lights, &eng_light_capacity, eng_light_count + 1, sizeof(*eng_lights));
    eng_lights[eng_light_count++] = (eng_light){
        id, layers, priority, {rotation[8], rotation[9], rotation[10]},
        {eng_linear(color.r) * intensity, eng_linear(color.g) * intensity, eng_linear(color.b) * intensity},
        ambient, shadow_distance, shadows && intensity > 0
    };
}

ENG_API void eng_begin_lights(void)
{
    eng_light_count = 0;
    if (ENG_EFFECTS & 1) {
    eng_previous_local_count = eng_local_count;
    eng_local_count = 0;
    eng_local_changed = false;
    }
}

ENG_API void eng_finish_lights(void)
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

ENG_API void eng_add_local_light(uint64_t id, eng_pose pose, eng_color color, float intensity,
                                 float range, int32_t priority, uint64_t layers, float angle,
                                 bool shadows, bool spot, float volume)
{
    if (!isfinite(intensity) || intensity < 0 || !isfinite(range) || range <= 0
        || !eng_finite_vec(pose.position))
        eng_error("Local light needs a finite position, nonnegative intensity and positive range");
    if (spot && !(angle > 0 && angle < 180))
        eng_error("SpotLight outer_angle_degrees must be between zero and 180");
    if (!(volume >= 0 && volume <= 1)) eng_error("SpotLight volumetric must be between zero and one");
    if (!layers || !intensity)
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

ENG_API void eng_add_view(uint64_t window, uint64_t camera, eng_pose pose, eng_lens lens, eng_viewport rect)
{
    if (!(rect.x >= 0 && rect.y >= 0 && rect.width > 0 && rect.height > 0
          && rect.x + rect.width <= 1 && rect.y + rect.height <= 1))
        eng_error("View rectangle must be nonempty and inside the normalized Window");
    if (!(lens.fov > 0 && lens.fov < 180 && lens.near > 0 && lens.far > lens.near && isfinite(lens.far))
        || !eng_finite_vec(pose.position))
        eng_error("Camera3d needs finite parameters, 0 < fov_y_degrees < 180 and 0 < near < far");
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

ENG_API void eng_finish_meshes(void)
{
    if (ENG_SCENE_INDEX) {
    // A rebuild can change every packed row. Rebind lazily on the next view.
    eng_base = 0;
    }
    if (eng_items) {
        SDL_UnmapGPUTransferBuffer(eng_device, eng_upload_buffer);
        eng_items = NULL;
    }
    eng_partial &= eng_previous_count == eng_instance_count;
    eng_previous_count = eng_instance_count <= eng_previous_capacity ? eng_instance_count : 0;
    eng_upload = eng_device && eng_instance_count && (!eng_partial || eng_edit_count);
    if (ENG_EFFECTS & 2) {
    for (size_t i = eng_next_caster_count; i < eng_caster_count; ++i)
        eng_record_caster(&eng_casters[i]);
    eng_caster_count = eng_next_caster_count;
    if (ENG_HIERARCHY) {
    ++eng_stationary_version;
    eng_mobile_count = 0;
    if (eng_device && eng_instance_count >= 4096) {
        eng_mobile = eng_reserve(eng_mobile, &eng_mobile_capacity, eng_instance_count, 1);
        memset(eng_mobile, 0, eng_instance_count);
        // Preclassify movable leaves when the compiler proved that most
        // transforms are immutable. This avoids late cache invalidations.
#if ENG_COMPACT
        for (size_t slot = 0; slot < eng_scene.node_count && slot < eng_ref_capacity; ++slot) {
            const eng_instance_ref ref = eng_refs[slot];
            if (ref.pass != eng_mesh_pass || !eng_nodes[slot].motion)
                continue;
            const uint32_t row = ref.instance - 1;
            eng_mark_mobile(row);
        }
#endif
    }
    }
    }
    eng_stale_views();
}

// Rewrite only the pose of moved instances. Colors, batches and instance
// order stay as the last full pass left them. A stale reference needs a full pass.
// The GPU copy can be patched only while the CPU copy of every item is kept.
// A settled scene releases both, and a small one never keeps them.
static bool eng_patchable(void)
{
    return !eng_device || (eng_upload_buffer && eng_previous && eng_previous_count == eng_instance_count);
}

static eng_item *eng_styled_item(uint64_t id)
{
    const uint32_t slot = (uint32_t)id;
    if (slot >= eng_ref_capacity || eng_refs[slot].pass != eng_mesh_pass || !eng_patchable()) {
        eng_stale_style = true;
        return NULL;
    }
    if (!eng_device)
        return NULL;
    const uint32_t row = eng_refs[slot].instance - 1;
    eng_touch(row);
    eng_restyled = true;
    return &eng_previous[row];
}

// In the two existing color words, use the spare alpha sign bit to
// identify two sRGB endpoints and a 15-bit normalized timeline sample.
ENG_API bool eng_tween_color(uint64_t id, eng_color from, eng_color to, double progress)
{
    if (!eng_device || !eng_patchable() || (eng_dirty & 2u)) return false;
    eng_item *item = eng_styled_item(id);
    if (!item) return false;
    const uint32_t t = (uint32_t)(progress*32767 + 0.5);
    item->color_rg = from.r | (from.g << 8) | (from.b << 16) | (t << 24);
    item->color_ba = to.r | (to.g << 8) | (to.b << 16) | ((t >> 8) << 24) | 0x80000000u;
    return true;
}

ENG_API void eng_restyle_color(uint64_t id, eng_color color)
{
    eng_item *item = eng_styled_item(id);
    if (item)
        eng_item_color(item, color);
}

ENG_API void eng_restyle_bloom(uint64_t id, eng_bloom bloom)
{
#if ENG_BLOOM_LAYOUT
    if (!(bloom.intensity >= 0 && bloom.intensity <= 16))
        eng_error("Bloom intensity must be between zero and sixteen");
    eng_item *item = eng_styled_item(id);
    if (item)
        eng_item_bloom(item, bloom);
#else
    (void)id; (void)bloom;
#endif
}

ENG_API bool eng_patch_meshes(void)
{
    if (eng_stale_style) {
        eng_stale_style = false;
        return false;
    }
    if (!eng_moved_count && !eng_restyled)
        return true;
    if (!eng_patchable())
        return false;
    const bool device = eng_device != NULL;
    for (size_t i = 0; i < eng_moved_count; ++i) {
        const uint32_t slot = eng_moved[i];
        if (slot >= eng_ref_capacity || eng_refs[slot].pass != eng_mesh_pass)
            return false;
    }
    if (device && (ENG_EFFECTS & 2)) {
    // Each moved caster records its old and new bounds.
    eng_caster_changes = eng_reserve(eng_caster_changes, &eng_caster_change_capacity,
        eng_caster_change_count + 2 * eng_moved_count, sizeof(*eng_caster_changes));
    }
    const size_t words = (eng_instance_count + 63) / 64;
    if (device)
        eng_touch_words(words);
    for (size_t i = 0; i < eng_moved_count; ++i) {
        const uint32_t slot = eng_moved[i];
        const eng_instance_ref ref = eng_refs[slot];
        const eng_pose pose = eng_nodes[slot].world;
        if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale))
            eng_error("Mesh position and scale must be finite");
        const uint32_t row = ref.instance - 1;
        const eng_vec s = pose.scale;
        eng_instance_bounds[row] = eng_pose_bounds(pose, eng_batches[eng_instance_batches[row]].mesh);
        if (ENG_SCENE_INDEX) {
        if (eng_base)
            eng_mark_branch(eng_refit, eng_base + row / 8);
        }
        eng_mirrored |= (s.x < 0) ^ (s.y < 0) ^ (s.z < 0);
        if (device && (ENG_EFFECTS & 2)) {
        if (eng_instance_count >= 4096 && !eng_mobile[row]) {
            eng_mark_mobile(row);
            ++eng_stationary_version;
        }
        if (ref.caster) {
            eng_caster *caster = &eng_casters[ref.caster - 1];
            if (memcmp(&caster->pose, &pose, sizeof(pose))) {
                eng_caster_changes[eng_caster_change_count++] = (eng_caster_change){
                    eng_pose_bounds(caster->pose, caster->mesh), caster->layers};
                caster->pose = pose;
                eng_caster_changes[eng_caster_change_count++] = (eng_caster_change){
                    eng_instance_bounds[row], caster->layers};
            }
        }
        }
        if (device) {
            const eng_item moved = eng_pose_item(pose);
            eng_item *item = &eng_previous[row];
            memcpy(item->position, moved.position, sizeof(moved.position));
            memcpy(item->rotation, moved.rotation, sizeof(moved.rotation));
            memcpy(item->scale, moved.scale, sizeof(moved.scale));
            eng_touch(row);
        }
    }
    eng_moved_count = 0;
    eng_restyled = false;
    if (device) {
        // A single dense transfer and scatter dispatch replaces hundreds of
        // small DMA commands. Each set bit owns exactly one destination row.
        unsigned char *data = eng_map(eng_upload_buffer);
        const size_t stride = sizeof(eng_item) + sizeof(uint32_t);
        // A second publication before submission supersedes the pending
        // staging image. Include every row in that case.
        if (eng_upload && words) {
            memset(eng_touched, 0xff, words * sizeof(*eng_touched));
            if (eng_instance_count % 64)
                eng_touched[words-1] = (UINT64_C(1) << (eng_instance_count % 64)) - 1;
        }
        eng_partial = false;
        eng_patch_count = 0;
        for (size_t word = 0; word < words; ++word) {
            for (uint64_t bits = eng_touched[word]; bits; bits &= bits - 1) {
                const uint32_t row = (uint32_t)(word * 64 + (size_t)__builtin_ctzll(bits));
                unsigned char *dst = data + stride * eng_patch_count++;
                memcpy(dst, &row, sizeof(row));
                memcpy(dst + sizeof(row), &eng_previous[row], sizeof(eng_item));
            }
        }
        memset(eng_touched, 0, words * sizeof(*eng_touched));
        SDL_UnmapGPUTransferBuffer(eng_device, eng_upload_buffer);
        eng_items = NULL;
        eng_upload = eng_patch_count != 0;
    }
    eng_stale_views();
    return true;
}

ENG_API void eng_finish_views(void)
{
    if (eng_view_count > 1)
        qsort(eng_views, eng_view_count, sizeof(*eng_views), eng_view_order);
}

ENG_API void eng_update_lighting(void)
{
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
        } else {
            memset(view->uniforms.light_color, 0, sizeof(view->uniforms.light_color));
            view->uniforms.light_direction[3] = 1;
        }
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
#define ENG_FORWARD_CASE(mask) \
    case mask: vertex_code = ENG_CODE(ENG_VERTEX(mask)); \
               fragment_code = ENG_CODE(ENG_JOIN(eng_frag_, mask)); break

enum { ENG_DEPTH_PASS = 8, ENG_DOWNSAMPLE, ENG_BLUR, ENG_COMPOSITE, ENG_BEAM, ENG_RIBBON, ENG_PARTICLES, ENG_WATER = 16, ENG_CACHE = 20, ENG_OCCLUDERS, ENG_RELIGHT = 24 };
#if ENG_BLOOM_LAYOUT
static SDL_GPUTextureFormat eng_glow_format;
#endif

static SDL_GPUShader *eng_shader(SDL_GPUShaderStage stage, eng_shader_code code,
    unsigned samplers, unsigned uniforms, unsigned storage)
{
    SDL_GPUShaderCreateInfo info = {
        .code_size = code.bytes, .code = (const unsigned char *)code.words,
        .entrypoint = "main", .format = SDL_GPU_SHADERFORMAT_SPIRV, .stage = stage,
        .num_samplers = samplers, .num_uniform_buffers = uniforms, .num_storage_buffers = storage
    };
    SDL_GPUShader *shader = SDL_CreateGPUShader(eng_device, &info);
    if (!shader)
        eng_sdl_error("cannot create engine shader");
    return shader;
}

static SDL_GPUGraphicsPipeline *eng_get_pipeline(SDL_GPUTextureFormat format, bool mirrored, unsigned features)
{
    for (size_t i = 0; i < eng_pipeline_count; ++i)
        if (eng_pipelines[i].format == format && eng_pipelines[i].mirrored == mirrored
            && eng_pipelines[i].features == features)
            return eng_pipelines[i].handle;

    eng_shader_code vertex_code, fragment_code = {0};
    switch (features) {
        ENG_FORWARD_CASE(0);
        case ENG_OCCLUDERS:
            vertex_code = ENG_CODE(eng_shadow_vert);
            fragment_code = ENG_CODE(eng_shadow_frag);
            break;
        case ENG_CACHE:
            vertex_code = ENG_CODE(eng_cache_vert);
            fragment_code = ENG_CODE(eng_cache_frag);
            break;
#define RELIGHT_CASE(mask) case ENG_RELIGHT + mask: vertex_code = ENG_CODE(eng_post_vert); \
    fragment_code = ENG_CODE(eng_relight_##mask); break
        RELIGHT_CASE(0);
        RELIGHT_CASE(2);
        RELIGHT_CASE(1);
        RELIGHT_CASE(3);
#undef RELIGHT_CASE
        case ENG_PARTICLES:
            vertex_code = ENG_CODE(eng_particle_vert);
            fragment_code = ENG_CODE(eng_particle_frag);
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
        ENG_FORWARD_CASE(1);
        case ENG_BEAM:
            vertex_code = ENG_CODE(eng_beam_vert);
            fragment_code = ENG_CODE(eng_beam_frag);
            break;
        ENG_FORWARD_CASE(2);
        case ENG_DEPTH_PASS:
            vertex_code = ENG_CODE(eng_shadow_vert);
            fragment_code = ENG_CODE(eng_shadow_frag);
            break;
        case 3: vertex_code = ENG_CODE(ENG_VERTEX(1)); fragment_code = ENG_CODE(eng_frag_3); break;
#if ENG_BLOOM_LAYOUT
        ENG_FORWARD_CASE(4);
        ENG_FORWARD_CASE(5);
        ENG_FORWARD_CASE(6);
        case 7: vertex_code = ENG_CODE(ENG_VERTEX(5)); fragment_code = ENG_CODE(eng_frag_7); break;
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
    const bool depth_only = features == ENG_DEPTH_PASS || features == ENG_OCCLUDERS;
    const bool cache = features == ENG_CACHE, relight = features >= ENG_RELIGHT;
    const bool post = features > ENG_DEPTH_PASS && !cache && !depth_only;
    const bool water = features >= ENG_WATER && features < ENG_CACHE;
    const bool ribbon = features == ENG_RIBBON || features == ENG_PARTICLES;
    const bool shadow = (!post || water || relight) && (features & ENG_SHADOWS);
    const bool local = !depth_only && (!post || water || relight) && (features & ENG_LOCAL_LIGHTS);
    const bool glow = relight || (features < ENG_DEPTH_PASS && (features & ENG_BLOOM));
    const bool depth = !post || relight;
    SDL_GPUShader *vertex = eng_shader(SDL_GPU_SHADERSTAGE_VERTEX, vertex_code, 0,
                                         post && !water && !ribbon ? 0 : 2, post ? 0 : 3);
    const unsigned samplers = relight ? (shadow ? 6 : 2) : water ? (shadow ? 5 : 1)
        : post ? (features == ENG_COMPOSITE ? 2 : 1) : (shadow ? 4 : 0);
    SDL_GPUShader *fragment = eng_shader(SDL_GPU_SHADERSTAGE_FRAGMENT, fragment_code, samplers,
        depth_only || cache ? 0 : 1 + shadow + relight, 2 * local + relight);
    const SDL_GPUVertexBufferDescription buffer = {
        .slot = 0, .pitch = 16, .input_rate = SDL_GPU_VERTEXINPUTRATE_VERTEX
    };
    const SDL_GPUVertexAttribute attributes[] = {
        {0, 0, SDL_GPU_VERTEXELEMENTFORMAT_SHORT4_NORM, 0},
        {1, 0, SDL_GPU_VERTEXELEMENTFORMAT_SHORT4_NORM, 8}
    };
    const SDL_GPUColorTargetDescription colors[] = {
        {.format = format, .blend_state = {
            .enable_blend = features == ENG_BEAM || ribbon,
            .src_color_blendfactor = ribbon ? SDL_GPU_BLENDFACTOR_SRC_ALPHA : SDL_GPU_BLENDFACTOR_ONE,
            .dst_color_blendfactor = ribbon ? SDL_GPU_BLENDFACTOR_ONE_MINUS_SRC_ALPHA : SDL_GPU_BLENDFACTOR_ONE,
            .color_blend_op = SDL_GPU_BLENDOP_ADD, .src_alpha_blendfactor = SDL_GPU_BLENDFACTOR_ZERO,
            .dst_alpha_blendfactor = SDL_GPU_BLENDFACTOR_ONE, .alpha_blend_op = SDL_GPU_BLENDOP_ADD}},
#if ENG_BLOOM_LAYOUT
        {.format = eng_glow_format}
#endif
    };
    const SDL_GPUGraphicsPipelineCreateInfo info = {
        .vertex_shader = vertex, .fragment_shader = fragment,
        .vertex_input_state = {&buffer, post ? 0 : 1, attributes, post ? 0 : depth_only ? 1 : 2},
        .primitive_type = water ? SDL_GPU_PRIMITIVETYPE_TRIANGLESTRIP : SDL_GPU_PRIMITIVETYPE_TRIANGLELIST,
        .rasterizer_state = {.cull_mode = mirrored || post ? SDL_GPU_CULLMODE_NONE : SDL_GPU_CULLMODE_BACK,
            .enable_depth_bias = features == ENG_DEPTH_PASS, .depth_bias_constant_factor = 2.25f,
            .depth_bias_slope_factor = 2.5f},
        .depth_stencil_state = {.enable_depth_test = depth, .enable_depth_write = depth,
            .compare_op = features == ENG_DEPTH_PASS ? SDL_GPU_COMPAREOP_LESS_OR_EQUAL : SDL_GPU_COMPAREOP_GREATER_OR_EQUAL},
        .target_info = {.color_target_descriptions = colors,
            .num_color_targets = depth_only ? 0 : glow ? 2 : 1,
            .has_depth_stencil_target = depth,
            .depth_stencil_format = depth_only ? format : SDL_GPU_TEXTUREFORMAT_D32_FLOAT}
    };
    SDL_GPUGraphicsPipeline *pipeline = SDL_CreateGPUGraphicsPipeline(eng_device, &info);
    SDL_ReleaseGPUShader(eng_device, vertex);
    SDL_ReleaseGPUShader(eng_device, fragment);
    if (!pipeline)
        eng_sdl_error("cannot create engine graphics pipeline");
    eng_pipelines = eng_reserve(eng_pipelines, &eng_pipeline_capacity, eng_pipeline_count + 1,
                                sizeof(*eng_pipelines));
    eng_pipelines[eng_pipeline_count++] = (eng_pipeline){format, mirrored, (uint8_t)features, pipeline};
    return pipeline;
}
#undef ENG_FORWARD_CASE
#undef ENG_VERTEX
#undef ENG_JOIN
#undef ENG_JOIN_INNER
#undef ENG_CODE

static void eng_copy(SDL_GPUCopyPass *pass, SDL_GPUTransferBuffer *source, uint32_t offset,
                     SDL_GPUBuffer *target, uint32_t size, bool cycle)
{
    SDL_UploadToGPUBuffer(pass, &(SDL_GPUTransferBufferLocation){source, offset},
        &(SDL_GPUBufferRegion){target, 0, size}, cycle);
}

// Geometry and shared templates are uploaded once.
static void eng_upload_static(SDL_GPUCommandBuffer *commands)
{
    const uint32_t vertices = eng_scene.vertex_bytes, indices = eng_scene.index_bytes;
    const uint64_t leaf_bytes = (UINT64_C(1) + eng_scene.leaf_count) * sizeof(eng_item);
    if (leaf_bytes + vertices + indices > UINT32_MAX)
        eng_error("static geometry exceeds GPU buffer capacity");
    const uint32_t leaves = (uint32_t)leaf_bytes;
    SDL_GPUTransferBuffer *transfer = eng_new_transfer(leaves + vertices + indices);
    eng_item *items = eng_map(transfer);
    items[0] = eng_pose_item((eng_pose){{0,0,0}, {0,0,0,1}, {1,1,1}});
    if (eng_scene.leaf_count)
        memcpy(items + 1, eng_scene.leaves, (size_t)eng_scene.leaf_count * sizeof(*items));
    char *data = (char *)items + leaves;
    memcpy(data, eng_scene.vertices, vertices);
    memcpy(data + vertices, eng_scene.indices, indices);
    SDL_UnmapGPUTransferBuffer(eng_device, transfer);
    eng_leaves_gpu = eng_new_buffer(SDL_GPU_BUFFERUSAGE_GRAPHICS_STORAGE_READ, leaves);
    eng_vertices_gpu = eng_new_buffer(SDL_GPU_BUFFERUSAGE_VERTEX, vertices);
    eng_indices_gpu = eng_new_buffer(SDL_GPU_BUFFERUSAGE_INDEX, indices);
    SDL_GPUCopyPass *pass = SDL_BeginGPUCopyPass(commands);
    eng_copy(pass, transfer, 0, eng_leaves_gpu, leaves, false);
    eng_copy(pass, transfer, leaves, eng_vertices_gpu, vertices, false);
    eng_copy(pass, transfer, leaves + vertices, eng_indices_gpu, indices, false);
    SDL_EndGPUCopyPass(pass);
    SDL_ReleaseGPUTransferBuffer(eng_device, transfer);
}

// All views and shadow cascades reference the same placement rows.
static void eng_upload_anchors(SDL_GPUCommandBuffer *commands)
{
    if (eng_scene.route_count > UINT32_MAX / sizeof(eng_item))
        eng_error("anchor poses exceed GPU buffer capacity");
    const uint32_t bytes = (uint32_t)(eng_scene.route_count * sizeof(eng_item));
    if (!eng_anchor_gpu) {
        eng_anchor_gpu = eng_new_buffer(SDL_GPU_BUFFERUSAGE_GRAPHICS_STORAGE_READ, bytes);
        eng_anchor_transfer = eng_new_transfer(bytes);
    }
    const eng_edit edit = eng_anchor_edits;
    eng_item *items = eng_map(eng_anchor_transfer);
    for (uint32_t i = edit.first; i < edit.end; ++i)
        items[i] = eng_pose_item(eng_nodes[eng_scene.anchor_slots[i]].world);
    SDL_UnmapGPUTransferBuffer(eng_device, eng_anchor_transfer);
    const uint32_t offset = edit.first * sizeof(eng_item);
    const uint32_t size = (edit.end - edit.first) * sizeof(eng_item);
    SDL_GPUCopyPass *pass = SDL_BeginGPUCopyPass(commands);
    SDL_UploadToGPUBuffer(pass, &(SDL_GPUTransferBufferLocation){eng_anchor_transfer, offset},
        &(SDL_GPUBufferRegion){eng_anchor_gpu, offset, size}, size == bytes);
    SDL_EndGPUCopyPass(pass);
    eng_anchor_edits = (eng_edit){UINT32_MAX, 0};
}

static void eng_upload_instances(SDL_GPUCommandBuffer *commands)
{
    const uint32_t size = (uint32_t)(eng_instance_count * sizeof(eng_item));
    if (size > eng_gpu_capacity) {
        // Size the first scene exactly, then leave room for growth.
        const uint32_t grown = eng_gpu_capacity + eng_gpu_capacity / 2;
        if (eng_instances_gpu)
            SDL_ReleaseGPUBuffer(eng_device, eng_instances_gpu);
        eng_gpu_capacity = grown > size ? grown : size;
        eng_instances_gpu = eng_new_buffer(SDL_GPU_BUFFERUSAGE_GRAPHICS_STORAGE_READ
            | (ENG_HIERARCHY ? SDL_GPU_BUFFERUSAGE_COMPUTE_STORAGE_WRITE | SDL_GPU_BUFFERUSAGE_COMPUTE_STORAGE_READ : 0),
            eng_gpu_capacity);
    }
    SDL_GPUCopyPass *pass = SDL_BeginGPUCopyPass(commands);
    if (ENG_HIERARCHY) {
    if (eng_patch_count) {
        const uint32_t bytes = eng_patch_count * (sizeof(eng_item) + sizeof(uint32_t));
        if (!eng_patch_pipeline) {
            eng_patch_pipeline = SDL_CreateGPUComputePipeline(eng_device, &(SDL_GPUComputePipelineCreateInfo){
                .code = (const unsigned char *)eng_patch_comp, .code_size = sizeof(eng_patch_comp),
                .entrypoint = "main", .format = SDL_GPU_SHADERFORMAT_SPIRV,
                .num_readonly_storage_buffers = 1, .num_readwrite_storage_buffers = 1,
                .num_uniform_buffers = 1, .threadcount_x = 64, .threadcount_y = 1, .threadcount_z = 1
            });
            if (!eng_patch_pipeline) eng_sdl_error("cannot create instance update pipeline");
        }
        if (eng_patch_capacity < bytes) {
            if (eng_patch_gpu) SDL_ReleaseGPUBuffer(eng_device, eng_patch_gpu);
            eng_patch_capacity = bytes > UINT32_MAX - bytes/2 ? bytes : bytes + bytes/2;
            eng_patch_gpu = eng_new_buffer(SDL_GPU_BUFFERUSAGE_COMPUTE_STORAGE_READ, eng_patch_capacity);
        }
        eng_copy(pass, eng_upload_buffer, 0, eng_patch_gpu, bytes, true);
        SDL_EndGPUCopyPass(pass);
        SDL_GPUComputePass *compute = SDL_BeginGPUComputePass(commands, NULL, 0,
            &(SDL_GPUStorageBufferReadWriteBinding){eng_instances_gpu, false}, 1);
        SDL_BindGPUComputePipeline(compute, eng_patch_pipeline);
        SDL_BindGPUComputeStorageBuffers(compute, 0, &eng_patch_gpu, 1);
        SDL_PushGPUComputeUniformData(commands, 0, &eng_patch_count, sizeof(eng_patch_count));
        const uint32_t groups = (eng_patch_count + 63) / 64;
        SDL_DispatchGPUCompute(compute, groups < 65535 ? groups : 65535, (groups + 65534) / 65535, 1);
        SDL_EndGPUComputePass(compute);
        eng_patch_count = 0;
        eng_upload = false;
        eng_clean_frames = 0;
        return;
    }
    }
    if (eng_partial) {
        for (unsigned i = 0; i < eng_edit_count; ++i) {
            const eng_edit edit = eng_edits[i];
            const uint32_t offset = edit.first * sizeof(eng_item);
            const uint32_t bytes = (edit.end - edit.first) * sizeof(eng_item);
            SDL_UploadToGPUBuffer(pass, &(SDL_GPUTransferBufferLocation){eng_upload_buffer, offset},
                &(SDL_GPUBufferRegion){eng_instances_gpu, offset, bytes}, false);
        }
    } else {
        eng_copy(pass, eng_upload_buffer, 0, eng_instances_gpu, size, true);
    }
    SDL_EndGPUCopyPass(pass);
    eng_upload = false;
    eng_clean_frames = 0;
}

// Largest projected radius, in pixels, whose silhouette stays within half a
// pixel of the curve at each level: 0.5 / (1 - cos(pi / segments)).
static const float eng_level_limits[ENG_LODS] = {INFINITY, 26.0f, 6.56f, 3.73f};

static inline unsigned eng_level(float pixels)
{
    unsigned level = 0;
    while (level + 1 < ENG_LODS && pixels <= eng_level_limits[level + 1])
        ++level;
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
    if (eng_retained_count >= UINT32_MAX / sizeof(eng_item))
        eng_error("visible cells exceed GPU buffer capacity");
    cull->occupied |= UINT64_C(1) << slice;
    ++cull->counts[slice];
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
                const eng_pose pose = eng_nodes[set->anchors[row]].world;
                const eng_vec p = pose.position, s = pose.scale;
                const float scale = fmaxf(fabsf(s.x), fmaxf(fabsf(s.y), fabsf(s.z)));
                b = (eng_bounds){p.x, p.y, p.z, scale * set->radius};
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

static void eng_cull_cells(eng_cell_cull *cull)
{
    const eng_set *set = cull->set;
    if (ENG_HIERARCHY && ENG_ANCHORS) {
    if (set->anchors) {
        if (set->base) eng_refit_node(set->dynamic, set->dirty, set->base, 1, set);
        for (uint32_t row = 0; row < set->count; ++row) {
            if (set->base && !(row & 7)) {
                row = (uint32_t)eng_next_block(cull->frustum, set->dynamic, set->base, row, set->count);
                if (row == set->count) break;
            }
            eng_pose pose = eng_nodes[set->anchors[row]].world;
            if (pose.scale.x && pose.scale.y && pose.scale.z)
                eng_retain_cell(cull, pose, row);
        }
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
            const unsigned level = eng_level(pixels), first = slice;
            do {
                remaining_slices &= remaining_slices - 1;
                slice = remaining_slices ? __builtin_ctzll(remaining_slices) : ENG_DEPTHS;
            } while (remaining_slices && group->radius * focal / eng_slice_start(slice) >= 0.5f
                   && eng_level(group->radius * focal / eng_slice_start(slice)) == level);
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

typedef enum { ENG_CAMERA, ENG_FIXED_VIEW, ENG_GROUPS, ENG_SHADOW_ALL, ENG_STATIONARY, ENG_MOBILE } eng_selection;

static void eng_cull_geometry(SDL_GPUCommandBuffer *commands, const eng_frustum *frustum, float focal,
                              uint64_t layers, eng_visibility *out, eng_selection selection)
{
    const bool shadow = selection >= ENG_SHADOW_ALL;
    const uint32_t *subset = NULL;
    size_t count = selection == ENG_GROUPS ? 0 : eng_instance_count;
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
    for (size_t i = 0; selection != ENG_FIXED_VIEW && i < eng_scene.set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        // Reject entire templates before reading any per-draw descriptors.
        // Only anchors can move after the stationary shadow image is built.
        if ((selection == ENG_STATIONARY && set->anchors) ||
            (selection == ENG_MOBILE && !set->anchors) ||
            !((shadow ? set->caster_layers : set->layers) & layers)) continue;
        eng_cell_cull cull = {.frustum = frustum, .set = set, .focal = focal, .radius = set->radius};
        const size_t first = eng_retained_count;
        eng_cull_cells(&cull);
        const uint32_t total = (uint32_t)(eng_retained_count - first);
        if (total) {
            uint32_t starts[ENG_DEPTHS + 1], cursor[ENG_DEPTHS];
            rows = eng_visible_rows(used, total);
            for (uint64_t bits = cull.occupied; bits; bits &= bits - 1) {
                const unsigned slice = __builtin_ctzll(bits);
                starts[slice] = cursor[slice] = used;
                used += cull.counts[slice];
            }
            starts[ENG_DEPTHS] = used;
            for (size_t row = first; row < eng_retained_count; ++row) {
                const eng_retained_cell *cell = &eng_retained_cells[row];
                uint32_t index = (uint32_t)row;
                if (ENG_ANCHORS) {
                if (set->anchors) index = set->first_anchor + cell->row;
                }
                rows[cursor[cell->slice]++] = index;
            }
            if (ENG_ANCHORS) {
            if (set->anchors) eng_retained_count = first;
            }
            eng_draw_cells(out, set, layers, focal, starts, cull.occupied, shadow);
        }
    }

    if (eng_retained_count) {
        const uint32_t bytes = (uint32_t)(eng_retained_count * sizeof(eng_item));
        if (bytes > out->cell_capacity) {
            const uint32_t capacity = bytes > UINT32_MAX / 2 ? bytes : bytes + bytes / 2;
            if (out->cells) {
                SDL_ReleaseGPUTransferBuffer(eng_device, out->cell_transfer);
                SDL_ReleaseGPUBuffer(eng_device, out->cells);
            }
            out->cell_transfer = eng_new_transfer(capacity);
            out->cells = eng_new_buffer(SDL_GPU_BUFFERUSAGE_GRAPHICS_STORAGE_READ, capacity);
            out->cell_capacity = capacity;
        }
        eng_item *items = eng_map(out->cell_transfer);
        for (size_t i = 0; i < eng_retained_count; ++i)
            items[i] = eng_pose_item(eng_retained_cells[i].pose);
        SDL_UnmapGPUTransferBuffer(eng_device, out->cell_transfer);
        SDL_GPUCopyPass *pass = SDL_BeginGPUCopyPass(commands);
        eng_copy(pass, out->cell_transfer, 0, out->cells, bytes, true);
        SDL_EndGPUCopyPass(pass);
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
        const bool indexed = ENG_SCENE_INDEX;
        const bool mobile = (ENG_EFFECTS & 2) && ENG_HIERARCHY;
        const bool stationary = selection == ENG_STATIONARY || selection == ENG_FIXED_VIEW;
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
        if (indexed) {
        if (!subset && !reuse) eng_prepare_tree();
        if (!subset && eng_base)
            eng_survivors = eng_reserve(eng_survivors, &eng_survivor_capacity, eng_instance_count, sizeof(*eng_survivors));
        }
        for (size_t j = 0; j < count; ++j) {
            if (indexed) {
            if (!subset && !reuse && eng_base && !(j & 7)) {
                j = eng_next_block(frustum, eng_tree, eng_base, j, count);
                if (j == count) break;
            }
            }
            const size_t i = subset ? subset[j] : j;
            if (mobile) {
            if (reuse && !eng_mobile[i]) {
                const uint16_t key = eng_marks[i] = out->keys[i];
                if (key != ENG_HIDDEN) {
                    if (indexed) {
                    if (eng_base) eng_survivors[total] = (uint32_t)i;
                    }
                    ++counts[key];
                    ++total;
                }
                continue;
            }
            if (stationary && eng_mobile[i]) {
                eng_marks[i] = ENG_HIDDEN;
                continue;
            }
            }
            const eng_bounds bounds = eng_instance_bounds[i];
            const uint16_t batch = eng_instance_batches[i];
            const float depth = eng_visible_depth(frustum, bounds.x, bounds.y, bounds.z, bounds.radius);
            const float pixels = bounds.radius * focal / depth;
            eng_marks[i] = ENG_HIDDEN;
            if (depth < 0 || pixels < 0.5f || !(eng_batches[batch].layers & layers)
                || (shadow && !eng_batches[batch].casts))
                continue;
            const unsigned bin = bins == 1 ? 0 : (unsigned)fminf(31, 32 * (depth / (depth + 32)));
            eng_marks[i] = (uint16_t)((batch * ENG_LODS + eng_level(pixels)) * bins + bin);
            if (indexed) {
            if (!subset && eng_base) eng_survivors[total] = (uint32_t)i;
            }
            if (mobile) {
            if (cache && !reuse) out->keys[i] = eng_marks[i];
            }
            ++counts[eng_marks[i]];
            ++total;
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
            if ((ENG_SCENE_INDEX) && (!subset && eng_base)) {
                for (uint32_t j = 0; j < total; ++j) {
                    const uint32_t i = eng_survivors[j];
                    rows[counts[eng_marks[i]]++] = i;
                }
            } else
            for (size_t j = 0; j < count; ++j) {
                const size_t i = subset ? subset[j] : j;
                if (eng_marks[i] != ENG_HIDDEN)
                    rows[counts[eng_marks[i]]++] = (uint32_t)i;
            }
        }
    }

    const uint32_t bytes = used * (uint32_t)sizeof(uint32_t);
    if (!used || (used == out->visible_count && !memcmp(rows, out->visible_rows, bytes)))
        return;
    if (used > out->visible_capacity) {
        if (out->visible) {
            SDL_ReleaseGPUBuffer(eng_device, out->visible);
            SDL_ReleaseGPUTransferBuffer(eng_device, out->transfer);
        }
        const uint32_t capacity = bytes > UINT32_MAX / 2 ? bytes : bytes + bytes / 2;
        out->visible = eng_new_buffer(SDL_GPU_BUFFERUSAGE_GRAPHICS_STORAGE_READ, capacity);
        out->transfer = eng_new_transfer(capacity);
        out->visible_capacity = capacity / sizeof(uint32_t);
    }
    memcpy(eng_map(out->transfer), rows, bytes);
    SDL_UnmapGPUTransferBuffer(eng_device, out->transfer);
    SDL_GPUCopyPass *pass = SDL_BeginGPUCopyPass(commands);
    eng_copy(pass, out->transfer, 0, out->visible, bytes, true);
    SDL_EndGPUCopyPass(pass);
    out->visible_count = used;
    uint32_t *previous = out->visible_rows;
    const size_t capacity = out->row_capacity;
    out->visible_rows = rows;
    out->row_capacity = eng_row_capacity;
    eng_row_scratch = previous;
    eng_row_capacity = capacity;
}

static void eng_cull_view(SDL_GPUCommandBuffer *commands, eng_view *view, eng_visibility *out)
{
    const eng_frustum frustum = eng_view_frustum(view);
    eng_cull_geometry(commands, &frustum, view->focal_y * view->height * 0.5f,
                      view->rect.layers, out, ENG_CAMERA);
    view->stale = false;
}

static void eng_draw_view(SDL_GPUCommandBuffer *commands, SDL_GPURenderPass *pass, const eng_visibility *visibility,
                          unsigned features, bool backface_culling)
{
    for (size_t i = 0; i < visibility->draw_count; ++i) {
        const eng_draw draw = visibility->draws[i];
        const bool box = backface_culling && draw.mesh == 0;
        if (!i || draw.source != visibility->draws[i - 1].source) {
            SDL_GPUBuffer *items = draw.source == ENG_CELL_ROWS ? visibility->cells : eng_instances_gpu;
            if (ENG_ANCHORS) {
            if (draw.source == ENG_ANCHOR_ROWS) items = eng_anchor_gpu;
            }
            SDL_BindGPUVertexStorageBuffers(pass, 0, (SDL_GPUBuffer *[]){
                eng_leaves_gpu, items, visibility->visible
            }, 3);
        }
        if ((ENG_EFFECTS & 1) && (features & ENG_LOCAL_LIGHTS)) {
            const uint32_t constants[8] = {draw.first_leaf, draw.leaf_count, draw.first_visible, box,
                                         (uint32_t)draw.layers, (uint32_t)(draw.layers >> 32)};
            SDL_PushGPUVertexUniformData(commands, 1, constants, sizeof(constants));
        } else
        {
            const uint32_t constants[4] = {draw.first_leaf, draw.leaf_count, draw.first_visible, box};
            SDL_PushGPUVertexUniformData(commands, 1, constants, sizeof(constants));
        }
        const uint32_t count = box ? 18 : eng_scene.meshes[draw.mesh][draw.level].count;
        const uint32_t instances = draw.visible * draw.leaf_count;
        SDL_DrawGPUIndexedPrimitives(pass, count, instances, eng_scene.meshes[draw.mesh][draw.level].first, 0, 0);
        #ifdef ENG_STATS
        eng_stats.triangles += (uint64_t)instances * (count / 3);
        eng_stats.instances += instances;
        ++eng_stats.draws;
        #endif
    }
}

static SDL_GPUTexture *eng_depth(eng_window *window, uint32_t width, uint32_t height)
{
    if (window->depth && window->depth_width == width && window->depth_height == height)
        return window->depth;
    if (window->depth)
        SDL_ReleaseGPUTexture(eng_device, window->depth);
    window->depth = SDL_CreateGPUTexture(eng_device, &(SDL_GPUTextureCreateInfo){
        .type = SDL_GPU_TEXTURETYPE_2D, .format = SDL_GPU_TEXTUREFORMAT_D32_FLOAT,
        .usage = SDL_GPU_TEXTUREUSAGE_DEPTH_STENCIL_TARGET | SDL_GPU_TEXTUREUSAGE_SAMPLER, .width = width, .height = height,
        .layer_count_or_depth = 1, .num_levels = 1
    });
    if (!window->depth)
        eng_sdl_error("cannot allocate Window depth texture");
    window->depth_width = width;
    window->depth_height = height;
    return window->depth;
}

static void eng_bind_geometry(SDL_GPURenderPass *pass)
{
    SDL_BindGPUVertexBuffers(pass, 0, &(SDL_GPUBufferBinding){eng_vertices_gpu, 0}, 1);
    SDL_BindGPUVertexStorageBuffers(pass, 0, (SDL_GPUBuffer *[]){eng_leaves_gpu, eng_leaves_gpu, eng_leaves_gpu}, 3);
    SDL_BindGPUIndexBuffer(pass, &(SDL_GPUBufferBinding){eng_indices_gpu, 0}, SDL_GPU_INDEXELEMENTSIZE_16BIT);
}

static void eng_release_visibility(eng_visibility *visibility)
{
    if (visibility->visible)
        SDL_ReleaseGPUBuffer(eng_device, visibility->visible);
    if (visibility->transfer)
        SDL_ReleaseGPUTransferBuffer(eng_device, visibility->transfer);
    if (visibility->cells) {
        SDL_ReleaseGPUTransferBuffer(eng_device, visibility->cell_transfer);
        SDL_ReleaseGPUBuffer(eng_device, visibility->cells);
    }
    if ((ENG_EFFECTS & 2) && ENG_HIERARCHY) {
    free(visibility->keys);
    }
    free(visibility->visible_rows);
    free(visibility->draws);
}

/* Engine lighting and bloom implementation. */

/* UI overlay */
#if ENG_UI
static bool eng_swapchain_lost;
#endif
static bool eng_render_window(SDL_GPUCommandBuffer *commands, eng_window *window)
{
    if (SDL_GetWindowFlags(window->native) & SDL_WINDOW_MINIMIZED)
        return false;
    SDL_GPUTexture *surface;
    uint32_t width, height;
    // A single window can pace submission without dropping a prepared frame.
    // Other windows must never wait for an occluded sibling.
    const bool acquired = eng_window_count == 1
        ? SDL_WaitAndAcquireGPUSwapchainTexture(commands, window->native, &surface, &width, &height)
        : SDL_AcquireGPUSwapchainTexture(commands, window->native, &surface, &width, &height);
    if (!acquired) {
#if ENG_UI
        eng_swapchain_lost = true;
        return false;
#else
        eng_sdl_error("cannot acquire Window swapchain texture");
#endif
    }
    if (!surface)
        return false;
    if (!width || !height)
        return true;
    const SDL_GPUTextureFormat format = SDL_GetGPUSwapchainTextureFormat(eng_device, window->native);
    const bool encode = format != SDL_GPU_TEXTUREFORMAT_B8G8R8A8_UNORM_SRGB
        && format != SDL_GPU_TEXTUREFORMAT_R8G8B8A8_UNORM_SRGB;
    const eng_color clear = window->clear;
    const float red = eng_linear(clear.r), green = eng_linear(clear.g), blue = eng_linear(clear.b);
    SDL_GPUColorTargetInfo target = {.texture = surface, .load_op = SDL_GPU_LOADOP_CLEAR,
        .store_op = SDL_GPU_STOREOP_STORE, .clear_color = encode
            ? (SDL_FColor){clear.r / 255.0f, clear.g / 255.0f, clear.b / 255.0f, 1}
            : (SDL_FColor){red, green, blue, 1}};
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
        const uint32_t x = (uint32_t)((double)rect.x * width);
        const uint32_t y = (uint32_t)((double)rect.y * height);
        const uint32_t w = (uint32_t)((double)(rect.x + rect.width) * width) - x;
        const uint32_t h = (uint32_t)((double)(rect.y + rect.height) * height) - y;
        if (!w || !h)
            continue;
        eng_view_matrix(view, w, h, true);
        eng_visibility *visibility = &eng_visibilities[i];
        eng_effect_view *effects = ENG_EFFECTS ? eng_view_effects(visibility, view) : NULL;
        if (!(ENG_PERSISTENT && eng_cached_view(commands, view, visibility, effects, mirrored))
            && view->stale)
            eng_cull_view(commands, view, visibility);
        unsigned features = 0;
        if (ENG_EFFECTS) {
        features = eng_prepare_effects(commands, view, visibility, effects, mirrored);
#if ENG_BLOOM_LAYOUT
        if (features & ENG_BLOOM) {
            eng_render_bloom_view(commands, &target, view, visibility, effects, features,
                                  x, y, w, h, red, green, blue, format, mirrored, encode);
            target.load_op = SDL_GPU_LOADOP_LOAD;
            past_view = true;
            continue;
        }
#endif
        }
        SDL_GPUDepthStencilTargetInfo depth = {
            .texture = eng_depth(window, width, height), .clear_depth = 0,
            .load_op = SDL_GPU_LOADOP_CLEAR, .store_op = SDL_GPU_STOREOP_DONT_CARE,
            .stencil_load_op = SDL_GPU_LOADOP_DONT_CARE, .stencil_store_op = SDL_GPU_STOREOP_DONT_CARE,
            .cycle = !past_view
        };
        if (ENG_EFFECTS & 1) {
        if (effects->local.beam_count) depth.store_op = SDL_GPU_STOREOP_STORE;
        }
        if (ENG_EFFECTS & 56) {
        if (eng_has_surfaces()) depth.store_op = SDL_GPU_STOREOP_STORE;
        }
        SDL_GPURenderPass *pass = SDL_BeginGPURenderPass(commands, &target, 1, &depth);
        target.load_op = SDL_GPU_LOADOP_LOAD;
        SDL_BindGPUGraphicsPipeline(pass, eng_get_pipeline(format, mirrored, features));
        eng_bind_geometry(pass);
        SDL_SetGPUViewport(pass, &(SDL_GPUViewport){(float)x, (float)y, (float)w, (float)h, 0, 1});
        SDL_SetGPUScissor(pass, &(SDL_Rect){(int)x, (int)y, (int)w, (int)h});
        if (ENG_EFFECTS) {
        eng_bind_effects(commands, pass, view, effects, features, x, y, encode);
        } else {
        SDL_PushGPUFragmentUniformData(commands, 0, (float[4]){encode, 0, 0, 0}, 16);
        }
        if (past_view) {
            eng_uniforms background = {.eye_or_clear = {red, green, blue, 1}};
            SDL_PushGPUVertexUniformData(commands, 0, &background, sizeof(background));
            SDL_DrawGPUPrimitives(pass, 3, 1, 0, 0);
        }
        SDL_PushGPUVertexUniformData(commands, 0, &view->uniforms, sizeof(view->uniforms));
        eng_draw_view(commands, pass, visibility, features, !mirrored);
        SDL_EndGPURenderPass(pass);
        if (ENG_EFFECTS & 56) {
        eng_surfaces(commands, target, depth.texture, view, effects, features, x, y, encode, format);
        }
        if (ENG_EFFECTS & 1) {
        eng_beams(commands, target, depth.texture, view, &effects->local, x, y, encode, format);
        }
        past_view = true;
    }
    if (!past_view)
        SDL_EndGPURenderPass(SDL_BeginGPURenderPass(commands, &target, 1, NULL));
#if ENG_UI
    ui_draw(commands,window,surface,format,width,height);
#endif
    return true;
}

static void eng_release_device(void)
{
    if (eng_device) {
        for (size_t i = 0; i < eng_pipeline_count; ++i)
            SDL_ReleaseGPUGraphicsPipeline(eng_device, eng_pipelines[i].handle);
        if (ENG_ANCHORS) {
        if (eng_anchor_gpu) {
            SDL_ReleaseGPUBuffer(eng_device, eng_anchor_gpu);
            SDL_ReleaseGPUTransferBuffer(eng_device, eng_anchor_transfer);
        }
        }
        if (eng_instances_gpu)
            SDL_ReleaseGPUBuffer(eng_device, eng_instances_gpu);
        if (ENG_HIERARCHY) {
        if (eng_patch_gpu) SDL_ReleaseGPUBuffer(eng_device, eng_patch_gpu);
        if (eng_patch_pipeline) SDL_ReleaseGPUComputePipeline(eng_device, eng_patch_pipeline);
        eng_patch_gpu = NULL;
        eng_patch_pipeline = NULL;
        eng_patch_capacity = eng_patch_count = 0;
        }
        if (eng_upload_buffer)
            SDL_ReleaseGPUTransferBuffer(eng_device, eng_upload_buffer);
        if (eng_vertices_gpu)
            SDL_ReleaseGPUBuffer(eng_device, eng_vertices_gpu);
        if (eng_indices_gpu)
            SDL_ReleaseGPUBuffer(eng_device, eng_indices_gpu);
        if (eng_leaves_gpu)
            SDL_ReleaseGPUBuffer(eng_device, eng_leaves_gpu);
        for (size_t i = 0; i < eng_visibility_count; ++i) {
            if (ENG_EFFECTS) {
            eng_release_effects(eng_visibilities[i].effects);
            }
            eng_release_visibility(&eng_visibilities[i]);
        }
        if (ENG_EFFECTS) {
        eng_release_effect_resources();
        }
        SDL_DestroyGPUDevice(eng_device);
    }
}

#if ENG_UI
// A failed submission loses the entire command buffer, including uploads.
// Rebuild graphics state from the ECS snapshot without replacing any window
// or entity. Allow another recovery only after a successful frame.
static bool eng_retrying;
static void eng_recreate_device(void)
{
    if (eng_retrying)
        eng_sdl_error("cannot recover the Vulkan GPU device");
    eng_swapchain_lost = false;
    eng_retrying = true;
    for (size_t i = 0; i < eng_window_count; ++i) {
        eng_window *window = &eng_windows[i];
        ui_release(window->ui);
        window->ui = NULL;
        if (window->depth)
            SDL_ReleaseGPUTexture(eng_device, window->depth);
        window->depth = NULL;
        SDL_ReleaseWindowFromGPUDevice(eng_device, window->native);
    }
    if (ENG_EFFECTS & 56) {
    if (eng_surface_sampler) SDL_ReleaseGPUSampler(eng_device, eng_surface_sampler);
    eng_surface_sampler = NULL;
    }
    eng_release_device();
    eng_visibility_count = eng_pipeline_count = 0;
    eng_gpu_capacity = eng_upload_capacity = eng_previous_count = 0;
    eng_vertices_gpu = eng_indices_gpu = eng_instances_gpu = eng_leaves_gpu = NULL;
    eng_upload_buffer = NULL;
    eng_items = NULL;
    eng_upload = eng_partial = false;
    if (ENG_ANCHORS) {
    eng_anchor_gpu = NULL;
    eng_anchor_transfer = NULL;
    eng_anchor_edits = (eng_edit){0, (uint32_t)eng_scene.route_count};
    }
    if (ENG_EFFECTS & 1) {
    eng_beam_sampler = NULL;
    eng_tile_scratch = NULL;
    eng_tile_scratch_capacity = 0;
    }
    if (ENG_EFFECTS & 2) {
    eng_shadow_sampler = NULL;
    }
#if ENG_BLOOM_LAYOUT
    eng_glow_sampler = NULL;
#endif
    eng_device = SDL_CreateGPUDevice(SDL_GPU_SHADERFORMAT_SPIRV, false, "vulkan");
    if (!eng_device)
        eng_sdl_error("cannot recreate the Vulkan GPU device");
    for (size_t i = 0; i < eng_window_count; ++i)
        eng_claim_window(&eng_windows[i]);
    eng_dirty |= 14u | 256u | 1024u;
}
#endif

static void eng_render_frame(void)
{
    if (eng_virtual || !eng_device)
        return;
    size_t first = 0;
    while (first < eng_window_count
           && (SDL_GetWindowFlags(eng_windows[first].native) & SDL_WINDOW_MINIMIZED))
        ++first;
    if (first == eng_window_count)
        return;
    #ifdef ENG_STATS
    const uint64_t stats_begin = recs_now(), previous_draws = eng_stats.draws;
    #endif
    SDL_GPUCommandBuffer *commands = SDL_AcquireGPUCommandBuffer(eng_device);
    if (!commands) {
#if ENG_UI
        eng_recreate_device();
        return;
#else
        eng_sdl_error("cannot acquire GPU command buffer");
#endif
    }
    bool submit = eng_upload;
    if (!eng_vertices_gpu) {
        eng_upload_static(commands);
        submit = true;
    }
    if (ENG_ANCHORS) {
    if (eng_anchor_edits.end) {
        eng_upload_anchors(commands);
        submit = true;
    }
    }
    if (eng_upload) {
        eng_upload_instances(commands);
    } else if (eng_upload_buffer && ++eng_clean_frames == 120) {
        // A settled scene only needs its GPU copy.
        SDL_ReleaseGPUTransferBuffer(eng_device, eng_upload_buffer);
        eng_upload_buffer = NULL;
        eng_upload_capacity = 0;
        free(eng_previous);
        eng_previous = NULL;
        eng_previous_capacity = eng_previous_count = 0;
    }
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
    for (size_t i = first; i < eng_window_count; ++i)
        submit |= eng_render_window(commands, &eng_windows[i]);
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
            fflush(stdout);
            memset(&eng_stats, 0, sizeof(eng_stats));
            eng_stats.last = stats_now;
        }
    }
    #endif
    if (submit && !SDL_SubmitGPUCommandBuffer(commands)) {
#if ENG_UI
        eng_recreate_device();
        return;
#else
        eng_sdl_error("cannot submit Window render passes");
#endif
    }
#if ENG_UI
    if (eng_swapchain_lost) {
        if (!submit) SDL_CancelGPUCommandBuffer(commands);
        eng_recreate_device();
        return;
    }
    if (submit) eng_retrying = false;
#endif
    if (!submit && !SDL_CancelGPUCommandBuffer(commands))
        eng_sdl_error("cannot cancel an empty GPU command buffer");
}

// Publish ordinary and grouped caster bounds together, once per frame.
ENG_API void eng_present(void)
{
    if (ENG_EFFECTS & 2) {
    if (eng_caster_change_count) ++eng_caster_version;
    }
    eng_render_frame();
    if (ENG_EFFECTS & 2) {
    eng_caster_change_count = 0;
    }
}

ENG_API void eng_shutdown(void)
{
#if ENG_UI
    if (UI_ATK) {
    ui_access_shutdown();
    }
    ui_shutdown();
#endif
    if (ENG_EFFECTS & 56) {
    eng_free_surfaces();
    }
    for (size_t i = 0; i < eng_window_count; ++i)
        eng_destroy_window(&eng_windows[i]);
    eng_release_device();
    if (eng_video)
        SDL_QuitSubSystem(SDL_INIT_VIDEO);
    free(eng_previous);
    free(eng_windows);
    if (ENG_HIERARCHY) {
    if (!eng_scene.node_count) {
        free(eng_nodes);
        free(eng_motions);
    }
    free(eng_updates);
    free(eng_refs);
    free(eng_moved);
    free(eng_touched);
    }
    free(eng_row_scratch);
    free(eng_retained_cells);
    free(eng_instance_bounds);
    free(eng_instance_batches);
    free(eng_visibilities);
    if (ENG_SCENE_INDEX) {
    free(eng_tree);
    free(eng_refit);
    free(eng_survivors);
    free(eng_candidates);
    }
    free(eng_marks);
    free(eng_batches);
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
    free(eng_pipelines);
}
