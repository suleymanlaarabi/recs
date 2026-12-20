#if ENG_EFFECTS & 1
enum { ENG_TILE = 32, ENG_TILE_LIGHTS = 8, ENG_VIEW_LIGHTS = 256 };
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
} eng_light_candidate;

typedef struct { unsigned left, top, right, bottom; } eng_light_rect;

typedef struct {
    SDL_GPUBuffer *tiles, *lights;
    SDL_GPUTransferBuffer *tile_transfer, *light_transfer;
    uint32_t tile_capacity;
    unsigned count, columns, beam_count;
    eng_local_light beams[4];
    uint64_t version, layers;
    unsigned width, height;
    float matrix[16];
#if ENG_EFFECTS & 2
    eng_local_light spots[2];
    unsigned spot_count;
#endif
} eng_view_lights;
#endif

#if ENG_EFFECTS & 2
typedef struct {
    SDL_GPUTexture *texture;
    eng_visibility visibility;
#if ENG_HIERARCHY
    SDL_GPUTexture *stationary;
    uint64_t stationary_version;
#endif
    bool mirrored;
    float matrix[16];
    uint64_t geometry, layers;
} eng_shadow_map;

typedef struct {
    float matrices[4][16];
    float camera_position[4];
    float limits[4];
    float enabled[4];
    float world_texels[4];
} eng_shadow_uniforms;

static SDL_GPUSampler *eng_shadow_sampler;
#endif

#if ENG_EFFECTS & 4
typedef struct {
    SDL_GPUTexture *scene, *depth, *emission, *quarter, *eighth, *scratch;
    uint32_t width, height;
} eng_glow_targets;

static SDL_GPUSampler *eng_glow_sampler;
#endif

#if ENG_PERSISTENT
typedef struct {
    SDL_GPUTexture *surface, *depth;
    SDL_GPUSampler *nearest;
    uint64_t partition, layers;
    uint32_t width, height;
    float matrix[16];
    bool ready, active, mirrored, indirect_view;
    SDL_GPUComputePipeline *reduce, *cull;
    SDL_GPUBuffer *pyramid, *rows, *visible, *indirect;
    SDL_GPUTransferBuffer *reset;
    eng_draw *draws;
    uint32_t draw_count, count, moving, occluders;
} eng_static_view;
static void eng_release_static_view(eng_static_view *f);
#endif

typedef struct eng_effect_view {
#if ENG_PERSISTENT
    eng_static_view fixed;
#endif
    uint64_t window, camera;
#if ENG_EFFECTS & 1
    eng_view_lights local;
#endif
#if ENG_EFFECTS & 2
    eng_shadow_map maps[4];
    eng_shadow_uniforms shadow;
#endif
#if ENG_EFFECTS & 4
    eng_glow_targets glow;
#endif
} eng_effect_view;

#if ENG_EFFECTS & 1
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
    if (!local->tiles)
        return;
    SDL_ReleaseGPUBuffer(eng_device, local->tiles);
    SDL_ReleaseGPUBuffer(eng_device, local->lights);
    SDL_ReleaseGPUTransferBuffer(eng_device, local->tile_transfer);
    SDL_ReleaseGPUTransferBuffer(eng_device, local->light_transfer);
}

static unsigned eng_prepare_local(SDL_GPUCommandBuffer *commands, const eng_view *view, eng_view_lights *local)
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
#if ENG_EFFECTS & 2
    local->spot_count = 0;
