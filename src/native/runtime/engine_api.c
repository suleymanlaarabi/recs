// The boundary between a program and the engine. One translation unit makes
// every symbol static. `recs run` links the same runtime from a prepared object.
#ifdef RECS_SPLIT_ENGINE
#define ENG_API
#define ENG_SHARED extern
#else
#define ENG_API static
#define ENG_SHARED static
#endif

// Levels of detail of a mesh. They match `geometry::LEVELS`.
enum { ENG_LODS = 5 };

typedef struct { uint8_t r, g, b; } eng_color;
typedef struct { eng_color color; float intensity; } eng_bloom;
enum { ENG_LOCAL_LIGHTS = 1, ENG_SHADOWS = 2, ENG_BLOOM = 4, ENG_VISIBLE = 128, ENG_FOGGED = 256, ENG_CONTACTS = 512 };
typedef struct { float fov, near, far; } eng_lens;
typedef struct { float x, y, width, height; int32_t order; uint64_t layers; } eng_viewport;
// `wheel` counts what no control of the interface took.
typedef struct { bool focused; float x, y, dx, dy, wheel; } eng_input;
typedef struct { uint32_t width, height, pixel_width, pixel_height; } eng_size;
typedef struct eng_window eng_window;
typedef struct { uint32_t slot; eng_vec position, scale; } eng_box_edit;

// The record of a changed local pose in a packet.
typedef struct { uint8_t op; uint64_t id; eng_pose pose; } eng_local_op;
_Static_assert(sizeof(eng_local_op) % 8 == 0, "runs of poses are arrays");

// Entity slots are stable between structural publications. Rebuild links
// only after a structural change, then reuse them for local pose updates.
typedef struct {
    eng_pose world;
    uint32_t parent, motion;
} eng_node;
typedef struct {
#if ENG_COMPACT
    uint32_t offset;
#else
    eng_pose local;
#endif
    uint32_t child, sibling;
    uint8_t consumers;
    bool queued;
#if ENG_COMPACT
    uint8_t layout;
#endif
    // Bit 0: the entity hides its branch. Bit 1: it or an ancestor does.
    uint8_t hidden;
} eng_motion;
#if ENG_COMPACT
_Static_assert(sizeof(eng_pose) == 40 && offsetof(eng_pose, scale) == 28 &&
               offsetof(eng_motion, child) == 4 && offsetof(eng_motion, layout) == 14, "local layout");
#endif
_Static_assert(sizeof(eng_node) == 48 && sizeof(eng_motion) == (ENG_COMPACT ? 16 : 52), "node layout");

// Frozen scene loops. A set repeats its template leaves at each root pose.
// Templates and instances share a packed GPU layout. A leaf with zero
// alpha takes the base color and emission of its cell.
typedef struct {
    float position[3];
    uint32_t color_rg;
    float rotation[4];
    float scale[3];
    uint32_t color_ba;
#if ENG_BLOOM_LAYOUT
    uint32_t bloom_rg, bloom_bi, padding[2];
#endif
} eng_item;
_Static_assert(sizeof(eng_item) == (ENG_BLOOM_LAYOUT ? 64 : 48), "GPU item layout");

typedef struct {
    eng_vec position, direction;
    float color[3], range, angle, outer_cos, blend_scale, energy;
    uint64_t id, layers;
    int32_t priority;
    bool shadows, compact; float volume;
} eng_local_light;
typedef struct { uint32_t lo, hi; } eng_index_range;
typedef struct { float lo, hi; } eng_interval;
typedef struct { eng_interval box[3]; float radius; } eng_volume;
typedef struct { uint32_t set, row; } eng_route;
typedef struct { eng_volume volume; uint32_t skip, first, count; } eng_static_node;
_Static_assert(sizeof(eng_static_node) == 40 && offsetof(eng_static_node, skip) == 28, "static tree layout");
_Static_assert(sizeof(eng_route) == 8, "anchor route layout");
_Static_assert(sizeof(eng_volume) == 28 && offsetof(eng_volume, radius) == 24, "volume layout");
typedef struct { uint32_t first, count; uint64_t layers; float radius; uint16_t mesh; bool casts, bloom; } eng_group;
typedef struct {
    uint32_t count, first_group, last_group;
    float radius;
    bool mirrored;
    eng_pose root;
    // Raw f32 columns for the pose fields that change between roots.
    const char *columns[10];
    const uint32_t *anchors;
    uint32_t first_anchor;
    uint64_t layers, caster_layers;
    const eng_static_node *tree;
    const uint32_t *ordinals;
    uint32_t base;
    eng_volume *dynamic;
    uint8_t *dirty;
    uint8_t dimensions;
    const eng_index_range *domain;
    // The program evaluates a root pose into `out`.
    void (*pose)(const uint32_t *index, eng_pose *out);
    void (*bounds)(const uint32_t *lo, const uint32_t *hi, eng_interval *out);
    float max_scale;
    uint32_t first_light, last_light;
    float light_radius, light_range;
    uint64_t light_layers;
} eng_set;
// Indices count from the first vertex of their own mesh level.
typedef struct { uint32_t first, count, vertex; } eng_range;
// Bounds in the space of the mesh. Shapes that fill the unit box have no
// sphere: eng_pose_bounds knows a tighter one.
typedef struct { eng_vec center; float radius; float low[3], high[3]; } eng_shape;
_Static_assert(sizeof(eng_shape) == 40, "mesh table layout");

