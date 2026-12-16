typedef struct { uint8_t r, g, b; } eng_color;
typedef struct { float fov, near, far; } eng_lens;
typedef struct { float x, y, width, height; int32_t order; uint64_t layers; } eng_viewport;
typedef struct { bool focused; float x, y, dx, dy; } eng_input;
typedef struct { uint32_t width, height, pixel_width, pixel_height; } eng_size;

typedef struct {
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
#if ENG_INPUT & 4
    eng_input input;
#endif
#if ENG_INPUT & 8
    eng_size size;
#endif
#if ENG_INPUT & 1
    uint8_t keys[SDL_SCANCODE_COUNT];
#endif
#if ENG_INPUT & 2
    uint8_t buttons[8];
#endif
} eng_window;

typedef struct {
    float model[16];
    float color[4];
} eng_gpu_instance;

typedef struct { eng_gpu_instance gpu; uint64_t layers; uint8_t mesh; } eng_instance;
typedef struct { uint32_t start, count; uint64_t layers; uint8_t mesh; } eng_batch;
typedef struct {
    uint64_t id, layers;
    int32_t priority;
    eng_vec direction;
    float color[3];
} eng_light;

typedef struct {
    float matrix[16], light_direction[4], light_color[4], background[4];
} eng_uniforms;

typedef struct {
    uint64_t window, camera;
    eng_pose transform;
    eng_lens lens;
    eng_viewport rect;
    uint32_t width, height;
    eng_uniforms uniforms;
} eng_view;

typedef struct { SDL_GPUTextureFormat format; SDL_GPUGraphicsPipeline *handle; } eng_pipeline;

static bool eng_virtual, eng_video, eng_had_window, eng_keep_alive, eng_any_close;
static unsigned eng_dirty = ENG_HIERARCHY && !ENG_FIXED_NODES ? 63 : 15;
static eng_window *eng_windows;
static size_t eng_window_count, eng_window_capacity;
static eng_instance *eng_instances;
static size_t eng_instance_count, eng_instance_capacity;
static eng_batch *eng_batches;
static size_t eng_batch_count, eng_batch_capacity;
static eng_light *eng_lights;
static size_t eng_light_count, eng_light_capacity;
static eng_view *eng_views;
static size_t eng_view_count, eng_view_capacity;
static eng_pipeline *eng_pipelines;
static size_t eng_pipeline_count, eng_pipeline_capacity;
static SDL_GPUDevice *eng_device;
static SDL_GPUBuffer *eng_instances_gpu, *eng_vertices_gpu, *eng_indices_gpu;
static SDL_GPUTransferBuffer *eng_upload_buffer;
static uint32_t eng_gpu_capacity;
static bool eng_upload;
static bool eng_unsorted;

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

static eng_window *eng_find_window(uint64_t id)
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

static void eng_open_video(void)
{
    if (eng_video)
        return;
    SDL_SetHintWithPriority(SDL_HINT_QUIT_ON_LAST_WINDOW_CLOSE, "0", SDL_HINT_OVERRIDE);
    if (!SDL_InitSubSystem(SDL_INIT_VIDEO))
        eng_sdl_error("cannot initialize video");
    eng_video = true;
    eng_device = SDL_CreateGPUDevice(SDL_GPU_SHADERFORMAT_SPIRV, false, "vulkan");
    if (!eng_device)
        eng_sdl_error("cannot initialize the Vulkan GPU device");
}

static void eng_begin_sync(void)
{
    eng_keep_alive = false;
    for (size_t i = 0; i < eng_window_count; ++i)
        eng_windows[i].seen = false;
}

#if ENG_INPUT & 8
static void eng_update_size(eng_window *window)
{
    int width = 0, height = 0, pixels_x = 0, pixels_y = 0;
    if (!SDL_GetWindowSize(window->native, &width, &height)
        || !SDL_GetWindowSizeInPixels(window->native, &pixels_x, &pixels_y))
        eng_sdl_error("cannot read Window size");
    window->size = (eng_size){(uint32_t)width, (uint32_t)height, (uint32_t)pixels_x, (uint32_t)pixels_y};
}
#endif

static void eng_set_window(uint64_t id, const char *title, size_t length, uint32_t width,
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
        #if ENG_INPUT & 8
        window->size = (eng_size){width, height, width, height};
        #endif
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
        eng_open_video();
        window->native = SDL_CreateWindow(window->title, (int)width, (int)height,
            SDL_WINDOW_RESIZABLE | SDL_WINDOW_HIGH_PIXEL_DENSITY);
        if (!window->native)
            eng_sdl_error("cannot create Window");
        if (!SDL_ClaimWindowForGPUDevice(eng_device, window->native))
            eng_sdl_error("cannot create Window swapchain");
        window->native_id = SDL_GetWindowID(window->native);
        #if ENG_INPUT & 4
        window->input.focused = (SDL_GetWindowFlags(window->native) & SDL_WINDOW_INPUT_FOCUS) != 0;
        #endif
        #if ENG_INPUT & 8
        eng_update_size(window);
        #endif
    } else {
        if (title_changed && !SDL_SetWindowTitle(window->native, window->title))
            eng_sdl_error("cannot update Window title");
        if ((width != window->width || height != window->height)
            && !SDL_SetWindowSize(window->native, (int)width, (int)height))
            eng_sdl_error("cannot update Window size");
    }
    window->width = width;
    window->height = height;
}