#endif
    if (!selection.count)
        return 0;
    qsort(selection.candidates, selection.count, sizeof(*selection.candidates), eng_candidate_order);
    const uint32_t columns = (view->width - 1) / ENG_TILE + 1;
    const uint32_t rows = (view->height - 1) / ENG_TILE + 1;
    const uint64_t bytes = (uint64_t)columns * rows * (3 * sizeof(uint32_t));
    if (bytes > UINT32_MAX)
        eng_error("view light tiles exceed GPU buffer capacity");
    local->columns = columns;
    if (!local->lights) {
        local->lights = eng_new_buffer(SDL_GPU_BUFFERUSAGE_GRAPHICS_STORAGE_READ, (ENG_VIEW_LIGHTS * sizeof(eng_gpu_light)));
        local->light_transfer = eng_new_transfer((ENG_VIEW_LIGHTS * sizeof(eng_gpu_light)));
    }
    if (local->tile_capacity < bytes) {
        if (local->tiles) {
            SDL_ReleaseGPUBuffer(eng_device, local->tiles);
            SDL_ReleaseGPUTransferBuffer(eng_device, local->tile_transfer);
        }
        local->tile_capacity = (uint32_t)bytes;
        local->tiles = eng_new_buffer(SDL_GPU_BUFFERUSAGE_GRAPHICS_STORAGE_READ, (uint32_t)bytes);
        local->tile_transfer = eng_new_transfer((uint32_t)bytes);
    }

    // Tile construction reads and updates entries many times. Transfer
    // memory may be write-combined and is used only for the final copy.
    eng_tile_scratch = eng_reserve(eng_tile_scratch, &eng_tile_scratch_capacity,
                                  (size_t)bytes / sizeof(*eng_tile_scratch), sizeof(*eng_tile_scratch));
    uint32_t *tiles = eng_tile_scratch;
    memset(tiles, 0, (size_t)bytes);
    eng_gpu_light *records = eng_map(local->light_transfer);
    for (unsigned i = 0; i < selection.count; ++i) {
        const eng_local_light light = selection.candidates[i].light;
        const eng_light_rect rect = eng_light_tiles(view, &frustum, light);
        if (light.volume > 0 && local->beam_count < 4)
            local->beams[local->beam_count++] = light;
        float slot = -1;
        bool used = false;
        for (unsigned y = rect.top; y <= rect.bottom; ++y) {
            uint32_t *tile = tiles + 3 * ((size_t)y * columns + rect.left);
            for (unsigned x = rect.left; x <= rect.right; ++x, tile += 3) {
                unsigned next = tile[0];
                if (next >= ENG_TILE_LIGHTS)
                    continue;
                tile[1 + next / 4] |= i << ((next % 4) * 8);
                tile[0] = next + 1;
                used = true;
            }
        }
#if ENG_EFFECTS & 2
        if (used && light.shadows && light.angle > 0 && light.range * 0.005f > 0
            && local->spot_count < 2) {
            slot = (float)(2 + local->spot_count);
            local->spots[local->spot_count++] = light;
        }
#endif
        const double radius = light.range;
        records[i] = (eng_gpu_light){
            {light.position.x, light.position.y, light.position.z,
             (float)fmin(1 / (radius * radius), FLT_MAX)},
            {light.color[0], light.color[1], light.color[2], slot},
            {light.direction.x, light.direction.y, light.direction.z, light.outer_cos},
            {(uint32_t)light.layers, (uint32_t)(light.layers >> 32)},
            light.blend_scale, 0,
        };
    }
    memcpy(eng_map(local->tile_transfer), tiles, (size_t)bytes);
    SDL_UnmapGPUTransferBuffer(eng_device, local->tile_transfer);
    const uint32_t light_bytes = selection.count * sizeof(*records);
    SDL_UnmapGPUTransferBuffer(eng_device, local->light_transfer);
    SDL_GPUCopyPass *pass = SDL_BeginGPUCopyPass(commands);
    eng_copy(pass, local->tile_transfer, 0, local->tiles, (uint32_t)bytes, true);
    eng_copy(pass, local->light_transfer, 0, local->lights, light_bytes, true);
    SDL_EndGPUCopyPass(pass);
    return selection.count;
}
#endif

#if ENG_EFFECTS & 6
static SDL_GPUTexture *eng_effect_texture(SDL_GPUTextureFormat format, SDL_GPUTextureUsageFlags usage,
                                          uint32_t width, uint32_t height)
{
    SDL_GPUTexture *texture = SDL_CreateGPUTexture(eng_device, &(SDL_GPUTextureCreateInfo){
        .type = SDL_GPU_TEXTURETYPE_2D, .format = format, .usage = usage,
        .width = width, .height = height, .layer_count_or_depth = 1, .num_levels = 1,
    });
    if (!texture)
        eng_sdl_error("cannot create engine effect texture");
    return texture;
}

