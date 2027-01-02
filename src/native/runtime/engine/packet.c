// The boundary between the simulation and the renderer.
//
// The program never touches a render table. Its engine calls append typed
// records to the packet of the current frame. The render thread owns every
// table, replays the packet through the functions that fill them, propagates
// poses and draws. Records hold values and entity handles, no world address.
//
// There are two packets: the simulation writes one while the renderer replays
// the other. `eng_present` hands a packet over once the renderer is idle, so
// the image on screen is never more than one frame older than before. Records
// are deltas and no packet is ever dropped.
#include <pthread.h>
#include <semaphore.h>

typedef struct { char *data; size_t count, capacity; } eng_stream;

// The tree, styles, paints, UI and shapes of dynamic meshes hold changes. Every other section replaces its
// predecessor. Mesh rows are placed once, the last three are kept: a pose that
// moves in the renderer replays them without the simulation.
enum { ENG_TREE, ENG_STYLES, ENG_OVERLAY, ENG_MESHES, ENG_SURFACES, ENG_LAMPS, ENG_VIEWS, ENG_SHAPES, ENG_PAINTS, ENG_SECTIONS };

typedef struct {
    uint64_t id, refresh;
    uint32_t width, height, pixel_width, pixel_height;
    eng_color clear;
    bool invalidated, minimized;
} eng_target_state;

typedef struct {
    eng_stream sections[ENG_SECTIONS];
    unsigned replaced; // sections recorded again, by bit
    // Every window, then every canvas.
    eng_target_state *targets;
    size_t window_count, canvas_count, target_capacity;
    uint64_t simulation, clock;
    bool sampled;
    size_t quads; // one plus the offset of the last run of UI quads
} eng_packet;

static eng_packet eng_packets[2];
static eng_packet *eng_recording = &eng_packets[0];

enum {
    ENG_OP_RESET, ENG_OP_PARENT, ENG_OP_SHOW, ENG_OP_LOCAL, ENG_OP_BURST, ENG_OP_STEP, ENG_OP_STEPPED,
    ENG_OP_COLOR, ENG_OP_BLOOM, ENG_OP_PAINT, ENG_OP_WORLD,
    ENG_OP_RUN, ENG_OP_MESH, ENG_OP_TEXT,
    ENG_OP_WATER, ENG_OP_PARTICLES, ENG_OP_TRAIL, ENG_OP_VOLUME, ENG_OP_SHELTER, ENG_OP_AVATAR, ENG_OP_ANIMATE, ENG_OP_DYNAMIC, ENG_OP_BEND, ENG_OP_OUTLINE,
    ENG_OP_PAGES,
    ENG_OP_LIGHT, ENG_OP_LOCAL_LIGHT, ENG_OP_FOG, ENG_OP_CONTACT,
    ENG_OP_VIEW, ENG_OP_DISPLAY,
};

typedef struct { uint8_t op; } eng_reset_op;
typedef struct { uint8_t op; uint64_t id, parent; } eng_parent_op;
typedef struct { uint8_t op; bool shown; uint64_t id; } eng_show_op;
typedef struct { uint8_t op; uint32_t cadence; uint64_t deadline, period; } eng_step_op;
typedef struct {
    uint8_t op; eng_color color; uint32_t count;
    uint64_t now, layers;
    eng_vec position, velocity, acceleration;
    float spread, life, size, end, opacity;
} eng_burst_op;
typedef struct { uint8_t op; eng_color color; uint64_t id; } eng_color_op;
typedef struct { uint8_t op; eng_bloom bloom; uint64_t id; } eng_bloom_op;
// A row of the table of materials follows it.
typedef struct { uint8_t op; uint64_t id; } eng_paint_op;
// Its words follow it.
typedef struct { uint8_t op; uint32_t at, count; } eng_world_op;
// The rows of a new run follow it. Later passes only name the run.
typedef struct { uint8_t op; bool fresh; eng_mesh_run *run; } eng_run_op;

