// Draws views into canvases and windows.

/* UI overlay */
static void eng_hud(eng_view *view, gpu_image *surface, uint32_t x, uint32_t y, uint32_t w, uint32_t h)
{
#if ENG_UI
    if (view->camera == view->window) return;
    eng_target *canvas = eng_find_target(view->camera);
    if (!canvas) return;
    ui_draw(canvas,surface,(eng_rect){x,y,w,h});
#endif
}
static void eng_render_target(eng_target *window, gpu_image *surface);

static void eng_render_canvas(eng_target *w)
{
    if (w->rendering || w->rendered) return;
    w->rendered = true;
    if (w->canvas && !w->invalidated) {
        if (!w->has_scene || !w->scene_dirty || eng_particle_clock-w->last_render < w->refresh) return;
    }
    if (!w->canvas) {
        VkPhysicalDeviceProperties properties;
        vkGetPhysicalDeviceProperties(gpu.physical,&properties);
        if (w->pixel_width > properties.limits.maxImageDimension2D ||
            w->pixel_height > properties.limits.maxImageDimension2D)
            eng_error("CameraCanvas exceeds device image limit");
        w->canvas = gpu_new_image(gpu.surface_format,VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT,
                                  w->pixel_width,w->pixel_height);
    }
    w->rendering = true;
    eng_render_target(w,w->canvas);
    gpu_transition(w->canvas,GPU_SAMPLED,false);
    w->rendering = w->invalidated = w->scene_dirty = false;
    w->last_render = eng_particle_clock;
}

// The pixels of the captured frame, valid once the GPU is idle.
static gpu_slice eng_pixels;
static bool eng_capturing;
static uint32_t eng_pixels_width, eng_pixels_height;
static void eng_read_back(gpu_image *surface)
{
    if (!eng_capturing)
        return;
    eng_pixels_width = surface->width;
    eng_pixels_height = surface->height;
    gpu_retire(&eng_pixels);
    eng_pixels = gpu_new_slice((size_t)surface->width * surface->height * 4, GPU_MAPPED);
    gpu_transition(surface, GPU_COPY_SOURCE, false);
    gpu_flush_barriers();
    vkCmdCopyImageToBuffer(gpu.commands, surface->handle, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, eng_pixels.buffer, 1,
        &(VkBufferImageCopy){.bufferOffset = eng_pixels.offset,
            .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
            .imageExtent = {surface->width, surface->height, 1}});
    gpu_hazard(VK_PIPELINE_STAGE_2_COPY_BIT, VK_ACCESS_2_TRANSFER_WRITE_BIT,
               VK_PIPELINE_STAGE_2_HOST_BIT, VK_ACCESS_2_HOST_READ_BIT);
}

static void eng_render_window(eng_target *window)
{
    if (window->minimized || !window->pixel_width || !window->pixel_height)
        return;
    // A single window can pace submission without dropping a prepared frame.
    // Other windows must never wait for an occluded sibling.
    gpu_image *surface = gpu_acquire(&window->swapchain, window->pixel_width, window->pixel_height,
                                     eng_screen_count == 1);
    GPU_MARK(acquire);
    if (!surface)
        return;
    eng_render_target(window,surface);
    if (window == eng_screens)
        eng_read_back(surface);
}

