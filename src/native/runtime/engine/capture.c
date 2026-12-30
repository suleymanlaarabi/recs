// Screenshots and the end of the run.

// A live window can have no image ready yet.
static bool eng_draw_capture(void)
{
    for (unsigned i = 0; i < 100 && !eng_pixels.buffer; ++i) {
        eng_capturing = true;
        eng_render_frame();
        eng_capturing = false;
        gpu_check(vkDeviceWaitIdle(gpu.device), "cannot finish the captured frame");
        if (!eng_pixels.buffer) SDL_Delay(5);
    }
    return eng_pixels.buffer != NULL;
}

// Draw the state after the last tick and write it as a PNG.
ENG_API void eng_capture(void)
{
    // The run ends here. Report a failure of its last frame.
    eng_wait_renderer();
    if (!eng_screenshot)
        return;
    if (!eng_screen_count)
        eng_error("no open Window to capture");
    if (!SDL_SavePNG)
        eng_error("--screenshot needs SDL 3.4 or later");
    if (!eng_draw_capture())
        eng_error("cannot draw the captured Window");
    gpu_check(vkDeviceWaitIdle(gpu.device), "cannot finish the captured frame");
    const bool bgr = gpu.surface_format == VK_FORMAT_B8G8R8A8_SRGB || gpu.surface_format == VK_FORMAT_B8G8R8A8_UNORM;
    SDL_Surface *image = SDL_CreateSurfaceFrom((int)eng_pixels_width, (int)eng_pixels_height,
        bgr ? SDL_PIXELFORMAT_BGRX32 : SDL_PIXELFORMAT_RGBX32, eng_pixels.data, (int)eng_pixels_width * 4);
    if (!image || !SDL_SavePNG(image, eng_screenshot))
        eng_sdl_error("cannot write the screenshot");
    SDL_DestroySurface(image);
    gpu_retire(&eng_pixels);
}

ENG_API void eng_shutdown(void)
{
    eng_join_renderer();
#if ENG_UI
    if (UI_ATK) {
    ui_access_shutdown();
    }
    ui_shutdown();
#endif
    if (ENG_EFFECTS & 56) {
    eng_free_surfaces();
    }
    eng_release_device();
    eng_free_avatars();
    eng_free_dynamics();
    while (eng_target_count) eng_release_target(&eng_targets[--eng_target_count]);
    for (size_t i = 0; i < eng_window_count; ++i)
        eng_destroy_window(&eng_windows[i]);
    free(eng_script);
    if (eng_video)
        SDL_QuitSubSystem(SDL_INIT_VIDEO);
    free(eng_items);
    free(eng_material_words);
    free(eng_material_rows);
    free(eng_material_free);
    free(eng_paints);
    eng_free_glides();
    free(eng_anchor_items);
    for (size_t i = 0; i < eng_canvas_count; i++) eng_destroy_window(&eng_canvases[i]);
    free(eng_canvases);
    free(eng_canvas_slots.slots);
    free(eng_targets);
    free(eng_target_slots.slots);
    free(eng_panels);
    free(eng_windows);
    free(eng_screens);
    if (ENG_HIERARCHY) {
    if (!eng_scene.node_count) {
        free(eng_nodes);
        free(eng_motions);
    }
    free(eng_updates);
    free(eng_refs);
    free(eng_glyph_rows);
    free(eng_late_rows);
    }
    free(eng_row_scratch);
    free(eng_retained_cells);
    free(eng_anchor_blocks);
    free(eng_anchor_culls);
    free(eng_anchor_kept);
    free(eng_anchor_slices);
    free(eng_instance_bounds);
    free(eng_instance_batches);
    free(eng_visibilities);
    if (ENG_SCENE_INDEX) {
    free(eng_tree);
    free(eng_refit);
    free(eng_survivors);
    free(eng_block_survivors);
    free(eng_candidates);
    }
    free(eng_marks);
    free(eng_batches);
    free(eng_batch_slots);
    free(eng_lights);
    if (ENG_EFFECTS & 2) {
    free(eng_casters);
    free(eng_caster_changes);
    if (ENG_HIERARCHY) {
    free(eng_mobile);
    free(eng_mobile_rows);
    }
    }
    if (ENG_EFFECTS & 1) {
    free(eng_local_lights);
    }
    free(eng_views);
    eng_free_packets();
}
