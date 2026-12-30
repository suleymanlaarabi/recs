// Bounds, batches and packed instance rows of meshes and shadow casters.

static void eng_place_item(eng_item *item, eng_item moved)
{
    memcpy(item->position, moved.position, sizeof(moved.position));
    memcpy(item->rotation, moved.rotation, sizeof(moved.rotation));
    memcpy(item->scale, moved.scale, sizeof(moved.scale));
}

static eng_item eng_pose_item(eng_pose pose)
{
    const eng_quat q = eng_unit_quat(pose.rotation);
    return (eng_item){
        .position = {pose.position.x, pose.position.y, pose.position.z},
        .rotation = {q.x, q.y, q.z, q.w},
        .scale = {pose.scale.x, pose.scale.y, pose.scale.z}
    };
}

#if ENG_BLOOM_LAYOUT
static void eng_item_bloom(eng_item *item, eng_bloom bloom)
{
    item->bloom_rg = eng_half(eng_linear(bloom.color.r)) | (eng_half(eng_linear(bloom.color.g)) << 16);
    item->bloom_bi = eng_half(eng_linear(bloom.color.b)) | (eng_half(fabsf(bloom.intensity)) << 16);
}
#endif

// Meshes of the program can sit anywhere around their origin.
static eng_bounds eng_shape_bounds(eng_pose pose, const eng_shape *shape)
{
    const eng_vec s = pose.scale;
    const eng_vec v = {s.x * shape->center.x, s.y * shape->center.y, s.z * shape->center.z};
    const eng_quat q = eng_unit_quat(pose.rotation);
    eng_vec t = eng_cross((eng_vec){q.x, q.y, q.z}, v);
    t = (eng_vec){2 * t.x, 2 * t.y, 2 * t.z};
    const eng_vec u = eng_cross((eng_vec){q.x, q.y, q.z}, t);
    return (eng_bounds){
        pose.position.x + v.x + q.w * t.x + u.x,
        pose.position.y + v.y + q.w * t.y + u.y,
        pose.position.z + v.z + q.w * t.z + u.z,
        shape->radius * fmaxf(fabsf(s.x), fmaxf(fabsf(s.y), fabsf(s.z)))
    };
}

static eng_bounds eng_pose_bounds(eng_pose pose, uint16_t mesh)
{
    const eng_vec p = pose.position, s = pose.scale;
    // Keep hidden animated meshes in their packed slots. Zero projected
    // radius excludes them from both camera and shadow draws.
    if (!s.x || !s.y || !s.z)
        return (eng_bounds){p.x, p.y, p.z, 0};
    if (mesh > 5 && eng_scene.shapes[mesh].radius > 0)
        return eng_shape_bounds(pose, &eng_scene.shapes[mesh]);
    // A sphere cannot reach a corner of its box. Cylinders and cones
    // are circular in XZ. Cover SNORM vertex rounding conservatively.
    const float radial = fmaxf(fabsf(s.x), fabsf(s.z));
    float radius;
    if (mesh == 2)
        radius = 0.50003f * fmaxf(radial, fabsf(s.y));
    else if (mesh == 1 || mesh == 4)
        radius = 0.50003f * sqrtf(radial*radial + s.y*s.y);
    else
        radius = 0.5f * sqrtf(s.x*s.x + s.y*s.y + s.z*s.z);
    return (eng_bounds){p.x, p.y, p.z, radius};
}

static void eng_record_caster(const eng_caster *caster)
{
    eng_caster_changes = eng_reserve(eng_caster_changes, &eng_caster_change_capacity,
                                   eng_caster_change_count + 1, sizeof(*eng_caster_changes));
    eng_caster_changes[eng_caster_change_count++] = (eng_caster_change){
        caster->bounds, caster->layers
    };
}

static void eng_update_caster(eng_pose pose, eng_bounds bounds, uint64_t layers, uint16_t mesh)
{
    const size_t row = eng_next_caster_count++;
    eng_casters = eng_reserve(eng_casters, &eng_caster_capacity, row + 1, sizeof(*eng_casters));
    eng_caster *before = &eng_casters[row];
    if (row < eng_caster_count) {
        if (before->mesh == mesh && before->layers == layers && !memcmp(&before->pose, &pose, sizeof(pose))
            && !memcmp(&before->bounds, &bounds, sizeof(bounds)))
            return;
        eng_record_caster(before);
    }
    *before = (eng_caster){pose, bounds, layers, mesh};
    eng_record_caster(before);
}