#endif
#if ENG_EFFECTS
static SDL_GPUSampler *eng_effect_sampler(SDL_GPUFilter filter, bool compare)
{
    SDL_GPUSampler *sampler = SDL_CreateGPUSampler(eng_device, &(SDL_GPUSamplerCreateInfo){
        .min_filter = filter, .mag_filter = filter, .address_mode_u = SDL_GPU_SAMPLERADDRESSMODE_CLAMP_TO_EDGE,
        .address_mode_v = SDL_GPU_SAMPLERADDRESSMODE_CLAMP_TO_EDGE,
        .address_mode_w = SDL_GPU_SAMPLERADDRESSMODE_CLAMP_TO_EDGE,
        .enable_compare = compare, .compare_op = SDL_GPU_COMPAREOP_LESS_OR_EQUAL,
    });
    if (!sampler)
        eng_sdl_error("cannot create engine effect sampler");
    return sampler;
}
#endif

#if ENG_EFFECTS & 2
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
    const float z_span = half_width * 2;
    float camera[16];
    eng_rotation_matrix(view->transform.rotation, camera);
    const eng_vec camera_back = {camera[8], camera[9], camera[10]};
    const eng_vec center = eng_effect_offset(view->transform.position, camera_back, -middle);
    const float x = roundf(eng_effect_dot(center, u) / step) * step;
    const float y = roundf(eng_effect_dot(center, v) / step) * step;
    const float z = roundf(eng_effect_dot(center, sun) / step) * step + half_width;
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

static void eng_shadow_pass(SDL_GPUCommandBuffer *commands, SDL_GPUTexture *target,
    const eng_visibility *visibility, const float *matrix, bool mirrored, bool load)
{
    SDL_GPUDepthStencilTargetInfo depth = {
        .texture = target, .clear_depth = 1, .load_op = load ? SDL_GPU_LOADOP_LOAD : SDL_GPU_LOADOP_CLEAR,
        .store_op = SDL_GPU_STOREOP_STORE, .stencil_load_op = SDL_GPU_LOADOP_DONT_CARE,
        .stencil_store_op = SDL_GPU_STOREOP_DONT_CARE, .cycle = !load,
    };
    SDL_GPURenderPass *pass = SDL_BeginGPURenderPass(commands, NULL, 0, &depth);
    SDL_BindGPUGraphicsPipeline(pass, eng_get_pipeline(SDL_GPU_TEXTUREFORMAT_D16_UNORM, mirrored, ENG_DEPTH_PASS));
    eng_bind_geometry(pass);
    // Keep the vertex uniform layout shared with the geometry pass.
    eng_uniforms uniforms = {0};
    memcpy(uniforms.matrix, matrix, sizeof(uniforms.matrix));
    SDL_PushGPUVertexUniformData(commands, 0, &uniforms, sizeof(uniforms));
    eng_draw_view(commands, pass, visibility, 0, false);
    SDL_EndGPURenderPass(pass);
}

#if ENG_HIERARCHY
// Restore the union of old and new caster footprints before drawing movers.
// Adjacent tiles share a copy. A changed projection or missed revision needs
// the whole base image, as do dense changes where splitting loses bandwidth.
static void eng_restore_shadow(SDL_GPUCommandBuffer *commands, eng_shadow_map *map,
                               uint32_t size, float focal, bool incremental)
{
    enum { grid = 16 };
    const unsigned tile = size / grid;
    uint32_t rows[grid] = {0};
    if (incremental) {
        const float *m = map->matrix;
        for (size_t i = 0; i < eng_caster_change_count; ++i) {
            const eng_caster_change change = eng_caster_changes[i];
            if (!(change.layers & map->layers)) continue;
            const eng_bounds b = change.bounds;
            const float x = (1 + m[0]*b.x + m[4]*b.y + m[8]*b.z + m[12]) * (grid / 2);
            const float y = (1 - m[1]*b.x - m[5]*b.y - m[9]*b.z - m[13]) * (grid / 2);
            const float r = (b.radius * focal + 2) / tile;
            if (x+r < 0 || y+r < 0 || x-r >= grid || y-r >= grid) continue;
            const unsigned lo = (unsigned)fmaxf(0, x-r), hi = (unsigned)fminf(grid-1, x+r);
            const uint32_t mask = (2u << hi) - (1u << lo);
            for (unsigned j = (unsigned)fmaxf(0, y-r); j < grid && j <= y+r; ++j)
                rows[j] |= mask;
        }
        unsigned touched = 0;
        for (unsigned j = 0; j < grid; ++j) touched += __builtin_popcount(rows[j]);
        if (touched > grid * grid / 2) incremental = false;
    }
    SDL_GPUCopyPass *copy = SDL_BeginGPUCopyPass(commands);
    if (!incremental) {
        SDL_CopyGPUTextureToTexture(copy, &(SDL_GPUTextureLocation){.texture = map->stationary},
            &(SDL_GPUTextureLocation){.texture = map->texture}, size, size, 1, true);
    } else {
        for (unsigned j = 0; j < grid; ++j) {
            while (rows[j]) {
                const unsigned start = __builtin_ctz(rows[j]);
                const unsigned width = __builtin_ctz(~(rows[j] >> start));
                const uint32_t mask = ((1u << width) - 1) << start;
                unsigned end = j;
                while (end < grid && (rows[end] & mask) == mask) rows[end++] &= ~mask;
                SDL_GPUTextureLocation src = {.texture = map->stationary, .x = start*tile, .y = j*tile};
                SDL_GPUTextureLocation dst = src;
                dst.texture = map->texture;
                SDL_CopyGPUTextureToTexture(copy, &src, &dst, width*tile, (end-j)*tile, 1, false);
            }
        }
    }
    SDL_EndGPUCopyPass(copy);
}
#endif

