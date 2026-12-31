// Every row of the scene in the order the GPU visits it: moving rows first,
// then stationary rows in clusters of 64 with one bound each. All views and
// shadow maps read the same tables.
enum { ENG_CLUSTER = 64 };
typedef struct { uint32_t item, batch; } eng_gpu_row;
typedef struct { float center[3], radius, unused[3], largest; } eng_cluster;
// Large templates are split in runs of leaves so that neighbors take as long.
enum { ENG_LEAF_RUN = 16 };
typedef struct { uint32_t item, first_leaf, leaves; float radius; } eng_placement;
static struct {
    uint64_t partition;
    gpu_slice rows, clusters, placements;
    uint32_t count, moving, cluster_count, placement_count;
} eng_gpu_scene;

static void eng_release_gpu_scene(void)
{
    gpu_retire(&eng_gpu_scene.rows);
    gpu_retire(&eng_gpu_scene.clusters);
    gpu_retire(&eng_gpu_scene.placements);
    eng_gpu_scene.partition = 0;
}

static eng_cluster eng_bound_cluster(const uint32_t *rows, uint32_t count)
{
    float lo[3] = {FLT_MAX, FLT_MAX, FLT_MAX}, hi[3] = {-FLT_MAX, -FLT_MAX, -FLT_MAX};
    eng_cluster c = {0};
    for (uint32_t i = 0; i < count; ++i) {
        const eng_bounds b = eng_instance_bounds[rows[i]];
        const float p[3] = {b.x, b.y, b.z};
        for (unsigned j = 0; j < 3; ++j) {
            lo[j] = fminf(lo[j], p[j]);
            hi[j] = fmaxf(hi[j], p[j]);
        }
        c.largest = fmaxf(c.largest, b.radius);
    }
    for (unsigned j = 0; j < 3; ++j) c.center[j] = lo[j] + (hi[j] - lo[j]) * 0.5f;
    for (uint32_t i = 0; i < count; ++i) {
        const eng_bounds b = eng_instance_bounds[rows[i]];
        const float x = b.x - c.center[0], y = b.y - c.center[1], z = b.z - c.center[2];
        c.radius = fmaxf(c.radius, sqrtf(x*x + y*y + z*z) + b.radius);
    }
    c.radius *= 1 + 16 * FLT_EPSILON;
    return c;
}

// The leaves of a template follow each other.
static uint32_t eng_template_leaves(const eng_set *set)
{
    const eng_group *last = &eng_scene.groups[set->last_group - 1];
    return last->first + last->count - eng_scene.groups[set->first_group].first;
}

static size_t eng_count_placements(void)
{
    size_t count = 0;
    for (uint32_t i = 0; ENG_ANCHORS && i < eng_scene.set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        if (set->anchors) count += (size_t)set->count * ((eng_template_leaves(set) + ENG_LEAF_RUN - 1) / ENG_LEAF_RUN);
    }
    return count;
}

