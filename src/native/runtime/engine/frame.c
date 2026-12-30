// One frame of the renderer.

// Write the interpolated poses into the rows of this frame before any pass.
static void eng_dispatch_glides(void)
{
    if (!eng_row_glides.count && !eng_anchor_glides.count) return;
    uint32_t *clock = gpu_rewrite(&eng_clocks_gpu, eng_cadence_count * 2 * sizeof(*clock));
    for (uint32_t i = 0; i < eng_cadence_count; ++i) {
        clock[2*i] = eng_cadences[i].tick;
        memcpy(&clock[2*i + 1], &eng_cadences[i].progress, sizeof(float));
    }
    for (unsigned i = 0; i < 2; ++i) {
        eng_glide_set *set = i ? &eng_anchor_glides : &eng_row_glides;
        if (!set->count) continue;
        eng_sort_glides(set);
        const gpu_slice moves = gpu_sync(&set->mirror, set->moves, set->count, sizeof(*set->moves));
        const uint32_t constants[2] = {set->count, sizeof(eng_item) / 4};
        gpu_dispatch(eng_glide_pipeline, (gpu_slice[]){moves, eng_clocks_gpu, i ? eng_anchor_gpu : eng_instances_gpu}, 3, NULL,
                     constants, sizeof(constants), (set->count + 63) / 64, 1);
    }
    gpu_hazard(VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT, VK_ACCESS_2_SHADER_STORAGE_WRITE_BIT,
               VK_PIPELINE_STAGE_2_COMPUTE_SHADER_BIT | VK_PIPELINE_STAGE_2_VERTEX_SHADER_BIT
                   | VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT, VK_ACCESS_2_SHADER_STORAGE_READ_BIT);
}

