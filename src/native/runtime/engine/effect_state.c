// Types shared by the lighting and the effects of a view.

// A view's light table holds {words per tile, bin scale, bin origin}, one light
// range per depth bin, then one light mask per tile. Lights are sorted by
// depth, so a bin's range and a tile's mask select the lights near a pixel.
enum { ENG_TILE = 32, ENG_VIEW_LIGHTS = 256, ENG_LIGHT_BINS = 256, ENG_LIGHT_HEADER = 3 + ENG_LIGHT_BINS };
static uint32_t *eng_tile_scratch;
static size_t eng_tile_scratch_capacity;

typedef struct {
    float position_range[4], color_slot[4], direction_outer[4];
    uint32_t layers[2];
    float blend_scale;
    uint32_t unused;
} eng_gpu_light;
_Static_assert(sizeof(eng_gpu_light) == 64, "GPU light layout");

typedef struct {
    eng_local_light light;
    double score;
    float near, far, slot;
} eng_light_candidate;

typedef struct { unsigned left, top, right, bottom; } eng_light_rect;

typedef struct {
    gpu_slice tiles, lights;
    unsigned count, columns, beam_count;
    eng_local_light beams[4];
    uint64_t version, layers;
    unsigned width, height;
    float matrix[16];
    eng_local_light spots[2];
    unsigned spot_count;
} eng_view_lights;

// Rows the GPU selects for one view or shadow map. Each batch and each kind of
// leaf owns disjoint worst-case ranges for its levels, so no draw needs an
// indirect first instance and nothing is read back.
// The shaders read the last two fields, by the index of the draw.
typedef struct { VkDrawIndexedIndirectCommand draw; uint32_t boxes, layers[2]; } eng_command;
_Static_assert(sizeof(eng_command) == 32, "DRAW_WORDS in the shaders");
typedef struct {
    uint64_t partition, layers;
    bool mirrored, shadow;
    gpu_slice batches, leaves, visible, commands, list;
    eng_command *reset;
    eng_draw *draws;
    uint32_t draw_count;
} eng_indirect;

// What the visibility shaders read about a camera. See shaders/cull.glsl.
typedef struct {
    float matrix[16], extent[4], lens[4];
    uint32_t count, orthographic, occlusion, first;
    float fineness;
} eng_sight;
static void eng_release_indirect(eng_indirect *d);
static void eng_draw_indirect(const eng_indirect *d, unsigned pipeline, eng_part part);
static eng_sight eng_shadow_sight(const eng_frustum *frustum, const float *matrix, float focal, uint32_t size);
static void eng_select_rows(eng_indirect *d, eng_sight sight, uint64_t layers, bool mirrored, bool moving, bool stationary);

typedef struct {
    gpu_image *texture;
    eng_visibility visibility;
    gpu_image *stationary;
    eng_indirect indirect;
    uint64_t stationary_version;
    bool mirrored;
    float matrix[16];
    uint64_t geometry, layers;
    bool crowd; // avatars are in the image
    uint64_t dynamics; // version of the dynamic meshes in the image
} eng_shadow_map;

typedef struct {
    float matrices[4][16];
    float camera_position[4];
    float limits[4];
    float enabled[4];
    float world_texels[4];
} eng_shadow_uniforms;

#if ENG_BLOOM_LAYOUT
typedef struct {
    gpu_image *scene, *depth, *emission, *quarter, *eighth, *scratch;
    uint32_t width, height;
} eng_glow_targets;
#endif

typedef struct {
    gpu_image *surface, *depth;
    uint64_t partition, layers;
    uint32_t width, height;
    float matrix[16];
    // `active` views reuse their stationary pixels. The GPU selects the rows
    // of `indirect_view` ones.
    bool ready, active, mirrored, indirect_view;
    gpu_slice pyramid, occluders;
    uint32_t occluder_count;
    eng_indirect indirect;
} eng_static_view;
static void eng_release_static_view(eng_static_view *f);

typedef struct eng_effect_view {
    eng_static_view fixed;
    uint64_t window, camera;
    eng_view_lights local;
    eng_shadow_map maps[4];
    eng_shadow_uniforms shadow;
    gpu_image *contact[3]; // Depth, light and smooth light of the contact shadows.
#if ENG_BLOOM_LAYOUT
    eng_glow_targets glow;
#endif
} eng_effect_view;

// Keep only the best visible candidates in a fixed-size min-heap. It avoids
// sorting or storing every visible lamp in a large repeated scene.
typedef struct {
    const eng_view *view;
    const eng_frustum *frustum;
    const eng_set *set;
    eng_light_candidate candidates[ENG_VIEW_LIGHTS];
    unsigned count;
} eng_light_selection;