static void eng_prepare_gpu_scene(void)
{
    if (eng_gpu_scene.partition == eng_stationary_version && eng_gpu_scene.rows.buffer) return;
    const uint32_t moving = (uint32_t)((eng_mobile_count + ENG_CLUSTER - 1) / ENG_CLUSTER);
    const uint32_t fixed = (uint32_t)(eng_instance_count - eng_mobile_count);
    const uint32_t clusters = (fixed + ENG_CLUSTER - 1) / ENG_CLUSTER;
    eng_gpu_row *rows = gpu_rewrite(&eng_gpu_scene.rows, ((size_t)moving * ENG_CLUSTER + fixed) * sizeof(*rows));
    eng_cluster *bounds = gpu_rewrite(&eng_gpu_scene.clusters, (clusters + 1) * sizeof(*bounds));
    uint32_t used = 0;
    for (uint32_t i = 0; i < eng_instance_count; ++i)
        if (eng_mobile[i]) rows[used++] = (eng_gpu_row){i, eng_instance_batches[i]};
    while (used % ENG_CLUSTER) rows[used++] = (eng_gpu_row){UINT32_MAX, 0};
    uint32_t members[ENG_CLUSTER], count = 0;
    for (uint32_t i = 0; i < eng_instance_count; ++i) {
        if (eng_mobile[i]) continue;
        rows[used++] = (eng_gpu_row){i, eng_instance_batches[i]};
        members[count++] = i;
        if (count < ENG_CLUSTER) continue;
        *bounds++ = eng_bound_cluster(members, count);
        count = 0;
    }
    if (count) *bounds = eng_bound_cluster(members, count);
    if (ENG_ANCHORS && eng_anchor_items && !eng_gpu_scene.placements.buffer) {
        eng_placement *placements = gpu_rewrite(&eng_gpu_scene.placements, eng_count_placements() * sizeof(*placements));
        uint32_t written = 0;
        for (uint32_t i = 0; i < eng_scene.set_count; ++i) {
            const eng_set *set = &eng_scene.sets[i];
            if (!set->anchors) continue;
            const eng_group *group = &eng_scene.groups[set->first_group];
            const uint32_t leaves = eng_template_leaves(set), first = group->first;
            for (uint32_t leaf = 0; leaf < leaves; leaf += ENG_LEAF_RUN) {
                const uint32_t run = leaves - leaf < ENG_LEAF_RUN ? leaves - leaf : ENG_LEAF_RUN;
                float largest = 0;
                for (const eng_group *g = group; g < &eng_scene.groups[set->last_group]; ++g)
                    if (g->first < first + leaf + run && g->first + g->count > first + leaf)
                        largest = fmaxf(largest, g->radius);
                // The margin covers the rounding to a half float.
                const uint32_t packed = run | (uint32_t)eng_half(largest * 1.002f) << 16;
                for (uint32_t row = 0; row < set->count; ++row)
                    placements[written++] = (eng_placement){set->first_anchor + row, first + leaf, packed, set->radius};
            }
        }
        eng_gpu_scene.placement_count = written;
    }
    eng_gpu_scene.partition = eng_stationary_version;
    eng_gpu_scene.count = used;
    eng_gpu_scene.moving = moving;
    eng_gpu_scene.cluster_count = clusters;
}

static void eng_release_indirect(eng_indirect *d)
{
    gpu_retire(&d->batches);
    gpu_retire(&d->leaves);
    gpu_retire(&d->visible);
    gpu_retire(&d->commands);
    gpu_retire(&d->list);
    free(d->reset);
    free(d->draws);
    *d = (eng_indirect){0};
}

// `levels` is zero for a disabled batch. Bit 0 enables it, then three bits
// per level of detail give the draw of that level after `draw`.
typedef struct { uint32_t draw, first, stride, levels; } eng_draw_range;

// Append the draws of every distinct level and reserve room for `count`
// visible rows in each. A row takes two words when it names a leaf.
static eng_draw_range eng_reserve_draws(eng_indirect *d, uint32_t *offset, uint16_t mesh, uint64_t layers,
                                        uint32_t count, bool leaves, bool bloom)
{
    eng_draw_range range = {d->draw_count | (uint32_t)mesh << 16, *offset, 0, 1};
    uint32_t draws = 0;
    for (unsigned level = 0; level < (mesh ? ENG_LODS : 1); ++level) {
        const eng_range indices = eng_scene.meshes[mesh][level];
        if (!level || indices.first != eng_scene.meshes[mesh][level - 1].first) {
            d->draws[d->draw_count] = (eng_draw){.first_leaf = leaves ? UINT32_MAX : 0, .leaf_count = 1,
                .first_visible = *offset, .mesh = mesh, .level = (uint8_t)level,
                .source = leaves ? ENG_ANCHOR_ROWS : ENG_MESH_ROWS, .layers = layers, .bloom = bloom};
            // The first instance selects the visible rows of the draw.
            d->reset[d->draw_count++] = (eng_command){mesh
                ? (VkDrawIndexedIndirectCommand){indices.count, 0, indices.first, (int32_t)indices.vertex,
                                                 leaves ? *offset / 2 : *offset}
                : (VkDrawIndexedIndirectCommand){ENG_BOX_RUN * ENG_BOX_INDICES, 0, eng_scene.index_bytes / 2, 0, 0},
                0, {(uint32_t)layers, (uint32_t)(layers >> 32)}};
            *offset += leaves ? 2 * count : count;
            if (draws++) range.stride = count;
        }
        range.levels |= (draws - 1) << (1 + 3 * level);
    }
    return range;
}