static void eng_render_target(eng_target *window, gpu_image *surface)
{
    const uint32_t width = surface->width, height = surface->height;
    const bool encode = gpu_surface_encodes();
    // At least one and a half pixels per logical one.
    eng_dense = window->width && width * 2 >= window->width * 3;
    const eng_color clear = window->clear;
    const float red = eng_linear(clear.r), green = eng_linear(clear.g), blue = eng_linear(clear.b);
    gpu_target target = {.image = surface, .load = GPU_CLEAR, .clear = {red, green, blue, 1}};
    if (encode)
        memcpy(target.clear, (float[]){clear.r / 255.0f, clear.g / 255.0f, clear.b / 255.0f}, 3 * sizeof(float));
    // The first nonempty view clears the entire attachment, including uncovered pixels.

    size_t first = 0, end = eng_view_count;
    while (first < end) {
        const size_t middle = first + (end - first) / 2;
        if (eng_views[middle].window < window->id)
            first = middle + 1;
        else
            end = middle;
    }
    bool past_view = false, mirrored = eng_mirrored;
    if (ENG_ANCHORS) {
    mirrored |= eng_mirrored_anchors != 0;
    }
    for (size_t i = 0; i < eng_scene.set_count; ++i)
        mirrored |= eng_scene.sets[i].mirrored;
    for (size_t i = first; i < eng_view_count && eng_views[i].window == window->id; ++i) {
        eng_view *view = &eng_views[i];
        const eng_viewport rect = view->rect;
        uint32_t x = (uint32_t)((double)rect.x * width);
        uint32_t y = (uint32_t)((double)rect.y * height);
        uint32_t w = (uint32_t)((double)(rect.x + rect.width) * width) - x;
        uint32_t h = (uint32_t)((double)(rect.y + rect.height) * height) - y;
        eng_target *canvas = eng_find_target(view->camera);
        if (canvas && canvas != window) {
            eng_rect fit = eng_fit(canvas,x,y,w,h);
            x = fit.x;
            y = fit.y;
            w = fit.w;
            h = fit.h;
        }
        view->left = x;
        view->top = y;
        if (!w || !h) {
            view->width = view->height = 0;
            continue;
        }
        eng_view_matrix(view, w, h, true);
        const eng_frustum panel_frustum = eng_panel_count ? eng_view_frustum(view) : (eng_frustum){0};
        for (size_t j = 0; j < eng_panel_count; j++) {
            const eng_panel *panel = eng_panels+j;
            eng_target *canvas = eng_find_target(panel->camera);
            eng_screen_rect rect;
            if (canvas && eng_panel_rect(panel,view,&panel_frustum,canvas->width,canvas->height,&rect)) eng_render_canvas(canvas);
        }
        eng_visibility *visibility = &eng_visibilities[i];
        eng_effect_view *effects = ENG_EFFECTS ? eng_view_effects(visibility, view) : NULL;
        if ((view->overlay || !(ENG_PERSISTENT && eng_cached_view(view, visibility, effects, mirrored)))
            && view->stale)
            eng_cull_view(view, visibility);
        GPU_MARK(cull);
        if (eng_scene.model_count) {
            const eng_frustum frustum = eng_view_frustum(view);
            eng_cull_avatars(&visibility->avatars, &frustum, view->focal_y * view->height * 0.5f, view->rect.layers, false);
        }
        unsigned features = 0;
        if (ENG_EFFECTS) {
        features = eng_prepare_effects(view, visibility, effects, mirrored);
        // The glow would cover what the view is drawn over.
        if (view->overlay) features &= ~ENG_BLOOM;
#if ENG_BLOOM_LAYOUT
        if (features & ENG_BLOOM) {
            eng_render_bloom_view(&target, view, visibility, effects, features,
                                  x, y, w, h, (float[]){red, green, blue}, mirrored, encode);
            target.load = GPU_LOAD;
            eng_hud(view,surface,x,y,w,h);
            past_view = true;
            continue;
        }
#endif
        }
        gpu_target depth = {.image = eng_depth(window, width, height), .load = GPU_CLEAR, .transient = true};
        if (ENG_EFFECTS & 1) {
        if (effects->local.beam_count) depth.transient = false;
        }
        if (ENG_EFFECTS & 56) {
        if (eng_has_surfaces()) depth.transient = false;
        }
        if (view->fog || view->contact) depth.transient = false;
        gpu_begin_pass(&target, 1, &depth);
        target.load = GPU_LOAD;
        eng_bind_pipeline(features, false, !mirrored);
        eng_bind_geometry();
        gpu_viewport(x, y, w, h);
        gpu_scissor(x, y, w, h);
        if (ENG_EFFECTS || eng_scene.model_count || eng_scene.surface_count) {
        eng_bind_effects(view, effects, features, x, y, encode);
        } else {
        gpu_uniform(GPU_OUTPUT, (float[4]){encode, 0, 0, 0}, 16);
        }
        if (past_view && !view->overlay) {
            const eng_uniforms background = {.eye_or_clear = {red, green, blue, 1}};
            gpu_uniform(GPU_VIEW, &background, sizeof(background));
            gpu_draw(3, 1);
        }
        gpu_uniform(GPU_VIEW, &view->uniforms, sizeof(view->uniforms));
        eng_draw_view(visibility, features, ENG_WHOLE, !mirrored);
        if (eng_scene.dynamic) {
            const eng_frustum frustum = eng_view_frustum(view);
            eng_draw_dynamics(&frustum, view->focal_y * view->height * 0.5f, features, view->rect.layers, false);
        }
        eng_draw_avatars(&visibility->avatars, ENG_AVATARS + features, view->rect.layers);
        eng_draw_panels(view,false);
        eng_draw_sheer(features);
        gpu_end_pass();
        GPU_MARK(opaque);
        if (ENG_EFFECTS) {
        eng_contact_view(&target, depth.image, view, effects, x, y, encode, false);
        eng_fog_view(&target, 1, depth.image, view, x, y, encode, false);
        }
        if (ENG_EFFECTS & 56) {
        eng_surfaces(target, depth.image, view, effects, features, x, y, encode, false);
        }
        if (ENG_EFFECTS & 1) {
        eng_beams(target, depth.image, view, &effects->local, x, y, encode, false);
        }
        GPU_MARK(surfaces);
        eng_hud(view,surface,x,y,w,h);
        past_view = true;
    }
    if (!past_view) {
        gpu_begin_pass(&target, 1, NULL);
        gpu_end_pass();
    }
#if ENG_UI
    ui_draw(window, surface, (eng_rect){0,0,width,height});
#endif
    GPU_MARK(ui);
}

// Free what a target holds on the device. The rest refills a new one.
static void eng_unload_target(eng_target *target)
{
#if ENG_UI
    ui_unload_layer(target->ui);
#endif
    gpu_retire_image(&target->canvas);
    gpu_retire_image(&target->depth);
    gpu_close_swapchain(&target->swapchain);
}

static void eng_release_target(eng_target *target)
{
    if (gpu.device) eng_unload_target(target);
#if ENG_UI
    ui_release_layer(target->ui);
#endif
}