// Metrics are in line heights from the baseline. Mesh zero draws nothing.
typedef struct { uint32_t code, mesh; float advance, x, y, width, height; } eng_glyph;
_Static_assert(sizeof(eng_glyph) == 28, "glyph layout");

// Compile-time data of one program. Counts are zero for unused parts.
typedef struct {
    const char *vertices, *indices;
    uint32_t vertex_bytes, index_bytes;
    const eng_range (*meshes)[ENG_LODS];
    const eng_shape *shapes;
    const eng_item *leaves;
    const eng_group *groups;
    const eng_local_light *light_leaves;
    const eng_set *sets;
    uint32_t leaf_count, set_count;
    // The whole tree, when no work can change its links.
    const eng_box_edit *boxes;
    uint32_t box_count, node_count;
    eng_node *nodes;
    eng_motion *motion;
    unsigned char *locals;
    const uint32_t *anchor_slots;
    const eng_route *routes;
    uint32_t route_count;
    volatile sig_atomic_t *stop;
    // Runtime configuration, see engine_unit.h.
    uint16_t effects;
    uint8_t input;
    bool hierarchy, anchors, scene_index;
    bool painted; // Some mesh has parts with their own color.
    bool dynamic; // Some entity can hold a MeshData.
    uint32_t ui;
    // The characters Text3d can draw, by ascending code.
    const eng_glyph *glyphs;
    uint32_t glyph_count;
    // Files exported by mz2, end to end.
    const char *models, *animations;
    uint32_t model_count, animation_count;
    uint32_t mesh_count;
    // The surfaces of the program, see src/surface.rs. The table holds where
    // the values of each one start and their number, then every value as its
    // offset in the component times eight plus its kind.
    const uint32_t *surfaces;
    // Rows of `material_stride` words. Row zero is empty, mesh parts name the others.
    const uint32_t *materials;
    // Start and size of each shader: lighting, then box, then stage.
    const uint32_t *shaders, *shader_words;
    // A width, a height and where the pixels start for each picture, then the pixels.
    const uint32_t *textures;
    uint32_t surface_count, material_stride, material_count, texture_count;
    bool surfaces_animated, surfaces_sheer;
} eng_program;

// The program object builds these tables with the same layouts.
_Static_assert(sizeof(eng_program) == 280 && offsetof(eng_program, stop) == 144
               && offsetof(eng_program, ui) == 160, "program layout");
_Static_assert(sizeof(eng_set) == 280 && offsetof(eng_set, columns) == 64
               && offsetof(eng_set, pose) == 232 && offsetof(eng_set, light_layers) == 272, "set layout");
_Static_assert(sizeof(eng_group) == 24 && sizeof(eng_local_light) == 88, "group and light layout");
ENG_SHARED const eng_program eng_scene;
ENG_SHARED bool eng_keep_alive, eng_any_close;
ENG_SHARED unsigned eng_dirty;
ENG_SHARED eng_window *eng_windows;
ENG_SHARED size_t eng_window_count;

ENG_API void eng_start(bool finite, const char *screenshot, const char *input);
ENG_API void eng_capture(void);
ENG_API void eng_shutdown(void);
ENG_API void eng_poll(void);
ENG_API void eng_present(void);
ENG_API void eng_begin_sync(void);
ENG_API void eng_end_sync(void);
ENG_API void eng_set_window(uint64_t id, const char *title, size_t length, uint32_t width,
                            uint32_t height, eng_color clear, bool relative_mouse, bool fullscreen);