// Leaves that share a mesh, layers and glow share one draw per level.
typedef struct { uint64_t layers, count; uint16_t mesh; bool bloom; eng_draw_range range; } eng_leaf_kind;
typedef struct { eng_leaf_kind *items; uint32_t *slots; size_t count, mask; } eng_leaf_kinds;

static eng_leaf_kind *eng_find_leaf_kind(eng_leaf_kinds *kinds, const eng_group *group, uint64_t layers)
{
    layers &= group->layers;
    uint64_t hash = (layers ^ (group->mesh * 2u + group->bloom) * 0x9e3779b97f4a7c15u) * 0xd6e8feb86659fd93u;
    for (size_t at = hash ^ hash >> 32;; ++at) {
        uint32_t *slot = &kinds->slots[at & kinds->mask];
        if (!*slot) {
            kinds->items[kinds->count] = (eng_leaf_kind){.layers = layers, .mesh = group->mesh, .bloom = group->bloom};
            *slot = (uint32_t)++kinds->count;
        }
        eng_leaf_kind *kind = &kinds->items[*slot - 1];
        if (kind->mesh == group->mesh && kind->layers == layers && kind->bloom == group->bloom) return kind;
    }
}

static void eng_prepare_indirect(eng_indirect *d, uint64_t layers, bool shadow, bool mirrored)
{
    eng_prepare_gpu_scene();
    if (d->draws && d->partition == eng_stationary_version && d->layers == layers && d->mirrored == mirrored) return;
    eng_release_indirect(d);
    d->partition = eng_stationary_version;
    d->layers = layers;
    d->shadow = shadow;
    d->mirrored = mirrored;
    const size_t set_count = eng_gpu_scene.placement_count ? eng_scene.set_count : 0;
    size_t groups = 0, slots = 16;
    for (size_t i = 0; i < set_count; ++i)
        if (eng_scene.sets[i].last_group > groups) groups = eng_scene.sets[i].last_group;
    while (slots < 2 * groups) slots *= 2;
    eng_leaf_kinds kinds = {calloc(groups + 1, sizeof(*kinds.items)), calloc(slots, sizeof(*kinds.slots)), 0, slots - 1};
    if (!kinds.items || !kinds.slots) eng_error("cannot allocate visible batch ranges");
    for (size_t i = 0; i < set_count; ++i) {
        const eng_set *set = &eng_scene.sets[i];
        for (uint32_t j = set->first_group; set->anchors && j < set->last_group; ++j) {
            const eng_group *group = &eng_scene.groups[j];
            if (!(group->layers & layers) || (shadow && !group->casts)) continue;
            eng_find_leaf_kind(&kinds, group, layers)->count += (uint64_t)set->count * group->count;
        }
    }
    const size_t limit = (eng_batch_count + kinds.count) * ENG_LODS;
    d->draws = calloc(limit + 1, sizeof(*d->draws));
    d->reset = calloc(limit + 1, sizeof(*d->reset));
    if (!d->draws || !d->reset) eng_error("cannot allocate visible batch ranges");
    uint64_t words = 0;
    for (size_t i = 0; i < eng_batch_count; ++i) words += (uint64_t)eng_batches[i].count * ENG_LODS;
    for (size_t i = 0; i < kinds.count; ++i) words += 2 * kinds.items[i].count * ENG_LODS;
    if (words >= UINT32_MAX / sizeof(uint32_t)) eng_error("visible rows exceed GPU buffer capacity");

    uint32_t offset = 0;
    eng_draw_range *batches = gpu_rewrite(&d->batches, (eng_batch_count + 1) * sizeof(*batches));
    // Boxes come first and what glows last, so that draws of one kind are neighbors.
    for (unsigned kind = 0; kind < 4; ++kind)
        for (size_t i = 0; i < eng_batch_count; ++i) {
            const eng_batch b = eng_batches[i];
            if (kind != 2 * !!b.mesh + b.bloom) continue;
            batches[i] = (b.layers & layers) && (!shadow || b.casts)
                ? eng_reserve_draws(d, &offset, b.mesh, b.layers & layers, b.count, false, b.bloom) : (eng_draw_range){0};
        }
    offset += offset & 1; // Pairs of words need an even start.
    for (unsigned order = 0; order < 4; ++order)
        for (size_t i = 0; i < kinds.count; ++i) {
            eng_leaf_kind *kind = &kinds.items[i];
            if (order == 2u * !!kind->mesh + kind->bloom)
                kind->range = eng_reserve_draws(d, &offset, kind->mesh, kind->layers, (uint32_t)kind->count, true, kind->bloom);
        }
    if (set_count) {
        eng_draw_range *leaves = gpu_rewrite(&d->leaves, ((size_t)eng_scene.leaf_count + 1) * sizeof(*leaves));
        memset(leaves, 0, ((size_t)eng_scene.leaf_count + 1) * sizeof(*leaves));
        for (size_t i = 0; i < set_count; ++i) {
            const eng_set *set = &eng_scene.sets[i];
            for (uint32_t j = set->first_group; set->anchors && j < set->last_group; ++j) {
                const eng_group *group = &eng_scene.groups[j];
                if (!(group->layers & layers) || (shadow && !group->casts)) continue;
                const eng_draw_range range = eng_find_leaf_kind(&kinds, group, layers)->range;
                for (uint32_t k = 0; k < group->count; ++k) leaves[group->first + k] = range;
            }
        }
    }
    free(kinds.items);
    free(kinds.slots);
    d->visible = gpu_new_slice(((size_t)offset + 1) * sizeof(uint32_t), GPU_LOCAL);
}