static void eng_destroy_window(eng_window *window)
{
    if (window->depth)
        SDL_ReleaseGPUTexture(eng_device, window->depth);
    if (window->native) {
        SDL_ReleaseWindowFromGPUDevice(eng_device, window->native);
        SDL_DestroyWindow(window->native);
    }
    free(window->title);
}

static void eng_end_sync(void)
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
        recs_stop = 1;
}

#if ENG_INPUT & 3
static void eng_update_button(uint8_t *state, bool down)
{
    if (down && !(*state & 1))
        *state |= 3;
    else if (!down && (*state & 1))
        *state = (*state & 2) | 4;
}
#endif

static void eng_poll(void)
{
    eng_any_close = false;
    if (!eng_video)
        return;
    for (size_t i = 0; i < eng_window_count; ++i) {
        eng_window *window = &eng_windows[i];
        window->close_requested = false;
        #if ENG_INPUT & 4
        window->input.dx = 0;
        window->input.dy = 0;
        #endif
        #if ENG_INPUT & 1
        for (size_t key = 0; key < sizeof(window->keys); ++key)
            window->keys[key] &= 1;
        #endif
        #if ENG_INPUT & 2
        for (size_t button = 0; button < sizeof(window->buttons); ++button)
            window->buttons[button] &= 1;
        #endif
    }
    SDL_Event event;
    while (SDL_PollEvent(&event)) {
        eng_window *window;
        switch (event.type) {
        case SDL_EVENT_QUIT:
            recs_stop = 1;
            break;
        case SDL_EVENT_WINDOW_CLOSE_REQUESTED:
            window = eng_find_native(event.window.windowID);
            if (window) {
                window->close_requested = true;
                eng_any_close = true;
            }
            break;
        #if ENG_INPUT & 8
        case SDL_EVENT_WINDOW_RESIZED:
        case SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED:
            window = eng_find_native(event.window.windowID);
            if (window)
                eng_update_size(window);
            break;
        #endif
        #if ENG_INPUT & 4
        case SDL_EVENT_WINDOW_FOCUS_GAINED:
            window = eng_find_native(event.window.windowID);
            if (window)
                window->input.focused = true;
            break;
        #endif
        #if ENG_INPUT & 7
        case SDL_EVENT_WINDOW_FOCUS_LOST:
            window = eng_find_native(event.window.windowID);
            if (!window)
                break;
            #if ENG_INPUT & 4
            window->input.focused = false;
            #endif
            #if ENG_INPUT & 1
            for (size_t key = 0; key < sizeof(window->keys); ++key)
                eng_update_button(&window->keys[key], false);
            #endif
            #if ENG_INPUT & 2
            for (size_t button = 0; button < sizeof(window->buttons); ++button)
                eng_update_button(&window->buttons[button], false);
            #endif
            break;
        #endif
        #if ENG_INPUT & 1
        case SDL_EVENT_KEY_DOWN:
        case SDL_EVENT_KEY_UP:
            window = eng_find_native(event.key.windowID);
            if (window && !event.key.repeat && (unsigned)event.key.scancode < sizeof(window->keys))
                eng_update_button(&window->keys[event.key.scancode], event.type == SDL_EVENT_KEY_DOWN);
            break;
        #endif
        #if ENG_INPUT & 2
        case SDL_EVENT_MOUSE_BUTTON_DOWN:
        case SDL_EVENT_MOUSE_BUTTON_UP:
            window = eng_find_native(event.button.windowID);
            if (window && event.button.button < sizeof(window->buttons))
                eng_update_button(&window->buttons[event.button.button], event.type == SDL_EVENT_MOUSE_BUTTON_DOWN);
            break;
        #endif
        #if ENG_INPUT & 4
        case SDL_EVENT_MOUSE_MOTION:
            window = eng_find_native(event.motion.windowID);
            if (window) {
                window->input.x = event.motion.x;
                window->input.y = event.motion.y;
                window->input.dx += event.motion.xrel;
                window->input.dy += event.motion.yrel;
            }
            break;
        #endif
        default:
            break;
        }
    }
}

static bool eng_close_requested(uint64_t id)
{
    eng_window *window = eng_find_window(id);
    return window && window->close_requested;
}

