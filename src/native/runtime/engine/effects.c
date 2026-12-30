// Owns, prepares and binds the effects of a view.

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