// Wait for the rows that a selection wrote.
static void eng_await_rows(void)
{
    gpu_hazard(VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT, VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT,
               VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT | VK_PIPELINE_STAGE_2_VERTEX_SHADER_BIT
               | VK_PIPELINE_STAGE_2_DRAW_INDIRECT_BIT,
               VK_ACCESS_2_SHADER_STORAGE_READ_BIT | VK_ACCESS_2_INDIRECT_COMMAND_READ_BIT);
}

// Append the stationary clusters in sight to `list`.
static void eng_select_clusters(gpu_slice list, eng_sight sight, gpu_slice depth)
{
    if (!eng_gpu_scene.cluster_count) return;
    sight.count = eng_gpu_scene.cluster_count;
    sight.first = eng_gpu_scene.moving;
    gpu_dispatch(eng_cluster_pipeline, (gpu_slice[]){eng_gpu_scene.clusters, list, depth}, 3,
                 NULL, &sight, sizeof(sight), (sight.count + 63) / 64, 1);
    eng_await_rows();
}

// Fill the draws of `d` with what the camera can see. `pyramid` is the depth
// of large boxes from that same camera, or NULL.
static void eng_dispatch_visibility(eng_indirect *d, eng_sight sight, const gpu_slice *pyramid, bool moving, bool stationary)
{
    const uint32_t bytes = d->draw_count * (uint32_t)sizeof(*d->reset);
#ifdef ENG_STATS
    // What the GPU wrote for the previous selection of this kind.
    const eng_command *written = (const void *)d->commands.data;
    for (uint32_t i = 0; written && i < d->draw_count; ++i) {
        const bool box = !d->draws[i].mesh;
        const uint64_t count = box ? written[i].boxes : written[i].draw.instanceCount;
        eng_stats.selected[d->shadow] += count;
        eng_stats.selected_triangles[d->shadow] += count * (box ? ENG_BOX_INDICES : written[i].draw.indexCount) / 3;
    }
    if (d->list.data) eng_stats.clusters[d->shadow] += *(const uint32_t *)d->list.data;
#endif
    // The shaders append to fresh commands. No reset copy is needed.
    memcpy(gpu_rewrite(&d->commands, bytes + 1), d->reset, bytes);
    if (!d->draw_count) return;
    const uint32_t groups = moving ? eng_gpu_scene.moving : 0;
    uint32_t *list = gpu_rewrite(&d->list, (4 + (size_t)eng_gpu_scene.moving + eng_gpu_scene.cluster_count) * sizeof(*list));
    memcpy(list, (uint32_t[]){groups, 1, 1, 0}, 16);
    for (uint32_t i = 0; i < groups; ++i) list[4 + i] = i;
    sight.occlusion = pyramid != NULL;
    // The shaders read the pyramid only for cameras that have one.
    const gpu_slice depth = pyramid ? *pyramid : d->batches;
    // Wait for the depth pyramid, and for earlier passes to draw their rows.
    gpu_hazard(VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT | VK_PIPELINE_STAGE_2_VERTEX_SHADER_BIT,
               VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT, VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,
               VK_ACCESS_2_SHADER_STORAGE_READ_BIT | VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT);
    if (stationary) eng_select_clusters(d->list, sight, depth);
    sight.count = eng_gpu_scene.count;
    gpu_dispatch_indirect(eng_cull_pipeline, (gpu_slice[]){eng_instances_gpu, d->list, depth, d->visible, d->commands,
                          eng_gpu_scene.rows, d->batches, eng_shapes_gpu}, 8, &sight, sizeof(sight), d->list);
    if (moving && eng_gpu_scene.placement_count) {
        sight.count = eng_gpu_scene.placement_count;
        gpu_dispatch(eng_placement_pipeline, (gpu_slice[]){eng_anchor_gpu, eng_gpu_scene.placements, depth, d->visible,
                     d->commands, eng_leaves_gpu, d->leaves, eng_shapes_gpu}, 8, NULL, &sight, sizeof(sight), (sight.count + 63) / 64, 1);
    }
    eng_await_rows();
}