static void eng_render_shadow(SDL_GPUCommandBuffer *commands, eng_shadow_map *map, const eng_frustum *frustum,
    const float *matrix, float focal, uint64_t layers, uint32_t size, bool mirrored)
{
    const bool aligned = map->texture && map->layers == layers && map->mirrored == mirrored
        && !memcmp(map->matrix, matrix, sizeof(map->matrix));
    if (aligned && !eng_shadow_casters_changed(map->geometry, layers, frustum)) {
        map->geometry = eng_caster_version;
        return;
    }
    if (!map->texture)
        map->texture = eng_effect_texture(SDL_GPU_TEXTUREFORMAT_D16_UNORM,
            SDL_GPU_TEXTUREUSAGE_DEPTH_STENCIL_TARGET | SDL_GPU_TEXTUREUSAGE_SAMPLER, size, size);
    memcpy(map->matrix, matrix, sizeof(map->matrix));
    map->layers = layers;
#if ENG_HIERARCHY
    const bool incremental = aligned && map->stationary && map->stationary_version == eng_stationary_version
        && map->geometry + 1 == eng_caster_version && eng_caster_change_count;
#endif
    map->geometry = eng_caster_version;
    map->mirrored = mirrored;
    eng_selection selection = ENG_SHADOW_ALL;
#if ENG_HIERARCHY
    // Build a second depth image only after a sun projection has settled.
    // Copy before drawing movers so hardware depth testing and PCF stay exact.
    if ((aligned || map->stationary) && size >= 1024 && eng_mobile_count && eng_mobile_count < eng_instance_count / 2) {
        if (!aligned || !map->stationary || map->stationary_version != eng_stationary_version) {
            if (!map->stationary)
                map->stationary = eng_effect_texture(SDL_GPU_TEXTUREFORMAT_D16_UNORM,
                    SDL_GPU_TEXTUREUSAGE_DEPTH_STENCIL_TARGET | SDL_GPU_TEXTUREUSAGE_SAMPLER, size, size);
            eng_cull_geometry(commands, frustum, focal, layers, &map->visibility, ENG_STATIONARY);
            eng_shadow_pass(commands, map->stationary, &map->visibility, matrix, mirrored, false);
            map->stationary_version = eng_stationary_version;
        }
        eng_restore_shadow(commands, map, size, focal, incremental);
        selection = ENG_MOBILE;
    } else {
        map->stationary_version = 0;
    }
#endif
    eng_cull_geometry(commands, frustum, focal, layers, &map->visibility, selection);
    eng_shadow_pass(commands, map->texture, &map->visibility, matrix, mirrored, selection == ENG_MOBILE);
}

