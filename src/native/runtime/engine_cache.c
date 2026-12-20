static SDL_GPUComputePipeline *eng_compute(const uint32_t *code, size_t bytes, bool pyramid)
{
    SDL_GPUComputePipeline *pipeline = SDL_CreateGPUComputePipeline(eng_device, &(SDL_GPUComputePipelineCreateInfo){
        .code = (const unsigned char *)code, .code_size = bytes, .entrypoint = "main",
        .format = SDL_GPU_SHADERFORMAT_SPIRV, .num_samplers = pyramid,
        .num_readonly_storage_buffers = pyramid ? 0 : 3, .num_readwrite_storage_buffers = pyramid ? 1 : 2,
        .num_uniform_buffers = !pyramid, .threadcount_x = pyramid ? 8 : 64,
        .threadcount_y = pyramid ? 8 : 1, .threadcount_z = 1
    });
    if (!pipeline) eng_sdl_error("cannot create visibility pipeline");
    return pipeline;
}

static void eng_release_static_view(eng_static_view *f)
{
    if (f->surface) {
        SDL_ReleaseGPUTexture(eng_device, f->surface);
        SDL_ReleaseGPUTexture(eng_device, f->depth);
        SDL_ReleaseGPUSampler(eng_device, f->nearest);
        SDL_ReleaseGPUBuffer(eng_device, f->pyramid);
        SDL_ReleaseGPUBuffer(eng_device, f->rows);
        SDL_ReleaseGPUBuffer(eng_device, f->visible);
        SDL_ReleaseGPUBuffer(eng_device, f->indirect);
        SDL_ReleaseGPUTransferBuffer(eng_device, f->reset);
        SDL_ReleaseGPUComputePipeline(eng_device, f->reduce);
        SDL_ReleaseGPUComputePipeline(eng_device, f->cull);
        free(f->draws);
    }
    *f = (eng_static_view){0};
}

// Each batch owns disjoint worst-case ranges for its LODs. The GPU picks
// exactly one range per row. No readback or indirect first-instance support.
static void eng_prepare_static_view(SDL_GPUCommandBuffer *commands, eng_static_view *f, const eng_view *view, bool mirrored)
{
    f->partition = eng_stationary_version;
    f->layers = view->rect.layers;
    f->width = view->width;
    f->height = view->height;
    f->mirrored = mirrored;
    f->surface = eng_effect_texture(SDL_GPU_TEXTUREFORMAT_R32G32_UINT,
        SDL_GPU_TEXTUREUSAGE_COLOR_TARGET | SDL_GPU_TEXTUREUSAGE_SAMPLER, f->width, f->height);
    f->depth = eng_effect_texture(SDL_GPU_TEXTUREFORMAT_D32_FLOAT,
        SDL_GPU_TEXTUREUSAGE_DEPTH_STENCIL_TARGET | SDL_GPU_TEXTUREUSAGE_SAMPLER, f->width, f->height);
    f->nearest = eng_effect_sampler(SDL_GPU_FILTER_NEAREST, false);
    f->reduce = eng_compute(eng_hiz_comp, sizeof(eng_hiz_comp), true);
    f->cull = eng_compute(eng_cull_comp, sizeof(eng_cull_comp), false);
    f->pyramid = eng_new_buffer(SDL_GPU_BUFFERUSAGE_COMPUTE_STORAGE_READ | SDL_GPU_BUFFERUSAGE_COMPUTE_STORAGE_WRITE,
        ((f->width+31)/32)*((f->height+31)/32)*65*sizeof(float));
    const size_t limit = eng_batch_count * ENG_LODS;
    f->draws = calloc(limit, sizeof(*f->draws));
    uint32_t *first = calloc(eng_batch_count, sizeof(*first));
    if (!f->draws || !first) eng_error("cannot allocate visible batch ranges");
    f->reset = eng_new_transfer(limit * sizeof(SDL_GPUIndexedIndirectDrawCommand));
    SDL_GPUIndexedIndirectDrawCommand *reset = eng_map(f->reset);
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
            reset[n] = (SDL_GPUIndexedIndirectDrawCommand){!mirrored && !b.mesh ? 18 : range.count, 0, range.first, 0, 0};
            offset += b.count;
        }
    }
    SDL_UnmapGPUTransferBuffer(eng_device, f->reset);
    const uint32_t bytes = eng_instance_count * (4*sizeof(uint32_t));
    f->rows = eng_new_buffer(SDL_GPU_BUFFERUSAGE_COMPUTE_STORAGE_READ | SDL_GPU_BUFFERUSAGE_GRAPHICS_STORAGE_READ,
                             bytes + eng_instance_count*sizeof(uint32_t));
    f->visible = eng_new_buffer(SDL_GPU_BUFFERUSAGE_GRAPHICS_STORAGE_READ | SDL_GPU_BUFFERUSAGE_COMPUTE_STORAGE_WRITE,
                                offset*sizeof(uint32_t));
    f->indirect = eng_new_buffer(SDL_GPU_BUFFERUSAGE_INDIRECT | SDL_GPU_BUFFERUSAGE_COMPUTE_STORAGE_WRITE,
                                 f->draw_count*sizeof(*reset));
    SDL_GPUTransferBuffer *upload = eng_new_transfer(bytes + eng_instance_count*sizeof(uint32_t));
    uint32_t *rows = eng_map(upload);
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
    SDL_UnmapGPUTransferBuffer(eng_device, upload);
    SDL_GPUCopyPass *copy = SDL_BeginGPUCopyPass(commands);
    eng_copy(copy, upload, 0, f->rows, bytes + f->occluders*sizeof(uint32_t), false);
    SDL_EndGPUCopyPass(copy);
    SDL_ReleaseGPUTransferBuffer(eng_device, upload);
}

