static void eng_release_static_view(eng_static_view *f)
{
    gpu_retire_image(&f->surface);
    gpu_retire_image(&f->depth);
    gpu_retire(&f->pyramid);
    gpu_retire(&f->rows);
    gpu_retire(&f->visible);
    gpu_retire(&f->indirect);
    free(f->reset);
    free(f->draws);
    *f = (eng_static_view){0};
}

// Each batch owns disjoint worst-case ranges for its LODs. The GPU picks
// exactly one range per row. No readback or indirect first-instance support.
static void eng_prepare_static_view(eng_static_view *f, const eng_view *view, bool mirrored)
{
    f->partition = eng_stationary_version;
    f->layers = view->rect.layers;
    f->width = view->width;
    f->height = view->height;
    f->mirrored = mirrored;
    f->surface = gpu_new_image(VK_FORMAT_R32G32_UINT, VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT, f->width, f->height);
    f->depth = gpu_new_image(VK_FORMAT_D32_SFLOAT, VK_IMAGE_USAGE_DEPTH_STENCIL_ATTACHMENT_BIT, f->width, f->height);
    f->pyramid = gpu_new_slice(((f->width+31)/32)*((f->height+31)/32)*65*sizeof(float), GPU_LOCAL);
    const size_t limit = eng_batch_count * ENG_LODS;
    f->draws = calloc(limit, sizeof(*f->draws));
    uint32_t *first = calloc(eng_batch_count, sizeof(*first));
    f->reset = calloc(limit, sizeof(*f->reset));
    if (!f->draws || !f->reset || !first) eng_error("cannot allocate visible batch ranges");
    uint32_t offset = 0;
    for (unsigned i = 0; i < eng_batch_count; ++i) {
        const eng_batch b = eng_batches[i];
        if (!(b.layers & f->layers)) continue;
        first[i] = f->draw_count;
        const unsigned levels = b.mesh == 0 || b.mesh == 5 ? 1 : ENG_LODS;
        for (unsigned l = 0; l < levels; ++l) {
            const eng_range range = eng_scene.meshes[b.mesh][l];
            const unsigned n = f->draw_count++;
            f->draws[n] = (eng_draw){.first_visible = offset, .mesh = b.mesh, .level = l,
                .layers = b.layers & f->layers};
            f->reset[n] = (VkDrawIndexedIndirectCommand){!mirrored && !b.mesh ? 18 : range.count, 0, range.first, 0, 0};
            offset += b.count;
        }
    }
    f->visible = gpu_new_slice(offset * sizeof(uint32_t), GPU_LOCAL);
    // Occluder rows follow the instance rows.
    uint32_t *rows = gpu_rewrite(&f->rows, (size_t)eng_instance_count * 5 * sizeof(*rows));
    for (unsigned moving = 1;; --moving) {
        for (uint32_t i = 0; i < eng_instance_count; ++i) {
            if (eng_mobile[i] != moving) continue;
            const uint16_t batch = eng_instance_batches[i];
            const eng_batch b = eng_batches[batch];
            if (!(b.layers & f->layers)) continue;
            const uint32_t k = first[batch];
            uint32_t *row = rows + 4*f->count++;
            row[0] = i;
            // Batch count is bounded by UINT16_MAX / ENG_LODS.
            row[1] = k | ((uint32_t)b.mesh << 16);
            row[2] = f->draws[k].first_visible;
            row[3] = b.mesh == 0 || b.mesh == 5 ? 0 : b.count;
            if (!moving && !b.mesh && eng_instance_bounds[i].radius >= 3)
                rows[4*eng_instance_count + f->occluders++] = i;
        }
        if (!moving) break;
        f->moving = f->count;
    }
    free(first);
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

static void eng_dispatch_visibility(const eng_view *view, eng_static_view *f)
{
    // The shader appends to fresh commands. No reset copy is needed.
    memcpy(gpu_rewrite(&f->indirect, f->draw_count*sizeof(*f->reset)), f->reset, f->draw_count*sizeof(*f->reset));
    const float near = view->lens.near, far = view->lens.far;
    const uint32_t count = f->active ? f->moving : f->count;
    if (!count) return;
    struct { float matrix[16], extent[4], lens[4]; uint32_t limits[4]; } camera = {
        .extent = {f->width, f->height, f->width*view->focal_x*0.5f, f->height*view->focal_y*0.5f},
        .lens = {near, far, near/(far-near)*far, near/(far-near)}, .limits = {count}
    };
    memcpy(camera.matrix, view->uniforms.matrix, sizeof(camera.matrix));
    // Wait for the depth pyramid, and for the previous frame to draw its rows.
    gpu_hazard(VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT | VK_PIPELINE_STAGE_2_VERTEX_SHADER_BIT,
               VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT, VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT,
               VK_ACCESS_2_SHADER_STORAGE_READ_BIT | VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT);
    gpu_dispatch(eng_cull_pipeline, (gpu_slice[]){eng_instances_gpu, f->rows, f->pyramid, f->visible, f->indirect}, 5,
                 NULL, &camera, sizeof(camera), (count+63)/64, 1);
    gpu_hazard(VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT, VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT,
               VK_PIPELINE_STAGE_2_VERTEX_SHADER_BIT | VK_PIPELINE_STAGE_2_DRAW_INDIRECT_BIT,
               VK_ACCESS_2_SHADER_STORAGE_READ_BIT | VK_ACCESS_2_INDIRECT_COMMAND_READ_BIT);
}

static void eng_draw_indirect(const eng_static_view *f)
{
    gpu_bind(GPU_ROWS, eng_instances_gpu);
    gpu_bind(GPU_VISIBLE, f->visible);
    for (uint32_t i = 0; i < f->draw_count; ++i) {
        const eng_draw d = f->draws[i];
        const eng_draw_constants constants = {0, 1, d.first_visible, !f->mirrored && !d.mesh, d.layers};
        gpu_constants(&constants, sizeof(constants));
        gpu_draw_indirect(f->indirect, i*sizeof(VkDrawIndexedIndirectCommand));
#ifdef ENG_STATS
        ++eng_stats.draws;
#endif
    }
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
            || eng_instance_count > 65535*64) return false;
        bool bloom = false;
        for (size_t i = 0; i < eng_batch_count; ++i)
            bloom |= eng_batches[i].bloom && (eng_batches[i].layers & view->rect.layers);
        if (!bloom) return false;
        eng_prepare_static_view(fixed, view, mirrored);
    }
    const eng_frustum frustum = eng_view_frustum(view);
    const float focal = view->focal_y * view->height * 0.5f;
    if (memcmp(fixed->matrix, view->uniforms.matrix, sizeof(fixed->matrix))) {
        memcpy(fixed->matrix, view->uniforms.matrix, sizeof(fixed->matrix));
        fixed->ready = false;
        gpu_begin_pass(NULL, 0, &(gpu_target){.image = fixed->depth, .load = GPU_CLEAR});
        eng_bind_pipeline(ENG_OCCLUDERS, false, !mirrored);
        eng_bind_geometry();
        gpu_bind(GPU_ROWS, eng_instances_gpu);
        gpu_bind(GPU_VISIBLE, fixed->rows);
        gpu_uniform(GPU_VIEW, &view->uniforms, sizeof(view->uniforms));
        const eng_draw_constants constants = {0, 1, 4*(uint32_t)eng_instance_count, 0, 0};
        gpu_constants(&constants, sizeof(constants));
        if (fixed->occluders)
            gpu_draw_indexed(36, fixed->occluders, eng_scene.meshes[0][0].first);
        gpu_end_pass();
        eng_depth_pyramid(fixed);
    } else if (!fixed->ready) {
        eng_cull_geometry(&frustum, focal, fixed->layers, out, ENG_FIXED_VIEW);
        gpu_begin_pass(&(gpu_target){.image = fixed->surface, .load = GPU_CLEAR}, 1,
                       &(gpu_target){.image = fixed->depth, .load = GPU_CLEAR});
        eng_bind_pipeline(ENG_CACHE, false, !mirrored);
        eng_bind_geometry();
        gpu_uniform(GPU_VIEW, &view->uniforms, sizeof(view->uniforms));
        eng_draw_view(out, !mirrored);
        gpu_end_pass();
        eng_depth_pyramid(fixed);
        fixed->ready = true;
    }
    fixed->active = fixed->ready;
    fixed->indirect_view = true;
    eng_dispatch_visibility(view, fixed);
    // Cached pixels reference ordinary rows. Grouped geometry has its own
    // immutable leaf buffer and must be submitted separately after relighting.
    if (eng_scene.set_count)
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
        float output[12] = {0};
        memcpy(output + 4, view->uniforms.light_direction, sizeof(view->uniforms.light_direction));
        memcpy(output + 8, view->uniforms.light_color, sizeof(view->uniforms.light_color));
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