static eng_sight eng_shadow_sight(const eng_frustum *frustum, const float *matrix, float focal, uint32_t size)
{
    eng_sight sight = {.fineness = eng_fineness(true)};
    memcpy(sight.matrix, matrix, sizeof(sight.matrix));
    if (frustum->half_width > 0) {
        sight.orthographic = 1;
        sight.extent[0] = sight.extent[1] = (float)size;
        sight.extent[2] = 1 / frustum->half_width;
        sight.extent[3] = focal;
        sight.lens[0] = 1 / frustum->far;
    } else {
        // Spot maps are square.
        for (unsigned i = 0; i < 4; ++i) sight.extent[i] = i < 2 ? (float)size : focal;
        sight.lens[0] = frustum->near;
        sight.lens[1] = frustum->far;
    }
    return sight;
}

static void eng_select_rows(eng_indirect *d, eng_sight sight, uint64_t layers, bool mirrored, bool moving, bool stationary)
{
    eng_prepare_indirect(d, layers, true, mirrored);
    eng_dispatch_visibility(d, sight, NULL, moving, stationary);
}

static void eng_draw_indirect(const eng_indirect *d, unsigned pipeline, eng_part part)
{
    const bool quiet = part == ENG_QUIET;
    bool boxes = false, bound = false;
    unsigned source = 0;
    gpu_bind(GPU_VISIBLE, d->visible);
    gpu_bind(GPU_DRAWS, d->commands);
    for (uint32_t i = 0, count; i < d->draw_count; i += count) {
        const eng_draw draw = d->draws[i];
        // Boxes count themselves. Everything else shares one call.
        count = 1;
        if (!eng_in_part(&draw, part)) continue;
        while (draw.mesh && i + count < d->draw_count && d->draws[i + count].mesh
               && d->draws[i + count].source == draw.source
               && eng_in_part(&d->draws[i + count], part)) ++count;
        if (!bound || draw.source != source)
            gpu_bind(GPU_ROWS, draw.source == ENG_ANCHOR_ROWS ? eng_anchor_gpu : eng_instances_gpu);
        bound = true;
        source = draw.source;
        if (boxes != !draw.mesh) eng_bind_kind(pipeline, quiet, boxes = !draw.mesh, !d->mirrored);
        eng_draw_constants constants = {draw.first_leaf, i, draw.mesh ? 0 : draw.first_visible, 0, draw.layers, 0};
        unsigned side = eng_first_side(!d->mirrored, boxes);
        do {
            eng_set_side(&constants, side);
            gpu_draw_indirect(d->commands, i * sizeof(eng_command), count, sizeof(eng_command));
        } while (eng_next_side(&side));
#ifdef ENG_STATS
        ++eng_stats.draws;
#endif
    }
    if (boxes) eng_bind_kind(pipeline, quiet, false, !d->mirrored);
}