static bool eng_prepare_shadows(SDL_GPUCommandBuffer *commands, const eng_view *view,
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
            eng_render_shadow(commands, &effects->maps[i], &frustum, shadow->matrices[i],
                              size / (2 * frustum.half_width), layers, size, mirrored);
            shadow->enabled[i] = 1;
            shadow->world_texels[i] = 2 * frustum.half_width / size;
        }
        shadow->camera_position[0] = view->transform.position.x;
        shadow->camera_position[1] = view->transform.position.y;
        shadow->camera_position[2] = view->transform.position.z;
        shadow->limits[0] = split;
        shadow->limits[1] = limit;
    }
#if ENG_EFFECTS & 1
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
        eng_render_shadow(commands, &effects->maps[slot], &frustum, shadow->matrices[slot],
                          next.focal_y * 256, light->layers, 512, mirrored);
        shadow->enabled[slot] = 1;
        shadow->world_texels[slot] = 2 / (512 * next.focal_y);
    }
#endif
    const bool active = shadow->enabled[0] + shadow->enabled[1] + shadow->enabled[2] + shadow->enabled[3] > 0;
    if (active && !eng_shadow_sampler)
        eng_shadow_sampler = eng_effect_sampler(SDL_GPU_FILTER_LINEAR, true);
    return active;
}
#endif

#if ENG_EFFECTS & 4
static void eng_release_glow(eng_glow_targets *glow)
{
    if (!glow->scene)
        return;
    SDL_ReleaseGPUTexture(eng_device, glow->scene);
    SDL_ReleaseGPUTexture(eng_device, glow->depth);
    SDL_ReleaseGPUTexture(eng_device, glow->emission);
    SDL_ReleaseGPUTexture(eng_device, glow->quarter);
    SDL_ReleaseGPUTexture(eng_device, glow->eighth);
    SDL_ReleaseGPUTexture(eng_device, glow->scratch);
}

static void eng_prepare_glow(eng_glow_targets *glow, uint32_t width, uint32_t height)
{
    if (glow->width == width && glow->height == height)
        return;
    eng_release_glow(glow);
    const SDL_GPUTextureUsageFlags color = SDL_GPU_TEXTUREUSAGE_COLOR_TARGET | SDL_GPU_TEXTUREUSAGE_SAMPLER;
    if (!eng_glow_sampler) {
        eng_glow_sampler = eng_effect_sampler(SDL_GPU_FILTER_LINEAR, false);
        eng_glow_format = SDL_GPUTextureSupportsFormat(eng_device, SDL_GPU_TEXTUREFORMAT_R11G11B10_UFLOAT,
            SDL_GPU_TEXTURETYPE_2D, color) ? SDL_GPU_TEXTUREFORMAT_R11G11B10_UFLOAT : SDL_GPU_TEXTUREFORMAT_R16G16B16A16_FLOAT;
    }
    *glow = (eng_glow_targets){
        .width = width, .height = height,
        .scene = eng_effect_texture(SDL_GPU_TEXTUREFORMAT_R8G8B8A8_UNORM_SRGB, color, width, height),
        .depth = eng_effect_texture(SDL_GPU_TEXTUREFORMAT_D32_FLOAT, SDL_GPU_TEXTUREUSAGE_DEPTH_STENCIL_TARGET | SDL_GPU_TEXTUREUSAGE_SAMPLER,
                                    width, height),
        .emission = eng_effect_texture(eng_glow_format, color, width, height),
        .quarter = eng_effect_texture(eng_glow_format, color, (width + 3) / 4, (height + 3) / 4),
        .eighth = eng_effect_texture(eng_glow_format, color, (width + 7) / 8, (height + 7) / 8),
        .scratch = eng_effect_texture(eng_glow_format, color, (width + 7) / 8, (height + 7) / 8),
    };
}
#endif

#if ENG_EFFECTS & 1
static SDL_GPUSampler *eng_beam_sampler;

