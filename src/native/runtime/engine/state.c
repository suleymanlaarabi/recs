// Tables shared by the simulation and the renderer, errors and canvases.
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
// What the keys of the editor asked for, as `ui_command` tells it.
static uint32_t eng_edit_key;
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
    bool overlay;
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
// The view being drawn has at least one and a half pixels per logical one.
static bool eng_dense;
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