// A pose ends its record. Programs with a hierarchy leave it out, because the
// renderer owns world poses and finds them by entity.
typedef struct { uint8_t op; bool casts; uint16_t mesh; eng_color color; uint64_t id, layers; eng_bloom bloom; eng_pose pose; } eng_mesh_op;
typedef struct {
    uint8_t op, align; bool casts; eng_color color;
    float size, depth, spacing;
    uint64_t id, layers;
    eng_bloom bloom;
    uint32_t length; // bytes of text, after the record
    eng_pose pose;
} eng_text_op;
typedef struct { uint8_t op; eng_color shallow, deep, foam; uint64_t id, layers; float values[4]; eng_pose pose; } eng_water_op;
typedef struct { uint8_t op; eng_color color; uint64_t id, layers; float values[9]; eng_pose pose; } eng_particles_op;
typedef struct { uint8_t op; eng_color color; bool foam; uint64_t id, layers; float values[4]; eng_pose pose; } eng_trail_op;
typedef struct {
    uint8_t op; bool follow; eng_color color; uint32_t count;
    uint64_t id, layers;
    eng_vec velocity;
    float turbulence, size, stretch, opacity, glow;
    eng_pose pose;
} eng_volume_op;
typedef struct { uint8_t op; uint64_t id, layers; eng_pose pose; } eng_shelter_op;
typedef struct { uint8_t op; eng_color color; uint64_t id, layers; float density, height; eng_pose pose; } eng_fog_op;
typedef struct { uint8_t op; uint64_t id, layers; float radius, strength; } eng_contact_op;
typedef struct { uint8_t op; bool casts; uint32_t model; uint64_t id, layers; eng_pose pose; } eng_avatar_op;
typedef struct { uint8_t op; bool loop; uint32_t clip; uint64_t id; float speed, offset, fade; } eng_animate_op;
typedef struct {
    uint8_t op; eng_color color, sky, ground; bool shadows; int32_t priority;
    uint64_t id, layers;
    float intensity, ambient, shadow_distance;
    eng_pose pose;
} eng_light_op;
typedef struct {
    uint8_t op; eng_color color; bool shadows, spot; int32_t priority;
    uint64_t id, layers;
    float intensity, range, angle, volume;
    eng_pose pose;
} eng_local_light_op;
typedef struct { uint8_t op; bool overlay; uint64_t window, camera; eng_lens lens; eng_viewport rect; eng_pose pose; } eng_view_op;
typedef struct { uint8_t op, face; bool interactive; uint64_t id, camera, layers; eng_pose pose; } eng_display_op;

static inline size_t eng_align(size_t bytes) { return (bytes + 7) & ~(size_t)7; }
#define ENG_POSED(type) eng_align(ENG_HIERARCHY ? offsetof(type, pose) : sizeof(type))

// The address holds until the next record of the same section.
static inline void *eng_append(unsigned section, size_t bytes)
{
    eng_stream *stream = &eng_recording->sections[section];
    const size_t at = stream->count;
    stream->count += eng_align(bytes);
    if (stream->count > stream->capacity)
        stream->data = eng_reserve(stream->data, &stream->capacity, stream->count, 1);
    return stream->data + at;
}

#define ENG_RECORD(section, type, ...) \
    (*(type *)eng_append(section, sizeof(type)) = (type){__VA_ARGS__})
#define ENG_RECORD_POSED(section, type, value, ...) do { \
    type *record = eng_append(section, ENG_POSED(type)); \
    const type fields = {__VA_ARGS__}; \
    memcpy(record, &fields, offsetof(type, pose)); \
    if (!ENG_HIERARCHY) memcpy(&record->pose, value, sizeof(eng_pose)); \
} while (0)

ENG_API void eng_begin_section(uint8_t section)
{
    eng_recording->replaced |= 1u << section;
#if ENG_UI
    if (section == ENG_VIEWS)
        for (size_t i = 0; i < eng_canvas_count; ++i) eng_canvases[i].ui_shown = false;
#endif
}

ENG_API void eng_reset_tree(void)
{
    ENG_RECORD(ENG_TREE, eng_reset_op, ENG_OP_RESET);
}

ENG_API void eng_parent(uint64_t id, uint64_t parent)
{
    ENG_RECORD(ENG_TREE, eng_parent_op, ENG_OP_PARENT, id, parent);
}

ENG_API void eng_show(uint64_t id, bool shown)
{
    ENG_RECORD(ENG_TREE, eng_show_op, ENG_OP_SHOW, shown, id);
}

ENG_API void eng_local(uint64_t id, eng_pose pose)
{
    ENG_RECORD(ENG_TREE, eng_local_op, ENG_OP_LOCAL, id, pose);
}