// One depth-clipped additive pass per view. Reuse the tiled light bounds.
static void eng_beams(SDL_GPUCommandBuffer *commands, SDL_GPUColorTargetInfo target,
    SDL_GPUTexture *depth, const eng_view *view, const eng_view_lights *local,
    uint32_t x, uint32_t y, bool encode, SDL_GPUTextureFormat format)
{
    if (!local->beam_count) return;
    if (!eng_beam_sampler)
        eng_beam_sampler = eng_effect_sampler(SDL_GPU_FILTER_NEAREST, false);
    target.load_op = SDL_GPU_LOADOP_LOAD;
    target.cycle = false;
    SDL_GPURenderPass *pass = SDL_BeginGPURenderPass(commands, &target, 1, NULL);
    SDL_BindGPUGraphicsPipeline(pass, eng_get_pipeline(format, false, ENG_BEAM));
    SDL_BindGPUFragmentSamplers(pass, 0, (SDL_GPUTextureSamplerBinding[]){{depth,eng_beam_sampler}}, 1);
    const int w = view->width, h = view->height;
    SDL_SetGPUViewport(pass, &(SDL_GPUViewport){x,y,w,h,0,1});
    const eng_frustum f = eng_view_frustum(view);
    const float *m = f.matrix;
    for (unsigned i=0; i<local->beam_count; ++i) {
        const eng_local_light l = local->beams[i];
        const eng_light_rect rect = eng_light_tiles(view, &f, l);
        const int left = rect.left*ENG_TILE, top = rect.top*ENG_TILE;
        const int right = SDL_min(w,(int)(rect.right+1)*ENG_TILE);
        const int bottom = SDL_min(h,(int)(rect.bottom+1)*ENG_TILE);
        if (right <= left || bottom <= top) continue;
        SDL_SetGPUScissor(pass, &(SDL_Rect){x+left,y+top,right-left,bottom-top});
        const float data[] = {
            m[0]/view->focal_x,m[1]/view->focal_x,m[2]/view->focal_x,view->lens.near,
            m[4]/view->focal_y,m[5]/view->focal_y,m[6]/view->focal_y,view->lens.far,
            -m[8],-m[9],-m[10],0,
            f.origin.x-l.position.x,f.origin.y-l.position.y,f.origin.z-l.position.z,l.range,
            l.direction.x,l.direction.y,l.direction.z,l.outer_cos,
            l.color[0]*l.volume,l.color[1]*l.volume,l.color[2]*l.volume,encode,
            x,y,1.f/w,1.f/h
        };
        SDL_PushGPUFragmentUniformData(commands,0,data,sizeof(data));
        SDL_DrawGPUPrimitives(pass,3,1,0,0);
    }
    SDL_EndGPURenderPass(pass);
}
#endif

static void eng_release_effects(eng_effect_view *effects)
{
    if (!effects)
        return;
#if ENG_EFFECTS & 1
    eng_release_view_lights(&effects->local);
#endif
#if ENG_EFFECTS & 2
    for (unsigned i = 0; i < 4; ++i) {
        if (effects->maps[i].texture)
            SDL_ReleaseGPUTexture(eng_device, effects->maps[i].texture);
#if ENG_HIERARCHY
        if (effects->maps[i].stationary)
            SDL_ReleaseGPUTexture(eng_device, effects->maps[i].stationary);
#endif
        eng_release_visibility(&effects->maps[i].visibility);
    }
#endif
#if ENG_EFFECTS & 4
    eng_release_glow(&effects->glow);
#if ENG_PERSISTENT
    eng_release_static_view(&effects->fixed);
#endif
#endif
    free(effects);
}