static void eng_render_frame(void)
{
    if (eng_virtual || !gpu.device || gpu.lost)
        return;
    size_t first = 0;
    while (first < eng_screen_count
           && eng_screens[first].minimized)
        ++first;
    if (first == eng_screen_count)
        return;
    #ifdef ENG_STATS
    const uint64_t stats_begin = recs_now(), previous_draws = eng_stats.draws;
    gpu_stats.last = stats_begin;
    #endif
    if (!gpu_begin_frame())
        return;
    if (!eng_vertices_gpu.buffer)
        eng_upload_static();
    if (eng_scene.texture_count) eng_bind_textures();
    if (eng_scene.model_count) eng_begin_avatars();
    if (eng_scene.dynamic) eng_begin_dynamics();
    if (ENG_ANCHORS) {
    if (eng_anchor_items)
        eng_anchor_gpu = gpu_sync(&eng_anchor_mirror, eng_anchor_items, eng_scene.route_count, sizeof(eng_item));
    }
    if (eng_item_count)
        eng_instances_gpu = gpu_sync(&eng_item_mirror, eng_items, eng_item_count, sizeof(eng_item));
    if (eng_scene.surface_count) {
        eng_begin_materials();
        eng_materials_gpu = gpu_sync(&eng_material_mirror, eng_material_words, eng_material_count,
                                     eng_scene.material_stride * sizeof(uint32_t));
    }
    eng_dispatch_glides();
    eng_visibilities = eng_reserve(eng_visibilities, &eng_visibility_capacity, eng_view_count,
                                   sizeof(*eng_visibilities));
    while (eng_visibility_count < eng_view_count)
        eng_visibilities[eng_visibility_count++] = (eng_visibility){0};
    if (ENG_EFFECTS) {
    for (size_t i = eng_view_count; i < eng_visibility_count; ++i) {
        eng_release_effects(eng_visibilities[i].effects);
        eng_visibilities[i].effects = NULL;
    }
    }
    // Animated surfaces and dependent screens invalidate a cached scene even
    // when the camera and opaque geometry did not move.
    const bool animated = eng_has_surfaces() || eng_avatar_count;
    for (size_t i = 0; i < eng_target_count; i++) {
        eng_target *w = eng_targets+i;
        w->rendered = w->displayed = false;
        if (w->has_scene && animated) w->scene_dirty = true;
    }
    // A scene depends on every changed screen except its own. Remembering one
    // source and whether there is another answers that without a search.
    const eng_target *source = NULL;
    bool several = false;
    for (size_t i = 0; i < eng_panel_count; i++) {
        eng_target *w = eng_find_target(eng_panels[i].camera);
        if (!w || w->displayed) continue;
        w->displayed = true;
        if (w->invalidated || (w->has_scene && w->scene_dirty)) {
            several |= source != NULL;
            source = w;
        }
    }
    for (size_t i = 0; i < eng_target_count; i++) {
        eng_target *w = eng_targets+i;
        if (!w->has_scene || w->scene_dirty || !(several || (source && source != w))) continue;
        w->scene_dirty = true;
        if (w->displayed && !w->invalidated) {
            several |= source != NULL;
            source = w;
        }
    }
    for (size_t i = first; i < eng_screen_count && !gpu.lost; ++i)
        eng_render_window(&eng_screens[i]);
    #ifdef ENG_STATS
    const uint64_t stats_now = recs_now();
    if (eng_stats.draws != previous_draws) {
        const uint64_t frame = eng_stats.last ? stats_now - eng_stats.last : 0;
        if (frame && eng_stats.samples < sizeof(eng_stats.intervals) / sizeof(*eng_stats.intervals))
            eng_stats.intervals[eng_stats.samples++] = frame;
        eng_stats.worst = frame > eng_stats.worst ? frame : eng_stats.worst;
        eng_stats.last = stats_now;
        eng_stats.cpu += stats_now - stats_begin;
        if (!eng_stats.frames++)
            eng_stats.start = stats_now;
        if (stats_now - eng_stats.start >= UINT64_C(1000000000)) {
            const double frames = (double)(eng_stats.frames - 1);
            qsort(eng_stats.intervals, eng_stats.samples, sizeof(uint64_t), eng_interval_order);
            printf("fps %.1f p99_ms %.2f worst_ms %.2f render_cpu_us %.0f direct_triangles %.0f direct_instances %.0f draws %.0f\n",
                frames * 1e9 / (double)(stats_now - eng_stats.start),
                (double)eng_stats.intervals[eng_stats.samples * 99 / 100] / 1e6, (double)eng_stats.worst / 1e6,
                (double)eng_stats.cpu / 1e3 / (frames + 1), (double)eng_stats.triangles / (frames + 1),
                (double)eng_stats.instances / (frames + 1), (double)eng_stats.draws / (frames + 1));
            printf("threads_us simulation %.0f blocked %.0f | propagate %.0f replay %.0f render %.0f\n",
                (double)eng_stats.simulation / 1e3 / (frames + 1), (double)eng_stats.blocked / 1e3 / (frames + 1),
                (double)eng_stats.propagate / 1e3 / (frames + 1), (double)eng_stats.replay / 1e3 / (frames + 1),
                (double)eng_stats.cpu / 1e3 / (frames + 1));
            for (unsigned i = 0; i < 2; ++i)
                printf("gpu_%s clusters %.0f instances %.0f triangles %.0f\n", i ? "shadows" : "views",
                    (double)eng_stats.clusters[i] / (frames + 1), (double)eng_stats.selected[i] / (frames + 1),
                    (double)eng_stats.selected_triangles[i] / (frames + 1));
            gpu_print_marks(frames + 1);
            fflush(stdout);
            memset(&eng_stats, 0, sizeof(eng_stats));
            eng_stats.last = stats_now;
        }
    }
    #endif
    const uint64_t frame = gpu.frame;
    if (!gpu.lost && gpu_end_frame() && gpu.frame != frame)
        eng_retrying = false;
    GPU_MARK(submit);
}

// Publish ordinary and grouped caster bounds together, once per frame.
static void eng_render_packet(void)
{
    if (ENG_EFFECTS & 2) {
    if (eng_caster_change_count) ++eng_caster_version;
    }
    if (eng_scene.dynamic) eng_refresh_levels();
    // Only the last frame of a screenshot run is drawn. The others leave the
    // same state as the frames of a minimized window. Measurement builds draw all.
#ifndef ENG_STATS
    if (!eng_offscreen)
#endif
        eng_render_frame();
    if (ENG_EFFECTS & 2) {
    eng_caster_change_count = 0;
    }
}
