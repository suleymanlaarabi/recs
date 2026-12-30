// Shadow maps of the sun and of spot lights.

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