static bool eng_button(const eng_window *window, uint16_t code, uint8_t flag, bool mouse)
{
    #if ENG_INPUT & 3
    #if ENG_INPUT & 2
    if (mouse)
        return code < sizeof(window->buttons) && (window->buttons[code] & flag);
    #endif
    #if ENG_INPUT & 1
    if (!mouse)
        return code < sizeof(window->keys) && (window->keys[code] & flag);
    #endif
    #endif
    return false;
}

static eng_input eng_get_input(uint64_t id)
{
    #if ENG_INPUT & 4
    const eng_window *window = eng_find_window(id);
    if (window)
        return window->input;
    #endif
    return (eng_input){0};
}

static eng_size eng_get_size(uint64_t id)
{
    #if ENG_INPUT & 8
    const eng_window *window = eng_find_window(id);
    if (window)
        return window->size;
    #endif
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

static eng_quat eng_unit_quat(eng_quat q)
{
    const float squared = q.x*q.x + q.y*q.y + q.z*q.z + q.w*q.w;
    if (squared != 1) {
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

static void eng_rotation_matrix(eng_quat rotation, float *matrix)
{
    const eng_quat q = eng_unit_quat(rotation);
    const float x = q.x, y = q.y, z = q.z, w = q.w;
    const float values[16] = {
        1 - 2 * (y*y + z*z), 2 * (x*y + z*w), 2 * (x*z - y*w), 0,
        2 * (x*y - z*w), 1 - 2 * (x*x + z*z), 2 * (y*z + x*w), 0,
        2 * (x*z + y*w), 2 * (y*z - x*w), 1 - 2 * (x*x + y*y), 0,
        0, 0, 0, 1
    };
    memcpy(matrix, values, sizeof(values));
}

#if ENG_HIERARCHY
// Entity slots are stable between structural publications. Rebuild links
// only after a structural change, then reuse them for local pose updates.
typedef struct {
    eng_pose local, world;
    uint32_t parent, child, sibling;
    uint8_t consumers;
    bool queued, initialized;
} eng_node;

#if ENG_FIXED_NODES
static eng_node eng_fixed_nodes[ENG_FIXED_NODES];
static eng_node *eng_nodes = eng_fixed_nodes;
static uint32_t eng_updates[ENG_FIXED_NODES];
#else
static eng_node *eng_nodes;
static uint32_t *eng_updates;
static size_t eng_update_capacity;
#endif
static size_t eng_node_capacity = ENG_FIXED_NODES, eng_update_count;

static void eng_reset_tree(void)
{
    if (eng_node_capacity)
        memset(eng_nodes, 0, eng_node_capacity * sizeof(*eng_nodes));
}

static eng_node *eng_node_at(uint32_t slot)
{
#if !ENG_FIXED_NODES
    if (slot >= eng_node_capacity) {
        size_t old = eng_node_capacity;
        eng_nodes = eng_reserve(eng_nodes, &eng_node_capacity, (size_t)slot + 1, sizeof(*eng_nodes));
        memset(eng_nodes + old, 0, (eng_node_capacity - old) * sizeof(*eng_nodes));
    }
#endif
    eng_node *node = &eng_nodes[slot];
    if (!node->initialized) {
        node->initialized = true;
        node->local = (eng_pose){{0,0,0}, {0,0,0,1}, {1,1,1}};
        node->world = node->local;
    }
    return node;
}

static void eng_parent(uint64_t id, uint64_t parent)
{
    uint32_t slot = (uint32_t)id, target = (uint32_t)parent;
    eng_node_at(slot);
    eng_node_at(target);
    eng_node *node = &eng_nodes[slot];
    if (node->parent)
        eng_error("a scene entity cannot have multiple parents");
    node->parent = target + 1;
    node->sibling = eng_nodes[target].child;
    eng_nodes[target].child = slot + 1;
}

static void eng_local(uint64_t id, eng_pose pose)
{
    const uint32_t slot = (uint32_t)id;
    eng_node *node = eng_node_at(slot);
    if (!memcmp(&node->local, &pose, sizeof(pose)))
        return;
    node->local = pose;
    node->queued = true;
#if !ENG_FIXED_NODES
    eng_updates = eng_reserve(eng_updates, &eng_update_capacity, eng_update_count + 1, sizeof(*eng_updates));
#endif
    eng_updates[eng_update_count++] = slot;
}

static eng_pose eng_compose(eng_pose parent, eng_pose local)
{
    float m[16];
    const eng_quat p = eng_unit_quat(parent.rotation), q = local.rotation;
    eng_rotation_matrix(p, m);
    const float x = parent.scale.x * local.position.x;
    const float y = parent.scale.y * local.position.y;
    const float z = parent.scale.z * local.position.z;
    return (eng_pose){
        {parent.position.x + m[0]*x + m[4]*y + m[8]*z,
         parent.position.y + m[1]*x + m[5]*y + m[9]*z,
         parent.position.z + m[2]*x + m[6]*y + m[10]*z},
        {p.w*q.x + p.x*q.w + p.y*q.z - p.z*q.y,
         p.w*q.y - p.x*q.z + p.y*q.w + p.z*q.x,
         p.w*q.z + p.x*q.y - p.y*q.x + p.z*q.w,
         p.w*q.w - p.x*q.x - p.y*q.y - p.z*q.z},
        {parent.scale.x * local.scale.x, parent.scale.y * local.scale.y, parent.scale.z * local.scale.z}
    };
}

static void eng_propagate(void)
{
    for (size_t i = 0; i < eng_update_count; ++i) {
        const uint32_t root = eng_updates[i];
        if (!eng_nodes[root].queued)
            continue;
        // A queued ancestor will visit the entire branch, even when its
        // transform lives in a later archetype.
        uint32_t ancestor = eng_nodes[root].parent;
        while (ancestor && !eng_nodes[ancestor - 1].queued)
            ancestor = eng_nodes[ancestor - 1].parent;
        if (ancestor)
            continue;
        uint32_t slot = root;
        for (;;) {
            eng_node *node = &eng_nodes[slot];
            node->world = node->parent ? eng_compose(eng_nodes[node->parent - 1].world, node->local) : node->local;
            node->queued = false;
            eng_dirty |= node->consumers;
            if (node->child) {
                slot = node->child - 1;
                continue;
            }
            while (slot != root && !eng_nodes[slot].sibling)
                slot = eng_nodes[slot].parent - 1;
            if (slot == root)
                break;
            slot = eng_nodes[slot].sibling - 1;
        }
    }
    eng_update_count = 0;
}

static eng_pose eng_world_pose(uint64_t id, uint8_t consumer)
{
    eng_node *node = &eng_nodes[(uint32_t)id];
    node->consumers |= consumer;
    return node->world;
}
#endif

static void eng_begin_meshes(void)
{
    eng_instance_count = 0;
    eng_unsorted = false;
}

static void eng_add_mesh(eng_pose pose, eng_color color, uint64_t layers, uint8_t mesh)
{
    if (!layers)
        return;
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale))
        eng_error("Mesh position and scale must be finite");
    if (pose.scale.x == 0 || pose.scale.y == 0 || pose.scale.z == 0)
        return;
    if (eng_instance_count >= UINT32_MAX / sizeof(eng_gpu_instance) - 1)
        eng_error("too many mesh instances");
    eng_instances = eng_reserve(eng_instances, &eng_instance_capacity, eng_instance_count + 1,
                                sizeof(*eng_instances));
    if (!eng_unsorted && eng_instance_count) {
        const eng_instance *last = &eng_instances[eng_instance_count - 1];
        eng_unsorted = last->mesh > mesh || (last->mesh == mesh && last->layers > layers);
    }
    eng_instance *instance = &eng_instances[eng_instance_count++];
    instance->layers = layers;
    instance->mesh = mesh;
    eng_rotation_matrix(pose.rotation, instance->gpu.model);
    float *matrix = instance->gpu.model;
    for (int i = 0; i < 3; ++i) {
        matrix[i] *= pose.scale.x;
        matrix[i + 4] *= pose.scale.y;
        matrix[i + 8] *= pose.scale.z;
    }
    matrix[12] = pose.position.x;
    matrix[13] = pose.position.y;
    matrix[14] = pose.position.z;
    instance->gpu.color[0] = eng_linear(color.r);
    instance->gpu.color[1] = eng_linear(color.g);
    instance->gpu.color[2] = eng_linear(color.b);
    instance->gpu.color[3] = 1;
}

static void eng_add_light(uint64_t id, eng_pose pose, eng_color color, float intensity,
                          int32_t priority, uint64_t layers)
{
    if (!isfinite(intensity) || intensity < 0)
        eng_error("DirectionalLight intensity must be finite and nonnegative");
    float rotation[16];
    eng_rotation_matrix(pose.rotation, rotation);
    eng_lights = eng_reserve(eng_lights, &eng_light_capacity, eng_light_count + 1, sizeof(*eng_lights));
    eng_lights[eng_light_count++] = (eng_light){
        id, layers, priority, {rotation[8], rotation[9], rotation[10]},
        {eng_linear(color.r) * intensity, eng_linear(color.g) * intensity, eng_linear(color.b) * intensity}
    };
}

static void eng_add_view(uint64_t window, uint64_t camera, eng_pose pose, eng_lens lens, eng_viewport rect)
{
    if (!(rect.x >= 0 && rect.y >= 0 && rect.width > 0 && rect.height > 0
          && rect.x + rect.width <= 1 && rect.y + rect.height <= 1))
        eng_error("View rectangle must be nonempty and inside the normalized Window");
    if (!(lens.fov > 0 && lens.fov < 180 && lens.near > 0 && lens.far > lens.near && isfinite(lens.far))
        || !eng_finite_vec(pose.position))
        eng_error("Camera3d needs finite parameters, 0 < fov_y_degrees < 180 and 0 < near < far");
    eng_views = eng_reserve(eng_views, &eng_view_capacity, eng_view_count + 1, sizeof(*eng_views));
    eng_views[eng_view_count++] = (eng_view){.window = window, .camera = camera,
        .transform = pose, .lens = lens, .rect = rect};
}

static int eng_instance_order(const void *left, const void *right)
{
    const eng_instance *a = left, *b = right;
    if (a->mesh != b->mesh)
        return (a->mesh > b->mesh) - (a->mesh < b->mesh);
    return (a->layers > b->layers) - (a->layers < b->layers);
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

static void eng_finish_meshes(void)
{
    if (eng_unsorted)
        qsort(eng_instances, eng_instance_count, sizeof(*eng_instances), eng_instance_order);
    eng_batch_count = 0;
    for (size_t i = 0; i < eng_instance_count;) {
        const uint64_t mask = eng_instances[i].layers;
        const uint8_t mesh = eng_instances[i].mesh;
        const size_t start = i++;
        while (i < eng_instance_count && eng_instances[i].mesh == mesh && eng_instances[i].layers == mask)
            ++i;
        eng_batches = eng_reserve(eng_batches, &eng_batch_capacity, eng_batch_count + 1, sizeof(*eng_batches));
        eng_batches[eng_batch_count++] = (eng_batch){(uint32_t)start, (uint32_t)(i - start), mask, mesh};
    }
    eng_upload = true;
}

static void eng_finish_views(void)
{
    if (eng_view_count > 1)
        qsort(eng_views, eng_view_count, sizeof(*eng_views), eng_view_order);
}

static void eng_update_lighting(void)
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
        if (light) {
            view->uniforms.light_direction[0] = light->direction.x;
            view->uniforms.light_direction[1] = light->direction.y;
            view->uniforms.light_direction[2] = light->direction.z;
            view->uniforms.light_direction[3] = 0.25f;
            memcpy(view->uniforms.light_color, light->color, sizeof(light->color));
        } else {
            memset(view->uniforms.light_color, 0, sizeof(view->uniforms.light_color));
            view->uniforms.light_direction[3] = 1;
        }
    }
}