static void eng_begin_meshes(void)
{
    eng_forget_glides(&eng_row_glides, eng_items, &eng_item_mirror);
    eng_instance_count = 0;
    eng_glyph_row_count = 0;
    eng_batch_count = 0;
    if (eng_batch_slots) memset(eng_batch_slots, 0, eng_batch_slot_count * sizeof(*eng_batch_slots));
    eng_mirrored = false;
    if (ENG_EFFECTS & 2) {
    eng_next_caster_count = 0;
    }
    if (ENG_HIERARCHY) {
    if (++eng_mesh_pass == 0) {
        if (eng_ref_capacity)
            memset(eng_refs, 0, eng_ref_capacity * sizeof(*eng_refs));
        eng_mesh_pass = 1;
    }
    eng_restyled = false;
    }
}

// The slot of this batch, or the empty one where it belongs.
static uint16_t *eng_batch_slot(uint16_t mesh, uint64_t layers, bool casts, bool bloom)
{
    uint64_t hash = (layers ^ ((uint64_t)mesh << 2 | (uint64_t)casts << 1 | bloom) * 0x9e3779b97f4a7c15u) * 0xd6e8feb86659fd93u;
    hash ^= hash >> 32;
    for (size_t at = hash;; ++at) {
        uint16_t *slot = &eng_batch_slots[at & (eng_batch_slot_count - 1)];
        if (!*slot) return slot;
        const eng_batch *b = &eng_batches[*slot - 1];
        if (b->mesh == mesh && b->layers == layers && b->casts == casts && b->bloom == bloom) return slot;
    }
}

static void eng_grow_batch_slots(void)
{
    free(eng_batch_slots);
    eng_batch_slot_count = eng_batch_slot_count ? 2 * eng_batch_slot_count : 16;
    eng_batch_slots = calloc(eng_batch_slot_count, sizeof(*eng_batch_slots));
    if (!eng_batch_slots) eng_error("cannot allocate mesh batches");
    for (size_t i = 0; i < eng_batch_count; ++i) {
        const eng_batch b = eng_batches[i];
        *eng_batch_slot(b.mesh, b.layers, b.casts, b.bloom) = (uint16_t)(i + 1);
    }
}

static uint16_t eng_batch_of(uint16_t mesh, uint64_t layers, bool casts, bool bloom)
{
    if (2 * (eng_batch_count + 1) > eng_batch_slot_count)
        eng_grow_batch_slots();
    uint16_t *slot = eng_batch_slot(mesh, layers, casts, bloom);
    if (*slot) return *slot - 1;
    if (eng_batch_count == UINT16_MAX / ENG_LODS)
        eng_error("too many combinations of meshes and render layers");
    eng_batches = eng_reserve(eng_batches, &eng_batch_capacity, eng_batch_count + 1, sizeof(*eng_batches));
    eng_batches[eng_batch_count] = (eng_batch){.layers = layers, .mesh = mesh, .casts = casts, .bloom = bloom};
    *slot = (uint16_t)++eng_batch_count;
    return *slot - 1;
}

// A change in the packed prefix (e.g. hiding a vehicle) invalidates the
// offsets. Rebuild that run once before reusing its bounds and shadow casters.
static bool eng_keep_run(eng_mesh_run *run, bool placed)
{
    const size_t start = eng_instance_count;
    const size_t end = start + run->count;
    bool reuse = placed && run->instance == start;
    run->instance = start;
    if (ENG_EFFECTS & 2) {
    if (run->casts) {
        reuse &= run->caster == eng_next_caster_count;
        run->caster = eng_next_caster_count;
    }
    }
    if (!reuse || (gpu.device && end > eng_item_count))
        return false;
    const uint16_t batch = eng_batch_of(run->mesh, 1, run->casts, false);
    if (eng_instance_batches[start] != batch)
        for (size_t i = start; i < end; ++i)
            eng_instance_batches[i] = batch;
    eng_batches[batch].count += run->count;
    if (ENG_EFFECTS & 2) {
    if (run->casts)
        eng_next_caster_count += run->count;
    }
    eng_instance_count = end;
    return true;
}

static void eng_add_row(eng_pose pose, const eng_glide_span *span, eng_color color, uint32_t material, uint64_t layers, uint16_t mesh, eng_bloom bloom, bool casts)
{
    if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale))
        eng_error("Mesh position and scale must be finite");
    const eng_vec s = pose.scale;
    if (!ENG_HIERARCHY) {
    if (!s.x || !s.y || !s.z)
        return;
    }
    eng_item item = eng_pose_item(pose);
    eng_item_color(&item, color);
    eng_item_material(&item, material);