ENG_API void eng_begin_step(uint32_t cadence, uint64_t deadline, uint64_t period)
{
    ENG_RECORD(ENG_TREE, eng_step_op, ENG_OP_STEP, cadence, deadline, period);
}

ENG_API void eng_end_step(void)
{
    ENG_RECORD(ENG_TREE, eng_reset_op, ENG_OP_STEPPED);
}

// The simulation time the frame shows.
ENG_API void eng_set_clock(uint64_t simulation)
{
    eng_recording->clock = simulation;
}

ENG_API void eng_burst(uint64_t now, eng_vec p, uint32_t count, eng_vec v, float spread, eng_vec a, float life,
                       eng_color color, float size, float end, float opacity, uint64_t layers)
{
    ENG_RECORD(ENG_TREE, eng_burst_op, ENG_OP_BURST, color, count, now, layers, p, v, a, spread, life, size, end, opacity);
}

ENG_API void eng_restyle_color(uint64_t id, eng_color color)
{
    ENG_RECORD(ENG_STYLES, eng_color_op, ENG_OP_COLOR, color, id);
}

ENG_API void eng_restyle_bloom(uint64_t id, eng_bloom bloom)
{
    ENG_RECORD(ENG_STYLES, eng_bloom_op, ENG_OP_BLOOM, bloom, id);
}

static float eng_linear(uint8_t value);

ENG_API void eng_forget_paints(void)
{
    ENG_RECORD(ENG_PAINTS, eng_reset_op, ENG_OP_RESET);
}

// The words of a value, by the ranges of `Plan::table` in native/surfaces.rs.
static void eng_words(uint32_t entry, const void *value, uint32_t *out)
{
    const uint32_t *words = eng_scene.surfaces + eng_scene.surfaces[2 * entry], count = eng_scene.surfaces[2 * entry + 1] & INT32_MAX;
    for (uint32_t i = 0; i < count; ++i) {
        const char *at = (const char *)value + words[i] / 8;
        float linear;
        // The kinds of `Word::code` in surface.rs.
        switch (words[i] % 8) {
        case 0: memcpy(&out[i], at, 4); break;
        case 1: out[i] = *(const uint8_t *)at; break;
        case 2: out[i] = *(const uint16_t *)at; break;
        case 3: out[i] = (uint32_t)*(const int8_t *)at; break;
        case 4: out[i] = (uint32_t)*(const int16_t *)at; break;
        default: linear = eng_linear(*(const uint8_t *)at); memcpy(&out[i], &linear, 4);
        }
    }
}

// A resource field that surfaces read, at its words of the row zero.
ENG_API void eng_world(uint32_t entry, uint32_t at, const void *value)
{
    const uint32_t count = eng_scene.surfaces[2 * entry + 1];
    eng_world_op *op = eng_append(ENG_PAINTS, sizeof(*op) + count * sizeof(uint32_t));
    *op = (eng_world_op){ENG_OP_WORLD, at, count};
    eng_words(entry, value, (uint32_t *)(op + 1));
}

ENG_API void eng_paint(uint64_t id, uint32_t surface, const void *component)
{
    const size_t bytes = eng_scene.material_stride * sizeof(uint32_t);
    eng_paint_op *op = eng_append(ENG_PAINTS, sizeof(*op) + bytes);
    *op = (eng_paint_op){ENG_OP_PAINT, id};
    uint32_t *out = memset(op + 1, 0, bytes);
    *out++ = surface;
    eng_words(surface, component, out);
}

// True when the renderer already keeps the rows of this run.
ENG_API bool eng_reuse_meshes(eng_mesh_run *run)
{
    const bool sent = run->sent;
    run->sent = true;
    ENG_RECORD(ENG_MESHES, eng_run_op, ENG_OP_RUN, !sent, run);
    return sent;
}

ENG_API void eng_add_mesh(uint64_t id, const eng_pose *pose, eng_color color, uint64_t layers, uint16_t mesh,
                          eng_bloom bloom, bool casts)
{
    if (!layers) return;
    ENG_RECORD_POSED(ENG_MESHES, eng_mesh_op, pose, ENG_OP_MESH, casts, mesh, color, id, layers, bloom);
}

ENG_API void eng_add_text(uint64_t id, const eng_pose *pose, const char *text, size_t length, float size, float depth,
                          eng_color color, uint8_t align, float spacing, uint64_t layers, eng_bloom bloom, bool casts)
{
    if (length > UINT32_MAX) eng_error("Text3d is too long");
    ENG_RECORD_POSED(ENG_MESHES, eng_text_op, pose, ENG_OP_TEXT, align, casts, color, size, depth, spacing,
                     id, layers, bloom, (uint32_t)length);
    if (length) memcpy(eng_append(ENG_MESHES, length), text, length);
}

