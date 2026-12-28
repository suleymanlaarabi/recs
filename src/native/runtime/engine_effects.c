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

// What the visibility shaders read about a camera. See engine_cull.glsl.
typedef struct {
    float matrix[16], extent[4], lens[4];
    uint32_t count, orthographic, occlusion, first;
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

static int eng_candidate_order(const void *first, const void *second)
{
    const eng_light_candidate *a = first, *b = second;
    if (a->light.priority != b->light.priority)
        return a->light.priority > b->light.priority ? -1 : 1;
    if (a->score != b->score)
        return a->score > b->score ? -1 : 1;
    if (a->light.compact != b->light.compact)
        return a->light.compact ? 1 : -1;
    return (a->light.id > b->light.id) - (a->light.id < b->light.id);
}

static int eng_light_depth_order(const void *first, const void *second)
{
    const eng_light_candidate *a = first, *b = second;
    return a->near != b->near ? (a->near > b->near) - (a->near < b->near) : eng_candidate_order(a, b);
}

static void eng_offer_light(eng_light_selection *selection, eng_light_candidate candidate)
{
    eng_light_candidate *heap = selection->candidates;
    unsigned index;
    if (selection->count < ENG_VIEW_LIGHTS) {
        index = selection->count++;
        while (index && eng_candidate_order(&candidate, &heap[(index - 1) / 2]) > 0) {
            heap[index] = heap[(index - 1) / 2];
            index = (index - 1) / 2;
        }
    } else {
        if (eng_candidate_order(&candidate, &heap[0]) >= 0)
            return;
        index = 0;
        while (index * 2 + 1 < selection->count) {
            unsigned child = index * 2 + 1;
            if (child + 1 < selection->count && eng_candidate_order(&heap[child], &heap[child + 1]) < 0)
                ++child;
            if (eng_candidate_order(&candidate, &heap[child]) >= 0)
                break;
            heap[index] = heap[child];
            index = child;
        }
    }
    heap[index] = candidate;
}

static unsigned eng_tile_edge(double ndc, unsigned pixels)
{
    const double position = fmin(1, fmax(0, ndc * 0.5 + 0.5)) * pixels;
    const unsigned last = (pixels - 1) / ENG_TILE;
    const unsigned tile = (unsigned)position / ENG_TILE;
    return tile < last ? tile : last;
}

static void eng_light_axis(double axis, double depth, double radius_squared, double projection,
    unsigned pixels, unsigned *low, unsigned *high)
{
    // The projected extrema are the slopes of the two tangents to the sphere.
    const double denominator = depth * depth - radius_squared;
    const double center = axis * depth;
    const double span = sqrt(radius_squared * (denominator + axis * axis));
    const double scale = projection / denominator;
    *low = eng_tile_edge((center - span) * scale, pixels);
    *high = eng_tile_edge((center + span) * scale, pixels);
}

static eng_light_rect eng_light_tiles(const eng_view *view, const eng_frustum *frustum, eng_local_light light)
{
    double x = (double)light.position.x - frustum->origin.x;
    double y = (double)light.position.y - frustum->origin.y;
    double z = (double)light.position.z - frustum->origin.z;
    double radius = light.range;
    if (light.angle > 0) {
        // Bound the spot's spherical sector with a sphere shifted down its axis.
        const double cosine = light.outer_cos;
        const double shift = radius * (cosine >= 0.7071067811865476 ? 0.5 / cosine : cosine);
        radius = cosine >= 0.7071067811865476 ? shift : radius * sqrt(1 - cosine * cosine);
        radius *= 1.00001;
        x += light.direction.x * shift;
        y += light.direction.y * shift;
        z += light.direction.z * shift;
    }

    eng_light_rect rect = {.right = (view->width - 1) / ENG_TILE, .bottom = (view->height - 1) / ENG_TILE};
    const float *m = frustum->matrix;
    const double depth = -(m[8]*x + m[9]*y + m[10]*z);
    if (depth - radius > view->lens.near) {
        const double right = m[0]*x + m[1]*y + m[2]*z;
        const double down = -(m[4]*x + m[5]*y + m[6]*z);
        eng_light_axis(right, depth, radius * radius, view->focal_x, view->width, &rect.left, &rect.right);
        eng_light_axis(down, depth, radius * radius, view->focal_y, view->height, &rect.top, &rect.bottom);
    }
    return rect;
}

static void eng_consider_light(eng_light_selection *selection, eng_local_light light)
{
    const eng_view *view = selection->view;
    const eng_frustum *frustum = selection->frustum;
    const eng_vec p = light.position;
    const double radius = light.range;
    light.layers &= view->rect.layers;
    if (!light.layers || !light.energy
        || eng_visible_depth(frustum, p.x, p.y, p.z, light.range) < 0)
        return;

    const double x = (double)p.x - frustum->origin.x;
    const double y = (double)p.y - frustum->origin.y;
    const double z = (double)p.z - frustum->origin.z;
    eng_offer_light(selection, (eng_light_candidate){
        .light = light,
        .score = light.energy * fmin(1, radius * radius / fmax(1e-12, x*x + y*y + z*z)),
    });
}

static void eng_consider_cell_lights(void *context, eng_pose parent, uint32_t row)
{
    eng_light_selection *selection = context;
    const eng_set *set = selection->set;
    float rotation[16];
    eng_rotation_matrix(parent.rotation, rotation);
    for (uint32_t i = set->first_light; i < set->last_light; ++i) {
        eng_local_light light = eng_scene.light_leaves[i];
        if (!light.energy || !(light.layers & selection->view->rect.layers))
            continue;
        light.id = ((uint64_t)i << 32) | row;
        light.compact = true;
        const float x = parent.scale.x * light.position.x;
        const float y = parent.scale.y * light.position.y;
        const float z = parent.scale.z * light.position.z;
        light.position = (eng_vec){
            parent.position.x + rotation[0]*x + rotation[4]*y + rotation[8]*z,
            parent.position.y + rotation[1]*x + rotation[5]*y + rotation[9]*z,
            parent.position.z + rotation[2]*x + rotation[6]*y + rotation[10]*z,
        };
        if (light.angle > 0) {
            const eng_vec d = light.direction;
            light.direction = (eng_vec){
                rotation[0]*d.x + rotation[4]*d.y + rotation[8]*d.z,
                rotation[1]*d.x + rotation[5]*d.y + rotation[9]*d.z,
                rotation[2]*d.x + rotation[6]*d.y + rotation[10]*d.z,
            };
        }
        eng_consider_light(selection, light);
    }
}

static void eng_collect_lights(eng_light_selection *selection)
{
    for (size_t i = 0; i < eng_local_count; ++i)
        eng_consider_light(selection, eng_local_lights[i]);
    for (size_t i = 0; i < eng_scene.set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        if (!(set->light_layers & selection->view->rect.layers))
            continue;
        selection->set = set;
        eng_cell_cull cull = {
            .frustum = selection->frustum, .set = set,
            .radius = set->light_radius, .light_range = set->light_range,
            .visit = eng_consider_cell_lights, .context = selection,
        };
        eng_cull_cells(&cull);
    }
}

static void eng_release_view_lights(eng_view_lights *local)
{
    gpu_retire(&local->tiles);
    gpu_retire(&local->lights);
}

static unsigned eng_prepare_local(const eng_view *view, eng_view_lights *local)
{
    if (local->version == eng_local_version && local->layers == view->rect.layers
        && local->width == view->width && local->height == view->height
        && !memcmp(local->matrix, view->uniforms.matrix, sizeof(local->matrix)))
        return local->count;
    local->version = eng_local_version;
    local->layers = view->rect.layers;
    local->width = view->width;
    local->height = view->height;
    memcpy(local->matrix, view->uniforms.matrix, sizeof(local->matrix));

    const eng_frustum frustum = eng_view_frustum(view);
    eng_light_selection selection = {.view = view, .frustum = &frustum};
    eng_collect_lights(&selection);
    local->count = selection.count;
    local->beam_count = 0;
    if (ENG_EFFECTS & 2) {
    local->spot_count = 0;
    }
    if (!selection.count)
        return 0;
    qsort(selection.candidates, selection.count, sizeof(*selection.candidates), eng_candidate_order);
    const uint32_t columns = (view->width - 1) / ENG_TILE + 1;
    const uint32_t rows = (view->height - 1) / ENG_TILE + 1;
    const uint32_t words = (selection.count - 1) / 32 + 1;
    const uint64_t bytes = (ENG_LIGHT_HEADER + (uint64_t)columns * rows * words) * sizeof(uint32_t);
    if (bytes > UINT32_MAX)
        eng_error("view light tiles exceed GPU buffer capacity");
    local->columns = columns;
    // Beams and shadow maps go to the best lights, before sorting by depth.
    const float *m = frustum.matrix;
    float nearest = FLT_MAX, farthest = 0;
    for (unsigned i = 0; i < selection.count; ++i) {
        eng_light_candidate *candidate = &selection.candidates[i];
        const eng_local_light light = candidate->light;
        if (light.volume > 0 && local->beam_count < 4)
            local->beams[local->beam_count++] = light;
        candidate->slot = -1;
        if (ENG_EFFECTS & 2) {
        if (light.shadows && light.angle > 0 && light.range * 0.005f > 0
            && local->spot_count < 2) {
            candidate->slot = (float)(2 + local->spot_count);
            local->spots[local->spot_count++] = light;
        }
        }
        const float depth = -(m[8]*(light.position.x - frustum.origin.x)
            + m[9]*(light.position.y - frustum.origin.y) + m[10]*(light.position.z - frustum.origin.z));
        candidate->near = fminf(fmaxf(depth - light.range, 0), view->lens.far);
        candidate->far = fminf(fmaxf(depth + light.range, 0), view->lens.far);
        nearest = fminf(nearest, candidate->near);
        farthest = fmaxf(farthest, candidate->far);
    }
    qsort(selection.candidates, selection.count, sizeof(*selection.candidates), eng_light_depth_order);
    // Tile construction reads and updates entries many times. Mapped
    // memory may be write-combined and is used only for the final copy.
    eng_tile_scratch = eng_reserve(eng_tile_scratch, &eng_tile_scratch_capacity,
                                  (size_t)bytes / sizeof(*eng_tile_scratch), sizeof(*eng_tile_scratch));
    uint32_t *tiles = eng_tile_scratch;
    memset(tiles, 0, (size_t)bytes);
    const float scale = (ENG_LIGHT_BINS - 1) / fmaxf(farthest - nearest, 1e-6f);
    tiles[0] = words;
    memcpy(&tiles[1], &scale, sizeof(scale));
    memcpy(&tiles[2], &nearest, sizeof(nearest));
    uint32_t *bins = tiles + 3, *masks = tiles + ENG_LIGHT_HEADER;
    for (unsigned bin = 0; bin < ENG_LIGHT_BINS; ++bin)
        bins[bin] = 1; // First light in the low half, last in the high half: empty.
    eng_gpu_light *records = gpu_rewrite(&local->lights, selection.count * sizeof(*records));
    for (unsigned i = 0; i < selection.count; ++i) {
        const eng_light_candidate *candidate = &selection.candidates[i];
        const eng_local_light light = candidate->light;
        // The slack covers the rounding of the depth interpolated per pixel.
        const unsigned first = (unsigned)fmaxf((candidate->near - nearest) * scale - 0.05f, 0);
        const unsigned last = (unsigned)fminf((candidate->far - nearest) * scale + 0.05f, ENG_LIGHT_BINS - 1);
        for (unsigned bin = first; bin <= last; ++bin)
            bins[bin] = (bins[bin] == 1 ? i : bins[bin] & 0xffff) | i << 16;
        const eng_light_rect rect = eng_light_tiles(view, &frustum, light);
        for (unsigned y = rect.top; y <= rect.bottom; ++y) {
            uint32_t *mask = masks + words * ((size_t)y * columns + rect.left) + i / 32;
            for (unsigned x = rect.left; x <= rect.right; ++x, mask += words)
                *mask |= UINT32_C(1) << (i % 32);
        }
        const double radius = light.range;
        records[i] = (eng_gpu_light){
            {light.position.x, light.position.y, light.position.z,
             (float)fmin(1 / (radius * radius), FLT_MAX)},
            {light.color[0], light.color[1], light.color[2], candidate->slot},
            {light.direction.x, light.direction.y, light.direction.z, light.outer_cos},
            {(uint32_t)light.layers, (uint32_t)(light.layers >> 32)},
            light.blend_scale, 0,
        };
    }
    memcpy(gpu_rewrite(&local->tiles, (size_t)bytes), tiles, (size_t)bytes);
    return selection.count;
}

static float eng_effect_dot(eng_vec a, eng_vec b)
{
    return a.x*b.x + a.y*b.y + a.z*b.z;
}

static eng_vec eng_effect_offset(eng_vec p, eng_vec axis, float distance)
{
    return (eng_vec){p.x + axis.x * distance, p.y + axis.y * distance, p.z + axis.z * distance};
}

// Fit an orthographic map around the view cone between two camera distances.
static void eng_sun_projection(const eng_view *view, float near, float far, uint32_t size,
                               eng_frustum *frustum, float *matrix)
{
    const eng_vec sun = view->sun->direction;
    const eng_vec up = fabsf(sun.y) > 0.95f ? (eng_vec){0, 0, 1} : (eng_vec){0, 1, 0};
    eng_rotation_matrix(eng_look_at(sun, (eng_vec){0}, up), frustum->matrix);
    const eng_vec u = {frustum->matrix[0], frustum->matrix[1], frustum->matrix[2]};
    const eng_vec v = {frustum->matrix[4], frustum->matrix[5], frustum->matrix[6]};
    // The smallest enclosing sphere on the view axis has a constant size
    // under rotation, so its snapped texel grid stays fixed in the world.
    const float x_slope = 1 / view->focal_x, y_slope = 1 / view->focal_y;
    const float corner = 1 / sqrtf(1 + x_slope*x_slope + y_slope*y_slope);
    const float middle = fminf((near + far) / (2 * corner), far * corner);
    const float radius = sqrtf(middle*middle - 2*middle*far*corner + far*far);
    // A guard band on each side permits 64/128-texel camera steps.
    // Expand the texture and projection together to preserve texel density.
    const float nominal = size * (16.0f / 17.0f);
    const float texel = 2 * radius * (1 + 4.0f / nominal) / nominal;
    const float half_width = texel * size * 0.5f;
    const float step = texel * (nominal / 16);
    // The depth range cannot scroll. Center it on the camera so that turning
    // never moves it, and let it follow the camera in larger steps.
    const float z_step = step * 8, z_span = (half_width + middle) * 2 + z_step - step;
    float camera[16];
    eng_rotation_matrix(view->transform.rotation, camera);
    const eng_vec camera_back = {camera[8], camera[9], camera[10]};
    const eng_vec center = eng_effect_offset(view->transform.position, camera_back, -middle);
    const float x = roundf(eng_effect_dot(center, u) / step) * step;
    const float y = roundf(eng_effect_dot(center, v) / step) * step;
    const float z = roundf(eng_effect_dot(view->transform.position, sun) / z_step) * z_step + z_span * 0.5f;
    frustum->origin = eng_effect_offset(eng_effect_offset(eng_effect_offset((eng_vec){0}, u, x), v, y), sun, z);
    frustum->half_width = half_width;
    // Depth clamping flattens casters between the sun and the map onto its near plane.
    frustum->near = -FLT_MAX;
    frustum->far = z_span;
    for (unsigned i = 0; i < 3; ++i) {
        matrix[4*i] = frustum->matrix[i] / half_width;
        matrix[4*i + 1] = frustum->matrix[4 + i] / half_width;
        matrix[4*i + 2] = -frustum->matrix[8 + i] / z_span;
        matrix[4*i + 3] = 0;
    }
    matrix[12] = -x / half_width;
    matrix[13] = -y / half_width;
    matrix[14] = z / z_span;
    matrix[15] = 1;
}

static bool eng_shadow_casters_changed(uint64_t version, uint64_t layers, const eng_frustum *frustum)
{
    if (version == eng_caster_version)
        return false;
    if (version + 1 != eng_caster_version || !eng_caster_change_count)
        return true;
    for (size_t i = 0; i < eng_caster_change_count; ++i) {
        const eng_caster_change change = eng_caster_changes[i];
        if ((change.layers & layers) && eng_visible_depth(frustum, change.bounds.x, change.bounds.y,
            change.bounds.z, change.bounds.radius) >= 0)
            return true;
    }
    return false;
}

static void eng_shadow_pass(gpu_image *image, const eng_visibility *visibility, const eng_indirect *indirect,
    const float *matrix, const float *eye, VkRect2D area, bool mirrored, bool load,
    const eng_frustum *movers, float focal, uint64_t layers)
{
    gpu_begin_pass(NULL, 0, &(gpu_target){.image = image, .load = load ? GPU_LOAD : GPU_CLEAR, .clear = {1}, .area = area});
    eng_bind_pipeline(ENG_DEPTH_PASS, false, !mirrored);
    eng_bind_geometry();
    // Keep the vertex uniform layout shared with the geometry pass.
    eng_uniforms uniforms = {0};
    memcpy(uniforms.matrix, matrix, sizeof(uniforms.matrix));
    memcpy(uniforms.eye_or_clear, eye, sizeof(uniforms.eye_or_clear));
    gpu_uniform(GPU_VIEW, &uniforms, sizeof(uniforms));
    eng_draw_view(visibility, ENG_DEPTH_PASS, ENG_WHOLE, !mirrored);
    if (indirect) eng_draw_indirect(indirect, ENG_DEPTH_PASS, ENG_WHOLE);
    // An image kept for its still casters leaves these out.
    if (movers && eng_scene.dynamic) eng_draw_dynamics(movers, focal, ENG_DEPTH_PASS, layers, true);
    if (movers) eng_draw_avatars(&visibility->avatars, ENG_AVATAR_DEPTH, UINT64_MAX);
    gpu_end_pass();
}

enum { ENG_SHADOW_GRID = 16 };
typedef struct {
    const eng_shadow_map *map;
    float focal;
    unsigned tile;
    uint32_t rows[ENG_SHADOW_GRID];
} eng_shadow_tiles;

static void eng_mark_shadow_tiles(uint32_t first, uint32_t last, void *context)
{
    enum { grid = ENG_SHADOW_GRID };
    eng_shadow_tiles *tiles = context;
    const float *m = tiles->map->matrix;
    uint32_t rows[grid] = {0};
    for (uint32_t i = first; i < last; ++i) {
        const eng_caster_change change = eng_caster_changes[i];
        if (!(change.layers & tiles->map->layers)) continue;
        const eng_bounds b = change.bounds;
        const float x = (1 + m[0]*b.x + m[4]*b.y + m[8]*b.z + m[12]) * (grid / 2);
        const float y = (1 - m[1]*b.x - m[5]*b.y - m[9]*b.z - m[13]) * (grid / 2);
        const float r = (b.radius * tiles->focal + 2) / tiles->tile;
        if (x+r < 0 || y+r < 0 || x-r >= grid || y-r >= grid) continue;
        const unsigned lo = (unsigned)fmaxf(0, x-r), hi = (unsigned)fminf(grid-1, x+r);
        const uint32_t mask = (2u << hi) - (1u << lo);
        for (unsigned j = (unsigned)fmaxf(0, y-r); j < grid && j <= y+r; ++j)
            rows[j] |= mask;
    }
    for (unsigned j = 0; j < grid; ++j)
        if (rows[j]) __atomic_fetch_or(&tiles->rows[j], rows[j], __ATOMIC_RELAXED);
}

// Restore the union of old and new caster footprints before drawing movers.
// Adjacent tiles share a copy. A changed projection or missed revision needs
// the whole base image, as do dense changes where splitting loses bandwidth.
static void eng_restore_shadow(eng_shadow_map *map, uint32_t size, float focal, bool incremental)
{
    enum { grid = ENG_SHADOW_GRID };
    const unsigned tile = size / grid;
    eng_shadow_tiles tiles = {.map = map, .focal = focal, .tile = tile};
    uint32_t *rows = tiles.rows;
    if (incremental) {
        recs_parallel_range(eng_mark_shadow_tiles, 0, (uint32_t)eng_caster_change_count, 2048, &tiles);
        unsigned touched = 0;
        for (unsigned j = 0; j < grid; ++j) touched += __builtin_popcount(rows[j]);
        if (touched > grid * grid / 2) incremental = false;
    }
    // Disjoint rectangles of tiles. Every one covers at least one tile.
    VkImageCopy regions[grid * grid];
    uint32_t count = 0;
    if (!incremental)
        for (unsigned j = 0; j < grid; ++j) rows[j] = (1u << grid) - 1;
    for (unsigned j = 0; j < grid; ++j) {
        while (rows[j]) {
            const unsigned start = __builtin_ctz(rows[j]);
            const unsigned width = __builtin_ctz(~(rows[j] >> start));
            const uint32_t mask = ((1u << width) - 1) << start;
            unsigned end = j;
            while (end < grid && (rows[end] & mask) == mask) rows[end++] &= ~mask;
            const VkImageSubresourceLayers layer = {VK_IMAGE_ASPECT_DEPTH_BIT, 0, 0, 1};
            const VkOffset3D offset = {(int32_t)(start*tile), (int32_t)(j*tile), 0};
            regions[count++] = (VkImageCopy){layer, offset, layer, offset, {width*tile, (end-j)*tile, 1}};
        }
    }
    if (!count) return;
    gpu_transition(map->stationary, GPU_COPY_SOURCE, false);
    gpu_transition(map->texture, GPU_COPY_TARGET, !incremental);
    gpu_flush_barriers();
    vkCmdCopyImage(gpu.commands, map->stationary->handle, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                   map->texture->handle, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, count, regions);
}

// The sun map moves by whole texels. Keep the part of the stationary image that
// is still inside and draw only the bands that enter. False when little is left.
static bool eng_scroll_shadow(eng_shadow_map *map, const float *previous, const eng_sight *sight, const float *eye, uint32_t size)
{
    const float *matrix = map->matrix;
    if (!sight->orthographic || memcmp(previous, matrix, 12 * sizeof(float)) || previous[14] != matrix[14]) return false;
    const float moved_x = (matrix[12] - previous[12]) * size * 0.5f, moved_y = (previous[13] - matrix[13]) * size * 0.5f;
    if (fabsf(moved_x) > size / 4 || fabsf(moved_y) > size / 4) return false;
    const int32_t x = (int32_t)lroundf(moved_x), y = (int32_t)lroundf(moved_y), side = (int32_t)size;
    const int32_t left = SDL_max(x, 0), top = SDL_max(y, 0);
    const uint32_t width = (uint32_t)(side - abs(x)), height = (uint32_t)(side - abs(y));
    gpu_transition(map->stationary, GPU_COPY_SOURCE, false);
    gpu_transition(map->texture, GPU_COPY_TARGET, true);
    gpu_flush_barriers();
    const VkImageSubresourceLayers layer = {VK_IMAGE_ASPECT_DEPTH_BIT, 0, 0, 1};
    vkCmdCopyImage(gpu.commands, map->stationary->handle, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                   map->texture->handle, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1,
                   &(VkImageCopy){layer, {left - x, top - y, 0}, layer, {left, top, 0}, {width, height, 1}});
    gpu_image *image = map->texture;
    map->texture = map->stationary;
    map->stationary = image;
    // A full-height band, then what remains of the other one.
    const VkRect2D bands[] = {
        {{x > 0 ? 0 : (int32_t)width, 0}, {(uint32_t)abs(x), size}},
        {{left, y > 0 ? 0 : (int32_t)height}, {width, (uint32_t)abs(y)}},
    };
    for (unsigned i = 0; i < 2; ++i) {
        const VkRect2D band = bands[i];
        if (!band.extent.width || !band.extent.height) continue;
        // Select what the band can see, as if it were the whole map.
        const float zoom_x = (float)size / band.extent.width, zoom_y = (float)size / band.extent.height;
        const float center_x = (2 * band.offset.x + band.extent.width) / (float)size - 1;
        const float center_y = 1 - (2 * band.offset.y + band.extent.height) / (float)size;
        eng_sight part = *sight;
        for (unsigned j = 0; j < 4; ++j) {
            part.matrix[4*j] *= zoom_x;
            part.matrix[4*j + 1] *= zoom_y;
        }
        part.matrix[12] -= center_x * zoom_x;
        part.matrix[13] -= center_y * zoom_y;
        part.extent[0] = band.extent.width;
        part.extent[1] = band.extent.height;
        part.extent[2] *= fmaxf(zoom_x, zoom_y);
        eng_select_rows(&map->indirect, part, map->layers, map->mirrored, false, true);
        GPU_MARK(shadow_cull);
        eng_shadow_pass(image, &map->visibility, &map->indirect, matrix, eye, band, map->mirrored, false, NULL, 0, 0);
        GPU_MARK(shadow_draw);
    }
    return true;
}

static gpu_image *eng_new_shadow(uint32_t size)
{
    return gpu_new_image(VK_FORMAT_D16_UNORM, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT
        | VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT, size, size);
}

static void eng_render_shadow(eng_shadow_map *map, const eng_frustum *frustum,
    const float *matrix, float focal, uint64_t layers, uint32_t size, bool mirrored, bool indirect)
{
    const eng_sight sight = eng_shadow_sight(frustum, matrix, focal, size);
    // Boxes face the sun, or the position of a spot.
    const float *axes = frustum->matrix;
    const eng_vec from = frustum->origin;
    const float *eye = frustum->half_width > 0 ? (float[]){axes[8], axes[9], axes[10], 0} : (float[]){from.x, from.y, from.z, 1};
    const bool aligned = map->texture && map->layers == layers && map->mirrored == mirrored
        && !memcmp(map->matrix, matrix, sizeof(map->matrix));
    // Animated avatars change the image every frame.
    const bool crowd = eng_scene.model_count && eng_cull_avatars(&map->visibility.avatars, frustum, focal, layers, true);
    const bool stale = crowd || map->crowd || map->dynamics != eng_dynamic_version;
    const bool similar = indirect && map->stationary && map->stationary_version == eng_stationary_version
        && map->layers == layers && map->mirrored == mirrored;
    float previous[16];
    memcpy(previous, map->matrix, sizeof(previous));
    map->crowd = crowd;
    map->dynamics = eng_dynamic_version;
    if (aligned && !stale && !eng_shadow_casters_changed(map->geometry, layers, frustum)) {
        map->geometry = eng_caster_version;
        return;
    }
    if (!map->texture)
        map->texture = eng_new_shadow(size);
    memcpy(map->matrix, matrix, sizeof(map->matrix));
    map->layers = layers;
    const bool incremental = ENG_HIERARCHY && !stale && aligned && map->stationary
        && map->stationary_version == eng_stationary_version
        && map->geometry + 1 == eng_caster_version && eng_caster_change_count;
    map->geometry = eng_caster_version;
    map->mirrored = mirrored;
    eng_selection selection = ENG_SHADOW_ALL;
    if (ENG_HIERARCHY) {
    // Build a second depth image only after a sun projection has settled.
    // Copy before drawing movers so hardware depth testing and PCF stay exact.
    if ((aligned || map->stationary) && size >= 1024 && eng_mobile_count < eng_instance_count / 2
        && (eng_mobile_count || (crowd && eng_instance_count >= 4096))) {
        if (!aligned || !map->stationary || map->stationary_version != eng_stationary_version) {
            if (!map->stationary)
                map->stationary = eng_new_shadow(size);
            eng_cull_geometry(frustum, focal, layers, &map->visibility, indirect ? ENG_SHADOW_GROUPS : ENG_STATIONARY);
            if (!similar || !eng_scroll_shadow(map, previous, &sight, eye, size)) {
                if (indirect) eng_select_rows(&map->indirect, sight, layers, mirrored, false, true);
                GPU_MARK(shadow_cull);
                eng_shadow_pass(map->stationary, &map->visibility, indirect ? &map->indirect : NULL, matrix, eye,
                                (VkRect2D){0}, mirrored, false, NULL, 0, 0);
            }
            map->stationary_version = eng_stationary_version;
        }
        eng_restore_shadow(map, size, focal, incremental);
        GPU_MARK(shadow_draw);
        selection = ENG_MOBILE;
    } else {
        map->stationary_version = 0;
    }
    }
    if (indirect) {
        // Only cells the program evaluates are left to the CPU. They never move.
        map->visibility.draw_count = 0;
        if (selection != ENG_MOBILE)
            eng_cull_geometry(frustum, focal, layers, &map->visibility, ENG_SHADOW_GROUPS);
        eng_select_rows(&map->indirect, sight, layers, mirrored, true, selection != ENG_MOBILE);
    } else
        eng_cull_geometry(frustum, focal, layers, &map->visibility, selection);
    GPU_MARK(shadow_cull);
    eng_shadow_pass(map->texture, &map->visibility, indirect ? &map->indirect : NULL, matrix, eye,
                    (VkRect2D){0}, mirrored, selection == ENG_MOBILE, frustum, focal, layers);
    GPU_MARK(shadow_draw);
}

static bool eng_prepare_shadows(const eng_view *view,
                                eng_effect_view *effects, bool mirrored)
{
    eng_shadow_uniforms *shadow = &effects->shadow;
    memset(shadow->enabled, 0, sizeof(shadow->enabled));
    if (view->sun && view->sun->shadows && view->lens.near < view->sun->shadow_distance) {
        const float limit = fminf(view->lens.far, view->sun->shadow_distance);
        const float split = limit * 0.25f;
        const float starts[] = {view->lens.near, fmaxf(view->lens.near, split * 0.9f)};
        const float ends[] = {split, limit};
        const uint64_t layers = view->rect.layers & view->sun->layers;
        for (unsigned i = 0; i < 2; ++i) {
            if (ends[i] <= starts[i])
                continue;
            const uint32_t size = i == 0 ? 1088 : 2176;
            eng_frustum frustum = {0};
            eng_sun_projection(view, starts[i], ends[i], size, &frustum, shadow->matrices[i]);
            eng_render_shadow(&effects->maps[i], &frustum, shadow->matrices[i],
                              size / (2 * frustum.half_width), layers, size, mirrored, effects->fixed.indirect_view);
            shadow->enabled[i] = 1;
            shadow->world_texels[i] = 2 * frustum.half_width / size;
        }
        shadow->camera_position[0] = view->transform.position.x;
        shadow->camera_position[1] = view->transform.position.y;
        shadow->camera_position[2] = view->transform.position.z;
        shadow->limits[0] = split;
        shadow->limits[1] = limit;
    }
    if (ENG_EFFECTS & 1) {
    for (unsigned i = 0; i < effects->local.spot_count; ++i) {
        const eng_local_light *light = &effects->local.spots[i];
        const float near = light->range * 0.005f;
        const eng_vec direction = light->direction;
        const eng_vec up = fabsf(direction.y) > 0.95f ? (eng_vec){0, 0, 1} : (eng_vec){0, 1, 0};
        const eng_quat rotation = eng_look_at((eng_vec){0}, direction, up);
        eng_view next = {
            .transform = {light->position, rotation, {1, 1, 1}},
            .lens = {fminf(179.9f, fmaxf(0.1f, light->angle)), near, light->range},
        };
        if (near <= 0)
            continue;
        eng_view_matrix(&next, 512, 512, false);
        const eng_frustum frustum = eng_view_frustum(&next);
        const unsigned slot = i + 2;
        memcpy(shadow->matrices[slot], next.uniforms.matrix, sizeof(next.uniforms.matrix));
        eng_render_shadow(&effects->maps[slot], &frustum, shadow->matrices[slot],
                          next.focal_y * 256, light->layers, 512, mirrored, effects->fixed.indirect_view);
        shadow->enabled[slot] = 1;
        shadow->world_texels[slot] = 2 / (512 * next.focal_y);
    }
    }
    const bool active = shadow->enabled[0] + shadow->enabled[1] + shadow->enabled[2] + shadow->enabled[3] > 0;
    for (unsigned i = 0; i < 4; ++i)
        if (shadow->enabled[i] > 0)
            gpu_transition(effects->maps[i].texture, GPU_SAMPLED, false);
    return active;
}

#if ENG_BLOOM_LAYOUT
static void eng_release_glow(eng_glow_targets *glow)
{
    gpu_retire_image(&glow->scene);
    gpu_retire_image(&glow->depth);
    gpu_retire_image(&glow->emission);
    gpu_retire_image(&glow->quarter);
    gpu_retire_image(&glow->eighth);
    gpu_retire_image(&glow->scratch);
}

static void eng_prepare_glow(eng_glow_targets *glow, uint32_t width, uint32_t height)
{
    if (glow->width == width && glow->height == height)
        return;
    eng_release_glow(glow);
    const VkImageUsageFlags color = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
    const VkFormat format = gpu.glow_format;
    *glow = (eng_glow_targets){
        .width = width, .height = height,
        .scene = gpu_new_image(ENG_SCENE_FORMAT, color, width, height),
        .depth = gpu_new_image(gpu.depth_format, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, width, height),
        .emission = gpu_new_image(format, color, width, height),
        .quarter = gpu_new_image(format, color, (width + 3) / 4, (height + 3) / 4),
        .eighth = gpu_new_image(format, color, (width + 7) / 8, (height + 7) / 8),
        .scratch = gpu_new_image(format, color, (width + 7) / 8, (height + 7) / 8),
    };
}
#endif

// One depth-clipped additive pass per view. Reuse the tiled light bounds.
static void eng_beams(gpu_target target, gpu_image *depth, const eng_view *view, const eng_view_lights *local,
    uint32_t x, uint32_t y, bool encode, bool offscreen)
{
    if (!local->beam_count) return;
    target.load = GPU_LOAD;
    gpu_transition(depth, GPU_SAMPLED, false);
    gpu_begin_pass(&target, 1, NULL);
    eng_bind_pipeline(ENG_BEAM, offscreen, false);
    gpu_bind_image(GPU_TEXTURE, depth);
    const int w = view->width, h = view->height;
    gpu_viewport(x, y, view->width, view->height);
    const eng_frustum f = eng_view_frustum(view);
    const float *m = f.matrix;
    for (unsigned i=0; i<local->beam_count; ++i) {
        const eng_local_light l = local->beams[i];
        const eng_light_rect rect = eng_light_tiles(view, &f, l);
        const int left = rect.left*ENG_TILE, top = rect.top*ENG_TILE;
        const int right = SDL_min(w,(int)(rect.right+1)*ENG_TILE);
        const int bottom = SDL_min(h,(int)(rect.bottom+1)*ENG_TILE);
        if (right <= left || bottom <= top) continue;
        gpu_scissor(x+left, y+top, right-left, bottom-top);
        const float data[] = {
            m[0]/view->focal_x,m[1]/view->focal_x,m[2]/view->focal_x,view->lens.near,
            m[4]/view->focal_y,m[5]/view->focal_y,m[6]/view->focal_y,view->lens.far,
            -m[8],-m[9],-m[10],0,
            f.origin.x-l.position.x,f.origin.y-l.position.y,f.origin.z-l.position.z,l.range,
            l.direction.x,l.direction.y,l.direction.z,l.outer_cos,
            l.color[0]*l.volume,l.color[1]*l.volume,l.color[2]*l.volume,encode,
            x,y,1.f/w,1.f/h
        };
        gpu_uniform(GPU_OUTPUT, data, sizeof(data));
        gpu_draw(3, 1);
    }
    gpu_end_pass();
}

// Draw the whole of `target` from up to two images.
static void eng_contact_pass(gpu_image *target, unsigned pipeline, gpu_image *first, gpu_image *second)
{
    gpu_transition(first, GPU_SAMPLED, false);
    if (second) gpu_transition(second, GPU_SAMPLED, false);
    gpu_begin_pass(&(gpu_target){.image = target, .load = GPU_OVERWRITE}, 1, NULL);
    eng_bind_pipeline(pipeline, false, false);
    gpu_bind_image(GPU_TEXTURE, first);
    if (second) gpu_bind_image(GPU_TEXTURE_2, second);
    gpu_draw(3, 1);
    gpu_end_pass();
}

// Darken the opaque scene where near solids hide the light.
static void eng_contact_view(const gpu_target *color, gpu_image *depth, const eng_view *view, eng_effect_view *effects,
    uint32_t x, uint32_t y, bool encode, bool offscreen)
{
    if (!view->contact) return;
    // The cells keep their share of the view when its pixels get smaller.
    const uint32_t step = SDL_clamp((view->height + 225) / 450, 2, 4);
    const uint32_t width = (view->width + step - 1) / step, height = (view->height + step - 1) / step;
    gpu_image **images = effects->contact;
    if (!images[0] || images[0]->width != width || images[0]->height != height)
        for (unsigned i = 0; i < 3; ++i) {
            gpu_retire_image(&images[i]);
            images[i] = gpu_new_image(i ? VK_FORMAT_R16G16_SFLOAT : VK_FORMAT_R16_SFLOAT,
                                      VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, width, height);
        }
    const float data[16] = {
        view->contact->radius, view->contact->strength, view->lens.near, view->lens.far,
        1 / view->focal_x, 1 / view->focal_y, view->focal_y * view->height * 0.5f, encode,
        x, y, 1.0f / view->width, 1.0f / view->height, step};
    gpu_uniform(GPU_CAMERA, data, sizeof(data));
    eng_contact_pass(images[0], ENG_CONTACT_DEPTH, depth, NULL);
    eng_contact_pass(images[1], ENG_CONTACT_LIGHT, depth, images[0]);
    eng_contact_pass(images[2], ENG_CONTACT_SMOOTH, depth, images[1]);
    gpu_transition(images[2], GPU_SAMPLED, false);
    gpu_target target = *color;
    target.load = GPU_LOAD;
    gpu_begin_pass(&target, 1, NULL);
    eng_bind_pipeline(ENG_CONTACT_APPLY, offscreen, false);
    gpu_bind_image(GPU_TEXTURE, depth);
    gpu_bind_image(GPU_TEXTURE_2, images[2]);
    gpu_viewport(x, y, view->width, view->height);
    gpu_scissor(x, y, view->width, view->height);
    gpu_draw(3, 1);
    gpu_end_pass();
}

// Blend the fog of a view over the opaque scene and its background, and leave
// its uniform bound for the surfaces and beams that follow.
static void eng_fog_view(const gpu_target *colors, unsigned count, gpu_image *depth, const eng_view *view,
    uint32_t x, uint32_t y, bool encode, bool offscreen)
{
    const eng_fog *fog = view->fog;
    float data[28] = {0};
    if (fog) {
        float m[16];
        eng_rotation_matrix(view->transform.rotation, m);
        const eng_vec p = view->transform.position;
        const float a = 1 / view->focal_x, b = 1 / view->focal_y;
        memcpy(data, (float[28]){
            fog->color[0], fog->color[1], fog->color[2], fog->density,
            fog->base, fog->falloff, encode, 0,
            p.x, p.y, p.z, 0,
            m[0]*a, m[1]*a, m[2]*a, view->lens.near,
            m[4]*b, m[5]*b, m[6]*b, view->lens.far,
            -m[8], -m[9], -m[10], 0,
            x, y, 1.0f / view->width, 1.0f / view->height}, sizeof(data));
    }
    gpu_uniform(GPU_CAMERA, data, sizeof(data));
    if (!fog) return;
    gpu_target targets[2];
    for (unsigned i = 0; i < count; ++i) {
        targets[i] = colors[i];
        targets[i].load = GPU_LOAD;
    }
    gpu_transition(depth, GPU_SAMPLED, false);
    gpu_begin_pass(targets, count, NULL);
    eng_bind_pipeline(ENG_FOG_PASS, offscreen, false);
    gpu_bind_image(GPU_TEXTURE, depth);
    gpu_viewport(x, y, view->width, view->height);
    gpu_scissor(x, y, view->width, view->height);
    gpu_draw(3, 1);
    gpu_end_pass();
}

static void eng_release_effects(eng_effect_view *effects)
{
    if (!effects)
        return;
    for (unsigned i = 0; i < 3; ++i) gpu_retire_image(&effects->contact[i]);
    if (ENG_EFFECTS & 1) {
    eng_release_view_lights(&effects->local);
    }
    if (ENG_EFFECTS & 2) {
    for (unsigned i = 0; i < 4; ++i) {
        gpu_retire_image(&effects->maps[i].texture);
        gpu_retire_image(&effects->maps[i].stationary);
        eng_release_visibility(&effects->maps[i].visibility);
        eng_release_indirect(&effects->maps[i].indirect);
    }
    }
#if ENG_BLOOM_LAYOUT
    eng_release_glow(&effects->glow);
    if (ENG_PERSISTENT) {
    eng_release_static_view(&effects->fixed);
    }
#endif
    free(effects);
}

static eng_effect_view *eng_view_effects(eng_visibility *visibility, const eng_view *view)
{
    if (visibility->effects && (visibility->effects->window != view->window
                               || visibility->effects->camera != view->camera)) {
        eng_release_effects(visibility->effects);
        visibility->effects = NULL;
    }
    if (!visibility->effects) {
        visibility->effects = malloc(sizeof(*visibility->effects));
        if (!visibility->effects)
            eng_error("cannot allocate view effects");
        *visibility->effects = (eng_effect_view){.window = view->window, .camera = view->camera};
    }
    return visibility->effects;
}

static unsigned eng_prepare_effects(const eng_view *view,
    const eng_visibility *visibility, eng_effect_view *effects, bool mirrored)
{
    unsigned features = 0;
    if (ENG_EFFECTS & 1) {
    if (eng_prepare_local(view, &effects->local))
        features |= ENG_LOCAL_LIGHTS;
    GPU_MARK(lights);
    }
    if (ENG_EFFECTS & 2) {
    if (eng_prepare_shadows(view, effects, mirrored))
        features |= ENG_SHADOWS;
    }
#if ENG_BLOOM_LAYOUT
    if (visibility->has_bloom || (eng_scene.dynamic && eng_dynamics_glow(view)))
        features |= ENG_BLOOM;
#endif
    return features;
}

static void eng_bind_effects(const eng_view *view,
    const eng_effect_view *effects, unsigned features, uint32_t x, uint32_t y, bool encode)
{
    float output[24] = {encode, 0, (float)x, (float)y};
    if (ENG_EFFECTS & 1) {
    if (features & ENG_LOCAL_LIGHTS) {
        const eng_view_lights *local = &effects->local;
        output[1] = (float)local->columns;
        gpu_bind(GPU_TILES, local->tiles);
        gpu_bind(GPU_LIGHTS, local->lights);
    }
    }
    if (ENG_EFFECTS & 2) {
    if (features & ENG_SHADOWS) {
        const gpu_image *fallback = NULL;
        for (unsigned i = 0; i < 4 && !fallback; ++i)
            if (effects->shadow.enabled[i] > 0)
                fallback = effects->maps[i].texture;
        for (unsigned i = 0; i < 4; ++i)
            gpu_bind_image(GPU_SHADOW_MAPS + i, effects->shadow.enabled[i] > 0 ? effects->maps[i].texture : fallback);
        gpu_uniform(GPU_SHADOWS, &effects->shadow, sizeof(effects->shadow));
    }
    }
    if (eng_scene.model_count || eng_scene.surface_count || (features & (ENG_LOCAL_LIGHTS | ENG_SHADOWS))) {
        memcpy(output + 4, view->uniforms.light_direction, sizeof(view->uniforms.light_direction));
        memcpy(output + 8, view->uniforms.light_color, sizeof(view->uniforms.light_color));
        memcpy(output + 12, view->uniforms.ambient_sky, 2 * sizeof(view->uniforms.ambient_sky));
        memcpy(output + 20, view->uniforms.eye_or_clear, 3 * sizeof(float));
        output[23] = eng_paint_time;
        gpu_uniform(GPU_OUTPUT, output, sizeof(output));
    } else {
        gpu_uniform(GPU_OUTPUT, output, 4 * sizeof(*output));
    }
}

/* Persistent geometry. */

/* Surface rendering. */
#if ENG_BLOOM_LAYOUT
static void eng_post(const gpu_target *target, gpu_image *const *sources, unsigned count, unsigned mode,
    uint32_t x, uint32_t y, uint32_t width, uint32_t height, float dx, float dy, bool encode)
{
    for (unsigned i = 0; i < count; ++i)
        gpu_transition(sources[i], GPU_SAMPLED, false);
    gpu_begin_pass(target, 1, NULL);
    eng_bind_pipeline(mode, false, false);
    for (unsigned i = 0; i < count; ++i)
        gpu_bind_image(GPU_TEXTURE + i, sources[i]);
    gpu_viewport(x, y, width, height);
    gpu_scissor(x, y, width, height);
    const float constants[8] = {1.0f / width, 1.0f / height, (float)x, (float)y, dx, dy, encode, 0};
    gpu_uniform(GPU_OUTPUT, constants, sizeof(constants));
    gpu_draw(3, 1);
    gpu_end_pass();
}

static void eng_filter_glow(gpu_image *target, gpu_image *source, unsigned mode, float dx, float dy)
{
    eng_post(&(gpu_target){.image = target, .load = GPU_OVERWRITE}, &source, 1, mode,
             0, 0, target->width, target->height, dx, dy, false);
}

static void eng_render_bloom_view(const gpu_target *surface, const eng_view *view,
    const eng_visibility *visibility, eng_effect_view *effects, unsigned features,
    uint32_t x, uint32_t y, uint32_t width, uint32_t height, const float *clear, bool mirrored, bool encode)
{
    eng_glow_targets *glow = &effects->glow;
    eng_prepare_glow(glow, width, height);
    const gpu_target targets[] = {
        {.image = glow->scene, .load = GPU_CLEAR, .clear = {clear[0], clear[1], clear[2], 1}},
        {.image = glow->emission, .load = GPU_CLEAR},
    };
    // While the camera moves, start from the depth that selected the rows.
    const bool primed = ENG_PERSISTENT && effects->fixed.indirect_view && !effects->fixed.active;
    gpu_target depth = {.image = primed ? effects->fixed.depth : glow->depth,
                        .load = primed ? GPU_LOAD : GPU_CLEAR, .transient = true};
    if (ENG_EFFECTS & 1) {
    if (effects->local.beam_count) depth.transient = false;
    }
    if (ENG_EFFECTS & 56) {
    if (eng_has_surfaces()) depth.transient = false;
    }
    if (view->fog || view->contact) depth.transient = false;
    if (ENG_PERSISTENT) {
    if (effects->fixed.active) {
        gpu_transition(effects->fixed.surface, GPU_SAMPLED, false);
        gpu_transition(effects->fixed.depth, GPU_SAMPLED, false);
    }
    }
    gpu_begin_pass(targets, 2, &depth);
    if (ENG_PERSISTENT) {
    if (effects->fixed.active)
        eng_relight(view, effects, features);
    }
    eng_bind_geometry();
    eng_bind_effects(view, effects, features, 0, 0, false);
    gpu_uniform(GPU_VIEW, &view->uniforms, sizeof(view->uniforms));
    for (eng_part part = ENG_QUIET; part <= ENG_GLOWING; ++part) {
        const bool quiet = part == ENG_QUIET;
        const unsigned pipeline = quiet ? features & ~ENG_BLOOM : features;
        eng_bind_pipeline(pipeline, quiet, !mirrored);
        if (ENG_PERSISTENT && effects->fixed.indirect_view)
            eng_draw_indirect(&effects->fixed.indirect, pipeline, part);
        eng_draw_view(visibility, pipeline, part, !mirrored);
    }
    if (eng_scene.dynamic) {
        const eng_frustum frustum = eng_view_frustum(view);
        eng_draw_dynamics(&frustum, view->focal_y * view->height * 0.5f, features, view->rect.layers, false);
    }
    eng_draw_avatars(&visibility->avatars, ENG_AVATARS + features, view->rect.layers);
    eng_draw_panels(view,true);
    eng_draw_sheer(features);
    gpu_end_pass();
    GPU_MARK(opaque);
    eng_contact_view(&targets[0], depth.image, view, effects, 0, 0, false, true);
    eng_fog_view(targets, 2, depth.image, view, 0, 0, false, true);
    if (ENG_EFFECTS & 56) {
    eng_surfaces(targets[0], depth.image, view, effects, features, 0, 0, false, true);
    }
    if (ENG_EFFECTS & 1) {
    eng_beams(targets[0], depth.image, view, &effects->local, 0, 0, false, true);
    }
    GPU_MARK(surfaces);
    const uint32_t qw = glow->quarter->width, qh = glow->quarter->height;
    const uint32_t ew = glow->eighth->width, eh = glow->eighth->height;
    eng_filter_glow(glow->quarter, glow->emission, ENG_DOWNSAMPLE, 1.0f / width, 1.0f / height);
    eng_filter_glow(glow->eighth, glow->quarter, ENG_DOWNSAMPLE, 0.5f / qw, 0.5f / qh);
    eng_filter_glow(glow->scratch, glow->eighth, ENG_BLUR, 1.0f / ew, 0);
    eng_filter_glow(glow->eighth, glow->scratch, ENG_BLUR, 0, 1.0f / eh);
    eng_post(surface, (gpu_image *[]){glow->scene, glow->eighth}, 2, ENG_COMPOSITE,
             x, y, width, height, 0, 0, encode);
    GPU_MARK(glow);
}
#endif
