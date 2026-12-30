// Bloom and the final composition.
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