static void eng_view_matrix(eng_view *view, uint32_t width, uint32_t height)
{
    if (view->width == width && view->height == height)
        return;
    view->width = width;
    view->height = height;
    float rotation[16];
    eng_rotation_matrix(view->transform.rotation, rotation);
    const eng_vec p = view->transform.position;
    const float a = 1 / tanf(view->lens.fov * (3.14159265358979323846f / 360));
    const float b = a * (float)height / (float)width;
    const float f = view->lens.far / (view->lens.near - view->lens.far);
    float *matrix = view->uniforms.matrix;
    for (int i = 0; i < 3; ++i) {
        matrix[4*i] = b * rotation[i];
        matrix[4*i + 1] = a * rotation[i + 4];
        matrix[4*i + 2] = f * rotation[i + 8];
        matrix[4*i + 3] = -rotation[i + 8];
    }
    matrix[12] = -(matrix[0]*p.x + matrix[4]*p.y + matrix[8]*p.z);
    matrix[13] = -(matrix[1]*p.x + matrix[5]*p.y + matrix[9]*p.z);
    matrix[14] = -(matrix[2]*p.x + matrix[6]*p.y + matrix[10]*p.z) + f * view->lens.near;
    matrix[15] = -(matrix[3]*p.x + matrix[7]*p.y + matrix[11]*p.z);
}

