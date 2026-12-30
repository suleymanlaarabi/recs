// Closes a mesh pass, then recolors rows in place.

static void eng_mark_mobile(uint32_t row)
{
    eng_mobile[row] = 1;
    eng_mobile_rows = eng_reserve(eng_mobile_rows, &eng_mobile_row_capacity,
        eng_mobile_count + 1, sizeof(*eng_mobile_rows));
    eng_mobile_rows[eng_mobile_count++] = row;
}

static void eng_finish_meshes(void)
{
    if (ENG_SCENE_INDEX) {
    // A rebuild can change every packed row. Rebind lazily on the next view.
    eng_base = 0;
    }
    eng_item_count = gpu.device ? eng_instance_count : 0;
    if (ENG_EFFECTS & 2) {
    for (size_t i = eng_next_caster_count; i < eng_caster_count; ++i)
        eng_record_caster(&eng_casters[i]);
    eng_caster_count = eng_next_caster_count;
    if (ENG_HIERARCHY) {
    ++eng_stationary_version;
    eng_mobile_count = 0;
    if (gpu.device && eng_instance_count >= 4096) {
        eng_mobile = eng_reserve(eng_mobile, &eng_mobile_capacity, eng_instance_count, 1);
        memset(eng_mobile, 0, eng_instance_count);
        // Preclassify movable leaves when the compiler proved that most
        // transforms are immutable. This avoids late cache invalidations.
#if ENG_COMPACT
        for (size_t slot = 0; slot < eng_scene.node_count && slot < eng_ref_capacity; ++slot) {
            const eng_instance_ref ref = eng_refs[slot];
            if (ref.pass != eng_mesh_pass || !eng_nodes[slot].motion)
                continue;
            for (uint32_t i = 0; i < ref.count; ++i)
                eng_mark_mobile(ref.instance - 1 + i);
        }
#endif
    }
    }
    }
    eng_stale_views();
}

static eng_item *eng_styled_item(uint64_t id)
{
    const uint32_t slot = (uint32_t)id;
    // An entity without a row draws nothing. The pass that gives it one reads
    // its current style.
    if (!gpu.device || slot >= eng_ref_capacity || eng_refs[slot].pass != eng_mesh_pass || !eng_refs[slot].count)
        return NULL;
    const uint32_t row = eng_refs[slot].instance - 1;
    for (uint32_t i = 0; i < eng_refs[slot].count; ++i)
        gpu_touch(&eng_item_mirror, row + i);
    eng_restyled = true;
    return &eng_items[row];
}

static uint32_t eng_styled_rows(uint64_t id)
{
    return eng_refs[(uint32_t)id].count;
}

// Interpolate in linear light, directly into the row.
static void eng_tween_item(eng_item *item, eng_color from, eng_color to, double progress)
{
    if (!item) return;
    const float t = (float)progress;
    const float r = eng_linear(from.r), g = eng_linear(from.g), b = eng_linear(from.b);
    item->color_rg = eng_half(r + (eng_linear(to.r) - r) * t) | eng_half(g + (eng_linear(to.g) - g) * t) << 16;
    item->color_ba = eng_half(b + (eng_linear(to.b) - b) * t) | (item->color_ba & UINT32_C(0xffff0000));
}

static void eng_style_tween(uint64_t id, eng_color from, eng_color to, double progress)
{
    eng_tween_item(eng_styled_item(id), from, to, progress);
    eng_tween_item(eng_style_dynamic(id), from, to, progress);
}

static void eng_style_color(uint64_t id, eng_color color)
{
    eng_item *shape = eng_style_dynamic(id);
    if (shape)
        eng_item_color(shape, color);
    eng_item *item = eng_styled_item(id);
    if (item)
        eng_item_color(item, color);
}

static void eng_style_bloom(uint64_t id, eng_bloom bloom)
{
#if ENG_BLOOM_LAYOUT
    if (!(bloom.intensity >= 0 && bloom.intensity <= 16))
        eng_error("Bloom intensity must be between zero and sixteen");
    eng_item *item = eng_styled_item(id);
    for (uint32_t i = 0; item && i < eng_refs[(uint32_t)id].count; ++i)
        eng_item_bloom(&item[i], bloom);
    item = eng_style_dynamic(id);
    if (item)
        eng_item_bloom(item, bloom);
#else
    (void)id; (void)bloom;
#endif
}