// Use actual depth from this camera. Even an abrupt cut cannot hide newly
// exposed geometry behind last frame's buildings.
static void eng_depth_pyramid(SDL_GPUCommandBuffer *commands, eng_static_view *f)
{
    SDL_GPUComputePass *pass = SDL_BeginGPUComputePass(commands, NULL, 0,
        &(SDL_GPUStorageBufferReadWriteBinding){f->pyramid, true}, 1);
    SDL_BindGPUComputePipeline(pass, f->reduce);
    SDL_BindGPUComputeSamplers(pass, 0, &(SDL_GPUTextureSamplerBinding){f->depth, f->nearest}, 1);
    SDL_DispatchGPUCompute(pass, (f->width+31)/32, (f->height+31)/32, 1);
    SDL_EndGPUComputePass(pass);
}

static void eng_dispatch_visibility(SDL_GPUCommandBuffer *commands, const eng_view *view, eng_static_view *f)
{
    SDL_GPUCopyPass *copy = SDL_BeginGPUCopyPass(commands);
    eng_copy(copy, f->reset, 0, f->indirect, f->draw_count*sizeof(SDL_GPUIndexedIndirectDrawCommand), true);
    SDL_EndGPUCopyPass(copy);
    const float near = view->lens.near, far = view->lens.far;
    const uint32_t count = f->active ? f->moving : f->count;
    if (!count) return;
    struct { float matrix[16], extent[4], lens[4]; uint32_t limits[4]; } camera = {
        .extent = {f->width, f->height, f->width*view->focal_x*0.5f, f->height*view->focal_y*0.5f},
        .lens = {near, far, near/(far-near)*far, near/(far-near)}, .limits = {count}
    };
    memcpy(camera.matrix, view->uniforms.matrix, sizeof(camera.matrix));
    SDL_GPUComputePass *pass = SDL_BeginGPUComputePass(commands, NULL, 0,
        (SDL_GPUStorageBufferReadWriteBinding[]){{f->visible, true}, {f->indirect, false}}, 2);
    SDL_BindGPUComputePipeline(pass, f->cull);
    SDL_BindGPUComputeStorageBuffers(pass, 0, (SDL_GPUBuffer *[]){eng_instances_gpu, f->rows, f->pyramid}, 3);
    SDL_PushGPUComputeUniformData(commands, 0, &camera, sizeof(camera));
    SDL_DispatchGPUCompute(pass, (count+63)/64, 1, 1);
    SDL_EndGPUComputePass(pass);
}

static void eng_draw_indirect(SDL_GPUCommandBuffer *commands, SDL_GPURenderPass *pass, const eng_static_view *f)
{
    SDL_BindGPUVertexStorageBuffers(pass, 0, (SDL_GPUBuffer *[]){eng_leaves_gpu, eng_instances_gpu, f->visible}, 3);
    for (uint32_t i = 0; i < f->draw_count; ++i) {
        const eng_draw d = f->draws[i];
        const uint32_t constants[8] = {0, 1, d.first_visible, !f->mirrored && !d.mesh,
            (uint32_t)d.layers, (uint32_t)(d.layers >> 32)};
        SDL_PushGPUVertexUniformData(commands, 1, constants, sizeof(constants));
        SDL_DrawGPUIndexedPrimitivesIndirect(pass, f->indirect, i*sizeof(SDL_GPUIndexedIndirectDrawCommand), 1);
#ifdef ENG_STATS
        ++eng_stats.draws;
#endif
    }
}