static SDL_GPUShader *eng_shader(SDL_GPUShaderStage stage, const unsigned char *code, size_t size)
{
    SDL_GPUShaderCreateInfo info = {
        .code_size = size, .code = code, .entrypoint = "main", .format = SDL_GPU_SHADERFORMAT_SPIRV,
        .stage = stage, .num_uniform_buffers = 1
    };
    SDL_GPUShader *shader = SDL_CreateGPUShader(eng_device, &info);
    if (!shader)
        eng_sdl_error("cannot create engine shader");
    return shader;
}

static SDL_GPUGraphicsPipeline *eng_get_pipeline(SDL_GPUTextureFormat format)
{
    for (size_t i = 0; i < eng_pipeline_count; ++i)
        if (eng_pipelines[i].format == format)
            return eng_pipelines[i].handle;
    SDL_GPUShader *vertex = eng_shader(SDL_GPU_SHADERSTAGE_VERTEX, eng_vertex_shader, sizeof(eng_vertex_shader));
    SDL_GPUShader *fragment = eng_shader(SDL_GPU_SHADERSTAGE_FRAGMENT, eng_fragment_shader, sizeof(eng_fragment_shader));
    const SDL_GPUVertexBufferDescription buffers[] = {
        {.slot = 0, .pitch = sizeof(eng_gpu_instance), .input_rate = SDL_GPU_VERTEXINPUTRATE_INSTANCE},
        {.slot = 1, .pitch = sizeof(eng_vertices[0]), .input_rate = SDL_GPU_VERTEXINPUTRATE_VERTEX}
    };
    SDL_GPUVertexAttribute attributes[7];
    for (uint32_t i = 0; i < 5; ++i)
        attributes[i] = (SDL_GPUVertexAttribute){i, 0, SDL_GPU_VERTEXELEMENTFORMAT_FLOAT4, i * 16};
    attributes[5] = (SDL_GPUVertexAttribute){5, 1, SDL_GPU_VERTEXELEMENTFORMAT_FLOAT3, 0};
    attributes[6] = (SDL_GPUVertexAttribute){6, 1, SDL_GPU_VERTEXELEMENTFORMAT_FLOAT3, 3 * sizeof(float)};
    const SDL_GPUColorTargetDescription color = {.format = format};
    const SDL_GPUGraphicsPipelineCreateInfo info = {
        .vertex_shader = vertex, .fragment_shader = fragment,
        .vertex_input_state = {buffers, 2, attributes, 7},
        .primitive_type = SDL_GPU_PRIMITIVETYPE_TRIANGLELIST,
        .depth_stencil_state = {.enable_depth_test = true, .enable_depth_write = true,
            .compare_op = SDL_GPU_COMPAREOP_LESS_OR_EQUAL},
        .target_info = {.color_target_descriptions = &color, .num_color_targets = 1,
            .has_depth_stencil_target = true, .depth_stencil_format = SDL_GPU_TEXTUREFORMAT_D32_FLOAT}
    };
    SDL_GPUGraphicsPipeline *pipeline = SDL_CreateGPUGraphicsPipeline(eng_device, &info);
    SDL_ReleaseGPUShader(eng_device, vertex);
    SDL_ReleaseGPUShader(eng_device, fragment);
    if (!pipeline)
        eng_sdl_error("cannot create engine graphics pipeline");
    eng_pipelines = eng_reserve(eng_pipelines, &eng_pipeline_capacity, eng_pipeline_count + 1,
                                sizeof(*eng_pipelines));
    eng_pipelines[eng_pipeline_count++] = (eng_pipeline){format, pipeline};
    return pipeline;
}

