// The renderer's half of the packets, see packet.c.

// The last sections that later poses can change.
static eng_stream eng_kept[ENG_SECTIONS];
// Rows of every mesh run, linked to free them.
typedef struct eng_run_rows { struct eng_run_rows *next; uint32_t count; char rows[]; } eng_run_rows;
static eng_run_rows *eng_runs;

// Match the windows and canvases of the simulation, in its order.
static void eng_replay_targets(const eng_packet *packet)
{
    for (size_t i = 0; i < packet->window_count + packet->canvas_count; ++i) {
        const eng_target_state *state = &packet->targets[i];
        eng_target *target = NULL;
        if (i < packet->window_count) {
            // Main opens and closes screens itself.
            for (size_t j = 0; j < eng_screen_count && !target; ++j)
                if (eng_screens[j].id == state->id) target = &eng_screens[j];
            if (!target) continue;
        } else {
            const size_t place = i - packet->window_count;
            size_t found = eng_find_slot(&eng_target_slots, state->id);
            if (found >= eng_target_count || eng_targets[found].id != state->id) {
                eng_targets = eng_reserve(eng_targets, &eng_target_capacity, eng_target_count + 1, sizeof(*eng_targets));
                found = eng_target_count++;
                eng_targets[found] = (eng_target){.id = state->id};
            }
            if (found != place) {
                const eng_target other = eng_targets[place];
                eng_targets[place] = eng_targets[found];
                eng_targets[found] = other;
                eng_set_slot(&eng_target_slots, other.id, found);
            }
            eng_set_slot(&eng_target_slots, state->id, place);
            target = &eng_targets[place];
            if (target->canvas && (target->pixel_width != state->pixel_width || target->pixel_height != state->pixel_height))
                gpu_retire_image(&target->canvas);
        }
        target->width = state->width;
        target->height = state->height;
        target->pixel_width = state->pixel_width;
        target->pixel_height = state->pixel_height;
        target->refresh = state->refresh;
        target->clear = state->clear;
        target->minimized = state->minimized;
        target->invalidated |= state->invalidated;
    }
    while (eng_target_count > packet->canvas_count)
        eng_release_target(&eng_targets[--eng_target_count]);
}

static void eng_replay_tree(const eng_stream *stream)
{
    for (const char *at = stream->data, *end = at + stream->count; at < end;) {
        switch (*(const uint8_t *)at) {
        case ENG_OP_LOCAL: {
            const eng_local_op *op = (const void *)at;
            uint32_t count = 1;
            while ((const char *)(op + count) < end && op[count].op == ENG_OP_LOCAL) ++count;
            eng_place_run(op, count);
            at += count * sizeof(*op);
            break;
        }
        case ENG_OP_STEP: {
            const eng_step_op *op = (const void *)at;
            eng_step_cadence(op->cadence, op->deadline, op->period);
            at += eng_align(sizeof(*op));
            break;
        }
        case ENG_OP_STEPPED:
            eng_stepping = 0;
            at += eng_align(sizeof(eng_reset_op));
            break;
        case ENG_OP_SHOW: {
            const eng_show_op *op = (const void *)at;
            eng_place_visibility(op->id, op->shown);
            at += eng_align(sizeof(*op));
            break;
        }
        case ENG_OP_PARENT: {
            const eng_parent_op *op = (const void *)at;
            eng_place_link(op->id, op->parent);
            at += eng_align(sizeof(*op));
            break;
        }
        case ENG_OP_BURST: {
            const eng_burst_op *op = (const void *)at;
            if (ENG_EFFECTS & 32)
                eng_place_burst(op->now, op->position, op->count, op->velocity, op->spread, op->acceleration, op->life,
                                op->color, op->size, op->end, op->opacity, op->layers);
            at += eng_align(sizeof(*op));
            break;
        }
        default:
            eng_clear_tree();
            at += eng_align(sizeof(eng_reset_op));
        }
    }
    eng_recall_count = 0;
}

static eng_pose eng_replay_pose(uint64_t id, uint8_t consumer, const eng_pose *pose)
{
    if (!ENG_HIERARCHY) return *pose;
    eng_consume_pose((uint32_t)id, consumer);
    return eng_shown_pose((uint32_t)id);
}