static void eng_release_effect_resources(void)
{
#if ENG_EFFECTS & 1
    if (eng_beam_sampler) SDL_ReleaseGPUSampler(eng_device, eng_beam_sampler);
    free(eng_tile_scratch);
#endif
#if ENG_EFFECTS & 2
    if (eng_shadow_sampler)
        SDL_ReleaseGPUSampler(eng_device, eng_shadow_sampler);
#endif
#if ENG_EFFECTS & 4
    if (eng_glow_sampler)
        SDL_ReleaseGPUSampler(eng_device, eng_glow_sampler);
#endif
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

static unsigned eng_prepare_effects(SDL_GPUCommandBuffer *commands, const eng_view *view,
    const eng_visibility *visibility, eng_effect_view *effects, bool mirrored)
{
    unsigned features = 0;
#if ENG_EFFECTS & 1
    if (eng_prepare_local(commands, view, &effects->local))
        features |= ENG_LOCAL_LIGHTS;
#endif
#if ENG_EFFECTS & 2
    if (eng_prepare_shadows(commands, view, effects, mirrored))
        features |= ENG_SHADOWS;
#endif
#if ENG_EFFECTS & 4
    if (visibility->has_bloom)
        features |= ENG_BLOOM;
#endif
    return features;
}

static void eng_bind_effects(SDL_GPUCommandBuffer *commands, SDL_GPURenderPass *pass, const eng_view *view,
    const eng_effect_view *effects, unsigned features, uint32_t x, uint32_t y, bool encode)
{
    float output[12] = {encode, 0, (float)x, (float)y};
#if ENG_EFFECTS & 1
    if (features & ENG_LOCAL_LIGHTS) {
        const eng_view_lights *local = &effects->local;
        output[1] = (float)local->columns;
        SDL_BindGPUFragmentStorageBuffers(pass, 0, (SDL_GPUBuffer *[]){local->tiles, local->lights}, 2);
    }
#endif
#if ENG_EFFECTS & 2
    if (features & ENG_SHADOWS) {
        SDL_GPUTexture *fallback = NULL;
        for (unsigned i = 0; i < 4 && !fallback; ++i)
            if (effects->shadow.enabled[i] > 0)
                fallback = effects->maps[i].texture;
        SDL_GPUTextureSamplerBinding bindings[4];
        for (unsigned i = 0; i < 4; ++i)
            bindings[i] = (SDL_GPUTextureSamplerBinding){
                effects->shadow.enabled[i] > 0 ? effects->maps[i].texture : fallback, eng_shadow_sampler};
        SDL_BindGPUFragmentSamplers(pass, 0, bindings, 4);
        SDL_PushGPUFragmentUniformData(commands, 1, &effects->shadow, sizeof(effects->shadow));
    }
#endif
    if (features & (ENG_LOCAL_LIGHTS | ENG_SHADOWS)) {
        memcpy(output + 4, view->uniforms.light_direction, sizeof(view->uniforms.light_direction));
        memcpy(output + 8, view->uniforms.light_color, sizeof(view->uniforms.light_color));
        SDL_PushGPUFragmentUniformData(commands, 0, output, sizeof(output));
    } else {
        SDL_PushGPUFragmentUniformData(commands, 0, output, 4 * sizeof(*output));
    }
}

/* Persistent geometry. */

/* Surface rendering. */
#if ENG_EFFECTS & 4
static void eng_post(SDL_GPUCommandBuffer *commands, const SDL_GPUColorTargetInfo *target,
    SDL_GPUTexture *const *sources, unsigned count, unsigned mode, SDL_GPUTextureFormat format,
    uint32_t x, uint32_t y, uint32_t width, uint32_t height, float dx, float dy, bool encode)
{
    SDL_GPURenderPass *pass = SDL_BeginGPURenderPass(commands, target, 1, NULL);
    SDL_BindGPUGraphicsPipeline(pass, eng_get_pipeline(format, false, mode));
    SDL_GPUTextureSamplerBinding bindings[2];
    for (unsigned i = 0; i < count; ++i)
        bindings[i] = (SDL_GPUTextureSamplerBinding){sources[i], eng_glow_sampler};
    SDL_BindGPUFragmentSamplers(pass, 0, bindings, count);
    SDL_SetGPUViewport(pass, &(SDL_GPUViewport){(float)x, (float)y, (float)width, (float)height, 0, 1});
    SDL_SetGPUScissor(pass, &(SDL_Rect){(int)x, (int)y, (int)width, (int)height});
    const float constants[8] = {1.0f / width, 1.0f / height, (float)x, (float)y, dx, dy, encode, 0};
    SDL_PushGPUFragmentUniformData(commands, 0, constants, sizeof(constants));
    SDL_DrawGPUPrimitives(pass, 3, 1, 0, 0);
    SDL_EndGPURenderPass(pass);
}

static void eng_filter_glow(SDL_GPUCommandBuffer *commands, SDL_GPUTexture *target, SDL_GPUTexture *source,
    unsigned mode, uint32_t width, uint32_t height, float dx, float dy)
{
    const SDL_GPUColorTargetInfo color = {.texture = target, .load_op = SDL_GPU_LOADOP_DONT_CARE,
        .store_op = SDL_GPU_STOREOP_STORE, .cycle = true};
    eng_post(commands, &color, &source, 1, mode, eng_glow_format, 0, 0, width, height, dx, dy, false);
}

static void eng_render_bloom_view(SDL_GPUCommandBuffer *commands, const SDL_GPUColorTargetInfo *surface,
    const eng_view *view, const eng_visibility *visibility, eng_effect_view *effects, unsigned features,
    uint32_t x, uint32_t y, uint32_t width, uint32_t height,
    float red, float green, float blue, SDL_GPUTextureFormat format, bool mirrored, bool encode)
{
    eng_glow_targets *glow = &effects->glow;
    eng_prepare_glow(glow, width, height);
    SDL_GPUColorTargetInfo targets[] = {
        {.texture = glow->scene, .load_op = SDL_GPU_LOADOP_CLEAR,
         .store_op = SDL_GPU_STOREOP_STORE, .clear_color = {red, green, blue, 1}, .cycle = true},
        {.texture = glow->emission, .load_op = SDL_GPU_LOADOP_CLEAR,
         .store_op = SDL_GPU_STOREOP_STORE, .cycle = true},
    };
    SDL_GPUDepthStencilTargetInfo depth = {
        .texture = glow->depth, .clear_depth = 0, .load_op = SDL_GPU_LOADOP_CLEAR,
        .store_op = SDL_GPU_STOREOP_DONT_CARE, .stencil_load_op = SDL_GPU_LOADOP_DONT_CARE,
        .stencil_store_op = SDL_GPU_STOREOP_DONT_CARE, .cycle = true,
    };
#if ENG_EFFECTS & 1
    if (effects->local.beam_count) depth.store_op = SDL_GPU_STOREOP_STORE;
#endif
#if ENG_EFFECTS & 56
    if (eng_has_surfaces()) depth.store_op = SDL_GPU_STOREOP_STORE;
#endif
    SDL_GPURenderPass *pass = SDL_BeginGPURenderPass(commands, targets, 2, &depth);
#if ENG_PERSISTENT
    if (effects->fixed.active)
        eng_relight(commands, pass, view, effects, features);
#endif
    SDL_BindGPUGraphicsPipeline(pass, eng_get_pipeline(SDL_GPU_TEXTUREFORMAT_R8G8B8A8_UNORM_SRGB, mirrored, features));
    eng_bind_geometry(pass);
    eng_bind_effects(commands, pass, view, effects, features, 0, 0, false);
    SDL_PushGPUVertexUniformData(commands, 0, &view->uniforms, sizeof(view->uniforms));
#if ENG_PERSISTENT
    if (effects->fixed.indirect_view)
        eng_draw_indirect(commands, pass, &effects->fixed);
    else
#endif
        eng_draw_view(commands, pass, visibility, features, !mirrored);
    SDL_EndGPURenderPass(pass);
#if ENG_EFFECTS & 56
    eng_surfaces(commands, targets[0], glow->depth, view, effects, features, 0, 0, false,
                 SDL_GPU_TEXTUREFORMAT_R8G8B8A8_UNORM_SRGB);
#endif

#if ENG_EFFECTS & 1
    eng_beams(commands, targets[0], glow->depth, view, &effects->local, 0, 0, false, SDL_GPU_TEXTUREFORMAT_R8G8B8A8_UNORM_SRGB);
#endif
    const uint32_t qw = (width + 3) / 4, qh = (height + 3) / 4;
    const uint32_t ew = (width + 7) / 8, eh = (height + 7) / 8;
    eng_filter_glow(commands, glow->quarter, glow->emission, ENG_DOWNSAMPLE, qw, qh, 1.0f / width, 1.0f / height);
    eng_filter_glow(commands, glow->eighth, glow->quarter, ENG_DOWNSAMPLE, ew, eh, 0.5f / qw, 0.5f / qh);
    eng_filter_glow(commands, glow->scratch, glow->eighth, ENG_BLUR, ew, eh, 1.0f / ew, 0);
    eng_filter_glow(commands, glow->eighth, glow->scratch, ENG_BLUR, ew, eh, 0, 1.0f / eh);
    SDL_GPUTexture *sources[] = {glow->scene, glow->eighth};
    eng_post(commands, surface, sources, 2, ENG_COMPOSITE, format, x, y, width, height, 0, 0, encode);
}
#endif