ENG_API void eng_add_water(uint64_t id, eng_pose pose, uint64_t layers, eng_color shallow, eng_color deep, eng_color foam,
                           float a, float b, float c, float d)
{
    ENG_RECORD_POSED(ENG_SURFACES, eng_water_op, &pose, ENG_OP_WATER, shallow, deep, foam, id, layers, {a, b, c, d});
}

ENG_API void eng_add_particles(uint64_t id, eng_pose pose, uint64_t layers, eng_color color, float a, float b, float c,
                               float d, float e, float f, float g, float h, float i)
{
    ENG_RECORD_POSED(ENG_SURFACES, eng_particles_op, &pose, ENG_OP_PARTICLES, color, id, layers, {a, b, c, d, e, f, g, h, i});
}

ENG_API void eng_add_trail(uint64_t id, eng_pose pose, uint64_t layers, eng_color color, float a, float b, float c,
                           float d, bool foam)
{
    ENG_RECORD_POSED(ENG_SURFACES, eng_trail_op, &pose, ENG_OP_TRAIL, color, foam, id, layers, {a, b, c, d});
}

ENG_API void eng_add_volume(uint64_t id, eng_pose pose, uint64_t layers, uint32_t count, eng_vec velocity, float turbulence,
                            float size, float stretch, eng_color color, float opacity, float glow, bool follow)
{
    ENG_RECORD_POSED(ENG_SURFACES, eng_volume_op, &pose, ENG_OP_VOLUME, follow, color, count, id, layers, velocity,
                     turbulence, size, stretch, opacity, glow);
}

ENG_API void eng_add_shelter(uint64_t id, eng_pose pose, uint64_t layers)
{
    ENG_RECORD_POSED(ENG_SURFACES, eng_shelter_op, &pose, ENG_OP_SHELTER, id, layers);
}

ENG_API void eng_add_fog(uint64_t id, eng_pose pose, uint64_t layers, eng_color color, float density, float height)
{
    ENG_RECORD_POSED(ENG_LAMPS, eng_fog_op, &pose, ENG_OP_FOG, color, id, layers, density, height);
}

ENG_API void eng_add_contact(uint64_t id, uint64_t layers, float radius, float strength)
{
    ENG_RECORD(ENG_LAMPS, eng_contact_op, ENG_OP_CONTACT, id, layers, radius, strength);
}

ENG_API void eng_add_avatar(uint64_t id, eng_pose pose, uint64_t layers, uint32_t model, bool casts)
{
    ENG_RECORD_POSED(ENG_SURFACES, eng_avatar_op, &pose, ENG_OP_AVATAR, casts, model, id, layers);
}

ENG_API void eng_animate(uint64_t id, uint32_t clip, float speed, float offset, float fade, bool loop)
{
    ENG_RECORD(ENG_SURFACES, eng_animate_op, ENG_OP_ANIMATE, loop, clip, id, speed, offset, fade);
}

ENG_API void eng_add_light(uint64_t id, eng_pose pose, eng_color color, float intensity, int32_t priority,
                           uint64_t layers, bool shadows, float ambient, float shadow_distance,
                           eng_color sky, eng_color ground)
{
    ENG_RECORD_POSED(ENG_LAMPS, eng_light_op, &pose, ENG_OP_LIGHT, color, sky, ground, shadows, priority, id, layers,
                     intensity, ambient, shadow_distance);
}

ENG_API void eng_add_local_light(uint64_t id, eng_pose pose, eng_color color, float intensity, float range,
                                 int32_t priority, uint64_t layers, float angle, bool shadows, bool spot, float volume)
{
    ENG_RECORD_POSED(ENG_LAMPS, eng_local_light_op, &pose, ENG_OP_LOCAL_LIGHT, color, shadows, spot, priority,
                     id, layers, intensity, range, angle, volume);
}

// Only a canvas that a view or a display shows needs its UI painted.
static void eng_show_canvas(uint64_t camera)
{
#if ENG_UI
    eng_window *canvas = eng_find_canvas(camera);
    if (canvas) canvas->ui_shown = true;
#else
    (void)camera;
#endif
}