// Rows hold the pose at the end of the step. The GPU interpolates them.
static const eng_pose *eng_replay_row_pose(uint64_t id, const eng_pose *pose)
{
    if (!ENG_HIERARCHY) return pose;
    eng_consume_pose((uint32_t)id, ENG_INSTANCE);
    return &eng_nodes[(uint32_t)id].world;
}

static const char *eng_replay_mesh(const char *at)
{
    const eng_mesh_op *op = (const void *)at;
    eng_place_mesh(op->id, eng_replay_row_pose(op->id, &op->pose), op->color, op->layers, op->mesh, op->bloom, op->casts);
    return at + ENG_POSED(eng_mesh_op);
}

static void eng_replay_meshes(const eng_stream *stream)
{
    for (const char *at = stream->data, *end = at + stream->count; at < end;) {
        switch (*(const uint8_t *)at) {
        case ENG_OP_MESH:
            at = eng_replay_mesh(at);
            break;
        case ENG_OP_TEXT: {
            const eng_text_op *op = (const void *)at;
            const char *text = at + ENG_POSED(eng_text_op);
            eng_place_text(op->id, eng_replay_row_pose(op->id, &op->pose), text, op->length, op->size,
                           op->depth, op->color, op->align, op->spacing, op->layers, op->bloom, op->casts);
            at = text + eng_align(op->length);
            break;
        }
        default: {
            // A run never changes, so its rows are kept in case the rows
            // packed before it do.
            const eng_run_op *op = (const void *)at;
            eng_mesh_run *run = op->run;
            const size_t bytes = run->count * ENG_POSED(eng_mesh_op);
            at += eng_align(sizeof(*op));
            if (op->fresh) {
                eng_run_rows *kept = malloc(sizeof(*kept) + bytes);
                if (!kept) eng_error("cannot allocate engine storage");
                kept->next = eng_runs;
                kept->count = run->count;
                eng_runs = kept;
                run->rows = memcpy(kept->rows, at, bytes);
                at += bytes;
            }
            if (!eng_keep_run(run, !op->fresh)) {
                const char *row = run->rows;
                for (uint32_t i = 0; i < run->count; ++i) row = eng_replay_mesh(row);
            }
        }
        }
    }
}

static void eng_replay_styles(const eng_stream *stream)
{
    for (const char *at = stream->data, *end = at + stream->count; at < end;) {
        switch (*(const uint8_t *)at) {
        case ENG_OP_COLOR: {
            const eng_color_op *op = (const void *)at;
            eng_style_color(op->id, op->color);
            at += eng_align(sizeof(*op));
            break;
        }
        default: {
            const eng_bloom_op *op = (const void *)at;
            eng_style_bloom(op->id, op->bloom);
            at += eng_align(sizeof(*op));
        }
        }
    }
}

static void eng_replay_paints(const eng_stream *stream)
{
    bool changed = false;
    for (const char *at = stream->data, *end = at + stream->count; at < end;) {
        if (*(const uint8_t *)at == ENG_OP_RESET) {
            eng_drop_paints();
            changed = true;
            at += eng_align(sizeof(eng_reset_op));
        } else if (*(const uint8_t *)at == ENG_OP_WORLD) {
            const eng_world_op *op = (const void *)at;
            const size_t bytes = op->count * sizeof(uint32_t);
            eng_begin_materials();
            // Resource fields are sent each frame and seldom change.
            if (memcmp(eng_material_words + op->at, op + 1, bytes)) {
                memcpy(eng_material_words + op->at, op + 1, bytes);
                gpu_touch(&eng_material_mirror, 0);
                changed = true;
            }
            at += eng_align(sizeof(*op) + bytes);
        } else {
            const eng_paint_op *op = (const void *)at;
            eng_paint_entity(op->id, (const uint32_t *)(op + 1));
            changed = true;
            at += eng_align(sizeof(*op) + eng_scene.material_stride * sizeof(uint32_t));
        }
    }
    if (changed || eng_scene.surfaces_animated) eng_stale_views();
}

