// Propagation: queued branches are independent, so workers share them. Each
// one composes the poses of its branch and rewrites the rows that show them.
// Colors, batches and instance order stay as the last full pass left them.
static struct {
    size_t changes, late;
    long mirrored_anchors;
    unsigned due;
    bool patch, instances, mirrored, placements;
} eng_wave;
static uint32_t *eng_late_rows;
static size_t eng_late_capacity;

// Results of one block of branches, published in batches.
typedef struct {
    struct { size_t word; uint64_t bits; } items, anchors;
    eng_caster_change changes[64];
    uint32_t change_count;
    long mirrored_anchors;
    unsigned due;
    bool instances, mirrored, placements;
} eng_wave_block;

static void eng_publish_rows(gpu_mirror *mirror, size_t word, uint64_t bits)
{
    if (!bits) return;
    for (unsigned i = 0; i < GPU_FRAMES; ++i)
        if (bits & ~__atomic_load_n(&mirror->frames[i].dirty[word], __ATOMIC_RELAXED))
            __atomic_fetch_or(&mirror->frames[i].dirty[word], bits, __ATOMIC_RELAXED);
}

#define ENG_TOUCH(block, field, mirror, row) do { \
    const size_t word = (row) / 64; \
    if (word != (block)->field.word) { \
        eng_publish_rows(mirror, (block)->field.word, (block)->field.bits); \
        (block)->field.word = word; \
        (block)->field.bits = 0; \
    } \
    (block)->field.bits |= UINT64_C(1) << ((row) % 64); \
} while (0)

static void eng_publish_changes(eng_wave_block *block)
{
    const size_t at = __atomic_fetch_add(&eng_wave.changes, block->change_count, __ATOMIC_RELAXED);
    memcpy(eng_caster_changes + at, block->changes, block->change_count * sizeof(*block->changes));
    block->change_count = 0;
}

static inline void eng_change_caster(eng_wave_block *block, eng_bounds bounds, uint64_t layers)
{
    if (block->change_count == sizeof(block->changes) / sizeof(*block->changes)) eng_publish_changes(block);
    block->changes[block->change_count++] = (eng_caster_change){bounds, layers};
}

static void eng_move_anchor(eng_wave_block *block, uint32_t slot, eng_pose previous, eng_pose drawn)
{
    const uint32_t motion = eng_nodes[slot].motion;
    const eng_route route = eng_scene.routes[motion - 1];
    const eng_set *set = &eng_scene.sets[route.set];
    block->placements = true;
    eng_check_anchor(set, drawn);
    block->mirrored_anchors += eng_anchor_reversed(drawn.scale) - eng_anchor_reversed(previous.scale);
    if (set->dirty) eng_mark_branch(set->dirty, set->base + route.row / 8);
    if (eng_virtual) return;
    const size_t row = set->first_anchor + route.row;
    eng_glide_span span;
    const bool moving = eng_read_span(slot, &span);
    if (!eng_cadence_count || !eng_glide_row(&eng_anchor_glides, (uint32_t)row, route.set, moving ? &span : NULL, drawn)) {
        eng_anchor_items[row] = eng_pose_item(drawn);
        ENG_TOUCH(block, anchors, &eng_anchor_mirror, row);
    }
    if ((ENG_EFFECTS & 2) && set->caster_layers) {
        for (unsigned i = 0; i < 3; ++i) {
            if (i == 2 && !moving) break;
            const eng_pose pose = i == 2 ? span.from : i ? drawn : previous;
            const eng_vec p = pose.position, s = pose.scale;
            if (!s.x || !s.y || !s.z) continue;
            const float radius = set->radius * fmaxf(fabsf(s.x), fmaxf(fabsf(s.y), fabsf(s.z)));
            eng_change_caster(block, (eng_bounds){p.x, p.y, p.z, radius}, set->caster_layers);
        }
    }
}