ENG_API void eng_add_view(uint64_t window, uint64_t camera, eng_pose pose, eng_lens lens, eng_viewport rect, bool overlay)
{
    if (window != camera) eng_show_canvas(camera);
    ENG_RECORD_POSED(ENG_VIEWS, eng_view_op, &pose, ENG_OP_VIEW, overlay, window, camera, lens, rect);
}

ENG_API void eng_display(uint64_t id, eng_pose pose, uint64_t camera, uint8_t face, bool interactive, uint64_t layers)
{
    eng_show_canvas(camera);
    ENG_RECORD_POSED(ENG_VIEWS, eng_display_op, &pose, ENG_OP_DISPLAY, face, interactive, id, camera, layers);
}

ENG_API void eng_sample_surfaces(uint64_t simulation)
{
    eng_recording->simulation = simulation;
    eng_recording->sampled = true;
}

/* The render thread. */

static pthread_t eng_renderer;
static sem_t eng_ready, eng_done;
static bool eng_threaded, eng_pending, eng_quit;
static pthread_t eng_simulation;
static char eng_failure[1024];

// The simulation thread reports the error when it next needs the renderer, so
// a failing program stops at the same frame on every run.
static __attribute__((noreturn)) void eng_stop_renderer(const char *message)
{
    snprintf(eng_failure, sizeof(eng_failure), "%s", message);
    sem_post(&eng_done);
    for (;;) pause();
}

// After this call and until the next `eng_present`, render state belongs to
// the simulation thread.
static void eng_wait_renderer(void)
{
    if (!eng_pending) return;
    while (sem_wait(&eng_done)) {}
    eng_pending = false;
    if (eng_failure[0]) recs_fail("R030", "engine", eng_failure);
}

// A failing simulation exits while the renderer may be inside the driver. Let
// it finish before the driver's own exit handlers run. A failing worker cannot
// wait: the renderer may be waiting for it.
static void eng_park_renderer(void)
{
    if (!pthread_equal(pthread_self(), eng_simulation) || !eng_pending) return;
    struct timespec limit;
    clock_gettime(CLOCK_REALTIME, &limit);
    limit.tv_sec += 2;
    while (sem_timedwait(&eng_done, &limit) && errno == EINTR) {}
    eng_pending = false;
}

static void eng_replay(eng_packet *packet);

static void *eng_render_loop(void *unused)
{
    eng_rendering = true;
    for (eng_packet *packet = &eng_packets[0];; packet = packet == eng_packets ? packet + 1 : eng_packets) {
        while (sem_wait(&eng_ready)) {}
        if (eng_quit) return unused;
        eng_replay(packet);
        sem_post(&eng_done);
    }
}

static void eng_submit_packet(void)
{
    if (!eng_threaded) {
        // Signals stay on the simulation thread, whose waits they interrupt.
        sigset_t all, previous;
        sigfillset(&all);
        sem_init(&eng_ready, 0, 0);
        sem_init(&eng_done, 0, 0);
        pthread_sigmask(SIG_BLOCK, &all, &previous);
        if (pthread_create(&eng_renderer, NULL, eng_render_loop, NULL))
            eng_error("cannot start the render thread");
        pthread_sigmask(SIG_SETMASK, &previous, NULL);
        eng_threaded = true;
        eng_simulation = pthread_self();
        atexit(eng_park_renderer);
    }
    eng_pending = true;
    sem_post(&eng_ready);
    eng_recording = eng_recording == eng_packets ? eng_packets + 1 : eng_packets;
    const size_t shapes_used = eng_recording->sections[ENG_SHAPES].count;
    for (unsigned i = 0; i < ENG_SECTIONS; ++i) eng_recording->sections[i].count = 0;
    eng_recording->replaced = 0;
    // Points of a large mesh cross once: do not keep room for them.
    eng_stream *shapes = &eng_recording->sections[ENG_SHAPES];
    if (shapes->capacity > (1u << 22) && shapes_used < shapes->capacity / 4) {
        free(shapes->data);
        *shapes = (eng_stream){0};
    }
    eng_recording->quads = 0;
    eng_recording->sampled = false;
}

static void eng_join_renderer(void)
{
    eng_wait_renderer();
    if (!eng_threaded) return;
    eng_quit = true;
    sem_post(&eng_ready);
    pthread_join(eng_renderer, NULL);
    eng_threaded = false;
}