// Wait for a second identical view before paying for the static pass.
// Material writes need no invalidation: the cache holds references, not color.
static bool eng_cached_view(SDL_GPUCommandBuffer *commands, eng_view *view, eng_visibility *out,
                            eng_effect_view *effects, bool mirrored)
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
        eng_prepare_static_view(commands, fixed, view, mirrored);
    }
    const eng_frustum frustum = eng_view_frustum(view);
    const float focal = view->focal_y * view->height * 0.5f;
    if (memcmp(fixed->matrix, view->uniforms.matrix, sizeof(fixed->matrix))) {
        memcpy(fixed->matrix, view->uniforms.matrix, sizeof(fixed->matrix));
        fixed->ready = false;
        SDL_GPUDepthStencilTargetInfo depth = {.texture = fixed->depth, .load_op = SDL_GPU_LOADOP_CLEAR,
            .store_op = SDL_GPU_STOREOP_STORE, .stencil_load_op = SDL_GPU_LOADOP_DONT_CARE,
            .stencil_store_op = SDL_GPU_STOREOP_DONT_CARE, .cycle = true};
        SDL_GPURenderPass *pass = SDL_BeginGPURenderPass(commands, NULL, 0, &depth);
        SDL_BindGPUGraphicsPipeline(pass, eng_get_pipeline(SDL_GPU_TEXTUREFORMAT_D32_FLOAT, mirrored, ENG_OCCLUDERS));
        eng_bind_geometry(pass);
        SDL_BindGPUVertexStorageBuffers(pass, 0, (SDL_GPUBuffer *[]){eng_leaves_gpu, eng_instances_gpu, fixed->rows}, 3);
        SDL_PushGPUVertexUniformData(commands, 0, &view->uniforms, sizeof(view->uniforms));
        SDL_PushGPUVertexUniformData(commands, 1, (uint32_t[]){0,1,4*eng_instance_count,0}, 16);
        if (fixed->occluders)
            SDL_DrawGPUIndexedPrimitives(pass, 36, fixed->occluders, eng_scene.meshes[0][0].first, 0, 0);
        SDL_EndGPURenderPass(pass);
        eng_depth_pyramid(commands, fixed);
    } else if (!fixed->ready) {
        eng_cull_geometry(commands, &frustum, focal, fixed->layers, out, ENG_FIXED_VIEW);
        SDL_GPUColorTargetInfo target = {.texture = fixed->surface, .load_op = SDL_GPU_LOADOP_CLEAR,
            .store_op = SDL_GPU_STOREOP_STORE, .cycle = true};
        SDL_GPUDepthStencilTargetInfo depth = {.texture = fixed->depth, .load_op = SDL_GPU_LOADOP_CLEAR,
            .store_op = SDL_GPU_STOREOP_STORE, .stencil_load_op = SDL_GPU_LOADOP_DONT_CARE,
            .stencil_store_op = SDL_GPU_STOREOP_DONT_CARE, .cycle = true};
        SDL_GPURenderPass *pass = SDL_BeginGPURenderPass(commands, &target, 1, &depth);
        SDL_BindGPUGraphicsPipeline(pass, eng_get_pipeline(SDL_GPU_TEXTUREFORMAT_R32G32_UINT, mirrored, ENG_CACHE));
        eng_bind_geometry(pass);
        SDL_PushGPUVertexUniformData(commands, 0, &view->uniforms, sizeof(view->uniforms));
        eng_draw_view(commands, pass, out, 0, !mirrored);
        SDL_EndGPURenderPass(pass);
        eng_depth_pyramid(commands, fixed);
        fixed->ready = true;
    }
    fixed->active = fixed->ready;
    fixed->indirect_view = true;
    eng_dispatch_visibility(commands, view, fixed);
    // Cached pixels reference ordinary rows. Grouped geometry has its own
    // immutable leaf buffer and must be submitted separately after relighting.
    if (eng_scene.set_count)
        eng_cull_geometry(commands, &frustum, focal, fixed->layers, out, ENG_GROUPS);
#if ENG_BLOOM_LAYOUT
    out->has_bloom = true;
#endif
    view->stale = false;
    return true;
}

static void eng_relight(SDL_GPUCommandBuffer *commands, SDL_GPURenderPass *pass, const eng_view *view,
                        const eng_effect_view *effects, unsigned features)
{
    const eng_static_view *fixed = &effects->fixed;
    const bool shadow = features & ENG_SHADOWS, local = features & ENG_LOCAL_LIGHTS;
    SDL_BindGPUGraphicsPipeline(pass, eng_get_pipeline(SDL_GPU_TEXTUREFORMAT_R8G8B8A8_UNORM_SRGB, false,
        ENG_RELIGHT + (features & (ENG_LOCAL_LIGHTS | ENG_SHADOWS))));
    eng_bind_effects(commands, pass, view, effects, features, 0, 0, false);
    if (!shadow && !local) {
        float output[12] = {0};
        memcpy(output + 4, view->uniforms.light_direction, sizeof(view->uniforms.light_direction));
        memcpy(output + 8, view->uniforms.light_color, sizeof(view->uniforms.light_color));
        SDL_PushGPUFragmentUniformData(commands, 0, output, sizeof(output));
    }
    SDL_BindGPUFragmentSamplers(pass, shadow ? 4 : 0, (SDL_GPUTextureSamplerBinding[]){
        {fixed->surface, fixed->nearest}, {fixed->depth, fixed->nearest}}, 2);
    SDL_BindGPUFragmentStorageBuffers(pass, local ? 2 : 0, &eng_instances_gpu, 1);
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
    SDL_PushGPUFragmentUniformData(commands, shadow ? 2 : 1, &camera, sizeof(camera));
    SDL_DrawGPUPrimitives(pass, 3, 1, 0, 0);
}