ENG_API eng_window *eng_find_window(uint64_t id);
ENG_API bool eng_close_requested(uint64_t id);
ENG_API bool eng_button(const eng_window *window, uint16_t code, uint8_t flag, bool mouse);
ENG_API eng_input eng_get_input(uint64_t id);
ENG_API eng_size eng_get_size(uint64_t id);
// The calls below record the frame for the renderer. With a hierarchy the
// renderer owns world poses, so the pose arguments are ignored.
ENG_API void eng_begin_section(uint8_t section);
ENG_API void eng_burst(uint64_t, eng_vec, uint32_t, eng_vec, float, eng_vec, float, eng_color, float, float, float, uint64_t);
ENG_API void eng_sample_surfaces(uint64_t simulation);
ENG_API void eng_add_water(uint64_t, eng_pose, uint64_t, eng_color, eng_color, eng_color, float, float, float, float);
ENG_API void eng_add_particles(uint64_t, eng_pose, uint64_t, eng_color, float, float, float, float, float, float, float, float, float);
ENG_API void eng_add_volume(uint64_t, eng_pose, uint64_t layers, uint32_t count, eng_vec velocity, float turbulence,
                            float size, float stretch, eng_color, float opacity, float glow, bool follow);
ENG_API void eng_add_shelter(uint64_t, eng_pose, uint64_t layers);
ENG_API void eng_add_contact(uint64_t, uint64_t layers, float radius, float strength);
ENG_API void eng_add_fog(uint64_t, eng_pose, uint64_t layers, eng_color, float density, float height);
ENG_API void eng_add_trail(uint64_t, eng_pose, uint64_t, eng_color, float, float, float, float, bool);
ENG_API void eng_add_avatar(uint64_t, eng_pose, uint64_t layers, uint32_t model, bool casts);
typedef struct eng_mesh_data eng_mesh_data;
typedef struct eng_mesh_bend eng_mesh_bend;
ENG_API void eng_add_dynamic(uint64_t, eng_pose, eng_color, uint64_t layers, eng_bloom, bool casts, eng_mesh_data *);
ENG_API void eng_add_instance(uint64_t, eng_pose, eng_color, uint64_t layers, eng_bloom, bool casts, uint64_t shape);
ENG_API void eng_pose_mesh(uint64_t, const eng_mesh_bend *);
ENG_API void eng_outline_mesh(uint64_t, eng_color, float width, float pixels);
ENG_API void eng_animate(uint64_t, uint32_t clip, float speed, float offset, float fade, bool loop);
typedef struct {
    uint32_t first, count;
    uint16_t mesh;
    // The program sent its rows. The renderer keeps them and their place.
    bool casts, sent;
    size_t instance, caster;
    void *rows;
} eng_mesh_run;
ENG_API bool eng_reuse_meshes(eng_mesh_run *run);
ENG_API void eng_add_mesh(uint64_t id, const eng_pose *transform, eng_color color, uint64_t layers, uint16_t mesh, eng_bloom bloom, bool casts);
ENG_API void eng_add_text(uint64_t id, const eng_pose *transform, const char *text, size_t length, float size,
                          float depth, eng_color color, uint8_t align, float spacing, uint64_t layers,
                          eng_bloom bloom, bool casts);
ENG_API bool eng_tween_color(uint64_t id, eng_color from, eng_color to, double progress);
// Restyle one instance in place.
ENG_API void eng_restyle_color(uint64_t id, eng_color color);
ENG_API void eng_restyle_bloom(uint64_t id, eng_bloom bloom);
// The surface of an entity. A full pass starts by forgetting every one.
ENG_API void eng_forget_paints(void);
ENG_API void eng_paint(uint64_t id, uint32_t surface, const void *component);
// A mesh instance follows its node: propagation records it for patching.
enum { ENG_ANCHOR = 64, ENG_INSTANCE = 128 };
ENG_API void eng_add_light(uint64_t id, eng_pose pose, eng_color color, float intensity,
                           int32_t priority, uint64_t layers, bool shadows, float ambient,
                           float shadow_distance, eng_color sky, eng_color ground);
ENG_API void eng_add_local_light(uint64_t id, eng_pose pose, eng_color color, float intensity,
                                 float range, int32_t priority, uint64_t layers, float angle,
                                 bool shadows, bool spot, float volume);
ENG_API void eng_canvas(uint64_t, uint32_t, uint32_t, uint64_t, eng_color, float);
ENG_API void eng_display(uint64_t, eng_pose, uint64_t, uint8_t, bool, uint64_t);
ENG_API void eng_add_view(uint64_t window, uint64_t camera, eng_pose pose, eng_lens lens, eng_viewport rect);
ENG_API void eng_reset_tree(void);
ENG_API void eng_parent(uint64_t id, uint64_t parent);
ENG_API void eng_local(uint64_t id, eng_pose pose);
// Poses recorded between the two calls belong to one step of a cadence. The
// renderer moves them to their new place over the period that follows it.
ENG_API void eng_begin_step(uint32_t cadence, uint64_t deadline, uint64_t period);
ENG_API void eng_end_step(void);
ENG_API void eng_set_clock(uint64_t simulation);
ENG_API void eng_show(uint64_t id, bool shown);