static void eng_upload_meshes(SDL_GPUCommandBuffer *commands)
{
    const uint32_t vertex_size = sizeof(eng_vertices);
    const uint32_t index_size = sizeof(eng_indices);
    eng_vertices_gpu = SDL_CreateGPUBuffer(eng_device, &(SDL_GPUBufferCreateInfo){
        .usage = SDL_GPU_BUFFERUSAGE_VERTEX, .size = vertex_size
    });
    eng_indices_gpu = SDL_CreateGPUBuffer(eng_device, &(SDL_GPUBufferCreateInfo){
        .usage = SDL_GPU_BUFFERUSAGE_INDEX, .size = index_size
    });
    SDL_GPUTransferBuffer *transfer = SDL_CreateGPUTransferBuffer(eng_device, &(SDL_GPUTransferBufferCreateInfo){
        .usage = SDL_GPU_TRANSFERBUFFERUSAGE_UPLOAD, .size = vertex_size + index_size
    });
    if (!eng_vertices_gpu || !eng_indices_gpu || !transfer)
        eng_sdl_error("cannot allocate mesh buffers");
    unsigned char *data = SDL_MapGPUTransferBuffer(eng_device, transfer, false);
    if (!data)
        eng_sdl_error("cannot map mesh upload buffer");
    memcpy(data, eng_vertices, vertex_size);
    memcpy(data + vertex_size, eng_indices, index_size);
    SDL_UnmapGPUTransferBuffer(eng_device, transfer);

    SDL_GPUCopyPass *pass = SDL_BeginGPUCopyPass(commands);
    SDL_UploadToGPUBuffer(pass, &(SDL_GPUTransferBufferLocation){transfer, 0},
        &(SDL_GPUBufferRegion){eng_vertices_gpu, 0, vertex_size}, false);
    SDL_UploadToGPUBuffer(pass, &(SDL_GPUTransferBufferLocation){transfer, vertex_size},
        &(SDL_GPUBufferRegion){eng_indices_gpu, 0, index_size}, false);
    SDL_EndGPUCopyPass(pass);
    SDL_ReleaseGPUTransferBuffer(eng_device, transfer);
}