static void eng_replay_surfaces(const eng_stream *stream)
{
    // Consumer 1 is the surfaces pass.
    for (const char *at = stream->data, *end = at + stream->count; at < end;) {
        switch (*(const uint8_t *)at) {
        case ENG_OP_WATER: {
            const eng_water_op *op = (const void *)at;
            const float *v = op->values;
            if (ENG_EFFECTS & 8)
                eng_place_water(op->id, eng_replay_pose(op->id, 1, &op->pose), op->layers, op->shallow, op->deep, op->foam,
                                v[0], v[1], v[2], v[3]);
            at += ENG_POSED(eng_water_op);
            break;
        }
        case ENG_OP_PARTICLES: {
            const eng_particles_op *op = (const void *)at;
            const float *v = op->values;
            if (ENG_EFFECTS & 32)
                eng_place_particles(op->id, eng_replay_pose(op->id, 1, &op->pose), op->layers, op->color,
                                    v[0], v[1], v[2], v[3], v[4], v[5], v[6], v[7], v[8]);
            at += ENG_POSED(eng_particles_op);
            break;
        }
        case ENG_OP_TRAIL: {
            const eng_trail_op *op = (const void *)at;
            const float *v = op->values;
            if (ENG_EFFECTS & 16)
                eng_place_trail(op->id, eng_replay_pose(op->id, 1, &op->pose), op->layers, op->color,
                                v[0], v[1], v[2], v[3], op->foam);
            at += ENG_POSED(eng_trail_op);
            break;
        }
        case ENG_OP_VOLUME: {
            const eng_volume_op *op = (const void *)at;
            if (ENG_EFFECTS & 32) eng_place_swarm(op, eng_replay_pose(op->id, 1, &op->pose));
            at += ENG_POSED(eng_volume_op);
            break;
        }
        case ENG_OP_SHELTER: {
            const eng_shelter_op *op = (const void *)at;
            if (ENG_EFFECTS & 32) eng_place_shelter(op->id, eng_replay_pose(op->id, 1, &op->pose), op->layers);
            at += ENG_POSED(eng_shelter_op);
            break;
        }
        case ENG_OP_AVATAR: {
            const eng_avatar_op *op = (const void *)at;
            if (eng_scene.model_count)
                eng_place_avatar(op->id, eng_replay_pose(op->id, 1, &op->pose), op->layers, op->model, op->casts);
            at += ENG_POSED(eng_avatar_op);
            break;
        }
        case ENG_OP_DYNAMIC: {
            const eng_dynamic_op *op = (const void *)at;
            if (eng_scene.dynamic)
                eng_place_dynamic(op->id, op->shape, eng_replay_pose(op->id, 1, &op->pose), op->color, op->layers, op->bloom, op->casts);
            at += ENG_POSED(eng_dynamic_op);
            break;
        }
        case ENG_OP_BEND: {
            const eng_bend_op *op = (const void *)at;
            if (eng_scene.dynamic) eng_bend_dynamic(op);
            at += eng_align(sizeof(*op) + (size_t)op->bones * sizeof(eng_pose) + op->sliders * sizeof(float));
            break;
        }
        case ENG_OP_OUTLINE: {
            const eng_outline_op *op = (const void *)at;
            if (eng_scene.dynamic) eng_outline_dynamic(op);
            at += eng_align(sizeof(*op));
            break;
        }
        default: {
            const eng_animate_op *op = (const void *)at;
            if (eng_scene.model_count)
                eng_play_avatar(op->id, op->clip, op->speed, op->offset, op->fade, op->loop);
            at += eng_align(sizeof(*op));
        }
        }
    }
}