static void eng_release_static_view(eng_static_view *f)
{
    gpu_retire_image(&f->surface);
    gpu_retire_image(&f->depth);
    gpu_retire(&f->pyramid);
    gpu_retire(&f->occluders);
    eng_release_indirect(&f->indirect);
    *f = (eng_static_view){0};
}

static void eng_prepare_static_view(eng_static_view *f, const eng_view *view, bool mirrored)
{
    f->partition = eng_stationary_version;
    f->layers = view->rect.layers;
    f->width = view->width;
    f->height = view->height;
    f->mirrored = mirrored;
    f->surface = gpu_new_image(eng_surface_format(), VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, f->width, f->height);
    f->depth = gpu_new_image(gpu.depth_format, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, f->width, f->height);
    f->pyramid = gpu_new_slice(((f->width+31)/32)*((f->height+31)/32)*85*sizeof(float), GPU_LOCAL);
    uint32_t *occluders = gpu_rewrite(&f->occluders, (eng_instance_count + 1) * sizeof(*occluders));
    for (uint32_t i = 0; i < eng_instance_count; ++i) {
        const eng_batch b = eng_batches[eng_instance_batches[i]];
        if (!eng_mobile[i] && !b.mesh && (b.layers & f->layers) && eng_instance_bounds[i].radius >= 1)
            occluders[f->occluder_count++] = i;
    }
}

// Use actual depth from this camera. Even an abrupt cut cannot hide newly
// exposed geometry behind last frame's buildings.
static void eng_depth_pyramid(eng_static_view *f)
{
    gpu_transition(f->depth, GPU_SAMPLED, false);
    gpu_hazard(VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT, 0,
               VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT, VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT);
    gpu_dispatch(eng_reduce_pipeline, &f->pyramid, 1, f->depth, NULL, 0, (f->width+31)/32, (f->height+31)/32);
}

// Depth of the large boxes alone.
static void eng_draw_occluders(eng_static_view *f, const eng_uniforms *view)
{
    gpu_begin_pass(NULL, 0, &(gpu_target){.image = f->depth, .load = GPU_CLEAR});
    eng_bind_pipeline(ENG_BOXES + ENG_OCCLUDERS, false, false);
    eng_bind_geometry();
    gpu_bind(GPU_ROWS, eng_instances_gpu);
    gpu_bind(GPU_VISIBLE, f->occluders);
    eng_uniforms uniforms = *view;
    uniforms.eye_or_clear[3] = 1;
    gpu_uniform(GPU_VIEW, &uniforms, sizeof(uniforms));
    gpu_constants(&(eng_draw_constants){0, 1, 0, f->occluder_count, 0, 0}, sizeof(eng_draw_constants));
    if (f->occluder_count) eng_draw_boxes(f->occluder_count);
    gpu_end_pass();
    eng_depth_pyramid(f);
}

static eng_sight eng_camera_sight(const eng_static_view *f, const eng_view *view)
{
    const float near = view->lens.near, far = view->lens.far;
    eng_sight sight = {
        .extent = {f->width, f->height, f->width*view->focal_x*0.5f, f->height*view->focal_y*0.5f},
        .lens = {near, far, near/(far-near)*far, near/(far-near)},
        .fineness = eng_fineness(false)
    };
    memcpy(sight.matrix, view->uniforms.matrix, sizeof(sight.matrix));
    return sight;
}