#if ENG_BLOOM_LAYOUT
    if (!(bloom.intensity >= 0 && bloom.intensity <= 16))
        eng_error("Bloom intensity must be between zero and sixteen");
    eng_item_bloom(&item, bloom);
    if (ENG_PERSISTENT) {
    item.padding[0] = (uint32_t)layers;
    item.padding[1] = (uint32_t)(layers >> 32);
    }
#endif
    eng_bounds bounds = eng_pose_bounds(pose, mesh);
    if (span) bounds = eng_cover_bounds(eng_pose_bounds(span->from, mesh), bounds);
    if (ENG_EFFECTS & 2) {
    if (casts)
        eng_update_caster(pose, bounds, layers, mesh);
    }
    if (eng_instance_count == eng_bounds_capacity || eng_instance_count == eng_batches_capacity) {
        eng_instance_bounds = eng_reserve(eng_instance_bounds, &eng_bounds_capacity,
                                          eng_instance_count + 1, sizeof(*eng_instance_bounds));
        eng_instance_batches = eng_reserve(eng_instance_batches, &eng_batches_capacity,
                                           eng_instance_count + 1, sizeof(*eng_instance_batches));
    }
    // Minus zero tells an entity without Bloom. One at zero can start to glow
    // without a new row, so it already belongs to a batch that glows.
    const uint16_t batch = eng_batch_of(mesh, layers, (ENG_EFFECTS & 2) && casts, (ENG_EFFECTS & 4) && !signbit(bloom.intensity));
    ++eng_batches[batch].count;
    eng_instance_batches[eng_instance_count] = batch;
    eng_instance_bounds[eng_instance_count] = bounds;
    eng_mirrored |= (s.x < 0) ^ (s.y < 0) ^ (s.z < 0);
    if (gpu.device) {
        const size_t row = eng_instance_count;
        eng_items = eng_reserve(eng_items, &eng_item_capacity, row + 1, sizeof(*eng_items));
        if (row >= eng_item_count || memcmp(&eng_items[row], &item, sizeof(item))) {
            eng_items[row] = item;
            gpu_touch(&eng_item_mirror, row);
        }
        if (span) {
            eng_reserve_glides(&eng_row_glides, row + 1);
            eng_glide_row(&eng_row_glides, (uint32_t)row, 0, span, pose);
        }
    }
    ++eng_instance_count;
}

// Rows of the entity start at the current instance and shadow caster.
static eng_instance_ref *eng_bind_rows(uint64_t id, bool casts)
{
    const uint32_t slot = (uint32_t)id;
    if (slot >= eng_ref_capacity) {
        const size_t old = eng_ref_capacity;
        eng_refs = eng_reserve(eng_refs, &eng_ref_capacity, (size_t)slot + 1, sizeof(*eng_refs));
        memset(eng_refs + old, 0, (eng_ref_capacity - old) * sizeof(*eng_refs));
    }
    const bool shadow = (ENG_EFFECTS & 2) && casts;
    eng_refs[slot] = (eng_instance_ref){.instance = (uint32_t)eng_instance_count + 1,
        .caster = shadow ? (uint32_t)eng_next_caster_count + 1 : 0, .pass = eng_mesh_pass, .count = 1};
    return &eng_refs[slot];
}

// The box that stands for several ones merged at compile time, if any.
static const eng_box_edit *eng_find_box(uint32_t slot)
{
    uint32_t lo = 0, hi = eng_scene.box_count;
    while (lo < hi) {
        const uint32_t mid = lo + (hi-lo)/2;
        if (eng_scene.boxes[mid].slot < slot) lo = mid + 1;
        else hi = mid;
    }
    return lo < eng_scene.box_count && eng_scene.boxes[lo].slot == slot ? &eng_scene.boxes[lo] : NULL;
}

static void eng_place_mesh(uint64_t id, const eng_pose *transform, eng_color color, uint64_t layers, uint16_t mesh,
                          eng_bloom bloom, bool casts)
{
    if (!layers)
        return;
    eng_pose pose = *transform;
    if (eng_hidden(id)) pose.scale = (eng_vec){0, 0, 0};
    const eng_box_edit *edit = mesh ? NULL : eng_find_box((uint32_t)id);
    if (edit) {
        if (!edit->scale.x) return;
        pose.position = edit->position;
        pose.scale = edit->scale;
    }
    if (ENG_HIERARCHY)
        eng_bind_rows(id, casts);
    eng_glide_span span;
    const bool moving = eng_read_span((uint32_t)id, &span);
    eng_add_row(pose, moving ? &span : NULL, color, eng_material_of(id), layers, mesh, bloom, casts);
}