static void eng_move_instance(eng_wave_block *block, uint32_t slot)
{
    // An entity that lost its mesh still moves, without any row.
    if (slot >= eng_ref_capacity || eng_refs[slot].pass != eng_mesh_pass) return;
    const eng_instance_ref ref = eng_refs[slot];
    const eng_pose base = eng_drawn_pose(slot);
    eng_glide_span span;
    const bool moving = eng_read_span(slot, &span);
    const bool device = gpu.device != VK_NULL_HANDLE;
    block->instances = true;
    for (uint32_t k = 0; k < ref.count; ++k) {
        const eng_pose pose = ref.glyphs ? eng_glyph_pose(base, eng_glyph_rows[ref.glyphs - 1 + k]) : base;
        if (!eng_finite_vec(pose.position) || !eng_finite_vec(pose.scale))
            eng_error("Mesh position and scale must be finite");
        const uint32_t row = ref.instance - 1 + k;
        const eng_vec s = pose.scale;
        const uint16_t mesh = eng_batches[eng_instance_batches[row]].mesh;
        eng_glide_span glyph = span;
        if (moving && ref.glyphs) glyph.from = eng_glyph_pose(span.from, eng_glyph_rows[ref.glyphs - 1 + k]);
        eng_bounds bounds = eng_pose_bounds(pose, mesh);
        if (moving) bounds = eng_cover_bounds(eng_pose_bounds(glyph.from, mesh), bounds);
        eng_instance_bounds[row] = bounds;
        if (ENG_SCENE_INDEX) {
        if (eng_base)
            eng_mark_branch(eng_refit, eng_base + row / 8);
        }
        block->mirrored |= (s.x < 0) ^ (s.y < 0) ^ (s.z < 0);
        if (!device) continue;
        if (ENG_EFFECTS & 2) {
        if (eng_instance_count >= 4096 && !eng_mobile[row])
            eng_late_rows[__atomic_fetch_add(&eng_wave.late, 1, __ATOMIC_RELAXED)] = row;
        if (ref.caster) {
            eng_caster *caster = &eng_casters[ref.caster - 1 + k];
            if (memcmp(&caster->pose, &pose, sizeof(pose)) || memcmp(&caster->bounds, &bounds, sizeof(bounds))) {
                // Two steps of a motion overlap: one sphere holds both.
                if (moving) eng_change_caster(block, eng_cover_bounds(caster->bounds, bounds), caster->layers);
                else {
                    eng_change_caster(block, caster->bounds, caster->layers);
                    eng_change_caster(block, bounds, caster->layers);
                }
                caster->pose = pose;
                caster->bounds = bounds;
            }
        }
        }
        if (eng_cadence_count && eng_glide_row(&eng_row_glides, row, 0, moving ? &glyph : NULL, pose)) continue;
        eng_place_item(&eng_items[row], eng_pose_item(pose));
        ENG_TOUCH(block, items, &eng_item_mirror, row);
    }
}

// Keep the topmost queued node of each branch. It visits the others, even
// when its transform lives in a later archetype.
static void eng_find_roots(uint32_t first, uint32_t last, void *unused)
{
    (void)unused;
    for (uint32_t i = first; i < last; ++i) {
        uint32_t ancestor = eng_nodes[eng_updates[i]].parent;
        while (ancestor) {
            const eng_motion *parent = eng_motion_at(ancestor - 1);
            if (!parent) break;
            if (parent->queued) {
                eng_updates[i] = UINT32_MAX;
                break;
            }
            ancestor = eng_nodes[ancestor - 1].parent;
        }
    }
}

