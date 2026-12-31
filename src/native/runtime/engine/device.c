// Releases the GPU device and recreates it after a loss.

// Every resource goes with the device. CPU tables stay and refill a new one.
static void eng_release_device(void)
{
    if (!gpu.device)
        return;
    for (size_t i = 0; i < eng_target_count; ++i)
        eng_unload_target(&eng_targets[i]);
    for (size_t i = 0; i < eng_screen_count; ++i)
        eng_unload_target(&eng_screens[i]);
    gpu_retire(&eng_vertices_gpu);
    gpu_retire(&eng_indices_gpu);
    gpu_retire(&eng_leaves_gpu);
    gpu_retire(&eng_shapes_gpu);
    gpu_retire(&eng_clocks_gpu);
    eng_release_avatars();
    eng_release_dynamics();
    for (uint32_t i = 0; eng_images && i < eng_scene.texture_count; ++i) gpu_retire_image(&eng_images[i]);
    free(eng_images);
    eng_images = NULL;
    gpu_retire_image(&eng_ripples);
    gpu_release_mirror(&eng_item_mirror);
    gpu_release_mirror(&eng_material_mirror);
    gpu_release_mirror(&eng_anchor_mirror);
    gpu_release_mirror(&eng_row_glides.mirror);
    gpu_release_mirror(&eng_anchor_glides.mirror);
    for (size_t i = 0; i < eng_visibility_count; ++i) {
        if (ENG_EFFECTS) {
        eng_release_effects(eng_visibilities[i].effects);
        }
        eng_release_visibility(&eng_visibilities[i]);
    }
    eng_visibility_count = 0;
    eng_release_gpu_scene();
    vkDeviceWaitIdle(gpu.device);
    eng_destroy_pipelines();
    gpu_close();
}

// A lost device takes the whole frame with it. Before the next packet, rebuild
// graphics state from the CPU tables without replacing any window or entity.
// Allow another recovery only after a successful frame. The renderer is idle.
static bool eng_retrying;
static void eng_recreate_device(void)
{
    if (eng_retrying)
        eng_error("cannot recover the Vulkan device");
    eng_retrying = true;
    eng_release_device();
    gpu_open();
    gpu.readable = eng_screenshot || getenv("RECS_CONTROL");
    for (size_t i = 0; i < eng_screen_count; ++i)
        eng_claim_screen(&eng_screens[i], eng_find_window(eng_screens[i].id)->native);
    eng_due |= 268u;
    ++eng_stationary_version;
#if ENG_UI
    // The new surface can encode colors differently.
    eng_dirty |= 1024u;
#endif
}