// Wait for a second identical view before paying for the static pass.
// Material writes need no invalidation: the cache holds references, not color.
static bool eng_cached_view(eng_view *view, eng_visibility *out, eng_effect_view *effects, bool mirrored)
{
    eng_static_view *fixed = &effects->fixed;
    fixed->active = fixed->indirect_view = false;
    if (fixed->partition != eng_stationary_version || fixed->layers != view->rect.layers
        || fixed->mirrored != mirrored || fixed->width != view->width || fixed->height != view->height) {
        eng_release_static_view(fixed);
        if (!eng_mobile_count || eng_mobile_count >= eng_instance_count / 2
            || eng_instance_count > 65535*ENG_CLUSTER || eng_count_placements() > 65535*64) return false;
        bool bloom = false;
        for (size_t i = 0; i < eng_batch_count; ++i)
            bloom |= eng_batches[i].bloom && (eng_batches[i].layers & view->rect.layers);
        if (!bloom) return false;
        eng_prepare_static_view(fixed, view, mirrored);
    }
    const eng_frustum frustum = eng_view_frustum(view);
    const float focal = view->focal_y * view->height * 0.5f;
    const eng_sight sight = eng_camera_sight(fixed, view);
    eng_prepare_indirect(&fixed->indirect, fixed->layers, false, mirrored);
    // Surfaces are shaded as they are drawn: their pixels are not kept.
    const bool moved = eng_scene.surface_count || memcmp(fixed->matrix, view->uniforms.matrix, sizeof(fixed->matrix));
    if (moved) {
        memcpy(fixed->matrix, view->uniforms.matrix, sizeof(fixed->matrix));
        fixed->ready = false;
        eng_draw_occluders(fixed, &view->uniforms);
    } else if (!fixed->ready) {
        // The pyramid of the previous frame has the same camera.
        eng_dispatch_visibility(&fixed->indirect, sight, &fixed->pyramid, false, true);
        gpu_begin_pass(&(gpu_target){.image = fixed->surface, .load = GPU_CLEAR}, 1,
                       &(gpu_target){.image = fixed->depth, .load = GPU_CLEAR});
        eng_bind_pipeline(ENG_CACHE, false, !mirrored);
        eng_bind_geometry();
        gpu_uniform(GPU_VIEW, &view->uniforms, sizeof(view->uniforms));
        eng_draw_indirect(&fixed->indirect, ENG_CACHE, ENG_WHOLE);
        gpu_end_pass();
        eng_depth_pyramid(fixed);
        fixed->ready = true;
    }
    fixed->active = fixed->ready;
    fixed->indirect_view = true;
    eng_dispatch_visibility(&fixed->indirect, sight, &fixed->pyramid, true, moved);
    // The program evaluates the other cells. They are drawn after relighting.
    eng_cull_geometry(&frustum, focal, fixed->layers, out, ENG_GROUPS);
#if ENG_BLOOM_LAYOUT
    out->has_bloom = true;
#endif
    view->stale = false;
    return true;
}

static void eng_relight(const eng_view *view, const eng_effect_view *effects, unsigned features)
{
    const eng_static_view *fixed = &effects->fixed;
    const unsigned lighting = features & (ENG_LOCAL_LIGHTS | ENG_SHADOWS);
    eng_bind_pipeline(ENG_RELIGHT + lighting, false, false);
    eng_bind_effects(view, effects, features, 0, 0, false);
    if (!lighting) {
        float output[20] = {0};
        memcpy(output + 4, view->uniforms.light_direction, sizeof(view->uniforms.light_direction));
        memcpy(output + 8, view->uniforms.light_color, sizeof(view->uniforms.light_color));
        memcpy(output + 12, view->uniforms.ambient_sky, 2 * sizeof(view->uniforms.ambient_sky));
        gpu_uniform(GPU_OUTPUT, output, sizeof(output));
    }
    gpu_bind_image(GPU_TEXTURE, fixed->surface);
    gpu_bind_image(GPU_TEXTURE_2, fixed->depth);
    gpu_bind(GPU_MATERIALS, eng_instances_gpu);
    struct { float basis[16]; uint32_t layers[4]; } camera = {.layers = {fixed->layers, fixed->layers >> 32}};
    float *m = camera.basis;
    eng_rotation_matrix(view->transform.rotation, m);
    for (unsigned i = 0; i < 3; ++i) {
        m[i] /= view->focal_x;
        m[4+i] /= view->focal_y;
    }
    m[3] = 2.0f / view->width;
    m[7] = -2.0f / view->height;
    m[11] = view->lens.near / (view->lens.far - view->lens.near);
    memcpy(m + 12, view->uniforms.eye_or_clear, sizeof(float) * 3);
    m[15] = m[11] * view->lens.far;
    gpu_uniform(GPU_CAMERA, &camera, sizeof(camera));
    gpu_draw(3, 1);
}