static void eng_move_branches(uint32_t first, uint32_t last, void *unused)
{
    (void)unused;
    eng_wave_block block;
    block.items.word = block.anchors.word = 0;
    block.items.bits = block.anchors.bits = 0;
    block.change_count = block.due = 0;
    block.mirrored_anchors = 0;
    block.instances = block.mirrored = block.placements = false;
    for (uint32_t i = first; i < last; ++i) {
        const uint32_t root = eng_updates[i];
        if (root == UINT32_MAX) continue;
        eng_basis basis, before;
        basis.parent = before.parent = 0;
        uint32_t slot = root;
        for (;;) {
            eng_motion *node = eng_motion_at(slot);
            eng_node *pose = &eng_nodes[slot];
            const bool anchor = ENG_ANCHORS && (node->consumers & ENG_ANCHOR);
            eng_pose previous;
            if (anchor) previous = eng_drawn_pose(slot);
#if ENG_COMPACT
            const eng_pose local = eng_read_local(node);
            pose->world = pose->parent ? eng_compose_cached(eng_nodes[pose->parent - 1].world, local, &basis, pose->parent) : local;
#else
            pose->world = pose->parent ? eng_compose_cached(eng_nodes[pose->parent - 1].world, node->local, &basis, pose->parent) : node->local;
#endif
            node->queued = false;
            if (eng_cadence_count) eng_glide_node(slot, node, &before);
            if (ENG_EFFECTS & ENG_VISIBLE) {
                const uint8_t self = node->hidden & 1;
                node->hidden = self | (self || (pose->parent && eng_hidden(pose->parent - 1)) ? 2 : 0);
            }
            if (anchor) {
                const eng_pose drawn = eng_drawn_pose(slot);
                if (memcmp(&previous, &drawn, sizeof(previous)) || eng_gliding(slot)) eng_move_anchor(&block, slot, previous, drawn);
            }
            if ((node->consumers & ENG_INSTANCE) && eng_wave.patch) eng_move_instance(&block, slot);
            // Consumer 1 is the surfaces pass.
            block.due |= (node->consumers & 14u) | (node->consumers & 1u ? 256u : 0u);
            if (node->child) {
                slot = node->child - 1;
                continue;
            }
            while (slot != root && !eng_motion_at(slot)->sibling)
                slot = eng_nodes[slot].parent - 1;
            if (slot == root)
                break;
            slot = eng_motion_at(slot)->sibling - 1;
        }
    }
    eng_publish_rows(&eng_item_mirror, block.items.word, block.items.bits);
    eng_publish_rows(&eng_anchor_mirror, block.anchors.word, block.anchors.bits);
    if (block.change_count) eng_publish_changes(&block);
    if (block.mirrored_anchors) __atomic_fetch_add(&eng_wave.mirrored_anchors, block.mirrored_anchors, __ATOMIC_RELAXED);
    if (block.due) __atomic_fetch_or(&eng_wave.due, block.due, __ATOMIC_RELAXED);
    if (block.instances) __atomic_store_n(&eng_wave.instances, true, __ATOMIC_RELAXED);
    if (block.mirrored) __atomic_store_n(&eng_wave.mirrored, true, __ATOMIC_RELAXED);
    if (block.placements) __atomic_store_n(&eng_wave.placements, true, __ATOMIC_RELAXED);
}

static int eng_row_order(const void *a, const void *b)
{
    const uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b;
    return (x > y) - (x < y);
}

// `patch` is false when a full mesh pass follows and places every row again.
static void eng_propagate(bool patch)
{
    memset(&eng_wave, 0, sizeof(eng_wave));
    if (!eng_update_count) return;
    eng_wave.patch = patch;
    // Reserve every table first. Workers only fill them.
    if (gpu.device) {
        const size_t rows = patch ? eng_instance_count : 0, anchors = ENG_ANCHORS && eng_anchor_items ? eng_scene.route_count : 0;
        gpu_reserve_marks(&eng_item_mirror, rows ? rows : 1);
        gpu_reserve_marks(&eng_anchor_mirror, anchors ? anchors : 1);
        if (ENG_EFFECTS & 2) {
        eng_caster_changes = eng_reserve(eng_caster_changes, &eng_caster_change_capacity,
            eng_caster_change_count + 3 * (rows + anchors), sizeof(*eng_caster_changes));
        eng_late_rows = eng_reserve(eng_late_rows, &eng_late_capacity, rows, sizeof(*eng_late_rows));
        }
        if (eng_cadence_count) {
            eng_reserve_glides(&eng_row_glides, rows);
            eng_reserve_glides(&eng_anchor_glides, anchors);
        }
    }
    eng_wave.changes = eng_caster_change_count;
    recs_parallel_range(eng_find_roots, 0, (uint32_t)eng_update_count, 512, NULL);
    recs_parallel_range(eng_move_branches, 0, (uint32_t)eng_update_count, 64, NULL);
    eng_update_count = 0;
    eng_caster_change_count = eng_wave.changes;
    eng_due |= eng_wave.due;
    eng_mirrored |= eng_wave.mirrored;
    eng_mirrored_anchors += (size_t)eng_wave.mirrored_anchors;
    if (eng_wave.late) {
        // Keep the order of the rows, whichever worker found them.
        qsort(eng_late_rows, eng_wave.late, sizeof(*eng_late_rows), eng_row_order);
        for (size_t i = 0; i < eng_wave.late; ++i) eng_mark_mobile(eng_late_rows[i]);
        ++eng_stationary_version;
    }
    if (eng_wave.instances || eng_wave.placements) eng_stale_views();
}