static void eng_replay_lights(const eng_stream *stream)
{
    eng_begin_lights();
    for (const char *at = stream->data, *end = at + stream->count; at < end;) {
        if (*(const uint8_t *)at == ENG_OP_LIGHT) {
            const eng_light_op *op = (const void *)at;
            eng_place_light(op->id, eng_replay_pose(op->id, 4, &op->pose), op->color, op->intensity, op->priority,
                            op->layers, op->shadows, op->ambient, op->shadow_distance, op->sky, op->ground);
            at += ENG_POSED(eng_light_op);
        } else if (*(const uint8_t *)at == ENG_OP_FOG) {
            const eng_fog_op *op = (const void *)at;
            if (ENG_EFFECTS & ENG_FOGGED)
                eng_place_fog(op->id, eng_replay_pose(op->id, 4, &op->pose), op->layers, op->color, op->density, op->height);
            at += ENG_POSED(eng_fog_op);
        } else if (*(const uint8_t *)at == ENG_OP_CONTACT) {
            const eng_contact_op *op = (const void *)at;
            if (ENG_EFFECTS & ENG_CONTACTS)
                eng_place_contact(op->id, op->layers, op->radius, op->strength);
            at += eng_align(sizeof(*op));
        } else {
            const eng_local_light_op *op = (const void *)at;
            // An unlit light needs no pose until the program lights it.
            if ((ENG_EFFECTS & 1) && op->intensity)
                eng_place_local_light(op->id, eng_replay_pose(op->id, 4, &op->pose), op->color, op->intensity, op->range,
                                      op->priority, op->layers, op->angle, op->shadows, op->spot, op->volume);
            at += ENG_POSED(eng_local_light_op);
        }
    }
    eng_finish_lights();
}

static void eng_replay_views(const eng_stream *stream)
{
    eng_begin_views();
    for (const char *at = stream->data, *end = at + stream->count; at < end;) {
        if (*(const uint8_t *)at == ENG_OP_VIEW) {
            const eng_view_op *op = (const void *)at;
            eng_place_view(op->window, op->camera, eng_replay_pose(op->camera, 8, &op->pose), op->lens, op->rect, op->overlay);
            at += ENG_POSED(eng_view_op);
        } else {
            const eng_display_op *op = (const void *)at;
            eng_place_display(op->id, eng_replay_pose(op->id, 8, &op->pose), op->camera, op->face, op->interactive, op->layers);
            at += ENG_POSED(eng_display_op);
        }
    }
    eng_finish_views();
}

// Keep the section when the packet holds a new one. True when it must be
// replayed, for this reason or because one of its poses moved.
static bool eng_section_due(eng_packet *packet, unsigned section, unsigned due)
{
    if (packet->replaced & (1u << section)) {
        const eng_stream old = eng_kept[section];
        eng_kept[section] = packet->sections[section];
        packet->sections[section] = old;
        return true;
    }
    return eng_due & due;
}

static void eng_replay(eng_packet *packet)
{
#ifdef ENG_STATS
    const uint64_t stats_begin = recs_now();
#endif
    eng_replay_targets(packet);
    eng_replay_tree(&packet->sections[ENG_TREE]);
    eng_advance_cadences(packet->clock);
    if (ENG_HIERARCHY) {
        eng_propagate(!(packet->replaced & (1u << ENG_MESHES)));
        eng_settle_step();
    }
#ifdef ENG_STATS
    eng_stats.propagate += recs_now() - stats_begin;
#endif
    if (ENG_ANCHORS) eng_bind_anchors();
    if (eng_scene.dynamic) eng_replay_shapes(&packet->sections[ENG_SHAPES]);
    if (eng_scene.surface_count) {
        // Seconds, from zero again before a float gets coarse.
        eng_paint_time = (float)((double)(packet->clock % UINT64_C(3600000000000)) * 1e-9);
        eng_replay_paints(&packet->sections[ENG_PAINTS]);
    }
    if (eng_section_due(packet, ENG_SURFACES, 256)) {
        eng_reset_surfaces();
        eng_replay_surfaces(&eng_kept[ENG_SURFACES]);
        if (eng_scene.dynamic) eng_finish_dynamics();
    }
    if (packet->replaced & (1u << ENG_MESHES)) {
        eng_begin_meshes();
        eng_replay_meshes(&packet->sections[ENG_MESHES]);
        eng_finish_meshes();
    }
    if (ENG_HIERARCHY) {
        eng_replay_styles(&packet->sections[ENG_STYLES]);
        if (eng_restyled) eng_stale_views();
        eng_restyled = false;
    }
    const bool lights = eng_section_due(packet, ENG_LAMPS, 4), views = eng_section_due(packet, ENG_VIEWS, 8);
    if (lights) eng_replay_lights(&eng_kept[ENG_LAMPS]);
    if (views) eng_replay_views(&eng_kept[ENG_VIEWS]);
    if (lights || views) eng_update_lighting();
    eng_due = 0;
    if (packet->sampled) eng_advance_surfaces(packet->simulation);
#if ENG_UI
    ui_replay(&packet->sections[ENG_OVERLAY]);
#endif
#ifdef ENG_STATS
    eng_stats.replay += recs_now() - stats_begin;
#endif
    if (eng_stepped)
        eng_keep_step(eng_wave.due, eng_wave.instances || eng_wave.placements || packet->replaced & (1u << ENG_MESHES));
    eng_render_packet();
}