static void eng_upload_instances(SDL_GPUCommandBuffer *commands)
{
    const uint32_t size = (uint32_t)((eng_instance_count + 1) * sizeof(eng_gpu_instance));
    if (size > eng_gpu_capacity) {
        if (eng_instances_gpu)
            SDL_ReleaseGPUBuffer(eng_device, eng_instances_gpu);
        if (eng_upload_buffer)
            SDL_ReleaseGPUTransferBuffer(eng_device, eng_upload_buffer);
        eng_gpu_capacity = size <= UINT32_MAX / 2 ? size * 2 : size;
        eng_instances_gpu = SDL_CreateGPUBuffer(eng_device, &(SDL_GPUBufferCreateInfo){
            .usage = SDL_GPU_BUFFERUSAGE_VERTEX, .size = eng_gpu_capacity
        });
        eng_upload_buffer = SDL_CreateGPUTransferBuffer(eng_device, &(SDL_GPUTransferBufferCreateInfo){
            .usage = SDL_GPU_TRANSFERBUFFERUSAGE_UPLOAD, .size = eng_gpu_capacity
        });
        if (!eng_instances_gpu || !eng_upload_buffer)
            eng_sdl_error("cannot allocate instance buffers");
    }
    eng_gpu_instance *upload = SDL_MapGPUTransferBuffer(eng_device, eng_upload_buffer, true);
    if (!upload)
        eng_sdl_error("cannot map instance upload buffer");
    upload[0] = (eng_gpu_instance){0};
    for (size_t i = 0; i < eng_instance_count; ++i)
        upload[i + 1] = eng_instances[i].gpu;
    SDL_UnmapGPUTransferBuffer(eng_device, eng_upload_buffer);
    SDL_GPUCopyPass *pass = SDL_BeginGPUCopyPass(commands);
    SDL_UploadToGPUBuffer(pass, &(SDL_GPUTransferBufferLocation){eng_upload_buffer, 0},
        &(SDL_GPUBufferRegion){eng_instances_gpu, 0, size}, true);
    SDL_EndGPUCopyPass(pass);
    eng_upload = false;
}

static SDL_GPUTexture *eng_depth(eng_window *window, uint32_t width, uint32_t height)
{
    if (window->depth && window->depth_width == width && window->depth_height == height)
        return window->depth;
    if (window->depth)
        SDL_ReleaseGPUTexture(eng_device, window->depth);
    window->depth = SDL_CreateGPUTexture(eng_device, &(SDL_GPUTextureCreateInfo){
        .type = SDL_GPU_TEXTURETYPE_2D, .format = SDL_GPU_TEXTUREFORMAT_D32_FLOAT,
        .usage = SDL_GPU_TEXTUREUSAGE_DEPTH_STENCIL_TARGET, .width = width, .height = height,
        .layer_count_or_depth = 1, .num_levels = 1
    });
    if (!window->depth)
        eng_sdl_error("cannot allocate Window depth texture");
    window->depth_width = width;
    window->depth_height = height;
    return window->depth;
}

