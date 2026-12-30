// Glow targets, light beams, contact shadows and fog.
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