#if ENG_UI
#include "aim.c"
#endif

// Hand the frame over. The renderer is idle in between, which is when a lost
// device is rebuilt and the pointer learns where the last frame drew.
ENG_API void eng_present(void)
{
    eng_packet *packet = eng_recording;
    if (eng_scene.dynamic && (packet->replaced & (1u << ENG_SURFACES))) eng_sweep_mesh_sources();
    const size_t targets = eng_window_count + eng_canvas_count;
#if ENG_UI
    for (size_t i = 0; i < eng_canvas_count; ++i)
        if (eng_canvases[i].ui_shown) ui_refresh(&eng_canvases[i]);
#endif
    packet->targets = eng_reserve(packet->targets, &packet->target_capacity, targets, sizeof(*packet->targets));
    packet->window_count = eng_window_count;
    packet->canvas_count = eng_canvas_count;
    for (size_t i = 0; i < targets; ++i) {
        const bool screen = i < eng_window_count;
        eng_window *window = screen ? &eng_windows[i] : &eng_canvases[i - eng_window_count];
        eng_target_state state = {.id = window->id, .refresh = window->refresh, .width = window->width,
            .height = window->height, .pixel_width = window->size.pixel_width, .pixel_height = window->size.pixel_height,
            .clear = window->clear, .invalidated = window->invalidated};
        if (screen && !eng_virtual && window->native) {
            int width = 0, height = 0;
            if (!SDL_GetWindowSizeInPixels(window->native, &width, &height))
                eng_sdl_error("cannot read Window size");
            state.pixel_width = width > 0 ? (uint32_t)width : 0;
            state.pixel_height = height > 0 ? (uint32_t)height : 0;
            state.minimized = (SDL_GetWindowFlags(window->native) & SDL_WINDOW_MINIMIZED) != 0;
#if ENG_UI
            // The window can resize between the event poll and the frame.
            if (state.pixel_width != window->size.pixel_width || state.pixel_height != window->size.pixel_height)
                eng_update_size(window);
#endif
        }
        window->invalidated = false;
        packet->targets[i] = state;
    }
#ifdef ENG_STATS
    static uint64_t stats_submitted;
    const uint64_t stats_begin = recs_now();
#endif
    eng_wait_renderer();
#ifdef ENG_STATS
    if (stats_submitted) {
        eng_stats.simulation += stats_begin - stats_submitted;
        eng_stats.blocked += recs_now() - stats_begin;
    }
    stats_submitted = recs_now();
#endif
    if (gpu.lost) eng_recreate_device();
#if ENG_UI
    if (eng_canvas_count) ui_remember_views();
    if (eng_aim.asked) eng_take_aim();
    if (eng_frame.asked) eng_take_frame();
#endif
    eng_submit_packet();
}

static void eng_free_packets(void)
{
    for (unsigned i = 0; i < 2; ++i) {
        for (unsigned j = 0; j < ENG_SECTIONS; ++j) free(eng_packets[i].sections[j].data);
        free(eng_packets[i].targets);
    }
    for (unsigned j = 0; j < ENG_SECTIONS; ++j) free(eng_kept[j].data);
    for (eng_run_rows *next; eng_runs; eng_runs = next) {
        next = eng_runs->next;
        free(eng_runs);
    }
}