static bool eng_render_window(SDL_GPUCommandBuffer *commands, eng_window *window)
{
    if (SDL_GetWindowFlags(window->native) & SDL_WINDOW_MINIMIZED)
        return false;
    SDL_GPUTexture *surface;
    uint32_t width, height;
    if (!SDL_AcquireGPUSwapchainTexture(commands, window->native, &surface, &width, &height))
        eng_sdl_error("cannot acquire Window swapchain texture");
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
    SDL_EndGPURenderPass(SDL_BeginGPURenderPass(commands, &target, 1, NULL));
    target.load_op = SDL_GPU_LOADOP_LOAD;

    size_t first = 0, end = eng_view_count;
    while (first < end) {
        const size_t middle = first + (end - first) / 2;
        if (eng_views[middle].window < window->id)
            first = middle + 1;
        else
            end = middle;
    }
    bool past_view = false;
    for (size_t i = first; i < eng_view_count && eng_views[i].window == window->id; ++i) {
        eng_view *view = &eng_views[i];
        const eng_viewport rect = view->rect;
        const uint32_t x = (uint32_t)((double)rect.x * width);
        const uint32_t y = (uint32_t)((double)rect.y * height);
        const uint32_t w = (uint32_t)((double)(rect.x + rect.width) * width) - x;
        const uint32_t h = (uint32_t)((double)(rect.y + rect.height) * height) - y;
        if (!w || !h)
            continue;
        eng_view_matrix(view, w, h);
        SDL_GPUDepthStencilTargetInfo depth = {
            .texture = eng_depth(window, width, height), .clear_depth = 1,
            .load_op = SDL_GPU_LOADOP_CLEAR, .store_op = SDL_GPU_STOREOP_DONT_CARE,
            .stencil_load_op = SDL_GPU_LOADOP_DONT_CARE, .stencil_store_op = SDL_GPU_STOREOP_DONT_CARE,
            .cycle = !past_view
        };
        SDL_GPURenderPass *pass = SDL_BeginGPURenderPass(commands, &target, 1, &depth);
        SDL_BindGPUGraphicsPipeline(pass, eng_get_pipeline(format));
        SDL_BindGPUVertexBuffers(pass, 1, &(SDL_GPUBufferBinding){eng_vertices_gpu, 0}, 1);
        SDL_BindGPUIndexBuffer(pass, &(SDL_GPUBufferBinding){eng_indices_gpu, 0}, SDL_GPU_INDEXELEMENTSIZE_16BIT);
        SDL_SetGPUViewport(pass, &(SDL_GPUViewport){(float)x, (float)y, (float)w, (float)h, 0, 1});
        SDL_SetGPUScissor(pass, &(SDL_Rect){(int)x, (int)y, (int)w, (int)h});
        SDL_PushGPUFragmentUniformData(commands, 0, (float[4]){encode, 0, 0, 0}, 16);
        if (past_view) {
            eng_uniforms background = {.background = {red, green, blue, 1}};
            SDL_PushGPUVertexUniformData(commands, 0, &background, sizeof(background));
            SDL_BindGPUVertexBuffers(pass, 0, &(SDL_GPUBufferBinding){eng_instances_gpu, 0}, 1);
            SDL_DrawGPUPrimitives(pass, 3, 1, 0, 0);
        }
        SDL_PushGPUVertexUniformData(commands, 0, &view->uniforms, sizeof(view->uniforms));
        for (size_t j = 0; j < eng_batch_count; ++j) {
            const eng_batch batch = eng_batches[j];
            if (batch.layers & rect.layers) {
                SDL_BindGPUVertexBuffers(pass, 0, &(SDL_GPUBufferBinding){
                    eng_instances_gpu, (batch.start + 1) * sizeof(eng_gpu_instance)
                }, 1);
                SDL_DrawGPUIndexedPrimitives(pass, eng_mesh_ranges[batch.mesh].count, batch.count,
                    eng_mesh_ranges[batch.mesh].first, 0, 0);
            }
        }
        SDL_EndGPURenderPass(pass);
        past_view = true;
    }
    return true;
}

static void eng_present(void)
{
    if (eng_virtual || !eng_device)
        return;
    size_t first = 0;
    while (first < eng_window_count
           && (SDL_GetWindowFlags(eng_windows[first].native) & SDL_WINDOW_MINIMIZED))
        ++first;
    if (first == eng_window_count)
        return;
    SDL_GPUCommandBuffer *commands = SDL_AcquireGPUCommandBuffer(eng_device);
    if (!commands)
        eng_sdl_error("cannot acquire GPU command buffer");
    bool submit = eng_upload;
    if (!eng_vertices_gpu) {
        eng_upload_meshes(commands);
        submit = true;
    }
    if (eng_upload)
        eng_upload_instances(commands);
    for (size_t i = first; i < eng_window_count; ++i)
        submit |= eng_render_window(commands, &eng_windows[i]);
    if (submit && !SDL_SubmitGPUCommandBuffer(commands))
        eng_sdl_error("cannot submit Window render passes");
    if (!submit && !SDL_CancelGPUCommandBuffer(commands))
        eng_sdl_error("cannot cancel an empty GPU command buffer");
}

static void eng_shutdown(void)
{
    for (size_t i = 0; i < eng_window_count; ++i)
        eng_destroy_window(&eng_windows[i]);
    if (eng_device) {
        for (size_t i = 0; i < eng_pipeline_count; ++i)
            SDL_ReleaseGPUGraphicsPipeline(eng_device, eng_pipelines[i].handle);
        if (eng_instances_gpu)
            SDL_ReleaseGPUBuffer(eng_device, eng_instances_gpu);
        if (eng_upload_buffer)
            SDL_ReleaseGPUTransferBuffer(eng_device, eng_upload_buffer);
        if (eng_vertices_gpu)
            SDL_ReleaseGPUBuffer(eng_device, eng_vertices_gpu);
        if (eng_indices_gpu)
            SDL_ReleaseGPUBuffer(eng_device, eng_indices_gpu);
        SDL_DestroyGPUDevice(eng_device);
    }
    if (eng_video)
        SDL_QuitSubSystem(SDL_INIT_VIDEO);
    free(eng_windows);
#if ENG_HIERARCHY && !ENG_FIXED_NODES
    free(eng_nodes);
    free(eng_updates);
#endif
    free(eng_instances);
    free(eng_batches);
    free(eng_lights);
    free(eng_views);
    free(eng_pipelines);
}
